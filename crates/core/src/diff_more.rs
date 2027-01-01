//! More of a file around what changed in it: the lines between two changes that a diff leaves out, put
//! back where somebody asked for them. They are of the file as it is now, by their numbers in it.

use crate::diff_lines::{DiffKind, DiffLine, hunk_start};

/// So many lines come with one press, on each side of a gap.
pub const STEP: u32 = 10;
/// By so many lines a range is known again in a file that changed meanwhile.
const KNOWN_BY: usize = 3;

/// The lines that are shown besides.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct More(Vec<Span>);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Span {
    first: u32,
    last: u32,
    /// What its first lines say.
    says: Vec<String>,
}

/// What a diff leaves out in one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gap {
    /// The first line that is missing.
    pub first: u32,
    /// The last one. `None`: as many as the file has.
    pub last: Option<u32>,
    /// Nothing of the file stands before it.
    pub at_start: bool,
}

impl Gap {
    /// How many lines are missing, where that is known.
    pub fn count(&self) -> Option<u32> {
        self.last.map(|last| last + 1 - self.first)
    }

    /// What the next press shows of it: a few lines at each side that has a change, or all that is
    /// left.
    fn next(&self) -> Vec<(u32, u32)> {
        let Some(last) = self.last else { return vec![(self.first, self.first + 2 * STEP - 1)] };
        if last - self.first < 2 * STEP + STEP / 2 {
            return vec![(self.first, last)];
        }
        match self.at_start {
            true => vec![(last + 1 - 2 * STEP, last)],
            false => vec![(self.first, self.first + STEP - 1), (last + 1 - STEP, last)],
        }
    }
}

/// What is left out over the change number `change` of `rows`; behind the last one with their count,
/// where only who has read the file knows whether anything is. `None`: nothing.
pub fn gap(rows: &[DiffLine], change: usize) -> Option<Gap> {
    let heads: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(at, row)| (row.kind == DiffKind::Hunk).then_some(at))
        .collect();
    let over = heads.get(change).copied().unwrap_or(rows.len());
    let before = rows[..over].iter().rev().find_map(|row| row.new_line);
    if change > 0 && before.is_none() {
        return None;
    }
    let first = before.unwrap_or(0) + 1;
    if change == heads.len() {
        // git shows three lines after a change, fewer only where the file ends.
        let ends = rows.iter().rev().take_while(|row| row.kind == DiffKind::Ctx).count();
        let whole = rows.last().is_none_or(|row| row.kind == DiffKind::Meta);
        return (change > 0 && ends >= 3 && !whole).then_some(Gap {
            first,
            last: None,
            at_start: false,
        });
    }
    let under = &rows[*heads.get(change)? + 1..];
    let under = under.iter().take_while(|row| row.kind != DiffKind::Hunk);
    let next = match under.clone().find_map(|row| row.new_line) {
        Some(next) => next,
        // Only lines that are gone: the place they were at.
        None => hunk_start(&rows[over].text)?.1 + 1,
    };
    (next > first).then_some(Gap { first, last: Some(next - 1), at_start: change == 0 })
}

impl More {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The next lines of `gap` are asked for. `full`: all lines of the file, with what changed.
    pub fn ask(&mut self, gap: Gap, full: &[DiffLine]) {
        for (first, last) in gap.next() {
            let lines = full.iter().filter(|row| row.new_line >= Some(first));
            let says = lines.take(KNOWN_BY).map(|row| row.text.clone()).collect();
            self.0.push(Span { first, last, says });
        }
    }

    /// The file changed: each range goes along with its lines, and one whose lines are gone goes.
    pub fn follow(&mut self, full: &[DiffLine]) {
        let new: Vec<&DiffLine> = full.iter().filter(|row| row.new_line.is_some()).collect();
        self.0.retain_mut(|span| {
            let same = |at: &usize| {
                let rows = new[*at..].iter().map(|row| &row.text);
                rows.take(span.says.len()).eq(&span.says)
            };
            let was = span.first as usize - 1;
            let nearest = (0..new.len()).filter(same).min_by_key(|at| at.abs_diff(was));
            let Some(at) = nearest else { return false };
            let first = at as u32 + 1;
            (span.first, span.last) = (first, first + (span.last - span.first));
            true
        });
    }

    fn holds(&self, line: u32) -> bool {
        self.0.iter().any(|span| (span.first..=span.last).contains(&line))
    }
}

/// `rows` with the lines of `more` put in. Those that go on from a change stand before the next one's
/// heading, those that lead up to one after its own. `None`: `full` is of another version of the file.
pub fn with_more(rows: &[DiffLine], full: &[DiffLine], more: &More) -> Option<Vec<DiffLine>> {
    let changed = |rows: &[DiffLine]| -> Vec<(DiffKind, Option<u32>, Option<u32>, String)> {
        let rows = rows.iter().filter(|row| matches!(row.kind, DiffKind::Add | DiffKind::Del));
        rows.map(|row| (row.kind, row.old_line, row.new_line, row.text.clone())).collect()
    };
    if changed(rows) != changed(full) {
        return None;
    }
    // All of the file, so its line 1 is the first of these.
    let new: Vec<&DiffLine> = full.iter().filter(|row| row.new_line.is_some()).collect();
    let quiet = |line: u32| {
        let row = new.get(line.checked_sub(1)? as usize)?;
        (row.new_line == Some(line) && row.kind == DiffKind::Ctx).then_some(*row)
    };
    let changes = rows.iter().filter(|row| row.kind == DiffKind::Hunk).count();
    let (mut out, mut change) = (Vec::with_capacity(rows.len() + 2 * STEP as usize), 0);
    let put = |gap: Gap, heading: Option<&DiffLine>, out: &mut Vec<DiffLine>| {
        let from = out.len();
        let mut line = gap.first;
        while !gap.at_start && gap.last.is_none_or(|last| line <= last) && more.holds(line) {
            let Some(row) = quiet(line) else { break };
            out.push(row.clone());
            line += 1;
        }
        let Some(heading) = heading else { return };
        let mut up = gap.last.unwrap_or(line);
        let mut lead = Vec::new();
        while up >= line.max(1) && more.holds(up) {
            let Some(row) = quiet(up) else { break };
            lead.push(row.clone());
            up -= 1;
        }
        // It says the line that comes under it. What that one is in is not what the first one was in.
        let first = lead.last().and_then(|row| Some((row.old_line?, row.new_line?)));
        out.push(match first {
            Some((old, new)) => {
                DiffLine { text: format!("@@ -{old} +{new} @@"), ..heading.clone() }
            }
            None => heading.clone(),
        });
        out.extend(lead.into_iter().rev());
        debug_assert!(out.len() > from);
    };
    for row in rows {
        if row.kind != DiffKind::Hunk {
            out.push(row.clone());
            continue;
        }
        match gap(rows, change) {
            Some(gap) => put(gap, Some(row), &mut out),
            None => out.push(row.clone()),
        }
        change += 1;
    }
    if let Some(gap) = gap(rows, changes) {
        put(gap, None, &mut out);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff_lines::diff_lines;

    /// A file of 100 lines, of which the 40th and the 80th changed, and one before the 60th is gone.
    fn both() -> (Vec<DiffLine>, Vec<DiffLine>) {
        let line = |n: u32| match n {
            40 | 80 => format!("-l{n}\n+new {n}\n"),
            60 => "-gone\n l60\n".to_owned(),
            n => format!(" l{n}\n"),
        };
        let lines = |from: u32, to: u32| (from..=to).map(line).collect::<String>();
        let full = format!("@@ -1,101 +1,100 @@\n{}", lines(1, 100));
        let some = format!(
            "@@ -37,7 +37,7 @@ fn a()\n{}@@ -57,7 +57,6 @@ fn b()\n{}@@ -78,7 +77,7 @@\n{}",
            lines(37, 43),
            lines(57, 62),
            lines(77, 83)
        );
        (diff_lines(&some), diff_lines(&full))
    }

    /// The numbers of the lines, `@` for the heading of a change.
    fn told(rows: &[DiffLine]) -> String {
        let mut told: Vec<(u32, u32)> = Vec::new();
        let mut out = String::new();
        let say = |told: &mut Vec<(u32, u32)>, out: &mut String| {
            told.drain(..).for_each(|(a, b)| out.push_str(&format!("{a}-{b} ")));
        };
        for row in rows {
            match (row.kind, row.new_line) {
                (DiffKind::Hunk, _) => {
                    say(&mut told, &mut out);
                    out.push_str("@ ");
                }
                (_, Some(n)) => match told.last_mut() {
                    Some(last) if last.1 + 1 == n => last.1 = n,
                    _ => told.push((n, n)),
                },
                _ => {}
            }
        }
        say(&mut told, &mut out);
        out.trim_end().to_owned()
    }

    fn ask(rows: &[DiffLine], full: &[DiffLine], more: &mut More, change: usize) -> Vec<DiffLine> {
        let shown = with_more(rows, full, more).unwrap();
        more.ask(gap(&shown, change).unwrap(), full);
        with_more(rows, full, more).unwrap()
    }

    /// WHEN more lines are asked for between two changes, THEN they come at both of its ends, and at
    /// last all of them.
    #[test]
    fn more_lines_come_at_both_ends_of_a_gap() {
        let (rows, full) = both();
        assert_eq!(told(&rows), "@ 37-43 @ 57-62 @ 77-83");
        let mut more = More::default();
        // Up from the first one, as nothing stands before it.
        assert_eq!(gap(&rows, 0).unwrap().count(), Some(36));
        let shown = ask(&rows, &full, &mut more, 0);
        assert_eq!(told(&shown), "@ 17-43 @ 57-62 @ 77-83");
        let shown = ask(&rows, &full, &mut more, 0);
        assert_eq!((told(&shown), gap(&shown, 0)), ("@ 1-43 @ 57-62 @ 77-83".into(), None));
        // All that is left where that is little.
        let shown = ask(&rows, &full, &mut more, 1);
        assert_eq!(told(&shown), "@ 1-56 @ 57-62 @ 77-83");
        assert_eq!(gap(&shown, 1), None);
        // And down to the end.
        let shown = ask(&rows, &full, &mut more, 3);
        assert_eq!(told(&shown), "@ 1-56 @ 57-62 @ 77-100");
        assert_eq!(gap(&shown, 3).unwrap().first, 101, "behind the end of the file");
        // Nothing else moved: each line has the numbers it has in the file.
        for row in shown.iter().filter(|row| row.kind != DiffKind::Hunk) {
            assert!(full.contains(row), "{row:?}");
        }
    }

    #[test]
    fn a_wide_gap_opens_from_both_sides() {
        let (rows, full) = both();
        let wide: Vec<DiffLine> = rows[..9].iter().chain(&rows[17..]).cloned().collect();
        let less: Vec<DiffLine> = full.iter().filter(|row| row.text != "-gone").cloned().collect();
        let mut more = More::default();
        let shown = ask(&wide, &less, &mut more, 1);
        assert_eq!(told(&shown), "@ 37-53 @ 67-83");
        // The heading says the line under it.
        let head = shown.iter().filter(|row| row.kind == DiffKind::Hunk).nth(1).unwrap();
        assert_eq!(hunk_start(&head.text).unwrap().1, 67);
    }

    /// WHEN the file changes meanwhile, THEN the lines that were asked for stay in view, wherever they
    /// are now.
    #[test]
    fn what_is_shown_goes_along_with_its_lines() {
        let (rows, full) = both();
        let mut more = More::default();
        ask(&rows, &full, &mut more, 0);
        let mut text = String::from("@@ -1 +1 @@\n+one\n+two\n");
        full[1..].iter().for_each(|row| text.push_str(&format!("{}\n", row.text)));
        let later = diff_lines(&text);
        assert_eq!(with_more(&rows, &later, &more), None, "of another version");
        more.follow(&later);
        assert_eq!(more.0.iter().map(|s| (s.first, s.last)).collect::<Vec<_>>(), [(19, 38)]);
        more.follow(&diff_lines("@@ -0,0 +1 @@\n+other\n"));
        assert!(more.is_empty());
    }

    #[test]
    fn a_file_that_is_all_new_or_all_gone_leaves_nothing_out() {
        let new = diff_lines("@@ -0,0 +1,2 @@\n+a\n+b\n");
        assert_eq!((gap(&new, 0), gap(&new, 1)), (None, None));
        let gone = diff_lines("@@ -1,2 +0,0 @@\n-a\n-b\n");
        assert_eq!((gap(&gone, 0), gap(&gone, 1)), (None, None));
        assert_eq!(gap(&[], 0), None);
        // The change is close to the end.
        let end = diff_lines("@@ -1,3 +1,3 @@\n-a\n+b\n c\n d\n");
        assert_eq!(gap(&end, 1), None);
    }
}
