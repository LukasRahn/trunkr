//! Find in a file's text (the Files editor's find bar, Electron's `computeFindMatches`, `runFind`
//! and `stepFind` in `files-panel.ts`): every match of the query, without regard to case, and
//! which one is current. Offsets are byte offsets into the UTF-8 text.

use std::ops::Range;

/// Every match of `needle` in `hay`, left to right and not overlapping, without regard to case
/// (a JavaScript `RegExp` of the escaped query with the flags `gi`). A match can be longer or
/// shorter in bytes than the query ("ȿ" is 2 bytes, its "Ȿ" 3); "ß" matches only itself, and
/// the Kelvin sign is not "k", as in JavaScript.
pub fn matches(hay: &str, needle: &str) -> Vec<Range<usize>> {
    let needle: Vec<char> = needle.chars().map(fold).collect();
    let mut out = Vec::new();
    let Some(&first) = needle.first() else { return out };
    let mut from = 0;
    while from < hay.len() {
        let rest = &hay[from..];
        // The next place the first character could start.
        let Some(start) = rest.char_indices().find(|&(_, c)| fold(c) == first).map(|(i, _)| i)
        else {
            break;
        };
        let at = from + start;
        let mut chars = hay[at..].char_indices();
        let matched = needle.iter().all(|&want| chars.next().is_some_and(|(_, c)| fold(c) == want));
        if matched {
            let end = chars.next().map_or(hay.len(), |(i, _)| at + i);
            out.push(at..end);
            from = end;
        } else {
            from = at + hay[at..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out
}

/// JavaScript's case folding for a `RegExp` without the `u` flag (`Canonicalize`): the upper case
/// when it is one character, never from outside ASCII into it. That flag-less `RegExp` sees
/// UTF-16 units, so a character outside the BMP (two surrogates) never folds.
fn fold(c: char) -> char {
    if c.len_utf16() > 1 {
        return c;
    }
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) if c.is_ascii() || !u.is_ascii() => u,
        _ => c,
    }
}

/// The match a typed query starts on (`runFind`): the first at or after `from` (the caret), else
/// the first of all.
pub fn first_from(matches: &[Range<usize>], from: usize) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    Some(matches.iter().position(|m| m.start >= from).unwrap_or(0))
}

/// The next (or previous) of `len` matches after `current` (`stepFind`), round the end; with none
/// current, the first (or last).
pub fn step(len: usize, current: Option<usize>, forward: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (current, forward) {
        (None, true) => 0,
        (None, false) => len - 1,
        (Some(i), true) => (i + 1) % len,
        (Some(i), false) => (i + len - 1) % len,
    })
}

/// The count beside the field: "2/5", "0/0" for none, nothing without a query.
pub fn count_label(query: &str, current: Option<usize>, len: usize) -> String {
    if query.is_empty() {
        return String::new();
    }
    format!("{}/{len}", current.map_or(0, |i| i + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_ignore_case_and_do_not_overlap() {
        assert_eq!(matches("Foo foo FOO", "foo"), [0..3, 4..7, 8..11]);
        assert_eq!(matches("aaaa", "aa"), [0..2, 2..4]);
        assert_eq!(matches("abc", ""), []);
        assert_eq!(matches("abc", "abcd"), []);
        // Regex metacharacters are plain text.
        assert_eq!(matches("a.b axb", "a.b"), vec![0..3]);
        // Offsets are bytes, matches of another length included.
        assert_eq!(matches("\u{e4}x \u{c4}X", "\u{e4}x"), [0..3, 4..7]);
        assert_eq!(matches("\u{2c7e}x", "\u{23f}X"), vec![0..4]);
        assert_eq!(matches("\u{212a}elvin", "k"), []);
        // Deseret capital and small letter: two surrogates each to JavaScript, no folding.
        assert_eq!(matches("\u{10400}", "\u{10428}"), []);
        assert_eq!(matches("\u{10428}", "\u{10428}"), vec![0..4]);
        assert_eq!(matches("Stra\u{df}e", "STRASSE"), []);
        assert_eq!(matches("\u{1f600}a\u{1f600}A", "a"), [4..5, 9..10]);
    }

    #[test]
    fn a_query_starts_at_the_caret_and_steps_round() {
        let m = matches("x a a a", "a");
        assert_eq!(first_from(&m, 0), Some(0));
        assert_eq!(first_from(&m, 3), Some(1));
        assert_eq!(first_from(&m, 99), Some(0));
        assert_eq!(first_from(&[], 0), None);
        assert_eq!(step(3, Some(2), true), Some(0));
        assert_eq!(step(3, Some(0), false), Some(2));
        assert_eq!(step(3, None, true), Some(0));
        assert_eq!(step(3, None, false), Some(2));
        assert_eq!(step(0, Some(1), true), None);
        assert_eq!(count_label("a", Some(1), 3), "2/3");
        assert_eq!(count_label("zz", None, 0), "0/0");
        assert_eq!(count_label("", None, 0), "");
    }
}
