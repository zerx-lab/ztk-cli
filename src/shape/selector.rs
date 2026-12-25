//! Port of `tools/read-selector.ts` and `splitPathAndSel`: the line selector after a read path.

use std::borrow::Cow;
use std::sync::LazyLock;

use anyhow::bail;
use regex::Regex;

/// 1-based inclusive; `end: None` reads to the end of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineRange {
    pub start: usize,
    pub end: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selector {
    None,
    Raw,
    Conflicts,
    Image,
    Lines {
        ranges: Vec<LineRange>,
        raw: bool,
    },
    /// The last `count` lines; `ranges` holds the other chunks of a mixed list (`:1-12,-15`), usually none.
    Tail {
        count: usize,
        ranges: Vec<LineRange>,
        raw: bool,
    },
}

impl Selector {
    pub fn is_raw(&self) -> bool {
        matches!(self, Selector::Raw | Selector::Lines { raw: true, .. } | Selector::Tail { raw: true, .. })
    }
}

/// Fails on a selector omp rejects.
pub fn parse_sel(sel: Option<&str>) -> anyhow::Result<Selector> {
    let Some(sel) = sel.filter(|sel| !sel.is_empty()) else {
        return Ok(Selector::None);
    };
    if !sel.contains(':') {
        if let Some(keyword) = keyword(sel) {
            return Ok(keyword);
        }
        return Ok(parse_range_or_tail(sel, false)?.unwrap_or(Selector::None));
    }
    let chunks: Vec<&str> = sel.split(':').collect();
    if let [a, b] = chunks[..] {
        let list = if is_raw_word(a) {
            Some(b)
        } else if is_raw_word(b) {
            Some(a)
        } else {
            None
        };
        if let Some(list) = list
            && let Some(parsed) = parse_range_or_tail(list, true)?
        {
            return Ok(parsed);
        }
    }
    for chunk in chunks {
        if !looks_read_like(chunk)? {
            return Ok(Selector::None);
        }
    }
    bail!(
        "Invalid selector ':{sel}'. Use :N, :N-M, :N+K, :N- (open-ended), :-N (last N lines), a comma-separated list of ranges, :raw, :img for SVG rendering, or a range combined with raw (e.g. :raw:50-100)."
    )
}

/// Pins a tail to absolute lines of a source of `total_lines` lines; other selectors pass through.
pub fn resolve_tail(selector: Selector, total_lines: usize) -> Selector {
    let Selector::Tail { count, mut ranges, raw } = selector else {
        return selector;
    };
    let start = total_lines.saturating_add(1).saturating_sub(count).max(1);
    ranges.push(LineRange { start, end: Some(start.max(total_lines)) });
    Selector::Lines { ranges: merge(ranges), raw }
}

fn is_raw_word(chunk: &str) -> bool {
    chunk.eq_ignore_ascii_case("raw")
}

fn keyword(chunk: &str) -> Option<Selector> {
    if is_raw_word(chunk) {
        Some(Selector::Raw)
    } else if chunk.eq_ignore_ascii_case("conflicts") {
        Some(Selector::Conflicts)
    } else if chunk.eq_ignore_ascii_case("img") {
        Some(Selector::Image)
    } else {
        None
    }
}

fn looks_read_like(chunk: &str) -> anyhow::Result<bool> {
    static TAIL_LIKE: LazyLock<Regex> = LazyLock::new(|| fixed(r"^-[0-9]+(?:[-+][0-9]+)?$"));
    Ok(keyword(chunk).is_some() || TAIL_LIKE.is_match(chunk) || parse_ranges(chunk)?.is_some())
}

fn parse_range_or_tail(list: &str, raw: bool) -> anyhow::Result<Option<Selector>> {
    if let Some(ranges) = parse_ranges(list)? {
        return Ok(Some(Selector::Lines { ranges, raw }));
    }
    // Several tails keep the longest.
    let mut count = 0;
    let mut listed = Vec::new();
    for part in list.split(',') {
        match parse_tail_count(part)? {
            Some(tail) => count = count.max(tail),
            None => listed.push(part),
        }
    }
    if count == 0 {
        return Ok(None);
    }
    let ranges = if listed.is_empty() { Some(Vec::new()) } else { parse_ranges(&listed.join(","))? };
    Ok(ranges.map(|ranges| Selector::Tail { count, ranges, raw }))
}

fn parse_tail_count(chunk: &str) -> anyhow::Result<Option<usize>> {
    let Some(digits) = chunk.strip_prefix('-').filter(|digits| is_number(digits)) else {
        return Ok(None);
    };
    match number(digits) {
        0 => bail!("Tail selector -0 is invalid; use :-N with N >= 1 to read the last N lines."),
        count => Ok(Some(count)),
    }
}

/// A comma list of ranges, sorted and merged; `None` when a chunk is no range.
fn parse_ranges(list: &str) -> anyhow::Result<Option<Vec<LineRange>>> {
    let mut ranges = Vec::new();
    for chunk in list.split(',') {
        match parse_range(chunk)? {
            Some(range) => ranges.push(range),
            None => return Ok(None),
        }
    }
    Ok(Some(merge(ranges)))
}

/// `N`, `N-`, `N-M`, `N+K`, `N..` or `N..M`.
fn parse_range(chunk: &str) -> anyhow::Result<Option<LineRange>> {
    static RANGE: LazyLock<Regex> = LazyLock::new(|| fixed(r"^L?([0-9]+)(?:(\.\.|[-+])L?([0-9]+)?)?$"));
    let Some(parts) = RANGE.captures(chunk) else {
        return Ok(None);
    };
    let start = number(&parts[1]);
    if start < 1 {
        bail!("Line selector 0 is invalid; lines are 1-indexed. Use :1.");
    }
    let rhs = parts.get(3).map(|digits| number(digits.as_str()));
    let end = match (parts.get(2).map(|separator| separator.as_str()), rhs) {
        (None, _) => Some(start),
        (Some("+"), Some(count)) if count >= 1 => Some(start.saturating_add(count - 1)),
        (Some("+"), _) => bail!("Invalid range {start}+0: count must be >= 1."),
        (Some(_), Some(end)) if end < start => bail!("Invalid range {start}-{end}: end must be >= start."),
        (Some(_), end) => end,
    };
    Ok(Some(LineRange { start, end }))
}

/// Sorts by start and joins ranges that overlap or touch; an open end absorbs every later one.
fn merge(mut ranges: Vec<LineRange>) -> Vec<LineRange> {
    ranges.sort_by_key(|range| range.start);
    ranges.dedup_by(|current, last| {
        let Some(last_end) = last.end else {
            return true;
        };
        if current.start > last_end.saturating_add(1) {
            return false;
        }
        if current.end.is_none_or(|end| end > last_end) {
            last.end = current.end;
        }
        true
    });
    ranges
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// The value of a run of digits; one too large to hold is past every file's end.
fn number(digits: &str) -> usize {
    digits.parse().unwrap_or(usize::MAX)
}

/// Compiles an ASCII pattern that ignores case.
fn fixed(pattern: &str) -> Regex {
    Regex::new(&format!("(?i-u){pattern}")).expect("a fixed pattern compiles")
}

/// One complete range or tail. An incomplete one (`5+`, `5-L`) stays part of the path.
const CHUNK: &str = r"(?:L?[0-9]+(?:(?:\.\.|[-+])L?[0-9]+|\.\.|-)?|-[0-9]+)";

fn is_list(text: &str) -> bool {
    static LIST: LazyLock<Regex> = LazyLock::new(|| fixed(&format!("^{CHUNK}(?:,{CHUNK})*$")));
    LIST.is_match(text)
}

/// Splits a path from its trailing read selector. Owned only when the selector had to be rewritten to its plain form.
pub fn split_path_and_sel(path: &str) -> (Cow<'_, str>, Option<Cow<'_, str>>) {
    let Some(hoisted) = hoist_chunk_raw(path) else {
        return split_hoisted(path);
    };
    let (file, sel) = split_hoisted(&hoisted);
    (Cow::Owned(file.into_owned()), sel.map(|sel| Cow::Owned(sel.into_owned())))
}

/// `a:1-3:raw,9:raw` → `a:1-3,9:raw`; `None` when no chunk of a list carries its own `raw`.
fn hoist_chunk_raw(path: &str) -> Option<String> {
    static RAW_LIST: LazyLock<Regex> = LazyLock::new(|| {
        let chunk = format!("(?:raw:)?{CHUNK}(?::raw)?");
        fixed(&format!(":({chunk}(?:,{chunk})+)$"))
    });
    let list = RAW_LIST.captures(path)?.get(1)?;
    let mut plain = String::with_capacity(path.len());
    plain.push_str(&path[..list.start()]);
    let mut hoisted = false;
    for (i, chunk) in list.as_str().split(',').enumerate() {
        if i > 0 {
            plain.push(',');
        }
        // A chunk holds no other colon than those of its `raw` words.
        for part in chunk.split(':') {
            if is_raw_word(part) {
                hoisted = true;
            } else {
                plain.push_str(part);
            }
        }
    }
    plain.push_str(":raw");
    hoisted.then_some(plain)
}

fn split_hoisted(path: &str) -> (Cow<'_, str>, Option<Cow<'_, str>>) {
    let Some((base, candidate)) = split_last_colon(path) else {
        return (path.into(), None);
    };
    let (base, list, raw) = if is_list(candidate) {
        (base, candidate, None)
    } else if keyword(candidate).is_none() {
        return (path.into(), None);
    } else {
        match split_last_colon(base) {
            Some((file, list)) if is_raw_word(candidate) && is_list(list) => (file, list, Some(candidate)),
            _ => return (base.into(), Some(candidate.into())),
        }
    };
    let (base, list) = fold_list_colons(base, list);
    if let Some(raw) = raw {
        return (base.into(), Some(format!("{list}:{raw}").into()));
    }
    match split_last_colon(base) {
        Some((file, raw)) if is_raw_word(raw) => (file.into(), Some(format!("{raw}:{list}").into())),
        _ => (base.into(), Some(list)),
    }
}

/// The text around the last colon, unless nothing is before it.
fn split_last_colon(path: &str) -> Option<(&str, &str)> {
    path.rsplit_once(':').filter(|(before, _)| !before.is_empty())
}

/// Joins the chunks a colon split off inside one comma list to the `list` after them: `a:1-30,:-30` reads as
/// `a:1-30,-30`, and `a:20:40,85:100` as `a:20-40,85-100`. The second shape needs a comma, so `a.ts:12:5` stays.
fn fold_list_colons<'a>(base_path: &'a str, list: &'a str) -> (&'a str, Cow<'a, str>) {
    // Last chunk first.
    let mut chunks: Vec<Cow<str>> = list.rsplit(',').map(Cow::Borrowed).collect();
    let mut base = base_path;
    let mut dashed = false;
    while let Some((before, head)) = split_last_colon(base) {
        if let Some(repeated) = head.strip_suffix(',') {
            if !is_list(repeated) {
                break;
            }
            chunks.extend(repeated.rsplit(',').map(Cow::Borrowed));
        } else {
            let (earlier, start) = match head.rsplit_once(',') {
                Some((earlier, start)) => (Some(earlier), start),
                None => (None, head),
            };
            let Some(end) = chunks.last_mut() else {
                break;
            };
            if !is_number(start) || !is_number(end) || earlier.is_some_and(|earlier| !is_list(earlier)) {
                break;
            }
            *end = format!("{start}-{end}").into();
            chunks.extend(earlier.into_iter().flat_map(|earlier| earlier.rsplit(',')).map(Cow::Borrowed));
            dashed = true;
        }
        base = before;
    }
    if base.len() == base_path.len() || (dashed && chunks.len() == 1) {
        return (base_path, list.into());
    }
    chunks.reverse();
    (base, chunks.join(",").into())
}
