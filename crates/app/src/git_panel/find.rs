//! Find in a diff ([`crate::finder`]): what is found shows as in every document ([`crate::found`]), and
//! the match stepped to is marked, to be copied. One far to the right brings the text along.

use std::ops::Range;

use gpui::{App, Context, FocusHandle, Hsla, Pixels, ScrollStrategy, TextRun, Window, font, px};
use trunkr_core::chrome::tokens;
use trunkr_core::diff_lines::DiffKind;
use trunkr_core::find_text;

use super::diff::{DiffDoc, Sheet};
use super::marked::Marked;
use super::rows::Rows;
use crate::finder::{Finder, Finds};

/// The matches in a diff, in its order.
#[derive(Default)]
pub(super) struct Looked {
    /// A row, and where in what it shows.
    hits: Vec<(usize, Range<usize>)>,
}

impl Looked {
    /// The matches in row `row`.
    pub(super) fn of_row(&self, row: usize) -> impl Iterator<Item = Range<usize>> + '_ {
        let from = self.hits.partition_point(|(at, _)| *at < row);
        self.hits[from..].iter().take_while(move |(at, _)| *at == row).map(|(_, part)| part.clone())
    }
}

/// Whether a line of the file says `query`.
pub(super) fn has(sheet: &Sheet, query: &str) -> bool {
    let rows = sheet.diff.rows.iter().zip(&sheet.lines);
    let mut own = rows.filter(|(row, _)| !matches!(row.kind, DiffKind::Hunk | DiffKind::Meta));
    own.any(|(_, line)| !find_text::matches(&line.text, query).is_empty())
}

/// Where `query` stands in `rows`. The row over a change is no text of the file.
fn hits(rows: &Rows, query: &str) -> Vec<(usize, Range<usize>)> {
    let rows = rows.all().enumerate().filter_map(|(at, row)| Some((at, row?)));
    let rows = rows.filter(|(_, (row, _))| !matches!(row.kind, DiffKind::Hunk | DiffKind::Meta));
    rows.flat_map(|(at, (_, line))| {
        find_text::matches(&line.text, query).into_iter().map(move |part| (at, part))
    })
    .collect()
}

/// How far down a match is shown, so that its lines are around it.
const WHERE: ScrollStrategy = ScrollStrategy::Center;

impl Finds for DiffDoc {
    /// "Leave out", of the first change.
    const TOP_IS_TAKEN: bool = true;

    fn finder(&mut self) -> &mut Option<Finder> {
        &mut self.finder
    }

    fn can_find(&self) -> bool {
        let noted = self.sheet.as_ref().is_some_and(|sheet| sheet.diff.note.is_some());
        self.rows.count() > 0 && !noted
    }

    fn unread(&self) -> usize {
        self.whole.as_ref().map_or(0, |whole| whole.unread())
    }

    fn look_for(&mut self, query: &str, cx: &mut Context<Self>) -> usize {
        self.open_found(query, cx);
        let any = !query.is_empty();
        self.looked.hits = if any { hits(&self.rows, query) } else { Vec::new() };
        cx.notify();
        self.looked.hits.len()
    }

    fn first(&self, _: &Window, _: &App) -> Option<usize> {
        let hits = &self.looked.hits;
        let last = hits.len().checked_sub(1)?;
        let view = self.view();
        // While more is typed the match stays the one it was.
        let from = self.marked.map(|marked| marked.start()).filter(|at| view.contains(&at.row));
        let before = |(row, part): &(usize, Range<usize>)| match from {
            Some(from) => (*row, part.start) < (from.row, from.at),
            None => *row < view.start,
        };
        let at = hits.partition_point(before);
        Some(if at > last { 0 } else { at })
    }

    fn show_match(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((row, part)) = self.looked.hits.get(n).cloned() else { return };
        self.marked = Some(Marked::of(row, part.clone()));
        if !self.view().contains(&row) {
            self.list.scroll_to_item_strict(row, WHERE);
        }
        self.show_across(row, part, window, cx);
        cx.notify();
    }

    fn own_focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn wide(&self) -> Pixels {
        self.width()
    }
}

impl DiffDoc {
    /// Moves the text sideways until `part` of row `row` is in view.
    fn show_across(
        &mut self,
        row: usize,
        part: Range<usize>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = self.rows.line(row).map(|(_, line)| line.text.clone()) else { return };
        let run = TextRun {
            len: text.len(),
            font: font(trunkr_ui::term_font()),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(text, px(tokens::UI_FONT_SM), &[run], None);
        let (from, to) = (line.x_for_index(part.start), line.x_for_index(part.end));
        let room = self.rows_at.get().size.width - self.columns(window).gutter;
        if let Some(x) = across(self.x, room, from, to) {
            self.move_text(x - self.x, window, cx);
        }
    }
}

#[cfg(test)]
impl DiffDoc {
    /// While the bar is open: the marked match, and how many there are.
    pub(super) fn finds(&self) -> Option<(Option<String>, usize)> {
        self.finder.as_ref()?;
        let text = self.marked.and_then(|marked| {
            let row = marked.start().row;
            let text = &self.rows.line(row)?.1.text;
            marked.part(row, text.len()).map(|(part, _)| text[part].to_owned())
        });
        Some((text, self.looked.hits.len()))
    }
}

/// How far the text is moved to the left so that `from..to` shows in `room`, with some of what is
/// before it. `None`: it does as it is.
fn across(x: Pixels, room: Pixels, from: Pixels, to: Pixels) -> Option<Pixels> {
    let shows = from >= x && to <= x + room - px(tokens::SPACE_XL);
    if shows || room <= px(0.0) {
        return None;
    }
    // Back at the start of the line wherever that shows it.
    if to <= room - px(tokens::SPACE_XL) {
        return Some(px(0.0));
    }
    Some((from - room / 3.0).max(px(0.0)))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use trunkr_core::diff_lines::diff_lines;
    use trunkr_core::syntax::Lang;
    use trunkr_git::diff::FileDiff;

    #[test]
    fn what_is_looked_for_is_found_in_the_lines_alone() {
        let rows = diff_lines(
            "@@ -1,2 +1,2 @@ fn basket()\n let basket = 1;\n-basket(basket)\n+Basket\n\\ No newline at end of file\n",
        );
        let sheet = Sheet::new(FileDiff { rows, ..FileDiff::default() }, Lang::Plain);
        let hits = hits(&Rows::of_one(Arc::new(sheet)), "basket");
        assert_eq!(hits, [(1, 4..10), (2, 0..6), (2, 7..13), (3, 0..6)]);
        let looked = Looked { hits };
        assert_eq!(looked.of_row(2).collect::<Vec<_>>(), [0..6, 7..13]);
        assert_eq!(looked.of_row(0).count() + looked.of_row(4).count(), 0);
    }

    #[test]
    fn a_match_beside_the_window_comes_into_it() {
        let across =
            |x: f32, from: f32, to: f32| across(px(x), px(300.0), px(from), px(to)).map(f32::from);
        assert_eq!(across(0.0, 10.0, 60.0), None);
        assert_eq!(across(0.0, 900.0, 950.0), Some(800.0));
        assert_eq!(across(800.0, 900.0, 950.0), None);
        assert_eq!(across(800.0, 10.0, 60.0), Some(0.0), "back at the start");
    }
}
