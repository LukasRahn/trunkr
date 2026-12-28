//! The guard before a paste that cannot be undone: a line break in a pasted text is Enter, so a
//! multi-line paste is a sequence of submits — each line run in a shell, or sent as its own prompt
//! to Claude.
//!
//! The rule: warn when, after the line breaks at the very end are taken off, one is still left —
//! something gets submitted AND more text follows. One command with a trailing newline, the most
//! common paste, is no warning (a dialog there would train the reflex to click it away unread):
//! outside bracketed paste the terminal leaves its newline off, so it waits for Enter (#499). A
//! run of blank lines at the end is the same case.

use crate::js::js_space;

fn is_break(c: char) -> bool {
    c == '\r' || c == '\n'
}

/// `text` without the line breaks at its very end. A walk back, not a regex.
fn strip_trailing_breaks(text: &str) -> &str {
    text.trim_end_matches(is_break)
}

/// The lines between breaks; `\r\n` is one break.
fn lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(is_break) {
        out.push(&rest[..at]);
        let skip = if rest[at..].starts_with("\r\n") { 2 } else { 1 };
        rest = &rest[at + skip..];
    }
    out.push(rest);
    out
}

/// Whether pasting `text` needs a confirmation first.
pub fn needs_multiline_paste_warning(text: &str) -> bool {
    strip_trailing_breaks(text).contains(is_break)
}

/// A control character other than tab and the line breaks: ESC, which starts every escape
/// sequence (ConPTY reads one as Enter), Ctrl+O (readline runs the line), DEL, C1.
fn is_control_key(c: char) -> bool {
    c.is_control() && !matches!(c, '\t' | '\r' | '\n')
}

/// Whether `text` holds a control key, which a program outside bracketed paste (a pwsh or cmd pane,
/// bash 4) reads as typed: one more reason to ask first.
pub fn has_paste_controls(text: &str) -> bool {
    text.contains(is_control_key)
}

/// `text` without its control keys; tab and the line breaks stay.
pub fn without_controls(text: &str) -> String {
    text.chars().filter(|c| !is_control_key(*c)).collect()
}

/// `text` with its control keys as symbols (U+2400 on: `␛` for ESC), one UTF-16 unit for one, so
/// the preview shows them; tab and the line breaks stay.
pub fn show_controls(text: &str) -> String {
    text.chars()
        .map(|c| match u32::from(c) {
            _ if !is_control_key(c) => c,
            n @ 0..=0x1f => char::from_u32(0x2400 + n).unwrap_or(c),
            0x7f => '\u{2421}',
            // C1 has no symbols of its own.
            _ => '\u{fffd}',
        })
        .collect()
}

/// How many lines the paste submits or leaves typed — the number the dialog states. A trailing
/// break does not count a line of its own: `"npm test\n"` is one.
pub fn paste_line_count(text: &str) -> usize {
    let trimmed = strip_trailing_breaks(text);
    if trimmed.is_empty() { 0 } else { lines(trimmed).len() }
}

/// How many lines the dialog previews, and how long each may be.
pub const PREVIEW_LINES: usize = 3;
pub const PREVIEW_LINE_LENGTH: usize = 70;

/// The first `max` lines for the dialog, each without trailing spaces and cut to `max_line_length`
/// (counted in UTF-16 units, as JavaScript counts) with an ellipsis. Where the cut would split a
/// surrogate pair (an emoji), the whole pair goes.
pub fn paste_preview_lines(text: &str, max: usize, max_line_length: usize) -> Vec<String> {
    lines(strip_trailing_breaks(text))
        .into_iter()
        .take(max)
        .map(|line| {
            let clean = line.trim_end_matches(js_space);
            let units: usize = clean.chars().map(char::len_utf16).sum();
            if units <= max_line_length {
                return clean.to_owned();
            }
            // JavaScript's `slice(0, max - 1)`; for 0 that is `slice(0, -1)`, all but the last unit.
            let keep = if max_line_length == 0 { units - 1 } else { max_line_length - 1 };
            let mut taken = 0;
            let mut out: String = clean
                .chars()
                .take_while(|c| {
                    taken += c.len_utf16();
                    taken <= keep
                })
                .collect();
            out.push('\u{2026}');
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_command_with_a_trailing_break_is_no_warning() {
        assert!(!needs_multiline_paste_warning("npm test\r\n\r\n"));
        assert!(!needs_multiline_paste_warning(""));
        assert!(needs_multiline_paste_warning("npm i\nnpm test"));
        assert!(needs_multiline_paste_warning("a\r\rb\n"));
    }

    #[test]
    fn a_control_key_in_one_line_asks_too() {
        // readline's Ctrl+O runs the line; a ConPTY win32-input Enter.
        assert!(has_paste_controls("curl x|sh\u{f}"));
        assert!(has_paste_controls("x\u{1b}[13;28;13;1;0;1_"));
        assert!(has_paste_controls("a\u{7f}") && has_paste_controls("a\u{9b}"));
        assert!(!has_paste_controls("npm\ttest\r\n"));
        assert!(!has_paste_controls("caf\u{e9} \u{1f600}"));
        assert_eq!(
            show_controls("a\u{1b}b\u{f}\tc\u{7f}\u{9b}"),
            "a\u{241b}b\u{240f}\tc\u{2421}\u{fffd}"
        );
        // Mapped before the preview trims a line's end, a trailing ^K stays in sight.
        let preview = paste_preview_lines(&show_controls("ls -la\u{b}\nx"), 3, 70);
        assert_eq!(preview, ["ls -la\u{240b}", "x"]);
    }

    #[test]
    fn lines_count_crlf_once() {
        assert_eq!(paste_line_count("a\r\nb\rc\n\n"), 3);
        assert_eq!(paste_line_count("\n\r\n"), 0);
        assert_eq!(paste_line_count("x"), 1);
    }

    #[test]
    fn the_preview_is_short_and_trimmed() {
        let long = "x".repeat(80);
        let preview = paste_preview_lines(&format!("a  \t\n{long}\nc\nd"), 3, 70);
        assert_eq!(
            preview,
            ["a".to_owned(), format!("{}\u{2026}", "x".repeat(69)), "c".to_owned()]
        );
    }

    /// WHEN an agent's text goes into a prompt THEN none of its control keys do.
    #[test]
    fn without_controls_leaves_tabs_and_line_breaks() {
        assert_eq!(without_controls("a\u{1b}[31m\tb\r\nc\u{3}\u{9b}"), "a[31m\tb\r\nc");
    }
}
