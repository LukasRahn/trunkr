//! What a diff is asked with, and what its answer is before it becomes rows
//! ([`trunkr_core::diff_lines`]).

use std::fs;
use std::path::Path;

use trunkr_core::diff_lines::{DiffLine, added_lines};
use trunkr_core::home::same_path;

/// In front of every diff. `--no-optional-locks`: no `index.lock`, which would race an agent's own
/// git in the worktree. The others keep a repository's config from starting a program, from
/// rewriting what is shown, or (`color.ui=always`) from hiding each `@@` behind an escape code.
/// The last two: a repository inside this one has a config of its own, so git must not look into
/// it, and a moved one shows as the one line it is.
pub const DIFF_ARGS: [&str; 7] = [
    "--no-optional-locks",
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--ignore-submodules=dirty",
    "--submodule=short",
];

/// A worktree's own git folder and the repository's. Absolute, or a main checkout would say
/// `.git`. Two lines or nothing: a git before 2.31 echoes the option it does not know.
pub const GIT_DIRS_ARGS: [&str; 4] =
    ["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"];

/// Whether `git_dir` is `<common>/worktrees/<name>`, where git itself keeps a linked worktree's
/// files. A `.git` file can name any folder, and with `extensions.worktreeConfig` on, a
/// `config.worktree` there is read, however right its `commondir` is. Compared as the system
/// compares names: this decides about trust, so a folder that differs only in case is another one
/// where it can be.
pub fn is_linked_git_dir(git_dir: &str, common: &str) -> bool {
    let parent = git_dir.trim_end_matches('/').rsplit_once('/').map(|(parent, _)| parent);
    let worktrees = format!("{}/worktrees", common.trim_end_matches('/'));
    parent.is_some_and(|parent| same_path(parent, &worktrees, cfg!(windows)))
}

/// Above this a diff is not shown ([`crate::run::FILE`] keeps no more).
pub const MAX_DIFF_BYTES: usize = crate::run::FILE.max_out;

/// Whether `text` is a full commit id, as git prints it (SHA-1 or SHA-256). Anything else in front
/// of `--` could be read as an option or a ref.
pub fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// git's own line for a file it will not diff. At column 0: every line of a real diff has a marker.
pub fn is_binary_diff(diff: &str) -> bool {
    diff.lines().any(|l| l.starts_with("Binary files ") && l.ends_with(" differ"))
}

/// A file git does not track yet as all-added rows; `Err` says in a few words why there are none.
/// Only a plain file: a link in an agent's worktree may point anywhere, and this would show what it
/// points at.
pub fn untracked_lines(root: &str, file: &str) -> Result<Vec<DiffLine>, &'static str> {
    let path = Path::new(root).join(file);
    let unreadable = |_| "Could not read this file";
    let meta = fs::symlink_metadata(&path).map_err(unreadable)?;
    // The real path too: a folder on the way may have become a link since the list was read.
    let inside = fs::canonicalize(&path).map_err(unreadable)?;
    if !meta.is_file() || !inside.starts_with(fs::canonicalize(root).map_err(unreadable)?) {
        return Err("Not a plain file");
    }
    if meta.len() > MAX_DIFF_BYTES as u64 {
        return Err("Too large to show");
    }
    let bytes = fs::read(&path).map_err(unreadable)?;
    if bytes.contains(&0) {
        return Err("Binary file");
    }
    Ok(added_lines(&String::from_utf8_lossy(&bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_full_id_is_a_commit() {
        assert!(is_object_id(&"a".repeat(40)));
        assert!(is_object_id(&"f".repeat(64)));
        for no in ["", "HEAD", "--output=x", &"a".repeat(39), &"g".repeat(40)] {
            assert!(!is_object_id(no), "{no}");
        }
    }

    #[test]
    fn a_linked_worktree_keeps_its_git_folder_in_the_repository() {
        assert!(is_linked_git_dir("/r/.git/worktrees/x", "/r/.git"));
        assert!(is_linked_git_dir("/r/.git/worktrees/x/", "/r/.git/"));
        for no in ["/r/.git", "/w/x/G", "/r/.git/worktrees/x/y", "/other/.git/worktrees/x", "x"] {
            assert!(!is_linked_git_dir(no, "/r/.git"), "{no}");
        }
        let shouted = is_linked_git_dir("C:/R/.git/worktrees/x", "c:\\r\\.git");
        assert_eq!(
            shouted,
            cfg!(windows),
            "case and separators count where the system has them count"
        );
    }

    #[test]
    fn only_git_own_line_says_binary() {
        assert!(is_binary_diff("diff --git a/x b/x\nBinary files a/x and b/x differ\n"));
        assert!(!is_binary_diff("@@ -1 +1 @@\n+Binary files a/x and b/x differ\n"));
    }

    #[test]
    fn a_new_file_reads_as_added_and_only_a_plain_text_file_reads_at_all() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub").join("new.txt"), "a\nb\n").unwrap();
        fs::write(root.join("bin.dat"), [b'a', 0, b'b']).unwrap();
        fs::write(root.join("big.txt"), "x\n".repeat(MAX_DIFF_BYTES)).unwrap();
        fs::write(tmp.path().join("outside.txt"), "secret\n").unwrap();
        let read = |file: &str| {
            let rows = untracked_lines(root.to_str().unwrap(), file)?;
            Ok(rows.into_iter().map(|row| row.text).collect::<Vec<_>>())
        };
        assert_eq!(read("sub/new.txt"), Ok(vec!["+a".to_owned(), "+b".to_owned()]));
        assert_eq!(read("bin.dat"), Err("Binary file"));
        assert_eq!(read("big.txt"), Err("Too large to show"));
        assert_eq!(read("sub"), Err("Not a plain file"));
        assert_eq!(read("../outside.txt"), Err("Not a plain file"));
        assert_eq!(read("gone.txt"), Err("Could not read this file"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(tmp.path().join("outside.txt"), root.join("link")).unwrap();
            assert_eq!(read("link"), Err("Not a plain file"));
            std::os::unix::fs::symlink(tmp.path(), root.join("dir")).unwrap();
            assert_eq!(read("dir/outside.txt"), Err("Not a plain file"));
        }
    }
}
