//! Port of `shape/state.ts`: what the agent has seen, what cuts hid, which code spans were folded.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hasher};
use std::io;

use serde::{Deserialize, Serialize};

use super::context::message_texts;
use super::lines::{WITNESS_CHARS, identifiers, norm, pair_key, words};
use crate::text::len16;
use crate::types::{Block, CallContext, Content, Message};

/// Normalised lines, and each line paired with the next one of the same text.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Seen {
    pub lines: HashSet<String>,
    pub pairs: HashSet<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SeenKeys {
    pub lines: Vec<String>,
    pub pairs: Vec<String>,
}

/// Keys of the messages now in the model's context. Rebuilt from messages, never stored.
#[derive(Clone, Debug, Default)]
pub struct SeenContext {
    pub seen: Seen,
    /// Hash of each message in order. A shorter or different prefix invalidates the index.
    pub messages: Vec<u64>,
    pub calls: HashSet<String>,
    pub results: HashSet<String>,
}

/// Per-session shaping state. Everything but `context` survives in the store between hook processes.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ShapeState {
    #[serde(skip)]
    pub context: SeenContext,
    pub provisional: Seen,
    pub pending: BTreeMap<String, SeenKeys>,
    pub names: BTreeSet<String>,
    pub words: BTreeSet<String>,
    pub hidden: BTreeSet<String>,
    /// Hashes of hidden lines, oldest first, for [`age_hidden`]. May name lines that are no longer hidden.
    #[serde(default)]
    pub hidden_order: VecDeque<u32>,
    pub last_collapsed: Option<BTreeSet<String>>,
    /// Folded code spans (1-based, inclusive) per absolute path.
    pub folded: BTreeMap<String, Vec<(usize, usize)>>,
    pub task: String,
    pub said: String,
    pub calls: u64,
}

/// What a call's blocks share.
#[derive(Clone, Debug, Default)]
pub struct CallCuts {
    /// The lines the previous call collapsed.
    pub previous: Option<BTreeSet<String>>,
    /// Applied cuts of this call add to `ShapeState::last_collapsed`; false for tools that change files.
    pub collects: bool,
    /// The call's own text, seen by its own blocks only.
    pub wrote: Seen,
}

fn seen_keys(text: &str) -> SeenKeys {
    let mut out = SeenKeys::default();
    let mut prev: Option<String> = None;
    for line in text.split('\n') {
        let key = norm(line);
        if len16(&key) >= WITNESS_CHARS {
            out.lines.push(key.clone());
        }
        if let Some(prev) = &prev {
            out.pairs.push(pair_key(prev, &key));
        }
        prev = Some(key);
    }
    out
}

fn add_keys(seen: &mut Seen, keys: SeenKeys) {
    seen.lines.extend(keys.lines);
    seen.pairs.extend(keys.pairs);
}

fn copy_keys(seen: &mut Seen, keys: &SeenKeys) {
    seen.lines.extend(keys.lines.iter().cloned());
    seen.pairs.extend(keys.pairs.iter().cloned());
}

fn message_hash(message: &Message) -> u64 {
    struct HashWriter(DefaultHasher);
    impl io::Write for HashWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.write(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut writer = HashWriter(DefaultHasher::new());
    // Cannot fail: the writer never does, and a message holds only strings and JSON values.
    let _ = serde_json::to_writer(&mut writer, message);
    writer.0.finish()
}

/// Extends the seen index on append and rebuilds it when the known prefix was shortened or rewritten.
pub fn sync_seen(state: &mut ShapeState, messages: &[Message]) {
    let ShapeState { context, provisional, pending, .. } = state;
    let known = context.messages.len();
    let extends = known <= messages.len()
        && context.messages.iter().zip(messages).all(|(hash, message)| *hash == message_hash(message));
    if !extends {
        *context = SeenContext::default();
    }
    for message in &messages[context.messages.len()..] {
        context.messages.push(message_hash(message));
        for text in message_texts(message) {
            add_keys(&mut context.seen, seen_keys(text));
        }
        if message.role == "toolResult" {
            context.results.extend(message.tool_call_id.clone());
        } else if message.role == "assistant"
            && let Content::Blocks(blocks) = &message.content
        {
            for block in blocks {
                if let Block::ToolCall { id, .. } = block {
                    context.calls.insert(id.clone());
                }
            }
        }
    }

    provisional.lines.clear();
    provisional.pairs.clear();
    pending.retain(|id, keys| {
        let running = context.calls.contains(id) && !context.results.contains(id);
        if running {
            copy_keys(provisional, keys);
        }
        running
    });
}

fn add_seen(state: &mut ShapeState, keys: SeenKeys, call_id: Option<&str>) {
    let Some(call_id) = call_id.filter(|_| !keys.lines.is_empty() || !keys.pairs.is_empty()) else {
        return add_keys(&mut state.provisional, keys);
    };
    copy_keys(&mut state.provisional, &keys);
    let pending = state.pending.entry(call_id.to_owned()).or_default();
    pending.lines.extend(keys.lines);
    pending.pairs.extend(keys.pairs);
}

fn add_conversation(state: &mut ShapeState, text: &str) {
    state.names.extend(identifiers(text).into_iter().map(str::to_owned));
    state.words.extend(words(text));
}

/// Records what the agent has said up to and including this call. The task and its last words count as seen; intent
/// and commands only feed names and words.
pub fn note_call(
    state: &mut ShapeState,
    ctx: &CallContext,
    tool: &str,
    command: &str,
    call_id: Option<&str>,
) -> CallCuts {
    state.calls += 1;
    if !ctx.task.is_empty() && ctx.task != state.task {
        state.task.clone_from(&ctx.task);
        add_seen(state, seen_keys(&ctx.task), call_id);
        add_conversation(state, &ctx.task);
    }
    if !ctx.said.is_empty() && ctx.said != state.said {
        state.said.clone_from(&ctx.said);
        add_seen(state, seen_keys(&ctx.said), call_id);
        add_conversation(state, &ctx.said);
    }
    if !ctx.intent.is_empty() {
        add_conversation(state, &ctx.intent);
    }
    for command in &ctx.commands {
        add_conversation(state, command);
    }
    let source = if command.is_empty() { ctx.source.as_str() } else { command };
    add_conversation(state, source);
    let mut wrote = Seen::default();
    if tool != "read" {
        add_keys(&mut wrote, seen_keys(&source.replace("\\n", "\n")));
    }

    let previous = state.last_collapsed.take();
    if matches!(tool, "edit" | "write" | "ast_edit") {
        return CallCuts { previous: None, collects: false, wrote };
    }
    state.last_collapsed = Some(BTreeSet::new());
    CallCuts { previous, collects: true, wrote }
}

/// Most hidden lines a session keeps, and how many stay once it has more.
const HIDDEN_MAX: usize = 20_000;
const HIDDEN_KEPT: usize = 15_000;

/// Stored with the state, so it must not differ between processes. Two lines with one hash only age together.
pub fn line_hash(line: &str) -> u32 {
    let mut hasher = DefaultHasher::new();
    hasher.write(line.as_bytes());
    hasher.finish() as u32
}

/// Notes the lines a call has just hidden as the newest, and forgets the oldest of too many. omp keeps them all.
pub fn age_hidden(state: &mut ShapeState, added: impl IntoIterator<Item = u32>) {
    state.hidden_order.extend(added);
    if state.hidden.len() <= HIDDEN_MAX && state.hidden_order.len() <= 2 * HIDDEN_MAX {
        return;
    }
    let hidden: HashSet<u32> = state.hidden.iter().map(|line| line_hash(line)).collect();
    let mut kept = HashSet::new();
    let mut order = VecDeque::new();
    for &hash in state.hidden_order.iter().rev() {
        if order.len() == HIDDEN_KEPT {
            break;
        }
        if hidden.contains(&hash) && kept.insert(hash) {
            order.push_front(hash);
        }
    }
    state.hidden.retain(|line| kept.contains(&line_hash(line)));
    state.hidden_order = order;
}

/// Records a result of the call as the agent is shown it.
pub fn note_shown(state: &mut ShapeState, text: &str, call_id: Option<&str>) {
    let shown = seen_keys(text);
    if !state.hidden.is_empty() {
        for key in &shown.lines {
            state.hidden.remove(key);
        }
    }
    add_seen(state, shown, call_id);
}
