//! What every view is drawn with. Nothing here writes outside the area it gets.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

use crate::tui::cells::{fit, width};
use crate::tui::detail::Scroll;
use crate::tui::theme::Theme;
use crate::tui::zh::Hint;

pub const TEXT: Style = Style::new();
/// Blank cells left and right of a view's text. The left ones hold the marks of a row, the right ones the scrollbar.
const PAD: u16 = 2;
/// Blank cells between two columns.
const GAP: u16 = 2;
/// Blank cells between two key hints.
const HINT_GAP: u16 = 3;

/// `x` and `y` count from the area's corner. Returns the next free `x`.
pub fn put(buf: &mut Buffer, area: Rect, x: u16, y: u16, text: &str, style: Style) -> u16 {
    if x >= area.width || y >= area.height {
        return x;
    }
    buf.set_stringn(area.x + x, area.y + y, text, usize::from(area.width - x), style).0 - area.x
}

/// Writes to the first row, with an ellipsis when the text is too long.
pub fn put_fit(buf: &mut Buffer, area: Rect, text: &str, style: Style) -> u16 {
    put(buf, area, 0, 0, &fit(text, usize::from(area.width)), style)
}

/// Like [`put_fit`], against the right edge.
pub fn put_end(buf: &mut Buffer, area: Rect, text: &str, style: Style) {
    let text = fit(text, usize::from(area.width));
    put(buf, area, area.width.saturating_sub(width(&text) as u16), 0, &text, style);
}

/// `area` without its first `rows` rows.
pub fn below(area: Rect, rows: u16) -> Rect {
    let rows = rows.min(area.height);
    Rect { y: area.y + rows, height: area.height - rows, ..area }
}

pub fn row(area: Rect, y: u16) -> Rect {
    let rest = below(area, y);
    Rect { height: rest.height.min(1), ..rest }
}

/// `area` without its first `cells` columns.
pub fn after(area: Rect, cells: u16) -> Rect {
    let cells = cells.min(area.width);
    Rect { x: area.x + cells, width: area.width - cells, ..area }
}

/// Where the text of a view goes.
pub fn inset(area: Rect) -> Rect {
    let pad = PAD.min(area.width / 2);
    Rect { x: area.x + pad, width: area.width - 2 * pad, ..area }
}

pub struct Column {
    title: &'static str,
    /// 0 leaves the column out.
    width: u16,
    right: bool,
}

pub const fn left(title: &'static str, width: u16) -> Column {
    Column { title, width, right: false }
}

pub const fn right(title: &'static str, width: u16) -> Column {
    Column { title, width, right: true }
}

pub struct Table<const N: usize>([Column; N]);

impl<const N: usize> Table<N> {
    /// Column `flex` gets the width the others leave.
    pub fn new(mut columns: [Column; N], flex: usize, total: u16) -> Table<N> {
        columns[flex].width = 0;
        let used: u16 = columns.iter().filter(|column| column.width > 0).map(|column| column.width + GAP).sum();
        columns[flex].width = total.saturating_sub(used);
        Table(columns)
    }

    /// The cells of one row.
    pub fn slots(&self, area: Rect, y: u16) -> [Rect; N] {
        let mut rest = row(area, y);
        std::array::from_fn(|at| {
            let width = self.0[at].width;
            let slot = Rect { width: width.min(rest.width), ..rest };
            if width > 0 {
                rest = after(rest, width + GAP);
            }
            slot
        })
    }

    pub fn heading(&self, buf: &mut Buffer, area: Rect, style: Style) {
        for (column, slot) in self.0.iter().zip(self.slots(area, 0)) {
            if column.right {
                put_end(buf, slot, column.title, style);
            } else {
                put_fit(buf, slot, column.title, style);
            }
        }
    }
}

/// A bar over the whole width of `slot`, filled to `share` of 1.
pub fn gauge(buf: &mut Buffer, slot: Rect, share: f64, full: Style, rest: Style) {
    let cells = usize::from(slot.width);
    let mut filled = (share.clamp(0.0, 1.0) * cells as f64).round() as usize;
    if share > 0.0 {
        filled = filled.max(1);
    }
    let x = put(buf, slot, 0, 0, &"━".repeat(filled), full);
    put(buf, slot, x, 0, &"─".repeat(cells.saturating_sub(filled)), rest);
}

/// Marks the row the keys act on, across the padding but not over the scrollbar.
pub fn select(buf: &mut Buffer, area: Rect, y: u16, theme: &Theme) {
    let line = row(area, y);
    buf.set_style(Rect { width: line.width.saturating_sub(1), ..line }, theme.selected);
    put(buf, line, 0, 0, "▌", theme.accent);
}

/// A scrollbar in the last column, when there is more than fits. `lit` picks out parts of the track by the rows
/// `from..to` they stand for.
pub fn scrollbar(
    buf: &mut Buffer,
    area: Rect,
    scroll: &Scroll,
    len: usize,
    theme: &Theme,
    lit: impl Fn(usize, usize) -> bool,
) {
    let high = usize::from(area.height);
    if high == 0 || len <= high {
        return;
    }
    let thumb = (high * high / len).max(1);
    let top = scroll.top * (high - thumb) / (len - high);
    for (y, at) in (0..area.height).zip(0..) {
        let lit = lit(at * len / high, (at + 1) * len / high);
        let (mark, style) = match (at >= top && at < top + thumb, lit) {
            (true, true) => ("█", theme.gain),
            (true, false) => ("█", theme.hidden),
            (false, true) => ("┃", theme.gain),
            (false, false) => ("│", theme.line),
        };
        put(buf, area, area.width - 1, y, mark, style);
    }
}

/// A few centred lines in place of a view's content.
pub fn message(buf: &mut Buffer, area: Rect, lines: &[(&str, Style)]) {
    let top = area.height.saturating_sub(lines.len() as u16) / 3;
    for (y, (text, style)) in (top..).zip(lines) {
        let text = fit(text, usize::from(area.width));
        put(buf, area, (area.width - width(&text) as u16) / 2, y, &text, *style);
    }
}

fn hint_width((key, what): &Hint) -> u16 {
    (width(key) + 1 + width(what)) as u16
}

pub fn hints_width(hints: &[Hint]) -> u16 {
    hints.iter().map(|hint| hint_width(hint) + HINT_GAP).sum::<u16>().saturating_sub(HINT_GAP)
}

/// Keys with what they do, as many as fit whole.
pub fn hints(buf: &mut Buffer, area: Rect, hints: &[Hint], theme: &Theme) {
    let mut x = 0;
    for hint in hints {
        if x + hint_width(hint) > area.width {
            return;
        }
        x = put(buf, area, x, 0, hint.0, theme.accent) + 1;
        x = put(buf, area, x, 0, hint.1, theme.muted) + HINT_GAP;
    }
}

/// A setting with the key that changes it. Returns where the next one goes.
pub fn setting(buf: &mut Buffer, area: Rect, x: u16, key: &str, name: &str, value: Option<&str>, theme: &Theme) -> u16 {
    let x = put(buf, area, x, 0, key, theme.accent) + 1;
    let x = put(buf, area, x, 0, name, theme.muted) + 1;
    let (value, style) = value.map_or((crate::tui::zh::ALL, TEXT), |value| (value, theme.accent));
    put(buf, area, x, 0, &fit(value, 18), style) + HINT_GAP
}
