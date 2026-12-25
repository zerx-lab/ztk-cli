//! Port of `shape/test-runs.ts`: cuts a test log to its failures and summary.

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::Regex;

use super::run::{Origin, Run, aligned_to, bump, note_why};
use super::view::{LineRun, SourcePeak, read_call, rebase_peaks};
use crate::types::Reason;

/// Shorter logs are shown as printed.
const MIN_LINES: usize = 40;
/// Shaping must hide at least this share of the lines.
const MIN_HIDDEN: f64 = 0.3;
const BEFORE: usize = 2;
const AFTER: usize = 6;
const TAIL: usize = 8;

/// Compiles a pattern in which `<s>` stands for JavaScript's `\s`, `<.>` for its `.` and `<b>` for its `\b`.
fn js_regex(pattern: &str) -> Regex {
    let pattern = pattern
        .replace("<s>", r"[\t-\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}]")
        .replace("<.>", r"[^\n\r\u{2028}\u{2029}]")
        .replace("<b>", r"(?-u:\b)");
    Regex::new(&pattern).expect("static pattern")
}

static FAIL_LINE: LazyLock<Regex> = LazyLock::new(|| {
    js_regex(concat!(
        r"<b>(?:FAIL(?:ED|URE|S)?|ERRORS?|Error|Errno|Exception|Traceback|assert(?:ion)?|Expected|Received|expected",
        r"|received|panicked|Timeout|timed out)<b>|[×✗✕●]|^E<s>|^><s>|^<s>+at<s>|\.(?:py|ts|tsx|js):[0-9]+",
    ))
});
/// Lines that look like failures but report a pass or a warning.
static NO_FAIL_LINE: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^<s>*[✓√✔]|<b>PASS(?:ED)?<b>|Warning<b>"));
static SUMMARY_LINE: LazyLock<Regex> = LazyLock::new(|| {
    js_regex(concat!(
        r"<b>[0-9]+<s>+(?i-u:passed|failed|skipped|errors?|xfailed|warnings?|tests?)<b>|(?i-u:Test Files)",
        r"|^<s>*(?i-u:Tests)<s>+[0-9]|(?i-u:Duration)|^=+<.>*=+$|(?i-u:exit code)",
    ))
});
static KEEP_LINE: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"^(?:diff --git|@@|\+\+\+|---)|:[0-9]+:[0-9]+:|^\[exit code"));
static FAIL_START: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"^=+ (?:FAILURES|ERRORS) =+$|⎯+ Failed Tests|^<s>*FAIL<s>"));
static FAIL_END: LazyLock<Regex> = LazyLock::new(|| {
    js_regex(concat!(
        r"^=+ (?:short test summary|warnings summary|[0-9]+ (?:passed|failed))",
        r"|^<s>*Test Files<s>|^<s>*Tests<s>+[0-9]",
    ))
});
static PYTEST_TOTAL: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^=+ [0-9]+"));

/// Marks `from..to`, clamped to the log.
fn mark(keep: &mut [bool], from: usize, to: usize) {
    let to = to.min(keep.len());
    if from < to {
        keep[from..to].fill(true);
    }
}

/// The end of the run of dropped lines that starts at `from`.
fn gap_end(keep: &[bool], from: usize) -> usize {
    keep[from..].iter().position(|&kept| kept).map_or(keep.len(), |at| from + at)
}

/// Which lines of a test log stay; `None` when the log is too short or shaping would hide too little.
fn kept_lines(lines: &[&str], peaks: &[SourcePeak]) -> Option<Vec<bool>> {
    if lines.len() < MIN_LINES {
        return None;
    }
    let mut keep = vec![false; lines.len()];
    let mut in_fail = false;
    for (i, line) in lines.iter().enumerate() {
        if FAIL_START.is_match(line) {
            in_fail = true;
        }
        if FAIL_END.is_match(line) {
            in_fail = false;
        }
        if line.contains("short test summary") {
            for k in i..lines.len() {
                if k > 0 && PYTEST_TOTAL.is_match(lines[k - 1]) {
                    break;
                }
                keep[k] = true;
            }
        }
        if in_fail || KEEP_LINE.is_match(line) || SUMMARY_LINE.is_match(line) {
            keep[i] = true;
        }
        if FAIL_LINE.is_match(line) && !NO_FAIL_LINE.is_match(line) {
            mark(&mut keep, i.saturating_sub(BEFORE), i + AFTER + 1);
        }
    }
    mark(&mut keep, lines.len() - TAIL, lines.len());
    for peak in peaks {
        mark(&mut keep, peak.head, peak.head_end + 1);
        mark(&mut keep, peak.line.saturating_sub(1), peak.line + 2);
    }
    let mut hidden = 0;
    let mut i = 0;
    while i < lines.len() {
        let end = gap_end(&keep, i);
        if end - i > 2 {
            hidden += end - i;
        }
        i = end + 1;
    }
    (hidden as f64 >= MIN_HIDDEN * lines.len() as f64).then_some(keep)
}

/// A test log cut to failures and summary, its gaps pointing into the saved log; `None` when not worth it.
pub fn shape_test_run(
    run: &mut Run,
    text: &str,
    peaks: Option<&mut Vec<SourcePeak>>,
) -> anyhow::Result<Option<String>> {
    let lines: Vec<&str> = text.split('\n').collect();
    let shown_peaks = peaks.as_deref().map(Vec::as_slice).unwrap_or_default();
    let Some(keep) = kept_lines(&lines, shown_peaks) else { return Ok(None) };
    let log = run.sink.save(text, &run.input.tool)?;
    let mut out: Vec<Cow<str>> = Vec::new();
    let mut folds: Vec<LineRun> = Vec::new();
    let mut why = vec![Some(Reason::Structure); lines.len()];
    let mut hidden = 0;
    let mut i = 0;
    while i < lines.len() {
        if keep[i] {
            out.push(Cow::Borrowed(lines[i]));
            i += 1;
            continue;
        }
        let end = gap_end(&keep, i);
        if end - i <= 2 {
            why[i..end].fill(Some(Reason::Context));
            out.extend(lines[i..end].iter().map(|line| Cow::Borrowed(*line)));
        } else {
            why[i..end].fill(Some(Reason::Folded));
            folds.push(LineRun { from: i, to: end - 1 });
            out.push(Cow::Owned(format!("… [{} lines: {}]", end - i, read_call(&log, i + 1, end))));
            hidden += end - i;
        }
        i = end;
    }
    // Until another step rewrites it, the log is the result's own text.
    let origin = if text == run.input.text { Origin::Shifted(0) } else { aligned_to(run, &lines) };
    note_why(run, &origin, &why);
    if let Some(peaks) = peaks.filter(|peaks| !peaks.is_empty()) {
        rebase_peaks(peaks, &folds, 0);
    }
    bump(run, "testShaped", 1);
    bump(run, "testHiddenLines", hidden as i64);
    Ok(Some(out.join("\n")))
}
