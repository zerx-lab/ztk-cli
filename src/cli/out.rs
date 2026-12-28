//! Standard output with optional colour, and how numbers and times read.

use std::borrow::Cow;
use std::io::{self, BufWriter, IsTerminal, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::platform::has_colors;
use crate::tui::cells;

#[derive(Clone, Copy)]
pub enum Style {
    Bold,
    Dim,
    Red,
    Green,
    Yellow,
    Cyan,
}

/// What became of something a command did or checked.
#[derive(Clone, Copy, PartialEq)]
pub enum Mark {
    Ok,
    /// Absent or optional: worth saying, not a failure.
    Note,
    Fail,
}

pub struct Out {
    writer: Box<dyn Write>,
    terminal: bool,
    color: bool,
}

impl Out {
    pub fn stdout() -> Out {
        let stdout = io::stdout();
        let terminal = stdout.is_terminal();
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
        let color = terminal && !no_color && has_colors();
        Out { writer: Box::new(BufWriter::new(stdout.lock())), terminal, color }
    }

    /// What `print` writes, without colour.
    #[cfg(test)]
    pub fn capture(terminal: bool, print: impl FnOnce(&mut Out) -> anyhow::Result<()>) -> String {
        use std::sync::mpsc;

        struct Sender(mpsc::Sender<Vec<u8>>);
        impl Write for Sender {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.send(bytes.to_vec()).map_err(io::Error::other)?;
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let (sender, written) = mpsc::channel();
        let mut out = Out { writer: Box::new(Sender(sender)), terminal, color: false };
        print(&mut out).unwrap();
        drop(out);
        String::from_utf8(written.iter().flatten().collect()).unwrap()
    }

    pub fn paint<'a>(&self, style: Style, text: &'a str) -> Cow<'a, str> {
        if !self.color {
            return Cow::Borrowed(text);
        }
        let code = match style {
            Style::Bold => 1,
            Style::Dim => 2,
            Style::Red => 31,
            Style::Green => 32,
            Style::Yellow => 33,
            Style::Cyan => 36,
        };
        Cow::Owned(format!("\x1b[{code}m{text}\x1b[0m"))
    }

    /// One result: a sign, what it is about, and how it went.
    pub fn result(&mut self, mark: Mark, what: &str, text: &str) -> io::Result<()> {
        let sign = match mark {
            Mark::Ok => self.paint(Style::Green, "✓"),
            Mark::Note => self.paint(Style::Yellow, "–"),
            Mark::Fail => self.paint(Style::Red, "✗"),
        };
        let what = format!("{what:<9}");
        let line = format!("{sign} {}  {text}", self.paint(Style::Bold, &what));
        writeln!(self, "{line}")
    }

    /// What to do about the result above. `commands` in backquotes stand out.
    pub fn advice(&mut self, text: &str) -> io::Result<()> {
        let line = format!("{:13}{} {}", "", self.paint(Style::Dim, "→"), self.commands(text));
        writeln!(self, "{line}")
    }

    /// Colours what stands in backquotes.
    pub fn commands(&self, text: &str) -> String {
        let quoted = |(at, part): (usize, &str)| {
            if at % 2 == 1 { self.paint(Style::Cyan, &format!("`{part}`")).into_owned() } else { part.to_owned() }
        };
        text.split('`').enumerate().map(quoted).collect()
    }

    /// Whether a person reads this, rather than a program or an agent.
    pub fn is_terminal(&self) -> bool {
        self.terminal
    }

    /// Recorded text must not drive the terminal it is shown on. Anywhere else it stays as it is.
    pub fn safe<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let shown = |c: char| if matches!(c, '\t' | '\n') { c } else { cells::safe(c) };
        if self.terminal && text.contains(|c: char| shown(c) != c) {
            Cow::Owned(text.replace("\r\n", "\n").chars().map(shown).collect())
        } else {
            Cow::Borrowed(text)
        }
    }
}

impl Write for Out {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.writer.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

/// `1234567` as `1,234,567`.
pub fn grouped(n: impl Into<i128>) -> String {
    let n = n.into();
    let digits = n.unsigned_abs().to_string();
    let mut text = String::from(if n < 0 { "-" } else { "" });
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// `1 session`, `2 sessions`.
pub fn counted(n: usize, noun: &str) -> String {
    format!("{} {noun}{}", grouped(n as u64), if n == 1 { "" } else { "s" })
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as i64)
}

/// `YYYY-MM-DD HH:MM:SS` on this machine's clock. SQLite is the one dependency that knows the time zone.
pub fn local_time(ms: i64) -> String {
    rusqlite::Connection::open_in_memory()
        .and_then(|db| {
            db.query_row(
                "SELECT strftime('%Y-%m-%d %H:%M:%S', ?1, 'unixepoch', 'localtime')",
                [ms.div_euclid(1000)],
                |row| row.get::<_, String>(0),
            )
        })
        .unwrap_or_else(|_| ms.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_terminal_gets_stand_ins() {
        let text = "a\tb\r\n\x1b]52;c;eA==\x07 \u{9b}2J \u{202e}cba\u{2069}\n";
        for (terminal, expected) in
            [(true, "a\tb\n\u{241b}]52;c;eA==\u{2407} \u{fffd}2J \u{fffd}cba\u{fffd}\n"), (false, text)]
        {
            let shown = Out::capture(terminal, |out| {
                let text = out.safe(text);
                Ok(out.write_all(text.as_bytes())?)
            });
            assert_eq!(shown, expected);
        }
    }

    #[test]
    fn groups_digits_by_thousands() {
        let shown = [0, 999, 1_000, -1_234_567].map(|n: i64| grouped(n));
        assert_eq!(shown, ["0", "999", "1,000", "-1,234,567"]);
    }
}
