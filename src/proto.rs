//! `ztk serve`: one JSON object per line on stdin and stdout, for hosts whose extension lives as long as the session.
//!
//! Requests are answered in order, each with its own `id`. The first one must be `open`.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::engine::ToolEvent;
use crate::types::{Message, Plain, ReadWindow};

/// Largest saved original that is shaped in place of the host's own cut.
const FULL_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
pub struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub op: Op,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
// One request is alive at a time.
#[allow(clippy::large_enum_variant)]
pub enum Op {
    /// Starts or resumes a session; a later one switches to another session.
    Open {
        host: String,
        session: String,
        cwd: String,
    },
    /// The model's context changed: keep the first `keep` messages already sent, then append `add`.
    Messages {
        keep: usize,
        add: Vec<Message>,
    },
    Result(ToolResult),
}

/// A tool finished. `tool` and `args` use omp's names.
#[derive(Clone, Debug, Deserialize)]
pub struct ToolResult {
    call: String,
    tool: String,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    intent: Option<String>,
    text: String,
    /// The original behind a `text` the host itself cut.
    #[serde(default)]
    full_path: Option<String>,
    #[serde(default)]
    read: Option<ReadWindow>,
    #[serde(default)]
    raw: bool,
    #[serde(default)]
    exit_code: Option<i64>,
}

impl ToolResult {
    pub fn into_event(self, cwd: PathBuf) -> ToolEvent {
        let ToolResult { call, tool, args, intent, text, full_path, read, raw, exit_code } = self;
        let (text, plain) = match full_path.and_then(|path| longer_original(&cwd.join(path), &text)) {
            // `tokens: 0` leaves the count to the engine.
            Some(full) => (full, Some(Plain { text, tokens: 0, width_cut: false })),
            None => (text, None),
        };
        ToolEvent { call_id: call, tool, args, intent, cwd, text, read, raw, exit_code, plain }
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

#[derive(Clone, Debug, Default, Serialize)]
pub struct Reply {
    pub id: u64,
    /// The replacement text of a `result`; absent to leave the result alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// `open`: what to append to the system prompt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
