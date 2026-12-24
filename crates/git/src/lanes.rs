//! What a lane changed, as git's output reads (Electron's `taskChanges` and `diffFile`, with line
//! counts added). The calls themselves are `Git::lane_base`, `lane_changes` and `lane_diff`.

use crate::worktrees::same_path;

/// In front of a lane's diff. `--no-optional-locks`: no `index.lock`, which would race the agent's
/// own git in its worktree. The others keep a repository's config from starting a program, from
/// rewriting what is shown, or (`color.ui=always`) from hiding each `@@` behind an escape code.
/// The last two: a repository the agent added inside its lane has a config of its own, so git
/// must not look into it, and a gitlink shows as the one line it is.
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
/// `config.worktree` there is read, however right its `commondir` is.
pub fn is_linked_git_dir(git_dir: &str, common: &str) -> bool {
    let parent = git_dir.trim_end_matches('/').rsplit_once('/').map(|(parent, _)| parent);
    parent.is_some_and(|parent| same_path(parent, &format!("{common}/worktrees")))
}

/// Above this a diff is not shown (`MAX_DIFF_CHARS`).
pub const MAX_DIFF_BYTES: usize = 1024 * 1024;

/// One file a lane changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneFile {
    /// As git printed it, relative to the worktree.
    pub path: String,
    /// Lines added and removed; `None` for a binary file and one git does not track yet.
    pub lines: Option<(u32, u32)>,
    /// Not tracked yet: it has no diff, and counts as all new.
    pub untracked: bool,
}

/// `git diff --numstat -z --no-renames`, then `git ls-files --others -z`.
pub fn parse_changes(numstat: &str, others: &str) -> Vec<LaneFile> {
    let tracked = numstat.split('\0').filter_map(|record| {
        let mut parts = record.splitn(3, '\t');
        let (added, removed) = (parts.next()?, parts.next()?);
        let path = parts.next().filter(|p| !p.is_empty())?.to_owned();
        let lines = added.parse().ok().zip(removed.parse().ok());
        Some(LaneFile { path, lines, untracked: false })
    });
    let new = others.split('\0').filter(|p| !p.is_empty()).map(|path| LaneFile {
        path: path.to_owned(),
        lines: None,
        untracked: true,
    });
    tracked.chain(new).collect()
}

/// A lane's changes in one line: `3 files · +12 −4`.
pub fn change_summary(files: &[LaneFile]) -> String {
    let (added, removed) = files
        .iter()
        .filter_map(|file| file.lines)
        .fold((0u64, 0u64), |(added, removed), (more, fewer)| {
            (added + u64::from(more), removed + u64::from(fewer))
        });
    match files.len() {
        0 => "No changes".to_owned(),
        1 => format!("1 file \u{b7} +{added} \u{2212}{removed}"),
        n => format!("{n} files \u{b7} +{added} \u{2212}{removed}"),
    }
}

/// One file's counts in the list: `+3 −1`, `new`, `binary`.
pub fn file_counts(file: &LaneFile) -> String {
    match file.lines {
        _ if file.untracked => "new".to_owned(),
        Some((added, removed)) => format!("+{added} \u{2212}{removed}"),
        None => "binary".to_owned(),
    }
}

/// Whether `text` is a full commit id, as `merge-base` prints it (SHA-1 or SHA-256).
pub fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// git's own line for a file it will not diff. At column 0: every line of a real diff has a marker.
pub fn is_binary_diff(diff: &str) -> bool {
    diff.lines().any(|l| l.starts_with("Binary files ") && l.ends_with(" differ"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_paths_and_untracked_files_are_read_from_git() {
        let numstat = "3\t1\tsrc/a b.rs\0-\t-\tlogo.png\0";
        let files = parse_changes(numstat, "new.rs\0");
        assert_eq!(
            files,
            [
                LaneFile { path: "src/a b.rs".into(), lines: Some((3, 1)), untracked: false },
                LaneFile { path: "logo.png".into(), lines: None, untracked: false },
                LaneFile { path: "new.rs".into(), lines: None, untracked: true },
            ]
        );
        assert!(parse_changes("", "").is_empty());
    }

    #[test]
    fn a_name_with_a_tab_keeps_it() {
        assert_eq!(parse_changes("1\t2\ta\tb\0", "")[0].path, "a\tb");
    }

    #[test]
    fn the_summary_adds_up_what_has_lines() {
        let files = parse_changes("3\t1\ta\0-\t-\tb\0", "c\0");
        assert_eq!(change_summary(&files), "3 files \u{b7} +3 \u{2212}1");
        assert_eq!(change_summary(&files[..1]), "1 file \u{b7} +3 \u{2212}1");
        assert_eq!(change_summary(&[]), "No changes");
        let counts: Vec<String> = files.iter().map(file_counts).collect();
        assert_eq!(counts, ["+3 \u{2212}1", "binary", "new"]);
    }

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
        assert!(is_linked_git_dir("C:/r/.git/worktrees/x/", "c:\\r\\.git"));
        for no in ["/r/.git", "/w/x/G", "/r/.git/worktrees/x/y", "/other/.git/worktrees/x", "x"] {
            assert!(!is_linked_git_dir(no, "/r/.git"), "{no}");
        }
    }

    #[test]
    fn only_git_own_line_says_binary() {
        assert!(is_binary_diff("diff --git a/x b/x\nBinary files a/x and b/x differ\n"));
        assert!(!is_binary_diff("@@ -1 +1 @@\n+Binary files a/x and b/x differ\n"));
    }
}
