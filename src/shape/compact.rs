//! Port of `shape/compact.ts`: lossless compaction of data dumps. JSON and Python reprs become `key: value` lines and
//! `(N rows) a|b|c` tables, CSV loses its quotes, fixed-width columns become `|`-delimited cells. A transform applies
//! only where it makes the text shorter.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::ops::Range;

use crate::text::{is_blank, is_js_space, len16, trim, trim_end, trim_start};

/// Deeper nesting is not parsed, so that recursion stays within the stack.
const MAX_DEPTH: usize = 500;

/// A number keeps its source spelling: the TS prints `String(value)` only where that equals the source.
enum Json {
    Null,
    Bool(bool),
    Number(String),
    Text(String),
    Array(Vec<Json>),
    /// In JavaScript's property order, keys unique.
    Object(Vec<(String, Json)>),
}

impl Json {
    fn is_scalar(&self) -> bool {
        !matches!(self, Json::Array(_) | Json::Object(_))
    }
}

/// Strict JSON, as `JSON.parse` reads it.
struct Parser<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
}

fn parse_json(text: &str) -> Option<Json> {
    let mut parser = Parser { text, at: 0, depth: 0 };
    let value = parser.value()?;
    parser.space();
    (parser.at == text.len()).then_some(value)
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        self.at += usize::from(found);
        found
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn value(&mut self) -> Option<Json> {
        self.space();
        match self.peek()? {
            b'{' => self.nested(Self::object),
            b'[' => self.nested(Self::array),
            b'"' => self.string().map(Json::Text),
            b'n' => self.word("null", Json::Null),
            b't' => self.word("true", Json::Bool(true)),
            b'f' => self.word("false", Json::Bool(false)),
            _ => self.number(),
        }
    }

    fn nested(&mut self, read: fn(&mut Self) -> Option<Json>) -> Option<Json> {
        if self.depth == MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        self.at += 1;
        let value = read(self);
        self.depth -= 1;
        value
    }

    fn word(&mut self, word: &str, value: Json) -> Option<Json> {
        self.text.as_bytes()[self.at..].starts_with(word.as_bytes()).then(|| {
            self.at += word.len();
            value
        })
    }

    fn array(&mut self) -> Option<Json> {
        let mut items = Vec::new();
        self.space();
        if self.eat(b']') {
            return Some(Json::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.space();
            if self.eat(b']') {
                return Some(Json::Array(items));
            }
            if !self.eat(b',') {
                return None;
            }
        }
    }

    fn object(&mut self) -> Option<Json> {
        let mut pairs = Vec::new();
        self.space();
        if self.eat(b'}') {
            return Some(Json::Object(pairs));
        }
        loop {
            self.space();
            if self.peek()? != b'"' {
                return None;
            }
            let key = self.string()?;
            self.space();
            if !self.eat(b':') {
                return None;
            }
            pairs.push((key, self.value()?));
            self.space();
            if self.eat(b'}') {
                return Some(Json::Object(property_order(pairs)));
            }
            if !self.eat(b',') {
                return None;
            }
        }
    }

    fn digits(&mut self) -> Option<()> {
        let from = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        (self.at > from).then_some(())
    }

    fn number(&mut self) -> Option<Json> {
        let from = self.at;
        self.eat(b'-');
        if !self.eat(b'0') {
            self.digits()?;
        }
        if self.eat(b'.') {
            self.digits()?;
        }
        if self.eat(b'e') || self.eat(b'E') {
            let _ = self.eat(b'+') || self.eat(b'-');
            self.digits()?;
        }
        Some(Json::Number(self.text[from..self.at].to_owned()))
    }

    fn string(&mut self) -> Option<String> {
        self.at += 1;
        let mut out = String::new();
        let mut from = self.at;
        loop {
            match self.peek()? {
                b'"' => {
                    out.push_str(&self.text[from..self.at]);
                    self.at += 1;
                    return Some(out);
                }
                b'\\' => {
                    out.push_str(&self.text[from..self.at]);
                    self.at += 1;
                    let escape = self.peek()?;
                    self.at += 1;
                    out.push(match escape {
                        b'"' | b'\\' | b'/' => char::from(escape),
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => self.unicode()?,
                        _ => return None,
                    });
                    from = self.at;
                }
                0..=0x1f => return None,
                _ => self.at += 1,
            }
        }
    }

    fn hex(&self, at: usize) -> Option<u32> {
        let digits = self.text.get(at..at + 4)?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(digits, 16).ok()
    }

    /// The character of a `\u` escape; a lone surrogate becomes U+FFFD, which Rust strings need.
    fn unicode(&mut self) -> Option<char> {
        let unit = self.hex(self.at)?;
        self.at += 4;
        if (0xd800..0xdc00).contains(&unit)
            && self.text.as_bytes()[self.at..].starts_with(b"\\u")
            && let Some(low @ 0xdc00..0xe000) = self.hex(self.at + 2)
        {
            self.at += 6;
            return char::from_u32(0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00));
        }
        Some(char::from_u32(unit).unwrap_or(char::REPLACEMENT_CHARACTER))
    }
}

/// The number of a key that JavaScript treats as an array index.
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse().ok().filter(|&n| n != u32::MAX)
}

/// JavaScript's property order: array indexes ascending, then the rest as written. A repeated key keeps its first place
/// and its last value.
fn property_order(mut pairs: Vec<(String, Json)>) -> Vec<(String, Json)> {
    let mut seen = HashSet::with_capacity(pairs.len());
    let repeated = !pairs.iter().all(|(key, _)| seen.insert(key.as_str()));
    drop(seen);
    if repeated {
        let mut places: HashMap<String, usize> = HashMap::new();
        let mut unique: Vec<(String, Json)> = Vec::new();
        for (key, value) in pairs {
            if let Some(&place) = places.get(&key) {
                unique[place].1 = value;
            } else {
                places.insert(key.clone(), unique.len());
                unique.push((key, value));
            }
        }
        pairs = unique;
    }
    if pairs.iter().any(|(key, _)| array_index(key).is_some()) {
        pairs.sort_by_key(|(key, _)| array_index(key).map_or((true, 0), |n| (false, n)));
    }
    pairs
}

/// `JSON.stringify` of a string.
fn push_quoted(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0'..='\u{1f}' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            _ => out.push(c),
        }
    }
    out.push('"');
}

/// `JSON.stringify` of a scalar.
fn push_scalar(out: &mut String, value: &Json) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Number(source) => out.push_str(source),
        Json::Text(text) => push_quoted(out, text),
        Json::Array(_) | Json::Object(_) => {}
    }
}

/// `JSON.stringify` of an array of scalars.
fn push_scalars(out: &mut String, items: &[Json]) {
    out.push('[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_scalar(out, item);
    }
    out.push(']');
}

/// `/^(null|true|false|-?\d[\d.eE+-]*)$/`
fn reads_as_scalar(text: &str) -> bool {
    let number = text.strip_prefix('-').unwrap_or(text);
    matches!(text, "null" | "true" | "false")
        || (number.starts_with(|c: char| c.is_ascii_digit())
            && number.bytes().all(|b| matches!(b, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')))
}

/// A table cell: a string is bare unless ambiguous.
fn push_cell(out: &mut String, value: &Json, inline: bool) {
    let Json::Text(text) = value else { return push_scalar(out, value) };
    let text = if inline { inline_string(text) } else { Cow::Borrowed(text.as_str()) };
    if text.is_empty()
        || text.contains(['|', '\n', '\r', '\t'])
        || text.starts_with(is_js_space)
        || text.ends_with(is_js_space)
        || reads_as_scalar(&text)
    {
        push_quoted(out, &text);
    } else {
        out.push_str(&text);
    }
}

/// Whitespace runs that hold a newline become one space.
fn inline_string(text: &str) -> Cow<'_, str> {
    let mut rest = text;
    let mut out = String::new();
    while let Some(at) = rest.find('\n') {
        out.push_str(trim_end(&rest[..at]));
        out.push(' ');
        rest = trim_start(&rest[at..]);
    }
    if out.is_empty() {
        return Cow::Borrowed(text);
    }
    out.push_str(rest);
    Cow::Owned(out)
}

fn push_inline(out: &mut String, value: &Json) {
    match value {
        Json::Text(text) => out.push_str(&inline_string(text)),
        _ => push_scalar(out, value),
    }
}

fn padded(indent: usize) -> String {
    " ".repeat(indent)
}

/// Appends at least one line, and every line starts with `indent` spaces.
fn render(value: &Json, indent: usize, out: &mut Vec<String>) {
    match value {
        Json::Array(items) => render_array(items, indent, out),
        Json::Object(pairs) => {
            if pairs.is_empty() {
                out.push(padded(indent) + "{}");
            }
            for (key, value) in pairs {
                let mut line = padded(indent);
                line.push_str(key);
                line.push(':');
                match value {
                    Json::Array(items) if items.iter().all(Json::is_scalar) => {
                        line.push(' ');
                        push_scalars(&mut line, items);
                        out.push(line);
                    }
                    Json::Array(_) | Json::Object(_) => {
                        let at = out.len();
                        out.push(line);
                        render(value, indent + 2, out);
                        if out.len() == at + 2
                            && let Some(only) = out.pop()
                        {
                            out[at].push(' ');
                            out[at].push_str(trim(&only));
                        }
                    }
                    _ => {
                        line.push(' ');
                        push_inline(&mut line, value);
                        out.push(line);
                    }
                }
            }
        }
        _ => {
            let mut line = padded(indent);
            push_inline(&mut line, value);
            out.push(line);
        }
    }
}

fn render_array(items: &[Json], indent: usize, out: &mut Vec<String>) {
    if items.iter().all(Json::is_scalar) {
        let mut line = padded(indent);
        push_scalars(&mut line, items);
        out.push(line);
        return;
    }
    if let Some(rows) = scalar_rows(items) {
        out.push(format!("{}({} rows)", padded(indent), rows.len()));
        for row in rows {
            let mut line = padded(indent);
            for (i, value) in row.iter().enumerate() {
                if i > 0 {
                    line.push('|');
                }
                push_cell(&mut line, value, false);
            }
            out.push(line);
        }
        return;
    }
    if let Some(records) = flat_records(items) {
        render_records(&records, indent, out);
        return;
    }
    for item in items {
        let at = out.len();
        render(item, indent + 2, out);
        out[at].replace_range(indent..indent + 2, "- ");
    }
}

/// The items when every one is an array of scalars.
fn scalar_rows(items: &[Json]) -> Option<Vec<&[Json]>> {
    items
        .iter()
        .map(|item| match item {
            Json::Array(row) if row.iter().all(Json::is_scalar) => Some(row.as_slice()),
            _ => None,
        })
        .collect()
}

/// The record when `value` is an object whose every value is a scalar.
fn flat_record(value: &Json) -> Option<&[(String, Json)]> {
    match value {
        Json::Object(pairs) if pairs.iter().all(|(_, value)| value.is_scalar()) => Some(pairs),
        _ => None,
    }
}

fn flat_records(items: &[Json]) -> Option<Vec<&[(String, Json)]>> {
    items.iter().map(flat_record).collect()
}

fn render_records(records: &[&[(String, Json)]], indent: usize, out: &mut Vec<String>) {
    let mut keys: Vec<&str> = Vec::new();
    let mut columns: HashMap<&str, usize> = HashMap::new();
    for (key, _) in records.iter().copied().flatten() {
        columns.entry(key).or_insert_with(|| {
            keys.push(key);
            keys.len() - 1
        });
    }
    out.push(format!("{}({} rows) {}", padded(indent), records.len(), keys.join("|")));
    let mut cells: Vec<Option<&Json>> = vec![None; keys.len()];
    for record in records {
        cells.fill(None);
        for (key, value) in *record {
            if let Some(&column) = columns.get(key.as_str()) {
                cells[column] = Some(value);
            }
        }
        let mut line = padded(indent);
        for (i, value) in cells.iter().enumerate() {
            if i > 0 {
                line.push('|');
            }
            if let Some(value) = value {
                push_cell(&mut line, value, true);
            }
        }
        out.push(line);
    }
}

/// Just past the bracket that closes the one at `start`, or `None` when strict JSON cannot start there. A scan settles
/// every bracket it opens in `ends`, so nested blocks are never scanned again.
fn json_end(text: &[u8], start: usize, ends: &mut HashMap<usize, Option<usize>>) -> Option<usize> {
    if let Some(&known) = ends.get(&start) {
        return known;
    }
    let mut stack: Vec<usize> = Vec::new();
    let mut i = start;
    'scan: while i < text.len() {
        match text[i] {
            b'"' => loop {
                i += 1;
                match text.get(i) {
                    None | Some(0..=0x1f) => break 'scan,
                    Some(b'"') => break,
                    Some(b'\\') => i += 1,
                    Some(_) => {}
                }
            },
            b'{' | b'[' => stack.push(i),
            close @ (b'}' | b']') => {
                let Some(open) = stack.pop_if(|open| text[*open] + 2 == close) else { break };
                ends.insert(open, Some(i + 1));
                if stack.is_empty() {
                    return Some(i + 1);
                }
            }
            b' ' | b'\t' | b'\n' | b'\r' | b':' | b',' | b'0'..=b'9' | b'+' | b'-' | b'.' => {}
            b'e' | b'E' | b't' | b'r' | b'u' | b'f' | b'a' | b'l' | b's' | b'n' => {}
            _ => break,
        }
        i += 1;
    }
    ends.extend(stack.into_iter().map(|open| (open, None)));
    None
}

/// A Python repr as JSON text, or `None` when it is not a plain literal.
fn py_to_json(source: &str) -> Option<String> {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' => {
                let mut text = String::new();
                loop {
                    match chars.next()? {
                        end if end == c => break,
                        '\\' => text.push(match chars.next()? {
                            'n' => '\n',
                            't' => '\t',
                            other => other,
                        }),
                        other => text.push(other),
                    }
                }
                push_quoted(&mut out, &text);
            }
            '(' => out.push('['),
            ')' => out.push(']'),
            'A'..='Z' | 'a'..='z' | '_' => {
                let end =
                    rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.')).unwrap_or(rest.len());
                match &rest[..end] {
                    "None" => out.push_str("null"),
                    "True" => out.push_str("true"),
                    "False" => out.push_str("false"),
                    word if word.eq_ignore_ascii_case("nan") || word.eq_ignore_ascii_case("inf") => {
                        push_quoted(&mut out, word);
                    }
                    _ => return None,
                }
                chars = rest[end..].chars();
            }
            _ => out.push(c),
        }
        rest = chars.as_str();
    }
    Some(drop_trailing_commas(&out))
}

/// `.replace(/,\s*([\]}])/g, "$1")`; like the TS, it does not spare commas inside strings.
fn drop_trailing_commas(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(',') {
        let after = trim_start(&rest[at + 1..]);
        if after.starts_with([']', '}']) {
            out.push_str(&rest[..at]);
            rest = after;
        } else {
            out.push_str(&rest[..=at]);
            rest = &rest[at + 1..];
        }
    }
    out.push_str(rest);
    out
}

/// JSON, or else a Python literal.
fn parse_literal(text: &str) -> Option<Json> {
    parse_json(text).or_else(|| parse_json(&py_to_json(text)?))
}

/// `lines.join("\n").length`
fn joined_len<S: AsRef<str>>(lines: &[S]) -> usize {
    lines.iter().map(|line| len16(line.as_ref())).sum::<usize>() + lines.len().saturating_sub(1)
}

/// The rendered records or rows, when they take under 80% of the original's `original` characters.
fn compact_value(value: &Json, original: usize) -> Option<Vec<String>> {
    if value.is_scalar() {
        return None;
    }
    let mut lines = Vec::new();
    render(value, 0, &mut lines);
    ((joined_len(&lines) as f64) < original as f64 * 0.8).then_some(lines)
}

/// `/^\s*\{.*\}\s*$/` on one line; returns the braces and what they hold.
fn braced(line: &str) -> Option<&str> {
    let text = trim(line);
    let inner = text.strip_prefix('{')?.strip_suffix('}')?;
    (!inner.contains(['\n', '\r', '\u{2028}', '\u{2029}'])).then_some(text)
}

/// The text with its JSON and Python-literal blocks compacted, and their count: multi-line JSON over 300 characters,
/// runs of three or more one-line flat dicts, one-line literals on lines over 300 characters. `strict` converts only
/// multi-line JSON.
pub fn densify(text: &str, strict: bool) -> (Cow<'_, str>, usize) {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut starts = Vec::with_capacity(lines.len());
    let mut offset = 0;
    for line in &lines {
        starts.push(offset);
        offset += line.len() + 1;
    }
    let mut out: Vec<Cow<str>> = Vec::with_capacity(lines.len());
    let mut blocks = 0;
    let mut ends = HashMap::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = trim_end(line);
        if trimmed.ends_with(['{', '[']) {
            let open = starts[i] + trimmed.len() - 1;
            if let Some(end) = json_end(text.as_bytes(), open, &mut ends) {
                let source = &text[open..end];
                let length = len16(source);
                if length > 300
                    && let Some(rendered) = parse_json(source).and_then(|value| compact_value(&value, length))
                {
                    blocks += 1;
                    let prefix = trim_end(&trimmed[..trimmed.len() - 1]);
                    if !prefix.is_empty() {
                        out.push(Cow::Borrowed(prefix));
                    }
                    out.extend(rendered.into_iter().map(Cow::Owned));
                    let mut last = i;
                    while last + 1 < lines.len() && starts[last + 1] < end {
                        last += 1;
                    }
                    let rest = trim(&text[end..starts[last] + lines[last].len()]);
                    if !rest.is_empty() {
                        out.push(Cow::Borrowed(rest));
                    }
                    i = last + 1;
                    continue;
                }
            }
        }
        if !strict && trim_start(line).starts_with('{') {
            let records: Vec<Json> = lines[i..]
                .iter()
                .map_while(|line| parse_literal(braced(line)?).filter(|value| flat_record(value).is_some()))
                .collect();
            let end = i + records.len();
            if records.len() >= 3
                && let Some(rendered) = compact_value(&Json::Array(records), joined_len(&lines[i..end]))
            {
                blocks += 1;
                out.extend(rendered.into_iter().map(Cow::Owned));
                i = end;
                continue;
            }
        }
        if !strict
            && len16(line) > 300
            && let Some(at) = line.find(['[', '{'])
        {
            let source = trim(&line[at..]);
            if let Some(rendered) = parse_literal(source).and_then(|value| compact_value(&value, len16(source))) {
                blocks += 1;
                let prefix = trim_end(&line[..at]);
                if !prefix.is_empty() {
                    out.push(Cow::Borrowed(prefix));
                }
                out.extend(rendered.into_iter().map(Cow::Owned));
                i += 1;
                continue;
            }
        }
        out.push(Cow::Borrowed(line));
        i += 1;
    }
    if blocks == 0 {
        return (Cow::Borrowed(text), 0);
    }
    (Cow::Owned(out.join("\n")), blocks)
}

const CUT_NOTE: &str = "[the command's own output stops mid-value here (cut by the command, not by this display); the incomplete rest follows exactly as printed:]";

/// The brackets that would close `text`, innermost first, one per line.
fn closers(text: &str) -> String {
    let mut stack = Vec::new();
    let mut quote = false;
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'\\' if quote => {
                bytes.next();
            }
            b'"' => quote = !quote,
            _ if quote => {}
            b'{' => stack.push("}"),
            b'[' => stack.push("]"),
            b'}' | b']' => {
                stack.pop();
            }
            _ => {}
        }
    }
    stack.reverse();
    stack.join("\n")
}

/// Closes pretty JSON that the command cut mid-value after its last complete nested value, so that [`densify`] can
/// tabulate the complete part. The incomplete rest stays as printed, after a note.
fn salvage_truncated(text: &str) -> Cow<'_, str> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<Cow<str>> = Vec::with_capacity(lines.len());
    let mut salvaged = false;
    let mut i = 0;
    while i < lines.len() {
        if let Some((repaired, last, end)) = salvage_block(&lines, i) {
            salvaged = true;
            out.push(Cow::Owned(repaired));
            out.push(Cow::Borrowed(CUT_NOTE));
            out.extend(lines[last + 1..end].iter().map(|line| Cow::Borrowed(*line)));
            i = end;
        } else {
            out.push(Cow::Borrowed(lines[i]));
            i += 1;
        }
    }
    if salvaged { Cow::Owned(out.join("\n")) } else { Cow::Borrowed(text) }
}

/// The repaired JSON of a cut block that opens on line `i`, the last line it uses, and the block's exclusive end.
fn salvage_block(lines: &[&str], i: usize) -> Option<(String, usize, usize)> {
    let line = lines[i];
    let trimmed = trim_end(line);
    if line.starts_with(is_js_space) || !trimmed.ends_with(['{', '[']) {
        return None;
    }
    let indented = |line: &&str| line.starts_with(is_js_space);
    if !lines.get(i + 1).is_some_and(|next| indented(next) && !is_blank(next)) {
        return None;
    }
    let end = i + 1 + lines[i + 1..].iter().take_while(|line| indented(line)).count();
    if lines.get(end).is_some_and(|line| line.starts_with(['}', ']'])) || end - i < 20 {
        return None;
    }
    let open = trimmed.len() - 1;
    (i + 1..end).rev().find_map(|k| {
        let close = lines[k].strip_suffix(',').unwrap_or(lines[k]);
        if !indented(&close) || !matches!(trim_start(close), "}" | "]") {
            return None;
        }
        let mut repaired = lines[i..k].join("\n");
        repaired.push('\n');
        repaired.push_str(close);
        let closers = closers(&repaired);
        repaired.push('\n');
        repaired.push_str(&closers);
        parse_json(&repaired[open..])?;
        Some((repaired, k, end))
    })
}

/// The longest run of at least `min` lines where `ok` holds; the first of equals.
fn longest_run<S: AsRef<str>>(lines: &[S], ok: impl Fn(&str) -> bool, min: usize) -> Option<Range<usize>> {
    let mut best: Option<Range<usize>> = None;
    let mut start = 0;
    for end in 0..=lines.len() {
        if lines.get(end).is_some_and(|line| ok(line.as_ref())) {
            continue;
        }
        let length = end - start;
        if length > 0 && length >= min && best.as_ref().is_none_or(|best| length > best.len()) {
            best = Some(start..end);
        }
        start = end + 1;
    }
    best
}

fn delim_count(line: &str, delim: char) -> usize {
    line.matches(delim).count()
}

/// CSV or TSV: at least six lines with the same count of at least two delimiters and no leading blank.
fn csv_block(lines: &[Cow<str>]) -> Option<(Range<usize>, char)> {
    let mut best: Option<(Range<usize>, char)> = None;
    for delim in ['\t', ','] {
        let Some(run) = longest_run(lines, |l| delim_count(l, delim) >= 2 && !l.starts_with(is_js_space), 6) else {
            continue;
        };
        let count = delim_count(&lines[run.start], delim);
        if lines[run.clone()].iter().any(|l| delim_count(l, delim) != count) {
            continue;
        }
        if best.as_ref().is_none_or(|(best, _)| run.len() > best.len()) {
            best = Some((run, delim));
        }
    }
    best
}

/// Byte ranges of the runs of two or more spaces.
fn space_gaps(line: &str) -> impl Iterator<Item = Range<usize>> {
    let bytes = line.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || {
        while at < bytes.len() {
            let start = at;
            while bytes.get(at) == Some(&b' ') {
                at += 1;
            }
            if at - start >= 2 {
                return Some(start..at);
            }
            at = at.max(start + 1);
        }
        None
    })
}

/// `.replace(/ {2,}/g, by)`
fn replace_gaps(line: &str, by: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut from = 0;
    for gap in space_gaps(line) {
        out.push_str(&line[from..gap.start]);
        out.push_str(by);
        from = gap.end;
    }
    out.push_str(&line[from..]);
    out
}

/// Whether `/\S {2,}\S/g` matches at least twice. Matches do not overlap: a value of one UTF-16 unit between two gaps
/// serves only one of them.
fn has_columns(line: &str) -> bool {
    let mut found = 0;
    let mut used = 0;
    for gap in space_gaps(line) {
        let before = line[..gap.start].chars().next_back();
        let after = line[gap.end..].chars().next();
        if let (Some(before), Some(after)) = (before, after)
            && !is_js_space(before)
            && !is_js_space(after)
            && gap.start - before.len_utf8() >= used
        {
            found += 1;
            used = if after.len_utf16() == 1 { gap.end + after.len_utf8() } else { gap.end };
        }
    }
    found >= 2
}

/// A fixed-width table: at least eight lines whose gaps sit at consistent columns.
fn aligned_block(lines: &[Cow<str>]) -> Option<Range<usize>> {
    let run = longest_run(lines, has_columns, 8)?;
    let rows = run.len() as f64;
    let mut positions: Vec<usize> = Vec::new();
    let mut counts: HashMap<usize, usize> = HashMap::new();
    for line in &lines[run.clone()] {
        let (mut from, mut column) = (0, 0);
        for gap in space_gaps(line) {
            column += len16(&line[from..gap.start]);
            from = gap.start;
            positions.push(column);
            *counts.entry(column).or_default() += 1;
        }
    }
    let covered = positions
        .iter()
        .filter(|&&p| {
            let best = (p.saturating_sub(2)..=p + 2).filter_map(|c| counts.get(&c)).max();
            best.is_some_and(|&best| best as f64 >= rows * 0.6)
        })
        .count();
    if (covered as f64) < positions.len() as f64 * 0.7 {
        return None;
    }
    let suspicious = lines[run.clone()]
        .iter()
        .filter(|line| trim(line).ends_with(['.', ';', ':']) || line.matches(['{', '}']).count() > 2)
        .count();
    (suspicious as f64 <= rows * 0.3).then_some(run)
}

/// Byte ranges of the runs of characters other than the space.
fn token_runs(line: &str) -> Vec<Range<usize>> {
    let mut runs: Vec<Range<usize>> = Vec::new();
    for (i, _) in line.bytes().enumerate().filter(|(_, b)| *b != b' ') {
        match runs.last_mut() {
            Some(run) if run.end == i => run.end = i + 1,
            _ => runs.push(i..i + 1),
        }
    }
    runs
}

/// The rows of a printable-ASCII fixed-width block as `|`-delimited cells, or `None` when its columns cannot be told
/// apart without moving a value out of its column. A boundary is a run of two or more columns blank on every row.
fn aligned_cells(block: &[Cow<str>]) -> Option<Vec<String>> {
    if !block.iter().all(|line| line.bytes().all(|b| (0x20..=0x7e).contains(&b))) {
        return None;
    }
    let width = block.iter().map(|line| line.len()).max().unwrap_or(0);
    let mut blank = vec![true; width];
    for line in block {
        for (blank, b) in blank.iter_mut().zip(line.bytes()) {
            *blank &= b == b' ';
        }
    }
    let mut boundaries: Vec<Range<usize>> = Vec::new();
    let mut c = 0;
    while c < width {
        let start = c;
        while c < width && blank[c] {
            c += 1;
        }
        if c < width && c - start >= 2 {
            boundaries.push(start..c);
        }
        c += 1;
    }
    // Padding blank on every row before the first value is every row's empty first cell.
    let leading = boundaries.first()?.start == 0;
    let mut fullest = 0;
    for line in block {
        let runs = token_runs(line);
        if runs.iter().skip(1).any(|run| boundaries.binary_search_by_key(&run.start, |b| b.end).is_err()) {
            return None;
        }
        if let Some(first) = runs.first() {
            // Without a separator before it, the first value must touch an edge of its cell to be placed.
            let cell = boundaries.partition_point(|b| b.end <= first.start);
            let cell_start = if cell == 0 { 0 } else { boundaries[cell - 1].end };
            if first.start != cell_start && boundaries.get(cell).is_none_or(|b| b.start != first.end) {
                return None;
            }
        }
        fullest = fullest.max(runs.len());
    }
    if fullest != boundaries.len() + usize::from(!leading) {
        return None;
    }
    let rows = block.iter().map(|line| {
        let mut row = String::with_capacity(line.len());
        let mut from = 0;
        for boundary in &boundaries {
            row.push_str(trim(&line[from.min(line.len())..boundary.start.min(line.len())]));
            row.push('|');
            from = boundary.end;
        }
        row.push_str(trim(&line[from.min(line.len())..]));
        row
    });
    Some(rows.collect())
}

/// The body of a numpy array: at least five lines of only digits, brackets, dots and padding.
fn number_block(lines: &[Cow<str>]) -> Option<Range<usize>> {
    let allowed =
        |c: char| is_js_space(c) || matches!(c, '[' | ']' | '.' | ',' | 'e' | 'E' | '+' | '-') || c.is_ascii_digit();
    longest_run(
        lines,
        |l| len16(l) > 10 && l.chars().all(allowed) && l.contains(|c: char| c.is_ascii_digit()) && l.contains("  "),
        5,
    )
}

/// The line without the quotes around fields that hold no other quote; `None` when there are none.
fn strip_quotes(line: &str, delim: char) -> Option<String> {
    let mut out = String::with_capacity(line.len());
    for (i, field) in line.split(delim).enumerate() {
        if i > 0 {
            out.push(delim);
        }
        let inner = field.strip_prefix('"').and_then(|f| f.strip_suffix('"')).filter(|f| !f.contains('"'));
        out.push_str(inner.unwrap_or(field));
    }
    (out.len() < line.len()).then_some(out)
}

/// The lossless view of an output; equal to it when no transform applies.
pub fn lossless_view(output: &str) -> String {
    let salvaged = salvage_truncated(output);
    let (dense, _) = densify(&salvaged, false);
    let mut lines: Vec<Cow<str>> = dense.split('\n').map(Cow::Borrowed).collect();
    let csv = csv_block(&lines);
    if let Some((rows, delim)) = &csv {
        for line in &mut lines[rows.clone()] {
            if let Some(stripped) = strip_quotes(line, *delim) {
                *line = Cow::Owned(stripped);
            }
        }
    }
    let apart =
        |rows: &Range<usize>| csv.as_ref().is_none_or(|(csv, _)| rows.start >= csv.end || csv.start >= rows.end);
    if let Some(rows) = aligned_block(&lines).filter(apart) {
        let block = &lines[rows.clone()];
        let compacted = aligned_cells(block)
            .unwrap_or_else(|| block.iter().map(|line| replace_gaps(trim_end(line), "|")).collect());
        let before = joined_len(block) as f64;
        let saved = before - joined_len(&compacted) as f64;
        if saved >= 0.2 * before && saved > 100.0 {
            replace_rows(&mut lines[rows], compacted);
        }
    }
    if let Some(rows) = number_block(&lines) {
        let block = &lines[rows.clone()];
        let collapsed: Vec<String> = block
            .iter()
            .map(|line| {
                let mut line = replace_gaps(line, " ");
                line.truncate(trim_end(&line).len());
                line
            })
            .collect();
        if joined_len(block) > joined_len(&collapsed) + 100 {
            replace_rows(&mut lines[rows], collapsed);
        }
    }
    lines.join("\n")
}

fn replace_rows(rows: &mut [Cow<str>], by: Vec<String>) {
    for (row, line) in rows.iter_mut().zip(by) {
        *row = Cow::Owned(line);
    }
}
