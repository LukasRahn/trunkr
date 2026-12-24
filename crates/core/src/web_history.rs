//! The browser pane's history (`<data>/browser-history.json`): the pages that loaded, how often
//! and when, which the address field suggests from ([`suggest`]) and the start page shows. One
//! list for every project, in this data folder only: it never syncs. An address in it is what
//! [`stored_url`] leaves of one, so it holds no sign-in code or token.

use serde_json::{Value, json};
use url::Url;

use crate::browser_pane::{
    Engine, Go, address, allowed_url, dev_name, dev_url, search_url, stored_url,
};

/// The most pages kept, and how long one is without a visit.
const PAGES_MAX: usize = 1000;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const KEPT_MS: u64 = 90 * DAY_MS;
/// After this long without a visit, a page counts half.
const HALF_LIFE_MS: u64 = 14 * DAY_MS;
/// The longest title kept, in characters.
const TITLE_MAX: usize = 80;
/// The most rows the field suggests, and the longest text it looks anything up for.
const ROWS_MAX: usize = 8;
const TEXT_MAX: usize = 200;

/// A page the user has been on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visit {
    pub url: String,
    pub title: String,
    pub count: u32,
    /// When it was last loaded, in milliseconds since 1970.
    pub last: u64,
}

impl Visit {
    /// What it is worth: its visits, halved for every [`HALF_LIFE_MS`] since the last one.
    fn worth(&self, now: u64) -> f64 {
        let age = now.saturating_sub(self.last) as f64 / HALF_LIFE_MS as f64;
        f64::from(self.count) * 0.5f64.powf(age)
    }
}

/// A page's title as a row shows it: one line, nothing invisible, at most [`TITLE_MAX`] characters.
/// The page wrote it.
fn plain_title(title: &str) -> String {
    let line = |c: char| if c.is_control() || c.is_whitespace() { ' ' } else { c };
    let shown = title.chars().filter(|c| !crate::agent_tools::invisible(*c)).map(line);
    shown.collect::<String>().trim().chars().take(TITLE_MAX).collect()
}

/// Notes a load of the page at `url` that ended well. Whether `pages` changed: what may not be
/// kept (a file, no web page) changes nothing.
pub fn record(pages: &mut Vec<Visit>, url: &str, title: &str, now: u64) -> bool {
    let Some(url) = allowed_url(&stored_url(url)) else { return false };
    let title = plain_title(title);
    match pages.iter_mut().find(|page| page.url == url) {
        Some(page) => {
            page.count = page.count.saturating_add(1);
            page.last = now;
            if !title.is_empty() {
                page.title = title;
            }
        }
        None => pages.push(Visit { url, title, count: 1, last: now }),
    }
    prune(pages, now);
    true
}

/// The page at `url` says its title only after its load: no visit more. Whether it changed.
pub fn retitle(pages: &mut [Visit], url: &str, title: &str) -> bool {
    let (url, title) = (stored_url(url), plain_title(title));
    match pages.iter_mut().find(|page| page.url == url) {
        Some(page) if !title.is_empty() && page.title != title => {
            page.title = title;
            true
        }
        _ => false,
    }
}

/// Takes the page at `url`, as a row has it, out of the list. Whether it was there.
pub fn remove(pages: &mut Vec<Visit>, url: &str) -> bool {
    let before = pages.len();
    pages.retain(|page| page.url != url);
    pages.len() != before
}

/// Drops what is too old, then the pages worth least beyond [`PAGES_MAX`].
fn prune(pages: &mut Vec<Visit>, now: u64) {
    pages.retain(|page| now.saturating_sub(page.last) <= KEPT_MS);
    if pages.len() > PAGES_MAX {
        pages.sort_by(|a, b| b.worth(now).total_cmp(&a.worth(now)));
        pages.truncate(PAGES_MAX);
    }
}

/// The last `max` pages, newest first.
pub fn recent(pages: &[Visit], max: usize) -> Vec<&Visit> {
    let mut list: Vec<&Visit> = pages.iter().collect();
    list.sort_by_key(|page| std::cmp::Reverse(page.last));
    list.truncate(max);
    list
}

/// The history as its file has it: untrusted, so every address is judged again and none is from
/// the future.
pub fn parse(raw: &Value, now: u64) -> Vec<Visit> {
    let mut pages: Vec<Visit> = Vec::new();
    let rows = raw.get("pages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    for row in rows {
        let count = row.get("count").and_then(Value::as_u64).unwrap_or(1);
        let last = row.get("last").and_then(Value::as_u64).unwrap_or_default();
        take(&mut pages, row, count.clamp(1, u32::MAX.into()) as u32, last.min(now));
    }
    prune(&mut pages, now);
    pages
}

/// The recent pages an older version kept (`browser-recent.json`, a list of `url` and `title`,
/// newest first), each as one visit at `at`.
pub fn parse_recent(raw: &Value, at: u64) -> Vec<Visit> {
    let mut pages = Vec::new();
    for (n, row) in raw.as_array().map(Vec::as_slice).unwrap_or_default().iter().enumerate() {
        // Their order is kept by a millisecond each.
        take(&mut pages, row, 1, at.saturating_sub(n as u64));
    }
    prune(&mut pages, at);
    pages
}

/// Adds one row of a file, unless its address may not be kept or is there already.
fn take(pages: &mut Vec<Visit>, row: &Value, count: u32, last: u64) {
    let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default();
    let Some(url) = allowed_url(&stored_url(text("url"))) else { return };
    // Judging a file longer than any we write would take long.
    if pages.len() < 2 * PAGES_MAX && !pages.iter().any(|page| page.url == url) {
        pages.push(Visit { url, title: plain_title(text("title")), count, last });
    }
}

/// The history as its file stores it.
pub fn to_json(pages: &[Visit]) -> Value {
    let row = |page: &Visit| json!({"url": page.url, "title": page.title, "count": page.count, "last": page.last});
    json!({"v": 1, "pages": pages.iter().map(row).collect::<Vec<_>>()})
}

/// What a row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowKind {
    /// What Enter does with the text as it is.
    Enter(Go),
    /// A dev server of this computer that answers, by its port.
    Server(u16),
    /// A page of the history.
    Page,
}

/// A row under the address field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub kind: RowKind,
    /// The page's title, the words searched for, or a file's name; may be empty.
    pub title: String,
    /// The address it loads; a file's is its path.
    pub url: String,
}

impl Row {
    /// The row of the dev server on `port`.
    pub fn server(port: u16) -> Row {
        Row { kind: RowKind::Server(port), title: dev_name(port).to_owned(), url: dev_url(port) }
    }

    pub fn page(page: &Visit) -> Row {
        Row { kind: RowKind::Page, title: page.title.clone(), url: page.url.clone() }
    }
}

/// The rows for a text typed into the address field, at most [`ROWS_MAX`]. The first is always
/// what Enter does; a refused text has none, and its caller says why ([`address`]). Then the
/// servers that answer (`servers`) and the pages that hold every word of the text in their host,
/// path or title: those whose host starts with it first, then a label of the host, then a word of
/// path or title, then the rest; within each the ones worth most.
pub fn suggest(
    text: &str,
    history: &[Visit],
    servers: &[u16],
    engine: Engine,
    now: u64,
) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    if let Ok(go) = address(text) {
        let (title, url) = match &go {
            Go::Page(url) => {
                let page = history.iter().find(|page| page.url == *url);
                (page.map(|page| page.title.clone()).unwrap_or_default(), url.clone())
            }
            Go::Search(query) => (query.clone(), search_url(engine, query)),
            Go::File(path) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                (name, path.display().to_string())
            }
        };
        rows.push(Row { kind: RowKind::Enter(go), title, url });
    }
    let text = text.trim().to_lowercase();
    let typed = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://"));
    let typed = typed.unwrap_or(&text);
    let typed = typed.strip_prefix("www.").unwrap_or(typed);
    if typed.is_empty() || text.chars().count() > TEXT_MAX {
        return rows;
    }

    let mut found: Vec<(u8, f64, u64, Row)> = Vec::new();
    for port in servers {
        let row = Row::server(*port);
        // One that answers now stands before the pages of its class.
        if let Some(class) = class(typed, &row.url, &row.title) {
            found.push((class, f64::INFINITY, now, row));
        }
    }
    for page in history {
        if let Some(class) = class(typed, &page.url, &page.title) {
            found.push((class, page.worth(now), page.last, Row::page(page)));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)).then(b.2.cmp(&a.2)));
    for (.., row) in found {
        if rows.len() < ROWS_MAX && !rows.iter().any(|r| r.url == row.url) {
            rows.push(row);
        }
    }
    rows
}

/// How well a page answers `typed` (lower case, without scheme and `www.`), 0 the best; `None`
/// when a word of it is nowhere in the page's host, path or title.
fn class(typed: &str, url: &str, title: &str) -> Option<u8> {
    let u = Url::parse(url).ok()?;
    let host = u.host_str()?.strip_prefix("www.").unwrap_or(u.host_str()?);
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    let site = format!("{host}{port}{}", u.path()).to_lowercase();
    let title = title.to_lowercase();
    if !typed.split_whitespace().all(|word| site.contains(word) || title.contains(word)) {
        return None;
    }
    let word_starts = |text: &str| {
        text.match_indices(typed)
            .any(|(at, _)| !text[..at].ends_with(|c: char| c.is_alphanumeric()))
    };
    Some(if site.starts_with(typed) {
        0
    } else if host.split('.').any(|label| label.starts_with(typed)) {
        1
    } else if word_starts(&site) || word_starts(&title) {
        2
    } else {
        3
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000 * DAY_MS;

    fn visit(url: &str, title: &str, count: u32, days_ago: u64) -> Visit {
        Visit { url: url.into(), title: title.into(), count, last: NOW - days_ago * DAY_MS }
    }

    fn urls(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|row| row.url.as_str()).collect()
    }

    fn suggested(text: &str, history: &[Visit], servers: &[u16]) -> Vec<Row> {
        suggest(text, history, servers, Engine::DuckDuckGo, NOW)
    }

    #[test]
    fn the_first_row_is_what_enter_does() {
        let history = [visit("https://example.com/", "Example", 1, 0)];
        for text in ["example.com", "http://localhost:5173/a", "2.5", "note: fix this"] {
            let rows = suggested(text, &history, &[]);
            assert_eq!(rows[0].kind, RowKind::Enter(address(text).unwrap()), "{text}");
        }
        // The page Enter opens is not there twice, and its title is known.
        let rows = suggested("example.com", &history, &[]);
        assert_eq!((rows.len(), rows[0].title.as_str()), (1, "Example"));
        let rows = suggested("two words", &[], &[]);
        assert_eq!(rows[0].title, "two words");
        assert_eq!(rows[0].url, "https://duckduckgo.com/?q=two+words");
        // A refused text opens nothing, yet the pages it finds stay.
        assert!(suggested("javascript:x", &history, &[]).is_empty());
        assert!(suggested("", &history, &[]).is_empty());
    }

    #[test]
    fn a_better_match_comes_first_then_the_page_worth_more() {
        let history = [
            visit("https://news.example/a", "All about git", 50, 0),
            visit("https://docs.github.example/", "Docs", 1, 0),
            visit("https://www.github.com/old", "Old", 8, 56),
            visit("https://github.com/new", "New", 2, 0),
            visit("https://example.org/digit", "Digits", 90, 0),
            visit("https://other.example/", "Other", 90, 0),
        ];
        let rows = suggested("git", &history, &[]);
        let want = [
            "https://duckduckgo.com/?q=git",
            // Eight visits, four half-lives ago, are worth half of one.
            "https://github.com/new",
            "https://www.github.com/old",
            "https://docs.github.example/",
            "https://news.example/a",
            "https://example.org/digit",
        ];
        // `docs.github.example` has the label; the others only a word or a part of one.
        assert_eq!(urls(&rows), want);
        // Every word must be there, whatever its case and wherever it is.
        let rows = suggested("GIT about", &history, &[]);
        assert_eq!(urls(&rows[1..]), ["https://news.example/a"]);
        // The scheme and `www.` are no part of what is looked for.
        let rows = suggested("https://www.github.com/n", &history, &[]);
        assert_eq!(urls(&rows[1..]), ["https://github.com/new"]);
    }

    #[test]
    fn a_server_that_answers_is_offered_once_and_the_rows_are_few() {
        let page = visit("http://localhost:5173/", "Shop", 9, 0);
        let rows = suggested("local", std::slice::from_ref(&page), &[5173, 3000]);
        assert_eq!(rows[1].kind, RowKind::Server(5173));
        assert_eq!(rows.iter().filter(|r| r.url == page.url).count(), 1);
        assert_eq!(suggested("vite", &[], &[5173])[1].kind, RowKind::Server(5173));
        let many: Vec<Visit> =
            (0..20).map(|n| visit(&format!("https://e{n}.example/"), "", 1, 0)).collect();
        assert_eq!(suggested("example", &many, &[]).len(), ROWS_MAX);
        assert_eq!(suggested(&"e".repeat(201), &many, &[]).len(), 1);
    }

    #[test]
    fn a_visit_is_counted_and_holds_no_secret() {
        let mut pages = Vec::new();
        assert!(record(&mut pages, "https://example.com/cb?code=1", "Signing in", NOW - 5));
        assert!(record(&mut pages, "https://example.com/cb?code=2", " Done\u{202e}\n ", NOW));
        assert_eq!(pages, [visit("https://example.com/cb", "Done", 2, 0)]);
        assert!(retitle(&mut pages, "https://example.com/cb?code=2", "Welcome"));
        assert!(!retitle(&mut pages, "https://example.com/cb", "Welcome"));
        assert_eq!((pages[0].title.as_str(), pages[0].count), ("Welcome", 2));
        for not in ["", "file:///C:/a.html", "about:blank", "data:text/html,x"] {
            assert!(!record(&mut pages, not, "x", NOW), "{not}");
        }
        record(&mut pages, "https://long.example/", &"x".repeat(500), NOW);
        assert_eq!(pages[1].title.chars().count(), TITLE_MAX);
        assert!(remove(&mut pages, "https://example.com/cb") && pages.len() == 1);
        assert!(!remove(&mut pages, "https://example.com/cb"));
    }

    #[test]
    fn the_list_keeps_what_is_worth_most_and_not_too_old() {
        let page = |n: usize| format!("https://e{n}.example/");
        let mut pages: Vec<Visit> =
            (0..PAGES_MAX).map(|n| visit(&page(n), "", 2, (n % 80) as u64)).collect();
        pages[7] = visit(&page(7), "", 1, 89);
        record(&mut pages, "https://new.example/", "", NOW);
        assert_eq!(pages.len(), PAGES_MAX);
        assert!(!pages.iter().any(|p| p.url == page(7)));
        assert_eq!(recent(&pages, 6).len(), 6);
        record(&mut pages, "https://new.example/", "", NOW + 88 * DAY_MS);
        assert!(pages.iter().all(|p| p.last >= NOW - 2 * DAY_MS), "the rest is over 90 days old");
        assert_eq!(recent(&pages, 1)[0].url, "https://new.example/");
    }

    #[test]
    fn the_file_comes_back_as_written_and_is_judged_again() {
        let pages =
            vec![visit("https://example.com/a", "A", 3, 1), visit("http://nas/x", "Films", 1, 2)];
        assert_eq!(parse(&to_json(&pages), NOW), pages);
        let edited = json!({"v": 1, "pages": [
            {"url": "javascript:alert(1)", "title": "x", "count": 1, "last": NOW},
            {"url": "http://localhost:1/?token=1", "title": 7, "count": -4, "last": NOW * 2},
            {"url": "http://localhost:1/", "title": "again", "count": 1, "last": NOW},
            {"url": "https://old.example/", "title": "", "count": 9, "last": 1},
            "junk",
        ]});
        assert_eq!(parse(&edited, NOW), [visit("http://localhost:1/", "", 1, 0)]);
        assert!(parse(&json!([]), NOW).is_empty() && parse(&json!(null), NOW).is_empty());
        // The older list: newest first, one visit each.
        let old = json!([
            {"url": "http://localhost:3000/", "title": "App"},
            {"url": "http://localhost:5173/", "title": "Shop"},
        ]);
        let pages = parse_recent(&old, NOW);
        assert_eq!(recent(&pages, 9)[0].url, "http://localhost:3000/");
        assert!(pages.iter().all(|p| p.count == 1 && p.last <= NOW));
    }
}
