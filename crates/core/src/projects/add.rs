//! What "Add project" and "Clone a repository" ask before anything happens: which folders to offer,
//! what an address is, and what the new folder may be called.

use std::collections::HashSet;
use std::fs::FileType;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{Config, GitState, Project, takes_what_is_in, text};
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

/// What `folder`'s own `.git` is; `None` when it has none. Never looked at through a link: that may
/// lead to a share, and git is not asked in such a folder either.
pub fn own_git(folder: &Path) -> Option<FileType> {
    std::fs::symlink_metadata(folder.join(".git")).ok().map(|git| git.file_type())
}

/// How far below the home folder repositories are looked for, in how many folders and for how long.
const BELOW: usize = 3;
const BELOW_MAX: usize = 3000;
const BELOW_FOR: Duration = Duration::from_millis(1500);

/// A folder of this device that can be a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub folder: String,
    /// It has a repository of its own.
    pub repo: bool,
    /// It is a project already.
    pub added: bool,
}

/// The folders "Add project" offers: those of `known` that are there (the user's recent folders,
/// favourites, where agents worked, in that order), then the repositories beside `projects` and
/// those below the home folder, and at the end the projects themselves. None that lies in a project,
/// no linked worktree, and never the home folder.
///
/// It reads the disk, so off the UI thread: the known folders, one level of the folders the projects
/// are in, and a few below the home folder. A network path is never looked at.
pub fn folder_candidates(
    known: &[String],
    projects: &[Project],
    home: &str,
    windows: bool,
) -> Vec<Candidate> {
    let mut seen = HashSet::from([path_key(home, windows)]);
    seen.extend(projects.iter().map(|p| path_key(&p.folder, windows)));
    let mut checkouts: Vec<&str> =
        projects.iter().flat_map(|p| &p.checkouts).map(|c| c.folder.as_str()).collect();
    seen.extend(checkouts.iter().map(|folder| path_key(folder, windows)));
    checkouts.retain(|checkout| takes_what_is_in(checkout, home, windows));
    let mut found = Vec::new();
    for folder in known.iter().filter(|f| !f.is_empty() && !is_network_path(f)) {
        let path = Path::new(folder);
        if !seen.insert(path_key(folder, windows)) || !path.is_dir() {
            continue;
        }
        let git = own_git(path);
        // A `.git` file: a worktree or a submodule, which its repository's project has.
        if git.is_some_and(|git| git.is_file()) {
            continue;
        }
        if has_no_files(path) {
            continue;
        }
        let repo = git.is_some_and(|git| git.is_dir());
        if repo || !checkouts.iter().any(|checkout| inside(folder, checkout, windows)) {
            found.push(Candidate { folder: folder.clone(), repo, added: false });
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
            .filter(|folder| own_git(folder).is_some_and(|git| git.is_dir()))
            .map(|folder| folder.to_string_lossy().into_owned())
            .collect();
        beside.sort_by_key(|folder| folder.to_lowercase());
        beside.retain(|folder| seen.insert(path_key(folder, windows)));
        found.extend(beside.into_iter().map(|folder| Candidate {
            folder,
            repo: true,
            added: false,
        }));
    }
    let mut below = repos_below(Path::new(home));
    below.retain(|folder| seen.insert(path_key(folder, windows)));
    found.extend(below.into_iter().map(|folder| Candidate { folder, repo: true, added: false }));
    let theirs = projects.iter().filter(|p| !p.folder.is_empty() && p.server().is_none());
    found.extend(theirs.map(|p| Candidate {
        folder: p.folder.clone(),
        repo: p.git == GitState::Repo,
        added: true,
    }));
    found
}

/// The repositories in the folders below `home`, the nearest first. Not in a hidden folder or one
/// the system keeps, nor through a link or in a repository.
fn repos_below(home: &Path) -> Vec<String> {
    let since = Instant::now();
    let (mut found, mut left) = (Vec::new(), BELOW_MAX);
    let mut level = vec![home.to_owned()];
    for _ in 0..BELOW {
        let mut next = Vec::new();
        for folder in std::mem::take(&mut level) {
            if left == 0 || since.elapsed() > BELOW_FOR {
                return found;
            }
            left -= 1;
            let Ok(entries) = std::fs::read_dir(&folder) else { continue };
            let entries = entries.take(BESIDE_MAX).flatten();
            let folders = entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
            for entry in folders {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !is_a_users(&name) {
                    continue;
                }
                let path = entry.path();
                match own_git(&path) {
                    Some(git) if git.is_dir() => found.push(path.to_string_lossy().into_owned()),
                    Some(_) => {}
                    None => next.push(path),
                }
            }
        }
        next.sort();
        level = next;
    }
    found
}

/// Whether a folder called `name` may hold a user's projects. macOS asks the user before an app
/// reads some of them, which nobody does for a list.
fn is_a_users(name: &str) -> bool {
    let kept = ["AppData", "Library", "Applications", "node_modules", "target", "snap", "go"];
    let asks = ["Desktop", "Documents", "Downloads", "Movies", "Music", "Pictures"];
    let asks = cfg!(target_os = "macos") && asks.contains(&name);
    !name.starts_with(['.', '$']) && !kept.contains(&name) && !asks
}

/// The folder new repositories go into where nothing else says so: the first of the usual ones that
/// is there, else `home`.
pub fn usual_folder(home: &str) -> String {
    let usual = ["code", "projects", "source/repos", "repos", "src", "dev", "Documents"];
    let mut usual =
        usual.iter().map(|name| Path::new(home).join(name).components().collect::<PathBuf>());
    let there = usual.find(|folder| folder.is_dir());
    there.map_or_else(|| home.to_owned(), |folder| folder.to_string_lossy().into_owned())
}

/// The first [`OFFERED`] of `all` that fit `query`, the best first; without one the first ones that
/// are no project yet.
pub fn matching(all: &[Candidate], query: &str, home: &str, windows: bool) -> Vec<Candidate> {
    let key = |c: &Candidate| {
        format!("{} {}", label_from_cwd(&c.folder), short_path(&c.folder, home, windows))
    };
    let mut found = fuzzy_filter(all.to_vec(), query, key);
    found.retain(|c| !c.added || !query.trim().is_empty());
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

pub const NOT_AN_ADDRESS: &str = "An address begins with https:// or git@";
pub const NO_REPOSITORY: &str = "The address names no repository";
/// Said of a repository that others clone, a "bare" one: nobody can work in it.
pub const NO_FILES: &str = "This repository has no files. Clone it from its server.";

/// Whether `folder` is such a repository: what git keeps lies in it openly, not in its `.git`.
pub fn has_no_files(folder: &Path) -> bool {
    let is_git_of_another = folder.file_name().is_some_and(|name| name == ".git");
    // Not through a link: it may lead to a share.
    let part = |name: &str| std::fs::symlink_metadata(folder.join(name)).ok();
    !is_git_of_another
        && part("HEAD").is_some_and(|head| !head.is_dir())
        && ["objects", "refs"].iter().all(|name| part(name).is_some_and(|part| part.is_dir()))
        && own_git(folder).is_none()
}

/// Said of a folder's path: only what is elsewhere is cloned.
pub const A_FOLDER: &str =
    concat!("This is a folder on ", crate::here!(), ". Use Add project for it.");
pub const SIGN_IN: &str = "Leave the sign-in out of the address";

/// The address the user typed: `https://…`, `ssh://…`, `user@host:path`, or `owner/name` for GitHub.
/// Nothing else reaches git: it stands on a command line and in the clone's own settings, so no
/// option, no helper (`ext::`), no local path and no sign-in.
pub fn clone_address(text: &str) -> Result<CloneAddress, &'static str> {
    let text = text.trim();
    let drive =
        || matches!(text.as_bytes(), [d, b':', b'\\' | b'/', ..] if d.is_ascii_alphabetic());
    if text.starts_with(['/', '~', '.', '\\']) || text.starts_with("file:") || drive() {
        return Err(A_FOLDER);
    }
    let page = github_page(text).transpose()?;
    let text = page.as_deref().unwrap_or(text);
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

/// What GitHub shows at the place of an owner's name, and is none.
const NO_OWNER: [&str; 8] =
    ["collections", "marketplace", "orgs", "search", "settings", "sponsors", "topics", "users"];

/// The repository whose page at GitHub `text` is, whichever of its pages: what stands behind the
/// repository's name is dropped, a branch, a tab or a query. Only there: elsewhere nobody knows how
/// much of an address is the repository. `None`: it is no address there.
fn github_page(text: &str) -> Option<Result<String, &'static str>> {
    let lower = text.to_ascii_lowercase();
    let host = lower.strip_prefix("https://").unwrap_or(&lower);
    let path = host.strip_prefix("www.").unwrap_or(host).strip_prefix("github.com/")?;
    let path = &text[text.len() - path.len()..];
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let mut parts = path.split('/').filter(|part| !part.is_empty());
    let page = match (parts.next(), parts.next()) {
        (Some(owner), _) if NO_OWNER.contains(&owner) => Err(NO_REPOSITORY),
        (Some(owner), Some(name)) if is_plain(owner) && is_plain(name) => {
            Ok(format!("https://github.com/{owner}/{name}"))
        }
        (_, Some(_)) => Err(NOT_AN_ADDRESS),
        (_, None) => Err(NO_REPOSITORY),
    };
    Some(page)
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
    use crate::projects::Checkout;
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
        // What a browser shows on any page of a repository.
        let page = Ok(("https://github.com/acme/shop".to_owned(), "shop".to_owned()));
        for pasted in [
            "https://github.com/acme/shop",
            "https://github.com/acme/shop/",
            "https://github.com/acme/shop/tree/main/x",
            "https://github.com/acme/shop/pull/214/files?w=1#diff-1",
            "https://github.com/acme/shop?tab=readme-ov-file#readme",
            "https://GitHub.com/acme/shop#readme",
            "https://www.github.com/acme/shop/issues",
            "github.com/acme/shop",
            "github.com/acme/shop/tree/main",
        ] {
            assert_eq!(of(pasted), page, "{pasted}");
        }
        // An address whose name no folder can have still clones: the user names the folder.
        same("https://example.test/acme/con.git", "");

        for bad in [
            "",
            "-x",
            "--upload-pack=calc",
            "shop",
            "ext::sh -c calc",
            "ext::sh",
            "http://example.test/acme/shop",
            "git://example.test/acme/shop",
            "a/b/c",
            "https://example.test",
            "https://example.test/",
            "https://-oProxyCommand=calc/acme/shop",
            "https://example.test:x/acme/shop",
            "https://example.test/acme/shop?token=abc",
            "https://github.com/acme/-shop",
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
        for page in [
            "https://github.com/",
            "https://github.com/acme",
            "https://github.com/acme?tab=repositories",
            "https://github.com/orgs/acme/repositories?q=x",
            "github.com/acme",
        ] {
            assert_eq!(of(page), Err(NO_REPOSITORY), "{page}");
        }
        for folder in ["file:///tmp/shop", "/tmp/shop", "~/shop", "C:\\code\\shop", "../shop"] {
            assert_eq!(of(folder), Err(A_FOLDER), "{folder}");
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
        let dirs = [
            "home/code/tools/.git",
            "home/code/tools/vendor/lib/.git",
            "home/.cache/x/.git",
            "shop/.git",
            "shop/api",
            "shop.fix",
            "api/.git",
            "Web/.git",
            "notes",
        ];
        for dir in dirs {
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
        let folder = |folder: &str, repo| Candidate { folder: at(folder), repo, added: false };
        let below = "home/code/tools";
        let new =
            [folder("notes", false), folder("api", true), folder("Web", true), folder(below, true)];
        assert_eq!(offered[..4], new);
        let there = Candidate { added: true, ..folder("shop", true) };
        assert_eq!(offered[4..], std::slice::from_ref(&there)[..]);

        let found = matching(&offered, "web", &at("home"), windows);
        assert_eq!(found.first(), Some(&folder("Web", true)));
        assert_eq!(matching(&offered, "", "", windows), new, "a project only by its name");
        assert_eq!(matching(&offered, "shop", &at("home"), windows).first(), Some(&there));
        assert_eq!(usual_folder(&at("home")), at("home/code"));
        assert_eq!(usual_folder(&at("notes")), at("notes"));
        assert_eq!(matching(&offered, "\u{1f980}", "", windows), []);
    }

    /// A link at `link` to the folder `target`: on Windows a junction, which needs no privilege.
    fn link(link: &Path, target: &Path) {
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("cmd");
            let made = cmd.args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    /// Where such a link leads is not looked at: it may be a share, and git is not asked there.
    #[test]
    fn a_git_folder_behind_a_link_is_no_repository() {
        let tmp = tempfile::tempdir().unwrap();
        // Joined part by part: `mklink` takes a `/` for an option.
        let at = |name: &str| name.split('/').fold(tmp.path().to_owned(), |at, part| at.join(part));
        for dir in ["real/.git", "home/code", "shop", "bare/refs", "objects"] {
            std::fs::create_dir_all(at(dir)).unwrap();
        }
        std::fs::write(at("bare/HEAD"), "ref: refs/heads/main\n").unwrap();
        for folder in ["shop", "home/code"] {
            link(&at(folder).join(".git"), &at("real/.git"));
        }
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        let home = text(at("home"));
        let offered = folder_candidates(&[text(at("shop"))], &[], &home, cfg!(windows));
        let shop = Candidate { folder: text(at("shop")), repo: false, added: false };
        assert_eq!(offered, [shop]);
        // It is there all the same, wherever it leads.
        assert!(own_git(&at("shop")).is_some_and(|git| git.is_symlink()));
        std::fs::remove_dir(at("real/.git")).unwrap();
        assert!(own_git(&at("shop")).is_some());
        assert!(own_git(&at("real")).is_none());

        link(&at("bare/objects"), &at("objects"));
        assert!(!has_no_files(&at("bare")));
        #[cfg(windows)]
        std::fs::remove_dir(at("bare/objects")).unwrap();
        #[cfg(unix)]
        std::fs::remove_file(at("bare/objects")).unwrap();
        std::fs::create_dir(at("bare/objects")).unwrap();
        assert!(has_no_files(&at("bare")));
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
