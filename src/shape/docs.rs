//! Port of `shape/docs.ts`: folds the sections of a long document that the call does not need.

use super::command::{file_lines, is_doc_file, read_targets, resolve_target};
use super::lines::words;
use super::run::{Origin, RankCut, Run, bump, note_rank, note_why, score_lines, span_shares};
use super::view::{LineRun, SourcePeak, View, rebase_peaks, render_folds};
use crate::text::{is_js_space, trim_start};
use crate::types::Reason;

/// Shorter documents are shown as printed.
const MIN_LINES: usize = 80;
/// Sections with a shorter body are never folded.
const MIN_BODY: usize = 4;
/// A section stays shown at this share of the document's best section.
const KEEP_CUT: f64 = 0.5;
const DOC_PART: &str = "Spotlight, section ÷ best section";

/// `body` is inclusive.
struct Section {
    head: usize,
    body: LineRun,
}

fn is_heading(line: &str) -> bool {
    let rest = line.trim_start_matches('#');
    (1..=6).contains(&(line.len() - rest.len())) && rest.starts_with(is_js_space)
}

fn foldable_sections(lines: &[String]) -> Vec<Section> {
    let mut heads = Vec::new();
    let mut fence = false;
    for (i, line) in lines.iter().enumerate() {
        if trim_start(line).starts_with("```") {
            fence = !fence;
        }
        if !fence && is_heading(line) {
            heads.push(i);
        }
    }
    let ends = heads.iter().skip(1).copied().chain([lines.len()]);
    heads
        .iter()
        .zip(ends)
        .filter(|&(&head, end)| end - head > MIN_BODY)
        .map(|(&head, end)| Section { head, body: LineRun { from: head + 1, to: end - 1 } })
        .collect()
}

/// The section bodies to fold. Without scores a section stays when its heading names a word of the conversation.
fn doc_folds(run: &mut Run, lines: &[String], origin: &Origin) -> Option<Vec<LineRun>> {
    if lines.len() < MIN_LINES {
        return None;
    }
    let sections = foldable_sections(lines);
    if sections.len() < 2 {
        return None;
    }
    let shares = score_lines(run, lines, Some(origin)).map(|scores| {
        let spans: Vec<(usize, usize)> = sections.iter().map(|s| (s.head, s.body.to)).collect();
        span_shares(&scores, &spans)
    });
    let keep: Vec<bool> = match &shares {
        Some(shares) => shares.iter().map(|&share| share >= KEEP_CUT).collect(),
        None => {
            sections.iter().map(|s| words(&lines[s.head]).iter().any(|word| run.state.words.contains(word))).collect()
        }
    };
    let hide: Vec<LineRun> = sections.iter().zip(&keep).filter(|(_, keep)| !**keep).map(|(s, _)| s.body).collect();
    if hide.is_empty() {
        return None;
    }
    let kept_as = if shares.is_some() { Reason::Score } else { Reason::Named };
    let mut why = vec![Some(Reason::Structure); lines.len()];
    for (s, &keep) in sections.iter().zip(&keep) {
        why[s.body.from..=s.body.to].fill(Some(if keep { kept_as } else { Reason::Folded }));
    }
    note_why(run, origin, &why);
    if let Some(shares) = shares {
        let mut values = vec![0.0; lines.len()];
        for (s, share) in sections.iter().zip(shares) {
            values[s.head..=s.body.to].fill(share);
        }
        note_rank(
            run,
            origin,
            RankCut {
                parts: vec![DOC_PART.to_owned()],
                max: 1.0,
                values: vec![values],
                why,
                floor: KEEP_CUT,
                ..RankCut::default()
            },
        );
    }
    bump(run, "docSections", hide.len() as i64);
    bump(run, "docHiddenLines", hide.iter().map(|h| h.to - h.from + 1).sum::<usize>() as i64);
    Some(hide)
}

/// A `read` of a whole document, folded; `None` when nothing folds.
pub fn fold_read_doc(run: &mut Run) -> Option<View> {
    let input = run.input;
    let read = input.read.as_ref().filter(|read| !read.selected && is_doc_file(&read.path))?;
    let folds = doc_folds(run, &read.lines, &Origin::Shifted(0))?;
    Some(render_folds(&read.lines, &read.shown, read.first_line, &folds, false))
}

/// Documents a bash command printed whole, each folded in place; `None` when nothing folds.
pub fn fold_bash_docs(run: &mut Run, output: &str, mut peaks: Option<&mut Vec<SourcePeak>>) -> Option<String> {
    let input = run.input;
    let mut folded: Option<String> = None;
    let mut cursor = 0;
    for target in read_targets(input.command.as_deref().unwrap_or_default()) {
        if target.ranges.is_some() || !is_doc_file(&target.arg) {
            continue;
        }
        for abs in resolve_target(&target, &run.cwd) {
            let Some(lines) = file_lines(&abs) else { continue };
            let text = folded.as_deref().unwrap_or(output);
            let block = lines.join("\n");
            let Some(at) = text[cursor..].find(&block).map(|found| cursor + found) else { continue };
            let row = text[..at].matches('\n').count();
            // Only the result's own text has base lines at its rows; a fold rewrites it.
            let origin = if text == input.text { Origin::Shifted(row) } else { Origin::None };
            let Some(folds) = doc_folds(run, &lines, &origin) else { continue };
            if let Some(peaks) = peaks.as_deref_mut().filter(|peaks| !peaks.is_empty()) {
                rebase_peaks(peaks, &folds, row);
            }
            let view = render_folds(&lines, &lines, 1, &folds, false).lines.join("\n");
            let next = [&text[..at], view.as_str(), &text[at + block.len()..]].concat();
            cursor = at + view.len();
            folded = Some(next);
        }
    }
    folded
}
