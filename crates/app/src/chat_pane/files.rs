//! The files and folders of the agent's folder, for `@` in a message: walked once, off the UI's
//! thread, when the first `@` is typed. Names only, and only so many.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::{AppContext, Context, Task};
use trunkr_core::file_walk::{self, Until};

use super::ChatView;

/// How many names, and how long it may take.
const MOST: usize = 20_000;
const TIME: Duration = Duration::from_secs(20);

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

/// What is under `folder`, `a/b.rs` for a file and `a/` for a folder, the nearest first.
fn walk(folder: &Path) -> Vec<String> {
    file_walk::walk(folder, &Until { most: MOST, time: TIME, stop: &|| false }).paths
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
    use super::best;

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
}
