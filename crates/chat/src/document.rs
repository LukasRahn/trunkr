//! A Markdown file as it is read, not written: the blocks an agent's words have ([`text`]), and what
//! a project's own files use besides, which all shows as Markdown says it: HTML tags, links named
//! further down, underlined headings, comments, the settings at the top. Each block knows the line
//! it stands in, so a box can be ticked and the text opens where the reader was.
//!
//! What has a meaning here is put into plain Markdown first, line by line, and no line is ever added
//! or taken away.

use std::collections::HashMap;
use std::ops::Range;

use trunkr_core::markdown::Rich;

use crate::page;
use crate::text::{self, Block, Source};

/// A block and the line it begins in, from 0.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub line: usize,
    pub block: Block,
    /// It is the table of the part before, which goes on here without a head.
    pub goes_on: bool,
}

/// So many rows of a table stand in one part: only the parts in view are ever drawn.
const ROWS: usize = 25;

/// Between a picture's name and how wide the text wants it, where a tag says so.
pub const WIDTH: &str = "#width=";

/// A tag that goes on over so many lines is none.
const TAG_LINES: usize = 20;
/// So many lines of settings a file may begin with.
const SETTINGS: usize = 200;
/// A longer line is data, not words: what it has besides Markdown stays as it is written.
const LONG: usize = 20_000;
/// So many tags that never end are looked for in a line.
const UNENDED: usize = 200;

pub fn read(md: &str) -> Vec<Part> {
    let md = md.replace("\r\n", "\n").replace('\0', "");
    let mut lines: Vec<String> = md.split('\n').map(str::to_owned).collect();
    let settings = settings(&mut lines);
    let mut out: Vec<Part> = settings.into_iter().collect();
    tidy(&mut lines);
    for (line, block) in text::parse_lines(&lines.join("\n")) {
        let block = match block {
            // A page is an agent's: in a file it is what it is written as.
            Block::Page { depth, what: Source::Html(text), open, .. } => {
                Block::Code { depth, lang: "html".into(), text, open }
            }
            Block::Page { depth, title, what: Source::File(file), .. } => {
                let title = title.replace(['[', ']'], "");
                Block::Para { depth, text: text::inline(&format!("[{title}]({file})")) }
            }
            block => block,
        };
        let Block::Table { align, head, mut rows } = block else {
            out.push(Part { line, block, goes_on: false });
            continue;
        };
        // Its head and the line under that come before the first row.
        let (mut head, mut line, mut first) = (head, line, line + 2);
        let mut goes_on = false;
        loop {
            let rest = rows.split_off(rows.len().min(ROWS));
            let count = rows.len();
            let block =
                Block::Table { align: align.clone(), head: std::mem::take(&mut head), rows };
            out.push(Part { line, block, goes_on });
            if rest.is_empty() {
                break;
            }
            first += count;
            (rows, line, goes_on) = (rest, first, true);
        }
    }
    out
}

/// The mark in the box of the task in `line` of `md`, and what a press makes of it. `None`: no task
/// stands there.
pub fn ticked(md: &str, line: usize) -> Option<(Range<usize>, &'static str)> {
    let from: usize = md.split('\n').take(line).map(|line| line.len() + 1).sum();
    let line = md.split('\n').nth(line)?;
    let body = line.trim_start_matches([' ', '\t']);
    let rest = body.strip_prefix(['-', '*', '+'])?.strip_prefix([' ', '\t'])?.trim_start();
    let mark = rest.strip_prefix('[')?;
    let at = from + line.len() - mark.len();
    let now = match mark.get(..2)? {
        " ]" => "x",
        "x]" | "X]" => " ",
        _ => return None,
    };
    Some((at..at + 1, now))
}

/// How many tasks there are, and how many of them are done.
pub fn tasks(parts: &[Part]) -> (usize, usize) {
    let done = parts.iter().filter_map(|part| match &part.block {
        Block::Item { mark: text::Mark::Task(done), .. } => Some(*done),
        _ => None,
    });
    done.fold((0, 0), |(done, all), one| (done + usize::from(one), all + 1))
}

/// The part whose heading `name` leads to, as `#name` says it.
pub fn heading(parts: &[Part], name: &str) -> Option<usize> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let name = name.trim_start_matches('#').to_lowercase();
    parts.iter().position(|part| {
        let Block::Heading { text, .. } = &part.block else { return false };
        let own = anchor(text);
        let again = seen.entry(own.clone()).or_default();
        let own = if *again == 0 { own } else { format!("{own}-{again}") };
        *again += 1;
        own == name
    })
}

/// A heading's words as a link to it has them.
fn anchor(text: &Rich) -> String {
    let kept = text.text.trim().chars().filter_map(|c| match c {
        ' ' => Some('-'),
        c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
        _ => None,
    });
    kept.flat_map(char::to_lowercase).collect()
}

/// The settings between two `---` at the top, as a block of their own.
fn settings(lines: &mut [String]) -> Option<Part> {
    if lines.first()?.trim_end() != "---" {
        return None;
    }
    let ends = |line: &String| matches!(line.trim_end(), "---" | "...");
    let end = lines.iter().take(SETTINGS).skip(1).position(ends)? + 1;
    let text = lines[1..end].join("\n");
    // Two rules with words between them are no settings.
    let named = |line: &str| line.starts_with([' ', '\t', '-', '#']) || line.contains(':');
    if !text.lines().filter(|line| !line.is_empty()).all(named) {
        return None;
    }
    lines[..=end].iter_mut().for_each(String::clear);
    let block = Block::Code { depth: 0, lang: "yaml".into(), text, open: false };
    (end > 1).then_some(Part { line: 0, block, goes_on: false })
}

/// Puts what `lines` have besides Markdown into Markdown.
fn tidy(lines: &mut [String]) {
    let code = in_code(lines);
    comments(lines, &code);
    tags_on_one_line(lines, &code);
    let named = names(lines, &code);
    for i in 0..lines.len() {
        if code[i] || lines[i].len() > LONG || lines[i].trim().is_empty() {
            continue;
        }
        let mut line = std::mem::take(&mut lines[i]);
        if line.contains(['<', '&']) {
            line = outside_code(&line, tags);
            if let Some(level) = heading_tag(&line) {
                line = level;
            }
        }
        if line.contains('[') {
            line = outside_code(&line, |part| linked(part, &named));
        }
        if let Some(quoted) = line.trim_start().strip_prefix('>') {
            line = notice(quoted).unwrap_or(line);
        }
        // A heading with a line under it.
        let mark = line.trim();
        let under = mark.len() >= 3 && ['=', '-'].iter().any(|m| mark.chars().all(|c| c == *m));
        if under && i > 0 && !code[i - 1] && is_words(&lines[i - 1]) {
            let level = if mark.starts_with('=') { "#" } else { "##" };
            lines[i - 1] = format!("{level} {}", lines[i - 1].trim());
            line.clear();
        }
        lines[i] = line;
    }
}

/// Whether a line is a paragraph's and nothing else.
fn is_words(line: &str) -> bool {
    let line = line.trim();
    let listed = line.starts_with(['#', '>', '|', '-', '*', '+', '!']);
    let digits = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let counted = digits.len() < line.len() && digits.starts_with(['.', ')']);
    !line.is_empty() && !listed && !counted
}

/// The lines of fenced code, their fences too.
fn in_code(lines: &[String]) -> Vec<bool> {
    let mut fence: Option<String> = None;
    let inside = |line: &String| match &fence {
        Some(open) => {
            if page::closes(line, open) {
                fence = None;
            }
            true
        }
        None => {
            fence = page::opens(line.trim()).map(|(open, _)| open.to_owned());
            fence.is_some()
        }
    };
    lines.iter().map(inside).collect()
}

fn comments(lines: &mut [String], code: &[bool]) {
    let mut inside = false;
    for (line, _) in lines.iter_mut().zip(code).filter(|(_, code)| !**code) {
        let mut rest = line.as_str();
        let mut kept = String::new();
        loop {
            let (mark, len) = if inside { ("-->", 3) } else { ("<!--", 4) };
            let Some(at) = rest.find(mark) else { break };
            // One that is named in code is shown.
            if !inside && rest[..at].matches('`').count() % 2 == 1 {
                break;
            }
            if !inside {
                kept.push_str(&rest[..at]);
            }
            rest = &rest[at + len..];
            inside = !inside;
        }
        if !inside {
            kept.push_str(rest);
        }
        if kept != *line {
            *line = kept;
        }
    }
}

/// The tags whose words stay and which go themselves.
const PLAIN: [&str; 30] = [
    "p",
    "div",
    "center",
    "details",
    "span",
    "sub",
    "sup",
    "ul",
    "ol",
    "dl",
    "dt",
    "dd",
    "table",
    "thead",
    "tbody",
    "tr",
    "td",
    "th",
    "picture",
    "source",
    "u",
    "ins",
    "small",
    "font",
    "section",
    "figure",
    "figcaption",
    "article",
    "header",
    "nobr",
];

/// The tag at the start of `text` (`<img src="a.png">`): its name, whether it closes one, what is in
/// it, and how long it is.
fn tag(text: &str) -> Option<(String, bool, &str, usize)> {
    let inner = text.strip_prefix('<')?;
    let (closes, inner) = inner.strip_prefix('/').map_or((false, inner), |rest| (true, rest));
    let name: String = inner.chars().take_while(char::is_ascii_alphanumeric).collect();
    let rest = &inner[name.len()..];
    if name.is_empty() || !rest.starts_with([' ', '\t', '>', '/']) {
        return None;
    }
    let mut quote = None;
    for (i, c) in rest.char_indices() {
        match (quote, c) {
            (None, '>') => {
                let len = text.len() - rest.len() + i + 1;
                return Some((name.to_ascii_lowercase(), closes, &rest[..i], len));
            }
            (None, '"' | '\'') => quote = Some(c),
            (Some(open), c) if c == open => quote = None,
            _ => {}
        }
    }
    None
}

/// What attribute `name` of a tag says.
fn attribute(inside: &str, name: &str) -> Option<String> {
    let lower = inside.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find(name).map(|at| from + at) {
        from = at + name.len();
        let begins = lower[..at].ends_with(|c: char| c.is_whitespace() || c == '"' || c == '\'');
        let Some(value) = inside[from..].trim_start().strip_prefix('=').filter(|_| begins) else {
            continue;
        };
        let value = value.trim_start();
        let value = match value.chars().next()? {
            quote @ ('"' | '\'') => value[1..].split(quote).next()?,
            _ => value.split([' ', '\t', '/']).next()?,
        };
        return Some(entities(value.trim()));
    }
    None
}

fn is_number(text: &str) -> bool {
    (1..=4).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

fn is_known(name: &str) -> bool {
    let marks = ["br", "img", "a", "b", "strong", "i", "em", "code", "kbd", "li", "summary", "hr"];
    marks.contains(&name) || PLAIN.contains(&name) || level(name).is_some()
}

fn level(name: &str) -> Option<usize> {
    let level = name.strip_prefix('h')?.parse().ok()?;
    (1..=6).contains(&level).then_some(level)
}

/// A tag written over several lines stands in the first of them.
fn tags_on_one_line(lines: &mut [String], code: &[bool]) {
    for i in 0..lines.len() {
        if code[i] {
            continue;
        }
        let Some(at) = lines[i].rfind('<').filter(|at| tag(&lines[i][*at..]).is_none()) else {
            continue;
        };
        let name = lines[i][at + 1..].split([' ', '\t']).next().unwrap_or_default();
        if !is_known(&name.to_ascii_lowercase()) {
            continue;
        }
        let ends = (i + 1..lines.len().min(i + TAG_LINES))
            .take_while(|n| !code[*n] && !lines[*n].trim().is_empty())
            .find(|n| lines[*n].contains('>'));
        for n in i + 1..=ends.unwrap_or(i) {
            let more = std::mem::take(&mut lines[n]);
            lines[i].push(' ');
            lines[i].push_str(more.trim());
        }
    }
}

/// `line` with `change` made to all of it that is no code.
fn outside_code(line: &str, change: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some((before, after)) = rest.split_once('`') {
        let marks = 1 + after.bytes().take_while(|b| *b == b'`').count();
        let fence = "`".repeat(marks);
        let inner = &after[marks - 1..];
        out.push_str(&change(before));
        out.push_str(&fence);
        let Some((code, after)) = inner.split_once(fence.as_str()) else {
            rest = inner;
            break;
        };
        out.push_str(code);
        out.push_str(&fence);
        rest = after;
    }
    out.push_str(&change(rest));
    out
}

/// `text` with its tags as Markdown. One this does not know stays: it is somebody's `<name>`.
fn tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // Where the links that are open begin, and where they lead.
    let mut links: Vec<Option<(usize, String)>> = Vec::new();
    let close = |out: &mut String, (from, to): (usize, String)| {
        // One around nothing, or whose words are in the next line.
        match out[from + 1..].trim().is_empty() {
            true => out.truncate(from),
            false => out.push_str(&format!("]({to})")),
        }
    };
    let (mut rest, mut unended) = (text, 0);
    while let Some(at) = rest.find('<').filter(|_| unended < UNENDED) {
        out.push_str(&entities(&rest[..at]));
        rest = &rest[at..];
        let found = tag(rest);
        unended += usize::from(found.is_none());
        let Some((name, closes, inside, len)) = found.filter(|(name, ..)| is_known(name)) else {
            out.push('<');
            rest = &rest[1..];
            continue;
        };
        rest = &rest[len..];
        match (name.as_str(), closes) {
            ("br", _) => out.push_str(if rest.trim().is_empty() { "  " } else { " " }),
            ("hr", _) => out.push_str("---"),
            ("img", _) => {
                let about = attribute(inside, "alt").unwrap_or_default().replace(['[', ']'], "");
                if let Some(target) = attribute(inside, "src") {
                    let wide = attribute(inside, "width").map(|wide| wide.replace("px", ""));
                    let wide = wide.filter(|wide| !target.contains('#') && is_number(wide));
                    let wide = wide.map(|wide| format!("{WIDTH}{wide}")).unwrap_or_default();
                    out.push_str(&format!("![{about}]({target}{wide})"));
                }
            }
            ("a", false) => {
                let to = attribute(inside, "href").filter(|to| !to.contains([' ', ')']));
                links.push(to.map(|to| (out.len(), to)));
                if let Some(Some(_)) = links.last() {
                    out.push('[');
                }
            }
            ("a", true) => {
                if let Some(Some(link)) = links.pop() {
                    close(&mut out, link);
                }
            }
            ("b" | "strong" | "summary", _) => out.push_str("**"),
            ("i" | "em", _) => out.push('*'),
            ("code" | "kbd", _) => out.push('`'),
            ("li", false) => out.push_str("- "),
            // Its line becomes one once all of it is read.
            (_, closes) if level(&name).is_some() => out.push_str(if closes {
                HEADING_ENDS
            } else {
                HEADINGS[level(&name).unwrap_or(1) - 1]
            }),
            _ => {}
        }
    }
    out.push_str(&entities(rest));
    while let Some(link) = links.pop() {
        if let Some(link) = link {
            close(&mut out, link);
        }
    }
    out
}

/// Marks no text has, for the places of heading tags in a line.
const HEADINGS: [&str; 6] = ["\u{1}1", "\u{1}2", "\u{1}3", "\u{1}4", "\u{1}5", "\u{1}6"];
const HEADING_ENDS: &str = "\u{1}0";

/// A line with a heading's tag in it, as a heading; what stood before it is in it too.
fn heading_tag(line: &str) -> Option<String> {
    let at = line.find('\u{1}')?;
    let level = HEADINGS.iter().position(|mark| line[at..].starts_with(mark));
    let mut words = line.to_owned();
    HEADINGS.iter().chain([&HEADING_ENDS]).for_each(|mark| words = words.replace(mark, ""));
    let words = words.trim();
    Some(match level {
        Some(level) if !words.is_empty() && !words.starts_with("![") => {
            format!("{} {words}", "#".repeat(level + 1))
        }
        _ => words.to_owned(),
    })
}

fn entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let known = [
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&apos;", "'"),
        ("&mdash;", "\u{2014}"),
        ("&ndash;", "\u{2013}"),
        ("&hellip;", "\u{2026}"),
        ("&copy;", "\u{a9}"),
        ("&rarr;", "\u{2192}"),
        ("&middot;", "\u{b7}"),
        ("&bull;", "\u{2022}"),
        ("&amp;", "&"),
    ];
    known.iter().fold(text.to_owned(), |text, (name, sign)| text.replace(name, sign))
}

/// The addresses that stand under a name (`[docs]: https://…`), whose lines go.
fn names(lines: &mut [String], code: &[bool]) -> HashMap<String, String> {
    let mut named = HashMap::new();
    for (line, _) in lines.iter_mut().zip(code).filter(|(_, code)| !**code) {
        let body = line.trim();
        let Some((name, rest)) = body.strip_prefix('[').and_then(|rest| rest.split_once("]:"))
        else {
            continue;
        };
        let target = rest.split_whitespace().next().unwrap_or_default();
        let target = target.trim_start_matches('<').trim_end_matches('>');
        // A footnote is none.
        if name.is_empty()
            || name.starts_with('^')
            || name.contains(['[', ']'])
            || target.is_empty()
        {
            continue;
        }
        named.entry(name.to_lowercase()).or_insert_with(|| target.to_owned());
        line.clear();
    }
    named
}

/// `text` with the links in it that are named elsewhere as plain ones, and a badge (a picture that
/// is a link) as one of the two: nothing from the web is ever drawn.
fn linked(text: &str, named: &HashMap<String, String>) -> String {
    let text = badges(text);
    if named.is_empty() {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = rest.find('[') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(']') else { break };
        let (label, after) = (&rest[1..end], &rest[end + 1..]);
        // One inside another begins the inner one.
        if let Some(inner) = label.find('[') {
            out.push_str(&rest[..=inner]);
            rest = &rest[inner + 1..];
            continue;
        }
        let (name, len) = match after.strip_prefix('[').and_then(|name| name.split_once(']')) {
            Some(("", _)) => (label, 2),
            Some((name, _)) => (name, name.len() + 2),
            None => (label, 0),
        };
        let to = named.get(&name.to_lowercase()).filter(|_| !after.starts_with(['(', ':']));
        match to {
            Some(to) => {
                out.push_str(&format!("[{label}]({to})"));
                rest = &after[len..];
            }
            None => {
                out.push_str(&rest[..=end]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `[![about](picture)](link)`: a picture from the web is a link with its words, one of the project
/// stays a picture.
fn badges(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("[![") {
        out.push_str(&rest[..at]);
        let whole = &rest[at..];
        let parts = || {
            let (about, after) = whole[3..].split_once("](")?;
            let (picture, after) = after.split_once(')')?;
            let after = after.trim_start().strip_prefix("](")?;
            let (link, after) = after.split_once(')')?;
            (!about.contains('[')).then_some((about, picture, link, after))
        };
        let Some((about, picture, link, after)) = parts() else {
            out.push_str("[![");
            rest = &whole[3..];
            continue;
        };
        let web = picture.contains("://") || picture.starts_with("//");
        match (web, about.trim()) {
            (true, "") => out.push_str(&format!("[{link}]({link})")),
            (true, about) => out.push_str(&format!("[{about}]({link})")),
            (false, _) => out.push_str(&format!("![{about}]({picture})")),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// `[!NOTE]` at the start of a quote, as a word.
fn notice(quoted: &str) -> Option<String> {
    let (name, rest) = quoted.trim_start().strip_prefix("[!")?.split_once(']')?;
    let word = ["Note", "Tip", "Important", "Warning", "Caution"]
        .into_iter()
        .find(|word| word.eq_ignore_ascii_case(name))?;
    Some(format!("> **{word}:**{rest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(md: &str) -> Vec<String> {
        read(md)
            .into_iter()
            .map(|part| match part.block {
                Block::Heading { level, text } => format!("{}: h{level} {}", part.line, text.text),
                Block::Para { text, .. } => format!("{}: {}", part.line, text.text),
                Block::Item { mark, text, .. } => format!("{}: {mark:?} {}", part.line, text.text),
                Block::Quote(text) => format!("{}: > {}", part.line, text.text),
                Block::Code { lang, text, .. } => format!("{}: {lang} {text}", part.line),
                Block::Pictures { all, .. } => {
                    let all: Vec<&str> = all.iter().map(|one| one.target.as_str()).collect();
                    format!("{}: pictures {}", part.line, all.join(" "))
                }
                block => format!("{}: {block:?}", part.line),
            })
            .collect()
    }

    #[test]
    fn a_readme_reads_as_it_is_meant() {
        let md = "<!-- made by\n  hand -->\n<h1 align=\"center\">\n  <img alt=\"Logo\"\n    \
                  src=\"docs/logo.png\" width=\"80\">\n</h1>\n\nThe name\n========\n\n\
                  <p align=\"center\">Fast &amp; small<br>\nand <b>kind</b></p>\n\nUsage\n---\n\
                  See [the docs][d] or [d].\n\n[d]: https://a.example/docs \"Docs\"\n\n\
                  > [!NOTE]\n> Runs `Vec<u8>` and Map<K, V>\n";
        assert_eq!(
            words(md),
            [
                "3: pictures docs/logo.png#width=80",
                "7: h1 The name",
                "10: Fast & small\nand kind",
                "13: h2 Usage",
                "15: See the docs or d.",
                "19: > Note: Runs Vec<u8> and Map<K, V>",
            ]
        );
        let parts = read(md);
        let Block::Para { text, .. } = &parts[4].block else { panic!("{parts:?}") };
        assert_eq!(text.runs.iter().filter(|run| run.link.is_some()).count(), 2);
    }

    #[test]
    fn code_stays_as_it_is_written() {
        let md =
            "```html\n<b>1</b> <!-- a -->\nx\n---\n```\n`<br>` stays\n\n```html page A\n<i>\n```";
        assert_eq!(
            words(md),
            ["0: html <b>1</b> <!-- a -->\nx\n---", "5: <br> stays", "7: html <i>"]
        );
    }

    #[test]
    fn settings_at_the_top_are_a_block_of_their_own() {
        assert_eq!(words("---\ntitle: A\n---\n# B"), ["0: yaml title: A", "3: h1 B"]);
        assert_eq!(words("---\nwords only\n---\nmore").len(), 3);
    }

    #[test]
    fn a_badge_is_a_link_and_a_picture_of_the_project_one() {
        let md =
            "[![build](https://a.example/b.svg)](https://a.example/ci) [![Shot](a.png)](a.png)";
        assert_eq!(words(md), ["0: build", "0: pictures a.png"]);
        assert_eq!(words("![out](//host/share/a.png)"), ["0: pictures //host/share/a.png"]);
    }

    /// WHEN a box is pressed, THEN exactly its mark changes, wherever it stands.
    #[test]
    fn a_box_is_found_by_its_line() {
        let md = "# List\n\n- [ ] one\n  * [x] two\n\n```\n- [ ] code\n```\n- [X] three\n- none";
        let boxes: Vec<usize> = read(md)
            .iter()
            .filter(|p| matches!(p.block, Block::Item { mark: text::Mark::Task(_), .. }))
            .map(|p| p.line)
            .collect();
        assert_eq!(boxes, [2, 3, 8]);
        assert_eq!(tasks(&read(md)), (2, 3));
        let mut now = md.to_owned();
        for line in &boxes {
            let (at, mark) = ticked(&now, *line).unwrap();
            now.replace_range(at, mark);
        }
        assert_eq!(
            now,
            md.replacen("[ ]", "[x]", 1).replace("* [x]", "* [ ]").replace("[X]", "[ ]")
        );
        assert_eq!((ticked(md, 0), ticked(md, 9), ticked(md, 99)), (None, None, None));
    }

    /// WHEN a table is long, THEN it stands in parts of a few rows, each at its own line, and nothing
    /// of it is lost.
    #[test]
    fn a_long_table_stands_in_parts() {
        let row = |n: usize| format!("| {n} | x |\n");
        let md =
            format!("Words\n\n| a | b |\n|---|---|\n{}\nEnd", (0..60).map(row).collect::<String>());
        let parts = read(&md);
        let told = |part: &Part| match &part.block {
            Block::Table { align, head, rows } => {
                (part.line, part.goes_on, align.len(), head.len(), rows.len())
            }
            _ => (part.line, part.goes_on, 0, 0, 0),
        };
        let told: Vec<_> = parts.iter().map(told).collect();
        let want = [
            (0, false, 0, 0, 0),
            (2, false, 2, 2, 25),
            (29, true, 2, 0, 25),
            (54, true, 2, 0, 10),
            (65, false, 0, 0, 0),
        ];
        assert_eq!(told, want);
        let Block::Table { rows, .. } = &parts[2].block else { panic!() };
        assert_eq!((rows[0][0].text.as_str(), md.lines().nth(29)), ("25", Some("| 25 | x |")));
        assert_eq!(words("| a |\n|---|\n").len(), 1, "a head alone");
    }

    /// WHEN a file was made to take for ever, THEN it is read all the same.
    #[test]
    fn a_line_made_to_be_slow_is_read() {
        let marks = [
            "<a ", "<a \"", "<", "[", "![", "[![", "[![a](", "`", "``` ", "*", "_", "**a", "&",
            "|", "<!--", "> ", "- ", "http://",
        ];
        for mark in marks {
            for long in [LONG - 20, 100_000] {
                let began = std::time::Instant::now();
                read(&mark.repeat(long / mark.len()));
                let took = began.elapsed();
                assert!(took.as_secs() < 20, "{mark:?}, {long} long: {took:?}");
            }
        }
    }

    #[test]
    fn a_link_finds_its_heading() {
        let parts = read("# One\n\n## What's *new*?\n\n## One");
        assert_eq!(heading(&parts, "#whats-new"), Some(1));
        assert_eq!(heading(&parts, "one-1"), Some(2));
        assert_eq!(heading(&parts, "none"), None);
    }
}
