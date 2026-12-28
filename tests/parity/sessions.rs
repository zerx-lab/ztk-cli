//! Replays recorded sessions call by call, as omp's `shapeToolBlocks` runs them.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};
use ztk::shape::state::{ShapeState, note_call, sync_seen};
use ztk::shape::tokens::count_tokens;
use ztk::shape::{ShapedBlock, shape_block};
use ztk::types::{CallContext, Message, Plain, Scorer, ShapeInput, ShapeOutcome, Sink};

use crate::compare::{difference, set_difference, text_difference, without_halves};
use crate::{assert_all_tested, file_name, fixtures};

#[derive(Deserialize)]
struct Session {
    /// Relative path to text.
    files: BTreeMap<String, String>,
    calls: Vec<Call>,
    /// What the sink saved, in order: `local://1.log`, `local://2.log`, ….
    saved: Vec<String>,
}

#[derive(Deserialize)]
struct Call {
    /// `None`: the seen index was not synced before the call.
    messages: Option<Vec<Message>>,
    ctx: CallContext,
    command: String,
    inputs: Vec<ShapeInput>,
    /// Per input; `None` where the plain text is the input's.
    plain: Vec<Option<Plain>>,
    holdout: bool,
    #[serde(default)]
    score_free: bool,
    requests: Vec<Request>,
    outcomes: Vec<Value>,
    after: After,
}

#[derive(Deserialize)]
struct Request {
    items: Vec<String>,
    scores: Option<Vec<f64>>,
}

/// The state once every block of the call is settled.
#[derive(Deserialize)]
struct After {
    hidden: BTreeSet<String>,
    names: BTreeSet<String>,
    words: BTreeSet<String>,
    folded: Vec<(String, Vec<(usize, usize)>)>,
    last_collapsed: Option<BTreeSet<String>>,
}

/// Answers a call's requests from the recording.
struct RecordedScorer<'a> {
    requests: &'a [Request],
    asked: Cell<usize>,
    score_free: bool,
    problems: &'a RefCell<Vec<String>>,
}

impl Scorer for RecordedScorer<'_> {
    fn score_free(&self) -> bool {
        self.score_free
    }

    fn score(&self, items: &[&str], _: &CallContext) -> Option<Vec<f64>> {
        if self.score_free {
            return None;
        }
        let number = self.asked.replace(self.asked.get() + 1) + 1;
        let Some(request) = self.requests.get(number - 1) else {
            let problem = format!("request {number} ({} items) was not recorded", items.len());
            self.problems.borrow_mut().push(problem);
            return None;
        };
        if request.items != items {
            let found = text_difference(&request.items.join("\n"), &items.join("\n"));
            let found = found.unwrap_or_else(|| "the same text, split otherwise".to_owned());
            self.problems.borrow_mut().push(format!("request {number}: items differ at {found}"));
            return None;
        }
        request.scores.clone()
    }
}

/// Numbers the saved copies and compares each with the recording.
struct RecordedSink<'a> {
    saved: &'a [String],
    count: Cell<usize>,
    problems: &'a RefCell<Vec<String>>,
}

impl Sink for RecordedSink<'_> {
    fn save(&self, text: &str, _: &str) -> anyhow::Result<String> {
        let number = self.count.replace(self.count.get() + 1) + 1;
        let url = format!("local://{number}.log");
        let problem = match self.saved.get(number - 1) {
            Some(want) => text_difference(want, text).map(|found| format!("saved copy {url}: {found}")),
            None => Some(format!("saved copy {url} was not recorded")),
        };
        self.problems.borrow_mut().extend(problem);
        Ok(url)
    }
}

/// Replays one session file and stops at the first call that differs: later ones run on a different state.
fn replay(name: &str) {
    let folder = tempfile::tempdir().expect("a temp folder can be made");
    // Folds are keyed by real path, and the temp folder of macOS is a link.
    let root = folder.path().canonicalize().expect("the temp folder exists");
    let cwd = &plain(root.to_str().expect("the temp folder's path is UTF-8"));
    let json =
        fs::read_to_string(fixtures("sessions").join(format!("{name}.json"))).expect("the session file is readable");
    let session: Session =
        serde_json::from_str(&json.replace("$CWD", cwd)).expect("the session file has the recorded form");
    write_files(&root, &session.files);

    let problems = RefCell::new(Vec::new());
    let sink = RecordedSink { saved: &session.saved, count: Cell::new(0), problems: &problems };
    let mut state = ShapeState::default();
    let count = session.calls.len();
    for (i, mut call) in session.calls.into_iter().enumerate() {
        for input in &mut call.inputs {
            input.cwd = Some(cwd.to_owned());
        }
        run_call(&call, &mut state, &sink, &problems);
        let problems = problems.borrow();
        let source: String = call.ctx.source.chars().take(100).collect();
        assert!(problems.is_empty(), "{name}, call {} of {count}, {source:?}:\n  {}", i + 1, problems.join("\n  "));
    }
    assert_eq!(sink.count.get(), session.saved.len(), "{name}: number of saved copies");
}

/// A real path without the `\\?\` and the backslashes that it has on Windows.
fn plain(path: &str) -> String {
    if cfg!(windows) { path.trim_start_matches(r"\\?\").replace('\\', "/") } else { path.to_owned() }
}

fn write_files(root: &Path, files: &BTreeMap<String, String>) {
    for (file, text) in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().expect("a file is in a folder")).expect("the file's folder can be made");
        fs::write(path, text).expect("the file can be written");
    }
}

fn run_call(call: &Call, state: &mut ShapeState, sink: &RecordedSink, problems: &RefCell<Vec<String>>) {
    let scorer =
        RecordedScorer { requests: &call.requests, asked: Cell::new(0), score_free: call.score_free, problems };
    if let Some(messages) = &call.messages {
        sync_seen(state, messages);
    }
    let first = &call.inputs[0];
    let cuts = note_call(state, &call.ctx, &first.tool, &call.command, first.tool_call_id.as_deref());
    let mut blocks: Vec<ShapedBlock> = Vec::new();
    for (input, plain) in call.inputs.iter().zip(&call.plain) {
        match shape_block(input, &call.ctx, &scorer, state, &cuts, sink, call.holdout, plain.as_ref()) {
            Ok(block) => blocks.push(block),
            Err(error) => return problems.borrow_mut().push(format!("shape_block failed: {error:#}")),
        }
    }
    let mut outcomes: Vec<ShapeOutcome> = blocks.into_iter().map(|block| block.settle(state, &cuts)).collect();
    // Wall-clock time is not recorded.
    for outcome in &mut outcomes {
        outcome.stats.remove("spotlightMs");
    }

    let mut problems = problems.borrow_mut();
    if !problems.is_empty() {
        // The rest follows from a request or copy that already differs.
        return;
    }
    if scorer.asked.get() < call.requests.len() {
        problems.push(format!("{} requests, {} recorded", scorer.asked.get(), call.requests.len()));
    }
    for (i, (want, got)) in call.outcomes.iter().zip(&outcomes).enumerate() {
        let want = expected_outcome(want, &call.inputs[i].text, &got.text);
        let got = serde_json::to_value(got).expect("an outcome is plain data");
        for field in ["steps", "text", "stats", "inTokens", "outTokens", "capped", "textUrl", "lines"] {
            let found = difference(&json!({ field: want.get(field) }), &json!({ field: got.get(field) }));
            problems.extend(found.map(|found| format!("outcomes[{i}]{found}")));
        }
    }
    problems.extend(state_differences(&call.after, state));
}

/// The recorded outcome; where omp cut characters in half, without the halves and with the sizes that follow from that.
fn expected_outcome(recorded: &Value, input: &str, got: &str) -> Value {
    let mut want = recorded.clone();
    let text = recorded["text"].as_str().expect("an outcome has a text");
    if let Some((text, halves)) = without_halves(text, input) {
        let chars = recorded["stats"]["charsOut"].as_u64().expect("a cut text has its size recorded");
        want["text"] = json!(text);
        want["stats"]["charsOut"] = json!(chars - halves as u64);
        want["outTokens"] = json!(count_tokens(got));
    }
    want
}

fn state_differences(want: &After, got: &ShapeState) -> Vec<String> {
    let mut out = Vec::new();
    for (name, want, got) in
        [("hidden", &want.hidden, &got.hidden), ("names", &want.names, &got.names), ("words", &want.words, &got.words)]
    {
        out.extend(set_difference(want, got).map(|found| format!("after.{name}: {found}")));
    }
    match (&want.last_collapsed, &got.last_collapsed) {
        (Some(want), Some(got)) => {
            out.extend(set_difference(want, got).map(|found| format!("after.last_collapsed: {found}")));
        }
        (want, got) if want.is_some() != got.is_some() => {
            out.push(format!("after.last_collapsed: expected {}, got {}", presence(want), presence(got)));
        }
        _ => {}
    }
    // The order of a file's folds means nothing: they are sorted before each use that depends on it.
    let sorted = |folds: &mut dyn Iterator<Item = (&String, &Vec<(usize, usize)>)>| {
        let by_file: BTreeMap<String, BTreeSet<(usize, usize)>> =
            folds.map(|(file, spans)| (file.clone(), spans.iter().copied().collect())).collect();
        json!(by_file)
    };
    let want_folds = sorted(&mut want.folded.iter().map(|(file, spans)| (file, spans)));
    let got: BTreeMap<String, _> = got.folded.iter().map(|(file, spans)| (plain(file), spans.clone())).collect();
    let got_folds = sorted(&mut got.iter());
    out.extend(difference(&want_folds, &got_folds).map(|found| format!("after.folded{found}")));
    out
}

fn presence(set: &Option<BTreeSet<String>>) -> &'static str {
    if set.is_some() { "a set" } else { "none" }
}

macro_rules! session_tests {
    ($($test:ident)*) => {
        $(
            #[test]
            fn $test() {
                replay(&file_name(stringify!($test)));
            }
        )*

        #[test]
        fn every_session_file_has_a_test() {
            assert_all_tested("sessions", &[$(stringify!($test)),*]);
        }
    };
}

session_tests! {
    aligned_columns artifacts bash_limits bash_search blank cargo_test cat_many cat_numbered cat_python crlf
    data_read_window diff_large diff_renames diff_small emoji_limits emoji_long_line emoji_output_limits
    emoji_raw_limits emoji_report_limits exit_codes gates git_log grep_context han_limits hot_cluster
    instruction_docs jest_go_test json json_large_cat json_large_read jsonl last_collapsed long_context long_lines
    markdown_cat markdown_read numpy_and_cut_json page_back passages pictures print_and_test program_limits pytest
    raw_limits raw_wide read_flat read_go read_notices read_python read_python_named read_python_wide read_ranges
    read_rust read_steady read_typescript read_typescript_wide reask recovery_plain reports reprs score_free
    search_limits sed_ranges seen_braces seen_short seen_siblings seen_twice tables tabular threads two_inputs
    unanswered unicode_shapes uniform uniform_news uniform_wide
}
