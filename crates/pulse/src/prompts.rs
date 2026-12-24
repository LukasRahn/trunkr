//! The prompt library (#355): a folder of Markdown files, one saved prompt each, the `{{name}}`
//! gaps in them, and which way a filled prompt takes into a pane. The files are [`crate::notes`]:
//! the same frontmatter, ids and guards, so a prompt is edited and deleted as a note is.
//!
//! The folder is `<data dir>/prompts`, so a run with `--data-dir` leaves the user's alone. The
//! recent list beside it is this device's habit, as the picker's is.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use manifold_config::atomic::write_atomic;
use manifold_core::js::js_space;
use manifold_core::picker::{fuzzy_filter, push_mru};
use serde_json::json;

use crate::notes::{
    Expect, Note, NoteError, create_note_in_dir, delete_note_in_dir, failed, normalize_slug,
    note_path_in, read_graph_from_dir, read_note_from_dir, strip_frontmatter, write_note_in_dir,
};
use crate::queue::MAX_PROMPT_BYTES;
use crate::send::Route;
use crate::strippable;

/// The gap the clipboard's text fills by itself.
pub const CLIPBOARD: &str = "clipboard";
/// The gap the text selected in the pane fills by itself.
pub const SELECTION: &str = "selection";

const FOLDER: &str = "prompts";
const RECENT_FILE: &str = "prompts-recent.json";

/// A saved prompt. `id` is its file's slug and stays when the title changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub id: String,
    pub title: String,
    pub tags: Vec<String>,
    pub body: String,
}

pub fn library_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(FOLDER)
}

/// Every prompt in `dir`, by file name; a missing folder is an empty library.
// shortcut: each file is read twice and the folder listed per prompt, fine for a small library;
// read the files once if one ever holds hundreds.
pub fn list(dir: &Path) -> Vec<Prompt> {
    let read = |note: Note| {
        let body = text_of(dir, &note.slug)?;
        Some(Prompt { id: note.slug, title: note.title, tags: note.tags, body })
    };
    // A `[[link]]` in a prompt's text makes a ghost in the graph, never a prompt.
    read_graph_from_dir(dir).notes.into_iter().filter(|n| !n.ghost).filter_map(read).collect()
}

/// What the prompt `id` says; `None` when there is no such prompt.
pub fn text_of(dir: &Path, id: &str) -> Option<String> {
    let (markdown, _) = read_note_from_dir(dir, id)?;
    Some(strip_frontmatter(&markdown).trim_matches(js_space).to_owned())
}

/// The prompts for what was typed: a fuzzy match over title and tags, best first. With nothing
/// typed, and among equal matches, the recently used come first. Not over the text: a long prompt
/// holds nearly any letters in order, and every query would match it.
pub fn search(mut prompts: Vec<Prompt>, query: &str, recent: &[String]) -> Vec<Prompt> {
    prompts.sort_by_key(|p| recent.iter().position(|id| *id == p.id).unwrap_or(usize::MAX));
    fuzzy_filter(prompts, query, |p| format!("{} {}", p.title, p.tags.join(" ")))
}

/// Saves a new prompt under `title` and answers its id. Never over another one, and no longer
/// than the queue takes, so a prompt can always go that way.
pub fn create(dir: &Path, title: &str, body: &str) -> Result<String, NoteError> {
    let body = body.trim_matches(js_space);
    if title.trim_matches(js_space).is_empty() {
        return Err(failed("Name the prompt"));
    }
    if body.is_empty() {
        return Err(failed("Nothing to save"));
    }
    if body.len() > MAX_PROMPT_BYTES {
        return Err(failed("That prompt is too long to save"));
    }
    let id = normalize_slug(title);
    if note_path_in(dir, &id).is_some() {
        return Err(failed("A prompt with that name already exists"));
    }
    create_note_in_dir(dir, &id, title, "")?;
    let head = read_note_from_dir(dir, &id).ok_or_else(|| failed("Not saved"));
    let written = head.and_then(|(head, stamp)| {
        write_note_in_dir(dir, &id, &format!("{head}{body}\n"), Expect::Version(stamp))
    });
    if let Err(e) = written {
        // A file with no text would hold the name, and pass for a prompt.
        let _ = delete_note_in_dir(dir, &id);
        return Err(e);
    }
    Ok(id)
}

/// The recently used ids, most recent first; none when the file is missing or junk.
pub fn recent(data_dir: &Path) -> Vec<String> {
    let text = fs::read_to_string(data_dir.join(RECENT_FILE)).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

/// Puts `id` at the front of the recent list. Losing it only costs the order, so a failed write
/// is not an error.
pub fn mark_used(data_dir: &Path, id: &str) {
    let list = push_mru(&recent(data_dir), id);
    let _ = write_atomic(&data_dir.join(RECENT_FILE), json!(list).to_string().as_bytes());
}

enum Piece<'a> {
    Text(&'a str),
    Gap(&'a str),
}

fn is_gap_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// A letter or `_`, then [`is_gap_char`]s. Anything else between braces is text, so `{{ a }}` of
/// another template language goes through as written.
fn is_gap_name(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
}

fn pieces(body: &str) -> Vec<Piece<'_>> {
    let (mut out, mut text, mut at) = (Vec::new(), 0, 0);
    while let Some(open) = body[at..].find("{{").map(|i| at + i) {
        let rest = &body[open + 2..];
        // Up to the first character no name holds, never on to a far `}}`: a file of nothing but
        // `{{` would cost a scan of the rest per pair.
        let len = rest.find(|c| !is_gap_char(c)).unwrap_or(rest.len());
        let name = &rest[..len];
        if rest[len..].starts_with("}}") && is_gap_name(name) {
            out.push(Piece::Text(&body[text..open]));
            out.push(Piece::Gap(name));
            at = open + 2 + len + 2;
            text = at;
        } else {
            // One brace on: `{{{a}}` holds the gap `{{a}}`.
            at = open + 1;
        }
    }
    out.push(Piece::Text(&body[text..]));
    out
}

/// The gaps of `body` that `values` leaves open, each once, in order: what the user is asked for.
/// A value with nothing left in it ([`agent_text`]) counts as none, so an empty clipboard asks
/// instead of sending half a prompt.
pub fn unfilled<'a>(body: &'a str, values: &HashMap<String, String>) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    let gaps = pieces(body).into_iter().filter_map(|piece| match piece {
        Piece::Gap(name) => Some(name),
        Piece::Text(_) => None,
    });
    gaps.filter(|&name| seen.insert(name) && values.get(name).and_then(|v| agent_text(v)).is_none())
        .collect()
}

/// `body` with its gaps filled. One pass: a `{{x}}` inside a value (the clipboard's, say) stays
/// as it is, and a gap without a value too.
pub fn fill(body: &str, values: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(body.len());
    for piece in pieces(body) {
        match piece {
            Piece::Text(text) => out.push_str(text),
            Piece::Gap(name) => match values.get(name) {
                Some(value) => out.push_str(value),
                None => out.push_str(&format!("{{{{{name}}}}}")),
            },
        }
    }
    out
}

/// `text` as it may reach a pane, or `None` when nothing is left. `send::agent_line`'s rule with
/// the line breaks and tabs kept: every other control, bidi and zero-width character goes, since
/// a clipboard can hold anything and an ESC in a terminal is how text would become a command.
pub fn agent_text(text: &str) -> Option<String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text: String =
        text.chars().filter(|&c| matches!(c, '\n' | '\t') || !strippable(c)).collect();
    let text = text.trim_matches(js_space);
    (!text.is_empty()).then(|| text.to_owned())
}

/// How a filled prompt reaches the pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// Through the pane's paste funnel: a shell, or anything else that may run each line, so
    /// several lines ask first unless the user turned that off. No Enter after the last line.
    Paste,
    /// Into the agent's input as one block, for the user's Enter.
    Insert,
    /// Into the agent's input as one block, then Enter.
    Send,
    /// Through the agent's prompt queue, which takes any text.
    Queue,
}

/// Which way a prompt goes. `route` is how a line would reach the pane's agent now, `send` the
/// user's wish for an Enter, and `whole` whether the pane takes the text as one block (bracketed
/// paste, or one line). An Enter only ever goes to an agent at its own prompt: a shell would run
/// the text, and one line of an unbracketed paste would be sent alone.
pub fn delivery(route: Option<Route>, send: bool, whole: bool) -> Delivery {
    match route {
        Some(Route::Queue) => Delivery::Queue,
        Some(Route::Type) if whole && send => Delivery::Send,
        Some(Route::Type) if whole => Delivery::Insert,
        _ => Delivery::Paste,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn values(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn prompt(id: &str, title: &str, tags: &[&str]) -> Prompt {
        let tags = tags.iter().map(|t| t.to_string()).collect();
        Prompt { id: id.into(), title: title.into(), tags, body: String::new() }
    }

    fn ids(prompts: &[Prompt]) -> Vec<&str> {
        prompts.iter().map(|p| p.id.as_str()).collect()
    }

    #[test]
    fn a_file_is_a_prompt_with_its_title_and_text() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("Fix tests.md"), "---\ntitle: Fix it\ntags: [ci]\n---\n\n go\n")
            .unwrap();
        fs::write(dir.path().join("plain.md"), "only text").unwrap();
        fs::write(dir.path().join("linked.md"), "see [[nothing-here]]").unwrap();
        fs::write(dir.path().join("readme.txt"), "not a prompt").unwrap();
        let listed = list(dir.path());
        assert_eq!(ids(&listed), ["fix-tests", "linked", "plain"]);
        assert_eq!((listed[0].title.as_str(), listed[0].body.as_str()), ("Fix it", "go"));
        assert_eq!(listed[0].tags, ["ci"]);
        assert_eq!(listed[2].title, "Plain");
        assert!(list(&dir.path().join("none")).is_empty());
        assert_eq!(text_of(dir.path(), "fix-tests").as_deref(), Some("go"));
        assert_eq!(text_of(dir.path(), "none"), None);
        assert_eq!(text_of(dir.path(), "../plain"), None, "an id cannot leave the folder");
    }

    #[test]
    fn a_saved_prompt_reads_back_and_never_replaces_another() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("prompts");
        let id = create(&root, "Fix: \u{e4}rger", "  line one\n{{what}}\n\n").unwrap();
        let saved = list(&root);
        assert_eq!(
            (saved[0].id.as_str(), saved[0].title.as_str()),
            (id.as_str(), "Fix: \u{e4}rger")
        );
        assert_eq!(saved[0].body, "line one\n{{what}}");
        assert!(create(&root, "Fix: \u{e4}rger", "other").is_err());
        assert_eq!(list(&root)[0].body, "line one\n{{what}}", "the first one stands");
    }

    #[test]
    fn a_prompt_needs_a_name_and_a_text_the_queue_can_take() {
        let dir = TempDir::new().unwrap();
        assert!(create(dir.path(), " ", "text").is_err());
        assert!(create(dir.path(), "name", " \n").is_err());
        assert!(create(dir.path(), "name", &"x".repeat(MAX_PROMPT_BYTES + 1)).is_err());
        assert!(list(dir.path()).is_empty());
        assert!(create(dir.path(), "name", &"x".repeat(MAX_PROMPT_BYTES)).is_ok());
    }

    #[test]
    fn nothing_typed_lists_the_recent_first_then_the_rest_in_order() {
        let all = vec![prompt("a", "A", &[]), prompt("b", "B", &[]), prompt("c", "C", &[])];
        let found = search(all, "  ", &["c".into(), "gone".into(), "b".into()]);
        assert_eq!(ids(&found), ["c", "b", "a"]);
    }

    #[test]
    fn typing_matches_title_and_tags_but_not_the_text() {
        let mut review = prompt("review", "Review diff", &[]);
        review.body = "every letter of fxts in order: fix the tests".into();
        let all =
            vec![review, prompt("fix", "Fix tests", &[]), prompt("ship", "Ship", &["release"])];
        assert_eq!(ids(&search(all.clone(), "fxts", &[])), ["fix"]);
        assert_eq!(ids(&search(all.clone(), "releas", &[])), ["ship"]);
        assert!(search(all, "zzz", &[]).is_empty());
    }

    #[test]
    fn among_equal_matches_the_recent_one_wins() {
        let all = vec![prompt("a", "Same", &[]), prompt("b", "Same", &[])];
        assert_eq!(ids(&search(all, "same", &["b".into()])), ["b", "a"]);
    }

    #[test]
    fn the_recent_list_survives_junk_and_keeps_an_id_once() {
        let dir = TempDir::new().unwrap();
        assert!(recent(dir.path()).is_empty());
        mark_used(dir.path(), "a");
        mark_used(dir.path(), "b");
        mark_used(dir.path(), "a");
        assert_eq!(recent(dir.path()), ["a", "b"]);
        fs::write(dir.path().join(RECENT_FILE), "not json").unwrap();
        assert!(recent(dir.path()).is_empty());
        mark_used(dir.path(), "c");
        assert_eq!(recent(dir.path()), ["c"]);
    }

    #[test]
    fn a_gap_is_asked_once_in_order_of_its_first_place() {
        let body = "{{b}} then {{a}} and {{b}} again, {{a_1-x}}, {{gr\u{f6}\u{df}e}}";
        assert_eq!(unfilled(body, &values(&[])), ["b", "a", "a_1-x", "gr\u{f6}\u{df}e"]);
        assert_eq!(
            unfilled(body, &values(&[("b", "x"), ("a_1-x", "y")])),
            ["a", "gr\u{f6}\u{df}e"]
        );
    }

    #[test]
    fn what_is_no_gap_stays_text() {
        for body in ["{{ spaced }}", "{{}}", "{{1st}}", "{single}", "{{open", "a}}", "{{a b}}"] {
            assert!(unfilled(body, &values(&[])).is_empty(), "{body}");
            assert_eq!(fill(body, &values(&[("spaced", "x"), ("a", "x")])), body);
        }
    }

    #[test]
    fn a_third_brace_stays_beside_the_gap() {
        assert_eq!(fill("{{{a}}}", &values(&[("a", "x")])), "{x}");
    }

    #[test]
    fn a_gap_is_found_after_one_that_never_closed() {
        assert_eq!(unfilled("{{a{{b}}", &values(&[])), ["b"]);
        assert_eq!(fill("{{a{{b}}", &values(&[("a", "n"), ("b", "x")])), "{{ax");
    }

    /// Scanning on to a far `}}` per `{{` takes minutes on this, and the test run ends it.
    #[test]
    fn a_file_of_open_braces_costs_one_pass() {
        let body = "{{a".repeat(400_000);
        assert!(unfilled(&body, &values(&[])).is_empty());
        assert_eq!(fill(&body, &values(&[("a", "x")])), body);
    }

    #[test]
    fn a_blank_value_asks_instead_of_leaving_a_hole() {
        let body = "Fix this: {{clipboard}}";
        assert_eq!(unfilled(body, &values(&[("clipboard", " \n")])), ["clipboard"]);
        // Nothing the terminal would get: it goes at the delivery, so it asks now.
        assert_eq!(unfilled(body, &values(&[("clipboard", "\u{200b}\x1b")])), ["clipboard"]);
        assert!(unfilled(body, &values(&[("clipboard", "boom")])).is_empty());
    }

    #[test]
    fn a_value_is_never_filled_again() {
        let filled = fill("{{a}} {{b}}", &values(&[("a", "{{b}}"), ("b", "{{a}}")]));
        assert_eq!(filled, "{{b}} {{a}}");
    }

    #[test]
    fn a_gap_without_a_value_stays_readable() {
        assert_eq!(fill("x {{a}} y", &values(&[])), "x {{a}} y");
    }

    #[test]
    fn a_prompt_keeps_its_lines_and_loses_what_would_drive_the_terminal() {
        let typed = agent_text("  one\r\n\ttwo\rthree\x1b[31m\u{202e}\x03\x7f \n");
        assert_eq!(typed.as_deref(), Some("one\n\ttwo\nthree[31m"));
        assert_eq!(agent_text(" \n\t\x07 "), None);
    }

    #[test]
    fn an_enter_goes_to_an_agent_at_its_own_prompt_only() {
        use Delivery::*;
        for (route, send, whole, want) in [
            (Some(Route::Type), true, true, Send),
            (Some(Route::Type), false, true, Insert),
            // Not one block: each line would be a prompt of its own, so it asks.
            (Some(Route::Type), true, false, Paste),
            (Some(Route::Type), false, false, Paste),
            // A working or blocked agent: an Enter could answer its permission prompt.
            (Some(Route::Queue), true, true, Queue),
            (Some(Route::Queue), false, false, Queue),
            // A shell: Enter would run it.
            (None, true, true, Paste),
            (None, false, false, Paste),
        ] {
            assert_eq!(delivery(route, send, whole), want, "{route:?} {send} {whole}");
        }
    }
}
