//! Saved workspaces in the config (Electron's `src/shared/workspaces.ts` at 1d9af70f), on the
//! config's own JSON. An entry is an object kept in its key order with every field this app does
//! not know, and a change is the spread JavaScript makes: a key keeps its place, a new one goes
//! last, a dropped one closes the gap. That keeps an entry byte-identical to what Electron would
//! write, which the sync merge compares.
//!
//! `pinned`, `hidden` and `private` are `true` or absent, never `false` (a `false` would read as an
//! edit to the merge); readers test `== true`, so a malformed value from a peer never counts.

use crate::mcp_library;
use crate::shell::PaneLaunch;
use crate::tree::{Node, children, is_split};
use crate::wizard::MAX_GRID;
use crate::workspace_about;
use serde_json::{Map, Value};
use std::collections::HashSet;

type Config = Map<String, Value>;

/// How many workspaces a config keeps; adding past it evicts one.
pub const MAX_WORKSPACES: usize = 50;
/// How many Home's Pinned row holds; pinning a further one is refused.
pub const MAX_PINNED: usize = 4;
/// The most panes a saved workspace opens (#500): the wizard's largest grid. A synced tree with
/// more opens its first ones, not a shell for each of thousands.
pub const MAX_PANES: usize = MAX_GRID * MAX_GRID;

/// Why a pin or a hide was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// `MAX_PINNED` are pinned already.
    Limit,
    /// No workspace has that id.
    Missing,
}

fn list(config: &Config) -> &[Value] {
    config.get("workspaces").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

fn id_of(w: &Value) -> Option<&str> {
    w.get("id").and_then(Value::as_str)
}

/// `lastOpenedAt`; 0 where a hand-edited entry has none. Deliberately not Electron's answer
/// there: JavaScript compares `undefined` as neither older nor newer, so such an entry's place in
/// the list decides; here it is simply the oldest.
fn opened_at(w: &Value) -> f64 {
    w.get("lastOpenedAt").and_then(Value::as_f64).unwrap_or(0.0)
}

/// `{...config, workspaces}`.
fn with_list(config: &Config, workspaces: Vec<Value>) -> Config {
    let mut next = config.clone();
    next.insert("workspaces".into(), Value::Array(workspaces));
    next
}

/// Every workspace with `id` changed by `change`, the others as they are.
fn map_one(config: &Config, id: &str, change: impl Fn(&mut Map<String, Value>)) -> Config {
    let mapped = list(config)
        .iter()
        .map(|w| {
            let mut w = w.clone();
            if id_of(&w) == Some(id)
                && let Some(obj) = w.as_object_mut()
            {
                change(obj);
            }
            w
        })
        .collect();
    with_list(config, mapped)
}

/// The workspace with `id`.
pub fn find<'a>(config: &'a Config, id: &str) -> Option<&'a Value> {
    list(config).iter().find(|w| id_of(w) == Some(id))
}

/// Strictly `hidden == true` (#1228).
pub fn is_hidden(w: &Value) -> bool {
    w["hidden"] == true
}

/// Strictly `private == true` (#762): screenshot mode leaves it out of the sidebar.
pub fn is_private(w: &Value) -> bool {
    w["private"] == true
}

/// Strictly `pinned == true`, and not hidden: a pin nobody can see is neither shown, counted
/// against the cap, nor protected like one.
pub fn is_pinned(w: &Value) -> bool {
    w["pinned"] == true && !is_hidden(w)
}

/// `tree` without any `agentSession` (#1224): a workspace's tree syncs to the user's other
/// devices, where a session id from this one names nothing.
pub fn strip_agent_sessions(tree: &Node) -> Node {
    let mut out = tree.clone();
    if is_split(tree) {
        if tree.get("children").is_some_and(Value::is_array) {
            out["children"] = children(tree).iter().map(strip_agent_sessions).collect();
        }
    } else if let Some(obj) = out.as_object_mut() {
        obj.shift_remove("agentSession");
    }
    out
}

fn without_sessions(w: &Value) -> Value {
    let mut w = w.clone();
    if let Some(tree) = w.get("tree").filter(|t| t.is_object()).map(strip_agent_sessions) {
        w["tree"] = tree;
    }
    w
}

/// Adds `incoming`, or replaces the workspace with its id where it stands. Past `max` the least
/// recently opened goes: first among those neither pinned nor hidden, then among the hidden (a
/// resting project is the one nobody opens, so on age alone hiding would delete it), and only then
/// among the pinned. A workspace in `open` goes only when nothing else is left: its tab would run
/// on unsaved, with every later layout change lost. The newcomer is never its own victim.
pub fn upsert(config: &Config, incoming: &Value, max: usize, open: &HashSet<String>) -> Config {
    let ws = without_sessions(incoming);
    let existing = list(config);
    // JavaScript's `w.id === ws.id`: the raw values, so an entry without a string id never
    // stands in for a newcomer with one.
    let same_id = |w: &Value| w.get("id") == ws.get("id");
    if existing.iter().any(same_id) {
        let replaced = existing.iter().map(|w| if same_id(w) { ws.clone() } else { w.clone() });
        return with_list(config, replaced.collect());
    }
    let mut combined = existing.to_vec();
    combined.push(ws);
    if combined.len() > max {
        let closed = |w: &Value| !id_of(w).is_some_and(|id| open.contains(id));
        let plain = |w: &Value| closed(w) && !is_pinned(w) && !is_hidden(w);
        let victim = least_recent(existing, plain)
            .or_else(|| least_recent(existing, |w| closed(w) && is_hidden(w)))
            .or_else(|| least_recent(existing, closed))
            .or_else(|| least_recent(existing, |_| true));
        if let Some(i) = victim {
            combined.remove(i);
        }
        // #1091: an evicted workspace's About goes with it.
        return workspace_about::prune(&with_list(config, combined));
    }
    with_list(config, combined)
}

fn least_recent(workspaces: &[Value], eligible: impl Fn(&Value) -> bool) -> Option<usize> {
    let mut found: Option<usize> = None;
    for (i, w) in workspaces.iter().enumerate() {
        if eligible(w) && found.is_none_or(|j| opened_at(w) < opened_at(&workspaces[j])) {
            found = Some(i);
        }
    }
    found
}

/// Whether the workspace `id` may be pinned now: already pinned (a no-op), or fewer than `max`
/// are. False for an unknown id.
pub fn can_pin(config: &Config, id: &str, max: usize) -> bool {
    find(config, id).is_some_and(|w| is_pinned(w) || pinned_count(config) < max)
}

/// Pins or unpins `id`. A pin drops `hidden` (never both, and a pin is a wish to see it); an
/// unpin deletes the key and leaves `hidden` alone.
pub fn set_pinned(config: &Config, id: &str, pinned: bool, max: usize) -> Result<Config, Refused> {
    if find(config, id).is_none() {
        return Err(Refused::Missing);
    }
    if pinned && !can_pin(config, id, max) {
        return Err(Refused::Limit);
    }
    Ok(map_one(config, id, |w| {
        if pinned {
            w.shift_remove("hidden");
            w.insert("pinned".into(), true.into());
        } else {
            w.shift_remove("pinned");
        }
    }))
}

/// Hides or shows `id` (#1228). Hiding drops the pin; showing deletes the key and brings no pin
/// back.
pub fn set_hidden(config: &Config, id: &str, hidden: bool) -> Result<Config, Refused> {
    if find(config, id).is_none() {
        return Err(Refused::Missing);
    }
    Ok(map_one(config, id, |w| {
        if hidden {
            w.shift_remove("pinned");
            w.insert("hidden".into(), true.into());
        } else {
            w.shift_remove("hidden");
        }
    }))
}

/// The layout file a saved workspace shows while its tab is active (#940); `None`: the layout
/// in use.
pub fn layout_of(w: &Value) -> Option<&str> {
    w.get("layout").and_then(Value::as_str).filter(|id| !id.is_empty())
}

/// Sets the layout file `id` shows (#940); `None` deletes the key, so the layout in use shows.
pub fn set_layout(config: &Config, id: &str, layout: Option<&str>) -> Result<Config, Refused> {
    if find(config, id).is_none() {
        return Err(Refused::Missing);
    }
    Ok(map_one(config, id, |w| match layout {
        Some(layout) => {
            w.insert("layout".into(), layout.into());
        }
        None => {
            w.shift_remove("layout");
        }
    }))
}

/// Marks `id` private or not (#762). Unmarking deletes the key.
pub fn set_private(config: &Config, id: &str, private: bool) -> Result<Config, Refused> {
    if find(config, id).is_none() {
        return Err(Refused::Missing);
    }
    Ok(map_one(config, id, |w| {
        if private {
            w.insert("private".into(), true.into());
        } else {
            w.shift_remove("private");
        }
    }))
}

/// How many are pinned (and so visible as pinned).
pub fn pinned_count(config: &Config) -> usize {
    list(config).iter().filter(|w| is_pinned(w)).count()
}

/// The workspaces, most recently opened first.
pub fn recent(config: &Config) -> Vec<Value> {
    let mut sorted = list(config).to_vec();
    sorted.sort_by(|a, b| opened_at(b).total_cmp(&opened_at(a)));
    sorted
}

/// Every pinned workspace, most recently opened first. Deliberately not capped: two devices each
/// pinning within the cap merge to more, and hiding some would hide pins without a word.
pub fn pinned(config: &Config) -> Vec<Value> {
    recent(config).into_iter().filter(is_pinned).collect()
}

/// How many panes a closed workspace opens with, the count its sidebar row shows: its tree's
/// leaves, or for an entry from before trees (or a tree without a leaf) its grid's cells
/// (`buildSidebarModel`).
pub fn saved_panes(w: &Value) -> usize {
    let tree = w.get("tree").and_then(crate::tree::normalize_tree);
    match tree.map_or(0, |t| crate::tree::all_leaf_ids(&t).len()) {
        0 => {
            let (rows, cols) = saved_grid(w);
            rows * cols
        }
        leaves => leaves,
    }
}

/// The grid a workspace opens with when its tree has no leaf: each side 1 to [`MAX_GRID`],
/// whatever a hand edit or a sync left there.
pub fn saved_grid(w: &Value) -> (usize, usize) {
    let side = |key: &str| w["grid"][key].as_u64().unwrap_or(1).clamp(1, MAX_GRID as u64) as usize;
    (side("rows"), side("cols"))
}

/// The shell, run-on-open command and choice of MCP servers workspace `id` gives its panes: the
/// level between a pane's own picks and the settings. Nothing from a workspace that is gone.
pub fn launch_of(config: &Config, id: &str) -> PaneLaunch {
    let w = find(config, id);
    let pick = |key: &str| {
        let value = w?.get(key)?.as_str().filter(|v| !v.is_empty())?;
        Some(value.to_owned())
    };
    PaneLaunch {
        shell: pick("shell"),
        start_command: pick("startCommand"),
        // Its choice of MCP servers (#631) is this device's, in the settings, not the workspace's.
        mcp_servers: w.and_then(|_| mcp_library::workspace_choice(config.get("settings"), id)),
        ..PaneLaunch::default()
    }
}

/// `lastOpenedAt` of `id` set to `when` (epoch ms).
pub fn touch(config: &Config, id: &str, when: u64) -> Config {
    map_one(config, id, |w| {
        w.insert("lastOpenedAt".into(), when.into());
    })
}

/// The config without the workspace `id`, and without its About (#1091).
pub fn remove(config: &Config, id: &str) -> Config {
    let kept = list(config).iter().filter(|w| id_of(w) != Some(id)).cloned().collect();
    workspace_about::prune(&with_list(config, kept))
}

/// The workspace's saved layout and name replaced, without session ids.
pub fn sync_layout(config: &Config, id: &str, tree: &Node, name: &str) -> Config {
    let tree = strip_agent_sessions(tree);
    map_one(config, id, |w| {
        w.insert("tree".into(), tree.clone());
        w.insert("name".into(), name.into());
    })
}

/// A saved workspace edited: `name` (trimmed) always; `start_command` (trimmed) and `shell` set
/// when given and non-empty, dropped otherwise. The folder is no part of it (#1219): it is synced,
/// while a folder is per device, so a folder change is a re-link ([`crate::path_links`]).
pub fn edit(
    config: &Config,
    id: &str,
    name: &str,
    start_command: Option<&str>,
    shell: Option<&str>,
) -> Config {
    let start = start_command.map(str::trim).filter(|s| !s.is_empty());
    let shell = shell.filter(|s| !s.is_empty());
    map_one(config, id, |w| {
        w.insert("name".into(), name.trim().into());
        for (key, value) in [("startCommand", start), ("shell", shell)] {
            match value {
                Some(v) => {
                    w.insert(key.into(), v.into());
                }
                None => {
                    w.shift_remove(key);
                }
            }
        }
    })
}

/// A new workspace as the wizard creates it (Electron's `createWorkspace`): `{id, name, rootCwd,
/// grid, lastOpenedAt}`, then `startCommand` and `shell` when given, then the `tree` when a pane
/// has picks of its own (without one, the grid opens it).
#[allow(clippy::too_many_arguments)]
pub fn new_workspace(
    id: &str,
    name: &str,
    root_cwd: &str,
    (rows, cols): (usize, usize),
    now_ms: u64,
    start_command: Option<&str>,
    shell: Option<&str>,
    tree: Option<&Node>,
) -> Value {
    let mut w = Map::new();
    w.insert("id".into(), id.into());
    w.insert("name".into(), name.into());
    w.insert("rootCwd".into(), root_cwd.into());
    w.insert("grid".into(), serde_json::json!({"rows": rows, "cols": cols}));
    w.insert("lastOpenedAt".into(), now_ms.into());
    if let Some(command) = start_command.map(str::trim).filter(|c| !c.is_empty()) {
        w.insert("startCommand".into(), command.into());
    }
    if let Some(shell) = shell.filter(|s| !s.is_empty()) {
        w.insert("shell".into(), shell.into());
    }
    if let Some(tree) = tree {
        w.insert("tree".into(), tree.clone());
    }
    Value::Object(w)
}

/// An open tab saved as a workspace (Electron's `saveTabAsWorkspace`): its tree is the layout, the
/// grid a harmless 1×1.
pub fn from_tab(id: &str, name: &str, root_cwd: &str, tree: &Node, now_ms: u64) -> Value {
    serde_json::json!({"id": id, "name": name, "rootCwd": root_cwd, "grid": {"rows": 1, "cols": 1},
        "tree": tree, "lastOpenedAt": now_ms})
}

/// A name for a new or renamed entry against the existing ones (Electron's `validateUniqueName`):
/// the message for the form, or `None` when it is fine. `noun` is `workspace`, `profile`, ….
// shortcut: Rust's `trim`, here and in `edit`, not JavaScript's; they differ only in U+0085 and
// U+FEFF at the ends of a name or command.
pub fn validate_unique_name(name: &str, existing: &[&str], noun: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Some("Enter a name".into());
    }
    let taken = existing.iter().any(|n| n.to_lowercase() == trimmed.to_lowercase());
    if !taken {
        return None;
    }
    let vowel = noun.chars().next().is_some_and(|c| "aeiouAEIOU".contains(c));
    let article = if vowel { "An" } else { "A" };
    Some(format!("{article} {noun} named \"{trimmed}\" already exists"))
}

/// After an edit, whether to offer restarting the open tab's panes in the workspace's folder:
/// only when the edit moved the folder and it is now elsewhere than where they run. Moving it back
/// after a Later leaves nothing to restart.
pub fn restart_after_move(moved: bool, runs_in: Option<&str>, root: Option<&str>) -> bool {
    moved && root.is_some() && runs_in != root
}

/// A linked tab's title is its workspace's name (`canRenameLinkedTab`). Other workspaces
/// keep their names; a case-only rename of this one is allowed. Plain tabs have no constraint.
pub fn linked_tab_name_error(config: &Config, id: Option<&str>, name: &str) -> Option<String> {
    let id = id?;
    let others: Vec<&str> = list(config)
        .iter()
        .filter(|w| id_of(w) != Some(id))
        .filter_map(|w| w.get("name").and_then(Value::as_str))
        .collect();
    validate_unique_name(name, &others, "workspace")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_restart_is_offered_only_away_from_where_the_panes_run() {
        assert!(restart_after_move(true, Some("/old"), Some("/new")));
        // Moved back after a Later: the panes already run there.
        assert!(!restart_after_move(true, Some("/old"), Some("/old")));
        assert!(!restart_after_move(false, Some("/old"), Some("/new")));
        assert!(!restart_after_move(true, Some("/old"), None));
    }

    #[test]
    fn linked_tab_names_are_unique_but_plain_tabs_and_own_case_changes_are_allowed() {
        let config = cfg(vec![
            json!({"id":"a", "name":"Alpha"}),
            json!({"id":"b", "name":"Beta", "hidden":true}),
        ]);
        assert!(linked_tab_name_error(&config, Some("a"), "  bEtA  ").is_some());
        assert!(linked_tab_name_error(&config, Some("a"), "   ").is_some());
        assert_eq!(linked_tab_name_error(&config, Some("a"), "alpha"), None);
        assert_eq!(linked_tab_name_error(&config, Some("a"), "New name"), None);
        assert_eq!(linked_tab_name_error(&config, None, "Beta"), None);
    }

    fn upsert(config: &Config, incoming: &Value, max: usize) -> Config {
        super::upsert(config, incoming, max, &HashSet::new())
    }

    fn cfg(workspaces: Vec<Value>) -> Config {
        let config = json!({"version": 1, "workspaces": workspaces, "lastLayout": null});
        let Value::Object(c) = config else { unreachable!("an object literal") };
        c
    }

    fn ws(id: &str, at: u64) -> Value {
        let grid = json!({"rows": 2, "cols": 2});
        json!({"id": id, "name": id, "rootCwd": "C:\\x", "grid": grid, "lastOpenedAt": at})
    }

    /// Pinned workspaces with these ids, opened at 0, and then `rest`.
    fn pins_then(pinned_ids: &[&str], rest: Vec<Value>) -> Config {
        let mut all: Vec<Value> = pinned_ids.iter().map(|id| pinned_ws(id, 0)).collect();
        all.extend(rest);
        cfg(all)
    }

    fn with(mut w: Value, key: &str, v: Value) -> Value {
        w[key] = v;
        w
    }

    fn pinned_ws(id: &str, at: u64) -> Value {
        with(ws(id, at), "pinned", json!(true))
    }

    #[test]
    fn saved_panes_count_the_tree_else_the_grid() {
        assert_eq!(saved_panes(&ws("a", 0)), 4);
        let tree = json!({"type": "split", "id": "s", "direction": "row", "sizes": [0.5, 0.5],
            "children": [{"type": "leaf", "id": "l1"}, {"type": "leaf", "id": "l2"}]});
        assert_eq!(saved_panes(&with(ws("b", 0), "tree", tree)), 2);
        // What opens: a 1×1 grid.
        assert_eq!(saved_panes(&json!({"id": "c"})), 1);
    }

    /// #425: the count is what opens. A hand-edited grid overflowed `rows * cols` (a panic in a
    /// debug build, while the sidebar draws), and a tree without a leaf opens its grid.
    #[test]
    fn saved_panes_count_what_opens_for_a_huge_grid_and_a_leafless_tree() {
        let side = 4_294_967_296_u64;
        let huge = json!({"id": "h", "grid": {"rows": side, "cols": side}});
        assert_eq!(saved_grid(&huge), (MAX_GRID, MAX_GRID));
        assert_eq!(saved_panes(&huge), MAX_GRID * MAX_GRID);
        assert_eq!(saved_grid(&json!({"grid": {"rows": 0, "cols": -3}})), (1, 1));
        let leafless = with(ws("e", 0), "tree", json!({"type": "split", "children": []}));
        assert_eq!(saved_panes(&leafless), 4);
    }

    #[test]
    fn a_workspace_gives_its_panes_its_shell_and_command() {
        let config = cfg(vec![
            json!({"id": "a", "shell": "wsl", "startCommand": "npm run dev"}),
            json!({"id": "b", "shell": "", "startCommand": 7}),
        ]);
        let a = launch_of(&config, "a");
        assert_eq!(
            (a.shell.as_deref(), a.start_command.as_deref()),
            (Some("wsl"), Some("npm run dev"))
        );
        assert_eq!(launch_of(&config, "b"), PaneLaunch::default());
        assert_eq!(launch_of(&config, "gone"), PaneLaunch::default());
    }

    fn hidden_ws(id: &str, at: u64) -> Value {
        with(ws(id, at), "hidden", json!(true))
    }

    /// What a build from before #1228 leaves when it pins a hidden workspace: both flags.
    fn both_ws(id: &str, at: u64) -> Value {
        with(hidden_ws(id, at), "pinned", json!(true))
    }

    fn ids(c: &Config) -> Vec<&str> {
        list(c).iter().filter_map(id_of).collect()
    }

    fn text(v: &Value) -> String {
        serde_json::to_string(v).unwrap()
    }

    /// Equal as JSON text, key order included: serde_json's map equality ignores the order, and
    /// the order is what keeps an entry byte-identical to Electron's.
    #[track_caller]
    fn same(a: &Value, b: &Value) {
        assert_eq!(text(a), text(b));
    }

    /// The newcomer is never its own victim, among hidden and pinned ones alike.
    #[test]
    fn a_plain_newcomer_survives_a_full_list_of_hidden_or_pinned() {
        let hidden = cfg(vec![hidden_ws("h1", 20), hidden_ws("h2", 10)]);
        assert_eq!(ids(&upsert(&hidden, &ws("n", 99), 2)), ["h1", "n"]);
        let mixed = cfg(vec![pinned_ws("p", 0), hidden_ws("h", 50)]);
        assert_eq!(ids(&upsert(&mixed, &ws("n", 99), 2)), ["p", "n"]);
    }

    #[test]
    fn the_fourth_pin_goes_through_and_a_both_flags_entry_becomes_a_visible_pin() {
        let three = pins_then(&["a", "b", "c"], vec![ws("d", 0)]);
        let four = set_pinned(&three, "d", true, MAX_PINNED).unwrap();
        same(&list(&four)[3], &pinned_ws("d", 0));
        let room = cfg(vec![pinned_ws("a", 0), both_ws("x", 0)]);
        let shown = set_pinned(&room, "x", true, MAX_PINNED).unwrap();
        same(&list(&shown)[1], &pinned_ws("x", 0));
    }

    /// A new `startCommand` and `shell` go last, in that order, as the spread puts them.
    #[test]
    fn edit_appends_new_keys_in_spread_order() {
        let out = edit(&cfg(vec![ws("a", 1)]), "a", "N", Some("npm test"), Some("pwsh"));
        let want = with(ws("a", 1), "name", json!("N"));
        let want = with(with(want, "startCommand", json!("npm test")), "shell", json!("pwsh"));
        same(&list(&out)[0], &want);
    }

    /// An entry without a string id never stands in for a newcomer with one.
    #[test]
    fn odd_entries_are_handled_as_javascript_handles_them() {
        let c = cfg(vec![json!({"name": "x"})]);
        let out = upsert(&c, &json!({"id": 5, "name": "y"}), 50);
        assert_eq!(list(&out).len(), 2);
        let no_children = json!({"type": "split", "id": "s", "children": "junk"});
        same(&strip_agent_sessions(&no_children), &no_children);
    }

    const SID: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";

    fn tree_with_sessions() -> Value {
        json!({"type": "split", "id": "s", "direction": "row", "sizes": [0.5, 0.5], "children": [
            {"type": "leaf", "id": "p1", "cwd": "C:\\x", "agentSession": SID},
            {"type": "leaf", "id": "p2", "name": "Anna", "agentSession": SID}
        ]})
    }

    #[test]
    fn upsert_adds_or_replaces_in_place() {
        assert_eq!(ids(&upsert(&cfg(vec![]), &ws("a", 0), MAX_WORKSPACES)), ["a"]);
        let c = cfg(vec![ws("a", 0), ws("b", 0)]);
        let renamed = with(ws("a", 0), "name", json!("Renamed"));
        let out = upsert(&c, &renamed, MAX_WORKSPACES);
        assert_eq!(ids(&out), ["a", "b"]);
        assert_eq!(find(&out, "a").unwrap()["name"], "Renamed");
    }

    /// #160: the cap evicts the least recently opened, not the first created.
    #[test]
    fn the_cap_evicts_the_least_recently_opened() {
        let c = cfg(vec![ws("a", 1_000), ws("b", 1)]);
        assert_eq!(ids(&upsert(&c, &ws("c", 2_000), 2)), ["a", "c"]);
    }

    #[test]
    fn touch_remove_and_recent() {
        let c = cfg(vec![ws("a", 10), ws("b", 30), ws("c", 20)]);
        let touched = touch(&c, "a", 999);
        assert_eq!(find(&touched, "a").unwrap()["lastOpenedAt"], 999);
        assert_eq!(find(&touched, "b").unwrap()["lastOpenedAt"], 30);
        assert_eq!(touch(&c, "zzz", 999), c);
        assert_eq!(ids(&remove(&c, "a")), ["b", "c"]);
        let order: Vec<Value> = recent(&c).iter().map(|w| w["id"].clone()).collect();
        assert_eq!(order, [json!("b"), json!("c"), json!("a")]);
        assert_eq!(ids(&c), ["a", "b", "c"]);
    }

    /// #1091: WHEN a saved workspace is deleted (or evicted past the cap) THEN its About goes.
    #[test]
    fn a_workspace_takes_its_about_along() {
        let c = cfg(vec![ws("a", 10), ws("b", 30)]);
        let c = workspace_about::set(&workspace_about::set(&c, "a", "A"), "b", "B");
        let removed = remove(&c, "a");
        assert_eq!(workspace_about::text(&removed, "a"), None);
        assert_eq!(workspace_about::text(&removed, "b"), Some("B"));
        let evicted = upsert(&c, &ws("c", 50), 2);
        assert_eq!(ids(&evicted), ["b", "c"]);
        assert_eq!(evicted[workspace_about::KEY], json!([{"id": "b", "text": "B"}]));
        let replaced = upsert(&c, &ws("a", 60), 2);
        assert_eq!(workspace_about::text(&replaced, "a"), Some("A"), "a replace keeps it");
    }

    #[test]
    fn sync_layout_sets_tree_and_name_without_session_ids() {
        let c = cfg(vec![ws("a", 1), ws("b", 1)]);
        let out = sync_layout(&c, "a", &tree_with_sessions(), "Alpha 2");
        let a = find(&out, "a").unwrap();
        assert_eq!(a["name"], "Alpha 2");
        let want = json!({"type": "split", "id": "s", "direction": "row", "sizes": [0.5, 0.5],
            "children": [{"type": "leaf", "id": "p1", "cwd": "C:\\x"},
                         {"type": "leaf", "id": "p2", "name": "Anna"}]});
        same(&a["tree"], &want);
        same(find(&out, "b").unwrap(), &ws("b", 1));
        assert_eq!(sync_layout(&c, "zzz", &json!({"type": "leaf", "id": "x"}), "X"), c);
    }

    /// #1224: a workspace's tree syncs, so a session id from this device never goes into it.
    #[test]
    fn upsert_stores_no_session_ids() {
        let added = upsert(&cfg(vec![]), &with(ws("a", 0), "tree", tree_with_sessions()), 50);
        assert!(!text(&added["workspaces"]).contains(SID));
        let replaced = with(with(ws("a", 0), "name", json!("A2")), "tree", tree_with_sessions());
        let out = upsert(&cfg(vec![ws("a", 0)]), &replaced, 50);
        assert!(!text(&out["workspaces"]).contains("agentSession"));
        assert_eq!(find(&out, "a").unwrap()["name"], "A2");
        same(&list(&upsert(&cfg(vec![]), &ws("a", 0), 50))[0], &ws("a", 0));
    }

    /// The wizard's workspace, through the grid and the list, is the JSON Electron writes for the
    /// same picks, key for key.
    #[test]
    fn a_created_workspace_is_written_as_electron_writes_it() {
        use crate::wizard::{Cells, PaneMeta, slice_cells};
        let mut cells = Cells::new();
        let ssh = json!({"kind": "profile", "id": "p1"});
        cells.insert(0, PaneMeta { name: Some("api".into()), ..PaneMeta::default() });
        cells.insert(1, PaneMeta { ssh: Some((ssh.clone(), "web".into())), ..PaneMeta::default() });
        let mut grid_cells = slice_cells(&cells, 1, 2);
        for cell in &mut grid_cells {
            cell.get_or_insert_default().insert("cwd".into(), "C:\\code".into());
        }
        let mut n = 0;
        let mut next = || {
            n += 1;
            format!("split-{n}")
        };
        let tree = crate::tree::build_grid(1, 2, &["pane-1", "pane-2"], &mut next, &grid_cells);
        let w =
            new_workspace("w1", "Web", "C:\\code", (1, 2), 7, Some(" npm i "), None, tree.as_ref());
        let out = upsert(&cfg(vec![]), &w, MAX_WORKSPACES);
        let want = r#"[{"id":"w1","name":"Web","rootCwd":"C:\\code","grid":{"rows":1,"cols":2},"lastOpenedAt":7,"startCommand":"npm i","tree":{"type":"split","id":"split-1","direction":"row","children":[{"type":"leaf","id":"pane-1","cwd":"C:\\code","name":"api"},{"type":"leaf","id":"pane-2","cwd":"C:\\code","ssh":{"kind":"profile","id":"p1"}}],"sizes":[0.5,0.5]}}]"#;
        assert_eq!(text(&out["workspaces"]), want);
        // A plain grid has no tree; a saved tab is its tree.
        let plain = new_workspace("w2", "X", "/x", (2, 2), 1, None, Some("wsl"), None);
        assert_eq!(
            text(&plain),
            r#"{"id":"w2","name":"X","rootCwd":"/x","grid":{"rows":2,"cols":2},"lastOpenedAt":1,"shell":"wsl"}"#
        );
        let leaf = json!({"type": "leaf", "id": "pane-3"});
        let tab = from_tab("w3", "T", "/t", &leaf, 2);
        assert_eq!(saved_panes(&tab), 1);
        assert_eq!(
            text(&tab),
            r#"{"id":"w3","name":"T","rootCwd":"/t","grid":{"rows":1,"cols":1},"tree":{"type":"leaf","id":"pane-3"},"lastOpenedAt":2}"#
        );
    }

    #[test]
    fn names_must_be_given_and_unique_ignoring_case() {
        assert_eq!(validate_unique_name("   ", &[], "workspace").as_deref(), Some("Enter a name"));
        let dup = validate_unique_name(" alpha ", &["Alpha"], "workspace");
        assert_eq!(dup.as_deref(), Some("A workspace named \"alpha\" already exists"));
        let account = validate_unique_name("x", &["X"], "account");
        assert_eq!(account.as_deref(), Some("An account named \"x\" already exists"));
        assert_eq!(validate_unique_name("Gamma", &["Alpha", "Beta"], "workspace"), None);
    }

    #[test]
    fn edit_changes_name_command_and_shell_but_never_the_folder() {
        let tree = json!({"type": "leaf", "id": "p", "cwd": "C:\\code\\web\\src"});
        let w0 = with(with(ws("a", 5), "tree", tree.clone()), "startCommand", json!("npm run dev"));
        let c = cfg(vec![w0.clone()]);
        let out = edit(&c, "a", "  New  ", Some("  npm test "), Some("wsl"));
        let a = find(&out, "a").unwrap();
        assert_eq!(a["name"], "New");
        assert_eq!(a["startCommand"], "npm test");
        assert_eq!((a["shell"].clone(), a["tree"].clone()), (json!("wsl"), tree));
        assert_eq!(a["rootCwd"], "C:\\x");
        let cleared = edit(&out, "a", "New", Some("   "), None);
        let a = find(&cleared, "a").unwrap().as_object().unwrap();
        assert!(!a.contains_key("startCommand") && !a.contains_key("shell"));
        assert_eq!(edit(&c, "zzz", "X", None, None), c);
        let plain = edit(&cfg(vec![ws("b", 1)]), "b", "X", None, None);
        same(&list(&plain)[0], &with(ws("b", 1), "name", json!("X")));
    }

    #[test]
    fn pinning_spreads_and_unpinning_restores_the_entry_byte_for_byte() {
        let w0 = with(ws("a", 7), "futureField", json!({"x": 1}));
        let out = set_pinned(&cfg(vec![w0.clone(), ws("b", 0)]), "a", true, MAX_PINNED).unwrap();
        same(&list(&out)[0], &with(w0.clone(), "pinned", json!(true)));
        same(&list(&out)[1], &ws("b", 0));
        let back = set_pinned(&out, "a", false, MAX_PINNED).unwrap();
        assert_eq!(text(&list(&back)[0]), text(&w0));
    }

    #[test]
    fn the_fifth_pin_is_refused_and_a_missing_id_too() {
        let full = pins_then(&["a", "b", "c", "d"], vec![ws("e", 0)]);
        assert_eq!(set_pinned(&full, "e", true, MAX_PINNED), Err(Refused::Limit));
        assert!(!can_pin(&full, "e", MAX_PINNED));
        // At the limit a pinned one re-pins as a no-op and still unpins.
        assert_eq!(set_pinned(&full, "a", true, MAX_PINNED), Ok(full.clone()));
        let unpinned = set_pinned(&full, "a", false, MAX_PINNED).unwrap();
        assert!(!list(&unpinned)[0].as_object().unwrap().contains_key("pinned"));
        let three = pins_then(&["a", "b", "c"], vec![ws("d", 0)]);
        assert!(can_pin(&three, "d", MAX_PINNED));
        assert_eq!(set_pinned(&cfg(vec![ws("a", 0)]), "zzz", true, 4), Err(Refused::Missing));
        assert_eq!(set_hidden(&cfg(vec![ws("a", 0)]), "zzz", false), Err(Refused::Missing));
        assert!(!can_pin(&cfg(vec![ws("a", 0)]), "zzz", MAX_PINNED));
    }

    #[test]
    fn only_a_real_true_counts_as_a_pin() {
        let odd = |id: &str, v: Value| with(ws(id, 99), "pinned", v);
        let malformed = vec![odd("x", json!("yes")), odd("y", json!(1)), ws("d", 0)];
        assert!(can_pin(&pins_then(&["a", "b", "c"], malformed), "d", MAX_PINNED));
        let c = cfg(vec![
            pinned_ws("a", 10),
            ws("b", 50),
            pinned_ws("c", 30),
            odd("x", json!("yes")),
            pinned_ws("d", 20),
        ]);
        let order: Vec<Value> = pinned(&c).iter().map(|w| w["id"].clone()).collect();
        assert_eq!(order, [json!("c"), json!("d"), json!("a")]);
    }

    /// A sync merge can exceed the cap: every pin is shown, none further allowed.
    #[test]
    fn pins_past_the_cap_are_all_shown() {
        let mut all: Vec<Value> = (1..=6).map(|i| pinned_ws(&format!("p{i}"), i)).collect();
        all.push(ws("g", 0));
        let c = cfg(all);
        assert_eq!(pinned(&c).len(), 6);
        assert_eq!(pinned_count(&c), 6);
        assert!(!can_pin(&c, "g", MAX_PINNED));
        assert!(can_pin(&c, "p1", MAX_PINNED));
    }

    #[test]
    fn touch_sync_and_edit_keep_pin_and_hide() {
        for w in [pinned_ws("a", 1), hidden_ws("a", 1)] {
            let c = cfg(vec![w.clone()]);
            let key = if is_hidden(&w) { "hidden" } else { "pinned" };
            assert_eq!(find(&touch(&c, "a", 9), "a").unwrap()[key], true);
            let leaf = json!({"type": "leaf", "id": "p"});
            assert_eq!(find(&sync_layout(&c, "a", &leaf, "N"), "a").unwrap()[key], true);
            assert_eq!(find(&edit(&c, "a", "N", Some(""), None), "a").unwrap()[key], true);
        }
    }

    #[test]
    fn eviction_spares_an_open_workspace_until_nothing_else_is_left() {
        fn add(c: &Config, spared: &[&str]) -> Vec<String> {
            let open = spared.iter().map(|id| id.to_string()).collect();
            ids(&super::upsert(c, &ws("n", 99), 2, &open)).into_iter().map(Into::into).collect()
        }
        // The daily one is the oldest: a plain one goes instead.
        assert_eq!(add(&cfg(vec![ws("daily", 1), ws("x", 50)]), &["daily"]), ["daily", "n"]);
        // Before a hidden and a pinned one too, whatever their age.
        assert_eq!(add(&cfg(vec![ws("daily", 1), hidden_ws("h", 50)]), &["daily"]), ["daily", "n"]);
        assert_eq!(add(&cfg(vec![ws("daily", 1), pinned_ws("p", 50)]), &["daily"]), ["daily", "n"]);
        // An open pin is spared as well, and all open: the least recent goes as ever.
        assert_eq!(add(&cfg(vec![pinned_ws("p", 1), ws("x", 2)]), &["p"]), ["p", "n"]);
        assert_eq!(add(&cfg(vec![ws("a", 5), ws("b", 1)]), &["a", "b"]), ["a", "n"]);
    }

    #[test]
    fn eviction_spares_pinned_then_hidden() {
        let spare_pin = cfg(vec![pinned_ws("old", 1), ws("mid", 50)]);
        assert_eq!(ids(&upsert(&spare_pin, &ws("new", 100), 2)), ["old", "new"]);
        let spare_hidden = cfg(vec![hidden_ws("parked", 1), ws("mid", 50)]);
        assert_eq!(ids(&upsert(&spare_hidden, &ws("new", 100), 2)), ["parked", "new"]);
        let plain =
            cfg(vec![hidden_ws("h", 0), pinned_ws("p", 1), ws("x", 30), ws("y", 10), ws("z", 20)]);
        assert_eq!(ids(&upsert(&plain, &ws("n", 99), 5)), ["h", "p", "x", "z", "n"]);
        // No plain one left: the least recent hidden goes before any pinned one.
        let tiers = cfg(vec![pinned_ws("p", 0), hidden_ws("h1", 20), hidden_ws("h2", 10)]);
        assert_eq!(ids(&upsert(&tiers, &hidden_ws("n", 99), 3)), ["p", "h1", "n"]);
        // Both flags: evicted as hidden, not spared as pinned.
        let mixed = cfg(vec![both_ws("b", 0), pinned_ws("p", 1)]);
        assert_eq!(ids(&upsert(&mixed, &pinned_ws("n", 99), 2)), ["p", "n"]);
        // All pinned: the least recent pin goes, never the newcomer.
        let pins = cfg(vec![pinned_ws("a", 5), pinned_ws("b", 1)]);
        assert_eq!(ids(&upsert(&pins, &ws("n", 99), 2)), ["a", "n"]);
        assert_eq!(ids(&upsert(&pins, &pinned_ws("c", 9), 2)), ["a", "c"]);
    }

    #[test]
    fn hiding_spreads_drops_the_pin_and_showing_restores_the_entry() {
        let w0 = with(ws("a", 7), "futureField", json!({"x": 1}));
        let out = set_hidden(&cfg(vec![w0.clone(), ws("b", 0)]), "a", true).unwrap();
        same(&list(&out)[0], &with(w0.clone(), "hidden", json!(true)));
        let back = set_hidden(&out, "a", false).unwrap();
        assert_eq!(text(&list(&back)[0]), text(&w0));
        let plain_f = with(ws("a", 3), "f", json!(1));
        let pinned_f = cfg(vec![with(pinned_ws("a", 3), "f", json!(1))]);
        let hid = set_hidden(&pinned_f, "a", true).unwrap();
        same(&list(&hid)[0], &with(plain_f.clone(), "hidden", json!(true)));
        // Showing brings no pin back; hiding an entry with both flags repairs it.
        same(&list(&set_hidden(&hid, "a", false).unwrap())[0], &plain_f);
        let repaired = set_hidden(&cfg(vec![both_ws("a", 0)]), "a", true).unwrap();
        same(&list(&repaired)[0], &hidden_ws("a", 0));
        // No-ops byte for byte: hiding a hidden one, showing a listed (pinned) one.
        let h = cfg(vec![hidden_ws("a", 5), ws("b", 0)]);
        assert_eq!(text(&set_hidden(&h, "a", true).unwrap()["workspaces"]), text(&h["workspaces"]));
        let listed = cfg(vec![with(pinned_ws("a", 5), "f", json!(1))]);
        let shown = set_hidden(&listed, "a", false).unwrap();
        assert_eq!(text(&shown["workspaces"]), text(&listed["workspaces"]));
    }

    /// #762: a private mark is a key of its own, kept by a pin and a hide, and gone once unmarked.
    #[test]
    fn marking_private_adds_the_key_and_unmarking_restores_the_entry() {
        let w0 = with(pinned_ws("a", 7), "futureField", json!({"x": 1}));
        let out = set_private(&cfg(vec![w0.clone(), ws("b", 0)]), "a", true).unwrap();
        same(&list(&out)[0], &with(w0.clone(), "private", json!(true)));
        assert!(is_private(&list(&out)[0]) && !is_private(&list(&out)[1]));
        assert!(is_pinned(&list(&out)[0]), "the pin stays");
        let back = set_private(&out, "a", false).unwrap();
        assert_eq!(text(&list(&back)[0]), text(&w0));
        assert!(is_private(&list(&set_hidden(&out, "a", true).unwrap())[0]), "a hide keeps it");
        assert!(!is_private(&with(ws("a", 0), "private", json!("yes"))));
        assert_eq!(set_private(&cfg(vec![ws("a", 0)]), "zzz", true), Err(Refused::Missing));
    }

    #[test]
    fn pinning_a_hidden_workspace_shows_it_and_unpinning_leaves_it_hidden() {
        let hidden_f = cfg(vec![with(hidden_ws("a", 3), "f", json!(1))]);
        let out = set_pinned(&hidden_f, "a", true, MAX_PINNED).unwrap();
        same(&list(&out)[0], &with(with(ws("a", 3), "f", json!(1)), "pinned", json!(true)));
        let unpinned = set_pinned(&cfg(vec![both_ws("a", 0)]), "a", false, 4).unwrap();
        same(&list(&unpinned)[0], &hidden_ws("a", 0));
    }

    #[test]
    fn hidden_wins_over_a_pin_the_entry_still_carries() {
        let flags = |w: &Value| (is_hidden(w), is_pinned(w));
        assert_eq!(flags(&ws("a", 0)), (false, false));
        assert_eq!(flags(&pinned_ws("a", 0)), (false, true));
        assert_eq!(flags(&hidden_ws("a", 0)), (true, false));
        assert_eq!(flags(&both_ws("a", 0)), (true, false));
        for v in [json!("yes"), json!(1), json!(false), json!(null)] {
            assert_eq!(flags(&with(pinned_ws("x", 0), "hidden", v.clone())), (false, true), "{v}");
        }
        let c =
            cfg(vec![pinned_ws("a", 10), both_ws("b", 30), pinned_ws("c", 20), hidden_ws("d", 40)]);
        let order: Vec<Value> = pinned(&c).iter().map(|w| w["id"].clone()).collect();
        assert_eq!(order, [json!("c"), json!("a")]);
        // Three on screen and one nobody sees: the cap counts the pins a user can see.
        let three = pins_then(&["a", "b", "c"], vec![both_ws("x", 0), ws("d", 0)]);
        assert_eq!(pinned_count(&three), 3);
        assert!(can_pin(&three, "d", MAX_PINNED));
        let full = pins_then(&["a", "b", "c", "d"], vec![both_ws("x", 0)]);
        assert_eq!(set_pinned(&full, "x", true, MAX_PINNED), Err(Refused::Limit));
    }

    /// #940: a saved workspace's layout is a key of its entry, after the others; none deletes it.
    #[test]
    fn a_workspaces_layout_is_a_key_of_its_entry() {
        let config: Config = serde_json::from_value(json!({
            "workspaces": [{"id": "w1", "name": "One", "rootCwd": "/a"}]
        }))
        .unwrap();
        let set = set_layout(&config, "w1", Some("focus")).unwrap();
        let w = find(&set, "w1").unwrap();
        assert_eq!(layout_of(w), Some("focus"));
        let keys: Vec<&String> = w.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["id", "name", "rootCwd", "layout"]);
        let unset = set_layout(&set, "w1", None).unwrap();
        assert_eq!(find(&unset, "w1").unwrap(), find(&config, "w1").unwrap());
        assert!(set_layout(&config, "w9", Some("focus")).is_err());
    }
}
