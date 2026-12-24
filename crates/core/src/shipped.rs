//! What Manifold ships into the layouts and mods folders (#1024), UI-free: which files are its own,
//! what a start does with each (write it, leave it, or set an edit of it aside first), and how a
//! copy of one is named and told where it came from. The app's `shipped` does the folder work and
//! keeps what it wrote last in `<data>/shipped.json`.
//!
//! A shipped file is Manifold's: written whole on every start, read-only on disk, and never
//! changed by the app's own writes. A copy ("Duplicate") is the user's, never updated, and its
//! `from` names the shipped one it was made from.

use std::collections::BTreeMap;

use serde_json::Value;

/// Every shipped id starts so: no user's own file is in the way of one at the first start.
pub const PREFIX: &str = "manifold-";
/// The key a copy names its original with.
pub const FROM: &str = "from";
/// The longest id a copy gets: a mod's id is at most 40.
const MAX_ID: usize = 40;

/// One shipped layout or mod: its id and its files, `/` paths inside its place (a layout has the
/// one file `<id>.json`, a mod its folder's files).
#[derive(Clone, Copy, Debug)]
pub struct Item {
    pub id: &'static str,
    pub files: &'static [(&'static str, &'static str)],
}

impl Item {
    /// Its files as a map.
    pub fn file_map(&self) -> BTreeMap<String, String> {
        self.files.iter().map(|(p, t)| ((*p).to_owned(), (*t).to_owned())).collect()
    }
}

/// The layouts Manifold ships: the guide's two examples.
pub const LAYOUTS: &[Item] = &[
    Item { id: "manifold-ide", files: &[("manifold-ide.json", crate::window_layout::IDE_JSON)] },
    Item {
        id: "manifold-focus",
        files: &[("manifold-focus.json", crate::window_layout::EXAMPLE_JSON)],
    },
];

/// The mods Manifold ships: the built-in parts as mods (#1027), each a layout can name in the
/// built-in part's place.
pub const MODS: &[Item] = &[
    Item {
        id: "manifold-smoke",
        files: &[
            ("mod.json", include_str!("../shipped-mods/manifold-smoke/mod.json")),
            ("main.js", include_str!("../shipped-mods/manifold-smoke/main.js")),
        ],
    },
    Item {
        id: "manifold-notifications",
        files: &[
            ("mod.json", include_str!("../shipped-mods/manifold-notifications/mod.json")),
            ("main.js", include_str!("../shipped-mods/manifold-notifications/main.js")),
        ],
    },
    Item {
        id: "manifold-prompts",
        files: &[
            ("mod.json", include_str!("../shipped-mods/manifold-prompts/mod.json")),
            ("main.js", include_str!("../shipped-mods/manifold-prompts/main.js")),
        ],
    },
    Item {
        id: "manifold-forwards",
        files: &[
            ("mod.json", include_str!("../shipped-mods/manifold-forwards/mod.json")),
            ("main.js", include_str!("../shipped-mods/manifold-forwards/main.js")),
        ],
    },
    Item {
        id: "manifold-activity",
        files: &[
            ("mod.json", include_str!("../shipped-mods/manifold-activity/mod.json")),
            ("main.js", include_str!("../shipped-mods/manifold-activity/main.js")),
        ],
    },
];

/// What a start does with a shipped item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// On disk as shipped: nothing to write.
    Leave,
    /// Missing, or Manifold's own earlier version: written as shipped.
    Write,
    /// Someone edited it: kept under another name first, then written as shipped.
    SetAside,
}

/// What a start does with an item whose files hash to `on_disk` (`None`: not there), when the last
/// start wrote `written` and this version ships `shipped`. A file there that no start wrote (no
/// record, a lost record) counts as edited: its text is never lost.
pub fn act(on_disk: Option<&str>, written: Option<&str>, shipped: &str) -> Act {
    match on_disk {
        None => Act::Write,
        Some(h) if h == shipped => Act::Leave,
        Some(h) if Some(h) == written => Act::Write,
        Some(_) => Act::SetAside,
    }
}

/// What a start does with an item that no longer ships but a start wrote (`written`): gone when
/// unchanged, else it stays as the user's.
pub fn retired_unchanged(on_disk: Option<&str>, written: &str) -> bool {
    on_disk == Some(written)
}

/// The id an edited shipped item is kept under: `<id>-edited`, then `-edited-2` …; `None` when
/// 99 are taken.
pub fn aside_id(id: &str, taken: impl Fn(&str) -> bool) -> Option<String> {
    free(&format!("{id}-edited"), taken)
}

/// The text of edited shipped item `id` kept aside as `aside` (#1180): its `name` says it is
/// the edited one (`IDE (edited)`, `IDE (edited 2)` …), so the two can be told apart. `None`
/// for a text that is no JSON object with a name: it stays as it is.
pub fn edited_text(text: &str, id: &str, aside: &str) -> Option<String> {
    let name = name_of(text)?;
    let nth = aside.strip_prefix(id)?.strip_prefix("-edited")?.trim_start_matches('-');
    let label = if nth.is_empty() { "edited".to_owned() } else { format!("edited {nth}") };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut value: Value = serde_json::from_str(text).ok()?;
    value.as_object_mut()?.insert("name".into(), format!("{name} ({label})").into());
    serde_json::to_string_pretty(&value).ok().map(|t| t + "\n")
}

/// The id of a copy of `id`: `<id>-copy` (a shipped one without its prefix), then `-copy-2` …,
/// within the 40 characters of an id; `None` when 99 are taken.
pub fn copy_id(id: &str, taken: impl Fn(&str) -> bool) -> Option<String> {
    let base = id.strip_prefix(PREFIX).filter(|b| !b.is_empty()).unwrap_or(id);
    // Room for `-copy-99`.
    let base: String = base.chars().take(MAX_ID - 8).collect();
    free(&format!("{}-copy", base.trim_end_matches('-')), taken)
}

fn free(first: &str, taken: impl Fn(&str) -> bool) -> Option<String> {
    (1..100)
        .map(|n| if n == 1 { first.to_owned() } else { format!("{first}-{n}") })
        .find(|id| !taken(id))
}

/// A copy's name: the original's with " copy".
pub fn copy_name(name: &str) -> String {
    format!("{name} copy")
}

/// The mods a layout's text names (`"mod:<id>"` anywhere in it, and the panes' `frame.header`,
/// #1022, by its plain id), each once, in order. Empty for a
/// text that is no JSON.
pub fn mod_refs(text: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<Value>(text) else { return Vec::new() };
    let mut out = Vec::new();
    walk_refs(&value, &mut |id| {
        if !out.iter().any(|o| o == id) {
            out.push(id.to_owned());
        }
    });
    out
}

/// Where a layout's panes name their header mod, from the panes' block.
const HEADER_MOD: &str = "/frame/header/mod";

fn walk_refs(value: &Value, f: &mut impl FnMut(&str)) {
    if let Some(id) = value.pointer(HEADER_MOD).and_then(Value::as_str) {
        f(id);
    }
    match value {
        Value::String(s) => s.strip_prefix("mod:").into_iter().for_each(f),
        Value::Array(items) => items.iter().for_each(|v| walk_refs(v, f)),
        Value::Object(map) => map.values().for_each(|v| walk_refs(v, f)),
        _ => {}
    }
}

/// The text of a copy of a layout file or a `mod.json`: `from` names `original`, `name` is `name`
/// when given, and each `"mod:<old>"` of `mods` names `"mod:<new>"` instead, so the copy's own
/// references point to the copies. Every other key stays where it was; two spaces, as the app's
/// own writes. `Err`: the text is no JSON object.
pub fn copy_text(
    text: &str,
    original: &str,
    name: Option<&str>,
    mods: &BTreeMap<String, String>,
) -> Result<String, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut value: Value =
        serde_json::from_str(text).map_err(|e| format!("not JSON at line {}", e.line()))?;
    rewrite_refs(&mut value, mods);
    let Value::Object(top) = &mut value else { return Err("not one JSON object".into()) };
    if let Some(name) = name {
        top.insert("name".into(), name.into());
    }
    top.insert(FROM.into(), original.into());
    serde_json::to_string_pretty(&value).map(|t| t + "\n").map_err(|e| e.to_string())
}

fn rewrite_refs(value: &mut Value, mods: &BTreeMap<String, String>) {
    if let Some(Value::String(id)) = value.pointer_mut(HEADER_MOD)
        && let Some(new) = mods.get(id.as_str())
    {
        *id = new.clone();
    }
    match value {
        Value::String(s) => {
            let new = s.strip_prefix("mod:").and_then(|id| mods.get(id));
            if let Some(new) = new {
                *s = format!("mod:{new}");
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| rewrite_refs(v, mods)),
        Value::Object(map) => map.values_mut().for_each(|v| rewrite_refs(v, mods)),
        _ => {}
    }
}

/// The `name` of a layout file or `mod.json` text, if it has one.
pub fn name_of(text: &str) -> Option<String> {
    let value: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text)).ok()?;
    let name = value.get("name")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// The `from` of a layout file or `mod.json` text: what it is a copy of.
pub fn from_of(text: &str) -> Option<String> {
    let value: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text)).ok()?;
    value.get(FROM)?.as_str().map(str::to_owned)
}

/// Whether `id` is one of `items`.
pub fn ships(items: &[Item], id: &str) -> bool {
    items.iter().any(|i| i.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1180: an edited item kept aside is named apart from the original; a text without a name
    /// stays as it is.
    #[test]
    fn an_edited_one_kept_aside_says_so_in_its_name() {
        let named = |text: &str, aside: &str| {
            edited_text(text, "manifold-ide", aside).and_then(|t| name_of(&t))
        };
        let ide = r#"{"name": "IDE", "body": {"row": ["panes"]}}"#;
        assert_eq!(named(ide, "manifold-ide-edited").as_deref(), Some("IDE (edited)"));
        assert_eq!(named(ide, "manifold-ide-edited-2").as_deref(), Some("IDE (edited 2)"));
        assert_eq!(named(r#"{"body": {}}"#, "manifold-ide-edited"), None);
        assert_eq!(named("{", "manifold-ide-edited"), None);
        let kept = edited_text(ide, "manifold-ide", "manifold-ide-edited").unwrap();
        assert!(kept.contains("\"panes\""), "{kept}");
    }
    use crate::window_layout;

    #[test]
    fn a_start_writes_leaves_or_sets_aside() {
        assert_eq!(act(None, None, "a"), Act::Write);
        assert_eq!(act(Some("a"), None, "a"), Act::Leave);
        // An update: the last start wrote what is there.
        assert_eq!(act(Some("old"), Some("old"), "new"), Act::Write);
        assert_eq!(act(Some("edit"), Some("old"), "new"), Act::SetAside);
        // No record: whatever is there is someone's.
        assert_eq!(act(Some("edit"), None, "new"), Act::SetAside);
        assert!(retired_unchanged(Some("a"), "a"));
        assert!(!retired_unchanged(Some("b"), "a") && !retired_unchanged(None, "a"));
    }

    #[test]
    fn asides_and_copies_take_the_first_free_id() {
        let taken = |ids: &'static [&'static str]| move |id: &str| ids.contains(&id);
        assert_eq!(aside_id("manifold-ide", taken(&[])).unwrap(), "manifold-ide-edited");
        let one = taken(&["manifold-ide-edited"]);
        assert_eq!(aside_id("manifold-ide", one).unwrap(), "manifold-ide-edited-2");
        assert_eq!(copy_id("manifold-ide", taken(&[])).unwrap(), "ide-copy");
        assert_eq!(copy_id("focus", taken(&["focus-copy"])).unwrap(), "focus-copy-2");
        let long = "a".repeat(40);
        assert!(copy_id(&long, taken(&[])).unwrap().len() <= 40);
        assert_eq!(copy_id("x", |_| true), None);
    }

    #[test]
    fn a_copy_names_its_original_and_its_own_mods() {
        let text = r#"{"name":"IDE","header":["brand","mod:clock"],
            "body":{"row":["panes","mod:clock",{"block":"mod:notes"}]}}"#;
        assert_eq!(mod_refs(text), ["clock", "notes"]);
        let mods = BTreeMap::from([("clock".to_owned(), "clock-copy".to_owned())]);
        let copy = copy_text(text, "manifold-ide", Some("IDE copy"), &mods).unwrap();
        let value: Value = serde_json::from_str(&copy).unwrap();
        assert_eq!(value["from"], "manifold-ide");
        assert_eq!(value["name"], "IDE copy");
        assert_eq!(value["header"][1], "mod:clock-copy");
        assert_eq!(value["body"]["row"][1], "mod:clock-copy");
        // Not duplicated: it stays the shipped one.
        assert_eq!(value["body"]["row"][2]["block"], "mod:notes");
        // Its keys keep their order.
        let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["name", "header", "body", "from"]);
        assert!(copy_text("[1]", "x", None, &mods).is_err());
        assert_eq!(name_of(&copy).as_deref(), Some("IDE copy"));
        assert_eq!(from_of(&copy).as_deref(), Some("manifold-ide"));
    }

    /// #1022: the panes' header mod is a reference too, though it is a plain id.
    #[test]
    fn a_panes_header_mod_is_copied_along() {
        let text = r#"{"body": {"row": [
            {"block": "panes", "frame": {"header": {"mod": "clock", "at": "top"}}}]}}"#;
        assert_eq!(mod_refs(text), ["clock"]);
        let mods = BTreeMap::from([("clock".to_owned(), "clock-copy".to_owned())]);
        let copy = copy_text(text, "manifold-ide", None, &mods).unwrap();
        assert_eq!(mod_refs(&copy), ["clock-copy"]);
    }

    #[test]
    fn the_shipped_layouts_read_good_without_warnings() {
        for item in LAYOUTS {
            assert!(item.id.starts_with(PREFIX));
            let [(path, text)] = item.files else { panic!("{}: one file", item.id) };
            assert_eq!(*path, format!("{}.json", item.id));
            let parsed = window_layout::parse(item.id, text);
            assert!(parsed.layout.is_ok() && parsed.warnings.is_empty(), "{}", item.id);
        }
        for item in LAYOUTS.iter().chain(MODS) {
            // Room for `-edited-99` within a mod's 40.
            assert!(item.id.starts_with(PREFIX) && item.id.len() <= MAX_ID - 10, "{}", item.id);
        }
    }
}
