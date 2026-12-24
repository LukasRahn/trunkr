//! What git is in the middle of in a checkout: a merge, a rebase, a pick that stopped at a conflict.
//! Read from the files git leaves in the checkout's git folder, without a git process.

use std::fs;
use std::path::Path;

use crate::preflight;

/// The most a file read here may hold: a list of picks has a line for each commit.
const MAX_FILE: u64 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Rebase,
    /// Patches from a mailbox (`git am`).
    Am,
    Merge,
    CherryPick,
    Revert,
}

impl Kind {
    /// Why another step has to wait.
    pub fn finish_first(self) -> &'static str {
        match self {
            Kind::Rebase => "Finish the rebase first",
            Kind::Am => "Finish the patches first",
            Kind::Merge => "Finish the merge first",
            Kind::CherryPick => "Finish the cherry-pick first",
            Kind::Revert => "Finish the revert first",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    pub kind: Kind,
    /// The commits it is at, and its step: another one means that it moved on.
    pub id: String,
    /// The branch being rebased, by its short name. `None`: a detached HEAD, or no rebase.
    pub branch: Option<String>,
    /// Which one of how many commits.
    pub step: Option<(u32, u32)>,
}

/// The operation open in the checkout `git_dir` belongs to: its own git folder, not the one its
/// repository's worktrees share. The first match wins, as a rebase leaves the files of a pick too.
pub fn read(git_dir: &Path) -> Option<Operation> {
    let text = |name: &str| text(git_dir, name);
    let is_dir =
        |name: &str| fs::symlink_metadata(git_dir.join(name)).is_ok_and(|meta| meta.is_dir());
    let step = |now: &str, all: &str| Some((text(now)?.parse().ok()?, text(all)?.parse().ok()?));
    let found = |kind, step: Option<(u32, u32)>, branch: Option<String>, heads: &[&str]| {
        let mut id: Vec<String> = heads.iter().filter_map(|name| text(name)).collect();
        id.extend(step.map(|(now, all)| format!("{now}/{all}")));
        // `detached HEAD` when no branch is rebased.
        let branch = branch.and_then(|b| b.strip_prefix("refs/heads/").map(str::to_owned));
        Some(Operation { kind, id: id.join(" "), branch, step })
    };
    if is_dir("rebase-merge") {
        let heads = ["rebase-merge/onto", "rebase-merge/orig-head", "rebase-merge/stopped-sha"];
        let step = step("rebase-merge/msgnum", "rebase-merge/end");
        return found(Kind::Rebase, step, text("rebase-merge/head-name"), &heads);
    }
    if is_dir("rebase-apply") {
        let step = step("rebase-apply/next", "rebase-apply/last");
        // The empty file `applying` is `git am`'s own.
        if fs::symlink_metadata(git_dir.join("rebase-apply/applying")).is_ok() {
            return found(Kind::Am, step, None, &["rebase-apply/abort-safety"]);
        }
        let heads = ["rebase-apply/onto", "rebase-apply/orig-head"];
        return found(Kind::Rebase, step, text("rebase-apply/head-name"), &heads);
    }
    for (kind, head) in [(Kind::CherryPick, "CHERRY_PICK_HEAD"), (Kind::Revert, "REVERT_HEAD")] {
        if text(head).is_some() {
            return found(kind, None, None, &[head]);
        }
    }
    // Between two of several picks there is no such head: the list of what is left says which.
    if let Some(todo) = text("sequencer/todo") {
        let kind = match todo.split_whitespace().next() {
            Some("pick") => Some(Kind::CherryPick),
            Some("revert") => Some(Kind::Revert),
            _ => None,
        };
        if let Some(kind) = kind {
            let next = todo.lines().next().unwrap_or_default().to_owned();
            let head = text("sequencer/head").unwrap_or_default();
            return Some(Operation {
                kind,
                id: format!("{head} {next}"),
                branch: None,
                step: None,
            });
        }
    }
    text("MERGE_HEAD").and_then(|_| found(Kind::Merge, None, None, &["MERGE_HEAD"]))
}

/// The message git wrote for the merge that is open, without the lines it has for the user.
pub fn merge_message(git_dir: &Path) -> Option<String> {
    let text = text(git_dir, "MERGE_MSG")?;
    let lines: Vec<&str> = text.lines().filter(|line| !line.starts_with('#')).collect();
    let message = lines.join("\n").trim().to_owned();
    (!message.is_empty()).then_some(message)
}

/// What a file of git's says. Only a plain file, never through a link.
fn text(git_dir: &Path, name: &str) -> Option<String> {
    let bytes = preflight::read(&git_dir.join(name), MAX_FILE).ok()?;
    let text = String::from_utf8_lossy(&bytes).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A git folder with these files, and what is open there.
    fn reads(files: &[(&str, &str)]) -> Option<Operation> {
        let tmp = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let file = tmp.path().join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        read(tmp.path())
    }

    fn at(kind: Kind, id: &str, branch: Option<&str>, step: Option<(u32, u32)>) -> Operation {
        Operation { kind, id: id.into(), branch: branch.map(str::to_owned), step }
    }

    #[test]
    fn each_operation_is_told_by_its_files() {
        let rebase = [
            ("rebase-merge/head-name", "refs/heads/feat/login\n"),
            ("rebase-merge/onto", "aaa\n"),
            ("rebase-merge/orig-head", "bbb\n"),
            ("rebase-merge/msgnum", "3\n"),
            ("rebase-merge/end", "7\n"),
            // What a rebase leaves beside its own files.
            ("CHERRY_PICK_HEAD", "ccc\n"),
            ("MERGE_MSG", "x\n"),
        ];
        let login = Some("feat/login");
        assert_eq!(reads(&rebase), Some(at(Kind::Rebase, "aaa bbb 3/7", login, Some((3, 7)))));
        let apply = [
            ("rebase-apply/head-name", "detached HEAD\n"),
            ("rebase-apply/orig-head", "bbb\n"),
            ("rebase-apply/next", "2\n"),
            ("rebase-apply/last", "5\n"),
        ];
        assert_eq!(reads(&apply), Some(at(Kind::Rebase, "bbb 2/5", None, Some((2, 5)))));
        let am = [apply[2], apply[3], ("rebase-apply/applying", "")];
        assert_eq!(reads(&am), Some(at(Kind::Am, "2/5", None, Some((2, 5)))));
        let pick = [("CHERRY_PICK_HEAD", "ccc\n"), ("sequencer/todo", "revert ddd x\n")];
        assert_eq!(reads(&pick), Some(at(Kind::CherryPick, "ccc", None, None)));
        assert_eq!(reads(&[("REVERT_HEAD", "c\n")]), Some(at(Kind::Revert, "c", None, None)));
        for (word, kind) in [("pick", Kind::CherryPick), ("revert", Kind::Revert)] {
            let todo = format!("{word} ddd Fix\n{word} eee More\n");
            let next = format!("aaa {word} ddd Fix");
            let files = [("sequencer/head", "aaa\n"), ("sequencer/todo", todo.as_str())];
            assert_eq!(reads(&files), Some(at(kind, &next, None, None)));
        }
        // Two at once: an octopus.
        let merge = [("MERGE_HEAD", "aaa\nbbb\n")];
        assert_eq!(reads(&merge), Some(at(Kind::Merge, "aaa\nbbb", None, None)));
        assert_eq!(reads(&[("HEAD", "ref: refs/heads/main\n")]), None);
    }

    #[test]
    fn the_message_of_a_merge_has_none_of_git_s_own_lines() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(merge_message(tmp.path()), None);
        let text = "Merge branch 'x'\n\nWhy.\n\n# Conflicts:\n#\ta.txt\n";
        fs::write(tmp.path().join("MERGE_MSG"), text).unwrap();
        assert_eq!(merge_message(tmp.path()).as_deref(), Some("Merge branch 'x'\n\nWhy."));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let git_dir = tmp.path().join("git");
        fs::create_dir(&git_dir).unwrap();
        fs::write(tmp.path().join("head"), "aaa\n").unwrap();
        fs::create_dir(tmp.path().join("folder")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("head"), git_dir.join("MERGE_HEAD")).unwrap();
        let rebase = git_dir.join("rebase-merge");
        std::os::unix::fs::symlink(tmp.path().join("folder"), rebase).unwrap();
        assert_eq!(read(&git_dir), None);
    }
}
