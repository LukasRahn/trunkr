//! The history of theme files on this device (#943): every good version of `themes/<id>.json`
//! in `<data>/history/themes/<id>/`, one file per entry (`manifold_core::theme_history` decides
//! which and how long), and the way back to one. Device-local, never synced.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Datelike, TimeZone};
use manifold_config::atomic::write_atomic;
use manifold_core::theme_history::{self, Entry, Kind, Step, is_plain_name};

/// The most of an entry read back: a theme file is 256 KB at most, a mod 1 MB as JSON text (#1024).
const CAP: u64 = 4 << 20;

/// `<data>/history/themes`, beside the themes folder `<data>/themes`; the same for the layouts and
/// mods folders (#1024): `<data>/history/<folder's name>`.
pub fn root(themes_dir: &Path) -> Option<PathBuf> {
    Some(themes_dir.parent()?.join("history").join(themes_dir.file_name()?))
}

/// A theme's history, oldest first: only the files whose names are entries.
pub fn entries(root: &Path, id: &str) -> Vec<Entry> {
    if !is_plain_name(id) {
        return Vec::new();
    }
    let Ok(dir) = fs::read_dir(root.join(id)) else { return Vec::new() };
    let mut entries: Vec<Entry> = dir
        .flatten()
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|f| Entry::parse(f.file_name().to_str()?))
        .collect();
    entries.sort_by_key(|e| e.at);
    entries
}

/// The text a version holds.
pub fn text(root: &Path, id: &str, e: Entry) -> io::Result<String> {
    if !is_plain_name(id) || !e.is_version() {
        return Err(io::ErrorKind::NotFound.into());
    }
    read_capped(&root.join(id).join(e.file_name()))
}

/// The newest entry's text, when that entry is a version.
fn newest_of(root: &Path, id: &str, entries: &[Entry]) -> Option<String> {
    let newest = *entries.last()?;
    if newest.is_version() { text(root, id, newest).ok() } else { None }
}

/// A file's text, read no further than [`CAP`]; bytes that are not UTF-8 as `\u{fffd}`.
fn read_capped(path: &Path) -> io::Result<String> {
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(CAP).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Records `text` as a `kind` entry of `id` at `now` (or skips it, or lets it replace a burst's
/// newest save), then drops what expired.
pub fn record(root: &Path, id: &str, text: &str, kind: Kind, now: u64) -> io::Result<()> {
    if !is_plain_name(id) {
        return Ok(());
    }
    let dir = root.join(id);
    let entries = entries(root, id);
    let newest = newest_of(root, id, &entries);
    match theme_history::step(&entries, newest.as_deref(), text, kind, now) {
        Step::Skip => return Ok(()),
        Step::Append(new) => write_entry(&dir, new, text)?,
        // The new one first: a failed write leaves the old one.
        Step::Replace { old, new } => {
            write_entry(&dir, new, text)?;
            remove(&dir, old);
        }
    }
    prune(root, id, now);
    Ok(())
}

/// Marks `id` deleted at `now`, unless it is already, then drops what expired.
pub fn mark_deleted(root: &Path, id: &str, now: u64) -> io::Result<()> {
    if !is_plain_name(id) {
        return Ok(());
    }
    if let Some(marker) = theme_history::delete_step(&entries(root, id), now) {
        write_entry(&root.join(id), marker, "")?;
    }
    prune(root, id, now);
    Ok(())
}

/// Before a restore or a sync writes over `themes/<id>.json`: its text goes into the history
/// unless it is the newest version already (a broken save, one the watcher has not read yet).
/// A file that cannot be read stops the overwrite.
pub fn keep_before_overwrite(root: &Path, themes_dir: &Path, id: &str, now: u64) -> io::Result<()> {
    if !is_plain_name(id) {
        return Ok(());
    }
    match read_capped(&themes_dir.join(format!("{id}.json"))) {
        Ok(on_disk) => record(root, id, &on_disk, Kind::Kept, now),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Writes version `e` of `id` back into the themes folder, keeping what it replaces first.
pub fn restore(root: &Path, themes_dir: &Path, id: &str, e: Entry, now: u64) -> io::Result<()> {
    if !is_plain_name(id) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a plain name"));
    }
    let text = text(root, id, e)?;
    keep_before_overwrite(root, themes_dir, id, now)?;
    fs::create_dir_all(themes_dir)?;
    write_atomic(&themes_dir.join(format!("{id}.json")), text.as_bytes())?;
    record(root, id, &text, Kind::Restore, now)
}

/// At the start: marks the ids whose file went while the app was closed (`present` holds those
/// in the themes folder), drops what expired, and removes folders left empty. Logs its errors.
pub fn sweep(root: &Path, present: &BTreeSet<String>, now: u64) {
    let Ok(dir) = fs::read_dir(root) else { return };
    for folder in dir.flatten() {
        let Some(id) = folder.file_name().to_str().map(str::to_owned) else { continue };
        if !is_plain_name(&id) || !folder.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let marked = if listed(present, &id) { Ok(()) } else { mark_deleted(root, &id, now) };
        if let Err(e) = marked {
            log::warn!("theme history {id}: {e}");
        }
        prune(root, &id, now);
    }
}

/// Whether `ids` holds `id` in any case: on Windows and macOS `Forest.json` and `forest.json` are
/// one file, and either name opens the history folder made under the other.
// shortcut: on Linux the two are two files sharing one history folder, so deleting one leaves no
// delete marker while the other is there; give each its own folder if Linux users keep such twins.
pub fn listed<'a>(ids: impl IntoIterator<Item = &'a String>, id: &str) -> bool {
    ids.into_iter().any(|other| other.eq_ignore_ascii_case(id))
}

/// A deleted theme the history can bring back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gone {
    pub id: String,
    /// Its newest version.
    pub version: Entry,
    pub deleted_at: u64,
}

/// The themes not in `present` whose newest entry is a delete, newest delete first.
pub fn deleted(root: &Path, present: &BTreeSet<String>) -> Vec<Gone> {
    let Ok(dir) = fs::read_dir(root) else { return Vec::new() };
    let mut gone: Vec<Gone> = dir
        .flatten()
        .filter_map(|folder| {
            let id = folder.file_name().to_str()?.to_owned();
            if listed(present, &id) {
                return None;
            }
            let entries = entries(root, &id);
            let marker = entries.last().filter(|e| !e.is_version())?;
            let version = *entries.iter().rev().find(|e| e.is_version())?;
            Some(Gone { deleted_at: marker.at, id, version })
        })
        .collect();
    gone.sort_by_key(|g| std::cmp::Reverse(g.deleted_at));
    gone
}

/// When an entry was made, as the History menu says it: "Today 14:32", "Yesterday 09:10",
/// "3 Dec", or "3 Dec 2025" in another year than `now`'s.
pub fn label<Tz: TimeZone>(at_ms: u64, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    label_in(at_ms, now, false)
}

/// [`label`] for each of `ats`, a History menu's entries: where two would read the same, each
/// of those says its time to the second (#1181), so they can be told apart.
pub fn labels<Tz: TimeZone>(ats: &[u64], now: &DateTime<Tz>) -> Vec<String>
where
    Tz::Offset: std::fmt::Display,
{
    let plain: Vec<String> = ats.iter().map(|&at| label(at, now)).collect();
    let twice = |l: &String| plain.iter().filter(|o| *o == l).count() > 1;
    plain
        .iter()
        .zip(ats)
        .map(|(l, &at)| if twice(l) { label_in(at, now, true) } else { l.clone() })
        .collect()
}

/// [`label`], with `fine` the time to the second, a date's too.
fn label_in<Tz: TimeZone>(at_ms: u64, now: &DateTime<Tz>, fine: bool) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let zone = now.timezone();
    let at = match i64::try_from(at_ms).map(|ms| zone.timestamp_millis_opt(ms).single()) {
        Ok(Some(at)) => at,
        _ => return String::new(),
    };
    let (day, today) = (at.date_naive(), now.date_naive());
    let time = at.format(if fine { "%H:%M:%S" } else { "%H:%M" });
    if day == today {
        return format!("Today {time}");
    }
    if today.pred_opt() == Some(day) {
        return format!("Yesterday {time}");
    }
    let date = at.format(if day.year() == today.year() { "%-d %b" } else { "%-d %b %Y" });
    if fine { format!("{date} {time}") } else { date.to_string() }
}

fn write_entry(dir: &Path, e: Entry, text: &str) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    write_atomic(&dir.join(e.file_name()), text.as_bytes())
}

/// Removes the entries of `id` that expired by `now`, and its folder once that is empty.
fn prune(root: &Path, id: &str, now: u64) {
    let dir = root.join(id);
    for e in theme_history::expired(&entries(root, id), now) {
        remove(&dir, e);
    }
    // Only an empty folder goes: a stray file someone put there keeps it.
    let _ = fs::remove_dir(&dir);
}

fn remove(dir: &Path, e: Entry) {
    let path = dir.join(e.file_name());
    let failed = fs::remove_file(&path).err().filter(|e| e.kind() != io::ErrorKind::NotFound);
    if let Some(err) = failed {
        log::warn!("{}: {err}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use manifold_core::theme_history::{BURST_MS, KEEP_MS};

    struct Folders {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        themes: PathBuf,
    }

    fn folders() -> Folders {
        let tmp = tempfile::tempdir().unwrap();
        let themes = tmp.path().join("themes");
        fs::create_dir_all(&themes).unwrap();
        Folders { root: root(&themes).unwrap(), themes, _tmp: tmp }
    }

    fn e(at: u64, kind: Kind) -> Entry {
        Entry { at, kind }
    }

    fn kinds(f: &Folders, id: &str) -> Vec<Kind> {
        entries(&f.root, id).into_iter().map(|e| e.kind).collect()
    }

    fn file(f: &Folders, id: &str) -> String {
        fs::read_to_string(f.themes.join(format!("{id}.json"))).unwrap()
    }

    #[test]
    fn root_is_beside_the_themes_folder() {
        let f = folders();
        assert_eq!(f.root.parent().unwrap().parent(), f.themes.parent());
        assert!(f.root.ends_with(Path::new("history").join("themes")));
    }

    #[test]
    fn record_keeps_every_good_change_and_collapses_a_burst() {
        let f = folders();
        for (text, at) in [("a", 0), ("b", 100_000), ("c", 130_000)] {
            record(&f.root, "forest", text, Kind::Save, at).unwrap();
        }
        assert_eq!(entries(&f.root, "forest"), [e(0, Kind::Save), e(130_000, Kind::Save)]);
        assert_eq!(text(&f.root, "forest", e(130_000, Kind::Save)).unwrap(), "c");
        assert_eq!(text(&f.root, "forest", e(0, Kind::Save)).unwrap(), "a");
    }

    #[test]
    fn stray_files_in_a_history_folder_are_kept() {
        let f = folders();
        let dir = f.root.join("forest");
        fs::create_dir_all(&dir).unwrap();
        for stray in ["notes.txt", "1.json.tmp"] {
            fs::write(dir.join(stray), "x").unwrap();
        }
        for n in 0..52u64 {
            record(&f.root, "forest", &n.to_string(), Kind::Save, n * BURST_MS).unwrap();
        }
        assert_eq!(entries(&f.root, "forest").len(), 50);
        for stray in ["notes.txt", "1.json.tmp"] {
            assert!(dir.join(stray).exists(), "{stray}");
        }
    }

    #[test]
    fn a_deleted_theme_is_listed_and_comes_back() {
        let f = folders();
        record(&f.root, "forest", "a", Kind::Save, 0).unwrap();
        mark_deleted(&f.root, "forest", 10).unwrap();
        let gone = Gone { id: "forest".into(), version: e(0, Kind::Save), deleted_at: 10 };
        assert_eq!(deleted(&f.root, &BTreeSet::new()), [gone]);
        restore(&f.root, &f.themes, "forest", e(0, Kind::Save), 20).unwrap();
        assert_eq!(file(&f, "forest"), "a");
        assert_eq!(kinds(&f, "forest"), [Kind::Save, Kind::Deleted, Kind::Restore]);
        assert!(deleted(&f.root, &BTreeSet::new()).is_empty());
    }

    #[test]
    fn a_restore_over_a_broken_file_keeps_its_text_first() {
        let f = folders();
        record(&f.root, "forest", "a", Kind::Save, 0).unwrap();
        record(&f.root, "forest", "b", Kind::Save, 100_000).unwrap();
        fs::write(f.themes.join("forest.json"), "{").unwrap();
        restore(&f.root, &f.themes, "forest", e(0, Kind::Save), 200_000).unwrap();
        let want = [Kind::Save, Kind::Save, Kind::Kept, Kind::Restore];
        assert_eq!(kinds(&f, "forest"), want);
        assert_eq!(text(&f.root, "forest", e(200_000, Kind::Kept)).unwrap(), "{");
        assert_eq!(file(&f, "forest"), "a");
    }

    #[test]
    fn a_restore_seconds_after_a_save_keeps_that_save() {
        let f = folders();
        record(&f.root, "forest", "a", Kind::Save, 0).unwrap();
        record(&f.root, "forest", "b", Kind::Save, 100_000).unwrap();
        fs::write(f.themes.join("forest.json"), "b").unwrap();
        restore(&f.root, &f.themes, "forest", e(0, Kind::Save), 100_500).unwrap();
        let want = [e(0, Kind::Save), e(100_000, Kind::Save), e(100_500, Kind::Restore)];
        assert_eq!(entries(&f.root, "forest"), want);
    }

    #[test]
    fn sweep_marks_what_went_while_closed_and_drops_what_expired() {
        let f = folders();
        record(&f.root, "forest", "a", Kind::Save, 0).unwrap();
        record(&f.root, "aspen", "z", Kind::Save, 0).unwrap();
        let present = BTreeSet::from(["aspen".to_owned()]);
        sweep(&f.root, &present, 5);
        assert_eq!(entries(&f.root, "forest"), [e(0, Kind::Save), e(5, Kind::Deleted)]);
        assert_eq!(kinds(&f, "aspen"), [Kind::Save]);
        sweep(&f.root, &present, 5 + KEEP_MS);
        assert!(!f.root.join("forest").exists());
        assert_eq!(kinds(&f, "aspen"), [Kind::Save]);
    }

    /// Windows and macOS: `Forest.json` opens the history folder `forest`.
    #[test]
    fn a_theme_renamed_only_in_case_is_not_deleted() {
        let f = folders();
        record(&f.root, "forest", "a", Kind::Save, 0).unwrap();
        let present = BTreeSet::from(["Forest".to_owned()]);
        sweep(&f.root, &present, 5);
        assert_eq!(kinds(&f, "forest"), [Kind::Save]);
        assert!(deleted(&f.root, &present).is_empty());
    }

    #[test]
    fn an_id_that_is_not_plain_touches_nothing() {
        let f = folders();
        for id in ["..", "CON", "a/b"] {
            record(&f.root, id, "x", Kind::Save, 0).unwrap();
            mark_deleted(&f.root, id, 0).unwrap();
            assert!(restore(&f.root, &f.themes, id, e(0, Kind::Save), 0).is_err(), "{id}");
        }
        assert!(!f.root.exists());
    }

    #[test]
    fn labels_say_today_yesterday_or_the_date() {
        let zone = chrono::FixedOffset::east_opt(3600).unwrap();
        let at = |y, m, d, h, min| {
            zone.with_ymd_and_hms(y, m, d, h, min, 0).unwrap().timestamp_millis() as u64
        };
        let now = zone.with_ymd_and_hms(2026, 12, 7, 15, 0, 0).unwrap();
        assert_eq!(label(at(2026, 12, 7, 14, 32), &now), "Today 14:32");
        assert_eq!(label(at(2026, 12, 6, 9, 10), &now), "Yesterday 09:10");
        assert_eq!(label(at(2026, 12, 3, 8, 0), &now), "3 Dec");
        assert_eq!(label(at(2025, 12, 30, 8, 0), &now), "30 Dec 2025");
    }

    /// #1181: WHEN two versions in a History menu share a minute THEN they can be
    /// told apart.
    #[test]
    fn labels_that_would_read_the_same_say_the_second() {
        let zone = chrono::FixedOffset::east_opt(3600).unwrap();
        let at = |d, h, min, s| {
            zone.with_ymd_and_hms(2026, 12, d, h, min, s).unwrap().timestamp_millis() as u64
        };
        let now = zone.with_ymd_and_hms(2026, 12, 7, 15, 0, 0).unwrap();
        let ats =
            [at(7, 1, 48, 5), at(7, 1, 48, 40), at(7, 2, 0, 0), at(3, 8, 0, 1), at(3, 9, 0, 2)];
        assert_eq!(
            labels(&ats, &now),
            ["Today 01:48:05", "Today 01:48:40", "Today 02:00", "3 Dec 08:00:01", "3 Dec 09:00:02"]
        );
    }
}
