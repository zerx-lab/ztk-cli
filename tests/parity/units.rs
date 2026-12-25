//! Calls single functions with recorded arguments. The `notes` of each file say how arguments and results are encoded.

use std::collections::BTreeMap;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use ztk::shape::align::{align_lines, line_index, match_line};
use ztk::shape::command::{
    is_data_path, is_doc_file, is_page_back, is_search, is_source_path, is_test_run, names_source, prints_files,
    read_targets, reads_only_data, runs_agent, runs_program, segments,
};
use ztk::shape::context::{build_call_context, call_command, call_summary};
use ztk::shape::lines::{identifiers, indent_of_first, is_marker, norm, pair_key, words};
use ztk::shape::selector::{LineRange, Selector, parse_sel, resolve_tail, split_path_and_sel};
use ztk::shape::state::Seen;
use ztk::shape::tokens::count_tokens;
use ztk::shape::trace::{encode_heat, encode_rank_part, heat_ranks, kept_ranges};
use ztk::shape::trace_unchanged;
use ztk::shape::view::{LineRun, SourcePeak, Span, file_spans, read_call, rebase_peaks, render_folds, run_span};
use ztk::shape::window::{
    DiffHeader, Passages, Window, WindowKnobs, diff_headers, fill_small_gaps, fold_dividers, frame_lines, is_diff,
    is_grid, keep_commit_headers, keep_headings, line_shape, peak_lines, rank_lines, score_order, table_of,
    table_structure, uniform_shape, witnessed_runs,
};
use ztk::types::{Message, Reason, ShapeInput};

use crate::compare::{difference, short, without_halves};
use crate::{assert_all_tested, fixtures};

/// Mismatches printed per module.
const SHOWN: usize = 10;

#[derive(Deserialize)]
struct Unit {
    vectors: Vec<Vector>,
}

#[derive(Deserialize)]
struct Vector {
    #[serde(rename = "fn")]
    function: String,
    args: Vec<Value>,
    result: Value,
}

fn load(module: &str) -> Vec<Vector> {
    let json = fs::read_to_string(fixtures("units").join(format!("{module}.json"))).expect("the unit file is readable");
    serde_json::from_str::<Unit>(&json).expect("the unit file has the recorded form").vectors
}

/// Runs `call` with every vector's function name and arguments and fails with the first [`SHOWN`] mismatches.
fn check(module: &str, vectors: &[Vector], call: impl Fn(&str, &[Value]) -> Value) {
    assert!(!vectors.is_empty(), "{module}: no vectors");
    let mut mismatches = Vec::new();
    for Vector { function, args, result } in vectors {
        let (got, found) = match catch_unwind(AssertUnwindSafe(|| call(function, args))) {
            Ok(got) => match difference(result, &got) {
                Some(found) => (short(&got), found),
                None => continue,
            },
            Err(_) => ("a panic".to_owned(), ": see the panic message above".to_owned()),
        };
        let args: Vec<String> = args.iter().map(short).collect();
        mismatches.push(format!(
            "{function}({})\n  expected {}\n  got      {got}\n  differs at result{found}",
            args.join(", "),
            short(result),
        ));
    }
    assert!(
        mismatches.is_empty(),
        "{module}: {} of {} vectors differ\n{}",
        mismatches.len(),
        vectors.len(),
        mismatches[..mismatches.len().min(SHOWN)].join("\n"),
    );
}

/// Argument `i`; an absent one reads as null.
fn arg<T: DeserializeOwned>(args: &[Value], i: usize) -> T {
    let value = args.get(i).cloned().unwrap_or_default();
    serde_json::from_value(value).unwrap_or_else(|error| panic!("argument {i}: {error}"))
}

fn unknown(function: &str) -> ! {
    panic!("no Rust function is known for {function}")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Peak {
    line: usize,
    head: usize,
    head_end: usize,
    score: f64,
}

impl From<Peak> for SourcePeak {
    fn from(Peak { line, head, head_end, score }: Peak) -> SourcePeak {
        SourcePeak { line, head, head_end, score }
    }
}

fn peak_json(peak: &SourcePeak) -> Value {
    json!({ "line": peak.line, "head": peak.head, "headEnd": peak.head_end, "score": peak.score })
}

fn source_peaks(peaks: Vec<Peak>) -> Vec<SourcePeak> {
    peaks.into_iter().map(SourcePeak::from).collect()
}

#[derive(Deserialize)]
struct Fold {
    from: usize,
    to: usize,
}

fn line_runs(folds: Vec<Fold>) -> Vec<LineRun> {
    folds.into_iter().map(|Fold { from, to }| LineRun { from, to }).collect()
}

#[derive(Deserialize)]
struct Header {
    start: usize,
    end: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Knobs {
    budget: usize,
    ctx: usize,
    head: usize,
    tail: usize,
    table: Vec<i64>,
    diff: Option<Vec<Option<Header>>>,
    pick: Option<Vec<bool>>,
    source: Option<Vec<Peak>>,
    passages: Option<PassageKnobs>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PassageKnobs {
    peaks: Vec<usize>,
    /// The lines for which omp's `named` function is true.
    named: Vec<usize>,
    preview_chars: Option<usize>,
}

#[derive(Deserialize)]
struct Chosen {
    why: Vec<Reason>,
    budget: usize,
    used: usize,
    last: Option<LastItem>,
}

#[derive(Deserialize)]
struct LastItem {
    item: usize,
    chars: usize,
}

fn window_json(window: &Window) -> Value {
    json!({
        "why": window.why,
        "budget": window.budget,
        "used": window.used,
        "last": window.last.map(|(item, chars)| json!({ "item": item, "chars": chars })),
    })
}

fn frame(args: &[Value]) -> Window {
    let width: Vec<usize> = arg(args, 0);
    let lines: Vec<String> = arg(args, 1);
    let skip: Vec<bool> = arg(args, 2);
    let scores: Vec<f64> = arg(args, 3);
    let knobs: Knobs = arg(args, 4);
    let diff: Option<Vec<Option<DiffHeader>>> = knobs.diff.map(|headers| {
        headers.into_iter().map(|header| header.map(|Header { start, end }| DiffHeader { start, end })).collect()
    });
    let source = knobs.source.map(source_peaks);
    let passages = knobs.passages.as_ref();
    let named = |i: usize| passages.is_some_and(|passages| passages.named.contains(&i));
    let knobs = WindowKnobs {
        budget: knobs.budget,
        ctx: knobs.ctx,
        head: knobs.head,
        tail: knobs.tail,
        table: &knobs.table,
        diff: diff.as_deref(),
        pick: knobs.pick.as_deref(),
        source: source.as_deref(),
        passages: passages.map(|passages| Passages {
            peaks: &passages.peaks,
            named: &named,
            preview_chars: passages.preview_chars,
        }),
    };
    frame_lines(&width, &lines, &skip, &scores, &knobs)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Range {
    start_line: usize,
    end_line: Option<usize>,
}

/// omp's `ParsedSelector`.
#[derive(Deserialize)]
struct Parsed {
    kind: String,
    #[serde(default)]
    ranges: Option<Vec<Range>>,
    #[serde(default)]
    raw: Option<bool>,
    #[serde(default)]
    count: Option<usize>,
}

impl From<Parsed> for Selector {
    fn from(parsed: Parsed) -> Selector {
        let ranges = parsed.ranges.unwrap_or_default();
        let ranges =
            ranges.into_iter().map(|range| LineRange { start: range.start_line, end: range.end_line }).collect();
        let raw = parsed.raw.unwrap_or(false);
        match parsed.kind.as_str() {
            "none" => Selector::None,
            "raw" => Selector::Raw,
            "conflicts" => Selector::Conflicts,
            "image" => Selector::Image,
            "lines" => Selector::Lines { ranges, raw },
            "tail" => Selector::Tail { count: parsed.count.expect("a tail has a count"), ranges, raw },
            kind => panic!("unknown selector kind {kind}"),
        }
    }
}

fn selector_json(selector: &Selector) -> Value {
    let list = |ranges: &[LineRange]| -> Vec<Value> {
        ranges.iter().map(|range| json!({ "startLine": range.start, "endLine": range.end })).collect()
    };
    // omp leaves an unset `raw`, and a tail's `ranges` when it stands alone, out.
    let set = |raw: bool| raw.then_some(true);
    match selector {
        Selector::None => json!({ "kind": "none" }),
        Selector::Raw => json!({ "kind": "raw" }),
        Selector::Conflicts => json!({ "kind": "conflicts" }),
        Selector::Image => json!({ "kind": "image" }),
        Selector::Lines { ranges, raw } => json!({ "kind": "lines", "ranges": list(ranges), "raw": set(*raw) }),
        Selector::Tail { count, ranges, raw } => json!({
            "kind": "tail",
            "count": count,
            "ranges": (!ranges.is_empty()).then(|| list(ranges)),
            "raw": set(*raw),
        }),
    }
}

#[test]
fn command() {
    check("command", &load("command"), |function, args| {
        let text: String = arg(args, 0);
        let text = text.as_str();
        match function {
            "segments" => json!(segments(text)),
            "printsFiles" => json!(prints_files(text)),
            "namesSource" => json!(names_source(text)),
            "readsOnlyData" => json!(reads_only_data(text)),
            "isTestRun" => json!(is_test_run(text)),
            "runsProgram" => json!(runs_program(text)),
            "runsAgent" => json!(runs_agent(text)),
            "isSearch" => json!(is_search(text)),
            "isPageBack" => json!(is_page_back(text)),
            "readTargets" => read_targets(text)
                .iter()
                .map(|target| {
                    json!({ "arg": target.arg, "numbered": target.numbered, "cds": target.cds, "ranges": target.ranges })
                })
                .collect(),
            "SOURCE_PATH" => json!(is_source_path(text)),
            "DOC_FILE" => json!(is_doc_file(text)),
            "DATA_EXT" => json!(is_data_path(text)),
            _ => unknown(function),
        }
    });
}

#[test]
fn lines() {
    check("lines", &load("lines"), |function, args| {
        if function == "indentOfFirst" {
            let lines: Vec<String> = arg(args, 0);
            let from: Option<usize> = arg(args, 1);
            let to: Option<usize> = arg(args, 2);
            return json!(indent_of_first(&lines, from.unwrap_or(0), to.unwrap_or(lines.len())));
        }
        let text: String = arg(args, 0);
        match function {
            "norm" => json!(norm(&text)),
            "MARKER" => json!(is_marker(&text)),
            "words" => json!(words(&text)),
            "identifiers" => json!(identifiers(&text)),
            "pairKey" => json!(pair_key(&text, &arg::<String>(args, 1))),
            _ => unknown(function),
        }
    });
}

#[test]
fn align() {
    check("align", &load("align"), |function, args| {
        let base: Vec<String> = arg(args, 0);
        let index = line_index(&base);
        match function {
            "lineIndex" => {
                index.into_iter().collect::<BTreeMap<_, _>>().into_iter().map(|entry| json!(entry)).collect()
            }
            "matchLine" => {
                let found = match_line(&base, &index, &arg::<String>(args, 1), arg(args, 2));
                found.map_or(json!(-1), |at| json!(at))
            }
            "alignLines" => json!(align_lines(&base, &arg::<Vec<String>>(args, 1), &index)),
            _ => unknown(function),
        }
    });
}

#[test]
fn view() {
    check("view", &load("view"), |function, args| match function {
        "rebasePeaks" => {
            let mut peaks = source_peaks(arg(args, 0));
            rebase_peaks(&mut peaks, &line_runs(arg(args, 1)), arg(args, 2));
            peaks.iter().map(peak_json).collect()
        }
        "readCall" => json!(read_call(&arg::<String>(args, 0), arg(args, 1), arg(args, 2))),
        "runSpan" => json!(run_span(&arg::<Vec<Span>>(args, 0), arg(args, 1), arg(args, 2))),
        "fileSpans" => json!(file_spans(arg(args, 0), arg(args, 1))),
        "renderFolds" => {
            let content: Vec<String> = arg(args, 0);
            let shown: Vec<String> = arg(args, 1);
            let view = render_folds(&content, &shown, arg(args, 2), &line_runs(arg(args, 3)), arg(args, 4));
            let peaks: Option<Vec<Value>> = view.peaks.map(|peaks| peaks.iter().map(peak_json).collect());
            json!({ "lines": view.lines, "spans": view.spans, "peaks": peaks, "scores": view.scores })
        }
        _ => unknown(function),
    });
}

#[test]
fn window() {
    check("window", &load("window"), |function, args| match function {
        "witnessedRuns" => {
            let lines: Vec<String> = arg(args, 0);
            let seen: Vec<Seen> = arg(args, 1);
            let keep: Option<Vec<bool>> = arg(args, 3);
            json!(witnessed_runs(&lines, &seen.iter().collect::<Vec<_>>(), arg(args, 2), keep.as_deref()))
        }
        "scoreOrder" => json!(score_order(&arg::<Vec<Option<f64>>>(args, 0))),
        "rankLines" => {
            let ranked = rank_lines(&arg::<Vec<String>>(args, 0), &arg::<Vec<Option<f64>>>(args, 1));
            json!({ "density": ranked.density, "order": ranked.order })
        }
        "peakLines" => {
            let lines: Vec<String> = arg(args, 0);
            let skip: Option<Vec<bool>> = arg(args, 1);
            let spot: Vec<Option<f64>> = arg(args, 2);
            json!(peak_lines(&lines, skip.as_deref(), &spot, &arg::<Vec<usize>>(args, 3)))
        }
        "tableOf" => json!(table_of(&arg::<Vec<String>>(args, 0))),
        "tableStructure" => json!(table_structure(&arg::<Vec<i64>>(args, 0), arg(args, 1))),
        "diffHeaders" => {
            let mut witnessed: Vec<bool> = arg(args, 1);
            let headers = diff_headers(&arg::<Vec<String>>(args, 0), &mut witnessed).map(|headers| {
                let header = |header: Option<DiffHeader>| header.map(|h| json!({ "start": h.start, "end": h.end }));
                headers.into_iter().map(header).collect::<Vec<_>>()
            });
            json!({ "headers": headers, "witnessed": witnessed })
        }
        "frameLines" => window_json(&frame(args)),
        "fillSmallGaps" => {
            let mut why: Vec<Option<Reason>> = arg(args, 1);
            fill_small_gaps(&arg::<Vec<usize>>(args, 0), &mut why);
            json!(why)
        }
        "keepHeadings" => {
            let mut why: Vec<Option<Reason>> = arg(args, 1);
            keep_headings(&arg::<Vec<String>>(args, 0), &mut why);
            json!(why)
        }
        "keepCommitHeaders" => {
            let mut why: Vec<Option<Reason>> = arg(args, 1);
            keep_commit_headers(&arg::<Vec<String>>(args, 0), &mut why);
            json!(why)
        }
        "foldDividers" => {
            let Chosen { why, budget, used, last } = arg(args, 0);
            let last = last.map(|LastItem { item, chars }| (item, chars));
            let mut window = Window { why, budget, used, last };
            fold_dividers(&mut window, &arg::<Vec<String>>(args, 1));
            window_json(&window)
        }
        "lineShape" => json!(line_shape(&arg::<String>(args, 0))),
        "uniformShape" => {
            let uniform = uniform_shape(&arg::<Vec<String>>(args, 0), &arg::<Vec<bool>>(args, 1));
            json!(uniform.map(|u| json!({ "shapes": u.shapes, "differs": u.differs, "edges": u.edges })))
        }
        "isDiff" => json!(is_diff(&arg::<Vec<String>>(args, 0))),
        "isGrid" => json!(is_grid(&arg::<Vec<String>>(args, 0))),
        _ => unknown(function),
    });
}

#[test]
fn context() {
    let mut vectors = load("context");
    for vector in &mut vectors {
        // Recorded as null, but undefined in omp: `JSON.stringify` leaves the field out.
        if let [Value::String(tool), Value::Object(fields)] = &mut vector.args[..]
            && tool == "odd"
        {
            fields.shift_remove("a");
        }
        if vector.function == "buildCallContext" {
            let input = json!(vector.args).to_string();
            for field in ["task", "said"] {
                let text = vector.result[field].as_str().expect("a context has this text");
                if let Some((text, _)) = without_halves(text, &input) {
                    vector.result[field] = json!(text);
                }
            }
        }
    }
    check("context", &vectors, |function, args| match function {
        "buildCallContext" => {
            let messages: Vec<Message> = arg(args, 0);
            let intent: Option<String> = arg(args, 3);
            json!(build_call_context(&messages, &arg::<String>(args, 1), &arg::<String>(args, 2), intent.as_deref()))
        }
        "callSummary" => json!(call_summary(&arg::<String>(args, 0), &arg::<Value>(args, 1))),
        "callCommand" => json!(call_command(&arg::<String>(args, 0), &arg::<Value>(args, 1))),
        _ => unknown(function),
    });
}

#[test]
fn selector() {
    let mut vectors = load("selector");
    // The port has no `foldListColons: false`: nothing in shaping asks for it.
    vectors.retain(|vector| vector.function != "splitPathAndSel" || vector.args.len() == 1);
    check("selector", &vectors, |function, args| match function {
        "splitPathAndSel" => {
            let target: String = arg(args, 0);
            let (path, sel) = split_path_and_sel(&target);
            json!({ "path": path, "sel": sel })
        }
        "parseSel" => match parse_sel(arg::<Option<String>>(args, 0).as_deref()) {
            Ok(selector) => selector_json(&selector),
            Err(error) => json!({ "error": error.to_string() }),
        },
        "isRawSelector" => json!(Selector::from(arg::<Parsed>(args, 0)).is_raw()),
        "resolveTailSelector" => selector_json(&resolve_tail(arg::<Parsed>(args, 0).into(), arg(args, 1))),
        _ => unknown(function),
    });
}

#[test]
fn trace() {
    let mut vectors = load("trace");
    for vector in vectors.iter_mut().filter(|vector| vector.function == "heatRanks") {
        // omp ranks from 0 to 1 and rounds to a digit when it encodes; the port keeps only the digit.
        for rank in vector.result.as_array_mut().expect("ranks are a list") {
            if let Some(share) = rank.as_f64() {
                *rank = json!((share * 9.0 + 0.5).floor());
            }
        }
    }
    check("trace", &vectors, |function, args| match function {
        "heatRanks" => json!(heat_ranks(&arg::<Vec<Option<f64>>>(args, 0))),
        "encodeHeat" => {
            let scores: Vec<Option<f64>> = arg(args, 0);
            json!(encode_heat(&scores, arg::<Option<usize>>(args, 1).unwrap_or(scores.len())))
        }
        "keptRanges" => json!(kept_ranges(&arg::<Vec<bool>>(args, 0))),
        "encodeRankPart" => json!(encode_rank_part(&arg::<Vec<f64>>(args, 0), arg(args, 1))),
        "traceUnchanged" => json!(trace_unchanged(&arg::<ShapeInput>(args, 0), &arg::<String>(args, 1))),
        _ => unknown(function),
    });
}

#[test]
fn tokens() {
    check("tokens", &load("tokens"), |function, args| match function {
        "countTokens" => json!(count_tokens(&arg::<String>(args, 0))),
        _ => unknown(function),
    });
}

#[test]
fn every_unit_file_has_a_test() {
    let tests = ["command", "lines", "align", "view", "window", "context", "selector", "trace", "tokens"];
    assert_all_tested("units", &tests);
}
