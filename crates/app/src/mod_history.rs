//! The history of mods on this device (#1024), as themes and layouts have one: every good version
//! of a mod's folder, its files as one JSON text per entry, in `<data>/history/mods/<id>/`
//! (`theme_history` does the entries), and the way back to one. Manifold's own mods have none:
//! every start writes them again. Device-local, never synced.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use manifold_core::theme_history::{Entry, Kind};
use manifold_mods::folder;

use crate::shipped::{self, files_text, is_shipped, text_files};
use crate::theme_history as history;

/// Records what a look of the mods folder `dir` read good, and marks the mods it lost.
pub fn remember(dir: &Path, read: &[(String, String)], lost: &[String], now: u64) {
    let Some(root) = history::root(dir) else { return };
    for (id, text) in read.iter().filter(|(id, _)| !is_shipped(shipped::Kind::Mods, id)) {
        if let Err(e) = history::record(&root, id, text, Kind::Save, now) {
            log::warn!("mod history {id}: {e}");
        }
    }
    for id in lost.iter().filter(|id| !is_shipped(shipped::Kind::Mods, id)) {
        if let Err(e) = history::mark_deleted(&root, id, now) {
            log::warn!("mod history {id}: {e}");
        }
    }
}

/// At the start: marks the mods whose folder in `dir` went while the app was closed, and drops
/// what expired.
pub fn sweep(dir: &Path) {
    let Some(root) = history::root(dir) else { return };
    let present = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let present = present.filter(|e| e.path().join("mod.json").is_file());
    let present = present.filter_map(|e| e.file_name().to_str().map(str::to_owned)).collect();
    history::sweep(&root, &present, manifold_core::clock::epoch_now_ms());
}

/// The versions of mod `id`, newest first.
pub fn versions(dir: &Path, id: &str) -> Vec<Entry> {
    let Some(root) = history::root(dir) else { return Vec::new() };
    history::entries(&root, id).into_iter().rev().filter(|e| e.is_version()).collect()
}

/// Brings version `e` of mod `id` back into the mods folder `dir` whole, keeping what it replaces
/// in the history first.
pub fn restore(dir: &Path, id: &str, e: Entry, now: u64) -> io::Result<()> {
    if !folder::is_id(id) || is_shipped(shipped::Kind::Mods, id) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a mod of the user's"));
    }
    let root = history::root(dir).ok_or(io::ErrorKind::NotFound)?;
    let text = history::text(&root, id, e)?;
    let files: BTreeMap<String, String> =
        text_files(&text).ok_or_else(|| io::Error::other("not a mod's version"))?;
    put_back(dir, id, &files, now)
}

/// Mod `id`'s `files` back in the mods folder `dir` whole, as a restore brings a version back:
/// what it replaces is kept in the history first (#1162: the Customise drawer's No).
pub fn put_back(
    dir: &Path,
    id: &str,
    files: &BTreeMap<String, String>,
    now: u64,
) -> io::Result<()> {
    if !folder::is_id(id) || is_shipped(shipped::Kind::Mods, id) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a mod of the user's"));
    }
    let root = history::root(dir).ok_or(io::ErrorKind::NotFound)?;
    if let Ok(now_files) = folder::read_mod(&dir.join(id)) {
        history::record(&root, id, &files_text(&now_files), Kind::Kept, now)?;
    }
    shipped::replace_mod(dir, id, files)?;
    let text = files_text(&folder::ModFiles { files: files.clone() });
    history::record(&root, id, &text, Kind::Restore, now)
}

/// The files of mod `id`'s newest version in the history whose code is of `hash`
/// (`folder::hash`); `None` where the history keeps none.
pub fn find(dir: &Path, id: &str, hash: &str) -> Option<BTreeMap<String, String>> {
    let root = history::root(dir)?;
    versions(dir, id).into_iter().find_map(|e| {
        let files = folder::ModFiles { files: text_files(&history::text(&root, id, e).ok()?)? };
        (folder::hash(&files) == hash).then_some(files.files)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use manifold_core::theme_history::BURST_MS;
    use manifold_mods::folder::ModFiles;
    use std::fs;

    fn save(dir: &Path, id: &str, main: &str, now: u64) {
        let at = dir.join(id);
        fs::create_dir_all(&at).unwrap();
        fs::write(at.join("mod.json"), r#"{"name":"Notes"}"#).unwrap();
        fs::write(at.join("main.js"), main).unwrap();
        let files = folder::read_mod(&at).unwrap();
        remember(dir, &[(id.to_owned(), files_text(&files))], &[], now);
    }

    /// Acceptance: WHEN a layout or a mod is saved THEN its earlier version can be restored with
    /// one click (the mod's half; the click is Settings' row, the layout's `layouts.rs`).
    #[test]
    fn a_mods_earlier_version_comes_back_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("mods");
        save(&dir, "notes", "// one\n", 1_000);
        save(&dir, "notes", "// two\n", 1_000 + 2 * BURST_MS);
        fs::write(dir.join("notes").join("extra.js"), "x").unwrap();
        let versions = versions(&dir, "notes");
        assert_eq!(versions.len(), 2);
        restore(&dir, "notes", versions[1], 1_000 + 4 * BURST_MS).unwrap();
        let files: ModFiles = folder::read_mod(&dir.join("notes")).unwrap();
        assert_eq!(files.files["main.js"], "// one\n");
        assert!(!files.files.contains_key("extra.js"));
        // What it replaced is kept: the way forward again.
        let root = history::root(&dir).unwrap();
        let kinds: Vec<Kind> = history::entries(&root, "notes").iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [Kind::Save, Kind::Save, Kind::Kept, Kind::Restore]);
    }

    /// #1162: the Customise drawer's No finds the version from before by its code's hash only,
    /// past newer versions, and none for code the history does not keep.
    #[test]
    fn a_version_is_found_by_its_hash_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("mods");
        save(&dir, "notes", "// one\n", 1_000);
        let one = folder::hash(&folder::read_mod(&dir.join("notes")).unwrap());
        save(&dir, "notes", "// two\n", 1_000 + 2 * BURST_MS);
        assert_eq!(versions(&dir, "notes").len(), 2);
        let found = find(&dir, "notes", &one).expect("the older version");
        assert_eq!(found["main.js"], "// one\n");
        assert_eq!(find(&dir, "notes", "00"), None);
    }
}
