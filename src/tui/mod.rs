//! Terminal interface over the store: live calls, one call's cut, statistics.

mod app;
pub(crate) mod cells;
mod detail;
mod draw;
#[cfg(test)]
mod tests;
mod worker;
mod zh;

use std::io::IsTerminal;
use std::sync::mpsc::{self, TryRecvError};
use std::time::Duration;

use ratatui::crossterm::event::{self, Event, KeyEventKind};

use crate::store::Store;

/// Longest wait for a key before the store's replies are looked at.
const TICK: Duration = Duration::from_millis(16);

/// Leaves the alternate screen on every return. After a panic ratatui's hook has done it already, and doing it again
/// would move the cursor over the message.
struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            ratatui::restore();
        }
    }
}

pub fn run(store: Store) -> anyhow::Result<()> {
    if !std::io::stdout().is_terminal() {
        anyhow::bail!(zh::NOT_A_TERMINAL);
    }
    let color = std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
    let mut app = app::App::new(color);
    let restore = Restore;
    let mut terminal = ratatui::try_init()?;

    let (ask, requests) = mpsc::channel();
    let (reply, replies) = mpsc::channel();
    std::thread::Builder::new().name("ztk-store".into()).spawn(move || worker::serve(store, requests, reply))?;

    let mut changed = true;
    loop {
        for request in app.requests.drain(..) {
            // A reader that is gone shows below as a closed reply channel.
            let _ = ask.send(request);
        }
        if std::mem::take(&mut changed) {
            terminal.draw(|frame| app.draw(frame))?;
        }
        if event::poll(TICK)? {
            changed = true;
            loop {
                match event::read()? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => app.update(key),
                    _ => {}
                }
                if app.quit {
                    return Ok(());
                }
                if !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        loop {
            match replies.try_recv() {
                Ok(reply) => {
                    app.apply(reply);
                    changed = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // The reader panicked, and the panic hook has restored the terminal.
                    std::mem::forget(restore);
                    anyhow::bail!(zh::READER_STOPPED);
                }
            }
        }
    }
}
