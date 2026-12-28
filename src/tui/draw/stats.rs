//! Totals of a period, savings per day and per tool.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

use super::Drawn;
use super::kit::{
    TEXT, Table, after, below, gauge, inset, left, message, put, put_end, put_fit, right, row, scrollbar, select,
    setting,
};
use crate::store::Totals;
use crate::tui::app::{Day, PERIODS, StatsView, Summary};
use crate::tui::cells;
use crate::tui::detail::Scroll;
use crate::tui::theme::Theme;
use crate::tui::zh;

const BARS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
/// Cells of the chart's scale.
const SCALE: u16 = 7;
/// Widest bar with the blank after it.
const SLOT: u16 = 5;

pub fn draw(stats: &mut StatsView, buf: &mut Buffer, area: Rect, theme: &Theme) -> Drawn {
    let line = row(inset(area), 0);
    let mut x = put(buf, line, 0, 0, "s", theme.accent) + 1;
    for days in PERIODS {
        let style = if days == stats.days { theme.accent } else { theme.muted };
        x = put(buf, line, x, 0, &zh::period(days), style) + 2;
    }
    let host = x + 1;
    setting(buf, line, host, "h", zh::HOST, stats.host.as_deref(), theme);
    let mut drawn = Drawn { status: String::new(), cursor: None, menus: [line.x + host; 2] };

    let roomy = area.height >= 20;
    let gap = u16::from(roomy);
    let area = below(area, 1 + gap);
    let Some(summary) = &stats.summary else {
        message(buf, area, &[(zh::LOADING, theme.muted)]);
        return drawn;
    };
    if summary.host != stats.host || summary.days != stats.days {
        drawn.status = zh::LOADING.to_owned();
    }
    if summary.totals.calls == 0 {
        message(buf, area, &[(zh::NO_CALLS, theme.strong), (zh::NO_CALLS_HINT, theme.muted)]);
        return drawn;
    }
    draw_figures(&summary.totals, buf, inset(area), theme);
    let rest = below(area, 3 + gap);
    let high = (rest.height / 2).min(11);
    draw_chart(summary, buf, Rect { height: high, ..inset(rest) }, theme);
    draw_tools(&summary.tools, &mut stats.scroll, buf, below(rest, high + gap), theme);
    drawn
}

fn net(totals: &Totals) -> i64 {
    totals.saved_tokens.saturating_sub_unsigned(totals.fetched_tokens)
}

fn failure_share(totals: &Totals) -> String {
    cells::percent(totals.score_failures as f64, totals.score_requests as f64, 1)
}

fn wait(totals: &Totals, ms: u64) -> String {
    if totals.score_requests == 0 { "—".into() } else { cells::millis(ms) }
}

/// Three rows: four figures side by side, or one line each where they do not fit.
fn draw_figures(totals: &Totals, buf: &mut Buffer, area: Rect, theme: &Theme) {
    let net = net(totals);
    let share = net as f64 / totals.in_tokens as f64;
    let (net_text, percent) = (cells::signed(net), cells::percent(net as f64, totals.in_tokens as f64, 1));
    let (saved, fetched) = (cells::signed(totals.saved_tokens), cells::count(totals.fetched_tokens));
    let input = cells::count(totals.in_tokens);
    let (p50, p95) = (wait(totals, totals.score_ms_p50), wait(totals, totals.score_ms_p95));
    let failed = failure_share(totals);
    let alarm = if totals.score_failures > 0 { theme.loss } else { theme.muted };
    let gain = theme.change(net).patch(theme.strong);

    if area.width < 92 {
        let x = put(buf, area, 0, 0, &zh::net(&net_text, &percent), gain) + 2;
        put(buf, area, x, 0, &zh::net_parts(&saved, &fetched), theme.muted);
        put(buf, area, 0, 1, &zh::volume(totals.calls, totals.cut, &input), TEXT);
        let x = put(buf, area, 0, 2, &zh::service(totals.score_requests, &p50, &p95), TEXT) + 2;
        put(buf, area, x, 2, &zh::failure(&failed), alarm);
        return;
    }
    let wide = area.width / 4;
    let card = |at: u16| Rect { width: wide - 2, ..after(area, at * wide) };
    let figure = |buf: &mut Buffer, at: u16, title: &str, value: &str, style: Style| {
        put(buf, card(at), 0, 0, title, theme.muted);
        put(buf, card(at), 0, 1, value, style)
    };
    figure(buf, 0, zh::NET_TOKENS, &net_text, gain);
    put(buf, card(0), 0, 2, &zh::net_parts(&saved, &fetched), theme.hidden);

    let x = figure(buf, 1, zh::NET_SHARE, &percent, gain) + 1;
    let slot = after(row(card(1), 1), x);
    gauge(buf, Rect { width: slot.width.min(12), ..slot }, share, theme.gain, theme.line);
    put(buf, card(1), 0, 2, &zh::input(&input), theme.hidden);

    figure(buf, 2, zh::CALLS, &totals.calls.to_string(), theme.strong);
    let cut = cells::percent(totals.cut as f64, totals.calls as f64, 0);
    put(buf, card(2), 0, 2, &zh::cut_calls(totals.cut, &cut), theme.hidden);

    figure(buf, 3, zh::WAIT, &p50, theme.strong);
    let x = put(buf, card(3), 0, 2, &format!("p95 {p95}"), theme.hidden) + 2;
    put(buf, card(3), x, 2, &zh::failure(&failed), if totals.score_failures > 0 { theme.loss } else { theme.hidden });
}

/// One bar per day between a scale and a row of dates; days outside the period are grey. A day without savings shows
/// a dot, a day with a loss a red mark.
fn draw_chart(summary: &Summary, buf: &mut Buffer, area: Rect, theme: &Theme) {
    let days = &summary.daily;
    if days.is_empty() || area.height < 3 {
        return;
    }
    let bars = after(area, SCALE);
    let slot = (bars.width / days.len() as u16).clamp(1, SLOT);
    let days = &days[days.len().saturating_sub(usize::from(bars.width / slot))..];
    let outside = days.len().saturating_sub(summary.days as usize);
    let top = days.iter().map(|day| day.saved).max().unwrap_or(0).max(0);
    put(buf, area, 0, 0, zh::CHART, theme.muted);

    let high = area.height - 2;
    let scale = |y: u16| Rect { width: SCALE - 1, ..row(area, y) };
    if high > 1 {
        put_end(buf, scale(1), &cells::signed(top), theme.hidden);
    }
    put_end(buf, scale(high), "0", theme.hidden);
    let bar = usize::from(slot.saturating_sub(1).max(1));
    for (at, (x, day)) in (0..).step_by(usize::from(slot)).zip(days).enumerate() {
        if day.saved <= 0 {
            let (mark, style) = if day.saved < 0 { ("▁", theme.loss) } else { ("·", theme.line) };
            put(buf, bars, x, high, mark, style);
            continue;
        }
        let style = if at < outside { theme.line } else { theme.gain };
        let eighths = (day.saved as f64 / top as f64 * f64::from(high) * 8.0).ceil() as usize;
        for up in 0..high {
            let fill = eighths.saturating_sub(usize::from(up) * 8).min(8);
            if fill > 0 {
                put(buf, bars, x, high - up, &BARS[fill].repeat(bar), style);
            }
        }
    }
    let label = |day: &Day| day.date.get(5..).unwrap_or("").to_owned();
    let axis = area.height - 1;
    if let [first, .., last] = days {
        put(buf, bars, 0, axis, &label(first), theme.hidden);
        let end = (slot * days.len() as u16).saturating_sub(5);
        put(buf, bars, end, axis, &label(last), theme.hidden);
    }
}

fn draw_tools(tools: &[(String, Totals)], scroll: &mut Scroll, buf: &mut Buffer, area: Rect, theme: &Theme) {
    let total = inset(area).width;
    // The bar takes the spare width of a wide window, the name that of a narrow one.
    let (name, flex) = match total {
        0..=75 => (0, 0),
        76..=109 => (12, 1),
        _ => (24, 1),
    };
    let wide = |cells| if total >= 90 { cells } else { 0 };
    let table = Table::new(
        [
            left(zh::TOOL, name),
            left("", 0),
            right(zh::NET, 7),
            right(zh::SAVED, wide(7)),
            right(zh::INPUT, 6),
            right(zh::CALLS, 6),
            right(zh::CUT, wide(6)),
            right(zh::P95, 6),
            right(zh::FAILED, wide(6)),
        ],
        flex,
        total,
    );
    table.heading(buf, inset(area), theme.hidden);
    let list = below(area, 1);
    scroll.resize(usize::from(list.height), tools.len());
    let most = tools.iter().map(|(_, totals)| net(totals)).max().unwrap_or(0).max(1);
    for (y, at) in (0..list.height).zip(scroll.top..tools.len()) {
        let (tool, totals) = &tools[at];
        let [name, bar, net_at, saved, input, calls, cut, p95, failed] = table.slots(inset(list), y);
        let net = net(totals);
        put_fit(buf, name, &cells::one_line(tool, 60), TEXT);
        gauge(buf, bar, net as f64 / most as f64, theme.gain, theme.line);
        put_end(buf, net_at, &cells::signed(net), theme.change(net));
        put_end(buf, saved, &cells::signed(totals.saved_tokens), TEXT);
        put_end(buf, input, &cells::count(totals.in_tokens), theme.muted);
        put_end(buf, calls, &cells::count(totals.calls), theme.muted);
        put_end(buf, cut, &cells::count(totals.cut), theme.muted);
        put_end(buf, p95, &wait(totals, totals.score_ms_p95), theme.muted);
        put_end(buf, failed, &failure_share(totals), if totals.score_failures > 0 { theme.loss } else { theme.hidden });
        if at == scroll.cursor {
            select(buf, list, y, theme);
        }
    }
    scrollbar(buf, list, scroll, tools.len(), theme, |_, _| false);
}
