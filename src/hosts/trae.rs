//! Trae, the IDE in its Chinese edition: command hooks in `~/.trae-cn/hooks.json`.
//!
//! Its hooks can change the arguments of a call, but not its result. So a terminal command is made to send its output
//! through `ztk pipe trae`, and the results of all other tools stay as they are.

use std::env;
use std::fs::{self, DirBuilder, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::hook::{self, Input, purpose, with_engine};
use super::settings::{Format, Settings, load, quote, save};
use super::{Hook, Host, found};
use crate::archive::Archive;
use crate::config::{self, Config};
use crate::engine::ToolEvent;
use crate::platform::Private;
use crate::store::Store;
use crate::types::{Content, Message};

const NAME: &str = "trae";
const HOOKS: Settings = Settings {
    format: Format::Hooks,
    arguments: " hook trae",
    events: &[("PreToolUse", Some("RunCommand")), ("UserPromptSubmit", None), ("SessionStart", None)],
};
/// Trae moves a command to the background after this time, unless the call sets another.
const TIMEOUT_MS: u64 = 120_000;
/// Longer outputs pass unshaped.
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// A call that the user rejected leaves its file behind.
const KEEP_CALLS: Duration = Duration::from_secs(24 * 60 * 60);
/// The model sees the rewritten commands in its context and starts to write such commands itself.
const PLAIN_COMMANDS: &str = "\nztk itself adds the `{ … } 2>&1 | ztk pipe trae …` around terminal commands. Write \
                              plain commands, without it.";
/// Ends a rewritten command with the status of the command in it, which bash keeps in `PIPESTATUS` and zsh in
/// `pipestatus`.
const STATUS: &str = "; (exit ${PIPESTATUS[0]:-${pipestatus[1]}})";

pub struct Trae;

impl Host for Trae {
    fn name(&self) -> &'static str {
        NAME
    }
    fn found(&self) -> bool {
        // Trae runs commands in PowerShell there, which the rewritten command is not written for.
        !cfg!(windows) && found(&["trae-cn"], &folder())
    }
    fn status(&self) -> anyhow::Result<Hook> {
        let (folder, home) = (folder(), config::home());
        Ok(match HOOKS.status(&folder, &home, &env::current_exe()?)? {
            Hook::Installed if !may_write(&folder, &home)? => Hook::Stale(env::current_exe()?.display().to_string()),
            status => status,
        })
    }
    fn install(&self) -> anyhow::Result<PathBuf> {
        if cfg!(windows) {
            bail!("ztk does not work with Trae on Windows yet");
        }
        let (folder, home) = (folder(), config::home());
        allow_writes(&folder, &home)?;
        HOOKS.install(&folder, &home, &env::current_exe()?)
    }
    fn uninstall(&self) -> anyhow::Result<Option<PathBuf>> {
        let (folder, home) = (folder(), config::home());
        let hooks = HOOKS.uninstall(&folder, &home)?;
        Ok(hooks.or(forbid_writes(&folder, &home)?))
    }
    fn note(&self) -> Option<&'static str> {
        Some(
            "Trae runs hooks only after you turn on Settings > Hooks > Configured Hooks (设置 > Hooks > 已配置的 Hooks).",
        )
    }
}

fn folder() -> PathBuf {
    env::home_dir().unwrap_or_default().join(".trae-cn")
}

/// Holds what sandboxed commands may touch.
fn permissions(folder: &Path) -> PathBuf {
    folder.join("permission/global.json")
}

const WRITABLE: [&str; 3] = ["resourceAuthorization", "filesystem", "readWrite"];

fn may_write(folder: &Path, home: &Path) -> anyhow::Result<bool> {
    let settings = load(&permissions(folder))?;
    let list = settings.as_ref().and_then(|settings| settings.pointer(&format!("/{}", WRITABLE.join("/"))));
    Ok(list.and_then(Value::as_array).is_some_and(|list| list.contains(&json!(home))))
}

/// Trae runs commands in a sandbox, and with them `ztk pipe`, which records calls and saves originals in `home`.
fn allow_writes(folder: &Path, home: &Path) -> anyhow::Result<()> {
    if may_write(folder, home)? {
        return Ok(());
    }
    let path = permissions(folder);
    let mut settings = load(&path)?.unwrap_or_else(|| json!({}));
    let mut at = &mut settings;
    for (depth, key) in WRITABLE.into_iter().enumerate() {
        let section = at.as_object_mut().with_context(|| format!("cannot change {}", path.display()))?;
        at = section.entry(key).or_insert_with(|| if depth == 2 { json!([]) } else { json!({}) });
    }
    at.as_array_mut().with_context(|| format!("`readWrite` is not a list in {}", path.display()))?.push(json!(home));
    save(&path, &settings)
}

/// Returns the changed file.
fn forbid_writes(folder: &Path, home: &Path) -> anyhow::Result<Option<PathBuf>> {
    if !may_write(folder, home)? {
        return Ok(None);
    }
    let path = permissions(folder);
    let mut settings = load(&path)?.unwrap_or_default();
    if let Some(files) = settings.pointer_mut("/resourceAuthorization/filesystem").and_then(Value::as_object_mut)
        && let Some(list) = files.get_mut("readWrite").and_then(Value::as_array_mut)
    {
        list.retain(|entry| *entry != json!(home));
        if list.is_empty() {
            files.remove("readWrite");
        }
    }
    save(&path, &settings)?;
    Ok(Some(path))
}

/// What `ztk pipe` has to know of the call whose output it gets.
#[derive(Serialize, Deserialize)]
struct Call {
    session: String,
    cwd: PathBuf,
    command: String,
    description: String,
    /// When Trae stops waiting for the command.
    timeout_ms: u64,
}

fn call_path(home: &Path, id: &str) -> Option<PathBuf> {
    let is_plain = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || "_-".contains(c));
    is_plain.then(|| home.join(NAME).join(format!("{id}.json")))
}

/// Handles one hook event: its JSON in, the JSON to print out (`None` prints nothing).
pub fn hook(input: &str) -> anyhow::Result<Option<String>> {
    hook_in(&config::home(), &Config::load()?, &env::current_exe()?, input)
}

fn hook_in(home: &Path, config: &Config, binary: &Path, input: &str) -> anyhow::Result<Option<String>> {
    let input: Input = serde_json::from_str(input).context("reading the hook's input")?;
    let fields = match input.hook_event_name.as_str() {
        "SessionStart" => {
            // Housekeeping must not fail the hook.
            let _ = Archive::prune_daily(home, config.keep_days);
            remove_old_calls(&home.join(NAME));
            let rule = [hook::RULE, PLAIN_COMMANDS].concat();
            Some(Map::from_iter([("additionalContext".to_owned(), rule.into())]))
        }
        "UserPromptSubmit" => {
            if let Some(prompt) = input.prompt.clone().filter(|prompt| !prompt.trim().is_empty()) {
                let store = Store::open_in(home)?;
                let session = store.session(NAME, &input.session(), &input.cwd().to_string_lossy())?.id;
                let message = Message {
                    role: "user".to_owned(),
                    content: Content::Text(prompt),
                    tool_call_id: None,
                    synthetic: false,
                };
                store.add_message(session, &message)?;
            }
            None
        }
        "PreToolUse" => rewrite(home, config, binary, &input)?,
        _ => None,
    };
    Ok(fields.map(|fields| hook::output(&input.hook_event_name, fields)))
}

fn remove_old_calls(folder: &Path) {
    for file in fs::read_dir(folder).into_iter().flatten().flatten() {
        let changed = file.metadata().and_then(|file| file.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        if changed.elapsed().is_ok_and(|age| age > KEEP_CALLS) {
            let _ = fs::remove_file(file.path());
        }
    }
}

/// The call with its output sent through `ztk pipe`, `None` to run it as it is.
fn rewrite(home: &Path, config: &Config, binary: &Path, input: &Input) -> anyhow::Result<Option<Map<String, Value>>> {
    let Some(written) = input.argument("command").filter(|_| input.tool_name == "RunCommand" && !cfg!(windows)) else {
        return Ok(None);
    };
    let command = unpiped(written);
    // Trae replaces all arguments by these.
    let with_command = |command: String| {
        let mut arguments = input.tool_input.clone();
        arguments["command"] = command.into();
        Ok(Some(Map::from_iter([("updatedInput".to_owned(), arguments)])))
    };
    let in_background = input.tool_input.get("run_in_background") == Some(&Value::Bool(true));
    if in_background
        || command.trim().is_empty()
        || command.contains(" pipe trae ")
        || detaches(command)
        || !config.shapes_tool("bash")
        || config.denies(command)
    {
        return if command == written { Ok(None) } else { with_command(command.to_owned()) };
    }
    let binary = binary.to_str().context("the path of ztk is not valid UTF-8")?;
    let id = short_id(input.call());
    let path = call_path(home, &id).context("not the id of a call")?;
    let call = Call {
        session: input.session(),
        cwd: input.argument("cwd").map_or_else(|| input.cwd(), PathBuf::from),
        command: command.to_owned(),
        description: input.argument("description").unwrap_or_default().to_owned(),
        timeout_ms: input.tool_input.get("timeout").and_then(Value::as_u64).unwrap_or(TIMEOUT_MS),
    };
    DirBuilder::new().recursive(true).private().create(home.join(NAME))?;
    let mut file = OpenOptions::new().write(true).create(true).truncate(true).private().open(&path)?;
    file.write_all(&serde_json::to_vec(&call)?).with_context(|| format!("cannot write {}", path.display()))?;
    with_command(piped(command, &short_path(binary, env::home_dir().as_deref()), &id))
}

/// Trae's own ids are long, and the model pays for every character of the commands in its context.
fn short_id(call: &str) -> String {
    let mut hasher = DefaultHasher::new();
    call.hash(&mut hasher);
    format!("{:08x}", hasher.finish() as u32)
}

/// The path for a shell, from `~` if it is in the user's folder.
fn short_path(path: &str, user: Option<&Path>) -> String {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "/._-".contains(c);
    let inside = user.and_then(|user| path.strip_prefix(user.to_str()?)?.strip_prefix('/'));
    match inside.filter(|inside| inside.chars().all(is_plain)) {
        Some(inside) => format!("~/{inside}"),
        None => quote(path),
    }
}

/// For bash and zsh. The command stays readable for whoever approves it, and for the rules that do. It runs in a
/// subshell, which loses nothing: Trae starts a new shell for every call.
fn piped(command: &str, binary: &str, id: &str) -> String {
    format!("{{\n{command}\n}} 2>&1 | {binary} pipe trae {id}{STATUS}")
}

/// The command without any `piped` around it.
fn unpiped(mut command: &str) -> &str {
    let inner = |command: &'_ str| -> Option<usize> {
        let body = command.strip_suffix(STATUS)?.strip_prefix("{\n")?;
        let (inner, rest) = body.rsplit_once("\n} 2>&1 | ")?;
        (!rest.contains('\n') && rest.contains(" pipe trae ")).then_some(inner.len())
    };
    while let Some(len) = inner(command.trim()) {
        command = &command.trim()[2..2 + len];
    }
    command
}

/// Whether the command starts something with `&`. That keeps the pipe open after the command itself has ended.
fn detaches(command: &str) -> bool {
    let mut quote = None;
    let mut before = ' ';
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            (None | Some('"'), '\\') => {
                chars.next();
            }
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '&') => match chars.peek() {
                Some('&') => {
                    chars.next();
                }
                // `&>file`, `2>&1`, `<&3` and `|&` redirect.
                Some('>') => {}
                _ if "<>|".contains(before) => {}
                _ => return true,
            },
            _ => {}
        }
        before = c;
    }
    false
}

/// Copies a command's output from `from` to `to`, cut if that helps. Fails only when it cannot write; an error before
/// that goes to `report`, and the output passes as it is.
pub fn pipe(
    call: &str,
    from: impl Read + Send + 'static,
    to: impl Write,
    report: impl Fn(&anyhow::Error),
) -> io::Result<()> {
    let shape = |call: Call, text: &str| shape(&config::home(), Config::load()?, call, text);
    pipe_in(&config::home(), call, from, to, report, shape)
}

fn pipe_in(
    home: &Path,
    id: &str,
    mut from: impl Read + Send + 'static,
    mut to: impl Write,
    report: impl Fn(&anyhow::Error),
    shape: impl FnOnce(Call, &str) -> anyhow::Result<Option<String>>,
) -> io::Result<()> {
    let started = Instant::now();
    let (sender, chunks) = mpsc::channel::<Vec<u8>>();
    thread::spawn(move || {
        let mut chunk = vec![0; 64 * 1024];
        loop {
            match from.read(&mut chunk) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Ok(0) | Err(_) => break,
                Ok(len) => {
                    if sender.send(chunk[..len].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let call = take_call(home, id).map_err(|error| report(&error)).ok();
    // Past the timeout Trae shows what the command has printed so far, so by then it must be out.
    let wait = Duration::from_millis(call.as_ref().map_or(0, |call| call.timeout_ms / 6 * 5));
    let mut output = Vec::new();
    let ended = loop {
        match chunks.recv_timeout(wait.saturating_sub(started.elapsed())) {
            Ok(chunk) => output.extend(chunk),
            Err(RecvTimeoutError::Disconnected) => break true,
            Err(RecvTimeoutError::Timeout) => break false,
        }
        if output.len() > MAX_BYTES {
            break false;
        }
    };
    if ended && let (Some(call), Ok(text)) = (call, std::str::from_utf8(&output)) {
        match shape(call, text) {
            Ok(Some(mut cut)) => {
                if !cut.ends_with('\n') {
                    cut.push('\n');
                }
                output = cut.into_bytes();
            }
            Ok(None) => {}
            Err(error) => report(&error),
        }
    }
    to.write_all(&output)?;
    to.flush()?;
    for chunk in chunks {
        to.write_all(&chunk)?;
        to.flush()?;
    }
    Ok(())
}

fn take_call(home: &Path, id: &str) -> anyhow::Result<Call> {
    let path = call_path(home, id).context("not the id of a call")?;
    let bytes = fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
    let _ = fs::remove_file(&path);
    serde_json::from_slice(&bytes).with_context(|| format!("cannot use {}", path.display()))
}

fn shape(home: &Path, config: Config, call: Call, text: &str) -> anyhow::Result<Option<String>> {
    let Call { session, cwd, command, description, .. } = call;
    // Trae does not tell what its model still has in context, so nothing counts as seen.
    let shaped = with_engine(home, config, (NAME, &session, &cwd), None, |engine| {
        engine.messages = engine.store.messages(engine.session.id)?;
        let intent = purpose(&description, &engine.messages);
        engine.shape(ToolEvent {
            call_id: String::new(),
            tool: "bash".to_owned(),
            args: json!({ "command": command }),
            intent: (!intent.is_empty()).then_some(intent),
            cwd: cwd.clone(),
            text: text.trim_end_matches('\n').to_owned(),
            ..ToolEvent::default()
        })
    })?;
    Ok(shaped.flatten())
}

#[cfg(test)]
mod tests;
