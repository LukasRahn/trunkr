//! `show_page`: an agent in a terminal shows the user a page it writes, as one in a chat puts it
//! into its answer. What it is called with is checked here; what is known of the page, and what the
//! user is asked, is the app's.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{invisible, path_problem};
use crate::askpass::MAX_REQUEST_BYTES;
use crate::browser_pane::is_html;

pub const SHOW_PAGE: &str = "show_page";

/// The most of `html`, and of a file, in bytes.
pub const MAX_HTML: usize = 24 * 1024;
pub const MAX_FILE: u64 = 256 * 1024;
/// What the pipe carries of one call, but for what stands round its arguments.
const MAX_ARGS: usize = 3 * MAX_REQUEST_BYTES - 512;
/// The most characters of a title.
const MAX_TITLE: usize = 120;

/// What `show_page` is asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageAsk {
    pub title: String,
    pub from: PageFrom,
    /// The user wants one they closed back.
    pub again: bool,
}

/// Where the page's words are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageFrom {
    Html(String),
    /// In a file of the agent's.
    File(PathBuf),
}

pub(super) fn show_page_tool() -> Value {
    json!({
        "name": SHOW_PAGE,
        "description": "Show the user a page you write: a chart, a diagram, a comparison, a mockup, \
            a report. It opens in a pane beside yours, once they agree, and stays in the app's list \
            of pages. To change it, call this again with the same title and the whole page: that \
            makes its next version, and the open page follows by itself. In `html` or in the file \
            is what goes into <body>, with <style> and <script> where needed. The page has no \
            network and no other files: no library, font or picture from elsewhere. It has the \
            app's look: ground, font, headings, tables, buttons. Use no colours of your own but \
            var(--text), var(--dim), var(--line), var(--card), var(--accent), var(--good), \
            var(--warn), var(--bad) and var(--c1) to var(--c6). Classes: .cards with .card in it, \
            .big (a large number), .dim, .note (also .good, .warn, .bad), <ol class=\"steps\">, \
            <div class=\"tabs\"> with <section title=\"Name\"> in it. For a chart write \
            <table data-chart=\"bars\"> or \"lines\": the first column has the labels, each other \
            one is a series with its name in the head. Where you ask for a choice, give each button \
            data-say=\"Take B\" (or a form, which adds its named fields): a click writes that into the \
            user's next message to you. The pane may be narrow: let it wrap. Then \
            page_picture shows you how it looks, read_page its errors. For a page a server serves, \
            or one with files beside it, call open_url.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "description": "A short title, one line. The same one makes the next version"
                },
                "html": {
                    "type": "string",
                    "description": "The page, at most 24 KB. A larger one goes by `path`"
                },
                "path": {
                    "type": "string",
                    "description": "Instead of `html`: the absolute path of an .html file in this \
                        tab's folder, at most 256 KB. It is read once: call again after a change"
                },
                "again": {
                    "type": "boolean",
                    "description": "Only when the user asks to see a page again that they closed"
                }
            },
            "required": ["title"],
            "additionalProperties": false
        }
    })
}

/// Why `args` do not go over the pipe; `None`: they do.
pub fn page_too_large(args: &Value) -> Option<String> {
    let html = args.get("html").and_then(Value::as_str).unwrap_or_default();
    // With what it takes to write it as one line.
    if html.len() <= MAX_HTML && args.to_string().len() <= MAX_ARGS {
        return None;
    }
    let is = html.len().div_ceil(1024);
    Some(format!(
        "`html` takes {} KB, and this is {is}: write the page to an .html file in this tab's \
         folder and give its `path`, for up to {} KB.",
        MAX_HTML / 1024,
        MAX_FILE / 1024
    ))
}

/// `show_page`'s arguments. Whether a file is there, and in the tab's folder, is the window's to
/// find: it knows the pane's.
pub fn show_page_args(args: &Value) -> Result<PageAsk, String> {
    if let Some(why) = page_too_large(args) {
        return Err(why);
    }
    let text = |key: &str| match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.as_str())),
        Some(_) => Err(format!("`{key}` is no string.")),
    };
    let title: String =
        text("title")?.unwrap_or_default().chars().filter(|c| !invisible(*c)).collect();
    let title = title.split(|c: char| c.is_whitespace() || c.is_control());
    let title = title.filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return Err("`title` is missing.".into());
    }
    if title.chars().count() > MAX_TITLE {
        return Err(format!("The title is longer than {MAX_TITLE} characters."));
    }
    let from = match (text("html")?, text("path")?.map(str::trim)) {
        (Some(html), None) => PageFrom::Html(html.to_owned()),
        (None, Some(path)) => match path_problem(path) {
            Some(problem) => return Err(problem),
            None if !is_html(Path::new(path)) => {
                return Err(format!("Not an .html file: {path}"));
            }
            None => PageFrom::File(path.into()),
        },
        (Some(_), Some(_)) => return Err("Give `html` or `path`, not both.".into()),
        (None, None) => return Err("Give the page as `html`, or the `path` of its file.".into()),
    };
    let again = args.get("again").and_then(Value::as_bool).unwrap_or(false);
    Ok(PageAsk { title, from, again })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_tools::handle;

    /// WHEN an agent shows a page THEN it goes on with a title of one clean line and one place its
    /// words are in, and anything else is told what to send instead.
    #[test]
    fn a_page_comes_with_a_title_and_its_words() {
        let file = if cfg!(windows) { r"C:\work\a.html" } else { "/work/a.html" };
        let asks = |args: Value| show_page_args(&args);
        let ask = asks(json!({"title": " Sales\n this\u{202e} year ", "html": "<p>1"})).unwrap();
        assert_eq!((ask.title.as_str(), ask.again), ("Sales this year", false));
        assert_eq!(ask.from, PageFrom::Html("<p>1".into()));
        let ask = asks(json!({"title": "A", "path": file, "html": "", "again": true})).unwrap();
        assert!(ask.from == PageFrom::File(file.into()) && ask.again);
        for (args, why) in [
            (json!({"html": "x"}), "`title` is missing."),
            (json!({"title": "\u{200b}", "html": "x"}), "`title` is missing."),
            (json!({"title": "x".repeat(121), "html": "x"}), "longer than 120"),
            (json!({"title": "A"}), "Give the page as `html`"),
            (json!({"title": "A", "html": "x", "path": file}), "not both"),
            (json!({"title": "A", "html": 1}), "`html` is no string"),
            (json!({"title": "A", "path": "a.html"}), "Not an absolute local path"),
            (json!({"title": "A", "path": r"\\host\share\a.html"}), "Not an absolute local path"),
            (json!({"title": "A", "path": file.replace("html", "exe")}), "Not an .html file"),
        ] {
            let said = asks(args.clone()).unwrap_err();
            assert!(said.contains(why), "{args}: {said}");
        }
    }

    /// WHEN a page is too large for the pipe THEN the helper says so itself, and names the way that
    /// is left.
    #[test]
    fn a_large_page_goes_by_its_file() {
        // Where no page can show there is no such tool.
        if !crate::flags::page_support() {
            return;
        }
        let call = |html: String| {
            let args = json!({"title": "A", "html": html});
            let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": SHOW_PAGE, "arguments": args}});
            let mut asked = false;
            let said = handle(&line.to_string(), |_, _| {
                asked = true;
                crate::agent_tools::Outcome::ok("shown")
            });
            (asked, said.unwrap())
        };
        assert!(call("x".repeat(MAX_HTML)).0);
        // Each of them takes six on the way.
        for html in ["x".repeat(MAX_HTML + 1), "\u{1}".repeat(MAX_HTML / 2)] {
            let (asked, said) = call(html);
            assert!(!asked && said.contains("`path`") && said.contains("256 KB"), "{said}");
        }
    }
}
