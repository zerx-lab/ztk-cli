//! Commands that sit between other programs: `shape`, `hook`, `pipe` and `serve`.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, IsTerminal, Read, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail, ensure};
use serde_json::json;

use super::out::{Out, local_time, now_ms};
use crate::config::{self, Config};
use crate::engine::{Engine, ToolEvent};
use crate::hosts;
use crate::platform::Private;
use crate::store::{Filter, Store};

const LOG_BYTES: u64 = 1024 * 1024;
const LOG_LINE_CHARS: usize = 2_000;

pub fn shape(command: &str, intent: &str, out: &mut Out) -> anyhow::Result<()> {
    let mut stdin = io::stdin().lock();
    ensure!(
        !stdin.is_terminal(),
        "pipe the output in, for example `cargo test 2>&1 | ztk shape --command 'cargo test'`"
    );
    let mut input = Vec::new();
    let read = stdin.read_to_end(&mut input).context("reading standard input");
    let result = read.and_then(|_| {
        let text = std::str::from_utf8(&input).context("the input is not UTF-8 text")?;
        // The panic itself already went to standard error.
        panic::catch_unwind(AssertUnwindSafe(|| cut(text, command, intent)))
            .unwrap_or_else(|_| Err(anyhow!("shaping failed")))
    });
    match result {
        Ok(Some(text)) => {
            out.write_all(text.as_bytes())?;
            if !text.ends_with('\n') {
                out.write_all(b"\n")?;
            }
        }
        Ok(None) => out.write_all(&input)?,
        Err(error) => {
            out.write_all(&input)?;
            out.flush()?;
            let _ = writeln!(io::stderr(), "ztk: input left unchanged: {error:#}");
        }
    }
    Ok(())
}

fn cut(text: &str, command: &str, intent: &str) -> anyhow::Result<Option<String>> {
    let mut config = Config::load()?;
    config.holdout = 0.0;
    config.score_free = 0.0;
    config.tools = vec!["*".into()];
    ensure!(!config.denies(command), "the command matches `deny` in the settings");

    let home = std::env::temp_dir().join(format!("ztk-shape-{}-{}", std::process::id(), now_ms()));
    DirBuilder::new().private().create(&home).with_context(|| format!("creating {}", home.display()))?;
    let result = cut_in(&home, config, text, command, intent);
    // A cut names its saved copy in this folder, so then the folder stays until the system empties its temp folder.
    if !matches!(result, Ok(Some(_))) {
        let _ = fs::remove_dir_all(&home);
    }
    result
}

fn cut_in(home: &Path, config: Config, text: &str, command: &str, intent: &str) -> anyhow::Result<Option<String>> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let mut engine = Engine::open(config, Store::open_in(home)?, "shape", "stdin", &cwd.to_string_lossy())?;
    let shaped = engine.shape(ToolEvent {
        call_id: "stdin".into(),
        tool: "bash".into(),
        args: json!({ "command": command }),
        intent: (!intent.is_empty()).then(|| intent.to_owned()),
        cwd,
        text: text.to_owned(),
        ..ToolEvent::default()
    })?;
    if shaped.is_none() {
        let last = engine.store.calls(&Filter::default(), 1)?.pop();
        if let Some(error) = last.and_then(|call| call.error) {
            bail!(error);
        }
    }
    Ok(shaped)
}

pub fn serve() -> anyhow::Result<()> {
    panics_to_log("serve");
    let result = hosts::serve::serve(io::stdin().lock(), io::stdout().lock());
    if let Err(error) = &result {
        log_error("serve", &format!("{error:#}"));
    }
    result
}

/// Never fails: a hook that does would break the agent's tool call.
pub fn hook(host: &str) {
    panics_to_log("hook");
    // A panic is logged by the panic hook.
    if let Ok(Err(error)) = panic::catch_unwind(AssertUnwindSafe(|| answer(host))) {
        log_error("hook", &format!("{host}: {error:#}"));
    }
}

fn answer(host: &str) -> anyhow::Result<()> {
    let mut input = Vec::new();
    io::stdin().lock().read_to_end(&mut input).context("reading standard input")?;
    let input = String::from_utf8_lossy(&input);
    let answer = match host {
        "claude" => hosts::claude::hook(&input)?,
        "codebuddy" => hosts::codebuddy::hook(&input)?,
        "opencode" => hosts::opencode::hook(&input)?,
        "trae" => hosts::trae::hook(&input)?,
        _ => bail!("this host has no hook command"),
    };
    if let Some(mut answer) = answer {
        answer.push('\n');
        let mut stdout = io::stdout().lock();
        stdout.write_all(answer.as_bytes()).and_then(|()| stdout.flush()).context("writing the answer")?;
    }
    Ok(())
}

pub fn pipe(host: &str, call: &str) -> anyhow::Result<()> {
    panics_to_log("pipe");
    ensure!(host == "trae", "this host has no pipe command");
    let report = |error: &anyhow::Error| log_error("pipe", &format!("{host}: {error:#}"));
    hosts::trae::pipe(call, io::stdin(), io::stdout().lock(), report).context("writing the output")
}

fn panics_to_log(command: &'static str) {
    panic::set_hook(Box::new(move |info| log_error(command, &info.to_string())));
}

pub fn log_path(home: &Path) -> PathBuf {
    home.join("error.log")
}

/// Appends one line to the error log. There is nowhere left to report a failure to do so.
pub fn log_error(command: &str, message: &str) {
    let _ = append_log(&config::home(), command, message);
}

fn append_log(home: &Path, command: &str, message: &str) -> io::Result<()> {
    DirBuilder::new().recursive(true).private().create(home)?;
    let path = log_path(home);
    if fs::metadata(&path).is_ok_and(|file| file.len() >= LOG_BYTES) {
        fs::rename(&path, home.join("error.log.1"))?;
    }
    let mut line = format!("{} {command}:", local_time(now_ms()));
    for word in message.split_whitespace() {
        line.push(' ');
        line.push_str(word);
    }
    if let Some((end, _)) = line.char_indices().nth(LOG_LINE_CHARS) {
        line.truncate(end);
    }
    line.push('\n');
    // One write, so lines of parallel hooks do not mix.
    OpenOptions::new().append(true).create(true).private().open(&path)?.write_all(line.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_error_log_takes_one_line_per_error_and_rotates() {
        let home = tempfile::tempdir().unwrap();
        append_log(home.path(), "hook", "first\n  second").unwrap();
        let log = fs::read_to_string(log_path(home.path())).unwrap();
        assert!(log.ends_with(" hook: first second\n") && log.lines().count() == 1, "{log}");

        fs::write(log_path(home.path()), vec![b'x'; LOG_BYTES as usize]).unwrap();
        append_log(home.path(), "hook", "after").unwrap();
        assert_eq!(fs::read_to_string(log_path(home.path())).unwrap().lines().count(), 1);
        assert_eq!(fs::metadata(home.path().join("error.log.1")).unwrap().len(), LOG_BYTES);
    }
}
