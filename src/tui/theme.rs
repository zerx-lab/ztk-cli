//! The colours, by what they mean. Plain text keeps the terminal's own foreground.

use std::time::Duration;

use ratatui::style::{Color, Modifier, Style};
use terminal_colorsaurus::{QueryOptions, ThemeMode, theme_mode};

/// Terminals that cannot tell their background say so at once; this bounds a slow connection.
const ANSWER: Duration = Duration::from_millis(300);

#[derive(Debug)]
pub struct Theme {
    pub strong: Style,
    pub muted: Style,
    /// Text the model did not get, line numbers.
    pub hidden: Style,
    pub line: Style,
    pub accent: Style,
    pub gain: Style,
    pub loss: Style,
    pub warn: Style,
    pub selected: Style,
    /// Scores 0-1, 2-3, 4-5, 6-7 and 8-9.
    heat: [Style; 5],
}

const NONE: Style = Style::new();
const BOLD: Style = NONE.add_modifier(Modifier::BOLD);
const DIM: Style = NONE.add_modifier(Modifier::DIM);

/// One of the 256 colours, which every terminal shows alike.
const fn ink(color: u8) -> Style {
    NONE.fg(Color::Indexed(color))
}

pub static DARK: Theme = Theme {
    strong: BOLD,
    muted: ink(247),
    hidden: ink(243),
    line: ink(238),
    accent: ink(111).add_modifier(Modifier::BOLD),
    gain: ink(114),
    loss: ink(210),
    warn: ink(179),
    selected: NONE.bg(Color::Indexed(236)),
    heat: [ink(240), ink(67), ink(73), ink(179), ink(209)],
};

pub static LIGHT: Theme = Theme {
    strong: BOLD,
    muted: ink(241),
    hidden: ink(244),
    line: ink(251),
    accent: ink(26).add_modifier(Modifier::BOLD),
    gain: ink(28),
    loss: ink(160),
    warn: ink(130),
    selected: NONE.bg(Color::Indexed(254)),
    heat: [ink(248), ink(67), ink(30), ink(136), ink(166)],
};

/// Under `NO_COLOR`.
pub static PLAIN: Theme = Theme {
    strong: BOLD,
    muted: DIM,
    hidden: DIM,
    line: DIM,
    accent: BOLD,
    gain: NONE,
    loss: BOLD,
    warn: BOLD,
    // Dim parts would show as patches in the reversed row.
    selected: NONE.add_modifier(Modifier::REVERSED).remove_modifier(Modifier::DIM),
    heat: [NONE; 5],
};

impl Theme {
    /// Asks the terminal for its background, so this runs before anything reads keys.
    pub fn detect() -> &'static Theme {
        if std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()) {
            return &PLAIN;
        }
        let mut options = QueryOptions::default();
        options.timeout = ANSWER;
        match theme_mode(options) {
            Ok(ThemeMode::Light) => &LIGHT,
            Ok(ThemeMode::Dark) | Err(_) => &DARK,
        }
    }

    pub fn change(&self, tokens: i64) -> Style {
        match tokens {
            0 => self.muted,
            1.. => self.gain,
            _ => self.loss,
        }
    }

    /// `score` is 0 to 9.
    pub fn heat(&self, score: u8) -> Style {
        self.heat[usize::from(score / 2).min(4)]
    }
}
