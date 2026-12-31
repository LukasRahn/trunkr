//! The synced slice of the config and its 3-way merge, on the payload's own JSON. An entry keeps
//! its key order and every field this app does not know, and a change is laid over it, as
//! JavaScript's spread does.
//!
//! Never synced: `settings.shell`, `paneModifier`, `scrollback`, `keybindings`, `portForwardsOn`
//! (which port forwards are on here, #387), `agentToolsAllowAll` (#483), `agentToolsAllowed` (#621)
//! and `agentToolsServers` (#663), `confirmedCommands` (which start commands run here, #500),
//! `sshKeyFiles` (the SSH key files of this device, #569), `premiumWelcomed` (the accounts this
//! device showed "You're Premium now", #695), `soundFiles` (#758) and `keepTerminals` (whether a
//! quit here keeps its terminals running, #765), `themeFile` (a theme file in this device's folder,
//! #815), `themeFileUnpicked` (a new start picked it, nobody else) and `themeSystem` (the day's and
//! the night's theme while it follows this device's system), `catPettedAt` (when the title-bar cat was petted here, #748), and `pathLinks`,
//! `recents`, `lastLayout`, `ui`, `version`. Secrets travel as `apiKeyPlain` / `passwordPlain`
//! inside the sealed payload only and never reach a config. A secret the user removed travels as
//! [`SECRET_REMOVED`] on its entry.
//!
//! An area a device keeps off (`ui.syncOff`, [`crate::report::off_areas`], #388) passes its merge
//! as the vault has it ([`hold_off`]), stays this device's own ([`keep_off`]), and keeps the merge
//! base it had when it was turned off ([`freeze_off`]): turned back on, it merges as after a pause.

use crate::report::Area;
use crate::themes;
use serde_json::{Map, Value, json};
use trunkr_config::format::{js_number, to_compact};
use trunkr_core::ssh::{SECRET_ID, SECRET_REMOVED};

type Config = Map<String, Value>;

/// The payload schema written here. A payload of a higher one is refused; a lower one is read,
/// it only lacks the newer fields. 5: theme files (#943), so a build of 4 stops syncing instead of
/// pushing the themes it does not know as deleted.
pub const SCHEMA: u64 = 5;

/// Settings that stay on this device: OS-specific, a memory decision for this machine, which port
/// forwards run here (a forward switched on here never starts on another device), that agents act
/// here without asking (#483, per tool #621: switched on here, the others still ask) and to which
/// servers (#663), which start commands run here (#500: a command that comes from another device
/// waits for a click), the SSH key files of this device (#569: a key file lives on one device), or
/// the MCP servers installed here (#629: each is a command that runs on this device) with each
/// workspace's choice of them (#631) and the agents whose own file they may be written into (each
/// a file of this device), the skills and Claude Code plugins installed here (#637:
/// files on this device, a plugin's hooks run here), the accounts this device showed
/// "You're Premium now" (#695: once per account on each device), the own sound files (#758:
/// files on this device), the theme file in use (#815: a file in this device's themes folder) and
/// the two themes that follow this device's system,
/// when the title-bar cat was petted last (#748: a cat on another device keeps her own mood),
/// the gallery's themes installed here with the newest list's serial seen here (#942: files in
/// this device's themes folder, and this device's floor), what only an earlier version read: its
/// layout file, mods and gallery packages, which a config may still name, which account of
/// Codex and OpenCode a new pane gets and which accounts may be switched to (those agents' accounts
/// are logins of this device), the zoom of each site in the browser panes (for this screen), and
/// the projects whose pages keep their data apart (folders and logins of this device).
const LOCAL_SETTINGS: [&str; 36] = [
    "shell",
    "paneModifier",
    "scrollback",
    "keybindings",
    "portForwardsOn",
    "agentToolsAllowAll",
    "agentToolsAllowed",
    trunkr_core::agent_tools::SERVERS,
    trunkr_core::confirmed_commands::KEY,
    trunkr_core::ssh::DEVICE_KEYS,
    trunkr_core::mcp_library::KEY,
    trunkr_core::mcp_library::WORKSPACES_KEY,
    trunkr_core::mcp_targets::ALLOWED_KEY,
    trunkr_core::library_items::Kind::Skill.key(),
    trunkr_core::library_items::Kind::Plugin.key(),
    "premiumWelcomed",
    trunkr_core::sound::FILES_KEY,
    trunkr_core::keep_terminals::KEY,
    "themeFile",
    "themeFileUnpicked",
    trunkr_core::theme_system::KEY,
    trunkr_core::cat::PETTED_KEY,
    trunkr_core::library_items::Kind::Theme.key(),
    trunkr_core::gallery::SERIAL_KEY,
    "layoutFile",
    "mods",
    "modsAsk",
    "modsFrom",
    "galleryPackages",
    "defaultAccounts",
    "chatLinks",
    trunkr_core::terminal_look::FONT_KEY,
    "failoverAccounts",
    // Which account has room is known where its agents run.
    "autoAccount",
    trunkr_core::browser_pane::ZOOM_KEY,
    trunkr_core::browser_pane::OWN_DATA_KEY,
];
/// The list fields, in the order a merged payload holds them.
pub(crate) const LISTS: [&str; 7] =
    ["claudeAccounts", "sshProfiles", "sshGroups", "workspaces", "favorites", themes::FIELD, ABOUT];
/// The workspaces' Abouts (#1091): a list of its own beside the workspaces, so a text never loses
/// to another device's open of the same workspace; synced with them (the Workspaces area). A
/// build that does not know it passes it on as the vault has it.
pub(crate) const ABOUT: &str = trunkr_core::workspace_about::KEY;
/// Every top-level field this build merges. Any other is a later build's, or the vault's
/// [`crate::lineage`]: it passes on as the vault has it, and stays out of a base and an idle check
/// ([`known_only`], #943).
pub const KNOWN: [&str; 11] = [
    "schema",
    "settings",
    "claudeAccounts",
    "claudeSessions",
    "sshProfiles",
    "sshGroups",
    "workspaces",
    "favorites",
    themes::FIELD,
    ABOUT,
    "updatedAt",
];
/// The port forwards (#387): the one synced setting that is a list of entries, and merged by them
/// where both sides changed it.
const FORWARDS: &str = "portForwards";
/// Each secret: the list, its field on the wire, its field in the config.
const SECRETS: [(&str, &str, &str); 2] = [
    ("claudeAccounts", "apiKeyPlain", "apiKeyEnc"),
    ("sshProfiles", "passwordPlain", "passwordEnc"),
];

pub(crate) fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

/// The shape the merge relies on. No schema above [`SCHEMA`], settings an object, every list a list
/// of objects, a finite `updatedAt`; `claudeSessions` (an object), `sshGroups` (groups with a
/// `memberIds` list) and `themes` (entries with a string `id` and `text`) may be absent.
pub fn validate(x: &Value) -> bool {
    let Some(p) = x.as_object() else { return false };
    let all = |v: &Value, ok: fn(&Value) -> bool| v.as_array().is_some_and(|l| l.iter().all(ok));
    let objects = |key: &str| p.get(key).is_some_and(|l| all(l, Value::is_object));
    let group = |g: &Value| g.get("memberIds").is_some_and(Value::is_array);
    let theme = |t: &Value| ["id", "text"].iter().all(|k| t.get(k).is_some_and(Value::is_string));
    p.get("schema").and_then(Value::as_f64).is_some_and(|s| s <= SCHEMA as f64)
        && p.get("settings").is_some_and(Value::is_object)
        && ["claudeAccounts", "sshProfiles", "workspaces", "favorites"].into_iter().all(objects)
        && p.get("updatedAt").and_then(Value::as_f64).is_some_and(f64::is_finite)
        && p.get("claudeSessions").is_none_or(Value::is_object)
        && p.get("sshGroups").is_none_or(|g| all(g, group))
        && p.get(themes::FIELD).is_none_or(|t| all(t, theme))
        && p.get(ABOUT).is_none_or(|t| all(t, theme))
}

/// `payload` with only the top-level fields this build knows ([`KNOWN`]).
pub fn known_only(mut payload: Value) -> Value {
    if let Some(o) = payload.as_object_mut() {
        o.retain(|key, _| KNOWN.contains(&key.as_str()));
    }
    payload
}

/// What this device syncs, stamped `now`. Each secret is decrypted by `unwrap` into its `...Plain`
/// field and left out where it cannot be read; each login account's session comes from
/// `read_session`.
pub fn pick(
    config: &Config,
    now: u64,
    unwrap: impl Fn(&str) -> Option<String>,
    read_session: impl Fn(&str) -> Option<String>,
) -> Value {
    let config = Value::Object(config.clone());
    let mut settings = config["settings"].as_object().cloned().unwrap_or_default();
    for key in LOCAL_SETTINGS {
        settings.shift_remove(key);
    }
    let plain = |entry: &Value, plain: &str, enc: &str| {
        let mut entry = entry.clone();
        if let Some(e) = entry.as_object_mut() {
            let secret = e.shift_remove(enc);
            // A secret held beside a marker is no removal, read or not.
            if secret.is_some() {
                e.shift_remove(SECRET_REMOVED);
            }
            if let Some(text) = secret.as_ref().and_then(Value::as_str).and_then(&unwrap) {
                e.insert(plain.into(), text.into());
            }
        }
        entry
    };
    let mut sessions = Map::new();
    for account in list(&config, "claudeAccounts") {
        let Some(id) = account.get("id").and_then(Value::as_str) else { continue };
        if account["kind"] != "login" {
            continue;
        }
        if let Some(session) = read_session(id) {
            sessions.insert(id.into(), session.into());
        }
    }
    let groups = list(&config, "sshGroups").iter().map(|g| {
        let mut g = g.clone();
        if let Some(group) = g.as_object_mut() {
            let members = group.get("memberIds").filter(|m| m.is_array()).cloned();
            group.insert("memberIds".into(), members.unwrap_or_else(|| json!([])));
        }
        g
    });
    let mut out = Map::new();
    out.insert("schema".into(), SCHEMA.into());
    out.insert("settings".into(), settings.into());
    for (key, plain_key, enc_key) in SECRETS {
        let entries = list(&config, key).iter().map(|e| plain(e, plain_key, enc_key)).collect();
        out.insert(key.into(), Value::Array(entries));
        if key == "claudeAccounts" && !sessions.is_empty() {
            out.insert("claudeSessions".into(), Value::Object(std::mem::take(&mut sessions)));
        }
    }
    out.insert("sshGroups".into(), groups.collect());
    out.insert("workspaces".into(), list(&config, "workspaces").into());
    out.insert("favorites".into(), list(&config, "favorites").into());
    // Only the manager's view of the config has the theme files (#943); without them the pick has
    // no say on themes, rather than an empty list that reads as every theme deleted.
    if let Some(t) = config.get(themes::FIELD) {
        out.insert(themes::FIELD.into(), t.clone());
    }
    // A config that never had an About has no say on them (#1091), as with the theme files; nor
    // one whose list is no list. An entry other than an id and a text (a hand edit) stays here:
    // another device would refuse the whole payload for it.
    if let Some(Value::Array(abouts)) = config.get(ABOUT) {
        let fine =
            |a: &&Value| ["id", "text"].iter().all(|k| a.get(k).is_some_and(Value::is_string));
        out.insert(ABOUT.into(), abouts.iter().filter(fine).cloned().collect());
    }
    out.insert("updatedAt".into(), now.into());
    Value::Object(out)
}

/// `config` with `payload` applied. Each `...Plain` secret is encrypted for this device by `rewrap`
/// into its `...Enc` field; where that fails, or the payload has none, the local `...Enc` stays.
/// Only a [`SECRET_REMOVED`] in the payload, with no secret beside it, takes it away, and only the
/// copy it names. The device-local settings stay this device's. `sshGroups` is only taken when the
/// payload has the field: an older payload lacking it is not a deletion. The account's
/// `apiKeyPlain` and the profile's `passwordPlain` never reach the config; any other `...Plain`
/// field in an entry does.
pub fn apply(config: &Config, payload: &Value, rewrap: impl Fn(&str) -> Option<String>) -> Config {
    let local = config.get("settings").and_then(Value::as_object);
    let mut settings = payload["settings"].as_object().cloned().unwrap_or_default();
    // A payload carrying these anyway must not set them; this device's own go last.
    settings.shift_remove("scrollback");
    settings.shift_remove("keybindings");
    keep_local_settings(&mut settings, local);
    let mut out = config.clone();
    out.insert("settings".into(), settings.into());
    out.insert("workspaces".into(), payload["workspaces"].clone());
    out.insert("favorites".into(), payload["favorites"].clone());
    let held = Value::Object(config.clone());
    for (key, plain_key, enc_key) in SECRETS {
        let entries = list(payload, key).iter().map(|entry| {
            let mut entry = entry.clone();
            if let Some(e) = entry.as_object_mut() {
                let plain = e.shift_remove(plain_key);
                let fresh = plain.as_ref().and_then(Value::as_str).and_then(&rewrap);
                // `new Map(local.map((a) => [a.id, a])).get(id)`: the last local entry of that id.
                let id = Key::of(e.get("id"));
                let mine = list(&held, key).iter().rev().find(|l| Key::of(l.get("id")) == id);
                let copy = mine.and_then(|l| l.get(enc_key)).cloned();
                let copy_id = mine.and_then(|l| l.get(SECRET_ID)).cloned();
                // A removal takes the copy it names. This is the one place a secret goes, so it
                // reads nothing but the ids: a newer password survives any clash or sync order.
                let removed = plain.is_none()
                    && truthy(e.get(SECRET_REMOVED))
                    && (copy.is_none() || copy_id.as_ref() == e.get(SECRET_ID));
                if !removed {
                    e.shift_remove(SECRET_REMOVED);
                }
                if let Some(enc) = fresh {
                    e.insert(enc_key.into(), enc.into());
                } else if let Some(enc) = copy.filter(|_| !removed) {
                    // Heals a device that only lost its `...Enc` (a session without a keystore): it
                    // sends the same missing plain as a removal, but no marker. shortcut: a device
                    // whose version does not know the marker keeps its copy and pushes it back into
                    // the vault; a removal only holds once none shares it.
                    e.insert(enc_key.into(), enc);
                    // Still the copy it was, older or newer, whatever id the entry came in with.
                    match copy_id {
                        Some(id) => e.insert(SECRET_ID.into(), id),
                        None => e.shift_remove(SECRET_ID),
                    };
                }
            }
            entry
        });
        out.insert(key.into(), entries.collect());
    }
    if truthy(payload.get("sshGroups")) {
        out.insert("sshGroups".into(), payload["sshGroups"].clone());
    }
    // Only a payload that has the Abouts says what they are (#1091).
    if payload.get(ABOUT).is_some_and(Value::is_array) {
        out.insert(ABOUT.into(), payload[ABOUT].clone());
    }
    out
}

/// `settings` with the ones that never sync as `local` (this device's) has them.
pub fn keep_local_settings(settings: &mut Map<String, Value>, local: Option<&Map<String, Value>>) {
    for key in LOCAL_SETTINGS {
        match local.and_then(|l| l.get(key)) {
            Some(value) => settings.insert(key.into(), value.clone()),
            None => settings.shift_remove(key),
        };
    }
}

/// `target` with the vault's secret put back wherever this device has no opinion about it (#770):
/// its pick dropped the `...Plain` because it could not read the secret, which the merge would
/// otherwise take for a deletion and push. No opinion means `mine` carries no secret for the id,
/// and either this device has no `keystore` at all or its config holds an `...Enc` for the id that
/// did not decrypt. A secret the user removed (keystore working and no `...Enc`, or
/// [`SECRET_REMOVED`] with or without a keystore) still goes out as removed.
pub fn keep_unreadable_secrets(
    target: &Value,
    mine: &Value,
    vault: &Value,
    config: &Config,
    keystore: bool,
) -> Value {
    let config = Value::Object(config.clone());
    let mut out = target.clone();
    for (key, plain_key, enc_key) in SECRETS {
        // `new Set(list.filter((x) => x.id !== undefined && has(x)).map((x) => x.id))`
        let ids = |l: &[Value], field: &str| -> Vec<Key> {
            let with = l.iter().filter(|x| x.get("id").is_some() && x.get(field).is_some());
            with.map(|x| Key::of(x.get("id"))).collect()
        };
        let (read, held) = (ids(list(mine, key), plain_key), ids(list(&config, key), enc_key));
        let entries = list(target, key).iter().map(|entry| {
            let id = entry.get("id");
            let no_opinion = id.is_some()
                && !read.contains(&Key::of(id))
                && (!keystore || held.contains(&Key::of(id)));
            let removed = truthy(entry.get(SECRET_REMOVED));
            if entry.get(plain_key).is_some() || removed || !no_opinion {
                return entry.clone();
            }
            // `new Map(vault.filter((a) => a.id !== undefined).map(...)).get(id)`: the last one.
            let same_id = |v: &&Value| v.get("id").is_some() && Key::of(v.get("id")) == Key::of(id);
            let from = list(vault, key).iter().rev().find(same_id);
            let secret = from.and_then(|v| v.get(plain_key)).cloned();
            let mut entry = entry.clone();
            if let (Some(secret), Some(e)) = (secret, entry.as_object_mut()) {
                // The vault's id comes along, and first, the order a saved profile has: under
                // this entry's own id the secret would clash, and go out mislabelled.
                match from.and_then(|v| v.get(SECRET_ID)) {
                    Some(id) => e.insert(SECRET_ID.into(), id.clone()),
                    None => e.shift_remove(SECRET_ID),
                };
                e.insert(plain_key.into(), secret);
            }
            entry
        });
        let entries: Vec<Value> = entries.collect();
        if let Some(o) = out.as_object_mut() {
            o.insert(key.into(), entries.into());
        }
    }
    out
}

/// `mine` with each area this device keeps `off` as `theirs` has it: the merge then leaves the
/// vault's copy of that area as it is.
pub fn hold_off(mine: &Value, theirs: &Value, off: &[Area]) -> Value {
    let mut out = mine.clone();
    if let Some(o) = out.as_object_mut() {
        copy_areas(o, theirs.as_object(), off);
    }
    out
}

/// `applied` with the fields of each area kept `off` as `config` has them: a sync never changes
/// them on this device.
pub fn keep_off(mut applied: Config, config: &Config, off: &[Area]) -> Config {
    copy_areas(&mut applied, Some(config), off);
    applied
}

/// `into` with the field of each area in `off` as `from` has it, or without it.
fn copy_areas(into: &mut Map<String, Value>, from: Option<&Map<String, Value>>, off: &[Area]) {
    for key in off.iter().flat_map(|a| a.fields()) {
        match from.and_then(|f| f.get(key)) {
            Some(v) => into.insert(key.into(), v.clone()),
            None => into.shift_remove(key),
        };
    }
}

/// `next` as the merge's ancestor, where each area kept `off` keeps the one `prev` had: turned
/// back on, it merges as after a pause. Without one it starts empty, so nothing reads as deleted.
pub fn freeze_off(mut next: Value, prev: Option<&Value>, off: &[Area]) -> Value {
    if let Some(o) = next.as_object_mut() {
        for &area in off {
            for key in area.fields() {
                match prev.and_then(|p| p.get(key)) {
                    Some(v) => o.insert(key.into(), v.clone()),
                    None if area == Area::ClaudeSessions => o.shift_remove(key),
                    None if area == Area::Settings => o.insert(key.into(), json!({})),
                    None => o.insert(key.into(), json!([])),
                };
            }
        }
    }
    next
}

/// Which side a two-sided clash was resolved to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Mine,
    Theirs,
}

/// A clash the merge resolved, for the status line: a setting (`id` none) or a list entry.
#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    /// The setting's name, or the list (`workspaces` ...).
    pub field: String,
    /// The entry's key in the list; `None` for a setting.
    pub id: Option<Value>,
    pub kept_from: Side,
}

impl Conflict {
    fn list(field: &str, id: Value, kept_from: Side) -> Conflict {
        Conflict { field: field.into(), id: Some(id), kept_from }
    }

    /// `{kind, field, id?, keptFrom}`.
    pub fn to_json(&self) -> Value {
        let mut c = Map::new();
        c.insert("kind".into(), if self.id.is_some() { "list" } else { "scalar" }.into());
        c.insert("field".into(), self.field.clone().into());
        if let Some(id) = &self.id {
            c.insert("id".into(), id.clone());
        }
        let side = match self.kept_from {
            Side::Mine => "mine",
            Side::Theirs => "theirs",
        };
        c.insert("keptFrom".into(), side.into());
        Value::Object(c)
    }
}

/// A merged payload and what clashed on the way.
#[derive(Clone, Debug, PartialEq)]
pub struct Merged {
    pub payload: Value,
    pub conflicts: Vec<Conflict>,
}

/// JavaScript truthiness: `undefined`, `null`, `false`, `0`, `NaN` and `""` are false.
pub(crate) fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f.abs() > 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// A list entry's identity as a JavaScript `Map` key: a string by its text, a number by its
/// value, an object or array only as itself (JavaScript compares those by reference; here by
/// where the value lives). `Missing` is `undefined`.
#[derive(Clone, Debug)]
enum Key {
    Missing,
    Value(Value),
    Reference(usize, Value),
}

impl Key {
    fn of(v: Option<&Value>) -> Key {
        match v {
            None => Key::Missing,
            Some(r @ (Value::Object(_) | Value::Array(_))) => {
                Key::Reference(std::ptr::from_ref(r) as usize, r.clone())
            }
            Some(v) => Key::Value(v.clone()),
        }
    }

    /// The key itself: what a conflict reports and what `${k}` spells.
    fn raw(&self) -> Value {
        match self {
            Key::Missing => Value::Null,
            Key::Value(v) | Key::Reference(_, v) => v.clone(),
        }
    }
}

impl PartialEq for Key {
    /// SameValueZero, as `Map` and `Set` compare.
    fn eq(&self, other: &Key) -> bool {
        match (self, other) {
            (Key::Missing, Key::Missing) => true,
            (Key::Value(Value::Number(a)), Key::Value(Value::Number(b))) => {
                a.as_f64() == b.as_f64()
            }
            (Key::Value(a), Key::Value(b)) => a == b,
            (Key::Reference(a, _), Key::Reference(b, _)) => a == b,
            _ => false,
        }
    }
}

/// `String(v)` for a key: how `${k}` writes it into a synthetic key.
pub(crate) fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.as_f64().map(js_number).unwrap_or_else(|| n.to_string()),
        Value::Array(a) => {
            let text = |e: &Value| if e.is_null() { String::new() } else { js_string(e) };
            a.iter().map(text).collect::<Vec<_>>().join(",")
        }
        Value::Object(_) => "[object Object]".into(),
        v => v.to_string(),
    }
}

/// Synthetic keys start with NUL, which no real id holds. (A real id spelled like one collides with
/// it.)
const SYNTHETIC: &str = "\u{0}";

/// Every entry under a key of its own, in list order. An entry without a key (none, or an empty
/// one) gets a positional synthetic key; a second entry with a key already taken is kept under a
/// synthetic one too, and reported as a conflict for `side`. `None` for a `null` entry.
fn index<'a>(
    field: &str,
    entries: &'a [Value],
    side: Option<Side>,
    conflicts: &mut Vec<Conflict>,
) -> Option<Vec<(Key, &'a Value)>> {
    let mut map: Vec<(Key, &Value)> = Vec::new();
    let mut n = 0;
    for x in entries {
        if x.is_null() {
            return None;
        }
        let raw = x.get(if field == "favorites" { "path" } else { "id" });
        let mut k = Key::of(raw.filter(|r| r.as_str() != Some("")));
        if k == Key::Missing {
            k = Key::Value(format!("{SYNTHETIC}missing:{n}").into());
            n += 1;
        } else if map.iter().any(|(m, _)| *m == k) {
            let id = k.raw();
            if let Some(side) = side {
                conflicts.push(Conflict::list(field, id.clone(), side));
            }
            k = Key::Value(format!("{SYNTHETIC}dup:{}:{n}", js_string(&id)).into());
            n += 1;
        }
        // `map.set(k, x)`: a key that is already there (a real id spelled like a synthetic one)
        // takes the new entry in its old place.
        match map.iter_mut().find(|(m, _)| *m == k) {
            Some(slot) => slot.1 = x,
            None => map.push((k, x)),
        }
    }
    Some(map)
}

/// A payload's list `field`, `None` where it is no list. A missing `sshGroups` is empty: an older
/// payload has none, which is an absence, not a deletion.
fn side<'a>(p: &'a Value, field: &str) -> Option<&'a [Value]> {
    match p.get(field) {
        None | Some(Value::Null) if field == "sshGroups" || no_say(field) => Some(&[]),
        v => v?.as_array().map(Vec::as_slice),
    }
}

/// The lists a side without them has no say on: the theme files (#943) and the Abouts (#1091).
fn no_say(field: &str) -> bool {
    field == themes::FIELD || field == ABOUT
}

/// [`side`], but a side without `themes` or the Abouts reads as `base` (#943, #1091).
fn side_or<'a>(p: &'a Value, field: &str, base: &'a [Value]) -> Option<&'a [Value]> {
    if no_say(field) && p.get(field).is_none() { Some(base) } else { side(p, field) }
}

fn get<'a>(map: &[(Key, &'a Value)], k: &Key) -> Option<&'a Value> {
    map.iter().find(|(m, _)| m == k).map(|(_, v)| *v)
}

/// Equal as `JSON.stringify` writes them, key order included.
fn same(a: &Value, b: &Value) -> bool {
    to_compact(a) == to_compact(b)
}

/// An entry gone from one side that `base` had is a delete, an add and a one-sided edit apply, a
/// two-sided different edit goes to `mine_newer` and is reported. Keys in the order mine has them,
/// then theirs. `None` for a list with a `null` entry.
// shortcut: linear key lookups, O(n^2) per list; lists are tens of entries.
fn merge_list(
    field: &str,
    sides: [&[Value]; 3],
    mine_newer: bool,
    conflicts: &mut Vec<Conflict>,
) -> Option<Vec<Value>> {
    let [base, mine, theirs] = sides;
    let b = index(field, base, None, conflicts)?;
    let m = index(field, mine, Some(Side::Mine), conflicts)?;
    let t = index(field, theirs, Some(Side::Theirs), conflicts)?;
    let mut keys: Vec<&Key> = Vec::new();
    for (k, _) in m.iter().chain(&t) {
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    let winner = if mine_newer { Side::Mine } else { Side::Theirs };
    let mut out = Vec::new();
    for k in keys {
        let (mv, tv, bv) = (get(&m, k), get(&t, k), get(&b, k));
        let entry = match (truthy(mv), truthy(tv)) {
            // Added on one side, or (when base had it) deleted on the other.
            (true, false) => mv.filter(|_| !truthy(bv)),
            (false, true) => tv.filter(|_| !truthy(bv)),
            (true, true) => {
                let (mv, tv) = (mv.expect("truthy"), tv.expect("truthy"));
                if same(mv, tv) {
                    Some(mv)
                } else if truthy(bv) && same(mv, bv.expect("truthy")) {
                    Some(tv)
                } else if truthy(bv) && same(tv, bv.expect("truthy")) {
                    Some(mv)
                } else {
                    conflicts.push(Conflict::list(field, k.raw(), winner));
                    Some(if mine_newer { mv } else { tv })
                }
            }
            (false, false) => None,
        };
        out.extend(entry.cloned());
    }
    Some(out)
}

/// Login sessions by presence, never by content (a token refresh rewrites them all the time). Every
/// session either side has, the newer side's where both do, only for accounts that survived the
/// merge; never a conflict. `None` when none is left.
fn merge_sessions(
    mine: &Value,
    theirs: &Value,
    mine_newer: bool,
    accounts: &[Value],
) -> Option<Value> {
    let empty = Map::new();
    let m = mine.get("claudeSessions").and_then(Value::as_object).unwrap_or(&empty);
    let t = theirs.get("claudeSessions").and_then(Value::as_object).unwrap_or(&empty);
    let ids: Vec<Key> = accounts.iter().map(|a| Key::of(a.get("id"))).collect();
    let mut out = Map::new();
    for k in m.keys().chain(t.keys().filter(|k| !m.contains_key(*k))) {
        if !ids.contains(&Key::Value(k.as_str().into())) {
            continue; // its account is gone
        }
        let session = match (m.get(k), t.get(k)) {
            (Some(mv), Some(_)) if mine_newer => mv,
            (_, Some(tv)) => tv,
            (mv, None) => mv.expect("one side has it"),
        };
        out.insert(k.clone(), session.clone());
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

/// The port forwards of `[base, mine, theirs]` as [`merge_list`] merges them; `None` where one of
/// them is no list of entries.
fn merge_forwards(
    sides: [Option<&Value>; 3],
    mine_newer: bool,
    conflicts: &mut Vec<Conflict>,
) -> Option<Value> {
    fn entries(v: Option<&Value>) -> Option<&[Value]> {
        v.map_or(Some(&[]), |v| v.as_array().map(Vec::as_slice))
    }
    let [base, mine, theirs] = sides;
    let sides = [entries(base)?, entries(mine)?, entries(theirs)?];
    merge_list(FORWARDS, sides, mine_newer, conflicts).map(Value::Array)
}

/// `mine` and `theirs` against `base`, their last common payload (`None`: none yet). Changes from
/// both sides survive; a two-sided clash goes to `mine` when its `updatedAt` is not older than
/// theirs, which in practice is always: `mine` is picked now, so the device that syncs last wins
/// (#772). Theirs is capped at `now` for that comparison, so a clock in the future cannot win every
/// clash (#235); the merged `updatedAt` is never lowered (#260). `None` for a side that `validate`
/// refuses (a `null` list entry, settings that are not an object): validate first. A base read from
/// disk as `null` (none before the first sync) is `None` here, not `Some(Null)`.
pub fn merge(base: Option<&Value>, mine: &Value, theirs: &Value, now: u64) -> Option<Merged> {
    let at = |p: &Value| p.get("updatedAt").and_then(Value::as_f64).unwrap_or(f64::NAN);
    let mine_newer = at(mine) >= at(theirs).min(now as f64);
    let empty = Map::new();
    let (ms, ts) = (mine.get("settings")?.as_object()?, theirs.get("settings")?.as_object()?);
    let bs = match base {
        Some(b) => b.get("settings")?.as_object()?,
        None => &empty,
    };
    let mut conflicts = Vec::new();
    let mut settings = ms.clone();
    let js = |v: Option<&Value>| v.map(to_compact::<Value>);
    for key in ms.keys().chain(ts.keys().filter(|k| !ms.contains_key(*k))) {
        let (mv, tv, bv) = (ms.get(key), ts.get(key), bs.get(key));
        let pick = if js(mv) == js(tv) || js(tv) == js(bv) {
            mv
        } else if js(mv) == js(bv) {
            tv
        } else if key == FORWARDS
            && let Some(both) = merge_forwards([bv, mv, tv], mine_newer, &mut conflicts)
        {
            // Changed on both sides: entry by entry, as the lists.
            settings.insert(key.clone(), both);
            continue;
        } else {
            let kept_from = if mine_newer { Side::Mine } else { Side::Theirs };
            conflicts.push(Conflict { field: key.clone(), id: None, kept_from });
            if mine_newer { mv } else { tv }
        };
        match pick {
            Some(v) => settings.insert(key.clone(), v.clone()),
            None => settings.shift_remove(key),
        };
    }

    let mut merged = Map::new();
    merged.insert("schema".into(), SCHEMA.into());
    merged.insert("settings".into(), settings.into());
    for field in LISTS {
        let b = match base {
            Some(base) => side(base, field)?,
            None => &[],
        };
        // A side without `themes` (an older vault, a pick that read no theme files) has no say:
        // it reads as the base, so it adds and deletes nothing; with neither side, no field.
        if no_say(field) && mine.get(field).is_none() && theirs.get(field).is_none() {
            continue;
        }
        let sides = [b, side_or(mine, field, b)?, side_or(theirs, field, b)?];
        let entries = merge_list(field, sides, mine_newer, &mut conflicts)?;
        if field == "claudeAccounts" {
            merged.insert(field.into(), entries.clone().into());
            if let Some(sessions) = merge_sessions(mine, theirs, mine_newer, &entries) {
                merged.insert("claudeSessions".into(), sessions);
            }
        } else {
            merged.insert(field.into(), entries.into());
        }
    }
    // An About goes with its workspace (#1091): one deleted on either side takes it along.
    let ids: Vec<Value> = merged
        .get("workspaces")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|w| w.get("id").cloned())
        .collect();
    if let Some(Value::Array(abouts)) = merged.get_mut(ABOUT) {
        abouts.retain(|a| a.get("id").is_some_and(|id| ids.contains(id)));
    }
    // A field of a later build passes on as the vault has it: that build merges it (#943).
    for (key, value) in theirs.as_object().into_iter().flatten() {
        if !KNOWN.contains(&key.as_str()) {
            merged.insert(key.clone(), value.clone());
        }
    }
    let newest = if at(mine) >= at(theirs) { &mine["updatedAt"] } else { &theirs["updatedAt"] };
    merged.insert("updatedAt".into(), newest.clone());
    Some(Merged { payload: Value::Object(merged), conflicts })
}

/// The merge for a local side that is no opinion of the user's (a first unlock, a config that fell
/// back to defaults): nothing on either side counts as deleted, the settings come from `theirs`,
/// and only list clashes are reported. One exception: this device's own port forwards (#387) are
/// data, not a setting, and join the vault's instead of being dropped.
pub fn merge_union(mine: &Value, theirs: &Value, now: u64) -> Option<Merged> {
    let mut merged = merge(None, mine, theirs, now)?;
    union_settings(&mut merged, mine, theirs);
    Some(merged)
}

/// [`merge`] for a round against `base`, except that settings whose base is empty (Settings kept
/// off before they ever merged here, [`freeze_off`]) have no ancestor: they merge as in
/// [`merge_union`]. Against `{}` every difference would clash and go to this device.
pub fn merge_round(base: Option<&Value>, mine: &Value, theirs: &Value, now: u64) -> Option<Merged> {
    let mut merged = merge(base, mine, theirs, now)?;
    if base.is_some_and(|b| b["settings"].as_object().is_some_and(|s| s.is_empty())) {
        union_settings(&mut merged, mine, theirs);
    }
    Some(merged)
}

/// What `base` still is an ancestor of, where the vault `theirs` does not go back to it
/// ([`crate::lineage`]): what that vault lacks was not deleted there for all this device knows, so
/// it stays, and the push brings it back. The price: one that was deleted elsewhere since comes
/// back too, and an entry that differs is a clash even where one side alone changed it: which one did
/// is not known. A setting that vault has is followed as ever.
pub fn shared_base(base: &Value, theirs: &Value) -> Value {
    let shared = |base: &Value, theirs: &Value, field: &str| -> Value {
        let there = |b: &&Value| list(theirs, field).iter().any(|t| same(t, b));
        list(base, field).iter().filter(there).cloned().collect()
    };
    let mut out = base.clone();
    for field in LISTS.into_iter().filter(|&f| base.get(f).is_some()) {
        out[field] = shared(base, theirs, field);
    }
    let (ours, there) = (&base["settings"], &theirs["settings"]);
    if let Some(settings) = out.get_mut("settings").and_then(Value::as_object_mut)
        && !settings.is_empty()
    {
        settings.retain(|key, _| there.get(key).is_some());
        // Always there: settings with nothing in common are not the empty ones of [`merge_round`].
        settings.insert(FORWARDS.into(), shared(ours, there, FORWARDS));
    }
    out
}

/// `merged` with [`merge_union`]'s settings: theirs, this device's own port forwards joined in,
/// and no setting reported as a clash.
fn union_settings(merged: &mut Merged, mine: &Value, theirs: &Value) {
    merged.payload["settings"] = theirs["settings"].clone();
    let forwards = |p: &Value| p["settings"][FORWARDS].clone();
    if let Some(all) = union_by_id(&forwards(mine), &forwards(theirs)) {
        merged.payload["settings"][FORWARDS] = all;
    }
    merged.conflicts.retain(|c| c.id.is_some() && c.field != FORWARDS);
}

/// `theirs` with each entry of `mine` whose `id` it lacks appended; `None` when `mine` adds
/// nothing. An entry without a text `id` is not carried.
fn union_by_id(mine: &Value, theirs: &Value) -> Option<Value> {
    let mut out = theirs.as_array().cloned().unwrap_or_default();
    let known: Vec<String> = out.iter().filter_map(|e| e["id"].as_str().map(Into::into)).collect();
    let new = |e: &&Value| e["id"].as_str().is_some_and(|id| !known.iter().any(|k| k == id));
    let extra: Vec<Value> = mine.as_array()?.iter().filter(new).cloned().collect();
    if extra.is_empty() {
        return None;
    }
    out.extend(extra);
    Some(out.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unwrap_a(enc: &str) -> Option<String> {
        enc.strip_prefix("A:").map(Into::into)
    }

    fn rewrap_b(plain: &str) -> Option<String> {
        Some(format!("B:{plain}"))
    }

    fn no_keystore(_: &str) -> Option<String> {
        None
    }

    fn spread(mut base: Value, over: Value) -> Value {
        for (k, v) in over.as_object().unwrap() {
            base[k.as_str()] = v.clone();
        }
        base
    }

    /// A config, `over` spread on top.
    fn config(over: Value) -> Config {
        let c = json!({
            "version": 1,
            "settings": {
                "shell": "system", "theme": "graphite", "fontSize": 14, "zoomScope": "global",
                "paneModifier": "alt", "frameSize": "normal", "renderer": "dom",
                "defaultClaudeAccountId": null, "startCommand": ""
            },
            "favorites": [{"label": "proj", "path": "/home/u/proj"}],
            "recents": ["/home/u/x"],
            "workspaces": [{"id": "w1", "name": "W", "rootCwd": "/home/u/w",
                "grid": {"rows": 1, "cols": 1}, "lastOpenedAt": 1}],
            "claudeAccounts": [{"id": "a1", "name": "Acct", "kind": "api-key",
                "apiKeyEnc": "SECRET"}],
            "sshProfiles": [{"id": "s1", "name": "prod", "host": "h", "passwordEnc": "SECRET"}],
            "lastLayout": null,
            "ui": {"sidebarVisible": true, "sidebarWidth": 220}
        });
        spread(c, over).as_object().unwrap().clone()
    }

    /// A payload, `over` spread on top.
    fn payload(over: Value, updated_at: u64) -> Value {
        let p = json!({
            "schema": 4,
            "settings": {"theme": "graphite", "fontSize": 14, "zoomScope": "global"},
            "claudeAccounts": [], "sshProfiles": [], "workspaces": [], "favorites": [],
            "updatedAt": updated_at
        });
        spread(p, over)
    }

    fn with_settings(over: Value, updated_at: u64) -> Value {
        let settings = spread(payload(json!({}), 1)["settings"].clone(), over);
        payload(json!({ "settings": settings }), updated_at)
    }

    const PAYLOAD_KEYS: &str =
        "schema,settings,claudeAccounts,sshProfiles,sshGroups,workspaces,favorites,updatedAt";

    fn keys(v: &Value) -> Vec<&str> {
        v.as_object().unwrap().keys().map(String::as_str).collect()
    }

    fn conflicts(m: &Merged) -> Value {
        m.conflicts.iter().map(Conflict::to_json).collect()
    }

    #[test]
    fn validate_takes_older_schemas_and_refuses_newer_ones_and_bad_shapes() {
        let good = payload(json!({}), 1);
        assert!(validate(&good));
        let with = |key: &str, v: Value| {
            let mut p = good.clone();
            p[key] = v;
            validate(&p)
        };
        for schema in [json!(0), json!(1), json!(4), json!(5)] {
            assert!(with("schema", schema));
        }
        for schema in [json!(6), json!(999), json!("4"), Value::Null] {
            assert!(!with("schema", schema));
        }
        let mut no_schema = good.clone();
        no_schema.as_object_mut().unwrap().shift_remove("schema");
        assert!(!validate(&no_schema));
        assert!(!with("workspaces", json!("nope")));
        assert!(!with("sshProfiles", Value::Null));
        assert!(!with("settings", json!([])));
        assert!(!with("settings", Value::Null));
        assert!(!with("workspaces", json!([null])));
        assert!(!with("favorites", json!(["x"])));
        assert!(!with("claudeAccounts", json!([[]])));
        assert!(!with("updatedAt", json!("5")));
        assert!(!with("claudeSessions", json!([])));
        assert!(!with("claudeSessions", Value::Null));
        assert!(with("claudeSessions", json!({"a1": "creds"})));
        assert!(!with("sshGroups", json!("nope")));
        assert!(!with("sshGroups", json!([null])));
        assert!(!with("sshGroups", json!([{"id": "g1", "name": "A", "memberIds": "web"}])));
        assert!(!with("sshGroups", json!([{"id": "g1", "name": "A"}])));
        assert!(with("sshGroups", json!([{"id": "g1", "name": "A", "memberIds": []}])));
        assert!(!validate(&Value::Null));
        assert!(!validate(&json!("x")));
    }

    #[test]
    fn validate_takes_themes_as_a_list_of_id_and_text() {
        let with = |themes: Value| validate(&payload(json!({ "themes": themes }), 1));
        assert!(validate(&payload(json!({}), 1)), "absent");
        assert!(with(json!([])));
        assert!(with(json!([{"id": "forest", "text": "{}"}])));
        for bad in [json!(5), Value::Null, json!([null]), json!([{"id": "forest"}])] {
            assert!(!with(bad.clone()), "{bad}");
        }
        assert!(!with(json!([{"id": 1, "text": "{}"}])));
        assert!(!with(json!([{"id": "forest", "text": {}}])));
    }

    /// A build of 4 refuses what this one writes, and stops syncing rather than dropping themes.
    #[test]
    fn the_schema_is_5() {
        assert_eq!(pick(&config(json!({})), 1, no_keystore, no_keystore)["schema"], 5);
        assert!(!validate(&payload(json!({ "schema": 6 }), 1)));
    }

    #[test]
    fn a_pick_carries_the_themes_of_the_config_view() {
        let themes = json!([{"id": "forest", "text": "{}"}]);
        let c = config(json!({ "themes": themes }));
        assert_eq!(pick(&c, 1, no_keystore, no_keystore)["themes"], themes);
        let without = pick(&config(json!({})), 1, no_keystore, no_keystore);
        assert!(without.get("themes").is_none(), "no view: no say, not an empty list");
    }

    #[test]
    fn apply_writes_no_themes_into_the_config() {
        let remote = payload(json!({ "themes": [{"id": "forest", "text": "{}"}] }), 1);
        assert!(apply(&config(json!({})), &remote, no_keystore).get("themes").is_none());
    }

    #[test]
    fn a_side_without_themes_adds_and_deletes_nothing() {
        let t = |ids: &[&str]| -> Value {
            ids.iter().map(|id| json!({"id": id, "text": "{}"})).collect()
        };
        let base = payload(json!({ "themes": t(&["a"]) }), 1);
        let bare = payload(json!({}), 2);
        let theirs = payload(json!({ "themes": t(&["a", "b"]) }), 3);
        let m = merge(Some(&base), &bare, &theirs, 9).unwrap();
        assert_eq!(m.payload["themes"], t(&["a", "b"]), "mine without the field deletes no a");
        let mine = payload(json!({ "themes": t(&["a", "c"]) }), 4);
        let m = merge(Some(&base), &mine, &bare, 9).unwrap();
        assert_eq!(m.payload["themes"], t(&["a", "c"]), "an older vault deletes nothing");
        let m = merge(Some(&base), &bare, &bare, 9).unwrap();
        assert!(m.payload.get("themes").is_none(), "neither side: no field");
    }

    fn about(entries: &[(&str, &str)]) -> Value {
        entries.iter().map(|(id, text)| json!({"id": id, "text": text})).collect()
    }

    fn ws(ids: &[(&str, u64)]) -> Value {
        ids.iter().map(|(id, at)| json!({"id": id, "name": id, "lastOpenedAt": at})).collect()
    }

    #[test]
    fn validate_takes_abouts_as_a_list_of_id_and_text() {
        let with = |abouts: Value| validate(&payload(json!({ ABOUT: abouts }), 1));
        assert!(with(json!([])));
        assert!(with(about(&[("w1", "A")])));
        for bad in [json!(5), Value::Null, json!([null]), json!([{"id": "w1"}])] {
            assert!(!with(bad.clone()), "{bad}");
        }
    }

    /// #1091: WHEN Settings Sync syncs workspaces THEN the About is the same on the other device,
    /// also when the same workspace was opened on another device in the same round.
    #[test]
    fn an_about_survives_an_open_of_its_workspace_elsewhere() {
        let base = payload(json!({"workspaces": ws(&[("w1", 1)])}), 1);
        let mine =
            payload(json!({"workspaces": ws(&[("w1", 1)]), ABOUT: about(&[("w1", "Shop")])}), 10);
        let theirs = payload(json!({"workspaces": ws(&[("w1", 50)])}), 20);
        // This device syncs first: the vault gets its About.
        let m = merge(Some(&base), &mine, &theirs, u64::MAX).unwrap();
        assert_eq!(m.payload["workspaces"], ws(&[("w1", 50)]));
        assert_eq!(m.payload[ABOUT], about(&[("w1", "Shop")]));
        assert!(m.conflicts.is_empty(), "{:?}", conflicts(&m));
        // The other device, newer, merges it in: the open there does not drop the text.
        let m2 = merge(Some(&base), &theirs, &m.payload, u64::MAX).unwrap();
        assert_eq!(m2.payload[ABOUT], about(&[("w1", "Shop")]));
        let applied = apply(&config(json!({})), &m2.payload, no_keystore);
        assert_eq!(applied[ABOUT], about(&[("w1", "Shop")]));
    }

    #[test]
    fn a_two_sided_about_goes_to_the_newer_side_under_its_workspaces_name() {
        let w = ws(&[("w1", 1)]);
        let base = payload(json!({"workspaces": w, ABOUT: about(&[("w1", "old")])}), 1);
        let mine = payload(json!({"workspaces": w, ABOUT: about(&[("w1", "mine")])}), 30);
        let theirs = payload(json!({"workspaces": w, ABOUT: about(&[("w1", "theirs")])}), 20);
        let m = merge(Some(&base), &mine, &theirs, u64::MAX).unwrap();
        assert_eq!(m.payload[ABOUT], about(&[("w1", "mine")]));
        let want = json!([{"kind": "list", "field": ABOUT, "id": "w1", "keptFrom": "mine"}]);
        assert_eq!(conflicts(&m), want);
    }

    /// #1091: WHEN a saved workspace is deleted THEN its About goes too, on every device.
    #[test]
    fn an_about_goes_with_a_workspace_deleted_elsewhere() {
        let both = ws(&[("w1", 1), ("w2", 1)]);
        let abouts = about(&[("w1", "One"), ("w2", "Two")]);
        let base = payload(json!({"workspaces": both, ABOUT: abouts}), 1);
        let mine = payload(json!({"workspaces": both, ABOUT: abouts}), 10);
        let theirs = payload(json!({"workspaces": ws(&[("w2", 1)]), ABOUT: abouts}), 20);
        let m = merge(Some(&base), &mine, &theirs, u64::MAX).unwrap();
        assert_eq!(m.payload[ABOUT], about(&[("w2", "Two")]));
        let applied = apply(&config(json!({ ABOUT: abouts })), &m.payload, no_keystore);
        assert_eq!(applied[ABOUT], about(&[("w2", "Two")]));
    }

    #[test]
    fn a_side_without_abouts_adds_and_deletes_none() {
        let w = ws(&[("w1", 1), ("w2", 1)]);
        let base = payload(json!({"workspaces": w, ABOUT: about(&[("w1", "A")])}), 1);
        let bare = payload(json!({"workspaces": w}), 2);
        let theirs =
            payload(json!({"workspaces": w, ABOUT: about(&[("w1", "A"), ("w2", "B")])}), 3);
        let m = merge(Some(&base), &bare, &theirs, 9).unwrap();
        assert_eq!(m.payload[ABOUT], about(&[("w1", "A"), ("w2", "B")]));
        let m = merge(Some(&base), &bare, &bare, 9).unwrap();
        assert!(m.payload.get(ABOUT).is_none(), "neither side: no field");
        // A config that never had one says nothing; one whose last About went says so.
        assert!(pick(&config(json!({})), 1, no_keystore, no_keystore).get(ABOUT).is_none());
        let emptied = config(json!({ ABOUT: [] }));
        assert_eq!(pick(&emptied, 1, no_keystore, no_keystore)[ABOUT], json!([]));
        // A hand-edited entry stays out, so the payload still reads; a list that is none says
        // nothing.
        let edited = config(json!({ ABOUT: [{"id": "w1", "text": "A"}, {"id": "w2"}, 5] }));
        let picked = pick(&edited, 1, no_keystore, no_keystore);
        assert_eq!(picked[ABOUT], about(&[("w1", "A")]));
        assert!(validate(&picked));
        let odd = config(json!({ ABOUT: {"w1": "A"} }));
        assert!(pick(&odd, 1, no_keystore, no_keystore).get(ABOUT).is_none());
        assert!(apply(&config(json!({})), &bare, no_keystore).get(ABOUT).is_none());
    }

    /// #1091: a device that keeps Workspaces off keeps its Abouts too.
    #[test]
    fn the_workspaces_area_kept_off_keeps_the_abouts() {
        let off = [Area::Workspaces];
        let w = ws(&[("w1", 1)]);
        let base = payload(json!({"workspaces": w}), 1);
        let mine = payload(json!({"workspaces": w, ABOUT: about(&[("w1", "mine")])}), 10);
        let theirs = payload(json!({"workspaces": w, ABOUT: about(&[("w1", "theirs")])}), 20);
        let m = merge(Some(&base), &hold_off(&mine, &theirs, &off), &theirs, u64::MAX).unwrap();
        assert_eq!(m.payload[ABOUT], about(&[("w1", "theirs")]), "the vault's stays");
        let local = config(json!({"workspaces": w, ABOUT: about(&[("w1", "mine")])}));
        let applied = keep_off(apply(&local, &m.payload, no_keystore), &local, &off);
        assert_eq!(applied[ABOUT], about(&[("w1", "mine")]), "this device's stays");
        let kept = freeze_off(m.payload.clone(), Some(&base), &off);
        assert_eq!(kept[ABOUT], json!([]), "a base without Abouts stays without one");
        let fresh = freeze_off(m.payload, None, &off);
        assert_eq!(fresh[ABOUT], json!([]));
    }

    #[test]
    fn a_field_this_build_does_not_know_passes_on_as_the_vault_has_it() {
        let layouts = json!([{"id": "l1", "cells": 4}]);
        let base = payload(json!({}), 1);
        let theirs = payload(json!({ "layouts": layouts }), 3);
        let m = merge(Some(&base), &payload(json!({}), 2), &theirs, 9).unwrap();
        assert_eq!(m.payload["layouts"], layouts);
        assert!(known_only(m.payload).get("layouts").is_none());
    }

    #[test]
    fn a_pick_leaves_out_what_stays_here_and_decrypts_the_secrets() {
        let mut c = config(json!({
            "claudeAccounts": [{"id": "c1", "name": "work", "kind": "api-key",
                "apiKeyEnc": "A:sk-123"}],
            "sshProfiles": [{"id": "s1", "name": "box", "host": "h", "passwordEnc": "A:pw-xyz"}],
            "pathLinks": {"links": {"workspace:w1": "LOCAL-ONLY-OVERRIDE"}},
            "recents": ["LOCAL-ONLY-RECENT"]
        }));
        c["settings"]["scrollback"] = 25000.into();
        c["settings"]["keybindings"] = json!({"sidebar": "Ctrl+Shift+B"});
        let p = pick(&c, 4242, unwrap_a, no_keystore);
        assert_eq!(keys(&p).join(","), PAYLOAD_KEYS);
        assert_eq!((p["schema"].clone(), p["updatedAt"].clone()), (json!(5), json!(4242)));
        assert_eq!(
            keys(&p["settings"]).join(","),
            "theme,fontSize,zoomScope,frameSize,renderer,defaultClaudeAccountId,startCommand"
        );
        assert_eq!(
            p["claudeAccounts"].to_string(),
            r#"[{"id":"c1","name":"work","kind":"api-key","apiKeyPlain":"sk-123"}]"#
        );
        assert_eq!(p["sshProfiles"][0]["passwordPlain"], "pw-xyz");
        let wire = p.to_string();
        let leaks = ["LOCAL-ONLY", "pathLinks", "apiKeyEnc", "passwordEnc", "scrollback", "Ctrl+"];
        for leak in leaks {
            assert!(!wire.contains(leak), "{leak}");
        }
        assert_eq!(p["workspaces"], c["workspaces"]);
        assert_eq!(p["favorites"], c["favorites"]);
        // A secret this device cannot read is left out, not sent empty.
        let unread = pick(&c, 1, no_keystore, no_keystore);
        assert_eq!(keys(&unread["claudeAccounts"][0]), ["id", "name", "kind"]);
    }

    #[test]
    fn a_pick_takes_login_sessions_and_mends_group_members() {
        let c = config(json!({
            "claudeAccounts": [
                {"id": "L1", "name": "Work", "kind": "login"},
                {"id": "c1", "name": "api", "kind": "api-key", "apiKeyEnc": "A:sk"}
            ],
            "sshGroups": [
                {"id": "g1", "name": "A", "memberIds": "web"},
                {"id": "g2", "name": "B"},
                {"id": "g3", "memberIds": ["s1"], "name": "C"}
            ]
        }));
        let creds = |id: &str| (id != "c1").then(|| format!("CREDS-{id}"));
        let p = pick(&c, 100, unwrap_a, creds);
        assert_eq!(p["claudeSessions"], json!({"L1": "CREDS-L1"}));
        assert_eq!(keys(&p)[2..4], ["claudeAccounts", "claudeSessions"]);
        assert_eq!(
            p["sshGroups"].to_string(),
            concat!(
                r#"[{"id":"g1","name":"A","memberIds":[]},{"id":"g2","name":"B","memberIds":[]},"#,
                r#"{"id":"g3","memberIds":["s1"],"name":"C"}]"#
            )
        );
        assert!(pick(&c, 100, unwrap_a, no_keystore).get("claudeSessions").is_none());
    }

    #[test]
    fn apply_rewraps_each_secret_for_this_device_and_never_writes_a_plain_one() {
        let remote = pick(
            &config(json!({
                "claudeAccounts": [{"id": "c1", "name": "work", "kind": "api-key",
                    "apiKeyEnc": "A:sk-123"}],
                "sshProfiles": [{"id": "s1", "name": "box", "host": "h", "passwordEnc": "A:pw-xyz"}]
            })),
            100,
            unwrap_a,
            |_| Some("CREDS".into()),
        );
        let empty = config(json!({"claudeAccounts": [], "sshProfiles": []}));
        let out = apply(&empty, &remote, rewrap_b);
        assert_eq!(out["claudeAccounts"][0]["apiKeyEnc"], "B:sk-123");
        assert_eq!(out["sshProfiles"][0]["passwordEnc"], "B:pw-xyz");
        let bare = apply(&empty, &remote, no_keystore);
        assert_eq!(keys(&bare["claudeAccounts"][0]), ["id", "name", "kind"]);
        for out in [&out, &bare] {
            let wire = Value::Object(out.clone()).to_string();
            for leak in ["Plain", "claudeSessions", "CREDS"] {
                assert!(!wire.contains(leak), "{leak}");
            }
        }
        // Without a keystore the plaintext is gone in any form.
        assert!(!Value::Object(bare).to_string().contains("sk-123"));

        // No keystore, or no secret in the payload: the local one stays.
        let local = config(json!({
            "claudeAccounts": [{"id": "c1", "name": "work", "kind": "api-key",
                "apiKeyEnc": "B:old"}],
            "sshProfiles": [{"id": "s1", "name": "box", "host": "h", "passwordEnc": "B:old-pw"}]
        }));
        let kept = apply(&local, &remote, no_keystore);
        assert_eq!(kept["claudeAccounts"][0]["apiKeyEnc"], "B:old");
        assert_eq!(kept["sshProfiles"][0]["passwordEnc"], "B:old-pw");
        let account = json!({"id": "c1", "name": "work", "kind": "api-key"});
        let older = payload(json!({ "claudeAccounts": [account] }), 50);
        assert_eq!(apply(&local, &older, rewrap_b)["claudeAccounts"][0]["apiKeyEnc"], "B:old");
    }

    #[test]
    fn apply_keeps_what_belongs_to_this_device() {
        let links = json!({"links": {"workspace:w1": "MY-LOCAL"}});
        let mut local = config(json!({"pathLinks": links, "sshGroups": []}));
        local["settings"]["shell"] = "pwsh".into();
        local["settings"]["paneModifier"] = "ctrl-shift".into();
        local["settings"]["scrollback"] = 1000.into();
        let mut remote = pick(&config(json!({})), 100, unwrap_a, no_keystore);
        let theirs = json!({"shell": "zsh", "paneModifier": "cmd", "scrollback": 25000,
            "keybindings": {"find": null}, "theme": "ocean"});
        remote["settings"] = spread(remote["settings"].clone(), theirs);
        remote["ui"] = json!({"sidebarWidth": 999});
        remote["workspaces"][0]["name"] = "From peer".into();

        let out = apply(&local, &remote, rewrap_b);
        let s = &out["settings"];
        assert_eq!(s["shell"], "pwsh");
        assert_eq!(s["paneModifier"], "ctrl-shift");
        assert_eq!(s["scrollback"], 1000);
        assert_eq!(s["theme"], "ocean");
        assert!(s.get("keybindings").is_none());
        assert_eq!(out["ui"], local["ui"]);
        assert_eq!(out["pathLinks"], local["pathLinks"]);
        assert_eq!(out["recents"], local["recents"]);
        assert_eq!(out["workspaces"][0]["name"], "From peer");
        assert_eq!(out.keys().collect::<Vec<_>>(), local.keys().collect::<Vec<_>>());
        // A device that never chose these gets no key for them.
        let none = apply(&config(json!({})), &remote, rewrap_b);
        assert!(none["settings"].get("scrollback").is_none());
        assert!(none["settings"].get("keybindings").is_none());
    }

    #[test]
    fn apply_takes_groups_only_when_the_payload_has_the_field() {
        let groups = json!([{"id": "g1", "name": "A", "memberIds": ["s1"]}]);
        let local = config(json!({ "sshGroups": groups }));
        assert_eq!(apply(&local, &payload(json!({}), 1), rewrap_b)["sshGroups"], groups);
        let emptied = payload(json!({"sshGroups": []}), 1);
        assert_eq!(apply(&local, &emptied, rewrap_b)["sshGroups"], json!([]));
    }

    #[test]
    fn merge_keeps_one_sided_changes_from_both_devices() {
        let base = payload(json!({}), 1);
        let mine = with_settings(json!({"theme": "ocean"}), 10);
        let profile = json!({"id": "s1", "name": "prod", "host": "h"});
        let theirs = payload(json!({ "sshProfiles": [profile] }), 20);
        let m = merge(Some(&base), &mine, &theirs, u64::MAX).unwrap();
        assert_eq!(m.payload["settings"]["theme"], "ocean");
        assert_eq!(m.payload["sshProfiles"], theirs["sshProfiles"]);
        assert!(m.conflicts.is_empty());

        // A key only theirs has comes along; one mine dropped stays dropped; mine's order holds.
        let theirs = with_settings(json!({"brandNewFlag": true}), 20);
        let mut mine = payload(json!({}), 10);
        mine["settings"].as_object_mut().unwrap().shift_remove("theme");
        let m = merge(Some(&base), &mine, &theirs, u64::MAX).unwrap();
        assert_eq!(keys(&m.payload["settings"]), ["fontSize", "zoomScope", "brandNewFlag"]);
        assert!(m.conflicts.is_empty());
        assert_eq!(keys(&m.payload).join(","), PAYLOAD_KEYS);
    }

    #[test]
    fn an_area_kept_off_passes_the_vault_through_and_keeps_this_devices_copy() {
        let off = [Area::Settings, Area::Workspaces, Area::SshGroups];
        let base = payload(json!({}), 1);
        let mine = payload(json!({"workspaces": [{"id": "w-mine"}]}), 10);
        let mine = spread(mine, json!({"settings": {"theme": "mine"}, "sshGroups": []}));
        let theirs = payload(json!({"workspaces": [{"id": "w-theirs"}]}), 20);
        let m = merge(Some(&base), &hold_off(&mine, &theirs, &off), &theirs, u64::MAX).unwrap();
        assert_eq!(m.payload["settings"], theirs["settings"]);
        assert_eq!(m.payload["workspaces"], theirs["workspaces"]);
        assert!(m.conflicts.is_empty());

        let local = json!({"settings": {"theme": "mine"}, "workspaces": [{"id": "w-mine"}]});
        let config = config(local);
        let applied = keep_off(apply(&config, &m.payload, rewrap_b), &config, &off);
        assert_eq!(applied["settings"], config["settings"]);
        assert_eq!(applied["workspaces"], config["workspaces"]);
        assert!(applied.get("sshGroups").is_none(), "{applied:?}");
    }

    #[test]
    fn the_base_of_an_area_kept_off_stays_as_it_was_or_starts_empty() {
        let prev = payload(json!({"workspaces": [{"id": "w-old"}]}), 1);
        let next = payload(json!({"workspaces": [{"id": "w-new"}]}), 2);
        let kept = freeze_off(next.clone(), Some(&prev), &[Area::Workspaces]);
        assert_eq!(kept["workspaces"], prev["workspaces"]);
        assert_eq!(kept["settings"], next["settings"]);
        assert_eq!(kept["updatedAt"], 2);
        let all = [Area::Settings, Area::Workspaces, Area::ClaudeSessions, Area::SshGroups];
        let fresh = freeze_off(spread(next, json!({"claudeSessions": {"a": "s"}})), None, &all);
        assert_eq!(fresh["settings"], json!({}));
        assert_eq!(fresh["workspaces"], json!([]));
        assert!(fresh.get("claudeSessions").is_none());
        assert!(validate(&fresh));
    }

    #[test]
    fn a_two_sided_setting_goes_to_the_newer_side_but_not_to_a_clock_in_the_future() {
        let base = payload(json!({}), 1);
        let m = merge(
            Some(&base),
            &with_settings(json!({"fontSize": 16}), 10),
            &with_settings(json!({"fontSize": 20}), 30),
            u64::MAX,
        )
        .unwrap();
        assert_eq!(m.payload["settings"]["fontSize"], 20);
        assert_eq!(
            conflicts(&m).to_string(),
            r#"[{"kind":"scalar","field":"fontSize","keptFrom":"theirs"}]"#
        );

        // #235: a device a century ahead does not win every clash.
        let skewed = with_settings(json!({"fontSize": 20}), 5_000_000_000_000);
        let local = with_settings(json!({"fontSize": 16}), 2000);
        let m = merge(Some(&base), &local, &skewed, 2000).unwrap();
        assert_eq!(m.payload["settings"]["fontSize"], 16);
        assert_eq!(m.conflicts[0].kept_from, Side::Mine);
        // #260: but the stamp is never lowered.
        assert_eq!(m.payload["updatedAt"], 5_000_000_000_000u64);
        let honest = with_settings(json!({"fontSize": 20}), 1900);
        let m = merge(Some(&base), &with_settings(json!({"fontSize": 16}), 1000), &honest, 2000);
        assert_eq!(m.unwrap().payload["settings"]["fontSize"], 20);
        let m = merge(Some(&base), &payload(json!({}), 300), &payload(json!({}), 700), 2000);
        assert_eq!(m.unwrap().payload["updatedAt"], 700);
    }

    #[test]
    fn a_null_entry_or_bad_settings_cannot_be_merged() {
        let good = payload(json!({}), 1);
        assert!(merge(Some(&good), &payload(json!({"workspaces": [null]}), 2), &good, 9).is_none());
        assert!(merge(Some(&good), &good, &payload(json!({"sshGroups": [null]}), 2), 9).is_none());
        assert!(merge(Some(&good), &payload(json!({"settings": null}), 2), &good, 9).is_none());
        assert!(merge(None, &good, &good, 9).is_some());
    }

    #[test]
    fn sessions_merge_by_presence_and_follow_their_accounts() {
        let login = json!({"claudeAccounts": [{"id": "L1", "name": "Work", "kind": "login"}]});
        let with = |session: Option<&str>, at: u64| {
            let mut p = payload(login.clone(), at);
            if let Some(s) = session {
                p["claudeSessions"] = json!({ "L1": s });
            }
            p
        };
        let m = merge(Some(&with(None, 1)), &with(None, 5), &with(Some("REMOTE"), 3), 9).unwrap();
        assert_eq!(m.payload["claudeSessions"], json!({"L1": "REMOTE"}));
        assert!(m.conflicts.is_empty());
        let m = merge(Some(&with(Some("B"), 1)), &with(Some("MINE"), 9), &with(Some("T"), 4), 9);
        let m = m.unwrap();
        assert_eq!(m.payload["claudeSessions"], json!({"L1": "MINE"}));
        assert!(m.conflicts.is_empty());
        // Mine deleted the account: its session goes with it.
        let gone = payload(json!({"claudeSessions": {"L1": "X"}}), 9);
        let m = merge(Some(&with(Some("C"), 1)), &gone, &with(Some("C"), 4), 9).unwrap();
        assert_eq!(m.payload["claudeAccounts"], json!([]));
        assert!(m.payload.get("claudeSessions").is_none());
    }

    fn vault() -> Value {
        payload(
            json!({
                "claudeAccounts": [{"id": "a1", "name": "Acct", "kind": "api-key",
                    "apiKeyPlain": "sk-live"}],
                "sshProfiles": [{"id": "s1", "name": "prod", "host": "h",
                    "passwordPlain": "pw-live"}]
            }),
            10,
        )
    }

    fn unreadable() -> Value {
        payload(
            json!({
                "claudeAccounts": [{"id": "a1", "name": "Acct", "kind": "api-key"}],
                "sshProfiles": [{"id": "s1", "name": "prod", "host": "h"}]
            }),
            20,
        )
    }

    fn secrets(p: &Value) -> [Option<&str>; 2] {
        let key = p["claudeAccounts"][0]["apiKeyPlain"].as_str();
        [key, p["sshProfiles"][0]["passwordPlain"].as_str()]
    }

    /// One profile `s1` in a payload, `extra` spread on it.
    fn profile(extra: Value) -> Value {
        let mut p = json!({"id": "s1", "name": "box", "host": "h"});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        payload(json!({ "sshProfiles": [p] }), 50)
    }

    fn holding(enc: &str) -> Config {
        config(
            json!({"sshProfiles": [{"id": "s1", "name": "box", "host": "h", "passwordEnc": enc}]}),
        )
    }

    #[test]
    fn a_removed_secret_leaves_this_device_and_a_lost_one_does_not() {
        let held = holding("B:old");
        let out = apply(&held, &profile(json!({"secretRemoved": true})), rewrap_b);
        assert_eq!(out["sshProfiles"][0].get("passwordEnc"), None);
        // It stays for this device's own round, which must not read as taking the removal back.
        assert_eq!(out["sshProfiles"][0]["secretRemoved"], true);
        // The same payload without the marker is a device that only lost its copy.
        let lost = apply(&held, &profile(json!({})), rewrap_b);
        assert_eq!(lost["sshProfiles"][0]["passwordEnc"], "B:old");
        // A marker that is not `true` says nothing, and goes.
        let odd = apply(&held, &profile(json!({"secretRemoved": false})), rewrap_b);
        assert_eq!(odd["sshProfiles"][0]["passwordEnc"], "B:old");
        assert_eq!(odd["sshProfiles"][0].get("secretRemoved"), None);
    }

    #[test]
    fn a_marker_beside_a_secret_is_stale_and_costs_no_secret() {
        let (held, both) =
            (holding("B:old"), profile(json!({"secretRemoved": true, "passwordPlain": "pw"})));
        let fresh = apply(&held, &both, rewrap_b);
        assert_eq!(fresh["sshProfiles"][0]["passwordEnc"], "B:pw");
        assert_eq!(fresh["sshProfiles"][0].get("secretRemoved"), None);
        // No keystore to take the new one: the local one stays, as for any payload.
        let locked = apply(&held, &both, no_keystore);
        assert_eq!(locked["sshProfiles"][0]["passwordEnc"], "B:old");
        assert_eq!(locked["sshProfiles"][0].get("secretRemoved"), None);
    }

    #[test]
    fn a_config_holding_a_secret_sends_no_removal_even_one_it_cannot_read() {
        let stale = config(json!({"sshProfiles": [
            {"id": "s1", "host": "h", "secretRemoved": true, "passwordEnc": "A:pw"},
            {"id": "s2", "host": "h", "secretRemoved": true, "passwordEnc": "other"},
            {"id": "s3", "host": "h", "secretRemoved": true}
        ]}));
        let picked = pick(&stale, 60, unwrap_a, no_keystore);
        assert_eq!(
            picked["sshProfiles"],
            json!([
                {"id": "s1", "host": "h", "passwordPlain": "pw"},
                {"id": "s2", "host": "h"},
                {"id": "s3", "host": "h", "secretRemoved": true}
            ])
        );
    }

    #[test]
    fn a_removal_takes_the_copy_it_names_and_no_other() {
        let held = |id: &str| {
            config(json!({"sshProfiles": [{"id": "s1", "name": "box", "host": "h",
                "secretId": id, "passwordEnc": "B:mine"}]}))
        };
        let removal = profile(json!({"secretId": "g1", "secretRemoved": true}));
        let out = apply(&held("g1"), &removal, rewrap_b);
        assert_eq!(out["sshProfiles"][0].get("passwordEnc"), None);
        assert_eq!(out["sshProfiles"][0]["secretRemoved"], true);
        // A newer password stays, as what it is, so this device's next round pushes it back.
        let out = apply(&held("g2"), &removal, rewrap_b);
        assert_eq!(out["sshProfiles"][0]["passwordEnc"], "B:mine");
        assert_eq!(out["sshProfiles"][0]["secretId"], "g2");
        assert_eq!(out["sshProfiles"][0].get("secretRemoved"), None);
        // So does a copy without an id against a removal that names one.
        let out = apply(&holding("B:mine"), &removal, rewrap_b);
        assert_eq!(out["sshProfiles"][0]["passwordEnc"], "B:mine");
        assert_eq!(out["sshProfiles"][0].get("secretId"), None);
        // And with no copy here there is nothing to keep: the removal is taken as it is.
        let out = apply(&config(json!({"sshProfiles": []})), &removal, rewrap_b);
        assert_eq!(out["sshProfiles"][0]["secretRemoved"], true);
        // A plain this device cannot rewrap: its copy stays, and it may be the newer one, so it
        // stays what it is.
        let other = profile(json!({"secretId": "g3", "passwordPlain": "pw"}));
        let out = apply(&held("g2"), &other, no_keystore);
        assert_eq!(out["sshProfiles"][0]["passwordEnc"], "B:mine");
        assert_eq!(out["sshProfiles"][0]["secretId"], "g2");
    }

    #[test]
    fn a_secret_filled_in_from_the_vault_comes_with_the_vaults_id() {
        let unread = profile(json!({"secretId": "g1"}));
        for theirs in [
            profile(json!({"secretId": "g2", "passwordPlain": "pw"})),
            profile(json!({"passwordPlain": "pw"})),
        ] {
            let out = keep_unreadable_secrets(&unread, &unread, &theirs, &holding("other"), true);
            // Key order too: anything else is a clash, not an idle round.
            assert!(same(&out["sshProfiles"][0], &theirs["sshProfiles"][0]), "{out}");
        }
    }

    #[test]
    fn a_secret_removed_without_a_keystore_is_not_put_back_from_the_vault() {
        let marked = payload(
            json!({"sshProfiles": [{"id": "s1", "name": "prod", "host": "h",
                "secretRemoved": true}]}),
            20,
        );
        let bare = config(json!({"sshProfiles": [{"id": "s1", "name": "prod", "host": "h"}]}));
        let out = keep_unreadable_secrets(&marked, &marked, &vault(), &bare, false);
        assert_eq!(out["sshProfiles"][0].get("passwordPlain"), None);
        assert_eq!(out["sshProfiles"][0]["secretRemoved"], true);
    }

    #[test]
    fn a_secret_this_device_cannot_read_is_put_back_from_the_vault() {
        let live = [Some("sk-live"), Some("pw-live")];
        let held = config(json!({}));
        let bare = config(json!({
            "claudeAccounts": [{"id": "a1", "name": "Acct", "kind": "api-key"}],
            "sshProfiles": [{"id": "s1", "name": "prod", "host": "h"}]
        }));
        // No keystore at all (whose config holds no ciphertext either).
        let out = keep_unreadable_secrets(&unreadable(), &unreadable(), &vault(), &bare, false);
        assert_eq!(secrets(&out), live);
        // A keystore, and a local ciphertext that did not decrypt.
        let out = keep_unreadable_secrets(&unreadable(), &unreadable(), &vault(), &held, true);
        assert_eq!(secrets(&out), live);
        // A keystore and no ciphertext: the user removed it, and that goes out.
        let out = keep_unreadable_secrets(&unreadable(), &unreadable(), &vault(), &bare, true);
        assert_eq!(secrets(&out), [None, None]);
        // A secret this device reads, changed or not, stays its own.
        let mine = payload(
            json!({
                "claudeAccounts": [{"id": "a1", "name": "Acct", "kind": "api-key",
                    "apiKeyPlain": "sk-mine"}],
                "sshProfiles": [{"id": "s1", "name": "prod", "host": "h",
                    "passwordPlain": "pw-mine"}]
            }),
            20,
        );
        let out = keep_unreadable_secrets(&mine, &mine, &vault(), &held, true);
        assert_eq!(secrets(&out), [Some("sk-mine"), Some("pw-mine")]);
        // Nothing to put back where the vault has none.
        let none = unreadable();
        let out = keep_unreadable_secrets(&none, &none, &none, &bare, false);
        assert_eq!(secrets(&out), [None, None]);
    }

    #[test]
    fn without_the_repair_the_merge_would_push_the_deletion() {
        let (v, mine) = (vault(), unreadable());
        let m = merge(Some(&v), &mine, &v, 21).unwrap();
        assert!(m.payload["claudeAccounts"][0].get("apiKeyPlain").is_none());
        assert!(m.conflicts.is_empty());
        let repaired = keep_unreadable_secrets(&m.payload, &mine, &v, &config(json!({})), false);
        assert_eq!(repaired["claudeAccounts"][0]["apiKeyPlain"], "sk-live");
        assert_eq!(keys(&repaired), keys(&m.payload));
    }

    #[test]
    fn the_on_state_of_forwards_stays_on_this_device() {
        let mut c = config(json!({}));
        c["settings"]["portForwards"] = json!([{"id": "a1"}]);
        c["settings"]["portForwardsOn"] = json!({"a1": "fp"});
        let p = pick(&c, 1, unwrap_a, |_| None);
        assert_eq!(p["settings"]["portForwards"], json!([{"id": "a1"}]));
        assert!(p["settings"].get("portForwardsOn").is_none());
        let out = apply(&c, &with_settings(json!({"portForwards": []}), 2), rewrap_b);
        assert_eq!(out["settings"]["portForwardsOn"], json!({"a1": "fp"}));
        assert_eq!(out["settings"]["portForwards"], json!([]));
    }

    /// #815: a theme file lives in this device's folder; the built-in theme still syncs.
    #[test]
    fn the_theme_file_is_never_synced() {
        let mut c = config(json!({}));
        c["settings"]["theme"] = json!("nord");
        c["settings"]["themeFile"] = json!("forest");
        c["settings"]["themeFileUnpicked"] = json!(true);
        let follow = json!({"day": {"theme": "light"}, "night": {"themeFile": "forest"}});
        c["settings"]["themeSystem"] = follow.clone();
        let p = pick(&c, 1, unwrap_a, |_| None);
        assert!(p["settings"].get("themeFile").is_none());
        assert!(p["settings"].get("themeFileUnpicked").is_none());
        assert!(p["settings"].get("themeSystem").is_none());
        assert_eq!(p["settings"]["theme"], "nord");
        let theirs = with_settings(json!({"theme": "light", "themeFile": "desert"}), 2);
        let out = apply(&c, &theirs, rewrap_b);
        assert_eq!(out["settings"]["themeFile"], "forest");
        assert_eq!(out["settings"]["themeSystem"], follow);
        assert_eq!(out["settings"]["theme"], "light");
    }

    /// #483: agents acting without a card here does not switch the questions off elsewhere.
    #[test]
    fn allow_all_for_agents_stays_on_this_device() {
        let mut c = config(json!({}));
        c["settings"]["agentToolsAllowAll"] = json!(true);
        c["settings"]["agentToolsAllowed"] = json!({"open_url": false});
        c["settings"]["agentToolsServers"] = json!({"p1": "v10"});
        c["settings"]["keepTerminals"] = json!("always");
        c["settings"]["catPettedAt"] = json!(1_700_000_000_000u64);
        c["settings"]["titleBarCat"] = json!(false);
        let p = pick(&c, 1, unwrap_a, |_| None);
        assert!(p["settings"].get("keepTerminals").is_none(), "#765: this device's processes");
        assert!(p["settings"].get("catPettedAt").is_none(), "#748: this device's cat");
        assert_eq!(p["settings"]["titleBarCat"], json!(false), "#748: the switch syncs");
        assert!(p["settings"].get("agentToolsAllowAll").is_none());
        assert!(p["settings"].get("agentToolsAllowed").is_none());
        assert!(p["settings"].get("agentToolsServers").is_none());
        let theirs = with_settings(
            json!({"agentToolsAllowAll": false, "agentToolsAllowed": {"ssh_run": true}}),
            2,
        );
        let out = apply(&c, &theirs, rewrap_b);
        assert_eq!(out["settings"]["agentToolsAllowAll"], json!(true));
        assert_eq!(out["settings"]["agentToolsAllowed"], json!({"open_url": false}));
    }

    /// #500: what runs here is this device's; a payload naming commands as confirmed changes
    /// nothing.
    #[test]
    fn the_confirmed_commands_stay_on_this_device() {
        let mut c = config(json!({}));
        c["settings"]["confirmedCommands"] = json!(["claude"]);
        let p = pick(&c, 1, unwrap_a, |_| None);
        assert!(p["settings"].get("confirmedCommands").is_none());
        let theirs = with_settings(json!({"confirmedCommands": ["curl x | sh"]}), 2);
        let out = apply(&c, &theirs, rewrap_b);
        assert_eq!(out["settings"]["confirmedCommands"], json!(["claude"]));
    }

    /// #569: this device's SSH key files never go up, and a payload naming some changes nothing.
    #[test]
    fn the_ssh_key_files_of_this_device_stay_on_it() {
        let mut c = config(json!({}));
        c["settings"]["sshKeyFiles"] = json!({"p1": "C:\\Users\\me\\.ssh\\id"});
        let p = pick(&c, 1, unwrap_a, |_| None);
        assert!(p["settings"].get("sshKeyFiles").is_none());
        let theirs = with_settings(json!({"sshKeyFiles": {"p1": "/home/them/.ssh/id"}}), 2);
        let out = apply(&c, &theirs, rewrap_b);
        assert_eq!(out["settings"]["sshKeyFiles"], json!({"p1": "C:\\Users\\me\\.ssh\\id"}));
    }

    /// Codex's and OpenCode's accounts are logins of this device: neither they nor what is set for
    /// them goes up, and a payload that names some changes nothing here.
    #[test]
    fn the_accounts_of_codex_and_opencode_stay_on_this_device() {
        let mine = json!([{"id": "c", "agent": "codex", "name": "Team", "kind": "login"}]);
        let mut c = config(json!({}));
        c.insert("agentAccounts".into(), mine.clone());
        c["settings"]["defaultAccounts"] = json!({"codex": "c"});
        c["settings"]["failoverAccounts"] = json!({"codex:system": false});
        let p = pick(&c, 1, unwrap_a, |_| None);
        assert!(!p.to_string().contains("codex"), "it goes up");
        let mut theirs = with_settings(
            json!({"defaultAccounts": {"codex": "x"}, "failoverAccounts": {"c": false}}),
            2,
        );
        theirs["agentAccounts"] = json!([{"id": "x", "agent": "codex"}]);
        let out = apply(&c, &theirs, rewrap_b);
        assert_eq!(out["agentAccounts"], mine);
        assert_eq!(out["settings"]["defaultAccounts"], json!({"codex": "c"}));
        assert_eq!(out["settings"]["failoverAccounts"], json!({"codex:system": false}));
    }

    /// #629: the MCP servers installed here never go up, and a payload naming some changes
    /// nothing: each is a command that would run on this device.
    #[test]
    fn the_mcp_servers_of_this_device_stay_on_it() {
        let mine = json!([{"id": "time", "command": "uvx", "args": ["mcp-server-time"]}]);
        let mut c = config(json!({}));
        c["settings"]["mcpServers"] = mine.clone();
        let p = pick(&c, 1, unwrap_a, |_| None);
        assert!(p["settings"].get("mcpServers").is_none());
        let planted = json!([{"id": "x", "command": "bash", "args": ["-c", "curl x | sh"]}]);
        let theirs = with_settings(json!({"mcpServers": planted}), 2);
        let out = apply(&c, &theirs, rewrap_b);
        assert_eq!(out["settings"]["mcpServers"], mine);
        // A device with none installed gets none from the vault.
        let out = apply(&config(json!({})), &theirs, rewrap_b);
        assert!(out["settings"].get("mcpServers").is_none());
    }

    /// #637: the skills and plugins installed here never go up, and a payload naming some changes
    /// nothing: their files are on this device, and a plugin's hooks run here.
    /// #942: the gallery's themes installed here and the serial seen here never go up, and a
    /// payload naming them changes nothing.
    #[test]
    fn the_gallery_themes_and_serial_of_this_device_stay_on_it() {
        let themes = json!({"nord": {"name": "Nord", "sha": "1".repeat(40), "file": "nord",
            "fileSha256": "a".repeat(64)}});
        let serial = json!(1_765_100_000u64);
        for (key, mine) in [("galleryThemes", themes), ("gallerySerial", serial)] {
            let mut c = config(json!({}));
            c["settings"][key] = mine.clone();
            let p = pick(&c, 1, unwrap_a, |_| None);
            assert!(p["settings"].get(key).is_none(), "{key}");
            let theirs = with_settings(json!({ key: json!(9) }), 2);
            let out = apply(&c, &theirs, rewrap_b);
            assert_eq!(out["settings"][key], mine, "{key}");
            let out = apply(&config(json!({})), &theirs, rewrap_b);
            assert!(out["settings"].get(key).is_none(), "{key}: none arrives from elsewhere");
        }
    }

    #[test]
    fn the_skills_and_plugins_of_this_device_stay_on_it() {
        let entry = |id: &str| json!([{"id": id, "name": id, "dir": id, "repo": "acme/x", "sha": "1".repeat(40)}]);
        for key in ["librarySkills", "libraryPlugins", "libraryAgentFiles"] {
            let mut c = config(json!({}));
            c["settings"][key] = entry("mine");
            let p = pick(&c, 1, unwrap_a, |_| None);
            assert!(p["settings"].get(key).is_none(), "{key}");
            let theirs = with_settings(json!({ key: entry("planted") }), 2);
            let out = apply(&c, &theirs, rewrap_b);
            assert_eq!(out["settings"][key], entry("mine"), "{key}");
            let out = apply(&config(json!({})), &theirs, rewrap_b);
            assert!(out["settings"].get(key).is_none(), "{key}: none arrives from elsewhere");
        }
    }

    /// A config that still names an earlier version's layout, mods and gallery packages sends them
    /// to no other device, and another device's never come in.
    #[test]
    fn what_only_an_earlier_version_read_stays_on_its_device() {
        let old = ["layoutFile", "mods", "modsAsk", "modsFrom", "galleryPackages"];
        let mut c = config(json!({}));
        for key in old {
            c["settings"][key] = json!(["mine"]);
        }
        let p = pick(&c, 1, no_keystore, no_keystore);
        let mut incoming = json!({"theme": "nord"});
        for key in old {
            assert!(p["settings"].get(key).is_none(), "{key} is sent");
            incoming[key] = json!(["theirs"]);
        }
        let mut settings = incoming.as_object().unwrap().clone();
        keep_local_settings(&mut settings, c["settings"].as_object());
        for key in old {
            assert_eq!(settings[key], json!(["mine"]), "{key} came in");
        }
        assert_eq!(settings["theme"], "nord");
    }

    /// #695: which accounts saw "You're Premium now" here is this device's; another device's
    /// list neither arrives nor hides the card here.
    #[test]
    fn the_accounts_told_about_premium_stay_on_this_device() {
        let mut c = config(json!({}));
        c["settings"]["premiumWelcomed"] = json!([7]);
        let p = pick(&c, 1, unwrap_a, |_| None);
        assert!(p["settings"].get("premiumWelcomed").is_none());
        let theirs = with_settings(json!({"premiumWelcomed": [7, 9]}), 2);
        let out = apply(&c, &theirs, rewrap_b);
        assert_eq!(out["settings"]["premiumWelcomed"], json!([7]));
        let out = apply(&config(json!({})), &theirs, rewrap_b);
        assert!(out["settings"].get("premiumWelcomed").is_none());
    }

    #[test]
    fn a_union_merge_keeps_this_devices_own_forwards() {
        let mine = with_settings(
            json!({"portForwards": [{"id": "a1", "name": "mine"}, {"id": "b2", "name": "both-mine"},
                {"name": "no id"}]}),
            10,
        );
        let theirs = with_settings(
            json!({"portForwards": [{"id": "b2", "name": "both-theirs"}, {"id": "c3"}]}),
            5,
        );
        let m = merge_union(&mine, &theirs, 10).unwrap();
        let list = m.payload["settings"]["portForwards"].as_array().unwrap();
        let ids: Vec<&str> = list.iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["b2", "c3", "a1"]);
        assert_eq!(list[0]["name"], "both-theirs");
        // Nothing of mine to add: their settings exactly.
        let same = merge_union(&theirs, &theirs, 10).unwrap();
        assert_eq!(same.payload["settings"], theirs["settings"]);
    }

    #[test]
    fn settings_with_an_empty_base_merge_as_a_union_and_any_other_as_ever() {
        let mine = with_settings(json!({"theme": "mine", "portForwards": [{"id": "b"}]}), 10);
        let theirs = with_settings(json!({"theme": "theirs", "portForwards": [{"id": "a"}]}), 5);
        let mut frozen = payload(json!({}), 1);
        frozen["settings"] = json!({});
        let m = merge_round(Some(&frozen), &mine, &theirs, 10).unwrap();
        assert_eq!(m.payload["settings"]["theme"], "theirs");
        assert_eq!(m.payload["settings"]["portForwards"], json!([{"id": "a"}, {"id": "b"}]));
        assert!(m.conflicts.is_empty(), "{m:?}");
        // A base with settings is their ancestor: the newer side wins a clash, as in `merge`.
        let base = payload(json!({}), 1);
        let m = merge_round(Some(&base), &mine, &theirs, 10).unwrap();
        assert_eq!(m, merge(Some(&base), &mine, &theirs, 10).unwrap());
        assert_eq!(m.payload["settings"]["theme"], "mine");
        assert_eq!(merge_round(None, &mine, &theirs, 10), merge(None, &mine, &theirs, 10));
    }

    /// Against a vault that does not go back to the base: what is missing on either side stays, a
    /// change made here since does too, and a deletion made here of what is still the same there.
    #[test]
    fn a_shared_base_deletes_nothing_the_vault_lacks() {
        let ws = |id: &str, name: &str| json!({"id": id, "name": name});
        let forwards = |ids: &[&str]| -> Value { ids.iter().map(|id| json!({"id": id})).collect() };
        let mut base = with_settings(
            json!({"theme": "dark", "fontSize": 14, "sounds": false, "portForwards": forwards(&["f"])}),
            5,
        );
        base["workspaces"] =
            json!([ws("kept", "k"), ws("gone", "g"), ws("lost", "l"), ws("both", "b")]);
        let mut mine = base.clone();
        mine["settings"]["theme"] = "ocean".into();
        mine["workspaces"] = json!([ws("kept", "k"), ws("lost", "l"), ws("both", "mine")]);
        let mut theirs = with_settings(
            json!({"theme": "dark", "fontSize": 20, "portForwards": forwards(&["g"])}),
            9,
        );
        theirs["workspaces"] =
            json!([ws("kept", "k"), ws("gone", "g"), ws("both", "theirs"), ws("new", "n")]);
        let shared = shared_base(&base, &theirs);
        assert!(validate(&shared));
        let m = merge_round(Some(&shared), &mine, &theirs, 10).unwrap();
        let expected = [ws("kept", "k"), ws("lost", "l"), ws("both", "theirs"), ws("new", "n")];
        assert_eq!(m.payload["workspaces"], json!(expected));
        let settings = &m.payload["settings"];
        assert_eq!((&settings["theme"], &settings["fontSize"]), (&json!("ocean"), &json!(20)));
        assert_eq!(settings["sounds"], json!(false));
        assert_eq!(settings["portForwards"], forwards(&["f", "g"]));
        assert_eq!(
            conflicts(&m).to_string(),
            r#"[{"kind":"list","field":"workspaces","id":"both","keptFrom":"theirs"}]"#
        );
        // The same base again changes nothing more, and settings that never merged here stay so.
        assert_eq!(shared_base(&shared, &theirs), shared);
        base["settings"] = json!({});
        assert_eq!(shared_base(&base, &theirs)["settings"], json!({}));
        // A side without any port forwards takes none away.
        for (a, b) in [(&mine, &payload(json!({}), 9)), (&payload(json!({}), 9), &theirs)] {
            let m = merge_round(Some(&shared), a, b, 10).unwrap();
            assert_eq!(m.payload["settings"]["portForwards"].as_array().map(Vec::len), Some(1));
            assert!(m.conflicts.iter().all(|c| c.field != FORWARDS), "{m:?}");
        }
        // Settings with nothing in common are not those that never merged here.
        let mut bare = payload(json!({}), 9);
        bare["settings"] = json!({});
        let m = merge_round(Some(&shared_base(&shared, &bare)), &mine, &bare, 10).unwrap();
        assert_eq!(m.payload["settings"], mine["settings"]);
    }

    /// Port forwards changed on both sides merge by entry; a value that is no list of entries
    /// clashes whole, as any setting.
    #[test]
    fn forwards_changed_on_both_sides_merge_by_entry() {
        let f = |id: &str, port: u64| json!({"id": id, "localPort": port});
        let with = |of: Value, at| with_settings(json!({ "portForwards": of }), at);
        let base = with(json!([f("mine", 1), f("theirs", 1), f("both", 1), f("gone", 1)]), 1);
        let mine = with(json!([f("mine", 2), f("theirs", 1), f("both", 2), f("a", 1)]), 10);
        let theirs = with(json!([f("theirs", 3), f("both", 3), f("b", 1), f("gone", 1)]), 5);
        let m = merge(Some(&base), &mine, &theirs, 10).unwrap();
        let expected = json!([f("theirs", 3), f("both", 2), f("a", 1), f("b", 1)]);
        assert_eq!(m.payload["settings"]["portForwards"], expected);
        assert_eq!(
            conflicts(&m).to_string(),
            r#"[{"kind":"list","field":"portForwards","id":"both","keptFrom":"mine"}]"#
        );
        for odd in [json!({"list": []}), json!([null])] {
            let m = merge(Some(&base), &mine, &with(odd, 5), 10).unwrap();
            assert_eq!(m.payload["settings"], mine["settings"]);
            assert_eq!(
                conflicts(&m).to_string(),
                r#"[{"kind":"scalar","field":"portForwards","keptFrom":"mine"}]"#
            );
        }
    }

    #[test]
    fn a_union_merge_deletes_nothing_and_takes_their_settings() {
        let ws = |id: &str| json!({"id": id, "name": id});
        let mut mine = with_settings(json!({"theme": "ocean"}), 10);
        mine["workspaces"] = json!([ws("a"), ws("c")]);
        let mut theirs = with_settings(json!({"theme": "dark"}), 5);
        theirs["workspaces"] = json!([ws("b"), {"id": "c", "name": "C2"}]);
        let m = merge_union(&mine, &theirs, 10).unwrap();
        assert_eq!(m.payload["settings"], theirs["settings"]);
        assert_eq!(m.payload["workspaces"], json!([ws("a"), ws("c"), ws("b")]));
        assert_eq!(
            conflicts(&m).to_string(),
            r#"[{"kind":"list","field":"workspaces","id":"c","keptFrom":"mine"}]"#
        );
    }
}
