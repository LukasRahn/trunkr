//! What lies under a folder, by a walk of the disk, for where git is not asked: names only, the
//! nearest first, no link followed, and only so many, so deep and so long.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const DEEPEST: usize = 24;
/// Folders nobody looks for a file in: what tools make, fetch and keep for themselves. Any other
/// that begins with a dot is one of the project's own.
const PASSED: [&str; 31] = [
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    "vendor",
    "__pycache__",
    "venv",
    ".git",
    ".hg",
    ".svn",
    ".jj",
    ".venv",
    ".next",
    ".nuxt",
    ".cache",
    ".turbo",
    ".gradle",
    ".tox",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".yarn",
    ".pnpm-store",
    ".terraform",
    ".parcel-cache",
    ".svelte-kit",
    ".angular",
    ".worktrees",
    ".idea",
    ".vs",
];
/// Whole projects of their own, in the folder of this one.
const WORKTREES: &str = ".claude/worktrees";

/// Where a walk ends at the latest.
pub struct Until<'a> {
    pub most: usize,
    pub time: Duration,
    /// Whoever asked wants it no more.
    pub stop: &'a (dyn Fn() -> bool + Sync),
}

/// What a walk found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Walked {
    /// From the folder, `/` between the parts, a folder's with one at its end; the nearest first.
    pub paths: Vec<String>,
    /// There is more: it ended before its time.
    pub cut: bool,
}

/// One entry of a folder.
pub struct Found {
    pub name: String,
    pub dir: bool,
}

/// Whether a walk leaves out `path`. In a worktree `.git` is a file that names git's folder.
fn is_passed(path: &str, name: &str, dir: bool) -> bool {
    if dir { PASSED.contains(&name) || path == WORKTREES } else { name == ".git" }
}

/// What is under `folder` on this disk, its folders too.
pub fn walk(folder: &Path, until: &Until) -> Walked {
    let read = |at: &str| {
        let dir = if at.is_empty() { PathBuf::from(folder) } else { folder.join(at) };
        let entries = std::fs::read_dir(dir).ok()?.flatten();
        let entry = |entry: std::fs::DirEntry| {
            let (kind, name) = (entry.file_type().ok()?, entry.file_name().into_string().ok()?);
            (kind.is_dir() || kind.is_file()).then(|| Found { name, dir: kind.is_dir() })
        };
        Some(entries.filter_map(entry).collect())
    };
    walk_with(read, until)
}

/// [`walk`] over `read`, which lists one folder by its path (`""`: the first); `None`: it cannot.
pub fn walk_with(read: impl Fn(&str) -> Option<Vec<Found>>, until: &Until) -> Walked {
    let ends = Instant::now() + until.time;
    let mut paths = Vec::new();
    let mut level = vec![String::new()];
    for _ in 0..DEEPEST {
        let mut next = Vec::new();
        for at in level {
            if (until.stop)() || Instant::now() >= ends {
                return Walked { paths, cut: true };
            }
            for Found { name, dir } in read(at.trim_end_matches('/')).unwrap_or_default() {
                if paths.len() >= until.most {
                    return Walked { paths, cut: true };
                }
                let path = format!("{at}{name}");
                if is_passed(&path, &name, dir) {
                    continue;
                }
                if dir {
                    next.push(format!("{path}/"));
                    paths.push(format!("{path}/"));
                } else {
                    paths.push(path);
                }
            }
        }
        if next.is_empty() {
            return Walked { paths, cut: false };
        }
        level = next;
    }
    Walked { paths, cut: true }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let paths = [
            "src/a.rs",
            ".git/config",
            ".github/ci.yml",
            ".claude/worktrees/a/b.rs",
            "node_modules/x/y.js",
            "b.txt",
            "lib/.git",
            "lib/out",
        ];
        for path in paths {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        dir
    }

    #[test]
    fn a_walk_passes_what_nobody_means() {
        let dir = project();
        let until = Until { most: 100, time: LONG, stop: &|| false };
        let Walked { mut paths, cut } = walk(dir.path(), &until);
        assert!(!cut);
        assert!(
            paths.iter().position(|p| p == "b.txt") < paths.iter().position(|p| p == "src/a.rs")
        );
        paths.sort_unstable();
        let own = [
            ".claude/",
            ".github/",
            ".github/ci.yml",
            "b.txt",
            "lib/",
            "lib/out",
            "src/",
            "src/a.rs",
        ];
        assert_eq!(paths, own);
    }

    #[test]
    fn a_walk_ends_at_its_bounds_and_says_so() {
        let dir = project();
        let few = walk(dir.path(), &Until { most: 2, time: LONG, stop: &|| false });
        assert_eq!((few.paths.len(), few.cut), (2, true));
        let late = walk(dir.path(), &Until { most: 100, time: Duration::ZERO, stop: &|| false });
        assert_eq!(late, Walked { paths: Vec::new(), cut: true });
        let given_up = walk(dir.path(), &Until { most: 100, time: LONG, stop: &|| true });
        assert_eq!(given_up, Walked { paths: Vec::new(), cut: true });
        // A folder that leads into itself ends too.
        let round = |_: &str| Some(vec![Found { name: "a".into(), dir: true }]);
        let round = walk_with(round, &Until { most: 1000, time: LONG, stop: &|| false });
        assert_eq!((round.paths.len(), round.cut), (DEEPEST, true));
    }
}
