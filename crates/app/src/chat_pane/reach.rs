//! Where a change really goes: an agent names a file, but the disk may lead from that name to another
//! place, and a file may stand there already of which nobody spoke. The question about a change says
//! so. This reads the disk, so it is nothing for the thread that draws.

use std::path::{Component, Path, PathBuf};

use trunkr_core::path_links::{is_network_path, is_under};

use trunkr_chat::changes::same_place;
use trunkr_chat::model::{Fate, FileChange};

/// At most this many links one after the other.
const MAX_LINKS: usize = 40;

/// What is to be said of a name beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Beyond {
    /// It stands behind a link, which leads to `to`; `None`: nobody knows where.
    Leads { name: String, to: Option<String> },
    /// A file stands there, and nothing of it stays.
    Replaces(String),
}

/// A name to look at.
#[derive(Clone, Debug)]
pub(super) struct Name {
    path: String,
    /// What is done goes through a link at its end, not to the link itself.
    follows: bool,
    /// Whatever stands there is gone afterwards.
    replaces: bool,
}

/// The names `changes` speak of.
pub(super) fn names(changes: &[FileChange]) -> Vec<Name> {
    let mut all = Vec::new();
    for c in changes {
        let stays = c.fate != Fate::Deleted && c.moved_to.is_none();
        let replaces = c.fate == Fate::Written && c.moved_to.is_none();
        all.push(Name { path: c.path.clone(), follows: stays, replaces });
        if let Some(to) = &c.moved_to {
            let replaces = !same_place(to, &c.path, None);
            all.push(Name { path: to.clone(), follows: true, replaces });
        }
    }
    all
}

/// What the disk says of `names`, seen from the folder `cwd`. A share is never asked: that would
/// sign in to its server.
pub(super) fn look(cwd: &str, names: &[Name]) -> Vec<Beyond> {
    let mut all = Vec::new();
    for name in names {
        let path = Path::new(cwd).join(&name.path);
        if !path.is_absolute() || is_network_path(&path.to_string_lossy()) {
            continue;
        }
        let end = match led(path.clone(), cwd, name.follows) {
            None => Some(path),
            Some(to) => {
                let (name, to) = (name.path.clone(), to);
                let said = to.as_ref().map(|to| to.to_string_lossy().into_owned());
                all.push(Beyond::Leads { name, to: said });
                to.filter(|to| !is_network_path(&to.to_string_lossy()))
            }
        };
        if name.replaces && end.is_some_and(|at| at.symlink_metadata().is_ok()) {
            all.push(Beyond::Replaces(name.path.clone()));
        }
    }
    all
}

/// Where `path` ends if there is a link on the way; within that `None`: nobody knows. How one comes
/// to the folder `cwd` itself is no news.
fn led(path: PathBuf, cwd: &str, follows: bool) -> Option<Option<PathBuf>> {
    let (mut at, mut links) = (path, 0);
    while let Some((link, rest)) = first_link(&at, cwd, follows) {
        links += 1;
        let Ok(to) = std::fs::read_link(&link).map(|to| tidy(&link.join("..").join(to).join(rest)))
        else {
            return Some(None);
        };
        if links > MAX_LINKS {
            return Some(None);
        }
        at = to;
        if is_network_path(&at.to_string_lossy()) {
            break;
        }
    }
    (links > 0).then_some(Some(at))
}

/// The first link in `path`, and what comes behind it.
fn first_link(path: &Path, cwd: &str, follows: bool) -> Option<(PathBuf, PathBuf)> {
    let up = path.components().any(|part| part == Component::ParentDir);
    let known = match !up && is_under(&path.to_string_lossy(), cwd) {
        true => Path::new(cwd).components().count(),
        false => 0,
    };
    let (mut at, mut parts) = (PathBuf::new(), path.components());
    for n in 0.. {
        at.push(parts.next()?);
        let rest = parts.as_path();
        if n < known || (!follows && rest.as_os_str().is_empty()) {
            continue;
        }
        // Where nothing is, nothing leads on.
        if at.symlink_metadata().ok()?.is_symlink() {
            return Some((at, rest.to_owned()));
        }
    }
    None
}

/// `path` without its `.` and `..`.
fn tidy(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => drop(out.pop()),
            part => out.push(part),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_chat::tool::{change, deleted, moved, written};

    /// `link` leads to the folder `target`. A junction on Windows: a symbolic link needs more rights
    /// there.
    fn link_dir(link: &Path, target: &Path) {
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("cmd");
            let made = cmd.args(["/c", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        #[cfg(not(windows))]
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    /// WHEN a name stands behind a link THEN the question says where it leads, and where a file is
    /// that would be gone it says that; a plain file, and a folder one only comes to by a link,
    /// is no news.
    #[test]
    fn a_link_and_a_file_in_the_way_are_told() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let plain = root.to_string_lossy().trim_start_matches(r"\\?\").to_owned();
        let root = PathBuf::from(plain);
        let (shop, other) = (root.join("shop"), root.join("other"));
        std::fs::create_dir_all(shop.join("src")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(shop.join("src").join("a.txt"), "a").unwrap();
        std::fs::write(other.join("kept.txt"), "kept").unwrap();
        link_dir(&shop.join("docs"), &other);
        link_dir(&root.join("way"), &shop);

        let says = |cwd: &Path, change: FileChange| {
            look(&cwd.to_string_lossy(), &names(std::slice::from_ref(&change)))
        };
        let text = |at: PathBuf| at.to_string_lossy().into_owned();
        let leads =
            |name: &str, to: PathBuf| Beyond::Leads { name: name.into(), to: Some(text(to)) };
        let slash = |name: &str| name.replace('/', std::path::MAIN_SEPARATOR_STR);

        let edit = |path: &str| change(path, Vec::new());
        assert_eq!(says(&shop, edit("src/a.txt")), []);
        assert_eq!(says(&shop, edit("src/new/b.txt")), []);
        let docs = slash("docs/new.txt");
        assert_eq!(says(&shop, edit(&docs)), [leads(&docs, other.join("new.txt"))]);
        let whole = text(shop.join("docs").join("new.txt"));
        assert_eq!(says(&shop, edit(&whole)), [leads(&whole, other.join("new.txt"))]);
        // The same from a folder that is a link itself: only what is behind it is told.
        let way = root.join("way");
        assert_eq!(says(&way, edit("src/a.txt")), []);
        assert_eq!(says(&way, edit(&docs)), [leads(&docs, other.join("new.txt"))]);

        assert_eq!(says(&shop, written("src/new.txt", "x")), []);
        let over = Beyond::Replaces("src/a.txt".into());
        assert_eq!(says(&shop, written("src/a.txt", "x")), [over]);
        let to = text(other.join("kept.txt"));
        let moves = |to: &str| moved(change("src/a.txt", Vec::new()), Some(to));
        assert_eq!(says(&shop, moves(&to)), [Beyond::Replaces(to.clone())]);
        assert_eq!(says(&shop, moves("src/c.txt")), []);
        // The link goes, not what it leads to.
        assert_eq!(says(&shop, deleted("docs", "")), []);
        let gone = slash("docs/kept.txt");
        assert_eq!(says(&shop, deleted(&gone, "")), [leads(&gone, other.join("kept.txt"))]);
    }

    #[test]
    fn a_share_is_not_looked_at() {
        let to = written(r"\\127.0.0.1\nobody\x", "x");
        assert_eq!(look("/demo", &names(&[to])), []);
    }
}
