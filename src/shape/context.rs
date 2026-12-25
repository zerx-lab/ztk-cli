//! Port of `context.ts`: what the agent is doing at one tool call, read from its messages.

use std::io;

use serde::Serializer as _;
use serde_json::{Map, Value};

use crate::text::{len16, slice16, trim};
use crate::types::{Block, CONTEXT_FIELD_CHARS, CallContext, Content, Message};

/// Earlier bash commands a [`CallContext`] carries.
const CONTEXT_COMMANDS: usize = 3;

/// The argument that says what a call is for.
const INTENT_FIELD: &str = "i";

pub fn build_call_context(messages: &[Message], call_id: &str, source: &str, intent: Option<&str>) -> CallContext {
    let mut task = String::new();
    for message in messages {
        if message.role != "user" || message.synthetic {
            continue;
        }
        let text = match &message.content {
            Content::Text(text) => trim(text).to_owned(),
            Content::Blocks(blocks) => {
                let texts: Vec<&str> = blocks
                    .iter()
                    .map(|block| match block {
                        Block::Text { text } => text.as_str(),
                        _ => "",
                    })
                    .collect();
                trim(&texts.join("\n")).to_owned()
            }
        };
        if !text.is_empty() {
            task = text;
            break;
        }
    }

    // The call's own message is the newest one while it runs; without it every message is earlier.
    let call_index = messages.iter().rposition(|message| {
        message.role == "assistant"
            && blocks(message).iter().any(|block| matches!(block, Block::ToolCall { id, .. } if id == call_id))
    });

    let mut said = String::new();
    let mut commands: Vec<String> = Vec::new();
    let earlier = call_index.map_or(messages.len(), |index| index + 1);
    for (index, message) in messages[..earlier].iter().enumerate().rev() {
        if message.role != "assistant" {
            continue;
        }
        let mut turn_commands: Vec<&str> = Vec::new();
        let mut turn_text = String::new();
        if let Content::Text(text) = &message.content {
            turn_text.push_str(text);
        }
        for block in blocks(message) {
            match block {
                Block::ToolCall { id, .. } if id == call_id => break,
                Block::ToolCall { name, arguments, .. } => {
                    if name == "bash"
                        && let Some(command) = arguments.get("command").and_then(Value::as_str)
                    {
                        turn_commands.push(command);
                    }
                }
                Block::Text { text } => turn_text.push_str(text),
                Block::Other => {}
            }
        }
        if call_index == Some(index) {
            said = trim(&turn_text).to_owned();
        }
        let room = CONTEXT_COMMANDS - commands.len();
        commands.extend(turn_commands.iter().rev().take(room).map(|command| cut(command).to_owned()));
        if commands.len() >= CONTEXT_COMMANDS {
            break;
        }
    }
    commands.reverse();

    let said_chars = len16(&said);
    if said_chars > CONTEXT_FIELD_CHARS {
        said = slice16(&said, said_chars - CONTEXT_FIELD_CHARS, said_chars).to_owned();
    }
    CallContext {
        task: cut(&task).to_owned(),
        said,
        intent: cut(trim(intent.unwrap_or(""))).to_owned(),
        commands,
        source: cut(source).to_owned(),
    }
}

/// The tool's name and its arguments as compact JSON, without the intent argument `i`.
pub fn call_summary(tool: &str, args: &Value) -> String {
    let Value::Object(args) = args else {
        return tool.to_owned();
    };
    if args.keys().all(|key| key == INTENT_FIELD) {
        return tool.to_owned();
    }
    let mut json = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut json, JsNumbers);
    if serializer.collect_map(args.iter().filter(|(key, _)| *key != INTENT_FIELD)).is_err() {
        return tool.to_owned();
    }
    format!("{tool} {}", String::from_utf8_lossy(&json))
}

/// What a call wrote, as shaping notes it for the call's own result.
pub fn call_command(tool: &str, args: &Value) -> Option<String> {
    let field = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_owned);
    let written = match tool {
        "read" => return None,
        "bash" => field("command"),
        "eval" => field("code"),
        "edit" => args.as_object().map(edit_written).filter(|text| !text.is_empty()),
        _ => None,
    };
    Some(written.unwrap_or_else(|| call_summary(tool, args)))
}

/// The texts one message puts in front of the model; tool call arguments are left out.
pub fn message_texts(message: &Message) -> Vec<&str> {
    match &message.content {
        Content::Text(text) => vec![text],
        Content::Blocks(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                Block::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect(),
    }
}

/// An edit's patch, replacement or diffs without the `+` of added lines, so the result's echo of them counts as seen.
fn edit_written(args: &Map<String, Value>) -> String {
    let mut texts: Vec<&str> = Vec::new();
    texts.extend(args.get("input").and_then(Value::as_str));
    texts.extend(args.get("new_string").and_then(Value::as_str));
    if let Some(edits) = args.get("edits").and_then(Value::as_array) {
        texts.extend(edits.iter().filter_map(|edit| edit.get("diff").and_then(Value::as_str)));
    }
    let mut out = String::new();
    for (i, line) in texts.iter().flat_map(|text| text.split('\n')).enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(match line.strip_prefix('+') {
            Some(added) if !added.starts_with("++") => added,
            _ => line,
        });
    }
    out
}

fn blocks(message: &Message) -> &[Block] {
    match &message.content {
        Content::Text(_) => &[],
        Content::Blocks(blocks) => blocks,
    }
}

fn cut(text: &str) -> &str {
    slice16(text, 0, CONTEXT_FIELD_CHARS)
}

/// Writes floats as `JSON.stringify` does: `1.0` is `1`.
struct JsNumbers;

impl serde_json::ser::Formatter for JsNumbers {
    fn write_f64<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        let size = value.abs();
        if size == 0.0 {
            writer.write_all(b"0")
        } else if (1e-6..1e21).contains(&size) {
            write!(writer, "{value}")
        } else {
            // Rust writes `1e21`, JavaScript `1e+21`; negative exponents agree.
            let text = format!("{value:e}");
            match text.split_once('e') {
                Some((digits, exponent)) if !exponent.starts_with('-') => write!(writer, "{digits}e+{exponent}"),
                _ => writer.write_all(text.as_bytes()),
            }
        }
    }
}
