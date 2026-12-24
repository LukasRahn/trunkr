//! A unified diff as rows: what kind of line each one is, and which line of the old and of the new
//! file it stands for. Everything before the first `@@` is git's file header and is left out, `+`
//! adds, `-` removes, `\` is git's own note.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    Hunk,
    Add,
    Del,
    Ctx,
    Meta,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    /// The line as git printed it, its leading marker included.
    pub text: String,
    /// The line number in the old file. `None` for a line that is not in it (added, a hunk header,
    /// git's own note) and for every line of a hunk whose header could not be read: no number
    /// rather than a wrong one.
    pub old_line: Option<u32>,
    /// The line number in the new file, `None` as for the old one (there for a removed line).
    pub new_line: Option<u32>,
}

/// The rows of one file's unified diff. Empty when the text held no hunk at all.
pub fn diff_lines(text: &str) -> Vec<DiffLine> {
    // `split_inclusive` keeps a trailing line break from becoming a line of its own.
    let raw = text.split_inclusive('\n').map(|line| line.strip_suffix('\n').unwrap_or(line));
    let mut rows = Vec::new();
    let mut in_hunk = false;
    let (mut old, mut new) = (None, None);
    for line in raw {
        if line.starts_with("@@") {
            (old, new) = hunk_start(line).unzip();
            in_hunk = true;
            let text = line.to_owned();
            rows.push(DiffLine { kind: DiffKind::Hunk, text, old_line: None, new_line: None });
        } else if line.starts_with("diff --git ") {
            // A second file's header: its preamble is skipped like the first one's.
            in_hunk = false;
        } else if in_hunk {
            let kind = kind_of(line);
            let old_line = if kind.in_old() { counted(&mut old) } else { None };
            let new_line = if kind.in_new() { counted(&mut new) } else { None };
            rows.push(DiffLine { kind, text: line.to_owned(), old_line, new_line });
        }
    }
    rows
}

/// A file git does not track yet, as if it had just been added. It has no diff of its own.
pub fn added_lines(text: &str) -> Vec<DiffLine> {
    let lines = text.lines().zip(1..);
    lines
        .map(|(line, number)| DiffLine {
            kind: DiffKind::Add,
            text: format!("+{line}"),
            old_line: None,
            new_line: Some(number),
        })
        .collect()
}

/// `a` and `c` of `@@ -a,b +c,d @@ context`: the lines the hunk starts at in the old and in the new
/// file. The counts are optional (`@@ -3 +3 @@` is a one-line hunk).
pub fn hunk_start(header: &str) -> Option<(u32, u32)> {
    let (old, rest) = header.strip_prefix("@@ -")?.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    Some((start_of(old)?, start_of(new)?))
}

fn start_of(range: &str) -> Option<u32> {
    let (start, count) = range.split_once(',').unwrap_or((range, "0"));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if digits(start) && digits(count) { start.parse().ok() } else { None }
}

/// The number of this line, and `next` moved on to the one after it.
fn counted(next: &mut Option<u32>) -> Option<u32> {
    let number = *next;
    *next = number.and_then(|n| n.checked_add(1));
    number
}

impl DiffKind {
    fn in_old(self) -> bool {
        matches!(self, DiffKind::Del | DiffKind::Ctx)
    }

    fn in_new(self) -> bool {
        matches!(self, DiffKind::Add | DiffKind::Ctx)
    }
}

fn kind_of(line: &str) -> DiffKind {
    match line.as_bytes().first() {
        Some(b'+') => DiffKind::Add,
        Some(b'-') => DiffKind::Del,
        Some(b'\\') => DiffKind::Meta,
        _ => DiffKind::Ctx,
    }
}

#[cfg(test)]
mod tests {
    use super::DiffKind::*;
    use super::*;

    /// Each row's kind, its line in the old file and its line in the new one.
    fn numbered(text: &str) -> Vec<(DiffKind, Option<u32>, Option<u32>)> {
        diff_lines(text).into_iter().map(|l| (l.kind, l.old_line, l.new_line)).collect()
    }

    #[test]
    fn the_header_is_left_out_and_each_line_gets_its_numbers() {
        let text = "diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n\
                    @@ -3,3 +5,4 @@ fn x\n ctx\n-old\n+new\n+more\n ctx\n";
        assert_eq!(
            numbered(text),
            [
                (Hunk, None, None),
                (Ctx, Some(3), Some(5)),
                (Del, Some(4), None),
                (Add, None, Some(6)),
                (Add, None, Some(7)),
                (Ctx, Some(5), Some(8)),
            ]
        );
        assert_eq!(diff_lines(text)[3].text, "+new");
        assert_eq!(hunk_start("@@ -3,3 +5,4 @@ fn x"), Some((3, 5)));
    }

    #[test]
    fn the_counts_of_a_hunk_are_optional_and_a_note_has_no_number() {
        let text = "@@ -1 +1 @@\n-a\n+b\n\\ No newline at end of file\n";
        let rows =
            [(Hunk, None, None), (Del, Some(1), None), (Add, None, Some(1)), (Meta, None, None)];
        assert_eq!(numbered(text), rows);
    }

    #[test]
    fn a_hunk_header_it_cannot_read_leaves_its_lines_without_a_number() {
        for header in
            ["@@ nonsense @@", "@@ -x +y @@", "@@ -1,2 +99999999999 @@", "@@@ -1 -1 +1 @@@"]
        {
            let text = format!("{header}\n ctx\n-del\n+add\n");
            let bare = [Hunk, Ctx, Del, Add].map(|kind| (kind, None, None));
            assert_eq!(numbered(&text), bare, "{header}");
        }
        // The last number there is: nothing after it, and no overflow.
        let last = format!("@@ -{0} +{0} @@\n a\n b\n", u32::MAX);
        let max = Some(u32::MAX);
        assert_eq!(numbered(&last)[1..], [(Ctx, max, max), (Ctx, None, None)]);
    }

    #[test]
    fn a_second_files_header_is_skipped_and_nothing_before_a_hunk_counts() {
        let text = "@@ -1 +1 @@\n+a\ndiff --git a/y b/y\n--- a/y\n+++ b/y\n@@ -7 +7 @@\n+b\n";
        let kinds: Vec<_> = numbered(text).into_iter().map(|(kind, _, new)| (kind, new)).collect();
        assert_eq!(kinds, [(Hunk, None), (Add, Some(1)), (Hunk, None), (Add, Some(7))]);
        assert!(diff_lines("Binary files a/x and b/x differ\n").is_empty());
        assert!(diff_lines("").is_empty());
    }

    #[test]
    fn an_untracked_file_reads_as_all_added() {
        let rows = added_lines("one\r\ntwo");
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].text.as_str(), rows[0].new_line), ("+one", Some(1)));
        assert_eq!((rows[1].text.as_str(), rows[1].new_line), ("+two", Some(2)));
        assert!(rows.iter().all(|row| row.kind == Add && row.old_line.is_none()));
        assert!(added_lines("").is_empty());
    }
}
