//! Draws the state. Rows are built for the visible part only.

mod calls;
mod detail;
mod kit;
mod login;
mod stats;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::{Block, BorderType, Clear, Widget};

use super::app::{App, Field, Menu, Open, View};
use super::cells::{fit, width};
use super::theme::Theme;
use super::zh;
use kit::{TEXT, below, hints, hints_width, inset, put, put_end, put_fit, row, scrollbar, select};

/// Rows of the header.
const HEAD: u16 = 2;

/// What a view leaves for the frame around it.
#[derive(Default)]
struct Drawn {
    /// Shown at the right end of the header.
    status: String,
    cursor: Option<(u16, u16)>,
    /// Columns of the host and the tool setting, where their menus open.
    menus: [u16; 2],
}

impl App {
    pub fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        let buf = frame.buffer_mut();
        let theme = self.theme;
        if area.width < 30 || area.height < 8 {
            put(buf, area, 0, 0, zh::TOO_SMALL, TEXT);
            return;
        }
        let foot = if area.height >= 20 { 2 } else { 1 };
        let body = Rect { y: area.y + HEAD, height: area.height - HEAD - foot, ..area };
        let empty = self.calls.loaded && !self.seen;
        let drawn = match self.view {
            _ if empty => {
                draw_guide(buf, inset(body), theme);
                Drawn::default()
            }
            View::Calls => calls::draw(&mut self.calls, self.editing, buf, body, theme),
            View::Detail => Drawn { status: detail::draw_open(&mut self.open, buf, body, theme), ..Drawn::default() },
            View::Stats => stats::draw(&mut self.stats, buf, body, theme),
        };
        draw_header(self.view, &drawn.status, buf, area, theme);
        self.draw_footer(buf, inset(row(area, area.height - 1)));
        if let Some(menu) = &mut self.menu {
            draw_menu(menu, drawn.menus, buf, below(body, 1), theme);
        }
        let login_cursor = self.login.open.then(|| login::draw(&self.login, buf, area, theme)).flatten();
        if self.help {
            draw_help(buf, area, theme);
        } else if let Some(cursor) = login_cursor.or(drawn.cursor) {
            frame.set_cursor_position(cursor);
        }
    }

    fn draw_footer(&self, buf: &mut Buffer, area: Rect) {
        let theme = self.theme;
        if let Some(error) = &self.error {
            put_fit(buf, area, &zh::failed(error), theme.loss);
            return;
        }
        if let Some(notice) = self.notice {
            put_fit(buf, area, notice, theme.warn);
            return;
        }
        let keys = if self.login.open {
            zh::LOGIN_KEYS
        } else if self.menu.is_some() {
            zh::MENU_KEYS
        } else if self.editing {
            zh::SEARCH_KEYS
        } else {
            let common = hints_width(zh::COMMON_KEYS);
            let at = area.width.saturating_sub(common);
            hints(buf, Rect { x: area.x + at, width: area.width - at, ..area }, zh::COMMON_KEYS, theme);
            let keys = match self.view {
                View::Calls => zh::CALLS_KEYS,
                View::Detail if matches!(&self.open, Open::Ready(detail) if detail.model) => zh::MODEL_KEYS,
                View::Detail => zh::DETAIL_KEYS,
                View::Stats => zh::STATS_KEYS,
            };
            hints(buf, Rect { width: at.saturating_sub(3), ..area }, keys, theme);
            return;
        };
        hints(buf, area, keys, theme);
    }
}

fn draw_header(view: View, status: &str, buf: &mut Buffer, area: Rect, theme: &Theme) {
    put(buf, area, 0, 1, &"─".repeat(usize::from(area.width)), theme.line);
    let mut x = put(buf, area, 2, 0, "ztk", theme.strong) + 3;
    for (at, (title, tab)) in (1..).zip(zh::VIEWS.into_iter().zip([View::Calls, View::Detail, View::Stats])) {
        let start = x;
        let on = tab == view;
        x = put(buf, area, x, 0, &format!("{at} "), if on { theme.accent } else { theme.hidden });
        x = put(buf, area, x, 0, title, if on { theme.accent } else { theme.muted });
        if on {
            put(buf, area, start, 1, &"━".repeat(usize::from(x.saturating_sub(start))), theme.accent);
        }
        x += 3;
    }
    let rest = kit::after(row(area, 0), x);
    put_end(buf, Rect { width: rest.width.saturating_sub(2), ..rest }, status, theme.muted);
}

fn draw_guide(buf: &mut Buffer, area: Rect, theme: &Theme) {
    put(buf, area, 0, 1, zh::GUIDE_TITLE, theme.strong);
    put(buf, area, 0, 2, zh::GUIDE_TEXT, theme.muted);
    let wide = zh::GUIDE.iter().map(|(command, _)| width(command)).max().unwrap_or(0) as u16;
    for (y, (command, what)) in (4..).zip(zh::GUIDE) {
        put(buf, area, 0, y, command, theme.accent);
        put(buf, area, wide + 3, y, what, TEXT);
    }
}

/// An empty box with round corners; returns the area inside, one blank cell off its sides.
pub(super) fn open_box(buf: &mut Buffer, frame: Rect, block: Block, theme: &Theme) -> Rect {
    Clear.render(frame, buf);
    let block = block.border_type(BorderType::Rounded).border_style(theme.hidden).title_style(theme.strong);
    let inner = block.inner(frame);
    block.render(frame, buf);
    inner
}

fn draw_menu(menu: &mut Menu, columns: [u16; 2], buf: &mut Buffer, area: Rect, theme: &Theme) {
    let (title, x) = match menu.field {
        Field::Host => (zh::HOST, columns[0]),
        Field::Tool => (zh::TOOL, columns[1]),
    };
    let name = |option: &Option<String>| option.as_deref().map_or(zh::ALL.to_owned(), str::to_owned);
    let widest = menu.options.iter().map(|option| width(&name(option))).max().unwrap_or(0).max(width(title) + 2);
    let wide = (widest as u16).saturating_add(6).min(area.width);
    let high = (menu.options.len() as u16).saturating_add(2).min(area.height);
    // The names stand under the setting they change.
    let x = x.saturating_sub(3).clamp(area.x, area.x + area.width - wide);
    let frame = Rect { x, y: area.y, width: wide, height: high };
    let list = open_box(buf, frame, Block::bordered().title(format!(" {title} ")), theme);
    menu.scroll.resize(usize::from(list.height), menu.options.len());
    for (y, at) in (0..list.height).zip(menu.scroll.top..menu.options.len()) {
        let on = at == menu.scroll.cursor;
        let slot = row(inset(list), y);
        put(
            buf,
            slot,
            0,
            0,
            &fit(&name(&menu.options[at]), usize::from(slot.width)),
            if on { theme.accent } else { TEXT },
        );
        if on {
            select(buf, list, y, theme);
        }
    }
    scrollbar(buf, list, &menu.scroll, menu.options.len(), theme, |_, _| false);
}

fn draw_help(buf: &mut Buffer, area: Rect, theme: &Theme) {
    const GROUP: u16 = 6;
    let wide = zh::HELP.iter().map(|(_, keys)| hints_width(keys)).max().unwrap_or(0) + GROUP + 4;
    let (wide, high) = (wide.min(area.width), (zh::HELP.len() as u16 + 2).min(area.height));
    let frame =
        Rect { x: area.x + (area.width - wide) / 2, y: area.y + (area.height - high) / 2, width: wide, height: high };
    let block = Block::bordered().title(zh::HELP_TITLE).title_bottom(zh::HELP_CLOSE);
    let inner = open_box(buf, frame, block, theme);
    for (y, (group, keys)) in (0..inner.height).zip(zh::HELP) {
        let line = row(inner, y);
        put(buf, line, 1, 0, group, theme.strong);
        hints(buf, kit::after(line, 1 + GROUP), keys, theme);
    }
}
