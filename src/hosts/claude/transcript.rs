//! The model's context at one tool call, read from the CLI's transcript: one JSON record per line, each naming the one
//! before it. The CLI writes it with a delay, so the last records, the call itself among them, may still be missing.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use crate::hosts::hook::{Input, read_tail, texts, tool_call};
use crate::types::{Block, Content, Message};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    uuid: String,
    /// Missing on the first record of a session and on the one that starts a compacted context.
    parent_uuid: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    message: Option<Body>,
    /// Of a tool result: the record of its call.
    #[serde(rename = "sourceToolAssistantUUID")]
    call: Option<String>,
    #[serde(default)]
    is_meta: bool,
    #[serde(default)]
    is_compact_summary: bool,
}

#[derive(Deserialize)]
struct Body {
    id: Option<String>,
    #[serde(default)]
    content: Value,
}

/// The messages of the context, oldest first, with the call of `input` as the last one if the transcript lacks it.
pub(super) fn messages(input: &Input) -> Option<Vec<Message>> {
    let path = match &input.agent_id {
        Some(agent) => input.session_folder()?.join("subagents").join(format!("agent-{agent}.jsonl")),
        None => input.transcript_path.clone()?,
    };
    let mut messages = read_tail(&path, context)?;
    let is_call = |block: &Block| matches!(block, Block::ToolCall { id, .. } if id == input.call());
    if !messages.iter().any(|message| matches!(&message.content, Content::Blocks(blocks) if blocks.iter().any(is_call)))
    {
        push(&mut messages, assistant(vec![tool_call(input.call().to_owned(), &input.tool_name, &input.tool_input)]));
    }
    Some(messages)
}

/// Follows the parent links from the last record. `None` when they lead out of `transcript`.
fn context(transcript: &str) -> Option<Vec<Message>> {
    // The CLI may be writing the last line, and records without a `uuid` are not part of the conversation.
    let records: Vec<Record> = transcript.lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
    let index: HashMap<&str, usize> = records.iter().enumerate().map(|(i, r)| (r.uuid.as_str(), i)).collect();
    let mut used = vec![false; records.len()];
    let mut next = records.len().checked_sub(1);
    while let Some(at) = next {
        // A link back would never end.
        if std::mem::replace(&mut used[at], true) {
            return None;
        }
        next = match &records[at].parent_uuid {
            Some(parent) => Some(*index.get(parent.as_str())?),
            None => None,
        };
    }

    // Each call of one reply is a record of its own, and the links pass by all but one of their results.
    let reply = |record: &Record| record.message.as_ref().filter(|_| record.kind == "assistant")?.id.clone();
    let replies: HashSet<String> =
        records.iter().zip(&used).filter(|&(_, &used)| used).filter_map(|(record, _)| reply(record)).collect();
    let calls: HashSet<&str> = records
        .iter()
        .zip(&used)
        .filter(|&(record, &used)| used || reply(record).is_some_and(|id| replies.contains(&id)))
        .map(|(record, _)| record.uuid.as_str())
        .collect();

    let mut tools: HashMap<String, String> = HashMap::new();
    let mut messages = Vec::new();
    for record in &records {
        let is_part =
            calls.contains(record.uuid.as_str()) || record.call.as_deref().is_some_and(|call| calls.contains(call));
        if let Some(body) = record.message.as_ref().filter(|_| is_part) {
            let synthetic = record.is_meta || record.is_compact_summary;
            match record.kind.as_str() {
                "assistant" => push(&mut messages, assistant(blocks(&body.content, &mut tools))),
                "user" => add_user(&mut messages, &body.content, synthetic, &tools),
                _ => {}
            }
        }
    }
    Some(messages)
}

/// The CLI writes the texts and calls of one reply as separate records; they become one message again.
fn push(messages: &mut Vec<Message>, message: Message) {
    if let Some(last) = messages.last_mut()
        && last.role == "assistant"
        && message.role == "assistant"
        && let (Content::Blocks(last), Content::Blocks(blocks)) = (&mut last.content, message.content.clone())
    {
        last.extend(blocks);
        return;
    }
    messages.push(message);
}

fn assistant(blocks: Vec<Block>) -> Message {
    Message { role: "assistant".to_owned(), content: Content::Blocks(blocks), tool_call_id: None, synthetic: false }
}

/// The texts and calls of a reply. Notes the tool of each call.
fn blocks(content: &Value, tools: &mut HashMap<String, String>) -> Vec<Block> {
    let field = |block: &Value, key: &str| block.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let block = |block: &Value| match block.get("type")?.as_str()? {
        "text" => Some(Block::Text { text: field(block, "text") }),
        "tool_use" => {
            let (id, name) = (field(block, "id"), field(block, "name"));
            let call = tool_call(id.clone(), &name, block.get("input").unwrap_or(&Value::Null));
            tools.insert(id, name);
            Some(call)
        }
        _ => None,
    };
    content.as_array().into_iter().flatten().filter_map(block).collect()
}

/// A user's record holds a request, or the results of calls.
fn add_user(messages: &mut Vec<Message>, content: &Value, synthetic: bool, tools: &HashMap<String, String>) {
    let message = |role: &str, texts: Vec<String>, tool_call_id: Option<&str>| Message {
        role: role.to_owned(),
        content: Content::Blocks(texts.into_iter().map(|text| Block::Text { text }).collect()),
        tool_call_id: tool_call_id.map(str::to_owned),
        synthetic,
    };
    for result in content.as_array().into_iter().flatten() {
        if let Some(id) = result.get("tool_use_id").and_then(Value::as_str) {
            let is_read = tools.get(id).is_some_and(|tool| tool == "Read");
            let texts = texts(result.get("content").unwrap_or(&Value::Null)).into_iter();
            let texts = texts.map(|text| if is_read { comparable(text) } else { text.to_owned() }).collect();
            messages.push(message("toolResult", texts, Some(id)));
        }
    }
    let requests: Vec<String> =
        texts(content).into_iter().map(|text| INJECTED.replace_all(text, "").into_owned()).collect();
    if !requests.is_empty() {
        messages.push(message("user", requests, None));
    }
}

/// `12⇥content` of the Read tool as `12:content`, the form in which reads are shaped.
fn comparable(text: &str) -> String {
    let line = |line: &str| match line.split_once('\t') {
        Some((number, content)) if number.trim_start().parse::<usize>().is_ok() => {
            format!("{}:{content}", number.trim_start())
        }
        _ => line.to_owned(),
    };
    text.split('\n').map(line).collect::<Vec<_>>().join("\n")
}

/// What the CLI and its hooks put into user messages.
static INJECTED: LazyLock<Regex> = LazyLock::new(|| {
    const TAGS: &str =
        "system-reminder|local-command-caveat|local-command-stdout|local-command-stderr|command-name|command-message";
    Regex::new(&format!(r"(?s)<(?:{TAGS})\b[^>]*>.*?</(?:{TAGS})>")).expect("a fixed pattern compiles")
});
