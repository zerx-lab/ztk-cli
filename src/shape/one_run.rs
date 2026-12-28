//! Not from omp: the cut of a read for a host that numbers the lines it shows by itself. Such a host cannot leave out
//! lines in between, so it gets one run of lines, and is told where else to look.

use std::ops::Range;

use super::ShapedBlock;
use super::lines::{AGAIN_CHARS, WITNESS_CHARS, norm};
use super::tokens::count_tokens;
use crate::text::len16;
use crate::types::{MapEntry, Reason, ShapeInput};

/// The run gets a third of the read, but at least this many tokens. On the 119 issues with a long file in
/// `training/data/suites.pkl` it then holds every line the fix needs for 62%, and the other places name them for 11%
/// more. A smaller run saves little on balance, as more files are read again.
const MIN_RUN_TOKENS: usize = 2_500;
/// A run that saves less is not worth a second read.
const MIN_SAVED_TOKENS: usize = 1_000;

/// Most other places named.
const MAX_OTHERS: usize = 5;
/// Chosen lines at most this far apart are one place.
const PLACE_GAP: usize = 30;
/// Lines added on either side of a place.
const PLACE_MARGIN: usize = 8;

/// What a read shows, in file lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineRun {
    pub first: usize,
    pub last: usize,
    /// Hidden places that fit the request too, first and last line of each, in file order.
    pub others: Vec<(usize, usize)>,
}

impl ShapedBlock {
    /// Replaces the cut of a read by the run of lines that fits the request best. The read stays whole, without a run,
    /// when nothing was scored or the run saves too little. A read that was not cut stays as it is.
    pub fn into_one_run(mut self, input: &ShapeInput) -> (ShapedBlock, Option<LineRun>) {
        let (Some(read), Some(mut lines)) = (&input.read, self.outcome.lines.take()) else {
            return (self, None);
        };
        let in_tokens = self.outcome.in_tokens;
        let sizes: Vec<usize> = read.shown.iter().map(|line| line.len() + 1).collect();
        let budget = sizes.iter().sum::<usize>() * MIN_RUN_TOKENS.max(in_tokens / 3) / in_tokens.max(1);
        let run = best_run(&lines.scores, &sizes, budget).and_then(|run| {
            let text = read.shown[run.clone()].join("\n");
            let tokens = count_tokens(&text);
            (in_tokens >= tokens + MIN_SAVED_TOKENS).then_some((run, text, tokens))
        });
        self.hid.clear();
        self.collapsed.clear();
        self.outcome.text_url = None;
        let Some((run, text, tokens)) = run else {
            self.folds.clear();
            self.recovered = None;
            self.applied = false;
            self.shown.clone_from(&input.text);
            self.outcome.text.clone_from(&input.text);
            self.outcome.steps = vec!["none".to_owned()];
            self.outcome.stats.insert("charsOut".to_owned(), len16(&input.text) as i64);
            self.outcome.out_tokens = in_tokens;
            return (self, None);
        };

        let file_line = |i: usize| read.first_line + i;
        let shown = LineRun {
            first: file_line(run.start),
            last: file_line(run.end - 1),
            others: other_places(&lines.why, &lines.scores, &run)
                .into_iter()
                .map(|place| (file_line(place.start), file_line(place.end - 1)))
                .collect(),
        };
        for (i, line) in read.shown.iter().enumerate().filter(|(i, _)| !run.contains(i)) {
            lines.why[i] = Reason::Budget;
            let key = norm(line);
            let chars = len16(&key);
            if chars >= WITNESS_CHARS {
                self.collapsed.insert(key.clone());
            }
            if chars >= AGAIN_CHARS {
                self.hid.insert(key);
            }
        }
        for why in &mut lines.why[run.clone()] {
            if !why.shows() {
                *why = Reason::Context;
            }
        }
        lines.kept = (0..read.shown.len()).map(|i| run.contains(&i)).collect();
        lines.map = run.map(|i| Some(MapEntry::Line(i + 1))).collect();
        for spans in self.folds.values_mut() {
            spans.retain(|&(first, last)| last < shown.first || first > shown.last);
        }
        self.recovered = self.recoveries.is_some().then(|| lines.kept.clone());
        if self.applied {
            self.shown.clone_from(&text);
        }
        self.outcome.steps.push("run".to_owned());
        self.outcome.stats.insert("charsOut".to_owned(), len16(&text) as i64);
        self.outcome.text = text;
        self.outcome.out_tokens = tokens;
        self.outcome.lines = Some(lines);
        (self, Some(shown))
    }
}

/// Of the runs within `budget` that hold the best line, the one with the highest sum of scores. `None` without scores.
fn best_run(scores: &[Option<f64>], sizes: &[usize], budget: usize) -> Option<Range<usize>> {
    let score = |i: usize| scores[i].unwrap_or(0.0);
    let top = (0..scores.len()).filter(|&i| scores[i].is_some()).max_by(|&a, &b| score(a).total_cmp(&score(b)))?;
    let mut start = top;
    let mut size = sizes[top];
    while start > 0 && size + sizes[start - 1] <= budget {
        start -= 1;
        size += sizes[start];
    }
    // From the earliest run on, each step drops the first line and fills up behind the last one.
    let mut end = top + 1;
    let mut sum: f64 = (start..end).map(score).sum();
    let mut best = (f64::NEG_INFINITY, start..end);
    loop {
        while end < sizes.len() && size + sizes[end] <= budget {
            size += sizes[end];
            sum += score(end);
            end += 1;
        }
        if sum > best.0 {
            best = (sum, start..end);
        }
        if start == top {
            return Some(best.1);
        }
        size -= sizes[start];
        sum -= score(start);
        start += 1;
    }
}

/// The best places outside `run` among the lines the cut chose for their score or their name, in file order.
fn other_places(why: &[Reason], scores: &[Option<f64>], run: &Range<usize>) -> Vec<Range<usize>> {
    let mut places: Vec<(f64, Range<usize>)> = Vec::new();
    for i in (0..why.len()).filter(|i| !run.contains(i) && matches!(why[*i], Reason::Score | Reason::Named)) {
        let score = scores[i].unwrap_or(0.0);
        match places.last_mut() {
            Some((best, place)) if i - place.end < PLACE_GAP && (place.start >= run.end || i < run.start) => {
                *best = best.max(score);
                place.end = i + 1;
            }
            _ => places.push((score, i..i + 1)),
        }
    }
    places.sort_by(|a, b| b.0.total_cmp(&a.0));
    places.truncate(MAX_OTHERS);
    let mut places: Vec<Range<usize>> = places
        .into_iter()
        .map(|(_, place)| {
            let (from, to) = if place.end <= run.start { (0, run.start) } else { (run.end, why.len()) };
            place.start.saturating_sub(PLACE_MARGIN).max(from)..(place.end + PLACE_MARGIN).min(to)
        })
        .collect();
    places.sort_by_key(|place| place.start);
    places
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_run_holds_the_best_line_and_the_best_company_that_fits() {
        let scores = [0.0, 0.1, 0.5, 0.9, 0.1, 0.4, 0.6, 0.0, 0.8, 0.8].map(Some);
        assert_eq!(best_run(&scores, &[1; 10], 4), Some(3..7));
        assert_eq!(best_run(&scores, &[1; 10], 100), Some(0..10));
        // A line larger than the budget still shows.
        assert_eq!(best_run(&scores, &[9; 10], 4), Some(3..4));
        assert_eq!(best_run(&[None; 3], &[1; 3], 4), None);
    }

    #[test]
    fn other_places_stay_outside_the_run() {
        let mut why = vec![Reason::Budget; 400];
        let mut scores = vec![Some(0.1); 400];
        for (i, score) in [(95, 0.9), (112, 0.8), (205, 0.5), (220, 0.6), (300, 0.7)] {
            (why[i], scores[i]) = (Reason::Score, Some(score));
        }
        assert_eq!(other_places(&why, &scores, &(100..200)), [87..100, 200..229, 292..309]);
        // Two chosen lines on either side of a short run are two places.
        assert_eq!(other_places(&why, &scores, &(210..215)), [87..121, 197..210, 215..229, 292..309]);
    }
}
