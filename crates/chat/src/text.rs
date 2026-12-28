//! An agent's Markdown as blocks: what a note has (`trunkr_core::markdown`, whose inline styles
//! this uses), and what agents write besides: nested and numbered lists, tasks, tables, code in a
//! list, bare addresses.

use std::ops::Range;

use trunkr_core::markdown::{self, Link, Rich, Run};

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
    Table {
        align: Vec<Align>,
        head: Vec<Rich>,
        rows: Vec<Vec<Rich>>,
    },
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

pub fn parse(md: &str) -> Vec<Block> {
    let src = md.replace("\r\n", "\n").replace('\0', "");
    let lines: Vec<&str> = src.split('\n').collect();
    let mut out = Vec::new();
    let mut open: Option<(Open, String)> = None;
    // The columns the open list's texts begin at, outermost first.
    let mut list: Vec<usize> = Vec::new();
    let mut blank = false;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim_end();
        let body = line.trim_start_matches([' ', '\t']);
        let column = indent(line);
        i += 1;
        if body.is_empty() {
            flush(&mut open, &mut out);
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
        if let Some((fence, lang)) = fence(body) {
            flush(&mut open, &mut out);
            let mut code: Vec<&str> = Vec::new();
            let mut closed = false;
            while i < lines.len() {
                let l = lines[i];
                i += 1;
                let t = l.trim();
                if t.len() >= fence.len()
                    && t.starts_with(fence)
                    && t.chars().all(|c| fence.starts_with(c))
                {
                    closed = true;
                    break;
                }
                code.push(strip(l, column));
            }
            out.push(Block::Code {
                depth,
                lang: lang.to_owned(),
                text: code.join("\n"),
                open: !closed,
            });
            continue;
        }
        let hashes = body.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&hashes) && body[hashes..].starts_with([' ', '\t']) {
            flush(&mut open, &mut out);
            list.clear();
            let text = body[hashes..].trim().trim_end_matches('#').trim_end();
            out.push(Block::Heading { level: hashes as u8, text: inline(text) });
            continue;
        }
        if rule(body) {
            flush(&mut open, &mut out);
            list.clear();
            out.push(Block::Rule);
            continue;
        }
        if let Some(quoted) = body.strip_prefix('>') {
            let quoted = quoted.trim();
            match &mut open {
                Some((Open::Quote, text)) => {
                    text.push(if quoted.is_empty() { '\n' } else { ' ' });
                    text.push_str(quoted);
                }
                _ => {
                    flush(&mut open, &mut out);
                    open = Some((Open::Quote, quoted.to_owned()));
                }
            }
            continue;
        }
        if body.contains('|')
            && let Some(align) = lines.get(i).and_then(|l| delimiter(l.trim()))
        {
            let head = cells(body);
            if head.len() == align.len() && align.len() <= MAX_COLUMNS {
                flush(&mut open, &mut out);
                i += 1;
                let mut rows = Vec::new();
                while let Some(l) = lines.get(i).map(|l| l.trim()).filter(|l| l.contains('|')) {
                    let mut row: Vec<Rich> = cells(l).iter().map(|c| inline(c)).collect();
                    row.resize(align.len(), Rich::default());
                    rows.push(row);
                    i += 1;
                }
                let head = head.iter().map(|c| inline(c)).collect();
                out.push(Block::Table { align, head, rows });
                continue;
            }
        }
        if let Some((mark, text)) = marker(body) {
            flush(&mut open, &mut out);
            while list.last().is_some_and(|c| column < *c) {
                list.pop();
            }
            let depth = list.len().min(MAX_DEPTH as usize) as u8;
            // Two columns in is further in, however wide the mark was.
            list.push(column + 2);
            open = Some((Open::Item(depth, mark), text.to_owned()));
            continue;
        }
        match &mut open {
            // A line goes on with the text before it; two spaces or a backslash break it.
            Some((_, text)) if !was_blank => {
                let hard = lines[i - 2].ends_with("  ") || text.ends_with('\\');
                if text.ends_with('\\') {
                    text.pop();
                }
                text.push(if hard { '\n' } else { ' ' });
                text.push_str(body);
            }
            _ => {
                flush(&mut open, &mut out);
                open = Some((Open::Para(depth), body.to_owned()));
            }
        }
    }
    flush(&mut open, &mut out);
    out
}

fn flush(open: &mut Option<(Open, String)>, out: &mut Vec<Block>) {
    let Some((what, text)) = open.take() else { return };
    let text = inline(&text);
    out.push(match what {
        Open::Para(depth) => Block::Para { depth, text },
        Open::Item(depth, mark) => Block::Item { depth, mark, text },
        Open::Quote => Block::Quote(text),
    });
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

/// A fence's marks and the language behind them.
fn fence(body: &str) -> Option<(&str, &str)> {
    let mark = body.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = body.bytes().take_while(|b| *b == mark as u8).count();
    let info = body[n..].trim();
    if n < 3 || (mark == '`' && info.contains('`')) {
        return None;
    }
    Some((&body[..n], info.split([' ', '{', ',']).next().unwrap_or("")))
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
