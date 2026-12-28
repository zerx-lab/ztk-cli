//! Port of `shape/shape.ts`: decides whether a result is cut, runs the steps, and traces every line.

pub mod align;
pub mod command;
pub mod compact;
pub mod context;
pub mod docs;
pub mod dumps;
pub mod lines;
pub mod one_run;
pub mod outline;
pub mod run;
pub mod selector;
pub mod state;
pub mod test_runs;
pub mod tokens;
pub mod trace;
pub mod view;
pub mod window;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;

use crate::text::{is_blank, len16, slice16, trim};
use crate::types::{
    CallContext, MapEntry, Plain, Rank, ReadWindow, Reason, Scorer, ShapeInput, ShapeOutcome, ShapedLines, Sink, Stats,
};
use align::{line_index, match_line};
use command::{
    is_page_back, is_search, is_source_path, is_test_run, names_source, prints_files, runs_agent, runs_program,
};
use docs::{fold_bash_docs, fold_read_doc};
use dumps::{shape_dump_output, shape_dump_read};
use lines::{AGAIN_CHARS, WITNESS_CHARS, indent_of_first, is_marker, js_regex, norm, words};
use outline::{outline_bash, outline_read, settle_fold_recovery, track_read_recovery};
use run::{Origin, RankCut, Recovery, Run, aligned_to, bump, head_tail, note_rank, note_why, score_lines};
use selector::{Selector, parse_sel, split_path_and_sel};
use state::{CallCuts, ShapeState, note_shown};
use test_runs::shape_test_run;
use tokens::count_tokens;
use view::{SourcePeak, Span, View, file_spans, run_span};
use window::{
    DENSITY_PARTS, Passages, UniformShape, WindowKnobs, best_lines, diff_headers, fill_small_gaps, fold_dividers,
    frame_lines, is_commit, is_diff, is_grid, keep_commit_headers, keep_headings, line_shape, peak_lines, rank_lines,
    table_of, table_structure, uniform_shape, witnessed_runs,
};

/// A cut that saves fewer tokens is dropped.
pub const MIN_SAVED_TOKENS: usize = 100;
/// The same for a window or outline of a `read`: small cuts there trigger re-reads.
const READ_MIN_SAVED_TOKENS: usize = 250;

/// Shortest run of already-seen lines that collapses.
const SEEN_RUN: usize = 4;
/// The same in a short result of a generic tool.
const SHORT_SEEN_RUN: usize = 3;
/// Characters a seen marker must save.
const SEEN_MARGIN: usize = 80;
/// A word of the intent names a line when at most this many lines hold it.
const INTENT_LINES: usize = 6;
/// A result holding this many lines that a cut hid before is the agent asking again.
const REASK_LINES: usize = 3;

/// A result over `VALVE_OVER` characters is cut to about `WINDOW_BUDGET`.
const VALVE_OVER: usize = 3_900;
const WINDOW_BUDGET: usize = 3_000;
const SEARCH_VALVE_OVER: usize = 2_600;
const SEARCH_WINDOW_BUDGET: usize = 2_000;
/// Output of the agent's own programs triggers the valve only past this multiple.
const PROGRAM_SCALE: usize = 2;

/// Largest result left whole for what it is: source reads, reports, edits, threads, diffs, re-asks, `:raw` reads.
const EXEMPT_MAX: usize = 12_000;
/// Largest source read shown whole.
const READ_WHOLE: usize = 3_000;
/// Largest outlined read that is not cut again.
const OUTLINE_WHOLE: usize = 9_000;
/// Largest Markdown read shown whole.
const DOC_WHOLE: usize = 6_000;
/// A result of a generic tool within both limits is only checked for lines already seen.
const SHORT_CHARS: usize = 3_900;
const SHORT_LINES: usize = 40;

/// A line longer than `MAX_LINE` keeps `LINE_KEEP` characters and a marker of about `LINE_MARKER`.
const MAX_LINE: usize = 400;
const LINE_KEEP: usize = 280;
const LINE_MARKER: usize = 36;
/// End of a capped Git header that always stays: the file name.
const HEADER_TAIL: usize = 256;

/// Stands for the saved copy's address until the copy is written. A capped outcome keeps it, as nothing is saved.
const PENDING_COPY: &str = "\0spotlight-copy\0";
/// What the savings gate counts [`PENDING_COPY`] as.
const COUNTED_COPY: &str = "local://100.log";

/// Schemes shown whole on first read: text the agent or its subagents wrote, and instructions.
const WHOLE_SCHEMES: [&str; 4] = ["agent", "local", "skill", "rule"];
const INSTRUCTION_DOCS: [&str; 5] = ["AGENTS.md", "CLAUDE.md", "GEMINI.md", "SKILL.md", "CONTRIBUTING.md"];
const MARKDOWN_EXTENSIONS: [&str; 6] = ["md", "markdown", "mdx", "mdc", "mkd", "mdown"];

/// A numpy scalar's repr (`np.float64(103.6)`), printed as its number.
static NP_SCALAR: LazyLock<Regex> = LazyLock::new(|| js_regex(r"np\.(?:float|int|uint)\d*\(([-+0-9.e]+|nan|inf)\)"));
/// The verbatim-copy pointer that ends a compaction header; void once the result is cut again.
static VERBATIM: LazyLock<Regex> = LazyLock::new(|| js_regex(r"[;,]\s*verbatim(?: copy)?: \S+\]$"));
/// A Git rename or copy line, after any read prefix.
static MOVED: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^(?:\d+\|)?(?:rename|copy) (from|to) "));

/// A gap or seen marker: it stands for a hidden run in the trace, not for a line.
static GAP: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^\s*(?:… \[|↺ :\d+-\d+\b)"));
static GAP_SEEN: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"^\s*↺ :(\d+)-(\d+)(?: \(\d+ commits?: [^\n\r\x{2028}\x{2029}]*\))?$"));
static GAP_BARE: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"^\s*… \[(?:lines )?(\d+)-(\d+)\](?: \(\d+ commits?: [^\n\r\x{2028}\x{2029}]*\))?$"));
static GAP_COUNT: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^\s*… \[(\d+) (?:lines?|rows)\b"));
static GAP_NAMED: LazyLock<Regex> = LazyLock::new(|| js_regex(r"read (\S+):(\d+)-(\d+)\]$"));

/// Tools with steps of their own.
pub fn shapes_itself(tool: &str) -> bool {
    matches!(tool, "read" | "bash" | "eval")
}

fn is_search_tool(tool: &str) -> bool {
    matches!(tool, "grep" | "find" | "glob")
}

/// `n.toLocaleString("en-US")`.
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn clip(s: &str, max: usize) -> Cow<'_, str> {
    if len16(s) > max { Cow::Owned(format!("{}…", slice16(s, 0, max))) } else { Cow::Borrowed(s) }
}

/// Line `i`, longer than [`MAX_LINE`], cut to [`LINE_KEEP`] characters with its number `at` in the gap. A Git header
/// keeps its file name, and a rename or copy also the directory that changed, behind a gap of its own.
fn cap_line(lines: &[String], i: usize, at: usize, git_header: bool) -> String {
    let line = lines[i].as_str();
    let marker = |n: usize| {
        if n == 0 { String::new() } else { format!(" …[+{} chars: line {at}]", grouped(n)) }
    };
    let len = len16(line);
    let gap = len - LINE_KEEP;
    if !git_header {
        return [slice16(line, 0, LINE_KEEP), &marker(gap)].concat();
    }

    let units: Vec<u16> = line.encode_utf16().collect();
    let slash = |last: usize| units[..=last].iter().rposition(|&u| u == u16::from(b'/')).unwrap_or(0);
    let tail = slash(len - 1).max(len - HEADER_TAIL);
    let head = tail - gap;
    if let Some(moved) = MOVED.captures(line) {
        let other = if &moved[1] == "from" { lines.get(i + 1) } else { i.checked_sub(1).map(|i| &lines[i]) };
        if let Some(other) = other.filter(|other| !other.is_empty()) {
            let other: Vec<u16> = other.encode_utf16().collect();
            let same = units[head..].iter().rev().zip(other.iter().rev()).take_while(|(a, b)| a == b).count();
            let last = len - 1 - same;
            let prefix = moved[0].len() - 1;
            let room = head.saturating_sub(prefix + LINE_MARKER);
            if last >= head && last < tail && room > 0 {
                // The gap would swallow the last difference: spend the head on its directory, less the second marker.
                let start = slash(last).max(last + 1 - room).min(tail - room);
                let end = start + room;
                return [
                    slice16(line, 0, prefix),
                    &marker(start - prefix),
                    slice16(line, start, end),
                    &marker(tail - end),
                    slice16(line, tail, len),
                ]
                .concat();
            }
        }
    }
    [slice16(line, 0, head), &marker(gap), slice16(line, tail, len)].concat()
}

fn has_scheme(target: &str, schemes: &[&str]) -> bool {
    target.split_once("://").is_some_and(|(scheme, _)| schemes.iter().any(|s| scheme.eq_ignore_ascii_case(s)))
}

/// A `read` of one pull request or issue (`pr://7`, `issue://owner/repo/7?comments=0`), not a listing or a PR's diff.
fn is_thread_read(target: &str) -> bool {
    if !has_scheme(target, &["pr", "issue"]) {
        return false;
    }
    let rest = target.split_once("://").map_or("", |(_, rest)| rest);
    let (page, query) = rest.split_at(rest.find(['?', '#']).unwrap_or(rest.len()));
    let (dir, number) = page.rsplit_once('/').unwrap_or(("", page));
    let dir = dir.as_bytes();
    let of_diff = dir.len() >= 4 && dir[dir.len() - 4..].eq_ignore_ascii_case(b"diff");
    !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
        && !of_diff
        && !query.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
}

/// omp's `getLanguageFromPath(file) === "markdown"`.
fn is_markdown_path(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file).to_lowercase();
    if name.starts_with(".env.") || name.starts_with("dockerfile.") {
        return false;
    }
    let extension = file.rsplit_once('.').map_or(file, |(_, extension)| extension).to_lowercase();
    MARKDOWN_EXTENSIONS.contains(&extension.as_str())
}

/// The text before and after a read's shown lines, when the text holds them in one block.
fn locate<'t>(text: &'t str, read: &ReadWindow) -> Option<(&'t str, &'t str)> {
    if read.shown.is_empty() {
        return None;
    }
    let block = read.shown.join("\n");
    let at = text.find(&block)?;
    Some((&text[..at], &text[at + block.len()..]))
}

/// A `:raw` read too wide to show whole: its first whole lines, exactly as read, and a note naming the next range.
fn truncate_raw(input: &ShapeInput) -> Option<String> {
    let target = trim(input.path.as_deref().unwrap_or_default());
    if len16(&input.text) <= EXEMPT_MAX || !input.text.contains('\n') || has_scheme(target, &["http", "https"]) {
        return None;
    }
    let block = input.read.as_ref().and_then(|read| Some((read, locate(&input.text, read)?)));
    let (before, after, lines): (&str, &str, Vec<&str>) = match block {
        Some((read, (before, after))) => (before, after, read.shown.iter().map(String::as_str).collect()),
        None => ("", "", input.text.split('\n').collect()),
    };
    // The end of the longest run of whole lines from `from` that fits, at least one line.
    let fit = |from: usize| {
        let mut end = from + 1;
        let mut chars = len16(lines[from]);
        while let Some(line) = lines.get(end) {
            chars += 1 + len16(line);
            if chars > EXEMPT_MAX {
                break;
            }
            end += 1;
        }
        end
    };
    let shown = fit(0);
    if shown == lines.len() {
        return None;
    }
    let first = input.read.as_ref().map_or(1, |read| read.first_line);
    let (file, _) = split_path_and_sel(target);
    Some(format!(
        "{before}{}\n[:raw truncated at {EXEMPT_MAX} chars: lines {first}-{} of {first}-{} shown verbatim. \
         Read on with {file}:{}-{}:raw.]{after}",
        lines[..shown].join("\n"),
        (first + shown).saturating_sub(1),
        (first + lines.len()).saturating_sub(1),
        first + shown,
        (first + fit(shown)).saturating_sub(1),
    ))
}

/// Whether a result is kept whole on first read and only collapsed as seen on repeat.
fn is_seen_only_read(input: &ShapeInput) -> bool {
    let target = input.path.as_deref().unwrap_or_default();
    if has_scheme(target, &WHOLE_SCHEMES) {
        return true;
    }
    if input.tool != "read" {
        return false;
    }
    let (file, _) = split_path_and_sel(trim(target));
    let name = file.rsplit('/').next().unwrap_or_default();
    INSTRUCTION_DOCS.iter().any(|doc| name.eq_ignore_ascii_case(doc))
}

/// Whether a `read` is shown whole for its size: Markdown, or line ranges that all end. Open-ended ranges page the
/// file and are shaped.
fn is_whole_read(input: &ShapeInput) -> bool {
    if input.tool != "read" {
        return false;
    }
    let (file, sel) = split_path_and_sel(trim(input.path.as_deref().unwrap_or_default()));
    let chars = len16(&input.text);
    if is_markdown_path(&file) {
        return chars <= DOC_WHOLE;
    }
    if chars > READ_WHOLE {
        return false;
    }
    match parse_sel(sel.as_deref()) {
        Ok(Selector::Tail { ranges, .. } | Selector::Lines { ranges, .. }) => ranges.iter().all(|r| r.end.is_some()),
        _ => false,
    }
}

/// The text being shaped: the whole result, or the block of a read's file lines inside it.
struct Subject<'a> {
    before: &'a str,
    after: &'a str,
    lines: &'a [String],
    spans: Option<Vec<Span>>,
}

/// What the base layers made of a subject.
struct Base<'a> {
    lines: Cow<'a, [String]>,
    spans: Option<Vec<Span>>,
    peaks: Option<Vec<SourcePeak>>,
    scores: Option<Vec<Option<f64>>>,
    steps: Vec<&'static str>,
    /// A read of folded code, shown whole.
    recovery: bool,
}

impl<'a> Base<'a> {
    fn unchanged(lines: &'a [String], spans: Option<Vec<Span>>, recovery: bool) -> Self {
        Base { lines: Cow::Borrowed(lines), spans, peaks: None, scores: None, steps: Vec::new(), recovery }
    }

    fn changed(view: View, steps: Vec<&'static str>, recovery: bool) -> Self {
        let View { lines, spans, peaks, scores } = view;
        Base { lines: Cow::Owned(lines), spans, peaks, scores, steps, recovery }
    }
}

/// The base layers: code outlined, docs folded, test runs cut to failures; anything else down the dump path.
fn base_layers<'a>(run: &mut Run, lines: &'a [String], spans: Option<Vec<Span>>) -> anyhow::Result<Base<'a>> {
    let input = run.input;
    if let Some(read) = &input.read {
        let mut recovery = false;
        if is_source_path(&read.path) {
            let outlined = outline_read(run, READ_WHOLE);
            if let Some(view) = outlined.view {
                return Ok(Base::changed(view, vec!["outline"], false));
            }
            recovery = outlined.recovery;
        }
        if let Some(view) = fold_read_doc(run) {
            return Ok(Base::changed(view, vec!["docs"], recovery));
        }
        if let Some(view) = shape_dump_read(run)? {
            return Ok(Base::changed(view, vec!["dump"], recovery));
        }
        return Ok(Base::unchanged(lines, spans, recovery));
    }

    let mut text = Cow::Borrowed(input.text.as_str());
    let mut steps = Vec::new();
    let mut recovery = false;
    let mut peaks: Option<Vec<SourcePeak>> = None;
    let mut scores: Option<Vec<Option<f64>>> = None;
    if input.tool == "bash" {
        let code = outline_bash(run, &text);
        recovery = code.recovery;
        if let Some(outlined) = code.text {
            text = Cow::Owned(outlined);
            peaks = code.peaks;
            scores = code.scores;
            steps.push("outline");
        }
        // The outline's scores hold only for the outline's own lines.
        if let Some(folded) = fold_bash_docs(run, &text, peaks.as_mut()) {
            scores = scores.filter(|_| folded == text);
            text = Cow::Owned(folded);
            steps.push("docs");
        }
        if is_test_run(input.command.as_deref().unwrap_or_default())
            && let Some(tests) = shape_test_run(run, &text, peaks.as_mut())?
        {
            scores = scores.filter(|_| tests == text);
            text = Cow::Owned(tests);
            steps.push("tests");
        }
    }
    if steps.is_empty()
        && let Some(dump) = shape_dump_output(run, &text)?
    {
        text = Cow::Owned(dump);
        steps.push("dump");
    }
    if steps.is_empty() {
        return Ok(Base::unchanged(lines, spans, recovery));
    }
    let view = View { lines: split_lines(&text), spans: None, peaks, scores };
    Ok(Base::changed(view, steps, recovery))
}

fn split_lines(text: &str) -> Vec<String> {
    text.split('\n').map(str::to_owned).collect()
}

/// What a hidden run of `git log` output holds of whole commits, or "" when it holds no commit line: a marker naming
/// them says that no commit vanished without trace.
fn commit_note(lines: &[String]) -> String {
    let is_header = |line: &str| {
        line.split_once(':').is_some_and(|(name, _)| {
            name.starts_with(|c: char| c.is_ascii_uppercase()) && name.bytes().all(|b| b.is_ascii_alphabetic())
        })
    };
    let mut commits: Vec<(&str, Option<&str>)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if !is_commit(line) {
            continue;
        }
        let subject = lines[i + 1..].iter().find(|l| !is_blank(l) && !is_header(l)).filter(|l| !is_commit(l));
        commits.push((slice16(line, 7, 14), subject.map(|l| trim(l))));
    }
    if commits.is_empty() {
        return String::new();
    }
    let named: Vec<Cow<str>> = commits
        .iter()
        .take(12)
        .map(|&(hash, subject)| match subject {
            Some(subject) if commits.len() <= 4 => Cow::Owned(format!("{hash} \"{}\"", clip(subject, 50))),
            _ => Cow::Borrowed(hash),
        })
        .collect();
    let count = if commits.len() == 1 { "1 commit".to_owned() } else { format!("{} commits", commits.len()) };
    let more = if commits.len() > 12 { ", …" } else { "" };
    format!(" ({count}: {}{more})", named.join(", "))
}

/// What a marker stands for.
#[derive(Clone, Copy)]
enum Gap<'a> {
    Seen,
    Hidden,
    /// Hidden rows of compacted data, with the address to read them at: beside such rows a bare range reads as data.
    Data(&'a str),
}

/// The lines a cut works on, and how its markers number them.
struct Rows<'a> {
    read: Option<&'a ReadWindow>,
    lines: &'a [String],
    spans: Option<&'a [Span]>,
}

impl Rows<'_> {
    /// File (or saved-copy) line numbers of the run `i..j`.
    fn numbers(&self, i: usize, j: usize) -> (usize, usize) {
        self.spans.and_then(|spans| run_span(spans, i, j)).unwrap_or((i + 1, j))
    }

    fn marker(&self, i: usize, j: usize, gap: Gap) -> String {
        let (a, z) = self.numbers(i, j);
        let indent = match self.read {
            None => "",
            Some(read) if self.spans.is_some() => {
                let to = (z + 1).saturating_sub(read.first_line).min(read.lines.len());
                indent_of_first(&read.lines, a.saturating_sub(read.first_line).min(to), to)
            }
            Some(_) => indent_of_first(self.lines, i, j),
        };
        match gap {
            Gap::Data(url) => format!("{indent}… [{} lines: read {url}:{a}-{z}]", j - i),
            Gap::Seen => format!("{indent}↺ :{a}-{z}{}", commit_note(&self.lines[i..j])),
            Gap::Hidden => format!("{indent}… [{a}-{z}]{}", commit_note(&self.lines[i..j])),
        }
    }
}

/// Lines the call's intent names: those holding a word of it that few lines hold, and the first and last lines of a
/// word too common to name one, as sorted output has the latest at an end.
fn intent_lines(intent: &str, lines: &[String], table: &[i64]) -> Vec<bool> {
    let mut named = vec![false; lines.len()];
    let asked = words(intent);
    if asked.is_empty() {
        return named;
    }
    let mut hits: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, line) in lines.iter().enumerate() {
        if is_marker(line) || table_structure(table, i) {
            continue;
        }
        for word in words(line) {
            if let Some(word) = asked.get(&word) {
                hits.entry(word).or_default().push(i);
            }
        }
    }
    for at in hits.values() {
        if at.len() > INTENT_LINES {
            named[at[0]] = true;
            named[at[at.len() - 1]] = true;
        } else {
            for &i in at {
                named[i] = true;
            }
        }
    }
    named
}

/// Lines no seen-collapse hides: for command output, its last line, which says how the run ended.
fn seen_keeps(read: Option<&ReadWindow>, lines: &[String]) -> Vec<bool> {
    let mut keep = vec![false; lines.len()];
    if read.is_none()
        && let Some(last) = lines.iter().rposition(|line| !is_blank(line) && !is_marker(line))
    {
        keep[last] = true;
    }
    keep
}

/// Runs of already-seen lines that save more than their marker costs.
fn paying_runs(run: &Run, rows: &Rows, min_run: usize, keep: &[bool]) -> Vec<bool> {
    let seen = [&run.state.context.seen, &run.state.provisional, run.wrote];
    let mut mask = witnessed_runs(rows.lines, &seen, min_run, Some(keep));
    let mut i = 0;
    while i < mask.len() {
        if !mask[i] {
            i += 1;
            continue;
        }
        let mut j = i;
        let mut chars = 0;
        while j < mask.len() && mask[j] {
            chars += len16(&rows.lines[j]) + 1;
            j += 1;
        }
        if chars < len16(&rows.marker(i, j, Gap::Seen)) + 1 + SEEN_MARGIN {
            mask[i..j].fill(false);
        }
        i = j;
    }
    mask
}

/// Whether enough of these distinct lines recur to identify an intentional re-read.
fn overlaps<'s>(
    mut candidate: impl ExactSizeIterator<Item = &'s String>,
    previous: &BTreeSet<String>,
    share: f64,
) -> bool {
    let size = candidate.len();
    let required = REASK_LINES.max((size as f64 * share).ceil() as usize);
    if size.min(previous.len()) < required {
        return false;
    }
    let mut matches = 0;
    candidate.any(|line| {
        matches += usize::from(previous.contains(line));
        matches >= required
    })
}

/// Whether these lines hold enough of those a cut hid before for the agent to be asking again.
pub fn asks_again(lines: &[String], state: &ShapeState) -> bool {
    if state.hidden.is_empty() {
        return false;
    }
    let keys: HashSet<String> = lines.iter().map(|l| norm(l)).filter(|key| len16(key) >= AGAIN_CHARS).collect();
    overlaps(keys.iter(), &state.hidden, 0.2)
}

/// An undecided line shows, as the base layers left it.
fn shows(reason: Option<Reason>) -> bool {
    reason.is_none_or(Reason::shows)
}

/// The line that closes a uniform cut: how many hidden lines have each shape, and which lines differ.
fn uniform_note(uniform: &UniformShape, rows: &Rows, why: &[Option<Reason>], witnessed: &[bool]) -> Option<String> {
    let mut hidden = vec![0; uniform.shapes.len()];
    let mut differ_hidden = 0;
    let mut differ: Vec<usize> = Vec::new();
    for (i, line) in rows.lines.iter().enumerate() {
        if uniform.differs[i] {
            differ.push(i);
        }
        if shows(why[i]) || witnessed[i] || is_blank(line) || is_marker(line) {
            continue;
        }
        let shape = line_shape(line);
        if let Some(at) = uniform.shapes.iter().position(|s| *s == shape) {
            hidden[at] += 1;
        } else if uniform.differs[i] {
            differ_hidden += 1;
        }
    }
    let listed: Vec<String> = uniform
        .shapes
        .iter()
        .zip(&hidden)
        .filter(|&(_, &n)| n > 0)
        .map(|(shape, &n)| format!("{} match \"{}\"", grouped(n), clip(shape, 200)))
        .collect();
    if listed.is_empty() {
        return None;
    }
    let differs = if differ.is_empty() {
        "none differ".to_owned()
    } else {
        let which = if differ.len() <= 3 {
            let at: Vec<String> = differ.iter().map(|&i| rows.numbers(i, i + 1).0.to_string()).collect();
            format!(" ({} {})", if differ.len() == 1 { "line" } else { "lines" }, at.join(", "))
        } else {
            differing_kinds(rows.lines, &differ)
        };
        let shown = if differ_hidden > 0 {
            format!("{} of them hidden", grouped(differ_hidden))
        } else if differ.len() == 1 {
            "shown".to_owned()
        } else {
            "all shown".to_owned()
        };
        let verb = if differ.len() == 1 { "line differs" } else { "lines differ" };
        format!("{} {verb}{which}, {shown}", grouped(differ.len()))
    };
    Some(format!("[uniform: hidden lines: {} (N: any number); {differs}]", listed.join(", ")))
}

/// The differing lines counted by shape, or "" when they have more than three.
fn differing_kinds(lines: &[String], differ: &[usize]) -> String {
    let mut kinds: Vec<(String, usize)> = Vec::new();
    for &i in differ {
        let shape = line_shape(&lines[i]);
        if let Some(kind) = kinds.iter_mut().find(|(s, _)| *s == shape) {
            kind.1 += 1;
        } else if kinds.len() == 3 {
            return String::new();
        } else {
            kinds.push((shape, 1));
        }
    }
    let listed: Vec<String> =
        kinds.iter().map(|(shape, n)| format!("{} like \"{}\"", grouped(*n), clip(shape, 80))).collect();
    format!(" ({})", listed.join(", "))
}

/// The base layers, then the valve: paying runs of already-seen lines collapse, long lines are capped, and a result
/// over the valve is cut to its window. Returns the new text and its steps, or `None` when no step changed it.
/// `short` skips the base layers, the line cap and the window.
fn shape_subject(
    run: &mut Run,
    subject: &[String],
    spans: Option<Vec<Span>>,
    preview_chars: usize,
    short: bool,
) -> anyhow::Result<Option<(String, Vec<&'static str>)>> {
    let input = run.input;
    let state = run.state;
    let read = input.read.as_ref();
    let tool = input.tool.as_str();
    let command = input.command.as_deref().unwrap_or_default();

    let base = if short { Base::unchanged(subject, spans, false) } else { base_layers(run, subject, spans)? };
    let Base { lines: original, spans, peaks: source_peaks, scores: view_scores, mut steps, recovery } = base;
    // A full rerun also brings back previously hidden lines. Only narrow results qualify by content.
    if recovery || (len16(&input.text) <= EXEMPT_MAX && asks_again(subject, state)) {
        bump(run, "reasks", 1);
        return Ok(None);
    }

    let mut lines = Cow::Borrowed(&original[..]);
    if !short && tool != "read" && original.iter().any(|l| NP_SCALAR.is_match(l)) {
        lines = Cow::Owned(original.iter().map(|l| NP_SCALAR.replace_all(l, "${1}").into_owned()).collect());
    }
    let n = lines.len();
    let keep = seen_keeps(read, &lines);
    let rows = Rows { read, lines: &lines, spans: spans.as_deref() };
    let mut witnessed = paying_runs(run, &rows, if short { SHORT_SEEN_RUN } else { SEEN_RUN }, &keep);
    if short && !witnessed.contains(&true) {
        return Ok(None);
    }
    // A file header seen before counts again when new changes under it need it, before the exemption is tested.
    let raw: &[String] = match read {
        Some(read) => &read.lines,
        None => &lines,
    };
    let diff = is_diff(raw);
    let headers = diff_headers(if steps.is_empty() { raw } else { &lines }, &mut witnessed);

    let mut lengths: Vec<usize> = lines.iter().map(|l| len16(l)).collect();
    let width: Vec<usize> =
        lengths.iter().map(|&l| if !short && l > MAX_LINE { LINE_KEEP + LINE_MARKER } else { l }).collect();
    let shown: usize = width.iter().zip(&witnessed).filter(|&(_, &seen)| !seen).map(|(w, _)| w + 1).sum();
    let folded = steps.iter().any(|s| matches!(*s, "outline" | "docs" | "tests"));
    let bash = tool == "bash";
    let scale = if bash && is_test_run(command) { 2 } else { 1 };
    let program = tool == "eval" || (bash && runs_program(command));
    let source_read = match read {
        Some(read) => is_source_path(&read.path),
        None => bash && prints_files(command) && names_source(command) && !program,
    };
    // Results that agents read back in full when they were cut.
    let report = (tool == "eval" && input.archive)
        || matches!(tool, "task" | "wait" | "edit" | "write" | "ast_edit")
        || (bash && runs_agent(command))
        || (tool == "read" && is_thread_read(trim(input.path.as_deref().unwrap_or_default())));
    let search =
        read.is_none() && !program && !report && !diff && (is_search_tool(tool) || (bash && is_search(command)));
    let exempt_max = match read {
        Some(_) if folded => OUTLINE_WHOLE,
        Some(read) if read.selected => READ_WHOLE,
        None if source_read => READ_WHOLE,
        _ => EXEMPT_MAX,
    };
    let exempt = (folded || source_read || report || diff) && shown <= exempt_max;
    let (valve_over, window_budget) = if search {
        (SEARCH_VALVE_OVER, SEARCH_WINDOW_BUDGET)
    } else {
        let program_scale = if program { PROGRAM_SCALE } else { 1 };
        (VALVE_OVER * scale * program_scale, WINDOW_BUDGET * scale)
    };
    let cut = !short && !exempt && shown > valve_over && !is_grid(&lines);
    if !cut && !witnessed.contains(&true) && (short || lengths.iter().all(|&l| l <= MAX_LINE)) {
        return Ok((!steps.is_empty()).then(|| (lines.join("\n"), steps)));
    }

    // Lines with unwrapped scalars no longer equal their base lines; the view's own lines still do.
    let origin = match (read, spans.as_deref()) {
        (Some(read), Some(spans)) => Origin::Table(
            spans.iter().map(|s| s.filter(|(a, z)| a == z).and_then(|(a, _)| a.checked_sub(read.first_line))).collect(),
        ),
        _ => aligned_to(run, &original[..]),
    };
    let mut why: Vec<Option<Reason>> = witnessed.iter().map(|&seen| seen.then_some(Reason::Repeat)).collect();
    let mut frame = None;
    let mut uniform = None;
    if cut {
        let source: Option<Vec<SourcePeak>> =
            source_peaks.map(|peaks| peaks.into_iter().filter(|p| !witnessed[p.line]).collect());
        let has_source = source.as_ref().is_some_and(|s| !s.is_empty());
        let view_scored = view_scores.is_some();
        let spot = view_scores.or_else(|| score_lines(run, &lines[..], Some(&origin)));
        let ranked = match &spot {
            Some(spot) => rank_lines(&lines, spot),
            None => rank_lines(&lines, &head_tail(n).into_iter().map(Some).collect::<Vec<_>>()),
        };
        uniform = if read.is_some() || has_source { None } else { uniform_shape(&lines, &witnessed) };
        let differs = |i: usize| uniform.as_ref().is_some_and(|u: &UniformShape| u.differs[i]);
        let edges = |i: usize| uniform.as_ref().is_some_and(|u: &UniformShape| u.edges[i]);
        let table = table_of(&lines);
        // The lines the call asks for: those its intent names and command output's last line.
        let mut asked = intent_lines(&run.ctx.intent, &lines, &table);
        for (asked, &keep) in asked.iter_mut().zip(&keep) {
            *asked |= keep;
        }
        let pinned = match &spot {
            // An outline has already bought its best lines.
            Some(spot) if !has_source => best_lines(&lines, &witnessed, spot, &table, run.scorer.pins()),
            _ => Vec::new(),
        };
        for &i in &pinned {
            asked[i] = true;
        }
        let forced: Vec<bool> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| (lengths[i] < 200 && is_marker(l)) || asked[i] || differs(i) || edges(i))
            .collect();
        // Bodies the outline left open because the conversation names them.
        let named_body: Vec<bool> = (0..n)
            .map(|i| origin.at(i).and_then(|at| run.why.get(at).copied().flatten()) == Some(Reason::Named))
            .collect();
        // What the agent asked for and the lines that differ come first, then earlier markers. Rank decides in a tier.
        let mut scores: Vec<f64> = ranked
            .density
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let tier = if asked[i] || differs(i) {
                    30.0
                } else if named_body[i] {
                    20.0
                } else if forced[i] {
                    10.0
                } else {
                    0.0
                };
                tier + s
            })
            .collect();
        // Before the lines the intent names, which can be many.
        for &i in &pinned {
            scores[i] += 10.0;
        }
        // The window grows to hold the bodies the conversation names.
        let bodies: usize = width.iter().zip(&named_body).filter(|&(_, &named)| named).map(|(w, _)| w + 1).sum();
        let budget = EXEMPT_MAX.max(window_budget).min(window_budget + bodies);
        let peaks = match &spot {
            Some(spot) if uniform.is_none() && !(view_scored && has_source) => {
                peak_lines(&lines, Some(&witnessed), spot, &ranked.order)
            }
            _ => Vec::new(),
        };
        let named = |i: usize| asked[i] || named_body[i];
        let knobs = WindowKnobs {
            budget,
            // Neighbours of a line that differs in uniform output are routine lines themselves.
            ctx: if uniform.is_some() { 0 } else { 1 },
            head: 3,
            tail: 4,
            table: &table,
            diff: headers.as_deref(),
            pick: uniform.is_some().then_some(&forced[..]),
            source: if uniform.is_none() { source.as_deref() } else { None },
            passages: (!peaks.is_empty()).then_some(Passages {
                peaks: &peaks,
                named: &named,
                preview_chars: (!folded).then_some(preview_chars),
            }),
        };
        let mut chosen = frame_lines(&width, &lines, &witnessed, &scores, &knobs);
        if !shapes_itself(tool) || (tool == "read" && read.is_none()) {
            keep_headings(&lines, &mut chosen.why);
        }
        if read.is_none() {
            keep_commit_headers(&lines, &mut chosen.why);
        }
        fill_small_gaps(&width, &mut chosen.why);
        // A filled gap can show a commit's lines whose header is still hidden.
        if read.is_none() {
            keep_commit_headers(&lines, &mut chosen.why);
        }
        if spot.is_some() && uniform.is_none() && !folded {
            fold_dividers(&mut chosen, &lines);
        }
        why = chosen.why.iter().copied().map(Some).collect();
        frame = Some((chosen, ranked.density));

        let unsealed = match lines.first() {
            Some(first) if first.starts_with("[display only:") => match VERBATIM.replace(first, "]") {
                Cow::Owned(line) => Some(line),
                Cow::Borrowed(_) => None,
            },
            _ => None,
        };
        if let Some(line) = unsealed {
            lengths[0] = len16(&line);
            lines.to_mut()[0] = line;
        }
    }

    // Every line hidden past here gets an address, seen ones included: a marker nobody can follow costs a rerun.
    let url = match read {
        Some(read) if spans.is_some() => read.path.as_str(),
        _ => {
            let copy = lines.join("\n");
            match input.artifact.as_deref().filter(|own| !own.is_empty()) {
                Some(own) if copy.trim_end_matches('\n') == input.text.trim_end_matches('\n') => own,
                _ => {
                    run.copy = Some(copy);
                    PENDING_COPY
                }
            }
        }
    };
    // Lines of no file can't be named by file lines, so a cut addressed by them keeps those.
    for (i, span) in spans.iter().flatten().enumerate() {
        if span.is_none() && !witnessed[i] {
            why[i] = Some(Reason::Structure);
        }
    }
    note_why(run, &origin, &why);
    if let Some((chosen, density)) = frame {
        let ranking = RankCut {
            parts: DENSITY_PARTS.iter().map(|&part| part.to_owned()).collect(),
            max: 1.0,
            values: vec![density],
            why: why.clone(),
            floor: 1.0,
            budget: Some(chosen.budget as f64),
            used: Some(chosen.used as f64),
            last: chosen.last.map(|(item, chars)| (item, chars as f64)),
        };
        note_rank(run, &origin, ranking);
    }

    let rows = Rows { read, lines: &lines, spans: spans.as_deref() };
    let gap = if steps.contains(&"dump") { Gap::Data(url) } else { Gap::Hidden };
    let mut out: Vec<Cow<str>> = Vec::new();
    let (mut hidden, mut omitted, mut shortened) = (0, 0, 0);
    let mut i = 0;
    while i < n {
        if shows(why[i]) {
            if !short && lengths[i] > MAX_LINE {
                let at = rows.spans.and_then(|spans| spans[i]).map_or(i + 1, |(first, _)| first);
                let header = headers.as_ref().and_then(|headers| headers.get(i).copied().flatten());
                out.push(Cow::Owned(cap_line(&lines, i, at, header.is_some_and(|header| i <= header.end))));
                shortened += 1;
            } else {
                out.push(Cow::Borrowed(&lines[i]));
            }
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < n && !shows(why[j]) {
            j += 1;
        }
        let mut fresh = false;
        for (line, &seen) in lines[i..j].iter().zip(&witnessed[i..j]) {
            let key = norm(line);
            let chars = len16(&key);
            if !seen {
                fresh = true;
                if chars >= AGAIN_CHARS {
                    run.hid.insert(key.clone());
                }
            }
            if chars >= WITNESS_CHARS && !is_marker(line) {
                run.collapsed.insert(key);
            }
        }
        if fresh {
            out.push(Cow::Owned(rows.marker(i, j, gap)));
            hidden += j - i;
        } else {
            out.push(Cow::Owned(rows.marker(i, j, Gap::Seen)));
            omitted += j - i;
        }
        i = j;
    }
    if let Some(note) = uniform.and_then(|uniform| uniform_note(&uniform, &rows, &why, &witnessed)) {
        out.push(Cow::Owned(note));
    }
    // A read's numbers are its file's own lines: only a saved copy needs naming.
    if hidden + omitted + shortened > 0 && spans.is_none() {
        out.push(Cow::Owned(format!("[cut: {url}]")));
    }
    if cut {
        bump(run, "windowed", 1);
        bump(run, "windowHiddenLines", hidden as i64);
        steps.push("window");
    }
    if omitted > 0 {
        bump(run, "seenLines", omitted as i64);
        steps.push("seen");
    }
    if shortened > 0 {
        bump(run, "cappedLines", shortened as i64);
        steps.push("lines");
    }
    Ok((!steps.is_empty()).then(|| (out.join("\n"), steps)))
}

/// One shaped block. The session learns of it only through [`ShapedBlock::settle`], once all blocks of the call are shaped.
pub struct ShapedBlock {
    pub outcome: ShapeOutcome,
    /// The text the agent gets.
    pub shown: String,
    pub applied: bool,
    pub call_id: Option<String>,
    pub hid: BTreeSet<String>,
    pub collapsed: BTreeSet<String>,
    pub folds: BTreeMap<String, Vec<(usize, usize)>>,
    pub recoveries: Option<BTreeMap<String, Vec<Recovery>>>,
    /// Which window lines the agent got, for `recoveries`; `None` when it got them all.
    pub recovered: Option<Vec<bool>>,
}

impl ShapedBlock {
    pub fn settle(self, state: &mut ShapeState, cuts: &CallCuts) -> ShapeOutcome {
        if self.applied {
            state.hidden.extend(self.hid);
            for (path, spans) in self.folds {
                state.folded.entry(path).or_default().extend(spans);
            }
            // A later call that changed files has ended the retry chain; nothing joins it then.
            if cuts.collects
                && let Some(current) = &mut state.last_collapsed
            {
                current.extend(self.collapsed);
            }
        }
        if let Some(recoveries) = &self.recoveries {
            settle_fold_recovery(state, recoveries, self.recovered.as_deref());
        }
        note_shown(state, &self.shown, self.call_id.as_deref());
        self.outcome
    }
}

/// Shapes one block of a call's text. A changed text that saves too little against the input is dropped
/// (`stats.reverted`); one that saves too little against `plain` is capped. With `holdout` the outcome is the would-be
/// cut and the agent gets the plain text.
#[allow(clippy::too_many_arguments)]
pub fn shape_block(
    input: &ShapeInput,
    ctx: &CallContext,
    scorer: &dyn Scorer,
    state: &ShapeState,
    cuts: &CallCuts,
    sink: &dyn Sink,
    holdout: bool,
    plain: Option<&Plain>,
) -> anyhow::Result<ShapedBlock> {
    let tool = input.tool.as_str();
    let own_steps = shapes_itself(tool);
    let read = input.read.as_ref();
    let chars_in = len16(&input.text);
    let in_tokens = count_tokens(&input.text);
    // Another tool's command is its arguments as JSON, which may name an artifact in passing: its `path` decides.
    let target = input.command.as_deref().filter(|_| own_steps).or(input.path.as_deref());
    let page_back = is_page_back(target.unwrap_or_default());
    let raw_read = !page_back && input.raw;
    let raw_head = if raw_read { truncate_raw(input) } else { None };
    let raw_cut = raw_head.is_some();
    let seen_only = !page_back && !raw_read && is_seen_only_read(input);
    let whole_read = !page_back && !raw_read && !seen_only && is_whole_read(input);
    let short_chars = if is_search_tool(tool) { SEARCH_VALVE_OVER } else { SHORT_CHARS };
    let short = !page_back
        && !own_steps
        && chars_in <= short_chars
        && input.text.bytes().filter(|&b| b == b'\n').count() < SHORT_LINES;

    let text_lines: Vec<String>;
    let subject = if page_back || raw_read || whole_read {
        None
    } else if let Some(read) = read {
        locate(&input.text, read).map(|(before, after)| Subject {
            before,
            after,
            lines: &read.shown,
            spans: Some(file_spans(read.shown.len(), read.first_line)),
        })
    } else {
        text_lines = split_lines(&input.text);
        Some(Subject { before: "", after: "", lines: &text_lines, spans: None })
    };
    let located = subject.is_some();
    let base: &[String] = match (&subject, read) {
        (None, _) => &[],
        (Some(_), Some(read)) => &read.lines,
        (Some(subject), None) => subject.lines,
    };
    let mut run = Run {
        input,
        ctx,
        scorer,
        state,
        sink,
        cwd: match &input.cwd {
            Some(cwd) => PathBuf::from(cwd),
            None => std::env::current_dir()?,
        },
        stats: Stats::from([("charsIn".to_owned(), chars_in as i64)]),
        base,
        heat: vec![None; base.len()],
        why: vec![None; base.len()],
        rank: None,
        hid: BTreeSet::new(),
        collapsed: BTreeSet::new(),
        folds: BTreeMap::new(),
        wrote: &cuts.wrote,
        recoveries: None,
        copy: None,
        base_index: None,
    };

    let mut changed: Option<String> = None;
    let mut steps: Vec<&'static str> = Vec::new();
    if page_back {
        bump(&mut run, "pageBacks", 1);
    } else if raw_read {
        bump(&mut run, "rawReads", 1);
        if raw_cut {
            changed = raw_head;
            steps.push("raw-truncated");
        }
    } else if whole_read {
        bump(&mut run, "wholeReads", 1);
    } else if let Some(subject) = subject {
        if short {
            bump(&mut run, "short", 1);
        }
        let preview_chars = plain.map_or(chars_in, |plain| chars_in.min(len16(&plain.text)));
        let shaped = shape_subject(&mut run, subject.lines, subject.spans, preview_chars, short || seen_only)?;
        let repeats = chars_in <= EXEMPT_MAX
            && cuts.previous.as_ref().is_some_and(|previous| overlaps(run.collapsed.iter(), previous, 0.5));
        if repeats {
            bump(&mut run, "reasks", 1);
        } else if let Some((text, taken)) = shaped {
            changed = Some([subject.before, &text, subject.after].concat());
            steps = taken;
        } else if seen_only {
            bump(&mut run, "wholeReads", 1);
        }
    } else if read.is_some() {
        bump(&mut run, "unlocated", 1);
    }
    // A truncated `:raw` read shows only its head: the folded spans it would recover stay open.
    if !located && !raw_cut && read.is_some() && !state.folded.is_empty() {
        track_read_recovery(&mut run);
    }

    changed = changed.filter(|text| *text != input.text);
    // A changed command output leads with how the command ended: a cut can hide the lines that say so.
    if let (Some(text), Some(code), None) = (&mut changed, input.exit_code, read) {
        text.insert_str(0, &format!("[exit code {code}]\n"));
    }
    let mut out_tokens = match &changed {
        None => in_tokens,
        Some(text) if run.copy.is_some() => count_tokens(&text.replace(PENDING_COPY, COUNTED_COPY)),
        Some(text) => count_tokens(text),
    };
    let min_saved = if tool == "read" && steps.iter().any(|s| matches!(*s, "window" | "outline")) {
        READ_MIN_SAVED_TOKENS
    } else {
        MIN_SAVED_TOKENS
    };
    let mut capped = false;
    if in_tokens >= out_tokens + min_saved {
        // Text the host cut to its column cap is lost to the agent, so a cut within the valve applies even when longer.
        capped = plain.is_some_and(|plain| {
            plain.tokens < out_tokens + min_saved
                && !(plain.width_cut && len16(changed.as_deref().unwrap_or(&input.text)) <= VALVE_OVER)
        });
        if capped {
            bump(&mut run, "plainCapped", 1);
            steps.push("plain-cap");
        }
    } else if changed.is_some() {
        bump(&mut run, "reverted", 1);
        changed = None;
        steps.clear();
        out_tokens = in_tokens;
    }

    // Written only now, so a reverted or capped result leaves no copy behind.
    let mut text_url = input.artifact.clone();
    if !capped
        && let Some(text) = &mut changed
        && let Some(copy) = run.copy.take()
    {
        let url = sink.save(&copy, tool)?;
        *text = text.replace(PENDING_COPY, &url);
        out_tokens = count_tokens(text);
        if copy == input.text {
            text_url.get_or_insert(url);
        }
    }

    let applied = changed.is_some() && !holdout && !capped;
    let mut stats = std::mem::take(&mut run.stats);
    stats.insert("charsOut".to_owned(), changed.as_deref().map_or(chars_in, len16) as i64);
    let lines = changed.as_deref().filter(|_| located && !capped).map(|text| {
        let lines: &[String] = match read {
            Some(read) => &read.shown,
            None => run.base,
        };
        let index = run.base_index.take().filter(|_| read.is_none()).unwrap_or_else(|| line_index(lines));
        trace_lines(read, lines, &index, std::mem::take(&mut run.heat), &run.why, run.rank.take(), text)
    });
    let shown = match (&changed, plain) {
        (Some(text), _) if applied => text,
        (_, Some(plain)) => &plain.text,
        _ => &input.text,
    }
    .clone();
    let recovered = if run.recoveries.is_none() || shown == input.text {
        None
    } else if applied {
        lines.as_ref().map(|lines| lines.kept.clone())
    } else {
        Some(trace_unchanged(input, &shown).kept)
    };
    if steps.is_empty() {
        steps.push("none");
    }
    Ok(ShapedBlock {
        outcome: ShapeOutcome {
            text_url: text_url.filter(|url| lines.is_some() && !url.is_empty()),
            text: changed.unwrap_or_else(|| input.text.clone()),
            steps: steps.into_iter().map(str::to_owned).collect(),
            stats,
            in_tokens,
            out_tokens,
            capped,
            lines,
        },
        shown,
        applied,
        call_id: input.tool_call_id.clone(),
        hid: run.hid,
        collapsed: run.collapsed,
        folds: run.folds,
        recoveries: run.recoveries,
        recovered,
    })
}

/// The trace of a block shown as `shown` though shaping did not cut it.
pub fn trace_unchanged(input: &ShapeInput, shown: &str) -> ShapedLines {
    match &input.read {
        Some(read) => {
            let base = read.lines.len();
            let index = line_index(&read.shown);
            trace_lines(Some(read), &read.shown, &index, vec![None; base], &vec![None; base], None, shown)
        }
        None => {
            let lines: Vec<&str> = input.text.split('\n').collect();
            let index = line_index(&lines);
            trace_lines(None, &lines, &index, vec![None; lines.len()], &vec![None; lines.len()], None, shown)
        }
    }
}

/// The run a gap marker names.
struct GapRun<'t> {
    count: i64,
    /// Number of its first line, when the marker gives one.
    first: Option<i64>,
    /// Where the lines are numbered; none for a bare range.
    target: Option<&'t str>,
}

fn gap_run(marker: &str) -> Option<GapRun<'_>> {
    // A number too long to parse names no line; the limit leaves room to add to it.
    let number = |digits: &str| digits.parse().unwrap_or(i64::MAX / 4);
    if let Some(bare) = GAP_SEEN.captures(marker).or_else(|| GAP_BARE.captures(marker)) {
        let (first, last): (i64, i64) = (number(&bare[1]), number(&bare[2]));
        return Some(GapRun { count: last - first + 1, first: Some(first), target: None });
    }
    let count = GAP_COUNT.captures(marker)?;
    let Some(named) = GAP_NAMED.captures(marker) else {
        return Some(GapRun { count: number(&count[1]), first: None, target: None });
    };
    let (first, last): (i64, i64) = (number(&named[2]), number(&named[3]));
    Some(GapRun { count: last - first + 1, first: Some(first), target: named.get(1).map(|m| m.as_str()) })
}

/// What the shaped `text` shows of the base lines, matched in order. `lines` are the base lines as printed; `heat` and
/// `why` have one entry per base line.
///
/// A marker naming its run is trusted when the next shaped line is the line after that run, another marker, or no base
/// line. Any other marker stands for the lines between the matches around it.
fn trace_lines<S: AsRef<str>>(
    read: Option<&ReadWindow>,
    lines: &[S],
    index: &HashMap<String, Vec<usize>>,
    heat: Vec<Option<f64>>,
    why: &[Option<Reason>],
    rank: Option<Rank>,
    text: &str,
) -> ShapedLines {
    let shown: Vec<&str> = text.split('\n').collect();
    let is_gap: Vec<bool> = shown.iter().map(|line| GAP.is_match(line)).collect();
    let mut map: Vec<Option<MapEntry>> = vec![None; shown.len()];
    let mut cursor = 0;
    for (k, line) in shown.iter().enumerate() {
        if !is_gap[k] {
            if let Some(at) = match_line(lines, index, line, cursor) {
                map[k] = Some(MapEntry::Line(at + 1));
                cursor = at + 1;
            }
            continue;
        }
        let Some(gap) = gap_run(line).filter(|gap| gap.count >= 1) else { continue };
        let named = match (read, gap.first) {
            (Some(read), Some(first)) if gap.target.is_none_or(|target| target == read.path) => {
                Some(first - read.first_line as i64)
            }
            _ => None,
        };
        for start in named.into_iter().chain([cursor as i64]) {
            let after = start + gap.count;
            if start < cursor as i64 || after > lines.len() as i64 {
                continue;
            }
            let (start, after) = (start as usize, after as usize);
            let fits = shown.get(k + 1).is_none_or(|next| {
                is_gap[k + 1]
                    || match_line(lines, index, next, after) == Some(after)
                    || match_line(lines, index, next, 0).is_none()
            });
            if fits {
                map[k] = Some(MapEntry::Run([start + 1, after]));
                cursor = after;
                break;
            }
        }
    }

    let mut i = 0;
    while i < shown.len() {
        if map[i].is_some() {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < shown.len() && map[j].is_none() {
            j += 1;
        }
        // The lines between the entries around `i..j`, split in order: each marker takes the lines it names, the last
        // one the rest.
        let mut from = match i.checked_sub(1).and_then(|before| map[before]) {
            None => 1,
            Some(MapEntry::Line(line)) => line + 1,
            Some(MapEntry::Run([_, last])) => last + 1,
        };
        let end = match map.get(j).copied().flatten() {
            None => lines.len() + 1,
            Some(MapEntry::Line(line)) => line,
            Some(MapEntry::Run([first, _])) => first,
        };
        let markers: Vec<usize> = (i..j).filter(|&k| is_gap[k]).collect();
        for (m, &k) in markers.iter().enumerate() {
            let after = markers.len() - 1 - m;
            let room = end.saturating_sub(from + after);
            if room < 1 {
                continue;
            }
            let take = if after > 0 {
                let count = gap_run(shown[k]).map_or(1, |gap| gap.count.max(1));
                room.min(usize::try_from(count).unwrap_or(room))
            } else {
                room
            };
            map[k] = Some(MapEntry::Run([from, from + take - 1]));
            from += take;
        }
        i = j;
    }

    let mut kept = vec![false; heat.len()];
    for entry in &map {
        if let Some(MapEntry::Line(line)) = entry
            && let Some(kept) = kept.get_mut(line - 1)
        {
            *kept = true;
        }
    }
    let why = kept
        .iter()
        .zip(why)
        .map(|(&kept, reason)| reason.filter(|reason| reason.shows() == kept).unwrap_or(Reason::Unknown))
        .collect();
    ShapedLines { scores: heat, kept, why, map, rank }
}

#[cfg(test)]
mod tests {
    use super::one_run::LineRun;
    use super::*;

    /// Scores the line with `BEST` 1.0 and the others at most 0.13, the better ones scattered.
    struct Fixed {
        pins: usize,
    }

    impl Scorer for Fixed {
        fn pins(&self) -> usize {
            self.pins
        }

        fn score(&self, items: &[&str], _: &CallContext) -> Option<Vec<f64>> {
            let scattered = |i: usize| (i * 7_919 % 3_001) as f64 / 3_001.0 * 0.13;
            let score = |(i, item): (usize, &&str)| if item.contains("BEST") { 1.0 } else { scattered(i) };
            Some(items.iter().enumerate().map(score).collect())
        }
    }

    struct Nowhere;

    impl Sink for Nowhere {
        fn save(&self, _: &str, _: &str) -> anyhow::Result<String> {
            Ok("/out/1.log".into())
        }
    }

    fn cut(text: &str, pins: usize) -> String {
        let input = ShapeInput {
            tool: "bash".into(),
            command: Some("make".into()),
            text: text.into(),
            cwd: Some("/".into()),
            ..ShapeInput::default()
        };
        let (ctx, state, cuts) = (CallContext::default(), ShapeState::default(), CallCuts::default());
        shape_block(&input, &ctx, &Fixed { pins }, &state, &cuts, &Nowhere, false, None).unwrap().outcome.text
    }

    #[test]
    fn a_read_in_one_run_shows_the_best_line_and_all_lines_around_it() {
        const FIRST: usize = 101;
        let page = |lines: Vec<String>| {
            let shown: Vec<String> =
                lines.iter().enumerate().map(|(i, line)| format!("{}:{line}", FIRST + i)).collect();
            let text = shown.join("\n");
            let read = ReadWindow { path: "/notes.log".into(), lines, shown, first_line: FIRST, selected: false };
            ShapeInput { tool: "read".into(), text, read: Some(read), cwd: Some("/".into()), ..ShapeInput::default() }
        };
        let in_one_run = |input: &ShapeInput| {
            let (ctx, state, cuts) = (CallContext::default(), ShapeState::default(), CallCuts::default());
            let block = shape_block(input, &ctx, &Fixed { pins: 1 }, &state, &cuts, &Nowhere, false, None).unwrap();
            let (block, run) = block.into_one_run(input);
            (block.outcome, run)
        };

        let filler = |i: usize| format!("{} item {i} {}", "ab".repeat(1 + i * 7 % 11), "cd".repeat(1 + i * 5 % 13));
        let mut lines: Vec<String> = (0..2_000).map(filler).collect();
        lines[1_200] = "BEST upload of chunk 8841 failed: checksum mismatch".into();
        let input = page(lines);
        let (outcome, run) = in_one_run(&input);
        let shown = &input.read.as_ref().unwrap().shown;
        match run {
            Some(LineRun { first, last, others }) => {
                assert!((first..=last).contains(&(FIRST + 1_200)), "{first}-{last}");
                assert!(others.iter().all(|&(from, to)| from <= to && (to < first || from > last)), "{others:?}");
                assert_eq!(outcome.text, shown[first - FIRST..=last - FIRST].join("\n"));
                assert!(outcome.out_tokens < outcome.in_tokens);
            }
            None => panic!("a long read is cut"),
        }

        let short = page((0..5).map(filler).collect());
        let (outcome, run) = in_one_run(&short);
        assert_eq!((outcome.text, run), (short.text, None));
    }

    fn assert_only_a_pin_shows_the_best(lines: &[String]) {
        let text = lines.join("\n");
        assert!(!cut(&text, 0).contains("BEST"));
        let pinned = cut(&text, 1);
        assert!(pinned.contains("BEST"), "{pinned}");
        assert!(len16(&pinned) < WINDOW_BUDGET + 1_000, "{}", len16(&pinned));
    }

    #[test]
    fn a_pinned_line_shows_even_when_shorter_ones_are_denser() {
        const WORDS: [&str; 11] = ["a", "bc", "def", "ghij", "klmno", "pq", "rst", "uvwx", "yz", "abcde", "fg"];
        let filler = |i: usize| {
            (0..12 + i % 6).map(|k| WORDS[(i * (k + 2) + k * k) % WORDS.len()]).collect::<Vec<_>>().join(" ")
        };
        let mut lines: Vec<String> = (0..3_000).map(filler).collect();
        lines[1_200] = format!("BEST {}", "and what it takes to say so ".repeat(6));
        assert_only_a_pin_shows_the_best(&lines);
    }

    /// Seen live: the error was far ahead by score, but longer than the routine lines around it.
    #[test]
    fn a_pinned_error_shows_among_similar_shorter_log_lines() {
        const VERBS: [&str; 7] = ["opened", "closed", "queued", "merged", "copied", "cached", "indexed"];
        const NOUNS: [&str; 5] = ["segment", "bucket", "shard", "journal", "lease"];
        let step = |i: usize, k: usize| {
            let (verb, noun) = (VERBS[(i * 3 + k * 5) % VERBS.len()], NOUNS[(i + k * 2) % NOUNS.len()]);
            format!("{verb} {noun}-{}", i * (k + 7) % 9_973)
        };
        let filler = |i: usize| {
            let steps: Vec<_> = (0..1 + i * 11 % 3).map(|k| step(i, k)).collect();
            format!("{:02}:{:02} {}", i % 24, i % 60, steps.join(" "))
        };
        let mut lines: Vec<String> = (0..2_000).map(filler).collect();
        lines[1_203] = "BEST upload of chunk 8841 to replica bravo failed: checksum mismatch, expected 5f3a9c".into();
        assert_only_a_pin_shows_the_best(&lines);
    }
}
