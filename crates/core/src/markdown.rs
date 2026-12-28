//! A note's Markdown as blocks of styled text: fenced code, ATX headings, lists, blockquotes,
//! rules, bold, italic, inline code, links and `[[wikilinks]]`. Not CommonMark: the same small,
//! predictable subset. It becomes [`Block`]s whose text carries [`Run`]s, which the app draws.
//!
//! The scanners are linear (#516): a failed bracket attempt resumes after the terminator it already
//! looked at, so a long paragraph of `[[a` costs one pass.

use std::ops::Range;

use url::Url;

use crate::js::js_space;

/// One block of a note.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// `#` to `######`.
    Heading {
        level: u8,
        text: Rich,
    },
    Para(Rich),
    List {
        ordered: bool,
        items: Vec<Rich>,
    },
    Quote(Rich),
    Rule,
    /// A fenced block, its lines as written.
    Code(String),
}

/// Text with its styles: `runs` cover `text` from start to end, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rich {
    pub text: String,
    pub runs: Vec<Run>,
}

/// A stretch of a [`Rich`] text in one style.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub range: Range<usize>,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub link: Option<Link>,
}

/// Where a run leads when clicked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// An `http(s)` or scheme-less address; any other scheme is no link.
    Url(String),
    /// A `[[wikilink]]`'s target as written (before `|`): the app makes it a note's slug.
    Note(String),
}

/// Whether a link's `label` names an address on another host than its target `url` leads to
/// (#510): `[https://github.com/login](https://evil.example/…)`, `[www.github.com](…)`. A click
/// on one asks first. Each word of the label counts (`Sign in at https://github.com/login`), and
/// only a word with a scheme or a leading `www.` names an address: a bare `name.tld` is as often
/// a file (`README.md`, `main.rs`). An address with a user name (`https://github.com@evil.example`
/// is a user `github.com` at evil.example) always asks. Plain words never ask; nor does the named
/// host's `www.` or another subdomain of it, or a target that opens nothing (only http(s)). A
/// word with `://` or a leading `www.` that does not parse (`https://github.com:99999/login`),
/// or parses to no host (`URL:https://github.com/login`), asks too (#741).
// shortcut: a bare `github.com` label names no host here; a list of real top-level domains
// beside the file endings would catch it, if such a link is ever seen in an agent's answer.
pub fn link_misleads(label: &str, url: &str) -> bool {
    let web = Url::parse(url.trim()).ok().filter(|u| matches!(u.scheme(), "http" | "https"));
    let Some(target) = web.and_then(|u| Some(u.host_str()?.to_ascii_lowercase())) else {
        return false;
    };
    label.split_whitespace().any(|word| {
        let word = word
            .trim_start_matches(['(', '<', '"', '\''])
            .trim_end_matches([')', '>', '"', '\'', '.', ',', ';', ':']);
        let named = if word.contains("://") {
            // An address that does not parse names a host no one can check (#741): it asks.
            let Ok(named) = Url::parse(word) else { return true };
            Some(named)
        } else if word.get(..4).is_some_and(|w| w.eq_ignore_ascii_case("www.")) {
            let Ok(named) = Url::parse(&format!("https://{word}")) else { return true };
            Some(named)
        } else {
            None
        };
        let Some(named) = named else { return false };
        if !named.username().is_empty() || named.password().is_some() {
            return true;
        }
        // A word with `://` that parses to no host (`URL:https://github.com`) names none to check.
        let Some(host) = named.host_str().map(str::to_ascii_lowercase) else { return true };
        let host = host.strip_prefix("www.").unwrap_or(&host);
        target != host && !target.ends_with(&format!(".{host}"))
    })
}

/// The address `url` as a browser reads it, cut before and after its host; `None`: no web page.
pub fn around_host(url: &str) -> Option<(String, String, String)> {
    use url::Position::{AfterHost, BeforeHost};
    let url = Url::parse(url.trim()).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
    let part = |s: &str| s.to_owned();
    Some((part(&url[..BeforeHost]), part(&url[BeforeHost..AfterHost]), part(&url[AfterHost..])))
}

/// `md` as blocks (`renderMarkdown`): CRLF read as LF, a NUL dropped.
pub fn parse(md: &str) -> Vec<Block> {
    let src = md.replace("\r\n", "\n").replace('\0', "");
    let lines: Vec<&str> = src.split('\n').collect();
    let mut out = Writer::default();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].starts_with("```") {
            out.flush();
            let mut code = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].starts_with("```") {
                code.push(lines[i]);
                i += 1;
            }
            out.blocks.push(Block::Code(code.join("\n")));
            i += 1;
            continue;
        }
        line(lines[i], &mut out);
        i += 1;
    }
    out.flush();
    out.blocks
}

/// The blocks that span lines: a paragraph, a list and a quote; at most one is open.
#[derive(Default)]
struct Writer {
    blocks: Vec<Block>,
    para: Vec<String>,
    list: Option<(bool, Vec<String>)>,
    quote: Option<Vec<String>>,
}

impl Writer {
    fn flush_para(&mut self) {
        if !self.para.is_empty() {
            let text = std::mem::take(&mut self.para).join(" ");
            self.blocks.push(Block::Para(inline(&text)));
        }
    }

    fn flush_list(&mut self) {
        if let Some((ordered, items)) = self.list.take() {
            let items = items.iter().map(|i| inline(i)).collect();
            self.blocks.push(Block::List { ordered, items });
        }
    }

    fn flush_quote(&mut self) {
        if let Some(lines) = self.quote.take() {
            self.blocks.push(Block::Quote(inline(&lines.join(" "))));
        }
    }

    fn flush(&mut self) {
        self.flush_para();
        self.flush_list();
        self.flush_quote();
    }

    fn block(&mut self, b: Block) {
        self.flush();
        self.blocks.push(b);
    }
}

/// JavaScript's `.`: anything but a line break, so a line holding one matches no `(.*)$`.
fn dot_line(s: &str) -> bool {
    !s.contains(['\r', '\u{2028}', '\u{2029}'])
}

/// JavaScript's `String.prototype.trim`.
fn js_trim(s: &str) -> &str {
    s.trim_matches(js_space)
}

/// `rest` after one or more JavaScript spaces (`\s+(.*)$`), or `None`.
fn after_spaces(rest: &str) -> Option<&str> {
    let body = rest.trim_start_matches(js_space);
    (body.len() < rest.len() && dot_line(body)).then_some(body)
}

/// One line that is not a fence, by the first pattern that matches.
fn line(l: &str, out: &mut Writer) {
    let hashes = l.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes)
        && let Some(text) = after_spaces(&l[hashes..])
    {
        let text = inline(js_trim(text));
        return out.block(Block::Heading { level: hashes as u8, text });
    }
    if is_rule(l) {
        return out.block(Block::Rule);
    }
    if let Some(rest) = l.strip_prefix('>') {
        let mut chars = rest.chars();
        let body = match chars.next() {
            Some(c) if js_space(c) => chars.as_str(),
            _ => rest,
        };
        if dot_line(body) {
            out.flush_para();
            out.flush_list();
            out.quote.get_or_insert_with(Vec::new).push(body.to_owned());
            return;
        }
    }
    let ul = l.strip_prefix(['-', '*']).and_then(after_spaces);
    let ol = l
        .find(|c: char| !c.is_ascii_digit())
        .filter(|&n| n > 0)
        .and_then(|n| l[n..].strip_prefix('.'))
        .and_then(after_spaces);
    if let Some((ordered, text)) = ul.map(|t| (false, t)).or(ol.map(|t| (true, t))) {
        out.flush_para();
        out.flush_quote();
        if out.list.as_ref().is_some_and(|(o, _)| *o != ordered) {
            out.flush_list();
        }
        out.list.get_or_insert_with(|| (ordered, Vec::new())).1.push(text.to_owned());
        return;
    }
    if l.chars().all(js_space) {
        return out.flush();
    }
    out.flush_list();
    out.flush_quote();
    out.para.push(js_trim(l).to_owned());
}

/// `^(-{3,}|\*{3,})\s*$`.
fn is_rule(l: &str) -> bool {
    let Some(mark) = l.chars().next().filter(|c| matches!(c, '-' | '*')) else { return false };
    let run = l.chars().take_while(|&c| c == mark).count();
    run >= 3 && l[run..].chars().all(js_space)
}

// ---- inline ------------------------------------------------------------------------------------

/// A piece of a line on its way to runs: a character, a mark emphasis put in, or a piece the
/// emphasis passes must not look into.
#[derive(Clone, Debug)]
enum Tok {
    Char(char),
    Open(Style),
    Close(Style),
    Code(String),
    Link { label: Vec<Tok>, link: Link },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    Bold,
    Italic,
}

fn is(t: Option<&Tok>, c: char) -> bool {
    matches!(t, Some(Tok::Char(x)) if *x == c)
}

/// The next `c` at or after `from`.
fn find(toks: &[Tok], c: char, from: usize) -> Option<usize> {
    (from..toks.len()).find(|&i| is(toks.get(i), c))
}

fn plain(toks: &[Tok]) -> String {
    let mut s = String::new();
    for t in toks {
        match t {
            Tok::Char(c) => s.push(*c),
            Tok::Code(code) => s.push_str(code),
            Tok::Link { label, .. } => s.push_str(&plain(label)),
            Tok::Open(_) | Tok::Close(_) => {}
        }
    }
    s
}

/// A line of Markdown as styled text (`inline`): code spans first, then wikilinks, then links,
/// each kept whole; then bold and italic over the rest.
pub fn inline(text: &str) -> Rich {
    let chars: Vec<Tok> = text.chars().map(Tok::Char).collect();
    let toks = links(wikilinks(code_spans(chars)));
    let mut rich = Rich::default();
    push_runs(&emphasize(toks), &mut rich, (0, 0), None);
    rich
}

/// `` `code` ``: a backtick, at least one character that is none, and the next backtick.
fn code_spans(toks: Vec<Tok>) -> Vec<Tok> {
    let mut out = Vec::with_capacity(toks.len());
    let mut i = 0;
    while i < toks.len() {
        if is(toks.get(i), '`')
            && let Some(r) = find(&toks, '`', i + 1).filter(|&r| r > i + 1)
        {
            out.push(Tok::Code(plain(&toks[i + 1..r])));
            i = r + 1;
            continue;
        }
        out.push(toks[i].clone());
        i += 1;
    }
    out
}

/// `[[target]]` and `[[target|alias]]` (`replaceWikilinks`).
fn wikilinks(toks: Vec<Tok>) -> Vec<Tok> {
    let mut out = Vec::with_capacity(toks.len());
    let (mut done, mut from) = (0, 0);
    let opener = |from: usize| {
        (from..toks.len().saturating_sub(1))
            .find(|&i| is(toks.get(i), '[') && is(toks.get(i + 1), '['))
    };
    while let Some(s) = opener(from) {
        // No `]` anywhere after: no later `[[` can close either.
        let Some(r) = find(&toks, ']', s + 2) else { break };
        if r >= s + 3 && is(toks.get(r + 1), ']') {
            out.extend_from_slice(&toks[done..s]);
            let inner = &toks[s + 2..r];
            let bar = inner.iter().position(|t| is(Some(t), '|'));
            let target = plain(&inner[..bar.unwrap_or(inner.len())]);
            let label = match bar {
                // `raw.split('|')`: the alias ends at a second `|`.
                Some(b) => {
                    let rest = &inner[b + 1..];
                    &rest[..rest.iter().position(|t| is(Some(t), '|')).unwrap_or(rest.len())]
                }
                None => inner,
            };
            out.push(Tok::Link { label: emphasize(trim(label)), link: Link::Note(target) });
            done = r + 2;
            from = r + 2;
        } else {
            from = r + 1;
        }
    }
    out.extend_from_slice(&toks[done..]);
    out
}

/// `[label](url)` (`replaceLinks`): the url runs to the first `)` or space. A link to a scheme
/// other than http(s) keeps its label as plain text.
fn links(toks: Vec<Tok>) -> Vec<Tok> {
    let mut out = Vec::with_capacity(toks.len());
    let (mut done, mut from) = (0, 0);
    let is_stop = |t: &Tok| matches!(t, Tok::Char(c) if *c == ')' || js_space(*c));
    // The first `)` or space at or after `stop_from` (`stop_at`): attempts only move forward, so
    // the url scans add up to one pass.
    let (mut stop_from, mut stop_at) = (usize::MAX, toks.len());
    while let Some(s) = find(&toks, '[', from) {
        let Some(r) = find(&toks, ']', s + 1) else { break };
        if r >= s + 2 && is(toks.get(r + 1), '(') {
            let p = r + 2;
            if stop_from == usize::MAX || p < stop_from || stop_at < p {
                stop_from = p;
                stop_at = (p..toks.len()).find(|&i| is_stop(&toks[i])).unwrap_or(toks.len());
            }
            let stop = stop_at;
            if stop >= r + 3 && is(toks.get(stop), ')') {
                out.extend_from_slice(&toks[done..s]);
                let label = &toks[s + 1..r];
                let url = plain(&toks[r + 2..stop]);
                match safe_url(&url) {
                    true => out
                        .push(Tok::Link { label: emphasize(label.to_vec()), link: Link::Url(url) }),
                    false => out.extend_from_slice(label),
                }
                done = stop + 1;
                from = stop + 1;
                continue;
            }
        }
        from = r + 1;
    }
    out.extend_from_slice(&toks[done..]);
    out
}

/// A label trimmed of JavaScript spaces at both ends.
fn trim(toks: &[Tok]) -> Vec<Tok> {
    let space = |t: &Tok| matches!(t, Tok::Char(c) if js_space(*c));
    let start = toks.iter().position(|t| !space(t)).unwrap_or(toks.len());
    let end = toks.iter().rposition(|t| !space(t)).map_or(start, |e| e + 1);
    toks[start..end].to_vec()
}

/// Only http(s) and scheme-less addresses (`safeUrl`): any `:` before the first `/`, `?` or `#`
/// is a scheme, after control characters are dropped (they could hide one).
pub fn safe_url(url: &str) -> bool {
    let u: String = js_trim(url).chars().filter(|c| (*c as u32) > 0x1f).collect();
    let lower = u.to_ascii_lowercase();
    if lower.starts_with("http:") || lower.starts_with("https:") {
        return true;
    }
    let head = u.split(['/', '?', '#']).next().unwrap_or("");
    !head.contains(':')
}

/// `**bold**`, then `*italic*` (`emphasize`): the delimiters become marks.
fn emphasize(toks: Vec<Tok>) -> Vec<Tok> {
    italic(bold(toks))
}

/// `\*\*([^*]+)\*\*`, left to right.
fn bold(toks: Vec<Tok>) -> Vec<Tok> {
    let mut out = Vec::with_capacity(toks.len());
    let mut i = 0;
    while i < toks.len() {
        if is(toks.get(i), '*') && is(toks.get(i + 1), '*') {
            let r = find(&toks, '*', i + 2);
            if let Some(r) = r.filter(|&r| r > i + 2 && is(toks.get(r + 1), '*')) {
                out.push(Tok::Open(Style::Bold));
                out.extend_from_slice(&toks[i + 2..r]);
                out.push(Tok::Close(Style::Bold));
                i = r + 2;
                continue;
            }
        }
        out.push(toks[i].clone());
        i += 1;
    }
    out
}

/// `(^|[^*])\*([^*]+)\*`, left to right: the opening `*` follows no `*` of its own match's past.
fn italic(mut toks: Vec<Tok>) -> Vec<Tok> {
    // Where the next match may start: its prefix character is at or after it.
    let mut pos = 0;
    let mut q = 0;
    while q < toks.len() {
        let opens =
            is(toks.get(q), '*') && (q == 0 && pos == 0 || q > pos && !is(toks.get(q - 1), '*'));
        if opens && let Some(r) = find(&toks, '*', q + 1).filter(|&r| r > q + 1) {
            toks[q] = Tok::Open(Style::Italic);
            toks[r] = Tok::Close(Style::Italic);
            pos = r + 1;
            q = r + 1;
            continue;
        }
        q += 1;
    }
    toks
}

/// The marks and pieces as runs, `depth` the open bold and italic marks.
fn push_runs(toks: &[Tok], rich: &mut Rich, mut depth: (u32, u32), link: Option<&Link>) {
    for t in toks {
        match t {
            Tok::Open(Style::Bold) => depth.0 += 1,
            Tok::Close(Style::Bold) => depth.0 = depth.0.saturating_sub(1),
            Tok::Open(Style::Italic) => depth.1 += 1,
            Tok::Close(Style::Italic) => depth.1 = depth.1.saturating_sub(1),
            Tok::Char(c) => push(rich, &c.to_string(), depth, false, link),
            Tok::Code(code) => push(rich, code, depth, true, link),
            Tok::Link { label, link: to } => push_runs(label, rich, depth, Some(to)),
        }
    }
}

fn push(rich: &mut Rich, text: &str, depth: (u32, u32), code: bool, link: Option<&Link>) {
    if text.is_empty() {
        return;
    }
    let start = rich.text.len();
    rich.text.push_str(text);
    let (bold, italic) = (depth.0 > 0, depth.1 > 0);
    if let Some(last) = rich.runs.last_mut()
        && last.bold == bold
        && last.italic == italic
        && last.code == code
        && last.link.as_ref() == link
        && last.range.end == start
    {
        last.range.end = rich.text.len();
        return;
    }
    let range = start..rich.text.len();
    rich.runs.push(Run { range, bold, italic, code, link: link.cloned() });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text's runs as `text[style]` pieces: b bold, i italic, c code, u url, n note.
    fn shape(r: &Rich) -> String {
        r.runs
            .iter()
            .map(|run| {
                let mut tags = String::new();
                for (on, tag) in [(run.bold, 'b'), (run.italic, 'i'), (run.code, 'c')] {
                    if on {
                        tags.push(tag);
                    }
                }
                match &run.link {
                    Some(Link::Url(u)) => tags.push_str(&format!("u={u}")),
                    Some(Link::Note(n)) => tags.push_str(&format!("n={n}")),
                    None => {}
                }
                let text = &r.text[run.range.clone()];
                if tags.is_empty() { text.to_owned() } else { format!("{text}[{tags}]") }
            })
            .collect::<Vec<_>>()
            .join("|")
    }

    fn one(md: &str) -> String {
        shape(&inline(md))
    }

    /// #510: a label that names an address asks when the link leads to another host.
    #[test]
    fn a_label_naming_another_host_misleads() {
        let evil = "https://evil.example/login";
        for label in
            ["https://github.com/login", "HTTP://GitHub.com", "www.github.com", "WWW.github.com/x"]
        {
            assert!(link_misleads(label, evil), "{label}");
        }
        // Its own host (any case, with or without `www.`, a subdomain of it): no question.
        let real = "https://github.com/login";
        for label in ["https://GitHub.com/x", "www.github.com", "  https://www.github.com  "] {
            assert!(!link_misleads(label, real), "{label}");
        }
        assert!(!link_misleads("https://github.com", "https://gist.github.com/a"));
        assert!(link_misleads("https://gist.github.com", "https://github.com.evil.example/"));
        // A user name that reads as a host, and an address among words.
        assert!(link_misleads("https://github.com@evil.example", "https://evil.example/"));
        assert!(link_misleads("https://a:b@github.com", real));
        assert!(link_misleads("Sign in at https://github.com/login", "https://evil.example"));
        assert!(!link_misleads("(https://github.com)", real));
        assert!(!link_misleads("see <www.github.com>.", real));
        // #741: an address that does not parse (here a port out of range) names a host no one
        // can check, so it asks.
        for label in [
            "https://github.com:99999/login",
            "Sign in at https://github.com:99999/login",
            "https://",
            "www.github.com:99999/login",
            "Sign in at www.github.com:99999/login",
            "URL:https://github.com/login",
        ] {
            assert!(link_misleads(label, evil), "{label}");
        }
        // A file's name, plain words, a bare host: no address named, no question.
        let file = "https://github.com/me/app/blob/main/README.md";
        for label in
            ["README.md", "main.rs", "setup.py", "github.com", "the login page", "", "e.g."]
        {
            assert!(!link_misleads(label, file) && !link_misleads(label, evil), "{label}");
        }
        // A target that opens nothing (http(s) only) is no question either.
        assert!(!link_misleads("https://github.com", "evil.example/login"));
        assert!(!link_misleads("https://github.com", "javascript:alert(1)"));
    }

    #[test]
    fn emphasis_code_and_links() {
        assert_eq!(one("a **b** c"), "a |b[b]| c");
        assert_eq!(one("*i* and **b**"), "i[i]| and |b[b]");
        assert_eq!(one("x `a*b*` y"), "x |a*b*[c]| y");
        assert_eq!(one("**bold `code`**"), "bold [b]|code[bc]");
        assert_eq!(
            one("see [docs](https://x.io/a*b) *now*"),
            "see |docs[u=https://x.io/a*b]| |now[i]"
        );
        assert_eq!(one("[**hi**](/rel)"), "hi[bu=/rel]");
        // A disallowed scheme keeps the label, without the link.
        assert_eq!(one("[click](javascript:alert(1))"), "click)");
        assert_eq!(one("[x](mailto:a@b)"), "x");
        assert_eq!(
            one("[[Auth & Sessions]] and [[a|the A]]"),
            "Auth & Sessions[n=Auth & Sessions]| and |the A[n=a]"
        );
        // Unclosed or empty shapes stay text.
        assert_eq!(one("[[a] and [b] (c) [](d) **"), "[[a] and [b] (c) [](d) **");
        assert_eq!(one("***"), "***");
        assert_eq!(one("*a**b*"), "a[i]|*b*");
    }

    #[test]
    fn brackets_right_after_a_failed_one_still_open() {
        // `[a][b](c)`: the first `[` fails at its `]`; the one right after it is a link.
        assert_eq!(one("[a][b](c)"), "[a]|b[u=c]");
        assert_eq!(one("[[a][[b]]"), "[[a]|b[n=b]");
    }

    #[test]
    fn a_long_unclosed_run_is_linear() {
        let text = "[[a".repeat(20_000) + &"[a](b".repeat(20_000);
        let start = std::time::Instant::now();
        assert_eq!(inline(&text).text, text);
        assert!(start.elapsed().as_secs() < 2, "{:?}", start.elapsed());
    }

    #[test]
    fn blocks() {
        let md = "# Title\n\npara one\nline two\n\n- a\n* b\n1. c\n> quote\n> more\n---\n```\ncode *x*\n```\n####### seven\n";
        let blocks = parse(md);
        let kinds: Vec<String> = blocks
            .iter()
            .map(|b| match b {
                Block::Heading { level, text } => format!("h{level}:{}", text.text),
                Block::Para(r) => format!("p:{}", r.text),
                Block::List { ordered, items } => {
                    let items: Vec<&str> = items.iter().map(|i| i.text.as_str()).collect();
                    format!("{}:{}", if *ordered { "ol" } else { "ul" }, items.join(","))
                }
                Block::Quote(r) => format!("q:{}", r.text),
                Block::Rule => "hr".into(),
                Block::Code(c) => format!("code:{c}"),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "h1:Title",
                "p:para one line two",
                "ul:a,b",
                "ol:c",
                "q:quote more",
                "hr",
                "code:code *x*",
                "p:####### seven",
            ]
        );
        // CRLF, an unclosed fence, a heading without a space.
        assert_eq!(
            parse("#x\r\n```\nopen"),
            [Block::Para(inline("#x")), Block::Code("open".into())]
        );
    }

    #[test]
    fn only_web_and_relative_urls_link() {
        for ok in ["https://a.b", "HTTP://x", "/path", "page#frag", "a/b:c", "?q=1:2"] {
            assert!(safe_url(ok), "{ok}");
        }
        for bad in
            ["javascript:x", "data:text/html,x", "java\u{1}script:x", "mailto:a@b", "file:///c"]
        {
            assert!(!safe_url(bad), "{bad}");
        }
    }
}
