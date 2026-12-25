//! Port of `shape/window.ts`: spends the character budget on the best lines.
// Loops keep the line indexes of the original, which address several lists at once.
#![allow(clippy::needless_range_loop)]

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::lines::{WITNESS_CHARS, is_marker, norm, pair_key};
use super::state::Seen;
use super::view::SourcePeak;
use crate::text::{is_blank, is_js_space, len16, trim, trim_start};
use crate::types::Reason;

pub const DENSITY_PARTS: [&str; 1] = ["Spotlight ÷ length^¼"];

/// One gap marker's cost, roughly. Costs are signed: showing a line can close a gap.
const FRAME_MARKER: i64 = 40;
/// Rendered width at which a missed peak justifies checking the larger allowance.
const MIN_PEAK_WIDTH: usize = 4 * FRAME_MARKER as usize;

const UNIFORM_LINES: usize = 50;
const UNIFORM_SHARE: f64 = 0.95;
const UNIFORM_SHAPES: usize = 3;
const UNIFORM_SHAPE_SHARE: f64 = 0.05;

/// JavaScript's `\s`.
macro_rules! space {
    () => {
        r"[\s\x{FEFF}--\x{85}]"
    };
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("constant pattern")
}

/// A line of brackets and separators alone, after any read prefix (`12|`, `12:`): no context.
static BARE: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!("^", space!(), "*(?:[0-9]+(?:#[A-Za-z0-9_]+)?[|:])?", space!(), r"*[{}()\[\];,]+", space!(), "*$"))
});
/// A pipe table's rule, under its column names (`| --- | ---: |`).
static TABLE_RULE: LazyLock<Regex> =
    LazyLock::new(|| regex(concat!(r"^\|(?:", space!(), "*:?---+:?", space!(), r"*\|)+$")));
static DIFF_METADATA: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"^(?:index [0-9a-f]+\.\.[0-9a-f]+(?: [0-7]{6})?",
        "|(?:dis)?similarity index [0-9]{1,3}%",
        "|(?:new file|deleted file|old|new) mode [0-7]{6}",
        r"|(?:rename|copy) (?:from|to) [^\n\r\x{2028}\x{2029}]+)$"
    ))
});
static BINARY_SIZE: LazyLock<Regex> = LazyLock::new(|| regex("^(?:literal|delta) [0-9]+$"));
static BASE85_ROW: LazyLock<Regex> = LazyLock::new(|| regex("^[A-Za-z](?:[!-~]{5}){1,13}$"));
static HUNK: LazyLock<Regex> = LazyLock::new(|| regex(r"^@@ -[0-9]+(?:,([0-9]+))? \+[0-9]+(?:,([0-9]+))? @@"));
static STAT_TOTAL: LazyLock<Regex> = LazyLock::new(|| regex(r"^ [0-9]+ files? changed(?-u:\b)"));

/// Rows of the Git file header a diff line needs, inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffHeader {
    pub start: usize,
    pub end: usize,
}

/// Absent for unscored or uniform results, whose ordinary selection is final.
pub struct Passages<'a> {
    pub peaks: &'a [usize],
    pub named: &'a dyn Fn(usize) -> bool,
    /// Only unstructured results may spend extra space from the preview's savings.
    pub preview_chars: Option<usize>,
}

pub struct WindowKnobs<'a> {
    pub budget: usize,
    /// Lines shown on each side of a chosen line.
    pub ctx: usize,
    /// First and last lines reserved before ranking.
    pub head: usize,
    pub tail: usize,
    /// Per line, its pipe table ([`table_of`]); -1 outside tables.
    pub table: &'a [i64],
    pub diff: Option<&'a [Option<DiffHeader>]>,
    /// Lines that may be chosen on their score; the frame and neighbours still show.
    pub pick: Option<&'a [bool]>,
    pub source: Option<&'a [SourcePeak]>,
    pub passages: Option<Passages<'a>>,
}

impl WindowKnobs<'_> {
    fn header(&self, i: usize) -> Option<DiffHeader> {
        self.diff?.get(i).copied().flatten()
    }
}

pub struct Window {
    pub why: Vec<Reason>,
    pub budget: usize,
    pub used: usize,
    /// Item and the characters it cost.
    pub last: Option<(usize, usize)>,
}

pub struct RankedLines {
    /// Per line, its relevance per character; -1 for blank lines.
    pub density: Vec<f64>,
    /// Line indexes by ascending score ([`score_order`]).
    pub order: Vec<usize>,
}

pub struct UniformShape {
    /// Most common first.
    pub shapes: Vec<String>,
    /// Open lines inside the run that have none of the shapes.
    pub differs: Vec<bool>,
    /// Open lines outside the run.
    pub edges: Vec<bool>,
}

/// A trace cell: a [`Reason`], or an `Option` of one whose `None` counts as shown.
pub trait Traced: Copy + Into<Option<Reason>> + From<Reason> {}
impl<T: Copy + Into<Option<Reason>> + From<Reason>> Traced for T {}

fn reason<R: Traced>(cell: R) -> Option<Reason> {
    cell.into()
}

fn shown<R: Traced>(cell: R) -> bool {
    reason(cell).is_none_or(Reason::shows)
}

/// JavaScript's `a - b` as a sort order.
fn compare(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b).unwrap_or(Ordering::Equal)
}

/// Runs of at least `run` lines already seen, in the order one seen text holds them. Lines `keep` marks end a run.
pub fn witnessed_runs(lines: &[String], seen: &[&Seen], run: usize, keep: Option<&[bool]>) -> Vec<bool> {
    let mut mask = vec![false; lines.len()];
    if seen.iter().all(|s| s.lines.is_empty()) {
        return mask;
    }
    let keys: Vec<String> = lines.iter().map(|l| norm(l)).collect();
    let seen_line = |key: &str| seen.iter().any(|s| s.lines.contains(key));
    let seen_pair = |pair: &str| seen.iter().any(|s| s.pairs.contains(pair));
    let open = |i: usize| !keep.is_some_and(|k| k.get(i) == Some(&true)) && !is_marker(&lines[i]);
    let mut i = 0;
    while i < lines.len() {
        if !open(i) || !seen_line(&keys[i]) {
            i += 1;
            continue;
        }
        let mut last = i;
        let mut count = 1;
        // A pair names two lines of a seen text, so a line it reaches is seen or short.
        let mut j = i + 1;
        while j < lines.len() && open(j) {
            if !seen_pair(&pair_key(&keys[j - 1], &keys[j])) {
                break;
            }
            if seen_line(&keys[j]) {
                count += 1;
                last = j;
            }
            j += 1;
        }
        if count >= run {
            if i >= 2 && mask[i - 2] && open(i - 1) {
                let gap = &keys[i - 1];
                let short = len16(gap) < WITNESS_CHARS && (gap.is_empty() || gap.ends_with('{'));
                if short || BARE.is_match(gap) {
                    mask[i - 1] = true;
                }
            }
            mask[i..=last].fill(true);
        }
        i = last + 1;
    }
    mask
}

/// Line indexes by ascending score, shared by peak selection and window density.
pub fn score_order(scores: &[Option<f64>]) -> Vec<usize> {
    let score = |i: usize| scores[i].unwrap_or(0.0);
    let mut order: Vec<usize> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| compare(score(a), score(b)));
    order
}

pub fn rank_lines(lines: &[String], scores: &[Option<f64>]) -> RankedLines {
    let order = score_order(scores);
    let mut density = vec![0.0; lines.len()];
    let denominator = lines.len().saturating_sub(1).max(1) as f64;
    for (place, &i) in order.iter().enumerate() {
        density[i] = if is_blank(&lines[i]) {
            -1.0
        } else {
            place as f64 / denominator / ((len16(&lines[i]) + 1) as f64).powf(0.25)
        };
    }
    RankedLines { density, order }
}

/// Context around a line, looking through a brace to the signature it belongs to.
fn neighborhood(lines: &[String], i: usize, reach: usize) -> (usize, usize) {
    if reach == 0 {
        return (i, i);
    }
    let mut lo = i.saturating_sub(reach);
    let mut hi = (i + reach).min(lines.len() - 1);
    while lo > 0 && BARE.is_match(&lines[lo]) {
        lo -= 1;
    }
    while hi + 1 < lines.len() && BARE.is_match(&lines[hi]) {
        hi += 1;
    }
    (lo, hi)
}

/// Characters of line `i` with its line break.
fn chars_of(width: &[usize], i: usize) -> i64 {
    width[i] as i64 + 1
}

/// Change in gap markers when a hidden line shows between neighbours that are shown (or the text's end) or not.
fn marker_change(left: bool, right: bool) -> i64 {
    match (left, right) {
        (true, true) => -FRAME_MARKER,
        (false, false) => FRAME_MARKER,
        _ => 0,
    }
}

/// Price of the visible text plus one marker per contiguous omission.
fn footprint(width: &[usize], why: &[Reason]) -> i64 {
    let mut chars = 0;
    for i in 0..why.len() {
        if why[i].shows() {
            chars += chars_of(width, i);
        } else if i == 0 || why[i - 1].shows() {
            chars += FRAME_MARKER;
        }
    }
    chars
}

/// Price of showing the hidden lines of `unit` (ascending), as [`footprint`] counts them. With `source`, only the
/// lines it shows are priced.
fn marginal(width: &[usize], why: &[Reason], unit: &[usize], source: Option<&[Reason]>) -> i64 {
    let mut cost = 0;
    let mut previous = None;
    for &j in unit {
        if why[j] != Reason::Budget || source.is_some_and(|s| !s[j].shows()) {
            continue;
        }
        let left = j == 0 || previous == Some(j - 1) || why[j - 1].shows();
        let right = j + 1 == why.len() || why[j + 1].shows();
        cost += chars_of(width, j) + marker_change(left, right);
        previous = Some(j);
    }
    cost
}

/// Level of a Markdown-style heading line: `/^(#{1,6}) \S/`.
fn heading_level(line: &str) -> Option<usize> {
    let text = line.trim_start_matches('#');
    let level = line.len() - text.len();
    let first = text.strip_prefix(' ')?.chars().next()?;
    ((1..=6).contains(&level) && !is_js_space(first)).then_some(level)
}

/// Per line, the column-names line of the pipe table it belongs to; -1 outside tables. A table's structure is a
/// Markdown heading right over it, its column names and the rule under them; without rows it is no table.
pub fn table_of(lines: &[String]) -> Vec<i64> {
    let mut table = vec![-1; lines.len()];
    let mut names: Option<usize> = None;
    for i in 0..lines.len() {
        let row = trim(&lines[i]);
        if !row.starts_with('|') {
            names = None;
        } else if i > 0 && TABLE_RULE.is_match(row) && trim_start(&lines[i - 1]).starts_with('|') {
            names = Some(i - 1);
        } else if let Some(names) = names {
            // The first row claims the structure over it.
            if table[names + 1] != names as i64 {
                let title =
                    lines[..names].iter().rposition(|l| !is_blank(l)).filter(|&t| heading_level(&lines[t]).is_some());
                table[title.unwrap_or(names)..names + 2].fill(names as i64);
            }
            table[i] = names as i64;
        }
    }
    table
}

/// Whether line `i` is a table's title, the blank lines under it, its column names or rule. Structure is never chosen
/// on its own: it shows, and is charged, with a row.
pub fn table_structure(table: &[i64], i: usize) -> bool {
    let names = table[i];
    names >= 0 && i as i64 <= names + 1
}

/// Per line, the Git file header it needs; `None` when no line starts one. A header `witnessed` marks as seen counts
/// as new again when a change under it is new.
pub fn diff_headers(lines: &[String], witnessed: &mut [bool]) -> Option<Vec<Option<DiffHeader>>> {
    let first = lines.iter().position(|l| l.starts_with("diff --git "))?;
    let starts = |i: usize, prefix: &str| lines.get(i).is_some_and(|l| l.starts_with(prefix));
    let mut headers = vec![None; lines.len()];
    let mut header: Option<DiffHeader> = None;
    let mut all_seen = false;
    // A float: the counts come from the text and have no upper bound.
    let mut remaining = 0.0;
    let mut binary_blocks = 0;
    for i in first..lines.len() {
        let line = lines[i].as_str();
        if line.starts_with("diff --git ") {
            let mut end = i;
            // At most two modes, similarity, two rename/copy paths and an index line.
            while end - i < 6 && lines.get(end + 1).is_some_and(|l| DIFF_METADATA.is_match(l)) {
                end += 1;
            }
            // Only a pair before the hunk names files. A deletion and addition inside it can also read `---` / `+++`.
            if starts(end + 1, "--- ") && starts(end + 2, "+++ ") {
                end += 2;
            }
            if starts(end + 1, "Binary files ") || lines.get(end + 1).is_some_and(|l| l == "GIT binary patch") {
                end += 1;
            }
            header = Some(DiffHeader { start: i, end });
            all_seen = true;
            remaining = 0.0;
            binary_blocks = 0;
        } else if let Some(DiffHeader { end, .. }) = header.filter(|h| i > h.end) {
            // A following command (e.g. git status --short) can start with a patch prefix too.
            if lines[end] == "GIT binary patch" {
                // Forward and reverse blocks each have a size line, base85 rows and a blank terminator.
                if i == end + 1 || lines[i - 1].is_empty() {
                    if binary_blocks < 2 && BINARY_SIZE.is_match(line) {
                        binary_blocks += 1;
                    } else {
                        header = None;
                    }
                } else if !line.is_empty() && !BASE85_ROW.is_match(line) {
                    header = None;
                }
            } else if line.starts_with("@@ ") {
                // Context consumes a line on both sides, additions and deletions on just one.
                if let Some(hunk) = HUNK.captures(line) {
                    let count =
                        |group: usize| -> f64 { hunk.get(group).and_then(|m| m.as_str().parse().ok()).unwrap_or(1.0) };
                    remaining = count(1) + count(2);
                } else {
                    header = None;
                }
            } else if remaining > 0.0 && line.starts_with(['+', '-']) {
                remaining -= 1.0;
            } else if remaining > 0.0 && (line.starts_with(' ') || line.is_empty()) {
                // diff.suppressBlankEmpty omits the space on empty context lines.
                remaining -= 2.0;
            } else if !line.starts_with("\\ ") {
                header = None;
            }
        }
        let Some(current) = header else { continue };
        headers[i] = header;
        if all_seen && witnessed.get(i) != Some(&true) {
            let end = (current.end + 1).min(witnessed.len());
            witnessed[current.start.min(end)..end].fill(false);
            all_seen = false;
        }
    }
    Some(headers)
}

/// Sets `unit` to the lines showing `lo..=hi` takes: file or table headers above the range, then the range, completing
/// any file header it ends in.
fn passage(k: &WindowKnobs, lo: usize, mut hi: usize, unit: &mut Vec<usize>) {
    unit.clear();
    if let Some(first) = k.header(lo) {
        unit.extend(first.start..lo.min(first.end + 1));
    }
    if let Some(last) = k.header(hi) {
        hi = hi.max(last.end.min(k.table.len() - 1));
    }
    let row = (lo..=hi).find(|&j| k.table[j] >= 0 && !table_structure(k.table, j));
    if let Some(row) = row {
        let names = k.table[row];
        let mut top = names as usize;
        while top > 0 && k.table[top - 1] == names {
            top -= 1;
        }
        unit.extend(top..lo.min(names as usize + 2));
    }
    unit.extend(lo..=hi);
}

fn hidden_chars(width: &[usize], why: &[Reason], unit: &[usize]) -> i64 {
    unit.iter().filter(|&&j| why[j] == Reason::Budget).map(|&j| chars_of(width, j)).sum()
}

/// Why line `j` shows when its passage is bought for line `center`.
fn passage_reason(table: &[i64], j: usize, center: usize) -> Reason {
    if j == center {
        Reason::Score
    } else if table_structure(table, j) {
        Reason::Structure
    } else {
        Reason::Context
    }
}

/// The window within `budget`. `width[i]` is line i's shown size; lines with `skip` set (already seen) are never
/// chosen. The first and last open lines first, then best-first by `scores` with neighbours.
pub fn frame_lines(width: &[usize], lines: &[String], skip: &[bool], scores: &[f64], knobs: &WindowKnobs) -> Window {
    let k = knobs;
    let n = lines.len();
    let budget = k.budget as i64;
    let mut why: Vec<Reason> = (0..n).map(|i| if skip[i] { Reason::Repeat } else { Reason::Budget }).collect();
    let open: Vec<usize> = (0..n).filter(|&i| !skip[i]).collect();
    let mut used = 0;
    let mut last = None;
    let mut unit = Vec::new();
    let take = |why: &mut [Reason], used: &mut i64, i: usize, reason: Reason| {
        if why[i] == Reason::Budget {
            why[i] = reason;
            *used += chars_of(width, i);
        }
    };
    let head = &open[..k.head.min(open.len())];
    // `slice(-0)` is the whole list.
    let tail = &open[if k.tail == 0 { 0 } else { open.len().saturating_sub(k.tail) }..];
    // Reserve unrelated output before a long rename can spend its share of the frame.
    for &i in head.iter().chain(tail) {
        if k.header(i).is_none() {
            passage(k, i, i, &mut unit);
            for &j in &unit {
                take(&mut why, &mut used, j, Reason::Structure);
            }
        }
    }
    if k.diff.is_some() {
        for &i in head.iter().chain(tail) {
            if k.header(i).is_none() || why[i] != Reason::Budget {
                continue;
            }
            passage(k, i, i, &mut unit);
            if used + hidden_chars(width, &why, &unit) > budget {
                continue;
            }
            for &j in &unit {
                take(&mut why, &mut used, j, Reason::Structure);
            }
        }
    }
    let mut order = open;
    order.retain(|&i| {
        why[i] == Reason::Budget && !is_blank(&lines[i]) && k.pick.is_none_or(|p| p[i]) && !table_structure(k.table, i)
    });
    order.sort_by(|&a, &b| compare(scores[b], scores[a]));
    for i in order {
        if why[i] != Reason::Budget {
            continue;
        }
        let (lo, hi) = neighborhood(lines, i, k.ctx);
        passage(k, lo, hi, &mut unit);
        let mut cost = FRAME_MARKER + hidden_chars(width, &why, &unit);
        if used + cost > budget {
            passage(k, i, i, &mut unit);
            cost = FRAME_MARKER + hidden_chars(width, &why, &unit);
            if used + cost > budget {
                continue;
            }
        }
        for &j in &unit {
            take(&mut why, &mut used, j, passage_reason(k.table, j, i));
        }
        used += FRAME_MARKER;
        last = Some((i, cost as usize));
        if used >= budget {
            break;
        }
    }
    fill_small_gaps(width, &mut why);
    let mut chosen = Window { why, budget: k.budget, used: used as usize, last };
    if let Some(passages) = k.passages.as_ref().filter(|p| !p.peaks.is_empty()) {
        // A table's structure shows with its rows, never as a passage of its own.
        let peaks: Vec<usize> = passages.peaks.iter().copied().filter(|&i| !table_structure(k.table, i)).collect();
        if let Some(preview_chars) = passages.preview_chars
            && cover_hot_passages(&mut chosen, lines, width, k, &peaks, preview_chars)
        {
            return chosen;
        }
        chosen = exchange_passages(chosen, lines, width, k, scores, &peaks, passages.named);
    }
    if let Some(source) = k.source.filter(|s| !s.is_empty()) {
        let view_peaks = k.passages.as_ref().map(|p| p.peaks).unwrap_or_default();
        chosen = source_passages(chosen, lines, width, scores, source, view_peaks);
    }
    for (reason, &skipped) in chosen.why.iter_mut().zip(skip) {
        if skipped && *reason == Reason::Budget {
            *reason = Reason::Repeat;
        }
    }
    chosen
}

/// Lines chosen on score first, then by descending score.
fn chosen_first(prior: &[Reason], scores: &[f64], a: usize, b: usize) -> Ordering {
    let won = |i: usize| prior[i] == Reason::Score;
    won(b).cmp(&won(a)).then_with(|| compare(scores[b], scores[a]))
}

/// Whether a line next to `i` shows.
fn beside_shown(why: &[Reason], i: usize) -> bool {
    (i > 0 && why[i - 1].shows()) || why.get(i + 1).is_some_and(|r| r.shows())
}

/// The window [`source_passages`] builds, bought unit by unit.
struct SourceWindow<'a> {
    width: &'a [usize],
    prior: &'a [Reason],
    owner: HashMap<usize, &'a SourcePeak>,
    why: Vec<Reason>,
    used: i64,
    limit: i64,
    last: Option<(usize, usize)>,
    /// Lines of the current offer, and per line the reason it would show for.
    pending: Vec<usize>,
    reasons: Vec<Option<Reason>>,
}

impl SourceWindow<'_> {
    /// The line and its direct neighbours.
    fn bounds(&self, i: usize) -> (usize, usize) {
        (i.saturating_sub(1), (i + 1).min(self.prior.len() - 1))
    }

    fn add(&mut self, i: usize, reason: Reason) {
        if self.reasons[i].replace(reason).is_none() {
            self.pending.push(i);
        }
    }

    /// Shows `lo..=hi` and what it needs if that fits the limit. `restore` takes only lines the prior window showed.
    fn offer(&mut self, (lo, hi): (usize, usize), center: usize, restore: bool) -> bool {
        for i in self.pending.drain(..) {
            self.reasons[i] = None;
        }
        // A source peak may also be restored as an incumbent seed: its neighbours are not optional there either.
        if self.owner.contains_key(&center) {
            let (before, after) = self.bounds(center);
            for j in before..=after {
                if self.why[j] == Reason::Budget {
                    self.add(j, Reason::Context);
                }
            }
        }
        for i in lo..=hi {
            if self.why[i] != Reason::Budget || (restore && !self.prior[i].shows()) {
                continue;
            }
            let reason = if restore {
                self.prior[i]
            } else if i == center {
                Reason::Score
            } else {
                Reason::Context
            };
            self.add(i, reason);
        }
        // A neighbour may itself belong to a different declaration, or a signature may itself have scored hot.
        let mut at = 0;
        while at < self.pending.len() {
            if let Some(&peak) = self.owner.get(&self.pending[at]) {
                for j in peak.head..=peak.head_end {
                    if !self.why[j].shows() && self.reasons[j].is_none() {
                        self.add(j, Reason::Structure);
                    }
                }
            }
            at += 1;
        }
        let mut cost = 0;
        for &i in &self.pending {
            let left = i == 0 || self.why[i - 1].shows() || self.reasons[i - 1].is_some();
            let right = i + 1 == self.why.len() || self.why[i + 1].shows();
            cost += chars_of(self.width, i) + marker_change(left, right);
        }
        if self.used + cost > self.limit {
            return false;
        }
        for &i in &self.pending {
            if let Some(reason) = self.reasons[i] {
                self.why[i] = reason;
            }
        }
        if self.reasons[center] == Some(Reason::Score) {
            self.last = Some((center, chars_of(self.width, center).max(cost) as usize));
        }
        self.used += cost;
        true
    }
}

/// The outline already paid for a skeleton. Exchange its visible text for source-ranked passages, buying the center,
/// its immediate neighbours and its enclosing declaration as one unit. Shared rows are charged once.
fn source_passages(
    compact: Window,
    lines: &[String],
    width: &[usize],
    priority: &[f64],
    peaks: &[SourcePeak],
    view_peaks: &[usize],
) -> Window {
    let prior = compact.why.as_slice();
    let n = prior.len();
    let complete = |p: &SourcePeak| {
        let near = p.line.saturating_sub(1)..=(p.line + 1).min(n - 1);
        !prior[near].contains(&Reason::Budget) && (p.head..=p.head_end).all(|i| prior[i].shows())
    };
    if peaks.iter().all(complete) {
        return compact;
    }

    let mut next = SourceWindow {
        width,
        prior,
        owner: peaks.iter().map(|p| (p.line, p)).collect(),
        why: prior.iter().map(|&r| if r == Reason::Repeat { r } else { Reason::Budget }).collect(),
        used: FRAME_MARKER,
        limit: compact.budget as i64,
        last: None,
        pending: Vec::new(),
        reasons: vec![None; n],
    };
    let mut visible_chars = 0;
    let mut gaps = 0;
    let mut retained = Vec::new();
    for i in 0..n {
        if !prior[i].shows() {
            if i == 0 || prior[i - 1].shows() {
                gaps += 1;
            }
            continue;
        }
        visible_chars += chars_of(width, i);
        retained.push(i);
        if prior[i] == Reason::Structure || priority[i] >= 20.0 {
            next.offer((i, i), i, true);
        }
    }
    // Fragmented source snippets need more gap markers. Pay those from the previous window's text allowance.
    next.limit = next.used.max(next.limit.min(visible_chars + gaps * (FRAME_MARKER / 2)));
    for p in peaks {
        if complete(p) {
            next.offer(next.bounds(p.line), p.line, true);
        }
    }
    // Line and price; the first bid goes first whatever it costs.
    let mut bids: Vec<(usize, i64)> = Vec::new();
    let mut bid = |line: usize, head: usize, head_end: usize| {
        let (lo, hi) = next.bounds(line);
        let mut price = 0;
        for j in head..=head_end {
            if !next.why[j].shows() {
                price += chars_of(width, j);
            }
        }
        for j in lo..=hi {
            if (j < head || j > head_end) && next.why[j] == Reason::Budget {
                price += chars_of(width, j);
            }
        }
        if price > 0 {
            bids.push((line, if bids.is_empty() { 0 } else { price }));
        }
    };
    for p in peaks {
        bid(p.line, p.head, p.head_end);
    }
    for &i in view_peaks {
        if !next.owner.contains_key(&i) {
            bid(i, i, i);
        }
    }
    bids.sort_by_key(|&(_, price)| price);
    for (line, _) in bids {
        next.offer(next.bounds(line), line, false);
    }
    retained.sort_by(|&a, &b| chosen_first(prior, priority, a, b));
    for i in retained {
        if next.why[i] != Reason::Budget {
            continue;
        }
        if (prior[i] == Reason::Context || is_marker(&lines[i])) && !beside_shown(&next.why, i) {
            continue;
        }
        let reach = usize::from(prior[i] == Reason::Score);
        if !next.offer(neighborhood(lines, i, reach), i, true) {
            next.offer((i, i), i, true);
        }
    }
    let SourceWindow { why, used, last, .. } = next;
    Window { why, budget: compact.budget, used: used as usize, last }
}

/// Shows again the lines of `unit` that `prior` showed.
fn restore(why: &mut [Reason], prior: &[Reason], unit: &[usize]) {
    for &j in unit {
        if prior[j].shows() {
            why[j] = prior[j];
        }
    }
}

/// Complete missing peak passages by trading out ordinary text, not by growing the window. At most half the priced
/// window pays for new text; leftover space goes back to the compact selection.
fn exchange_passages(
    initial: Window,
    lines: &[String],
    width: &[usize],
    k: &WindowKnobs,
    scores: &[f64],
    peaks: &[usize],
    named: &dyn Fn(usize) -> bool,
) -> Window {
    let prior = initial.why.as_slice();
    let n = lines.len();
    let reach = |i: usize| usize::from(prior[i] == Reason::Score);
    let mut why: Vec<Reason> = prior.iter().map(|&r| if r == Reason::Repeat { r } else { Reason::Budget }).collect();
    let mut unit = Vec::new();
    let mut retained = Vec::new();
    for i in 0..n {
        if !prior[i].shows() || table_structure(k.table, i) {
            continue;
        }
        retained.push(i);
        if named(i) {
            let (lo, hi) = neighborhood(lines, i, reach(i));
            passage(k, lo, hi, &mut unit);
            restore(&mut why, prior, &unit);
        } else if prior[i] == Reason::Structure {
            passage(k, i, i, &mut unit);
            restore(&mut why, prior, &unit);
        }
    }
    // Line, passage and priority.
    let mut bids: Vec<(usize, Vec<usize>, i64)> = Vec::new();
    for &line in peaks {
        let (lo, hi) = neighborhood(lines, line, 1);
        passage(k, lo, hi, &mut unit);
        if prior[line].shows() {
            restore(&mut why, prior, &unit);
        }
        let missing = hidden_chars(width, prior, &unit);
        // Give the highest-ranked missing passage first refusal; then prefer cheap completions, ties by rank.
        if missing > 0 {
            let priority = if bids.is_empty() { 0 } else { missing };
            bids.push((line, std::mem::take(&mut unit), priority));
        }
    }
    if bids.is_empty() {
        return initial;
    }
    let limit = footprint(width, prior).min(initial.budget as i64);
    let mut used = footprint(width, &why);
    if used >= limit {
        return initial;
    }

    let mut new_chars = 0;
    let mut last = initial.last;
    bids.sort_by_key(|bid| bid.2);
    for (line, bid, _) in bids {
        let fresh: i64 = bid
            .iter()
            .filter(|&&j| why[j] == Reason::Budget && prior[j] == Reason::Budget)
            .map(|&j| chars_of(width, j))
            .sum();
        if fresh == 0 || 2 * (new_chars + fresh) > limit {
            continue;
        }
        let cost = marginal(width, &why, &bid, None);
        if used + cost > limit {
            continue;
        }
        new_chars += fresh;
        used += cost;
        if why[line] == Reason::Budget {
            last = Some((line, chars_of(width, line).max(cost) as usize));
        }
        for j in bid {
            if why[j] == Reason::Budget {
                why[j] = if prior[j].shows() { prior[j] } else { passage_reason(k.table, j, line) };
            }
        }
    }
    if new_chars == 0 {
        return initial;
    }
    retained.sort_by(|&a, &b| chosen_first(prior, scores, a, b));
    for i in retained {
        if why[i].shows() {
            continue;
        }
        // A context line whose whole passage is gone need not start a new island.
        if prior[i] == Reason::Context && !beside_shown(&why, i) {
            continue;
        }
        let (lo, hi) = neighborhood(lines, i, reach(i));
        passage(k, lo, hi, &mut unit);
        let mut cost = marginal(width, &why, &unit, Some(prior));
        if used + cost > limit {
            passage(k, i, i, &mut unit);
            cost = marginal(width, &why, &unit, Some(prior));
            if used + cost > limit {
                continue;
            }
        }
        restore(&mut why, prior, &unit);
        used += cost;
    }
    let last = last.filter(|&(item, _)| why[item] == Reason::Score);
    Window { why, budget: initial.budget, used: used as usize, last }
}

/// Delimiters may supply context; they do not qualify as independent evidence.
fn is_separator(text: &str) -> bool {
    let fence = text
        .strip_prefix("```")
        .is_some_and(|tag| tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    fence || text.chars().all(|c| "{}()[];,.*|:=+-•…`".contains(c) || is_js_space(c))
}

/// Fold a shown island containing only dividers into its surrounding gap, after structural context is complete.
pub fn fold_dividers(window: &mut Window, lines: &[String]) {
    let mut i = 0;
    while i < lines.len() {
        if !window.why[i].shows() {
            i += 1;
            continue;
        }
        let mut j = i;
        let mut empty = true;
        while j < lines.len() && window.why[j].shows() {
            empty = empty
                && window.why[j] != Reason::Structure
                && matches!(trim(&lines[j]), "" | "..." | "…" | "- •" | "---");
            j += 1;
        }
        if empty {
            window.why[i..j].fill(Reason::Budget);
            if window.last.is_some_and(|(item, _)| (i..j).contains(&item)) {
                window.last = None;
            }
        }
        i = j;
    }
}

/// Scorable, unseen content in the inspector's highest heat bucket; equal scores share a percentile. `order` is
/// [`score_order`] of `spot`.
pub fn peak_lines(lines: &[String], skip: Option<&[bool]>, spot: &[Option<f64>], order: &[usize]) -> Vec<usize> {
    let scored: Vec<usize> = order.iter().copied().filter(|&i| spot[i].is_some()).collect();
    let mut peaks = Vec::new();
    let mut end = scored.len();
    while end > 0 {
        let mut a = end - 1;
        while a > 0 && spot[scored[a - 1]] == spot[scored[end - 1]] {
            a -= 1;
        }
        let rank = if scored.len() == 1 { 1.0 } else { (a + end - 1) as f64 / (2 * (scored.len() - 1)) as f64 };
        if (9.0 * rank + 0.5).floor() != 9.0 {
            break;
        }
        peaks.extend(
            scored[a..end]
                .iter()
                .copied()
                .filter(|&i| !skip.is_some_and(|s| s[i]) && !is_marker(&lines[i]) && !is_separator(&norm(&lines[i]))),
        );
        end = a;
    }
    peaks
}

/// The `count` lines with the highest scores that a window can choose, best first; of equal ones the earlier.
/// Density ranks by place and length, so among thousands of lines a short good one passes a longer, far better one.
pub fn best_lines(lines: &[String], skip: &[bool], spot: &[Option<f64>], table: &[i64], count: usize) -> Vec<usize> {
    if count == 0 {
        return Vec::new();
    }
    let score = |i: usize| spot[i].unwrap_or(0.0);
    let mut best: Vec<usize> = (0..lines.len())
        .filter(|&i| spot[i].is_some() && !skip[i] && !is_blank(&lines[i]) && !table_structure(table, i))
        .collect();
    best.sort_by(|&a, &b| compare(score(b), score(a)));
    best.truncate(count);
    best
}

/// Try to cover every peak without evictions under the bounded large-preview allowance; leave no partial expansion.
fn cover_hot_passages(
    window: &mut Window,
    lines: &[String],
    width: &[usize],
    k: &WindowKnobs,
    peaks: &[usize],
    preview_chars: usize,
) -> bool {
    if !peaks.iter().any(|&i| window.why[i] == Reason::Budget && width[i] >= MIN_PEAK_WIDTH) {
        return false;
    }
    let ceiling = (2 * window.budget).min(preview_chars / 6) as i64;
    let mut used = footprint(width, &window.why);
    if ceiling <= used {
        return false;
    }
    let mut added = Vec::new();
    let mut last = window.last;
    let mut unit = Vec::new();
    for &i in peaks {
        let (lo, hi) = neighborhood(lines, i, 1);
        passage(k, lo, hi, &mut unit);
        if !unit.iter().any(|&j| window.why[j] == Reason::Budget) {
            continue;
        }
        let cost = marginal(width, &window.why, &unit, None);
        if used + cost > ceiling {
            for j in added {
                window.why[j] = Reason::Budget;
            }
            return false;
        }
        if window.why[i] == Reason::Budget {
            last = Some((i, chars_of(width, i).max(cost) as usize));
        }
        for &j in &unit {
            if window.why[j] == Reason::Budget {
                added.push(j);
                window.why[j] = passage_reason(k.table, j, i);
            }
        }
        used += cost;
    }
    window.used = used as usize;
    window.last = last;
    window.budget = window.budget.max(window.used);
    true
}

/// Shows each hidden run of one line, or of two lines with at most two markers' worth of text, between shown lines:
/// such a run costs about what its marker does. A gap and an already-seen fragment are runs of their own.
pub fn fill_small_gaps<R: Traced>(width: &[usize], why: &mut [R]) {
    let n = why.len();
    for i in 1..n.saturating_sub(1) {
        if shown(why[i]) || !shown(why[i - 1]) {
            continue;
        }
        let repeat = |r: R| reason(r) == Some(Reason::Repeat);
        let seen = repeat(why[i]);
        let mut j = i;
        while j < n && j - i < 2 && !shown(why[j]) && repeat(why[j]) == seen {
            j += 1;
        }
        if j >= n || !shown(why[j]) {
            continue;
        }
        let chars: i64 = (i..j).map(|g| chars_of(width, g)).sum();
        if j - i > 1 && chars > FRAME_MARKER * 2 {
            continue;
        }
        why[i..j].fill(R::from(Reason::Context));
    }
}

/// Shows, as structure, the headings over kept lines: a line shown without them names nothing. Blank lines pull no
/// heading, and only lines hidden by rank or budget are shown.
pub fn keep_headings<R: Traced>(lines: &[String], why: &mut [R]) {
    // Line and level of the headings open above the current line, outermost first.
    let mut open: Vec<(usize, usize)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let heading = heading_level(line);
        if let Some(level) = heading {
            while open.last().is_some_and(|h| h.1 >= level) {
                open.pop();
            }
        }
        if shown(why[i]) && !is_blank(line) {
            for &(h, _) in &open {
                if reason(why[h]) == Some(Reason::Budget) {
                    why[h] = R::from(Reason::Structure);
                }
            }
        }
        if let Some(level) = heading {
            open.push((i, level));
        }
    }
}

/// A `git log` commit's first line: `/^commit [0-9a-f]{7,40}\b/`.
pub fn is_commit(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("commit ") else { return false };
    let hex = rest.bytes().take_while(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')).count();
    let word_goes_on = rest.as_bytes().get(hex).is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_');
    (7..=40).contains(&hex) && !word_goes_on
}

fn is_commit_header(line: &str) -> bool {
    line.split_once(':')
        .is_some_and(|(key, _)| matches!(key, "Merge" | "Author" | "AuthorDate" | "Commit" | "CommitDate" | "Date"))
}

/// Shows, as structure, the record of the commit every shown line of `git log` output sits under: its header lines,
/// subject and `--stat` total, seen before or not.
pub fn keep_commit_headers<R: Traced>(lines: &[String], why: &mut [R]) {
    fn open<R: Traced>(why: &mut [R], i: usize) {
        if matches!(reason(why[i]), Some(Reason::Budget | Reason::Repeat)) {
            why[i] = R::from(Reason::Structure);
        }
    }
    // The commit line above the current one, until its record is shown.
    let mut header = None;
    for i in 0..lines.len() {
        if is_commit(&lines[i]) {
            header = Some(i);
            continue;
        }
        if is_blank(&lines[i]) || !shown(why[i]) {
            continue;
        }
        let Some(commit) = header.take() else { continue };
        open(why, commit);
        let mut h = commit + 1;
        while h < lines.len() && is_commit_header(&lines[h]) {
            open(why, h);
            h += 1;
        }
        while h < lines.len() && is_blank(&lines[h]) {
            h += 1;
        }
        if h < lines.len() && !is_commit(&lines[h]) {
            open(why, h);
        }
        for end in h + 1..lines.len() {
            if is_commit(&lines[end]) {
                break;
            }
            if STAT_TOTAL.is_match(&lines[end]) {
                open(why, end);
                break;
            }
        }
    }
}

/// A line with its numbers blanked: lines of one shape say the same thing with other counts.
pub fn line_shape(line: &str) -> String {
    let mut shape = String::with_capacity(line.len());
    let mut number = false;
    for c in line.chars() {
        let digit = c.is_ascii_digit();
        if !digit {
            shape.push(c);
        } else if !number {
            shape.push('N');
        }
        number = digit;
    }
    shape
}

/// The one to three line shapes output repeats, when it has enough open lines and they cover nearly all of them.
/// Blank lines and markers neither count nor differ.
pub fn uniform_shape(lines: &[String], skip: &[bool]) -> Option<UniformShape> {
    // Per counted line, its shape as an index into `found`: the shape's first line and count.
    let mut ids: HashMap<String, usize> = HashMap::new();
    let mut found: Vec<(usize, usize)> = Vec::new();
    let mut open = 0;
    let shape_of: Vec<Option<usize>> = lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            if skip[i] || is_blank(line) || is_marker(line) {
                return None;
            }
            open += 1;
            let id = *ids.entry(line_shape(line)).or_insert_with(|| {
                found.push((i, 0));
                found.len() - 1
            });
            found[id].1 += 1;
            Some(id)
        })
        .collect();
    if open < UNIFORM_LINES {
        return None;
    }
    let share = |of: f64| open as f64 * of;
    let mut ranked: Vec<usize> = (0..found.len()).collect();
    ranked.sort_by(|&a, &b| found[b].1.cmp(&found[a].1));
    let mut kept: Vec<usize> = Vec::new();
    let mut covered = 0;
    for id in ranked {
        let count = found[id].1;
        if covered as f64 >= share(UNIFORM_SHARE)
            || kept.len() == UNIFORM_SHAPES
            || (count as f64) < share(UNIFORM_SHAPE_SHARE)
        {
            break;
        }
        kept.push(id);
        covered += count;
    }
    if (covered as f64) < share(UNIFORM_SHARE) {
        return None;
    }
    let shaped = |id: &Option<usize>| id.is_some_and(|id| kept.contains(&id));
    let from = shape_of.iter().position(shaped)?;
    let to = shape_of.iter().rposition(shaped)?;
    Some(UniformShape {
        shapes: kept.iter().map(|&id| line_shape(&lines[found[id].0])).collect(),
        differs: shape_of.iter().enumerate().map(|(i, id)| id.is_some() && !shaped(id) && i > from && i < to).collect(),
        edges: shape_of.iter().enumerate().map(|(i, id)| id.is_some() && (i < from || i > to)).collect(),
    })
}

/// Unified diff text (`git diff`, a `.patch` read back): a hunk header and a file header.
pub fn is_diff(lines: &[String]) -> bool {
    let hunk = |l: &String| l.strip_prefix("@@ -").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()));
    let file = |l: &String| ["diff --git ", "+++ ", "--- a/"].iter().any(|p| l.starts_with(p));
    lines.iter().any(hunk) && lines.iter().any(file)
}

/// A picture or matrix: at least 10 nonblank lines, 60% of them of one length (±1, at least 8), drawn from at most 16
/// distinct characters besides the space. Any line subset of one is meaningless.
pub fn is_grid(lines: &[String]) -> bool {
    let rows: Vec<(&str, usize)> = lines.iter().filter(|l| !is_blank(l)).map(|l| (l.as_str(), len16(l))).collect();
    if rows.len() < 10 {
        return false;
    }
    let mut count: HashMap<usize, usize> = HashMap::new();
    // Lengths as they first occur: the first of equally common ones wins.
    let mut lengths = Vec::new();
    for &(_, len) in &rows {
        let seen = count.entry(len).or_default();
        if *seen == 0 {
            lengths.push(len);
        }
        *seen += 1;
    }
    let of = |len: usize| count.get(&len).copied().unwrap_or(0);
    let mut mode = 0;
    let mut best = 0;
    for len in lengths {
        let near = of(len) + of(len - 1) + of(len + 1);
        if near > best {
            best = near;
            mode = len;
        }
    }
    if (best as f64) < rows.len() as f64 * 0.6 || mode < 8 {
        return false;
    }
    let mut chars = HashSet::new();
    for (row, len) in rows {
        if len.abs_diff(mode) <= 1 {
            chars.extend(row.chars().filter(|&c| c != ' '));
            if chars.len() > 16 {
                return false;
            }
        }
    }
    true
}
