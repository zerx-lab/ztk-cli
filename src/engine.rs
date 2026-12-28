//! One tool call of a recorded session: `shapeToolBlocks` of omp's `spotlight/index.ts` over our store and archive.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashSet;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::Value;

use crate::archive::Archive;
use crate::config::{Config, DenyRules};
use crate::scorer::{Edge17, ScoreFree};
use crate::shape::context::{build_call_context, call_command, call_summary};
use crate::shape::one_run::LineRun;
use crate::shape::selector::split_path_and_sel;
use crate::shape::state::{Seen, SeenContext, ShapeState, age_hidden, line_hash, note_call, note_shown, sync_seen};
use crate::shape::tokens::count_tokens;
use crate::shape::trace::{VIEW_LINES, encode_heat, kept_ranges};
use crate::shape::{asks_again, shape_block, shapes_itself};
use crate::store::{CallRecord, Session, Store, Trace};
use crate::text::len16;
use crate::types::{Message, Plain, ReadWindow, Scorer, ShapeInput, ShapedLines, Sink};

/// A finished tool call as a host adapter hands it over.
#[derive(Clone, Debug, Default)]
pub struct ToolEvent {
    pub call_id: String,
    /// omp's name for the tool (`bash`, `read`, `grep`, `glob`, `edit`, `task`, …).
    pub tool: String,
    /// The arguments under omp's names: `command`, `path`, `pattern`, ….
    pub args: Value,
    pub intent: Option<String>,
    pub cwd: PathBuf,
    pub text: String,
    /// `read`: the window as the host showed it.
    pub read: Option<ReadWindow>,
    pub raw: bool,
    pub exit_code: Option<i64>,
    /// What the host would show the model without us, when `text` is a longer original. `tokens: 0` is counted here.
    pub plain: Option<Plain>,
}

/// A session open in this process.
pub struct Engine {
    pub config: Config,
    pub store: Store,
    pub session: Session,
    pub state: ShapeState,
    /// The model's current context. Empty when the host does not report one.
    pub messages: Vec<Message>,
    /// The state differs from the stored one.
    changed: Cell<bool>,
}

struct Cut {
    text: String,
    run: Option<LineRun>,
}

/// At most one lands.
struct Coins {
    holdout: bool,
    score_free: bool,
}

impl Engine {
    /// Loads the session's stored state. `messages` start with what the store recorded.
    pub fn open(config: Config, store: Store, host: &str, host_session: &str, cwd: &str) -> anyhow::Result<Engine> {
        let session = store.session(host, host_session, cwd)?;
        let state = store.load_state(session.id)?;
        let messages = store.messages(session.id)?;
        Ok(Engine { config, store, session, state, messages, changed: Cell::new(false) })
    }

    /// For a newly opened engine of a host that starts or resumes a session: no call is still running, and a result it
    /// had not stored when it ended never reached the model. Not for a process that lives for one call, whose sibling
    /// calls may be running.
    pub fn resume(&mut self) {
        self.state.pending.clear();
        self.state.provisional = Seen::default();
        self.changed.set(true);
    }

    /// Keeps the first `keep` messages and appends `add`. When that takes a tool result out of the context, the host
    /// compacted or rewound it, and what cuts hid before no longer matters.
    pub fn sync(&mut self, keep: usize, add: Vec<Message>) {
        let dropped = self.messages.split_off(keep.min(self.messages.len()));
        if !self.state.hidden.is_empty() {
            let left: HashSet<&str> = add.iter().filter_map(result_id).collect();
            if dropped.iter().filter_map(result_id).any(|id| !left.contains(id)) {
                self.state.hidden.clear();
                self.state.hidden_order.clear();
                self.changed.set(true);
            }
        }
        self.messages.extend(add);
    }

    /// The text the model gets instead, or `None` to leave the result alone. Records the call unless its tool or
    /// subject is excluded by the config. An error while shaping is recorded and leaves the result alone; only a broken
    /// store is returned as an error.
    pub fn shape(&mut self, event: ToolEvent) -> anyhow::Result<Option<String>> {
        Ok(self.cut(event, false)?.map(|cut| cut.text))
    }

    /// [`Engine::shape`] for a read by a host that numbers the lines it shows by itself. A range the agent asked for
    /// stays whole, and so does a file it reads again after a cut.
    pub fn shape_to_run(&mut self, event: ToolEvent) -> anyhow::Result<Option<LineRun>> {
        Ok(self.cut(event, true)?.and_then(|cut| cut.run))
    }

    fn cut(&mut self, mut event: ToolEvent, one_run: bool) -> anyhow::Result<Option<Cut>> {
        if !self.config.shapes_tool(&event.tool) || self.denied(&event) {
            return Ok(None);
        }
        self.changed.set(true);
        let started = Instant::now();
        let at = now_ms();
        let coins = self.draw_coins();
        let (input, source) = shape_input(&mut event);
        let ctx = build_call_context(&self.messages, &event.call_id, &source, event.intent.as_deref());
        if self.session.task.is_empty() && !ctx.task.is_empty() {
            self.store.set_task(self.session.id, &ctx.task)?;
            self.session.task.clone_from(&ctx.task);
        }
        let plain = event.plain.filter(|plain| plain.text != input.text).map(|mut plain| {
            if plain.tokens == 0 {
                plain.tokens = count_tokens(&plain.text);
            }
            plain
        });

        if self.config.seen && !self.messages.is_empty() {
            sync_seen(&mut self.state, &self.messages);
        }
        let call_id = input.tool_call_id.as_deref();
        let mut cuts = note_call(&mut self.state, &ctx, &input.tool, input.command.as_deref().unwrap_or(""), call_id);
        if !self.config.seen {
            self.state.context = SeenContext::default();
            self.state.provisional = Seen::default();
            self.state.pending.clear();
            cuts.wrote = Seen::default();
        }

        let mut record = CallRecord {
            session: self.session.id,
            call_id: event.call_id,
            tool: event.tool,
            at,
            in_chars: len16(&input.text),
            ..CallRecord::default()
        };
        let plain_text = plain.as_ref().map_or(input.text.as_str(), |plain| plain.text.as_str());

        // As omp decides it: another tool's command is its arguments, which may name an original in passing.
        let command = input.command.as_ref().filter(|_| shapes_itself(&input.tool));
        let target = command.or(input.path.as_ref());
        let page_back = target.is_some_and(|target| Archive::is_page_back_in(&self.store.home, target, &event.cwd));
        let is_wanted_whole = |read: &ReadWindow| one_run && (read.selected || asks_again(&read.shown, &self.state));
        if page_back || input.read.as_ref().is_some_and(is_wanted_whole) {
            note_shown(&mut self.state, plain_text, call_id);
            record.page_back = page_back;
            record.steps = vec!["none".to_owned()];
            record.in_tokens = count_tokens(&input.text);
            record.plain_tokens = plain.as_ref().map_or(record.in_tokens, |plain| plain.tokens);
            record.out_chars = len16(plain_text);
            record.out_tokens = record.plain_tokens;
            record.stats.insert("charsIn".to_owned(), record.in_chars as i64);
            record.stats.insert("charsOut".to_owned(), record.in_chars as i64);
            record.stats.insert(if page_back { "pageBacks" } else { "wholeReads" }.to_owned(), 1);
            record.ctx = ctx;
            record.ms = started.elapsed().as_millis() as u64;
            self.store.add_call(&record)?;
            return Ok(None);
        }

        let archive = Archive::new_in(&self.store.home, self.session.id);
        let edge17 = (!coins.score_free).then(|| Edge17::new(&self.config));
        let scorer: &dyn Scorer = match &edge17 {
            Some(edge17) => edge17,
            None => &ScoreFree,
        };
        let shaped = shape_block(&input, &ctx, scorer, &self.state, &cuts, &archive, coins.holdout, plain.as_ref());
        let mut run = None;
        let outcome = match shaped {
            Ok(mut block) => {
                if one_run {
                    (block, run) = block.into_one_run(&input);
                }
                let hid: Vec<u32> =
                    if block.applied { block.hid.iter().map(|line| line_hash(line)).collect() } else { Vec::new() };
                let outcome = block.settle(&mut self.state, &cuts);
                age_hidden(&mut self.state, hid);
                Some(outcome)
            }
            Err(error) => {
                record.error = Some(format!("{error:#}"));
                None
            }
        };

        let cut = outcome.as_ref().is_some_and(|outcome| !outcome.capped && outcome.text != input.text);
        record.in_tokens = outcome.as_ref().map_or_else(|| count_tokens(&input.text), |outcome| outcome.in_tokens);
        record.plain_tokens = plain.as_ref().map_or(record.in_tokens, |plain| plain.tokens);
        let outcome = outcome.unwrap_or_default();
        if cut {
            record.out_chars = len16(&outcome.text);
            record.out_tokens = outcome.out_tokens;
            record.saved_tokens = record.plain_tokens as i64 - record.out_tokens as i64;
        } else {
            record.out_chars = len16(plain_text);
            record.out_tokens = record.plain_tokens;
        }
        for step in outcome.steps {
            if step != "none" && !record.steps.contains(&step) {
                record.steps.push(step);
            }
        }
        if record.steps.is_empty() {
            record.steps.push("none".to_owned());
        }
        record.stats = outcome.stats;
        record.holdout = coins.holdout && cut;
        record.score_free = coins.score_free;
        if cut && let Some(lines) = outcome.lines {
            // The cut stands without its trace.
            match trace(&archive, &input, lines, outcome.text_url, &outcome.text) {
                Ok(trace) => record.trace = Some(trace),
                Err(error) => record.error = Some(format!("original not saved: {error:#}")),
            }
        }
        if let Some(edge17) = &edge17 {
            let usage = edge17.usage.get();
            record.score_ms = usage.ms;
            record.score_requests = usage.requests;
            record.score_failures = usage.failures;
        }
        record.ctx = ctx;
        record.ms = started.elapsed().as_millis() as u64;
        self.store.add_call(&record)?;
        Ok((cut && !record.holdout).then_some(Cut { text: outcome.text, run }))
    }

    /// Stores the shaping state for the next process, unless no call or context change touched it.
    pub fn save(&self) -> anyhow::Result<()> {
        if self.changed.get() {
            self.store.save_state(self.session.id, &self.state)?;
            self.changed.set(false);
        }
        Ok(())
    }

    /// Whether an argument, the read window or a file heading in a search result names a denied file.
    fn denied(&self, event: &ToolEvent) -> bool {
        let rules = self.config.deny_rules();
        if rules.is_empty() {
            return false;
        }
        let mut subjects: Vec<&str> = event.read.iter().map(|read| read.path.as_str()).collect();
        push_subjects(&event.args, matches!(event.tool.as_str(), "edit" | "write" | "ast_edit"), &mut subjects);
        subjects.iter().any(|subject| {
            let (file, _) = split_path_and_sel(subject);
            rules.covers(subject) || rules.covers(&file) || rules.covers_path(&event.cwd.join(&*file).to_string_lossy())
        }) || (searches(event) && finds_denied(&rules, event))
            || (event.tool == "bash" && prints_denied(&rules, event))
    }

    fn draw_coins(&self) -> Coins {
        let (holdout, score_free) = (self.config.holdout, self.config.score_free);
        if holdout > 0.0 && random() < holdout {
            return Coins { holdout: true, score_free: false };
        }
        Coins { holdout: false, score_free: score_free > 0.0 && random() < score_free }
    }
}

fn result_id(message: &Message) -> Option<&str> {
    message.tool_call_id.as_deref().filter(|_| message.role == "toolResult")
}

fn arg<'a>(event: &'a ToolEvent, key: &str) -> Option<&'a str> {
    event.args.get(key).and_then(Value::as_str)
}

/// Every string of the arguments. Of a tool that changes files (`edits`), text to write or replace is left out, and of
/// a patch only the lines that name its files count.
fn push_subjects<'a>(value: &'a Value, edits: bool, out: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(items) => items.iter().for_each(|item| push_subjects(item, edits, out)),
        Value::Object(fields) => {
            for (key, value) in fields {
                match (key.as_str(), value) {
                    (
                        "content" | "new_string" | "old_string" | "newText" | "oldText" | "new_text" | "old_text",
                        Value::String(_),
                    ) if edits => {}
                    ("input" | "diff" | "patch", Value::String(patch)) if edits => {
                        out.extend(patch.lines().filter_map(patch_file));
                    }
                    _ => push_subjects(value, edits, out),
                }
            }
        }
        _ => {}
    }
}

/// The file a header line of a patch names, in any of the forms omp's edit modes and unified diffs use.
fn patch_file(line: &str) -> Option<&str> {
    let line = line.trim();
    if let Some(row) = line.strip_prefix("@@") {
        // omp may put an invisible character after `@@`.
        return row.trim_start_matches(|c: char| !c.is_ascii()).strip_prefix(":open ");
    }
    if let Some(header) = line.strip_prefix("*** ") {
        return header.split_once(": ").map(|(_, file)| file);
    }
    let tagged = line.strip_prefix("# ").or_else(|| line.strip_prefix('[')).or_else(|| line.strip_prefix('¶'));
    if let Some(file) = tagged {
        return Some(file.rsplit_once('#').map_or(file, |(file, _)| file));
    }
    ["--- ", "+++ ", "diff --git ", "rename from ", "rename to ", "copy from ", "copy to "]
        .iter()
        .find_map(|prefix| line.strip_prefix(prefix))
}

/// Whether the output may put file names before the files' lines. Wider than `command::is_search`, which wants every
/// segment to start with a search: `sudo grep`, `find | xargs grep` and `ls; rg` print the same lines.
fn searches(event: &ToolEvent) -> bool {
    match event.tool.as_str() {
        "grep" | "glob" | "find" | "ast_grep" => true,
        "bash" => arg(event, "command").is_some_and(|command| {
            command
                .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.'))
                .any(|word| matches!(word, "grep" | "egrep" | "fgrep" | "zgrep" | "rg" | "ag" | "ack" | "fd" | "find"))
        }),
        _ => false,
    }
}

/// Longest start of a line looked at for a file name: no path is longer.
const NAME_BYTES: usize = 4_096;

/// The folders a printed name may be relative to: the working directory, one the command changed to, or (pi's grep)
/// the searched one.
fn bases(event: &ToolEvent) -> Vec<PathBuf> {
    static DIRECTORY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?:^|[;&|(\s])cd\s+(?:"([^"]+)"|'([^']+)'|([^\s;&|)]+))"#).unwrap());
    let mut bases = vec![event.cwd.clone()];
    if let Some(path) = arg(event, "path") {
        bases.push(event.cwd.join(path));
    }
    let mut directory = event.cwd.clone();
    for cd in DIRECTORY.captures_iter(arg(event, "command").unwrap_or("")) {
        let Some(to) = cd.iter().skip(1).flatten().next() else { continue };
        directory.push(to.as_str());
        bases.push(directory.clone());
    }
    bases
}

/// Whether a file name as printed is denied. Each name is checked once; a repeated one gives false.
fn name_check(rules: &DenyRules, bases: Vec<PathBuf>) -> impl FnMut(&str) -> bool {
    let mut checked: HashSet<String> = HashSet::new();
    move |name| {
        let name = name.trim().trim_start_matches("./");
        if name.bytes().all(|b| b.is_ascii_digit()) || checked.contains(name) {
            return false;
        }
        checked.insert(name.to_owned());
        rules.covers_path(name) || bases.iter().any(|base| rules.covers_path(&base.join(name).to_string_lossy()))
    }
}

fn uncoloured(text: &str) -> Cow<'_, str> {
    static COLOUR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").unwrap());
    if text.contains('\x1b') { COLOUR.replace_all(text, "") } else { Cow::Borrowed(text) }
}

/// Whether a command's output holds a denied file's part of a git diff, or its lines from `rg --json`.
fn prints_denied(rules: &DenyRules, event: &ToolEvent) -> bool {
    const HEADERS: [&str; 9] = [
        "diff --git ",
        "diff --cc ",
        "diff --combined ",
        "--- ",
        "+++ ",
        "rename from ",
        "rename to ",
        "copy from ",
        "copy to ",
    ];
    const JSON_PATH: &str = r#""path":{"text":"#;
    if !HEADERS.iter().any(|header| event.text.contains(header)) && !event.text.contains(JSON_PATH) {
        return false;
    }
    let mut folders = bases(event);
    // git names files from the top of the repository.
    folders.extend(event.cwd.ancestors().skip(1).map(PathBuf::from));
    let mut denies = name_check(rules, folders);
    let mut check = |name: &str| {
        let name = name.trim().trim_matches('"');
        // `a/` and `b/`, or `i/`, `w/`, `c/`, `o/` with `diff.mnemonicPrefix`.
        let bare = name.split_once('/').filter(|(side, _)| side.len() == 1).map(|(_, name)| name);
        denies(name) || bare.is_some_and(&mut denies)
    };
    uncoloured(&event.text).lines().any(|line| {
        if let Some((_, value)) = line.split_once(JSON_PATH) {
            let name = serde_json::Deserializer::from_str(value).into_iter::<String>().next();
            return name.is_some_and(|name| name.is_ok_and(|name| check(&name)));
        }
        // `git log --graph` draws its lines before the text.
        let line = line.trim_start_matches(['|', '*', '\\', '/', ' ']);
        let Some(names) = HEADERS.iter().find_map(|header| line.strip_prefix(header)) else {
            return false;
        };
        let names = &names[..names.floor_char_boundary(2 * NAME_BYTES)];
        // `diff -u` puts a date after a tab.
        let names = names.split_once('\t').map_or(names, |(name, _)| name);
        check(names)
            || (line.starts_with("diff --git ")
                && names.match_indices(' ').any(|(at, _)| check(&names[..at]) || check(&names[at..])))
    })
}

/// Whether a search result names a denied file before a line of it (`path:3:`, `path-3-`) or as a heading.
fn finds_denied(rules: &DenyRules, event: &ToolEvent) -> bool {
    let text = uncoloured(&event.text);
    let mut check = name_check(rules, bases(event));

    // omp's tree of headings: `# dir/`, `## file#tag`.
    let mut tree: Vec<&str> = Vec::new();
    let mut after_blank = true;
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let line = &line[..line.floor_char_boundary(NAME_BYTES)];
        let starts_group = std::mem::replace(&mut after_blank, line.trim().is_empty());
        let name = line.trim_start_matches('#');
        let depth = line.len() - name.len();
        if depth > 0
            && let Some(name) = name.strip_prefix(' ')
        {
            tree.truncate(depth - 1);
            let parent = tree.concat();
            let untagged = name.rsplit_once('#').map_or(name, |(name, _)| name);
            let unnoted = name.rsplit_once(" (").map_or(name, |(name, _)| name);
            if [name, untagged, unnoted].iter().any(|name| check(&format!("{parent}{name}"))) {
                return true;
            }
            if name.ends_with('/') {
                tree.push(name);
            }
            continue;
        }
        // `rg --heading` and `head a b`. A listing's bare names are no headings: no line of the file follows.
        let numbered = |line: &&str| {
            let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
            rest.len() < line.len() && rest.starts_with([':', '-'])
        };
        let banner = line.strip_prefix("==> ").and_then(|rest| rest.strip_suffix(" <=="));
        if let Some(name) = banner.or((starts_group || lines.peek().is_some_and(numbered)).then_some(line))
            && check(name)
        {
            return true;
        }
        // The second round is for `git grep KEY HEAD`: `HEAD:path:3:`.
        let mut rest = line;
        for _ in 0..2 {
            let end = rest.find([':', '\0']);
            let head = &rest[..end.unwrap_or(rest.len())];
            let word = head.find(char::is_whitespace).unwrap_or(head.len());
            let ends_name = |at: usize| {
                let number = &head[at + 1..];
                let after = number.trim_start_matches(|c: char| c.is_ascii_digit());
                at > 0
                    && !head[..at].ends_with('-')
                    && (at < word || (after.len() < number.len() && after.starts_with('-')))
            };
            if head.match_indices('-').any(|(at, _)| ends_name(at) && check(&head[..at])) {
                return true;
            }
            let Some(end) = end else { break };
            if check(head) {
                return true;
            }
            rest = &rest[end + 1..];
        }
    }
    false
}

/// The fields omp's tools pass to `shapeToolText`, and the call's `source`. Takes the event's text and window.
fn shape_input(event: &mut ToolEvent) -> (ShapeInput, String) {
    let text = std::mem::take(&mut event.text);
    // Shaping indexes both lists together.
    let read = event.read.take().filter(|read| read.lines.len() == read.shown.len());
    let event = &*event;
    let tool = event.tool.as_str();
    let mut input = ShapeInput {
        tool: tool.to_owned(),
        text,
        cwd: Some(event.cwd.to_string_lossy().into_owned()),
        command: call_command(tool, &event.args),
        tool_call_id: (!event.call_id.is_empty()).then(|| event.call_id.clone()),
        ..ShapeInput::default()
    };
    let path = arg(event, "path");
    let source = match tool {
        "read" => {
            let path = path.or(read.as_ref().map(|read| read.path.as_str()));
            let source = format!("read {}", path.unwrap_or(""));
            input.path = path.map(str::to_owned);
            input.raw = event.raw;
            input.read = read;
            source
        }
        "bash" | "eval" => {
            input.exit_code = event.exit_code;
            input.command.clone().unwrap_or_default()
        }
        _ => {
            input.path = path.map(str::to_owned);
            call_summary(tool, &event.args)
        }
    };
    (input, source)
}

/// `originalOf` for one block: a read's window, numbered from its first file line, else the text.
fn trace(
    archive: &Archive,
    input: &ShapeInput,
    lines: ShapedLines,
    text_url: Option<String>,
    shaped: &str,
) -> anyhow::Result<Trace> {
    let read = input.read.as_ref();
    let original = match text_url.filter(|_| read.is_none()) {
        Some(url) => url,
        None => {
            let text = read.map_or(Cow::Borrowed(input.text.as_str()), |read| Cow::Owned(read.lines.join("\n")));
            archive.save(&text, &input.tool)?
        }
    };
    let shaped = archive.save(shaped, &input.tool)?;
    let mut why = lines.why;
    why.truncate(VIEW_LINES);
    Ok(Trace {
        original,
        shaped,
        start: read.map_or(1, |read| read.first_line),
        lines: lines.kept.len(),
        path: read.map(|read| read.path.clone()),
        heat: encode_heat(&lines.scores, VIEW_LINES),
        kept: kept_ranges(&lines.kept),
        why,
        rank: lines.rank,
    })
}

/// Uniform in `[0, 1)`: every `RandomState` hashes with other keys.
fn random() -> f64 {
    (RandomState::new().build_hasher().finish() >> 11) as f64 / (1u64 << 53) as f64
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::*;
    use crate::platform::slashes;
    use crate::store::Filter;
    use crate::types::{Block, Content};

    const WORDS: [&str; 13] = [
        "linker", "resolved", "archive", "symbols", "while", "copying", "module", "headers", "into", "staging",
        "before", "signing", "bundle",
    ];

    /// Distinct lines of varying length, so neither the data nor the repeated-shape rules apply.
    fn log(lines: usize) -> String {
        let line = |i: usize| {
            let words: Vec<&str> = (0..4 + i * 7 % 6).map(|k| WORDS[(i * (k + 3) + k * k) % WORDS.len()]).collect();
            format!("{} step{i}", words.join(" "))
        };
        (1..=lines).map(line).collect::<Vec<_>>().join("\n")
    }

    fn config() -> Config {
        Config { score_free: 1.0, ..Config::default() }
    }

    fn open(home: &Path, config: Config) -> Engine {
        Engine::open(config, Store::open_in(home).unwrap(), "pi", "s1", "/work").unwrap()
    }

    fn event(call_id: &str, tool: &str, args: Value, text: &str) -> ToolEvent {
        ToolEvent {
            call_id: call_id.into(),
            tool: tool.into(),
            args,
            cwd: "/work".into(),
            text: text.into(),
            exit_code: (tool == "bash").then_some(0),
            ..ToolEvent::default()
        }
    }

    fn bash(call_id: &str, command: &str, text: &str) -> ToolEvent {
        event(call_id, "bash", json!({ "command": command }), text)
    }

    fn calls(engine: &Engine) -> Vec<CallRecord> {
        engine.store.calls(&Filter::default(), 100).unwrap()
    }

    /// An assistant message with these calls, none of which has a result yet.
    fn calling(ids: &[&str]) -> Message {
        let call = |id: &&str| Block::ToolCall {
            id: id.to_string(),
            name: "bash".into(),
            arguments: json!({ "command": "./build.sh" }),
        };
        Message {
            role: "assistant".into(),
            content: Content::Blocks(ids.iter().map(call).collect()),
            tool_call_id: None,
            synthetic: false,
        }
    }

    fn result(call_id: &str, text: &str) -> Message {
        Message {
            role: "toolResult".into(),
            content: Content::Blocks(vec![Block::Text { text: text.into() }]),
            tool_call_id: Some(call_id.into()),
            synthetic: false,
        }
    }

    fn cut_long_log(engine: &mut Engine, text: &str) -> (String, String) {
        let shaped = engine.shape(bash("c1", "./build.sh", text)).unwrap().expect("a long log is cut");
        let footer = shaped.lines().last().unwrap();
        let copy = footer.strip_prefix("[cut: ").and_then(|rest| rest.strip_suffix(']')).expect("names its copy");
        let copy = copy.to_owned();
        (shaped, copy)
    }

    #[test]
    fn archived_copy_holds_the_hidden_lines_at_the_marked_numbers() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = open(home.path(), config());
        let text = log(500);
        let (shaped, copy) = cut_long_log(&mut engine, &text);
        let saved = std::fs::read_to_string(&copy).unwrap();
        let saved: Vec<&str> = saved.lines().collect();
        assert_eq!(saved, text.lines().collect::<Vec<_>>());

        let body: Vec<&str> = shaped.lines().collect();
        assert_eq!(body[0], "[exit code 0]");
        let mut next = 1;
        let mut hidden = 0;
        for line in &body[1..body.len() - 1] {
            match line.strip_prefix("… [").and_then(|rest| rest.strip_suffix(']')).and_then(|run| run.split_once('-'))
            {
                Some((first, last)) => {
                    let (first, last): (usize, usize) = (first.parse().unwrap(), last.parse().unwrap());
                    assert_eq!(first, next, "a marker starts after the line shown before it");
                    hidden += last + 1 - first;
                    next = last + 1;
                }
                None => {
                    assert_eq!(*line, saved[next - 1], "line {next}");
                    next += 1;
                }
            }
        }
        assert_eq!(next, saved.len() + 1);
        assert!(hidden > 0);

        let record = &calls(&engine)[0];
        assert!(record.saved_tokens > 0);
        assert_eq!(record.saved_tokens, record.plain_tokens as i64 - record.out_tokens as i64);
        let trace = engine.store.call(record.id).unwrap().unwrap().trace.unwrap();
        assert_eq!((trace.original, trace.lines), (copy, 500));
        assert_eq!(std::fs::read_to_string(trace.shaped).unwrap(), shaped);
    }

    #[test]
    fn reading_the_copy_back_is_left_alone_and_counted() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = open(home.path(), config());
        let text = log(500);
        let (_, copy) = cut_long_log(&mut engine, &text);
        assert_eq!(engine.shape(bash("c2", &format!("cat {copy}"), &text)).unwrap(), None);
        let read = event("c3", "read", json!({ "path": format!("{copy}:1-400") }), &text);
        assert_eq!(engine.shape(read).unwrap(), None);
        let records = calls(&engine);
        assert_eq!(records.iter().map(|record| record.page_back).collect::<Vec<_>>(), [true, true, false]);
        assert!(records[..2].iter().all(|record| record.saved_tokens == 0 && record.in_tokens > 0));
    }

    #[test]
    fn a_read_in_one_run_is_whole_for_a_range_and_when_asked_again() {
        let (home, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let read = |call: &str, selected: bool| {
            let text = log(900);
            let lines: Vec<String> = text.lines().map(str::to_owned).collect();
            let shown: Vec<String> = lines.iter().enumerate().map(|(i, line)| format!("{}:{line}", i + 1)).collect();
            let text = shown.join("\n");
            let read = ReadWindow { path: "/work/build.log".into(), lines, shown, first_line: 1, selected };
            ToolEvent { read: Some(read), ..event(call, "read", json!({ "path": "/work/build.log" }), &text) }
        };
        let whole_reads = |engine: &Engine| calls(engine)[0].stats.get("wholeReads").copied();

        let mut engine = open(home.path(), config());
        assert_eq!(engine.shape_to_run(read("c1", true)).unwrap(), None);
        assert_eq!(whole_reads(&engine), Some(1));

        let mut engine = open(other.path(), config());
        // Another way to hide most of the file.
        assert!(engine.shape(read("c2", false)).unwrap().is_some());
        assert_eq!(whole_reads(&engine), None);
        assert_eq!(engine.shape_to_run(read("c3", false)).unwrap(), None);
        assert_eq!(whole_reads(&engine), Some(1));
    }

    #[test]
    fn denied_subjects_leave_no_record() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = open(home.path(), Config { deny: vec!["*secret*".into()], ..config() });
        let text = log(500);
        assert_eq!(engine.shape(bash("c1", "cat secret.log", &text)).unwrap(), None);
        let read = event("c2", "read", json!({ "path": "conf/secret.txt:1-500" }), &text);
        assert_eq!(engine.shape(read).unwrap(), None);
        assert!(calls(&engine).is_empty());
        assert!(engine.shape(bash("c3", "./build.sh", &text)).unwrap().is_some());
        assert_eq!(calls(&engine).len(), 1);
    }

    fn deny_env() -> Config {
        Config { deny: vec![".env*".into(), "secrets/**".into()], ..config() }
    }

    /// Whether the call is recorded, that is: not denied.
    fn recorded(event: ToolEvent) -> bool {
        let home = tempfile::tempdir().unwrap();
        let mut engine = open(home.path(), deny_env());
        let shaped = engine.shape(event).unwrap();
        let recorded = !calls(&engine).is_empty();
        assert!(recorded || shaped.is_none());
        recorded
    }

    #[test]
    fn a_denied_file_in_any_argument_is_left_alone() {
        let text = log(500);
        for (tool, args) in [
            ("grep", json!({ "pattern": "KEY", "path": ".", "glob": ".env*" })),
            ("mcp__files__read", json!({ "paths": ["a.txt", ".env"] })),
            ("mcp__files__read", json!({ "options": { "file_path": "/app/.env.local" } })),
            ("eval", json!({ "code": "print(open('.env').read())" })),
            ("edit", json!({ "input": "*** Begin Patch\n*** Update File: conf/.env\n@@\n-A=1\n+A=2\n*** End Patch" })),
            ("edit", json!({ "input": "@@:open secrets/a.txt\n@@:find\nx\n@@:rep\ny" })),
            ("edit", json!({ "edits": [{ "diff": "--- a/.env\n+++ b/.env\n@@ -1 +1 @@\n-A=1\n+A=2" }] })),
        ] {
            assert!(!recorded(event("c1", tool, args.clone(), &text)), "{tool} {args}");
        }
        for (tool, args) in [
            ("write", json!({ "path": "README.md", "content": "copy .env" })),
            ("edit", json!({ "path": "a.md", "old_string": "see .env", "new_string": "see secrets/a" })),
            ("edit", json!({ "input": "*** Update File: a.md\n@@\n+cp .env.example .env" })),
            ("mcp__files__read", json!({ "paths": ["a.txt", "environment"] })),
        ] {
            assert!(recorded(event("c1", tool, args.clone(), &text)), "{tool} {args}");
        }
    }

    #[test]
    fn a_search_that_prints_a_denied_file_is_left_alone() {
        let found = |lines: &str| format!("{}\n{lines}\n{}", log(200).replace("step", "a.rs:"), log(200));
        for (command, lines) in [
            ("grep -rn KEY .", "./.env:3:STRIPE_KEY=x"),
            ("grep -r KEY .", "conf/.env.local:STRIPE_KEY=x"),
            ("grep -rn -C2 KEY .", "./.env-4-OTHER=x"),
            ("grep -r -C2 KEY .", "./.env-OTHER=x"),
            ("grep -rn --color=always KEY .", "\x1b[35m\x1b[K./.env\x1b[m\x1b[K\x1b[36m\x1b[K:\x1b[m\x1b[K3:KEY=x"),
            ("git grep -n KEY HEAD", "HEAD:.env:3:STRIPE_KEY=x"),
            ("rg --heading -n KEY", "\n.env\n3:STRIPE_KEY=x"),
            ("ls; find . -type f | xargs grep KEY", "./.env:STRIPE_KEY=x"),
            ("cd secrets && grep -rn KEY .", "./a b.txt:3:STRIPE_KEY=x"),
        ] {
            assert!(!recorded(bash("c1", command, &found(lines))), "{command}: {lines}");
        }
        for (args, lines) in [
            (json!({ "pattern": "KEY" }), "\n# conf/\n## .env#1a2b\n*3:STRIPE_KEY=x"),
            (json!({ "pattern": "KEY" }), "\n# app/secrets/\n## deep/\n### a.txt\n*3|STRIPE_KEY=x"),
            (json!({ "pattern": "KEY", "path": "secrets" }), "a.txt:3: STRIPE_KEY=x"),
        ] {
            assert!(!recorded(event("c1", "grep", args.clone(), &found(lines))), "{args}: {lines}");
        }
        for (command, lines) in [
            ("grep -rn KEY .", "docs/setup.md:3:put it into .env: KEY=x"),
            ("grep -rn -C2 KEY .", "docs/setup.md-4- the file .env-3-x"),
            ("find . -type f", "./.env"),
            ("./build.sh", ".env:3:x"),
        ] {
            assert!(recorded(bash("c1", command, &found(lines))), "{command}: {lines}");
        }
    }

    #[test]
    fn a_diff_of_a_denied_file_is_left_alone() {
        let printed = |lines: &str| format!("{}\n{lines}\n{}", log(200), log(200));
        for lines in [
            "diff --git a/.env b/.env\nindex 1..2 100644",
            "diff --git a/secrets/a b.txt b/secrets/a b.txt\nnew file mode 100644",
            "--- a/conf/.env.local\n+++ /dev/null",
            "--- /dev/null\n+++ b/secrets/a.txt",
            "similarity index 90%\nrename from .env\nrename to env.txt",
            "similarity index 90%\nrename from env.txt\nrename to .env",
            "\x1b[1mdiff --git a/.env b/.env\x1b[m",
            "| | diff --git a/.env b/.env",
        ] {
            assert!(!recorded(bash("c1", "git log -p", &printed(lines))), "{lines}");
        }
        for lines in ["diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n+// see .env", "+++ done with .env"] {
            assert!(recorded(bash("c1", "git log -p", &printed(lines))), "{lines}");
        }
    }

    #[test]
    fn json_of_a_search_in_a_denied_file_is_left_alone() {
        let found = |path: &str| {
            let line =
                format!(r#"{{"type":"match","data":{{"path":{{"text":"{path}"}},"lines":{{"text":"KEY=x\n"}}}}}}"#);
            format!("{}\n{line}\n{}", log(200), log(200))
        };
        for path in ["./.env", r#"secrets/\u0061 \"b\".txt"#] {
            assert!(!recorded(bash("c1", "rg --json KEY", &found(path))), "{path}");
        }
        assert!(recorded(bash("c1", "rg --json KEY", &found("src/env.rs"))));
    }

    #[test]
    fn page_backs_are_resolved_from_the_working_directory() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = open(home.path(), config());
        let text = log(500);
        let (_, copy) = cut_long_log(&mut engine, &text);
        let inside = copy.strip_prefix(&*slashes(home.path().to_str().unwrap())).unwrap().trim_start_matches('/');
        let mut relative = bash("c2", &format!("cat {inside}"), &text);
        relative.cwd = home.path().into();
        assert_eq!(engine.shape(relative.clone()).unwrap(), None);
        let changed = format!("cd {} && sed -n 40,480p {inside}", home.path().display());
        assert_eq!(engine.shape(bash("c3", &changed, &text)).unwrap(), None);
        relative.cwd = "/elsewhere".into();
        relative.text = log(501);
        engine.shape(relative).unwrap();
        let page_backs: Vec<bool> = calls(&engine).iter().map(|record| record.page_back).collect();
        assert_eq!(page_backs, [false, true, true, false]);
    }

    #[test]
    fn saved_state_collapses_shown_lines_until_the_context_is_reset() {
        for reset in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let text = log(60);
            let mut first = open(home.path(), config());
            let running = calling(&["c1", "c2"]);
            first.store.add_message(first.session.id, &running).unwrap();
            first.sync(0, vec![running]);
            assert_eq!(first.shape(bash("c1", "./build.sh", &text)).unwrap(), None);
            first.save().unwrap();
            if reset {
                first.store.reset_context(first.session.id).unwrap();
            }
            drop(first);

            let mut second = open(home.path(), config());
            let shaped = second.shape(bash("c2", "./build.sh", &text)).unwrap();
            if reset {
                assert_eq!(shaped, None);
            } else {
                assert!(shaped.expect("shown lines collapse").contains("↺ :1-"));
            }
        }
    }

    #[test]
    fn a_resumed_session_forgets_results_the_host_never_stored() {
        let home = tempfile::tempdir().unwrap();
        let text = log(60);
        let running = || vec![calling(&["c1", "c2"])];
        let mut first = open(home.path(), config());
        first.sync(0, running());
        first.shape(bash("c1", "cat a.conf", &text)).unwrap();
        first.save().unwrap();
        drop(first);

        let mut resumed = open(home.path(), config());
        resumed.resume();
        resumed.save().unwrap();
        resumed.sync(0, running());
        assert_eq!(resumed.shape(bash("c3", "cat a.conf", &text)).unwrap(), None);
        assert!(!open(home.path(), config()).state.pending.contains_key("c1"));
    }

    #[test]
    fn a_compacted_context_forgets_hidden_lines() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = open(home.path(), config());
        let context = || vec![calling(&["c0"]), result("c0", "ok"), calling(&["c1"])];
        engine.sync(0, context());
        cut_long_log(&mut engine, &log(500));
        let hidden = engine.state.hidden.len();
        assert!(hidden > 0);
        // The same messages sent again, and a changed last one, are no compaction.
        engine.sync(0, context());
        engine.sync(2, vec![calling(&["c1", "c2"])]);
        assert_eq!(engine.state.hidden.len(), hidden);
        engine.save().unwrap();
        engine.sync(0, vec![calling(&["c3"])]);
        assert!(engine.state.hidden.is_empty());
        engine.save().unwrap();
        assert!(open(home.path(), config()).state.hidden.is_empty());
    }

    #[test]
    fn hidden_lines_of_the_oldest_calls_are_dropped_first() {
        let mut state = ShapeState::default();
        for call in 0..30 {
            let lines: Vec<String> = (0..1_000).map(|i| format!("{} hidden by call {call}", i * 7)).collect();
            let hashes: Vec<u32> = lines.iter().map(|line| line_hash(line)).collect();
            state.hidden.extend(lines);
            age_hidden(&mut state, hashes);
            assert!(state.hidden.len() <= 20_000);
        }
        let left = |call: usize| state.hidden.iter().filter(|line| line.ends_with(&format!("by call {call}"))).count();
        assert_eq!((left(0), left(29)), (0, 1_000));
    }

    #[test]
    fn seen_off_never_collapses() {
        for seen in [true, false] {
            let text = log(60);
            let home = tempfile::tempdir().unwrap();
            let mut engine = open(home.path(), Config { seen, ..config() });
            engine.sync(0, vec![calling(&["c1"]), result("c1", &text), calling(&["c2"])]);
            let shaped = engine.shape(bash("c2", "./build.sh", &text)).unwrap();
            assert_eq!(shaped.is_some(), seen);

            // What an edit wrote counts as seen by its own result.
            let home = tempfile::tempdir().unwrap();
            let mut engine = open(home.path(), Config { seen, ..config() });
            let args = json!({ "path": "notes.txt", "new_string": text });
            let shaped = engine.shape(event("e1", "edit", args, &text)).unwrap();
            assert_eq!(shaped.is_some(), seen);
        }
    }
}
