//! One opened call: its texts, which original lines are hidden, and the position in them.

use ratatui::crossterm::event::KeyCode;

use super::cells;
use super::zh;
use crate::store::CallRecord;
use crate::types::Reason;

const SIDE_STEP: usize = 8;
/// Characters of the intent and of the source that a header row can show.
const HEAD_CHARS: usize = 500;

/// Position in a list of rows. `height` is the number of rows last drawn.
#[derive(Debug, Default)]
pub struct Scroll {
    pub cursor: usize,
    pub top: usize,
    pub height: usize,
}

impl Scroll {
    /// Applies a movement key; false when it is none.
    pub fn key(&mut self, code: KeyCode, len: usize) -> bool {
        let last = len.saturating_sub(1);
        let page = self.height.saturating_sub(1).max(1);
        match code {
            KeyCode::Up => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down => self.cursor += 1,
            KeyCode::PageUp => {
                self.cursor = self.cursor.saturating_sub(page);
                self.top = self.top.saturating_sub(page);
            }
            KeyCode::PageDown => {
                self.cursor += page;
                self.top += page;
            }
            KeyCode::Home | KeyCode::Char('g') => self.cursor = 0,
            KeyCode::End | KeyCode::Char('G') => self.cursor = last,
            _ => return false,
        }
        self.settle(len);
        true
    }

    /// Keeps the cursor inside the list and inside the window.
    pub fn settle(&mut self, len: usize) {
        self.cursor = self.cursor.min(len.saturating_sub(1));
        self.top = self.top.min(len.saturating_sub(self.height)).min(self.cursor);
        if self.height > 0 && self.cursor >= self.top + self.height {
            self.top = self.cursor + 1 - self.height;
        }
    }

    pub fn resize(&mut self, height: usize, len: usize) {
        self.height = height;
        self.settle(len);
    }

    /// Moves to a row and shows what follows it.
    fn jump(&mut self, row: usize, len: usize) {
        self.cursor = row;
        if row < self.top || row >= self.top + self.height * 2 / 3 {
            self.top = row.saturating_sub(self.height / 3);
        }
        self.settle(len);
    }
}

/// A text with the offsets of its lines, so that drawing touches only the visible ones.
#[derive(Debug)]
pub struct Doc {
    text: String,
    starts: Vec<usize>,
    widest: usize,
}

impl Doc {
    pub fn new(text: String) -> Doc {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
        let widest = text.split('\n').map(cells::widest).max().unwrap_or(0);
        Doc { text, starts, widest }
    }

    /// At least 1.
    pub fn len(&self) -> usize {
        self.starts.len()
    }

    pub fn line(&self, at: usize) -> &str {
        let Some(&start) = self.starts.get(at) else { return "" };
        let end = self.starts.get(at + 1).map_or(self.text.len(), |next| next - 1);
        &self.text[start..end]
    }
}

#[derive(Debug)]
pub enum Source {
    /// The call was not cut, so nothing was archived.
    Absent,
    Pruned,
    Failed(String),
    Loaded(Doc),
}

impl Source {
    pub fn load(path: &str) -> Source {
        if path.is_empty() {
            return Source::Absent;
        }
        match std::fs::read(path) {
            Ok(bytes) => Source::Loaded(Doc::new(
                String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Source::Pruned,
            Err(e) => Source::Failed(cells::one_line(&e.to_string(), HEAD_CHARS)),
        }
    }

    fn doc(&self) -> Option<&Doc> {
        if let Source::Loaded(doc) = self { Some(doc) } else { None }
    }
}

/// Consecutive hidden lines, 0-based and half-open, with their most frequent reason.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub start: usize,
    pub end: usize,
    pub why: Reason,
}

fn hidden_runs(kept: &[[usize; 2]], why: &[Reason], lines: usize) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut push = |start: usize, end: usize| {
        if start < end {
            runs.push(Run { start, end, why: main_reason(why.get(start..end.min(why.len())).unwrap_or(&[])) });
        }
    };
    let mut next = 0;
    for &[first, last] in kept {
        push(next, first.saturating_sub(1).min(lines));
        next = next.max(last.min(lines));
    }
    push(next, lines);
    runs
}

fn main_reason(why: &[Reason]) -> Reason {
    let mut counts = [0usize; zh::REASONS.len()];
    for reason in why {
        if let Some(at) = zh::REASONS.iter().position(|r| r == reason) {
            counts[at] += 1;
        }
    }
    let most = counts.iter().copied().max().unwrap_or(0);
    let at = if most == 0 { None } else { counts.iter().position(|&n| n == most) };
    at.map_or(Reason::Unknown, |at| zh::REASONS[at])
}

/// A labelled row above the text.
#[derive(Debug)]
pub struct Head {
    pub label: &'static str,
    pub text: String,
    /// Drawn as a bar before the text.
    pub share: Option<f64>,
    pub alert: bool,
}

#[derive(Debug)]
pub struct Detail {
    pub id: i64,
    pub holdout: bool,
    pub tool: String,
    /// Host, time and steps.
    pub origin: String,
    /// What was special about the call.
    pub tags: String,
    pub head: Vec<Head>,
    /// Line number of the original's first line.
    pub first: usize,
    pub original: Source,
    pub shaped: Source,
    pub runs: Vec<Run>,
    heat: String,
    why: Vec<Reason>,
    /// The line each row shows while hidden runs are folded; a run shows at its first line.
    folded: Vec<usize>,
    pub fold: bool,
    /// Shows the text the model got instead of the original.
    pub model: bool,
    /// Cells scrolled off the left edge.
    pub left: usize,
    original_at: Scroll,
    model_at: Scroll,
}

impl Detail {
    pub fn new(record: CallRecord, host: &str, time: &str, original: Source, shaped: Source) -> Detail {
        let trace = record.trace.as_ref();
        let lines = original.doc().map_or(trace.map_or(0, |t| t.lines), Doc::len);
        let runs = trace.map_or(Vec::new(), |t| hidden_runs(&t.kept, &t.why, lines));
        let mut folded = Vec::new();
        if original.doc().is_some() {
            let mut at = 0;
            for run in &runs {
                folded.extend(at..=run.start);
                at = run.end;
            }
            folded.extend(at..lines);
        }
        let head = head(&record, &runs, lines);
        let origin = [host, time, &record.steps.join(", ")]
            .into_iter()
            .filter(|part| !part.is_empty())
            .map(|part| cells::one_line(part, HEAD_CHARS))
            .collect::<Vec<_>>()
            .join(" · ");
        let tags: Vec<_> =
            [(record.holdout, zh::HOLDOUT), (record.score_free, zh::SCORE_FREE), (record.page_back, zh::PAGE_BACK)]
                .into_iter()
                .filter_map(|(set, tag)| set.then_some(tag))
                .collect();
        let trace = record.trace.unwrap_or_default();
        Detail {
            id: record.id,
            holdout: record.holdout,
            tool: cells::one_line(&record.tool, HEAD_CHARS),
            origin,
            tags: tags.join(" · "),
            head,
            first: trace.start.max(1),
            original,
            shaped,
            runs,
            heat: trace.heat,
            why: trace.why,
            folded,
            fold: false,
            model: false,
            left: 0,
            original_at: Scroll::default(),
            model_at: Scroll::default(),
        }
    }

    pub fn source(&self) -> &Source {
        if self.model { &self.shaped } else { &self.original }
    }

    /// Rows of the current text.
    pub fn len(&self) -> usize {
        match self.source().doc() {
            None => 0,
            Some(_) if self.fold && !self.model => self.folded.len(),
            Some(doc) => doc.len(),
        }
    }

    pub fn scroll(&self) -> &Scroll {
        if self.model { &self.model_at } else { &self.original_at }
    }

    pub fn resize(&mut self, height: usize) {
        let len = self.len();
        self.scroll_mut().resize(height, len);
    }

    fn scroll_mut(&mut self) -> &mut Scroll {
        if self.model { &mut self.model_at } else { &mut self.original_at }
    }

    /// The 0-based line a row of the current text shows.
    pub fn line_of(&self, row: usize) -> usize {
        if self.fold && !self.model { self.folded.get(row).copied().unwrap_or(0) } else { row }
    }

    fn row_of(&self, line: usize) -> usize {
        if self.fold { self.folded.partition_point(|&l| l <= line).saturating_sub(1) } else { line }
    }

    /// The hidden run that holds an original line.
    pub fn run_at(&self, line: usize) -> Option<&Run> {
        self.run_number(line).map(|at| &self.runs[at])
    }

    pub fn run_number(&self, line: usize) -> Option<usize> {
        let at = self.runs.partition_point(|run| run.end <= line);
        self.runs.get(at).filter(|run| run.start <= line).map(|_| at)
    }

    /// Whether the model got any of the rows `from..to`, which are not empty.
    pub fn keeps(&self, from: usize, to: usize) -> bool {
        // Two hidden runs never touch, so rows that end past a run hold a kept line.
        self.run_at(self.line_of(from)).is_none_or(|run| run.end <= self.line_of(to - 1))
    }

    /// 0 to 9, or `None` for a line that was not scored.
    pub fn heat_at(&self, line: usize) -> Option<u8> {
        self.heat.as_bytes().get(line).filter(|b| b.is_ascii_digit()).map(|b| b - b'0')
    }

    pub fn why_at(&self, line: usize) -> Reason {
        self.why.get(line).copied().unwrap_or(Reason::Unknown)
    }

    /// Returns a message when the key cannot do anything here.
    pub fn key(&mut self, code: KeyCode) -> Option<&'static str> {
        match code {
            KeyCode::Char('v') => {
                self.model = !self.model;
                self.left = 0;
            }
            KeyCode::Left => self.left = self.left.saturating_sub(SIDE_STEP),
            KeyCode::Right => {
                let widest = self.source().doc().map_or(0, |doc| doc.widest);
                self.left = (self.left + SIDE_STEP).min(widest.saturating_sub(1));
            }
            KeyCode::Char('f' | 'n' | 'p') if self.model => return Some(zh::ONLY_ORIGINAL),
            KeyCode::Char('f') => self.toggle_fold(),
            KeyCode::Char('n') => return self.jump(true),
            KeyCode::Char('p') => return self.jump(false),
            _ => {
                let len = self.len();
                self.scroll_mut().key(code, len);
            }
        }
        None
    }

    fn toggle_fold(&mut self) {
        let line = self.line_of(self.original_at.cursor);
        let above = self.original_at.cursor - self.original_at.top;
        self.fold = !self.fold;
        self.original_at.cursor = self.row_of(line);
        self.original_at.top = self.original_at.cursor.saturating_sub(above);
        let len = self.len();
        self.original_at.settle(len);
    }

    fn jump(&mut self, forward: bool) -> Option<&'static str> {
        let len = self.len();
        if self.runs.is_empty() || len == 0 {
            return Some(zh::NOTHING_HIDDEN);
        }
        let line = self.line_of(self.original_at.cursor);
        let target = if forward {
            self.runs.get(self.runs.partition_point(|run| run.start <= line))
        } else {
            self.runs[..self.runs.partition_point(|run| run.start < line)].last()
        };
        let Some(start) = target.map(|run| run.start) else {
            return Some(if forward { zh::LAST_HIDDEN } else { zh::FIRST_HIDDEN });
        };
        let row = self.row_of(start);
        self.original_at.jump(row, len);
        None
    }
}

fn head(record: &CallRecord, runs: &[Run], lines: usize) -> Vec<Head> {
    let row = |label, text| Head { label, text, share: None, alert: false };
    let line = |text: &str| cells::one_line(text, HEAD_CHARS);

    let share = record.saved_share();
    let mut sizes = share.map_or(String::new(), |share| zh::saved(&cells::percent(share, 1.0, 0)));
    sizes.push_str(&zh::sizes(
        &cells::count(record.in_tokens as u64),
        &cells::count(record.out_tokens as u64),
        &cells::count(record.in_chars as u64),
        &cells::count(record.out_chars as u64),
    ));
    if record.score_requests > 0 {
        sizes.push_str(&zh::scoring(&cells::millis(record.score_ms), record.score_requests, record.score_failures));
    }

    let mut out = Vec::with_capacity(5);
    if let Some(error) = &record.error {
        out.push(Head { label: zh::HEAD_ERROR, text: line(error), share: None, alert: true });
    }
    for (label, text) in [(zh::HEAD_SOURCE, &record.ctx.source), (zh::HEAD_INTENT, &record.ctx.intent)] {
        if !text.trim().is_empty() {
            out.push(row(label, line(text)));
        }
    }
    out.push(Head { share, ..row(zh::HEAD_SIZE, sizes) });
    if let Some(trace) = &record.trace {
        let mut cut = zh::hidden(runs.iter().map(|run| run.end - run.start).sum(), lines, runs.len());
        match &trace.rank {
            Some(rank) => cut.push_str(&zh::budget(rank.budget, rank.used, rank.cutoff)),
            None => cut.push_str(zh::NOT_RANKED),
        }
        out.push(row(zh::HEAD_RANK, cut));
    }
    out
}
