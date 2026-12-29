//! The session: `config.lastLayout`, the tabs a restart brings back. It belongs to this app alone
//! and never syncs.

use std::collections::HashMap;

use crate::js::js_truthy;
use crate::layout::{PaneId, pane_of, panes};
use crate::path_links::{effective_path, is_under, reroot_tree, ws_link_key};
use crate::projects::{Place, entry_server};
use crate::server_place::ServerPlace;
use crate::tree::{Node, all_leaf_ids, all_leaves, map_leaves, normalize_tree};
use crate::workspaces::{find, strip_agent_sessions};
use serde_json::{Map, Value, json};

type Config = Map<String, Value>;

/// One tab as the session records it.
#[derive(Clone, Debug)]
pub struct Tab {
    pub title: String,
    pub tree: Node,
    /// The workspace the tab shows.
    pub workspace_id: Option<String>,
    /// Where that workspace's panes were started on this device (#821): what a restore moves
    /// their folders from. Only recorded together with `workspace_id`.
    pub open_root: Option<String>,
    /// The project and the checkout it belongs to. `None`: it shows a workspace, whose project it
    /// is in, or it is in none.
    pub place: Option<Place>,
}

/// As the session records them.
impl PartialEq for Tab {
    fn eq(&self, other: &Tab) -> bool {
        let place = |t: &Tab| t.place.as_ref().map(Place::to_json);
        self.title == other.title
            && self.tree == other.tree
            && self.workspace_id == other.workspace_id
            && self.open_root == other.open_root
            && place(self) == place(other)
    }
}

/// `lastLayout` for `tabs` with `active` selected: `{tabs: [{title, tree, workspaceId?,
/// openRoot?, place?}], activeTab}`, the keys in this order.
pub fn snapshot(tabs: &[Tab], active: usize) -> Value {
    let tabs: Vec<Value> = tabs
        .iter()
        .map(|t| {
            let mut tab = Map::new();
            tab.insert("title".into(), t.title.clone().into());
            tab.insert("tree".into(), t.tree.clone());
            // `...(t.workspaceId ? {workspaceId, ...(t.openRoot ? {openRoot} : {})} : {})`
            if let Some(id) = t.workspace_id.as_deref().filter(|id| !id.is_empty()) {
                tab.insert("workspaceId".into(), id.into());
                if let Some(root) = t.open_root.as_deref().filter(|r| !r.is_empty()) {
                    tab.insert("openRoot".into(), root.into());
                }
            }
            if let Some(place) = &t.place {
                tab.insert("place".into(), place.to_json());
            }
            Value::Object(tab)
        })
        .collect();
    json!({"tabs": tabs, "activeTab": active})
}

/// Puts `snap` into the config as the session. Not one without a tab: with only Home up, the
/// saved session stays for Resume. `true` if the config changed, so the autosave writes only
/// then.
pub fn save(config: &mut Config, snap: Value) -> bool {
    let has_tabs = snap["tabs"].as_array().is_some_and(|t| !t.is_empty());
    if !has_tabs || config.get("lastLayout") == Some(&snap) {
        return false;
    }
    config.insert("lastLayout".into(), snap);
    true
}

/// What [`restore`] brings back: the tabs, and which one to select.
#[derive(Clone, Debug, PartialEq)]
pub struct Restored {
    pub tabs: Vec<Tab>,
    pub active: usize,
    /// The conversation each local pane's agent was in (#1224), by pane: what a resume would
    /// continue. The trees themselves carry none. A pane id the session names twice has none, so
    /// a conversation never lands on another pane than its own. Not checked here: the id's shape,
    /// and whether the agent still has it (`trunkr_pulse::agent_session`).
    pub sessions: HashMap<PaneId, Conversation>,
}

impl Restored {
    /// A tab that its agent took along into a worktree which is gone by now (`there`: a folder is on
    /// the disk) is back where it came from. Its shell would start in the home folder instead, where
    /// no agent finds the conversation again. Which worktree each of its panes was in: that one's
    /// name is still where Claude Code keeps the conversation.
    pub fn leave_gone(&mut self, there: impl Fn(&str) -> bool) -> HashMap<PaneId, String> {
        let mut left = HashMap::new();
        for tab in &mut self.tabs {
            let Some(Place { project, folder, from: Some(from) }) = &tab.place else { continue };
            if !there(folder) && there(from) {
                tab.tree = map_leaves(&tab.tree, &|leaf| {
                    let cwd = leaf.get("cwd").and_then(Value::as_str);
                    if cwd.is_some_and(|cwd| is_under(cwd, folder)) {
                        leaf.insert("cwd".into(), from.as_str().into());
                    }
                });
                left.extend(panes(&tab.tree).into_iter().map(|pane| (pane, folder.clone())));
                tab.place = Some(Place::here(project, from));
            }
        }
        left
    }
}

/// A conversation as a leaf records it: its agent's id in the catalog and its own.
pub type Conversation = (String, String);

/// The conversations the local leaves of `tree` remember, by pane: Claude Code's in `agentSession`,
/// another agent's in `agentThread`. A leaf with both was last written by an older version, which
/// knows only the first.
fn leaf_sessions(tree: &Node) -> impl Iterator<Item = (PaneId, Conversation)> + '_ {
    all_leaves(tree).into_iter().filter_map(|leaf| {
        let claude = text(leaf, "agentSession").map(|sid| ("claude", sid));
        let other = || {
            let thread = leaf.get("agentThread")?;
            Some((text(thread, "agent")?, text(thread, "id")?))
        };
        let (agent, id) = claude.or_else(other)?;
        let local = !leaf.get("ssh").is_some_and(js_truthy);
        let pane = pane_of(leaf.get("id").and_then(Value::as_str)?)?;
        local.then(|| (pane, (agent.to_owned(), id.to_owned())))
    })
}

/// The saved session as it opens on this device now. A workspace tab's panes move from the folder
/// they ran in onto where the workspace is now (`open_root` becomes that; none for a workspace that
/// is gone). Those on a server stay where they run, and `open_root` with them. No tree keeps the
/// conversations: they come apart, in [`Restored::sessions`]. A tab whose tree cannot be loaded is
/// left out. `None` without a tab.
pub fn restore(config: &Config) -> Option<Restored> {
    let layout = config.get("lastLayout")?;
    let at = layout.get("activeTab").and_then(Value::as_u64).unwrap_or(0);
    let mut tabs = Vec::new();
    let mut active = 0;
    let mut sessions: HashMap<PaneId, Conversation> = HashMap::new();
    let mut seen: HashMap<PaneId, usize> = HashMap::new();
    for (i, saved) in layout.get("tabs")?.as_array()?.iter().enumerate() {
        let workspace_id = text(saved, "workspaceId");
        let ran_in = text(saved, "openRoot");
        let there = workspace_id.and_then(|id| entry_server(find(config, id)?));
        let (open_root, moved) = match there {
            Some(there) => {
                let ran_in = ran_in.filter(|root| ServerPlace::of_text(root).is_some());
                (Some(ran_in.map_or_else(|| there.text(), Into::into)), saved["tree"].clone())
            }
            None => {
                let root = workspace_id.and_then(|id| root_of(config, id));
                (root.map(Into::into), reroot_tree(&saved["tree"], ran_in, root))
            }
        };
        let Some(tree) = normalize_tree(&strip_agent_sessions(&moved)) else { continue };
        if all_leaf_ids(&tree).is_empty() {
            continue;
        }
        for pane in all_leaf_ids(&tree).into_iter().filter_map(pane_of) {
            *seen.entry(pane).or_default() += 1;
        }
        sessions.extend(leaf_sessions(&moved));
        // The saved selection. When that one was left out, the nearest tab before it, else the
        // first one.
        if i as u64 <= at {
            active = tabs.len();
        }
        tabs.push(Tab {
            title: saved.get("title").and_then(Value::as_str).unwrap_or_default().into(),
            tree,
            workspace_id: workspace_id.map(Into::into),
            open_root,
            place: saved.get("place").and_then(Place::from_json),
        });
    }
    sessions.retain(|pane, _| seen.get(pane) == Some(&1));
    (!tabs.is_empty()).then_some(Restored { tabs, active, sessions })
}

/// Where workspace `id` is on this device.
fn root_of<'a>(config: &'a Config, id: &str) -> Option<&'a str> {
    let canonical = text(find(config, id)?, "rootCwd").unwrap_or_default();
    Some(effective_path(config, canonical, &ws_link_key(id))).filter(|r| !r.is_empty())
}

/// A non-empty string field: JavaScript's truthy string.
fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(v: Value) -> Config {
        v.as_object().unwrap().clone()
    }

    fn leaf(id: &str, cwd: &str) -> Value {
        json!({"type": "leaf", "id": id, "cwd": cwd})
    }

    fn claude(sid: &str) -> Conversation {
        ("claude".to_owned(), sid.to_owned())
    }

    fn tab(title: &str, tree: Value, ws: Option<&str>, root: Option<&str>) -> Tab {
        Tab {
            title: title.into(),
            tree,
            workspace_id: ws.map(Into::into),
            open_root: root.map(Into::into),
            place: None,
        }
    }

    #[test]
    fn a_snapshot_has_its_keys_in_order() {
        let tabs = [
            tab("Tab 1", leaf("pane-1", "/a"), None, None),
            tab("ws", leaf("pane-2", "/w"), Some("w1"), Some("/w")),
            tab("no root", leaf("pane-3", "/x"), Some("w2"), None),
            tab("root alone", leaf("pane-4", "/y"), None, Some("/y")),
            tab("empty id", leaf("pane-5", "/z"), Some(""), Some("/z")),
            tab("empty root", leaf("pane-6", "/v"), Some("w3"), Some("")),
        ];
        // `json!` keeps the keys in the order written here, and the text compares that order.
        let want = json!({"tabs": [
            {"title": "Tab 1", "tree": leaf("pane-1", "/a")},
            {"title": "ws", "tree": leaf("pane-2", "/w"), "workspaceId": "w1", "openRoot": "/w"},
            {"title": "no root", "tree": leaf("pane-3", "/x"), "workspaceId": "w2"},
            {"title": "root alone", "tree": leaf("pane-4", "/y")},
            {"title": "empty id", "tree": leaf("pane-5", "/z")},
            {"title": "empty root", "tree": leaf("pane-6", "/v"), "workspaceId": "w3"}
        ], "activeTab": 1});
        assert_eq!(snapshot(&tabs, 1).to_string(), want.to_string());
    }

    #[test]
    fn a_tab_whose_worktree_went_meanwhile_is_back_where_it_came_from() {
        let (shop, fix) = ("/code/shop", "/code/shop/.claude/worktrees/fix");
        let taken = Place { from: Some(shop.into()), ..Place::here(shop, fix) };
        let mut placed = tab("fix", leaf("pane-1", fix), None, None);
        placed.place = Some(taken);
        // One the user opened there has no other place.
        let mut own = tab("own", leaf("pane-2", fix), None, None);
        own.place = Some(Place::here(shop, fix));
        let config = config(json!({"lastLayout": snapshot(&[placed, own], 0)}));
        let mut restored = restore(&config).unwrap();
        let as_saved = restored.clone();
        assert!(restored.leave_gone(|_| true).is_empty());
        assert_eq!(restored, as_saved);
        let left = restored.leave_gone(|folder| folder == shop);
        assert_eq!(left, HashMap::from([(1, fix.to_owned())]));
        assert_eq!(restored.tabs[0].tree["cwd"], shop);
        let place = restored.tabs[0].place.as_ref().map(Place::to_json);
        assert_eq!(place, Some(Place::here(shop, shop).to_json()));
        assert_eq!(restored.tabs[1], as_saved.tabs[1]);
    }

    /// A session from before places has none, and is written as it was.
    #[test]
    fn a_place_goes_through_the_session_and_an_old_one_loads_without() {
        let place = Place::here("C:\\code\\shop", "C:\\code\\shop.worktrees\\fix");
        let mut placed = tab("fix", leaf("pane-1", "/w"), None, None);
        placed.place = Some(place);
        let snap = snapshot(&[placed.clone(), tab("old", leaf("pane-2", "/a"), None, None)], 0);
        assert_eq!(
            snap["tabs"][0]["place"].to_string(),
            r#"{"project":"C:\\code\\shop","folder":"C:\\code\\shop.worktrees\\fix"}"#
        );
        assert!(snap["tabs"][1].get("place").is_none());
        let back = restore(&config(json!({"lastLayout": snap.clone()}))).unwrap();
        assert_eq!(back.tabs[0], placed);
        assert_eq!(snapshot(&back.tabs, back.active).to_string(), snap.to_string());
        // A damaged one is none.
        let mut odd = snap;
        odd["tabs"][0]["place"] = json!({"project": "", "folder": 3});
        let back = restore(&config(json!({"lastLayout": odd}))).unwrap();
        assert!(back.tabs[0].place.is_none());
    }

    #[test]
    fn save_keeps_the_session_while_no_tab_is_open_and_skips_what_is_saved_already() {
        let saved = snapshot(&[tab("A", leaf("pane-1", "/a"), None, None)], 0);
        let mut c = config(json!({"version": 1, "lastLayout": saved.clone(), "ui": {}}));

        assert!(!save(&mut c, snapshot(&[], 0)));
        assert_eq!(c["lastLayout"], saved);
        assert!(!save(&mut c, saved.clone()));

        let next = snapshot(&[tab("B", leaf("pane-2", "/b"), None, None)], 0);
        assert!(save(&mut c, next.clone()));
        assert_eq!(c["lastLayout"], next);
        // The key keeps its place in the file.
        assert_eq!(c.keys().collect::<Vec<_>>(), ["version", "lastLayout", "ui"]);
    }

    #[test]
    fn nothing_to_restore_without_a_tab() {
        assert_eq!(restore(&config(json!({}))), None);
        assert_eq!(restore(&config(json!({"lastLayout": null}))), None);
        assert_eq!(restore(&config(json!({"lastLayout": {"tabs": [], "activeTab": 0}}))), None);
        let broken = json!({"lastLayout": {"tabs": [{"title": "T", "tree": {}}], "activeTab": 0}});
        assert_eq!(restore(&config(broken)), None);
    }

    #[test]
    fn a_workspace_tab_moves_onto_where_the_workspace_is_now() {
        // The panes ran under /Users/l/proj; since then the synced root was edited to
        // /Users/l/new, and on this device it is re-linked to C:\dev\proj.
        let c = config(json!({
            "workspaces": [{"id": "w1", "name": "W", "rootCwd": "/Users/l/new"}],
            "pathLinks": {"links": {"workspace:w1": "C:\\dev\\proj"}},
            "lastLayout": {"tabs": [{
                "title": "W",
                "tree": {"type": "split", "id": "split-1", "direction": "row", "children": [
                    {"type": "leaf", "id": "pane-1", "cwd": "/Users/l/proj/src",
                        "agentSession": "s-1"},
                    {"type": "leaf", "id": "pane-2", "cwd": "/tmp"}
                ], "sizes": [0.5, 0.5]},
                "workspaceId": "w1",
                "openRoot": "/Users/l/proj"
            }, {
                "title": "old",
                "tree": {"type": "leaf", "id": "pane-3", "cwd": "/Users/l/new/x"},
                "workspaceId": "w1"
            }], "activeTab": 0}
        }));
        let r = restore(&c).unwrap();
        assert_eq!(r.active, 0);
        assert_eq!(r.tabs[0].workspace_id.as_deref(), Some("w1"));
        assert_eq!(r.tabs[0].open_root.as_deref(), Some("C:\\dev\\proj"));
        assert_eq!(
            r.tabs[0].tree,
            json!({"type": "split", "id": "split-1", "direction": "row", "children": [
                {"type": "leaf", "id": "pane-1", "cwd": "C:\\dev\\proj\\src"},
                {"type": "leaf", "id": "pane-2", "cwd": "/tmp"}
            ], "sizes": [0.5, 0.5]})
        );
        // Without a saved `openRoot` there is nothing to move from: the tree stays as it is.
        let old = tab("old", leaf("pane-3", "/Users/l/new/x"), Some("w1"), Some("C:\\dev\\proj"));
        assert_eq!(r.tabs[1], old);
        // The session pane-1 ran comes apart from its tree.
        assert_eq!(r.sessions, HashMap::from([(1, claude("s-1"))]));
    }

    #[test]
    fn the_sessions_come_apart_by_pane_local_ones_only_and_never_for_a_pane_named_twice() {
        let with = |id: &str, sid: &str| json!({"type": "leaf", "id": id, "cwd": "/w", "agentSession": sid});
        let thread =
            |id: &str, of: Value| json!({"type": "leaf", "id": id, "cwd": "/w", "agentThread": of});
        // An older version ran Claude in a pane that had been Codex's, and left what it did not know.
        let mut older = thread("pane-9", json!({"agent": "codex", "id": "t-9"}));
        older["agentSession"] = "s-9".into();
        let c = config(json!({"lastLayout": {"tabs": [
            {"title": "A", "tree": {"type": "split", "id": "split-1", "direction": "row", "children": [
                with("pane-1", "s-1"),
                {"type": "leaf", "id": "pane-2", "cwd": "/w", "agentSession": "s-2",
                    "ssh": {"kind": "profile", "id": "p"}},
                with("pane-3", ""),
                with("pane-4", "s-4"),
                with("pane-07", "s-7a"),
                thread("pane-8", json!({"agent": "codex", "id": "t-1"})),
                older,
                thread("pane-10", json!({"agent": "codex"})),
                thread("pane-11", json!("t-2"))
            ]}},
            // The same pane again in another tab, and pane 7 under another spelling: neither
            // tells which session is whose, so neither resumes.
            {"title": "B", "tree": {"type": "split", "id": "split-2", "direction": "row", "children": [
                with("pane-4", "s-4b"),
                with("pane-7", "s-7b")
            ], "sizes": [0.5, 0.5]}}
        ], "activeTab": 0}}));
        let r = restore(&c).unwrap();
        let codex = ("codex".to_owned(), "t-1".to_owned());
        assert_eq!(r.sessions, HashMap::from([(1, claude("s-1")), (8, codex), (9, claude("s-9"))]));
        let text =
            serde_json::to_string(&r.tabs.iter().map(|t| &t.tree).collect::<Vec<_>>()).unwrap();
        assert!(!text.contains("agentSession") && !text.contains("agentThread"), "{text}");
    }

    #[test]
    fn a_tab_of_a_workspace_that_is_gone_keeps_its_folders_and_its_id() {
        let c = config(json!({"workspaces": [], "lastLayout": {"tabs": [
            {"title": "W", "tree": leaf("pane-1", "/old/src"), "workspaceId": "w1",
                "openRoot": "/old"}
        ], "activeTab": 0}}));
        let r = restore(&c).unwrap();
        assert_eq!(r.tabs, [tab("W", leaf("pane-1", "/old/src"), Some("w1"), None)]);
    }

    #[test]
    fn a_tree_comes_back_normalized_and_a_broken_tab_is_left_out() {
        let c = config(json!({"lastLayout": {"tabs": [
            {"title": "A", "tree": leaf("pane-1", "/a")},
            {"title": "broken", "tree": {"type": "split", "children": "no"}},
            {"title": "legacy", "tree": {"type": "split", "id": "split-9", "direction": "column",
                "ratio": 0.25, "children": [leaf("pane-2", "/b"), leaf("pane-3", "/c")]}},
            {"title": "no tree"},
            {"title": "empty", "tree": {"type": "split", "children": []}}
        ], "activeTab": 2}}));
        let r = restore(&c).unwrap();
        assert_eq!(r.tabs.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["A", "legacy"]);
        assert_eq!(r.active, 1);
        assert_eq!(r.tabs[1].tree["sizes"], json!([0.25, 0.75]));
    }

    /// A session with a pane of a kind that is gone opens: the pane goes, its tab stays, with one
    /// plain pane where it held nothing else.
    #[test]
    fn a_session_with_an_agent_pane_without_a_terminal_opens() {
        let acp = |id: &str| json!({"type": "leaf", "id": id, "cwd": "/w", "acp": {"agent": "x"}});
        let split = json!({"type": "split", "id": "split-1", "direction": "row",
            "sizes": [0.3, 0.7], "children": [leaf("pane-1", "/a"), acp("pane-2")]});
        let c = config(json!({"lastLayout": {"tabs": [
            {"title": "A", "tree": split}, {"title": "B", "tree": acp("pane-3")}
        ], "activeTab": 1}}));
        let r = restore(&c).unwrap();
        let want = [
            tab("A", leaf("pane-1", "/a"), None, None),
            tab("B", leaf("pane-3", "/w"), None, None),
        ];
        assert_eq!((r.tabs.as_slice(), r.active), (want.as_slice(), 1));
    }

    #[test]
    fn the_selection_falls_back_to_the_tab_before_a_left_out_one() {
        let active = |at: u64| {
            let c = config(json!({"lastLayout": {"tabs": [
                {"title": "A", "tree": leaf("pane-1", "/a")},
                {"title": "B", "tree": leaf("pane-2", "/b")},
                {"title": "broken", "tree": 7},
                {"title": "D", "tree": leaf("pane-4", "/d")}
            ], "activeTab": at}}));
            restore(&c).unwrap().active
        };
        assert_eq!([active(0), active(1), active(2), active(3), active(9)], [0, 1, 1, 2, 2]);
    }

    /// The panes of a tab on a server run on where they were opened, also once its project moved to
    /// another place: the tab keeps that place as its root, and has the project's where none was kept.
    #[test]
    fn a_tab_on_a_server_keeps_the_place_its_panes_run_in() {
        let place = |profile: &str| json!({"profile": profile, "folder": "/srv/api"});
        let on = json!({"type": "leaf", "id": "pane-1", "ssh": {"kind": "profile", "id": "p1"},
            "sshFolder": "/srv/api"});
        let here = leaf("pane-2", r"C:\code\shop");
        let tabs = json!([
            {"title": "1", "tree": on, "workspaceId": "api", "openRoot": "ssh:p1:/srv/api"},
            {"title": "2", "tree": here, "workspaceId": "api"},
        ]);
        let c = config(json!({
            "workspaces": [{"id": "api", "rootCwd": "", "server": place("p2")}],
            "lastLayout": {"tabs": tabs, "activeTab": 0},
        }));
        let tabs = restore(&c).unwrap().tabs;
        let roots: Vec<Option<&str>> = tabs.iter().map(|tab| tab.open_root.as_deref()).collect();
        assert_eq!(roots, [Some("ssh:p1:/srv/api"), Some("ssh:p2:/srv/api")]);
        assert_eq!((&tabs[0].tree, &tabs[1].tree), (&on, &here));
    }
}
