//! WorkBuddy CLI (CodeBuddy Code): command hooks in `~/.codebuddy/settings.json`.

mod result;
mod settings;
mod transcript;

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Hook, Host, RULE};
use crate::archive::Archive;
use crate::config::{self, Config};
use crate::engine::Engine;
use crate::shape::context::message_texts;
use crate::shape::state::{Seen, note_shown};
use crate::store::Store;
use crate::types::Message;
use result::Shapeable;

const LOCK_WAIT_MS: u64 = if cfg!(test) { 50 } else { 5_000 };
/// The CLI stores a result of 50 KiB or more as a short preview, which is all a resumed session gets.
const MAX_BYTES: usize = 50 * 1024;
/// How much of the user's request, and of a call's description, tells what the call is for.
const PURPOSE_PART_CHARS: usize = 300;

pub struct CodeBuddy;

impl Host for CodeBuddy {
    fn name(&self) -> &'static str {
        "codebuddy"
    }
    fn found(&self) -> bool {
        let is_in = |dir: PathBuf| ["codebuddy", "cbc"].iter().any(|name| dir.join(name).is_file());
        let on_path = |path: OsString| env::split_paths(&path).any(is_in);
        folder().is_dir() || env::var_os("PATH").is_some_and(on_path)
    }
    fn status(&self) -> anyhow::Result<Hook> {
        settings::status_in(&folder(), &config::home(), &env::current_exe()?)
    }
    fn install(&self) -> anyhow::Result<PathBuf> {
        settings::install_in(&folder(), &config::home(), &env::current_exe()?)
    }
    fn uninstall(&self) -> anyhow::Result<Option<PathBuf>> {
        settings::uninstall_in(&folder(), &config::home())
    }
}

/// The CLI's own folder; it ignores a blank `CODEBUDDY_CONFIG_DIR`.
fn folder() -> PathBuf {
    match env::var("CODEBUDDY_CONFIG_DIR") {
        Ok(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
        _ => env::home_dir().unwrap_or_default().join(".codebuddy"),
    }
}

/// The fields we use of a hook's input.
#[derive(Deserialize)]
struct Input {
    session_id: String,
    hook_event_name: String,
    transcript_path: Option<PathBuf>,
    cwd: Option<PathBuf>,
    /// Set in subagents only.
    agent_id: Option<String>,
    /// Of SessionStart: `startup`, `resume`, `clear` or `compact`.
    source: Option<String>,
    #[serde(default)]
    tool_name: String,
    #[serde(default)]
    tool_input: Value,
    #[serde(default)]
    tool_response: Value,
    /// Of PostToolUseFailure.
    error: Option<String>,
    call_id: Option<String>,
}

impl Input {
    fn call(&self) -> &str {
        self.call_id.as_deref().unwrap_or_default()
    }

    /// SessionStart names no folder, but every hook runs in it.
    fn cwd(&self) -> PathBuf {
        self.cwd.clone().or_else(|| env::current_dir().ok()).unwrap_or_default()
    }

    /// A subagent has a context of its own, so it is a session of its own.
    fn session(&self) -> String {
        match &self.agent_id {
            Some(agent) => format!("{}/{agent}", self.session_id),
            None => self.session_id.clone(),
        }
    }

    /// The path given to a subagent's hook names no file; its transcript is in a folder of the main session.
    fn transcript(&self) -> Option<PathBuf> {
        let path = self.transcript_path.as_ref()?;
        Some(match &self.agent_id {
            Some(agent) => path.with_file_name(&self.session_id).join("subagents").join(format!("{agent}.jsonl")),
            None => path.clone(),
        })
    }
}

/// Handles one hook event: its JSON in, the JSON to print out (`None` prints nothing).
pub fn hook(input: &str) -> anyhow::Result<Option<String>> {
    hook_in(&config::home(), Config::load()?, input)
}

fn hook_in(home: &Path, config: Config, input: &str) -> anyhow::Result<Option<String>> {
    let input: Input = serde_json::from_str(input).context("reading the hook's input")?;
    let (field, text) = match input.hook_event_name.as_str() {
        "PostToolUse" | "PostToolUseFailure" => ("updatedToolOutput", shape(home, config, &input)?),
        "SessionStart" => {
            // Housekeeping must not fail the hook.
            let _ = Archive::prune_daily(home, config.keep_days);
            match input.source.as_deref() {
                Some("clear" | "compact") => reset(home, &input)?,
                Some("resume") => resume(home, config, &input)?,
                // A new session has a new id, so nothing is stored for it.
                _ => {}
            }
            ("additionalContext", Some(RULE.to_owned()))
        }
        "PostCompact" => {
            reset(home, &input)?;
            return Ok(None);
        }
        _ => return Ok(None),
    };
    Ok(text.map(|text| {
        json!({ "hookSpecificOutput": { "hookEventName": input.hook_event_name, field: text } }).to_string()
    }))
}

fn reset(home: &Path, input: &Input) -> anyhow::Result<()> {
    let store = Store::open_in(home)?;
    let session = store.session("codebuddy", &input.session(), &input.cwd().to_string_lossy())?.id;
    // A call that still holds the lock would save its state over the reset. Past the wait, reset anyway.
    let _lock = store.lock(session, LOCK_WAIT_MS)?;
    store.reset_context(session)
}

/// The CLI's descriptions name the action ("Run the tests"), not what the agent looks for; the user's last request does.
fn purpose(description: &str, messages: &[Message]) -> String {
    let requests = messages.iter().rev().filter(|message| message.role == "user" && !message.synthetic);
    let request = requests.map(|message| message_texts(message).join("\n")).find(|text| !text.trim().is_empty());
    let part = |text: &str| text.trim().chars().take(PURPOSE_PART_CHARS).collect::<String>();
    format!("{}\n{}", part(&request.unwrap_or_default()), part(description)).trim().to_owned()
}

/// The CLI may have been killed before it stored results that we counted as shown.
fn resume(home: &Path, config: Config, input: &Input) -> anyhow::Result<()> {
    let store = Store::open_in(home)?;
    let (name, cwd) = (input.session(), input.cwd().to_string_lossy().into_owned());
    let session = store.session("codebuddy", &name, &cwd)?.id;
    // As in `reset`.
    let _lock = store.lock(session, LOCK_WAIT_MS)?;
    let mut engine = Engine::open(config, store, "codebuddy", &name, &cwd)?;
    engine.resume();
    engine.save()
}

fn shape(home: &Path, config: Config, input: &Input) -> anyhow::Result<Option<String>> {
    let Some(Shapeable { mut event, before, after }) = result::shapeable(input) else {
        return Ok(None);
    };
    let store = Store::open_in(home)?;
    let (name, cwd) = (input.session(), event.cwd.to_string_lossy().into_owned());
    let session = store.session("codebuddy", &name, &cwd)?.id;
    // Taken before the engine loads the state: parallel calls run their hooks at the same time.
    let Some(_lock) = store.lock(session, LOCK_WAIT_MS)? else {
        return Ok(None);
    };
    let mut engine = Engine::open(config, store, "codebuddy", &name, &cwd)?;
    match input.transcript().and_then(|path| transcript::messages(&path, input.call())) {
        Some(messages) => {
            event.intent = event.intent.map(|description| purpose(&description, &messages));
            engine.sync(0, messages);
        }
        None => {
            // Without the context nothing earlier may count as seen.
            engine.sync(0, Vec::new());
            engine.state.provisional = Seen::default();
            engine.state.pending.clear();
        }
    }
    // The CLI's form of the same lines; the preview of a saved output holds fewer.
    let whole = event.plain.as_ref().is_some_and(|plain| !plain.width_cut).then(|| event.text.clone());
    let shaped = engine.shape(event)?.map(|text| [before, text, after].concat()).filter(|text| text.len() < MAX_BYTES);
    // The engine noted an uncut result in the CLI's form, in which a parallel call would not find its lines. It noted
    // nothing for a call the config excludes.
    if let (None, Some(whole)) = (&shaped, whole)
        && engine.state.pending.contains_key(input.call())
    {
        note_shown(&mut engine.state, &whole, Some(input.call()));
    }
    engine.save()?;
    Ok(shaped)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::store::{CallRecord, Filter};

    const PAYLOADS: &str = include_str!("../../tests/fixtures/codebuddy/payloads.json");
    const PARALLEL: &str = include_str!("../../tests/fixtures/codebuddy/parallel.jsonl");
    const SUBAGENT: &str = include_str!("../../tests/fixtures/codebuddy/subagent.jsonl");
    const COMPACTED: &str = include_str!("../../tests/fixtures/codebuddy/compacted.jsonl");

    /// A recorded hook input, with the user's home folder moved to `home`.
    pub(super) fn payload(name: &str, home: &Path) -> Value {
        let text = PAYLOADS.replace("/home/me", home.to_str().unwrap());
        serde_json::from_str::<Value>(&text).unwrap()[name].take()
    }

    /// Distinct lines of varying length, so neither the data nor the repeated-shape rules apply.
    fn log(lines: usize) -> Vec<String> {
        const WORDS: [&str; 13] = [
            "linker", "resolved", "archive", "symbols", "while", "copying", "module", "headers", "into", "staging",
            "before", "signing", "bundle",
        ];
        let line = |i: usize| {
            let words: Vec<&str> = (0..4 + i * 7 % 6).map(|k| WORDS[(i * (k + 3) + k * k) % WORDS.len()]).collect();
            format!("{} step{i}", words.join(" "))
        };
        (1..=lines).map(line).collect()
    }

    fn run(home: &Path, input: &Value) -> Option<Value> {
        let config = Config { score_free: 1.0, ..Config::default() };
        let answer = hook_in(&home.join(".ztk"), config, &input.to_string()).unwrap()?;
        Some(serde_json::from_str::<Value>(&answer).unwrap()["hookSpecificOutput"].take())
    }

    fn shaped(home: &Path, input: &Value) -> Option<String> {
        let answer = run(home, input)?;
        assert_eq!(answer["hookEventName"], input["hook_event_name"]);
        Some(answer["updatedToolOutput"].as_str().unwrap().to_owned())
    }

    /// Newest first.
    fn records(home: &Path) -> Vec<CallRecord> {
        Store::open_in(&home.join(".ztk")).unwrap().calls(&Filter::default(), 100).unwrap()
    }

    fn write_transcript(input: &Value, transcript: &str) {
        let input: Input = serde_json::from_value(input.clone()).unwrap();
        let path = input.transcript().unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, transcript).unwrap();
    }

    #[test]
    fn short_results_stay_as_they_are() {
        let home = tempfile::tempdir().unwrap();
        for name in ["bash_success", "bash_failure", "bash_timeout", "read_whole", "read_range", "grep", "agent"] {
            assert_eq!(run(home.path(), &payload(name, home.path())), None, "{name}");
        }
        assert_eq!(records(home.path()).len(), 7);
        for name in ["bash_rejected", "read_image", "edit_failure", "mcp_wrapper"] {
            assert_eq!(run(home.path(), &payload(name, home.path())), None, "{name}");
        }
        assert_eq!(records(home.path()).len(), 7);
    }

    #[test]
    fn a_long_failure_keeps_its_exit_code_and_errors() {
        let home = tempfile::tempdir().unwrap();
        let mut input = payload("bash_failure", home.path());
        input["tool_response"]["stdout"] = json!(log(500).join("\n") + "\n");
        let text = shaped(home.path(), &input).unwrap();
        assert!(text.starts_with("[exit code 4]\n"), "{text}");
        assert!(text.contains("\nStderr:\nerr-text\n") && text.contains("… ["), "{text}");

        let mut input = payload("bash_timeout", home.path());
        input["tool_response"]["stdout"] = json!(log(500).join("\n"));
        assert!(shaped(home.path(), &input).unwrap().starts_with("[ended by SIGTERM after 1.0s]\n"));
    }

    #[test]
    fn a_saved_output_is_shaped_whole() {
        let home = tempfile::tempdir().unwrap();
        let input = payload("bash_spilled", home.path());
        let preview = input["tool_response"]["stdout"].as_str().unwrap();
        let path = Path::new(preview.lines().nth(1).unwrap().split_once("saved to: ").unwrap().1);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, log(1_000).join("\n") + "\nOUT end\n").unwrap();
        let text = shaped(home.path(), &input).expect("a cut replaces the preview");
        assert!(text.starts_with("[exit code 1]\n") && text.contains("OUT end"), "{text}");
        assert!(!text.contains("persisted-output"));
    }

    #[test]
    fn long_reads_and_searches_are_cut() {
        let home = tempfile::tempdir().unwrap();
        let numbered = |first: usize| {
            let lines = log(400);
            lines.iter().enumerate().map(|(i, line)| format!("{:4}→{line}", first + i)).collect::<Vec<_>>().join("\n")
        };
        for (name, first) in [("read_whole", 1), ("read_range", 58)] {
            let home = tempfile::tempdir().unwrap();
            let mut input = payload(name, home.path());
            input["tool_response"] = json!(numbered(first));
            let text = shaped(home.path(), &input).unwrap();
            assert!(text.starts_with(&format!("{first}:")) && !text.contains('→'), "{text}");
        }
        let mut input = payload("grep", home.path());
        let found = log(400).into_iter().enumerate().map(|(i, line)| format!("/src/a.txt:{}:{line}", i + 1));
        input["tool_response"] = found.collect();
        assert!(shaped(home.path(), &input).unwrap().contains("… ["));
    }

    #[test]
    fn a_parallel_call_collapses_what_its_sibling_showed() {
        for (has_transcript, is_read) in [(true, false), (true, true), (false, false)] {
            let home = tempfile::tempdir().unwrap();
            let [mut first, second] = ["parallel_first", "parallel_second"].map(|name| {
                let mut input = payload(name, home.path());
                input["tool_response"]["stdout"] = json!(log(60).join("\n"));
                input
            });
            if is_read {
                let lines = log(60);
                let page: Vec<_> = lines.iter().enumerate().map(|(i, line)| format!("{:4}→{line}", i + 1)).collect();
                first["tool_name"] = json!("Read");
                first["tool_input"] = payload("read_whole", home.path())["tool_input"].take();
                first["tool_response"] = json!(page.join("\n"));
            }
            if has_transcript {
                write_transcript(&first, PARALLEL);
            }
            assert_eq!(shaped(home.path(), &first), None);
            let text = shaped(home.path(), &second);
            assert_eq!(text.is_some_and(|text| text.contains("↺ :1-")), has_transcript);
        }
    }

    #[test]
    fn a_resumed_session_forgets_results_that_were_not_stored() {
        let home = tempfile::tempdir().unwrap();
        let [first, second] = ["parallel_first", "parallel_second"].map(|name| {
            let mut input = payload(name, home.path());
            input["tool_response"]["stdout"] = json!(log(60).join("\n"));
            input
        });
        write_transcript(&first, PARALLEL);
        assert_eq!(shaped(home.path(), &first), None);

        let mut start = payload("session_start", home.path());
        start["source"] = json!("resume");
        start["session_id"] = first["session_id"].clone();
        assert_eq!(run(home.path(), &start).unwrap()["additionalContext"], json!(RULE));
        assert_eq!(shaped(home.path(), &second), None);
    }

    #[test]
    fn a_subagent_has_its_own_session_and_task() {
        let home = tempfile::tempdir().unwrap();
        let input = payload("subagent", home.path());
        write_transcript(&input, SUBAGENT);
        assert_eq!(run(home.path(), &input), None);
        let record = &records(home.path())[0];
        assert!(record.ctx.task.starts_with("Run this Bash command exactly"), "{}", record.ctx.task);
        let session = &Store::open_in(&home.path().join(".ztk")).unwrap().sessions(10).unwrap()[0];
        let id = |key: &str| input[key].as_str().unwrap();
        assert_eq!(session.host_session, format!("{}/{}", id("session_id"), id("agent_id")));
    }

    #[test]
    fn after_a_compaction_only_the_new_context_counts() {
        let home = tempfile::tempdir().unwrap();
        let input = payload("after_compact", home.path());
        write_transcript(&input, COMPACTED);
        run(home.path(), &input);
        let ctx = &records(home.path())[0].ctx;
        assert!(ctx.task.contains("after-compact"), "{}", ctx.task);
        assert!(ctx.commands.is_empty(), "{:?}", ctx.commands);
        let description = input["tool_input"]["description"].as_str().unwrap();
        assert_eq!(ctx.intent, format!("{}\n{description}", ctx.task));
    }

    #[test]
    fn session_events_give_the_rule_and_reset_the_state() {
        let home = tempfile::tempdir().unwrap();
        let start = run(home.path(), &payload("session_start", home.path())).unwrap();
        assert_eq!((&start["hookEventName"], &start["additionalContext"]), (&json!("SessionStart"), &json!(RULE)));

        for name in ["post_compact", "session_start_compact"] {
            let event = payload(name, home.path());
            let mut call = payload("bash_success", home.path());
            call["session_id"] = event["session_id"].clone();
            run(home.path(), &call);
            let store = Store::open_in(&home.path().join(".ztk")).unwrap();
            let session = store.session("codebuddy", event["session_id"].as_str().unwrap(), "/w").unwrap().id;
            assert_eq!(store.load_state(session).unwrap().calls, 1, "{name}");
            assert_eq!(run(home.path(), &event).is_some(), name == "session_start_compact");
            assert_eq!(store.load_state(session).unwrap().calls, 0, "{name}");
        }
    }

    #[test]
    fn a_result_is_left_alone_while_the_session_is_busy() {
        let home = tempfile::tempdir().unwrap();
        let mut input = payload("bash_success", home.path());
        input["tool_response"]["stdout"] = json!(log(500).join("\n"));
        let store = Store::open_in(&home.path().join(".ztk")).unwrap();
        let session = store.session("codebuddy", input["session_id"].as_str().unwrap(), "/w").unwrap().id;
        let lock = store.lock(session, 0).unwrap().expect("free");
        assert_eq!(shaped(home.path(), &input), None);
        drop(lock);
        assert!(shaped(home.path(), &input).is_some());
    }
}
