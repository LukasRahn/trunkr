//! The history of theme files (#943), UI-free: which names may have one, what a history folder's
//! file names say, when a save is a new version, and which versions go. The app's
//! `theme_history` does the folder work in `<data>/history/themes/<id>/`.

/// Local saves less than this apart are one version, so an agent's run of saves leaves one.
pub const BURST_MS: u64 = 60_000;
/// A version goes this long (30 days) after the entry that follows it.
pub const KEEP_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// The versions a theme keeps at most.
pub const MAX_VERSIONS: usize = 50;
/// The longest plain name.
pub const MAX_NAME: usize = 64;

/// Whether `id` may have a history and sync: a name every system holds as a file and a folder.
pub fn is_plain_name(id: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.');
    !id.is_empty()
        && id.len() <= MAX_NAME
        && id.chars().all(allowed)
        && !id.starts_with('.')
        && !id.ends_with(['.', ' '])
        && !reserved(id)
}

/// Windows' device names, whatever follows their first dot.
fn reserved(id: &str) -> bool {
    let stem = id.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL");
    let numbered = stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && matches!(stem.as_bytes()[3], b'1'..=b'9');
    device || numbered
}

/// What an entry of a theme's history is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A save in the themes folder.
    Save,
    /// Written by Settings Sync.
    Sync,
    /// Written by a restore.
    Restore,
    /// The file's text a restore or a sync wrote over, kept first.
    Kept,
    /// The file was deleted.
    Deleted,
}

impl Kind {
    const ALL: [Kind; 5] = [Kind::Save, Kind::Sync, Kind::Restore, Kind::Kept, Kind::Deleted];

    /// What follows the time in the entry's file name.
    fn suffix(self) -> &'static str {
        match self {
            Kind::Save => "json",
            Kind::Sync => "sync.json",
            Kind::Restore => "restore.json",
            Kind::Kept => "kept.json",
            Kind::Deleted => "deleted",
        }
    }
}

/// One file of a theme's history: when (epoch ms) and what.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub at: u64,
    pub kind: Kind,
}

impl Entry {
    /// `<at>.json`, `<at>.sync.json`, `<at>.restore.json`, `<at>.kept.json` or `<at>.deleted`.
    pub fn file_name(self) -> String {
        format!("{}.{}", self.at, self.kind.suffix())
    }

    /// The entry a file name names; `None` for any other file, which is never touched.
    pub fn parse(name: &str) -> Option<Entry> {
        let (at, suffix) = name.split_once('.')?;
        let digits = !at.is_empty() && at.bytes().all(|b| b.is_ascii_digit());
        if !digits || (at.len() > 1 && at.starts_with('0')) {
            return None;
        }
        let kind = Kind::ALL.into_iter().find(|k| k.suffix() == suffix)?;
        Some(Entry { at: at.parse().ok()?, kind })
    }

    /// Whether the entry holds a text: every kind but a delete.
    pub fn is_version(self) -> bool {
        self.kind != Kind::Deleted
    }
}

/// What recording a text does to a history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// It is the newest version already.
    Skip,
    Append(Entry),
    /// A burst of local saves: the newest version gives way to the new one.
    Replace {
        old: Entry,
        new: Entry,
    },
}

/// The step that records `text` as a `kind` entry at `now`. `entries` is the history, oldest
/// first; `newest_text` the text of its newest version. A new entry is always the newest: its
/// time is never before the newest entry's, whatever the clock says.
pub fn step(
    entries: &[Entry],
    newest_text: Option<&str>,
    text: &str,
    kind: Kind,
    now: u64,
) -> Step {
    debug_assert!(kind != Kind::Deleted, "a delete is delete_step's");
    let Some(&newest) = entries.last() else {
        return Step::Append(Entry { at: now, kind });
    };
    if newest.is_version() && newest_text == Some(text) {
        return Step::Skip;
    }
    let new = Entry { at: now.max(newest.at.saturating_add(1)), kind };
    // A clock behind the newest entry is no burst: that could replace a version of hours ago.
    let burst = kind == Kind::Save
        && newest.kind == Kind::Save
        && now >= newest.at
        && now - newest.at < BURST_MS;
    if burst { Step::Replace { old: newest, new } } else { Step::Append(new) }
}

/// The delete marker for a file gone at `now`; `None` without a history or when it is marked.
pub fn delete_step(entries: &[Entry], now: u64) -> Option<Entry> {
    let newest = entries.last()?;
    let at = now.max(newest.at.saturating_add(1));
    newest.is_version().then_some(Entry { at, kind: Kind::Deleted })
}

/// The entries of a history (oldest first) that go at `now`: one whose next entry is
/// [`KEEP_MS`] old, a newest delete marker that old itself, then the oldest versions past
/// [`MAX_VERSIONS`]. The newest entry never goes for the cap, and a newest version never at all.
pub fn expired(entries: &[Entry], now: u64) -> Vec<Entry> {
    let old = |at: u64| now.saturating_sub(at) >= KEEP_MS;
    let last = entries.len().saturating_sub(1);
    let mut gone: Vec<bool> = (0..entries.len())
        .map(|i| match entries.get(i + 1) {
            Some(next) => old(next.at),
            None => !entries[i].is_version() && old(entries[i].at),
        })
        .collect();
    let mut left = entries.iter().zip(&gone).filter(|(e, g)| e.is_version() && !**g).count();
    for (i, e) in entries.iter().enumerate().take(last) {
        if left <= MAX_VERSIONS {
            break;
        }
        if e.is_version() && !gone[i] {
            gone[i] = true;
            left -= 1;
        }
    }
    entries.iter().zip(gone).filter(|(_, g)| *g).map(|(e, _)| *e).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 60 * 60 * 1000;
    const NONE: [Entry; 0] = [];

    fn e(at: u64, kind: Kind) -> Entry {
        Entry { at, kind }
    }

    #[test]
    fn plain_names() {
        let longest = "a".repeat(MAX_NAME);
        for ok in ["forest", "My Theme", "a.b-c_d", longest.as_str(), "Console", "COM0"] {
            assert!(is_plain_name(ok), "{ok:?}");
        }
        assert!(is_plain_name("com10"));
        for bad in ["", ".", "..", ".hidden", "a.", "a ", "a/b", "a\\b", "a:b", "a+b"] {
            assert!(!is_plain_name(bad), "{bad:?}");
        }
        for bad in ["CON", "con", "Com1", "nul.x", "LPT9", "aux .x"] {
            assert!(!is_plain_name(bad), "{bad:?}");
        }
        assert!(!is_plain_name("f\u{f6}rest"));
        assert!(!is_plain_name(&"a".repeat(MAX_NAME + 1)));
    }

    #[test]
    fn names_round_trip() {
        for kind in Kind::ALL {
            let entry = e(1_764_000_000_000, kind);
            assert_eq!(Entry::parse(&entry.file_name()), Some(entry));
        }
        assert_eq!(Entry::parse("17.sync.json"), Some(e(17, Kind::Sync)));
        assert_eq!(Entry::parse("0.json"), Some(e(0, Kind::Save)));
    }

    #[test]
    fn parse_ignores_every_other_name() {
        for name in ["x.json", "01.json", "-1.json", "+1.json", "1.json.tmp", "1.txt"] {
            assert_eq!(Entry::parse(name), None, "{name:?}");
        }
        for name in ["AGENTS.md", "1.sync", "1", ".json", "99999999999999999999999.json"] {
            assert_eq!(Entry::parse(name), None, "{name:?}");
        }
    }

    #[test]
    fn a_first_text_is_the_first_version() {
        assert_eq!(step(&[], None, "a", Kind::Save, 7), Step::Append(e(7, Kind::Save)));
    }

    #[test]
    fn a_good_change_appends_a_version() {
        let got = step(&[e(0, Kind::Save)], Some("a"), "b", Kind::Save, BURST_MS);
        assert_eq!(got, Step::Append(e(BURST_MS, Kind::Save)));
    }

    #[test]
    fn the_same_text_is_skipped() {
        assert_eq!(step(&[e(0, Kind::Save)], Some("a"), "a", Kind::Save, 999_999), Step::Skip);
        assert_eq!(step(&[e(0, Kind::Save)], Some("a"), "a", Kind::Restore, 999_999), Step::Skip);
    }

    #[test]
    fn local_saves_within_a_minute_collapse_into_one() {
        let history = [e(0, Kind::Save), e(100_000, Kind::Save)];
        let got = step(&history, Some("b"), "c", Kind::Save, 130_000);
        let old = e(100_000, Kind::Save);
        assert_eq!(got, Step::Replace { old, new: e(130_000, Kind::Save) });
    }

    #[test]
    fn a_restore_or_sync_never_replaces_and_is_never_replaced() {
        for kind in [Kind::Sync, Kind::Restore, Kind::Kept] {
            let got = step(&[e(100_000, Kind::Save)], Some("a"), "b", kind, 110_000);
            assert_eq!(got, Step::Append(e(110_000, kind)), "{kind:?}");
            let after = step(&[e(100_000, kind)], Some("a"), "b", Kind::Save, 110_000);
            assert_eq!(after, Step::Append(e(110_000, Kind::Save)), "a save after {kind:?}");
        }
    }

    #[test]
    fn an_entry_in_the_same_millisecond_takes_the_next_one() {
        let got = step(&[e(5, Kind::Kept)], Some("broken"), "a", Kind::Restore, 5);
        assert_eq!(got, Step::Append(e(6, Kind::Restore)));
    }

    #[test]
    fn a_clock_behind_the_newest_entry_neither_panics_nor_reorders() {
        let got = step(&[e(1_000_000, Kind::Save)], Some("a"), "b", Kind::Save, 10);
        assert_eq!(got, Step::Append(e(1_000_001, Kind::Save)));
        let marked = delete_step(&[e(1_000_000, Kind::Save)], 10);
        assert_eq!(marked, Some(e(1_000_001, Kind::Deleted)));
        let history = [e(1_000_000, Kind::Save), e(2_000_000, Kind::Save)];
        assert_eq!(expired(&history, 10), NONE);
    }

    #[test]
    fn a_file_back_after_its_delete_gets_a_version_with_the_same_text() {
        let history = [e(0, Kind::Save), e(5, Kind::Deleted)];
        let got = step(&history, Some("a"), "a", Kind::Save, 10);
        assert_eq!(got, Step::Append(e(10, Kind::Save)));
    }

    #[test]
    fn a_delete_is_marked_once() {
        assert_eq!(delete_step(&[e(0, Kind::Save)], 9), Some(e(9, Kind::Deleted)));
        assert_eq!(delete_step(&[e(0, Kind::Save), e(9, Kind::Deleted)], 20), None);
        assert_eq!(delete_step(&[], 20), None);
    }

    #[test]
    fn a_version_goes_30_days_after_it_was_replaced_not_after_it_was_made() {
        let history = [e(0, Kind::Save), e(100 * DAY, Kind::Save)];
        assert_eq!(expired(&history, 100 * DAY + KEEP_MS - 1), NONE);
        assert_eq!(expired(&history, 100 * DAY + KEEP_MS), [e(0, Kind::Save)]);
    }

    #[test]
    fn the_newest_version_never_expires() {
        assert_eq!(expired(&[e(0, Kind::Save)], 10 * KEEP_MS), NONE);
        assert_eq!(expired(&[e(0, Kind::Sync)], 10 * KEEP_MS), NONE);
    }

    #[test]
    fn a_deleted_files_history_goes_30_days_after_the_delete() {
        let history = [e(0, Kind::Save), e(50, Kind::Deleted)];
        assert_eq!(expired(&history, 50 + KEEP_MS - 1), NONE);
        assert_eq!(expired(&history, 50 + KEEP_MS), history);
    }

    #[test]
    fn prune_drops_the_oldest_past_50_and_never_the_newest() {
        let history: Vec<Entry> = (0..52).map(|at| e(at, Kind::Save)).collect();
        assert_eq!(expired(&history, 60), [e(0, Kind::Save), e(1, Kind::Save)]);
        let fifty: Vec<Entry> = (0..50).map(|at| e(at, Kind::Save)).collect();
        assert_eq!(expired(&fifty, 60), NONE);
    }

    #[test]
    fn delete_markers_do_not_count_against_the_cap() {
        let mut history: Vec<Entry> = (0..50).map(|at| e(at, Kind::Save)).collect();
        history.push(e(50, Kind::Deleted));
        assert_eq!(expired(&history, 60), NONE);
    }
}
