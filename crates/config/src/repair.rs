//! Defaults and repair of a config. Any JSON goes in, a complete, valid config comes out; every key
//! the app does not know is kept, in its place.
//!
//! Key order is part of the result: it follows JavaScript's object spread (a key keeps its place
//! when it is set again, a new key goes last), and a key is dropped with `shift_remove` — a plain
//! `remove` moves the last key into the hole.

use serde_json::{Map, Value, json};
use trunkr_core::keybindings::sanitize_overrides;
use trunkr_core::motion;

/// Stamped on every repaired config.
pub const CONFIG_VERSION: u64 = 1;

/// The whole config as an ordered JSON object. Typed views of single settings come with the
/// features that use them; until then every field passes through untouched.
pub type Config = Map<String, Value>;

/// The platform-dependent defaults (the pane modifier) depend on this.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Platform {
    Windows,
    Mac,
    Linux,
}

impl Platform {
    pub fn current() -> Platform {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::Mac
        } else {
            Platform::Linux
        }
    }
}

const SHELLS: [&str; 9] =
    ["system", "pwsh", "powershell", "cmd", "wsl", "zsh", "bash", "sh", "fish"];
const THEMES: [&str; 10] = [
    "graphite",
    "light",
    "ocean",
    "amber",
    "nord",
    "dracula",
    "gruvbox",
    "tokyo",
    "catppuccin",
    "solarized-light",
];
const SCROLLBACK_CHOICES: [f64; 4] = [1000.0, 5000.0, 10000.0, 25000.0];
const MIN_FONT_SIZE: f64 = 6.0;
const MAX_FONT_SIZE: f64 = 40.0;

/// A fresh config. The pane keys are Cmd on macOS, where Option plus a letter types a character
/// (#570).
pub fn default_config(p: Platform) -> Config {
    let v = json!({
        "version": CONFIG_VERSION,
        "settings": {
            "shell": "system",
            "theme": "graphite",
            "fontSize": 13,
            "zoomScope": "global",
            "paneModifier": if p == Platform::Mac { "cmd" } else { "alt" },
            "frameSize": "normal",
            "renderer": "dom",
            "autoCopyPaste": true,
            "warnMultilinePaste": true,
            "chordHints": true,
            "scrollback": 10000,
            "pulse": {
                // On from the first start (#1033): a new install shows its agents' status, logo
                // and the bell without a trip to Settings. A config that has a value keeps it.
                "enabled": true,
                "notifications": true,
                "inAppNotifications": true,
                "telemetry": true,
                "usage": true,
                "mentions": false
            }
        },
        "favorites": [],
        "recents": [],
        "workspaces": [],
        "lastLayout": null,
        "ui": {
            "sidebarVisible": true,
            "sidebarWidth": 220,
            "knowledgePanelVisible": false,
            "knowledgePanelWidth": 300,
            "sidePanelTab": "git"
        }
    });
    let Value::Object(config) = v else { unreachable!("json! of an object literal is an object") };
    config
}

/// Merges `parsed` over the defaults and repairs every field a hand edit or another writer can
/// break. Never fails; a non-object (an array too) gives the defaults.
pub fn repair(parsed: &Value, p: Platform) -> Config {
    let base = default_config(p);
    let input = parsed.as_object();
    let parsed_settings = input.and_then(|i| i.get("settings")).and_then(Value::as_object);
    let parsed_ui = input.and_then(|i| i.get("ui")).and_then(Value::as_object);

    // {...base, ...input, version, settings: {...base.settings, ...settings}, ui: {...}}
    let mut merged = spread(&base, input);
    merged.insert("version".into(), CONFIG_VERSION.into());
    merged.insert(
        "settings".into(),
        Value::Object(spread(object(&base["settings"]), parsed_settings)),
    );
    merged.insert("ui".into(), Value::Object(spread(object(&base["ui"]), parsed_ui)));

    repair_lists(&mut merged);
    if !merged["lastLayout"].is_null() {
        let layout = repair_last_layout(&merged["lastLayout"]);
        merged.insert("lastLayout".into(), layout);
    }
    if let Some(Value::Object(s)) = merged.get_mut("settings") {
        repair_settings(s, parsed_settings, object(&base["settings"]));
    }
    merged
}

/// Whether a newer version of the app wrote `parsed`: [`repair`] makes a file of this version's of
/// it, without what this one does not know.
pub fn is_newer(parsed: &Value) -> bool {
    parsed["version"].as_f64().is_some_and(|version| version > CONFIG_VERSION as f64)
}

/// Whether [`repair`] throws away a part of `parsed`: the whole, the settings, a list or the saved
/// session, in a shape none of them has (a hand edit, another program). A single element of a list
/// that is junk does not count.
pub fn drops_a_part(parsed: &Value) -> bool {
    let Some(input) = parsed.as_object() else { return true };
    let is = |key: &str, fits: fn(&Value) -> bool| input.get(key).is_none_or(fits);
    let objects = |v: &Value| {
        v.as_array().is_some_and(|items| items.is_empty() || items.iter().any(js_object))
    };
    let lists =
        ["favorites", "workspaces", "claudeAccounts", "agentAccounts", "sshProfiles", "sshGroups"];
    !(is("settings", Value::is_object)
        && is("ui", Value::is_object)
        && is("recents", Value::is_array)
        && lists.iter().all(|key| is(key, objects))
        && is("lastLayout", |v| v.is_null() || !repair_last_layout(v).is_null()))
}

/// `{...base, ...over}`: a key of `over` that `base` has keeps its place, a new one goes last.
fn spread(base: &Map<String, Value>, over: Option<&Map<String, Value>>) -> Map<String, Value> {
    let mut out = base.clone();
    for (k, v) in over.into_iter().flatten() {
        out.insert(k.clone(), v.clone());
    }
    out
}

fn object(v: &Value) -> &Map<String, Value> {
    v.as_object().expect("the defaults hold an object here")
}

/// JavaScript's `typeof x === 'object' && x !== null`, the element test of the list repairs: arrays
/// count.
fn js_object(v: &Value) -> bool {
    v.is_object() || v.is_array()
}

/// A list keeps its object elements; a value that is not a list becomes `[]`.
fn objects_only(v: &Value) -> Value {
    match v {
        Value::Array(items) => items.iter().filter(|x| js_object(x)).cloned().collect(),
        _ => json!([]),
    }
}

fn strings_only(v: &Value) -> Value {
    match v {
        Value::Array(items) => items.iter().filter(|x| x.is_string()).cloned().collect(),
        _ => json!([]),
    }
}

/// The lists the UI iterates at startup. The optional ones stay absent when absent: an old config
/// does not grow a field it never had (but `null` counts as present and becomes `[]`).
fn repair_lists(m: &mut Config) {
    for key in ["favorites", "workspaces"] {
        let list = objects_only(&m[key]);
        m.insert(key.into(), list);
    }
    let recents = strings_only(&m["recents"]);
    m.insert("recents".into(), recents);
    for key in ["claudeAccounts", "agentAccounts", "sshProfiles"] {
        if let Some(v) = m.get(key) {
            let list = objects_only(v);
            m.insert(key.into(), list);
        }
    }
    if let Some(v) = m.get("sshGroups") {
        let groups = repair_ssh_groups(v);
        m.insert("sshGroups".into(), groups);
    }
}

/// Two levels: the list, and each group's `memberIds` (iterated into panes) as strings only.
fn repair_ssh_groups(v: &Value) -> Value {
    let Value::Array(groups) = v else { return json!([]) };
    groups
        .iter()
        .filter_map(Value::as_object)
        .map(|g| {
            let mut g = g.clone();
            let members = strings_only(g.get("memberIds").unwrap_or(&Value::Null));
            g.insert("memberIds".into(), members);
            Value::Object(g)
        })
        .collect()
}

/// The saved session: `tabs` must be a list (else no session at all), and `activeTab` must name
/// one of the tabs that survived the filter.
fn repair_last_layout(layout: &Value) -> Value {
    let Some(obj) = layout.as_object() else { return Value::Null };
    let Some(Value::Array(tabs)) = obj.get("tabs") else { return Value::Null };
    let tabs: Vec<Value> = tabs.iter().filter(|t| js_object(t)).cloned().collect();
    let last = tabs.len().saturating_sub(1) as f64;
    let active = match obj.get("activeTab").and_then(Value::as_f64) {
        Some(at) => at.trunc().clamp(0.0, last),
        None => 0.0,
    };
    let mut out = obj.clone();
    out.insert("tabs".into(), Value::Array(tabs));
    out.insert("activeTab".into(), json!(active as u64));
    Value::Object(out)
}

fn repair_settings(
    s: &mut Map<String, Value>,
    parsed: Option<&Map<String, Value>>,
    base: &Map<String, Value>,
) {
    let font = match s.get("fontSize").and_then(Value::as_f64) {
        Some(f) if f < MIN_FONT_SIZE => json!(6),
        Some(f) if f > MAX_FONT_SIZE => json!(40),
        Some(_) => s["fontSize"].clone(),
        None => base["fontSize"].clone(),
    };
    s.insert("fontSize".into(), font);

    // A hand-edited or foreign `keybindings` never reaches the dispatcher, and nothing left means
    // the key goes rather than staying as `{}`.
    match s.get("keybindings").and_then(sanitize_overrides) {
        Some(kb) => {
            s.insert("keybindings".into(), Value::Object(kb));
        }
        None => {
            s.shift_remove("keybindings");
        }
    }

    one_of(s, "zoomScope", &["global", "pane"], &base["zoomScope"]);
    one_of(s, "paneModifier", &["alt", "ctrl-shift", "cmd"], &base["paneModifier"]);
    one_of(s, "shell", &SHELLS, &base["shell"]);
    one_of(s, "frameSize", &["compact", "normal", "large"], &base["frameSize"]);
    one_of(s, "renderer", &["dom", "webgl"], &base["renderer"]);
    one_of(s, "theme", &THEMES, &base["theme"]);

    for key in ["autoCopyPaste", "chordHints", "warnMultilinePaste"] {
        if !s.get(key).is_some_and(Value::is_boolean) {
            s.insert(key.into(), base[key].clone());
        }
    }
    // Optional, and absent has a meaning there: only a present non-boolean is junk.
    for key in
        ["discordPresence", "discordShowWorkspace", "discordShowTokens", "resumeAgentSessions"]
    {
        if s.get(key).is_some_and(|v| !v.is_boolean()) {
            s.shift_remove(key);
        }
    }

    let scrollback = s.get("scrollback").and_then(Value::as_f64);
    if !scrollback.is_some_and(|v| SCROLLBACK_CHOICES.contains(&v)) {
        s.insert("scrollback".into(), base["scrollback"].clone());
    }
    // Absent means arrows; only a value nobody offers is dropped.
    if s.get("fullscreenWheel").is_some_and(|v| !matches!(v.as_str(), Some("arrows" | "page"))) {
        s.shift_remove("fullscreenWheel");
    }
    // Motion (#192): absent means the default, a value nobody offers is dropped.
    let modes = motion::Mode::ALL.map(motion::Mode::id);
    let speeds = motion::Speed::ALL.map(motion::Speed::id);
    for (key, valid) in [(motion::MODE_KEY, &modes[..]), (motion::SPEED_KEY, &speeds[..])] {
        if s.get(key).is_some_and(|v| !v.as_str().is_some_and(|v| valid.contains(&v))) {
            s.shift_remove(key);
        }
    }

    // Pulse is rebuilt from the PARSED settings: each switch a real boolean or its default.
    let parsed_pulse = parsed.and_then(|p| p.get("pulse")).and_then(Value::as_object);
    let pulse: Map<String, Value> = object(&base["pulse"])
        .iter()
        .map(|(k, default)| {
            let v = parsed_pulse.and_then(|p| p.get(k)).filter(|v| v.is_boolean());
            (k.clone(), v.unwrap_or(default).clone())
        })
        .collect();
    s.insert("pulse".into(), Value::Object(pulse));
}

/// `value` if it is one of `valid`, else `fallback`.
fn one_of(s: &mut Map<String, Value>, key: &str, valid: &[&str], fallback: &Value) {
    if !s.get(key).and_then(Value::as_str).is_some_and(|v| valid.contains(&v)) {
        s.insert(key.into(), fallback.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::{CONFIG_VERSION, Config, Platform, THEMES, default_config, drops_a_part, repair};
    use crate::format::to_pretty;
    use serde_json::{Map, Value, json};

    const WIN: Platform = Platform::Windows;

    /// The ids the repair keeps are exactly the themes the app has.
    #[test]
    fn theme_ids_are_the_apps() {
        assert_eq!(THEMES, trunkr_core::palette::ThemeId::ALL.map(|t| t.id()));
    }
    const FIXTURE: &str = include_str!("../tests/fixtures/config.json");

    fn r(v: Value) -> Config {
        repair(&v, WIN)
    }

    fn settings(c: &Config) -> &Map<String, Value> {
        c["settings"].as_object().unwrap()
    }

    fn keys(m: &Map<String, Value>) -> Vec<&str> {
        m.keys().map(String::as_str).collect()
    }

    fn fixture() -> Value {
        serde_json::from_str(FIXTURE).unwrap()
    }

    #[test]
    fn a_part_of_another_shape_is_dropped_and_junk_in_a_list_is_not_counted() {
        for whole in [
            json!({}),
            fixture(),
            Value::Object(default_config(WIN)),
            json!({"workspaces": [], "recents": ["a", 1], "lastLayout": null}),
            json!({"sshProfiles": [{"id": "a"}, "junk"], "lastLayout": {"tabs": []}}),
        ] {
            assert!(!drops_a_part(&whole), "{whole}");
        }
        for part in [
            json!([{"workspaces": []}]),
            json!({"settings": []}),
            json!({"ui": "x"}),
            json!({"workspaces": {"id": "a"}}),
            json!({"sshProfiles": null}),
            json!({"claudeAccounts": ["a"]}),
            json!({"recents": {}}),
            json!({"lastLayout": {"tabs": {}}}),
        ] {
            assert!(drops_a_part(&part), "{part}");
        }
    }

    #[test]
    fn fills_new_settings_defaults_for_an_old_config() {
        let c = r(json!({"version": 1, "settings": {"shell": "cmd", "theme": "dark"}}));
        assert_eq!(settings(&c)["shell"], "cmd");
        assert_eq!(settings(&c)["fontSize"], 13);
        assert_eq!(settings(&c)["zoomScope"], "global");
        assert_eq!(settings(&c)["autoCopyPaste"], true);
    }

    #[test]
    fn repairs_an_out_of_range_or_non_numeric_font_size_and_a_bad_zoom_scope() {
        let c = r(json!({"settings": {"shell": "pwsh", "fontSize": 999, "zoomScope": "sideways"}}));
        assert_eq!(settings(&c)["fontSize"], 40);
        assert_eq!(settings(&c)["zoomScope"], "global");
        let c = r(json!({"settings": {"fontSize": "huge", "zoomScope": "pane"}}));
        assert_eq!(settings(&c)["fontSize"], 13);
        assert_eq!(settings(&c)["zoomScope"], "pane");
        assert_eq!(settings(&r(json!({"settings": {"fontSize": 1}})))["fontSize"], 6);
        assert_eq!(settings(&r(json!({"settings": {"fontSize": "14"}})))["fontSize"], 13);
        assert_eq!(settings(&r(json!({"settings": {"fontSize": null}})))["fontSize"], 13);
        assert_eq!(settings(&r(json!({"settings": {"fontSize": 12.5}})))["fontSize"], 12.5);
    }

    #[test]
    fn deep_merges_pulse_from_an_old_config() {
        let defaults = json!({"enabled": true, "notifications": true, "inAppNotifications": true,
            "telemetry": true, "usage": true, "mentions": false});
        assert_eq!(settings(&default_config(WIN))["pulse"], defaults);
        let p = settings(&r(json!({"settings": {"pulse": {"enabled": true}}})))["pulse"].clone();
        assert_eq!(p["enabled"], true);
        assert_eq!(p["notifications"], true);
        assert_eq!(p["telemetry"], true);
        // Only booleans are taken; a non-object pulse is all defaults; unknown keys are dropped.
        let c = r(json!({"settings": {"pulse": {"usage": false, "enabled": 1, "x": 2}}}));
        let p = &settings(&c)["pulse"];
        let mut want = defaults.clone();
        want["usage"] = json!(false);
        assert_eq!(*p, want);
        assert_eq!(keys(p.as_object().unwrap()), keys(defaults.as_object().unwrap()));
        assert_eq!(settings(&r(json!({"settings": {"pulse": "on"}})))["pulse"], defaults);
        assert_eq!(settings(&r(json!({"settings": {"pulse": null}})))["pulse"], defaults);
    }

    /// #1033: a new data folder starts with the agents' status on, on every platform.
    #[test]
    fn a_new_config_has_the_agent_status_on() {
        for p in [Platform::Windows, Platform::Mac, Platform::Linux] {
            assert_eq!(settings(&default_config(p))["pulse"]["enabled"], true, "{p:?}");
            assert_eq!(settings(&repair(&json!({}), p))["pulse"]["enabled"], true, "{p:?}");
        }
    }

    /// #1033: a status the user switched off stays off, whatever the default became.
    #[test]
    fn a_status_switched_off_stays_off() {
        let c = r(json!({"settings": {"pulse": {"enabled": false, "usage": true}}}));
        assert_eq!(settings(&c)["pulse"]["enabled"], false);
    }

    #[test]
    fn does_not_re_enable_a_stored_false() {
        let c = r(json!({"settings": {"autoCopyPaste": false, "warnMultilinePaste": false,
            "chordHints": false}}));
        assert_eq!(settings(&c)["autoCopyPaste"], false);
        assert_eq!(settings(&c)["warnMultilinePaste"], false);
        assert_eq!(settings(&c)["chordHints"], false);
        let c = r(json!({"settings": {"autoCopyPaste": "yes", "warnMultilinePaste": 0,
            "chordHints": null}}));
        assert_eq!(settings(&c)["autoCopyPaste"], true);
        assert_eq!(settings(&c)["warnMultilinePaste"], true);
        assert_eq!(settings(&c)["chordHints"], true);
    }

    #[test]
    fn migrates_an_unknown_theme_id() {
        assert_eq!(settings(&r(json!({"settings": {"theme": "dark"}})))["theme"], "graphite");
        assert_eq!(settings(&r(json!({"settings": {"theme": 7}})))["theme"], "graphite");
        for id in [
            "graphite",
            "light",
            "ocean",
            "amber",
            "nord",
            "dracula",
            "gruvbox",
            "tokyo",
            "catppuccin",
            "solarized-light",
        ] {
            assert_eq!(settings(&r(json!({"settings": {"theme": id}})))["theme"], id);
        }
    }

    /// #815: the theme file in use is kept as it is, and so is the built-in theme under it.
    #[test]
    fn keeps_the_theme_file() {
        let c = r(json!({"settings": {"theme": "nord", "themeFile": "forest"}}));
        assert_eq!(settings(&c)["theme"], "nord");
        assert_eq!(settings(&c)["themeFile"], "forest");
    }

    #[test]
    fn repairs_scrollback_to_one_of_the_choices() {
        assert_eq!(settings(&r(json!({})))["scrollback"], 10000);
        for bad in [json!(-1), json!(0), json!(999999), json!(1500), json!("lots"), Value::Null] {
            let c = r(json!({"settings": {"scrollback": bad}}));
            assert_eq!(settings(&c)["scrollback"], 10000, "{bad}");
        }
        for good in [1000, 5000, 10000, 25000] {
            assert_eq!(settings(&r(json!({"settings": {"scrollback": good}})))["scrollback"], good);
        }
    }

    #[test]
    fn keeps_fullscreen_wheel_absent_and_drops_an_unknown_value() {
        assert!(!settings(&r(json!({}))).contains_key("fullscreenWheel"));
        for bad in [json!("PAGE"), json!("pages"), json!(1), Value::Null] {
            let c = r(json!({"settings": {"fullscreenWheel": bad}}));
            assert!(!settings(&c).contains_key("fullscreenWheel"), "{bad}");
        }
        for good in ["page", "arrows"] {
            let c = r(json!({"settings": {"fullscreenWheel": good}}));
            assert_eq!(settings(&c)["fullscreenWheel"], good);
        }
    }

    #[test]
    fn keeps_motion_absent_and_drops_an_unknown_value() {
        let keys = ["motion", "motionSpeed"];
        for key in keys {
            assert!(!settings(&r(json!({}))).contains_key(key));
            for bad in [json!("Off"), json!("scale"), json!(1), json!(true), Value::Null] {
                let c = r(json!({"settings": {key: bad}}));
                assert!(!settings(&c).contains_key(key), "{key}: {bad}");
            }
        }
        for (key, good) in
            keys.into_iter().zip([["system", "on", "off"], ["slow", "normal", "fast"]])
        {
            for good in good {
                let c = r(json!({"settings": {key: good}}));
                assert_eq!(settings(&c)[key], good);
            }
        }
    }

    #[test]
    fn repairs_shell_frame_size_and_renderer() {
        let c =
            r(json!({"settings": {"shell": "tcsh", "frameSize": "huge", "renderer": "canvas"}}));
        assert_eq!(settings(&c)["shell"], "system");
        assert_eq!(settings(&c)["frameSize"], "normal");
        assert_eq!(settings(&c)["renderer"], "dom");
        let c =
            r(json!({"settings": {"shell": "fish", "frameSize": "large", "renderer": "webgl"}}));
        assert_eq!(settings(&c)["shell"], "fish");
        assert_eq!(settings(&c)["frameSize"], "large");
        assert_eq!(settings(&c)["renderer"], "webgl");
    }

    #[test]
    fn optional_booleans_stay_absent_keep_booleans_and_drop_junk() {
        for key in
            ["discordPresence", "discordShowWorkspace", "discordShowTokens", "resumeAgentSessions"]
        {
            assert!(!settings(&r(json!({"settings": {}}))).contains_key(key));
            for b in [false, true] {
                assert_eq!(settings(&r(json!({"settings": {key: b}})))[key], b);
            }
            for junk in [json!("no"), json!(1), Value::Null] {
                assert!(!settings(&r(json!({"settings": {key: junk}}))).contains_key(key), "{key}");
            }
        }
    }

    #[test]
    fn sanitizes_keybindings_and_drops_an_empty_result() {
        let c = r(json!({"settings": {"keybindings": {"sidebar": "Ctrl+Shift+B", "find": null,
            "bogus": "Ctrl+X", "settings": "nope", "new-tab": 1, "home": ""}}}));
        assert_eq!(settings(&c)["keybindings"], json!({"sidebar": "Ctrl+Shift+B", "find": null}));
        for kb in [json!({}), json!("x"), Value::Null, json!({"bogus": 1}), json!([])] {
            let c = r(json!({"settings": {"keybindings": kb}}));
            assert!(!settings(&c).contains_key("keybindings"), "{kb}");
        }
        // A known action whose only chord is malformed leaves nothing either.
        for kb in [json!({"bogus": "Ctrl+Q"}), json!({"new-tab": "not a chord"})] {
            let c = r(json!({"settings": {"keybindings": kb}}));
            assert!(!settings(&c).contains_key("keybindings"), "{kb}");
        }
        assert!(!settings(&r(json!({}))).contains_key("keybindings"));
    }

    #[test]
    fn repairs_non_array_list_fields() {
        let c =
            r(json!({"favorites": "oops", "recents": 42, "workspaces": {}, "claudeAccounts": "x",
            "sshProfiles": 1, "sshGroups": "g", "lastLayout": {"tabs": "not-an-array"}}));
        for key in
            ["favorites", "recents", "workspaces", "claudeAccounts", "sshProfiles", "sshGroups"]
        {
            assert_eq!(c[key], json!([]), "{key}");
        }
        assert_eq!(c["lastLayout"], Value::Null);
        // null is "present" for the optional lists: it becomes [] too.
        let c = r(json!({"claudeAccounts": null, "sshProfiles": null, "sshGroups": null}));
        for key in ["claudeAccounts", "sshProfiles", "sshGroups"] {
            assert_eq!(c[key], json!([]), "{key}");
        }
    }

    #[test]
    fn filters_null_and_non_object_list_elements() {
        let c = r(json!({
            "favorites": [null, {"label": "A", "path": "C:/A"}, "oops", 42, [1]],
            "recents": ["C:/r", null, 7, {"junk": true}],
            "workspaces": [null, {"id": "w1", "name": "W", "rootCwd": "C:/W"}],
            "claudeAccounts": [null, {"id": "a1", "kind": "login", "name": "X"}, "bad"],
            "agentAccounts": ["bad", {"id": "c1", "agent": "codex", "kind": "login"}, 3],
            "sshProfiles": [{"id": "s1", "name": "S"}, null],
            "lastLayout": {"tabs": [null, {"title": "T", "tree": {}}, 3], "activeTab": 0}
        }));
        // An array counts as an object here, so it is kept.
        assert_eq!(c["favorites"], json!([{"label": "A", "path": "C:/A"}, [1]]));
        assert_eq!(c["recents"], json!(["C:/r"]));
        assert_eq!(c["workspaces"], json!([{"id": "w1", "name": "W", "rootCwd": "C:/W"}]));
        assert_eq!(c["claudeAccounts"], json!([{"id": "a1", "kind": "login", "name": "X"}]));
        assert_eq!(c["agentAccounts"], json!([{"id": "c1", "agent": "codex", "kind": "login"}]));
        assert_eq!(c["sshProfiles"], json!([{"id": "s1", "name": "S"}]));
        assert_eq!(c["lastLayout"], json!({"tabs": [{"title": "T", "tree": {}}], "activeTab": 0}));
    }

    #[test]
    fn keeps_a_workspace_pin_and_unknown_entry_fields() {
        let w = json!({"id": "w1", "name": "W", "rootCwd": "C:/W", "grid": {"rows": 1, "cols": 1},
            "lastOpenedAt": 3, "pinned": true, "futureField": "x"});
        assert_eq!(r(json!({"workspaces": [w.clone()]}))["workspaces"], json!([w]));
    }

    #[test]
    fn normalizes_ssh_groups_two_levels_deep() {
        let c = r(json!({"sshGroups": [
            null,
            {"id": "g1", "name": "A", "memberIds": ["s1", null, 7, "s2"]},
            {"id": "g2", "name": "B", "memberIds": "oops"},
            {"id": "g3", "name": "C"},
            "bad"
        ]}));
        assert_eq!(
            c["sshGroups"],
            json!([
                {"id": "g1", "name": "A", "memberIds": ["s1", "s2"]},
                {"id": "g2", "name": "B", "memberIds": []},
                {"id": "g3", "name": "C", "memberIds": []}
            ])
        );
    }

    #[test]
    fn leaves_ssh_groups_absent_when_absent() {
        let c = r(json!({"favorites": []}));
        for key in ["claudeAccounts", "sshProfiles", "sshGroups"] {
            assert!(!c.contains_key(key), "{key}");
        }
    }

    #[test]
    fn repairs_non_object_settings_and_ui() {
        let c = r(json!({"settings": "broken", "ui": "broken"}));
        assert_eq!(settings(&c)["shell"], "system");
        assert_eq!(c["ui"], default_config(WIN)["ui"]);
        let c = r(json!({"ui": {"sidebarVisible": true, "sidebarWidth": 200, "tourDone": true}}));
        assert_eq!(c["ui"]["knowledgePanelVisible"], false);
        assert_eq!(c["ui"]["knowledgePanelWidth"], 300);
        assert_eq!(c["ui"]["sidebarWidth"], 200);
        assert_eq!(c["ui"]["tourDone"], true);
    }

    #[test]
    fn pane_modifier_defaults_to_cmd_on_macos_and_keeps_a_stored_one() {
        let bogus = json!({"settings": {"paneModifier": "bogus"}});
        for p in [Platform::Mac, Platform::Windows, Platform::Linux] {
            let want = if p == Platform::Mac { "cmd" } else { "alt" };
            assert_eq!(settings(&default_config(p))["paneModifier"], want, "{p:?}");
            assert_eq!(settings(&repair(&bogus, p))["paneModifier"], want, "{p:?}");
        }
        // A Mac config saved between #549 and #570 holds Alt, and keeps it: Settings switches.
        let alt = json!({"settings": {"paneModifier": "alt"}});
        assert_eq!(settings(&repair(&alt, Platform::Mac))["paneModifier"], "alt");
        let cmd = json!({"settings": {"paneModifier": "cmd"}});
        assert_eq!(settings(&repair(&cmd, Platform::Mac))["paneModifier"], "cmd");
        assert_eq!(settings(&repair(&cmd, Platform::Windows))["paneModifier"], "cmd");
    }

    #[test]
    fn falls_back_to_defaults_for_a_non_object_top_level() {
        for junk in [Value::Null, json!("oops"), json!(42), json!(true), json!([]), json!(["a"])] {
            assert_eq!(repair(&junk, Platform::Mac), default_config(Platform::Mac), "{junk}");
        }
    }

    #[test]
    fn replaces_a_missing_active_tab_with_0() {
        let c = r(json!({"lastLayout": {"tabs": [{"title": "A", "tree": {}}]}}));
        assert_eq!(c["lastLayout"]["activeTab"], 0);
        let two = |at: Value| json!({"lastLayout": {"tabs": [{"title": "A"}, {"title": "B"}], "activeTab": at}});
        for (at, want) in [
            (Value::Null, 0),
            (json!("1"), 0),
            (json!(-5), 0),
            (json!(1.7), 1),
            (json!(9), 1),
            (json!(1e300), 1),
            (json!(1), 1),
        ] {
            assert_eq!(r(two(at.clone()))["lastLayout"]["activeTab"], want, "{at}");
        }
    }

    #[test]
    fn clamps_active_tab_against_the_surviving_tabs() {
        let c = r(json!({"lastLayout": {"tabs": [{"title": "A", "tree": {}}, null, "oops"],
            "activeTab": 2, "extra": "kept"}}));
        assert_eq!(
            c["lastLayout"],
            json!({"tabs": [{"title": "A", "tree": {}}], "activeTab": 0,
            "extra": "kept"})
        );
        assert_eq!(r(json!({}))["lastLayout"], Value::Null);
        assert_eq!(r(json!({"lastLayout": null}))["lastLayout"], Value::Null);
        assert_eq!(r(json!({"lastLayout": "x"}))["lastLayout"], Value::Null);
        assert_eq!(r(json!({"lastLayout": {"activeTab": 0}}))["lastLayout"], Value::Null);
        assert_eq!(
            r(json!({"lastLayout": {"tabs": [], "activeTab": 4}}))["lastLayout"],
            json!({"tabs": [], "activeTab": 0})
        );
    }

    #[test]
    fn always_stamps_version_1() {
        assert_eq!(CONFIG_VERSION, 1);
        assert_eq!(r(json!({"version": 0}))["version"], 1);
        assert_eq!(r(json!({"version": 99}))["version"], 1);
        assert_eq!(r(json!({}))["version"], 1);
    }

    /// One input with junk in every field.
    #[test]
    fn a_kitchen_sink_input_comes_out_valid() {
        let out = r(json!({
            "version": 99,
            "extraTopLevel": {"kept": true},
            "favorites": [{"path": "/a"}, null, 3],
            "recents": ["/x", 5, null, "/y"],
            "workspaces": [{"id": "w", "name": "W"}, "junk"],
            "claudeAccounts": [{"id": "a"}, null],
            "sshProfiles": "nope",
            "sshGroups": [{"id": "g", "name": "G", "memberIds": ["p1", 2, null]}, null,
                {"id": "h", "memberIds": "p"}],
            "lastLayout": {"tabs": [{"title": "T", "tree": {}}, 7], "activeTab": 3.9, "extra": "kept"},
            "settings": {
                "shell": "tcsh", "theme": "dark", "fontSize": 400, "zoomScope": "tab",
                "paneModifier": "meta", "frameSize": "huge", "renderer": "canvas",
                "autoCopyPaste": "yes", "warnMultilinePaste": 0, "chordHints": null,
                "scrollback": 123, "keybindings": {"new-tab": null, "bogus": "Ctrl+Q"},
                "pulse": {"enabled": "true", "notifications": false, "telemetry": 1, "mentions": true},
                "startCommand": "claude", "unknownSetting": 42
            },
            "ui": {"sidebarWidth": 180, "extraUi": "x"}
        }));
        let want = json!({
            "version": 1,
            "settings": {
                "shell": "system", "theme": "graphite", "fontSize": 40, "zoomScope": "global",
                "paneModifier": "alt", "frameSize": "normal", "renderer": "dom",
                "autoCopyPaste": true, "warnMultilinePaste": true, "chordHints": true,
                "scrollback": 10000,
                "pulse": {"enabled": true, "notifications": false, "inAppNotifications": true,
                    "telemetry": true, "usage": true, "mentions": true},
                "keybindings": {"new-tab": null},
                "startCommand": "claude", "unknownSetting": 42
            },
            "favorites": [{"path": "/a"}],
            "recents": ["/x", "/y"],
            "workspaces": [{"id": "w", "name": "W"}],
            "lastLayout": {"tabs": [{"title": "T", "tree": {}}], "activeTab": 0, "extra": "kept"},
            "ui": {"sidebarVisible": true, "sidebarWidth": 180, "knowledgePanelVisible": false,
                "knowledgePanelWidth": 300, "sidePanelTab": "git", "extraUi": "x"},
            "extraTopLevel": {"kept": true},
            "claudeAccounts": [{"id": "a"}],
            "sshProfiles": [],
            "sshGroups": [{"id": "g", "name": "G", "memberIds": ["p1"]}, {"id": "h", "memberIds": []}]
        });
        // Text, not Value: the comparison includes the key order.
        assert_eq!(to_pretty(&Value::Object(out)), to_pretty(&want));
    }

    #[test]
    fn key_order_follows_javascript_object_spread() {
        // Defaults first in their order; a known key keeps its place; a new key goes last.
        let c = r(json!({"zzz": 1, "ui": {"extra": 1, "sidebarWidth": 9}, "version": 1,
            "settings": {"startCommand": "x", "theme": "ocean"}}));
        assert_eq!(
            keys(&c),
            [
                "version",
                "settings",
                "favorites",
                "recents",
                "workspaces",
                "lastLayout",
                "ui",
                "zzz"
            ]
        );
        assert_eq!(keys(c["ui"].as_object().unwrap()).last(), Some(&"extra"));
        assert_eq!(keys(settings(&c))[1..3], ["theme", "fontSize"]);
        assert_eq!(keys(settings(&c)).last(), Some(&"startCommand"));
    }

    #[test]
    fn a_dropped_key_leaves_the_others_in_order() {
        // Each place that drops a settings key, with two keys behind it that must not swap.
        for (key, junk) in [
            ("keybindings", json!({})),
            ("discordPresence", json!(1)),
            ("resumeAgentSessions", json!("x")),
            ("fullscreenWheel", json!("bad")),
            ("motion", json!("bad")),
            ("motionSpeed", json!(2)),
        ] {
            let c = r(json!({"settings": {key: junk, "startCommand": "a", "unknownSetting": 1}}));
            let tail: Vec<&str> = keys(settings(&c)).into_iter().skip(12).collect();
            assert_eq!(tail, ["startCommand", "unknownSetting"], "{key}");
        }
    }

    #[test]
    fn repair_is_idempotent() {
        for v in
            [fixture(), json!({}), json!({"settings": {"pulse": 1}, "lastLayout": {"tabs": [1]}})]
        {
            let once = repair(&v, WIN);
            assert_eq!(
                to_pretty(&Value::Object(repair(&Value::Object(once.clone()), WIN))),
                to_pretty(&Value::Object(once))
            );
        }
    }

    #[test]
    fn a_valid_config_is_unchanged() {
        assert_eq!(to_pretty(&Value::Object(repair(&fixture(), WIN))), FIXTURE.trim_end());
    }
}
