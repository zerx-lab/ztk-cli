//! Port of `shape/view.ts`: a text's lines with the file lines they stand for.

use super::lines::indent_of_first;

/// 1-based inclusive file lines; `None` for a line of no file.
pub type Span = Option<(usize, usize)>;

/// Rows of the current view; `head_end` and `line` follow folds through [`rebase_peaks`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourcePeak {
    pub line: usize,
    pub head: usize,
    pub head_end: usize,
    pub score: f64,
}

/// Inclusive, 0-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineRun {
    pub from: usize,
    pub to: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub lines: Vec<String>,
    /// `None` when the text is command output.
    pub spans: Option<Vec<Span>>,
    pub peaks: Option<Vec<SourcePeak>>,
    pub scores: Option<Vec<Option<f64>>>,
}

/// Moves peaks to their rows after ordered `folds` each became one marker; a peak inside or across a fold is dropped.
pub fn rebase_peaks(peaks: &mut Vec<SourcePeak>, folds: &[LineRun], offset: usize) {
    if peaks.is_empty() || folds.is_empty() {
        return;
    }
    let mut removed = 0;
    // Each fold's rows, and the rows removed up to its end.
    let cuts: Vec<(usize, usize, usize)> = folds
        .iter()
        .map(|fold| {
            removed += fold.to - fold.from;
            (offset + fold.from, offset + fold.to, removed)
        })
        .collect();
    let row = |i: usize| {
        let at = cuts.partition_point(|&(_, to, _)| to < i);
        if cuts.get(at).is_some_and(|&(from, ..)| i >= from) {
            return None;
        }
        Some(i - if at > 0 { cuts[at - 1].2 } else { 0 })
    };
    peaks.retain_mut(|peak| {
        let (Some(line), Some(head), Some(head_end)) = (row(peak.line), row(peak.head), row(peak.head_end)) else {
            return false;
        };
        if head_end + peak.head != peak.head_end + head {
            return false;
        }
        (peak.line, peak.head, peak.head_end) = (line, head, head_end);
        true
    });
}

/// The call that prints lines `from`–`to` of `target`.
pub fn read_call(target: &str, from: usize, to: usize) -> String {
    format!("read {target}:{from}-{to}")
}

/// The file lines shown lines `i..j` stand for, or `None` when none of them is a file line.
pub fn run_span(spans: &[Span], i: usize, j: usize) -> Span {
    let mut run = spans.iter().take(j).skip(i).flatten();
    let &(from, first_to) = run.next()?;
    Some((from, run.next_back().map_or(first_to, |&(_, to)| to)))
}

/// Line `i` of the view stands for file line `first + i`.
pub fn file_spans(count: usize, first: usize) -> Vec<Span> {
    (first..first + count).map(|line| Some((line, line))).collect()
}

/// `shown` with each fold replaced by one `… [lines A-B]` marker, indented like the first nonblank line it replaces
/// when `indent` is set.
pub fn render_folds(content: &[String], shown: &[String], first: usize, folds: &[LineRun], indent: bool) -> View {
    let mut lines = Vec::new();
    let mut spans = Vec::new();
    let mut i = 0;
    for fold in folds {
        if i < fold.from {
            lines.extend_from_slice(&shown[i..fold.from]);
            spans.extend(file_spans(fold.from - i, first + i));
        }
        let pad = if indent { indent_of_first(content, fold.from, fold.to + 1) } else { "" };
        let (from, to) = (first + fold.from, first + fold.to);
        lines.push(format!("{pad}… [lines {from}-{to}]"));
        spans.push(Some((from, to)));
        i = fold.to + 1;
    }
    if i < shown.len() {
        lines.extend_from_slice(&shown[i..]);
        spans.extend(file_spans(shown.len() - i, first + i));
    }
    View { lines, spans: Some(spans), ..View::default() }
}
