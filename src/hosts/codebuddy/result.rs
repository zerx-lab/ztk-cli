//! One finished tool call: the CLI's hook input as a [`ToolEvent`].

use std::borrow::Cow;
use std::fs;
use std::path::{Component, Path};

use serde_json::{Map, Value, json};

use super::Input;
use crate::engine::ToolEvent;
use crate::types::{Plain, ReadWindow};

/// Largest saved output that is shaped in place of its preview.
const FULL_BYTES: u64 = 4 * 1024 * 1024;
/// Starts the stand-in for a command output the CLI saved to a file.
const PERSISTED: &str = "<persisted-output>\n";

/// omp's name for a tool whose results we shape. The others answer with instructions, tool schemas or state that must
/// stay whole; `DeferExecuteTool` repeats the result of the MCP tool it ran, which had its own event.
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

/// A result in the form it is shaped in, so that lines the model has seen in one form are found in another: `N→` of the
/// Read tool as `N:`, a search's JSON list as lines, a command's output without its labels.
pub(super) fn comparable(host_tool: &str, text: &str) -> String {
    let line_form: fn(&str) -> Cow<'_, str> = match host_tool {
        "Read" => |line| match numbered(line) {
            Some((number, content)) => Cow::Owned(format!("{number}:{content}")),
            None => Cow::Borrowed(line),
        },
        "Bash" => |line| {
            Cow::Borrowed(line.strip_prefix("Stdout: ").or_else(|| line.strip_prefix("Stderr: ")).unwrap_or(line))
        },
        "Grep" | "Glob" => {
            return serde_json::from_str::<Vec<String>>(text)
                .map_or_else(|_| text.to_owned(), |lines| lines.join("\n"));
        }
        _ => return text.to_owned(),
    };
    text.split('\n').map(line_form).collect::<Vec<_>>().join("\n")
}

/// `  12→content` of the Read tool.
fn numbered(line: &str) -> Option<(usize, &str)> {
    let (number, content) = line.split_once('→')?;
    Some((number.trim_start_matches(' ').parse().ok()?, content))
}

/// A result to shape, and what the model must get around whatever is left of it.
pub(super) struct Shapeable {
    pub event: ToolEvent,
    pub before: String,
    pub after: String,
}

/// `None` for a result to leave alone: one of a tool we do not shape, or of a form we do not know.
pub(super) fn shapeable(input: &Input) -> Option<Shapeable> {
    let tool = tool_name(&input.tool_name)?;
    let args = arguments(&input.tool_name, &input.tool_input);
    let field = |key: &str| input.tool_input.get(key).and_then(Value::as_str).map(str::to_owned);
    let event = ToolEvent {
        call_id: input.call().to_owned(),
        tool: tool.to_owned(),
        args,
        intent: field("description").filter(|_| matches!(tool, "bash" | "task")),
        cwd: input.cwd(),
        ..ToolEvent::default()
    };
    let mut result = Shapeable { event, before: String::new(), after: String::new() };
    let event = &mut result.event;

    if input.hook_event_name == "PostToolUseFailure" {
        // The model needs all of what is wrong with its edit.
        let error = input.error.as_ref().filter(|_| !matches!(tool, "edit" | "write"))?;
        event.text = error.clone();
        event.plain = plain(format!("Error: {error}"));
        return Some(result);
    }
    match (tool, &input.tool_response) {
        ("bash", Value::Object(response)) => command_output(input, response, &mut result)?,
        ("bash", _) => return None,
        ("read", Value::String(text)) => {
            let (first_line, lines) = page(text)?;
            let shown: Vec<String> =
                lines.iter().enumerate().map(|(i, line)| format!("{}:{line}", first_line + i)).collect();
            event.text = shown.join("\n");
            event.plain = plain(text.clone());
            event.read = Some(ReadWindow {
                path: field("file_path")?,
                lines,
                shown,
                first_line,
                selected: ["offset", "limit"].iter().any(|key| input.tool_input.get(key).is_some_and(Value::is_number)),
            });
        }
        ("grep" | "glob", Value::Array(found)) => {
            let lines: Vec<&str> = found.iter().map(Value::as_str).collect::<Option<_>>()?;
            event.text = lines.join("\n");
            event.plain = plain(input.tool_response.to_string());
        }
        ("task", Value::String(text)) => {
            // The id continues the subagent.
            let id = text.rfind("\n[Agent ID: ").filter(|&at| !text[at + 1..].contains('\n')).unwrap_or(text.len());
            event.text = text[..id].trim_end().to_owned();
            event.plain = plain(text.clone());
            result.after = text[id..].to_owned();
        }
        (_, Value::String(text)) => event.text.clone_from(text),
        (mcp, Value::Array(blocks)) if mcp.starts_with("mcp__") => {
            let text = |block: &Value| {
                let is_text = block.get("type")?.as_str()? == "text";
                block.get("text")?.as_str().filter(|_| is_text).map(str::to_owned)
            };
            event.text = blocks.iter().map(text).collect::<Option<Vec<_>>>()?.join("\n");
        }
        _ => return None,
    }
    (!result.event.text.is_empty()).then_some(result)
}

fn plain(text: String) -> Option<Plain> {
    // `tokens: 0` leaves the count to the engine.
    Some(Plain { text, tokens: 0, width_cut: false })
}

/// The window of a text file; `None` for notebooks and the notes the tool gives instead of a content.
fn page(text: &str) -> Option<(usize, Vec<String>)> {
    let mut first = 0;
    let mut lines = Vec::new();
    for (i, line) in text.split('\n').enumerate() {
        let (number, content) = numbered(line)?;
        if i == 0 {
            first = number;
        }
        if number != first + i {
            return None;
        }
        lines.push(content.to_owned());
    }
    Some((first, lines))
}

/// Standard error goes last: a cut keeps the end of a command's output.
fn command_output(input: &Input, response: &Map<String, Value>, result: &mut Shapeable) -> Option<()> {
    let stdout = response.get("stdout")?.as_str()?;
    let stderr = response.get("stderr")?.as_str()?;
    let count = |key: &str| response.get(key).and_then(Value::as_u64).unwrap_or(0);
    let signal = response.get("signal").and_then(Value::as_str);
    let interrupted = response.get("interrupted").and_then(Value::as_bool).unwrap_or(false);
    // The sandbox adds explanations to the text that the hook does not get; a cancelled command has a text of its own.
    let is_set = |key: &str| response.get(key).is_some_and(|value| !matches!(value, Value::Null | Value::Bool(false)));
    if ["sandboxDenied", "denial", "sandboxHint"].into_iter().any(is_set) || (interrupted && signal.is_none()) {
        return None;
    }
    let seconds = count("wallTimeMs") as f64 / 1000.0;
    let event = &mut result.event;
    event.exit_code = response.get("exitCode").and_then(Value::as_i64);

    if count("stdoutBytesTruncated") + count("stderrBytesTruncated") > 0 {
        event.text = saved_output(input, stdout)?;
        // Most of the output is lost in the preview, so a cut may be longer than it.
        event.plain = Some(Plain { text: stdout.to_owned(), tokens: 0, width_cut: true });
    } else {
        event.text = match (stdout.trim_end_matches('\n'), stderr.trim_end_matches('\n')) {
            (stdout, "") => stdout.to_owned(),
            ("", stderr) => format!("Stderr:\n{stderr}"),
            (stdout, stderr) => format!("{stdout}\nStderr:\n{stderr}"),
        };
        let or_empty = |text: &str| if text.is_empty() { "(empty)".to_owned() } else { text.to_owned() };
        event.plain = plain(format!(
            "Stdout: {}\nStderr: {}\nExit Code: {}\nSignal: {}\nWall Time: {seconds:.1}s",
            or_empty(stdout),
            or_empty(stderr),
            event.exit_code.map_or_else(|| "(none)".to_owned(), |code| code.to_string()),
            signal.unwrap_or("(none)"),
        ));
    }
    if let Some(signal) = signal {
        result.before = format!("[ended by {signal} after {seconds:.1}s]\n");
    }
    Some(())
}

/// The whole output behind a preview. Only a file the CLI wrote for this session is read.
fn saved_output(input: &Input, preview: &str) -> Option<String> {
    let head = preview.strip_prefix(PERSISTED)?.lines().next()?;
    let path = Path::new(head.split_once("Full output saved to: ")?.1);
    let session = input.transcript_path.as_ref()?.with_file_name(&input.session_id);
    let is_saved_result = path.starts_with(&session)
        && path.components().any(|part| part.as_os_str() == "tool-results")
        && !path.components().any(|part| part == Component::ParentDir);
    let file = fs::symlink_metadata(path).ok()?;
    if !is_saved_result || !file.is_file() || file.len() > FULL_BYTES {
        return None;
    }
    let text = String::from_utf8_lossy(&fs::read(path).ok()?).into_owned();
    Some(text.trim_end_matches('\n').to_owned())
}

#[cfg(test)]
mod tests {
    use super::super::tests::payload;
    use super::*;

    const HOME: &str = "/home/me";

    fn read(name: &str) -> Option<Shapeable> {
        shapeable(&serde_json::from_value(payload(name, Path::new(HOME))).unwrap())
    }

    fn plain_of(result: &Shapeable) -> &str {
        &result.event.plain.as_ref().unwrap().text
    }

    #[test]
    fn a_command_keeps_both_streams_and_its_end() {
        let ok = read("bash_success").unwrap();
        assert_eq!((ok.event.text.as_str(), ok.event.exit_code), ("hello", Some(0)));
        assert_eq!(ok.event.intent.as_deref(), Some("Echo hello"));
        assert_eq!(ok.event.args, json!({ "command": "echo hello" }));

        // Both texts as the model got them in the recorded sessions.
        let failed = read("bash_failure").unwrap();
        assert_eq!((failed.event.text.as_str(), failed.event.exit_code), ("out-text\nStderr:\nerr-text", Some(4)));
        assert_eq!(
            plain_of(&failed),
            "Stdout: out-text\n\nStderr: err-text\n\nExit Code: 4\nSignal: (none)\nWall Time: 0.0s"
        );
        let timeout = read("bash_timeout").unwrap();
        assert_eq!(
            plain_of(&timeout),
            "Stdout: partial\n\nStderr: (empty)\nExit Code: (none)\nSignal: SIGTERM\nWall Time: 1.0s"
        );
        assert_eq!(timeout.before, "[ended by SIGTERM after 1.0s]\n");
    }

    #[test]
    fn a_read_is_a_window_of_its_file() {
        let whole = read("read_whole").unwrap().event;
        assert_eq!(whole.args["path"], "/home/me/work/sample.txt");
        let window = whole.read.unwrap();
        assert_eq!((window.first_line, window.lines.len(), window.selected), (1, 60, false));
        assert_eq!((window.lines[9].as_str(), window.shown[9].as_str()), ("data line 10", "10:data line 10"));

        let range = read("read_range").unwrap().event;
        assert_eq!(range.args["path"], "/home/me/work/sample.txt:58-");
        let window = range.read.unwrap();
        assert_eq!((window.path.as_str(), window.first_line, window.selected), ("/home/me/work/sample.txt", 58, true));
        let limited = json!({ "file_path": "/a", "offset": 10, "limit": 5 });
        assert_eq!(arguments("Read", &limited)["path"], "/a:10-14");
    }

    #[test]
    fn lists_and_blocks_become_lines() {
        let grep = read("grep").unwrap();
        assert_eq!(grep.event.text.lines().count(), 12);
        assert!(grep.event.text.starts_with("/home/me/work/many/"));
        assert!(plain_of(&grep).starts_with("[\"/home/me/work/many/"));
        assert_eq!(comparable("Grep", plain_of(&grep)), grep.event.text);

        let mcp = read("mcp_texts").unwrap().event;
        assert_eq!((mcp.tool.as_str(), mcp.text.as_str()), ("mcp__tst__two_texts", "first block\nsecond block"));
        let agent = read("agent").unwrap();
        assert!(agent.after.starts_with("\n[Agent ID: agent-") && !agent.event.text.contains("Agent ID"));
    }

    #[test]
    fn unknown_forms_are_left_alone() {
        for name in
            ["bash_rejected", "read_image", "read_error", "edit_failure", "mcp_image", "mcp_wrapper", "tool_search"]
        {
            assert!(read(name).is_none(), "{name}");
        }
        for response in [json!(null), json!({ "stdout": 1, "stderr": "" }), json!("text"), json!(["a"])] {
            let mut input = payload("bash_success", Path::new(HOME));
            input["tool_response"] = response;
            assert!(shapeable(&serde_json::from_value(input).unwrap()).is_none());
        }
        let mut denied = payload("bash_failure", Path::new(HOME));
        denied["tool_response"]["sandboxDenied"] = json!(true);
        assert!(shapeable(&serde_json::from_value(denied).unwrap()).is_none());
    }

    #[test]
    fn a_saved_output_is_read_from_the_session_only() {
        let home = tempfile::tempdir().unwrap();
        let value = payload("bash_spilled", home.path());
        let input: Input = serde_json::from_value(value.clone()).unwrap();
        assert!(shapeable(&input).is_none(), "the file is gone");

        let preview = value["tool_response"]["stdout"].as_str().unwrap();
        let path = preview.lines().nth(1).unwrap().split_once("saved to: ").unwrap().1;
        fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
        fs::write(path, "warn 1\nOUT end\n").unwrap();
        let result = shapeable(&input).unwrap();
        assert_eq!((result.event.text.as_str(), result.event.exit_code), ("warn 1\nOUT end", Some(1)));
        assert_eq!(plain_of(&result), preview);

        let secret = home.path().join("secret");
        fs::write(&secret, "key").unwrap();
        let mut foreign = value.clone();
        foreign["tool_response"]["stdout"] = json!(preview.replace(path, secret.to_str().unwrap()));
        assert!(shapeable(&serde_json::from_value(foreign).unwrap()).is_none());
    }

    #[test]
    fn seen_results_compare_in_the_shaped_form() {
        assert_eq!(comparable("Read", "   9→a\n  10→b→c\n[note]"), "9:a\n10:b→c\n[note]");
        assert_eq!(comparable("Bash", "Stdout: a\nb\nStderr: c"), "a\nb\nc");
        assert_eq!(comparable("Grep", "No files found"), "No files found");
    }
}
