//! JavaScript string semantics. omp measures and slices strings in UTF-16 units; every length limit of the port must too.

/// `s.length`.
pub fn len16(s: &str) -> usize {
    if s.is_ascii() { s.len() } else { s.chars().map(char::len_utf16).sum() }
}

/// Byte offset of UTF-16 unit `at`, clamped to the end. An offset inside a surrogate pair moves before the character.
pub fn byte_at16(s: &str, at: usize) -> usize {
    if s.is_ascii() {
        return at.min(s.len());
    }
    let mut units = 0;
    for (i, c) in s.char_indices() {
        units += c.len_utf16();
        if units > at {
            return i;
        }
    }
    s.len()
}

/// `s.slice(from, to)` for `from <= to`, both counted from the start. A character that either end splits is left out.
pub fn slice16(s: &str, from: usize, to: usize) -> &str {
    let mut start = byte_at16(s, from);
    if !s.is_ascii() && from > 0 && byte_at16(s, from - 1) == start {
        start += s[start..].chars().next().map_or(0, char::len_utf8);
    }
    &s[start..byte_at16(s, to).max(start)]
}

/// What `\s` and `trim()` treat as blank: Unicode White_Space plus the byte order mark, minus U+0085.
pub fn is_js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

pub fn trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}

pub fn trim_start(s: &str) -> &str {
    s.trim_start_matches(is_js_space)
}

pub fn trim_end(s: &str) -> &str {
    s.trim_end_matches(is_js_space)
}

pub fn is_blank(s: &str) -> bool {
    s.chars().all(is_js_space)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_cuts_in_utf16_units() {
        assert_eq!((len16("abc"), len16("中文"), len16("a😀b")), (3, 2, 4));
        assert_eq!(slice16("a😀b", 1, 3), "😀");
        assert_eq!(slice16("a😀b", 0, 2), "a");
        assert_eq!((slice16("a😀b", 2, 4), slice16("a😀b", 2, 2), slice16("a😀", 9, 9)), ("b", "", ""));
        assert_eq!(slice16("中文字", 1, 9), "文字");
        assert_eq!(trim("\u{feff}\u{a0} x\u{3000}\n"), "x");
    }
}
