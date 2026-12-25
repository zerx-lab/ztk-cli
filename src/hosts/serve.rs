//! The loop behind `ztk serve` (see [`crate::proto`]).

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use serde_json::Value;

use super::RULE;
use crate::archive::Archive;
use crate::config::Config;
use crate::engine::{Engine, ToolEvent};
use crate::proto::{Op, Reply, Request};
use crate::store::Store;
use crate::types::Plain;

const LOCK_WAIT_MS: u64 = 2_000;
/// Largest saved original that is shaped in place of the host's own cut.
const FULL_BYTES: u64 = 4 * 1024 * 1024;

/// Answers requests until end of input. A bad request is answered with `error` and never ends the loop.
pub fn serve(input: impl BufRead, output: impl Write) -> anyhow::Result<()> {
    serve_with(input, output, LOCK_WAIT_MS, |host, session, cwd| {
        Engine::open(Config::load()?, Store::open()?, host, session, cwd)
    })
}

fn serve_with(
    mut input: impl BufRead,
    mut output: impl Write,
    lock_wait_ms: u64,
    open: impl Fn(&str, &str, &str) -> anyhow::Result<Engine>,
) -> anyhow::Result<()> {
    let mut sessions = Sessions { open, lock_wait_ms, all: HashMap::new(), current: None };
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line).context("reading a request")? == 0 {
            return Ok(());
        }
        if line.trim_ascii().is_empty() {
            continue;
        }
        let mut reply = serde_json::to_vec(&sessions.answer(&line))?;
        reply.push(b'\n');
        match output.write_all(&reply).and_then(|()| output.flush()) {
            Ok(()) => {}
            // The host is gone.
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            Err(error) => return Err(error).context("writing a reply"),
        }
    }
}

struct OpenSession {
    engine: Engine,
    cwd: PathBuf,
}

struct Sessions<F> {
    open: F,
    lock_wait_ms: u64,
    /// By host and session id. A session stays open when the host switches to another one and back.
    all: HashMap<(String, String), OpenSession>,
    current: Option<(String, String)>,
}

impl<F: Fn(&str, &str, &str) -> anyhow::Result<Engine>> Sessions<F> {
    fn answer(&mut self, line: &[u8]) -> Reply {
        let failed = |id, error: String| Reply { id, error: Some(error), ..Reply::default() };
        let Request { id, op } = match serde_json::from_slice(line) {
            Ok(request) => request,
            Err(error) => {
                // The host waits for the id of a request it sent, even if we cannot read the rest of it.
                let id = serde_json::from_slice::<Value>(line).ok().and_then(|value| value.get("id")?.as_u64());
                return failed(id.unwrap_or(0), format!("bad request: {error}"));
            }
        };
        match panic::catch_unwind(AssertUnwindSafe(|| self.run(op))) {
            Ok(Ok(reply)) => Reply { id, ..reply },
            Ok(Err(error)) => failed(id, format!("{error:#}")),
            Err(_) => failed(id, "ztk failed on this request; see error.log in its home folder".into()),
        }
    }

    fn run(&mut self, op: Op) -> anyhow::Result<Reply> {
        match op {
            Op::Open { host, session, cwd } => {
                // Should opening fail, later requests must not land in the previous session.
                self.current = None;
                let key = (host, session);
                let dir = PathBuf::from(&cwd);
                if let Some(open) = self.all.get_mut(&key) {
                    open.cwd = dir;
                } else {
                    let mut engine = (self.open)(&key.0, &key.1, &cwd)?;
                    // Not when switching back: this process still knows what the open session was shown.
                    engine.resume();
                    // Housekeeping must not fail the session.
                    let _ = Archive::prune_daily(&engine.store.home, engine.config.keep_days);
                    self.all.insert(key.clone(), OpenSession { engine, cwd: dir });
                }
                self.current = Some(key);
                Ok(Reply { rule: Some(RULE.to_owned()), ..Reply::default() })
            }
            Op::Messages { keep, add } => {
                let engine = &mut self.current()?.engine;
                let known = engine.messages.len();
                ensure!(
                    keep <= known,
                    "cannot keep {keep} messages, only {known} are known; send them all with keep 0"
                );
                engine.sync(keep, add);
                Ok(Reply::default())
            }
            Op::Result { call, tool, args, intent, text, full_path, read, raw, exit_code } => {
                let lock_wait_ms = self.lock_wait_ms;
                let OpenSession { engine, cwd } = self.current()?;
                let Some(_lock) = engine.store.lock(engine.session.id, lock_wait_ms)? else {
                    return Ok(Reply::default());
                };
                let (text, plain) = match full_path.and_then(|path| longer_original(&cwd.join(path), &text)) {
                    // `tokens: 0` leaves the count to the engine.
                    Some(full) => (full, Some(Plain { text, tokens: 0, width_cut: false })),
                    None => (text, None),
                };
                let event = ToolEvent {
                    call_id: call,
                    tool,
                    args,
                    intent,
                    cwd: cwd.clone(),
                    text,
                    read,
                    raw,
                    exit_code,
                    plain,
                };
                let text = engine.shape(event)?;
                engine.save()?;
                Ok(Reply { text, ..Reply::default() })
            }
        }
    }

    fn current(&mut self) -> anyhow::Result<&mut OpenSession> {
        self.current.as_ref().and_then(|key| self.all.get_mut(key)).context("no session is open; send `open` first")
    }
}

/// The file at `path` when it holds more than `text` and is not too large to shape.
fn longer_original(path: &Path, text: &str) -> Option<String> {
    let file = fs::metadata(path).ok()?;
    if !file.is_file() || file.len() > FULL_BYTES || file.len() <= text.len() as u64 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    Some(String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape::tokens::count_tokens;
    use crate::store::Filter;
    use serde_json::json;

    /// Runs the requests against a home folder and returns the replies. No network, no chance.
    fn talk(home: &Path, lines: &[String]) -> Vec<Value> {
        let mut output = Vec::new();
        serve_with(lines.join("\n").as_bytes(), &mut output, 0, |host, session, cwd| {
            let config = Config { score_free: 1.0, ..Config::default() };
            Engine::open(config, Store::open_in(home)?, host, session, cwd)
        })
        .unwrap();
        String::from_utf8(output).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    fn open(id: u64, session: &str) -> String {
        json!({ "id": id, "op": "open", "host": "pi", "session": session, "cwd": "/work" }).to_string()
    }

    fn result(id: u64, text: &str) -> Value {
        json!({ "id": id, "op": "result", "call": format!("c{id}"), "tool": "bash", "args": { "command": "make" }, "text": text })
    }

    /// Lines of varying shape, so that rules for data and repeated lines do not apply.
    fn long_log() -> String {
        const WORDS: [&str; 11] = [
            "linker", "resolved", "archive", "symbols", "while", "copying", "module", "headers", "into", "staging",
            "bundle",
        ];
        let line = |n: usize| {
            let words: Vec<_> = (0..4 + n * 7 % 6).map(|k| WORDS[(n * (k + 3) + k * k) % WORDS.len()]).collect();
            format!("{} step{n}\n", words.join(" "))
        };
        (0..3_000).map(line).collect()
    }

    #[test]
    fn answers_in_order_and_survives_bad_requests() {
        let home = tempfile::tempdir().unwrap();
        let replies = talk(
            home.path(),
            &[
                result(1, "too early").to_string(),
                "{not json".into(),
                String::new(),
                json!({ "id": 2, "op": "dance" }).to_string(),
                json!({ "id": 3, "op": "open", "host": "pi", "session": "s", "cwd": "/work", "later": [1] }).to_string(),
                json!({ "id": 4, "op": "messages", "keep": 5, "add": [] }).to_string(),
                json!({ "id": 5, "op": "messages", "keep": 0, "add": [{ "role": "user", "content": "build it", "timestamp": 1 }] })
                    .to_string(),
                result(6, "ok").to_string(),
            ],
        );
        let ids: Vec<_> = replies.iter().map(|reply| reply["id"].as_u64().unwrap()).collect();
        assert_eq!(ids, [1, 0, 2, 3, 4, 5, 6]);
        let failed: Vec<_> = replies.iter().map(|reply| reply.get("error").is_some()).collect();
        assert_eq!(failed, [true, true, true, false, true, false, false]);
        assert_eq!(replies[3]["rule"], RULE);
        assert_eq!(replies[6], json!({ "id": 6 }));
    }

    #[test]
    fn cuts_a_long_result_and_saves_the_state() {
        let home = tempfile::tempdir().unwrap();
        let log = long_log();
        let replies = talk(home.path(), &[open(1, "s"), result(2, &log).to_string()]);
        let text = replies[1]["text"].as_str().expect("a cut");
        assert!(text.len() < log.len() / 2);

        let store = Store::open_in(home.path()).unwrap();
        let session = store.session("pi", "s", "/work").unwrap();
        assert_eq!(store.load_state(session.id).unwrap().calls, 1);
    }

    #[test]
    fn shapes_the_file_behind_a_result_the_host_cut() {
        let home = tempfile::tempdir().unwrap();
        let log = long_log();
        let path = home.path().join("full.txt");
        fs::write(&path, &log).unwrap();
        let shown = &log[..log.len() / 2];
        let mut request = result(2, shown);
        request["full_path"] = json!(path);
        let mut gone = result(3, "short");
        gone["full_path"] = json!(home.path().join("gone.txt"));
        let replies = talk(home.path(), &[open(1, "s"), request.to_string(), gone.to_string()]);
        assert!(replies[1].get("text").is_some());
        assert_eq!(replies[2], json!({ "id": 3 }));

        let store = Store::open_in(home.path()).unwrap();
        let calls = store.calls(&Filter::default(), 10).unwrap();
        let cut = calls.iter().find(|call| call.call_id == "c2").unwrap();
        assert_eq!(cut.in_chars, log.len());
        assert_eq!(cut.plain_tokens, count_tokens(shown));
    }

    #[test]
    fn sessions_are_kept_apart() {
        let home = tempfile::tempdir().unwrap();
        let message = |id: u64, keep: usize| {
            json!({ "id": id, "op": "messages", "keep": keep, "add": [{ "role": "user", "content": "hi" }] })
                .to_string()
        };
        let replies =
            talk(home.path(), &[open(1, "a"), message(2, 0), open(3, "b"), message(4, 1), open(5, "a"), message(6, 1)]);
        let failed: Vec<_> = replies.iter().map(|reply| reply.get("error").is_some()).collect();
        assert_eq!(failed, [false, false, false, true, false, false]);
    }

    #[test]
    fn shown_lines_count_as_seen_after_switching_back_but_not_after_a_restart() {
        let home = tempfile::tempdir().unwrap();
        let log = long_log();
        let requests =
            [open(1, "a"), result(2, &log).to_string(), open(3, "b"), open(4, "a"), result(5, &log).to_string()];
        let seen = |reply: &Value| reply["text"].as_str().expect("a cut").contains('↺');
        let replies = talk(home.path(), &requests);
        assert_eq!((seen(&replies[1]), seen(&replies[4])), (false, true));
        assert!(!seen(&talk(home.path(), &requests[..2])[1]));
    }

    #[test]
    fn leaves_a_result_alone_while_another_process_holds_the_session() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::open_in(home.path()).unwrap();
        let session = store.session("pi", "s", "/work").unwrap();
        let lock = store.lock(session.id, 0).unwrap().expect("free");
        let requests = [open(1, "s"), result(2, &long_log()).to_string()];
        assert_eq!(talk(home.path(), &requests)[1], json!({ "id": 2 }));
        drop(lock);
        assert!(talk(home.path(), &requests)[1].get("text").is_some());
    }
}
