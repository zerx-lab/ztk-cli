//! The list of calls under its filters.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::Drawn;
use super::kit::{
    TEXT, Table, after, below, gauge, inset, left, message, put, put_end, put_fit, right, row, scrollbar, select,
    setting,
};
use crate::tui::app::{Calls, Mark, Row};
use crate::tui::cells::{self, width};
use crate::tui::theme::Theme;
use crate::tui::zh;

/// Cells of `MM-DD ` before the time.
const DATE: u16 = 6;
const TIME: u16 = 8;
const GAUGE: u16 = 8;
/// `100%`, and `-12%` for a cut that came out longer.
const PERCENT: u16 = 4;
/// Largest token count, as [`cells::count`] writes it.
const COUNT: u16 = 6;

fn table(total: u16) -> Table<9> {
    let full = total >= 110;
    Table::new(
        [
            left("", 1),
            left(zh::TIME, if full { DATE + TIME } else { TIME }),
            left(zh::HOST, if total >= 90 { 9 } else { 0 }),
            left(zh::TOOL, if total >= 72 { 10 } else { 7 }),
            left(zh::SOURCE, 0),
            left(zh::STEPS, if total >= 150 { 16 } else { 0 }),
            left(zh::TOKENS, COUNT + 3 + COUNT),
            right(zh::SHARE, if full { GAUGE + 1 + PERCENT } else { PERCENT }),
            right(zh::SCORING, if full { 6 } else { 0 }),
        ],
        4,
        total,
    )
}

pub fn draw(calls: &mut Calls, editing: bool, buf: &mut Buffer, area: Rect, theme: &Theme) -> Drawn {
    let mut drawn = draw_filters(calls, editing, buf, row(inset(area), 0), theme);
    let area = below(area, if area.height >= 16 { 2 } else { 1 });
    if !calls.loaded {
        message(buf, area, &[(zh::LOADING, theme.muted)]);
        return drawn;
    }
    if calls.shown.is_empty() {
        message(buf, area, &[(zh::NO_MATCH, theme.strong), (zh::NO_MATCH_HINT, theme.muted)]);
        return drawn;
    }
    let table = table(inset(area).width);
    table.heading(buf, inset(area), theme.hidden);
    let list = below(area, 1);
    calls.scroll.resize(usize::from(list.height), calls.shown.len());
    let mut date = "";
    for (y, at) in (0..list.height).zip(calls.scroll.top..calls.shown.len()) {
        let call = &calls.rows[calls.shown[at]];
        let day = call.time.get(5..10).unwrap_or("");
        draw_call(call, day != date, buf, table.slots(inset(list), y), theme);
        date = day;
        if at == calls.scroll.cursor {
            select(buf, list, y, theme);
        }
    }
    scrollbar(buf, list, &calls.scroll, calls.shown.len(), theme, |_, _| false);
    drawn.status = zh::listed(calls.shown.len(), calls.rows.len(), calls.more());
    drawn
}

fn draw_filters(calls: &Calls, editing: bool, buf: &mut Buffer, area: Rect, theme: &Theme) -> Drawn {
    let filter = &calls.filter;
    let host = 0;
    let tool = setting(buf, area, host, "h", zh::HOST, filter.host.as_deref(), theme);
    let x = setting(buf, area, tool, "t", zh::TOOL, filter.tool.as_deref(), theme);
    let x = put(buf, area, x, 0, "c", theme.accent) + 1;
    let (mark, style) = if filter.cut { ("●", theme.accent) } else { ("○", theme.muted) };
    let x = put(buf, area, x, 0, mark, style) + 1;
    let x = put(buf, area, x, 0, zh::ONLY_CUT, style) + 3;
    let x = put(buf, area, x, 0, "/", theme.accent) + 1;

    let text = after(area, x);
    let mut cursor = None;
    if editing {
        // The end of a long text stays in view, with a cell for the cursor.
        let room = usize::from(text.width.saturating_sub(1));
        let shown = cells::window(&calls.text, width(&calls.text).saturating_sub(room), room);
        let end = put(buf, text, 0, 0, &shown, theme.strong);
        cursor = Some((text.x + end.min(text.width.saturating_sub(1)), text.y));
    } else if calls.text.is_empty() {
        put_fit(buf, text, zh::SEARCH, theme.muted);
    } else {
        put_fit(buf, text, &calls.text, theme.accent);
    }
    Drawn { status: String::new(), cursor, menus: [area.x + host, area.x + tool] }
}

fn draw_call(call: &Row, new_day: bool, buf: &mut Buffer, slots: [Rect; 9], theme: &Theme) {
    let [mark, time, host, tool, label, steps, tokens, share, scoring] = slots;
    let style = match call.mark {
        Mark::Cut => theme.gain,
        Mark::Whole => theme.line,
        Mark::Holdout | Mark::PageBack => theme.warn,
        Mark::Error => theme.loss,
    };
    put(buf, mark, 0, 0, zh::mark(call.mark), style);

    let mut clock = 0;
    if time.width > TIME {
        clock = DATE;
        if new_day {
            put(buf, time, 0, 0, call.time.get(5..10).unwrap_or(""), theme.strong);
        }
    }
    put(buf, time, clock, 0, call.time.get(11..).unwrap_or(&call.time), theme.muted);
    put_fit(buf, host, &call.host, theme.muted);
    put_fit(buf, tool, &call.tool, if call.mark == Mark::Error { theme.loss } else { TEXT });

    let x = put_fit(buf, label, &call.label, TEXT);
    if !call.note.is_empty() && x + 6 <= label.width {
        put(buf, label, x + 1, 0, "·", theme.line);
        put_fit(buf, after(label, x + 3), &call.note, theme.hidden);
    }
    put_fit(buf, steps, &call.steps, theme.hidden);

    put_end(buf, Rect { width: COUNT.min(tokens.width), ..tokens }, &call.input, theme.muted);
    if let Some(output) = &call.output {
        put(buf, tokens, COUNT + 1, 0, "→", theme.line);
        put(buf, tokens, COUNT + 3, 0, output, TEXT);
    }
    if let Some(saved) = call.share {
        let style = if saved < 0.0 { theme.loss } else { theme.gain };
        if share.width > PERCENT {
            gauge(buf, Rect { width: GAUGE.min(share.width), ..share }, saved, style, theme.line);
        }
        put_end(buf, share, &cells::percent(saved, 1.0, 0), style);
    }
    put_end(buf, scoring, &call.scoring, if call.failures { theme.loss } else { theme.hidden });
}
