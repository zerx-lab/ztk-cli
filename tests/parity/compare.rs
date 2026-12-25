//! Short descriptions of where a recorded value and the port's differ.

use std::collections::BTreeSet;

use serde_json::Value;

/// Fields computed with divisions and fourth roots, compared to [`COMPUTED_ERROR`]; every other number must be equal.
/// serde_json also reads numbers of more than 15 digits up to one unit off without its `float_roundtrip` feature.
const COMPUTED_FIELDS: [&str; 2] = ["cutoff", "density"];
const COMPUTED_ERROR: f64 = 1e-12;

const CONTEXT_LINES: usize = 2;
/// Most characters shown of one line, and of one value.
const LINE_CHARS: usize = 160;
const VALUE_CHARS: usize = 400;

/// The first place where two values differ, or `None`. A field that is null equals one that is absent.
pub fn difference(want: &Value, got: &Value) -> Option<String> {
    within(want, got, 0.0)
}

fn within(want: &Value, got: &Value, error: f64) -> Option<String> {
    match (want, got) {
        (Value::Number(a), Value::Number(b)) => {
            let number = |n: &serde_json::Number| n.as_f64().expect("a JSON number fits f64");
            ((number(a) - number(b)).abs() > error).then(|| format!(": expected {a}, got {b}"))
        }
        (Value::String(a), Value::String(b)) => text_difference(a, b).map(|found| format!(": {found}")),
        (Value::Array(a), Value::Array(b)) => a
            .iter()
            .zip(b)
            .enumerate()
            .find_map(|(i, (a, b))| within(a, b, error).map(|found| format!("[{i}]{found}")))
            .or_else(|| (a.len() != b.len()).then(|| format!(": expected {} items, got {}", a.len(), b.len()))),
        (Value::Object(a), Value::Object(b)) => {
            a.keys().chain(b.keys().filter(|key| !a.contains_key(*key))).find_map(|key| {
                let error = if COMPUTED_FIELDS.contains(&key.as_str()) { COMPUTED_ERROR } else { error };
                let field = |object: &serde_json::Map<String, Value>| object.get(key).cloned().unwrap_or_default();
                within(&field(a), &field(b), error).map(|found| format!(".{key}{found}"))
            })
        }
        _ => (want != got).then(|| format!(": expected {}, got {}", short(want), short(got))),
    }
}

/// The first differing line with [`CONTEXT_LINES`] lines on each side; `-` lines are the recorded text's, `+` the port's.
pub fn text_difference(want: &str, got: &str) -> Option<String> {
    if want == got {
        return None;
    }
    let want: Vec<&str> = want.split('\n').collect();
    let got: Vec<&str> = got.split('\n').collect();
    let at = want.iter().zip(&got).take_while(|(a, b)| a == b).count();
    // The lines around the difference are cut where it is.
    let column = match (want.get(at), got.get(at)) {
        (Some(a), Some(b)) => a.chars().zip(b.chars()).take_while(|(a, b)| a == b).count(),
        _ => 0,
    };
    if want.len() == 1 && got.len() == 1 {
        return Some(format!(
            "from character {column}, expected {}, got {}",
            clip(want[0], column),
            clip(got[0], column)
        ));
    }
    let mut out = format!("line {} (expected {} lines, got {})", at + 1, want.len(), got.len());
    for (i, line) in want.iter().enumerate().take(at).skip(at.saturating_sub(CONTEXT_LINES)) {
        out.push_str(&format!("\n      {:>5} {}", i + 1, clip(line, 0)));
    }
    for (sign, lines) in [('-', &want), ('+', &got)] {
        for (i, line) in lines.iter().enumerate().skip(at).take(CONTEXT_LINES + 1) {
            out.push_str(&format!("\n    {sign} {:>5} {}", i + 1, clip(line, if i == at { column } else { 0 })));
        }
        if lines.len() <= at {
            out.push_str(&format!("\n    {sign} (ends)"));
        }
    }
    Some(out)
}

/// The one intended difference from omp: where its cut splits a surrogate pair, the recording holds U+FFFD for the half
/// that is left, and the port cuts before the character. Returns the recorded text without these halves and their
/// number, or `None` when there are none: a U+FFFD the input holds itself is ordinary text.
pub fn without_halves(recorded: &str, input: &str) -> Option<(String, usize)> {
    const HALF: char = char::REPLACEMENT_CHARACTER;
    let count = recorded.matches(HALF).count();
    (count > 0 && !input.contains(HALF)).then(|| (recorded.replace(HALF, ""), count))
}

/// What each of two sets lacks, or `None`.
pub fn set_difference(want: &BTreeSet<String>, got: &BTreeSet<String>) -> Option<String> {
    let sample = |a: &BTreeSet<String>, b: &BTreeSet<String>| {
        let only: Vec<&String> = a.difference(b).collect();
        let shown: Vec<String> = only.iter().take(3).map(|text| clip(text, 0)).collect();
        format!("{} [{}]", only.len(), shown.join(", "))
    };
    (want != got).then(|| format!("missing {}, extra {}", sample(want, got), sample(got, want)))
}

/// A value's JSON, cut to [`VALUE_CHARS`].
pub fn short(value: &Value) -> String {
    let json = value.to_string();
    match json.char_indices().nth(VALUE_CHARS) {
        Some((end, _)) => format!("{}…", &json[..end]),
        None => json,
    }
}

/// Up to [`LINE_CHARS`] characters of a line, quoted, from a little before character `around`.
fn clip(line: &str, around: usize) -> String {
    let from = if around < LINE_CHARS / 2 { 0 } else { around - LINE_CHARS / 4 };
    let shown: String = line.chars().skip(from).take(LINE_CHARS).collect();
    let before = if from > 0 { "…" } else { "" };
    let after = if line.chars().nth(from + LINE_CHARS).is_some() { "…" } else { "" };
    format!("{before}{shown:?}{after}")
}
