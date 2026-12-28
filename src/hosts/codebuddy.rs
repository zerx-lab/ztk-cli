//! WorkBuddy CLI (CodeBuddy Code): command hooks in `~/.codebuddy/settings.json`.

mod result;
mod transcript;

use std::env;
use std::path::PathBuf;

use serde_json::Map;

use super::hook::{self, Cli, Cut};
use super::settings::{Format, Settings};
use super::{Hook, Host, found};
use crate::config::{self, Config};

const CLI: Cli = Cli {
    name: "codebuddy",
    shapeable: result::shapeable,
    messages: |input| transcript::messages(&transcript::path(input)?, input.call()),
    answer: |_, cut| match cut {
        Cut::Text(text) => Some(Map::from_iter([("updatedToolOutput".to_owned(), text.into())])),
        Cut::Run(..) => None,
    },
    // It stores a result of 50 KiB or more as a short preview, which is all a resumed session gets.
    max_bytes: 50 * 1024,
};

/// The tools `hook::tool_name` knows.
const TOOLS: &str = "Bash|Read|Grep|Glob|Edit|MultiEdit|Write|Agent|Task|WebFetch|WebSearch|mcp__.*";
const SETTINGS: Settings = Settings {
    format: Format::Settings,
    arguments: " hook codebuddy",
    events: &[
        ("PostToolUse", Some(TOOLS)),
        ("PostToolUseFailure", Some(TOOLS)),
        ("SessionStart", None),
        ("PostCompact", None),
    ],
};

pub struct CodeBuddy;

impl Host for CodeBuddy {
    fn name(&self) -> &'static str {
        "codebuddy"
    }
    fn found(&self) -> bool {
        found(&["codebuddy", "cbc"], &folder())
    }
    fn status(&self) -> anyhow::Result<Hook> {
        SETTINGS.status(&folder(), &config::home(), &env::current_exe()?)
    }
    fn install(&self) -> anyhow::Result<PathBuf> {
        SETTINGS.install(&folder(), &config::home(), &env::current_exe()?)
    }
    fn uninstall(&self) -> anyhow::Result<Option<PathBuf>> {
        SETTINGS.uninstall(&folder(), &config::home())
    }
}

/// The CLI's own folder; it ignores a blank `CODEBUDDY_CONFIG_DIR`.
fn folder() -> PathBuf {
    match env::var("CODEBUDDY_CONFIG_DIR") {
        Ok(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
        _ => env::home_dir().unwrap_or_default().join(".codebuddy"),
    }
}

/// Handles one hook event: its JSON in, the JSON to print out (`None` prints nothing).
pub fn hook(input: &str) -> anyhow::Result<Option<String>> {
    hook::answer(&CLI, &config::home(), Config::load()?, input)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use serde_json::{Value, json};

    use super::super::RULE;
    use super::super::hook::Input;
    use super::*;
    use crate::platform::slashes;
    use crate::store::{CallRecord, Filter, Store};

    const PAYLOADS: &str = include_str!("../../tests/fixtures/codebuddy/payloads.json");
    const PARALLEL: &str = include_str!("../../tests/fixtures/codebuddy/parallel.jsonl");
    const SUBAGENT: &str = include_str!("../../tests/fixtures/codebuddy/subagent.jsonl");
    const COMPACTED: &str = include_str!("../../tests/fixtures/codebuddy/compacted.jsonl");

    /// A recorded hook input, with the user's home folder moved to `home`.
    pub(super) fn payload(name: &str, home: &Path) -> Value {
        let text = PAYLOADS.replace("/home/me", &slashes(home.to_str().unwrap()));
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
        let answer = hook::answer(&CLI, &home.join(".ztk"), config, &input.to_string()).unwrap()?;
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
        let path = transcript::path(&input).unwrap();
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
