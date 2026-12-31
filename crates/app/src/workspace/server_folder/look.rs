//! What is at a path on a server, before it becomes a project: the folder as the server itself names
//! it, and whether git has a repository there. Nothing of the repository is asked but its root; its
//! branch is read as the plain text it is.

use trunkr_core::server_place::ServerPlace;
use trunkr_core::sftp::{Kind, visible_name};
use trunkr_git::service::{Git, NoRoot};
use trunkr_sftp::fs::{Fs, RemoteFs};
use trunkr_sftp::{Error, ErrorKind};

/// The most of a file of git's own that is read: a line.
const LINE: u64 = 4096;

/// A folder on a server that can be a project.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::workspace) struct Found {
    pub place: ServerPlace,
    /// What it is, on one line, and more of it on hover.
    pub says: String,
    pub tip: Option<&'static str>,
    /// It is a repository the user has not vouched for.
    pub untrusted: bool,
    /// The folder of the repository it is only a part or a worktree of.
    pub whole: Option<ServerPlace>,
}

/// Why it can be none.
#[derive(Debug, PartialEq)]
pub(super) enum No {
    Bad(String),
    /// The connection is gone.
    Lost,
}

impl From<Error> for No {
    fn from(e: Error) -> No {
        match e.kind {
            ErrorKind::Disconnected => No::Lost,
            ErrorKind::NotFound => No::Bad(GONE.into()),
            ErrorKind::Permission => No::Bad("Not allowed to open it".into()),
            _ => No::Bad(visible_name(e.message.lines().next().unwrap_or_default())),
        }
    }
}

const GONE: &str = "No such folder";
const NO_WORKTREES: &str = "The project is one row, without worktrees";

/// `typed` as SFTP takes it: it knows no `~`, and begins a path without a `/` in the home folder.
fn sent(typed: &str) -> &str {
    match typed.strip_prefix('~') {
        Some("") => ".",
        Some(rest) if rest.starts_with('/') => match rest.trim_start_matches('/') {
            "" => ".",
            rest => rest,
        },
        _ => typed,
    }
}

/// The folder `typed` on the server of `profile`, whose files `fs` has and whose git `git` is.
pub(super) fn look_there(
    fs: &RemoteFs,
    git: &Git,
    profile: &str,
    typed: &str,
) -> Result<Found, No> {
    let real = fs.session().realpath(sent(typed))?;
    // Some servers name a folder that is not there all the same.
    match fs.stat(&real)? {
        None => return Err(No::Bad(GONE.into())),
        Some(stat) if stat.kind != Kind::Dir => return Err(No::Bad("This is a file".into())),
        Some(_) => {}
    }
    let place = ServerPlace::new(profile, &real);
    let place = place.ok_or_else(|| No::Bad("A folder of this name cannot be used".into()))?;
    if fs.home().is_ok_and(|home| home == real) {
        return Err(No::Bad("The home folder cannot be a project".into()));
    }
    fs.list(&real, 1)?;
    let plain = |says: &str| Found {
        place: place.clone(),
        says: says.to_owned(),
        tip: None,
        untrusted: false,
        whole: None,
    };
    let without_git = |says| Found { tip: Some(NO_WORKTREES), ..plain(says) };
    let root = match git.resolve_root(&real) {
        Ok(root) => root,
        Err(NoRoot::NoFolder) => return Err(No::Bad(GONE.into())),
        Err(NoRoot::NotRepo) => return Ok(without_git("No git here")),
        Err(NoRoot::Bare) => return Ok(without_git("A repository without files")),
        Err(NoRoot::NoGit) => return Ok(without_git("No git on the server")),
        Err(why) => {
            return Ok(plain(why.message()));
        }
    };
    let main = repository_of(fs, &root).unwrap_or_else(|| root.clone());
    let whole = (main != real).then(|| place.at(&main)).flatten();
    let is_root = root == real;
    let branch = branch_of(fs, &root).map(|branch| format!(" \u{b7} {}", visible_name(&branch)));
    let branch = branch.unwrap_or_default();
    let says = match &whole {
        None => format!("git repository{branch}"),
        Some(_) if is_root => format!("Worktree of {}{branch}", last_name(&main)),
        Some(_) => format!("Part of the repository {}", last_name(&main)),
    };
    let untrusted = is_root && !git.is_trusted(&root);
    Ok(Found { place, says, tip: None, untrusted, whole })
}

fn last_name(folder: &str) -> String {
    visible_name(folder.trim_end_matches('/').rsplit('/').next().unwrap_or(folder))
}

/// The first line of the small file at `path`; of nothing else, so that no pipe and no link of a
/// repository holds up the connection.
fn first_line(fs: &RemoteFs, path: &str) -> Option<String> {
    let stat = fs.lstat(path).ok()??;
    if stat.kind != Kind::File || stat.size > LINE {
        return None;
    }
    let chunk = fs.open_read(path).ok()?.next_chunk().ok()??;
    Some(String::from_utf8(chunk).ok()?.lines().next()?.trim().to_owned())
}

/// The folder of the repository that the checkout in `root` is a worktree of.
fn repository_of(fs: &RemoteFs, root: &str) -> Option<String> {
    let line = first_line(fs, &fs.join(root, ".git"))?;
    let dir = line.strip_prefix("gitdir:")?.trim();
    let dir = if dir.starts_with('/') { dir.to_owned() } else { fs.join(root, dir) };
    let dir = fs.normalize(&dir);
    let (main, name) = dir.rsplit_once("/.git/worktrees/")?;
    let known = !main.is_empty() && !name.contains('/');
    let is_dir = |path: &str| fs.stat(path).ok().flatten().is_some_and(|s| s.kind == Kind::Dir);
    (known && is_dir(&fs.join(main, ".git"))).then(|| main.to_owned())
}

/// The branch the checkout in `root` is on, or the beginning of its commit.
fn branch_of(fs: &RemoteFs, root: &str) -> Option<String> {
    let git = fs.join(root, ".git");
    let dir = match first_line(fs, &git) {
        Some(line) => fs.normalize(&fs.join(root, line.strip_prefix("gitdir:")?.trim())),
        None => git,
    };
    let head = first_line(fs, &fs.join(&dir, "HEAD"))?;
    match head.strip_prefix("ref: refs/heads/") {
        Some(branch) => Some(branch.to_owned()),
        None => {
            let is_id = head.len() >= 40 && head.bytes().all(|b| b.is_ascii_hexdigit());
            is_id.then(|| head[..7].to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_home_folder_is_where_sftp_begins() {
        let all = [("~", "."), ("~/", "."), ("~/work", "work"), ("~//work", "work")];
        for (typed, path) in all {
            assert_eq!(sent(typed), path);
        }
        for same in ["/srv/api", "work/api", "~me/x", "."] {
            assert_eq!(sent(same), same);
        }
    }
}
