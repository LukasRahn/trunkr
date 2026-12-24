//! A unified diff as rows (Electron's `src/shared/task-diff-lines.ts` at 1d9af70f): what kind of
//! line each one is, and which line of the NEW file it stands for. Everything before the first
//! `@@` is git's file header and is left out, `+` adds, `-` removes, `\` is git's own note.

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
    /// The line number in the new file. `None` for a line that is not in it (removed, a hunk
    /// header, git's own note) and for every line of a hunk whose header could not be read: no
    /// number rather than a wrong one.
    pub new_line: Option<u32>,
}

/// The rows of one file's unified diff. Empty when the text held no hunk at all.
pub fn diff_lines(text: &str) -> Vec<DiffLine> {
    // `split_inclusive` keeps a trailing line break from becoming a line of its own.
    let raw = text.split_inclusive('\n').map(|line| line.strip_suffix('\n').unwrap_or(line));
    let mut rows = Vec::new();
    let mut in_hunk = false;
    let mut next = None;
    for line in raw {
        if line.starts_with("@@") {
            next = hunk_start(line);
            in_hunk = true;
            rows.push(DiffLine { kind: DiffKind::Hunk, text: line.to_owned(), new_line: None });
        } else if line.starts_with("diff --git ") {
            // A second file's header: its preamble is skipped like the first one's.
            in_hunk = false;
        } else if in_hunk {
            let kind = kind_of(line);
            let new_line = if matches!(kind, DiffKind::Add | DiffKind::Ctx) { next } else { None };
            if let Some(number) = new_line {
                next = Some(number + 1);
            }
            rows.push(DiffLine { kind, text: line.to_owned(), new_line });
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
            new_line: Some(number),
        })
        .collect()
}

/// `c` of `@@ -a,b +c,d @@ context`; the counts are optional (`@@ -3 +3 @@` is a one-line hunk).
fn hunk_start(header: &str) -> Option<u32> {
    let (old, rest) = header.strip_prefix("@@ -")?.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    start_of(old)?;
    start_of(new)
}

fn start_of(range: &str) -> Option<u32> {
    let (start, count) = range.split_once(',').unwrap_or((range, "0"));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if digits(start) && digits(count) { start.parse().ok() } else { None }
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
    use super::*;

    fn numbered(text: &str) -> Vec<(DiffKind, Option<u32>)> {
        diff_lines(text).into_iter().map(|l| (l.kind, l.new_line)).collect()
    }

    #[test]
    fn the_header_is_left_out_and_each_line_gets_its_new_number() {
        let text = "diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n\
                    @@ -3,3 +3,3 @@ fn x\n ctx\n-old\n+new\n ctx\n";
        use DiffKind::*;
        assert_eq!(
            numbered(text),
            [(Hunk, None), (Ctx, Some(3)), (Del, None), (Add, Some(4)), (Ctx, Some(5)),]
        );
        assert_eq!(diff_lines(text)[3].text, "+new");
    }

    #[test]
    fn the_counts_of_a_hunk_are_optional_and_a_note_has_no_number() {
        use DiffKind::*;
        let text = "@@ -1 +1 @@\n-a\n+b\n\\ No newline at end of file\n";
        assert_eq!(numbered(text), [(Hunk, None), (Del, None), (Add, Some(1)), (Meta, None)]);
    }

    #[test]
    fn a_hunk_header_it_cannot_read_leaves_its_lines_without_a_number() {
        use DiffKind::*;
        for header in ["@@ nonsense @@", "@@ -x +y @@", "@@ -1,2 +99999999999 @@"] {
            let text = format!("{header}\n ctx\n+add\n");
            assert_eq!(numbered(&text), [(Hunk, None), (Ctx, None), (Add, None)], "{header}");
        }
    }

    #[test]
    fn a_second_files_header_is_skipped_and_nothing_before_a_hunk_counts() {
        let text = "@@ -1 +1 @@\n+a\ndiff --git a/y b/y\n--- a/y\n+++ b/y\n@@ -7 +7 @@\n+b\n";
        use DiffKind::*;
        assert_eq!(numbered(text), [(Hunk, None), (Add, Some(1)), (Hunk, None), (Add, Some(7))]);
        assert!(diff_lines("Binary files a/x and b/x differ\n").is_empty());
        assert!(diff_lines("").is_empty());
    }

    #[test]
    fn an_untracked_file_reads_as_all_added() {
        let rows = added_lines("one\r\ntwo");
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].text.as_str(), rows[0].new_line), ("+one", Some(1)));
        assert_eq!((rows[1].text.as_str(), rows[1].new_line), ("+two", Some(2)));
        assert!(rows.iter().all(|row| row.kind == DiffKind::Add));
        assert!(added_lines("").is_empty());
    }
}
