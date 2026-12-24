//! Save-conflict detection (Electron's `src/shared/file-stamp.ts` at 1d9af70f, #503). The editor
//! and the panes point at the same folder by construction, so "open a file, let an agent rewrite
//! it in a pane, press Ctrl+S" is the normal case. A read stamps the file, the editor keeps the
//! stamp while the file is open, and a save is refused when the file no longer carries it.
//!
//! Not a lock: between the check and the write another writer can still land. It turns the case
//! the editor actually hits into a question for the user instead of a silent overwrite.

use std::fs::Metadata;
use std::time::UNIX_EPOCH;

/// Which version of a file was last seen: mtime and size, compared for equality only.
///
/// It cannot see a change that keeps the byte count and lands within the filesystem's mtime
/// granularity (a one-character substitution in the same clock tick); hashing every save to close
/// that was judged not worth it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStamp {
    /// Nothing there: deleted, never created, or not a regular file.
    Absent,
    /// mtime in microseconds since the epoch (Electron's `mtimeMs.toFixed(3)`), 0 where the
    /// filesystem reports none, so the comparison degrades to the size alone.
    Seen { mtime_us: i64, size: u64 },
}

impl FileStamp {
    /// The stamp of a stat that reports `mtime_ms` milliseconds (an SFTP stat, say).
    pub fn new(mtime_ms: f64, size: u64) -> Self {
        let mtime_us = if mtime_ms.is_finite() { (mtime_ms * 1000.0).round() as i64 } else { 0 };
        FileStamp::Seen { mtime_us, size }
    }

    /// The stamp of a local file's metadata.
    pub fn of(meta: &Metadata) -> Self {
        let mtime_ms = meta.modified().map_or(f64::NAN, |t| match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs_f64() * 1000.0,
            Err(e) => -e.duration().as_secs_f64() * 1000.0,
        });
        Self::new(mtime_ms, meta.len())
    }
}

/// What a save asserts about the file it replaces. There is no "unset": `Overwrite` (the conflict
/// dialog's answer) has to be named at the call site, so a forgotten argument cannot bring the
/// silent clobber back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveExpect {
    /// The version the editor last saw; `Absent` for a file it is creating.
    Stamp(FileStamp),
    /// Write whatever is there now.
    Overwrite,
}

impl SaveExpect {
    /// May a save over `actual` proceed?
    pub fn allows(self, actual: FileStamp) -> bool {
        match self {
            SaveExpect::Overwrite => true,
            SaveExpect::Stamp(seen) => seen == actual,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FileStamp, SaveExpect};

    #[test]
    fn changes_with_the_mtime_and_with_the_size() {
        let base = FileStamp::new(1_753_800_000_000.0, 120);
        assert_ne!(FileStamp::new(1_753_800_000_001.0, 120), base);
        assert_ne!(FileStamp::new(1_753_800_000_000.0, 121), base);
    }

    #[test]
    fn is_stable_for_the_same_stat() {
        let stamp = |size| FileStamp::new(1_753_800_000_000.5, size);
        assert_eq!(stamp(120), stamp(120));
    }

    #[test]
    fn a_non_finite_mtime_compares_by_size_alone() {
        assert_eq!(FileStamp::new(f64::NAN, 10), FileStamp::new(f64::INFINITY, 10));
        assert_ne!(FileStamp::new(f64::NAN, 10), FileStamp::new(f64::NAN, 11));
    }

    #[test]
    fn extreme_mtimes_still_stamp_and_never_collide_with_absent() {
        let mtimes = [0.0, -0.0, 1e-7, -1e-7, 1.5e-9, 1_753_800_000_000.125, -6.2e10, 8.64e15];
        for mtime in mtimes.into_iter().chain([f64::NAN, f64::INFINITY, f64::NEG_INFINITY]) {
            for size in [0, 1, 2_000_000] {
                assert_ne!(FileStamp::new(mtime, size), FileStamp::Absent, "{mtime}/{size}");
            }
        }
    }

    #[test]
    fn allows_an_unchanged_file_and_refuses_a_changed_one() {
        let a = FileStamp::new(1000.0, 5);
        let b = FileStamp::new(2000.0, 5);
        assert!(SaveExpect::Stamp(a).allows(a));
        assert!(!SaveExpect::Stamp(a).allows(b));
    }

    #[test]
    fn only_overwrite_allows_anything() {
        let a = FileStamp::new(1000.0, 5);
        let b = FileStamp::new(2000.0, 6);
        assert!(SaveExpect::Overwrite.allows(a));
        assert!(SaveExpect::Overwrite.allows(FileStamp::Absent));
        // Deleted under the editor, and something got there first.
        assert!(!SaveExpect::Stamp(a).allows(FileStamp::Absent));
        assert!(!SaveExpect::Stamp(FileStamp::Absent).allows(b));
    }

    #[test]
    fn expecting_no_file_and_finding_none_saves() {
        assert!(SaveExpect::Stamp(FileStamp::Absent).allows(FileStamp::Absent));
    }
}
