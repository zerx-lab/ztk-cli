//! The model's context at one tool call, read from the CLI's transcript: one JSON record per line, each naming the one
//! before it. Results are stored as the model got them, so our own cuts are in there too.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use super::result::{arguments, comparable, tool_name};
use crate::types::{Block, Content, Message};

const FIRST_TAIL: u64 = 1024 * 1024;
const MAX_TAIL: u64 = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    #[serde(default)]
    id: String,
    /// Missing on the first record of a session and on the summary that starts a compacted context.
    parent_id: Option<String>,
    /// What a summary replaces.
    logical_parent_id: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    role: Option<String>,
    #[serde(default)]
    content: Value,
    call_id: Option<String>,
    name: Option<String>,
    /// JSON in a string.
    arguments: Option<String>,
    #[serde(default)]
    output: Value,
}

/// The messages up to and including the call, oldest first. `None` when the transcript does not hold the whole chain
/// from the call back to the start of the context within its last [`MAX_TAIL`] bytes.
pub(super) fn messages(path: &Path, call_id: &str) -> Option<Vec<Message>> {
    if call_id.is_empty() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut size = FIRST_TAIL;
    loop {
        let start = len.saturating_sub(size);
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(start)).ok()?;
        file.by_ref().take(len - start).read_to_end(&mut bytes).ok()?;
        let whole_lines = match start {
            0 => 0,
            _ => bytes.iter().position(|&byte| byte == b'\n').map_or(bytes.len(), |at| at + 1),
        };
        let tail = String::from_utf8_lossy(&bytes[whole_lines..]);
        if let Some(messages) = walk(&tail, call_id) {
            return Some(messages);
        }
        if start == 0 || size >= MAX_TAIL {
            return None;
        }
        size = (size * 4).min(MAX_TAIL);
    }
}

/// Follows the parent links from the call. A parent is always written before its child, so one pass backwards is
/// enough, and only lines that contain the wanted id are parsed.
fn walk(transcript: &str, call_id: &str) -> Option<Vec<Message>> {
    let mut messages: Vec<Message> = Vec::new();
    let mut parent: Option<String> = None;
    for line in transcript.rsplit('\n') {
        if !line.contains(parent.as_deref().unwrap_or(call_id)) {
            continue;
        }
        let Ok(mut record) = serde_json::from_str::<Record>(line) else {
            continue;
        };
        let wanted = match &parent {
            Some(id) => record.id == *id,
            None => record.kind == "function_call" && record.call_id.as_deref() == Some(call_id),
        };
        if !wanted {
            continue;
        }
        parent = record.parent_id.take();
        if let Some(message) = message(record) {
            push_earlier(&mut messages, message);
        }
        if parent.is_none() {
            messages.reverse();
            return Some(messages);
        }
    }
    None
}

/// Adds the message before the last one. The CLI writes the texts and calls of one reply as separate records; they
/// become one message again.
fn push_earlier(messages: &mut Vec<Message>, mut earlier: Message) {
    if let Some(later) = messages.last_mut()
        && later.role == "assistant"
        && earlier.role == "assistant"
        && let (Content::Blocks(blocks), Content::Blocks(first)) = (&mut later.content, &mut earlier.content)
    {
        first.append(blocks);
        std::mem::swap(blocks, first);
        return;
    }
    messages.push(earlier);
}

fn message(record: Record) -> Option<Message> {
    let (role, content, tool_call_id) = match record.kind.as_str() {
        "message" if record.role.as_deref() == Some("user") => {
            let texts = texts(&record.content).into_iter().map(|text| INJECTED.replace_all(text, "").into_owned());
            ("user", texts.map(|text| Block::Text { text }).collect(), None)
        }
        "message" if record.role.as_deref() == Some("assistant") => {
            let texts = texts(&record.content).into_iter().map(str::to_owned);
            ("assistant", texts.map(|text| Block::Text { text }).collect(), None)
        }
        "function_call" => {
            let host_tool = record.name.unwrap_or_default();
            let input: Value = record.arguments.and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
            let call = Block::ToolCall {
                id: record.call_id.unwrap_or_default(),
                name: tool_name(&host_tool).unwrap_or(&host_tool).to_owned(),
                arguments: arguments(&host_tool, &input),
            };
            ("assistant", vec![call], None)
        }
        "function_call_result" => {
            let host_tool = record.name.unwrap_or_default();
            let texts = texts(&record.output).into_iter().map(|text| comparable(&host_tool, text));
            ("toolResult", texts.map(|text| Block::Text { text }).collect(), record.call_id)
        }
        // Reasoning, and anything newer.
        _ => return None,
    };
    Some(Message {
        role: role.to_owned(),
        content: Content::Blocks(content),
        tool_call_id,
        // The summary of a compacted context is not what the user asked for.
        synthetic: record.logical_parent_id.is_some(),
    })
}

/// What the CLI and its hooks put into user messages.
static INJECTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)<system-reminder\b[^>]*>.*?</system-reminder>").expect("a fixed pattern compiles")
});

/// The texts of a string, a `{type, text}` block or a list of blocks.
fn texts(content: &Value) -> Vec<&str> {
    match content {
        Value::String(text) => vec![text],
        Value::Array(blocks) => blocks.iter().filter_map(|block| block.get("text")?.as_str()).collect(),
        Value::Object(block) => block.get("text").and_then(Value::as_str).into_iter().collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::shape::context::message_texts;

    const PARALLEL: &str = include_str!("../../../tests/fixtures/codebuddy/parallel.jsonl");
    const COMPACTED: &str = include_str!("../../../tests/fixtures/codebuddy/compacted.jsonl");

    fn calls(message: &Message) -> Vec<&str> {
        let Content::Blocks(blocks) = &message.content else {
            return Vec::new();
        };
        blocks
            .iter()
            .filter_map(|block| match block {
                Block::ToolCall { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect()
    }

    fn call_ids(transcript: &str) -> Vec<String> {
        transcript
            .lines()
            .map(|line| serde_json::from_str::<Record>(line).unwrap())
            .filter(|record| record.kind == "function_call")
            .map(|record| record.call_id.unwrap())
            .collect()
    }

    #[test]
    fn parallel_calls_form_one_message_up_to_the_call() {
        let ids = call_ids(PARALLEL);
        let first = walk(PARALLEL, &ids[0]).unwrap();
        let second = walk(PARALLEL, &ids[1]).unwrap();
        let roles = |messages: &[Message]| messages.iter().map(|m| m.role.clone()).collect::<Vec<_>>();
        assert_eq!(roles(&first), ["user", "assistant"]);
        assert_eq!(roles(&second), ["user", "assistant"]);
        assert_eq!(calls(&first[1]), [&ids[0]]);
        assert_eq!(calls(&second[1]), [&ids[0], &ids[1]]);
    }

    #[test]
    fn a_compacted_context_starts_with_its_summary() {
        let ids = call_ids(COMPACTED);
        let messages = walk(COMPACTED, ids.last().unwrap()).unwrap();
        assert!(messages[0].synthetic && message_texts(&messages[0])[0].starts_with("<cb_summary>"));
        assert!(!messages[1].synthetic && message_texts(&messages[1])[0].contains("after-compact"));
        assert_eq!(messages.len(), 3);
        assert_eq!(walk(COMPACTED, &ids[0]).unwrap().len(), 2);
    }

    #[test]
    fn a_broken_chain_gives_no_context() {
        let ids = call_ids(PARALLEL);
        let without_start = PARALLEL.split_once('\n').unwrap().1;
        assert_eq!(walk(without_start, &ids[1]), None);
        assert_eq!(walk(PARALLEL, "call_unknown"), None);
        // The CLI may be writing the next record.
        assert!(walk(&format!("{PARALLEL}{{\"id\":\"{}", ids[1]), &ids[1]).is_some());
    }

    #[test]
    fn reads_no_further_back_than_needed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let ids = call_ids(PARALLEL);
        let noise = format!("{{\"type\":\"file-history-snapshot\",\"pad\":\"{}\"}}\n", "é".repeat(700_000));

        fs::write(&path, format!("{noise}{PARALLEL}")).unwrap();
        assert_eq!(messages(&path, &ids[1]).unwrap().len(), 2);
        // The first tail starts inside the noise and misses the first record.
        let (first, rest) = PARALLEL.split_once('\n').unwrap();
        fs::write(&path, format!("{first}\n{noise}{rest}")).unwrap();
        assert_eq!(messages(&path, &ids[1]).unwrap().len(), 2);
        assert_eq!(messages(&dir.path().join("none.jsonl"), &ids[1]), None);
    }

    #[test]
    fn injected_reminders_are_not_the_task() {
        let record = r#"{"id":"u","type":"message","role":"user","content":[{"type":"input_text","text":"<system-reminder data-role=\"hook\">Rule\nmore</system-reminder>"},{"type":"input_text","text":"Fix it"}]}
{"id":"c","parentId":"u","type":"function_call","callId":"call_1","name":"Bash","arguments":"{\"command\":\"make\"}"}"#;
        assert_eq!(message_texts(&walk(record, "call_1").unwrap()[0]), ["", "Fix it"]);
    }
}
