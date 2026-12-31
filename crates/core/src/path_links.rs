//! Folders per device. A workspace's `rootCwd` and its tree's cwds sync to every device; where the
//! folder really is on this one is a re-link override in `config.pathLinks.links`, keyed
//! `workspace:<id>` or `favorite:<path>`. Paths are compared without regard to the separator, and
//! without regard to case where either side is a Windows path.

use crate::tree::{Node, children, is_leaf};
use serde_json::{Map, Value};

/// The override key of a workspace.
pub fn ws_link_key(id: &str) -> String {
    format!("workspace:{id}")
}

/// The override key of a favorite.
pub fn fav_link_key(path: &str) -> String {
    format!("favorite:{path}")
}

/// The path to use on this device: the override, else the synced `canonical`.
pub fn effective_path<'a>(
    config: &'a Map<String, Value>,
    canonical: &'a str,
    key: &str,
) -> &'a str {
    let links = config.get("pathLinks").and_then(|p| p.get("links"));
    links.and_then(|l| l.get(key)).and_then(Value::as_str).unwrap_or(canonical)
}

/// `config` with the override for `key` set, or cleared for `None`. A re-link also drops any
/// earlier "path is fine" for the entry (`acks`, bound `<key>|<path>` or a bare legacy key): it
/// would keep the entry quiet if the new path went missing later.
pub fn set_path_link(
    config: &Map<String, Value>,
    key: &str,
    path: Option<&str>,
) -> Map<String, Value> {
    let object = |v: Option<&Value>| v.and_then(Value::as_object).cloned().unwrap_or_default();
    let mut links = object(config.get("pathLinks"));
    let mut map = object(links.get("links"));
    match path {
        Some(p) => {
            map.insert(key.into(), p.into());
        }
        None => {
            map.shift_remove(key);
        }
    }
    links.insert("links".into(), Value::Object(map));
    let prefix = format!("{key}|");
    let acked = |a: &Value| a.as_str().is_some_and(|a| a == key || a.starts_with(&prefix));
    if let Some(acks) = links.get("acks").and_then(Value::as_array)
        && acks.iter().any(acked)
    {
        let kept: Vec<Value> = acks.iter().filter(|a| !acked(a)).cloned().collect();
        links.insert("acks".into(), Value::Array(kept));
    }
    let mut next = config.clone();
    next.insert("pathLinks".into(), Value::Object(links));
    next
}

/// The folders that sync, a workspace's and a favorite's, each with its override key.
fn synced_folders(config: &Map<String, Value>) -> impl Iterator<Item = (String, String)> {
    fn field(v: &Value, k: &str) -> Option<String> {
        v.get(k).and_then(Value::as_str).map(str::to_owned)
    }
    let list = |name: &str| config.get(name).and_then(Value::as_array).into_iter().flatten();
    let workspaces = list("workspaces")
        .filter_map(|w| Some((ws_link_key(&field(w, "id")?), field(w, "rootCwd")?)));
    let favorites =
        list("favorites").filter_map(|f| field(f, "path").map(|p| (fav_link_key(&p), p)));
    workspaces.chain(favorites).filter(|(_, canonical)| !canonical.is_empty())
}

/// The override keys of every synced folder that is missing on this device: a workspace's or a
/// favorite's folder, where it is here, for which `exists` says no. One the user called fine for
/// that very path (`acks`, `<key>|<path>`) is left out.
pub fn missing_keys(config: &Map<String, Value>, exists: impl Fn(&str) -> bool) -> Vec<String> {
    let acks = config.get("pathLinks").and_then(|p| p.get("acks")).and_then(Value::as_array);
    let acked = |key: &str, canonical: &str| {
        let bound = format!("{key}|{canonical}");
        acks.is_some_and(|a| a.iter().any(|v| v.as_str() == Some(bound.as_str())))
    };
    synced_folders(config)
        .filter(|(key, canonical)| !acked(key, canonical))
        .filter(|(key, canonical)| !exists(effective_path(config, canonical, key)))
        .map(|(key, _)| key)
        .collect()
}

/// `config` once folders of this device are where `now` says: every synced one is looked for there,
/// one the user called fine too. The path that syncs stays, and one that is back on it needs no
/// override. `None`: none of them went anywhere.
pub fn follow_links(
    config: &Map<String, Value>,
    now: &dyn Fn(&str) -> String,
) -> Option<Map<String, Value>> {
    let mut next = None;
    for (key, canonical) in synced_folders(config) {
        let old = effective_path(config, &canonical, &key);
        let new = now(old);
        if new != old {
            let link = Some(&*new).filter(|new| *new != canonical);
            next = Some(set_path_link(next.as_ref().unwrap_or(config), &key, link));
        }
    }
    next
}

/// A synced folder missing on this device, as Settings lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathIssue {
    pub key: String,
    /// The entry's name: the workspace's, or the favorite's label.
    pub name: String,
    /// Where it is looked for here.
    pub path: String,
}

/// The entries whose key `missing` names, with each one's name and path, in the same order
/// (workspaces, then favorites). `missing` is [`missing_keys`]' answer, asked of the disk off the
/// UI thread; an entry acked since is left out here.
pub fn path_issues(config: &Map<String, Value>, missing: impl Fn(&str) -> bool) -> Vec<PathIssue> {
    let keys: Vec<String> =
        missing_keys(config, |_| false).into_iter().filter(|k| missing(k)).collect();
    let list = |name: &str| config.get(name).and_then(Value::as_array).cloned().unwrap_or_default();
    let field =
        |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    let workspaces = list("workspaces")
        .into_iter()
        .map(|w| (ws_link_key(&field(&w, "id")), w, "name", "rootCwd"));
    let favorites = list("favorites")
        .into_iter()
        .map(|f| (fav_link_key(&field(&f, "path")), f, "label", "path"));
    workspaces
        .chain(favorites)
        .filter(|(key, ..)| keys.contains(key))
        .map(|(key, entry, name, path)| {
            let path = effective_path(config, entry[path].as_str().unwrap_or_default(), &key);
            PathIssue { name: field(&entry, name), path: path.to_owned(), key }
        })
        .collect()
}

/// `config` with "the path is fine" for `key`, bound to the entry's current synced path so it
/// lapses when that changes. An unknown key changes nothing.
pub fn ack_path_link(config: &Map<String, Value>, key: &str) -> Map<String, Value> {
    let list = |name: &str| config.get(name).and_then(Value::as_array).cloned().unwrap_or_default();
    let field = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let workspace = list("workspaces")
        .into_iter()
        .find(|w| field(w, "id").is_some_and(|id| ws_link_key(&id) == key))
        .and_then(|w| field(&w, "rootCwd"));
    let canonical = workspace.or_else(|| {
        list("favorites")
            .into_iter()
            .filter_map(|f| field(&f, "path"))
            .find(|p| fav_link_key(p) == key)
    });
    let Some(canonical) = canonical else { return config.clone() };
    let object = |v: Option<&Value>| v.and_then(Value::as_object).cloned().unwrap_or_default();
    let mut links = object(config.get("pathLinks"));
    let mut acks = links.get("acks").and_then(Value::as_array).cloned().unwrap_or_default();
    let bound = Value::from(format!("{key}|{canonical}"));
    if !acks.contains(&bound) {
        acks.push(bound);
    }
    links.insert("acks".into(), Value::Array(acks));
    let mut next = config.clone();
    next.insert("pathLinks".into(), Value::Object(links));
    next
}

/// Separators unified to `/`, none doubled, no trailing one.
fn norm(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    for c in p.chars() {
        let c = if c == '\\' { '/' } else { c };
        if !(c == '/' && out.ends_with('/')) {
            out.push(c);
        }
    }
    out.trim_end_matches('/').to_string()
}

/// A drive letter or a backslash: Windows, so case does not count.
fn is_win_path(p: &str) -> bool {
    let b = p.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') || p.contains('\\')
}

/// A UNC or device path (`\\server\share`, `//server/share`, `\\?\…`, `\\.\…`), or one in the NT
/// namespace (`\??\UNC\server\share`), which Windows passes on to the network as well. Windows
/// answers a look at one with an SMB connection, which hands the user's login (NTLM) to that
/// server, and a share that went away takes seconds. Synced paths come from other devices, so the
/// missing-folder probes (Home's recent folders, the workspaces' re-link) never look at one: it
/// counts as present.
pub fn is_network_path(p: &str) -> bool {
    let b = p.as_bytes();
    let sep = |i: usize| matches!(b.get(i), Some(b'\\' | b'/'));
    (sep(0) && sep(1)) || (sep(0) && b.get(1..3) == Some(&b"??"[..]) && sep(3))
}

/// Whether Windows starts no program in `folder`: its path is over 258 characters long, which are
/// 260 with the `\` and the end that Windows adds. Its files open all the same.
pub fn too_long_to_start_in(folder: &str) -> bool {
    cfg!(windows) && folder.encode_utf16().count() > 258
}

/// Whether `cwd` is `root` or lies under it. A live Windows cwd often differs in the case of the
/// drive or a segment from the picked folder (#176), so the compare folds case there.
pub fn is_under(cwd: &str, root: &str) -> bool {
    let fold = is_win_path(cwd) || is_win_path(root);
    let (mut c, mut r) = (norm(cwd), norm(root));
    if fold {
        (c, r) = (c.to_lowercase(), r.to_lowercase());
    }
    c == r || c.starts_with(&format!("{r}/"))
}

/// `cwd` moved from under `from_root` to under `to_root`, in `to_root`'s separator, the tail in
/// its own case. A cwd that is not under `from_root` stays as it is. A drive or filesystem root
/// keeps its separator: a bare `D:` means whatever folder the process last had on D:.
pub fn remap_path(cwd: &str, from_root: &str, to_root: &str) -> String {
    if !is_under(cwd, from_root) {
        return cwd.to_string();
    }
    let (c, f) = (norm(cwd), norm(from_root));
    let sep = if to_root.contains('\\') { "\\" } else { "/" };
    let base = to_root.trim_end_matches(['/', '\\']);
    let f_len = f.chars().count();
    if c.chars().count() == f_len {
        let b = base.as_bytes();
        let drive = b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
        return if drive || base.is_empty() { format!("{base}{sep}") } else { base.to_string() };
    }
    let tail: String = c.chars().skip(f_len + 1).collect();
    format!("{base}{sep}{}", tail.replace('/', sep))
}

/// Every leaf cwd of a saved tree moved from `from_root` to `to_root`, so a re-linked workspace
/// reopens each pane in its folder here. A cwd that is not a string stays as it is. Between
/// `nested` roots a path is the same in both spellings, so one in `to_root` stays as it is and
/// one under `from_root` outside it goes to `to_root` (moved along, it would name a folder that
/// does not exist).
pub fn remap_tree_cwds(tree: &Node, from_root: &str, to_root: &str) -> Node {
    let switched = nested(from_root, to_root);
    map_leaf_cwds(tree, &|cwd| {
        if !switched {
            remap_path(cwd, from_root, to_root)
        } else if is_under(cwd, from_root) && !is_under(cwd, to_root) {
            to_root.to_string()
        } else {
            cwd.to_string()
        }
    })
}

/// Whether one of two roots lies inside the other and is not it: a workspace switched between a
/// folder and one inside it on this device, where both roots name the same disk.
fn nested(a: &str, b: &str) -> bool {
    is_under(a, b) != is_under(b, a)
}

/// The tree a workspace's layout commit writes into the synced config (#1223): a cwd under
/// `open_root` (where the panes run on this device) mapped onto the synced `root_cwd`, any other
/// one (a worktree beside the repo, a pane moved in from elsewhere) committed as `root_cwd`
/// itself, since it has no spelling that holds on another device. Between `nested` roots one
/// under `open_root` stays as it is, as the open keeps it, even outside `root_cwd` (a switch up to
/// a folder that holds it): committed as `root_cwd`, the workspace's own panes would reopen in the
/// subfolder. No or an empty `open_root` is measured against `root_cwd`.
pub fn commit_tree_cwds(tree: &Node, open_root: Option<&str>, root_cwd: &str) -> Node {
    let from = open_root.filter(|r| !r.is_empty()).unwrap_or(root_cwd);
    map_leaf_cwds(tree, &|cwd| commit_cwd(cwd, from, root_cwd))
}

fn commit_cwd(cwd: &str, from: &str, root_cwd: &str) -> String {
    if !is_under(cwd, from) {
        root_cwd.to_string()
    } else if nested(from, root_cwd) {
        cwd.to_string()
    } else {
        remap_path(cwd, from, root_cwd)
    }
}

/// A saved tab's tree moved from the root its panes ran under (`open_root`, from the snapshot) onto
/// the workspace's current root (#821). Without both, the tree as it was; so for an empty
/// `open_root`, which as a prefix would claim every POSIX path.
pub fn reroot_tree(tree: &Node, open_root: Option<&str>, root: Option<&str>) -> Node {
    match (open_root.filter(|r| !r.is_empty()), root.filter(|r| !r.is_empty())) {
        (Some(from), Some(to)) => remap_tree_cwds(tree, from, to),
        _ => tree.clone(),
    }
}

fn map_leaf_cwds(tree: &Node, f: &dyn Fn(&str) -> String) -> Node {
    let mut out = tree.clone();
    if is_leaf(tree) {
        if let Some(cwd) = tree.get("cwd").and_then(Value::as_str) {
            out["cwd"] = f(cwd).into();
        }
    } else if tree.get("children").is_some_and(Value::is_array) {
        out["children"] = children(tree).iter().map(|c| map_leaf_cwds(c, f)).collect();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Map<String, Value> {
        let Value::Object(m) = v else { unreachable!("an object literal") };
        m
    }

    /// A synced folder is looked for where it is now, one that was called fine too, and needs no
    /// override once it is back.
    #[test]
    fn a_synced_folder_that_went_elsewhere_is_linked_and_back_it_is_not() {
        let config = obj(json!({
            "workspaces": [{"id": "a", "rootCwd": "/code/shop"}, {"id": "b", "rootCwd": "/x"}],
            "favorites": [{"path": "/code/shop/src"}],
            "pathLinks": {"links": {"workspace:b": "/code/shop"}, "acks": ["workspace:a|/code/shop"]},
        }));
        let to = |from: &'static str, to: &'static str| {
            move |path: &str| {
                path.strip_prefix(from).map_or(path.into(), |rest| format!("{to}{rest}"))
            }
        };
        let went = follow_links(&config, &to("/code/shop", "/code/store")).unwrap();
        let links = json!({
            "workspace:a": "/code/store",
            "workspace:b": "/code/store",
            "favorite:/code/shop/src": "/code/store/src",
        });
        assert_eq!((&went["pathLinks"]["links"], &went["pathLinks"]["acks"]), (&links, &json!([])));
        assert_eq!(went["workspaces"], config["workspaces"]);
        assert_eq!(follow_links(&went, &to("/code/shop", "/code/store")), None);
        let back = follow_links(&went, &to("/code/store", "/code/shop")).unwrap();
        assert_eq!(back["pathLinks"]["links"], json!({"workspace:b": "/code/shop"}));
    }

    /// Measured on Windows 11, with its long paths switched on: 258 starts, 259 does not.
    #[test]
    fn windows_starts_nothing_in_a_folder_of_over_258_characters() {
        assert!(!too_long_to_start_in(&"\u{fc}".repeat(258)));
        assert_eq!(too_long_to_start_in(&"\u{fc}".repeat(259)), cfg!(windows));
    }

    #[test]
    fn network_paths_are_told_apart() {
        let network = [
            r"\\server\share",
            "//server/share",
            r"\\?\UNC\server\share",
            r"\??\UNC\server\share",
            r"\\.\pipe\x",
            r"/\server\share",
        ];
        for p in network {
            assert!(is_network_path(p), "{p}");
        }
        for p in [r"C:\code", "/home/me", "~/code", "", r"\code", "relative"] {
            assert!(!is_network_path(p), "{p}");
        }
    }

    #[test]
    fn keys_and_the_effective_path() {
        assert_eq!(ws_link_key("abc"), "workspace:abc");
        assert_eq!(fav_link_key("/Users/alex/x"), "favorite:/Users/alex/x");
        let c = obj(json!({"pathLinks": {"links": {"workspace:w1": "C:\\dev\\x"}}}));
        assert_eq!(effective_path(&c, "/Users/alex/x", "workspace:w1"), "C:\\dev\\x");
        assert_eq!(effective_path(&c, "/Users/alex/y", "workspace:w2"), "/Users/alex/y");
        assert_eq!(effective_path(&Map::new(), "/Users/alex/y", "workspace:w2"), "/Users/alex/y");
    }

    #[test]
    fn remap_re_roots_and_adopts_the_new_separator() {
        let from = "/Users/alex/Documents/Arduino";
        let to = "C:\\Users\\sam\\Documents\\Arduino";
        let sketch = "/Users/alex/Documents/Arduino/sketch";
        assert_eq!(remap_path(sketch, from, to), "C:\\Users\\sam\\Documents\\Arduino\\sketch");
        assert_eq!(remap_path(from, from, "D:\\Arduino"), "D:\\Arduino");
        assert_eq!(remap_path("/tmp/other", from, "C:\\x"), "/tmp/other");
        assert_eq!(remap_path("C:\\proj\\sub", "C:/proj", "/home/u/proj"), "/home/u/proj/sub");
    }

    /// #176: Windows folds case (drive and segments), POSIX does not; the tail keeps its case.
    #[test]
    fn remap_folds_case_on_windows_only() {
        let (lower, upper) = ("c:\\users\\alex\\proj", "C:\\Users\\alex\\proj");
        let reverse = remap_path(&format!("{lower}\\sub"), upper, "/Users/alex/proj");
        assert_eq!(reverse, "/Users/alex/proj/sub");
        let tail = remap_path(&format!("{upper}\\SubDir"), lower, "D:\\dev\\proj");
        assert_eq!(tail, "D:\\dev\\proj\\SubDir");
        assert_eq!(remap_path("c:\\dev\\proj", "C:\\Dev\\Proj", "/home/u/proj"), "/home/u/proj");
        let posix = "/users/alex/proj/sub";
        assert_eq!(remap_path(posix, "/Users/alex/proj", "C:\\x"), posix);
    }

    /// #821: a bare `D:` is drive-relative and `""` no path at all.
    #[test]
    fn a_drive_or_filesystem_root_stays_a_root() {
        assert_eq!(remap_path("D:\\", "D:\\", "D:\\"), "D:\\");
        assert_eq!(remap_path("C:\\old", "C:\\old", "E:\\"), "E:\\");
        assert_eq!(remap_path("/", "/", "/"), "/");
        assert_eq!(remap_path("D:\\sub", "D:\\", "E:\\"), "E:\\sub");
    }

    fn tree() -> Value {
        json!({"type": "split", "id": "s", "direction": "row", "sizes": [0.5, 0.5], "children": [
            {"type": "leaf", "id": "a", "cwd": "/Users/alex/proj", "name": "A"},
            {"type": "split", "id": "s2", "direction": "column", "sizes": [1], "children": [
                {"type": "leaf", "id": "b", "cwd": "/Users/alex/proj/pkg"},
                {"type": "leaf", "id": "c", "cwd": "/tmp/unrelated"},
                {"type": "leaf", "id": "d"}
            ]}
        ]})
    }

    #[test]
    fn remap_tree_rewrites_every_leaf_under_the_root_and_keeps_the_rest() {
        let out = remap_tree_cwds(&tree(), "/Users/alex/proj", "C:\\dev\\proj");
        let want = json!({"type": "split", "id": "s", "direction": "row", "sizes": [0.5, 0.5],
            "children": [
            {"type": "leaf", "id": "a", "cwd": "C:\\dev\\proj", "name": "A"},
            {"type": "split", "id": "s2", "direction": "column", "sizes": [1], "children": [
                {"type": "leaf", "id": "b", "cwd": "C:\\dev\\proj\\pkg"},
                {"type": "leaf", "id": "c", "cwd": "/tmp/unrelated"},
                {"type": "leaf", "id": "d"}
            ]}
        ]});
        assert_eq!(out.to_string(), want.to_string());
    }

    fn commit(cwd: Value, from: Option<&str>, to: &str) -> Value {
        let leaf = json!({"type": "leaf", "id": "p", "cwd": cwd});
        commit_tree_cwds(&leaf, from, to)["cwd"].clone()
    }

    /// `(cwd, open root, synced root, committed cwd)`.
    type Case<'a> = (&'a str, Option<&'a str>, &'a str, &'a str);

    /// #1223: a cwd outside the root the panes run under has no device-independent spelling.
    #[test]
    fn commit_maps_under_the_open_root_and_else_commits_the_synced_root() {
        let (local, synced, me) = (Some("/local/ws"), "/synced/ws", "/Users/me/proj");
        let (sub, win) = (Some("C:\\proj\\sub"), "C:\\proj");
        let cases: [Case; 13] = [
            ("/local/ws/pkg", local, synced, "/synced/ws/pkg"),
            ("/local/ws", local, synced, synced),
            // A worktree pane beside the repo, with and without a re-link.
            ("/local/ws.worktrees/fix-x", local, synced, synced),
            ("/Users/me/proj.worktrees/a", Some(me), me, me),
            ("/Users/me/proj/src", Some(me), me, "/Users/me/proj/src"),
            // A sibling with the root as a name prefix is not under it.
            ("/Users/me/project2", Some(me), me, me),
            // A nested local root: a pane beside it goes to the synced root, one under it stays.
            ("C:\\proj\\other", sub, win, win),
            ("C:\\proj\\sub\\x", sub, win, "C:\\proj\\sub\\x"),
            ("c:\\users\\me\\proj\\pkg", Some("C:\\Users\\me\\proj"), "D:\\proj", "D:\\proj\\pkg"),
            ("/users/me/proj/pkg", Some(me), me, me),
            ("/synced/ws/pkg", None, synced, "/synced/ws/pkg"),
            ("/tmp/elsewhere", None, synced, synced),
            ("/tmp/elsewhere", Some(""), synced, synced),
        ];
        for (cwd, from, to, want) in cases {
            assert_eq!(commit(json!(cwd), from, to), want, "{cwd}");
        }
        for odd in [json!(null), json!(7)] {
            assert_eq!(commit(odd.clone(), Some("/local"), "/synced"), odd);
        }
        let missing = commit_tree_cwds(&json!({"type": "leaf", "id": "p"}), Some("/l"), "/s");
        assert_eq!(missing, json!({"type": "leaf", "id": "p"}));
    }

    #[test]
    fn commit_walks_every_leaf_of_a_split_and_keeps_their_fields_in_order() {
        let tree = json!({"type": "split", "id": "s", "direction": "row", "sizes": [0.5, 0.5],
            "children": [{"type": "leaf", "id": "a", "cwd": "/local/ws/pkg", "name": "A"},
                         {"type": "leaf", "id": "b", "cwd": "/local/ws.worktrees/b"}]});
        let out = commit_tree_cwds(&tree, Some("/local/ws"), "/synced/ws");
        let want = json!([{"type": "leaf", "id": "a", "cwd": "/synced/ws/pkg", "name": "A"},
                          {"type": "leaf", "id": "b", "cwd": "/synced/ws"}]);
        assert_eq!(out["children"].to_string(), want.to_string());
        // A split whose children are no list stays as it is.
        let junk = json!({"type": "split", "id": "s", "children": "junk"});
        assert_eq!(commit_tree_cwds(&junk, Some("/l"), "/s"), junk);
    }

    /// #821: a saved tab moved onto the workspace's current root, only with both roots known.
    #[test]
    fn reroot_moves_only_what_lived_under_the_old_root() {
        let t = json!({"type": "split", "id": "s", "direction": "row", "sizes": [0.5, 0.5],
            "children": [{"type": "leaf", "id": "a", "cwd": "C:\\old\\ws\\pkg", "name": "A"},
                         {"type": "leaf", "id": "b", "cwd": "C:\\elsewhere"}]});
        let cwds = |t: &Value| -> Vec<Value> {
            t["children"].as_array().unwrap().iter().map(|c| c["cwd"].clone()).collect()
        };
        let moved = reroot_tree(&t, Some("C:\\old\\ws"), Some("D:\\new\\ws"));
        assert_eq!(cwds(&moved), [json!("D:\\new\\ws\\pkg"), json!("C:\\elsewhere")]);
        assert_eq!(reroot_tree(&t, None, Some("D:\\new\\ws")), t);
        assert_eq!(reroot_tree(&t, Some("C:\\old\\ws"), None), t);
        let posix = json!({"type": "leaf", "id": "p", "cwd": "/home/u/elsewhere"});
        assert_eq!(reroot_tree(&posix, Some(""), Some("/home/u/new")), posix);
        assert_eq!(reroot_tree(&t, Some("C:\\old\\ws"), Some("C:\\old\\ws")), t);
    }

    /// A workspace switched into a subfolder its pane already ran in: the pane stays there on
    /// every open, through the commits in between (by a tab opened before the switch, then by one
    /// opened after it), and on a restart from before the switch.
    #[test]
    fn a_switch_into_a_subfolder_keeps_a_pane_already_in_it() {
        let (home, talk) = ("C:\\Users\\me", "C:\\Users\\me\\Desktop\\Git\\präsentation");
        let leaf = |cwd: &str| json!({"type": "leaf", "id": "p", "cwd": cwd});
        let open = |cwd: &str| remap_tree_cwds(&leaf(cwd), home, talk)["cwd"].clone();
        let src = "c:\\users\\me\\desktop\\git\\präsentation\\src";
        assert_eq!(open(src), json!(src));
        assert_eq!(open(home), json!(talk));
        // The last one: the path from the old folder into the new one, once more below it.
        let (sub, deep) = (format!("{talk}\\src"), format!("{talk}\\Desktop\\Git\\präsentation"));
        for pane in [talk, sub.as_str(), deep.as_str()] {
            let mut synced = commit(json!(pane), Some(home), home);
            for _ in 0..3 {
                let here = open(synced.as_str().unwrap());
                assert_eq!(here, json!(pane));
                synced = commit(here, Some(talk), home);
            }
        }
        assert_eq!(reroot_tree(&leaf(talk), Some(home), Some(talk))["cwd"], json!(talk));
        // Equal roots are no switch: a bare drive is spelled as a root, as before.
        assert_eq!(remap_tree_cwds(&leaf("D:"), "D:\\", "D:\\")["cwd"], json!("D:\\"));
    }

    /// A switch between a folder and one inside it, either way: a pane in the new folder stays
    /// where it is, one under the old folder outside it starts in the new folder.
    #[test]
    fn a_switch_between_nested_folders_starts_no_pane_in_a_made_up_folder() {
        let (home, talk) = ("C:\\Users\\me", "C:\\Users\\me\\Desktop\\Git\\präsentation");
        let (docs, src) =
            ("C:\\Users\\me\\Documents", "C:\\Users\\me\\Desktop\\Git\\präsentation\\src");
        let leaf = |cwd: &str| json!({"type": "leaf", "id": "p", "cwd": cwd});
        let open = |c: &str, f: &str, t: &str| remap_tree_cwds(&leaf(c), f, t)["cwd"].clone();
        let restart =
            |c: &str, f: &str, t: &str| reroot_tree(&leaf(c), Some(f), Some(t))["cwd"].clone();
        // Down into talk: a pane beside it, saved by a tab from before the switch.
        let synced = commit(json!(docs), Some(home), home);
        assert_eq!(open(synced.as_str().unwrap(), home, talk), json!(talk));
        assert_eq!(restart(docs, home, talk), json!(talk));
        // Back up to home: what ran in talk starts there again.
        for pane in [talk, src] {
            assert_eq!(restart(pane, talk, home), json!(pane));
            // A workspace saved in talk and switched up to home, saved before the switch.
            let synced = commit(json!(pane), Some(talk), talk);
            assert_eq!(open(synced.as_str().unwrap(), talk, home), json!(pane));
        }
        // ...and saved after it, by a tab opened in home: open and commit undo each other.
        for pane in [home, docs, src] {
            let mut synced = commit(json!(pane), Some(home), talk);
            for _ in 0..3 {
                let here = open(synced.as_str().unwrap(), talk, home);
                assert_eq!(here, json!(pane));
                synced = commit(here, Some(home), talk);
            }
        }
        // Outside both roots, a path stays as it is.
        assert_eq!(open("D:\\x", home, talk), json!("D:\\x"));
        assert_eq!(restart("D:\\x", talk, home), json!("D:\\x"));
    }

    #[test]
    fn set_path_link_sets_and_clears_one_override() {
        let set = set_path_link(&Map::new(), "workspace:w1", Some("C:\\dev\\x"));
        assert_eq!(set["pathLinks"]["links"], json!({"workspace:w1": "C:\\dev\\x"}));
        let links = json!({"workspace:w1": "C:\\a", "workspace:w2": "C:\\b"});
        let two = obj(json!({"pathLinks": {"links": links}}));
        let cleared = set_path_link(&two, "workspace:w1", None);
        assert_eq!(cleared["pathLinks"]["links"], json!({"workspace:w2": "C:\\b"}));
        assert_eq!(two["pathLinks"]["links"]["workspace:w1"], "C:\\a");
    }

    #[test]
    fn missing_keys_follow_the_override_and_skip_an_acked_path() {
        let c = obj(json!({
            "workspaces": [{"id": "a", "rootCwd": "/gone"}, {"id": "b", "rootCwd": "/there"},
                           {"id": "c", "rootCwd": "/gone"}, {"id": "d", "rootCwd": "/old"}],
            "favorites": [{"path": "/gone", "label": "x"}],
            "pathLinks": {"links": {"workspace:d": "/there"}, "acks": ["workspace:c|/gone"]}
        }));
        let got = missing_keys(&c, |p| p == "/there");
        assert_eq!(got, ["workspace:a", "favorite:/gone"]);
    }

    #[test]
    fn an_issue_names_its_entry_and_an_ack_quiets_it_until_the_path_changes() {
        let c = obj(json!({
            "workspaces": [{"id": "a", "name": "Alpha", "rootCwd": "/gone"}],
            "favorites": [{"path": "/away", "label": "Fav"}],
            "pathLinks": {"links": {"workspace:a": "/moved"}}
        }));
        let issues = path_issues(&c, |_| true);
        assert_eq!(issues.len(), 2);
        assert_eq!((issues[0].name.as_str(), issues[0].path.as_str()), ("Alpha", "/moved"));
        assert_eq!((issues[1].key.as_str(), issues[1].name.as_str()), ("favorite:/away", "Fav"));
        let acked = ack_path_link(&c, "workspace:a");
        assert_eq!(acked["pathLinks"]["acks"], json!(["workspace:a|/gone"]));
        assert_eq!(acked["pathLinks"]["links"], c["pathLinks"]["links"]);
        assert_eq!(path_issues(&acked, |_| true).len(), 1);
        // Twice is once; an unknown key changes nothing.
        assert_eq!(ack_path_link(&acked, "workspace:a"), acked);
        assert_eq!(ack_path_link(&c, "workspace:zz"), c);
        // The synced path moved: the old ack no longer covers it.
        let mut moved = acked.clone();
        moved["workspaces"][0]["rootCwd"] = json!("/elsewhere");
        moved["pathLinks"]["links"] = json!({});
        assert_eq!(path_issues(&moved, |_| true).len(), 2);
    }

    /// A re-link drops the "path is fine" of that entry, bound or bare, and no other.
    #[test]
    fn a_re_link_drops_the_entrys_acks() {
        let acks = json!(["workspace:w1|/old", "workspace:w1", "workspace:w10|/x", "favorite:/a"]);
        let c = obj(json!({"pathLinks": {"links": {}, "acks": acks}}));
        let out = set_path_link(&c, "workspace:w1", Some("D:\\new"));
        assert_eq!(out["pathLinks"]["acks"], json!(["workspace:w10|/x", "favorite:/a"]));
        let untouched = obj(json!({"pathLinks": {"acks": ["favorite:/a|/a"]}}));
        let out = set_path_link(&untouched, "workspace:w1", None);
        assert_eq!(out["pathLinks"]["acks"], json!(["favorite:/a|/a"]));
    }
}
