//! The forms of inputs and transcripts are those recorded from Claude Code 2.1.358.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use super::*;
use crate::hosts::hook::{Cut, Input};
use crate::shape::one_run::LineRun;
use crate::types::{Block, Content};

const SESSION: &str = "5f0c";

/// Distinct lines of varying length, so neither the data nor the repeated-shape rules apply.
fn log(lines: usize) -> String {
    const WORDS: [&str; 13] = [
        "linker", "resolved", "archive", "symbols", "while", "copying", "module", "headers", "into", "staging",
        "before", "signing", "bundle",
    ];
    let line = |i: usize| {
        let words: Vec<&str> = (0..4 + i * 7 % 6).map(|k| WORDS[(i * (k + 3) + k * k) % WORDS.len()]).collect();
        format!("{} step{i}", words.join(" "))
    };
    (1..=lines).map(line).collect::<Vec<_>>().join("\n")
}

fn input(home: &Path, tool: &str, arguments: Value, response: Value) -> Value {
    json!({
        "session_id": SESSION,
        "transcript_path": home.join(format!("{SESSION}.jsonl")),
        "cwd": home,
        "hook_event_name": "PostToolUse",
        "tool_name": tool,
        "tool_input": arguments,
        "tool_response": response,
        "tool_use_id": "toolu_2",
    })
}

fn bash(home: &Path, stdout: &str) -> Value {
    let response = json!({
        "stdout": stdout, "stderr": "", "interrupted": false, "isImage": false, "noOutputExpected": false,
    });
    input(home, "Bash", json!({ "command": "./build.sh", "description": "Build" }), response)
}

fn run(home: &Path, input: &Value) -> Option<Value> {
    let config = Config { score_free: 1.0, ..Config::default() };
    let answer = hook::answer(&CLI, &home.join(".ztk"), config, &input.to_string()).unwrap()?;
    Some(serde_json::from_str::<Value>(&answer).unwrap()["hookSpecificOutput"].take())
}

#[test]
fn a_cut_command_keeps_the_form_of_its_result() {
    let home = tempfile::tempdir().unwrap();
    let input = bash(home.path(), &log(500));
    let mut output = run(home.path(), &input).unwrap()["updatedToolOutput"].take();
    let stdout = output["stdout"].take();
    let stdout = stdout.as_str().unwrap();
    assert!(stdout.starts_with("[exit code 0]\n") && stdout.contains("… ["), "{stdout}");
    let mut rest = input["tool_response"].clone();
    rest["stdout"].take();
    assert_eq!(output, rest);
}

#[test]
fn a_saved_output_is_shaped_whole_and_loses_its_preview() {
    let home = tempfile::tempdir().unwrap();
    let saved = home.path().join(SESSION).join("tool-results/toolu_2.txt");
    fs::create_dir_all(saved.parent().unwrap()).unwrap();
    fs::write(&saved, log(3_000) + "\nthe very end\n").unwrap();
    let mut input = bash(home.path(), &log(400));
    input["tool_response"]["persistedOutputPath"] = json!(saved);
    input["tool_response"]["persistedOutputSize"] = json!(100_000);

    let output = &run(home.path(), &input).unwrap()["updatedToolOutput"];
    assert!(output["stdout"].as_str().unwrap().contains("\nthe very end"), "{output}");
    assert!(output.get("persistedOutputPath").is_none() && output.get("persistedOutputSize").is_none());

    // A path outside the session's own folder is not read.
    let foreign = home.path().join("tool-results.txt");
    fs::write(&foreign, log(3_000)).unwrap();
    input["tool_response"]["persistedOutputPath"] = json!(foreign);
    assert_eq!(run(home.path(), &input), None);
}

#[test]
fn a_cut_mcp_result_keeps_its_form() {
    let home = tempfile::tempdir().unwrap();
    let blocks = json!([{ "type": "text", "text": log(500) }]);
    let output = run(home.path(), &input(home.path(), "mcp__a__b", json!({}), blocks)).unwrap();
    assert!(output["updatedToolOutput"][0]["text"].as_str().unwrap().contains("… ["), "{output}");
    let output = run(home.path(), &input(home.path(), "mcp__a__c", json!({}), json!(log(500)))).unwrap();
    assert!(output["updatedToolOutput"].is_string(), "{output}");
}

#[test]
fn results_without_a_complete_text_are_left_alone() {
    let home = tempfile::tempdir().unwrap();
    for (key, value) in [("isImage", json!(true)), ("backgroundTaskId", json!("b1")), ("interrupted", json!(true))] {
        let mut input = bash(home.path(), &log(500));
        input["tool_response"][key] = value;
        assert_eq!(run(home.path(), &input), None, "{key}");
    }
    let text = json!([{ "type": "text", "text": log(500) }]);
    let started = json!({ "status": "async_launched", "content": text });
    let mixed = json!([{ "type": "text", "text": log(500) }, { "type": "image", "source": {} }]);
    let unchanged = json!({ "type": "file_unchanged", "file": { "filePath": "/a" } });
    for (tool, response) in [("Agent", started), ("mcp__a__b", mixed), ("Read", unchanged)] {
        assert_eq!(run(home.path(), &input(home.path(), tool, json!({ "file_path": "/a" }), response)), None, "{tool}");
    }
}

#[test]
fn a_run_of_a_read_keeps_the_numbers_of_its_lines() {
    let content = (41..=60).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
    let file = json!({
        "filePath": "/a", "content": content, "numLines": 20, "startLine": 41, "totalLines": 90,
        "truncatedByTokenCap": true,
    });
    let read = input(Path::new("/w"), "Read", json!({ "file_path": "/a" }), json!({ "type": "text", "file": file }));
    let read: Input = serde_json::from_value(read).unwrap();
    let run = LineRun { first: 45, last: 47, others: vec![(41, 42), (58, 60)] };
    let answer = result::answer(&read, Cut::Run(run)).unwrap();
    let file = json!({
        "filePath": "/a", "content": "line 45\nline 46\nline 47", "numLines": 3, "startLine": 45, "totalLines": 90,
    });
    assert_eq!(answer["updatedToolOutput"], json!({ "type": "text", "file": file }));
    let note = answer["additionalContext"].as_str().unwrap();
    assert!(note.contains("lines 45-47 of 90 of /a") && note.contains("Lines 41-42, 58-60 may"), "{note}");
    assert!(!note.contains("line 4"), "a note holds no text of the file: {note}");
}

/// Writes the transcript and gives each message of the context as `role: texts and call ids`.
fn context(records: &[Value]) -> Option<Vec<String>> {
    let home = tempfile::tempdir().unwrap();
    let lines: Vec<String> = records.iter().map(Value::to_string).collect();
    // The CLI is writing the last line.
    fs::write(home.path().join(format!("{SESSION}.jsonl")), lines.join("\n") + "\n{\"uuid\":\"z").unwrap();
    let input: Input = serde_json::from_value(bash(home.path(), "")).unwrap();
    let show = |block: Block| match block {
        Block::Text { text } => text,
        Block::ToolCall { id, .. } => id,
        _ => String::new(),
    };
    let messages = transcript::messages(&input)?.into_iter().map(|message| {
        let parts = match message.content {
            Content::Blocks(blocks) => blocks.into_iter().map(show).collect(),
            Content::Text(text) => vec![text],
        };
        format!("{}: {}", message.role, parts.join(" "))
    });
    Some(messages.collect())
}

fn asked(uuid: &str, parent: Option<&str>, text: &str) -> Value {
    json!({ "type": "user", "uuid": uuid, "parentUuid": parent, "message": { "role": "user", "content": text } })
}

fn called(uuid: &str, parent: &str, reply: &str, call: &str) -> Value {
    let content = json!([{ "type": "tool_use", "id": call, "name": "Bash", "input": { "command": "ls" } }]);
    let message = json!({ "role": "assistant", "id": reply, "content": content });
    json!({ "type": "assistant", "uuid": uuid, "parentUuid": parent, "message": message })
}

fn returned(uuid: &str, parent: &str, call: &str, text: &str) -> Value {
    let content = json!([{ "type": "tool_result", "tool_use_id": call, "content": text }]);
    let message = json!({ "role": "user", "content": content });
    json!({ "type": "user", "uuid": uuid, "parentUuid": parent, "sourceToolAssistantUUID": parent, "message": message })
}

#[test]
fn a_call_the_transcript_still_lacks_is_added() {
    let mut records = vec![asked("a", None, "find it<system-reminder>be brief</system-reminder>")];
    assert_eq!(context(&records).unwrap(), ["user: find it", "assistant: toolu_2"]);
    records.push(called("b", "a", "m1", "toolu_2"));
    assert_eq!(context(&records).unwrap(), ["user: find it", "assistant: toolu_2"]);
}

#[test]
fn results_of_parallel_calls_count_though_no_link_leads_to_them() {
    let records = [
        asked("a", None, "find it"),
        called("b", "a", "m1", "toolu_0"),
        called("c", "b", "m1", "toolu_1"),
        returned("d", "b", "toolu_0", "zero"),
        returned("e", "c", "toolu_1", "one"),
    ];
    let expected = ["user: find it", "assistant: toolu_0 toolu_1", "toolResult: zero", "toolResult: one"];
    assert_eq!(context(&records).unwrap(), [&expected[..], &["assistant: toolu_2"]].concat());
}

#[test]
fn only_the_current_branch_and_what_follows_a_compaction_count() {
    let records = [
        asked("a", None, "before"),
        json!({ "type": "system", "uuid": "b", "parentUuid": null, "logicalParentUuid": "a" }),
        asked("c", Some("b"), "abandoned"),
        asked("d", Some("b"), "after"),
    ];
    assert_eq!(context(&records).unwrap(), ["user: after", "assistant: toolu_2"]);
    // A context whose start is missing would pass for a shorter one.
    assert!(context(&records[2..]).is_none());
}
