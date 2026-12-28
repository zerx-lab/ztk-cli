//! Port of `shape/command.ts`: what a shell command prints, judged from its text.

mod glob;

use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use super::lines::js_regex;
use crate::platform::slashes;
use crate::text::{is_js_space, trim, trim_start};

const SOURCE_EXTENSIONS: &[&str] = &[
    "py", "pyi", "js", "jsx", "ts", "tsx", "mts", "cts", "mjs", "cjs", "rs", "go", "java", "kt", "c", "cc", "cpp", "h",
    "hpp", "cu", "cuh", "m", "mm", "cs", "rb", "php", "scala", "swift", "lua", "luau", "vue", "svelte", "qml", "css",
    "sh", "bash", "zsh", "fish", "cmake",
];

const DOC_EXTENSIONS: &[&str] = &["md", "mdx", "rst", "txt"];

/// Extensions of files agents print as data: records, logs, reports, tool outputs.
const DATA_EXTENSIONS: &[&str] = &[
    "json", "jsonl", "ndjson", "csv", "tsv", "txt", "log", "out", "xml", "edb", "gct", "cls", "rnk", "gmt", "tab",
    "dat",
];

/// `SOURCE_PATH`
pub fn is_source_path(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, extension)| SOURCE_EXTENSIONS.contains(&extension))
}

/// `DOC_FILE`
pub fn is_doc_file(path: &str) -> bool {
    let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
    name.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty()
            && stem.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
            && has_extension(DOC_EXTENSIONS, extension)
    })
}

/// `DATA_EXT`
pub fn is_data_path(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, extension)| has_extension(DATA_EXTENSIONS, extension))
}

fn has_extension(extensions: &[&str], extension: &str) -> bool {
    extensions.iter().any(|known| known.eq_ignore_ascii_case(extension))
}

/// Segments split on `;`, `&&`, `||` and newlines outside quotes; pipes stay inside a segment.
pub fn segments(command: &str) -> Vec<String> {
    split_segments(command).into_iter().map(str::to_owned).collect()
}

fn split_segments(command: &str) -> Vec<&str> {
    let bytes = command.as_bytes();
    let mut out = Vec::new();
    let mut quote = None;
    let mut start = 0;
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if let Some(open) = quote {
            if b == open {
                quote = None;
            } else if b == b'\\' && open == b'"' {
                i += 1;
            }
        } else {
            match b {
                b'\'' | b'"' => quote = Some(b),
                b'\\' => i += 1,
                b';' | b'\n' => {
                    out.push(trim(&command[start..i]));
                    start = i + 1;
                }
                b'&' | b'|' if bytes.get(i + 1) == Some(&b) => {
                    out.push(trim(&command[start..i]));
                    i += 1;
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    out.push(trim(&command[start..]));
    out
}

/// The segments that do more than change directory.
fn working_segments(command: &str) -> Vec<&str> {
    let mut segments = split_segments(command);
    segments.retain(|segment| !segment.is_empty() && !CD.is_match(segment));
    segments
}

static CD: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^cd\s+(\S+)\s*$"));

/// A segment that prints file contents; `cat >` and `cat <<` write.
fn is_read_segment(segment: &str) -> bool {
    static READER: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^(?:cat|sed\s+-n|head|tail|nl|less|more|bat)\b"));
    READER.find(segment).is_some_and(|reader| {
        let rest = trim_start(&segment[reader.end()..]);
        !rest.starts_with('>') && !rest.starts_with("<<")
    })
}

/// Some segment prints file contents (`cd x; ls; cat a.py`).
pub fn prints_files(command: &str) -> bool {
    split_segments(command).into_iter().any(is_read_segment)
}

/// Any token of the command is a source path or glob.
pub fn names_source(command: &str) -> bool {
    command
        .split(|c: char| {
            is_js_space(c) || matches!(c, ';' | '|' | '&' | '<' | '>' | '(' | ')' | '\'' | '"' | '`' | '=')
        })
        .any(is_source_path)
}

/// Every file-printing segment names only data files, e.g. `head -80 /results/EXP_A.log`.
pub fn reads_only_data(command: &str) -> bool {
    let mut reads = split_segments(command).into_iter().filter(|segment| is_read_segment(segment)).peekable();
    reads.peek().is_some()
        && reads.all(|segment| {
            let before_pipe = segment.split(['|', '<', '>']).next().unwrap_or_default();
            let mut paths = shell_words(before_pipe)
                .skip(1)
                .map(unquote)
                .filter(|word| !word.is_empty() && !word.starts_with('-') && !is_line_spec(word))
                .peekable();
            paths.peek().is_some() && paths.all(is_data_path)
        })
}

fn shell_words(segment: &str) -> impl Iterator<Item = &str> {
    segment.split(is_js_space).filter(|word| !word.is_empty())
}

/// `N`, `Np`, `N,M` or `N,Mp`.
fn is_line_spec(word: &str) -> bool {
    line_pair(word.strip_suffix('p').unwrap_or(word)).is_some()
}

/// `N,M`, or `N` for both.
fn line_pair(text: &str) -> Option<(usize, usize)> {
    let (from, to) = text.split_once(',').unwrap_or((text, text));
    Some((line_number(from)?, line_number(to)?))
}

/// A number too large to hold is past every file's end.
fn line_number(digits: &str) -> Option<usize> {
    let valid = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    valid.then(|| digits.parse().unwrap_or(usize::MAX))
}

/// A segment runs tests or lint, and none prints source, docs or diffs (logs and bare `head -N`/`tail -N` are fine).
pub fn is_test_run(command: &str) -> bool {
    /// The runner is the command word, after env vars, `npx`, `uv run`, `python -m`, ….
    static TEST: LazyLock<Regex> = LazyLock::new(|| {
        js_regex(concat!(
            r"^(?:\w+=\S*\s+)*",
            r"(?:(?:npx|bunx|pnpm(?:\s+exec)?|yarn|uv\s+run(?:\s+--?[\w-]+(?:[=\s][\w.@/-]+)?)*|poetry\s+run|python3?\s+-m|(?:\S*/)?\.bin/|\S*/bin/)\s*)*",
            r"(?:pytest|py\.test|vitest|jest|mocha|tox|nox|eslint|ruff|mypy|tsc|biome|playwright\s+test|python3?\s+\S*runtests\.py",
            r"|(?:npm|pnpm|yarn|bun)\s+(?:run\s+)?(?:test|lint|typecheck|typescript|test[:-][\w:-]+)",
            r"|cargo\s+(?:test|clippy)|go\s+test|make\s+(?:test|lint|check))\b",
        ))
    });
    static PRINT: LazyLock<Regex> = LazyLock::new(|| {
        js_regex(r"^(?:cat|nl|sed\s+-n|head|tail|grep|rg|git\s+(?:diff|show)|python3?\s+-\s*<<|python3?\s+-c)\b")
    });
    static LOG: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\.(?:log|txt|out)\b"));
    static BARE_CUT: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^(?:head|tail)\s+-n?\s*\d+\s*$"));

    let segments = working_segments(command);
    segments.iter().any(|segment| TEST.is_match(segment))
        && !segments
            .iter()
            .any(|segment| PRINT.is_match(segment) && !LOG.is_match(segment) && !BARE_CUT.is_match(segment))
}

/// The command runs a program of the agent's own (heredoc, interpreter).
pub fn runs_program(command: &str) -> bool {
    static PROGRAM: LazyLock<Regex> =
        LazyLock::new(|| js_regex(r#"<<-?\s*['"]?\w+|(?:^|[;&|\n]\s*)(?:python3?|node|perl|Rscript|ruby|julia)\b"#));
    PROGRAM.is_match(command)
}

/// The command runs a coding agent whose printed report is its whole answer.
pub fn runs_agent(command: &str) -> bool {
    static AGENT: LazyLock<Regex> = LazyLock::new(|| {
        js_regex(concat!(
            r"^(?:\w+=\S*\s+)*(?:(?:omp|claude)\b[^|]*\s(?:-p|--print)\b|codex\s+exec\b",
            r"|bun\s+(?:run\s+)?\S*cli\.ts\b[^|]*\s(?:-p|--print)\b)",
        ))
    });
    split_segments(command).into_iter().any(|segment| AGENT.is_match(segment))
}

/// Every segment but `cd` searches or lists files (`rg`, `grep`, `git grep`, `fd`, `find`).
pub fn is_search(command: &str) -> bool {
    static SEARCH: LazyLock<Regex> =
        LazyLock::new(|| js_regex(r"^(?:\w+=\S*\s+)*(?:rg|e?grep|fgrep|ag|git\s+grep|fd|find)\b"));
    let segments = working_segments(command);
    !segments.is_empty() && segments.iter().all(|segment| SEARCH.is_match(segment))
}

/// Whether the call pages back text that omp saved (`local://N.log`). The engine recognises our own archive itself.
pub fn is_page_back(command: &str) -> bool {
    static SPILL: LazyLock<Regex> = LazyLock::new(|| js_regex(r"(?i-u:local)://\d+\.(?i-u:log)(?:[^\w.-]|$)"));
    command.contains("local://") && SPILL.is_match(command)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReadTarget {
    /// The path or glob as written.
    pub arg: String,
    /// Printed with `cat -n` / `nl -ba` line-number prefixes.
    pub numbered: bool,
    /// `cd` arguments of earlier segments, in order.
    pub cds: Vec<String>,
    /// 1-based inclusive, in sed order; `None` for the whole file.
    pub ranges: Option<Vec<(usize, usize)>>,
}

fn unquote(word: &str) -> &str {
    let word = word.strip_prefix(['\'', '"']).unwrap_or(word);
    word.strip_suffix(['\'', '"']).unwrap_or(word)
}

/// The ranges of a `sed -n` script made only of `A,Bp` and `Np`.
fn sed_ranges(script: &str) -> Option<Vec<(usize, usize)>> {
    let ranges = unquote(script)
        .split(';')
        .filter(|part| !part.is_empty())
        .map(|part| line_pair(part.strip_suffix('p')?))
        .collect::<Option<Vec<_>>>()?;
    (!ranges.is_empty()).then_some(ranges)
}

/// The files each segment prints: `sed -n 'A,Bp' F`, `head [-n] N F`, `cat -n F | sed -n …`, `nl -ba F | sed -n …`,
/// `cat F | head N`, `cat F | sed -n …`, and whole reads `cat|nl|bat|more|less [-flags] F…`.
pub fn read_targets(command: &str) -> Vec<ReadTarget> {
    static SED: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^sed\s+-n\s+(\S+)\s+(\S+)$"));
    static HEAD: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^head\s+(?:-n\s*)?-?(\d+)\s+(\S+)$"));
    static NUMBERED_SED: LazyLock<Regex> =
        LazyLock::new(|| js_regex(r"^(?:nl\s+-ba|cat\s+-n)\s+(\S+)\s*\|\s*sed\s+-n\s+(\S+)$"));
    static CAT_HEAD: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^cat\s+(\S+)\s*\|\s*head\s+(?:-n\s*)?-?(\d+)$"));
    static CAT_SED: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^cat\s+(\S+)\s*\|\s*sed\s+-n\s+(\S+)$"));
    static WHOLE: LazyLock<Regex> =
        LazyLock::new(|| js_regex(r"^(?:cat|nl|bat|more|less)(?:\s+-[A-Za-z]+)*\s+[^|<>]+$"));
    static NL_ALL: LazyLock<Regex> = LazyLock::new(|| js_regex(r"-ba\b|-b\s+a\b"));

    fn pair<'a>(form: &Regex, segment: &'a str) -> Option<(&'a str, &'a str)> {
        let (_, [first, second]) = form.captures(segment)?.extract();
        Some((first, second))
    }

    let mut cds: Vec<String> = Vec::new();
    let mut targets = Vec::new();
    for segment in split_segments(command) {
        if let Some(cd) = CD.captures(segment) {
            cds.push(unquote(&cd[1]).to_owned());
            continue;
        }
        let head = |count: &str| line_number(count).map(|count| vec![(1, count)]);
        let part = if let Some((script, file)) = pair(&SED, segment) {
            Some((file, false, sed_ranges(script)))
        } else if let Some((count, file)) = pair(&HEAD, segment) {
            Some((file, false, head(count)))
        } else if let Some((file, script)) = pair(&NUMBERED_SED, segment) {
            Some((file, true, sed_ranges(script)))
        } else if let Some((file, count)) = pair(&CAT_HEAD, segment) {
            Some((file, false, head(count)))
        } else if let Some((file, script)) = pair(&CAT_SED, segment) {
            Some((file, false, sed_ranges(script)))
        } else {
            None
        };
        if let Some((file, numbered, ranges)) = part {
            // A sed script of anything but line ranges prints nothing that can be placed.
            if ranges.is_some() {
                targets.push(ReadTarget { arg: unquote(file).to_owned(), numbered, cds: cds.clone(), ranges });
            }
            continue;
        }
        if !WHOLE.is_match(segment) {
            continue;
        }
        let is_nl = shell_words(segment).next() == Some("nl");
        if is_nl && !NL_ALL.is_match(segment) {
            continue;
        }
        let numbered = is_nl
            || shell_words(segment)
                .find_map(|word| word.strip_prefix('-'))
                .is_some_and(|flags| flags.bytes().take_while(u8::is_ascii_alphabetic).any(|b| b == b'n'));
        for word in shell_words(segment).skip(1).filter(|word| !word.starts_with('-')) {
            targets.push(ReadTarget { arg: unquote(word).to_owned(), numbered, cds: cds.clone(), ranges: None });
        }
    }
    targets
}

/// The real paths of the files `target` prints, after its `cd`s, globs expanded in shell order. Missing files and
/// directories are left out.
pub fn resolve_target(target: &ReadTarget, cwd: &Path) -> Vec<PathBuf> {
    let cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut dir = slashes(&cwd.to_string_lossy()).into_owned();
    for cd in &target.cds {
        dir = resolve(&dir, &expand_home(cd));
    }
    let arg = expand_home(&target.arg);
    let names = match arg.find(['*', '?', '[']) {
        None => vec![arg.into_owned()],
        Some(at) => {
            let (base, pattern) = match arg[..at].rfind('/') {
                Some(0) => ("/", &arg[1..]),
                Some(slash) => (&arg[..slash], &arg[slash + 1..]),
                None => (".", &arg[..]),
            };
            let Ok(hits) = glob::scan(Path::new(&resolve(&dir, base)), pattern) else {
                return Vec::new();
            };
            let mut names: Vec<String> = hits
                .into_iter()
                .map(|hit| if base == "." { hit } else { normalize(&format!("{base}/{hit}")) })
                .collect();
            names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            names
        }
    };
    names.iter().filter_map(|name| fs::canonicalize(resolve(&dir, name)).ok()).filter(|path| path.is_file()).collect()
}

fn expand_home(path: &str) -> Cow<'_, str> {
    let home = match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => std::env::home_dir().map(|home| (home, rest)),
        _ => None,
    };
    match home {
        Some((home, rest)) => {
            let mut path = normalize(&format!("{}{rest}", slashes(&home.to_string_lossy())));
            // A glob's trailing slash changes what it matches.
            if rest.ends_with('/') && !path.ends_with('/') {
                path.push('/');
            }
            path.into()
        }
        None => path.into(),
    }
}

/// Node's `path.resolve(dir, path)` for an absolute `dir`: `..` is resolved in the text, not through symlinks.
fn resolve(dir: &str, path: &str) -> String {
    // `/x` has no drive, so it is not absolute on Windows.
    let is_absolute = path.starts_with('/') || Path::new(path).is_absolute();
    if is_absolute { normalize(path) } else { normalize(&format!("{dir}/{path}")) }
}

fn normalize(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|&last| last != "..") => {
                parts.pop();
            }
            ".." if absolute => {}
            _ => parts.push(part),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_owned()
    } else {
        joined
    }
}

/// The file's lines; a trailing newline does not add one. `None` when it can't be read.
pub fn file_lines(abs: &Path) -> Option<Vec<String>> {
    let text = decode(fs::read(abs).ok()?);
    Some(text.strip_suffix('\n').unwrap_or(&text).split('\n').map(str::to_owned).collect())
}

/// Text as `Bun.file().text()` decodes it: a byte order mark is dropped, and one of UTF-16LE switches to it.
fn decode(bytes: Vec<u8>) -> String {
    if let Some(utf16) = bytes.strip_prefix(b"\xff\xfe") {
        let units: Vec<u16> = utf16.as_chunks::<2>().0.iter().map(|unit| u16::from_le_bytes(*unit)).collect();
        return String::from_utf16_lossy(&units);
    }
    let mut text =
        String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    if text.starts_with('\u{feff}') {
        text.drain(..'\u{feff}'.len_utf8());
    }
    text
}
