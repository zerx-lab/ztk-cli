//! Port of `shape/outline.ts`: folds the bodies of source code that the call does not need.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::LazyLock;

use regex::Regex;

use super::command::{ReadTarget, file_lines, is_source_path, read_targets, resolve_target};
use super::run::{Origin, RankCut, Recovery, Run, bump, note_rank, note_why, score_lines, span_shares};
use super::state::ShapeState;
use super::view::{LineRun, SourcePeak, View, render_folds};
use super::window::{peak_lines, score_order};
use crate::text::{is_blank, len16, trim, trim_start};
use crate::types::Reason;

const MIN_WINDOW: usize = 200;
const TARGET_SHARE: f64 = 0.2;
const KEEP_SHARE: f64 = 0.15;
/// Bodies shorter than this never fold.
const MIN_FOLD: usize = 6;
/// A folded body opens at this share of the window's best block.
const KEEP_CUT: f64 = 0.5;
/// Lines shown either side of the hottest line when the best block is over budget.
const HOT_REACH: usize = 10;
/// Folded containers larger than this always unfold one level, so member signatures show.
const OPEN_ALWAYS: usize = 200;
/// An outline that hides less than this share of the window is dropped.
const MIN_HIDDEN: f64 = 0.2;
/// Shorter names are too generic to count as named in the conversation.
const MIN_NAME: usize = 4;
const OUTLINE_PART: &str = "Spotlight, block ÷ best block";
/// Lines a multi-line signature may span above the line that opens the body.
const SIGNATURE_LINES: usize = 20;
/// Larger printed line numbers are not line numbers; also keeps line arithmetic from overflowing.
const MAX_LINE: usize = 1 << 31;

/// Compiles a pattern whose `\s`, `\w` and `\b` mean what they mean in JavaScript.
fn js_regex(pattern: &str) -> Regex {
    let pattern = pattern
        .replace(
            r"\s",
            r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]",
        )
        .replace(r"\w", "[A-Za-z0-9_]")
        .replace(r"\b", r"(?-u:\b)");
    Regex::new(&pattern).expect("constant pattern")
}

static BLOCK_NAME: LazyLock<Regex> = LazyLock::new(|| {
    js_regex(concat!(
        r"(?:def|class|function\*?|interface|enum|type|const|let|var|async\s+def)\s+([A-Za-z_$][\w$]*)",
        r"|([A-Za-z_$][\w$]*)\s*(?:<[^>]*>)?\s*\(",
        r"|([A-Za-z_$][\w$]*)\s*[:=]\s*(?:async\s*)?(?:\(|function)",
    ))
});

static DECLARES: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"\b(?:def|fn|func|function|class|struct|interface|trait|enum)\b|=>"));

static CONTROL: LazyLock<Regex> = LazyLock::new(|| {
    js_regex(
        r"^(?:\}\s*)?(?:if|for|while|switch|catch|with|match|else|elif|except|return|throw|raise|yield|case|let|const|var)\b",
    )
});

static SEARCH_CONTEXT: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"\b(?:grep|rg)\b[^|\n]*(?:\s-[A-Za-z]*[ABC]\s*[0-9]|--context)"));

static SINGLE_FILE: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"\b(?:grep|rg)\b[^|;&\n]*\s([\w./-]+\.\w+)\s*(?:$|[;|&\n])"));

static NAMED_ROW: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"^([\w./@+-]+\.\w+)[:-]([0-9]+)[:-]([^\n\r\x{2028}\x{2029}]*)$"));

static BARE_ROW: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^()([0-9]+)[:-]([^\n\r\x{2028}\x{2029}]*)$"));

pub struct Outline {
    pub view: View,
    /// 1-based inclusive file lines.
    pub folded: Vec<(usize, usize)>,
}

#[derive(Default)]
pub struct Outlined {
    pub view: Option<View>,
    /// Some window was a read of folded code, shown whole.
    pub recovery: bool,
}

#[derive(Default)]
pub struct BashOutline {
    pub text: Option<String>,
    pub peaks: Option<Vec<SourcePeak>>,
    pub scores: Option<Vec<Option<f64>>>,
    pub recovery: bool,
}

/// A header line and its more-indented body `from..=to`. `children` index the arena in [`Blocks`].
struct FoldBlock<'a> {
    head: usize,
    from: usize,
    to: usize,
    children: Vec<usize>,
    name: &'a str,
}

impl FoldBlock<'_> {
    fn size(&self) -> usize {
        self.to - self.from + 1
    }
}

/// A declaration's signature rows `from..=to` and last body row, nested under its lexical owner.
struct Signature {
    from: usize,
    to: usize,
    end: usize,
    parent: Option<usize>,
}

/// Indentation width: a space counts 1, a tab 4.
fn indent_of(line: &str) -> usize {
    let mut n = 0;
    for b in line.bytes() {
        match b {
            b' ' => n += 1,
            b'\t' => n += 4,
            _ => break,
        }
    }
    n
}

fn block_name(line: &str) -> Option<&str> {
    let groups = BLOCK_NAME.captures(line)?;
    groups.iter().skip(1).flatten().next().map(|name| name.as_str())
}

fn closes_bracket(line: &str) -> bool {
    trim_start(line).starts_with([')', ']'])
}

struct Blocks<'a> {
    lines: &'a [String],
    blank: Vec<bool>,
    indent: Vec<usize>,
    arena: Vec<FoldBlock<'a>>,
    /// Ordered by `to`.
    signatures: Vec<Signature>,
}

impl<'a> Blocks<'a> {
    fn new(lines: &'a [String]) -> Self {
        Blocks {
            lines,
            blank: lines.iter().map(|l| is_blank(l)).collect(),
            indent: lines.iter().map(|l| indent_of(l)).collect(),
            arena: Vec::new(),
            signatures: Vec::new(),
        }
    }

    /// The line that names what opens at `head`: above a closing multi-line signature or a lone brace.
    fn signature_start(&self, head: usize) -> usize {
        let line = &self.lines[head];
        if !(closes_bracket(line) || trim(line) == "{") || BLOCK_NAME.is_match(line) {
            return head;
        }
        for k in (head.saturating_sub(SIGNATURE_LINES)..head).rev() {
            if self.blank[k] || self.indent[k] > self.indent[head] {
                continue;
            }
            if self.indent[k] < self.indent[head] {
                break;
            }
            if BLOCK_NAME.is_match(&self.lines[k]) {
                return k;
            }
            if !closes_bracket(&self.lines[k]) {
                break;
            }
        }
        head
    }

    /// First body line that can fold when the body opens at `open`: a docstring there stays with the header, whole
    /// up to 3 lines, else its first line.
    fn body_from(&self, head: usize, open: usize, end: usize) -> usize {
        let first = trim(&self.lines[open]);
        let text = first.trim_start_matches(['r', 'R', 'u', 'U', 'b', 'B']);
        if first.len() - text.len() > 2 {
            return head + 1;
        }
        let quote = if text.starts_with("\"\"\"") {
            "\"\"\""
        } else if text.starts_with("'''") {
            "'''"
        } else {
            return head + 1;
        };
        let mut close = open;
        if text.rfind(quote) == Some(0) {
            close = open + 1;
            while close < end && !self.lines[close].contains(quote) {
                close += 1;
            }
        }
        if close - open < 3 { close + 1 } else { open + 1 }
    }

    /// Blocks headed in `from..=to` by lines indented at least `min_indent`; children of bodies too short to fold lift.
    fn build(&mut self, from: usize, to: usize, min_indent: usize, parent: Option<usize>) -> Vec<usize> {
        let mut out = Vec::new();
        let mut i = from;
        while i <= to {
            let head = i;
            i += 1;
            if self.blank[head] || self.indent[head] < min_indent {
                continue;
            }
            let Some(open) = (head + 1..=to).find(|&j| !self.blank[j]) else {
                continue;
            };
            if self.indent[open] <= self.indent[head] {
                continue;
            }
            let mut end = open;
            for k in open..=to {
                if self.blank[k] {
                    continue;
                }
                if self.indent[k] <= self.indent[head] {
                    break;
                }
                end = k;
            }
            let body_from = self.body_from(head, open, end);
            let lines = self.lines;
            let start = self.signature_start(head);
            let name = block_name(&lines[start]).unwrap_or("");
            let mut owner = parent;
            if !name.is_empty() {
                let header = trim_start(&lines[start]);
                if DECLARES.is_match(header) || (header.contains('(') && !CONTROL.is_match(header)) {
                    owner = Some(self.signatures.len());
                    self.signatures.push(Signature { from: start, to: head, end, parent });
                }
            }
            let children = self.build(body_from, end, self.indent[head] + 1, owner);
            if end + 1 >= body_from + MIN_FOLD {
                out.push(self.arena.len());
                self.arena.push(FoldBlock { head, from: body_from, to: end, children, name });
            } else {
                out.extend(children);
            }
            i = end + 1;
        }
        out
    }
}

/// Innermost declaration enclosing a source row.
fn enclosing_signature(signatures: &[Signature], line: usize) -> Option<&Signature> {
    let at = signatures.partition_point(|s| s.to <= line);
    if let Some(next) = signatures.get(at)
        && next.from <= line
    {
        return Some(next);
    }
    let mut found = &signatures[at.checked_sub(1)?];
    while line > found.end {
        found = &signatures[found.parent?];
    }
    Some(found)
}

/// The non-blank run around the hottest line of `b`'s body, or `None` when no line of it has a score.
fn hot_run(content: &[String], scores: &[Option<f64>], b: &FoldBlock) -> Option<LineRun> {
    let mut hot = None;
    let mut top = f64::NEG_INFINITY;
    for i in b.from..=b.to {
        if let Some(s) = scores.get(i).copied().flatten()
            && s > top
        {
            top = s;
            hot = Some(i);
        }
    }
    let hot = hot?;
    let mut from = hot;
    while from > b.from.max(hot.saturating_sub(HOT_REACH)) && !is_blank(&content[from - 1]) {
        from -= 1;
    }
    let mut to = hot;
    while to < b.to.min(hot + HOT_REACH) && !is_blank(&content[to + 1]) {
        to += 1;
    }
    Some(LineRun { from, to })
}

/// Per window line, why it shows; `Folded` lines hide.
struct Cut {
    why: Vec<Reason>,
    /// Lines revealed so far.
    kept: usize,
}

impl Cut {
    fn hides(&self, i: usize) -> bool {
        self.why[i] == Reason::Folded
    }

    fn reveal(&mut self, from: usize, to: usize, reason: Reason) {
        for why in &mut self.why[from..=to] {
            if *why == Reason::Folded {
                *why = reason;
                self.kept += 1;
            }
        }
    }
}

/// `content` is the window's source lines, `shown` the same lines as printed, `first` the file line of `content[0]`,
/// `origin` where the lines are in the run's base. `None` when an outline would hide too little.
pub fn outline_window(
    run: &mut Run,
    content: &[String],
    shown: &[String],
    first: usize,
    origin: &Origin,
) -> Option<Outline> {
    let n = content.len();
    if n < MIN_WINDOW {
        return None;
    }
    let mut parsed = Blocks::new(content);
    let mut leaves = parsed.build(0, n - 1, 0, None);
    if leaves.is_empty() {
        return None;
    }
    let Blocks { arena: blocks, signatures, .. } = parsed;
    // Lines a folded block hides beyond its one marker.
    let saved = |ids: &[usize]| ids.iter().map(|&id| blocks[id].size() - 1).sum::<usize>();

    let mut visible = n - saved(&leaves);
    let target = TARGET_SHARE * n as f64;
    // Unfold the largest container that may open: any over OPEN_ALWAYS lines, others while the outline stays small.
    loop {
        let limit = if (visible as f64) < target { 2.0 * target } else { target };
        let mut pick: Option<(usize, usize)> = None;
        for (at, &id) in leaves.iter().enumerate() {
            let b = &blocks[id];
            if b.children.is_empty() || pick.is_some_and(|(p, _)| blocks[leaves[p]].size() >= b.size()) {
                continue;
            }
            let after = visible + b.size() - 1 - saved(&b.children);
            if after as f64 > limit && b.size() <= OPEN_ALWAYS {
                continue;
            }
            pick = Some((at, after));
        }
        let Some((at, after)) = pick else { break };
        let opened = leaves.remove(at);
        leaves.extend_from_slice(&blocks[opened].children);
        visible = after;
    }

    let mut score = vec![0.0_f64; blocks.len()];
    let mut named = vec![false; blocks.len()];
    let mut named_count = 0;
    for &id in &leaves {
        let name = blocks[id].name;
        if name.len() >= MIN_NAME && run.state.names.contains(name) {
            score[id] = 2.0;
            named[id] = true;
            named_count += 1;
        }
    }
    // Shares of all leaves, in the order of `leaves`: a named block can be the window's best.
    let mut share: Option<Vec<f64>> = None;
    let mut scores: Option<Vec<Option<f64>>> = None;
    if named_count < leaves.len() {
        scores = score_lines(run, content, Some(origin));
        if let Some(scores) = &scores {
            let spans: Vec<_> = leaves.iter().map(|&id| (blocks[id].head, blocks[id].to)).collect();
            let shares = span_shares(scores, &spans);
            for (&id, &s) in leaves.iter().zip(&shares) {
                if !named[id] {
                    score[id] = s;
                }
            }
            share = Some(shares);
        }
    }

    let budget = (KEEP_SHARE * n as f64).floor() as usize;
    let mut cut = Cut { why: vec![Reason::Structure; n], kept: 0 };
    for &id in &leaves {
        cut.why[blocks[id].from..=blocks[id].to].fill(Reason::Folded);
    }
    let mut ranked = leaves.clone();
    ranked.sort_by(|&a, &b| {
        score[b].partial_cmp(&score[a]).unwrap_or(Ordering::Equal).then_with(|| blocks[a].from.cmp(&blocks[b].from))
    });
    for &id in ranked.iter().take_while(|&&id| named[id]) {
        let b = &blocks[id];
        if cut.kept + b.size() <= budget {
            cut.reveal(b.from, b.to, Reason::Named);
        }
    }

    // Buy peaks at source coordinates, before any marker can stand in for the line that earned the score.
    let mut peaks: Vec<SourcePeak> = Vec::new();
    let mut rescued_body = false;
    if let Some(scores) = &scores {
        for line in peak_lines(content, None, scores, &score_order(scores)) {
            let signature = enclosing_signature(&signatures, line);
            let (head, head_end) = signature.map_or((line, line), |s| (s.from, s.to));
            let lo = line.saturating_sub(1);
            let hi = (line + 1).min(n - 1);
            let cost = (head..=head_end).filter(|&i| cut.hides(i)).count()
                + (lo..=hi).filter(|&i| (i < head || i > head_end) && cut.hides(i)).count();
            if cut.kept + cost > budget {
                continue;
            }
            rescued_body |= cut.hides(line);
            if signature.is_some() {
                cut.reveal(head, head_end, Reason::Structure);
            }
            cut.reveal(lo, hi, Reason::Context);
            if cut.why[line] == Reason::Context {
                cut.why[line] = Reason::Score;
            }
            peaks.push(SourcePeak { line, head, head_end, score: scores[line].unwrap_or(0.0) });
        }
    }

    // An interior peak asks for an excerpt; a peak on a declaration may justify opening the whole body.
    let centers: HashSet<usize> = peaks.iter().map(|p| p.line).collect();
    let mut last_body: Option<LineRun> = None;
    for &id in &ranked {
        if score[id] < KEEP_CUT {
            break;
        }
        let b = &blocks[id];
        if named[id] || (rescued_body && !centers.contains(&b.head)) {
            continue;
        }
        let cost = (b.from..=b.to).filter(|&i| cut.hides(i)).count();
        if cut.kept + cost > budget {
            continue;
        }
        cut.kept += cost;
        cut.why[b.from..=b.to].fill(Reason::Score);
        last_body = Some(LineRun { from: b.from, to: b.to });
    }
    let best = ranked.iter().copied().find(|&id| !named[id]);
    let mut keep_hot: Option<LineRun> = None;
    if let (Some(best), Some(scores)) = (best, &scores)
        && blocks[best].size() > budget
        && score[best] >= KEEP_CUT
    {
        keep_hot = hot_run(content, scores, &blocks[best]).filter(|hot| cut.kept + hot.to - hot.from < budget);
    }
    if let Some(hot) = keep_hot {
        cut.reveal(hot.from, hot.to, Reason::Score);
        for why in &mut cut.why[hot.from..=hot.to] {
            if *why == Reason::Context {
                *why = Reason::Score;
            }
        }
    }

    let mut spans: Vec<LineRun> = Vec::new();
    let mut hidden = 0;
    let mut i = 0;
    while i < n {
        if !cut.hides(i) {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < n && cut.hides(j) {
            j += 1;
        }
        if j - i < 2 {
            cut.reveal(i, j - 1, Reason::Context);
        } else {
            spans.push(LineRun { from: i, to: j - 1 });
            hidden += j - i;
        }
        i = j;
    }
    if (hidden as f64) < MIN_HIDDEN * n as f64 {
        return None;
    }

    let Cut { why, kept } = cut;
    let why: Vec<Option<Reason>> = why.into_iter().map(Some).collect();
    note_why(run, origin, &why);
    if let Some(share) = &share {
        let mut values = vec![0.0; n];
        for (&id, &s) in leaves.iter().zip(share) {
            values[blocks[id].head..=blocks[id].to].fill(s);
        }
        let last = last_body.or(keep_hot).or_else(|| {
            let peak = peaks.iter().rfind(|p| why[p.line] == Some(Reason::Score))?;
            Some(LineRun { from: peak.line, to: peak.line })
        });
        let last = last.map(|r| {
            let chars: usize = content[r.from..=r.to].iter().map(|l| len16(l) + 1).sum();
            (r.from, chars as f64)
        });
        let cut = RankCut {
            parts: vec![OUTLINE_PART.to_owned()],
            max: 1.0,
            values: vec![values],
            why,
            floor: KEEP_CUT,
            budget: None,
            used: None,
            last,
        };
        note_rank(run, origin, cut);
    }
    bump(run, "outlines", 1);
    bump(run, "outlineHiddenLines", hidden as i64);
    bump(run, "outlineKeptLines", kept as i64);
    if named_count > 0 {
        bump(run, "outlineNamed", named_count as i64);
    }

    let mut view = render_folds(content, shown, first, &spans, true);
    if let (Some(scores), Some(view_spans)) = (&scores, &view.spans) {
        let mut row: Vec<Option<usize>> = vec![None; n];
        let mut view_scores = Vec::with_capacity(view_spans.len());
        for (i, span) in view_spans.iter().enumerate() {
            let line = span.filter(|s| s.0 == s.1).map(|s| s.0 - first).filter(|&line| line < n);
            if let Some(line) = line {
                row[line] = Some(i);
            }
            view_scores.push(line.and_then(|line| scores[line]));
        }
        let view_peaks = peaks.iter().filter_map(|p| {
            Some(SourcePeak { line: row[p.line]?, head: row[p.head]?, head_end: row[p.head_end]?, score: p.score })
        });
        view.peaks = Some(view_peaks.collect());
        view.scores = Some(view_scores);
    }
    Some(Outline { view, folded: spans.iter().map(|r| (first + r.from, first + r.to)).collect() })
}

/// Notes which parts of a source window were folded before, at the input's own rows. `row` is the window's first.
fn track_window_recovery(run: &mut Run, abs: &str, first: usize, count: usize, row: usize) -> bool {
    let end = first + count;
    let state = run.state;
    let mut found = false;
    for spans in [state.folded.get(abs), run.folds.get(abs)].into_iter().flatten() {
        for &(a, b) in spans {
            let lo = first.max(a);
            let hi = b.min(end.saturating_sub(1));
            if lo > hi {
                continue;
            }
            let ranges = run.recoveries.get_or_insert_with(BTreeMap::new).entry(abs.to_owned()).or_default();
            ranges.push(Recovery { first: lo, last: hi, row: (row + lo - first) as i64 });
            found = true;
        }
    }
    if found {
        bump(run, "outlineRecoveries", 1);
    }
    found
}

/// The real absolute path of `file`, or its plain absolute path when it does not exist.
fn read_path(cwd: &Path, file: &str) -> String {
    let joined = cwd.join(file);
    let mut abs = PathBuf::new();
    for part in std::path::absolute(&joined).unwrap_or(joined).components() {
        match part {
            Component::ParentDir => {
                abs.pop();
            }
            Component::CurDir => {}
            part => abs.push(part),
        }
    }
    std::fs::canonicalize(&abs).unwrap_or(abs).to_string_lossy().into_owned()
}

/// Records recovery for reads that bypass the outline step, such as raw or closed-range reads.
pub fn track_read_recovery(run: &mut Run) -> bool {
    let input = run.input;
    let Some(read) = &input.read else { return false };
    if run.state.folded.is_empty() {
        return false;
    }
    let abs = read_path(&run.cwd, &read.path);
    track_window_recovery(run, &abs, read.first_line, read.shown.len(), 0)
}

/// Runs on settle, when the session state is writable again and the call's new folds have joined it: one bash window
/// can page back a fold of an earlier window. `kept: None` means every row was shown.
pub fn settle_fold_recovery(
    state: &mut ShapeState,
    recoveries: &BTreeMap<String, Vec<Recovery>>,
    kept: Option<&[bool]>,
) {
    for (abs, ranges) in recoveries {
        let Some(folded) = state.folded.get_mut(abs) else { continue };
        if folded.is_empty() {
            continue;
        }
        let mut shown: Vec<(usize, usize)> = Vec::new();
        for r in ranges {
            let Some(kept) = kept else {
                shown.push((r.first, r.last));
                continue;
            };
            let is_kept = |line: usize| {
                let row = r.row + (line - r.first) as i64;
                usize::try_from(row).ok().and_then(|row| kept.get(row)).copied().unwrap_or(false)
            };
            let mut line = r.first;
            while line <= r.last {
                if !is_kept(line) {
                    line += 1;
                    continue;
                }
                let start = line;
                line += 1;
                while line <= r.last && is_kept(line) {
                    line += 1;
                }
                shown.push((start, line - 1));
            }
        }
        if shown.is_empty() {
            continue;
        }
        shown.sort_by_key(|s| s.0);
        folded.sort_by_key(|s| s.0);
        let mut left: Vec<(usize, usize)> = Vec::new();
        let mut i = 0;
        for &(first, last) in folded.iter() {
            while i < shown.len() && shown[i].1 < first {
                i += 1;
            }
            let mut start = first;
            for &(a, b) in &shown[i..] {
                if start > last || a > last {
                    break;
                }
                if a > start {
                    left.push((start, a - 1));
                }
                start = start.max(b + 1);
            }
            if start <= last {
                left.push((start, last));
            }
        }
        if left.is_empty() {
            state.folded.remove(abs);
        } else {
            *folded = left;
        }
    }
}

fn remember_folds(run: &mut Run, abs: String, folded: Vec<(usize, usize)>) {
    run.folds.entry(abs).or_default().extend(folded);
}

/// `whole`: reads up to this many characters stay whole. So does a read that overlaps folded code.
pub fn outline_read(run: &mut Run, whole: usize) -> Outlined {
    let input = run.input;
    let Some(read) = &input.read else { return Outlined::default() };
    let abs = (!run.state.folded.is_empty()).then(|| read_path(&run.cwd, &read.path));
    if let Some(abs) = &abs
        && track_window_recovery(run, abs, read.first_line, read.shown.len(), 0)
    {
        return Outlined { view: None, recovery: true };
    }
    if read.shown.iter().map(|l| len16(l) + 1).sum::<usize>() <= whole {
        return Outlined::default();
    }
    let Some(o) = outline_window(run, &read.lines, &read.shown, read.first_line, &Origin::Shifted(0)) else {
        return Outlined::default();
    };
    let abs = abs.unwrap_or_else(|| read_path(&run.cwd, &read.path));
    remember_folds(run, abs, o.folded);
    Outlined { view: Some(o.view), recovery: false }
}

struct CodeWindow {
    abs: String,
    first: usize,
    /// The window's source lines are `source[range]`.
    source: Rc<Vec<String>>,
    range: Range<usize>,
    /// The lines as printed, when they carry a prefix.
    prefixed: Option<Vec<String>>,
    /// 0-based line of the output where `first` was printed.
    row: usize,
    /// Byte offset of the window in the output, and its length.
    at: usize,
    len: usize,
}

impl CodeWindow {
    fn content(&self) -> &[String] {
        &self.source[self.range.clone()]
    }

    fn shown(&self) -> &[String] {
        self.prefixed.as_deref().unwrap_or(self.content())
    }
}

fn count_newlines(s: &str) -> usize {
    s.bytes().filter(|&b| b == b'\n').count()
}

/// Where `block` is printed as whole lines of `output`, at or after `cursor`.
fn find_block(output: &str, block: &str, cursor: usize) -> Option<usize> {
    let bytes = output.as_bytes();
    let mut from = cursor;
    while from < output.len() {
        let at = from + output[from..].find(block)?;
        let end = at + block.len();
        if (at == 0 || bytes[at - 1] == b'\n') && (end == output.len() || bytes[end] == b'\n') {
            return Some(at);
        }
        from = at + output[at..].find('\n')? + 1;
    }
    None
}

/// File (empty when the row names none), line number and text of a grep or rg row.
fn grep_row(line: &str, single: bool) -> Option<(&str, usize, &str)> {
    let row = NAMED_ROW.captures(line).or_else(|| if single { BARE_ROW.captures(line) } else { None })?;
    let (_, [file, number, text]) = row.extract();
    let number = number.parse::<usize>().ok().filter(|&n| n <= MAX_LINE)?;
    Some((file, number, text))
}

/// Code windows of `output` that `command` printed: file-printing segments, and grep or rg context runs.
fn code_windows(command: &str, output: &str, cwd: &Path) -> Vec<CodeWindow> {
    let mut out: Vec<CodeWindow> = Vec::new();
    let mut cursor = 0;
    let mut row = 0;
    for t in read_targets(command) {
        if !t.arg.contains(['*', '?', '[']) && !is_source_path(&t.arg) {
            continue;
        }
        for path in resolve_target(&t, cwd) {
            let abs = path.to_string_lossy();
            if !is_source_path(&abs) {
                continue;
            }
            let Some(lines) = file_lines(&path) else { continue };
            let lines = Rc::new(lines);
            let whole = [(1, lines.len())];
            for &(a, b) in t.ranges.as_deref().unwrap_or(&whole) {
                let lo = a.max(1);
                let hi = b.min(lines.len());
                if hi < lo {
                    continue;
                }
                let range = lo - 1..hi;
                let content = &lines[range.clone()];
                let prefixed: Option<Vec<String>> = t
                    .numbered
                    .then(|| content.iter().enumerate().map(|(i, l)| format!("{:>6}\t{l}", lo + i)).collect());
                let block = prefixed.as_deref().unwrap_or(content).join("\n");
                let Some(at) = find_block(output, &block, cursor) else { continue };
                row += count_newlines(&output[cursor..at]);
                let count = range.len();
                out.push(CodeWindow {
                    abs: abs.to_string(),
                    first: lo,
                    source: Rc::clone(&lines),
                    range,
                    prefixed,
                    row,
                    at,
                    len: block.len(),
                });
                cursor = at + block.len() + 1;
                row += count;
            }
        }
    }
    if SEARCH_CONTEXT.is_match(command) {
        grep_windows(command, output, cwd, &mut out);
    }
    out.sort_by_key(|w| w.at);
    out
}

fn grep_windows(command: &str, output: &str, cwd: &Path, out: &mut Vec<CodeWindow>) {
    let single = SINGLE_FILE.captures(command).and_then(|c| c.get(1)).map(|m| m.as_str());
    let lines: Vec<&str> = output.split('\n').collect();
    let mut i = 0;
    let mut at = 0;
    while i < lines.len() {
        let Some((name, first, text)) = grep_row(lines[i], single.is_some()) else {
            at += lines[i].len() + 1;
            i += 1;
            continue;
        };
        let file = if name.is_empty() { single.unwrap_or("") } else { name };
        let mut content = vec![text.to_owned()];
        let mut len = lines[i].len();
        let mut j = i + 1;
        while let Some(line) = lines.get(j) {
            let Some((name, number, text)) = grep_row(line, single.is_some()) else { break };
            let same = if name.is_empty() { single == Some(file) } else { name == file };
            if !same || number != first + content.len() {
                break;
            }
            content.push(text.to_owned());
            len += line.len() + 1;
            j += 1;
        }
        if is_source_path(file) {
            let target = ReadTarget { arg: file.to_owned(), ..ReadTarget::default() };
            let resolved = resolve_target(&target, cwd);
            out.push(CodeWindow {
                abs: resolved.first().map_or_else(|| file.to_owned(), |p| p.to_string_lossy().into_owned()),
                first,
                range: 0..content.len(),
                source: Rc::new(content),
                prefixed: Some(lines[i..j].iter().map(|&l| l.to_owned()).collect()),
                row: i,
                at,
                len,
            });
        }
        at += len + 1;
        i = j;
    }
}

/// Outlines every long code window a bash command printed; windows inside a span folded earlier stay whole.
pub fn outline_bash(run: &mut Run, output: &str) -> BashOutline {
    let input = run.input;
    let windows = code_windows(input.command.as_deref().unwrap_or(""), output, &run.cwd);
    if windows.is_empty() {
        return BashOutline::default();
    }
    // A window's lines are base lines from its row only while the output is the result's own text.
    let is_base = output == input.text;
    let mut text = String::new();
    let mut pos = 0;
    let mut next_row = 0;
    let mut peaks: Vec<SourcePeak> = Vec::new();
    let mut scores: Option<Vec<Option<f64>>> = None;
    let mut outlined = false;
    let mut recovery = false;
    for w in windows {
        if w.at < pos {
            continue;
        }
        if track_window_recovery(run, &w.abs, w.first, w.range.len(), w.row) {
            recovery = true;
            continue;
        }
        let origin = if is_base { Origin::Shifted(w.row) } else { Origin::None };
        let Some(Outline { view, folded }) = outline_window(run, w.content(), w.shown(), w.first, &origin) else {
            continue;
        };
        let prefix = &output[pos..w.at];
        next_row += count_newlines(prefix);
        peaks.extend(view.peaks.iter().flatten().map(|p| SourcePeak {
            line: next_row + p.line,
            head: next_row + p.head,
            head_end: next_row + p.head_end,
            score: p.score,
        }));
        if w.at == 0
            && let Some(mut view_scores) = view.scores
        {
            if w.len == output.len() {
                scores = Some(view_scores);
            } else if w.len + 1 == output.len() && output.ends_with('\n') {
                view_scores.push(None);
                scores = Some(view_scores);
            }
        }
        text.push_str(prefix);
        for (i, line) in view.lines.iter().enumerate() {
            if i > 0 {
                text.push('\n');
            }
            text.push_str(line);
        }
        next_row += view.lines.len().saturating_sub(1);
        pos = w.at + w.len;
        outlined = true;
        remember_folds(run, w.abs, folded);
    }
    if !outlined {
        return BashOutline { recovery, ..BashOutline::default() };
    }
    text.push_str(&output[pos..]);
    peaks.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal));
    BashOutline { text: Some(text), peaks: Some(peaks), scores, recovery }
}
