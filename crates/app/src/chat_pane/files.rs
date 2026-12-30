//! The files and folders of the agent's folder, for `@` in a message: walked once, off the UI's
//! thread, when the first `@` is typed. Names only, and only so many.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{AppContext, Context, Task};

use super::ChatView;

const MOST: usize = 20_000;
const DEEPEST: usize = 24;
/// Folders nobody means with an `@`: what tools make, fetch and keep for themselves. Any other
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

pub(super) struct Files {
    folder: PathBuf,
    list: Option<Rc<Vec<String>>>,
    walk: Option<Task<()>>,
}

impl Files {
    pub(super) fn of(folder: PathBuf) -> Files {
        Files { folder, list: None, walk: None }
    }

    /// What fits `find`, the best first; `None` while it is being read.
    pub(super) fn matching(&self, find: &str, most: usize) -> Option<Vec<String>> {
        Some(best(self.list.as_ref()?, find, most))
    }
}

impl ChatView {
    /// Reads the folder's files, once.
    pub(super) fn walk_files(&mut self, cx: &mut Context<Self>) {
        if self.files.list.is_some() || self.files.walk.is_some() {
            return;
        }
        let folder = self.files.folder.clone();
        let walk = cx.background_spawn(async move { walk(&folder) });
        self.files.walk = Some(cx.spawn(async move |this, cx| {
            let list = walk.await;
            let _ = this.update(cx, |this, cx| {
                this.files.list = Some(Rc::new(list));
                this.typed(cx);
            });
        }));
    }

    /// The next `@` looks at the folder again: the agent made or removed files.
    pub(super) fn forget_files(&mut self) {
        self.files.list = None;
        self.files.walk = None;
    }
}

/// What is under `folder`, `a/b.rs` for a file and `a/` for a folder, the nearest first; no link is
/// followed.
fn walk(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut level = vec![(folder.to_path_buf(), String::new())];
    for _ in 0..DEEPEST {
        let mut next = Vec::new();
        for (dir, at) in level {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string())
                else {
                    continue;
                };
                if kind.is_dir() {
                    let path = format!("{at}{name}");
                    if PASSED.contains(&name.as_str()) || path == WORKTREES {
                        continue;
                    }
                    found.push(format!("{path}/"));
                    next.push((entry.path(), format!("{path}/")));
                } else if kind.is_file() {
                    found.push(format!("{at}{name}"));
                }
                if found.len() >= MOST {
                    return found;
                }
            }
        }
        if next.is_empty() {
            break;
        }
        level = next;
    }
    found
}

/// A name that begins with `find` before one that holds it, before a path that does, before one
/// that has its letters in order; the shorter first. With a `/` in it `find` is a path, and what
/// begins with that goes first. Where nothing tells them apart (nothing typed yet, or a folder just
/// gone into) the nearest goes first, the folders before the files.
fn best(list: &[String], find: &str, most: usize) -> Vec<String> {
    let find = find.to_lowercase().replace('\\', "/");
    let looks_in = find.is_empty() || find.ends_with('/');
    let mut hits: Vec<(u8, usize, &String)> = list
        .iter()
        .filter_map(|path| {
            let low = path.to_lowercase();
            if looks_in {
                let rest = low.strip_prefix(&find).filter(|rest| !rest.is_empty());
                if let Some(rest) = rest {
                    let deep = rest.trim_end_matches('/').matches('/').count();
                    return Some((0, 2 * deep + usize::from(!low.ends_with('/')), path));
                }
            }
            let bare = low.trim_end_matches('/');
            let name = bare.rsplit('/').next().unwrap_or(bare);
            let rank = if name.starts_with(&find) || find.contains('/') && low.starts_with(&find) {
                0
            } else if name.contains(&find) {
                1
            } else if low.contains(&find) {
                2
            } else {
                let mut letters = low.chars();
                find.chars().all(|c| letters.any(|l| l == c)).then_some(3)?
            };
            Some((rank, path.len(), path))
        })
        .collect();
    hits.sort_unstable();
    hits.into_iter().take(most).map(|(_, _, path)| path.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::{best, walk};

    #[test]
    fn a_name_goes_before_a_path() {
        let list: Vec<String> =
            ["src/main_loop/a.rs", "src/domain.rs", "main.rs", "m/a/i/n"].map(String::from).into();
        assert_eq!(
            best(&list, "main", 9),
            ["main.rs", "src/domain.rs", "src/main_loop/a.rs", "m/a/i/n"]
        );
        assert_eq!(best(&list, "zz", 9), [""; 0]);
    }

    /// WHEN nothing is typed, or a folder was gone into, THEN what lies nearest stands first, and
    /// the folders before the files.
    #[test]
    fn the_nearest_goes_first() {
        let list: Vec<String> =
            [".github/", "a.rs", "src/", ".github/ci.yml", "src/z/", "src/b.rs", "src/z/a.rs"]
                .map(String::from)
                .into();
        assert_eq!(best(&list, "", 3), [".github/", "src/", "a.rs"]);
        assert_eq!(best(&list, "src/", 9), ["src/z/", "src/b.rs", "src/z/a.rs", "src/"]);
        assert_eq!(best(&list, "src/b", 9)[0], "src/b.rs");
        assert_eq!(best(&list, "git", 9), [".github/", ".github/ci.yml"]);
    }

    #[test]
    fn a_walk_passes_what_nobody_means() {
        let dir = tempfile::tempdir().unwrap();
        let paths = [
            "src/a.rs",
            ".git/config",
            ".github/ci.yml",
            ".claude/worktrees/a/b.rs",
            "node_modules/x/y.js",
            "b.txt",
        ];
        for path in paths {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let mut found = walk(dir.path());
        found.sort_unstable();
        let own = [".claude/", ".github/", ".github/ci.yml", "b.txt", "src/", "src/a.rs"];
        assert_eq!(found, own);
    }
}
