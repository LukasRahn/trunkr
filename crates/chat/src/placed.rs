//! Where the lines a turn left stand in the file as it is now. Some agents tell a change without
//! saying where it is, and a later one moves what was there before.

use trunkr_core::diff_lines::{DiffKind, DiffLine};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Now {
    /// Every line it left is there.
    There,
    /// Some are not: the file was changed since.
    Changed,
}

/// Gives the lines of `parts` the numbers they have in `text`, the file as it is. The old numbers,
/// and those of lines that are not there any more, stay as they were told.
pub fn place(parts: &mut [Vec<DiffLine>], text: &str) -> Now {
    let file: Vec<&str> = text.lines().collect();
    let last = parts.len().saturating_sub(1);
    let mut now = Now::There;
    for (at, part) in parts.iter_mut().enumerate() {
        for hunk in part.chunk_by_mut(|_, next| next.kind != DiffKind::Hunk) {
            // What an earlier part left, a later one may have changed.
            if !place_hunk(hunk, &file) && at == last {
                now = Now::Changed;
            }
        }
    }
    now
}

/// Whether the lines of `hunk` are in `file`.
fn place_hunk(hunk: &mut [DiffLine], file: &[&str]) -> bool {
    let new = |row: &DiffLine| matches!(row.kind, DiffKind::Add | DiffKind::Ctx);
    let texts: Vec<&str> =
        hunk.iter().filter(|r| new(r)).map(|r| r.text.get(1..).unwrap_or_default()).collect();
    if texts.is_empty() {
        return true;
    }
    if texts.len() > file.len() {
        return false;
    }
    let first = hunk.iter().find(|r| new(r)).and_then(|r| r.new_line);
    let told = first.map(|n| n.saturating_sub(1) as usize);
    let fits = |at: &usize| {
        file[*at..].len() >= texts.len() && texts.iter().zip(&file[*at..]).all(|(a, b)| same(a, b))
    };
    if told.is_some_and(|at| at < file.len() && fits(&at)) {
        return true;
    }
    let all: Vec<usize> = (0..=file.len() - texts.len()).filter(fits).take(200).collect();
    // A single `}` is in many places, and none of them is known to be it.
    let sure = all.len() == 1 || told.is_some() && texts.len() >= 3;
    let nearest = all.into_iter().min_by_key(|at| told.map_or(0, |told| told.abs_diff(*at)));
    let Some(at) = nearest.filter(|_| sure) else { return false };
    let mut number = u32::try_from(at).unwrap_or(u32::MAX);
    for row in hunk.iter_mut().filter(|r| new(r)) {
        number = number.saturating_add(1);
        row.new_line = Some(number);
    }
    true
}

/// Whether a row of the change is this line of the file: the end of a line is not worth a
/// difference, and a very long one was cut.
fn same(row: &str, line: &str) -> bool {
    match row.strip_suffix('\u{2026}').filter(|_| row.len() > 4000) {
        Some(head) => line.starts_with(head),
        None => row.trim_end() == line.trim_end(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::between;

    fn numbers(rows: &[DiffLine]) -> Vec<Option<u32>> {
        rows.iter().filter(|r| r.kind != DiffKind::Hunk).map(|r| r.new_line).collect()
    }

    /// WHEN the file grew above a change, or the agent never said where it is THEN the lines have the
    /// numbers they have now; WHEN one of them is another by now THEN it says so and keeps what was
    /// told.
    #[test]
    fn lines_have_the_numbers_of_the_file_as_it_is() {
        let change = || vec![between("a\nb\nc\nd\n", "a\nB\nc\nd\n")];
        let mut parts = change();
        assert_eq!(place(&mut parts, "a\r\nB\r\nc\r\nd\r\n"), Now::There);
        assert_eq!(numbers(&parts[0]), [Some(1), None, Some(2), Some(3), Some(4)]);
        assert_eq!(place(&mut parts, "new\nnew\na\nB\nc\nd\n"), Now::There);
        assert_eq!(numbers(&parts[0]), [Some(3), None, Some(4), Some(5), Some(6)]);
        assert_eq!(parts[0][2].old_line, Some(2), "the old numbers stay");
        let mut parts = change();
        assert_eq!(place(&mut parts, "a\nother\nc\nd\n"), Now::Changed);
        assert_eq!(numbers(&parts[0]), [Some(1), None, Some(2), Some(3), Some(4)]);
        let mut bare = change();
        bare[0].iter_mut().for_each(|r| (r.old_line, r.new_line) = (None, None));
        assert_eq!(place(&mut bare, "x\na\nB\nc\nd\n"), Now::There);
        assert_eq!(numbers(&bare[0]), [Some(2), None, Some(3), Some(4), Some(5)]);
        // Nothing says which of the two it is.
        let mut two = vec![between("", "}\n")];
        two[0].iter_mut().for_each(|r| (r.old_line, r.new_line) = (None, None));
        assert_eq!(place(&mut two, "}\n}\n"), Now::Changed);
        assert_eq!(numbers(&two[0]), [None]);
    }
}
