//! What git says of the rows of a folder's tree: a file that is new, changed or in conflict, the
//! folders above one, and what git ignores.
//!
//! One status, which looks into no new folder and no ignored one: a row in either is as its folder.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use trunkr_core::home::same_path;

use crate::changes::{Changes, EntryKind, STATUS, parse};
use crate::preflight::real;
use crate::run::{Call, SCAN, Watch};
use crate::service::{Disk, Git, RepoAt, failure, not_run};
use crate::status::RepoStatus;

/// The most ignored rows that are kept.
const MAX_IGNORED: usize = 20_000;

/// What stands beside a row. The greatest of what is in a folder is the folder's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mark {
    New,
    Renamed,
    Changed,
    Conflict,
}

/// The marks of a checkout's rows, by their path from the folder the tree shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    files: HashMap<String, Mark>,
    folders: HashMap<String, Mark>,
    /// New folders, whose rows are new with them.
    new: HashSet<String>,
    ignored: HashSet<String>,
    /// All of the tree lies in a new folder.
    all_new: bool,
}

/// One look at a checkout.
#[derive(Debug)]
pub struct Look {
    pub marks: Marks,
    pub status: RepoStatus,
}

impl Marks {
    /// `below`: the tree's folder from the checkout's root, empty for the root itself.
    fn of(changes: &Changes, ignored: Vec<String>, below: &str) -> Marks {
        let mut marks = Marks::default();
        // A path from the root as one from the tree's folder.
        let own = |path: &str| -> Option<String> {
            let path = path.trim_end_matches('/');
            match below {
                "" => Some(path.to_owned()),
                _ => path.strip_prefix(below)?.strip_prefix('/').map(str::to_owned),
            }
        };
        for entry in &changes.entries {
            let whole = matches!(entry.kind, EntryKind::Folder | EntryKind::Repository);
            if whole && (format!("{below}/")).starts_with(&entry.path) {
                marks.all_new = true;
                continue;
            }
            let mark = match (entry.index, entry.tree) {
                _ if entry.conflict.is_some() => Mark::Conflict,
                ('?' | 'A' | 'C', _) => Mark::New,
                ('R', _) | (_, 'R') => Mark::Renamed,
                _ => Mark::Changed,
            };
            if let Some(path) = own(&entry.path) {
                marks.above(&path, mark);
                if whole {
                    marks.folders.insert(path.clone(), mark);
                    marks.new.insert(path);
                } else {
                    marks.files.insert(path, mark);
                }
            }
            // The folder a file was taken out of changed too.
            if let Some(from) = entry.from.as_deref().and_then(own) {
                marks.above(&from, Mark::Changed);
            }
        }
        // Where all of the tree is ignored, no row says so.
        marks.ignored = ignored.iter().filter_map(|path| own(path)).collect();
        marks
    }

    /// Marks each folder above `path`.
    fn above(&mut self, path: &str, mark: Mark) {
        for (at, _) in path.match_indices('/') {
            let folder = self.folders.entry(path[..at].to_owned()).or_insert(mark);
            *folder = mark.max(*folder);
        }
    }

    /// The mark of the file or folder `path`.
    pub fn of_row(&self, path: &str, folder: bool) -> Option<Mark> {
        let own = if folder { &self.folders } else { &self.files };
        let new = || self.all_new || is_in(&self.new, path);
        own.get(path).copied().or_else(|| new().then_some(Mark::New))
    }

    /// Whether git leaves `path` out.
    pub fn is_ignored(&self, path: &str) -> bool {
        self.ignored.contains(path) || is_in(&self.ignored, path)
    }
}

/// Whether `path` lies in one of `folders`.
fn is_in(folders: &HashSet<String>, path: &str) -> bool {
    !folders.is_empty() && path.match_indices('/').any(|(at, _)| folders.contains(&path[..at]))
}

/// The ignored paths of a status; a folder's ends in `/`.
fn ignored(raw: &str) -> Vec<String> {
    let mut fields = raw[..raw.rfind('\0').map_or(0, |end| end + 1)].split_terminator('\0');
    let mut found = Vec::new();
    while let Some(record) = fields.next() {
        if record.starts_with("2 ") {
            // An old name is no record of its own.
            fields.next();
        } else if let Some(path) = record.strip_prefix("! ") {
            found.push(path.to_owned());
        }
    }
    found.truncate(MAX_IGNORED);
    found
}

/// `folder` from the checkout's root, with `/` between its parts. `None`: it is not in it.
fn below(at: &RepoAt, folder: &str) -> Option<String> {
    let windows = cfg!(windows) && at.disk == Disk::Here;
    let from = |folder: &str| {
        let folder = if windows { folder.replace('\\', "/") } else { folder.to_owned() };
        let folder = folder.trim_end_matches('/');
        let root = at.root.trim_end_matches('/');
        if same_path(folder, root, windows) {
            return Some(String::new());
        }
        let (above, rest) = (folder.get(..root.len())?, folder.get(root.len()..)?);
        let rest = rest.strip_prefix('/')?;
        same_path(above, root, windows).then(|| rest.to_owned())
    };
    // git names the folder with its links resolved.
    let linked = || (at.disk == Disk::Here).then(|| real(Path::new(folder)));
    from(folder).or_else(|| from(&linked()?.to_string_lossy()))
}

impl Git {
    /// What the tree of `folder`, in the checkout `at`, shows beside its rows.
    pub fn tree_marks(&self, at: &RepoAt, folder: &str, watch: &Watch) -> Result<Look, String> {
        self.gate(&at.root)?;
        let below = below(at, folder).ok_or("It is outside the repository")?;
        let looks = ["--untracked-files=normal", "--ignored=matching"];
        let args: Vec<&str> = STATUS.into_iter().chain(looks).collect();
        let call = Call { watch: Some(watch), ..Call::new(&args, &at.root, &SCAN) };
        let out = self.run(&call).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git status failed"));
        }
        let changes = parse(&out.stdout);
        let marks = Marks::of(&changes, ignored(&out.stdout), &below);
        Ok(Look { marks, status: changes.status })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "1111111111111111111111111111111111111111";

    fn marks(records: &[&str], below: &str) -> Marks {
        let raw: String = records.iter().map(|record| format!("{record}\0")).collect();
        Marks::of(&parse(&raw), ignored(&raw), below)
    }

    fn some() -> Vec<String> {
        let changed = |xy: &str, path: &str| format!("1 {xy} N... 1 1 1 aaa {ID} {path}");
        vec![
            "# branch.head main".into(),
            changed(".M", "app/src/a.rs"),
            changed("A.", "app/src/new.rs"),
            changed(".D", "app/old/gone.rs"),
            format!("2 R. N... 1 1 1 aaa {ID} R100 app/to.rs"),
            // An old name that reads like a record.
            "! from/x.rs".into(),
            "u UU N... 1 1 1 1 aaa bbb ccc lib/both.rs".into(),
            "? docs/".into(),
            "? notes.txt".into(),
            "! node_modules/".into(),
            "! app/src/a.log".into(),
        ]
    }

    #[test]
    fn each_row_has_its_own_mark_and_a_folder_the_greatest() {
        let some = some();
        let records: Vec<&str> = some.iter().map(String::as_str).collect();
        let found = marks(&records, "");
        let file = |path: &str| found.of_row(path, false);
        assert_eq!(file("app/src/a.rs"), Some(Mark::Changed));
        assert_eq!(file("app/src/new.rs"), Some(Mark::New));
        assert_eq!(file("app/to.rs"), Some(Mark::Renamed));
        assert_eq!(file("lib/both.rs"), Some(Mark::Conflict));
        assert_eq!(file("notes.txt"), Some(Mark::New));
        assert_eq!(file("docs/deep/x.md"), Some(Mark::New), "all of a new folder is");
        assert_eq!(file("app/src/other.rs"), None);
        let folder = |path: &str| found.of_row(path, true);
        assert_eq!(folder("app"), Some(Mark::Changed));
        assert_eq!(folder("app/src"), Some(Mark::Changed));
        assert_eq!(folder("app/old"), Some(Mark::Changed), "one is gone from it");
        assert_eq!(folder("lib"), Some(Mark::Conflict));
        assert_eq!(folder("docs"), Some(Mark::New));
        assert_eq!(folder("node_modules"), None);
        assert!(found.is_ignored("node_modules") && found.is_ignored("node_modules/a/b.js"));
        assert!(found.is_ignored("app/src/a.log") && !found.is_ignored("app/src"));
        assert!(!found.is_ignored("from/x.rs"));
    }

    #[test]
    fn a_tree_that_begins_inside_the_checkout_has_its_own_paths() {
        let some = some();
        let records: Vec<&str> = some.iter().map(String::as_str).collect();
        let found = marks(&records, "app");
        assert_eq!(found.of_row("src/a.rs", false), Some(Mark::Changed));
        assert_eq!(found.of_row("src", true), Some(Mark::Changed));
        assert!(found.is_ignored("src/a.log"));
        assert_eq!(found.of_row("notes.txt", false), None);
        let new = marks(&["? docs/"], "docs/deep");
        assert_eq!(new.of_row("x.md", false), Some(Mark::New));
        let ignored = marks(&["! node_modules/"], "node_modules/a");
        assert!(!ignored.is_ignored("b.js"), "all of it is: no row says so");
    }

    #[test]
    fn the_trees_folder_is_found_from_the_checkouts_root() {
        let at = |root: &str| RepoAt {
            root: root.into(),
            git_dir: format!("{root}/.git").into(),
            common_dir: format!("{root}/.git").into(),
            disk: Disk::Server("s".into()),
        };
        assert_eq!(below(&at("/srv/shop"), "/srv/shop"), Some(String::new()));
        assert_eq!(below(&at("/srv/shop"), "/srv/shop/a/b/"), Some("a/b".into()));
        assert_eq!(below(&at("/srv/shop"), "/srv/shopping"), None);
        assert_eq!(below(&at("/srv/shop"), "/srv"), None);
    }
}
