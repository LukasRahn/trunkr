//! The link under the pointer: the visible row's whole logical line (the rows it wraps across, as
//! xterm's `_getWindowedLineStrings` joins them), the links a program named in it (OSC 8,
//! `crate::notes`), its web links (`trunkr_core::links`) and, where the pane links them, its file
//! paths (`trunkr_core::terminal_paths`, #848), and the cells the one under the pointer covers.
//!
//! The line is read off the grid into a [`LogicalLine`] of its own first: whether a path is a real
//! file is asked of the disk, and that must not happen with the terminal locked.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, viewport_to_point};
use trunkr_core::links::find_urls;
use trunkr_core::terminal_paths::{MAX_PATH_CANDIDATES, find_terminal_paths, pick_non_overlapping};

use crate::notes::{Notes, Tag};
use crate::osc::{hostname, resolve_osc7};

/// How far a logical line is followed up and down (xterm stops at 2048 characters).
pub(crate) const MAX_ROWS: usize = 64;

/// What a link opens.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Target {
    /// A web address, for the browser.
    Url(String),
    /// A file of the pane's workspace: its path from the root, and the line and column the output
    /// named (1-based).
    File { rel: String, line: Option<u32>, col: Option<u32> },
    /// A file or a folder of this computer outside the workspace: its whole path.
    Outside(PathBuf),
}

/// What a printed path is on this computer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Found {
    /// A file of the pane's workspace: its path from the root.
    Inside(String),
    /// One that is not in it.
    Outside(PathBuf),
}

impl Found {
    fn at(self, line: Option<u32>, col: Option<u32>) -> Target {
        match self {
            Found::Inside(rel) => Target::File { rel, line, col },
            Found::Outside(path) => Target::Outside(path),
        }
    }
}

/// A link on screen: what it opens, and per visible row the columns it covers (inclusive).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Link {
    pub target: Target,
    pub spans: Vec<(usize, usize, usize)>,
    /// What stands on the screen for it, where a program named the address itself: that may say
    /// something else than where it leads.
    pub label: Option<String>,
}

/// Answers what a printed path is on this computer, `None` for nothing.
pub type Files<'a> = &'a mut dyn FnMut(&str) -> Option<Found>;

/// One character of a [`LogicalLine`]: where it starts in the text (bytes and UTF-16 units) and
/// the cell it sits in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Char {
    byte: usize,
    unit: usize,
    line: i32,
    col: usize,
    /// The cell holds a wide character, which covers its spacer too.
    wide: bool,
    /// The number of the link a program named for it.
    link: Option<u64>,
}

/// The logical line under a visible cell, read off the grid: its text, and the cell of every
/// character in it. Two equal ones have the same link (for the same answers about paths): output
/// elsewhere on the screen leaves the line under the pointer equal, a scroll does not.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LogicalLine {
    text: String,
    chars: Vec<Char>,
    /// The character under the pointer, and the address a program named for it.
    hovered: usize,
    named: Option<Arc<str>>,
    /// Where the view is: the grid line of visible row 0 is `-display_offset`.
    display_offset: usize,
    screen_lines: usize,
    cols: usize,
}

/// The logical line over visible cell (`col`, `row`), if there is a cell there.
pub(crate) fn logical_line<T: EventListener>(
    term: &Term<T>,
    notes: &Notes,
    col: usize,
    row: usize,
) -> Option<LogicalLine> {
    let offset = term.grid().display_offset();
    let cols = term.columns();
    if col >= cols || row >= term.screen_lines() {
        return None;
    }
    let mut at = viewport_to_point(offset, Point::new(row, Column(col)));
    // The right half of a wide character is a spacer cell: the character is the cell before it.
    if term.grid()[at].flags.contains(Flags::WIDE_CHAR_SPACER) && at.column.0 > 0 {
        at.column -= 1;
    }
    let wraps = |line: Line| term.grid()[line][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    let (top, bottom) = (term.topmost_line(), term.bottommost_line());
    let mut first = at.line;
    while first > top && wraps(first - 1) && at.line.0 - first.0 < MAX_ROWS as i32 {
        first -= 1;
    }
    let mut last = at.line;
    while last < bottom && wraps(last) && last.0 - at.line.0 < MAX_ROWS as i32 {
        last += 1;
    }
    let mut text = String::new();
    let mut chars: Vec<Char> = Vec::new();
    let mut units = 0;
    let mut hovered = None;
    let mut named = None;
    let mut line = first;
    while line <= last {
        for c in 0..cols {
            let cell = &term.grid()[line][Column(c)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            // A link opens what is drawn (#506): a concealed cell (SGR 8) is drawn blank, which
            // ends a link there, and the combining marks the frame does not draw are left out.
            let blank = cell.c == '\0' || cell.c == '\t' || cell.flags.contains(Flags::HIDDEN);
            let ch = if blank { ' ' } else { cell.c };
            let mut link = None;
            if let Some(Tag::Link(id, url)) = notes.of(cell) {
                link = Some(id);
                if line == at.line && c == at.column.0 {
                    named = Some(url);
                }
            }
            if line == at.line && c == at.column.0 {
                hovered = Some(chars.len());
            }
            chars.push(Char { byte: text.len(), unit: units, line: line.0, col: c, wide, link });
            text.push(ch);
            units += ch.len_utf16();
        }
        line += 1;
    }
    Some(LogicalLine {
        text,
        chars,
        hovered: hovered?,
        named,
        display_offset: offset,
        screen_lines: term.screen_lines(),
        cols,
    })
}

impl LogicalLine {
    /// The link under the pointer: the one a program named there, else a web link, else (with
    /// `files`, which answers what a printed path is) a file path. A path inside a web link is
    /// never one; of two paths that overlap the longer wins.
    pub fn link(&self, files: Option<Files<'_>>) -> Option<Link> {
        let at = self.chars[self.hovered];
        if let Some(url) = &self.named {
            return self.named_link(url, files);
        }
        let url = find_urls(&self.text)
            .into_iter()
            .find(|(start, url)| (*start..start + url.len()).contains(&at.byte));
        if let Some((start, url)) = url {
            let (from, to) = (self.char_at_byte(start), self.char_at_byte(start + url.len() - 1));
            let spans = self.spans(from, to);
            return Some(Link { target: Target::Url(url), spans, label: None });
        }
        let files = files?;
        let matches = find_terminal_paths(&self.text);
        // Each candidate is asked about once, and only so many of them.
        let mut answers: HashMap<&str, Option<Found>> = HashMap::new();
        let mut real = Vec::new();
        for m in &matches {
            let path = m.path.as_str();
            if !answers.contains_key(path) {
                if answers.len() >= MAX_PATH_CANDIDATES {
                    continue;
                }
                answers.insert(path, files(path));
            }
            if let Some(Some(found)) = answers.get(path) {
                real.push((m.clone(), found.clone()));
            }
        }
        let found: Vec<_> = real.iter().map(|(m, _)| m.clone()).collect();
        let hit = pick_non_overlapping(&found)
            .into_iter()
            .find(|m| (m.start..m.end).contains(&at.unit))?;
        let found = real.iter().find(|(m, _)| *m == hit).map(|(_, found)| found.clone())?;
        let (from, to) = (self.char_at_unit(hit.start), self.char_at_unit(hit.end - 1));
        let target = found.at(hit.line, hit.col);
        Some(Link { target, spans: self.spans(from, to), label: None })
    }

    /// The link a program named under the pointer: over the characters around it that have it too.
    /// A file's is one only as a printed path is.
    fn named_link(&self, url: &str, files: Option<Files<'_>>) -> Option<Link> {
        let id = self.chars[self.hovered].link;
        let same = |c: &&Char| c.link == id;
        let from = self.hovered - self.chars[..self.hovered].iter().rev().take_while(same).count();
        let to = self.hovered + self.chars[self.hovered..].iter().take_while(same).count();
        let target = if url.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:")) {
            // A place in the file, as some programs add it, is not part of its name.
            let file = &url[..url.find(['#', '?']).unwrap_or(url.len())];
            files?(&resolve_osc7(file, &hostname())?.to_string_lossy())?.at(None, None)
        } else {
            Target::Url(url.to_owned())
        };
        let end = self.chars.get(to).map_or(self.text.len(), |c| c.byte);
        let label = self.text[self.chars[from].byte..end].trim().to_owned();
        let spans = self.spans(self.chars[from], self.chars[to - 1]);
        Some(Link { target, spans, label: Some(label) })
    }

    /// The character that holds byte `byte` of the text.
    fn char_at_byte(&self, byte: usize) -> Char {
        self.chars[self.chars.partition_point(|c| c.byte <= byte) - 1]
    }

    /// The character that holds UTF-16 unit `unit` of the text.
    fn char_at_unit(&self, unit: usize) -> Char {
        self.chars[self.chars.partition_point(|c| c.unit <= unit) - 1]
    }

    /// Per visible row, the columns from `from`'s cell to `to`'s (inclusive); rows scrolled out of
    /// view are left out.
    fn spans(&self, from: Char, to: Char) -> Vec<(usize, usize, usize)> {
        let mut spans = Vec::new();
        for line in from.line..=to.line {
            let start_col = if line == from.line { from.col } else { 0 };
            let end_col =
                if line == to.line { to.col + usize::from(to.wide) } else { self.cols - 1 };
            let row = line + self.display_offset as i32;
            if (0..self.screen_lines as i32).contains(&row) {
                spans.push((row as usize, start_col, end_col));
            }
        }
        spans
    }
}

#[cfg(test)]
mod tests {
    use super::{Found, Link, LogicalLine, Notes, Target, logical_line};
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Scroll;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    fn line_at(term: &Term<VoidListener>, col: usize, row: usize) -> Option<LogicalLine> {
        logical_line(term, &Notes::default(), col, row)
    }

    /// The web link over visible cell (`col`, `row`), if there is one.
    fn link_at(term: &Term<VoidListener>, col: usize, row: usize) -> Option<Link> {
        line_at(term, col, row)?.link(None)
    }

    fn term(cols: usize, lines: usize, bytes: &[u8]) -> Term<VoidListener> {
        let mut term = Term::new(Config::default(), &TermSize::new(cols, lines), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, bytes);
        term
    }

    fn url(u: &str, spans: Vec<(usize, usize, usize)>) -> Link {
        Link { target: Target::Url(u.into()), spans, label: None }
    }

    #[test]
    fn the_link_under_the_pointer_and_its_cells() {
        let t = term(40, 3, b"see https://example.com/x. ok");
        let link = url("https://example.com/x", vec![(0, 4, 24)]);
        assert_eq!(link_at(&t, 10, 0), Some(link.clone()));
        assert_eq!(link_at(&t, 4, 0), Some(link.clone()));
        assert_eq!(link_at(&t, 24, 0), Some(link));
        // The dot after it, the text before it, another row: none.
        assert_eq!(link_at(&t, 25, 0), None);
        assert_eq!(link_at(&t, 2, 0), None);
        assert_eq!(link_at(&t, 10, 1), None);
    }

    /// #506: a link opens what the pane draws. Concealed text (SGR 8) is drawn blank and ends it;
    /// a combining mark, which the frame does not draw, is no part of it.
    #[test]
    fn a_link_opens_what_is_drawn() {
        let t = term(80, 2, b"https://github.com\x1b[8m.evil.example/login\x1b[0m ok");
        assert_eq!(link_at(&t, 3, 0), Some(url("https://github.com", vec![(0, 0, 17)])));
        assert_eq!(link_at(&t, 25, 0), None, "the concealed part links");
        let t = term(80, 2, "https://gith\u{301}ub.com/x".as_bytes());
        assert_eq!(link_at(&t, 3, 0), Some(url("https://github.com/x", vec![(0, 0, 19)])));
    }

    #[test]
    fn the_line_under_the_pointer_stays_equal_until_it_or_the_view_changes() {
        // The pane keeps the last link while this line is equal (#201): no lookup per output batch.
        let mut t = term(20, 3, b"see http://a.b/c\r\nx");
        let mut parser: Processor = Processor::new();
        let first = line_at(&t, 6, 0).unwrap();
        parser.advance(&mut t, b" more output");
        assert_eq!(line_at(&t, 6, 0).unwrap(), first, "output on another row");
        assert_ne!(line_at(&t, 7, 0).unwrap(), first, "another cell of it");
        parser.advance(&mut t, b"\r\n\r\n\r\n");
        assert_ne!(line_at(&t, 6, 0).unwrap(), first, "output moved it up");
        t.scroll_display(Scroll::Delta(2));
        let back = line_at(&t, 6, 0).unwrap();
        assert_eq!(back.text, first.text);
        assert_ne!(back, first, "the view scrolled back to it: its cells are elsewhere");
    }

    #[test]
    fn a_link_wrapped_over_two_rows_is_one_link() {
        // 20 columns: the link wraps after "https://example.com/" (20 characters).
        let t = term(20, 3, b"https://example.com/long/path");
        let link = link_at(&t, 3, 1).expect("the second row is part of it");
        assert_eq!(link.target, Target::Url("https://example.com/long/path".into()));
        assert_eq!(link.spans, vec![(0, 0, 19), (1, 0, 8)]);
        assert_eq!(link_at(&t, 0, 0), Some(link));
    }

    #[test]
    fn wide_characters_before_it_shift_its_cells() {
        let t = term(40, 2, "\u{65e5}\u{672c} http://a.b/c".as_bytes());
        let link = link_at(&t, 7, 0).unwrap();
        assert_eq!(link.spans, vec![(0, 5, 16)]);
    }

    #[test]
    fn the_right_half_of_a_wide_character_in_it_is_on_the_link() {
        let t = term(40, 2, "see http://a.b/\u{65e5}\u{672c} x".as_bytes());
        let link = url("http://a.b/\u{65e5}\u{672c}", vec![(0, 4, 18)]);
        // Each character's right half is its spacer cell, the last one's too.
        assert_eq!(link_at(&t, 16, 0), Some(link.clone()));
        assert_eq!(link_at(&t, 18, 0), Some(link));
    }

    /// Answers like a workspace holding only `src/main.rs`.
    fn only_main(p: &str) -> Option<Found> {
        (p == "src/main.rs" || p == "./src/main.rs").then(|| Found::Inside("src/main.rs".into()))
    }

    #[test]
    fn a_printed_path_links_when_it_is_a_file_of_the_workspace() {
        let t = term(60, 2, b"error at src/main.rs:12:5 and docs/x.md");
        let mut files = only_main;
        let link = line_at(&t, 12, 0).unwrap().link(Some(&mut files)).unwrap();
        let want = Target::File { rel: "src/main.rs".into(), line: Some(12), col: Some(5) };
        assert_eq!(link.target, want);
        // The position after it is underlined with it.
        assert_eq!(link.spans, vec![(0, 9, 24)]);
        // Not a file of the workspace: nothing. Without the pane's say: no path links at all.
        assert_eq!(line_at(&t, 33, 0).unwrap().link(Some(&mut files)), None);
        assert_eq!(line_at(&t, 12, 0).unwrap().link(None), None);
        assert_eq!(link_at(&t, 12, 0), None);
    }

    #[test]
    fn a_path_is_found_by_its_utf16_offset_after_wide_and_astral_characters() {
        // The emoji is two UTF-16 units and two cells, the CJK one is one unit and two cells.
        let t = term(60, 2, "\u{1f600}\u{65e5} ./src/main.rs".as_bytes());
        let mut files = only_main;
        let link = line_at(&t, 8, 0).unwrap().link(Some(&mut files)).unwrap();
        assert_eq!(link.target, Target::File { rel: "src/main.rs".into(), line: None, col: None });
        assert_eq!(link.spans, vec![(0, 5, 17)]);
    }

    #[test]
    fn a_path_inside_a_web_link_is_the_web_link() {
        let t = term(60, 2, b"see https://x.y/src/main.rs now");
        let mut every = |p: &str| Some(Found::Inside(p.to_owned()));
        let link = line_at(&t, 20, 0).unwrap().link(Some(&mut every)).unwrap();
        assert_eq!(link.target, Target::Url("https://x.y/src/main.rs".into()));
    }

    #[test]
    fn each_candidate_is_asked_about_once_and_only_so_many() {
        let many: String = (0..40).map(|i| format!("f{i}.rs f{i}.rs ")).collect();
        let t = term(2000, 1, many.as_bytes());
        let mut asked = Vec::new();
        let mut files = |p: &str| {
            asked.push(p.to_owned());
            None
        };
        assert_eq!(line_at(&t, 0, 0).unwrap().link(Some(&mut files)), None);
        let unique: std::collections::HashSet<_> = asked.iter().collect();
        assert_eq!(unique.len(), asked.len(), "a path was asked about twice");
        // The scanner stops at the cap already (32 matches: 16 paths, each printed twice).
        assert_eq!(asked.len(), 16);
        assert!(asked.len() <= trunkr_core::terminal_paths::MAX_PATH_CANDIDATES);
    }
}
