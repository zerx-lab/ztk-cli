//! Port of `shape/run.ts`: the state of one shaping call and the scoring step every module shares.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Instant;

use super::align::{align_lines, line_index};
use super::state::{Seen, ShapeState};
use super::trace::encode_rank_part;
use crate::text::is_blank;
use crate::types::{CallContext, Rank, RankLast, Reason, Scorer, ShapeInput, Sink, Stats};

/// A previously folded file range present in the input: file lines `first..=last`, starting at base row `row`.
#[derive(Clone, Debug, PartialEq)]
pub struct Recovery {
    pub first: usize,
    pub last: usize,
    /// Negative when the range starts before the window.
    pub row: i64,
}

/// Session state is read-only while shaping. What a cut hides or folds collects here and joins the session on settle.
pub struct Run<'a> {
    pub input: &'a ShapeInput,
    pub ctx: &'a CallContext,
    pub scorer: &'a dyn Scorer,
    pub state: &'a ShapeState,
    pub sink: &'a dyn Sink,
    pub cwd: PathBuf,
    pub stats: Stats,
    pub base: &'a [String],
    pub heat: Vec<Option<f64>>,
    pub why: Vec<Option<Reason>>,
    pub rank: Option<Rank>,
    pub hid: BTreeSet<String>,
    pub collapsed: BTreeSet<String>,
    pub folds: BTreeMap<String, Vec<(usize, usize)>>,
    pub wrote: &'a Seen,
    pub recoveries: Option<BTreeMap<String, Vec<Recovery>>>,
    pub copy: Option<String>,
    pub base_index: Option<HashMap<String, Vec<usize>>>,
}

/// The base line that item `i` of a scored list is. JavaScript's `null` origin is `Origin::None`.
pub enum Origin<'a> {
    None,
    Shifted(usize),
    /// Per item.
    Table(Vec<Option<usize>>),
    Map(&'a dyn Fn(usize) -> Option<usize>),
}

impl Origin<'_> {
    pub fn at(&self, i: usize) -> Option<usize> {
        match self {
            Origin::None => None,
            Origin::Shifted(offset) => Some(offset + i),
            Origin::Table(table) => table.get(i).copied().flatten(),
            Origin::Map(f) => f(i),
        }
    }
}

/// One step's cut by rank over its items.
#[derive(Default)]
pub struct RankCut {
    pub parts: Vec<String>,
    pub max: f64,
    pub values: Vec<Vec<f64>>,
    pub why: Vec<Option<Reason>>,
    pub floor: f64,
    pub budget: Option<f64>,
    pub used: Option<f64>,
    /// Item and the characters it cost.
    pub last: Option<(usize, f64)>,
}

pub fn aligned_to<S: AsRef<str>>(run: &mut Run, lines: &[S]) -> Origin<'static> {
    let base = run.base;
    let index = run.base_index.get_or_insert_with(|| line_index(base));
    Origin::Table(align_lines(base, lines, index))
}

pub fn bump(run: &mut Run, key: &str, by: i64) {
    *run.stats.entry(key.to_owned()).or_default() += by;
}

/// Scores the nonblank lines together. `origin: None` aligns heat to the base lines the items equal; pass
/// `Some(&Origin::None)` for lines that are none. Returns `None` for the caller's no-score rule.
pub fn score_lines<S: AsRef<str>>(run: &mut Run, lines: &[S], origin: Option<&Origin>) -> Option<Vec<Option<f64>>> {
    if run.scorer.score_free() {
        return None;
    }
    let items: Vec<&str> = lines.iter().map(S::as_ref).filter(|line| !is_blank(line)).collect();
    if items.is_empty() {
        return Some(vec![None; lines.len()]);
    }
    let started = Instant::now();
    let answer = run.scorer.score(&items, run.ctx);
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    bump(run, "spotlightCalls", 1);
    bump(run, "spotlightItems", items.len() as i64);
    bump(run, "spotlightMs", (ms + 0.5).floor() as i64);
    let Some(answer) = answer else {
        bump(run, "spotlightFailures", 1);
        bump(run, "fallbacks", 1);
        return None;
    };
    let mut answer = answer.into_iter();
    let scores: Vec<Option<f64>> =
        lines.iter().map(|line| if is_blank(line.as_ref()) { None } else { answer.next() }).collect();
    match origin {
        Some(origin) => note_heat(run, &scores, origin),
        None => {
            let origin = aligned_to(run, lines);
            note_heat(run, &scores, &origin);
        }
    }
    Some(scores)
}

fn note_heat(run: &mut Run, scores: &[Option<f64>], origin: &Origin) {
    for (i, score) in scores.iter().enumerate() {
        if score.is_some()
            && let Some(slot) = origin.at(i).and_then(|at| run.heat.get_mut(at))
        {
            *slot = *score;
        }
    }
}

/// Items with `None` were not decided and leave their base line as it is.
pub fn note_why(run: &mut Run, origin: &Origin, why: &[Option<Reason>]) {
    for (i, reason) in why.iter().enumerate() {
        if reason.is_some()
            && let Some(slot) = origin.at(i).and_then(|at| run.why.get_mut(at))
        {
            *slot = *reason;
        }
    }
}

/// The cutoff is the lowest score among the base lines chosen on their score, or the cut's floor when there are none.
pub fn note_rank(run: &mut Run, origin: &Origin, cut: RankCut) {
    if matches!(origin, Origin::None) {
        return;
    }
    let n = run.base.len();
    let mut values = vec![vec![0.0; n]; cut.parts.len()];
    let mut cutoff = f64::INFINITY;
    for (i, reason) in cut.why.iter().enumerate() {
        let Some(at) = origin.at(i).filter(|&at| at < n) else { continue };
        let mut total = 0.0;
        for (part, on_base) in cut.values.iter().zip(&mut values) {
            let value = part.get(i).copied().unwrap_or(0.0);
            on_base[at] = value;
            total += value;
        }
        if *reason == Some(Reason::Score) {
            cutoff = cutoff.min(total);
        }
    }
    let last = cut.last.and_then(|(item, chars)| {
        let at = origin.at(item).filter(|&at| at < n)?;
        Some(RankLast { line: at + 1, chars })
    });
    run.rank = Some(Rank {
        values: values.iter().map(|part| encode_rank_part(part, cut.max)).collect(),
        parts: cut.parts,
        max: cut.max,
        cutoff: if cutoff.is_finite() { cutoff } else { cut.floor },
        budget: cut.budget,
        used: cut.used,
        last,
    });
}

/// Each inclusive span's hottest score as a share of the best span.
pub fn span_shares(scores: &[Option<f64>], spans: &[(usize, usize)]) -> Vec<f64> {
    let best: Vec<f64> = spans
        .iter()
        .map(|&(from, to)| (from..=to).map(|i| scores.get(i).copied().flatten().unwrap_or(0.0)).fold(0.0, f64::max))
        .collect();
    let top = best.iter().copied().fold(0.0, f64::max);
    best.into_iter().map(|m| if top > 0.0 { m / top } else { 0.0 }).collect()
}

/// The no-score order: lines nearer either end rank higher.
pub fn head_tail(n: usize) -> Vec<f64> {
    (0..n).map(|i| 1.0 - i.min(n - 1 - i) as f64 / n as f64).collect()
}
