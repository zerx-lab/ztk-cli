//! Port of `shape/lines.ts`: the normal form lines are compared in, markers, and the words lexical scores read.

use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use crate::text;

/// Lines shorter than this (normalised) are too generic to count as already seen, or as hidden by a cut.
pub const WITNESS_CHARS: usize = 12;
/// Hidden lines shorter than this (normalised) are too generic to tell that the agent asks again.
pub const AGAIN_CHARS: usize = 24;

/// Compiles a pattern with JavaScript's meaning of `\s`, `\S`, `\d`, `\w` and `\b`, inside classes too.
pub(super) fn js_regex(pattern: &str) -> Regex {
    const SPACE: &str = r"\t-\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";
    let mut out = String::with_capacity(pattern.len() * 2);
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.extend(["[", SPACE]),
            Some('S') => out.extend(["[^", SPACE]),
            Some('d') => out.push_str("[0-9]"),
            Some('w') => out.push_str("[A-Za-z0-9_]"),
            Some('b') => out.push_str(r"(?-u:\b)"),
            Some(other) => out.extend(['\\', other]),
            None => out.push('\\'),
        }
    }
    Regex::new(&out).expect("a fixed pattern compiles")
}

/// Whether the line is a marker written by earlier shaping (`MARKER`).
pub fn is_marker(line: &str) -> bool {
    static MARKER: LazyLock<Regex> = LazyLock::new(|| {
        js_regex(r"^\s*(?:↺ :\d+-\d+\b|… \[|…\[|\[(?:display only|exit code|outline|cut|uniform)|\(\d+ rows\))")
    });
    MARKER.is_match(line)
}

/// A line without its `N:` / `cat -n` / `path:N:` prefix and surrounding blanks.
pub fn norm(line: &str) -> String {
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^(?:[\w./-]+:)?\s*\d+[\t:|-]\s?"));
    let start = PREFIX.find(line).map_or(0, |m| m.end());
    text::trim(&line[start..]).to_owned()
}

/// Key of normalised line `next` right after `prev` in one text.
pub fn pair_key(prev: &str, next: &str) -> String {
    format!("{prev}\n{next}")
}

/// Words too generic in intents to say anything about a line.
static STOP: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    "find check read inspect whether where what which with from that this into have does show lines line file files code output the and for are see used uses use need needs most least recent latest first last many much each every about some other only when been will would could should there their them they than then also just like more less decide decides contain contains name names cover covers mention mentions touch touches happen happens cause causes make makes work works mean means added adding exact exactly introduced introduce count counts number"
        .split(' ')
        .collect()
});

/// Lowercase words of at least 4 characters without the stop words, and compound tokens (`gen:rpc`, `index.ts`).
pub fn words(text: &str) -> BTreeSet<String> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| js_regex(r"[a-z_][a-z0-9_]{3,}"));
    static COMPOUND: LazyLock<Regex> = LazyLock::new(|| js_regex(r"[a-z0-9_]+(?:[:./-][a-z0-9_]+)+"));
    let lower = text.to_lowercase();
    let plain = WORD.find_iter(&lower).map(|m| m.as_str()).filter(|w| !STOP.contains(*w));
    let compound = COMPOUND.find_iter(&lower).map(|m| m.as_str()).filter(|w| w.len() >= 4);
    plain.chain(compound).map(str::to_owned).collect()
}

/// Identifiers of `text`, in order, with repeats.
pub fn identifiers(text: &str) -> Vec<&str> {
    static IDENTIFIER: LazyLock<Regex> = LazyLock::new(|| js_regex(r"[A-Za-z_$][\w$]*"));
    IDENTIFIER.find_iter(text).map(|m| m.as_str()).collect()
}

/// Leading blanks of the first nonblank line of `lines[from..to]`.
pub fn indent_of_first(lines: &[String], from: usize, to: usize) -> &str {
    lines
        .iter()
        .take(to)
        .skip(from)
        .find(|line| !text::is_blank(line))
        .map_or("", |line| &line[..line.len() - text::trim_start(line).len()])
}
