//! The layouts folder (#940): `<data folder>/layouts/`, with the guide for agents (`AGENTS.md`)
//! and what is wrong with its files (`PROBLEMS.txt`), looked at once a second as the themes folder
//! is (`theme_files`, whose helpers it shares). A file read good is offered in the header's menu,
//! Settings, the key and the picker; a newer version of it that is refused leaves its last good
//! one in place. Which file is in use is the device-local `settings.layoutFile`; the workspace
//! follows a change of it (`Workspace::follow_layout_files`). The app's own writes ([`edit`]: a
//! divider's drag, a toggle) change a file's text as it is on disk at that moment, and
//! come back through the same look as anyone's.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use gpui::{App, BorrowAppContext, Global};
use manifold_config::atomic::write_atomic;
use manifold_core::clock::epoch_now_ms;
use manifold_core::layout_look::Paint;
use manifold_core::theme_file::Problem;
use manifold_core::theme_history::{self as rules, BURST_MS};
use manifold_core::window_layout::{self, Layout, MAX_BYTES};
use serde_json::Value;

use crate::shipped::{Kind, is_shipped};

use crate::theme_files::{
    Problems, Stamp, WATCH_EVERY, changed_ids, ensure_guide, read_text, stamps, write_problems_of,
};

/// The folder in the data folder.
pub const FOLDER: &str = "layouts";
/// The device-local setting: the id of the layout file in use.
pub const SETTING: &str = "layoutFile";

/// The layout files as last read.
#[derive(Clone, Default)]
pub struct Look {
    /// Each file's last good version, by id.
    pub good: BTreeMap<String, Layout>,
    /// Every file in the folder, by id: refused or not, and its warnings.
    pub problems: Problems,
    stamps: BTreeMap<String, Stamp>,
    /// The texts this look read good, by id: what the history keeps (#1024).
    fresh: Vec<(String, String)>,
}

/// The layouts folder as the app knows it.
pub struct LayoutFiles {
    /// `None` without a data folder: then there is only the default layout.
    pub dir: Option<PathBuf>,
    pub look: Look,
    /// The ids the last look read again or found gone.
    pub changed: Vec<String>,
    /// How many looks were taken in: the watch drops its own when another overtook it, so an
    /// older reading of a file never shows over a newer one.
    taken: u64,
}

impl Global for LayoutFiles {}

/// `<data folder>/layouts`.
pub fn folder(cx: &App) -> Option<PathBuf> {
    cx.try_global::<LayoutFiles>().and_then(|f| f.dir.clone())
}

/// The id of the layout file in use on this device (`settings.layoutFile`).
pub fn in_use(cx: &App) -> Option<String> {
    crate::config::setting_value(cx, SETTING).and_then(Value::as_str).map(str::to_owned)
}

/// Makes `id` the layout file in use on this device, or with `None` ends it; saved at once.
pub fn set_in_use(cx: &mut App, id: Option<&str>) {
    if in_use(cx).as_deref() == id {
        return;
    }
    crate::config::update(cx, |config| {
        let mut next = config.clone();
        if let Some(settings) = next.get_mut("settings").and_then(Value::as_object_mut) {
            match id {
                Some(id) => settings.insert(SETTING.into(), id.into()),
                None => settings.shift_remove(SETTING),
            };
        }
        next
    });
}

/// Makes the folder and writes its guide when it differs from this version's.
pub fn ensure(dir: &Path) -> io::Result<()> {
    ensure_guide(dir, &window_layout::guide())
}

/// The folder at the start: made with its guide, read whole, `PROBLEMS.txt` written. Every file
/// counts as changed, so the workspace says at once what is wrong with the one in use.
pub fn open(dir: Option<PathBuf>) -> LayoutFiles {
    let look = dir.as_deref().map_or_else(Look::default, |dir| {
        if let Err(e) = ensure(dir) {
            log::error!("layouts folder {}: {e}", dir.display());
        }
        let look = look(dir, &Look::default()).unwrap_or_default();
        write_problems_of(dir, &look.problems);
        if let Some(root) = crate::theme_history::root(dir) {
            let now = epoch_now_ms();
            // What is there now was saved before this run: no save of this run replaces it.
            remember(&root, &Look::default(), &look, now.saturating_sub(BURST_MS));
            let present = look.stamps.keys().filter(|id| !is_shipped(Kind::Layouts, id));
            crate::theme_history::sweep(&root, &present.cloned().collect(), now);
        }
        Look { fresh: Vec::new(), ..look }
    });
    let changed = look.problems.keys().cloned().collect();
    LayoutFiles { dir, look, changed, taken: 0 }
}

/// The folder read again where it changed since `last`; `None` when nothing did. Writes nothing.
pub fn look(dir: &Path, last: &Look) -> Option<Look> {
    let stamps = stamps(dir);
    if stamps == last.stamps {
        return None;
    }
    let mut next = Look { stamps: stamps.clone(), ..Look::default() };
    for (id, stamp) in &stamps {
        let kept = last.good.get(id).cloned();
        if last.stamps.get(id) == Some(stamp) {
            next.good.extend(kept.map(|good| (id.clone(), good)));
            if let Some(problems) = last.problems.get(id) {
                next.problems.insert(id.clone(), problems.clone());
            }
            continue;
        }
        let (parsed, text) = match read_text(&dir.join(format!("{id}.json")), stamp.0, MAX_BYTES) {
            Ok(text) => (window_layout::parse(id, &text), Some(text)),
            Err(problem) => {
                (window_layout::Parsed { layout: Err(problem), warnings: Vec::new() }, None)
            }
        };
        let mut warnings = parsed.warnings;
        match parsed.layout {
            Ok(mut layout) => {
                read_pictures(dir, &mut layout, &mut warnings);
                next.good.insert(id.clone(), layout);
                next.fresh.extend(text.map(|text| (id.clone(), text)));
                next.problems.insert(id.clone(), (Ok(()), warnings));
            }
            Err(problem) => {
                next.good.extend(kept.map(|good| (id.clone(), good)));
                next.problems.insert(id.clone(), (Err(problem), warnings));
            }
        }
    }
    Some(next)
}

/// Each picture a layout's looks name (#1090), read from the themes folder beside `dir` as a
/// theme's `style` reads its own: a PNG or JPEG, no link, 4 MB at most. One refused shows no
/// picture, and `PROBLEMS.txt` says why. Read when the layout file is: a picture changed later
/// shows once the layout file is saved again.
fn read_pictures(dir: &Path, layout: &mut Layout, warnings: &mut Vec<Problem>) {
    let themes = dir.parent().unwrap_or(dir).join(crate::theme_files::FOLDER);
    for (at, paint) in layout.pictures_mut() {
        let Some(Paint::Image(bg)) = paint.as_mut() else { continue };
        match crate::theme_files::read_image(&themes.join(&bg.file), &bg.file) {
            Ok((bytes, size)) => {
                bg.bytes = Some(manifold_core::theme_style::Bytes(bytes.into()));
                bg.size = size;
            }
            Err(problem) => {
                warnings.push(Problem(format!("{at}.image: {problem}")));
                *paint = None;
            }
        }
    }
}

/// One look at `dir` as the watch takes it: read again where it changed since `last`, and
/// `PROBLEMS.txt` written; `None` when nothing changed.
pub(crate) fn step(dir: &Path, last: &Look) -> Option<Look> {
    step_at(dir, last, epoch_now_ms())
}

/// [`step`] at `now`, the time the history keeps.
fn step_at(dir: &Path, last: &Look, now: u64) -> Option<Look> {
    let next = look(dir, last)?;
    write_problems_of(dir, &next.problems);
    if let Some(root) = crate::theme_history::root(dir) {
        remember(&root, last, &next, now);
    }
    Some(Look { fresh: Vec::new(), ..next })
}

/// Records in the history at `root` (#1024) what `next` read good and what it lost, against
/// `last`; Manifold's own layouts have none, as every start writes them again.
fn remember(root: &Path, last: &Look, next: &Look, now: u64) {
    for (id, text) in next.fresh.iter().filter(|(id, _)| !is_shipped(Kind::Layouts, id)) {
        if let Err(e) = crate::theme_history::record(root, id, text, rules::Kind::Save, now) {
            log::warn!("layout history {id}: {e}");
        }
    }
    let gone = last.stamps.keys().filter(|id| !next.stamps.contains_key(*id));
    for id in gone.filter(|id| !is_shipped(Kind::Layouts, id)) {
        if let Err(e) = crate::theme_history::mark_deleted(root, id, now) {
            log::warn!("layout history {id}: {e}");
        }
    }
}

/// Takes a look's result in: the workspace hears of it as a change of the global.
pub(crate) fn take(next: Look, cx: &mut App) {
    cx.update_global::<LayoutFiles, _>(|files, _| {
        files.changed = changed_ids(&files.look.stamps, &next.stamps);
        files.look = next;
        files.taken += 1;
    });
}

/// The app's own change of the layout file `<id>.json` (#940): `change` gets the file's text as
/// it is on disk now, so what an agent or an editor saved meanwhile stays, and what it answers is
/// written in the file's place, whole or not at all. Then a look takes it in as any other change.
/// An `Err` (no such file, a text `change` refuses, a failed write) has written nothing.
pub(crate) fn edit(
    id: &str,
    change: impl FnOnce(&str) -> Result<String, Problem>,
    cx: &mut App,
) -> Result<(), Problem> {
    let dir = folder(cx).ok_or_else(|| Problem("no data folder".into()))?;
    edit_in(&dir, id, change)?;
    // Read back whatever its stamp says: a write of the same size within one tick of a coarse
    // clock would look unchanged, and the window would keep the file's old version.
    cx.update_global::<LayoutFiles, _>(|files, _| {
        files.look.stamps.remove(id);
    });
    look_now(cx);
    Ok(())
}

/// [`edit`]'s read and write, in the layouts folder `dir`.
fn edit_in(
    dir: &Path,
    id: &str,
    change: impl FnOnce(&str) -> Result<String, Problem>,
) -> Result<(), Problem> {
    if is_shipped(Kind::Layouts, id) {
        return Err(Problem("Manifold's own: duplicate it to change it".into()));
    }
    let path = dir.join(format!("{id}.json"));
    let failed = |what: &str, e: io::Error| Problem(format!("cannot be {what}: {e}"));
    let size = std::fs::metadata(&path).map_err(|e| failed("read", e))?.len();
    let text = read_text(&path, size, MAX_BYTES)?;
    let next = change(&text)?;
    if next != text {
        // A new file in its place, never through a link an agent put there.
        write_atomic(&path, next.as_bytes()).map_err(|e| failed("written", e))?;
    }
    Ok(())
}

/// A new layout file of the user's own (#940: Arrange on the default): `text` of its name,
/// under the first free of `my-layout`, `my-layout-2`, …, never in the place of a file that is
/// there. A look takes it in at once. Its id.
pub(crate) fn create(cx: &mut App, text: impl Fn(&str) -> String) -> Result<String, Problem> {
    let dir = folder(cx).ok_or_else(|| Problem("no data folder".into()))?;
    let id = create_in(&dir, text)?;
    look_now(cx);
    Ok(id)
}

/// [`create`]'s write, in the layouts folder `dir`.
fn create_in(dir: &Path, text: impl Fn(&str) -> String) -> Result<String, Problem> {
    use std::io::Write;
    let failed = |e: io::Error| Problem(format!("cannot be written: {e}"));
    ensure(dir).map_err(failed)?;
    // shortcut: 99 names and then it gives up; more copies than that are cleared out by hand.
    for n in 1..100 {
        let (id, name) = match n {
            1 => ("my-layout".to_owned(), "My layout".to_owned()),
            n => (format!("my-layout-{n}"), format!("My layout {n}")),
        };
        // Only a new file: a name that is taken, by a link too, is left as it is.
        let path = dir.join(format!("{id}.json"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(text(&name).as_bytes()) {
                    // Not half a layout left behind: the file is this call's own (`create_new`).
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err(failed(e));
                }
                return Ok(id);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(failed(e)),
        }
    }
    Err(Problem("no free name".into()))
}

/// A look now, as the watch takes one (#940): `preview_layout` right after a save answers for
/// the file as saved.
pub(crate) fn look_now(cx: &mut App) {
    let Some(dir) = folder(cx) else { return };
    let Some(last) = cx.try_global::<LayoutFiles>().map(|f| f.look.clone()) else { return };
    if let Some(next) = step(&dir, &last) {
        take(next, cx);
    }
}

/// Looks at the folder once a second, off the UI thread, for as long as the app runs.
pub fn watch(cx: &mut App) {
    let Some(dir) = folder(cx) else { return };
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(WATCH_EVERY).await;
            let Some((last, taken)) =
                cx.update(|cx| cx.try_global::<LayoutFiles>().map(|f| (f.look.clone(), f.taken)))
            else {
                break;
            };
            let at = dir.clone();
            let work = async move { step(&at, &last) };
            if let Some(next) = cx.background_executor().spawn(work).await {
                // A look taken in meanwhile (the app's own write) read the folder after this one.
                cx.update(|cx| {
                    if cx.try_global::<LayoutFiles>().is_some_and(|f| f.taken == taken) {
                        take(next, cx);
                    }
                });
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme_files::{GUIDE, PROBLEMS};
    use std::fs;

    fn write(dir: &Path, name: &str, text: &str) {
        fs::write(dir.join(name), text).unwrap();
    }

    const FOCUS: &str = r#"{"name":"Focus","body":{"row":["panes",{"tabs":["files"]}]}}"#;

    #[test]
    fn the_folder_gets_its_guide_and_problems() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        let files = open(Some(dir.clone()));
        assert_eq!(files.dir.as_deref(), Some(dir.as_path()));
        assert_eq!(fs::read_to_string(dir.join(GUIDE)).unwrap(), window_layout::guide());
        assert!(fs::read_to_string(dir.join(PROBLEMS)).unwrap().starts_with("Checked "));
        write(&dir, GUIDE, "edited");
        ensure(&dir).unwrap();
        assert_eq!(fs::read_to_string(dir.join(GUIDE)).unwrap(), window_layout::guide());
        let without = open(None);
        assert!(without.look.problems.is_empty() && without.dir.is_none());
    }

    /// #1090: WHEN a layout's look sets a picture of the themes folder THEN the node gets it to
    /// draw; WHEN the file is no PNG or JPEG there, a link or too big THEN no picture, and the
    /// problems say why.
    #[test]
    fn a_looks_picture_comes_from_the_themes_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, themes) = (tmp.path().join(FOLDER), tmp.path().join(crate::theme_files::FOLDER));
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&themes).unwrap();
        let mut png = Vec::new();
        image::RgbaImage::new(2, 1)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        fs::write(themes.join("sky.png"), &png).unwrap();
        fs::write(themes.join("fake.png"), b"GIF89a not a png").unwrap();
        let layout = |file: &str| {
            format!(
                r#"{{"name":"Sky","body":{{"row":["panes",{{"tabs":["files"],
                    "look":{{"background":{{"image":"{file}","fit":"contain"}}}}}}]}}}}"#
            )
        };
        write(&dir, "sky.json", &layout("sky.png"));
        write(&dir, "gone.json", &layout("gone.png"));
        write(&dir, "fake.json", &layout("fake.png"));
        let read = look(&dir, &Look::default()).unwrap();
        let background = |id: &str| {
            let window_layout::Kind::Row(children) = &read.good[id].body.kind else {
                panic!("no row")
            };
            children[1].look.background.clone()
        };
        let Some(Paint::Image(bg)) = background("sky") else { panic!("no picture") };
        assert_eq!(bg.bytes.map(|b| b.0.to_vec()), Some(png), "the file as read");
        assert_eq!((bg.size, bg.fit), (Some((2, 1)), manifold_core::theme_style::Fit::Contain));
        assert!(read.problems["sky"].1.is_empty(), "{:?}", read.problems["sky"]);
        for id in ["gone", "fake"] {
            assert_eq!(background(id), None, "{id} shows a picture");
            let warnings = &read.problems[id].1;
            assert!(
                warnings.iter().any(|w| w.0.starts_with("body.row[1].look.background.image: ")),
                "{id}: {warnings:?}"
            );
        }
    }

    /// #940: a refused save keeps the last good version, and the problems file names where.
    #[test]
    fn a_look_reads_only_what_changed_and_keeps_the_last_good() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write(dir, "focus.json", FOCUS);
        write(dir, "notes.txt", "not a layout");
        let first = look(dir, &Look::default()).unwrap();
        assert_eq!(first.problems.keys().collect::<Vec<_>>(), ["focus"]);
        assert_eq!(first.good["focus"].name, "Focus");
        assert!(look(dir, &first).is_none(), "nothing changed");
        // Another size than FOCUS: a look sees it whatever the clock's resolution.
        write(dir, "focus.json", r#"{"name":"Focus","body":{"row":["files"]}}"#);
        let broken = step(dir, &first).unwrap();
        assert_eq!(changed_ids(&first.stamps, &broken.stamps), ["focus"]);
        assert_eq!(broken.good["focus"], first.good["focus"], "the last good one stays");
        let problems = fs::read_to_string(dir.join(PROBLEMS)).unwrap();
        assert!(problems.contains("focus.json: body: no \"panes\" in the body"), "{problems}");
    }

    /// #1024: every good save of a layout file is a version in `<data>/history/layouts/<id>/`,
    /// a delete is marked; Manifold's own have none.
    #[test]
    fn each_good_save_is_kept_in_the_history() {
        use crate::theme_history as history;
        use manifold_core::theme_history::Kind;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        fs::create_dir_all(&dir).unwrap();
        write(&dir, "focus.json", FOCUS);
        write(&dir, "manifold-focus.json", FOCUS);
        let first = step_at(&dir, &Look::default(), 1_000).unwrap();
        let wider = FOCUS.replace("[\"files\"]", "[\"files\", \"memory\"]");
        write(&dir, "focus.json", &wider);
        let second = step_at(&dir, &first, 1_000 + 2 * BURST_MS).unwrap();
        // A broken save is no version.
        write(&dir, "focus.json", "{");
        let third = step_at(&dir, &second, 1_000 + 4 * BURST_MS).unwrap();
        fs::remove_file(dir.join("focus.json")).unwrap();
        step_at(&dir, &third, 1_000 + 6 * BURST_MS).unwrap();
        let root = history::root(&dir).unwrap();
        let entries = history::entries(&root, "focus");
        let kinds: Vec<Kind> = entries.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [Kind::Save, Kind::Save, Kind::Deleted]);
        assert_eq!(history::text(&root, "focus", entries[0]).unwrap(), FOCUS);
        assert_eq!(history::text(&root, "focus", entries[1]).unwrap(), wider);
        assert!(history::entries(&root, "manifold-focus").is_empty());
    }

    /// #940: Arrange's copy of the default gets the first free name, and no file's place.
    #[test]
    fn a_new_layout_file_takes_the_first_free_name() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        let text = |name: &str| format!(r#"{{"name":"{name}","body":{{"row":["panes"]}}}}"#);
        assert_eq!(create_in(&dir, text).unwrap(), "my-layout");
        write(&dir, "my-layout-2.json", "mine");
        assert_eq!(create_in(&dir, text).unwrap(), "my-layout-3");
        let look = look(&dir, &Look::default()).unwrap();
        assert_eq!(look.good["my-layout"].name, "My layout");
        assert_eq!(look.good["my-layout-3"].name, "My layout 3");
        assert_eq!(fs::read_to_string(dir.join("my-layout-2.json")).unwrap(), "mine");
    }

    /// #940: the app's own write changes the file as it is on disk now, and a text it cannot
    /// change is left as it is.
    #[test]
    fn an_edit_changes_the_text_on_disk_or_nothing() {
        use manifold_core::layout_edit::{Change, change};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write(dir, "focus.json", FOCUS);
        let first = look(dir, &Look::default()).unwrap();
        let hide = |text: &str| change("focus", text, "body.row[1]", Change::Hidden(true));
        // Saved by someone else since the look: the edit is made to that text.
        let saved = r#"{"name":"Mine","body":{"row":["panes",{"tabs":["files","memory"]}]}}"#;
        write(dir, "focus.json", saved);
        edit_in(dir, "focus", hide).unwrap();
        let after = step(dir, &first).unwrap();
        let layout = &after.good["focus"];
        assert_eq!(layout.name, "Mine", "the other save is gone");
        assert!(layout.nodes()[2].hidden, "the edit is not in the file");
        let names = |dir: &Path| -> Vec<String> {
            let files = fs::read_dir(dir).unwrap();
            files.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()
        };
        assert!(!names(dir).iter().any(|n| n.ends_with(".tmp")), "{:?}", names(dir));
        // A text that no longer reads, and a file that is gone: nothing is written.
        write(dir, "focus.json", "{");
        let refused = edit_in(dir, "focus", hide).unwrap_err();
        assert!(refused.0.starts_with("not JSON at line 1"), "{refused}");
        assert_eq!(fs::read_to_string(dir.join("focus.json")).unwrap(), "{");
        let gone = edit_in(dir, "nope", hide).unwrap_err();
        assert!(gone.0.starts_with("cannot be read"), "{gone}");
        assert!(!dir.join("nope.json").exists());
    }

    #[test]
    fn a_file_over_the_cap_is_refused_unread() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "big.json", &" ".repeat(300 * 1024));
        let look = look(tmp.path(), &Look::default()).unwrap();
        assert!(look.good.is_empty());
        let (result, _) = &look.problems["big"];
        assert!(result.as_ref().unwrap_err().0.contains("256 KB"), "{result:?}");
    }

    #[test]
    fn a_deleted_file_leaves_the_look() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "focus.json", FOCUS);
        let first = look(tmp.path(), &Look::default()).unwrap();
        fs::remove_file(tmp.path().join("focus.json")).unwrap();
        let gone = look(tmp.path(), &first).unwrap();
        assert!(gone.good.is_empty() && gone.problems.is_empty());
        assert_eq!(changed_ids(&first.stamps, &gone.stamps), ["focus"]);
    }
}
