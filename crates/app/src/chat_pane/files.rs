//! The files of the agent's folder, for `@` in a message: walked once, off the UI's thread, when
//! the first `@` is typed. Names only, and only so many.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{AppContext, Context, Task};

use super::ChatView;

const MOST: usize = 20_000;
const DEEPEST: usize = 24;
/// Folders nobody means with an `@`.
const PASSED: [&str; 8] =
    ["node_modules", "target", "dist", "build", "out", "vendor", "__pycache__", "venv"];

pub(super) struct Files {
    folder: PathBuf,
    list: Option<Rc<Vec<String>>>,
    walk: Option<Task<()>>,
}

impl Files {
    pub(super) fn of(folder: PathBuf) -> Files {
        Files { folder, list: None, walk: None }
    }

    /// The files that fit `find`, the best first; `None` while they are being read.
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

/// The files under `folder` as `a/b.rs`, those nearest first; no link is followed.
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
                    if !name.starts_with('.') && !PASSED.contains(&name.as_str()) {
                        next.push((entry.path(), format!("{at}{name}/")));
                    }
                } else if kind.is_file() {
                    found.push(format!("{at}{name}"));
                }
                if found.len() + next.len() >= MOST {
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
/// that has its letters in order; the shorter first.
fn best(list: &[String], find: &str, most: usize) -> Vec<String> {
    let find = find.to_lowercase().replace('\\', "/");
    let mut hits: Vec<(u8, usize, &String)> = list
        .iter()
        .filter_map(|path| {
            let low = path.to_lowercase();
            let name = low.rsplit('/').next().unwrap_or(&low);
            let rank = if name.starts_with(&find) {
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
        assert_eq!(best(&list, "", 1), ["m/a/i/n"]);
    }

    #[test]
    fn a_walk_passes_what_nobody_means() {
        let dir = tempfile::tempdir().unwrap();
        for path in ["src/a.rs", ".git/config", "node_modules/x/y.js", "b.txt"] {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        assert_eq!(walk(dir.path()), ["b.txt", "src/a.rs"]);
    }
}
