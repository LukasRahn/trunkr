//! Ctrl+F in a pane: plain text, ignoring case, over the scrollback and the screen, rows a line
//! wrapped across joined into one logical line. The found match becomes the selection; it shows in
//! the theme's colour for the hit a search stands on, every other one in its match colour. A search
//! reads on from the selected match (#863): Enter and typing on read as far as the next match,
//! Shift+Enter back to the one before.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::{Cell, Flags};

use crate::link::MAX_ROWS;

/// A match: its first and last cell (grid coordinates, scrollback lines negative).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Match {
    pub start: Point,
    pub end: Point,
}

#[cfg(test)]
thread_local! {
    static ROWS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many rows the searches of this thread have read.
#[cfg(test)]
pub(crate) fn rows_read() -> usize {
    ROWS_READ.with(std::cell::Cell::get)
}

/// One logical line: its text, lowercased, and where each of its rows starts in it. A search
/// reuses one for every line, so the buffer is never copied whole.
#[derive(Default)]
struct Logical {
    text: String,
    /// Each row: its line, the byte of `text` it starts at, and whether each of its cells is one
    /// byte there (plain ASCII, so a byte's cell is a subtraction).
    rows: Vec<(Line, usize, bool)>,
}

impl Logical {
    /// Reads the logical line that starts at row `line`, its wrapped rows followed no further
    /// down than `ceiling`. Returns the row after it.
    fn read<T: EventListener>(&mut self, term: &Term<T>, mut line: Line, ceiling: Line) -> Line {
        self.text.clear();
        self.rows.clear();
        loop {
            #[cfg(test)]
            ROWS_READ.with(|n| n.set(n.get() + 1));
            let start = self.text.len();
            let mut plain = true;
            for cell in cells(term, line) {
                if spacer(cell) {
                    plain = false;
                } else {
                    plain &= cell.c.is_ascii();
                    self.text.push(searched(cell));
                }
            }
            self.rows.push((line, start, plain));
            let more = wraps(term, line) && line < ceiling;
            line += 1;
            if !more {
                return line;
            }
        }
    }

    /// The cell of the character at byte `at` of the text.
    fn cell<T: EventListener>(&self, term: &Term<T>, at: usize) -> Point {
        let row = self.rows.partition_point(|&(_, start, _)| start <= at) - 1;
        let (line, mut byte, plain) = self.rows[row];
        if plain {
            return Point::new(line, Column(at - byte));
        }
        for (col, cell) in cells(term, line).iter().enumerate() {
            if !spacer(cell) {
                byte += searched(cell).len_utf8();
                if byte > at {
                    return Point::new(line, Column(col));
                }
            }
        }
        unreachable!("byte {at} lies past its row")
    }

    /// Its matches of `needle` (not empty) in reading order, overlapping ones too (xterm's
    /// highlights step one character on). `each` says whether to go on; false once it stopped.
    fn matches<T: EventListener>(
        &self,
        term: &Term<T>,
        needle: &str,
        each: &mut impl FnMut(Match) -> bool,
    ) -> bool {
        // Where the needle's last character starts in it.
        let last = needle.len() - needle.chars().next_back().map_or(0, char::len_utf8);
        let mut from = 0;
        while let Some(at) = self.text[from..].find(needle).map(|i| from + i) {
            if !each(Match { start: self.cell(term, at), end: self.cell(term, at + last) }) {
                return false;
            }
            from = at + self.text[at..].chars().next().map_or(1, char::len_utf8);
        }
        true
    }
}

/// A row's cells, as many as the terminal has columns.
fn cells<T: EventListener>(term: &Term<T>, line: Line) -> &[Cell] {
    &term.grid()[line][..Column(term.columns())]
}

/// The second half of a wide character, or the blank before one that did not fit: no character
/// of the text.
fn spacer(cell: &Cell) -> bool {
    cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
}

/// A cell's character as a search reads it: lowercased, a blank or a tab a space.
fn searched(cell: &Cell) -> char {
    match cell.c {
        '\0' | '\t' => ' ',
        c => lower(c),
    }
}

/// Whether row `line` goes on in the next one.
fn wraps<T: EventListener>(term: &Term<T>, line: Line) -> bool {
    term.grid()[line][Column(term.columns() - 1)].flags.contains(Flags::WRAPLINE)
}

/// The first row of the logical line holding `line`, looked for no higher than `floor`.
fn line_start<T: EventListener>(term: &Term<T>, mut line: Line, floor: Line) -> Line {
    while line > floor && wraps(term, line - 1) {
        line -= 1;
    }
    line
}

/// The scrollback's first row and the screen's last.
fn whole<T: EventListener>(term: &Term<T>) -> (Line, Line) {
    (term.topmost_line(), term.bottommost_line())
}

/// Every match of `needle` in the logical lines that overlap `first..=last`, in reading order,
/// their wrapped rows followed no further than `reach` (a top and a bottom row). `each` says
/// whether to go on.
fn each_match<T: EventListener>(
    term: &Term<T>,
    first: Line,
    last: Line,
    (floor, ceiling): (Line, Line),
    needle: &str,
    mut each: impl FnMut(Match) -> bool,
) {
    if needle.is_empty() {
        return;
    }
    let mut line = line_start(term, first.max(floor), floor);
    let mut logical = Logical::default();
    while line <= last.min(ceiling) {
        let next = logical.read(term, line, ceiling);
        if !logical.matches(term, needle, &mut each) {
            return;
        }
        line = next;
    }
}

/// JavaScript's `toLowerCase`, a character at a time (the rare character that lowercases to
/// two keeps its first).
fn lower(c: char) -> char {
    if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) }
}

fn needle(text: &str) -> String {
    text.chars().map(lower).collect()
}

/// A text that found nothing, and the terminal's count of changes then: a text that starts with
/// it (case aside) finds nothing either while that count stays (#863).
pub(crate) struct Missed {
    needle: String,
    changes: u64,
}

impl Missed {
    pub(crate) fn new(text: &str, changes: u64) -> Self {
        Self { needle: needle(text), changes }
    }

    /// Whether `text` is known to find nothing at `changes`.
    pub(crate) fn covers(&self, text: &str, changes: u64) -> bool {
        changes == self.changes && needle(text).starts_with(&self.needle)
    }
}

/// Where a search stands: the found match's place among them all, from 0, and how many there are.
pub type Stand = (Option<usize>, usize);

/// Where every match of a text starts, at the terminal's count of changes then: the next Enter on
/// it counts nothing again.
pub(crate) struct Counted {
    needle: String,
    changes: u64,
    starts: Vec<Point>,
}

impl Counted {
    pub(crate) fn new<T: EventListener>(term: &Term<T>, text: &str, changes: u64) -> Self {
        let needle = needle(text);
        let (top, bottom) = whole(term);
        let (mut starts, mut end) = (Vec::new(), None);
        each_match(term, top, bottom, (top, bottom), &needle, |m| {
            // As Enter goes: on behind the match, not to one that begins in it.
            if end.is_none_or(|end| m.start > end) {
                starts.push(m.start);
                end = Some(m.end);
            }
            true
        });
        Self { needle, changes, starts }
    }

    pub(crate) fn covers(&self, text: &str, changes: u64) -> bool {
        changes == self.changes && needle(text) == self.needle
    }

    pub(crate) fn stand(&self, found: &Match) -> Stand {
        let upto = self.starts.partition_point(|start| *start <= found.start);
        (upto.checked_sub(1), self.starts.len())
    }
}

/// The matches on the visible rows, to mark, in reading order.
pub fn visible<T: EventListener>(term: &Term<T>, text: &str) -> Vec<Match> {
    let top = Line(-(term.grid().display_offset() as i32));
    let bottom = top + (term.screen_lines() as i32 - 1);
    // A paint must not read a whole minified file.
    let reach = (
        term.topmost_line().max(top - MAX_ROWS as i32),
        term.bottommost_line().min(bottom + MAX_ROWS as i32),
    );
    let mut out = Vec::new();
    each_match(term, top, bottom, reach, &needle(text), |m| {
        if m.end.line >= top && m.start.line <= bottom {
            out.push(m);
        }
        true
    });
    out
}

/// The rows from `first` to `last` a match of `text` begins in; a line that wraps over either end
/// is read whole.
pub(crate) fn rows<T: EventListener>(
    term: &Term<T>,
    text: &str,
    first: Line,
    last: Line,
) -> Vec<Line> {
    let mut out = Vec::new();
    each_match(term, first, last, whole(term), &needle(text), |m| {
        if out.last() != Some(&m.start.line) {
            out.push(m.start.line);
        }
        true
    });
    out
}

/// Where a search goes on from: the selection, as xterm's does (`getSelectionPosition`). It is
/// the match found last unless the user selected elsewhere, and output scrolling moves it along.
pub fn selected<T: EventListener>(term: &Term<T>) -> Option<Match> {
    let range = term.selection.as_ref()?.to_range(term)?;
    Some(Match { start: range.start, end: range.end })
}

/// Enter: the next match after `current` (`same`: the same text was searched for it), or from its
/// start when the text changed (typing on keeps a match that still fits); from the top of the
/// scrollback when nothing is found yet; round past the end. The search reads from `current`'s line
/// and stops at the match.
pub fn next<T: EventListener>(
    term: &Term<T>,
    text: &str,
    current: Option<Match>,
    same: bool,
) -> Option<Match> {
    let needle = needle(text);
    let (top, bottom) = whole(term);
    let after = |m: &Match| match current {
        Some(c) if same => m.start > c.end,
        Some(c) => m.start >= c.start,
        None => true,
    };
    let from = line_start(term, current.map_or(top, |c| c.start.line.clamp(top, bottom)), top);
    let (mut first, mut found) = (None, None);
    each_match(term, from, bottom, (top, bottom), &needle, |m| {
        first.get_or_insert(m);
        if after(&m) {
            found = Some(m);
        }
        found.is_none()
    });
    // Round: the first match above, before any in `current`'s line.
    if found.is_none() && from > top {
        each_match(term, top, from - 1, (top, bottom), &needle, |m| {
            found = Some(m);
            false
        });
    }
    found.or(first)
}

/// Shift+Enter: the last match before `current` (on a changed text, one starting at `current`
/// itself first), round past the start. The search reads back from `current`'s line and stops at
/// the match.
pub fn previous<T: EventListener>(
    term: &Term<T>,
    text: &str,
    current: Option<Match>,
    same: bool,
) -> Option<Match> {
    let needle = needle(text);
    if needle.is_empty() {
        return None;
    }
    let (top, bottom) = whole(term);
    let Some(c) = current else { return last_back(term, bottom, top, &needle) };
    let from = line_start(term, c.start.line.clamp(top, bottom), top);
    let (mut here, mut before) = (None, None);
    let mut logical = Logical::default();
    logical.read(term, from, bottom);
    logical.matches(term, &needle, &mut |m: Match| {
        if !same && m.start.line == c.start.line && m.start >= c.start {
            here = Some(m);
            return false;
        }
        if m.end < c.start {
            before = Some(m);
        }
        true
    });
    if let Some(m) = here.or(before) {
        return Some(m);
    }
    if from > top
        && let Some(m) = last_back(term, from - 1, top, &needle)
    {
        return Some(m);
    }
    // Round: the last match below, or else the last in `current`'s line.
    last_back(term, bottom, from, &needle)
}

/// The last match of the nearest logical line that has one, going up from the line holding
/// `from` to the one holding `to`.
fn last_back<T: EventListener>(
    term: &Term<T>,
    from: Line,
    to: Line,
    needle: &str,
) -> Option<Match> {
    let (top, bottom) = whole(term);
    let mut logical = Logical::default();
    let mut line = from;
    loop {
        let start = line_start(term, line, top);
        logical.read(term, start, bottom);
        let mut last = None;
        logical.matches(term, needle, &mut |m: Match| {
            last = Some(m);
            true
        });
        if last.is_some() || start <= to {
            return last;
        }
        line = start - 1;
    }
}

/// The display offset that shows `m`: unchanged when it is on screen, else with its row in the
/// middle (xterm's `_selectResult`).
pub fn offset_to_show<T: EventListener>(term: &Term<T>, m: &Match) -> usize {
    let offset = term.grid().display_offset() as i32;
    let rows = term.screen_lines() as i32;
    let top = -offset;
    if m.start.line.0 >= top && m.start.line.0 < top + rows {
        return offset as usize;
    }
    let new_top = m.start.line.0 - rows / 2;
    (-new_top).clamp(0, term.grid().history_size() as i32) as usize
}

#[cfg(test)]
mod tests {
    use super::{
        Counted, Match, Missed, each_match, needle, next, offset_to_show, previous, rows_read,
        selected, visible, whole,
    };
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line, Point, Side};
    use alacritty_terminal::selection::{Selection, SelectionType};
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    fn term(cols: usize, lines: usize, bytes: &[u8]) -> Term<VoidListener> {
        let mut term = Term::new(Config::default(), &TermSize::new(cols, lines), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, bytes);
        term
    }

    fn at(line: i32, col: usize) -> Point {
        Point::new(Line(line), Column(col))
    }

    fn m(line: i32, from: usize, to: usize) -> Match {
        Match { start: at(line, from), end: at(line, to) }
    }

    #[test]
    fn next_goes_on_from_the_match_and_comes_round() {
        let t = term(20, 4, b"foo bar FOO\r\nx foo");
        // From nothing: the first match from the top; case does not matter.
        let first = next(&t, "foo", None, false).unwrap();
        assert_eq!(first, m(0, 0, 2));
        let second = next(&t, "foo", Some(first), true).unwrap();
        assert_eq!(second, m(0, 8, 10));
        let third = next(&t, "foo", Some(second), true).unwrap();
        assert_eq!(third, m(1, 2, 4));
        assert_eq!(next(&t, "foo", Some(third), true), Some(first), "round past the end");
        assert_eq!(next(&t, "nope", None, false), None);
    }

    /// Which of how many the found match is; one that begins inside another is none, as Enter
    /// goes past it.
    #[test]
    fn a_search_knows_which_of_how_many_it_stands_on() {
        let t = term(20, 4, b"foo bar FOO\r\nx foo\r\naaaa");
        let foo = Counted::new(&t, "foo", 7);
        assert_eq!(foo.stand(&m(0, 0, 2)), (Some(0), 3));
        assert_eq!(foo.stand(&m(1, 2, 4)), (Some(2), 3));
        assert!(foo.covers("Foo", 7) && !foo.covers("fo", 7) && !foo.covers("foo", 8));
        let aa = Counted::new(&t, "aa", 7);
        assert_eq!(aa.stand(&next(&t, "aa", None, false).unwrap()), (Some(0), 2));
        assert_eq!(aa.stand(&previous(&t, "aa", None, false).unwrap()), (Some(1), 2));
    }

    #[test]
    fn typing_on_keeps_a_match_that_still_fits() {
        let t = term(20, 2, b"fob foo");
        let f = next(&t, "f", None, false).unwrap();
        assert_eq!(f, m(0, 0, 0));
        // "fo" still fits at the same place: the changed text starts at the match itself.
        assert_eq!(next(&t, "fo", Some(f), false), Some(m(0, 0, 1)));
        assert_eq!(next(&t, "foo", Some(m(0, 0, 1)), false), Some(m(0, 4, 6)));
    }

    #[test]
    fn previous_goes_back_and_comes_round() {
        let t = term(20, 2, b"ab ab ab");
        assert_eq!(previous(&t, "ab", None, false), Some(m(0, 6, 7)), "from the end");
        assert_eq!(previous(&t, "ab", Some(m(0, 6, 7)), true), Some(m(0, 3, 4)));
        assert_eq!(previous(&t, "ab", Some(m(0, 0, 1)), true), Some(m(0, 6, 7)), "round");
    }

    #[test]
    fn enter_goes_on_from_the_selected_match_after_output_scrolled_it() {
        let mut t = term(20, 3, b"foo foo\r\nx");
        let first = next(&t, "foo", None, false).unwrap();
        let mut selection = Selection::new(SelectionType::Simple, first.start, Side::Left);
        selection.update(first.end, Side::Right);
        t.selection = Some(selection);
        // Output scrolls it up two rows: its cells are elsewhere now, the selection with them.
        let mut parser: Processor = Processor::new();
        parser.advance(&mut t, b"\r\n\r\n\r\n");
        assert_eq!(selected(&t), Some(m(-2, 0, 2)));
        assert_eq!(next(&t, "foo", selected(&t), true), Some(m(-2, 4, 6)));
        assert_eq!(previous(&t, "foo", selected(&t), true), Some(m(-2, 4, 6)), "round");
    }

    #[test]
    fn a_match_across_a_wrap_is_found_and_marked() {
        // 10 columns: "hello wor" + "ld" wraps.
        let t = term(10, 3, b"xx hello world");
        let found = next(&t, "world", None, false).unwrap();
        assert_eq!(found, Match { start: at(0, 9), end: at(1, 3) });
        assert_eq!(visible(&t, "world"), vec![found]);
    }

    #[test]
    fn a_match_off_screen_is_brought_to_the_middle() {
        // Twenty rows above it, so the scrollback can put it in the middle.
        let mut bytes = b"line\r\n".repeat(20);
        bytes.extend_from_slice(b"needle\r\n");
        bytes.extend_from_slice(&b"line\r\n".repeat(40));
        let t = term(20, 10, &bytes);
        let found = next(&t, "needle", None, false).unwrap();
        assert!(found.start.line.0 < 0, "in the scrollback");
        let offset = offset_to_show(&t, &found);
        // Its row in the middle of the 10: five rows from the top.
        assert_eq!(-(offset as i32) + 5, found.start.line.0);
        // At the very top of the scrollback it goes as far up as there is.
        let mut bytes = b"needle\r\n".to_vec();
        bytes.extend_from_slice(&b"line\r\n".repeat(40));
        let t = term(20, 10, &bytes);
        let found = next(&t, "needle", None, false).unwrap();
        assert_eq!(offset_to_show(&t, &found), t.grid().history_size());
    }

    /// `rows` lines of filler, with a needle on the lines `at`.
    fn with_needles(rows: usize, at: &[usize]) -> Term<VoidListener> {
        let mut bytes = Vec::new();
        for i in 0..rows {
            bytes.extend_from_slice(if at.contains(&i) { b"a needle\r\n" } else { b"filler\r\n" });
        }
        term(20, 10, &bytes)
    }

    /// What `run` gives, and how many rows it read.
    fn reading<R>(run: impl FnOnce() -> R) -> (R, usize) {
        let before = rows_read();
        let out = run();
        (out, rows_read() - before)
    }

    /// Acceptance (#863): typing on and Enter read on from the selected match, not from the top
    /// of the scrollback.
    #[test]
    fn typing_on_and_enter_read_on_from_the_match_not_from_the_top() {
        let t = with_needles(3000, &[1500, 1503]);
        let (first, rows) = reading(|| next(&t, "needl", None, false).unwrap());
        assert!(rows > 1000, "nothing selected yet: from the top ({rows} rows)");
        let (fits, rows) = reading(|| next(&t, "needle", Some(first), false));
        assert_eq!(fits.map(|m| m.start), Some(first.start), "typed on, it still fits");
        assert_eq!(rows, 1, "typing on read its own row only");
        let (second, rows) = reading(|| next(&t, "needle", fits, true).unwrap());
        assert_eq!(second.start.line, first.start.line + 3);
        assert_eq!(rows, 4, "Enter read as far as the next match");
    }

    /// Acceptance (#863): Shift+Enter reads back from the selected match.
    #[test]
    fn shift_enter_reads_back_from_the_match() {
        let t = with_needles(3000, &[1500, 1503]);
        let first = next(&t, "needle", None, false).unwrap();
        let second = next(&t, "needle", Some(first), true).unwrap();
        let (back, rows) = reading(|| previous(&t, "needle", Some(second), true));
        assert_eq!(back, Some(first));
        assert_eq!(rows, 4, "Shift+Enter read back as far as the match before");
    }

    /// Coming round past the end reads each row once.
    #[test]
    fn coming_round_reads_each_row_once() {
        let t = with_needles(3000, &[1500]);
        let only = next(&t, "needle", None, false).unwrap();
        let all = t.grid().total_lines();
        let (again, rows) = reading(|| next(&t, "needle", Some(only), true));
        assert_eq!((again, rows), (Some(only), all), "Enter: round to itself");
        let (back, rows) = reading(|| previous(&t, "needle", Some(only), true));
        assert_eq!(back, Some(only), "Shift+Enter: round to itself");
        assert!(rows <= all + 1, "{rows} rows read of {all}");
    }

    /// Acceptance (#863): a text that found nothing covers a text typed on from it until the
    /// terminal's text changes.
    #[test]
    fn a_missed_text_covers_what_starts_with_it_until_the_terminal_changes() {
        let missed = Missed::new("Nee", 7);
        assert!(missed.covers("nee", 7) && missed.covers("NEEDLE", 7));
        assert!(!missed.covers("ne", 7), "a shorter text may be there");
        assert!(!missed.covers("xnee", 7));
        assert!(!missed.covers("needle", 8), "output came");
    }

    /// The search as it was before #863, cell by cell from the top: what the one above must find
    /// too.
    mod cell_by_cell {
        use super::super::Match;
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::grid::Dimensions;
        use alacritty_terminal::index::{Column, Line, Point};
        use alacritty_terminal::term::Term;
        use alacritty_terminal::term::cell::Flags;

        fn each_match(term: &Term<VoidListener>, text: &str, mut each: impl FnMut(Match) -> bool) {
            let needle: Vec<char> = text.chars().map(lower).collect();
            if needle.is_empty() {
                return;
            }
            let cols = term.columns();
            let (top, bottom) = (term.topmost_line(), term.bottommost_line());
            let wraps = |l: Line| term.grid()[l][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
            let mut line = top;
            let (mut chars, mut cells) = (Vec::new(), Vec::new());
            while line <= bottom {
                chars.clear();
                cells.clear();
                loop {
                    for c in 0..cols {
                        let cell = &term.grid()[line][Column(c)];
                        let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
                        if cell.flags.intersects(spacer) {
                            continue;
                        }
                        chars.push(lower(if matches!(cell.c, '\0' | '\t') { ' ' } else { cell.c }));
                        cells.push(Point::new(line, Column(c)));
                    }
                    let more = wraps(line) && line < bottom;
                    line += 1;
                    if !more {
                        break;
                    }
                }
                for i in 0..(chars.len() + 1).saturating_sub(needle.len()) {
                    if chars[i..i + needle.len()] == *needle
                        && !each(Match { start: cells[i], end: cells[i + needle.len() - 1] })
                    {
                        return;
                    }
                }
            }
        }

        fn lower(c: char) -> char {
            c.to_lowercase().next().unwrap_or(c)
        }

        pub fn all(term: &Term<VoidListener>, text: &str) -> Vec<Match> {
            let mut out = Vec::new();
            each_match(term, text, |m| {
                out.push(m);
                true
            });
            out
        }

        pub fn next(
            term: &Term<VoidListener>,
            text: &str,
            current: Option<Match>,
            same: bool,
        ) -> Option<Match> {
            let after = |m: &Match| match current {
                Some(c) if same => m.start > c.end,
                Some(c) => m.start >= c.start,
                None => true,
            };
            let (mut first, mut found) = (None, None);
            each_match(term, text, |m| {
                first.get_or_insert(m);
                if after(&m) {
                    found = Some(m);
                }
                found.is_none()
            });
            found.or(first)
        }

        pub fn previous(
            term: &Term<VoidListener>,
            text: &str,
            current: Option<Match>,
            same: bool,
        ) -> Option<Match> {
            let (mut here, mut before, mut last) = (None, None, None);
            each_match(term, text, |m| {
                if let Some(c) = current
                    && !same
                    && m.start.line == c.start.line
                    && m.start >= c.start
                {
                    here = Some(m);
                    return false;
                }
                if current.is_none_or(|c| m.end < c.start) {
                    before = Some(m);
                }
                last = Some(m);
                true
            });
            here.or(before).or(last)
        }
    }

    /// Output from `seed`: rows of letters in both cases, blanks, tabs, wide and non-ASCII
    /// characters (the Kelvin sign lowercases to an ASCII k, the dotted I to two characters),
    /// many of them wrapping.
    fn noise(seed: u64, lines: usize) -> Vec<u8> {
        const PIECES: &[&str] = &[
            "a",
            "A",
            "b",
            "ab",
            "x",
            " ",
            "  ",
            "\t",
            "\u{e4}",
            "\u{c4}",
            "\u{df}",
            "\u{212a}",
            "k",
            "\u{130}",
            "i",
            "\u{4e2d}",
            "\u{4e2d}a",
            "\u{e9}",
        ];
        let mut state = seed;
        let mut pick = |n: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize % n
        };
        let mut out = String::new();
        for _ in 0..lines {
            for _ in 0..pick(30) {
                out.push_str(PIECES[pick(PIECES.len())]);
            }
            out.push_str("\r\n");
        }
        out.into_bytes()
    }

    /// Acceptance (#863): the search finds what the cell-by-cell one did: case aside, across
    /// wraps, with wide and non-ASCII characters, round past either end, from nothing, from each
    /// match and from cells between them.
    #[test]
    fn the_matches_are_those_of_a_cell_by_cell_search() {
        const TEXTS: &[&str] = &[
            "a",
            "ab",
            "ba",
            "a b",
            "aaa",
            "  ",
            "\u{e4}",
            "\u{c4}a",
            "\u{df}",
            "K",
            "kk",
            "\u{212a}",
            "\u{130}",
            "i",
            "\u{4e2d}",
            "\u{4e2d}a",
            "a\u{4e2d}",
            "\u{e9}",
            "zz",
        ];
        for (seed, cols) in [(1, 7), (2, 10), (3, 13), (4, 9)] {
            let t = term(cols, 5, &noise(seed, 80));
            let (top, bottom) = whole(&t);
            for text in TEXTS {
                let all = cell_by_cell::all(&t, text);
                let mut found = Vec::new();
                each_match(&t, top, bottom, (top, bottom), &needle(text), |m| {
                    found.push(m);
                    true
                });
                assert_eq!(found, all, "{text:?} at {cols} columns");
                let cells = (top.0..=bottom.0).step_by(17).map(|l| {
                    let p = at(l, l.unsigned_abs() as usize % cols);
                    Match { start: p, end: p }
                });
                // The first matches and the last ones: round past the end from a real selection.
                let ends = all.iter().take(12).chain(all.iter().rev().take(6));
                let currents = [None].into_iter().chain(ends.copied().map(Some));
                for current in currents.chain(cells.map(Some)) {
                    for same in [true, false] {
                        let says = format!("{text:?} at {cols} columns from {current:?}, {same}");
                        let want = cell_by_cell::next(&t, text, current, same);
                        assert_eq!(next(&t, text, current, same), want, "next: {says}");
                        let want = cell_by_cell::previous(&t, text, current, same);
                        assert_eq!(previous(&t, text, current, same), want, "previous: {says}");
                    }
                }
            }
        }
    }
}
