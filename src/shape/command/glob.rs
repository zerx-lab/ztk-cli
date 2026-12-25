//! `Bun.Glob(pattern).scan({ onlyFiles: true })`: names starting with a dot need a pattern that does too, and a
//! symlink is followed only where the pattern names it in full.

use std::collections::BTreeSet;
use std::path::Path;
use std::{fs, io};

/// A longer pattern names no path, and could nest braces past the stack.
const MAX_PATTERN: usize = 4_096;

enum Part<'a> {
    /// `.` or `..`
    Dots(&'a str),
    /// `**`
    Deep,
    Literal(&'a str),
    Glob {
        negated: bool,
        dot: bool,
        tokens: Vec<Token>,
    },
}

enum Token {
    Char(char),
    Any,
    Star,
    Class { negated: bool, ranges: Vec<(char, char)> },
    Alternatives(Vec<Vec<Token>>),
}

/// The files under `root` that `pattern` matches, relative to it. Fails when a directory on the way can't be read.
pub(super) fn scan(root: &Path, pattern: &str) -> io::Result<BTreeSet<String>> {
    let mut hits = BTreeSet::new();
    let parts: Vec<Part> = pattern.split('/').filter(|part| !part.is_empty()).map(part).collect();
    if parts.is_empty() || pattern.len() > MAX_PATTERN || !allows_end(&parts, pattern) {
        return Ok(hits);
    }
    walk(&parts, root, "", &[0], &mut hits)?;
    Ok(hits)
}

/// Bun matches files against a pattern with a trailing slash only in these two shapes.
fn allows_end(parts: &[Part], pattern: &str) -> bool {
    if !pattern.ends_with('/') {
        return true;
    }
    let after_deep = parts.len() > 1 && matches!(parts[parts.len() - 2], Part::Deep);
    let direct = matches!(parts.last(), Some(Part::Literal(_))) && !parts.iter().any(|part| matches!(part, Part::Deep));
    !pattern.ends_with("//") && (after_deep || direct)
}

fn part(raw: &str) -> Part<'_> {
    match raw {
        "." | ".." => Part::Dots(raw),
        "**" => Part::Deep,
        _ if !raw.starts_with('!') && !raw.contains(['*', '?', '[', '{']) => Part::Literal(raw),
        _ => {
            let body = raw.trim_start_matches('!');
            let chars: Vec<char> = body.chars().collect();
            Part::Glob { negated: (raw.len() - body.len()) % 2 == 1, dot: raw.starts_with('.'), tokens: tokens(&chars) }
        }
    }
}

fn tokens(pattern: &[char]) -> Vec<Token> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(&c) = pattern.get(i) {
        let (token, next) = match c {
            '\\' => (Token::Char(pattern.get(i + 1).map_or('\\', |&c| unescape(c))), i + 2),
            '*' => (Token::Star, i + 1),
            '?' => (Token::Any, i + 1),
            // Unclosed brackets and braces stand for themselves.
            '[' => class(pattern, i).unwrap_or((Token::Char(c), i + 1)),
            '{' => match alternatives(pattern, i) {
                Some((parts, end)) => (Token::Alternatives(parts.into_iter().map(tokens).collect()), end),
                None => (Token::Char(c), i + 1),
            },
            _ => (Token::Char(c), i + 1),
        };
        out.push(token);
        i = next;
    }
    out
}

fn unescape(c: char) -> char {
    match c {
        'b' => '\u{8}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        _ => c,
    }
}

/// The class opening at `open`, and the index after its end.
fn class(pattern: &[char], open: usize) -> Option<(Token, usize)> {
    fn member(pattern: &[char], i: &mut usize) -> Option<char> {
        let mut c = *pattern.get(*i)?;
        *i += 1;
        if c == '\\' {
            c = unescape(*pattern.get(*i)?);
            *i += 1;
        }
        Some(c)
    }
    let mut i = open + 1;
    let negated = matches!(pattern.get(i), Some('!' | '^'));
    if negated {
        i += 1;
    }
    // A `]` in first place is a member.
    let first = i;
    let mut ranges = Vec::new();
    while i == first || *pattern.get(i)? != ']' {
        let low = member(pattern, &mut i)?;
        let mut high = low;
        if pattern.get(i) == Some(&'-') && pattern.get(i + 1).is_some_and(|&c| c != ']') {
            i += 1;
            high = member(pattern, &mut i)?;
        }
        ranges.push((low, high));
    }
    Some((Token::Class { negated, ranges }, i + 1))
}

/// The comma-separated patterns of the brace group opening at `open`, and the index after its end.
fn alternatives(pattern: &[char], open: usize) -> Option<(Vec<&[char]>, usize)> {
    let mut parts = Vec::new();
    let mut depth = 0;
    let mut start = open + 1;
    let mut i = open;
    while let Some(c) = pattern.get(i) {
        match c {
            '\\' => i += 1,
            '[' => {
                if let Some((_, end)) = class(pattern, i) {
                    i = end - 1;
                }
            }
            '{' => depth += 1,
            ',' if depth == 1 => {
                parts.push(&pattern[start..i]);
                start = i + 1;
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    parts.push(&pattern[start..i]);
                    return Some((parts, i + 1));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The positions of `name` that `tokens` can reach from the positions set in `at`.
fn advance(tokens: &[Token], name: &[char], mut at: Vec<bool>) -> Vec<bool> {
    for token in tokens {
        let mut next = vec![false; at.len()];
        match token {
            Token::Alternatives(alternatives) => {
                for alternative in alternatives {
                    for (to, reached) in next.iter_mut().zip(advance(alternative, name, at.clone())) {
                        *to |= reached;
                    }
                }
            }
            Token::Star => {
                let mut open = false;
                for (to, &from) in next.iter_mut().zip(&at) {
                    open |= from;
                    *to = open;
                }
            }
            Token::Char(_) | Token::Any | Token::Class { .. } => {
                for (i, c) in name.iter().enumerate() {
                    next[i + 1] = at[i]
                        && match token {
                            Token::Char(wanted) => wanted == c,
                            Token::Class { negated, ranges } => {
                                ranges.iter().any(|(low, high)| low <= c && c <= high) != *negated
                            }
                            _ => true,
                        };
                }
            }
        }
        at = next;
    }
    at
}

fn matches_name(part: &Part, name: &str) -> bool {
    match part {
        Part::Literal(literal) => *literal == name,
        Part::Glob { negated, dot, tokens } => {
            if name.starts_with('.') && !dot {
                return false;
            }
            let chars: Vec<char> = name.chars().collect();
            let mut at = vec![false; chars.len() + 1];
            at[0] = true;
            advance(tokens, &chars, at)[chars.len()] != *negated
        }
        Part::Dots(_) | Part::Deep => false,
    }
}

fn is_missing(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory)
}

/// Matches the entries of `dir` against the parts whose indexes are in `entered`.
fn walk(parts: &[Part], dir: &Path, rel: &str, entered: &[usize], hits: &mut BTreeSet<String>) -> io::Result<()> {
    // Bun opens a directory even to look up one name, so an unreadable one fails either way.
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if is_missing(&error) => return Ok(()),
        Err(error) => return Err(error),
    };
    let last = parts.len() - 1;
    let mut active = Vec::new();
    for &start in entered {
        let name = match &parts[start] {
            Part::Dots(name) => {
                // Bun never resolves dots below `**`.
                if parts[..start].iter().any(|part| matches!(part, Part::Deep)) {
                    continue;
                }
                *name
            }
            Part::Literal(name) => *name,
            Part::Deep | Part::Glob { .. } => {
                // `**` also stands for no directory at all, so the part after it applies here too.
                for (i, part) in parts.iter().enumerate().skip(start) {
                    if !active.contains(&i) {
                        active.push(i);
                    }
                    if !matches!(part, Part::Deep) {
                        break;
                    }
                }
                continue;
            }
        };
        let path = dir.join(name);
        if start < last {
            walk(parts, &path, &format!("{rel}{name}/"), &[start + 1], hits)?;
            continue;
        }
        match fs::metadata(&path) {
            Ok(meta) if meta.is_file() => {
                hits.insert(format!("{rel}{name}"));
            }
            Err(error) if !is_missing(&error) => return Err(error),
            _ => {}
        }
    }
    if active.is_empty() {
        return Ok(());
    }
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str().filter(|_| kind.is_file() || kind.is_dir()) else {
            continue;
        };
        let mut hit = false;
        let mut next = Vec::new();
        for &i in &active {
            let to = if matches!(parts[i], Part::Deep) {
                if name.starts_with('.') {
                    continue;
                }
                i
            } else if matches_name(&parts[i], name) {
                i + 1
            } else {
                continue;
            };
            if kind.is_file() {
                hit |= i == last;
            } else if to <= last && !next.contains(&to) {
                next.push(to);
            }
        }
        if hit {
            hits.insert(format!("{rel}{name}"));
        }
        if !next.is_empty() {
            walk(parts, &entry.path(), &format!("{rel}{name}/"), &next, hits)?;
        }
    }
    Ok(())
}
