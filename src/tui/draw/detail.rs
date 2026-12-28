//! One call: what is known about it, then its text line by line.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::kit::{TEXT, after, below, gauge, inset, message, put, put_fit, row, scrollbar, select};
use crate::tui::app::Open;
use crate::tui::cells::{self, width};
use crate::tui::detail::{Detail, Source};
use crate::tui::theme::Theme;
use crate::tui::zh;

const GAUGE: u16 = 12;
/// Cells of a reason and the blanks after it.
const REASON: u16 = 6;

/// Returns what the header says about the position.
pub fn draw_open(open: &mut Open, buf: &mut Buffer, area: Rect, theme: &Theme) -> String {
    let (text, style) = match open {
        Open::Ready(detail) => return draw(detail, buf, area, theme),
        Open::Loading { last: Some(detail), .. } => {
            draw(detail, buf, area, theme);
            return zh::LOADING.to_owned();
        }
        Open::Loading { last: None, .. } => (zh::LOADING.to_owned(), theme.muted),
        Open::Nothing => (zh::PICK.to_owned(), theme.muted),
        Open::Gone => (zh::RECORD_GONE.to_owned(), theme.strong),
        Open::Failed(error) => (zh::failed(error), theme.loss),
    };
    message(buf, inset(area), &[(&text, style)]);
    String::new()
}

fn draw(detail: &mut Detail, buf: &mut Buffer, area: Rect, theme: &Theme) -> String {
    let inner = inset(area);
    let x = put(buf, inner, 0, 0, &format!("#{}", detail.id), theme.accent) + 1;
    let x = put(buf, inner, x, 0, &detail.tool, theme.strong) + 2;
    let x = put(buf, inner, x, 0, &detail.origin, theme.muted) + 2;
    put_fit(buf, after(row(inner, 0), x), &detail.tags, theme.warn);
    let mut y = 1;
    for head in &detail.head {
        let line = row(inner, y);
        let mut x = put(buf, line, 0, 0, head.label, theme.hidden) + 2;
        if let Some(share) = head.share {
            let slot = after(line, x);
            gauge(buf, Rect { width: GAUGE.min(slot.width), ..slot }, share, theme.gain, theme.line);
            x += GAUGE + 1;
        }
        put_fit(buf, after(line, x), &head.text, if head.alert { theme.loss } else { TEXT });
        y += 1;
    }
    draw_switch(detail, buf, row(area, y), theme);
    let text = below(area, y + 1);
    detail.resize(usize::from(text.height));

    let doc = match detail.source() {
        Source::Loaded(doc) => doc,
        Source::Absent => {
            message(buf, inset(text), &[(zh::ABSENT, theme.muted)]);
            return String::new();
        }
        Source::Pruned => {
            message(buf, inset(text), &[(zh::PRUNED, theme.strong), (zh::PRUNED_HINT, theme.muted)]);
            return String::new();
        }
        Source::Failed(error) => {
            message(buf, inset(text), &[(&zh::unreadable(error), theme.loss)]);
            return String::new();
        }
    };
    let scroll = detail.scroll();
    let first = if detail.model { 1 } else { detail.first };
    let digits = first.saturating_add(doc.len() - 1).to_string().len();
    // A reason shows where it starts to apply.
    let mut said = None;
    for (y, at) in (0..text.height).zip(scroll.top..detail.len()) {
        let line = detail.line_of(at);
        let run = if detail.model { None } else { detail.run_at(line) };
        let slot = row(inset(text), y);
        let mut x = put(buf, slot, 0, 0, &format!("{:>digits$}", first.saturating_add(line)), theme.hidden) + 1;
        if let Some(run) = run.filter(|_| detail.fold) {
            let (from, to) = (first.saturating_add(run.start), first.saturating_add(run.end - 1));
            let note = zh::hidden_run(run.end - run.start, from, to, run.why);
            x = put(buf, slot, x, 0, "┄┄ ", theme.line);
            x = put(buf, slot, x, 0, &note, theme.muted) + 1;
            put(buf, slot, x, 0, &"┄".repeat(usize::from(slot.width.saturating_sub(x))), theme.line);
            said = None;
        } else {
            if !detail.model {
                if run.is_none() {
                    put(buf, row(text, y), 1, 0, "▎", theme.gain);
                }
                if let Some(heat) = detail.heat_at(line) {
                    put(buf, slot, x, 0, &heat.to_string(), theme.heat(heat));
                }
                x += 2;
                let why = detail.why_at(line);
                if said != Some(why) {
                    put(buf, slot, x, 0, zh::reason(why), theme.muted);
                    said = Some(why);
                }
                x += REASON;
            }
            let shown = cells::window(doc.line(line), detail.left, usize::from(slot.width.saturating_sub(x)));
            put(buf, slot, x, 0, &shown, if run.is_some() { theme.hidden } else { TEXT });
        }
        if at == scroll.cursor {
            select(buf, text, y, theme);
        }
    }
    scrollbar(buf, text, scroll, detail.len(), theme, |from, to| !detail.model && detail.keeps(from, to));

    let line = detail.line_of(scroll.cursor);
    let run = if detail.model { None } else { detail.run_number(line) };
    zh::position(line + 1, doc.len(), run.map(|at| (at + 1, detail.runs.len())))
}

/// The rule above the text: which text it is, and what the digits before the lines mean.
fn draw_switch(detail: &Detail, buf: &mut Buffer, area: Rect, theme: &Theme) {
    put(buf, area, 0, 0, &"─".repeat(usize::from(area.width)), theme.line);
    let (on, off) = (theme.accent, theme.muted);
    let model = if detail.holdout { zh::WOULD_BE_TEXT } else { zh::MODEL_TEXT };
    let x = put(buf, area, 2, 0, " v ", theme.accent);
    let x = put(buf, area, x, 0, zh::ORIGINAL_TEXT, if detail.model { off } else { on });
    let x = put(buf, area, x, 0, " / ", theme.line);
    let x = put(buf, area, x, 0, model, if detail.model { on } else { off });
    let x = put(buf, area, x, 0, " ", TEXT);

    let legend = width(zh::HEAT) as u16 + 13;
    if !detail.model && x + 2 + legend + 2 <= area.width {
        let mut x = put(buf, area, area.width - 2 - legend, 0, " ", TEXT);
        x = put(buf, area, x, 0, zh::HEAT, theme.muted);
        x = put(buf, area, x, 0, " ", TEXT);
        for heat in 0..=9 {
            x = put(buf, area, x, 0, &heat.to_string(), theme.heat(heat));
        }
        put(buf, area, x, 0, " ", TEXT);
    }
}
