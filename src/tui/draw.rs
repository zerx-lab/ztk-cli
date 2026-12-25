//! Draws the state. Rows are built for the visible part only.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Clear, Widget};

use super::app::{App, Calls, Day, Open, Row, Summary, View};
use super::cells::{self, fit, width};
use super::detail::{Detail, Source};
use super::zh;
use crate::store::Totals;

const PLAIN: Style = Style::new();
const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
const DIM: Style = Style::new().add_modifier(Modifier::DIM);
const SELECTED: Style = Style::new().add_modifier(Modifier::REVERSED);
const BARS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

/// The terminal's own 16 colours, or none under `NO_COLOR`.
#[derive(Clone, Copy)]
struct Theme {
    color: bool,
}

impl Theme {
    fn fg(self, color: Color) -> Style {
        if self.color { PLAIN.fg(color) } else { PLAIN }
    }

    fn gain(self, tokens: i64) -> Style {
        match tokens {
            0 => PLAIN,
            1.. => self.fg(Color::Green),
            _ => self.fg(Color::Red),
        }
    }

    fn heat(self, heat: u8) -> Style {
        if !self.color {
            return PLAIN;
        }
        match heat {
            0..=1 => PLAIN,
            2..=3 => PLAIN.fg(Color::White).bg(Color::Blue),
            4..=5 => PLAIN.fg(Color::Black).bg(Color::Cyan),
            6..=7 => PLAIN.fg(Color::Black).bg(Color::Yellow),
            _ => PLAIN.fg(Color::White).bg(Color::Red),
        }
    }
}

/// Writes inside `area` only; `x` and `y` count from its corner. Returns the next free `x`.
fn put(buf: &mut Buffer, area: Rect, x: u16, y: u16, text: &str, style: Style) -> u16 {
    if x >= area.width || y >= area.height {
        return x;
    }
    buf.set_stringn(area.x + x, area.y + y, text, usize::from(area.width - x), style).0 - area.x
}

/// `area` without its first `rows` rows.
fn below(area: Rect, rows: u16) -> Rect {
    let rows = rows.min(area.height);
    Rect { y: area.y + rows, height: area.height - rows, ..area }
}

fn row(area: Rect, y: u16) -> Rect {
    let rest = below(area, y);
    Rect { height: rest.height.min(1), ..rest }
}

struct Column {
    title: &'static str,
    /// 0 leaves the column out.
    width: u16,
    right: bool,
}

const fn left(title: &'static str, width: u16) -> Column {
    Column { title, width, right: false }
}

const fn right(title: &'static str, width: u16) -> Column {
    Column { title, width, right: true }
}

/// Gives column `at` the width the others leave, one blank between columns.
fn stretch<const N: usize>(mut columns: [Column; N], at: usize, total: u16) -> [Column; N] {
    let used: u16 = columns.iter().enumerate().filter(|(i, c)| *i != at && c.width > 0).map(|(_, c)| c.width + 1).sum();
    columns[at].width = total.saturating_sub(used);
    columns
}

fn cells_row<const N: usize>(buf: &mut Buffer, area: Rect, y: u16, columns: &[Column; N], texts: [(&str, Style); N]) {
    let mut x = 0;
    for (column, (text, style)) in columns.iter().zip(texts) {
        if column.width == 0 {
            continue;
        }
        let text = fit(text, usize::from(column.width));
        let pad = if column.right { column.width.saturating_sub(width(&text) as u16) } else { 0 };
        put(buf, area, x + pad, y, &text, style);
        x += column.width + 1;
    }
}

fn heading<const N: usize>(buf: &mut Buffer, area: Rect, columns: &[Column; N]) {
    cells_row(buf, area, 0, columns, std::array::from_fn(|i| (columns[i].title, BOLD)));
}

impl App {
    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        let buf = frame.buffer_mut();
        if area.width < 30 || area.height < 8 {
            put(buf, area, 0, 0, zh::TOO_SMALL, PLAIN);
            return;
        }
        let theme = Theme { color: self.color };
        let body = Rect { y: area.y + 1, height: area.height - 2, ..area };
        let foot = row(area, area.height - 1);

        let empty = self.calls.loaded && !self.seen;
        let status = match self.view {
            _ if empty => {
                draw_guide(buf, body);
                String::new()
            }
            View::Calls => draw_calls(&mut self.calls, buf, body, theme),
            View::Detail => draw_open(&mut self.open, buf, body, theme),
            View::Stats => {
                let title = zh::period(self.stats.days, self.stats.host.as_deref());
                put(buf, body, 0, 0, &title, BOLD);
                match &self.stats.summary {
                    None => {
                        put(buf, body, 0, 1, zh::LOADING, DIM);
                    }
                    Some(summary) => draw_stats(summary, &mut self.stats.scroll, buf, below(body, 1), theme),
                }
                String::new()
            }
        };

        let mut x = put(buf, area, 0, 0, "ztk ", BOLD);
        for (title, view) in zh::VIEWS.into_iter().zip([View::Calls, View::Detail, View::Stats]) {
            x = put(buf, area, x, 0, title, if view == self.view { BOLD.patch(SELECTED) } else { PLAIN });
        }
        let at = area.width.saturating_sub(width(&status) as u16).max(x + 1);
        put(buf, area, at, 0, &status, PLAIN);

        let mut cursor = None;
        if self.editing {
            let x = put(buf, foot, 0, 0, zh::SEARCH, BOLD);
            // The end of a long text stays in view.
            let room = usize::from(foot.width.saturating_sub(x + 1));
            let text = cells::window(&self.calls.text, width(&self.calls.text).saturating_sub(room), room);
            let x = put(buf, foot, x, 0, &text, PLAIN);
            cursor = Some((foot.x + x.min(foot.width - 1), foot.y));
            put(buf, foot, x + 1, 0, zh::SEARCH_KEYS, DIM);
        } else if let Some(error) = &self.error {
            put(buf, foot, 0, 0, &fit(&zh::failed(error), usize::from(foot.width)), theme.fg(Color::Red).patch(BOLD));
        } else if let Some(notice) = self.notice {
            put(buf, foot, 0, 0, notice, BOLD);
        } else {
            let keys = match self.view {
                View::Calls => zh::CALLS_KEYS,
                View::Detail => zh::DETAIL_KEYS,
                View::Stats => zh::STATS_KEYS,
            };
            put(buf, foot, 0, 0, keys, DIM);
        }
        if self.help {
            draw_help(buf, area);
        }
        if let Some(cursor) = cursor {
            frame.set_cursor_position(cursor);
        }
    }
}

fn draw_guide(buf: &mut Buffer, area: Rect) {
    for (y, line) in (1..).zip(zh::GUIDE) {
        put(buf, area, 1, y, line, if y == 1 { BOLD } else { PLAIN });
    }
}

fn draw_help(buf: &mut Buffer, area: Rect) {
    let wide = zh::HELP.iter().map(|line| width(line)).max().unwrap_or(0) as u16 + 4;
    let (wide, high) = (wide.min(area.width), (zh::HELP.len() as u16 + 2).min(area.height));
    let frame =
        Rect { x: area.x + (area.width - wide) / 2, y: area.y + (area.height - high) / 2, width: wide, height: high };
    Clear.render(frame, buf);
    let block = Block::bordered().title(zh::HELP_TITLE);
    let inner = block.inner(frame);
    block.render(frame, buf);
    for (y, line) in (0..).zip(zh::HELP) {
        put(buf, inner, 1, y, line, PLAIN);
    }
}

fn call_columns(total: u16) -> [Column; 8] {
    let (time, host, steps) = match total {
        0..=75 => (8, 0, 0),
        76..=99 => (8, 9, 10),
        _ => (14, 9, 16),
    };
    let columns = [
        left(zh::TIME, time),
        left(zh::HOST, host),
        left(zh::TOOL, 7),
        left(zh::STEPS, steps),
        right(zh::TOKENS, 13),
        right(zh::SHARE, 5),
        right(zh::SCORING, 6),
        left(zh::SOURCE, 0),
    ];
    stretch(columns, 7, total)
}

fn draw_calls(calls: &mut Calls, buf: &mut Buffer, area: Rect, theme: Theme) -> String {
    let filter = &calls.filter;
    let filters = zh::filters(filter.host.as_deref(), filter.tool.as_deref(), filter.cut, &calls.text);
    put(buf, area, 0, 0, &fit(&filters, usize::from(area.width)), DIM);
    if !calls.loaded {
        put(buf, area, 0, 1, zh::LOADING, DIM);
        return String::new();
    }
    let columns = call_columns(area.width);
    heading(buf, below(area, 1), &columns);
    let list = below(area, 2);
    calls.scroll.resize(usize::from(list.height), calls.shown.len());
    if calls.shown.is_empty() {
        put(buf, list, 0, 0, zh::NO_MATCH, PLAIN);
    }
    for (y, at) in (0..list.height).zip(calls.scroll.top..calls.shown.len()) {
        draw_call(&calls.rows[calls.shown[at]], buf, list, y, &columns, theme);
        if at == calls.scroll.cursor {
            buf.set_style(row(list, y), SELECTED);
        }
    }
    zh::listed(calls.shown.len(), calls.rows.len(), calls.more())
}

fn draw_call(call: &Row, buf: &mut Buffer, area: Rect, y: u16, columns: &[Column; 8], theme: Theme) {
    let time = call.time.get(if columns[0].width > 8 { 5.. } else { 11.. }).unwrap_or(&call.time);
    let alert = |on: bool| if on { theme.fg(Color::Red) } else { PLAIN };
    let texts = [
        (time, PLAIN),
        (&*call.host, PLAIN),
        // The steps column, which carries the error tag, is missing in a narrow window.
        (&*call.tool, alert(call.error)),
        (&*call.steps, alert(call.error)),
        (&*call.tokens, PLAIN),
        (&*call.share, theme.gain(call.saved)),
        (&*call.scoring, alert(call.failures)),
        (&*call.label, PLAIN),
    ];
    cells_row(buf, area, y, columns, texts);
}

fn draw_open(open: &mut Open, buf: &mut Buffer, area: Rect, theme: Theme) -> String {
    let (text, style) = match open {
        Open::Ready(detail) => return draw_detail(detail, buf, area, theme),
        Open::Nothing => (zh::PICK.to_owned(), PLAIN),
        Open::Loading(_) => (zh::LOADING.to_owned(), DIM),
        Open::Gone => (zh::RECORD_GONE.to_owned(), PLAIN),
        Open::Failed(error) => (zh::failed(error), theme.fg(Color::Red)),
    };
    put(buf, area, 0, 0, &text, style);
    String::new()
}

fn draw_detail(detail: &mut Detail, buf: &mut Buffer, area: Rect, theme: Theme) -> String {
    let mut y = 0;
    for head in &detail.head {
        let x = put(buf, area, 0, y, head.label, BOLD) + 1;
        let style = if head.alert { theme.fg(Color::Red) } else { PLAIN };
        put(buf, area, x, y, &fit(&head.text, usize::from(area.width.saturating_sub(x))), style);
        y += 1;
    }
    draw_legend(detail, buf, row(area, y), theme);
    let text = below(area, y + 1);
    detail.resize(usize::from(text.height));

    let doc = match detail.source() {
        Source::Loaded(doc) => doc,
        Source::Absent => {
            put(buf, text, 0, 0, zh::ABSENT, PLAIN);
            return String::new();
        }
        Source::Pruned => {
            put(buf, text, 0, 0, zh::PRUNED, PLAIN);
            return String::new();
        }
        Source::Failed(error) => {
            put(buf, text, 0, 0, &zh::unreadable(error), theme.fg(Color::Red));
            return String::new();
        }
    };
    let scroll = detail.scroll();
    let first = if detail.model { 1 } else { detail.first };
    let digits = first.saturating_add(doc.len() - 1).to_string().len();
    for (y, at) in (0..text.height).zip(scroll.top..detail.len()) {
        let line = detail.line_of(at);
        let number = first.saturating_add(line);
        let run = if detail.model { None } else { detail.run_at(line) };
        let selected = if at == scroll.cursor { SELECTED } else { PLAIN };
        let style = if run.is_some() { DIM } else { PLAIN };
        let gutter = put(buf, text, 0, y, &format!("{number:>digits$} "), style);
        buf.set_style(Rect { width: gutter, ..row(text, y) }, selected);
        let mut x = gutter;
        let folded = run.filter(|_| detail.fold);
        if let Some(run) = folded {
            let (from, to) = (first.saturating_add(run.start), first.saturating_add(run.end - 1));
            let note = zh::hidden_run(run.end - run.start, from, to, run.why);
            put(buf, text, x, y, &note, theme.fg(Color::Magenta));
        } else {
            if !detail.model {
                // The heat cell keeps its colour on the selected row.
                let (cell, heat) = match detail.heat_at(line) {
                    Some(heat) => (format!(" {heat} "), theme.heat(heat)),
                    None => ("   ".into(), PLAIN),
                };
                x = put(buf, text, x, y, &cell, heat);
                let why = detail.why_at(line);
                let letter = put(buf, text, x, y, &format!(" {} ", why.code()), style);
                buf.set_style(Rect { x: text.x + x, width: letter - x, ..row(text, y) }, selected);
                x = letter;
            }
            let shown = cells::window(doc.line(line), detail.left, usize::from(text.width.saturating_sub(x)));
            put(buf, text, x, y, &shown, style);
        }
        if x < text.width {
            buf.set_style(Rect { x: text.x + x, width: text.width - x, ..row(text, y) }, selected);
        }
    }
    zh::position(detail.line_of(scroll.cursor) + 1, doc.len())
}

fn draw_legend(detail: &Detail, buf: &mut Buffer, area: Rect, theme: Theme) {
    if detail.model {
        put(buf, area, 0, 0, if detail.holdout { zh::WOULD_BE_TEXT } else { zh::MODEL_TEXT }, BOLD);
        return;
    }
    let mut x = put(buf, area, 0, 0, zh::HEAT, theme.heat(9)) + 1;
    for reason in zh::REASONS {
        x = put(buf, area, x, 0, reason.code().encode_utf8(&mut [0; 4]), BOLD);
        x = put(buf, area, x, 0, zh::reason(reason), DIM) + 1;
    }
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

fn draw_stats(summary: &Summary, scroll: &mut super::detail::Scroll, buf: &mut Buffer, area: Rect, theme: Theme) {
    let totals = &summary.totals;
    let saved = net(totals);
    let lines = [
        (
            zh::net(&cells::signed(saved), &cells::signed(totals.saved_tokens), &cells::count(totals.fetched_tokens)),
            theme.gain(saved).patch(BOLD),
        ),
        (zh::volume(totals.calls, totals.cut, &cells::count(totals.in_tokens)), PLAIN),
        (
            zh::service(
                totals.score_requests,
                &wait(totals, totals.score_ms_p50),
                &wait(totals, totals.score_ms_p95),
                &failure_share(totals),
            ),
            PLAIN,
        ),
    ];
    for (y, (line, style)) in (0..).zip(&lines) {
        put(buf, area, 0, y, line, *style);
    }
    let rest = below(area, lines.len() as u16);
    let (chart, tools) = if rest.width >= 120 {
        let half = rest.width / 2;
        (
            Rect { x: rest.x + half + 1, width: rest.width - half - 1, height: rest.height.min(12), ..rest },
            Rect { width: half, ..rest },
        )
    } else {
        let high = (rest.height / 2).min(10);
        (Rect { height: high, ..rest }, below(rest, high))
    };
    draw_chart(&summary.daily, buf, chart, theme);
    draw_tools(&summary.tools, scroll, buf, tools, theme);
}

/// One bar per day over a row of dates. A day without savings shows a dot, a day with a loss a red mark.
fn draw_chart(days: &[Day], buf: &mut Buffer, area: Rect, theme: Theme) {
    if days.is_empty() || area.height < 3 {
        return;
    }
    let slot = (area.width / days.len() as u16).clamp(1, 4);
    let days = &days[days.len().saturating_sub(usize::from(area.width / slot))..];
    let top = days.iter().map(|day| day.saved).max().unwrap_or(0).max(0);
    put(buf, area, 0, 0, &zh::chart(days.len(), &cells::signed(top)), BOLD);

    let high = area.height - 2;
    let bar = usize::from(slot.saturating_sub(1).max(1));
    for (x, day) in (0..).step_by(usize::from(slot)).zip(days) {
        if day.saved <= 0 {
            let (mark, style) = if day.saved < 0 { ("▁", theme.fg(Color::Red)) } else { ("·", DIM) };
            put(buf, area, x, high, mark, style);
            continue;
        }
        let eighths = (day.saved as f64 / top as f64 * f64::from(high) * 8.0).ceil() as usize;
        for up in 0..high {
            let fill = eighths.saturating_sub(usize::from(up) * 8).min(8);
            if fill > 0 {
                put(buf, area, x, high - up, &BARS[fill].repeat(bar), theme.fg(Color::Green));
            }
        }
    }
    let label = |day: &Day| day.date.get(5..).unwrap_or("").to_owned();
    let axis = area.height - 1;
    if let [first, .., last] = days {
        put(buf, area, 0, axis, &label(first), DIM);
        let end = (slot * days.len() as u16).saturating_sub(5);
        put(buf, area, end, axis, &label(last), DIM);
    }
}

fn draw_tools(
    tools: &[(String, Totals)],
    scroll: &mut super::detail::Scroll,
    buf: &mut Buffer,
    area: Rect,
    theme: Theme,
) {
    if tools.is_empty() {
        put(buf, area, 0, 0, zh::NO_CALLS, PLAIN);
        return;
    }
    let cut = if area.width < 64 { 0 } else { 6 };
    let columns = stretch(
        [
            left(zh::TOOL, 0),
            right(zh::CALLS, 6),
            right(zh::CUT, cut),
            right(zh::INPUT, 6),
            right(zh::SAVED, 7),
            right(zh::NET, 7),
            right(zh::P95, 6),
            right(zh::FAILED, 6),
        ],
        0,
        area.width,
    );
    heading(buf, area, &columns);
    let list = below(area, 1);
    scroll.resize(usize::from(list.height), tools.len());
    for (y, at) in (0..list.height).zip(scroll.top..tools.len()) {
        let (tool, totals) = &tools[at];
        let saved = net(totals);
        cells_row(
            buf,
            list,
            y,
            &columns,
            [
                (&*cells::one_line(tool, 40), PLAIN),
                (&*cells::count(totals.calls), PLAIN),
                (&*cells::count(totals.cut), PLAIN),
                (&*cells::count(totals.in_tokens), PLAIN),
                (&*cells::signed(totals.saved_tokens), theme.gain(totals.saved_tokens)),
                (&*cells::signed(saved), theme.gain(saved)),
                (&*wait(totals, totals.score_ms_p95), PLAIN),
                (&*failure_share(totals), if totals.score_failures > 0 { theme.fg(Color::Red) } else { PLAIN }),
            ],
        );
        if at == scroll.cursor {
            buf.set_style(row(list, y), SELECTED);
        }
    }
}
