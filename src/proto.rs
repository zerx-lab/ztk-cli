//! `ztk serve`: one JSON object per line on stdin and stdout, for hosts whose extension lives as long as the session.
//!
//! Requests are answered in order, each with its own `id`. The first one must be `open`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::{Message, ReadWindow};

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
    Open { host: String, session: String, cwd: String },
    /// The model's context changed: keep the first `keep` messages already sent, then append `add`.
    Messages { keep: usize, add: Vec<Message> },
    /// A tool finished. `tool` and `args` use omp's names.
    Result {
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
    },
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
