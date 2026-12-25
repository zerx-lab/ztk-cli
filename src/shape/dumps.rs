//! Port of `shape/dumps.ts`: compacts data dumps.

use super::command::{is_source_path, names_source, prints_files, reads_only_data};
use super::compact::{densify, lossless_view};
use super::run::{Run, bump};
use super::view::View;
use crate::text::len16;

/// Outputs this short in both lines and characters pass through.
const PASS_LINES: usize = 40;
const PASS_CHARS: usize = 6_000;
/// A file read that names no data stays whole unless its strict JSON compacts to more than this.
const FILE_JSON_CHARS: usize = 30_000;

struct Dump {
    header: String,
    body: String,
}

/// `verbatim` names where the raw text is: the file for `read`, a saved copy for bash.
type Verbatim<'a> = &'a dyn Fn() -> anyhow::Result<String>;

fn json_file_dump(run: &mut Run, raw: &str, verbatim: Verbatim) -> anyhow::Result<Option<Dump>> {
    let (body, blocks) = densify(raw, true);
    if blocks == 0 || len16(&body) <= FILE_JSON_CHARS {
        return Ok(None);
    }
    bump(run, "compacted", 1);
    let header = format!("[display only: compacted JSON; verbatim: {}]", verbatim()?);
    Ok(Some(Dump { header, body: body.into_owned() }))
}

fn compact_dump(run: &mut Run, raw: &str, verbatim: Verbatim) -> anyhow::Result<Option<Dump>> {
    let body = lossless_view(raw);
    if body == raw {
        return Ok(None);
    }
    bump(run, "compacted", 1);
    let header = format!("[display only: compacted/trimmed; verbatim: {}]", verbatim()?);
    Ok(Some(Dump { header, body }))
}

/// Command output as a dump; `None` when it passes through.
pub fn shape_dump_output(run: &mut Run, text: &str) -> anyhow::Result<Option<String>> {
    let raw = text.trim_end_matches('\n');
    if raw.split('\n').count() <= PASS_LINES && len16(raw) <= PASS_CHARS {
        return Ok(None);
    }
    let (input, sink) = (run.input, run.sink);
    let command = input.command.as_deref().unwrap_or_default();
    let verbatim = || sink.save(raw, &input.tool);
    let source_dump =
        input.tool == "bash" && prints_files(command) && !reads_only_data(command) && names_source(command);
    let dump = if source_dump { json_file_dump(run, raw, &verbatim)? } else { compact_dump(run, raw, &verbatim)? };
    Ok(dump.map(|dump| [dump.header, dump.body].join("\n")))
}

/// A `read` of a file as a dump: a data file compacted, a source file only past [`FILE_JSON_CHARS`] of strict JSON.
pub fn shape_dump_read(run: &mut Run) -> anyhow::Result<Option<View>> {
    let input = run.input;
    let Some(read) = &input.read else { return Ok(None) };
    let raw = read.lines.join("\n");
    if read.lines.len() <= PASS_LINES && len16(&raw) <= PASS_CHARS {
        return Ok(None);
    }
    let verbatim = || anyhow::Ok(read.path.clone());
    let dump = if is_source_path(&read.path) {
        json_file_dump(run, &raw, &verbatim)?
    } else {
        compact_dump(run, &raw, &verbatim)?
    };
    Ok(dump.map(|dump| {
        let mut lines = vec![dump.header];
        lines.extend(dump.body.split('\n').map(str::to_owned));
        View { lines, ..View::default() }
    }))
}
