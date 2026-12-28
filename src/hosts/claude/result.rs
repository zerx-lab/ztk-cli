//! One finished tool call as a [`Shapeable`], and the cut in the form of the tool's own result: the CLI ignores a
//! replacement of any other form.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::hosts::hook::{Cut, Input, Shapeable, joined_texts};
use crate::shape::one_run::LineRun;
use crate::types::{Plain, ReadWindow};

/// How much of a saved command output the CLI shows.
const PREVIEW_CHARS: usize = 2_000;

pub(super) fn shapeable(input: &Input) -> Option<Shapeable> {
    let mut result = Shapeable::new(input)?;
    let event = &mut result.event;
    let response = &input.tool_response;
    // The user's request becomes part of it, also for a tool without a description.
    event.intent.get_or_insert_default();
    match event.tool.as_str() {
        "bash" => {
            // An image, a command that still runs or was stopped, or a result in another form.
            if ["isImage", "backgroundTaskId", "interrupted", "structuredContent"]
                .iter()
                .any(|key| is_set(response, key))
            {
                return None;
            }
            let stdout = response.get("stdout")?.as_str()?;
            // The CLI explains an exit code that is no failure, as of a `grep` without a match.
            event.exit_code = (!is_set(response, "returnCodeInterpretation")).then_some(0);
            match response.get("persistedOutputPath").and_then(Value::as_str) {
                Some(path) => {
                    event.text = input.saved_output(Path::new(path))?;
                    // Most of the output is lost in the preview, so a cut may be longer than it.
                    event.plain = Some(Plain { text: preview(path, stdout), tokens: 0, width_cut: true });
                }
                None => event.text = stdout.to_owned(),
            }
        }
        "read" => {
            let file =
                response.get("file").filter(|_| is_type(response, "text") && !is_set(response, "artifactRead"))?;
            // Asked for with `allow_large`, the file is needed whole.
            if input.tool_input.get("allow_large") == Some(&Value::Bool(true)) || is_set(file, "notText") {
                return None;
            }
            let first_line = usize::try_from(file.get("startLine")?.as_u64()?).ok()?;
            let lines: Vec<String> = file.get("content")?.as_str()?.split('\n').map(str::to_owned).collect();
            let shown: Vec<String> =
                lines.iter().enumerate().map(|(i, line)| format!("{}:{line}", first_line + i)).collect();
            event.text = shown.join("\n");
            event.read = Some(ReadWindow {
                path: input.argument("file_path")?.to_owned(),
                lines,
                shown,
                first_line,
                selected: input.selects_lines(),
            });
            result.one_run = true;
        }
        "task" => {
            let is_done = response.get("status").and_then(Value::as_str) == Some("completed");
            event.text = joined_texts(response.get("content").filter(|_| is_done)?.as_array()?)?;
        }
        "web_fetch" => event.text = response.get("result")?.as_str()?.to_owned(),
        mcp if mcp.starts_with("mcp__") => {
            event.text = match response {
                Value::String(text) => text.clone(),
                Value::Array(blocks) => joined_texts(blocks)?,
                _ => return None,
            }
        }
        _ => return None,
    }
    (!result.event.text.is_empty()).then_some(result)
}

fn is_set(value: &Value, key: &str) -> bool {
    match value.get(key) {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Array(items)) => !items.is_empty(),
        Some(_) => true,
    }
}

fn is_type(value: &Value, name: &str) -> bool {
    value.get("type").and_then(Value::as_str) == Some(name)
}

/// What the CLI shows of an output it saved.
fn preview(path: &str, stdout: &str) -> String {
    let start: String = stdout.chars().take(PREVIEW_CHARS).collect();
    format!(
        "<persisted-output>\nOutput too large. Full output saved to: {path}\n\nPreview (first 2KB):\n{start}\n...\n\
         </persisted-output>"
    )
}

pub(super) fn answer(input: &Input, cut: Cut) -> Option<Map<String, Value>> {
    let mut output = input.tool_response.clone();
    let mut note = None;
    match (cut, input.tool_name.as_str()) {
        (Cut::Run(LineRun { first, last, others }), _) => {
            let file = output.get_mut("file")?.as_object_mut()?;
            let start = usize::try_from(file.get("startLine")?.as_u64()?).ok()?;
            let lines = file.get("content")?.as_str()?.split('\n').skip(first - start).take(last + 1 - first);
            let content = lines.collect::<Vec<_>>().join("\n");
            let total = file.get("totalLines").and_then(Value::as_u64).map_or(String::new(), |n| format!(" of {n}"));
            let path = input.argument("file_path")?;
            // Line numbers alone: the model trusts a note more than the text of a file.
            let others: Vec<String> = others.iter().map(|(from, to)| format!("{from}-{to}")).collect();
            let others = match others.as_slice() {
                [] => String::new(),
                others => format!(" Lines {} may matter too.", others.join(", ")),
            };
            note = Some(format!(
                "Read shows only lines {first}-{last}{total} of {path}, the part that fits the request best.{others} \
                 Read what else you need with `offset` and `limit`; such a read is never cut."
            ));
            file.insert("content".to_owned(), content.into());
            file.insert("startLine".to_owned(), first.into());
            file.insert("numLines".to_owned(), (last + 1 - first).into());
            // Its notice would name the first page.
            file.remove("truncatedByTokenCap");
        }
        (Cut::Text(text), "Bash") => {
            let output = output.as_object_mut()?;
            output.insert("stdout".to_owned(), text.into());
            // With them the CLI shows a preview of the cut.
            output.remove("persistedOutputPath");
            output.remove("persistedOutputSize");
        }
        (Cut::Text(text), "WebFetch") => *output.get_mut("result")? = text.into(),
        (Cut::Text(text), "Agent" | "Task") => {
            *output.get_mut("content")? = json!([{ "type": "text", "text": text }]);
        }
        (Cut::Text(text), _) if output.is_string() => output = text.into(),
        (Cut::Text(text), _) => output = json!([{ "type": "text", "text": text }]),
    }
    let mut fields = Map::from_iter([("updatedToolOutput".to_owned(), output)]);
    fields.extend(note.map(|note| ("additionalContext".to_owned(), note.into())));
    Some(fields)
}
