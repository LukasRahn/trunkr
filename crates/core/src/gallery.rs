//! The gallery (#942, flag `GALLERY`), UI-free: themes the user's agents share, its list, what is
//! installed from it, and where an install goes.
//!
//! An entry is the library's kind of entry ([`crate::library_items`], [`Kind::Theme`]): pinned to
//! a commit of a public repository, its manifest to a SHA-256, its file to a size and a hash, and
//! fetched and checked by the library's own code. Unlike the library's lists, the gallery's is
//! taken from the website whenever it is newer, so a new entry shows without an app update. The
//! app takes it only with a valid signature (`manifold_update::keys::UpdateKeys::gallery`) and a
//! `serial` no lower than the highest it has seen ([`serial_floor`]), so an old list cannot come
//! back.
//!
//! A theme's entry carries `preview`, a few of its colours, so a row draws its picture from the
//! list alone. It is only a picture: Try and Install read the real file.
//!
//! Every entry carries a `RECIPE.md` ([`RECIPE_SECTIONS`]: a brief an agent with an empty folder
//! builds it from) and a `preview.png`. An install never writes over what is not the gallery's
//! own copy: a taken name gets a free one ([`place`]).

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::chrome::Rgba;
use crate::library_items::{File, Item, Kind, SCHEMA, id_ok, item, plain, sha_ok, sha256_ok};

/// The list on the website and as a look keeps it in the data folder, and its signature: the
/// base64 of the Ed25519 signature over the list's exact bytes.
pub const CATALOG_FILE: &str = "gallery-catalog.json";
pub const SIG_FILE: &str = "gallery-catalog.json.sig";
/// Where an install gathers an entry's files in the data folder, away from the themes folder the
/// app reads every second.
pub const STAGING_DIR: &str = ".gallery";
/// More than a signature is.
pub const MAX_SIG: u64 = 1024;
/// The list this build ships: empty until the gallery's first signed list is copied in.
pub const BUNDLED: &str = include_str!("library_gallery.json");
const MAX_ENTRIES: usize = 2000;

/// Every entry's brief and picture (#1026), beside its theme.
pub const RECIPE: &str = "RECIPE.md";
pub const PREVIEW_PNG: &str = "preview.png";
/// An entry's theme, by its place in its folder.
pub const THEME_FILE: &str = "theme.json";
/// The most a `RECIPE.md` and a `preview.png` together may be.
pub const MAX_EXTRAS: u64 = MAX_RECIPE + MAX_PREVIEW_PNG;

/// The most a recipe and a picture may be, each.
pub const MAX_RECIPE: u64 = 64 * 1024;
pub const MAX_PREVIEW_PNG: u64 = 1024 * 1024;

/// A file larger than its folder reads (a theme over 256 KB, which would install and then never
/// show), or a recipe or picture over its limit.
fn too_big(files: &[File]) -> bool {
    files.iter().any(|f| {
        let max = match f.path.as_str() {
            THEME_FILE => crate::theme_file::MAX_BYTES,
            RECIPE => MAX_RECIPE,
            PREVIEW_PNG => MAX_PREVIEW_PNG,
            _ => return false,
        };
        f.size > max
    })
}

/// What a theme's entry brings besides its `theme.json`, its recipe and its picture: refused.
pub fn theme_undeclared(files: &[File]) -> Option<&'static str> {
    let known = [THEME_FILE, RECIPE, PREVIEW_PNG];
    if too_big(files) {
        return Some("a file larger than Manifold reads");
    }
    files.iter().any(|f| !known.contains(&f.path.as_str())).then_some("files")
}

/// The colours of a theme's picture, by its file's keys.
pub const PREVIEW_CHROME: [&str; 7] =
    ["bg", "ground", "bgElev", "border", "text", "textDim", "accent"];
pub const PREVIEW_TERMINAL: [&str; 6] =
    ["background", "foreground", "red", "green", "yellow", "blue"];
pub const PREVIEW_STATES: [&str; 3] = ["working", "needsYou", "done"];

/// A theme's picture: its colours by [`PREVIEW_CHROME`], [`PREVIEW_TERMINAL`] and
/// [`PREVIEW_STATES`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preview {
    pub chrome: [Rgba; 7],
    pub terminal: [Rgba; 6],
    pub states: [Rgba; 3],
}

/// An entry of the gallery.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub item: Item,
    pub preview: Preview,
    /// The day it first was in the gallery, and the day its files last changed.
    pub added: String,
    pub changed: String,
}

/// The gallery's list.
#[derive(Clone, Debug, PartialEq)]
pub struct Gallery {
    /// Raised by every build of the list: a list below the highest seen is an old one.
    pub serial: u64,
    pub updated: String,
    pub entries: Vec<Entry>,
}

fn day(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).filter(|d| plain(d, 20)).map(|d| d.trim().to_owned())
}

/// The colours of `group` in `v` by `keys`, each `#rrggbb`: all of them, or none.
fn colours<const N: usize>(v: &Value, group: &str, keys: [&str; N]) -> Option<[Rgba; N]> {
    let group = v.get(group)?;
    let mut out = [Rgba::hex(0); N];
    for (slot, key) in out.iter_mut().zip(keys) {
        let text = group.get(key)?.as_str()?;
        *slot = Rgba::hex(crate::theme_file::hex(text, false)?.0);
    }
    Some(out)
}

fn preview(v: &Value) -> Option<Preview> {
    Some(Preview {
        chrome: colours(v, "chrome", PREVIEW_CHROME)?,
        terminal: colours(v, "terminal", PREVIEW_TERMINAL)?,
        states: colours(v, "states", PREVIEW_STATES)?,
    })
}

fn entry(v: &Value) -> Option<Entry> {
    // Only the kind this build reads.
    if v.get("kind").and_then(Value::as_str) != Some("theme") {
        return None;
    }
    // Its id names its file in themes: never a Windows device name (`con`, `lpt1`).
    let plain = |i: &Item| crate::theme_history::is_plain_name(&i.id);
    let item = item(Kind::Theme, v).filter(|i| i.author.is_some() && plain(i))?;
    let preview = preview(v.get("preview")?)?;
    Some(Entry { item, preview, added: day(v, "added")?, changed: day(v, "changed")? })
}

/// The gallery's list as the website (or this build) has it. `None`: no JSON, another format, or
/// no `serial`. An entry out of shape, of a kind this build does not read, or with an id an
/// earlier one has, is dropped on its own; a list with no entry left reads (an empty gallery).
pub fn parse_gallery(list: &str) -> Option<Gallery> {
    let doc: Value = serde_json::from_str(list).ok()?;
    if doc.get("schema").and_then(Value::as_u64) != Some(SCHEMA) {
        return None;
    }
    let serial = doc.get("serial").and_then(Value::as_u64)?;
    let updated = day(&doc, "updated").unwrap_or_default();
    let mut seen = HashSet::new();
    let entries = doc
        .get("items")?
        .as_array()?
        .iter()
        .take(MAX_ENTRIES)
        .filter_map(entry)
        .filter(|e| seen.insert(e.item.id.clone()))
        .collect();
    Some(Gallery { serial, updated, entries })
}

/// The list this build ships.
pub fn bundled() -> Gallery {
    let empty = Gallery { serial: 0, updated: String::new(), entries: Vec::new() };
    parse_gallery(BUNDLED).unwrap_or(empty)
}

/// Where `site` has the list, and its signature.
pub fn catalog_url(site: &str) -> String {
    format!("{}/{CATALOG_FILE}", site.trim_end_matches('/'))
}

pub fn sig_url(site: &str) -> String {
    format!("{}/{SIG_FILE}", site.trim_end_matches('/'))
}

/// The device-local setting with the highest `serial` of a list this device took.
pub const SERIAL_KEY: &str = "gallerySerial";

/// The lowest `serial` a list may have on this device: the highest it took
/// (`settings.gallerySerial`), and never below the list it ships with.
pub fn serial_floor(settings: Option<&Value>, bundled: u64) -> u64 {
    let taken = settings.and_then(|s| s.get(SERIAL_KEY)).and_then(Value::as_u64);
    taken.unwrap_or(0).max(bundled)
}

/// A theme of the gallery installed on this device: `settings.galleryThemes` ([`Kind::key`]),
/// by its id. Device-local: never synced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledTheme {
    pub id: String,
    pub name: String,
    /// The commit installed: one the list no longer names is an update.
    pub sha: String,
    /// Its file in the themes folder, without `.json`: the id, or a free name beside a file that
    /// was there.
    pub file: String,
    /// The SHA-256 of the file as installed: another one there now is the user's change.
    pub file_sha256: String,
}

fn installed_theme(id: &str, v: &Value) -> Option<InstalledTheme> {
    let text = |key: &str, ok: &dyn Fn(&str) -> bool| {
        v.get(key).and_then(Value::as_str).filter(|t| ok(t)).map(str::to_owned)
    };
    Some(InstalledTheme {
        id: Some(id).filter(|id| id_ok(id))?.to_owned(),
        name: text("name", &|n| plain(n, 60))?,
        sha: text("sha", &sha_ok)?,
        file: text("file", &id_ok)?,
        file_sha256: text("fileSha256", &sha256_ok)?,
    })
}

/// The gallery's themes installed here, as `settings` has them. One out of shape, or whose file
/// an earlier one has, is left out.
pub fn installed_themes(settings: Option<&Value>) -> Vec<InstalledTheme> {
    let map = settings.and_then(|s| s.get(Kind::Theme.key())).and_then(Value::as_object);
    let mut files = HashSet::new();
    map.into_iter()
        .flatten()
        .filter_map(|(id, v)| installed_theme(id, v))
        .filter(|t| files.insert(t.file.clone()))
        .collect()
}

/// `list` for the config ([`Kind::key`]).
pub fn themes_setting(list: &[InstalledTheme]) -> Value {
    let mut out = Map::new();
    for t in list {
        let record =
            json!({"name": t.name, "sha": t.sha, "file": t.file, "fileSha256": t.file_sha256});
        out.insert(t.id.clone(), record);
    }
    Value::Object(out)
}

/// Where an install of a theme writes its file in the themes folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// Over the gallery's own copy, which the user did not change.
    Replace(String),
    /// Under a name no file has: no file is ever written over that is not the gallery's own.
    Beside(String),
}

/// Where an install of entry `id` goes, with `record` what an earlier install of it left.
/// `on_disk(name)`: the SHA-256 of `<name>.json` in the themes folder, `None` when there is none.
/// `None`: `id`, `id-2` … `id-99` are all taken.
pub fn place(
    id: &str,
    record: Option<&InstalledTheme>,
    on_disk: &dyn Fn(&str) -> Option<String>,
) -> Option<Place> {
    if let Some(record) = record
        && on_disk(&record.file).as_deref() == Some(record.file_sha256.as_str())
    {
        return Some(Place::Replace(record.file.clone()));
    }
    let names = std::iter::once(id.to_owned()).chain((2..=99).map(|n| format!("{id}-{n}")));
    names.filter(|n| id_ok(n)).find(|n| on_disk(n).is_none()).map(Place::Beside)
}

/// What a Remove does with an installed theme's file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal {
    /// The gallery's own copy, unchanged: it goes.
    Delete(String),
    /// The user changed it: it stays, as their own.
    Keep(String),
    /// It is not there any more: only the record goes.
    Gone,
}

/// What a Remove of `record` does, with `on_disk` the SHA-256 of its file now.
pub fn removal(record: &InstalledTheme, on_disk: Option<&str>) -> Removal {
    match on_disk {
        None => Removal::Gone,
        Some(hash) if hash == record.file_sha256 => Removal::Delete(record.file.clone()),
        Some(_) => Removal::Keep(record.file.clone()),
    }
}

/// The headings of a `RECIPE.md` (#1026), in order: what an agent with an empty folder needs to
/// build the entry again, from Manifold's guides alone.
pub const RECIPE_SECTIONS: [(&str, &str); 5] = [
    ("What the person sees", "the look and the arrangement, as one would describe a picture of it"),
    ("How it behaves", "what moves, what a click does, what changes on its own"),
    ("What it is built from", "its theme, and the keys it uses"),
    ("What to watch out for", "what is easy to get wrong, what must stay readable"),
    ("When it is done", "how to tell it works: what to check on screen and in `PROBLEMS.txt`"),
];

/// The skeleton of a `RECIPE.md` for `name`.
pub fn recipe_template(name: &str) -> String {
    let mut out = format!("# {name}\n\nOne line: what it is.\n");
    for (heading, what) in RECIPE_SECTIONS {
        out.push_str(&format!("\n## {heading}\n\n_{what}_\n"));
    }
    out
}

/// The themes guide's part on sharing with the gallery (#1026).
fn sharing_guide() -> String {
    format!(
        "## Sharing it with the gallery\n\n\
        When the user wants to share a theme with others, make a folder \
        `share/<id>/` in Manifold's data folder (beside this one: `../share/<id>/`), with a \
        lowercase id of letters, digits and dashes. Copy the theme file into it as \
        `{THEME_FILE}`.\n\n\
        Then write two more files:\n\n\
        - `{RECIPE}`: a brief from which an agent with an empty folder and Manifold's guides \
        builds it again, in case its file no longer reads in a later version. Keep these five \
        headings, in this order, and write plain text: a recipe with HTML (`<…>`), a link \
        `[…](…)`, a `[…]: …`, a `$` or a code block other than json, js, css or text is not \
        taken.\n\n\
        ```markdown\n{template}```\n\n\
        - `{PREVIEW_PNG}`: a picture of the window with it in use, PNG, at most 1 MB and \
        1600 × 1000. Ask the user for a screenshot when you cannot take one.\n\n\
        Then tell the user the folder is ready to send in. Nothing is shared without them.\n",
        template = recipe_template("Its name"),
    )
}

/// What the themes guide says of sharing where the gallery is on (`on`:
/// [`crate::flags::Flags::gallery`]); with it off nothing, as nothing offers it.
pub fn sharing_part(on: bool) -> String {
    if on { sharing_guide() } else { String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "1780c5e5a552fd4d1c9d6a7b0cab26b0c2bef064";

    fn theme(id: &str) -> Value {
        json!({"kind": "theme", "id": id, "name": "Nord Night", "description": "Dark, cool blue.",
        "category": "Dark", "author": "Lukas", "repo": "LukasRahn/manifold-gallery",
        "sha": SHA, "path": format!("themes/{id}"), "files": 1, "bytes": 812,
        "manifestSha256": "ab".repeat(32), "added": "2026-12-07", "changed": "2026-12-08",
        "preview": {
            "chrome": {"bg": "#2e3440", "ground": "#242933", "bgElev": "#3b4252",
                "border": "#434c5e", "text": "#eceff4", "textDim": "#d8dee9",
                "accent": "#88C0D0"},
            "terminal": {"background": "#2e3440", "foreground": "#d8dee9", "red": "#bf616a",
                "green": "#a3be8c", "yellow": "#ebcb8b", "blue": "#81a1c1"},
            "states": {"working": "#5fa3a3", "needsYou": "#d9b06c", "done": "#6c9ed9"}
        }})
    }

    fn list(items: Vec<Value>) -> String {
        json!({"schema": 1, "serial": 1_765_100_000u64, "updated": "2026-12-08", "items": items})
            .to_string()
    }

    #[test]
    fn a_list_reads_with_its_serial_and_each_themes_preview() {
        let gallery = parse_gallery(&list(vec![theme("nord-night")])).unwrap();
        assert_eq!((gallery.serial, gallery.updated.as_str()), (1_765_100_000, "2026-12-08"));
        let nord = &gallery.entries[0];
        assert_eq!(nord.item.kind, Kind::Theme);
        assert_eq!((nord.item.dir.as_str(), nord.item.files), ("nord-night", 1));
        assert_eq!(nord.item.author.as_deref(), Some("Lukas"));
        let preview = nord.preview;
        assert_eq!(preview.chrome[6], Rgba::hex(0x88c0d0), "the accent, in any case");
        assert_eq!(preview.terminal[2], Rgba::hex(0xbf616a));
        assert_eq!(preview.states[1], Rgba::hex(0xd9b06c));
        assert_eq!((nord.added.as_str(), nord.changed.as_str()), ("2026-12-07", "2026-12-08"));
    }

    #[test]
    fn an_entry_out_of_shape_is_dropped_alone() {
        let without = |key: &str| {
            let mut v = theme(key);
            v.as_object_mut().unwrap().remove(key);
            v
        };
        let mut no_accent = theme("no-accent");
        no_accent["preview"]["chrome"].as_object_mut().unwrap().remove("accent");
        let mut alpha = theme("alpha");
        alpha["preview"]["states"]["done"] = json!("#6c9ed980");
        let mut other = theme("another-kind");
        other["kind"] = json!("layout");
        // Its theme, recipe and picture at most.
        let mut two = theme("four-files");
        two["files"] = json!(4);
        let mut away = theme("away");
        away["path"] = json!("themes/../../x");
        let mut branch = theme("branch");
        branch["sha"] = json!("main");
        // A Windows device name as the id, its path good: the id alone refuses it.
        let device = |name: &str| {
            let mut entry = theme("fine");
            entry["id"] = json!(name);
            entry
        };
        let bad = [
            without("preview"),
            without("author"),
            without("added"),
            without("kind"),
            no_accent,
            alpha,
            other,
            two,
            away,
            branch,
            device("con"),
            device("lpt1"),
        ];
        for bad in bad {
            let id = bad["id"].clone();
            let gallery = parse_gallery(&list(vec![bad, theme("good")])).unwrap();
            let ids: Vec<&str> = gallery.entries.iter().map(|e| e.item.id.as_str()).collect();
            assert_eq!(ids, ["good"], "{id}");
        }
        let twice = parse_gallery(&list(vec![theme("good"), theme("good")])).unwrap();
        assert_eq!(twice.entries.len(), 1);
    }

    #[test]
    fn a_list_without_serial_or_of_another_schema_is_refused() {
        let no_serial = json!({"schema": 1, "items": [theme("good")]}).to_string();
        let other = json!({"schema": 2, "serial": 5, "items": [theme("good")]}).to_string();
        let negative = json!({"schema": 1, "serial": -1, "items": []}).to_string();
        for text in [no_serial, other, negative, "<html>".into(), "".into()] {
            assert_eq!(parse_gallery(&text), None, "{text}");
        }
    }

    #[test]
    fn an_empty_list_reads() {
        let empty = parse_gallery(&list(vec![])).unwrap();
        assert!(empty.entries.is_empty());
        let shipped = bundled();
        assert_eq!(parse_gallery(BUNDLED), Some(shipped.clone()), "the shipped list reads");
        assert!(shipped.entries.is_empty() || shipped.serial > 0);
    }

    #[test]
    fn the_addresses_are_built_from_the_site() {
        assert_eq!(catalog_url("https://x.test/"), "https://x.test/gallery-catalog.json");
        assert_eq!(sig_url("https://x.test"), "https://x.test/gallery-catalog.json.sig");
    }

    fn nord(file: &str, hash: &str) -> InstalledTheme {
        InstalledTheme {
            id: "nord-night".into(),
            name: "Nord Night".into(),
            sha: SHA.into(),
            file: file.into(),
            file_sha256: hash.repeat(64),
        }
    }

    /// `on_disk` for a themes folder holding `files` (name, hash digit).
    fn disk(files: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let files: Vec<(String, String)> =
            files.iter().map(|(n, h)| (n.to_string(), h.repeat(64))).collect();
        move |name| files.iter().find(|(n, _)| n == name).map(|(_, h)| h.clone())
    }

    #[test]
    fn the_record_reads_back_and_drops_what_is_out_of_shape() {
        let list = [nord("nord-night", "a"), InstalledTheme { id: "b".into(), ..nord("b", "b") }];
        let mut settings = json!({"galleryThemes": themes_setting(&list)});
        assert_eq!(installed_themes(Some(&settings)), list);
        let (themes, h) = (&mut settings["galleryThemes"], "a".repeat(64));
        themes["c"] = json!({"name": "C", "sha": "main", "file": "c", "fileSha256": h});
        themes["d"] = json!({"name": "D", "sha": SHA, "file": "../d", "fileSha256": h});
        themes["e"] = json!({"name": "E", "sha": SHA, "file": "b", "fileSha256": h});
        themes["F"] = json!({"name": "F", "sha": SHA, "file": "f", "fileSha256": h});
        themes["g"] = json!({"name": "G", "sha": SHA, "file": "g", "fileSha256": "main"});
        assert_eq!(
            installed_themes(Some(&settings)),
            list,
            "a branch, a path, a taken file, a bad id, a bad hash"
        );
        assert!(installed_themes(None).is_empty());
    }

    #[test]
    fn an_unchanged_copy_is_replaced_in_place() {
        let record = nord("nord-night", "a");
        let on_disk = disk(&[("nord-night", "a")]);
        assert_eq!(place("nord-night", Some(&record), &on_disk), Some(Place::Replace(record.file)));
    }

    #[test]
    fn a_changed_copy_gets_a_new_file_beside_it() {
        let record = nord("nord-night", "a");
        let on_disk = disk(&[("nord-night", "c")]);
        let beside = Place::Beside("nord-night-2".into());
        assert_eq!(place("nord-night", Some(&record), &on_disk), Some(beside));
        let gone = disk(&[]);
        let back = Place::Beside("nord-night".into());
        assert_eq!(place("nord-night", Some(&record), &gone), Some(back), "a deleted copy");
    }

    #[test]
    fn a_users_own_file_is_never_the_place() {
        let on_disk = disk(&[("nord", "c"), ("nord-2", "d")]);
        assert_eq!(place("nord", None, &on_disk), Some(Place::Beside("nord-3".into())));
        assert_eq!(place("forest", None, &on_disk), Some(Place::Beside("forest".into())));
    }

    #[test]
    fn no_free_name_is_none() {
        let full = |_: &str| Some("a".repeat(64));
        assert_eq!(place("nord", None, &full), None);
    }

    #[test]
    fn only_an_unchanged_copy_is_deleted() {
        let record = nord("nord-night-2", "a");
        let a = "a".repeat(64);
        let c = "c".repeat(64);
        assert_eq!(removal(&record, Some(&a)), Removal::Delete("nord-night-2".into()));
        assert_eq!(removal(&record, Some(&c)), Removal::Keep("nord-night-2".into()));
        assert_eq!(removal(&record, None), Removal::Gone);
    }

    #[test]
    fn the_floor_is_the_higher_of_the_stored_and_the_bundled_serial() {
        let stored = json!({"gallerySerial": 1_765_100_000u64});
        assert_eq!(serial_floor(Some(&stored), 7), 1_765_100_000);
        assert_eq!(serial_floor(Some(&stored), 1_765_200_000), 1_765_200_000);
        assert_eq!(serial_floor(Some(&json!({"gallerySerial": "x"})), 7), 7);
        assert_eq!(serial_floor(None, 0), 0);
    }

    fn files(paths: &[&str]) -> Vec<File> {
        let file = |p: &&str| File { path: (*p).into(), sha256: "a".repeat(64), size: 1 };
        paths.iter().map(file).collect()
    }

    #[test]
    fn a_theme_brings_only_its_file_its_recipe_and_its_picture() {
        assert_eq!(theme_undeclared(&files(&["theme.json", "RECIPE.md", "preview.png"])), None);
        assert_eq!(theme_undeclared(&files(&["theme.json", "x.js"])), Some("files"));
    }

    #[test]
    fn the_sharing_guide_asks_for_a_whole_recipe_and_a_picture() {
        let guide = sharing_guide();
        assert!(guide.contains("RECIPE.md") && guide.contains("preview.png"), "{guide}");
        for (heading, _) in RECIPE_SECTIONS {
            assert!(guide.contains(&format!("## {heading}\n")), "{heading}");
        }
    }

    #[test]
    fn the_sharing_part_is_there_only_with_the_gallery_on() {
        assert_eq!(sharing_part(true), sharing_guide());
        assert_eq!(sharing_part(false), "");
    }

    #[test]
    fn a_file_larger_than_its_folder_reads_is_refused() {
        for (path, size) in [
            ("theme.json", crate::theme_file::MAX_BYTES),
            ("RECIPE.md", MAX_RECIPE),
            ("preview.png", MAX_PREVIEW_PNG),
        ] {
            let sized = |size| [File { path: path.into(), sha256: "a".repeat(64), size }];
            assert_eq!(theme_undeclared(&sized(size)), None, "{path}");
            assert!(theme_undeclared(&sized(size + 1)).is_some(), "{path}");
        }
    }
}
