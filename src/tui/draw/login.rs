//! The qwld-cloud sign-in box drawn over the current view.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Block;

use super::kit::{TEXT, after, hints, put, put_fit, row};
use super::open_box;
use crate::tui::app::{Login, LoginField};
use crate::tui::cells;
use crate::tui::theme::Theme;
use crate::tui::zh;

/// Cells from the left of the box to the start of an input.
const INPUT: u16 = 11;

pub fn draw(login: &Login, buf: &mut Buffer, area: Rect, theme: &Theme) -> Option<(u16, u16)> {
    let wide = 62.min(area.width.saturating_sub(4)).max(20);
    let high = 10.min(area.height).max(4);
    let frame = Rect {
        x: area.x + area.width.saturating_sub(wide) / 2,
        y: area.y + area.height.saturating_sub(high) / 2,
        width: wide,
        height: high,
    };
    let inner = open_box(buf, frame, Block::bordered().title(zh::LOGIN_TITLE), theme);
    put(buf, inner, 1, 0, zh::LOGIN_LEAD, theme.muted);
    let fields = [
        (LoginField::Url, zh::LOGIN_URL, login.url.as_str(), false, zh::LOGIN_PLACEHOLDER_URL),
        (LoginField::Email, zh::LOGIN_EMAIL, login.email.as_str(), false, zh::LOGIN_PLACEHOLDER_EMAIL),
        (LoginField::Password, zh::LOGIN_PASSWORD, login.password.as_str(), true, ""),
    ];
    let mut cursor = None;
    for (at, (field, label, value, secret, placeholder)) in (2u16..).zip(fields) {
        let active = login.field == field && !login.busy;
        put(buf, inner, 1, at, label, if active { theme.accent } else { theme.muted });
        let input = Rect { x: inner.x + INPUT, width: inner.width.saturating_sub(INPUT + 1), ..row(inner, at) };
        if input.width == 0 {
            continue;
        }
        let display = if secret { "•".repeat(value.chars().count()) } else { value.to_owned() };
        if display.is_empty() {
            if !placeholder.is_empty() {
                put_fit(buf, input, placeholder, theme.hidden);
            }
            if active {
                cursor = Some((input.x, input.y));
            }
        } else if active {
            let room = usize::from(input.width).saturating_sub(1);
            let skip = cells::width(&display).saturating_sub(room);
            let shown = cells::window(&display, skip, room);
            let end = cells::width(&shown) as u16;
            put(buf, input, 0, 0, &shown, theme.strong);
            cursor = Some((input.x + end.min(input.width.saturating_sub(1)), input.y));
        } else {
            put_fit(buf, input, &display, TEXT);
        }
    }
    let status = row(after(inner, 1), 6);
    if login.busy {
        put_fit(buf, status, zh::LOGIN_BUSY, theme.warn);
    } else if let Some(error) = &login.error {
        put_fit(buf, status, &zh::login_failed(error), theme.loss);
    }
    hints(buf, after(row(inner, 7), 1), zh::LOGIN_KEYS, theme);
    cursor
}
