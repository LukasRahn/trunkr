//! What a project on a server has and one of this device does not: the worktrees git listed for it
//! last, shown until its server is asked again, and the way onto another server.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::{Checkout, Config, GitState, Listing, Project, entry_server, listing_key, text};
use crate::home::inside;
use crate::server_place::{ServerPlace, is_there};
use crate::shell::PaneLaunch;
use crate::tree::{Node, map_leaves};

/// Where the config of this device keeps them, under `ui`.
pub const KEPT: &str = "serverWorktrees";

/// Why a listing of the last run still has to be read again ([`Listing::error`]).
const NOT_READ: &str = "Not read again yet";

/// The worktrees of the projects on servers as git listed them last (`ui.serverWorktrees`, never
/// synced), by [`listing_key`] of the project's folder. Each counts as one that git has not
/// answered for since.
pub fn last_listings(config: &Config) -> HashMap<String, Listing> {
    let kept = config.get("ui").and_then(|ui| ui.get(KEPT)?.as_object());
    let listing = |(project, rows): (&String, &Value)| {
        let there = ServerPlace::of_text(project)?;
        let row = |row: &Value| {
            Some(Checkout {
                folder: there.at(text(row, "folder")?)?.text(),
                branch: text(row, "branch").map(str::to_owned),
                head: text(row, "head").map(str::to_owned),
                main: row["main"] == true,
                ..Checkout::default()
            })
        };
        let rows: Vec<Checkout> = rows.as_array()?.iter().filter_map(row).collect();
        let error = Some(NOT_READ.to_owned());
        // The system does not matter for a server's folder.
        Some((listing_key(project, false), Listing { state: GitState::Repo, rows, error }))
    };
    kept.into_iter().flatten().filter_map(listing).collect()
}

/// `ui.serverWorktrees` for `projects`: what `listing` knows of each one on a server. `None`: there
/// is nothing to keep.
pub fn to_keep<'a>(
    projects: &[Project],
    listing: impl Fn(&str) -> Option<&'a Listing>,
) -> Option<(&'static str, Value)> {
    let row = |row: &Checkout| {
        let folder = ServerPlace::of_text(&row.folder)?.folder;
        let mut json = json!({"folder": folder, "main": row.main});
        for (key, value) in [("branch", &row.branch), ("head", &row.head)] {
            if let Some(value) = value {
                json[key] = value.as_str().into();
            }
        }
        Some(json)
    };
    let kept = projects.iter().filter(|project| project.server().is_some()).filter_map(|project| {
        let known = listing(&project.folder).filter(|known| known.state == GitState::Repo)?;
        let rows: Vec<Value> = known.rows.iter().filter_map(row).collect();
        Some((project.folder.clone(), Value::from(rows)))
    });
    let kept: Map<String, Value> = kept.collect();
    (!kept.is_empty()).then(|| (KEPT, kept.into()))
}

/// `project`, which is on a server, in the folder `to` instead: every one of its entries, and the
/// panes in their layouts that are on the old server ([`ServerPlace::moved`]).
pub fn move_to_server(config: &Config, project: &Project, to: &ServerPlace) -> Config {
    let Some(from) = project.server() else { return config.clone() };
    let moved = |at: &ServerPlace| {
        Some(at).filter(|at| at.profile == from.profile).and_then(|at| at.moved(&from, to))
    };
    let leaf = |leaf: &mut Map<String, Value>| {
        if let Some(at) = place_of_leaf(leaf).as_ref().and_then(moved) {
            put_leaf(leaf, at);
        }
    };
    let mut next = config.clone();
    let list = next.get_mut("workspaces").and_then(Value::as_array_mut);
    for w in list.into_iter().flatten() {
        if !text(w, "id").is_some_and(|id| project.entries.iter().any(|entry| entry == id)) {
            continue;
        }
        let Some(at) = entry_server(w).as_ref().and_then(moved) else { continue };
        w["server"] = at.to_json();
        let tree: Option<Node> = w.get("tree").map(|tree| map_leaves(tree, &leaf));
        if let Some(tree) = tree {
            w["tree"] = tree;
        }
    }
    next
}

/// The layout of an open tab as its saved entry, which is on the server folder `to`, keeps it. Its
/// panes run where they were opened, below `open_root`: those the project left there as it moved
/// open in its new folder the next time. A pane of this device keeps its own folder, as nothing of a
/// server stands for it.
pub fn commit_there(tree: &Node, open_root: Option<&str>, to: &ServerPlace) -> Node {
    let from = open_root.and_then(ServerPlace::of_text).filter(|from| from != to);
    map_leaves(tree, &|leaf| {
        if leaf.get("cwd").and_then(Value::as_str).is_some_and(is_there) {
            leaf.shift_remove("cwd");
        }
        let left = place_of_leaf(leaf).zip(from.as_ref()).filter(|(at, from)| {
            at.profile == from.profile && !inside(&at.text(), &to.text(), false)
        });
        if let Some(at) = left.and_then(|(at, from)| at.moved(from, to)) {
            put_leaf(leaf, at);
        }
    })
}

/// The folder on a server that the pane of `leaf` is in.
fn place_of_leaf(leaf: &Map<String, Value>) -> Option<ServerPlace> {
    PaneLaunch::of_leaf(&Value::Object(leaf.clone())).server_place()
}

fn put_leaf(leaf: &mut Map<String, Value>, at: ServerPlace) {
    leaf["ssh"]["id"] = at.profile.into();
    leaf["sshFolder"] = at.folder.into();
}

#[cfg(test)]
mod tests {
    use super::super::tests::{HOME, config};
    use super::super::*;
    use super::*;

    const API: &str = "/home/me/work/api";

    fn there(folder: &str) -> String {
        ServerPlace::new("p1", folder).unwrap().text()
    }

    fn entry(id: &str, folder: &str) -> Value {
        json!({"id": id, "name": id, "rootCwd": "", "grid": {"rows": 1, "cols": 1},
            "server": {"profile": "p1", "folder": folder}})
    }

    fn row(folder: &str, branch: &str, main: bool) -> Checkout {
        let branch = Some(branch.to_owned());
        Checkout { folder: there(folder), branch, main, ..Checkout::default() }
    }

    fn built(config: &Config, listings: &HashMap<String, Listing>) -> Vec<Project> {
        let kept = Kept::default();
        build(&Look { config, listings, used: &[], kept: &kept, home: HOME, windows: true })
    }

    /// A project on a server is one of its own, though this device has a folder of that path, and its
    /// tabs are found by the server and the folder there.
    #[test]
    fn a_project_on_a_server_is_told_from_a_folder_of_this_device() {
        let fix = "/home/me/work/api.worktrees/fix";
        let here = json!({"id": "here", "name": "here", "rootCwd": API});
        let mut other = entry("other", API);
        other["server"]["profile"] = "p2".into();
        let mut odd = entry("odd", API);
        odd["server"]["folder"] = "/home/me/../x".into();
        let list =
            json!([entry("api", API), here, other, entry("api2", API), odd, entry("fix", fix)]);
        let config = config(json!({"workspaces": list}));
        let rows = vec![row(API, "main", true), row(fix, "fix", false)];
        let listing = Listing { state: GitState::Repo, rows, error: None };
        let listings = HashMap::from([(listing_key(&there(API), true), listing)]);
        let all = built(&config, &listings);
        let entries: Vec<Vec<&str>> =
            all.iter().map(|p| p.entries.iter().map(String::as_str).collect()).collect();
        assert_eq!(entries, [vec!["api", "api2", "fix"], vec!["here"], vec!["other"], vec!["odd"]]);
        assert_eq!(all[0].server(), ServerPlace::new("p1", API));
        assert_eq!(all[0].checkouts[1].branch.as_deref(), Some("fix"));
        assert_eq!((all[1].server(), all[3].folder.as_str()), (None, ""));

        let at = |leaf: Value| {
            let folder = folder_of(&leaf);
            let tab = TabFacts { entry: None, place: None, folder: folder.as_deref() };
            place_of(&tab, &all, HOME, true)
        };
        let leaf = |profile: &str, folder: &str| {
            json!({"type": "leaf", "id": "pane-1", "cwd": "/",
                "ssh": {"kind": "profile", "id": profile}, "sshFolder": folder})
        };
        assert_eq!(at(leaf("p1", API)), Some((0, 0)));
        assert_eq!(at(leaf("p1", &format!("{fix}/src"))), Some((0, 1)));
        assert_eq!(at(leaf("p2", API)), Some((2, 0)));
        assert_eq!(at(leaf("p3", API)), None);
        assert_eq!(at(json!({"type": "leaf", "id": "pane-1", "cwd": API})), Some((1, 0)));
        // A place goes through the session as any other does.
        let place = place_at(&all, (0, 1), true).unwrap();
        assert!(place.same(&Place::on("p1", API, fix).unwrap(), true));
        let back = Place::from_json(&place.to_json()).unwrap();
        assert_eq!((back.server(), back.same(&place, true)), (ServerPlace::new("p1", fix), true));
        assert!(Place::on("p1", API, "fix").is_none());
    }

    #[test]
    fn what_is_up_with_a_project_on_a_server() {
        let config = config(json!({"workspaces": [entry("api", API)]}));
        let gone = Checkout { gone: true, ..row(API, "main", true) };
        let said = |state, rows| {
            let listing = Listing { state, rows, error: None };
            let listings = HashMap::from([(listing_key(&there(API), true), listing)]);
            built(&config, &listings).remove(0)
        };
        let of = |project: &Project, missing| Trouble::of(project, 0, missing);
        let fine = said(GitState::Repo, vec![row(API, "main", true)]);
        assert_eq!((of(&fine, false), of(&fine, true)), (None, Some(Trouble::NoServer)));
        let away = said(GitState::Unknown, vec![gone]);
        assert_eq!(of(&away, false), Some(Trouble::NotThere));
        assert_eq!(of(&said(GitState::Untrusted, Vec::new()), false), Some(Trouble::Untrusted));
    }

    /// The layout of a plain terminal there is none, as that of one here; the entry keeps the server
    /// apart from what older readers take for a folder of this device.
    #[test]
    fn an_entry_on_a_server_is_saved_with_its_server() {
        let none = Config::new();
        let w = workspaces::new_workspace("a", "Api", &there(API), (1, 1), 1, None, None, None);
        let saved = save_entry(&none, &w, true).unwrap();
        let w = &saved["workspaces"][0];
        assert_eq!((&w["rootCwd"], &w["server"]), (&json!(""), &entry("a", API)["server"]));
        let leaf = json!({"type": "leaf", "id": "pane-1", "cwd": "/",
            "ssh": {"kind": "profile", "id": "p1"}, "sshFolder": API, "sshSession": "abcd1234"});
        for (command, bare) in [(None, true), (Some("claude"), false)] {
            let mut leaf = leaf.clone();
            leaf["startCommand"] = command.into();
            let config = workspaces::sync_layout(&saved, "a", &leaf);
            let project = built(&config, &HashMap::new()).remove(0);
            assert_eq!(project.checkouts[0].saved[0].bare, bare, "{command:?}");
        }
    }

    #[test]
    fn the_last_worktrees_are_kept_and_count_as_not_read() {
        let config = config(json!({"workspaces": [
            entry("api", API), {"id": "here", "name": "here", "rootCwd": "/code/shop"}]}));
        let rows = vec![row(API, "main", true), row("/srv/fix", "fix", false)];
        let listing = |rows| Listing { state: GitState::Repo, rows, error: None };
        let shop = Checkout { folder: "/code/shop".into(), main: true, ..Checkout::default() };
        let listings = HashMap::from([
            (listing_key(&there(API), true), listing(rows.clone())),
            (listing_key("/code/shop", true), listing(vec![shop])),
        ]);
        let all = built(&config, &listings);
        let known = |folder: &str| listings.get(&listing_key(folder, true));
        let (key, kept) = to_keep(&all, known).unwrap();
        assert_eq!(kept.as_object().unwrap().len(), 1, "{kept}");
        let ui = json!({"ui": {key: kept}}).as_object().unwrap().clone();
        let back = last_listings(&ui);
        let back = &back[&listing_key(&there(API), true)];
        assert_eq!((&back.rows, back.error.is_some()), (&rows, true));
        assert!(to_keep(&all[1..], known).is_none());
        // Nothing in the file is taken for a folder that is none there.
        let odd = json!({"ui": {KEPT: {"/code/shop": [{"folder": "/x"}],
            there(API): [{"folder": "../x"}, {"folder": 3}, {"folder": "/ok"}]}}});
        let odd = last_listings(odd.as_object().unwrap());
        assert_eq!(odd.len(), 1);
        assert_eq!(odd[&there(API)].rows.len(), 1);
    }

    #[test]
    fn a_project_moves_to_another_server_with_its_panes() {
        let leaf = |profile: &str, folder: &str| {
            json!({"type": "leaf", "id": "pane-1", "cwd": "/",
                "ssh": {"kind": "profile", "id": profile}, "sshFolder": folder})
        };
        let mut api = entry("api", API);
        api["tree"] = json!({"type": "split", "id": "split-1", "direction": "row",
            "children": [leaf("p1", &format!("{API}/src")), leaf("p3", API)], "sizes": [0.5, 0.5]});
        let fix = "/home/me/work/api.worktrees/fix";
        let config =
            config(json!({"workspaces": [api, entry("fix", fix), entry("web", "/srv/web")]}));
        let listing = Listing {
            state: GitState::Repo,
            rows: vec![row(API, "main", true), row(fix, "fix", false)],
            error: None,
        };
        let listings = HashMap::from([(listing_key(&there(API), true), listing)]);
        let project = built(&config, &listings).remove(0);
        let to = ServerPlace::new("p2", "/srv/api").unwrap();
        let next = move_to_server(&config, &project, &to);
        let list = &next["workspaces"];
        assert_eq!(entry_server(&list[0]), Some(to.clone()));
        assert_eq!(entry_server(&list[1]), ServerPlace::new("p2", "/srv/api.worktrees/fix"));
        assert_eq!(list[2], config["workspaces"][2], "another project");
        let leaves = &list[0]["tree"]["children"];
        assert_eq!(leaves[0], leaf("p2", "/srv/api/src"));
        assert_eq!(leaves[1], leaf("p3", API), "a pane of another server");
    }

    /// A project on a server's root folder is found by the key its folder has everywhere, which has
    /// lost the last `/`.
    #[test]
    fn the_worktrees_of_a_servers_root_folder_are_found_again() {
        let ui = json!({"ui": {KEPT: {there("/"): [{"folder": "/", "main": true}]}}});
        let back = last_listings(ui.as_object().unwrap());
        assert_eq!(back[&listing_key(&there("/"), true)].rows.len(), 1);
    }

    /// The saved tab of a server's project holds what runs on it. What was opened before the project
    /// moved is kept as it opens in the new place; what runs elsewhere stays there, a pane of this
    /// device with its own folder too, for which no folder of a server stands.
    #[test]
    fn a_saved_tab_is_kept_where_its_project_is() {
        let on = |profile: &str, folder: &str| {
            json!({"type": "leaf", "id": "pane-1", "ssh": {"kind": "profile", "id": profile},
                "sshFolder": folder})
        };
        let here = |cwd: &str| json!({"type": "leaf", "id": "pane-2", "cwd": cwd});
        let split = |children: Value| {
            json!({"type": "split", "id": "split-1", "direction": "row", "children": children,
                "sizes": [0.25, 0.25, 0.25, 0.25]})
        };
        let to = ServerPlace::new("p2", "/srv/api").unwrap();
        let own = here(r"C:\code\shop");
        let tree =
            split(json!([on("p1", API), on("p1", &format!("{API}/src")), on("p3", API), own]));
        let kept = commit_there(&tree, Some(&there(API)), &to);
        let want = [on("p2", "/srv/api"), on("p2", "/srv/api/src"), on("p3", API), own.clone()];
        assert_eq!(kept["children"], json!(want));
        // Nothing moved, or nobody knows from where.
        for root in [Some(to.text()), None] {
            assert_eq!(commit_there(&kept, root.as_deref(), &to), kept);
            assert_eq!(commit_there(&own, root.as_deref(), &to), own);
        }
        let odd = commit_there(&here(&to.text()), None, &to);
        assert_eq!(odd.get("cwd"), None, "a server's place is no folder here");
    }
}
