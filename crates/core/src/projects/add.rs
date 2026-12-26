//! What "Add project" and "Clone a repository" ask before anything happens: which folders to offer,
//! what an address is, and what the new folder may be called.

use std::collections::HashSet;
use std::path::Path;

use serde_json::Value;

use super::{Config, Project, text};
use crate::home::{inside, path_key, same_path, short_path};
use crate::path_links::{
    commit_tree_cwds, effective_path, is_network_path, set_path_link, ws_link_key,
};
use crate::picker::{fuzzy_filter, label_from_cwd};
use crate::server_place::ServerPlace;
use crate::sftp::{safe_local_name, visible_name};
use crate::workspaces;

/// How many folders "Add project" shows at once.
pub const OFFERED: usize = 8;

/// How many entries of one folder are looked at for repositories.
const BESIDE_MAX: usize = 500;

/// A folder of this device that is no project yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub folder: String,
    /// It has a repository of its own.
    pub repo: bool,
}

/// The folders "Add project" offers: those of `known` that are there (the user's recent folders,
/// favourites, where agents worked, in that order), then the repositories beside `projects`. None
/// that is a project already or lies in one, no linked worktree, and never the home folder.
///
/// It reads the disk, so off the UI thread: the known folders, and one level of the folders the
/// projects are in. A network path is never looked at.
pub fn folder_candidates(
    known: &[String],
    projects: &[Project],
    home: &str,
    windows: bool,
) -> Vec<Candidate> {
    let mut seen = HashSet::from([path_key(home, windows)]);
    seen.extend(projects.iter().map(|p| path_key(&p.folder, windows)));
    let checkouts: Vec<&str> =
        projects.iter().flat_map(|p| &p.checkouts).map(|c| c.folder.as_str()).collect();
    seen.extend(checkouts.iter().map(|folder| path_key(folder, windows)));
    let mut found = Vec::new();
    for folder in known.iter().filter(|f| !f.is_empty() && !is_network_path(f)) {
        let path = Path::new(folder);
        let git = path.join(".git");
        // A `.git` file: a worktree or a submodule, which its repository's project has.
        if !seen.insert(path_key(folder, windows)) || !path.is_dir() || git.is_file() {
            continue;
        }
        let repo = git.is_dir();
        if repo || !checkouts.iter().any(|checkout| inside(folder, checkout, windows)) {
            found.push(Candidate { folder: folder.clone(), repo });
        }
    }
    let mut parents = HashSet::new();
    let here =
        |p: &&Project| !p.folder.is_empty() && !is_network_path(&p.folder) && p.server().is_none();
    for project in projects.iter().filter(here) {
        let Some(parent) = Path::new(&project.folder).parent() else { continue };
        if !parents.insert(path_key(&parent.to_string_lossy(), windows)) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(parent) else { continue };
        // Not through a link: it may lead to a share.
        let folders = entries.take(BESIDE_MAX).flatten();
        let folders = folders.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
        let mut beside: Vec<String> = folders
            .map(|entry| entry.path())
            .filter(|folder| folder.join(".git").is_dir())
            .map(|folder| folder.to_string_lossy().into_owned())
            .collect();
        beside.sort_by_key(|folder| folder.to_lowercase());
        beside.retain(|folder| seen.insert(path_key(folder, windows)));
        found.extend(beside.into_iter().map(|folder| Candidate { folder, repo: true }));
    }
    found
}

/// The first [`OFFERED`] of `all` that fit `query`, the best first; without one the first ones.
pub fn matching(all: &[Candidate], query: &str, home: &str, windows: bool) -> Vec<Candidate> {
    let key = |c: &Candidate| {
        format!("{} {}", label_from_cwd(&c.folder), short_path(&c.folder, home, windows))
    };
    let mut found = fuzzy_filter(all.to_vec(), query, key);
    found.truncate(OFFERED);
    found
}

/// Whether `text` is on its way to be a path, not a name to look for.
pub fn is_path_text(text: &str, windows: bool) -> bool {
    let text = text.trim_start().trim_start_matches('"');
    let drive = || text.as_bytes().get(1) == Some(&b':');
    text.starts_with('~') || text.contains('/') || (windows && (text.contains('\\') || drive()))
}

/// A repository's address as git gets it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloneAddress {
    pub address: String,
    /// The folder's name it stands for; empty when it has none a folder can have.
    pub name: String,
}

pub const NOT_AN_ADDRESS: &str = "Not an address git can clone";
pub const SIGN_IN: &str = "Leave the sign-in out, git asks for it";

/// The address the user typed: `https://…`, `ssh://…`, `user@host:path`, or `owner/name` for GitHub.
/// Nothing else reaches git: it stands on a command line and in the clone's own settings, so no
/// option, no helper (`ext::`), no local path and no sign-in.
pub fn clone_address(text: &str) -> Result<CloneAddress, &'static str> {
    let text = text.trim();
    let odd = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '"' | '\'');
    if text.is_empty()
        || text.starts_with('-')
        || text.contains("::")
        || text.contains(odd)
        || visible_name(text) != text
    {
        return Err(NOT_AN_ADDRESS);
    }
    let address = match text.split_once("://") {
        Some((scheme, rest)) => with_scheme(&scheme.to_ascii_lowercase(), rest)?,
        None => short_form(text).ok_or(NOT_AN_ADDRESS)?,
    };
    let last = address.trim_end_matches('/').rsplit(['/', ':']).next().unwrap_or_default();
    let name = last.strip_suffix(".git").unwrap_or(last);
    let name = Some(name).filter(|name| folder_name_problem(name).is_none()).unwrap_or_default();
    Ok(CloneAddress { name: name.to_owned(), address })
}

/// A name of a host or a user, or of a repository's part on GitHub.
fn is_plain(name: &str) -> bool {
    let fits = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    !name.is_empty() && !name.starts_with(['-', '.']) && name.chars().all(fits)
}

fn with_scheme(scheme: &str, rest: &str) -> Result<String, &'static str> {
    let (server, path) = rest.split_once('/').ok_or(NOT_AN_ADDRESS)?;
    // A query can carry a token as well as a sign-in can.
    if path.trim_matches('/').is_empty() || rest.contains(['?', '#']) {
        return Err(NOT_AN_ADDRESS);
    }
    let host = match (scheme, server.rsplit_once('@')) {
        ("https", Some(_)) => return Err(SIGN_IN),
        ("ssh", Some((user, _))) if user.contains(':') => return Err(SIGN_IN),
        ("ssh", Some((user, host))) if is_plain(user) => host,
        ("https" | "ssh", None) => server,
        _ => return Err(NOT_AN_ADDRESS),
    };
    let (name, port) = host.split_once(':').unwrap_or((host, "0"));
    if !is_plain(name) || port.parse::<u16>().is_err() {
        return Err(NOT_AN_ADDRESS);
    }
    Ok(format!("{scheme}://{rest}"))
}

/// `user@host:path`, and `owner/name`.
fn short_form(text: &str) -> Option<String> {
    if let Some((user, rest)) = text.split_once('@') {
        let (host, path) = rest.split_once(':')?;
        let ok = is_plain(user) && is_plain(host) && !path.is_empty() && !path.starts_with('-');
        return ok.then(|| text.to_owned());
    }
    let (owner, name) = text.split_once('/')?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    (is_plain(owner) && is_plain(name)).then(|| format!("https://github.com/{owner}/{name}.git"))
}

/// Why no new folder can be called `name`. Windows' rules everywhere: the name goes on to other
/// devices.
pub fn folder_name_problem(name: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        return Some("Enter a folder name");
    }
    let fits = safe_local_name(name, true) && visible_name(name) == name && name.trim() == name;
    (!fits).then_some("Not a name for a folder")
}

/// `name`, or the first of `name-2`, `name-3`, … that is not `taken`.
pub fn free_folder(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let numbered = (2..).map(|n| format!("{name}-{n}"));
    std::iter::once(name.to_owned()).chain(numbered).find(|name| !taken(name)).unwrap_or_default()
}

/// The folder the project added last is in: where the next one goes, too.
pub fn parent_of_newest(
    config: &Config,
    projects: &[Project],
    home: &str,
    windows: bool,
) -> Option<String> {
    let local = |p: &&Project| {
        !p.folder.is_empty()
            && !is_network_path(&p.folder)
            && p.server().is_none()
            && !same_path(&p.folder, home, windows)
    };
    // A new entry goes to the end of the list.
    let entries = config.get("workspaces")?.as_array()?.iter().rev();
    let lead = |entry: &Value| projects.iter().find(|p| text(entry, "id") == Some(&p.id));
    let newest = entries.filter_map(lead).find(local)?;
    Some(Path::new(&newest.folder).parent()?.to_string_lossy().into_owned())
}

/// `config` with the new entry `entry`, whose folder is one of this device or of a server, as
/// [`Project::folder`] has it; an error: the list is full. A server's stands under `server`, where
/// nobody takes it for one of this device. Where the entries already on that folder are re-linked to
/// it, this one gets the folder the other devices know and the re-link too. With this device's
/// folder it would be a project of its own there, and one whose folder is missing.
pub fn save_entry(config: &Config, entry: &Value, windows: bool) -> Result<Config, &'static str> {
    let folder = text(entry, "rootCwd").unwrap_or_default();
    if let Some(there) = ServerPlace::of_text(folder) {
        let mut entry = entry.clone();
        entry["rootCwd"] = "".into();
        entry["server"] = there.to_json();
        return workspaces::upsert(config, &entry);
    }
    let list = config.get("workspaces").and_then(Value::as_array).into_iter().flatten();
    let synced = list.filter_map(|w| Some((text(w, "id")?, text(w, "rootCwd")?)));
    let mut beside = synced.filter(|(id, root)| {
        let here = effective_path(config, root, &ws_link_key(id));
        same_path(here, folder, windows) && !same_path(root, folder, windows)
    });
    let (Some((_, root)), Some(id)) = (beside.next(), text(entry, "id")) else {
        return workspaces::upsert(config, entry);
    };
    let mut entry = entry.clone();
    if let Some(tree) = entry.get("tree") {
        entry["tree"] = commit_tree_cwds(tree, Some(folder), root);
    }
    entry["rootCwd"] = root.into();
    let next = workspaces::upsert(config, &entry)?;
    Ok(set_path_link(&next, &ws_link_key(id), Some(folder)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::{Checkout, GitState};
    use serde_json::json;

    /// 9. `clone_address`: accepted forms, and what never reaches git.
    #[test]
    fn an_address_git_can_clone_and_the_folder_it_stands_for() {
        let of = |text: &str| clone_address(text).map(|a| (a.address, a.name));
        let same = |text: &str, name: &str| assert_eq!(of(text), Ok((text.into(), name.into())));
        same("https://github.com/acme/shop.git", "shop");
        same("https://git.example.test:8443/team/shop/", "shop");
        same("ssh://git@example.test:2222/acme/shop.git", "shop");
        same("git@example.test:acme/shop.git", "shop");
        same("git@example.test:shop.git", "shop");
        let github = Ok(("https://github.com/acme/shop.git".to_owned(), "shop".to_owned()));
        assert_eq!(of("  acme/shop "), github);
        assert_eq!(of("acme/shop.git"), github);
        assert_eq!(of("HTTPS://github.com/acme/shop.git"), github);
        // An address whose name no folder can have still clones: the user names the folder.
        same("https://example.test/acme/con.git", "");

        for bad in [
            "",
            "-x",
            "--upload-pack=calc",
            "shop",
            "ext::sh -c calc",
            "ext::sh",
            "file:///tmp/shop",
            "http://example.test/acme/shop",
            "git://example.test/acme/shop",
            "/tmp/shop",
            "~/shop",
            "C:\\code\\shop",
            "../shop",
            "a/b/c",
            "https://example.test",
            "https://example.test/",
            "https://-oProxyCommand=calc/acme/shop",
            "https://example.test:x/acme/shop",
            "https://example.test/acme/shop?token=abc",
            "ssh://-oProxyCommand=calc/x",
            "ssh://-x@example.test/x",
            "git@-oProxyCommand=calc:x",
            "-x@example.test:shop",
            "git@example.test:-x",
            "git@example.test:",
            "git@example.test",
            "https://example.test/acme/my shop",
            "https://example.test/acme/shop\u{202e}",
            "acme/shop\n--config",
        ] {
            assert_eq!(of(bad), Err(NOT_AN_ADDRESS), "{bad:?}");
        }
        for signed in
            ["https://u:p@example.test/x", "https://token@h/x", "ssh://u:p@example.test/x"]
        {
            assert_eq!(of(signed), Err(SIGN_IN), "{signed}");
        }
    }

    #[test]
    fn a_folder_s_name_is_one_new_folder_on_every_system() {
        for good in ["shop", "shop-2", ".dotfiles", "Shop API"] {
            assert_eq!(folder_name_problem(good), None, "{good}");
        }
        for bad in
            [".", "..", "a/b", "a\\b", "CON", "nul.txt", "shop.", " shop", "a:b", "a\u{202e}"]
        {
            assert_eq!(folder_name_problem(bad), Some("Not a name for a folder"), "{bad:?}");
        }
        assert_eq!(folder_name_problem("  "), Some("Enter a folder name"));
        assert_eq!(free_folder("shop", |name| ["shop", "shop-2"].contains(&name)), "shop-3");
        assert_eq!(free_folder("shop", |_| false), "shop");
    }

    fn project(folder: &str) -> Project {
        let checkout = Checkout { folder: folder.into(), ..Checkout::default() };
        Project {
            id: folder.into(),
            name: folder.into(),
            folder: folder.into(),
            hidden: false,
            git: GitState::Repo,
            checkouts: vec![checkout],
            entries: vec![folder.into()],
        }
    }

    #[test]
    fn the_folders_offered_are_there_and_are_no_project_yet() {
        let tmp = tempfile::tempdir().unwrap();
        let at = |name: &str| {
            let folder = tmp.path().join(name.replace('/', std::path::MAIN_SEPARATOR_STR));
            folder.to_string_lossy().into_owned()
        };
        for dir in ["home", "shop/.git", "shop/api", "shop.fix", "api/.git", "Web/.git", "notes"] {
            std::fs::create_dir_all(at(dir)).unwrap();
        }
        std::fs::write(at("shop.fix/.git"), "gitdir: x").unwrap();
        std::fs::write(at("a-file"), "").unwrap();
        let windows = cfg!(windows);
        let known = ["home", "notes", "gone", "a-file", "notes", "shop", "shop/api", "shop.fix"];
        let mut known: Vec<String> = known.map(&at).to_vec();
        known.push("//server/share".into());
        let shop = project(&at("shop"));
        let offered = folder_candidates(&known, &[shop], &at("home"), windows);
        let folder = |folder: &str, repo| Candidate { folder: at(folder), repo };
        assert_eq!(offered, [folder("notes", false), folder("api", true), folder("Web", true)]);

        let found = matching(&offered, "web", &at("home"), windows);
        assert_eq!(found.first(), Some(&folder("Web", true)));
        assert_eq!(matching(&offered, "", "", windows), offered);
        assert_eq!(matching(&offered, "\u{1f980}", "", windows), []);
    }

    #[test]
    fn a_path_is_told_from_a_name() {
        for path in ["~", "~/code", "/srv", "code/shop", "\"C:/x\""] {
            assert!(is_path_text(path, false), "{path}");
        }
        assert!(is_path_text("C:", true) && is_path_text("code\\shop", true));
        assert!(!is_path_text("shop", true) && !is_path_text("", true));
    }

    #[test]
    fn a_clone_goes_beside_the_project_added_last() {
        let all = ["/code/a", "/work/b", "/home/u", "//server/share/c"];
        let projects: Vec<Project> = all.iter().map(|folder| project(folder)).collect();
        // A tab saved in a project is no new project.
        let ids = ["/code/a", "/work/b", "/home/u", "//server/share/c", "a-tab"];
        let list: Vec<Value> = ids.iter().map(|id| json!({ "id": id })).collect();
        let config =
            |list: &[Value]| json!({ "workspaces": list }).as_object().cloned().unwrap_or_default();
        let parent = |list: &[Value]| parent_of_newest(&config(list), &projects, "/home/u", false);
        assert_eq!(parent(&list).as_deref(), Some("/work"));
        assert_eq!(parent(&list[..1]).as_deref(), Some("/code"));
        assert_eq!(parent(&list[2..]), None, "beside the home folder is nobody's");
    }

    /// One more saved tab of a project whose folder is elsewhere on this device stays in it on the
    /// other devices, and here.
    #[test]
    fn a_new_entry_of_a_relinked_project_has_its_synced_folder() {
        let config = json!({
            "workspaces": [
                {"id": "docs", "name": "Docs", "rootCwd": "/docs"},
                {"id": "shop", "name": "Shop", "rootCwd": "/old/shop"},
            ],
            "pathLinks": {"links": {"workspace:shop": "/new/shop"}},
        });
        let config = config.as_object().unwrap();
        let leaf = |cwd: &str| json!({"type": "leaf", "id": "pane-1", "cwd": cwd});
        let entry = |folder: &str| {
            json!({"id": "agents", "name": "Agents", "rootCwd": folder,
                "tree": leaf(&format!("{folder}/web"))})
        };
        let saved = save_entry(config, &entry("/new/shop"), false).unwrap();
        let kept = workspaces::find(&saved, "agents").unwrap();
        assert_eq!(kept["rootCwd"], "/old/shop");
        assert_eq!(kept["tree"], leaf("/old/shop/web"));
        assert_eq!(effective_path(&saved, "/old/shop", &ws_link_key("agents")), "/new/shop");

        for folder in ["/docs", "/elsewhere"] {
            let saved = save_entry(config, &entry(folder), false).unwrap();
            assert_eq!(workspaces::find(&saved, "agents"), Some(&entry(folder)));
            assert_eq!(saved["pathLinks"], config["pathLinks"]);
        }
    }
}
