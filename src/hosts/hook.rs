//! What the command hooks of Claude Code and of WorkBuddy CLI, which copies them, have in common. Trae uses parts of it.

use std::borrow::Cow;
use std::env;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;
use serde_json::{Map, Value, json};

pub(super) use super::RULE;
use crate::archive::Archive;
use crate::config::Config;
use crate::engine::{Engine, ToolEvent};
use crate::shape::context::message_texts;
use crate::shape::one_run::LineRun;
use crate::shape::state::{Seen, note_shown};
use crate::store::Store;
use crate::types::{Block, Message};

pub(super) const LOCK_WAIT_MS: u64 = if cfg!(test) { 50 } else { 5_000 };
/// Largest saved output that is shaped in place of its preview.
const FULL_BYTES: u64 = 4 * 1024 * 1024;
/// How much of the user's request, and of a call's description, tells what the call is for.
const PURPOSE_PART_CHARS: usize = 300;
const FIRST_TAIL: u64 = 1024 * 1024;
const MAX_TAIL: u64 = 32 * 1024 * 1024;

/// Where the two CLIs differ.
pub(super) struct Cli {
    /// As the store names it.
    pub name: &'static str,
    /// `None` for a result to leave alone: one of a tool we do not shape, or of a form we do not know.
    pub shapeable: fn(&Input) -> Option<Shapeable>,
    /// The model's context, with the call in it. `None` when the transcript does not hold all of it.
    pub messages: fn(&Input) -> Option<Vec<Message>>,
    /// The fields of the answer that put the cut in place of the result.
    pub answer: fn(&Input, Cut) -> Option<Map<String, Value>>,
    /// The CLI replaces a result of this size by a preview of its own.
    pub max_bytes: usize,
}

/// The fields we use of a hook's input.
#[derive(Deserialize)]
pub(super) struct Input {
    pub session_id: String,
    pub hook_event_name: String,
    pub transcript_path: Option<PathBuf>,
    cwd: Option<PathBuf>,
    /// Set in subagents only.
    pub agent_id: Option<String>,
    /// Of SessionStart: `startup`, `resume`, `clear` or `compact`.
    source: Option<String>,
    /// Of UserPromptSubmit.
    pub prompt: Option<String>,
    #[serde(default)]
    pub tool_name: String,
    #[serde(default)]
    pub tool_input: Value,
    #[serde(default)]
    pub tool_response: Value,
    /// Of PostToolUseFailure.
    pub error: Option<String>,
    tool_use_id: Option<String>,
}

impl Input {
    pub fn call(&self) -> &str {
        self.tool_use_id.as_deref().unwrap_or_default()
    }

    /// SessionStart names no folder, but every hook runs in it.
    pub fn cwd(&self) -> PathBuf {
        self.cwd.clone().or_else(|| env::current_dir().ok()).unwrap_or_default()
    }

    /// A subagent has a context of its own, so it is a session of its own.
    pub fn session(&self) -> String {
        match &self.agent_id {
            Some(agent) => format!("{}/{agent}", self.session_id),
            None => self.session_id.clone(),
        }
    }

    /// The folder in which the CLI keeps the session's subagents and large outputs, beside its transcript.
    pub fn session_folder(&self) -> Option<PathBuf> {
        Some(self.transcript_path.as_ref()?.with_file_name(&self.session_id))
    }

    pub fn argument(&self, key: &str) -> Option<&str> {
        self.tool_input.get(key)?.as_str()
    }

    /// Whether a read asks for a range.
    pub fn selects_lines(&self) -> bool {
        ["offset", "limit"].iter().any(|key| self.tool_input.get(key).is_some_and(Value::is_number))
    }

    /// The whole output behind a preview. Only a file the CLI wrote for this session is read.
    pub fn saved_output(&self, path: &Path) -> Option<String> {
        let is_saved_result = path.starts_with(self.session_folder()?)
            && path.components().any(|part| part.as_os_str() == "tool-results")
            && !path.components().any(|part| part == Component::ParentDir);
        let file = fs::symlink_metadata(path).ok()?;
        if !is_saved_result || !file.is_file() || file.len() > FULL_BYTES {
            return None;
        }
        let text = String::from_utf8_lossy(&fs::read(path).ok()?).into_owned();
        Some(text.trim_end_matches('\n').to_owned())
    }
}

/// A result to shape, and what the model must get around whatever is left of it.
pub(super) struct Shapeable {
    pub event: ToolEvent,
    pub before: String,
    pub after: String,
    /// The CLI numbers the lines of a read by itself, so it can show only one run of them.
    pub one_run: bool,
}

impl Shapeable {
    /// The call of `input`, still without a text.
    pub fn new(input: &Input) -> Option<Shapeable> {
        let tool = tool_name(&input.tool_name)?;
        let event = ToolEvent {
            call_id: input.call().to_owned(),
            tool: tool.to_owned(),
            args: arguments(&input.tool_name, &input.tool_input),
            intent: input.argument("description").filter(|_| matches!(tool, "bash" | "task")).map(str::to_owned),
            cwd: input.cwd(),
            ..ToolEvent::default()
        };
        Some(Shapeable { event, before: String::new(), after: String::new(), one_run: false })
    }
}

/// What the model gets of a result.
pub(super) enum Cut {
    Text(String),
    /// The part of a read to show.
    Run(LineRun),
}

/// omp's name for a tool whose results we shape. The others answer with instructions, tool schemas or state that must
/// stay whole; WorkBuddy's `DeferExecuteTool` repeats the result of the MCP tool it ran, which had its own event.
pub(super) fn tool_name(host_tool: &str) -> Option<&str> {
    Some(match host_tool {
        "Bash" => "bash",
        "Read" => "read",
        "Grep" => "grep",
        "Glob" => "glob",
        "Edit" | "MultiEdit" => "edit",
        "Write" => "write",
        "Agent" | "Task" => "task",
        "WebFetch" => "web_fetch",
        "WebSearch" => "web_search",
        mcp if mcp.starts_with("mcp__") => mcp,
        _ => return None,
    })
}

/// The arguments under omp's names.
pub(super) fn arguments(host_tool: &str, input: &Value) -> Value {
    let Value::Object(input) = input else {
        return Value::Object(Map::new());
    };
    match host_tool {
        "Bash" => json!({ "command": input.get("command") }),
        "Read" => json!({ "path": read_target(input) }),
        "Edit" | "MultiEdit" | "Write" => {
            let renamed = |key: &String| if key == "file_path" { "path".to_owned() } else { key.clone() };
            Value::Object(input.iter().map(|(key, value)| (renamed(key), value.clone())).collect())
        }
        _ => Value::Object(input.clone()),
    }
}

/// `path`, or `path:A-B` for a range.
fn read_target(input: &Map<String, Value>) -> Option<String> {
    let path = input.get("file_path")?.as_str()?;
    let number = |key: &str| input.get(key).and_then(Value::as_u64).filter(|&n| n > 0);
    let first = number("offset").unwrap_or(1);
    Some(match number("limit") {
        Some(limit) => format!("{path}:{first}-{}", first.saturating_add(limit - 1)),
        None if number("offset").is_some() => format!("{path}:{first}-"),
        None => path.to_owned(),
    })
}

/// The transcript's block for a call.
pub(super) fn tool_call(id: String, host_tool: &str, input: &Value) -> Block {
    let name = tool_name(host_tool).unwrap_or(host_tool).to_owned();
    Block::ToolCall { id, name, arguments: arguments(host_tool, input) }
}

/// The text of a list of blocks, `None` when one of them is no text.
pub(super) fn joined_texts(blocks: &[Value]) -> Option<String> {
    let text = |block: &Value| {
        let is_text = block.get("type")?.as_str()? == "text";
        block.get("text")?.as_str().filter(|_| is_text).map(str::to_owned)
    };
    Some(blocks.iter().map(text).collect::<Option<Vec<_>>>()?.join("\n"))
}

/// The texts of a string, a `{type, text}` block or a list of blocks.
pub(super) fn texts(content: &Value) -> Vec<&str> {
    match content {
        Value::String(text) => vec![text],
        Value::Array(blocks) => blocks.iter().filter_map(|block| block.get("text")?.as_str()).collect(),
        Value::Object(block) => block.get("text").and_then(Value::as_str).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Hands `read` the end of a transcript in whole lines, and more of it while `read` misses something, up to
/// [`MAX_TAIL`] bytes.
pub(super) fn read_tail<T>(path: &Path, read: impl Fn(&str) -> Option<T>) -> Option<T> {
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
        let tail: Cow<'_, str> = String::from_utf8_lossy(&bytes[whole_lines..]);
        if let Some(found) = read(&tail) {
            return Some(found);
        }
        if start == 0 || size >= MAX_TAIL {
            return None;
        }
        size = (size * 4).min(MAX_TAIL);
    }
}

/// Handles one hook event: its JSON in, the JSON to print out (`None` prints nothing).
pub(super) fn answer(cli: &Cli, home: &Path, config: Config, input: &str) -> anyhow::Result<Option<String>> {
    let input: Input = serde_json::from_str(input).context("reading the hook's input")?;
    let fields = match input.hook_event_name.as_str() {
        "PostToolUse" | "PostToolUseFailure" => {
            shape(cli, home, config, &input)?.and_then(|cut| (cli.answer)(&input, cut))
        }
        "SessionStart" => {
            // Housekeeping must not fail the hook.
            let _ = Archive::prune_daily(home, config.keep_days);
            match input.source.as_deref() {
                Some("clear" | "compact") => reset(cli, home, &input)?,
                Some("resume") => resume(cli, home, config, &input)?,
                // A new session has a new id, so nothing is stored for it.
                _ => {}
            }
            Some(rule())
        }
        "SubagentStart" => Some(rule()),
        "PostCompact" => {
            reset(cli, home, &input)?;
            None
        }
        _ => None,
    };
    Ok(fields.map(|fields| output(&input.hook_event_name, fields)))
}

/// The JSON that answers `event` with `fields`.
pub(super) fn output(event: &str, mut fields: Map<String, Value>) -> String {
    fields.insert("hookEventName".to_owned(), event.into());
    json!({ "hookSpecificOutput": fields }).to_string()
}

fn rule() -> Map<String, Value> {
    Map::from_iter([("additionalContext".to_owned(), RULE.into())])
}

fn reset(cli: &Cli, home: &Path, input: &Input) -> anyhow::Result<()> {
    let store = Store::open_in(home)?;
    let session = store.session(cli.name, &input.session(), &input.cwd().to_string_lossy())?.id;
    // A call that still holds the lock would save its state over the reset. Past the wait, reset anyway.
    let _lock = store.lock(session, LOCK_WAIT_MS)?;
    store.reset_context(session)
}

/// The CLIs' descriptions name the action ("Run the tests"), not what the agent looks for; the user's last request does.
pub(super) fn purpose(description: &str, messages: &[Message]) -> String {
    let requests = messages.iter().rev().filter(|message| message.role == "user" && !message.synthetic);
    let request = requests.map(|message| message_texts(message).join("\n")).find(|text| !text.trim().is_empty());
    let part = |text: &str| text.trim().chars().take(PURPOSE_PART_CHARS).collect::<String>();
    format!("{}\n{}", part(&request.unwrap_or_default()), part(description)).trim().to_owned()
}

/// The CLI may have been killed before it stored results that we counted as shown.
fn resume(cli: &Cli, home: &Path, config: Config, input: &Input) -> anyhow::Result<()> {
    let store = Store::open_in(home)?;
    let (name, cwd) = (input.session(), input.cwd().to_string_lossy().into_owned());
    let session = store.session(cli.name, &name, &cwd)?.id;
    // As in `reset`.
    let _lock = store.lock(session, LOCK_WAIT_MS)?;
    let mut engine = Engine::open(config, store, cli.name, &name, &cwd)?;
    engine.resume();
    engine.save()
}

/// Lets `act` use the engine of a session whose model has `messages` as its context, for a process that lives for one
/// call. `None` while a parallel call keeps the session busy.
pub(super) fn with_engine<T>(
    home: &Path,
    config: Config,
    (host, session, cwd): (&str, &str, &Path),
    messages: Option<Vec<Message>>,
    act: impl FnOnce(&mut Engine) -> anyhow::Result<T>,
) -> anyhow::Result<Option<T>> {
    let store = Store::open_in(home)?;
    let cwd = cwd.to_string_lossy();
    let id = store.session(host, session, &cwd)?.id;
    // Taken before the engine loads the state: parallel calls run their hooks at the same time.
    let Some(_lock) = store.lock(id, LOCK_WAIT_MS)? else {
        return Ok(None);
    };
    let mut engine = Engine::open(config, store, host, session, &cwd)?;
    match messages {
        Some(messages) => engine.sync(0, messages),
        None => {
            // Without the context nothing earlier may count as seen.
            engine.sync(0, Vec::new());
            engine.state.provisional = Seen::default();
            engine.state.pending.clear();
        }
    }
    let done = act(&mut engine)?;
    engine.save()?;
    Ok(Some(done))
}

fn shape(cli: &Cli, home: &Path, config: Config, input: &Input) -> anyhow::Result<Option<Cut>> {
    let Some(Shapeable { mut event, before, after, one_run }) = (cli.shapeable)(input) else {
        return Ok(None);
    };
    let messages = (cli.messages)(input);
    if let (Some(messages), Some(description)) = (&messages, &mut event.intent) {
        *description = purpose(description, messages);
    }
    let cwd = event.cwd.clone();
    let shaped = with_engine(home, config, (cli.name, &input.session(), &cwd), messages, |engine| {
        if one_run {
            return Ok(engine.shape_to_run(event)?.map(Cut::Run));
        }
        // The CLI's form of the same lines; the preview of a saved output holds fewer.
        let whole = event.plain.as_ref().is_some_and(|plain| !plain.width_cut).then(|| event.text.clone());
        let shaped = engine.shape(event)?.map(|text| [before, text, after].concat());
        let shaped = shaped.filter(|text| text.len() < cli.max_bytes).map(Cut::Text);
        // The engine noted an uncut result in the CLI's form, in which a parallel call would not find its lines. It
        // noted nothing for a call the config excludes.
        if let (None, Some(whole)) = (&shaped, whole)
            && engine.state.pending.contains_key(input.call())
        {
            note_shown(&mut engine.state, &whole, Some(input.call()));
        }
        Ok(shaped)
    })?;
    Ok(shaped.flatten())
}
