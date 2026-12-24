//! The themes folder as Settings Sync reads and writes it (#943): `manifold_sync::themes` decides
//! what a round offers and writes, this is the disk under it, and the history beside the folder
//! keeps whatever a sync writes over.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use manifold_config::atomic::write_atomic;
use manifold_core::clock::epoch_now_ms;
use manifold_core::theme_file;
use manifold_core::theme_history::{Kind, is_plain_name};
use manifold_sync::themes::{Offer, ThemeDisk};

use crate::theme_history;

/// `<data>/themes` and its history, `<data>/history/themes`.
pub struct AppThemes {
    dir: PathBuf,
    history: PathBuf,
}

impl AppThemes {
    /// The theme files of the data folder `data`. Not `theme_files::folder`: sync starts with the
    /// account, before the app knows its themes folder.
    pub fn of(data: &Path) -> Option<AppThemes> {
        let dir = data.join(crate::theme_files::FOLDER);
        let history = theme_history::root(&dir)?;
        Some(AppThemes { dir, history })
    }

    /// What `<id>.json` of `size` bytes offers: its own text when it reads good, else the
    /// history's newest version that does, or that a sync wrote: a text another build takes and
    /// this one refuses stays as the vault has it, as an older version would read as an edit
    /// here and undo the vault's newer one.
    fn text_of(&self, id: &str, size: u64) -> Option<String> {
        let path = self.dir.join(format!("{id}.json"));
        let (parsed, text) = crate::theme_files::read(&path, id, size);
        if parsed.theme.is_ok() {
            return text;
        }
        let mut versions = theme_history::entries(&self.history, id);
        versions.retain(|e| e.is_version());
        versions
            .into_iter()
            .rev()
            .filter_map(|e| Some((e.kind, theme_history::text(&self.history, id, e).ok()?)))
            .find(|(kind, text)| *kind == Kind::Sync || theme_file::parse(id, text).theme.is_ok())
            .map(|(_, text)| text)
    }
}

impl ThemeDisk for AppThemes {
    fn offer(&self) -> Option<Vec<Offer>> {
        let mut offers = Vec::new();
        for entry in fs::read_dir(&self.dir).ok()? {
            // A listing cut off midway would read as deletes: then this round has no say.
            let entry = entry.ok()?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            // As the watcher (`theme_files::stamps`): such a name is no theme file of the app's.
            if id.chars().any(char::is_control) {
                continue;
            }
            let text = match entry.metadata() {
                Ok(meta) if !meta.is_file() => continue,
                Ok(meta) => self.text_of(id, meta.len()),
                // There, but unreadable: kept as the vault has it, never read as deleted.
                Err(_) => None,
            };
            offers.push(Offer { id: id.to_owned(), text });
        }
        Some(offers)
    }

    fn write(&self, id: &str, text: Option<&str>) -> io::Result<()> {
        if !is_plain_name(id) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a plain name"));
        }
        let now = epoch_now_ms();
        theme_history::keep_before_overwrite(&self.history, &self.dir, id, now)?;
        let path = self.dir.join(format!("{id}.json"));
        match text {
            Some(text) => {
                fs::create_dir_all(&self.dir)?;
                write_atomic(&path, text.as_bytes())?;
            }
            None => {
                if let Err(e) = fs::remove_file(&path)
                    && e.kind() != io::ErrorKind::NotFound
                {
                    return Err(e);
                }
            }
        }
        // The file already is as the vault has it: a history that cannot follow is only logged.
        // shortcut: the watcher's look may record this text as a Save first, and its burst rule
        // then replaces a Save under 60 s old (restore has the same window); close both if a
        // version is ever missed.
        let noted = match text {
            Some(text) => theme_history::record(&self.history, id, text, Kind::Sync, now),
            None => theme_history::mark_deleted(&self.history, id, now),
        };
        if let Err(e) = noted {
            log::warn!("theme history {id}: {e}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const V1: &str = r##"{"chrome":{"accent":"#eeeeee"}}"##;
    const V2: &str = r##"{"name":"F","chrome":{"accent":"#dddddd"}}"##;

    /// The data folder `tmp` with its themes folder made.
    fn themes(tmp: &Path) -> AppThemes {
        let disk = AppThemes::of(tmp).unwrap();
        fs::create_dir_all(&disk.dir).unwrap();
        disk
    }

    fn put(disk: &AppThemes, id: &str, text: &str) {
        fs::write(disk.dir.join(format!("{id}.json")), text).unwrap();
    }

    fn offer(id: &str, text: Option<&str>) -> Offer {
        Offer { id: id.into(), text: text.map(str::to_owned) }
    }

    /// The history of `id`, oldest first: each entry's kind and text.
    fn history(disk: &AppThemes, id: &str) -> Vec<(Kind, String)> {
        let entries = theme_history::entries(&disk.history, id);
        let text = |e| theme_history::text(&disk.history, id, e).unwrap_or_default();
        entries.into_iter().map(|e| (e.kind, text(e))).collect()
    }

    #[test]
    fn a_broken_file_offers_its_last_good_version() {
        let tmp = tempfile::tempdir().unwrap();
        let disk = themes(tmp.path());
        theme_history::record(&disk.history, "forest", V1, Kind::Save, 1).unwrap();
        theme_history::record(&disk.history, "forest", "{ broken", Kind::Kept, 2).unwrap();
        put(&disk, "forest", "{ broken");
        put(&disk, "desert", "{ broken too");
        let mut offered = disk.offer().unwrap();
        offered.sort();
        assert_eq!(offered, [offer("desert", None), offer("forest", Some(V1))]);
    }

    /// A later build's text, written by a sync, that this build refuses: offered as written.
    #[test]
    fn a_synced_text_this_build_refuses_is_offered_as_written() {
        let tmp = tempfile::tempdir().unwrap();
        let disk = themes(tmp.path());
        put(&disk, "forest", V1);
        disk.write("forest", Some("{ later")).unwrap();
        assert_eq!(disk.offer().unwrap(), [offer("forest", Some("{ later"))]);
    }

    #[test]
    fn a_good_file_offers_its_own_text_before_the_history() {
        let tmp = tempfile::tempdir().unwrap();
        let disk = themes(tmp.path());
        theme_history::record(&disk.history, "forest", V1, Kind::Save, 1).unwrap();
        put(&disk, "forest", V2);
        fs::write(disk.dir.join("AGENTS.md"), "the guide").unwrap();
        assert_eq!(disk.offer().unwrap(), [offer("forest", Some(V2))]);
    }

    #[test]
    fn a_missing_themes_folder_offers_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(AppThemes::of(tmp.path()).unwrap().offer(), None);
    }

    #[test]
    fn a_synced_write_keeps_the_local_text_in_the_history_first() {
        let tmp = tempfile::tempdir().unwrap();
        let disk = themes(tmp.path());
        put(&disk, "forest", V1);
        disk.write("forest", Some(V2)).unwrap();
        assert_eq!(fs::read_to_string(disk.dir.join("forest.json")).unwrap(), V2);
        assert_eq!(
            history(&disk, "forest"),
            [(Kind::Kept, V1.to_owned()), (Kind::Sync, V2.to_owned())]
        );
        // A theme new on this device: no folder yet, nothing to keep.
        let fresh = AppThemes::of(&tmp.path().join("new")).unwrap();
        fresh.write("desert", Some(V1)).unwrap();
        assert_eq!(history(&fresh, "desert"), [(Kind::Sync, V1.to_owned())]);
    }

    #[test]
    fn a_synced_delete_leaves_a_marker_and_the_theme_can_come_back() {
        let tmp = tempfile::tempdir().unwrap();
        let disk = themes(tmp.path());
        put(&disk, "forest", V1);
        disk.write("forest", None).unwrap();
        assert!(!disk.dir.join("forest.json").exists());
        assert_eq!(history(&disk, "forest").last().map(|e| e.0), Some(Kind::Deleted));
        let gone = theme_history::deleted(&disk.history, &BTreeSet::new());
        let [forest] = gone.as_slice() else { panic!("one deleted theme: {}", gone.len()) };
        assert_eq!(forest.id, "forest");
        theme_history::restore(&disk.history, &disk.dir, "forest", forest.version, epoch_now_ms())
            .unwrap();
        assert_eq!(fs::read_to_string(disk.dir.join("forest.json")).unwrap(), V1);
        // A delete of a file that is gone already is no error.
        AppThemes::of(&tmp.path().join("new")).unwrap().write("desert", None).unwrap();
    }

    #[test]
    fn a_name_that_is_not_plain_is_never_written() {
        let tmp = tempfile::tempdir().unwrap();
        let disk = themes(tmp.path());
        for id in ["../escape", "a/b", "a\\b", ""] {
            let err = disk.write(id, Some(V1)).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{id:?}");
        }
        assert!(!tmp.path().join("escape.json").exists());
        assert_eq!(fs::read_dir(&disk.dir).unwrap().count(), 0, "nothing written");
    }
}
