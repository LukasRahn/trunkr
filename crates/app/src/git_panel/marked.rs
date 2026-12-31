//! Text marked in a diff to copy it: a drag over the lines, a double-click on a word, a third press
//! for the line, Ctrl+A for all of it. What is copied is the file's own text, without the signs and the
//! numbers, its tabs as they are.

use std::ops::Range;

use gpui::{
    ClipboardItem, Context, Font, HighlightStyle, Hsla, MouseDownEvent, Pixels, Point, TextRun,
    Window, font, px,
};
use trunkr_core::chrome::tokens;
use trunkr_core::diff_lines::{DiffKind, DiffLine};
use trunkr_core::sftp::visible_name;
use trunkr_ui::{MenuFamily, MenuItem, open_menu};

use super::diff::{DiffDoc, LINE};
use crate::icons;

/// A place in the text: a row, and a byte of what it shows.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub(super) struct Spot {
    pub(super) row: usize,
    pub(super) at: usize,
}

/// What is marked, from where the press was to where the mouse is.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Marked {
    anchor: Spot,
    head: Spot,
    /// The button is still down.
    pub(super) held: bool,
}

impl Marked {
    /// `part` of the row `row`.
    pub(super) fn of(row: usize, part: Range<usize>) -> Marked {
        let spot = |at| Spot { row, at };
        Marked { anchor: spot(part.start), head: spot(part.end), held: false }
    }

    /// Where it begins in the text.
    pub(super) fn start(&self) -> Spot {
        self.anchor.min(self.head)
    }

    /// Its two ends in the text's order; `None` while nothing is between them.
    fn ends(&self) -> Option<(Spot, Spot)> {
        let ends = (self.anchor.min(self.head), self.anchor.max(self.head));
        (ends.0 != ends.1).then_some(ends)
    }

    /// The part of row `row`, whose text is `len` bytes long, and whether the mark goes on over its
    /// end.
    pub(super) fn part(&self, row: usize, len: usize) -> Option<(Range<usize>, bool)> {
        let (from, to) = self.ends()?;
        if !(from.row..=to.row).contains(&row) {
            return None;
        }
        let start = if row == from.row { from.at.min(len) } else { 0 };
        let end = if row == to.row { to.at.min(len) } else { len };
        Some((start..end.max(start), row < to.row))
    }
}

/// What a row shows of `c`, as the diff draws it.
fn drawn(c: char) -> usize {
    match c {
        '\t' => 4,
        c => visible_name(c.encode_utf8(&mut [0; 4])).len(),
    }
}

/// The file's own text behind the bytes `part` of what the row shows. A row too long to be shown whole
/// gives the rest of it too once its end is marked.
fn source(row: &DiffLine, part: &Range<usize>, len: usize) -> String {
    let line = row.text.get(1..).unwrap_or_default();
    let line = line.strip_suffix('\r').unwrap_or(line);
    let to_end = part.end >= len;
    let mut at = 0;
    let mut text = String::new();
    for c in line.chars() {
        let starts = at;
        at += drawn(c);
        if starts >= part.start && (to_end || starts < part.end) {
            text.push(c);
        }
    }
    text
}

/// The text `marked` holds: a line break between the rows, nothing of the rows between the changes.
fn copied<'a>(marked: &Marked, rows: impl Iterator<Item = (&'a DiffLine, usize)>) -> String {
    let mut lines = Vec::new();
    for (at, (row, len)) in rows.enumerate() {
        let Some((part, _)) = marked.part(at, len) else { continue };
        if matches!(row.kind, DiffKind::Add | DiffKind::Del | DiffKind::Ctx) {
            lines.push(source(row, &part, len));
        }
    }
    lines.join("\n")
}

/// The word around `at`, or the run of blanks or signs there.
fn word_at(text: &str, at: usize) -> Range<usize> {
    let class = |c: char| match c {
        c if c.is_alphanumeric() || c == '_' => 0,
        c if c.is_whitespace() => 1,
        _ => 2,
    };
    let at = at.min(text.len());
    let next = text[at..].chars().next();
    let Some(kind) = next.or_else(|| text[..at].chars().next_back()).map(class) else {
        return at..at;
    };
    let same = |c: &char| class(*c) == kind;
    let before: usize = text[..at].chars().rev().take_while(same).map(char::len_utf8).sum();
    let after: usize = text[at..].chars().take_while(same).map(char::len_utf8).sum();
    at - before..at + after
}

/// `styles` with the ground of what is marked laid under `part`.
pub(super) fn with_mark(
    styles: Vec<(Range<usize>, HighlightStyle)>,
    part: Option<Range<usize>>,
    ground: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(part) = part.filter(|part| !part.is_empty()) else { return styles };
    let mark = HighlightStyle { background_color: Some(ground), ..HighlightStyle::default() };
    gpui::combine_highlights(styles, [(part, mark)]).collect()
}

impl DiffDoc {
    /// The place in the text under `point`: the nearest one, also beyond the rows.
    fn spot_at(&self, point: Point<Pixels>, window: &Window) -> Option<Spot> {
        let sheet = self.sheet.as_ref()?;
        let last = sheet.lines.len().checked_sub(1)?;
        let list = self.list.0.borrow().base_handle.clone();
        let y = f32::from(point.y - list.bounds().top() - list.offset().y) / LINE;
        if y < 0.0 {
            return Some(Spot::default());
        }
        let row = y as usize;
        if row > last {
            return Some(Spot { row: last, at: sheet.lines[last].text.len() });
        }
        let text = sheet.lines[row].text.clone();
        let gutter = self.columns(sheet, window).gutter;
        let x = point.x - self.rows_at.get().left() - gutter + self.x;
        let run = TextRun {
            len: text.len(),
            font: Font { ..font(trunkr_ui::term_font()) },
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(text, px(tokens::UI_FONT_SM), &[run], None);
        Some(Spot { row, at: line.closest_index_for_x(x) })
    }

    /// A press on the text: the mark begins there. With Shift it goes on to there.
    pub(super) fn press_text(
        &mut self,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(spot) = self.spot_at(e.position, window) else { return };
        let Some(sheet) = &self.sheet else { return };
        let text = &sheet.lines[spot.row].text;
        let (from, to) = match (e.click_count, self.marked) {
            (1, Some(marked)) if e.modifiers.shift => (marked.anchor, spot),
            (1, _) => (spot, spot),
            (2, _) => {
                let word = word_at(text, spot.at);
                (Spot { at: word.start, ..spot }, Spot { at: word.end, ..spot })
            }
            _ => (Spot { at: 0, ..spot }, Spot { at: text.len(), ..spot }),
        };
        self.marked = Some(Marked { anchor: from, head: to, held: e.click_count == 1 });
        cx.notify();
    }

    /// The mouse is at `point` with the button down.
    pub(super) fn drag_text(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let seen = self.rows_at.get();
        // Beyond an edge the text goes along.
        if point.y < seen.top() {
            self.scroll_by(-1.0, cx);
        } else if point.y > seen.bottom() {
            self.scroll_by(1.0, cx);
        }
        let step = px(tokens::UI_FONT_SM);
        if point.x > seen.right() {
            self.move_text(step, window, cx);
        } else if point.x < seen.left() {
            self.move_text(-step, window, cx);
        }
        let Some(spot) = self.spot_at(point, window) else { return };
        if let Some(marked) = &mut self.marked
            && marked.head != spot
        {
            marked.head = spot;
            cx.notify();
        }
    }

    /// The button is up. A press that marked nothing takes away what was marked.
    pub(super) fn leave_text(&mut self, cx: &mut Context<Self>) {
        if let Some(marked) = &mut self.marked {
            marked.held = false;
            if marked.ends().is_none() {
                self.marked = None;
            }
            cx.notify();
        }
    }

    pub(super) fn mark_all(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else { return };
        let Some(last) = sheet.lines.last() else { return };
        let head = Spot { row: sheet.lines.len() - 1, at: last.text.len() };
        self.marked = Some(Marked { anchor: Spot::default(), head, held: false });
        cx.notify();
    }

    pub(super) fn marked_text(&self) -> Option<String> {
        let (marked, sheet) = (self.marked?, self.sheet.as_ref()?);
        marked.ends()?;
        let rows = sheet.diff.rows.iter().zip(sheet.lines.iter().map(|line| line.text.len()));
        Some(copied(&marked, rows)).filter(|text| !text.is_empty())
    }

    pub(super) fn copy_marked(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.marked_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// The right click on a line: what is marked, else that line.
    pub(super) fn text_menu(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let marked = self.marked_text();
        let line = || {
            let row = self.spot_at(at, window)?.row;
            let sheet = self.sheet.as_ref()?;
            let len = sheet.lines[row].text.len();
            Some(source(&sheet.diff.rows[row], &(0..len), len))
        };
        let label = if marked.is_some() { "Copy" } else { "Copy line" };
        let Some(text) = marked.or_else(line) else { return };
        let copy = MenuItem::item(label, move |_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        });
        let copy = copy.icon(icons::COPY);
        let copy = if label == "Copy" { copy.right(COPY_KEY) } else { copy };
        let this = cx.weak_entity();
        let all = MenuItem::item("Select all", move |_, cx| {
            let _ = this.update(cx, |this, cx| this.mark_all(cx));
        });
        open_menu(
            window,
            cx,
            MenuFamily::Context,
            at,
            vec![copy, all.icon(icons::SELECT_ALL).right(ALL_KEY)],
        );
    }
}

const COPY_KEY: &str = if cfg!(target_os = "macos") { "Cmd+C" } else { "Ctrl+C" };
const ALL_KEY: &str = if cfg!(target_os = "macos") { "Cmd+A" } else { "Ctrl+A" };

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::diff_lines::diff_lines;

    fn spot(row: usize, at: usize) -> Spot {
        Spot { row, at }
    }

    /// The marks of a drag from one place to another, over the rows of `text`.
    fn drag(text: &str, anchor: Spot, head: Spot) -> String {
        let rows = diff_lines(text);
        // What the rows show, as long as the diff draws it.
        let lens: Vec<usize> = rows
            .iter()
            .map(|row| match row.kind {
                DiffKind::Hunk | DiffKind::Meta => 8,
                _ => row.text[1..].trim_end_matches('\r').chars().map(drawn).sum(),
            })
            .collect();
        copied(&Marked { anchor, head, held: false }, rows.iter().zip(lens))
    }

    const DIFF: &str = "@@ -1,3 +1,3 @@\n \tlet a = 1;\r\n-old\n+new\u{202e}\n@@ -9 +9 @@\n end\n";

    #[test]
    fn a_copy_is_the_files_own_text() {
        // Forwards and backwards alike; a tab shows as four blanks and is copied as it is.
        assert_eq!(drag(DIFF, spot(1, 0), spot(2, 2)), "\tlet a = 1;\nol");
        assert_eq!(drag(DIFF, spot(2, 2), spot(1, 0)), "\tlet a = 1;\nol");
        assert_eq!(drag(DIFF, spot(1, 4), spot(1, 7)), "let");
        // A sign that shows as its number is the sign again, and the row between two changes is
        // left out.
        assert_eq!(drag(DIFF, spot(3, 0), spot(5, 3)), "new\u{202e}\nend");
        assert_eq!(drag(DIFF, spot(2, 1), spot(2, 1)), "");
    }

    #[test]
    fn a_line_too_long_to_show_is_copied_whole_with_its_end() {
        let long = "x".repeat(1500);
        let row = &diff_lines(&format!("@@ -1 +1 @@\n+{long}\n"))[1];
        // It shows a thousand signs and "…".
        let shown = 1000 + '\u{2026}'.len_utf8();
        assert_eq!(source(row, &(0..shown), shown), long);
        assert_eq!(source(row, &(0..10), shown).len(), 10);
    }

    #[test]
    fn a_double_click_takes_the_word() {
        let word = |text: &'static str, at| &text[word_at(text, at)];
        assert_eq!(word("let größe_1 = 2;", 6), "größe_1");
        assert_eq!(word("let größe_1 = 2;", 4), "größe_1");
        assert_eq!(word("a -> b", 2), "->");
        // At the end of the line, and in an empty one.
        assert_eq!(word("one two", 7), "two");
        assert_eq!(word("", 0), "");
    }

    #[test]
    fn a_mark_says_which_part_of_a_row_it_holds() {
        let marked = Marked { anchor: spot(4, 2), head: spot(2, 5), held: true };
        assert_eq!(marked.part(1, 9), None);
        assert_eq!(marked.part(2, 9), Some((5..9, true)));
        assert_eq!(marked.part(3, 0), Some((0..0, true)));
        assert_eq!(marked.part(4, 9), Some((0..2, false)));
        assert_eq!(marked.part(5, 9), None);
    }
}
