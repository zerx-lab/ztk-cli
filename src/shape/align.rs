//! Port of `shape/align.ts`: matches shaped lines to the base lines they equal, in order.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use super::lines::js_regex;

/// How far past the last match a capped line's original is looked for.
const CAP_SCAN: usize = 4_096;

/// Each distinct line of `base` and its indexes, ascending.
pub fn line_index<S: AsRef<str>>(base: &[S]) -> HashMap<String, Vec<usize>> {
    let mut index: HashMap<String, Vec<usize>> = HashMap::with_capacity(base.len());
    for (i, line) in base.iter().enumerate() {
        let line = line.as_ref();
        match index.get_mut(line) {
            Some(hits) => hits.push(i),
            None => {
                index.insert(line.to_owned(), vec![i]);
            }
        }
    }
    index
}

/// The base line at or after `from` that `line` shows: equal to it, or capped from it.
pub fn match_line<S: AsRef<str>>(
    base: &[S],
    index: &HashMap<String, Vec<usize>>,
    line: &str,
    from: usize,
) -> Option<usize> {
    /// A gap the line cap left (`…[+N chars: line K]`).
    static CAPPED: LazyLock<Regex> = LazyLock::new(|| js_regex(r" …\[\+[\d,]+ chars: line \d+\]"));

    if let Some(hits) = index.get(line)
        && let Some(&at) = hits.get(hits.partition_point(|&hit| hit < from))
    {
        return Some(at);
    }
    let mut parts = CAPPED.split(line);
    let head = parts.next()?;
    let mut middle: Vec<&str> = parts.collect();
    let tail = middle.pop()?;
    // The gaps' counts are not compared: hidden text may have been normalised before capping.
    base.iter()
        .take(from.saturating_add(CAP_SCAN))
        .skip(from)
        .position(|original| is_capped_from(original.as_ref(), head, &middle, tail))
        .map(|at| from + at)
}

/// Whether `original` is the parts in order with at least one character between neighbours.
fn is_capped_from(original: &str, head: &str, middle: &[&str], tail: &str) -> bool {
    fn after_gap(text: &str) -> Option<&str> {
        let mut chars = text.chars();
        chars.next()?;
        Some(chars.as_str())
    }
    let Some(mut rest) = original.strip_prefix(head) else {
        return false;
    };
    for &part in middle {
        let Some((_, after)) = after_gap(rest).and_then(|text| text.split_once(part)) else {
            return false;
        };
        rest = after;
    }
    after_gap(rest).is_some_and(|text| text.ends_with(tail))
}

/// The base index of each line, matched in order; `None` for a marker, a note or a rewritten line.
pub fn align_lines<S: AsRef<str>, L: AsRef<str>>(
    base: &[S],
    lines: &[L],
    index: &HashMap<String, Vec<usize>>,
) -> Vec<Option<usize>> {
    let mut cursor = 0;
    lines
        .iter()
        .map(|line| {
            let at = match_line(base, index, line.as_ref(), cursor)?;
            cursor = at + 1;
            Some(at)
        })
        .collect()
}
