//! What a diff document shows, row by row: the lines of one file, or those of many, one file under the
//! other with its name over it. Everything that goes by a row (what is marked, found or noted, a step
//! to the next change) asks here what stands in it; the texts stay in the files' own sheets.

use std::ops::{Range, RangeInclusive};
use std::sync::Arc;

use trunkr_core::diff_lines::{DiffKind, DiffLine};
use trunkr_core::diff_more::{Gap, gap};
use trunkr_git::notes::Lines;

use super::diff::{HEAD_ROWS, Line, Sheet};
use super::notes::lines_of;

/// How many rows a picture gets among many files.
pub(super) const PICTURE: u8 = 13;

/// What stands in a row. The first number is the file's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Spot {
    /// The file's name, over this row and the next.
    Head(u32),
    Under(u32),
    /// A line of its diff.
    Line(u32, u32),
    /// A note, by its place among those that show.
    Note(u32, u32),
    /// A part of its pictures, counted from their top.
    Picture(u32, u8),
    /// One line in place of its own.
    Says(u32),
    /// The file goes on after its last change.
    Rest(u32),
    Air(u32),
    /// There are files that are not listed.
    More,
}

/// A file as it is laid out among many.
pub(super) struct Shows {
    /// Its path: by that it is known again.
    pub(super) path: String,
    /// `None`: it is not read.
    pub(super) sheet: Option<Arc<Sheet>>,
    pub(super) folded: bool,
    pub(super) notes: Vec<NoteAt>,
}

/// A note of a file: the line of its diff it stands under, and its place among those that show.
pub(super) type NoteAt = (usize, u32);

#[derive(Default)]
pub(super) struct Rows {
    files: Vec<Option<Arc<Sheet>>>,
    paths: Vec<String>,
    spots: Vec<Spot>,
    /// The row each file begins at.
    starts: Vec<usize>,
    /// The rows the changes begin at.
    changes: Vec<usize>,
    /// The most characters a line has.
    pub(super) widest: usize,
    /// How many digits the largest number of the old and of the new file has. 0: there is none.
    pub(super) digits: (usize, usize),
}

/// Whether a file was made or taken away: every line of it has the same sign.
fn is_all_of_one(rows: &[DiffLine]) -> bool {
    let count = |kind| rows.iter().filter(|row| row.kind == kind).count();
    count(DiffKind::Hunk) <= 1
        && count(DiffKind::Ctx) == 0
        && (count(DiffKind::Add) == 0) != (count(DiffKind::Del) == 0)
}

impl Rows {
    /// The lines of one file.
    pub(super) fn of_one(sheet: Arc<Sheet>) -> Rows {
        let mut rows = Rows { starts: vec![0], ..Rows::default() };
        rows.take_in(&sheet);
        rows.lines(0, &sheet, &[]);
        rows.files.push(Some(sheet));
        rows.paths.push(String::new());
        rows
    }

    /// Many files, each with its name over it, and its notes under their lines.
    pub(super) fn of_many(files: Vec<Shows>, more: bool) -> Rows {
        let mut rows = Rows::default();
        for (f, Shows { path, sheet, folded, notes }) in files.into_iter().enumerate() {
            let own = f as u32;
            rows.starts.push(rows.spots.len());
            rows.spots.extend([Spot::Head(own), Spot::Under(own)]);
            if let Some(sheet) = &sheet {
                rows.take_in(sheet);
            }
            match &sheet {
                _ if folded => {}
                Some(sheet) if sheet.pictures.is_some() => {
                    rows.spots.extend((0..PICTURE).map(|part| Spot::Picture(own, part)));
                }
                Some(sheet) if sheet.diff.note.is_none() => rows.lines(own, sheet, &notes),
                _ => rows.spots.push(Spot::Says(own)),
            }
            if !folded {
                rows.spots.push(Spot::Air(own));
            }
            rows.files.push(sheet);
            rows.paths.push(path);
        }
        if more {
            rows.spots.push(Spot::More);
        }
        rows
    }

    fn take_in(&mut self, sheet: &Sheet) {
        self.widest = self.widest.max(sheet.widest);
        let (old, new) = self.digits;
        self.digits = (old.max(sheet.digits.0), new.max(sheet.digits.1));
    }

    fn lines(&mut self, own: u32, sheet: &Sheet, notes: &[NoteAt]) {
        // Under its own name nobody needs to hear that a file that is all new begins at line 1.
        let bare = self.spots.last() == Some(&Spot::Under(own)) && is_all_of_one(&sheet.diff.rows);
        for (at, row) in sheet.diff.rows.iter().enumerate() {
            if row.kind == DiffKind::Hunk || at == 0 && bare {
                self.changes.push(self.spots.len());
                if bare && row.kind == DiffKind::Hunk {
                    continue;
                }
            }
            self.spots.push(Spot::Line(own, at as u32));
            let here = notes.iter().filter(|(line, _)| *line == at);
            self.spots.extend(here.map(|(_, note)| Spot::Note(own, *note)));
        }
        if sheet.rest.is_some() {
            self.spots.push(Spot::Rest(own));
        }
    }

    pub(super) fn count(&self) -> usize {
        self.spots.len()
    }

    pub(super) fn spot(&self, at: usize) -> Option<Spot> {
        self.spots.get(at).copied()
    }

    pub(super) fn sheet(&self, file: usize) -> Option<&Arc<Sheet>> {
        self.files.get(file)?.as_ref()
    }

    /// The rows the changes begin at.
    pub(super) fn changes(&self) -> &[usize] {
        &self.changes
    }

    /// The row file `file` begins at.
    pub(super) fn start(&self, file: usize) -> Option<usize> {
        self.starts.get(file).copied()
    }

    /// The file row `at` belongs to: beyond the last one that one.
    pub(super) fn file_at(&self, at: usize) -> Option<usize> {
        self.starts.partition_point(|start| *start <= at).checked_sub(1)
    }

    /// The line of a diff in row `at`.
    pub(super) fn line(&self, at: usize) -> Option<(&DiffLine, &Line)> {
        let Spot::Line(f, line) = self.spot(at)? else { return None };
        let sheet = self.sheet(f as usize)?;
        Some((sheet.diff.rows.get(line as usize)?, sheet.lines.get(line as usize)?))
    }

    /// Each row with what it has of a diff.
    pub(super) fn all(&self) -> impl Iterator<Item = Option<(&DiffLine, &Line)>> {
        (0..self.count()).map(|at| self.line(at))
    }

    /// The row that has line `line` of file `file`.
    pub(super) fn row_of(&self, file: usize, line: usize) -> Option<usize> {
        let own = self.rows_of(file)?;
        let want = Spot::Line(file as u32, line as u32);
        self.spots[own.clone()].iter().position(|spot| *spot == want).map(|at| own.start + at)
    }

    fn rows_of(&self, file: usize) -> Option<Range<usize>> {
        let start = self.start(file)?;
        Some(start..self.start(file + 1).unwrap_or(self.spots.len()))
    }

    /// The lines from row `from` as far as `to`, and none beyond the file.
    pub(super) fn pick(&self, from: usize, to: usize) -> Option<(usize, Lines)> {
        let Spot::Line(f, first) = self.spot(from)? else { return None };
        let file = f as usize;
        let own = self.rows_of(file)?;
        // The line nearest to `to` on the way there.
        let on_way = |at: usize| match self.spots[at] {
            Spot::Line(own, line) if own == f => Some(line),
            _ => None,
        };
        let last = match to < from {
            true => (to.max(own.start)..=from).find_map(on_way),
            false => (from..=to.min(own.end - 1)).rev().find_map(on_way),
        };
        let rows = &self.sheet(file)?.diff.rows;
        Some((file, Lines::pick(rows, first as usize, last? as usize)?))
    }

    /// The rows that have the first and the last of `lines` in file `file`.
    pub(super) fn rows_of_lines(&self, file: usize, lines: &Lines) -> Option<(usize, usize)> {
        let (first, last) = lines_of(lines, &self.sheet(file)?.diff.rows)?;
        Some((self.row_of(file, first)?, self.row_of(file, last)?))
    }

    /// The first and the last row of `file` with one of the lines `at` of its old side, or its new one.
    pub(super) fn rows_with(
        &self,
        file: usize,
        old: bool,
        at: RangeInclusive<u32>,
    ) -> Option<(usize, usize)> {
        let is = |row: &usize| {
            let own = self
                .line(*row)
                .and_then(|(line, _)| if old { line.old_line } else { line.new_line });
            own.is_some_and(|own| at.contains(&own))
        };
        let mut rows = self.rows_of(file)?.filter(is);
        let first = rows.next()?;
        Some((first, rows.next_back().unwrap_or(first)))
    }

    /// What the diff of `file` leaves out over its change number `change`, or behind the last one.
    pub(super) fn gap(&self, file: usize, change: Option<usize>) -> Option<Gap> {
        let sheet = self.sheet(file)?;
        match change {
            Some(change) => gap(&sheet.diff.rows, change),
            None => sheet.rest,
        }
    }

    /// Whether the same stands in the same rows of `other`.
    pub(super) fn are_as(&self, other: &Rows) -> bool {
        let same = |(a, b): (&Option<Arc<Sheet>>, &Option<Arc<Sheet>>)| match (a, b) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        self.spots == other.spots && self.files.iter().zip(&other.files).all(same)
    }

    /// Where row `at` stands, to be found again once the rows are other ones.
    pub(super) fn place(&self, at: usize) -> Option<Place> {
        let at = at.min(self.count().checked_sub(1)?);
        let file = self.file_at(at)?;
        let start = self.start(file)?;
        let line = (start..=at).rev().find_map(|at| self.line(at));
        let line = line.and_then(|(row, _)| match row.new_line {
            Some(new) => Some((false, new)),
            None => row.old_line.map(|old| (true, old)),
        });
        Some(Place { path: self.paths.get(file)?.clone(), file, line, into: at - start })
    }

    /// The row that stands where `place` was, and whether it is the file's name: of a file that is
    /// folded by now, or that is not there any more.
    pub(super) fn find(&self, place: &Place) -> Option<(usize, bool)> {
        let Some(file) = self.paths.iter().position(|path| *path == place.path) else {
            let next = place.file.min(self.starts.len().checked_sub(1)?);
            return Some((self.start(next)?, true));
        };
        let own = self.rows_of(file)?;
        if place.line.is_some() && own.len() <= HEAD_ROWS {
            return Some((own.start, true));
        }
        let nearest = |(old_side, number): (bool, u32)| {
            let far = |at: usize| {
                let (row, _) = self.line(at)?;
                let own = if old_side { row.old_line } else { row.new_line }?;
                Some((own.abs_diff(number), at))
            };
            own.clone().filter_map(far).min().map(|(_, at)| at)
        };
        let end = own.end.saturating_sub(1).max(own.start);
        Some((place.line.and_then(nearest).unwrap_or((own.start + place.into).min(end)), false))
    }
}

/// A place in a file: a line of one of its sides, or so many rows from its top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Place {
    path: String,
    file: usize,
    line: Option<(bool, u32)>,
    into: usize,
}

impl Place {
    /// Line `line` of the file at `path`: of its old side, or of its new one.
    pub(super) fn of_line(path: &str, line: (bool, u32)) -> Place {
        Place { path: path.to_owned(), file: 0, line: Some(line), into: 0 }
    }
}

#[cfg(test)]
mod tests {
    use trunkr_core::diff_lines::diff_lines;
    use trunkr_core::syntax::Lang;
    use trunkr_git::diff::FileDiff;

    use super::*;

    fn sheet(text: &str) -> Arc<Sheet> {
        let diff = FileDiff { rows: diff_lines(text), ..FileDiff::default() };
        Arc::new(Sheet::new(diff, Lang::Plain))
    }

    fn noted(note: &'static str) -> Arc<Sheet> {
        let diff = FileDiff { note: Some(note), ..FileDiff::default() };
        Arc::new(Sheet::new(diff, Lang::Plain))
    }

    fn shows(path: &str, sheet: Option<Arc<Sheet>>) -> Shows {
        Shows { path: path.into(), sheet, folded: false, notes: Vec::new() }
    }

    const ONE: &str = "@@ -1,3 +1,3 @@\n a\n-b\n+c\n d\n@@ -20 +20 @@\n-x\n+y\n";

    /// WHEN many files show, THEN each has its name over it, its notes under their lines, and none of
    /// its lines while it is folded.
    #[test]
    fn many_files_stand_one_under_the_other() {
        let files = vec![
            Shows { notes: vec![(3, 0)], ..shows("a", Some(sheet(ONE))) },
            Shows { folded: true, ..shows("b", Some(sheet(ONE))) },
            shows("c", Some(noted("Binary file"))),
            shows("d", None),
        ];
        let rows = Rows::of_many(files, true);
        use Spot::*;
        let want = [
            Head(0),
            Under(0),
            Line(0, 0),
            Line(0, 1),
            Line(0, 2),
            Line(0, 3),
            Note(0, 0),
            Line(0, 4),
            Line(0, 5),
            Line(0, 6),
            Line(0, 7),
            Air(0),
            Head(1),
            Under(1),
            Head(2),
            Under(2),
            Says(2),
            Air(2),
            Head(3),
            Under(3),
            Says(3),
            Air(3),
            More,
        ];
        assert_eq!(rows.spots, want);
        assert_eq!(rows.changes(), [2, 8]);
        assert_eq!(
            [0, 11, 12, 22].map(|at| rows.file_at(at)),
            [Some(0), Some(0), Some(1), Some(3)]
        );
        assert_eq!((rows.row_of(0, 4), rows.row_of(1, 4)), (Some(7), None));
        assert!(rows.line(0).is_none() && rows.line(6).is_none());
        assert_eq!(&*rows.line(5).unwrap().1.text, "c");
    }

    /// WHEN a file is all new THEN its lines stand right under its name, and a step still leads there.
    #[test]
    fn a_new_file_has_no_heading_among_many() {
        let new = || sheet("@@ -0,0 +1,2 @@\n+a\n+b\n");
        let rows =
            Rows::of_many(vec![shows("a", Some(new())), shows("b", Some(sheet(ONE)))], false);
        assert_eq!(
            rows.spots[..5],
            [Spot::Head(0), Spot::Under(0), Spot::Line(0, 1), Spot::Line(0, 2), Spot::Air(0),]
        );
        assert_eq!(rows.changes(), [2, 7, 12]);
        // Alone its heading has the button that takes it in.
        assert_eq!(Rows::of_one(new()).changes(), [0]);
        assert_eq!(Rows::of_one(new()).count(), 3);
    }

    /// WHEN a drag leaves its file, THEN the lines end with the file, and a note on the way is none.
    #[test]
    fn lines_are_picked_in_one_file() {
        let one = |path| Shows { notes: vec![(3, 0)], ..shows(path, Some(sheet(ONE))) };
        let files = ["a", "b"].map(one);
        let rows = Rows::of_many(files.into(), false);
        let pick =
            |from, to| rows.pick(from, to).map(|(file, lines)| (file, lines.first, lines.last));
        assert_eq!(pick(5, 6), Some((0, 2, 2)));
        assert_eq!(pick(5, 40), Some((0, 2, 3)));
        assert_eq!(pick(5, 0), Some((0, 1, 2)));
        assert_eq!(pick(0, 5), None);
        assert_eq!(pick(6, 6), None, "a note");
        let second = rows.start(1).unwrap();
        assert_eq!(pick(second + 5, 0), Some((1, 1, 2)));
    }

    /// WHEN a file is read again, THEN what is looked at stays in view.
    #[test]
    fn a_place_is_found_again() {
        let rows = Rows::of_many(vec![shows("a", Some(sheet(ONE)))], false);
        let place = rows.place(9).unwrap();
        assert_eq!(rows.line(9).unwrap().0.new_line, Some(20));
        // Two lines came in above it, and a file before it.
        let later = ONE.replace("+c\n", "+c\n+c\n+c\n").replace("+20 ", "+22 ");
        let files = vec![shows("0", Some(sheet(ONE))), shows("a", Some(sheet(&later)))];
        let later = Rows::of_many(files, false);
        let (at, name) = later.find(&place).unwrap();
        assert_eq!((later.line(at).unwrap().0.new_line, name), (Some(22), false));
        // Of the head it is the head.
        assert_eq!(later.find(&rows.place(0).unwrap()), Some((later.start(1).unwrap(), false)));
        let folded = Shows { folded: true, ..shows("a", None) };
        assert_eq!(Rows::of_many(vec![folded], false).find(&place), Some((0, true)));
        // It is gone: the one in its place.
        let others = Rows::of_many(vec![shows("b", None), shows("c", None)], false);
        assert_eq!(others.find(&place), Some((0, true)));
        assert_eq!(Rows::default().find(&place), None);
    }
}
