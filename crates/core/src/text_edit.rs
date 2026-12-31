//! The editing behind a text field, without the screen: the text, the selection, moving by
//! character, word and line, undo, and the IME's not-yet-committed ("marked") text. Offsets are
//! byte offsets into the UTF-8 text, always on a character boundary; the caret never stops inside
//! what shows as one character (a letter with a combining accent, an emoji sequence). The IME
//! speaks UTF-16, so there are conversions both ways.

use std::collections::VecDeque;
use std::ops::Range;

use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// Undo keeps at most this many steps...
const UNDO_STEPS: usize = 100;
/// ...and, past the latest one, no more text than this: each step holds the whole text, and the
/// Files editor opens up to 2 MB.
const UNDO_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone)]
struct Snapshot {
    text: String,
    anchor: usize,
    head: usize,
}

/// The kind of the last edit, so a run of typed characters (or of Backspaces) undoes as one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Typing,
    Back,
    Forward,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Punct,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

/// A shown character's class is its first code point's: `e` plus an accent is a word character.
fn grapheme_class(g: &str) -> Class {
    g.chars().next().map_or(Class::Space, class)
}

/// What a line can be moved in with.
const INDENT: [char; 2] = [' ', '\t'];

/// What `text` moves its lines in with: a tab, or so many blanks as most of its lines go further in
/// than the one before. `None`: none of them is moved in.
pub fn indent_unit(text: &str) -> Option<&'static str> {
    const UNITS: [&str; 4] = ["  ", "    ", "        ", "   "];
    let (mut tabs, mut votes, mut last) = (0, [0; UNITS.len()], 0);
    for line in text.lines().take(2000).filter(|line| !line.trim().is_empty()) {
        if line.starts_with('\t') {
            tabs += 1;
            continue;
        }
        let blanks = line.len() - line.trim_start_matches(' ').len();
        let further = UNITS.iter().position(|unit| blanks.checked_sub(last) == Some(unit.len()));
        if let Some(unit) = further {
            votes[unit] += 1;
        }
        last = blanks;
    }
    let most = votes.iter().max().copied().unwrap_or(0);
    match votes.iter().position(|votes| *votes == most) {
        Some(unit) if most > 0 && most >= tabs => Some(UNITS[unit]),
        _ => (tabs > 0).then_some("\t"),
    }
}

/// The index in `rows` (a text's lines, or the rows it wraps into) of the one the caret shows in at
/// `offset`.
pub fn row_of(rows: &[Range<usize>], offset: usize) -> usize {
    rows.partition_point(|row| row.start <= offset).saturating_sub(1)
}

pub struct EditBuffer {
    text: String,
    /// Where the selection started; `head` is where it ends and the caret is.
    anchor: usize,
    head: usize,
    marked: Option<Range<usize>>,
    multiline: bool,
    /// The column Up and Down aim for, kept across lines shorter than it.
    goal_col: Option<usize>,
    /// A tab counts as the columns up to the next multiple of this many (as drawn); 0: as one.
    tabs: usize,
    /// The rows a view that wraps draws the text in ([`Self::set_rows`]); empty: its lines.
    rows: Vec<Range<usize>>,
    undo: VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
    /// The last edit and where the caret was after it.
    last: Option<(Step, usize)>,
    /// The state before an IME composition began; the composition undoes as one step.
    compose_from: Option<Snapshot>,
}

impl EditBuffer {
    /// A buffer holding `text`, the caret at its end. A single-line buffer holds no line break.
    pub fn new(text: &str, multiline: bool) -> Self {
        let mut b = EditBuffer {
            text: String::new(),
            anchor: 0,
            head: 0,
            marked: None,
            multiline,
            goal_col: None,
            tabs: 0,
            rows: Vec::new(),
            undo: VecDeque::new(),
            redo: Vec::new(),
            last: None,
            compose_from: None,
        };
        b.set_text(text);
        b
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The selection in text order; empty when there is only a caret.
    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn cursor(&self) -> usize {
        self.head
    }

    /// The caret is at the selection's start (it was extended backwards).
    pub fn reversed(&self) -> bool {
        self.head < self.anchor
    }

    pub fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    /// Up and Down count a tab as the columns up to the next multiple of `tabs` (0: as one), as
    /// the text area draws it.
    pub fn set_tab_width(&mut self, tabs: usize) {
        self.tabs = tabs;
    }

    /// Replaces everything, caret at the end; no undo across this.
    pub fn set_text(&mut self, text: &str) {
        self.text = self.normalize(text);
        self.anchor = self.text.len();
        self.head = self.text.len();
        self.marked = None;
        self.goal_col = None;
        self.undo.clear();
        self.redo.clear();
        self.last = None;
        self.compose_from = None;
    }

    /// Replaces everything as [`set_text`](Self::set_text) does, but the caret and the selection
    /// stay where they were, as far as the new text reaches (a text area whose value a program
    /// set, its selection put back).
    pub fn set_text_keep_caret(&mut self, text: &str) {
        let (anchor, head) = (self.anchor, self.head);
        self.set_text(text);
        self.anchor = self.floor_grapheme(anchor);
        self.head = self.floor_grapheme(head);
    }

    /// What may go into this buffer: no line breaks in a single line (as a browser strips them
    /// from `<input>`), `\n` only in a text area.
    fn normalize(&self, text: &str) -> String {
        if self.multiline {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.chars().filter(|c| *c != '\r' && *c != '\n').collect()
        }
    }

    fn floor_boundary(&self, offset: usize) -> usize {
        let mut o = offset.min(self.text.len());
        while !self.text.is_char_boundary(o) {
            o -= 1;
        }
        o
    }

    /// `offset`, or the start of the shown character it falls inside.
    pub fn floor_grapheme(&self, offset: usize) -> usize {
        let o = self.floor_boundary(offset);
        let mut cursor = GraphemeCursor::new(o, self.text.len(), true);
        match cursor.is_boundary(&self.text, 0) {
            Ok(false) => cursor.prev_boundary(&self.text, 0).ok().flatten().unwrap_or(0),
            _ => o,
        }
    }

    fn prev_boundary(&self, offset: usize) -> usize {
        self.text[..offset].grapheme_indices(true).next_back().map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.text[offset..].graphemes(true).next().map_or(self.text.len(), |g| offset + g.len())
    }

    fn grapheme_before(&self, offset: usize) -> Option<&str> {
        self.text[..offset].graphemes(true).next_back()
    }

    fn grapheme_at(&self, offset: usize) -> Option<&str> {
        self.text[offset..].graphemes(true).next()
    }

    /// Steps over shown characters, never between a letter and its accent.
    fn word_right_pos(&self, pos: usize) -> usize {
        let mut i = pos;
        if let Some(c) = self.grapheme_at(i).map(grapheme_class)
            && c != Class::Space
        {
            while let Some(g) = self.grapheme_at(i).filter(|g| grapheme_class(g) == c) {
                i += g.len();
            }
        }
        while let Some(g) = self.grapheme_at(i).filter(|g| grapheme_class(g) == Class::Space) {
            i += g.len();
        }
        i
    }

    fn word_left_pos(&self, pos: usize) -> usize {
        let mut i = pos;
        while let Some(g) = self.grapheme_before(i).filter(|g| grapheme_class(g) == Class::Space) {
            i -= g.len();
        }
        if let Some(c) = self.grapheme_before(i).map(grapheme_class) {
            while let Some(g) = self.grapheme_before(i).filter(|g| grapheme_class(g) == c) {
                i -= g.len();
            }
        }
        i
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot { text: self.text.clone(), anchor: self.anchor, head: self.head }
    }

    /// A new undo step; the oldest go once there are too many or they hold too much text.
    fn push_undo(&mut self, s: Snapshot) {
        self.undo.push_back(s);
        let mut bytes: usize = self.undo.iter().map(|s| s.text.len()).sum();
        while self.undo.len() > UNDO_STEPS || (self.undo.len() > 1 && bytes > UNDO_BYTES) {
            if let Some(old) = self.undo.pop_front() {
                bytes -= old.text.len();
            }
        }
    }

    fn restore(&mut self, s: Snapshot) {
        self.text = s.text;
        self.anchor = s.anchor;
        self.head = s.head;
        self.marked = None;
        self.goal_col = None;
        self.last = None;
        self.compose_from = None;
    }

    /// Replaces `range` with `new` (already normalized), as one undo step unless it continues
    /// the previous edit of the same kind.
    fn edit(&mut self, range: Range<usize>, new: &str, step: Option<Step>) {
        let continues = match (step, self.last) {
            (Some(Step::Typing), Some((Step::Typing, pos))) => {
                range.is_empty() && range.start == pos
            }
            (Some(Step::Back), Some((Step::Back, pos))) => range.end == pos,
            (Some(Step::Forward), Some((Step::Forward, pos))) => range.start == pos,
            _ => false,
        };
        if !continues {
            self.push_undo(self.snapshot());
        }
        self.redo.clear();
        self.text.replace_range(range.clone(), new);
        self.head = range.start + new.len();
        self.anchor = self.head;
        self.marked = None;
        self.goal_col = None;
        self.last = step.map(|s| (s, self.head));
        self.compose_from = None;
    }

    /// Typing or pasting: replaces the selection.
    pub fn insert(&mut self, text: &str) {
        self.replace(None, text);
    }

    /// A line break, the new line as far in as the one it leaves is up to the caret.
    pub fn break_line(&mut self) {
        let at = self.selection().start;
        let start = self.text[..at].rfind('\n').map_or(0, |i| i + 1);
        let line = &self.text[start..at];
        let indent = line.len() - line.trim_start_matches(INDENT).len();
        let new = format!("\n{}", &line[..indent]);
        self.edit(self.selection(), &new, None);
    }

    /// Tab in code that is moved in by `unit`: on to the next stop, or all lines of a selection
    /// that goes over several.
    pub fn move_in(&mut self, unit: &str) {
        let sel = self.selection();
        if self.text[sel.clone()].contains('\n') {
            return self.each_line(|line| match line.is_empty() {
                true => String::new(),
                false => format!("{unit}{line}"),
            });
        }
        if unit.starts_with('\t') {
            return self.insert(unit);
        }
        let start = self.text[..sel.start].rfind('\n').map_or(0, |i| i + 1);
        let column = self.text[start..sel.start].graphemes(true).count();
        self.edit(sel, &" ".repeat(unit.len() - column % unit.len()), None);
    }

    /// Shift+Tab: the caret's line, or all of the selection's, one `unit` less far in.
    pub fn move_out(&mut self, unit: &str) {
        self.each_line(|line| {
            let body = line.trim_start_matches(INDENT);
            let indent = &line[..line.len() - body.len()];
            let less = indent.strip_suffix(unit).or_else(|| indent.strip_suffix('\t'));
            format!("{}{body}", less.unwrap_or(indent.trim_end_matches(' ')))
        });
    }

    /// `change` over every line the selection is in, as one step; they stay selected, or the caret
    /// where it is in its line.
    fn each_line(&mut self, change: impl Fn(&str) -> String) {
        let sel = self.selection();
        let start = self.text[..sel.start].rfind('\n').map_or(0, |i| i + 1);
        // A selection up to a line's start leaves that line out.
        let several = self.text[sel.clone()].contains('\n');
        let left_out = several && self.text[..sel.end].ends_with('\n');
        let last = if left_out { sel.end - 1 } else { sel.end };
        let end = self.text[last..].find('\n').map_or(self.text.len(), |i| last + i);
        let old = &self.text[start..end];
        let new = old.split('\n').map(change).collect::<Vec<_>>().join("\n");
        if new == old {
            return;
        }
        let after = end - self.head.min(end);
        self.edit(start..end, &new, None);
        let end = start + new.len();
        (self.anchor, self.head) = match several {
            true => (start, end),
            false => {
                let at = end.saturating_sub(after).max(start);
                (at, at)
            }
        };
    }

    /// The IME (or typing) commits `new` over `range`, else over the marked text, else over the
    /// selection.
    pub fn replace(&mut self, range: Option<Range<usize>>, new: &str) {
        let new = self.normalize(new);
        let range = range.or(self.marked.clone()).unwrap_or_else(|| self.selection());
        if let Some(before) = self.compose_from.take() {
            // The whole composition, from its first marked character to this commit, is one step.
            self.push_undo(before);
            self.redo.clear();
            self.text.replace_range(range.clone(), &new);
            self.head = range.start + new.len();
            self.anchor = self.head;
            self.marked = None;
            self.goal_col = None;
            self.last = None;
            return;
        }
        let typed = new.graphemes(true).count() == 1;
        self.edit(range, &new, typed.then_some(Step::Typing));
    }

    /// The IME shows `new` as not-yet-committed text over `range` (else the marked text, else
    /// the selection); `selected` is the IME's caret or selection inside `new`.
    pub fn replace_and_mark(
        &mut self,
        range: Option<Range<usize>>,
        new: &str,
        selected: Option<Range<usize>>,
    ) {
        if self.compose_from.is_none() {
            self.compose_from = Some(self.snapshot());
        }
        let new = self.normalize(new);
        let range = range.or(self.marked.clone()).unwrap_or_else(|| self.selection());
        self.text.replace_range(range.clone(), &new);
        self.marked = (!new.is_empty()).then(|| range.start..range.start + new.len());
        // Nothing left marked (the IME cancelled): the composition is over, and only a change it
        // left behind is an undo step.
        if self.marked.is_none()
            && let Some(before) = self.compose_from.take()
            && before.text != self.text
        {
            self.push_undo(before);
            self.redo.clear();
        }
        let sel = selected.unwrap_or(new.len()..new.len());
        self.anchor = self.floor_boundary(range.start + sel.start);
        self.head = self.floor_boundary(range.start + sel.end);
        self.goal_col = None;
        self.last = None;
    }

    /// The IME gave up the marked text as it stands: it becomes ordinary text.
    pub fn unmark(&mut self) {
        self.marked = None;
        if let Some(before) = self.compose_from.take() {
            self.push_undo(before);
            self.redo.clear();
        }
    }

    pub fn backspace(&mut self) {
        let sel = self.selection();
        if !sel.is_empty() {
            self.edit(sel, "", None);
        } else if self.head > 0 {
            let prev = self.prev_boundary(self.head);
            self.edit(prev..self.head, "", Some(Step::Back));
        }
    }

    pub fn delete(&mut self) {
        let sel = self.selection();
        if !sel.is_empty() {
            self.edit(sel, "", None);
        } else if self.head < self.text.len() {
            let next = self.next_boundary(self.head);
            self.edit(self.head..next, "", Some(Step::Forward));
        }
    }

    /// Ctrl+Backspace: back to where Ctrl+Left would go. Nothing to delete is no edit (and no
    /// undo step).
    pub fn delete_word_left(&mut self) {
        let sel = self.selection();
        if !sel.is_empty() {
            self.edit(sel, "", None);
        } else {
            let to = self.word_left_pos(self.head);
            if to < self.head {
                self.edit(to..self.head, "", None);
            }
        }
    }

    /// Ctrl+Delete: forward to where Ctrl+Right would go.
    pub fn delete_word_right(&mut self) {
        let sel = self.selection();
        if !sel.is_empty() {
            self.edit(sel, "", None);
        } else {
            let to = self.word_right_pos(self.head);
            if to > self.head {
                self.edit(self.head..to, "", None);
            }
        }
    }

    /// Put the caret at `offset` (a mouse click); `extend` keeps the anchor (Shift+click, drag).
    /// Inside a shown character it goes to that character's start.
    pub fn set_cursor(&mut self, offset: usize, extend: bool) {
        let o = self.floor_grapheme(offset);
        self.move_to(o, extend);
    }

    fn move_to(&mut self, offset: usize, extend: bool) {
        self.head = offset;
        if !extend {
            self.anchor = offset;
        }
        self.goal_col = None;
        self.last = None;
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.head = self.text.len();
        self.goal_col = None;
        self.last = None;
    }

    pub fn move_left(&mut self, extend: bool) {
        let sel = self.selection();
        let to = if !extend && !sel.is_empty() { sel.start } else { self.prev_boundary(self.head) };
        self.move_to(to, extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        let sel = self.selection();
        let to = if !extend && !sel.is_empty() { sel.end } else { self.next_boundary(self.head) };
        self.move_to(to, extend);
    }

    /// Ctrl+Left: to the start of this or the previous word (Windows' rule).
    pub fn word_left(&mut self, extend: bool) {
        let to = self.word_left_pos(self.head);
        self.move_to(to, extend);
    }

    /// Ctrl+Right: past this word and the spaces after it, to the next word's start.
    pub fn word_right(&mut self, extend: bool) {
        let to = self.word_right_pos(self.head);
        self.move_to(to, extend);
    }

    /// The line ranges, without their `\n`.
    pub fn lines(&self) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut start = 0;
        for (i, _) in self.text.match_indices('\n') {
            out.push(start..i);
            start = i + 1;
        }
        out.push(start..self.text.len());
        out
    }

    /// The line holding `offset`: its index and range.
    pub fn line_of(&self, offset: usize) -> (usize, Range<usize>) {
        let lines = self.lines();
        let i = lines.iter().position(|l| offset <= l.end).unwrap_or(lines.len() - 1);
        (i, lines[i].clone())
    }

    /// The rows a wrapping view draws this text in, for Up, Down, Home, End and the page keys. Each
    /// starts where the one before ends, after its `\n` if it has one. They are for the text as it
    /// is: a view sets them anew before each of these keys.
    pub fn set_rows(&mut self, rows: Vec<Range<usize>>) {
        self.rows = rows;
    }

    fn rows(&self) -> Vec<Range<usize>> {
        if self.rows.is_empty() { self.lines() } else { self.rows.clone() }
    }

    /// The furthest the caret goes in row `i` of `rows`. The end of a wrapped row is the start of
    /// the next, where the caret shows, so there it stops before the last shown character (the
    /// space the row broke at).
    // shortcut: a row broken inside a word (a long path) stops before its last letter too; give
    // the caret the row it belongs to when that is missed.
    pub fn row_end(&self, rows: &[Range<usize>], i: usize) -> usize {
        let row = &rows[i];
        let wrapped = rows.get(i + 1).is_some_and(|next| next.start == row.end);
        if wrapped { self.prev_boundary(row.end).max(row.start) } else { row.end }
    }

    pub fn home(&mut self, extend: bool) {
        let rows = self.rows();
        let to = if self.multiline { rows[row_of(&rows, self.head)].start } else { 0 };
        self.move_to(to, extend);
    }

    pub fn end(&mut self, extend: bool) {
        let rows = self.rows();
        let to = if self.multiline {
            self.row_end(&rows, row_of(&rows, self.head))
        } else {
            self.text.len()
        };
        self.move_to(to, extend);
    }

    pub fn doc_start(&mut self, extend: bool) {
        self.move_to(0, extend);
    }

    pub fn doc_end(&mut self, extend: bool) {
        self.move_to(self.text.len(), extend);
    }

    /// The columns shown character `g` takes, starting at column `col`.
    fn width(&self, g: &str, col: usize) -> usize {
        if g == "\t" && self.tabs > 0 { self.tabs - col % self.tabs } else { 1 }
    }

    fn column(&self, line: &Range<usize>, offset: usize) -> usize {
        self.text[line.start..offset].graphemes(true).fold(0, |col, g| col + self.width(g, col))
    }

    /// Where column `goal` is in `line`; inside a tab, its nearer side.
    fn offset_at_column(&self, line: &Range<usize>, goal: usize) -> usize {
        let mut col = 0;
        for (i, g) in self.text[line.clone()].grapheme_indices(true) {
            let next = col + self.width(g, col);
            if goal < next {
                return line.start + if 2 * (goal - col) >= next - col { i + g.len() } else { i };
            }
            col = next;
        }
        line.end
    }

    /// `rows` rows up or down, keeping the column.
    fn vertical(&mut self, down: bool, rows: usize, extend: bool) {
        let all = self.rows();
        let i = row_of(&all, self.head);
        let goal = self.goal_col.unwrap_or_else(|| self.column(&all[i], self.head));
        let target = if down { i.checked_add(rows) } else { i.checked_sub(rows) };
        match target.filter(|&j| j < all.len()) {
            Some(j) => {
                let to = self.offset_at_column(&all[j], goal).min(self.row_end(&all, j));
                self.move_to(to, extend);
                self.goal_col = Some(goal);
            }
            // Past the first or last line: to the very start or end, as a browser does.
            None => self.move_to(if down { self.text.len() } else { 0 }, extend),
        }
    }

    pub fn up(&mut self, extend: bool) {
        self.vertical(false, 1, extend);
    }

    pub fn down(&mut self, extend: bool) {
        self.vertical(true, 1, extend);
    }

    /// PageUp and PageDown: `rows` lines (a view's worth) up or down, the column kept.
    pub fn page(&mut self, down: bool, rows: usize, extend: bool) {
        self.vertical(down, rows.max(1), extend);
    }

    /// Double click: the run of word characters, spaces or punctuation under `offset`.
    pub fn select_word_at(&mut self, offset: usize) {
        let mut pos = self.floor_grapheme(offset);
        if pos == self.text.len() {
            match self.grapheme_before(pos) {
                Some(g) => pos -= g.len(),
                None => return,
            }
        }
        let Some(c) = self.grapheme_at(pos).map(grapheme_class) else { return };
        let mut start = pos;
        while let Some(g) = self.grapheme_before(start).filter(|g| grapheme_class(g) == c) {
            start -= g.len();
        }
        let mut end = pos;
        while let Some(g) = self.grapheme_at(end).filter(|g| grapheme_class(g) == c) {
            end += g.len();
        }
        self.anchor = start;
        self.head = end;
        self.goal_col = None;
        self.last = None;
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop_back() else { return false };
        self.redo.push(self.snapshot());
        self.restore(s);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        self.push_undo(self.snapshot());
        self.restore(s);
        true
    }

    /// A byte offset as the IME counts: in UTF-16 units.
    pub fn to_utf16(&self, offset: usize) -> usize {
        self.text[..self.floor_boundary(offset)].encode_utf16().count()
    }

    /// A UTF-16 position from the IME as a byte offset (past the end: the end).
    pub fn from_utf16(&self, units: usize) -> usize {
        utf16_to_byte(&self.text, units)
    }
}

/// `units` UTF-16 units into `text` (as the IME counts) as a byte offset (past the end: the end).
pub fn utf16_to_byte(text: &str, units: usize) -> usize {
    let mut count = 0;
    for (i, c) in text.char_indices() {
        if count >= units {
            return i;
        }
        count += c.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::{EditBuffer, indent_unit, utf16_to_byte};

    #[test]
    fn a_new_line_starts_where_the_old_one_did() {
        let mut b = EditBuffer::new("fn a() {\n    one", true);
        b.break_line();
        b.insert("two");
        assert_eq!(b.text(), "fn a() {\n    one\n    two");
        // Before the first word the rest keeps its place.
        b.set_cursor(11, false);
        b.break_line();
        assert_eq!(b.text(), "fn a() {\n  \n    one\n    two");
        b.undo();
        assert_eq!(b.text(), "fn a() {\n    one\n    two");
    }

    #[test]
    fn tab_goes_by_what_the_text_is_moved_in_with() {
        assert_eq!(indent_unit("a:\n  b:\n    c\n  d"), Some("  "));
        assert_eq!(indent_unit("fn a() {\n    b {\n        c\n    }\n}"), Some("    "));
        assert_eq!(indent_unit("a {\n\tb\n\tc\n}\n/*\n * d\n */"), Some("\t"));
        assert_eq!(indent_unit("a\n\nb"), None);
        let mut b = EditBuffer::new("a\nbcd", true);
        b.set_cursor(3, false);
        b.move_in("    ");
        assert_eq!(b.text(), "a\nb   cd");
    }

    #[test]
    fn several_lines_move_in_and_out_as_one() {
        let mut b = EditBuffer::new("a\n\n  b\nc", true);
        b.set_cursor(0, false);
        b.set_cursor(7, true);
        b.move_in("  ");
        assert_eq!((b.text(), b.selection()), ("  a\n\n    b\nc", 0..10));
        b.move_out("  ");
        b.move_out("  ");
        assert_eq!((b.text(), b.selection()), ("a\n\nb\nc", 0..4));
        b.undo();
        b.undo();
        assert_eq!(b.text(), "  a\n\n    b\nc");
        // One line: the caret stays at its letter.
        let mut b = EditBuffer::new("\tab", true);
        b.set_cursor(2, false);
        b.move_out("\t");
        assert_eq!((b.text(), b.cursor()), ("ab", 1));
    }

    fn at(text: &str, cursor: usize) -> EditBuffer {
        let mut b = EditBuffer::new(text, false);
        b.set_cursor(cursor, false);
        b
    }

    #[test]
    fn new_text_can_keep_the_caret_as_far_as_it_reaches() {
        let mut b = EditBuffer::new("one\ntwo\nthree", true);
        b.set_cursor(2, false);
        b.set_cursor(6, true);
        b.set_text_keep_caret("one\ntwo\nthree\nfour");
        assert_eq!((b.selection(), b.cursor()), (2..6, 6));
        // Past the new end: the end. Inside an accented letter: before it.
        b.set_text_keep_caret("on");
        assert_eq!(b.selection(), 2..2);
        b.set_text_keep_caret("e\u{301}x");
        b.set_cursor(1, false);
        b.set_text_keep_caret("e\u{301}xy");
        assert_eq!(b.cursor(), 0);
        // Like set_text, no undo reaches back across it.
        assert!(!b.undo());
    }

    #[test]
    fn typing_replaces_the_selection() {
        let mut b = EditBuffer::new("hallo", false);
        assert_eq!(b.selection(), 5..5);
        b.select_all();
        b.insert("x");
        assert_eq!(b.text(), "x");
        assert_eq!(b.selection(), 1..1);
    }

    #[test]
    fn a_single_line_drops_line_breaks_and_a_text_area_keeps_them() {
        let mut one = EditBuffer::new("", false);
        one.insert("a\r\nb\nc");
        assert_eq!(one.text(), "abc");
        let mut many = EditBuffer::new("", true);
        many.insert("a\r\nb\nc");
        assert_eq!(many.text(), "a\nb\nc");
    }

    #[test]
    fn backspace_and_delete_take_whole_characters() {
        // 👍🏽 is two code points (thumb + skin tone) and one character on screen.
        let mut b = EditBuffer::new("a👍🏽b", false);
        b.backspace();
        assert_eq!(b.text(), "a👍🏽");
        b.backspace();
        assert_eq!(b.text(), "a");
        let mut b = at("äb", 0);
        b.delete();
        assert_eq!(b.text(), "b");
        b.set_cursor(1, false);
        b.delete();
        assert_eq!(b.text(), "b");
    }

    #[test]
    fn backspace_with_a_selection_deletes_only_the_selection() {
        let mut b = at("hallo", 1);
        b.set_cursor(3, true);
        b.backspace();
        assert_eq!(b.text(), "hlo");
        assert_eq!(b.selection(), 1..1);
    }

    #[test]
    fn arrows_collapse_a_selection_to_its_side() {
        let mut b = at("hallo", 1);
        b.set_cursor(3, true);
        b.move_left(false);
        assert_eq!(b.selection(), 1..1);
        b.set_cursor(3, true);
        b.move_right(false);
        assert_eq!(b.selection(), 3..3);
    }

    #[test]
    fn shift_arrows_extend_from_the_anchor() {
        let mut b = at("hallo", 2);
        b.move_right(true);
        b.move_right(true);
        assert_eq!(b.selection(), 2..4);
        assert!(!b.reversed());
        b.move_left(true);
        b.move_left(true);
        b.move_left(true);
        assert_eq!(b.selection(), 1..2);
        assert!(b.reversed());
    }

    #[test]
    fn word_moves_like_windows() {
        let text = "foo bar-baz  qux";
        let mut b = at(text, 0);
        let mut stops = Vec::new();
        for _ in 0..5 {
            b.word_right(false);
            stops.push(b.cursor());
        }
        assert_eq!(stops, [4, 7, 8, 13, 16]);
        stops.clear();
        for _ in 0..5 {
            b.word_left(false);
            stops.push(b.cursor());
        }
        assert_eq!(stops, [13, 8, 7, 4, 0]);
    }

    /// "é" as `e` plus a combining accent: one character on screen, two in the text.
    const CAFE: &str = "cafe\u{301} au lait";

    #[test]
    fn word_moves_keep_a_character_with_its_accent_whole() {
        let after_cafe = "cafe\u{301}".len();
        let mut b = at(CAFE, after_cafe);
        b.word_left(false);
        assert_eq!(b.cursor(), 0);
        b.word_right(false);
        assert_eq!(b.cursor(), after_cafe + 1);
        let mut b = at("e\u{301}tude x", 0);
        b.word_right(false);
        assert_eq!(b.cursor(), "e\u{301}tude ".len());
    }

    #[test]
    fn ctrl_backspace_takes_a_character_with_its_accent_whole() {
        let mut b = at(CAFE, "cafe\u{301}".len());
        b.delete_word_left();
        assert_eq!(b.text(), " au lait");
        let mut b = at("x e\u{301}", 2);
        b.delete_word_right();
        assert_eq!(b.text(), "x ");
    }

    #[test]
    fn double_click_on_an_accented_word_selects_all_of_it() {
        let mut b = EditBuffer::new(CAFE, false);
        b.select_word_at(4);
        assert_eq!(b.selection(), 0.."cafe\u{301}".len());
    }

    #[test]
    fn a_click_inside_an_accented_character_lands_before_it() {
        // Between `e` and its accent: never a place for the caret.
        let b = at(CAFE, 4);
        assert_eq!(b.cursor(), 3);
        let b = at(CAFE, 5);
        assert_eq!(b.cursor(), 3);
    }

    #[test]
    fn a_word_delete_with_nothing_to_delete_leaves_no_undo_step() {
        let mut b = at("foo", 0);
        b.delete_word_left();
        assert!(!b.undo(), "an empty Ctrl+Backspace became an undo step");
        let mut b = EditBuffer::new("foo", false);
        b.delete_word_right();
        assert!(!b.undo(), "an empty Ctrl+Delete became an undo step");
        // And it does not break up a typed run either.
        let mut b = EditBuffer::new("", false);
        b.insert("a");
        b.delete_word_right();
        b.insert("b");
        assert!(b.undo());
        assert_eq!(b.text(), "");
    }

    #[test]
    fn ctrl_backspace_deletes_the_word_before() {
        let mut b = EditBuffer::new("foo bar", false);
        b.delete_word_left();
        assert_eq!(b.text(), "foo ");
        let mut b = at("foo bar", 0);
        b.delete_word_right();
        assert_eq!(b.text(), "bar");
    }

    #[test]
    fn home_and_end_extend_with_shift() {
        let mut b = at("hallo", 2);
        b.home(true);
        assert_eq!(b.selection(), 0..2);
        b.end(false);
        assert_eq!(b.selection(), 5..5);
    }

    #[test]
    fn double_click_selects_the_run_under_the_pointer() {
        let mut b = EditBuffer::new("foo bar-baz", false);
        b.select_word_at(5);
        assert_eq!(b.selection(), 4..7);
        b.select_word_at(3);
        assert_eq!(b.selection(), 3..4);
        b.select_word_at(11);
        assert_eq!(b.selection(), 8..11);
    }

    #[test]
    fn undo_takes_back_a_typed_run_at_once() {
        let mut b = EditBuffer::new("", false);
        for c in ["h", "a", "l", "l", "o"] {
            b.insert(c);
        }
        assert!(b.undo());
        assert_eq!(b.text(), "");
        assert!(b.redo());
        assert_eq!(b.text(), "hallo");
        assert!(!b.redo());
    }

    #[test]
    fn a_move_starts_a_new_undo_step() {
        let mut b = EditBuffer::new("", false);
        b.insert("a");
        b.insert("b");
        b.move_left(false);
        b.insert("x");
        assert_eq!(b.text(), "axb");
        b.undo();
        assert_eq!(b.text(), "ab");
        b.undo();
        assert_eq!(b.text(), "");
        assert!(!b.undo());
    }

    #[test]
    fn undo_restores_the_selection_and_a_new_edit_clears_redo() {
        let mut b = EditBuffer::new("hallo", false);
        b.select_all();
        b.insert("x");
        b.undo();
        assert_eq!(b.text(), "hallo");
        assert_eq!(b.selection(), 0..5);
        b.insert("y");
        assert!(!b.redo());
    }

    #[test]
    fn backspaces_in_a_row_undo_together() {
        let mut b = EditBuffer::new("hallo", false);
        b.backspace();
        b.backspace();
        b.backspace();
        assert_eq!(b.text(), "ha");
        b.undo();
        assert_eq!(b.text(), "hallo");
    }

    #[test]
    fn ime_composition_replaces_marked_text_and_commits_as_one_step() {
        let mut b = EditBuffer::new("ab", false);
        b.replace_and_mark(None, "か", None);
        assert_eq!(b.text(), "abか");
        assert_eq!(b.marked(), Some(2..5));
        b.replace_and_mark(None, "かな", None);
        assert_eq!(b.text(), "abかな");
        assert_eq!(b.marked(), Some(2..8));
        b.replace(None, "仮名");
        assert_eq!(b.text(), "ab仮名");
        assert_eq!(b.marked(), None);
        assert_eq!(b.selection(), 8..8);
        b.undo();
        assert_eq!(b.text(), "ab");
    }

    #[test]
    fn a_cancelled_composition_leaves_no_stale_undo_step() {
        let mut b = EditBuffer::new("ab", false);
        b.replace_and_mark(None, "か", None);
        b.replace_and_mark(None, "", None);
        assert_eq!((b.text(), b.marked()), ("ab", None));
        b.backspace();
        b.insert("x");
        assert_eq!(b.text(), "ax");
        b.undo();
        assert_eq!(b.text(), "a", "the undo skipped the Backspace");
        b.undo();
        assert_eq!(b.text(), "ab");
        assert!(!b.undo(), "the cancel changed nothing, so it is no step");
        // A composition over a selection that is cancelled took the selection: that undoes.
        let mut b = EditBuffer::new("abc", false);
        b.select_all();
        b.replace_and_mark(None, "か", None);
        b.replace_and_mark(None, "", None);
        assert_eq!(b.text(), "");
        b.undo();
        assert_eq!(b.text(), "abc");
    }

    #[test]
    fn utf16_offsets_round_trip() {
        let b = EditBuffer::new("a👍b", false);
        // 'b' starts at byte 5 and at UTF-16 unit 3 (👍 is a surrogate pair).
        assert_eq!(b.to_utf16(5), 3);
        assert_eq!(b.from_utf16(3), 5);
        assert_eq!(b.from_utf16(99), 6);
        // é is two bytes but one UTF-16 unit.
        let b = EditBuffer::new("éab", false);
        assert_eq!(b.to_utf16(3), 2);
        assert_eq!(b.from_utf16(2), 3);
        // The IME's selection inside the text it marks: "か" is one unit and three bytes.
        assert_eq!(utf16_to_byte("かな", 1), 3);
        assert_eq!(utf16_to_byte("👍a", 2), 4);
        assert_eq!(utf16_to_byte("ab", 9), 2);
        assert_eq!(utf16_to_byte("かなa", 2), 6);
    }

    #[test]
    fn typing_after_moving_away_and_back_is_a_new_step() {
        let mut b = EditBuffer::new("", false);
        b.insert("a");
        b.insert("b");
        b.move_left(false);
        b.move_right(false);
        b.insert("c");
        b.undo();
        assert_eq!(b.text(), "ab");
    }

    #[test]
    fn up_and_down_keep_the_column() {
        let mut b = EditBuffer::new("abc\nx\nhello", true);
        b.set_cursor(3, false);
        b.down(false);
        assert_eq!(b.cursor(), 5);
        b.down(false);
        assert_eq!(b.cursor(), 9);
        b.up(false);
        assert_eq!(b.cursor(), 5);
        b.up(false);
        assert_eq!(b.cursor(), 3);
        // Past the first and last line: to the very start and end.
        b.up(false);
        assert_eq!(b.cursor(), 0);
        b.set_cursor(7, false);
        b.down(false);
        assert_eq!(b.cursor(), 11);
    }

    #[test]
    fn up_and_down_count_a_tab_as_drawn() {
        // The caret after "f" is drawn at column 5: the tab fills columns 0-3.
        let mut b = EditBuffer::new("\tfoo\nabcdefgh", true);
        b.set_tab_width(4);
        b.set_cursor(2, false);
        b.down(false);
        assert_eq!(b.cursor(), "\tfoo\nabcde".len());
        b.up(false);
        assert_eq!(b.cursor(), 2);
        // Into a tab: its nearer side.
        let mut b = EditBuffer::new("abc\n\tx", true);
        b.set_tab_width(4);
        b.set_cursor(2, false);
        b.down(false);
        assert_eq!(b.cursor(), "abc\n\t".len());
        b.set_cursor(1, false);
        b.down(false);
        assert_eq!(b.cursor(), "abc\n".len());
        // Without a tab width a tab is one column.
        let mut b = EditBuffer::new("\tfoo\nabcdefgh", true);
        b.set_cursor(2, false);
        b.down(false);
        assert_eq!(b.cursor(), "\tfoo\nab".len());
    }

    #[test]
    fn page_keys_move_by_the_rows_given_and_stop_at_the_ends() {
        let text = "a0\nb1\nc2\nd3\ne4";
        let mut b = EditBuffer::new(text, true);
        b.set_cursor(1, false);
        b.page(true, 3, false);
        assert_eq!(b.cursor(), "a0\nb1\nc2\nd".len());
        b.page(false, 2, true);
        assert_eq!(b.selection(), "a0\nb".len().."a0\nb1\nc2\nd".len());
        b.page(true, 9, false);
        assert_eq!(b.cursor(), text.len());
        b.page(false, 9, false);
        assert_eq!(b.cursor(), 0);
    }

    #[test]
    fn undo_keeps_the_latest_hundred_steps() {
        let mut b = EditBuffer::new("", false);
        for _ in 0..150 {
            // A caret move between them: each one its own step.
            b.set_cursor(b.text().len(), false);
            b.insert("a");
        }
        let mut steps = 0;
        while b.undo() {
            steps += 1;
        }
        assert_eq!(steps, super::UNDO_STEPS);
        assert_eq!(b.text().len(), 150 - super::UNDO_STEPS, "the oldest steps went");
    }

    #[test]
    fn undo_of_a_large_text_keeps_what_fits_its_budget() {
        // Four snapshots of this are just over the budget.
        let big = "x".repeat(super::UNDO_BYTES / 4 + 1);
        let mut b = EditBuffer::new(&big, false);
        for _ in 0..10 {
            b.set_cursor(0, false);
            b.insert("a");
        }
        let mut steps = 0;
        while b.undo() {
            steps += 1;
        }
        assert_eq!(steps, 3);
    }

    #[test]
    fn a_text_area_takes_every_line_break_as_a_newline() {
        // A lone CR (classic Mac) too: else such a file would open as one line.
        assert_eq!(EditBuffer::new("a\rb\r\nc", true).text(), "a\nb\nc");
    }

    #[test]
    fn home_end_are_per_line_and_ctrl_goes_to_the_ends() {
        let mut b = EditBuffer::new("abc\nxyz\n", true);
        b.set_cursor(5, false);
        b.home(false);
        assert_eq!(b.cursor(), 4);
        b.end(false);
        assert_eq!(b.cursor(), 7);
        b.doc_start(true);
        assert_eq!(b.selection(), 0..7);
        b.doc_end(false);
        assert_eq!(b.cursor(), 8);
        assert_eq!(b.lines(), vec![0..3, 4..7, 8..8]);
    }
}
