//! Masks credentials before lines leave the machine. The line count never changes, and only the request is masked.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::LazyLock;

use regex::{Captures, Regex};

const MASK: &str = "***";

/// How much of an unquoted value decides whether it is a literal. Bounds the work on very long lines.
const PROBE_BYTES: usize = 256;

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid pattern")
}

/// Name parts that hold a credential. The plain `key` and `pass` need the checks in [`credential`].
macro_rules! names {
    () => {
        concat!(
            r"[_\-]?passw(?:or)?d|[_\-]?passphrase|[_\-]?passcode|pwd|secret|token",
            r"|(?:api|private|access|account|signing|encryption|master)[_\- ]?key|[_\-]pass|[_\-]key|(?-i:Key)",
        )
    };
}

/// Every rule below needs one of these, so a line without a hit is done.
static HINT: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r"(?i:passw|passphrase|passcode|pwd|secret|token|[_\-]pass|[_\-]key",
        r"|(?:api|private|access|account|signing|encryption|master) ?key",
        r"|authorization|bearer|cookie|mysql|mariadb|mongo|sshpass|redis-cli)",
        r#"|[A-Za-z0-9]Key|://[^\s/]*@|[?&]sig=|(?:^|[\s"'\[(,])(?:-[uU]|--(?:proxy-)?user|--auth)"#,
        r"|AKIA|ASIA|AGPA|AIDA|AROA|AIPA|ANPA|ANVA|A3T|gh[pousr]_|github_pat_|gl[a-z]{2,5}-|xox[a-z]-|xapp-",
        r"|hooks\.slack\.com|AIza|ya29\.|GOCSPX-|sk-|[srp]k_(?:live|test)_|whsec_|npm_|pypi-|hf_|SG\.|eyJ",
    ))
});

static KEY_INLINE: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r"(-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----(?:\\+[nr]|\s)*)",
        r"([A-Za-z0-9+/=]{16,}(?:\\+[nr]|[A-Za-z0-9+/=\s])*)",
    ))
});

static ISSUED: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r"(?:AKIA|ASIA|AGPA|AIDA|AROA|AIPA|ANPA|ANVA|A3T[A-Z0-9])[A-Z0-9]{12,}",
        r"|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{16,}",
        r"|gl(?:pat|dt|rt|cbt|ptt|ft|soat|agent|oas|feat|imt|ffct)-[A-Za-z0-9_.\-]{16,}",
        r"|xox[a-z]-[A-Za-z0-9\-]{10,}|xapp-[A-Za-z0-9\-]{10,}|hooks\.slack\.com/services/[A-Za-z0-9/]{10,}",
        r"|AIza[A-Za-z0-9_\-]{30,}|ya29\.[A-Za-z0-9_\-]{16,}|GOCSPX-[A-Za-z0-9_\-]{16,}",
        r"|(?:(?-u:\b)|\\[nrt])(?:sk-[A-Za-z0-9_\-]{16,}|[srp]k_(?:live|test)_[A-Za-z0-9]{8,}|whsec_[A-Za-z0-9+/=]{16,}",
        r"|npm_[A-Za-z0-9]{30,}|pypi-[A-Za-z0-9_\-]{16,}|hf_[A-Za-z0-9]{30,}|SG\.[A-Za-z0-9_\-]{16,}\.[A-Za-z0-9_\-]{16,})",
        r"|eyJ[A-Za-z0-9_\-]{8,}(?:\.[A-Za-z0-9_\-]+){1,4}",
    ))
});

/// Schemes whose credential is a list of parameters: the rest of the line goes.
static AUTH_PARAMS: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r#"(?i)(authorization["'`\\\]]*\s*[:=,]\s*\\?["'`]?(?:digest|hawk|oauth|signature|aws4-[a-z0-9\-]+)\s+)"#,
        r#"(\S.*?)\\?["'`]?\s*$"#,
    ))
});

static AUTH: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r#"(?i)(authorization["'`\\\]]*\s*[:=,]\s*\\?["'`]?(?:bearer|basic|token|apikey|negotiate)\s+)"#,
        r"([A-Za-z0-9._~+/=:\-]+)",
    ))
});

static BEARER: LazyLock<Regex> = LazyLock::new(|| compile(r"(?i)(bearer\s+)([A-Za-z0-9._~+/=\-]{6,})"));

static URL: LazyLock<Regex> = LazyLock::new(|| compile(r#"(://[^\s/:@"'`<>]*:)([^\s/"'`<>]+)@"#));

/// `curl -u user:password`. A user that starts with a digit is a `docker -u uid:gid`.
static USER_QUOTED: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r#"(?:^|[\s"'\[(,])(?:-[uU]|--(?:proxy-)?user|--auth)["']?[\s,=]*\\?["']"#,
        r#"[^\s:"'\\]*:([^"'\\]+)"#,
    ))
});

static USER_BARE: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r#"(?:^|[\s"'\[(,])(?:-[uU]|--(?:proxy-)?user|--auth)[\s=]*"#,
        r#"[^\s:"'\\=0-9/.\-][^\s:"'\\=]*:([^\s"'\\]+)"#,
    ))
});

/// `mysql -psecret`, where the value must be attached, and tools that also take it as the next word.
static CLIENT: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r#"(?:(?:mysql|mariadb)[^|;&]*?[\s"']-p|(?:mongo|sshpass)[^|;&]*?[\s"']-p[\s=]*|redis-cli[^|;&]*?[\s"']-a[\s=]*)"#,
        r#"(?:\\?["']([^"'\\]+)|([^\s"'|;&\\]+))"#,
    ))
});

static SIGNATURE: LazyLock<Regex> = LazyLock::new(|| compile(r"[?&]sig=([A-Za-z0-9%+/=_\-]{8,})"));

/// `the password for bob is X`.
static SAID: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r"(?i)(?:passw(?:or)?d|passphrase|passcode|pwd|secret|token|(?:api|access|private|secret)[_\- ]?key)",
        r"(?:\s+(?:for|of|to)\s+\S+(?:\s+\S+)?)?\s+(?:is|was)(?:\s*:\s*|\s+)",
        r#"(?:["'`“]([^"'`”]+)|([^\s"'`“]+))"#,
    ))
});

/// `password X` between other words.
static SPOKEN: LazyLock<Regex> = LazyLock::new(|| compile(r#"(?i)passw(?:or)?d\s+([^\s"'`=(:{<\[]+)"#));

/// A netrc entry, on one line or with `password X` on its own.
static NETRC: LazyLock<Regex> = LazyLock::new(|| {
    compile(r"(?i)(?:login\s+\S+\s+password\s+(\S+)|^\s*(?:\S*?[0-9]+[:|\-→])?\s*password\s+(\S+)\s*$)")
});

static COOKIE: LazyLock<Regex> =
    LazyLock::new(|| compile(r#"(?i)cookies?(?:["'`\\\]]+\s*[:=,]?\s*|\s*[:=,]\s*|\s+)(?:\\?(["'`]))?"#));

static COOKIE_PAIR: LazyLock<Regex> = LazyLock::new(|| compile(r#"^[^\s=;,(){}\[\]"'`$<>]+=[^\s=$<{]"#));

/// Name, rest of the name, closing quotes and blanks, separator with an optional type annotation, blanks.
static ASSIGN: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r"(?i)(",
        names!(),
        r")([A-Za-z0-9_.\-]*)",
        r#"([\\"'`\]]*\s*)"#,
        r"(=>|:=|!?={1,3}|:(?:\s*&?(?:'static\s+)?[A-Za-z_][A-Za-z0-9_.]*(?:<[^<>=]*>|\[[^\[\]=]*\])?\s+=)?|)(\s*)",
    ))
});

static NAME: LazyLock<Regex> = LazyLock::new(|| compile(concat!(r"(?i)(", names!(), r")([A-Za-z0-9_.\-]*)")));

/// What may stand before a name that starts its line: a grep or line-number prefix, list and diff marks, `export`.
static LEAD: LazyLock<Regex> =
    LazyLock::new(|| compile(r"^\s*(?:\S*?[0-9]+[:|\-→])?[\s+\-#>]*(?:(?:export|set|ENV|ARG)\s+)?[A-Za-z0-9_.\-]*$"));

/// `name(`, `name[`, `Name<`, `Name {`.
static CALL: LazyLock<Regex> = LazyLock::new(|| compile(r"^[&*!]?[A-Za-z_$][A-Za-z0-9_.:$>?\-]*[(\[{<]"));

/// `a.b`, `a::b`, `a->b`, `a?.b`.
static PATH: LazyLock<Regex> =
    LazyLock::new(|| compile(r"^[&*!]?[A-Za-z_$][A-Za-z0-9_$]*(?:(?:\??\.|::|->)[A-Za-z_$][A-Za-z0-9_$]*)+[!?]?$"));

/// A line that is only base64, inside quotes, comments, diff marks or a grep prefix.
static KEY_BODY: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r#"^\s*(?:\S*?[0-9]+[:|\-→]|[0-9]+\s)?[\s+\-"'`#*>|]*"#,
        r#"([A-Za-z0-9+/]+={0,2})(?:\\[nr])*["'`,;+\\)\s]*$"#,
    ))
});

static KEY_OPEN: LazyLock<Regex> =
    LazyLock::new(|| compile(r#"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----(?:\\[nr])*["'`,;+\\)\s]*$"#));

static KEY_HEADER: LazyLock<Regex> =
    LazyLock::new(|| compile(r#"^[\s+\-"'`#*>|0-9:]*(?:Proc-Type|DEK-Info|Version|Comment|Hash|Charset)\s*:"#));

/// The header of a compacted JSON array: `(12 rows) user|password`.
static ROWS: LazyLock<Regex> = LazyLock::new(|| compile(r"^[\s\-]*\(([0-9]+) rows\) (.+)$"));

/// A line number, with or without a file name, before a table row.
static NUMBERED: LazyLock<Regex> = LazyLock::new(|| compile(r"^\s*(?:[^\s,|;]*:)?[0-9]+[:|→\t\-]"));

/// CSI, OSC, other string sequences and the common short ones; a leftover escape character goes alone.
static ESCAPES: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b\n]*(?:\x07|\x1b\\)?|[PX^_][^\x1b\n]*(?:\x1b\\)?",
        r"|[()*+][0-9A-Z]|[=>78DEHMZc])?|\x{9b}[0-?]*[ -/]*[@-~]",
    ))
});

/// Words after `password`, `token`, … that make the name describe a credential instead of holding one.
const DESCRIBES: &[&str] = &[
    "arn",
    "budget",
    "changed",
    "class",
    "count",
    "counts",
    "created",
    "enabled",
    "endpoint",
    "env",
    "error",
    "expires",
    "expiry",
    "field",
    "file",
    "format",
    "hint",
    "index",
    "ise",
    "iser",
    "ization",
    "ize",
    "ized",
    "izer",
    "izers",
    "izing",
    "label",
    "last",
    "len",
    "length",
    "limit",
    "limits",
    "manager",
    "max",
    "min",
    "name",
    "names",
    "path",
    "pattern",
    "placeholder",
    "policy",
    "prefix",
    "provider",
    "regex",
    "status",
    "stdin",
    "store",
    "ttl",
    "type",
    "types",
    "uri",
    "url",
    "usage",
    "used",
];

/// Values that are types or constants.
const NOT_VALUES: &[&str] = &[
    "any",
    "base64",
    "bool",
    "boolean",
    "bytes",
    "false",
    "float32",
    "float64",
    "h256",
    "i128",
    "i16",
    "i32",
    "i64",
    "i8",
    "int",
    "int32",
    "int64",
    "nil",
    "none",
    "null",
    "number",
    "object",
    "optional",
    "redacted",
    "required",
    "return",
    "secretstr",
    "sha256",
    "str",
    "string",
    "text",
    "true",
    "u128",
    "u16",
    "u32",
    "u64",
    "u8",
    "uint32",
    "uint64",
    "uint8array",
    "undefined",
    "unknown",
];

/// Words that follow `Authorization: Bearer` in prose.
const AUTH_WORDS: &[&str] =
    &["auth", "authentication", "authorization", "credentials", "realm", "scheme", "token", "tokens"];

/// Words before `key` that name an identifier.
const PLAIN_KEYS: &[&str] = &[
    "any",
    "arrow",
    "cache",
    "composite",
    "data",
    "dict",
    "foreign",
    "function",
    "group",
    "hot",
    "idempotency",
    "index",
    "item",
    "json",
    "list",
    "lookup",
    "map",
    "object",
    "partition",
    "primary",
    "public",
    "query",
    "react",
    "routing",
    "row",
    "shortcut",
    "sort",
    "storage",
    "translation",
    "unique",
];

/// Words that follow `password is` or `token is` without being one.
const PROSE: &[&str] = &[
    "a",
    "absent",
    "already",
    "also",
    "always",
    "an",
    "available",
    "being",
    "blank",
    "case",
    "changed",
    "checked",
    "correct",
    "created",
    "different",
    "empty",
    "encrypted",
    "expired",
    "field",
    "flag",
    "generated",
    "given",
    "hashed",
    "here",
    "in",
    "incorrect",
    "invalid",
    "kept",
    "leaked",
    "long",
    "loaded",
    "masked",
    "missing",
    "needed",
    "never",
    "no",
    "not",
    "now",
    "ok",
    "only",
    "optional",
    "passed",
    "present",
    "protected",
    "provided",
    "read",
    "refreshed",
    "rejected",
    "requested",
    "required",
    "reset",
    "revoked",
    "same",
    "saved",
    "sent",
    "set",
    "short",
    "shown",
    "still",
    "stored",
    "that",
    "the",
    "too",
    "unset",
    "used",
    "valid",
    "validated",
    "visible",
    "weak",
    "what",
    "where",
    "wrong",
    "your",
];

/// Drops terminal escape sequences, which would hide names and values from the rules.
pub fn strip_escapes(text: &str) -> Cow<'_, str> {
    if !text.contains('\x1b') && !text.contains('\u{9b}') {
        return Cow::Borrowed(text);
    }
    ESCAPES.replace_all(text, "")
}

pub fn redact(line: &str) -> Cow<'_, str> {
    if let Some(row) = key_row(line) {
        return Cow::Owned(splice(line, row));
    }
    if !HINT.is_match(line) {
        return Cow::Borrowed(line);
    }
    apply_rules(line)
}

/// A pattern, and whether the value it found is a credential.
type Rule<'a> = (&'a Regex, fn(&str) -> bool);

fn apply_rules(line: &str) -> Cow<'_, str> {
    let rules: [Rule; 13] = [
        (&KEY_INLINE, |_| true),
        // `sk-` also starts CSS class names.
        (&ISSUED, |v| !v.contains("sk-") || has_digit(v)),
        (&AUTH_PARAMS, |v| v.contains('=')),
        (&AUTH, |v| !listed(AUTH_WORDS, v)),
        (&BEARER, |v| has_digit(v) || v.len() >= 20),
        (&URL, |v| !placeholder(v)),
        (&USER_QUOTED, |v| !placeholder(v)),
        (&USER_BARE, |v| !placeholder(v) && !v.starts_with('/')),
        (&CLIENT, |v| {
            let port = v.contains(':') && v.bytes().all(|b| b.is_ascii_digit() || b == b':');
            !placeholder(v) && !v.starts_with('-') && !port
        }),
        (&SIGNATURE, |_| true),
        (&SAID, |v| !placeholder(v) && !in_prose(v)),
        (&NETRC, |v| !placeholder(v) && !in_prose(v) && !v.contains('(') && v.contains(|c: char| c.is_alphanumeric())),
        (&SPOKEN, |v| v.len() >= 5 && has_digit(v) && v.bytes().any(|b| b.is_ascii_alphabetic()) && !in_prose(v)),
    ];
    let mut text = Cow::Borrowed(line);
    for (rule, secret) in rules {
        if let Some(masked) = mask(&text, rule, secret) {
            text = Cow::Owned(masked);
        }
    }
    if let Some(masked) = cookies(&text) {
        text = Cow::Owned(masked);
    }
    if let Some(masked) = assignments(&text) {
        text = Cow::Owned(masked);
    }
    text
}

/// [`redact`] for text of several lines.
pub fn redact_text(text: &str) -> Cow<'_, str> {
    if !text.contains('\n') {
        return redact(text);
    }
    let mut redactor = Redactor::default();
    let lines: Vec<Cow<str>> = text.split('\n').map(|line| redactor.line(line)).collect();
    if lines.iter().all(|line| matches!(line, Cow::Borrowed(_))) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(lines.join("\n"))
}

/// Redacts consecutive lines. Rows of a private key and of a table are only recognizable by the lines before them.
#[derive(Default)]
pub struct Redactor {
    in_key: bool,
    table: Option<Table>,
}

/// The table whose rows are being read.
struct Table {
    delim: char,
    /// Cells are quoted as JSON strings, else as in CSV.
    json: bool,
    /// The header had a line number before it.
    numbered: bool,
    /// Per column: its name is a credential's.
    secret: Vec<bool>,
    /// Rows to come, when the header says so.
    left: Option<usize>,
    /// The last row ended inside a quoted cell.
    open: bool,
}

impl Redactor {
    pub fn line<'a>(&mut self, line: &'a str) -> Cow<'a, str> {
        if let Some(row) = self.row(line) {
            return row;
        }
        if let Some(table) = compacted_header(line) {
            self.table = Some(table);
            return redact(line);
        }
        if self.in_key {
            if let Some(body) = key_body(line) {
                return Cow::Owned(splice(line, body));
            }
            self.in_key = line.trim().is_empty() || KEY_HEADER.is_match(line);
        }
        if let Some(row) = key_row(line) {
            self.in_key = true;
            return Cow::Owned(splice(line, row));
        }
        if line.contains("-----BEGIN") && KEY_OPEN.is_match(line) {
            self.in_key = true;
        }
        if !HINT.is_match(line) {
            return Cow::Borrowed(line);
        }
        self.table = header(line);
        apply_rules(line)
    }

    /// The line as a row of the current table; `None` when it is not one, which ends the table.
    fn row<'a>(&mut self, line: &'a str) -> Option<Cow<'a, str>> {
        let mut table = self.table.take()?;
        if table.open {
            table.open = line.matches('"').count() % 2 == 0;
            self.table = Some(table);
            return Some(mask_row(line));
        }
        let counted = table.left.is_some();
        if let Some(left) = &mut table.left {
            *left = left.checked_sub(1)?;
            if !table.secret.contains(&true) {
                self.table = Some(table);
                return Some(redact(line));
            }
        } else if line.bytes().all(|b| b"|+-=: ".contains(&b)) {
            self.table = Some(table);
            return Some(Cow::Borrowed(line));
        } else if !line.contains(table.delim) && split(line, table.delim, table.json) != Err(true) {
            return None;
        }
        let start = if table.numbered { number_len(line) } else { 0 };
        let row = match split(&line[start..], table.delim, table.json) {
            Ok(cells) if cells.len() == table.secret.len() => {
                // Another header of the same width: cover the columns of both.
                if !counted && let Some(next) = header(line).filter(|next| next.secret.len() == cells.len()) {
                    table.secret.iter_mut().zip(next.secret).for_each(|(secret, next)| *secret |= next);
                }
                mask_cells(line, start, &cells, &table.secret)
            }
            Ok(_) if !counted && header(line).is_some() => return None,
            Ok(_) => mask_row(line),
            Err(open) => {
                table.open = open && !counted;
                mask_row(line)
            }
        };
        self.table = Some(table);
        Some(row)
    }
}

fn mask_cells<'a>(line: &'a str, start: usize, cells: &[Range<usize>], secret: &[bool]) -> Cow<'a, str> {
    let mut out = String::new();
    let mut copied = 0;
    for (cell, _) in cells.iter().zip(secret).filter(|(_, secret)| **secret) {
        let cell = &line[start + cell.start..start + cell.end];
        let value = cell.trim();
        if value.is_empty() || listed(&["null", "true", "false", "none", MASK], value) {
            continue;
        }
        let at = value.as_ptr() as usize - line.as_ptr() as usize;
        out.push_str(&line[copied..at]);
        out.push_str(MASK);
        copied = at + value.len();
    }
    if copied == 0 {
        return redact(line);
    }
    out.push_str(&line[copied..]);
    Cow::Owned(redact(&out).into_owned())
}

/// A row that cannot be split reliably.
fn mask_row(line: &str) -> Cow<'_, str> {
    let body = line.trim_start();
    if body.is_empty() {
        return Cow::Borrowed(line);
    }
    Cow::Owned([&line[..line.len() - body.len()], MASK].concat())
}

fn number_len(line: &str) -> usize {
    NUMBERED.find(line).map_or(0, |found| found.end())
}

fn compacted_header(line: &str) -> Option<Table> {
    if !line.contains(" rows) ") {
        return None;
    }
    let found = ROWS.captures(line)?;
    let secret = found[2].split('|').map(names_credential).collect();
    Some(Table { delim: '|', json: true, numbered: false, secret, left: found[1].parse().ok(), open: false })
}

/// A line of column names with a credential's among them.
fn header(line: &str) -> Option<Table> {
    let start = number_len(line);
    let body = line[start..].trim_start_matches('\u{feff}');
    for delim in ['|', '\t', ',', ';'] {
        if !body.contains(delim) {
            continue;
        }
        let Ok(cells) = split(body, delim, false) else { continue };
        let names: Vec<&str> = cells.iter().map(|cell| body[cell.clone()].trim().trim_matches('"')).collect();
        if matches!(delim, ',' | ';') {
            // Indented lists and `a, b c` are code or prose.
            let spaced = cells.iter().any(|cell| body[cell.clone()].starts_with(' '));
            if body.starts_with(char::is_whitespace) || (spaced && names.iter().any(|name| name.contains(' '))) {
                continue;
            }
        }
        if names.iter().all(|name| column_name(name) || (delim == '|' && name.is_empty())) {
            let secret: Vec<bool> = names.iter().map(|name| names_credential(name)).collect();
            if secret.contains(&true) {
                return Some(Table { delim, json: false, numbered: start > 0, secret, left: None, open: false });
            }
        }
    }
    None
}

fn column_name(name: &str) -> bool {
    name.len() <= 64
        && name.contains(char::is_alphabetic)
        && name.split(' ').count() <= 4
        && name.chars().all(|c| c.is_alphanumeric() || "_-. #".contains(c))
}

fn names_credential(column: &str) -> bool {
    let column = column.trim().replace(' ', "_");
    listed(&["cookie", "set-cookie", "set_cookie", "authorization"], &column)
        || NAME.captures_iter(&column).any(|found| {
            let Some((at, name)) = name_of(&found) else { return false };
            credential(&column[..at], name, &found[2]).is_some_and(|(family, plural)| !(plural && family == "token"))
        })
}

/// The cells of a row. `Err` when a quoted cell is malformed, `Err(true)` when it does not end on this line.
fn split(text: &str, delim: char, json: bool) -> Result<Vec<Range<usize>>, bool> {
    let bytes = text.as_bytes();
    let delim = delim as u8;
    let mut cells = Vec::new();
    let mut from = 0;
    loop {
        let mut at = from;
        while bytes.get(at) == Some(&b' ') {
            at += 1;
        }
        if bytes.get(at) == Some(&b'"') {
            at += 1;
            loop {
                match bytes.get(at) {
                    None => return Err(true),
                    Some(b'\\') if json => at += 2,
                    Some(b'"') if !json && bytes.get(at + 1) == Some(&b'"') => at += 2,
                    Some(b'"') => break,
                    Some(_) => at += 1,
                }
            }
            at += 1;
            while bytes.get(at).is_some_and(|b| b.is_ascii_whitespace() && *b != delim) {
                at += 1;
            }
            if bytes.get(at).is_some_and(|b| *b != delim) {
                return Err(false);
            }
        } else {
            while bytes.get(at).is_some_and(|b| *b != delim) {
                at += 1;
            }
        }
        cells.push(from..at);
        if at >= bytes.len() {
            return Ok(cells);
        }
        from = at + 1;
    }
}

fn splice(line: &str, range: Range<usize>) -> String {
    [&line[..range.start], MASK, &line[range.end..]].concat()
}

fn key_body(line: &str) -> Option<Range<usize>> {
    Some(KEY_BODY.captures(line)?.get(1)?.range())
}

/// A full row of an encoded key, recognized without its header: PEM and PGP wrap at 64, OpenSSH at 70, MIME at 76.
fn key_row(line: &str) -> Option<Range<usize>> {
    if line.len() < 64 {
        return None;
    }
    let tail = line
        .trim_end_matches(|c: char| matches!(c, '"' | '\'' | '`' | ',' | ';' | ')' | '+') || c.is_whitespace())
        .trim_end_matches("\\n")
        .as_bytes();
    let last = &tail[tail.len().checked_sub(60)?..];
    if !last.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')) {
        return None;
    }
    let body = key_body(line)?;
    let row = line[body.clone()].as_bytes();
    let encoded = matches!(row.len(), 64 | 70 | 76)
        && row.iter().any(u8::is_ascii_uppercase)
        && row.iter().any(u8::is_ascii_lowercase)
        && row.iter().any(u8::is_ascii_digit);
    encoded.then_some(body)
}

/// Masks the last group of each match, or the whole match of a rule without groups. `None` when nothing was masked.
fn mask(text: &str, rule: &Regex, secret: fn(&str) -> bool) -> Option<String> {
    let mut out = String::new();
    let mut copied = 0;
    for found in rule.captures_iter(text) {
        let Some(value) = found.iter().flatten().last() else { continue };
        if secret(value.as_str()) {
            out.push_str(&text[copied..value.start()]);
            out.push_str(MASK);
            copied = value.end();
        }
    }
    (copied > 0).then(|| out + &text[copied..])
}

/// Masks what a `Cookie` or `Set-Cookie` header holds, to the end of the string or line it stands in.
fn cookies(text: &str) -> Option<String> {
    let mut out = String::new();
    let (mut at, mut copied) = (0, 0);
    while let Some(found) = COOKIE.captures_at(text, at) {
        let whole = found.get(0)?;
        at = whole.end();
        let quote = found
            .get(1)
            .and_then(|quote| quote.as_str().chars().next())
            .or_else(|| enclosing_quote(&text[..whole.start()]));
        let rest = &text[at..];
        let end = quote.and_then(|quote| rest.find(quote)).unwrap_or(rest.len());
        let value = rest[..end].trim_end_matches('\\').trim_end();
        if COOKIE_PAIR.is_match(value) {
            out.push_str(&text[copied..at]);
            out.push_str(MASK);
            at += value.len();
            copied = at;
        }
    }
    (copied > 0).then(|| out + &text[copied..])
}

/// The last quote that `before` leaves open.
fn enclosing_quote(before: &str) -> Option<char> {
    ['"', '\'', '`']
        .into_iter()
        .filter(|quote| before.matches(*quote).count() % 2 == 1)
        .max_by_key(|quote| before.rfind(*quote))
}

fn assignments(text: &str) -> Option<String> {
    let mut out = String::new();
    let (mut at, mut copied) = (0, 0);
    while let Some(found) = ASSIGN.captures_at(text, at) {
        // A refused value is searched too: it can hold the next assignment.
        at = found.get(0)?.end();
        if let Some(value) = literal(text, &found) {
            out.push_str(&text[copied..value.start]);
            out.push_str(MASK);
            (at, copied) = (value.end, value.end);
        }
    }
    (copied > 0).then(|| out + &text[copied..])
}

/// Where a match's name starts, without its leading `_` or `-`, and the name.
fn name_of<'t>(found: &Captures<'t>) -> Option<(usize, &'t str)> {
    let whole = found.get(1)?;
    let name = whole.as_str().trim_start_matches(['_', '-']);
    Some((whole.end() - name.len(), name))
}

/// The lower-case name when it holds a credential, and whether it is a plural.
fn credential(before: &str, name: &str, suffix: &str) -> Option<(String, bool)> {
    let family = name.to_ascii_lowercase();
    let singular = suffix.strip_prefix(['s', 'S']).filter(|rest| !rest.starts_with(|c: char| c.is_ascii_lowercase()));
    let next = next_word(singular.unwrap_or(suffix));
    if listed(DESCRIBES, next) || (family.ends_with("key") && next.eq_ignore_ascii_case("id")) {
        return None;
    }
    let ends = suffix.is_empty() || suffix.starts_with(|c: char| c == '_' || c == '-' || c.is_ascii_digit());
    let holds = match family.as_str() {
        "pass" => ends,
        "key" => ends && !last_word(before).is_empty() && !listed(PLAIN_KEYS, last_word(before)),
        // The shell's own `PWD` and `OLDPWD` are folders.
        "pwd" => name != "PWD" || !listed(&["", "old"], last_word(before)),
        _ => true,
    };
    holds.then_some((family, singular.is_some()))
}

/// The last word of `sort_`, `dataSort`, `DATA_SORT_`, ….
fn last_word(before: &str) -> &str {
    let text = before.trim_end_matches(['_', '-']);
    let word = &text[text.trim_end_matches(|c: char| c.is_ascii_alphanumeric()).len()..];
    if !word.ends_with(|c: char| c.is_ascii_lowercase()) {
        return word;
    }
    word.rfind(|c: char| c.is_ascii_uppercase()).map_or(word, |at| &word[at..])
}

/// Where the assigned value stands, when it looks like a literal credential.
fn literal(text: &str, found: &Captures) -> Option<Range<usize>> {
    let start = found.get(0)?.end();
    let (name_at, name) = name_of(found)?;
    let (suffix, close, sep, gap) = (&found[2], &found[3], &found[4], &found[5]);
    let before = &text[..name_at];
    let (family, plural) = credential(before, name, suffix)?;
    let flag = is_flag(before);
    // `--password value` is the only form without a separator.
    if sep.is_empty() && !(flag && !close.is_empty() && close.trim().is_empty()) {
        return None;
    }
    let password = family.starts_with("pass") || family == "pwd";
    let generic = family == "key";
    let upper = !name.bytes().any(|b| b.is_ascii_lowercase());
    let tight = sep == "=" && gap.is_empty() && close.is_empty();
    let is_path = |v: &str| {
        (family == "pwd" || family.ends_with("key"))
            && (v.starts_with("~/")
                || v.starts_with("./")
                || v.starts_with("../")
                || (v.starts_with('/') && !has_digit(v)))
    };
    let rest = &text[start..];

    if let Some((value, quote)) = quoted(rest) {
        let v = &rest[value.clone()];
        // In `print("token: ", x)` the quote after the separator ends a string.
        let ends = v.is_empty() || v.starts_with([' ', ',', ')', ';', '.', ']', '}']);
        if ends && (start > PROBE_BYTES || text[..start].matches(quote).count() % 2 == 1) {
            return None;
        }
        let secret = if placeholder(v) || listed(NOT_VALUES, v) || v.eq_ignore_ascii_case(&family) || is_path(v) {
            false
        } else if v.bytes().all(|b| b.is_ascii_digit()) {
            password || (v.len() >= 8 && !generic)
        } else if generic {
            (upper && (tight || (has_digit(v) && v.len() >= 8))) || opaque(v)
        } else if (family == "token" || (family.ends_with("key") && !family.starts_with("private"))) && !has_digit(v) {
            let lower = v.to_ascii_lowercase();
            !(v.contains(char::is_whitespace) || lower.contains("token") || lower.contains("key"))
        } else {
            true
        };
        return secret.then(|| start + value.start..start + value.end);
    }

    let mut window = rest.len().min(PROBE_BYTES);
    while !rest.is_char_boundary(window) {
        window -= 1;
    }
    let raw = &rest[..value_end(&rest[..window])];
    let v = raw.trim_end_matches(TRAILING);
    let env = tight && upper;
    // `Password=…` between the `;` of a connection string or the `&` of a form.
    let field = tight
        && (before
            .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || "_.-".contains(c))
            .ends_with([';', '&', '?', '\'', '"'])
            || raw.find([';', '&']).is_some_and(|at| raw[at + 1..].contains('=')));
    let starts_line = before.len() <= PROBE_BYTES && LEAD.is_match(before);
    let after = rest[raw.len()..].trim();
    let mut to_end = false;
    let secret = if placeholder(v) || listed(NOT_VALUES, v) {
        false
    } else if family.starts_with("account") && sep == "=" {
        true
    } else if is_path(v) {
        false
    } else if v.bytes().all(|b| b.is_ascii_digit() || b".,:_%~-/".contains(&b)) {
        password && !plural && v.len() >= 4 && v.bytes().all(|b| b.is_ascii_digit())
    } else if raw.ends_with("()") || raw.ends_with(['(', '[']) || (!env && CALL.is_match(raw)) {
        false
    } else if sep.is_empty() {
        !v.starts_with('-') && (has_digit(v) || v.len() >= 8)
    } else if (flag && sep == "=") || (env && !plural) || (password && field) {
        true
    } else if PATH.is_match(v) {
        password && has_digit(v)
    } else if (password || family == "secret")
        && !plural
        && sep == ":"
        && !gap.is_empty()
        && close.trim().is_empty()
        && !after.is_empty()
        && starts_line
        && !after.ends_with([',', ';', '{', '(', '[', '\\'])
        && ![" ? ", "||", "??", "&&", "=>"].iter().any(|code| rest.contains(code))
    {
        // `password: a b c` as YAML and compacted JSON write it.
        to_end = true;
        true
    } else if (sep == ":" && !gap.is_empty() || tight)
        && !plural
        && raw.len() == v.len()
        && after.is_empty()
        && starts_line
    {
        // A whole `name: value` or `name=value` line is configuration, unless the value is a type or another name.
        let class = v.starts_with(|c: char| c.is_ascii_uppercase()) && v.bytes().all(|b| b.is_ascii_alphabetic());
        has_digit(v) || !(class || v.to_ascii_lowercase().contains(&family))
    } else if password {
        has_digit(v) || v.char_indices().any(|(i, c)| i > 0 && i + 1 < v.len() && "!@#^~%+".contains(c))
    } else {
        opaque(v)
    };
    if !secret {
        return None;
    }
    let whole = if to_end { rest.trim_end().len() } else { rest[..value_end(rest)].trim_end_matches(TRAILING).len() };
    Some(start..start + whole)
}

/// Punctuation after an unquoted value that belongs to the line around it.
const TRAILING: [char; 6] = [',', ';', ')', '}', ']', '\\'];

fn value_end(rest: &str) -> usize {
    rest.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`')).unwrap_or(rest.len())
}

/// The inside of the string literal `rest` starts with, and its quote. A string the line cuts off runs to the end.
fn quoted(rest: &str) -> Option<(Range<usize>, char)> {
    let bytes = rest.as_bytes();
    let prefix = bytes.iter().take(2).take_while(|b| b"bBrRuUfF".contains(b)).count();
    let escapes = bytes[prefix..].iter().take_while(|b| **b == b'\\').count();
    let at = prefix + escapes;
    let quote = *bytes.get(at).filter(|b| b"\"'`".contains(b))?;
    let triple = escapes == 0 && bytes[at..].starts_with(&[quote; 3]);
    let start = at + if triple { 3 } else { 1 };
    let end = if escapes > 0 || triple {
        rest[start..].find(&rest[prefix..start]).map(|i| start + i)
    } else {
        let mut escaped = false;
        bytes[start..]
            .iter()
            .position(|b| {
                let ends = *b == quote && !escaped;
                escaped = *b == b'\\' && !escaped;
                ends
            })
            .map(|i| start + i)
    };
    Some((start..end.unwrap_or(rest.len()), quote as char))
}

/// The first word of `_count`, `Count`, `COUNT_MAX`, `.count`, ….
fn next_word(suffix: &str) -> &str {
    let word = suffix.trim_start_matches(['_', '-', '.']);
    let bytes = word.as_bytes();
    let caps = bytes.len() > 1 && bytes[..2].iter().all(u8::is_ascii_uppercase);
    let len = bytes
        .iter()
        .enumerate()
        .take_while(|(i, b)| b.is_ascii_lowercase() || (b.is_ascii_uppercase() && (*i == 0 || caps)))
        .count();
    &word[..len]
}

fn is_flag(before: &str) -> bool {
    let head = before.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    before[head.len()..].starts_with("--")
}

fn has_digit(v: &str) -> bool {
    v.bytes().any(|b| b.is_ascii_digit())
}

fn listed(words: &[&str], v: &str) -> bool {
    words.iter().any(|word| word.eq_ignore_ascii_case(v))
}

fn in_prose(v: &str) -> bool {
    let word = v.trim_matches(|c: char| !c.is_alphanumeric());
    listed(PROSE, word) || listed(NOT_VALUES, word) || listed(DESCRIBES, word)
}

/// A variable, a template slot or an already masked value.
fn placeholder(v: &str) -> bool {
    v.is_empty()
        || v.starts_with(['{', '<', '…'])
        || v.starts_with("#{")
        || v.starts_with("%(")
        || (v.starts_with('%') && v.len() == 2)
        || v.strip_prefix('$').is_some_and(|rest| {
            rest.starts_with(['{', '(']) || rest.chars().all(|c| c.is_ascii_alphanumeric() || "_.:".contains(c))
        })
        || v.bytes().all(|b| b"*xX.-_#".contains(&b))
}

/// Random-looking, unlike `sha256_digest` or `accessTokenV2`.
fn opaque(v: &str) -> bool {
    if v.len() >= 32 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)) {
        return true;
    }
    let digits = v.bytes().filter(u8::is_ascii_digit).count();
    let switches = v
        .as_bytes()
        .windows(2)
        .filter(|w| {
            (w[0].is_ascii_digit() && w[1].is_ascii_alphabetic())
                || (w[0].is_ascii_alphabetic() && w[1].is_ascii_digit())
        })
        .count();
    v.len() >= 8 && v.bytes().any(|b| b.is_ascii_alphabetic()) && (digits >= 4 || switches >= 2)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A line and the credential in it. Issued tokens are split so that secret scanners leave this file alone.
    pub(crate) const SECRETS: &[(&str, &str)] = &[
        ("aws_access_key_id = AKIAIOSFODNN7EXAMPLE", "AKIAIOSFODNN7EXAMPLE"),
        (
            "aws_secret_access_key = wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        ),
        (concat!("remote: gh", "p_0123456789abcdefghijABCDEFGHIJ012345 ok"), "0123456789abcdefghijABCDEFGHIJ012345"),
        (
            concat!(r#"log("\ngh"#, r#"o_0123456789abcdefghijABCDEFGHIJ012345")"#),
            "0123456789abcdefghijABCDEFGHIJ012345",
        ),
        (concat!("clone with gl", "pat-abcdefghij0123456789"), "abcdefghij0123456789"),
        (concat!("slack xo", "xb-123456789012-abcdefghijkl"), "123456789012-abcdefghijkl"),
        (concat!("maps?key=AI", "zaSyA0123456789abcdefghijklmnopqrstuvw"), "SyA0123456789abcdefghijklmnopqrstuvw"),
        (concat!("using s", "k-proj-abcdefghijklmnop1234"), "abcdefghijklmnop1234"),
        ("jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl end", "c2lnbmF0dXJl"),
        ("Authorization: Basic dXNlcjpodW50ZXIy", "dXNlcjpodW50ZXIy"),
        ("curl -H 'Authorization: Bearer abcdefghijklmnop' https://api.test/v1", "abcdefghijklmnop"),
        (r#"  "Authorization": "Bearer q1w2e3r4","#, "q1w2e3r4"),
        (r#"Authorization: Digest username="bob", response="6629fae49393a053""#, "6629fae49393a053"),
        ("sent bearer 9f8e7d6c5b4a", "9f8e7d6c5b4a"),
        ("DATABASE_URL=postgres://app:s3cr3t-pw@db.local:5432/app", "s3cr3t-pw"),
        ("redis://:p@ss@cache:6379", "p@ss"),
        ("password: hunter2", "hunter2"),
        ("config.yml:12:    password: swordfish", "swordfish"),
        ("DB_PASSWORD=swordfish", "swordfish"),
        ("export API_TOKEN=plainwords", "plainwords"),
        (r#"  "password": "correct horse","#, "correct horse"),
        ("client_secret='0a1b2c3d'", "0a1b2c3d"),
        (r#"const API_KEY: &str = "zx81-spectrum";"#, "zx81-spectrum"),
        (r#"{\"token\":\"abc123\",\"user\":\"bob\"}"#, "abc123"),
        ("mysql --password swordfish -u root", "swordfish"),
        ("run --api-key=zxcvbnm --verbose", "zxcvbnm"),
        (r#"connect(user="bob", passwd="sword\"fish")"#, "fish"),
        (r#"private_key: "MIIEvQ""#, "MIIEvQ"),
        ("GET /cb?token=a1b2c3d4e5&password=hunter2", "hunter2"),
        (concat!("STRIPE_KEY=sk", "_live_51Habcdefghij"), "51Habcdefghij"),
        ("SIGNAL_KEY=swordfish", "swordfish"),
        ("  STRIPE_KEY: zebra-crossing", "zebra-crossing"),
        ("curl -u bob:swordfish https://api.test/v1", "swordfish"),
        (r#"curl --user "bob:correct horse" https://api.test"#, "correct horse"),
        ("mysql -uroot -pswordfish app", "swordfish"),
        ("MYSQL_PWD=swordfish mysqldump app", "swordfish"),
        ("machine github.com login bob password swordfish", "swordfish"),
        ("  password swordfish", "swordfish"),
        ("Cookie: session=cafebabe; theme=\"dark\"; id=feedface", "feedface"),
        ("curl -H 'Cookie: session=cafebabe' https://api.test", "cafebabe"),
        ("Set-Cookie: sid=cafebabe; Path=/; HttpOnly", "cafebabe"),
        ("AccountName=acme;AccountKey=/bWFya2V0;EndpointSuffix=core", "bWFya2V0"),
        ("Server=db;User Id=sa;Password=swordfish;Encrypt=yes", "swordfish"),
        ("https://acme.blob.test/c?sv=2024&sig=pY3zQ%2Bx9wLk1", "pY3zQ"),
        ("password: correct horse battery staple", "battery"),
        ("Log in as bob, the password is swordfish.", "swordfish"),
        ("the password for bob is hunter2", "hunter2"),
    ];

    #[test]
    fn masks_credentials_and_keeps_the_names() {
        for (line, secret) in SECRETS {
            let masked = redact(line);
            assert!(!masked.contains(secret), "{line} -> {masked}");
            assert!(masked.contains(MASK), "{line} -> {masked}");
        }
        assert_eq!(redact("password: hunter2"), "password: ***");
        assert_eq!(redact(r#"  "password": "correct horse","#), r#"  "password": "***","#);
        assert_eq!(redact("postgres://app:pw@db/app"), "postgres://app:***@db/app");
        assert_eq!(redact("mysql --password swordfish -u root"), "mysql --password *** -u root");
        assert_eq!(redact("Authorization: Bearer q1w2e3r4"), "Authorization: Bearer ***");
        assert_eq!(redact(r#"{\"token\":\"abc123\",\"n\":1}"#), r#"{\"token\":\"***\",\"n\":1}"#);
    }

    #[test]
    fn leaves_code_that_only_names_credentials() {
        for line in [
            "token = get_token()",
            "password: str",
            "tokens: 1200",
            "MAX_TOKENS=4096",
            "max_tokens=4096, temperature=0.2",
            "def login(user: str, password: str) -> None:",
            "    password: Option<String>,",
            "let token = self.tokens.next();",
            "if token == other_token {",
            "secret: process.env.CLIENT_SECRET",
            "password = request.form[\"password\"]",
            "token = sha256_digest",
            "Authorization: Bearer ${TOKEN}",
            "headers[\"Authorization\"] = f\"Bearer {token}\"",
            "postgres://user:${DB_PASSWORD}@db/app",
            "tokenizer: \"o200k_base\"",
            "token_type: \"bearer1\"",
            "import { tokenize } from './token'",
            "print(\"password: \", pw1)",
            "println!(\"token: {}\", token);",
            ".sk-loading-indicator-wide { color: red }",
            "the --password flag",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "日本語 token の説明",
            "PWD=/Users/bob/app",
            "primary_key: user_name",
            "SORT_KEY = \"created\"",
            "SSH_KEY=~/.ssh/deploy",
            "raise KeyError(name)",
            "docker run -u 1000:1000 -p 3306:3306 mysql",
            "the password is required",
            "if token is not None:",
            "password: string (optional)",
            "password: user.password || other",
            "cookie = request.cookies",
        ] {
            assert!(matches!(redact(line), Cow::Borrowed(_)), "{line} -> {}", redact(line));
        }
    }

    #[test]
    fn masks_table_cells_under_credential_names() {
        let compacted =
            "users:\n  (3 rows) user|password|age\n  bob|hunter2|4\n  \"a|b\"|swordfish|\n  eve|x|y|z\nbob|plain|5";
        assert_eq!(
            redact_text(compacted),
            "users:\n  (3 rows) user|password|age\n  bob|***|4\n  \"a|b\"|***|\n  ***\nbob|plain|5"
        );
        assert_eq!(redact_text("(2 rows)\nuser|token\nbob|swordfish"), "(2 rows)\nuser|token\nbob|***");
        assert_eq!(
            redact_text("user,password,role\nbob,\"a,b\",x\nbob,a,b,x\n\"q\nr\",s,t\nbob,,x\ndone\nbob,c,x"),
            "user,password,role\nbob,***,x\n***\n***\n***\nbob,,x\ndone\nbob,c,x"
        );
        assert_eq!(
            redact_text("1:User name,Secret access key\n2:bob,swordfish"),
            "1:User name,Secret access key\n2:bob,***"
        );
        assert_eq!(
            redact_text(" user | password \n------+------\n bob  | swordfish"),
            " user | password \n------+------\n bob  | ***"
        );
        for text in ["(2 rows) id|max_tokens\n1|4096\n2|8192", "    user, password,\n    a, b,"] {
            assert!(matches!(redact_text(text), Cow::Borrowed(_)), "{}", redact_text(text));
        }
    }

    #[test]
    fn strips_terminal_sequences() {
        assert_eq!(
            strip_escapes("\x1b[01;31m\x1b[Kpassword\x1b[0m: x\x1b]8;;http://a\x07y\x1b]8;;\x1b\\"),
            "password: xy"
        );
        assert!(matches!(strip_escapes("plain é"), Cow::Borrowed(_)));
    }

    #[test]
    fn masks_every_row_of_a_private_key() {
        let row = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj";
        let text =
            format!("a\n-----BEGIN RSA PRIVATE KEY-----\n{row}\nshortTail==\n-----END RSA PRIVATE KEY-----\nword");
        assert_eq!(
            redact_text(&text),
            "a\n-----BEGIN RSA PRIVATE KEY-----\n***\n***\n-----END RSA PRIVATE KEY-----\nword"
        );
        assert_eq!(redact(&format!("  12:{row}")), "  12:***");
        let inline = format!(r#"key = "-----BEGIN PRIVATE KEY-----\n{row}\nshortTail==\n-----END PRIVATE KEY-----""#);
        let masked = redact(&inline);
        assert!(!masked.contains("MIIE") && !masked.contains("shortTail"), "{masked}");
    }
}
