//! Types shared by shaping, storage and hosts. JSON names follow omp's, so its recorded fixtures deserialize directly.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Longest text one [`CallContext`] field carries, in UTF-16 units.
pub const CONTEXT_FIELD_CHARS: usize = 2_000;

/// What the agent is doing at one tool call.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallContext {
    /// The user's first message of the session.
    pub task: String,
    /// The agent's last text before the call.
    pub said: String,
    /// What the call says it is for; empty when the host has no such field.
    pub intent: String,
    /// Up to three earlier bash commands, oldest first.
    pub commands: Vec<String>,
    /// The command, code, `read <path>`, or tool name with JSON arguments that produced the output.
    pub source: String,
}

/// One message of the model's current context, in pi's JSON form.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub role: String,
    #[serde(default)]
    pub content: Content,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub synthetic: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Content {
    Text(String),
    Blocks(Vec<Block>),
}

impl Default for Content {
    fn default() -> Self {
        Content::Blocks(Vec::new())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Block {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "toolCall")]
    ToolCall {
        id: String,
        name: String,
        #[serde(default)]
        arguments: Value,
    },
    /// Images, thinking and anything newer.
    #[serde(other)]
    Other,
}

/// Ranks the lines of one output for the current call; higher is more relevant, comparable within one call only.
pub trait Scorer {
    /// Never asks the service: every step takes its no-score rule.
    fn score_free(&self) -> bool {
        false
    }
    /// How many of the best-scoring lines a cut always shows. omp has no such rule, which is 0.
    fn pins(&self) -> usize {
        0
    }
    /// One score per item, or `None` when the service gave no usable answer in time.
    fn score(&self, items: &[&str], ctx: &CallContext) -> Option<Vec<f64>>;
}

/// Stores text that a cut hides and returns the address the agent reads it back with.
pub trait Sink {
    fn save(&self, text: &str, tool: &str) -> anyhow::Result<String>;
}

/// The file window of a `read`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadWindow {
    /// The path as the agent wrote it.
    pub path: String,
    /// The window's source lines, without prefixes.
    pub lines: Vec<String>,
    /// The same lines as the tool shows them.
    pub shown: Vec<String>,
    /// 1-based file line of `lines[0]`.
    pub first_line: usize,
    /// The agent chose this range.
    pub selected: bool,
}

/// One tool result to shape. `tool` is omp's name for it: `bash`, `read`, `grep`, `edit`, `task`, ….
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShapeInput {
    pub tool: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// `read`: the path with its selectors; any other tool: its `path` argument.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub raw: bool,
    pub archive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<ReadWindow>,
    /// Address of a saved copy that already numbers the text's lines.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

/// The unshaped text the model would get, when it is not the input itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plain {
    pub text: String,
    pub tokens: usize,
    #[serde(default)]
    pub width_cut: bool,
}

/// Why shaping showed or hid a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reason {
    /// Won on its score.
    #[serde(rename = "a")]
    Score,
    /// Structure: head, tail, signatures, headings.
    #[serde(rename = "s")]
    Structure,
    /// Named by the intent or the conversation.
    #[serde(rename = "n")]
    Named,
    /// Neighbour of a chosen line.
    #[serde(rename = "c")]
    Context,
    /// Below the cutoff or past the budget.
    #[serde(rename = "b")]
    Budget,
    /// Seen in an earlier call.
    #[serde(rename = "r")]
    Repeat,
    /// Folded by structure.
    #[serde(rename = "f")]
    Folded,
    #[serde(rename = "-")]
    Unknown,
}

impl Reason {
    pub fn shows(self) -> bool {
        matches!(self, Reason::Score | Reason::Structure | Reason::Named | Reason::Context)
    }

    pub fn code(self) -> char {
        match self {
            Reason::Score => 'a',
            Reason::Structure => 's',
            Reason::Named => 'n',
            Reason::Context => 'c',
            Reason::Budget => 'b',
            Reason::Repeat => 'r',
            Reason::Folded => 'f',
            Reason::Unknown => '-',
        }
    }
}

/// How the last step that cut by rank ranked the lines.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rank {
    pub parts: Vec<String>,
    pub max: f64,
    /// Per part, two base-36 digits per line.
    pub values: Vec<String>,
    pub cutoff: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<RankLast>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RankLast {
    /// 1-based.
    pub line: usize,
    pub chars: f64,
}

/// What one line of a shaped text stands for: a subject line, or the `[first, last]` run a marker hides (1-based).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MapEntry {
    Line(usize),
    Run([usize; 2]),
}

/// What a changed text made of each line of its subject.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShapedLines {
    pub scores: Vec<Option<f64>>,
    pub kept: Vec<bool>,
    pub why: Vec<Reason>,
    pub map: Vec<Option<MapEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<Rank>,
}

pub type Stats = BTreeMap<String, i64>;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShapeOutcome {
    pub text: String,
    /// `outline`, `docs`, `tests`, `dump`, `window`, `seen`, `lines`, `raw-truncated`, `plain-cap`, or only `none`.
    pub steps: Vec<String>,
    pub stats: Stats,
    pub in_tokens: usize,
    pub out_tokens: usize,
    /// The cut saves too little against the plain text: the agent gets the plain text, `text` is the would-be cut.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub capped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<ShapedLines>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_url: Option<String>,
}
