//! Manifold's own layouts and mods (#1024): written whole into `layouts/` and `mods/` at every
//! start, read-only on disk, and never changed by the app's own writes. What a start wrote is kept
//! in `<data>/shipped.json` (device-local, never synced), so an update can tell its own earlier
//! version from an edit: an edited one is kept as `<id>-edited` first, and a line says so.
//! Duplicate makes a copy that is the user's (`manifold_core::shipped` has the rules).

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use manifold_config::atomic::write_atomic;
use manifold_config::store::ConfigFile;
use manifold_core::shipped::{self, Act, Item};
use manifold_core::window_layout::{DEFAULT_JSON, MAX_BYTES};
use manifold_mods::folder::{self as mod_folder, ModFiles};
use manifold_mods::trust::Origin;
use serde_json::{Map, Value};

/// The lines the start's [`install_all`] left, for the window to show once.
#[derive(Default)]
pub struct Notices(pub Vec<String>);

impl gpui::Global for Notices {}

/// Takes the start's lines: the first window shows them.
pub fn take_notices(cx: &mut gpui::App) -> Vec<String> {
    if cx.try_global::<Notices>().is_none_or(|n| n.0.is_empty()) {
        return Vec::new();
    }
    gpui::BorrowAppContext::update_global::<Notices, _>(cx, |n, _| std::mem::take(&mut n.0))
}

/// What the last start wrote, in the data folder.
pub const RECORD: &str = "shipped.json";

/// Which folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Layouts,
    Mods,
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Kind::Layouts => "layouts",
            Kind::Mods => "mods",
        }
    }

    fn folder(self) -> &'static str {
        match self {
            Kind::Layouts => crate::layout_files::FOLDER,
            Kind::Mods => crate::mods::FOLDER,
        }
    }

    /// What this version ships.
    pub fn items(self) -> &'static [Item] {
        match self {
            Kind::Layouts => shipped::LAYOUTS,
            Kind::Mods => shipped::MODS,
        }
    }

    /// Where item `id` lies in `dir`: a layout's file, a mod's folder.
    fn place(self, dir: &Path, id: &str) -> PathBuf {
        match self {
            Kind::Layouts => dir.join(format!("{id}.json")),
            Kind::Mods => dir.join(id),
        }
    }
}

/// The ids of shipped items whose feature is off in this build: not written, and a copy a start
/// wrote earlier stays as it is (never retired). `smoke`: the smoke-test list (#400) is on.
pub(crate) fn held_back(smoke: bool) -> &'static [&'static str] {
    if smoke { &[] } else { &["manifold-smoke"] }
}

/// What a start writes of `kind`: what this version ships, less what [`held_back`] names.
fn to_write(kind: Kind, smoke: bool) -> Vec<Item> {
    let held = held_back(smoke);
    let held = |item: &Item| kind == Kind::Mods && held.contains(&item.id);
    kind.items().iter().filter(|item| !held(item)).copied().collect()
}

/// Whether `id` is one of Manifold's own of `kind`.
pub fn is_shipped(kind: Kind, id: &str) -> bool {
    shipped::ships(kind.items(), id)
}

/// The start: [`mark_unknown`] and what Customise's record holds (`mods::marks_at_start`, #1158),
/// then, in a run that may write the data folder, [`install_all`]: an edited shipped mod is set
/// aside with its mark.
pub fn at_start(data: &Path, config: &mut ConfigFile, writes: bool) -> Vec<String> {
    mark_unknown(&data.join(Kind::Mods.folder()), config, writes);
    crate::mods::marks_at_start(data, config, writes);
    if writes { install_all(data, config) } else { Vec::new() }
}

/// The start: every shipped layout and mod written as shipped into the data folder `data`, an
/// edited one kept aside first, with what `config` holds it by (#1137). The lines to show, one
/// per file set aside.
pub fn install_all(data: &Path, config: &mut ConfigFile) -> Vec<String> {
    let mut record = read_record(data);
    let mut lines = Vec::new();
    // Without mods in this build, no mod's folder either.
    let kinds =
        if crate::mods::enabled() { &[Kind::Layouts, Kind::Mods][..] } else { &[Kind::Layouts] };
    for &kind in kinds {
        let written = record.entry(kind.key().to_owned()).or_default();
        let carry = &mut |from: &str, to: &str| match kind {
            Kind::Layouts => Ok(()),
            Kind::Mods => crate::mods::carry_over_at_start(config, from, to),
        };
        let dir = data.join(kind.folder());
        let smoke = manifold_core::flags::Flags::this_build().smoke_checks;
        let held = if kind == Kind::Mods { held_back(smoke) } else { &[][..] };
        lines.extend(install_with(kind, &dir, &to_write(kind, smoke), held, written, carry));
        if kind == Kind::Mods {
            end_marks(&dir, config);
        }
    }
    if let Err(e) = write_record(data, &record) {
        log::warn!("{RECORD}: {e}");
    }
    lines
}

/// For the tests: [`install_all`] where the settings hold nothing of a mod and save nothing.
#[cfg(test)]
pub(crate) fn test_install_all(data: &Path) -> Vec<String> {
    let p = manifold_config::repair::Platform::current();
    install_all(data, &mut ConfigFile::detached(p))
}

type Record = BTreeMap<String, BTreeMap<String, String>>;

fn read_record(data: &Path) -> Record {
    let text = fs::read_to_string(data.join(RECORD)).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

fn write_record(data: &Path, record: &Record) -> io::Result<()> {
    let text = serde_json::to_string_pretty(record).map_err(io::Error::other)?;
    write_atomic(&data.join(RECORD), text.as_bytes())
}

/// For the tests: [`install_with`] where the settings hold nothing of a mod.
#[cfg(test)]
pub(crate) fn install(
    kind: Kind,
    dir: &Path,
    items: &[Item],
    written: &mut BTreeMap<String, String>,
) -> Vec<String> {
    install_with(kind, dir, items, &[], written, &mut |_, _| Ok(()))
}

/// [`install_all`] for one folder: `written` holds what the last start wrote, by id, and is
/// brought up to date.
fn install_with(
    kind: Kind,
    dir: &Path,
    items: &[Item],
    held: &[&str],
    written: &mut BTreeMap<String, String>,
    carry: Carry<'_>,
) -> Vec<String> {
    let mut lines = Vec::new();
    if !items.is_empty()
        && let Err(e) = fs::create_dir_all(dir)
    {
        log::error!("{}: {e}", dir.display());
        return lines;
    }
    for item in items {
        let files = ModFiles { files: item.file_map() };
        let hash = mod_folder::hash(&files);
        let disk = on_disk(kind, dir, item.id);
        let act = shipped::act(disk.as_deref(), written.get(item.id).map(String::as_str), &hash);
        let done = match act {
            Act::Leave => set_readonly(kind, dir, item.id, true),
            Act::Write => write_item(kind, dir, item.id, &files),
            Act::SetAside => match set_aside(kind, dir, item.id, carry) {
                Ok(aside) => {
                    let name = item_name(kind, &files).unwrap_or_else(|| item.id.to_owned());
                    lines.push(format!("{name} was edited: kept as {aside}"));
                    write_item(kind, dir, item.id, &files)
                }
                Err(e) => Err(e),
            },
        };
        match done {
            Ok(()) => {
                written.insert(item.id.to_owned(), hash);
            }
            Err(e) => log::warn!("shipped {}: {e}", item.id),
        }
    }
    // Shipped no more: gone when unchanged, else the user's.
    let retired: Vec<String> = written
        .keys()
        .filter(|id| !shipped::ships(items, id) && !held.contains(&id.as_str()))
        .cloned()
        .collect();
    for id in retired {
        let was = written.remove(&id).unwrap_or_default();
        let place = kind.place(dir, &id);
        if shipped::retired_unchanged(on_disk(kind, dir, &id).as_deref(), &was) {
            let _ = set_readonly(kind, dir, &id, false);
            let gone =
                if place.is_dir() { fs::remove_dir_all(&place) } else { fs::remove_file(&place) };
            if let Err(e) = gone {
                log::warn!("{}: {e}", place.display());
            }
        } else if place.exists() {
            let _ = set_readonly(kind, dir, &id, false);
        }
    }
    lines
}

/// Whether `hash` is shipped mod `id` as this version ships it.
pub fn mod_as_shipped(id: &str, hash: &str) -> bool {
    let item = shipped::MODS.iter().find(|item| item.id == id);
    item.is_some_and(|item| mod_folder::hash(&ModFiles { files: item.file_map() }) == hash)
}

/// The settings that said where each mod came from and which are off are gone: every mod in the
/// folder but the shipped ones as shipped waits for the user's yes (#1145), since one with no
/// mark counts as the user's own. In a build without mods and a run that may not write
/// (`writes`) too, as either may save new settings: held in memory, the marks go along with the
/// next save, and before one the next start finds the settings gone again.
fn mark_unknown(dir: &Path, config: &mut ConfigFile, writes: bool) {
    if !config.lost_settings() {
        return;
    }
    let settings = config.config.get("settings");
    let marks = settings.and_then(|s| s.get(crate::mods::FROM_SETTING)).and_then(Value::as_object);
    let mut marks = marks.cloned().unwrap_or_default();
    let before = marks.len();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let id = entry.file_name().to_string_lossy().into_owned();
        let folder = entry.file_type().is_ok_and(|t| t.is_dir());
        let as_shipped = || on_disk(Kind::Mods, dir, &id).is_some_and(|h| mod_as_shipped(&id, &h));
        if folder && mod_folder::is_id(&id) && !marks.contains_key(&id) && !as_shipped() {
            marks.insert(id, Origin::Unknown.word().into());
        }
    }
    if marks.len() == before {
        return;
    }
    config.config["settings"][crate::mods::FROM_SETTING] = marks.into();
    if writes && let Err(e) = config.save(&config.config) {
        log::error!("which mods wait for a yes is not saved yet: {e}");
    }
}

/// The shipped mods that are on disk as shipped are Manifold's own again, whoever changed them
/// before: a mark of that (`settings.modsFrom`) is the edit's, which has it where it was set
/// aside (#1137). Checked on the disk, so an edit still in place keeps its mark. While this is
/// not saved, the original waits for a yes it does not need, until a start saves it.
fn end_marks(dir: &Path, config: &mut ConfigFile) {
    let marks = config.config.get("settings").and_then(|s| s.get(crate::mods::FROM_SETTING));
    let Some(marks) = marks.and_then(Value::as_object) else { return };
    let as_shipped = |id: &str| {
        is_shipped(Kind::Mods, id)
            && on_disk(Kind::Mods, dir, id).is_some_and(|hash| mod_as_shipped(id, &hash))
    };
    let mut left = marks.clone();
    left.retain(|id, _| !as_shipped(id));
    if left.len() == marks.len() {
        return;
    }
    let left = [(crate::mods::FROM_SETTING, left.into())];
    if let Err(e) = crate::config::save_settings(config, left) {
        log::error!("a shipped mod waits for a yes: {e}");
    }
}

/// The hash of item `id`'s files as they are on disk; `None` when it is not there. A mod folder
/// that does not read (a link in it, too large) hashes as no shipped version could.
fn on_disk(kind: Kind, dir: &Path, id: &str) -> Option<String> {
    let place = kind.place(dir, id);
    fs::symlink_metadata(&place).ok()?;
    let files = match kind {
        Kind::Layouts => match read_capped(&place) {
            Ok(text) => ModFiles { files: BTreeMap::from([(format!("{id}.json"), text)]) },
            Err(_) => return Some("unreadable".into()),
        },
        Kind::Mods => match mod_folder::read_mod(&place) {
            Ok(files) => files,
            Err(_) => return Some("unreadable".into()),
        },
    };
    Some(mod_folder::hash(&files))
}

fn read_capped(path: &Path) -> io::Result<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    String::from_utf8(bytes).map_err(io::Error::other)
}

/// The name a shipped item's files give, for its line.
fn item_name(kind: Kind, files: &ModFiles) -> Option<String> {
    let text = match kind {
        Kind::Layouts => files.files.values().next()?,
        Kind::Mods => files.files.get("mod.json")?,
    };
    shipped::name_of(text)
}

/// Writes item `id` as `files`, read-only, over Manifold's own earlier version.
fn write_item(kind: Kind, dir: &Path, id: &str, files: &ModFiles) -> io::Result<()> {
    let place = kind.place(dir, id);
    match kind {
        Kind::Layouts => {
            let text = files.files.values().next().map_or("", String::as_str);
            if place.exists() {
                set_writable(&place, true)?;
            }
            // A new file in its place, never through a link someone put there.
            write_atomic(&place, text.as_bytes())?;
        }
        Kind::Mods => {
            if fs::symlink_metadata(&place).is_ok() {
                set_readonly(kind, dir, id, false)?;
                fs::remove_dir_all(&place)?;
            }
            write_folder(&place, &files.files)?;
        }
    }
    set_readonly(kind, dir, id, true)
}

/// Writes `files` into a new folder `place`, through a part folder beside it, so a look never
/// reads half of it.
fn write_folder(place: &Path, files: &BTreeMap<String, String>) -> io::Result<()> {
    let name = place.file_name().and_then(|n| n.to_str()).unwrap_or("mod");
    let part = place.with_file_name(format!(".{name}.part"));
    if fs::symlink_metadata(&part).is_ok() {
        let _ = walk_files(&part, &mut |p| set_writable(p, true));
        fs::remove_dir_all(&part)?;
    }
    let written = write_files(&part, files).and_then(|()| fs::rename(&part, place));
    if written.is_err() {
        // Not a folder of no mod's name left for `PROBLEMS.txt`.
        let _ = fs::remove_dir_all(&part);
    }
    written
}

fn write_files(part: &Path, files: &BTreeMap<String, String>) -> io::Result<()> {
    fs::create_dir_all(part)?;
    for (rel, text) in files {
        // A path of the files' own: never out of the folder.
        if rel.split('/').any(|c| c.is_empty() || c == "." || c == "..") {
            return Err(io::Error::other(format!("{rel}: not a path inside the folder")));
        }
        let path = part.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
        file.write_all(text.as_bytes())?;
    }
    Ok(())
}

/// Moves edited item `id` aside to the first free `<id>-edited…`, writable again: its id. `carry`
/// goes first, and while it fails the edit stays where it is: a mod's folder with no mark counts
/// as the user's own and runs, also when the start ends between the two (#1137).
fn set_aside(kind: Kind, dir: &Path, id: &str, carry: Carry<'_>) -> io::Result<String> {
    let taken = |a: &str| fs::symlink_metadata(kind.place(dir, a)).is_ok();
    let aside = shipped::aside_id(id, taken).ok_or_else(|| io::Error::other("no free name"))?;
    carry(id, &aside).map_err(io::Error::other)?;
    let _ = set_readonly(kind, dir, id, false);
    fs::rename(kind.place(dir, id), kind.place(dir, &aside))?;
    // Its name says it is the edited one (#1180): the original comes back beside it.
    let file = match kind {
        Kind::Layouts => kind.place(dir, &aside),
        Kind::Mods => kind.place(dir, &aside).join("mod.json"),
    };
    // Never through a link of theirs: a file in its place, written whole.
    let plain = fs::symlink_metadata(&file).is_ok_and(|m| m.file_type().is_file());
    if plain
        && let Ok(text) = fs::read_to_string(&file)
        && let Some(named) = shipped::edited_text(&text, id, &aside)
        && let Err(e) = write_atomic(&file, named.as_bytes())
    {
        log::warn!("{}: {e}", file.display());
    }
    Ok(aside)
}

/// The Customise drawer's No on shipped mod `id` (#1162): its edit set aside as a start sets one
/// aside (`carry` first, then the first free `<id>-edited…`), and the original as this version
/// ships it written in its place, read-only. The id it was set aside as.
pub fn put_back_mod(dir: &Path, id: &str, carry: Carry<'_>) -> io::Result<String> {
    let item = Kind::Mods.items().iter().find(|item| item.id == id);
    let item = item.ok_or_else(|| io::Error::other("not a shipped mod"))?;
    let aside = set_aside(Kind::Mods, dir, id, carry)?;
    write_item(Kind::Mods, dir, id, &ModFiles { files: item.file_map() })?;
    Ok(aside)
}

/// Item `id`'s files read-only, or writable again.
fn set_readonly(kind: Kind, dir: &Path, id: &str, on: bool) -> io::Result<()> {
    let place = kind.place(dir, id);
    match kind {
        Kind::Layouts => set_writable(&place, !on),
        Kind::Mods => walk_files(&place, &mut |p| set_writable(p, !on)),
    }
}

/// Every file under `dir`, links not followed.
fn walk_files(dir: &Path, f: &mut impl FnMut(&Path) -> io::Result<()>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            walk_files(&entry.path(), f)?;
        } else if kind.is_file() {
            f(&entry.path())?;
        }
    }
    Ok(())
}

pub(crate) fn set_writable(path: &Path, writable: bool) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Ok(());
    }
    let mut perms = meta.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(if writable { 0o644 } else { 0o444 });
    }
    #[cfg(not(unix))]
    perms.set_readonly(!writable);
    fs::set_permissions(path, perms)
}

/// Whether the file is read-only on disk.
#[cfg(test)]
fn is_readonly(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.permissions().readonly())
}

/// A copy of layout `id` (`None`: the default) in `layouts`, the user's own: named "… copy",
/// its `from` naming `id`. Each shipped mod it names is copied into `mods` too, and the copy names
/// those copies; `carry` as for [`duplicate_mod`]. Its id. The app calls it through
/// `mods::duplicate_layout`.
pub fn duplicate_layout(
    layouts: &Path,
    mods: Option<&Path>,
    id: Option<&str>,
    carry: Carry<'_>,
) -> Result<String, String> {
    copy_layout(layouts, mods, id, shipped::MODS, carry)
}

/// Gives a mod's copy, or an edited one set aside, what this device holds its original by (where
/// it came from, whether it is off), saved: called with both ids before the new folder is there.
/// An error: no new folder.
pub type Carry<'a> = &'a mut dyn FnMut(&str, &str) -> Result<(), String>;

/// The first of `ids` (layout files in `layouts`) that is the user's own copy of `from`.
pub fn copy_of<'a>(
    layouts: &Path,
    ids: impl IntoIterator<Item = &'a String>,
    from: &str,
) -> Option<String> {
    ids.into_iter().filter(|id| !is_shipped(Kind::Layouts, id)).find_map(|id| {
        let text = read_capped(&layouts.join(format!("{id}.json"))).ok()?;
        (shipped::from_of(&text).as_deref() == Some(from)).then(|| id.clone())
    })
}

/// [`duplicate_layout`] with `mod_items` as the mods that ship.
fn copy_layout(
    layouts: &Path,
    mods: Option<&Path>,
    id: Option<&str>,
    mod_items: &[Item],
    carry: Carry<'_>,
) -> Result<String, String> {
    let text = match id {
        None => DEFAULT_JSON.to_owned(),
        Some(id) => read_capped(&layouts.join(format!("{id}.json"))).map_err(|e| e.to_string())?,
    };
    let original = id.unwrap_or("default");
    let name = shipped::name_of(&text).unwrap_or_else(|| original.to_owned());
    let mut copies = BTreeMap::new();
    if let Some(mods) = mods {
        for m in shipped::mod_refs(&text) {
            if shipped::ships(mod_items, &m) && mods.join(&m).is_dir() {
                let copy = duplicate_mod(mods, &m, carry)?;
                copies.insert(m, copy);
            }
        }
    }
    let copy = shipped::copy_text(&text, original, Some(&shipped::copy_name(&name)), &copies)?;
    fs::create_dir_all(layouts).map_err(|e| e.to_string())?;
    let taken = |c: &str| fs::symlink_metadata(layouts.join(format!("{c}.json"))).is_ok();
    let new = shipped::copy_id(original, taken).ok_or("no free name")?;
    let path = layouts.join(format!("{new}.json"));
    // Only a new file: one there, a link too, is left as it is.
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    if let Err(e) = file.write_all(copy.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(e.to_string());
    }
    Ok(new)
}

/// A copy of mod `id` in `mods`, the user's own: its `mod.json` named "… copy" with `from`
/// naming `id`, every other file as it is. Its id. `carry` goes first: a look that finds the
/// folder must know whose mod it is (#1020). The app calls it through `mods::duplicate`.
pub fn duplicate_mod(mods: &Path, id: &str, carry: Carry<'_>) -> Result<String, String> {
    if !mod_folder::is_id(id) {
        return Err(format!("\"{id}\" is no mod's id"));
    }
    // Named exactly so: where names match without case, `clock` would read the folder `Clock`,
    // which is no mod and which nothing marks (#1020).
    let named = fs::read_dir(mods).is_ok_and(|all| all.flatten().any(|e| e.file_name() == id));
    if !named {
        return Err(format!("no mod \"{id}\""));
    }
    let mut files = mod_folder::read_mod(&mods.join(id))?.files;
    let manifest = files.get("mod.json").ok_or("mod.json is missing")?;
    let name = shipped::name_of(manifest).unwrap_or_else(|| id.to_owned());
    let manifest =
        shipped::copy_text(manifest, id, Some(&shipped::copy_name(&name)), &BTreeMap::new())?;
    files.insert("mod.json".into(), manifest);
    let taken = |c: &str| fs::symlink_metadata(mods.join(c)).is_ok();
    let new = shipped::copy_id(id, taken).ok_or("no free name")?;
    carry(id, &new)?;
    write_folder(&mods.join(&new), &files).map_err(|e| e.to_string())?;
    Ok(new)
}

/// A mod's files as one history entry's text: a JSON object of path to text.
pub fn files_text(files: &ModFiles) -> String {
    let map: Map<String, Value> =
        files.files.iter().map(|(p, t)| (p.clone(), Value::String(t.clone()))).collect();
    serde_json::to_string(&map).unwrap_or_default()
}

/// [`files_text`] read back; `None` for any other text.
pub fn text_files(text: &str) -> Option<BTreeMap<String, String>> {
    let Value::Object(map) = serde_json::from_str(text).ok()? else { return None };
    map.into_iter().map(|(p, t)| Some((p, t.as_str()?.to_owned()))).collect()
}

/// Mod `id` in `mods` replaced by `files` whole: the new folder beside it first, then swapped in,
/// so a look never reads half of either.
pub fn replace_mod(mods: &Path, id: &str, files: &BTreeMap<String, String>) -> io::Result<()> {
    let place = mods.join(id);
    let staged = mods.join(format!(".{id}.new"));
    if fs::symlink_metadata(&staged).is_ok() {
        fs::remove_dir_all(&staged)?;
    }
    write_folder(&staged, files)?;
    let old = mods.join(format!(".{id}.old"));
    if fs::symlink_metadata(&old).is_ok() {
        fs::remove_dir_all(&old)?;
    }
    let moved = fs::symlink_metadata(&place).is_ok();
    if moved {
        fs::rename(&place, &old)?;
    }
    if let Err(e) = fs::rename(&staged, &place) {
        // The mod as it was, never gone.
        if moved {
            let _ = fs::rename(&old, &place);
        }
        let _ = fs::remove_dir_all(&staged);
        return Err(e);
    }
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const L1: &str = r#"{"name":"One","body":{"row":["panes","mod:manifold-clock"]}}"#;
    const L2: &str = r#"{"name":"One","body":{"row":["mod:manifold-clock","panes"]}}"#;
    const LAYOUT_V1: &[Item] = &[Item { id: "manifold-one", files: &[("manifold-one.json", L1)] }];
    const LAYOUT_V2: &[Item] = &[Item { id: "manifold-one", files: &[("manifold-one.json", L2)] }];
    const CLOCK: &[Item] = &[Item {
        id: "manifold-clock",
        files: &[
            ("mod.json", r#"{"name":"Clock","main":"main.js"}"#),
            ("main.js", "view(text('12:00'));\n"),
        ],
    }];

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    /// Nothing to carry over to a copy.
    fn none(_: &str, _: &str) -> Result<(), String> {
        Ok(())
    }

    /// Acceptance: WHEN Manifold starts THEN its shipped layouts and mods are as shipped.
    #[test]
    fn a_start_writes_the_shipped_files_as_shipped_and_read_only() {
        let tmp = tempfile::tempdir().unwrap();
        let (layouts, mods) = (tmp.path().join("layouts"), tmp.path().join("mods"));
        let (mut wl, mut wm) = (BTreeMap::new(), BTreeMap::new());
        assert!(install(Kind::Layouts, &layouts, LAYOUT_V1, &mut wl).is_empty());
        assert!(install(Kind::Mods, &mods, CLOCK, &mut wm).is_empty());
        let file = layouts.join("manifold-one.json");
        assert_eq!(read(&file), L1);
        assert!(is_readonly(&file));
        assert_eq!(read(&mods.join("manifold-clock/main.js")), "view(text('12:00'));\n");
        assert!(is_readonly(&mods.join("manifold-clock/mod.json")));
        // Gone meanwhile: the next start brings it back.
        set_writable(&file, true).unwrap();
        fs::remove_file(&file).unwrap();
        assert!(install(Kind::Layouts, &layouts, LAYOUT_V1, &mut wl).is_empty());
        assert_eq!(read(&file), L1);
        // An update writes its new version over Manifold's own old one, with no line.
        assert!(install(Kind::Layouts, &layouts, LAYOUT_V2, &mut wl).is_empty());
        assert_eq!(read(&file), L2);
        assert!(!layouts.join("manifold-one-edited.json").exists());
        // Shipped no more and unchanged: gone.
        assert!(install(Kind::Mods, &mods, &[], &mut wm).is_empty());
        assert!(!mods.join("manifold-clock").exists() && wm.is_empty());
    }

    /// #1140: WHEN the smoke-test list is off THEN `manifold-smoke` is not written, and a copy a
    /// start wrote earlier stays.
    #[test]
    fn the_smoke_mod_is_written_only_with_the_smoke_list_on() {
        let items = |smoke| to_write(Kind::Mods, smoke);
        assert!(items(true).iter().any(|i| i.id == "manifold-smoke"));
        assert!(!items(false).iter().any(|i| i.id == "manifold-smoke"));
        assert_eq!(items(false).len() + 1, items(true).len());
        assert_eq!(to_write(Kind::Layouts, false).len(), Kind::Layouts.items().len());
        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path().join("mods");
        let mut written = BTreeMap::new();
        let mut carry = |_: &str, _: &str| -> Result<(), String> { Ok(()) };
        let off = items(false);
        install_with(Kind::Mods, &mods, &off, held_back(false), &mut written, &mut carry);
        assert!(!mods.join("manifold-smoke").exists() && !written.contains_key("manifold-smoke"));
        assert!(mods.join("manifold-notifications").is_dir());
        // A copy from a start with the list on stays when it is off.
        install_with(Kind::Mods, &mods, &items(true), &[], &mut written, &mut carry);
        assert!(mods.join("manifold-smoke").is_dir());
        install_with(Kind::Mods, &mods, &off, held_back(false), &mut written, &mut carry);
        assert!(mods.join("manifold-smoke").is_dir() && written.contains_key("manifold-smoke"));
    }

    /// Acceptance: WHEN a shipped file was edited THEN the next start keeps the edit as
    /// `<name>-edited`, restores the shipped one and says so in one line. #1180: the edited one's
    /// name says so, so the two can be told apart.
    #[test]
    fn an_edited_shipped_file_is_kept_aside_and_said_once() {
        let tmp = tempfile::tempdir().unwrap();
        let (layouts, mods) = (tmp.path().join("layouts"), tmp.path().join("mods"));
        let (mut wl, mut wm) = (BTreeMap::new(), BTreeMap::new());
        install(Kind::Layouts, &layouts, LAYOUT_V1, &mut wl);
        install(Kind::Mods, &mods, CLOCK, &mut wm);
        let file = layouts.join("manifold-one.json");
        set_writable(&file, true).unwrap();
        fs::write(&file, "{\"name\":\"Mine\"}").unwrap();
        let main = mods.join("manifold-clock/main.js");
        set_writable(&main, true).unwrap();
        fs::write(&main, "// mine\n").unwrap();
        let lines = install(Kind::Layouts, &layouts, LAYOUT_V2, &mut wl);
        assert_eq!(lines, ["One was edited: kept as manifold-one-edited"]);
        assert_eq!(read(&file), L2);
        let aside = layouts.join("manifold-one-edited.json");
        assert_eq!(shipped::name_of(&read(&aside)).as_deref(), Some("Mine (edited)"));
        assert!(!is_readonly(&aside));
        // Edited again: a second copy, named apart from the first.
        set_writable(&file, true).unwrap();
        fs::write(&file, "{\"name\":\"One\"}").unwrap();
        install(Kind::Layouts, &layouts, LAYOUT_V2, &mut wl);
        let second = read(&layouts.join("manifold-one-edited-2.json"));
        assert_eq!(shipped::name_of(&second).as_deref(), Some("One (edited 2)"));
        let lines = install(Kind::Mods, &mods, CLOCK, &mut wm);
        assert_eq!(lines, ["Clock was edited: kept as manifold-clock-edited"]);
        assert_eq!(read(&mods.join("manifold-clock-edited/main.js")), "// mine\n");
        let manifest = read(&mods.join("manifold-clock-edited/mod.json"));
        assert_eq!(shipped::name_of(&manifest).as_deref(), Some("Clock (edited)"));
        assert_eq!(read(&main), "view(text('12:00'));\n");
        // Said once: the next start finds it as shipped.
        assert!(install(Kind::Layouts, &layouts, LAYOUT_V2, &mut wl).is_empty());
        // A file no start wrote is someone's too.
        let fresh = tempfile::tempdir().unwrap();
        fs::write(fresh.path().join("manifold-one.json"), "{}").unwrap();
        let lines = install(Kind::Layouts, fresh.path(), LAYOUT_V1, &mut BTreeMap::new());
        assert_eq!(lines.len(), 1);
        assert_eq!(read(&fresh.path().join("manifold-one-edited.json")), "{}");
    }

    /// A start on the data folder `data`, then shipped mod `id`'s `main.js` edited: its path.
    fn edited_mod(data: &Path, id: &str) -> PathBuf {
        assert!(test_install_all(data).is_empty());
        let main = data.join("mods").join(id).join("main.js");
        set_writable(&main, true).unwrap();
        fs::write(&main, "// edited\n").unwrap();
        main
    }

    /// #1137: a start that cannot read the settings knows no mark, so it sets nothing aside: the
    /// copy would have none for good.
    #[test]
    fn an_edited_mod_stays_in_place_while_the_settings_cannot_be_read() {
        let tmp = tempfile::tempdir().unwrap();
        let id = "manifold-prompts";
        let main = edited_mod(tmp.path(), id);
        // A folder in the file's place: it is there, and does not read.
        fs::create_dir(tmp.path().join(manifold_config::paths::CONFIG_FILE)).unwrap();
        let mut config = crate::config::load_isolated(tmp.path());
        assert!(config.fallback.keeps_file(), "{:?}", config.fallback);
        assert!(install_all(tmp.path(), &mut config).is_empty());
        assert_eq!(read(&main), "// edited\n");
        assert!(!tmp.path().join("mods").join(format!("{id}-edited")).exists());
    }

    /// #1137: while the settings cannot be saved, an edited mod someone else's hand changed is not
    /// set aside: the copy would have no mark, and so count as the user's own. Its mark stays.
    #[test]
    fn an_edited_mod_stays_in_place_while_its_mark_cannot_be_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let id = "manifold-prompts";
        let main = edited_mod(tmp.path(), id);
        // A config with no file behind it saves nothing.
        let mut config = ConfigFile::detached(manifold_config::repair::Platform::current());
        let marks = serde_json::json!({ id: "customise" });
        config.config["settings"][crate::mods::FROM_SETTING] = marks.clone();
        assert!(install_all(tmp.path(), &mut config).is_empty());
        assert_eq!(read(&main), "// edited\n");
        assert!(!tmp.path().join("mods").join(format!("{id}-edited")).exists());
        assert_eq!(config.config["settings"][crate::mods::FROM_SETTING], marks);
    }

    /// #1145: a run that may not write the folder still moves a damaged settings file aside. What
    /// it saves later has the marks, or the next start would find new settings without them.
    #[test]
    fn a_run_beside_the_app_marks_the_mods_once_the_settings_are_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let mine = tmp.path().join("mods").join("mine");
        fs::create_dir_all(&mine).unwrap();
        fs::write(tmp.path().join(manifold_config::paths::CONFIG_FILE), "{ damaged").unwrap();
        let mut config = crate::config::load_isolated(tmp.path());
        assert!(at_start(tmp.path(), &mut config, false).is_empty());
        assert!(!tmp.path().join(manifold_config::paths::CONFIG_FILE).exists(), "it wrote");
        crate::config::save_settings(&mut config, [("other", true.into())]).unwrap();
        let next = crate::config::load_isolated(tmp.path());
        let marks = &next.config["settings"][crate::mods::FROM_SETTING];
        assert_eq!(*marks, serde_json::json!({ "mine": "unknown" }));
    }

    #[test]
    fn the_record_keeps_what_a_start_wrote() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(test_install_all(tmp.path()).is_empty());
        let record = read_record(tmp.path());
        for item in shipped::LAYOUTS {
            assert!(record["layouts"].contains_key(item.id));
            let path = tmp.path().join("layouts").join(format!("{}.json", item.id));
            assert!(is_readonly(&path));
        }
        assert!(test_install_all(tmp.path()).is_empty());
    }

    /// Acceptance: WHEN the user duplicates a shipped layout THEN a copy under a new name shows,
    /// and an update never changes it.
    #[test]
    fn a_duplicate_is_the_users_and_no_update_changes_it() {
        let tmp = tempfile::tempdir().unwrap();
        let layouts = tmp.path().join("layouts");
        let mut wl = BTreeMap::new();
        install(Kind::Layouts, &layouts, LAYOUT_V1, &mut wl);
        let copy = duplicate_layout(&layouts, None, Some("manifold-one"), &mut none).unwrap();
        assert_eq!(copy, "one-copy");
        let path = layouts.join("one-copy.json");
        let text = read(&path);
        let layout = manifold_core::window_layout::parse(&copy, &text);
        assert_eq!(layout.layout.unwrap().name, "One copy");
        assert!(layout.warnings.is_empty(), "{:?}", layout.warnings);
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap()["from"], "manifold-one");
        assert!(!is_readonly(&path));
        install(Kind::Layouts, &layouts, LAYOUT_V2, &mut wl);
        assert_eq!(read(&path), text);
        assert_eq!(
            duplicate_layout(&layouts, None, Some("manifold-one"), &mut none).unwrap(),
            "one-copy-2"
        );
        // The default too.
        assert_eq!(duplicate_layout(&layouts, None, None, &mut none).unwrap(), "default-copy");
    }

    /// Acceptance: WHEN a duplicated layout's mod is duplicated too THEN the copy's own paths
    /// point to the copy.
    #[test]
    fn a_layouts_shipped_mod_is_duplicated_with_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (layouts, mods) = (tmp.path().join("layouts"), tmp.path().join("mods"));
        install(Kind::Layouts, &layouts, LAYOUT_V1, &mut BTreeMap::new());
        install(Kind::Mods, &mods, CLOCK, &mut BTreeMap::new());
        // The test's shipped mod is no real one: copy it as the layout's copy would.
        let mod_copy = duplicate_mod(&mods, "manifold-clock", &mut none).unwrap();
        assert_eq!(mod_copy, "clock-copy");
        let manifest: Value =
            serde_json::from_str(&read(&mods.join("clock-copy/mod.json"))).unwrap();
        assert_eq!(
            (manifest["from"].as_str(), manifest["name"].as_str()),
            (Some("manifold-clock"), Some("Clock copy"))
        );
        assert_eq!(read(&mods.join("clock-copy/main.js")), "view(text('12:00'));\n");
        assert!(!is_readonly(&mods.join("clock-copy/main.js")));
        let map = BTreeMap::from([("manifold-clock".to_owned(), mod_copy)]);
        let text = shipped::copy_text(L1, "manifold-one", None, &map).unwrap();
        assert_eq!(shipped::mod_refs(&text), ["clock-copy"]);
        // A layout's copy copies the shipped mods it names, and names those copies.
        let copy =
            copy_layout(&layouts, Some(&mods), Some("manifold-one"), CLOCK, &mut none).unwrap();
        let text = read(&layouts.join(format!("{copy}.json")));
        assert_eq!(shipped::mod_refs(&text), ["clock-copy-2"]);
        let manifest = read(&mods.join("clock-copy-2/mod.json"));
        assert_eq!(shipped::from_of(&manifest).as_deref(), Some("manifold-clock"));
        // A mod that does not ship stays as it is named.
        let copy =
            copy_layout(&layouts, Some(&mods), Some("manifold-one"), &[], &mut none).unwrap();
        let text = read(&layouts.join(format!("{copy}.json")));
        assert_eq!(shipped::mod_refs(&text), ["manifold-clock"]);
        let own = copy_of(&layouts, &["one-copy".to_owned()], "manifold-one");
        assert_eq!(own.as_deref(), Some("one-copy"));
        assert_eq!(copy_of(&layouts, &["manifold-one".to_owned()], "manifold-one"), None);
    }

    /// #1020: what a copy is held by is carried over before its folder is there, for a layout's
    /// mods too; where that fails, there is no copy of the mod nor of the layout.
    #[test]
    fn a_copys_origin_comes_before_its_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let (layouts, mods) = (tmp.path().join("layouts"), tmp.path().join("mods"));
        install(Kind::Layouts, &layouts, LAYOUT_V1, &mut BTreeMap::new());
        install(Kind::Mods, &mods, CLOCK, &mut BTreeMap::new());
        let one = Some("manifold-one");
        let mut refuse = |_: &str, _: &str| Err("not saved".to_owned());
        assert!(duplicate_mod(&mods, "manifold-clock", &mut refuse).is_err());
        assert!(copy_layout(&layouts, Some(&mods), one, CLOCK, &mut refuse).is_err());
        assert_eq!(fs::read_dir(&mods).unwrap().count(), 1, "a mod was copied all the same");
        assert_eq!(fs::read_dir(&layouts).unwrap().count(), 1, "the layout was copied");
        let mut carried = Vec::new();
        let mut carry = |from: &str, to: &str| {
            assert!(!mods.join(to).exists(), "the folder of {to} was there first");
            carried.push(format!("{from} > {to}"));
            Ok(())
        };
        duplicate_mod(&mods, "manifold-clock", &mut carry).unwrap();
        copy_layout(&layouts, Some(&mods), one, CLOCK, &mut carry).unwrap();
        assert_eq!(carried, ["manifold-clock > clock-copy", "manifold-clock > clock-copy-2"]);
    }

    /// #1020: on a disk where names match without case, `clock` copies no folder `Clock`.
    #[test]
    fn only_a_folder_of_exactly_that_name_is_copied() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().join("Clock");
        fs::create_dir(&at).unwrap();
        fs::write(at.join("mod.json"), "{}").unwrap();
        fs::write(at.join("main.js"), "").unwrap();
        assert!(duplicate_mod(tmp.path(), "clock", &mut none).is_err());
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1, "a copy was made");
    }

    #[test]
    fn a_mods_files_go_through_one_history_text_and_replace_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path();
        install(Kind::Mods, mods, CLOCK, &mut BTreeMap::new());
        let files = mod_folder::read_mod(&mods.join("manifold-clock")).unwrap();
        let text = files_text(&files);
        assert_eq!(text_files(&text).unwrap(), files.files);
        assert_eq!(text_files("[]"), None);
        let mut next = files.files.clone();
        next.remove("main.js");
        next.insert("main.js".into(), "// v2\n".into());
        set_readonly(Kind::Mods, mods, "manifold-clock", false).unwrap();
        fs::write(mods.join("manifold-clock/extra.js"), "x").unwrap();
        replace_mod(mods, "manifold-clock", &next).unwrap();
        assert_eq!(mod_folder::read_mod(&mods.join("manifold-clock")).unwrap().files, next);
        assert!(fs::read_dir(mods).unwrap().count() == 1, "no part folder left");
    }
}
