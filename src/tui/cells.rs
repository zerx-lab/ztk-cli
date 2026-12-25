//! Text as terminal cells: widths, tabs, control characters, short numbers.

use std::borrow::Cow;

use ratatui::buffer::CellWidth;

const TAB: usize = 4;

/// A visible stand-in for a character that would move the cursor, start an escape sequence or reorder the line.
pub fn safe(c: char) -> char {
    match c {
        '\0'..='\x1f' => char::from_u32(0x2400 + c as u32).unwrap_or('\u{fffd}'),
        '\x7f' => '\u{2421}',
        '\u{80}'..='\u{9f}' | '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '\u{fffd}',
        _ => c,
    }
}

fn char_width(c: char) -> usize {
    if c.is_ascii() { 1 } else { usize::from(c.encode_utf8(&mut [0; 4]).cell_width()) }
}

/// Cells of a text that is already [`safe`].
pub fn width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// The part of a raw line that shows in cells `skip..skip + cells`. Reads no further than the last cell.
pub fn window(line: &str, skip: usize, cells: usize) -> String {
    let end = skip.saturating_add(cells);
    let mut out = String::new();
    let mut col = 0;
    for c in line.chars() {
        if col >= end {
            break;
        }
        let (shown, next) = if c == '\t' {
            (' ', (col / TAB + 1) * TAB)
        } else {
            let c = safe(c);
            (c, col + char_width(c))
        };
        if c == '\t' || col < skip {
            // Blanks for a tab, and for the half of a wide character the left edge leaves.
            out.extend((col.max(skip)..next.min(end)).map(|_| ' '));
        } else if next > end {
            break;
        } else {
            out.push(shown);
        }
        col = next;
    }
    out
}

/// Upper bound of a raw line's cells.
pub fn widest(line: &str) -> usize {
    line.len() + line.bytes().filter(|&b| b == b'\t').count() * (TAB - 1)
}

/// Collapses blanks and makes at most `limit` characters of a text safe for one row.
pub fn one_line(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut gap = false;
    for (n, c) in text.chars().enumerate() {
        if n >= limit {
            out.push('…');
            break;
        }
        if c.is_whitespace() {
            gap = !out.is_empty();
            continue;
        }
        if gap {
            out.push(' ');
            gap = false;
        }
        out.push(safe(c));
    }
    out
}

/// Cuts a safe text to `cells`, with an ellipsis when something is lost.
pub fn fit(text: &str, cells: usize) -> Cow<'_, str> {
    if width(text) <= cells {
        return Cow::Borrowed(text);
    }
    if cells == 0 {
        return Cow::Borrowed("");
    }
    let mut out = window(text, 0, cells - 1);
    out.push('…');
    Cow::Owned(out)
}

/// At most six cells below a thousand million.
pub fn count(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=99_949 => format!("{:.1}k", n as f64 / 1e3),
        99_950..=999_499 => format!("{:.0}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

pub fn signed(n: i64) -> String {
    if n < 0 { format!("-{}", count(n.unsigned_abs())) } else { count(n as u64) }
}

pub fn millis(ms: u64) -> String {
    if ms < 10_000 { format!("{ms}ms") } else { format!("{:.1}s", ms as f64 / 1e3) }
}

/// A dash when there is no whole.
pub fn percent(part: f64, whole: f64, digits: usize) -> String {
    if whole > 0.0 { format!("{:.digits$}%", part / whole * 100.0) } else { "—".into() }
}
