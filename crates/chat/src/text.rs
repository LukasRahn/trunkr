//! An agent's Markdown as blocks: what a note has (`trunkr_core::markdown`, whose inline styles
//! this uses), and what agents write besides: nested and numbered lists, tasks, tables, code in a
//! list, bare addresses.

use std::ops::Range;

use trunkr_core::markdown::{self, Link, Rich, Run};

use crate::page;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    Bullet,
    /// `3.`
    Number(String),
    Task(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Heading {
        level: u8,
        text: Rich,
    },
    Para {
        depth: u8,
        text: Rich,
    },
    Item {
        depth: u8,
        mark: Mark,
        text: Rich,
    },
    Quote(Rich),
    Rule,
    /// A fenced block with the language it names; `open`: its end has not come yet.
    Code {
        depth: u8,
        lang: String,
        text: String,
        open: bool,
    },
    /// A page the agent wrote, or a file it names; `open`: its end has not come yet.
    Page {
        depth: u8,
        title: String,
        what: Source,
        open: bool,
    },
    /// Pictures the text names, in the place it names them.
    Pictures {
        depth: u8,
        all: Vec<Named>,
    },
    Table {
        align: Vec<Align>,
        head: Vec<Rich>,
        rows: Vec<Vec<Rich>>,
    },
}

/// A picture as Markdown names one: `![what it shows](where it is)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub about: String,
    /// A file, or a web address, which nothing here asks for by itself.
    pub target: String,
}

/// Where a page is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// In the answer itself: what goes into its body.
    Html(String),
    /// An HTML file on the disk, as the agent names it.
    File(String),
}

const MAX_DEPTH: u8 = 6;
/// A table with more is shown as it is written.
const MAX_COLUMNS: usize = 16;

/// What spans lines while it is read.
enum Open {
    Para(u8),
    Item(u8, Mark),
    Quote,
}

/// That, its text so far, and the line it began in.
type Waiting = Option<(Open, String, usize)>;

pub fn parse(md: &str) -> Vec<Block> {
    parse_lines(md).into_iter().map(|(_, block)| block).collect()
}

/// [`parse`], each block with the line it begins in, from 0.
pub fn parse_lines(md: &str) -> Vec<(usize, Block)> {
    let src = md.replace("\r\n", "\n").replace('\0', "");
    let lines: Vec<&str> = src.split('\n').collect();
    let mut out: Vec<(usize, Block)> = Vec::new();
    let mut open: Waiting = None;
    // The columns the open list's texts begin at, outermost first.
    let mut list: Vec<usize> = Vec::new();
    let mut blank = false;
    let mut i = 0;
    let mut pages = 0;
    while i < lines.len() {
        let line = lines[i].trim_end();
        let body = line.trim_start_matches([' ', '\t']);
        let column = indent(line);
        let at = i;
        i += 1;
        if body.is_empty() {
            flush(&mut open, &mut out, &mut pages);
            blank = true;
            continue;
        }
        // Text further out than the list after an empty line ends it.
        if blank && !list.is_empty() && marker(body).is_none() {
            while list.last().is_some_and(|c| column < *c) {
                list.pop();
            }
        }
        let was_blank = std::mem::take(&mut blank);
        let depth = list.len().min(MAX_DEPTH as usize) as u8;
        if let Some((fence, info)) = page::opens(body) {
            flush(&mut open, &mut out, &mut pages);
            let mut code: Vec<&str> = Vec::new();
            let mut closed = false;
            while i < lines.len() {
                let l = lines[i];
                i += 1;
                if page::closes(l, fence) {
                    closed = true;
                    break;
                }
                code.push(strip(l, column));
            }
            let (text, open) = (code.join("\n"), !closed);
            if let Some(title) = page::title_in(info).filter(|_| pages < page::MOST) {
                pages += 1;
                let title = page::name_of(title, &text);
                out.push((at, Block::Page { depth, title, what: Source::Html(text), open }));
                continue;
            }
            let lang = info.split([' ', '{', ',']).next().unwrap_or("").to_owned();
            out.push((at, Block::Code { depth, lang, text, open }));
            continue;
        }
        let hashes = body.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&hashes) && body[hashes..].starts_with([' ', '\t']) {
            flush(&mut open, &mut out, &mut pages);
            list.clear();
            let text = body[hashes..].trim().trim_end_matches('#').trim_end();
            out.push((at, Block::Heading { level: hashes as u8, text: inline(text) }));
            continue;
        }
        if rule(body) {
            flush(&mut open, &mut out, &mut pages);
            list.clear();
            out.push((at, Block::Rule));
            continue;
        }
        if let Some(quoted) = body.strip_prefix('>') {
            let quoted = quoted.trim();
            match &mut open {
                Some((Open::Quote, text, _)) => {
                    text.push(if quoted.is_empty() { '\n' } else { ' ' });
                    text.push_str(quoted);
                }
                _ => {
                    flush(&mut open, &mut out, &mut pages);
                    open = Some((Open::Quote, quoted.to_owned(), at));
                }
            }
            continue;
        }
        if body.contains('|')
            && let Some(align) = lines.get(i).and_then(|l| delimiter(l.trim()))
        {
            let head = cells(body);
            if head.len() == align.len() && align.len() <= MAX_COLUMNS {
                flush(&mut open, &mut out, &mut pages);
                i += 1;
                let mut rows = Vec::new();
                while let Some(l) = lines.get(i).map(|l| l.trim()).filter(|l| l.contains('|')) {
                    let mut row: Vec<Rich> = cells(l).iter().map(|c| inline(c)).collect();
                    row.resize(align.len(), Rich::default());
                    rows.push(row);
                    i += 1;
                }
                let head = head.iter().map(|c| inline(c)).collect();
                out.push((at, Block::Table { align, head, rows }));
                continue;
            }
        }
        if let Some((mark, text)) = marker(body) {
            flush(&mut open, &mut out, &mut pages);
            while list.last().is_some_and(|c| column < *c) {
                list.pop();
            }
            let depth = list.len().min(MAX_DEPTH as usize) as u8;
            // Two columns in is further in, however wide the mark was.
            list.push(column + 2);
            open = Some((Open::Item(depth, mark), text.to_owned(), at));
            continue;
        }
        match &mut open {
            // A line goes on with the text before it; two spaces or a backslash break it.
            Some((_, text, _)) if !was_blank => {
                let hard = lines[i - 2].ends_with("  ") || text.ends_with('\\');
                if text.ends_with('\\') {
                    text.pop();
                }
                text.push(if hard { '\n' } else { ' ' });
                text.push_str(body);
            }
            _ => {
                flush(&mut open, &mut out, &mut pages);
                open = Some((Open::Para(depth), body.to_owned(), at));
            }
        }
    }
    flush(&mut open, &mut out, &mut pages);
    out
}

/// Puts what is `open` among the blocks; `pages`: how many of them are pages.
fn flush(open: &mut Waiting, out: &mut Vec<(usize, Block)>, pages: &mut usize) {
    let Some((what, text, at)) = open.take() else { return };
    let (words, all) = pictures(&text);
    let text = inline(words.as_deref().unwrap_or(&text));
    let depth = match what {
        Open::Para(depth) => {
            // One that only named pictures has no words left.
            if all.is_empty() || !text.text.trim().is_empty() {
                out.push((at, Block::Para { depth, text }));
            }
            depth
        }
        Open::Item(depth, mark) => {
            out.push((at, Block::Item { depth, mark, text }));
            depth + 1
        }
        Open::Quote => {
            out.push((at, Block::Quote(text)));
            0
        }
    };
    let (files, all): (Vec<Named>, Vec<Named>) =
        all.into_iter().partition(|one| page::is_file(&one.target));
    if !all.is_empty() {
        out.push((at, Block::Pictures { depth, all }));
    }
    for Named { about, target } in files {
        if *pages == page::MOST {
            // Its name, as if the agent had only named it.
            out.push((at, Block::Para { depth, text: inline(&format!("`{target}`")) }));
            continue;
        }
        *pages += 1;
        let file = || target.rsplit(['/', '\\']).next().unwrap_or_default().to_owned();
        let title = if about.is_empty() { file() } else { about };
        out.push((at, Block::Page { depth, title, what: Source::File(target), open: false }));
    }
}

/// The pictures `text` names, and its words without them; `None`: it names none.
fn pictures(text: &str) -> (Option<String>, Vec<Named>) {
    let mut all = Vec::new();
    let mut words = String::new();
    let mut from = 0;
    let mut at = 0;
    // Whether what comes next is in code, and up to where that was looked at.
    let (mut in_code, mut looked) = (false, 0);
    while let Some(found) = text[at..].find("![").map(|i| at + i) {
        at = found + 2;
        in_code ^= text[looked..found].matches('`').count() % 2 == 1;
        looked = found;
        let escaped = text[..found].ends_with('\\');
        // What it is about has neither a bracket nor a line's end in it.
        let about = &text[at..];
        let about = &about[..about.find(['[', '\n']).unwrap_or(about.len())];
        let Some((about, _)) = about.split_once("](").filter(|_| !in_code && !escaped) else {
            continue;
        };
        let begin = at + about.len() + 2;
        // Nothing longer than that is a target.
        let rest = &text[begin..];
        let rest = match rest.char_indices().nth(crate::model::MAX_LINE) {
            Some((end, _)) => &rest[..end],
            None => rest,
        };
        let (target, len) = match rest.strip_prefix('<').and_then(|r| r.split_once(">)")) {
            Some((target, _)) => (target, target.len() + 3),
            None => match closing(rest) {
                Some(end) => (rest[..end].split(" \"").next().unwrap_or("").trim(), end + 1),
                None => continue,
            },
        };
        if target.is_empty() || target.len() > crate::model::MAX_LINE {
            continue;
        }
        if all.len() < crate::picture::MAX_OF_ONE {
            all.push(Named { about: about.trim().to_owned(), target: target.to_owned() });
        }
        words.push_str(&text[from..found]);
        at = begin + len;
        from = at;
    }
    if all.is_empty() {
        return (None, all);
    }
    words.push_str(&text[from..]);
    (Some(words.trim().to_owned()), all)
}

/// The `)` that closes a link's target, which may have a pair of its own.
fn closing(text: &str) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(i),
            ')' => depth -= 1,
            '\n' => return None,
            _ => {}
        }
    }
    None
}

/// The column a line's text begins at, a tab as four.
fn indent(line: &str) -> usize {
    let space = line.chars().take_while(|c| matches!(c, ' ' | '\t'));
    space.map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

/// `line` without up to `n` columns of its indent.
fn strip(line: &str, n: usize) -> &str {
    let mut had = 0;
    let at = line.char_indices().find(|(_, c)| {
        let stop = had >= n || !matches!(c, ' ' | '\t');
        had += if *c == '\t' { 4 } else { 1 };
        stop
    });
    at.map_or("", |(i, _)| &line[i..])
}

fn rule(body: &str) -> bool {
    let marks: String = body.chars().filter(|c| *c != ' ').collect();
    marks.len() >= 3 && ['-', '*', '_'].iter().any(|m| marks.chars().all(|c| c == *m))
}

/// A list item's mark and its text.
fn marker(body: &str) -> Option<(Mark, &str)> {
    let after = |rest: &'_ str| rest.is_empty() || rest.starts_with([' ', '\t']);
    if let Some(rest) = body.strip_prefix(['-', '*', '+']).filter(|r| after(r)) {
        let text = rest.trim_start();
        for (mark, done) in [("[ ] ", false), ("[x] ", true), ("[X] ", true)] {
            if let Some(text) = text.strip_prefix(mark) {
                return Some((Mark::Task(done), text));
            }
        }
        return Some((Mark::Bullet, text));
    }
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    let rest = body[digits..].strip_prefix(['.', ')']).filter(|r| after(r))?;
    (1..=9)
        .contains(&digits)
        .then(|| (Mark::Number(format!("{}.", &body[..digits])), rest.trim_start()))
}

/// `|---|:-:|`, the line under a table's head.
fn delimiter(line: &str) -> Option<Vec<Align>> {
    if !line.contains('-') || !line.contains('|') {
        return None;
    }
    cells(line)
        .iter()
        .map(|c| {
            let inner = c.trim_start_matches(':').trim_end_matches(':');
            let fits = !inner.is_empty() && inner.bytes().all(|b| b == b'-');
            fits.then(|| match (c.starts_with(':'), c.ends_with(':')) {
                (true, true) => Align::Center,
                (false, true) => Align::Right,
                _ => Align::Left,
            })
        })
        .collect()
}

/// A table row's cells: `|` splits, but not in code nor behind a backslash.
fn cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let mut out = vec![String::new()];
    let (mut code, mut escaped) = (false, false);
    for c in line.chars() {
        let cell = out.last_mut().expect("starts with one");
        match c {
            '|' if escaped => {
                cell.pop();
                cell.push('|');
            }
            '|' if !code => out.push(String::new()),
            _ => {
                code ^= c == '`';
                cell.push(c);
            }
        }
        escaped = c == '\\' && !escaped;
    }
    if out.len() > 1 && out.last().is_some_and(|c| c.trim().is_empty()) {
        out.pop();
    }
    out.iter().map(|c| c.trim().to_owned()).collect()
}

/// A line's styles, a bare web address as a link.
pub fn inline(text: &str) -> Rich {
    let rich = markdown::inline(text);
    let mut runs = Vec::with_capacity(rich.runs.len());
    for run in rich.runs {
        if run.code || run.link.is_some() {
            runs.push(run);
            continue;
        }
        let mut from = run.range.start;
        for at in addresses(&rich.text, run.range.clone()) {
            if from < at.start {
                runs.push(Run { range: from..at.start, ..run.clone() });
            }
            let link = Some(Link::Url(rich.text[at.clone()].to_owned()));
            from = at.end;
            runs.push(Run { range: at, link, ..run.clone() });
        }
        if from < run.range.end {
            runs.push(Run { range: from..run.range.end, ..run });
        }
    }
    Rich { text: rich.text, runs }
}

/// The words of a Markdown text without its marks, for a place that knows none.
pub fn words(md: &str) -> String {
    words_of(&parse(md), false)
}

/// The words of `blocks` as they show: nothing of what stands in their source alone. `marked`: code and
/// what is quoted keep their marks, for one who reads them.
pub fn words_of(blocks: &[Block], marked: bool) -> String {
    let plain = |rich: &Rich| {
        let mut text = rich.text.clone();
        for run in rich.runs.iter().rev().filter(|run| marked && run.code) {
            text.insert(run.range.end, '`');
            text.insert(run.range.start, '`');
        }
        text
    };
    let mut out: Vec<String> = Vec::new();
    let mut in_list = false;
    for block in blocks {
        let item = matches!(block, Block::Item { .. });
        let text = match block {
            Block::Quote(text) if marked => {
                let lines = plain(text).lines().map(|line| format!("> {line}")).collect::<Vec<_>>();
                lines.join("\n")
            }
            Block::Heading { text, .. } | Block::Para { text, .. } | Block::Quote(text) => {
                plain(text)
            }
            Block::Item { depth, mark, text } => {
                let sign = match mark {
                    Mark::Bullet => "-".to_owned(),
                    Mark::Number(n) => n.clone(),
                    Mark::Task(done) => if *done { "[x]" } else { "[ ]" }.to_owned(),
                };
                format!("{}{sign} {}", "  ".repeat(usize::from(*depth)), plain(text))
            }
            Block::Code { text, .. } if marked => format!("```\n{text}\n```"),
            Block::Code { text, .. } => text.clone(),
            Block::Page { title, .. } => title.clone(),
            Block::Table { head, rows, .. } => {
                let line =
                    |cells: &Vec<Rich>| cells.iter().map(&plain).collect::<Vec<_>>().join("\t");
                std::iter::once(head).chain(rows).map(line).collect::<Vec<_>>().join("\n")
            }
            Block::Pictures { .. } | Block::Rule => continue,
        };
        // The items of a list stand under each other, all else apart.
        match out.last_mut().filter(|_| item && in_list) {
            Some(last) => {
                last.push('\n');
                last.push_str(&text);
            }
            None => out.push(text),
        }
        in_list = item;
    }
    out.join("\n\n")
}

/// Plain text, as the user wrote it, with its web addresses.
pub fn plain(text: &str) -> Rich {
    let all = Run { range: 0..text.len(), bold: false, italic: false, code: false, link: None };
    let mut runs = Vec::new();
    let mut from = 0;
    for at in addresses(text, 0..text.len()) {
        if from < at.start {
            runs.push(Run { range: from..at.start, ..all.clone() });
        }
        from = at.end;
        let link = Some(Link::Url(text[at.clone()].to_owned()));
        runs.push(Run { range: at, link, ..all.clone() });
    }
    if from < text.len() {
        runs.push(Run { range: from..text.len(), ..all });
    }
    Rich { text: text.to_owned(), runs }
}

fn addresses(text: &str, within: Range<usize>) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = within.start;
    while let Some(n) = text[from..within.end].find("http") {
        let at = from + n;
        let rest = &text[at..within.end];
        let scheme = ["https://", "http://"].iter().find(|s| rest.starts_with(*s));
        let begins = !text[..at].ends_with(|c: char| c.is_alphanumeric());
        let Some(scheme) = scheme.filter(|_| begins) else {
            from = at + 4;
            continue;
        };
        let stop = |c: char| c.is_whitespace() || c.is_control() || "<>\"`|".contains(c);
        let url = &rest[..rest.find(stop).unwrap_or(rest.len())];
        // The sentence's marks are not the address's, nor a bracket it did not open.
        let mut url = url.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '*', '_']);
        while url.ends_with(')') && url.matches(')').count() > url.matches('(').count() {
            url = url[..url.len() - 1].trim_end_matches(['.', ',']);
        }
        from = at + url.len().max(4);
        if url.len() > scheme.len() {
            out.push(at..at + url.len());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(depth: u8, mark: Mark, text: &str) -> Block {
        Block::Item { depth, mark, text: inline(text) }
    }

    #[test]
    fn a_named_picture_stands_in_the_place_it_is_named() {
        let md = "Here: ![The *cart*](out/a (1).png \"t\") and ![](<b c.png>)\n\n- ![x](x.png)\n\n\
                  `![no](n.png)` and ![open](o.png";
        let named = |b: &Block| match b {
            Block::Pictures { all, .. } => all.iter().map(|p| p.target.clone()).collect(),
            _ => Vec::new(),
        };
        let blocks = parse(md);
        let all: Vec<Vec<String>> = blocks.iter().map(named).filter(|n| !n.is_empty()).collect();
        assert_eq!(all, [vec!["out/a (1).png".to_owned(), "b c.png".into()], vec!["x.png".into()]]);
        let Block::Para { text, .. } = &blocks[0] else { panic!("{blocks:?}") };
        assert_eq!(text.text, "Here:  and");
        assert!(matches!(&blocks[1], Block::Pictures { all, .. } if all[0].about == "The *cart*"));
        let Some(Block::Para { text, .. }) = blocks.last() else { panic!("{blocks:?}") };
        assert!(text.text.contains("![no](n.png)"), "{}", text.text);
        // Alone, it leaves no empty line behind.
        assert_eq!(parse("![a](a.png)").len(), 1);
    }

    /// WHEN an agent writes a page into its answer, or names an HTML file as a picture, THEN it is a
    /// page there; one more than there may be stays code.
    #[test]
    fn a_page_stands_in_the_place_it_is_written() {
        let blocks = parse(
            "See:\n\n```html page Sales\n<b>1</b>\n```\n\nand ![Cover](out/a.html) ![x](x.png)",
        );
        let page = |title: &str, what: Source, open: bool| Block::Page {
            depth: 0,
            title: title.into(),
            what,
            open,
        };
        assert_eq!(blocks[1], page("Sales", Source::Html("<b>1</b>".into()), false));
        assert!(matches!(&blocks[3], Block::Pictures { all, .. } if all.len() == 1));
        assert_eq!(blocks[4], page("Cover", Source::File("out/a.html".into()), false));
        let halfway = parse("```html page Sales\n<b>1");
        assert_eq!(halfway, [page("Sales", Source::Html("<b>1".into()), true)]);
        let many = parse(&"```html page\nx\n```\n".repeat(page::MOST + 1));
        assert!(matches!(many.last(), Some(Block::Code { lang, .. }) if lang == "html"));
        // Files count as well, wherever they are named.
        let many = parse(&"![a](a.html) ![b](b.html)\n\n".repeat(page::MOST));
        assert_eq!(many.iter().filter(|b| matches!(b, Block::Page { .. })).count(), page::MOST);
        assert!(matches!(many.last(), Some(Block::Para { text, .. }) if text.text == "b.html"));
        assert_eq!(words("```html page Sales\n<b>1</b>\n```"), "Sales");
    }

    #[test]
    fn the_words_alone_have_no_marks() {
        let md = "# Done\n\nThe **cart** is `right`:\n\n- one\n- two\n\n```rs\nlet a = 1;\n```";
        assert_eq!(words(md), "Done\n\nThe cart is right:\n\n- one\n- two\n\nlet a = 1;");
    }

    #[test]
    fn lists_nest_and_carry_their_numbers_and_tasks() {
        let md = "1. one\n   goes on\n2. two\n   - in\n     - deeper\n- [x] done\n- [ ] open";
        assert_eq!(
            parse(md),
            [
                item(0, Mark::Number("1.".into()), "one goes on"),
                item(0, Mark::Number("2.".into()), "two"),
                item(1, Mark::Bullet, "in"),
                item(2, Mark::Bullet, "deeper"),
                item(0, Mark::Task(true), "done"),
                item(0, Mark::Task(false), "open"),
            ]
        );
    }

    #[test]
    fn code_keeps_its_language_and_loses_the_lists_indent() {
        let blocks = parse("- a\n  ```rust\n  fn x() {\n      1\n  }\n  ```\nend");
        let code = Block::Code {
            depth: 1,
            lang: "rust".into(),
            text: "fn x() {\n    1\n}".into(),
            open: false,
        };
        assert_eq!(blocks[1], code);
        assert!(matches!(&parse("```\nx")[0], Block::Code { open: true, text, .. } if text == "x"));
    }

    #[test]
    fn a_table_splits_its_cells() {
        let blocks = parse("| a | b |\n|---|--:|\n| `x|y` | 2 \\| 3 |\n| only |\n\nafter");
        let Block::Table { align, head, rows } = &blocks[0] else { panic!("{blocks:?}") };
        assert_eq!(align, &[Align::Left, Align::Right]);
        assert_eq!(head[1].text, "b");
        assert_eq!((rows[0][0].text.as_str(), rows[0][1].text.as_str()), ("x|y", "2 | 3"));
        assert_eq!(rows[1].len(), 2);
        assert!(matches!(blocks[1], Block::Para { .. }));
        assert!(matches!(parse("a | b\nc | d")[0], Block::Para { .. }));
    }

    #[test]
    fn a_bare_address_is_a_link_without_the_sentences_dot() {
        let rich = inline("See (https://a.example/x_(y)). `https://b.example`");
        let links: Vec<_> = rich.runs.iter().filter_map(|r| r.link.clone()).collect();
        assert_eq!(links, [Link::Url("https://a.example/x_(y)".into())]);
        assert_eq!(plain("http https:// x").runs.len(), 1);
    }

    #[test]
    fn nothing_that_can_be_written_breaks_it() {
        for md in [
            "",
            "```",
            "|",
            "|-|",
            "-",
            "1.",
            "#",
            ">",
            "~~~\n~",
            "\\",
            "a\\\nb",
            "\t- x\n\ty",
            "äöü|\n-|",
        ] {
            parse(md);
        }
    }
}
