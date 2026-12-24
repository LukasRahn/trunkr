//! File paths in a line of terminal output, so a pane can link them and a click opens the file in
//! the Files panel (#848; Electron's `src/shared/terminal-paths.ts` at 1d9af70f). No file system:
//! whether a candidate is REAL (exists, is a file, inside the workspace) is the resolver's call
//! (`workspace_files::terminal_path_resolver`).
//!
//! Terminal output is untrusted text. Everything here only NARROWS what is checked; the boundary is
//! the resolver's lexical containment, before any file system call. A candidate is:
//! - absolute (`C:\x\y.ts`, `C:/x/y.ts`, `/etc/hosts`), home (`~/x`), explicitly relative (`./x`,
//!   `../x`). A bare absolute needs two named segments or an extension: Claude Code prints its slash
//!   commands (`/model`) all day;
//! - relative with a separator (`src/main/foo.ts`), or a bare name (`package.json`), with a file
//!   extension that has a letter in it: that keeps out prose (`and/or`, `1/2`), IPs and versions;
//! - with `:line`, `:line:col` or tsc's `(line,col)` read off the end; trailing sentence
//!   punctuation and a leading `@` (Claude Code's file mentions) are not part of it;
//! - with spaces only inside quotes whose marks stand at a word boundary;
//! - NEVER part of a URL (every `scheme://…` span is claimed first), NEVER a UNC or device path
//!   (`\\server\share\x`, `\\?\C:\x`, `//host/x`): a stat there is an SMB connect, with an NTLM
//!   handshake, to a host the output chose.
//!
//! Offsets and lengths are UTF-16 units, as Electron and its editor count them: the text is scanned
//! unit by unit like a JavaScript regex without the `u` flag, so every rule answers as Electron's.
//! A token never ends inside a surrogate pair (only ASCII ends one).

use crate::js::js_space;

/// A path as printed, without position suffix, quotes and trailing punctuation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalPath {
    pub path: String,
    /// 1-based, when the output named one.
    pub line: Option<u32>,
    /// 1-based, only together with `line`.
    pub col: Option<u32>,
}

/// A candidate in a scanned line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalPathMatch {
    pub path: String,
    pub line: Option<u32>,
    pub col: Option<u32>,
    /// `[start, end)` in UTF-16 units: the text to underline, position suffix included.
    pub start: usize,
    pub end: usize,
}

/// At most this many candidates per scanned line go to the resolver.
pub const MAX_PATH_CANDIDATES: usize = 32;
/// Longer strings (UTF-16 units) are never paths worth linking.
pub const MAX_TERMINAL_PATH_LEN: usize = 1024;
/// Deeper paths are never linked (the resolver refuses them before any file system call).
pub const MAX_TERMINAL_PATH_SEGMENTS: usize = 64;
/// How long a single path click waits before it opens: the second press of a double-click lands
/// inside this and cancels it. Below Windows' double-click time (500 ms), so it still feels instant.
pub const PATH_OPEN_DELAY_MS: u64 = 350;

const QUOTES: [u16; 3] = [b'"' as u16, b'\'' as u16, b'`' as u16];

fn is(u: u16, set: &str) -> bool {
    u < 0x80 && set.as_bytes().contains(&(u as u8))
}

fn space(u: u16) -> bool {
    char::from_u32(u32::from(u)).is_some_and(js_space)
}

fn digit(u: u16) -> bool {
    (u16::from(b'0')..=u16::from(b'9')).contains(&u)
}

fn letter(u: u16) -> bool {
    u < 0x80 && (u as u8).is_ascii_alphabetic()
}

/// `URL_RE`, `/[A-Za-z][A-Za-z0-9+.-]{0,31}:\/\/[^\s"'`<>]*/g`: every match, left to right. The
/// scheme is capped, so a long alphanumeric run costs linear time, not a rescan from each position.
fn urls(t: &[u16]) -> Vec<(usize, usize)> {
    let scheme = |u: u16| letter(u) || digit(u) || is(u, "+.-");
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() {
        if letter(t[i]) {
            let mut j = i + 1;
            while j < t.len() && j - i - 1 < 31 && scheme(t[j]) {
                j += 1;
            }
            if t.get(j..j + 3) == Some(&[58, 47, 47]) {
                let mut end = j + 3;
                while end < t.len() && !space(t[end]) && !is(t[end], "\"'`<>") {
                    end += 1;
                }
                out.push((i, end));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// `TOKEN_RE`, `/[^\s"'`<>|(){}[\],;=]+(?:\(\d{1,7}(?:,\s?\d{1,7})?\))?/g`: every match.
fn tokens(t: &[u16]) -> Vec<(usize, usize)> {
    let token = |u: u16| !space(u) && !is(u, "\"'`<>|(){}[],;=");
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() {
        if !token(t[i]) {
            i += 1;
            continue;
        }
        let mut end = i;
        while end < t.len() && token(t[end]) {
            end += 1;
        }
        end += paren_suffix(&t[end..]).unwrap_or(0);
        out.push((i, end));
        i = end;
    }
    out
}

/// A run of 1 to 7 ASCII digits at the start of `t`: its length.
fn digits_ahead(t: &[u16]) -> Option<usize> {
    let n = t.iter().take_while(|&&u| digit(u)).count();
    (1..=7).contains(&n).then_some(n)
}

/// `\(\d{1,7}(?:,\s?\d{1,7})?\)` at the start of `t`: its length.
fn paren_suffix(t: &[u16]) -> Option<usize> {
    if t.first() != Some(&40) {
        return None;
    }
    let mut at = 1 + digits_ahead(&t[1..])?;
    if t.get(at) == Some(&44) {
        let mut after = at + 1;
        if t.get(after).is_some_and(|&u| space(u)) {
            after += 1;
        }
        if let Some(n) = digits_ahead(&t[after..]) {
            at = after + n;
        }
    }
    (t.get(at) == Some(&41)).then_some(at + 1)
}

fn number(t: &[u16]) -> u32 {
    t.iter().fold(0, |n, &u| n * 10 + u32::from(u - 48))
}

/// A run of 1 to 7 ASCII digits ending at `end` (exclusive): where it starts. The run is whole:
/// what stands before it is no digit.
fn digits_behind(t: &[u16], end: usize) -> Option<usize> {
    let n = t[..end].iter().rev().take_while(|&&u| digit(u)).count();
    (1..=7).contains(&n).then_some(end - n)
}

/// The position suffix at the end of `body`, `/:(\d{1,7})(?::(\d{1,7}))?$/` first, else
/// `/\((\d{1,7})(?:,\s?(\d{1,7}))?\)$/`, at the leftmost start that reaches the end, as `exec`
/// finds it: (where it starts, line, col).
fn position(body: &[u16]) -> Option<(usize, u32, Option<u32>)> {
    let colon = || {
        let d2 = digits_behind(body, body.len())?;
        let c2 = d2.checked_sub(1).filter(|&c| body[c] == 58)?;
        let two = digits_behind(body, c2).and_then(|d1| {
            let c1 = d1.checked_sub(1).filter(|&c| body[c] == 58)?;
            Some((c1, number(&body[d1..c2]), Some(number(&body[d2..]))))
        });
        Some(two.unwrap_or((c2, number(&body[d2..]), None)))
    };
    let paren = || {
        let close = body.len().checked_sub(1).filter(|&c| body[c] == 41)?;
        let last = digits_behind(body, close)?;
        let before = last.checked_sub(1)?;
        if body[before] == 40 {
            return Some((before, number(&body[last..close]), None));
        }
        // `,` and at most one space between the two numbers.
        let comma = if space(body[before]) { before.checked_sub(1)? } else { before };
        if body[comma] != 44 {
            return None;
        }
        let first = digits_behind(body, comma)?;
        let open = first.checked_sub(1).filter(|&o| body[o] == 40)?;
        Some((open, number(&body[first..comma]), Some(number(&body[last..close]))))
    };
    colon().or_else(paren)
}

struct Parsed {
    path: Vec<u16>,
    line: Option<u32>,
    col: Option<u32>,
    /// Where the path starts in the token (1 when a leading `@` was dropped).
    offset: usize,
    /// The linked text's length: path and position suffix, no trailing punctuation.
    length: usize,
}

fn parse_token(raw: &[u16]) -> Option<Parsed> {
    let (mut body, offset) = match raw {
        [64, rest @ ..] if !rest.is_empty() => (rest, 1),
        _ => (raw, 0),
    };
    // Sentence punctuation after a path is not part of it; a path that IS `.`/`..` (or ends in a
    // `/..` segment) keeps its dots, and the base-name check refuses it anyway.
    while let Some((&last, rest)) = body.split_last() {
        if !is(last, ".,;:!?") || ends_in_dots(body) {
            break;
        }
        body = rest;
    }
    let (path, line, col) = match position(body) {
        Some((at, line, col)) => (&body[..at], Some(line), col),
        None => (body, None, None),
    };
    if !is_path_like(path) {
        return None;
    }
    let line = line.filter(|&l| l >= 1);
    let col = col.filter(|&c| c >= 1 && line.is_some());
    Some(Parsed { path: path.to_vec(), line, col, offset, length: body.len() })
}

/// `/(^|[\\/])\.\.?$/`: the text ends in a `.` or `..` segment.
fn ends_in_dots(t: &[u16]) -> bool {
    let dots = t.iter().rev().take_while(|&&u| u == 46).count();
    (dots == 1 || dots == 2) && (dots == t.len() || is(t[t.len() - dots - 1], "\\/"))
}

fn is_path_like(p: &[u16]) -> bool {
    if p.is_empty() || p.len() > MAX_TERMINAL_PATH_LEN {
        return false;
    }
    // Control characters; globs, redirections and quotes are never part of a path worth opening.
    if p.iter().any(|&u| u < 0x20 || u == 0x7f || is(u, "*?\"<>|")) {
        return false;
    }
    // UNC, `\\?\` / `\\.\` device namespaces and `//host`: never sent on.
    if p.len() >= 2 && is(p[0], "\\/") && is(p[1], "\\/") {
        return false;
    }
    let drive = p.len() >= 3 && letter(p[0]) && p[1] == 58 && is(p[2], "\\/");
    // Any other colon is a scheme (`mailto:`), a drive-relative `C:x` or an NTFS stream.
    if p[if drive { 2 } else { 0 }..].contains(&58) {
        return false;
    }
    let parts: Vec<&[u16]> = p.split(|&u| is(u, "\\/")).collect();
    let base = parts[parts.len() - 1];
    // A trailing separator names a folder; only files are linked.
    if base.is_empty() || base == [46] || base == [46, 46] {
        return false;
    }
    if drive || p[0] == 47 {
        let named = parts[1..].iter().filter(|s| !s.is_empty()).count();
        return named >= 2 || has_file_extension(base);
    }
    // `~/`, `./` or `../` (either separator).
    let explicit = ["~", ".", ".."].iter().any(|lead| {
        let lead: Vec<u16> = lead.encode_utf16().collect();
        p.starts_with(&lead) && p.get(lead.len()).is_some_and(|&s| is(s, "\\/"))
    });
    explicit || has_file_extension(base)
}

fn has_file_extension(base: &[u16]) -> bool {
    let Some(dot) = base.iter().rposition(|&u| u == 46) else { return false };
    let ext = &base[dot + 1..];
    (1..=16).contains(&ext.len())
        && ext.iter().all(|&u| letter(u) || digit(u) || is(u, "_-"))
        && ext.iter().any(|&u| letter(u))
}

/// One token, already cut out of its line and without its quotes, as a path and position; `None`
/// when it is not path-like.
pub fn parse_terminal_path(text: &str) -> Option<TerminalPath> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let p = parse_token(&units)?;
    Some(TerminalPath { path: String::from_utf16_lossy(&p.path), line: p.line, col: p.col })
}

/// Every path-looking candidate in `text`, in order (by start, the longer first). Candidates may
/// OVERLAP (a quoted name with a space and the plain token inside it): which is real is only known
/// after the resolver's check, so the caller keeps the verified ones and then applies
/// [`pick_non_overlapping`].
pub fn find_terminal_paths(text: &str) -> Vec<TerminalPathMatch> {
    let t: Vec<u16> = text.encode_utf16().collect();
    let urls = urls(&t);
    // The spans come sorted and disjoint: only the last one starting before `e` can overlap.
    let in_url = |s: usize, e: usize| {
        let before = urls.partition_point(|&(start, _)| start < e);
        before > 0 && urls[before - 1].1 > s
    };
    let mut out: Vec<TerminalPathMatch> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |token_start: usize, token: &[u16]| {
        let Some(p) = parse_token(token) else { return };
        let start = token_start + p.offset;
        let end = start + p.length;
        if in_url(start, end) || !seen.insert((start, end)) {
            return;
        }
        let path = String::from_utf16_lossy(&p.path);
        out.push(TerminalPathMatch { path, line: p.line, col: p.col, start, end });
    };
    // Quoted spans first, the only way a path with a space in it is found. Linear: a quote that
    // finds no closing one makes every later opening of it hopeless too, so it is not searched again.
    let before_quote = |u: u16| space(u) || is(u, "([{=:,");
    let after_quote = |u: u16| space(u) || is(u, ")]},.;:!?");
    let mut unclosable = [false; 3];
    let mut i = 0;
    while i < t.len() {
        let q = t[i];
        let Some(k) = QUOTES.iter().position(|&x| x == q) else {
            i += 1;
            continue;
        };
        if unclosable[k] || (i > 0 && !before_quote(t[i - 1])) {
            i += 1;
            continue;
        }
        let next = |from: usize| t[from..].iter().position(|&u| u == q).map(|at| from + at);
        let mut j = next(i + 1);
        while let Some(at) = j {
            if at + 1 >= t.len() || after_quote(t[at + 1]) {
                break;
            }
            j = next(at + 1);
        }
        let Some(j) = j else {
            unclosable[k] = true;
            i += 1;
            continue;
        };
        if j - i - 1 <= MAX_TERMINAL_PATH_LEN {
            push(i + 1, &t[i + 1..j]);
        }
        i = j + 1;
    }
    for (s, e) in tokens(&t) {
        if e - s <= MAX_TERMINAL_PATH_LEN + 20 {
            push(s, &t[s..e]);
        }
    }
    out.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
    out.truncate(MAX_PATH_CANDIDATES);
    out
}

/// Longest first, then left to right: every match that overlaps one already kept goes. For the
/// VERIFIED matches, so a quoted "my file.ts" that exists wins over the `file.ts` inside it, and a
/// quoted string that is no file leaves the real path inside it linked.
pub fn pick_non_overlapping(matches: &[TerminalPathMatch]) -> Vec<TerminalPathMatch> {
    let mut by_length: Vec<&TerminalPathMatch> = matches.iter().collect();
    by_length.sort_by(|a, b| (b.end - b.start).cmp(&(a.end - a.start)).then(a.start.cmp(&b.start)));
    let mut kept: Vec<TerminalPathMatch> = Vec::new();
    for m in by_length {
        if !kept.iter().any(|k| m.start < k.end && m.end > k.start) {
            kept.push(m.clone());
        }
    }
    kept.sort_by_key(|m| m.start);
    kept
}

/// Whether a click on a verified path link opens it. `clicks` is the click count, `click_local`
/// whether that click stays with the app (no mouse-tracking program took it, or the modifier kept
/// it), `has_selection` the selection at mouse-up: a double-click (copying the path) and a drag
/// inside it open nothing.
pub fn should_open_path_click(
    button: u8,
    clicks: u32,
    click_local: bool,
    has_selection: bool,
) -> bool {
    // Right is paste, middle is the platform's.
    button == 0 && clicks <= 1 && !has_selection && click_local
}

/// The hover tooltip on a path link. While a program owns the mouse the link needs the force
/// modifier, the one right-click paste uses too, and the hint names it.
pub fn path_link_hint(plain_click_opens: bool, mac: bool) -> &'static str {
    match (plain_click_opens, mac) {
        (true, _) => "Open in Files",
        (false, true) => "Option+click: open in Files",
        (false, false) => "Shift+click: open in Files",
    }
}

/// Where `line` and `col` (1-based) sit in `text`: the caret offset (UTF-16 units) and the 0-based
/// index of its line. Out of range clamps to the last line or the line's end, so a stale line
/// number from old output still lands somewhere sensible. Only `\n` ends a line: the editor holds
/// LF only.
pub fn text_position(text: &str, line: u32, col: u32) -> (usize, usize) {
    let t: Vec<u16> = text.encode_utf16().collect();
    let want = line.max(1) as usize - 1;
    let newline = |from: usize| t[from..].iter().position(|&u| u == 10).map(|at| from + at);
    let (mut start, mut index) = (0, 0);
    while index < want {
        let Some(nl) = newline(start) else { break };
        start = nl + 1;
        index += 1;
    }
    let line_end = newline(start).unwrap_or(t.len());
    ((start + col.max(1) as usize - 1).min(line_end), index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<(String, Option<u32>, Option<u32>)> {
        find_terminal_paths(text).into_iter().map(|m| (m.path, m.line, m.col)).collect()
    }

    fn one(
        path: &str,
        line: Option<u32>,
        col: Option<u32>,
    ) -> Vec<(String, Option<u32>, Option<u32>)> {
        vec![(path.into(), line, col)]
    }

    #[test]
    fn absolute_home_relative_and_bare_names_with_a_real_extension() {
        assert_eq!(found("see C:\\x\\y.ts now"), one("C:\\x\\y.ts", None, None));
        assert_eq!(found("/etc/hosts"), one("/etc/hosts", None, None));
        assert_eq!(found("~/notes"), one("~/notes", None, None));
        assert_eq!(found("./Makefile"), one("./Makefile", None, None));
        assert_eq!(found("../a/b"), one("../a/b", None, None));
        assert_eq!(found("..\\b"), one("..\\b", None, None));
        // Without a separator after it, `~` makes nothing a path; an extension would.
        assert!(found("~b").is_empty());
        assert_eq!(found("package.json"), one("package.json", None, None));
        // Prose, slash commands, IPs and versions are not.
        for text in ["and/or", "km/h", "1/2", "/model", "10.0.0.1", "0.52.0", "src/Makefile"] {
            assert!(found(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn positions_punctuation_and_mentions_come_off() {
        assert_eq!(found("src/a.ts:12:5,"), one("src/a.ts", Some(12), Some(5)));
        assert_eq!(found("src/a.ts(3,4)"), one("src/a.ts", Some(3), Some(4)));
        assert_eq!(found("src/a.ts(3, 4)."), one("src/a.ts", Some(3), Some(4)));
        assert_eq!(found("@src/a.ts"), one("src/a.ts", None, None));
        assert_eq!(found("src/a.ts:0"), one("src/a.ts", None, None));
        // Eight digits are no line number, and the colon then sinks the path.
        assert!(found("src/a.ts:12345678").is_empty());
        let m = &find_terminal_paths("x @src/a.ts:7!")[0];
        assert_eq!((m.start, m.end), (3, 13));
    }

    #[test]
    fn urls_unc_and_device_paths_are_never_candidates() {
        assert!(found("https://host/src/foo.ts").is_empty());
        assert!(found("file:///C:/x/y.ts").is_empty());
        for text in
            ["\\\\server\\share\\x.ts", "\\\\?\\C:\\x.ts", "//host/x.ts", "C:x.ts", "a.txt:s"]
        {
            assert!(found(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn spaces_only_inside_quotes_at_a_word_boundary() {
        let m = find_terminal_paths("open \"my file.ts\" now");
        let paths: Vec<&str> = m.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(paths, ["my file.ts", "file.ts"]);
        assert_eq!(pick_non_overlapping(&m)[0].path, "my file.ts");
        assert!(found("x\"my file.ts\"y").iter().all(|(p, ..)| p != "my file.ts"));
    }

    #[test]
    fn offsets_are_utf16_units_and_an_emoji_is_never_split() {
        let m = &find_terminal_paths("\u{1f600} src/\u{1f600}.ts")[0];
        assert_eq!(m.path, "src/\u{1f600}.ts");
        assert_eq!((m.start, m.end), (3, 12)); // two units per emoji
    }

    #[test]
    fn of_two_overlapping_matches_the_longer_and_then_the_left_one_stays() {
        let m = |start, end| TerminalPathMatch {
            path: String::new(),
            line: None,
            col: None,
            start,
            end,
        };
        let picked = pick_non_overlapping(&[m(2, 6), m(0, 4), m(7, 12), m(20, 22)]);
        let spans: Vec<(usize, usize)> = picked.iter().map(|m| (m.start, m.end)).collect();
        assert_eq!(spans, [(0, 4), (7, 12), (20, 22)]);
    }

    #[test]
    fn clicks_hints_and_positions() {
        assert!(should_open_path_click(0, 1, true, false));
        assert!(!should_open_path_click(2, 1, true, false));
        assert!(!should_open_path_click(0, 2, true, false));
        assert!(!should_open_path_click(0, 1, true, true));
        assert!(!should_open_path_click(0, 1, false, false));
        assert_eq!(path_link_hint(true, false), "Open in Files");
        assert_eq!(path_link_hint(false, true), "Option+click: open in Files");
        assert_eq!(text_position("ab\ncd\nef", 2, 2), (4, 1));
        assert_eq!(text_position("ab\ncd", 9, 9), (5, 1));
        assert_eq!(text_position("ab", 0, 0), (0, 0));
    }
}
