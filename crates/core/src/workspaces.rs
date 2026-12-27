//! Saved workspaces in the config, on the config's own JSON. An entry is an object kept in its key
//! order with every field this app does not know, and a change is the spread JavaScript makes: a
//! key keeps its place, a new one goes last, a dropped one closes the gap. That keeps an unchanged
//! entry byte-identical, which the sync merge compares.
//!
//! `pinned` and `hidden` are `true` or absent, never `false` (a `false` would read as an edit to
//! the merge); readers test `== true`, so a malformed value from a peer never counts.

use crate::shell::PaneLaunch;
use crate::tree::{Node, children, is_split, map_leaves};
use crate::wizard::MAX_GRID;
use crate::workspace_about;
use serde_json::{Map, Value};

type Config = Map<String, Value>;

/// How many workspaces a config keeps. Adding past it is refused ([`upsert`]).
pub const MAX_WORKSPACES: usize = 50;
/// What the user hears then.
pub const FULL: &str = "50 projects and saved tabs at most. Remove one first.";
/// The most panes a saved workspace opens (#500): the wizard's largest grid. A synced tree with
/// more opens its first ones, not a shell for each of thousands.
pub const MAX_PANES: usize = MAX_GRID * MAX_GRID;

/// Why a hide was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// No workspace has that id.
    Missing,
}

fn list(config: &Config) -> &[Value] {
    config.get("workspaces").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

fn id_of(w: &Value) -> Option<&str> {
    w.get("id").and_then(Value::as_str)
}

/// `{...config, workspaces}`.
fn with_list(config: &Config, workspaces: Vec<Value>) -> Config {
    let mut next = config.clone();
    next.insert("workspaces".into(), Value::Array(workspaces));
    next
}

/// Every workspace with `id` changed by `change`, the others as they are.
pub(crate) fn map_one(
    config: &Config,
    id: &str,
    change: impl Fn(&mut Map<String, Value>),
) -> Config {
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

/// Strictly `pinned == true`, and not hidden. Nothing here pins one any more; one an older version
/// pinned stands before the others, and an entry that has to go is not it.
pub fn is_pinned(w: &Value) -> bool {
    w["pinned"] == true && !is_hidden(w)
}

/// `tree` without the conversations its panes' agents were in, Claude Code's (`agentSession`,
/// #1224) and the others' (`agentThread`), and what those agents did (`agentState`): a workspace's
/// tree syncs to the user's other devices, where an id from this one names nothing.
pub fn strip_agent_sessions(tree: &Node) -> Node {
    let mut out = tree.clone();
    if is_split(tree) {
        if tree.get("children").is_some_and(Value::is_array) {
            out["children"] = children(tree).iter().map(strip_agent_sessions).collect();
        }
    } else if let Some(obj) = out.as_object_mut() {
        obj.shift_remove("agentSession");
        obj.shift_remove("agentThread");
        obj.shift_remove("agentState");
    }
    out
}

/// `tree` as a workspace keeps it: without its panes' conversations ([`strip_agent_sessions`]), the
/// names those gave, the numbers the panes have in this window and which pane's agent started them.
pub fn kept_tree(tree: &Node) -> Node {
    map_leaves(&strip_agent_sessions(tree), &|leaf| {
        leaf.shift_remove("number");
        leaf.shift_remove(crate::layout::STARTED_BY);
        let note = leaf.get("nameBy").filter(|note| note.get("name") == leaf.get("name"));
        if note.is_some_and(|note| note["by"] == "title" || note["sid"].is_string()) {
            leaf.shift_remove("name");
            leaf.shift_remove("nameBy");
        }
    })
}

fn without_sessions(w: &Value) -> Value {
    let mut w = w.clone();
    if let Some(tree) = w.get("tree").filter(|t| t.is_object()).map(kept_tree) {
        w["tree"] = tree;
    }
    w
}

/// Whether there is no room for one more workspace ([`MAX_WORKSPACES`]).
pub fn is_full(config: &Config) -> bool {
    list(config).len() >= MAX_WORKSPACES
}

/// Adds `incoming`, or replaces the workspace with its id where it stands. A full list takes no new
/// one: another would have to go for it, on every device, without the user having said so.
pub fn upsert(config: &Config, incoming: &Value) -> Result<Config, &'static str> {
    let ws = without_sessions(incoming);
    let existing = list(config);
    // JavaScript's `w.id === ws.id`: the raw values, so an entry without a string id never
    // stands in for a newcomer with one.
    let same_id = |w: &Value| w.get("id") == ws.get("id");
    if existing.iter().any(same_id) {
        let replaced = existing.iter().map(|w| if same_id(w) { ws.clone() } else { w.clone() });
        return Ok(with_list(config, replaced.collect()));
    }
    if is_full(config) {
        return Err(FULL);
    }
    let mut combined = existing.to_vec();
    combined.push(ws);
    Ok(with_list(config, combined))
}

/// Hides or shows every one of `ids` (#1228), the entries of a project; those no workspace has are
/// passed over, unless none is left. Hiding drops the pin; showing deletes the key and brings no
/// pin back.
pub fn set_hidden(config: &Config, ids: &[String], hidden: bool) -> Result<Config, Refused> {
    if !ids.iter().any(|id| find(config, id).is_some()) {
        return Err(Refused::Missing);
    }
    let change = |w: &mut Map<String, Value>| {
        if hidden {
            w.shift_remove("pinned");
            w.insert("hidden".into(), true.into());
        } else {
            w.shift_remove("hidden");
        }
    };
    Ok(ids.iter().fold(config.clone(), |config, id| map_one(&config, id, change)))
}

/// `id` without a layout of its own, which leaves the project its first entry stands for: one plain
/// terminal, no command and no shell, called as the project is.
pub fn clear_layout(config: &Config, id: &str) -> Config {
    map_one(config, id, |w| {
        if let Some(name) = w.shift_remove(crate::projects::PROJECT_NAME) {
            w.insert("name".into(), name);
        }
        for key in ["tree", "startCommand", "shell"] {
            w.shift_remove(key);
        }
        w.insert("grid".into(), serde_json::json!({"rows": 1, "cols": 1}));
    })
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

/// The shell and run-on-open command workspace `id` gives its panes: the level between a pane's
/// own picks and the settings. Nothing from a workspace that is gone.
pub fn launch_of(config: &Config, id: &str) -> PaneLaunch {
    let w = find(config, id);
    let pick = |key: &str| {
        let value = w?.get(key)?.as_str().filter(|v| !v.is_empty())?;
        Some(value.to_owned())
    };
    PaneLaunch {
        shell: pick("shell"),
        start_command: pick("startCommand"),
        project: w.map(|_| id.to_owned()).into_iter().collect(),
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

/// Entries that were removed, so that they can come back: each with its place in the list, and its
/// About.
#[derive(Clone, Debug, Default)]
pub struct Taken {
    entries: Vec<(usize, Value)>,
    about: Vec<(String, String, workspace_about::Changed)>,
}

impl Taken {
    /// Entries `ids` as `config` has them.
    pub fn of(config: &Config, ids: &[String]) -> Self {
        let there = |w: &Value| id_of(w).is_some_and(|id| ids.iter().any(|gone| gone == id));
        let entries = list(config).iter().enumerate().filter(|(_, w)| there(w));
        let about = |id: &String| {
            let text = workspace_about::text(config, id)?.to_owned();
            Some((id.clone(), text, workspace_about::changed(config, id)))
        };
        Taken {
            entries: entries.map(|(at, w)| (at, w.clone())).collect(),
            about: ids.iter().filter_map(about).collect(),
        }
    }

    /// `config` with them where they were. One that is there again (a sync) stays as it is. An
    /// error: the list is full by now.
    pub fn put_back(&self, config: &Config) -> Result<Config, &'static str> {
        let mut all = list(config).to_vec();
        for (at, w) in &self.entries {
            if !all.iter().any(|there| id_of(there) == id_of(w)) {
                all.insert((*at).min(all.len()), w.clone());
            }
        }
        if all.len() > MAX_WORKSPACES {
            return Err(FULL);
        }
        let next = with_list(config, all);
        let untold = |id: &str| workspace_about::text(&next, id).is_none();
        let about: Vec<_> = self.about.iter().filter(|(id, ..)| untold(id)).collect();
        let set =
            |c, note: &(String, String, _)| workspace_about::set(&c, &note.0, &note.1, &note.2);
        Ok(about.into_iter().fold(next, set))
    }
}

/// The workspace's saved layout replaced, without what is of this window alone.
pub fn sync_layout(config: &Config, id: &str, tree: &Node) -> Config {
    let tree = kept_tree(tree);
    map_one(config, id, |w| {
        w.insert("tree".into(), tree.clone());
    })
}

/// A saved workspace edited: `start_command` (trimmed) and `shell` set when given and non-empty,
/// dropped otherwise. Its name is [`crate::projects::rename_tab`]'s. The folder is no part of it
/// (#1219): it is synced, while a folder is per device, so a folder change is a re-link
/// ([`crate::path_links`]).
pub fn edit(config: &Config, id: &str, start_command: Option<&str>, shell: Option<&str>) -> Config {
    let start = start_command.map(str::trim).filter(|s| !s.is_empty());
    let shell = shell.filter(|s| !s.is_empty());
    map_one(config, id, |w| {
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

/// A new workspace as the wizard creates it: `{id, name, rootCwd, grid, lastOpenedAt}`, then
/// `startCommand` and `shell` when given, then the `tree` when a pane has picks of its own (without
/// one, the grid opens it).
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

/// An open tab saved as a workspace: its tree is the layout, the grid a harmless 1×1.
pub fn from_tab(id: &str, name: &str, root_cwd: &str, tree: &Node, now_ms: u64) -> Value {
    serde_json::json!({"id": id, "name": name, "rootCwd": root_cwd, "grid": {"rows": 1, "cols": 1},
        "tree": tree, "lastOpenedAt": now_ms})
}

/// A name for a new or renamed entry against the existing ones: the message for the form, or `None`
/// when it is fine. `noun` is `workspace`, `profile`, ….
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

/// After a workspace's folder moved, whether to offer restarting its open tab's panes there: only
/// when it is now elsewhere than where they run. Moving it back after a Later leaves nothing to
/// restart.
pub fn restart_after_move(runs_in: Option<&str>, root: Option<&str>) -> bool {
    root.is_some() && runs_in != root
}

/// A linked tab's title is its workspace's name (`canRenameLinkedTab`). Other workspaces
/// keep their names; a case-only rename of this one is allowed. Plain tabs have no constraint.
pub fn linked_tab_name_error(config: &Config, id: Option<&str>, name: &str) -> Option<String> {
    let id = id?;
    let others = crate::projects::names(config, Some(id));
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    validate_unique_name(name, &others, "saved tab")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_restart_is_offered_only_away_from_where_the_panes_run() {
        assert!(restart_after_move(Some("/old"), Some("/new")));
        // Moved back after a Later: the panes already run there.
        assert!(!restart_after_move(Some("/old"), Some("/old")));
        assert!(!restart_after_move(Some("/old"), None));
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

    fn upsert(config: &Config, incoming: &Value) -> Config {
        super::upsert(config, incoming).unwrap()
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
        let b = PaneLaunch { project: vec!["b".into()], ..PaneLaunch::default() };
        assert_eq!(launch_of(&config, "b"), b);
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

    /// Equal as JSON text, key order included: serde_json's map equality ignores the order, and the
    /// order is part of what the sync merge compares.
    #[track_caller]
    fn same(a: &Value, b: &Value) {
        assert_eq!(text(a), text(b));
    }

    /// A new `startCommand` and `shell` go last, in that order, as the spread puts them.
    #[test]
    fn edit_appends_new_keys_in_spread_order() {
        let out = edit(&cfg(vec![ws("a", 1)]), "a", Some("npm test"), Some("pwsh"));
        let want =
            with(with(ws("a", 1), "startCommand", json!("npm test")), "shell", json!("pwsh"));
        same(&list(&out)[0], &want);
    }

    /// An entry without a string id never stands in for a newcomer with one.
    #[test]
    fn odd_entries_are_handled_as_javascript_handles_them() {
        let c = cfg(vec![json!({"name": "x"})]);
        let out = upsert(&c, &json!({"id": 5, "name": "y"}));
        assert_eq!(list(&out).len(), 2);
        let no_children = json!({"type": "split", "id": "s", "children": "junk"});
        same(&strip_agent_sessions(&no_children), &no_children);
        same(&kept_tree(&no_children), &no_children);
    }

    /// A name that came from a conversation is not a saved tab's: that opens without it.
    #[test]
    fn a_saved_tab_keeps_only_the_names_of_its_own() {
        let leaf = |by: &str, sid: Value| {
            let note = json!({"by": by, "name": "Fix login", "sid": sid});
            json!({"type": "leaf", "id": "p", "name": "Fix login", "nameBy": note, "number": 3,
                "startedBy": "pane-1"})
        };
        let name = |leaf: Value| kept_tree(&leaf).get("name").is_some();
        assert!(!name(leaf("title", json!(SID))) && !name(leaf("agent", json!(SID))));
        assert!(name(leaf("agent", Value::Null)) && name(leaf("user", Value::Null)));
        let bare = json!({"type": "leaf", "id": "p"});
        same(&kept_tree(&leaf("title", json!(SID))), &bare);
    }

    const SID: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";

    fn tree_with_sessions() -> Value {
        json!({"type": "split", "id": "s", "direction": "row", "sizes": [0.5, 0.5], "children": [
            {"type": "leaf", "id": "p1", "cwd": "C:\\x", "agentSession": SID},
            {"type": "leaf", "id": "p2", "name": "Anna", "agentThread": {"agent": "codex", "id": SID}}
        ]})
    }

    #[test]
    fn upsert_adds_or_replaces_in_place() {
        assert_eq!(ids(&upsert(&cfg(vec![]), &ws("a", 0))), ["a"]);
        let c = cfg(vec![ws("a", 0), ws("b", 0)]);
        let renamed = with(ws("a", 0), "name", json!("Renamed"));
        let out = upsert(&c, &renamed);
        assert_eq!(ids(&out), ["a", "b"]);
        assert_eq!(find(&out, "a").unwrap()["name"], "Renamed");
    }

    /// 8. A full list takes no new one and loses none; what is on it can still change.
    #[test]
    fn a_full_list_takes_no_new_workspace_and_loses_none() {
        let full = cfg((0..MAX_WORKSPACES as u64).map(|n| ws(&format!("w{n}"), n)).collect());
        assert!(is_full(&full));
        assert_eq!(super::upsert(&full, &ws("new", 99)), Err(FULL));
        assert!(FULL.starts_with(&MAX_WORKSPACES.to_string()));
        let renamed = upsert(&full, &with(ws("w3", 3), "name", json!("Renamed")));
        assert_eq!(ids(&renamed), ids(&full));
        assert_eq!(find(&renamed, "w3").unwrap()["name"], "Renamed");
        let room = remove(&full, "w0");
        assert!(!is_full(&room));
        assert_eq!(ids(&upsert(&room, &ws("new", 99))).last(), Some(&"new"));
    }

    #[test]
    fn touch_and_remove() {
        let c = cfg(vec![ws("a", 10), ws("b", 30), ws("c", 20)]);
        let touched = touch(&c, "a", 999);
        assert_eq!(find(&touched, "a").unwrap()["lastOpenedAt"], 999);
        assert_eq!(find(&touched, "b").unwrap()["lastOpenedAt"], 30);
        assert_eq!(touch(&c, "zzz", 999), c);
        assert_eq!(ids(&remove(&c, "a")), ["b", "c"]);
        assert_eq!(ids(&c), ["a", "b", "c"]);
    }

    /// #1091: WHEN a saved workspace is deleted THEN its About goes.
    #[test]
    fn a_workspace_takes_its_about_along() {
        let c = cfg(vec![ws("a", 10), ws("b", 30)]);
        let who = workspace_about::Changed::default();
        let c = workspace_about::set(&c, "a", "A", &who);
        let c = workspace_about::set(&c, "b", "B", &who);
        let removed = remove(&c, "a");
        assert_eq!(workspace_about::text(&removed, "a"), None);
        assert_eq!(workspace_about::text(&removed, "b"), Some("B"));
        let replaced = upsert(&c, &ws("a", 60));
        assert_eq!(workspace_about::text(&replaced, "a"), Some("A"), "a replace keeps it");
    }

    #[test]
    fn sync_layout_sets_the_tree_without_session_ids() {
        let c = cfg(vec![ws("a", 1), ws("b", 1)]);
        let out = sync_layout(&c, "a", &tree_with_sessions());
        let a = find(&out, "a").unwrap();
        assert_eq!(a["name"], "a");
        let want = json!({"type": "split", "id": "s", "direction": "row", "sizes": [0.5, 0.5],
            "children": [{"type": "leaf", "id": "p1", "cwd": "C:\\x"},
                         {"type": "leaf", "id": "p2", "name": "Anna"}]});
        same(&a["tree"], &want);
        same(find(&out, "b").unwrap(), &ws("b", 1));
        assert_eq!(sync_layout(&c, "zzz", &json!({"type": "leaf", "id": "x"})), c);
    }

    /// #1224: a workspace's tree syncs, so a session id from this device never goes into it.
    #[test]
    fn upsert_stores_no_session_ids() {
        let added = upsert(&cfg(vec![]), &with(ws("a", 0), "tree", tree_with_sessions()));
        assert!(!text(&added["workspaces"]).contains(SID));
        let replaced = with(with(ws("a", 0), "name", json!("A2")), "tree", tree_with_sessions());
        let out = upsert(&cfg(vec![ws("a", 0)]), &replaced);
        assert!(!text(&out["workspaces"]).contains(SID));
        assert_eq!(find(&out, "a").unwrap()["name"], "A2");
        same(&list(&upsert(&cfg(vec![]), &ws("a", 0)))[0], &ws("a", 0));
    }

    /// The wizard's workspace, through the grid and the list, is this JSON, key for key.
    #[test]
    fn a_created_workspace_is_written_key_for_key() {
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
        let out = upsert(&cfg(vec![]), &w);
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
    fn edit_changes_command_and_shell_but_never_the_folder() {
        let tree = json!({"type": "leaf", "id": "p", "cwd": "C:\\code\\web\\src"});
        let w0 = with(with(ws("a", 5), "tree", tree.clone()), "startCommand", json!("npm run dev"));
        let c = cfg(vec![w0.clone()]);
        let out = edit(&c, "a", Some("  npm test "), Some("wsl"));
        let a = find(&out, "a").unwrap();
        assert_eq!(a["startCommand"], "npm test");
        assert_eq!((a["shell"].clone(), a["tree"].clone()), (json!("wsl"), tree));
        assert_eq!(a["rootCwd"], "C:\\x");
        let cleared = edit(&out, "a", Some("   "), None);
        let a = find(&cleared, "a").unwrap().as_object().unwrap();
        assert!(!a.contains_key("startCommand") && !a.contains_key("shell"));
        assert_eq!(edit(&c, "zzz", None, None), c);
        let plain = edit(&cfg(vec![ws("b", 1)]), "b", None, None);
        same(&list(&plain)[0], &ws("b", 1));
    }

    #[test]
    fn a_missing_entry_is_not_hidden() {
        let hidden = set_hidden(&cfg(vec![ws("a", 0)]), &["zzz".into()], true);
        assert_eq!(hidden, Err(Refused::Missing));
    }

    #[test]
    fn touch_sync_and_edit_keep_pin_and_hide() {
        for w in [pinned_ws("a", 1), hidden_ws("a", 1)] {
            let c = cfg(vec![w.clone()]);
            let key = if is_hidden(&w) { "hidden" } else { "pinned" };
            assert_eq!(find(&touch(&c, "a", 9), "a").unwrap()[key], true);
            let leaf = json!({"type": "leaf", "id": "p"});
            assert_eq!(find(&sync_layout(&c, "a", &leaf), "a").unwrap()[key], true);
            assert_eq!(find(&edit(&c, "a", Some(""), None), "a").unwrap()[key], true);
        }
    }

    #[test]
    fn hiding_spreads_drops_the_pin_and_showing_restores_the_entry() {
        let w0 = with(ws("a", 7), "futureField", json!({"x": 1}));
        let out = set_hidden(&cfg(vec![w0.clone(), ws("b", 0)]), &["a".into()], true).unwrap();
        same(&list(&out)[0], &with(w0.clone(), "hidden", json!(true)));
        let back = set_hidden(&out, &["a".into()], false).unwrap();
        assert_eq!(text(&list(&back)[0]), text(&w0));
        let plain_f = with(ws("a", 3), "f", json!(1));
        let pinned_f = cfg(vec![with(pinned_ws("a", 3), "f", json!(1))]);
        let hid = set_hidden(&pinned_f, &["a".into()], true).unwrap();
        same(&list(&hid)[0], &with(plain_f.clone(), "hidden", json!(true)));
        // Showing brings no pin back; hiding an entry with both flags repairs it.
        same(&list(&set_hidden(&hid, &["a".into()], false).unwrap())[0], &plain_f);
        let repaired = set_hidden(&cfg(vec![both_ws("a", 0)]), &["a".into()], true).unwrap();
        same(&list(&repaired)[0], &hidden_ws("a", 0));
        // Every entry of a project at once, one that went meanwhile passed over.
        let ids = ["a", "gone", "b"].map(str::to_owned);
        let both = set_hidden(&cfg(vec![ws("a", 0), pinned_ws("b", 0), ws("c", 0)]), &ids, true);
        let hidden: Vec<bool> = list(&both.unwrap()).iter().map(is_hidden).collect();
        assert_eq!(hidden, [true, true, false]);
        // No-ops byte for byte: hiding a hidden one, showing a listed (pinned) one.
        let h = cfg(vec![hidden_ws("a", 5), ws("b", 0)]);
        assert_eq!(
            text(&set_hidden(&h, &["a".into()], true).unwrap()["workspaces"]),
            text(&h["workspaces"])
        );
        let listed = cfg(vec![with(pinned_ws("a", 5), "f", json!(1))]);
        let shown = set_hidden(&listed, &["a".into()], false).unwrap();
        assert_eq!(text(&shown["workspaces"]), text(&listed["workspaces"]));
    }

    #[test]
    fn a_cleared_layout_leaves_the_entry_its_id_name_pin_and_unknown_fields() {
        let mut w = with(pinned_ws("a", 7), "futureField", json!({"x": 1}));
        w["grid"] = json!({"rows": 2, "cols": 2});
        let mut want = w.clone();
        want["grid"] = json!({"rows": 1, "cols": 1});
        w["startCommand"] = json!("claude");
        w["shell"] = json!("wsl");
        w["tree"] = json!({"type": "leaf", "id": "pane-1"});
        let out = clear_layout(&cfg(vec![w, ws("b", 0)]), "a");
        same(&list(&out)[0], &want);
        same(&list(&out)[1], &ws("b", 0));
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
    }

    /// What was removed comes back at its place, with its About, and what came meanwhile stays.
    #[test]
    fn a_removed_entry_comes_back_where_it_was() {
        let entry = |id: &str| json!({"id": id, "name": id, "rootCwd": "/w"});
        let four = ["a", "b", "c", "d"].map(entry);
        let config = json!({"workspaces": four});
        let config = workspace_about::set(
            config.as_object().unwrap(),
            "b",
            "Payments",
            &workspace_about::Changed::by_user(7),
        );
        let ids = ["b".to_owned(), "c".to_owned()];
        let taken = Taken::of(&config, &ids);
        let without = ids.iter().fold(config.clone(), |c, id| remove(&c, id));
        assert_eq!(taken.put_back(&without).unwrap(), config);

        let other = upsert(&without, &entry("new"));
        let ids =
            |c: &Config| list(c).iter().filter_map(id_of).map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(ids(&taken.put_back(&other).unwrap()), ["a", "b", "c", "d", "new"]);
        assert_eq!(taken.put_back(&config).unwrap(), config, "a sync was first");
        let many: Vec<_> = (0..MAX_WORKSPACES).map(|n| entry(&n.to_string())).collect();
        let full = json!({"workspaces": many});
        assert_eq!(taken.put_back(full.as_object().unwrap()), Err(FULL));
    }
}
