//! Whether a path leads through a link to a share, told without a step onto that share. Windows
//! answers the first look through a link to `\\server\share` with a connection there, which hands
//! that server the user's login ([`is_network_path`]), and a folder can hold such a link before
//! anybody trusted it. So each link on the way is read, and only its own text is judged.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Component, Path, PathBuf, Prefix};

use crate::path_links::is_network_path;

/// More links than this on one way lead nowhere (Windows follows 63).
const MAX_LINKS: usize = 63;

/// Whether `below`, a path in `folder`, is a link to a share or goes through one. `folder` has its
/// own links resolved: a relative link counts from where it really is. In a folder that is on a
/// server itself, that server's other shares are none: the login is there already. Never on another
/// system, where no path reaches the network.
pub fn leads_to_a_share(folder: &Path, below: &Path) -> bool {
    cfg!(windows) && crosses(folder, below, &|link| fs::read_link(link).ok())
}

/// [`leads_to_a_share`], with `read_link` answering where a link leads, `None` for no link.
fn crosses(folder: &Path, below: &Path, read_link: &dyn Fn(&Path) -> Option<PathBuf>) -> bool {
    let own = server_of(folder);
    let mut at = folder.to_path_buf();
    let mut left = steps(below);
    let mut links = 0;
    while let Some(step) = left.pop() {
        if step == ".." {
            at.pop();
            continue;
        }
        at.push(step);
        let Some(target) = read_link(&at) else { continue };
        links += 1;
        if links > MAX_LINKS || is_elsewhere(&target, own.as_deref()) {
            return true;
        }
        at.pop();
        let is_top = |c: &Component| matches!(c, Component::Prefix(_) | Component::RootDir);
        let top: PathBuf = target.components().take_while(is_top).collect();
        if !top.as_os_str().is_empty() {
            at.push(top);
        }
        left.extend(steps(&target));
    }
    false
}

/// The steps of `path` below its drive, the last one first.
fn steps(path: &Path) -> Vec<OsString> {
    let step = |c: Component| {
        matches!(c, Component::Normal(_) | Component::ParentDir).then(|| c.as_os_str().to_owned())
    };
    path.components().rev().filter_map(step).collect()
}

/// The server `folder` is on.
fn server_of(folder: &Path) -> Option<OsString> {
    let Some(Component::Prefix(prefix)) = folder.components().next() else { return None };
    match prefix.kind() {
        Prefix::UNC(server, _) | Prefix::VerbatimUNC(server, _) => Some(server.to_owned()),
        _ => None,
    }
}

/// Whether a link's own text `target` names something that is neither on this device nor on `own`.
fn is_elsewhere(target: &Path, own: Option<&OsStr>) -> bool {
    let Some(Component::Prefix(prefix)) = target.components().next() else {
        return is_network_path(&target.to_string_lossy());
    };
    match prefix.kind() {
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) => false,
        Prefix::UNC(server, _) | Prefix::VerbatimUNC(server, _) => {
            !own.is_some_and(|own| own.eq_ignore_ascii_case(server))
        }
        // A disk without a letter of its own, mounted in a folder.
        Prefix::Verbatim(name) => !name.to_string_lossy().starts_with("Volume{"),
        Prefix::DeviceNS(_) => true,
    }
}

// The paths are Windows'.
#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Whether `below` in `folder` leads to a share, where `links` are the links there are.
    fn leads(folder: &str, below: &str, links: &[(&str, &str)]) -> bool {
        let read_link = |at: &Path| {
            let link = links.iter().find(|(link, _)| Path::new(link) == at);
            link.map(|(_, target)| PathBuf::from(target))
        };
        crosses(Path::new(folder), Path::new(below), &read_link)
    }

    #[test]
    fn a_link_to_a_share_is_told_by_its_text() {
        let shares = [
            r"\\host\share",
            r"//host/share",
            r"\\host\share\deep\er",
            r"\\?\UNC\host\share",
            r"\??\UNC\host\share",
            r"\\.\UNC\host\share",
            r"\\?\GLOBALROOT\Device\Mup\host\share",
        ];
        for share in shares {
            let link = [(r"C:\ws\docs", share)];
            assert!(leads(r"C:\ws", "docs", &link), "{share}");
            assert!(leads(r"C:\ws", r"docs\a.txt", &link), "through {share}");
            assert!(!leads(r"C:\ws", "src", &link), "beside {share}");
        }
        let volume = r"\\?\Volume{b75e2c83-0000-0000-0000-602f00000000}\";
        for here in [r"C:\elsewhere", r"\\?\D:\x", "..", r"src\api", r"\data", volume] {
            assert!(!leads(r"C:\ws", r"docs\a.txt", &[(r"C:\ws\docs", here)]), "{here}");
        }
    }

    #[test]
    fn a_link_to_a_link_is_followed_by_its_text() {
        let share = r"\\host\share";
        // Relative to where the link is, from the drive's top, and by its whole path.
        for via in [r"..\out", r"\out", r"C:\out", r".\..\sub\..\out"] {
            let links = [(r"C:\ws\docs", via), (r"C:\out", share)];
            assert!(leads(r"C:\ws", r"docs\a.txt", &links), "{via}");
        }
        let links = [(r"C:\ws\docs", r"D:\a\b"), (r"D:\a", share)];
        assert!(leads(r"C:\ws", "docs", &links), "a link on the way to the target");
        // Round and round.
        assert!(leads(r"C:\ws", "a", &[(r"C:\ws\a", "b"), (r"C:\ws\b", "a")]));
    }

    #[test]
    fn a_folder_on_a_server_may_link_to_that_server() {
        let link = [(r"\\?\UNC\nas\work\docs", r"\\NAS\other\docs")];
        assert!(!leads(r"\\?\UNC\nas\work", "docs", &link));
        let link = [(r"\\?\UNC\nas\work\docs", r"\\host\other")];
        assert!(leads(r"\\?\UNC\nas\work", "docs", &link));
    }
}
