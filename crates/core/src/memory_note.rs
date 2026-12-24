//! What a memory note is to memory sync (#280), UI-free: shared by the reader and writer of a
//! bucket on this device (`manifold_pulse::memory::sync`) and the payload's merge.

use crate::memory_index::index_line_matches;
use crate::sftp::safe_local_name;

/// A note larger than this stays on its device.
pub const MAX_NOTE_BYTES: usize = 256 * 1024;
/// A note's name, in bytes.
pub const MAX_NAME_BYTES: usize = 128;
/// A note's row in `MEMORY.md`, in bytes.
pub const MAX_ROW_BYTES: usize = 300;

/// A note's identity: its name with ASCII case ignored, so no device gets two names it cannot
/// hold apart.
pub fn note_key(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// Whether `name` can be a synced note on every system: `[A-Za-z0-9._-]` only, at most
/// [`MAX_NAME_BYTES`], ending in `.md` (any case), not an index (`MEMORY.md`, the old vault's
/// `INDEX.md`), and a name Windows can hold.
pub fn is_note_name(name: &str) -> bool {
    let index = name.eq_ignore_ascii_case("MEMORY.md") || name.eq_ignore_ascii_case("INDEX.md");
    name.len() <= MAX_NAME_BYTES
        && name.len() > 3
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && name[name.len() - 3..].eq_ignore_ascii_case(".md")
        && !index
        && safe_local_name(name, true)
}

/// Whether `line` may be the synced row of the note `name`: one line of at most
/// [`MAX_ROW_BYTES`], a list item whose first link names exactly that note. One rule for the merge
/// and the writer, so a row from another device never adds other lines to the index Claude Code
/// loads.
pub fn row_ok(line: &str, name: &str) -> bool {
    line.len() <= MAX_ROW_BYTES && !line.contains(['\n', '\r']) && index_line_matches(line, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_name_is_one_every_system_can_hold() {
        for ok in ["user_role.md", "A-b.c.MD", "x.md"] {
            assert!(is_note_name(ok), "{ok}");
        }
        let long = format!("{}.md", "a".repeat(MAX_NAME_BYTES - 2));
        for bad in [
            ".md",
            "notes.txt",
            "MEMORY.md",
            "index.md",
            "My Note.md",
            "a/b.md",
            "a\\b.md",
            "con.md",
            "café.md",
            "x.md.",
            &long,
        ] {
            assert!(!is_note_name(bad), "{bad}");
        }
        assert_eq!(note_key("User_Role.MD"), "user_role.md");
    }

    #[test]
    fn a_row_is_one_line_of_its_own_note() {
        assert!(row_ok("- [A](a.md) — a hook", "a.md"));
        let long = format!("- [A](a.md) — {}", "x".repeat(MAX_ROW_BYTES));
        for bad in
            ["- [A](a.md)\n- [B](b.md)", "- [A](a.md)\r", "- [B](b.md)", "see [A](a.md)", &long]
        {
            assert!(!row_ok(bad, "a.md"), "{bad}");
        }
    }
}
