//! What git is in the middle of in a checkout: a merge, a rebase, a pick that stopped at a conflict.
//! Read from the files git leaves in the checkout's git folder, without a git process; on a server
//! from what `git status` says ([`Git::operation`]). And the way out of it: a side for each conflict,
//! then on, over or back.

use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;

use crate::changes::{self, BAD_NAME, Conflict, Entry, EntryKind};
use crate::discard::{Kept, is_plain_path};
use crate::preflight;
use crate::remote::{Ended, why};
use crate::run::{Call, Failed, HOOKS, SCAN, Watch};
use crate::service::{Disk, Git, RepoAt, failure, not_run};

/// The most a file read here may hold: a list of picks has a line for each commit.
const MAX_FILE: u64 = 1 << 20;

/// What a line begins with that git put around the two sides of a conflict.
const MARKS: [[u8; 8]; 2] = [*b"<<<<<<< ", *b">>>>>>> "];

const MOVED_ON: &str = "This moved on. Look again";
/// The step ran, and whether it is over nobody said.
pub(crate) const UNCHECKED: &str = "Could not check. Look again";
const FILE_MOVED: &str = "This file changed. Look again";
const EMPTY: &str = "Nothing is left of this commit. Skip it";

/// What a person reads: the one answer of git's that names an operation. Nothing is asked about files.
const SAID: [&str; 6] = [
    "--no-optional-locks",
    "status",
    "--long",
    "--untracked-files=no",
    "--ignore-submodules=all",
    "--no-ahead-behind",
];

/// One path as git sees it now, by its name and not as a pattern.
const STATUS_OF_ONE: [&str; 11] = [
    "--literal-pathspecs",
    "--no-optional-locks",
    "-c",
    "core.quotepath=false",
    "status",
    "--porcelain=v2",
    "--branch",
    "-z",
    "--ignore-submodules=dirty",
    "--untracked-files=no",
    "--",
];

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

    /// Why a file it staged stays.
    pub(crate) fn came_with(self) -> &'static str {
        match self {
            Kind::Rebase => "it came with the rebase",
            Kind::Am => "it came with the patches",
            Kind::Merge => "it came with the merge",
            Kind::CherryPick => "it came with the cherry-pick",
            Kind::Revert => "it came with the revert",
        }
    }

    /// git's command, which also ends it.
    fn command(self) -> &'static str {
        match self {
            Kind::Rebase => "rebase",
            Kind::Am => "am",
            Kind::Merge => "merge",
            Kind::CherryPick => "cherry-pick",
            Kind::Revert => "revert",
        }
    }
}

/// How an open operation goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    On,
    /// Without the commit it stopped at. Not for a merge.
    Over,
    /// To where it began.
    Back,
}

/// What becomes of a file in conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// git's `--ours`: in a rebase the side the commits go on top of, not the user's.
    Ours,
    /// git's `--theirs`.
    Theirs,
    /// The file as it stands in the checkout.
    AsItIs,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolved {
    Done,
    /// A line of the file still starts with a conflict mark, so nothing was done.
    MarksLeft,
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
fn read(git_dir: &Path) -> Option<Operation> {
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

/// [`read`] from git's own words, which are English on a server ([`SAID`]). The names of files stand
/// behind a tab, and what else comes from the repository behind blanks, so no line of it reads as
/// one of these.
fn said(status: &str) -> Option<Operation> {
    let line = |start: &str| status.lines().find_map(|line| line.strip_prefix(start));
    let found = |kind, id: &str, branch: Option<&str>, step| {
        Some(Operation { kind, id: id.to_owned(), branch: branch.map(str::to_owned), step })
    };
    // "interactive rebase in progress; onto 1234567", the first line of it.
    let onto = ["interactive rebase in progress; onto ", "rebase in progress; onto "];
    if let Some(onto) = onto.iter().find_map(|start| line(start)) {
        // "Last commands done (2 commands done):", "Next command to do (1 remaining command):".
        let count = |starts: [&str; 2]| -> Option<u32> {
            let counted = starts.iter().find_map(|start| line(start))?;
            counted.split_once(' ')?.0.parse().ok()
        };
        let done = count(["Last command done (", "Last commands done ("]);
        let left = count(["Next command to do (", "Next commands to do ("]).unwrap_or(0);
        let step = done.map(|done| (done, done.saturating_add(left)));
        // "You are currently rebasing branch 'x' on '1234567'."
        let doing =
            ["rebasing", "editing a commit while rebasing", "splitting a commit while rebasing"];
        let mut doing = doing.iter().map(|what| format!("You are currently {what} branch '"));
        let named = doing.find_map(|start| line(&start));
        let branch = named.and_then(|rest| rest.rsplit_once("' on '")).map(|(branch, _)| branch);
        let id = format!("{onto} {}", done.unwrap_or(0));
        return found(Kind::Rebase, &id, branch, step);
    }
    if line("You are in the middle of an am session.").is_some() {
        return found(Kind::Am, "am", None, None);
    }
    let commit = |start: &str| Some(line(start)?.split(['.', ' ']).next().unwrap_or_default());
    if let Some(id) = commit("You are currently cherry-picking commit ") {
        return found(Kind::CherryPick, id, None, None);
    }
    if let Some(id) = commit("You are currently reverting commit ") {
        return found(Kind::Revert, id, None, None);
    }
    // Between two of several there is no commit.
    let several = [
        ("Cherry-pick currently in progress.", Kind::CherryPick),
        ("Revert currently in progress.", Kind::Revert),
    ];
    if let Some((_, kind)) = several.into_iter().find(|(start, _)| line(start).is_some()) {
        return found(kind, "", None, None);
    }
    let merge = ["You have unmerged paths.", "All conflicts fixed but you are still merging."];
    merge.iter().any(|start| line(start).is_some()).then(|| found(Kind::Merge, "", None, None))?
}

/// The message git wrote for the merge that is open, without the lines it has for the user. None for
/// a server's checkout: what its git calls a folder is never opened here.
pub fn merge_message(at: &RepoAt) -> Option<String> {
    if at.disk != Disk::Here {
        return None;
    }
    let text = text(&at.git_dir, "MERGE_MSG")?;
    let lines: Vec<&str> = text.lines().filter(|line| !line.starts_with('#')).collect();
    let message = lines.join("\n").trim().to_owned();
    (!message.is_empty()).then_some(message)
}

impl Git {
    /// The operation open in the checkout `at`: on a server git says it, which takes a call. `Err`: it
    /// did not say, so there may be one.
    pub fn operation(&self, at: &RepoAt) -> Result<Option<Operation>, String> {
        if at.disk == Disk::Here {
            return Ok(read(&at.git_dir));
        }
        self.gate(&at.root)?;
        let out = self.run(&Call::new(&SAID, &at.root, &SCAN)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git status failed"));
        }
        Ok(said(&out.stdout))
    }

    /// What git takes away with the operation `shown` when it goes `how`, and is no part of it: work
    /// that was staged beside it, and in a rebase each change of a file git knows.
    pub fn beside(&self, at: &RepoAt, shown: &Operation, how: Go) -> Result<Vec<Entry>, String> {
        // What a patch of a mailbox changes git does not say.
        if how == Go::On || shown.kind == Kind::Am {
            return Ok(Vec::new());
        }
        Ok(self.lost_with(at, shown)?.1)
    }

    /// [`Self::beside`], and the branch that is checked out.
    fn lost_with(
        &self,
        at: &RepoAt,
        shown: &Operation,
    ) -> Result<(Option<String>, Vec<Entry>), String> {
        let now = self.changes(at, &Watch::default())?;
        let goes = |row: &Entry| match shown.kind {
            Kind::Rebase => row.conflict.is_none() && !row.is_new(),
            _ => row.is_staged(),
        };
        let there = |row: &Entry| match at.disk {
            Disk::Here => fs::symlink_metadata(Path::new(&at.root).join(&row.path))
                .is_ok_and(|meta| !meta.is_dir()),
            _ => row.index != 'D' && row.tree != 'D',
        };
        let mut rows = now.entries;
        rows.retain(|row| row.kind == EntryKind::File && goes(row) && there(row));
        if !rows.is_empty() {
            let part = self.part_of(at, shown.kind)?;
            // Not by what it came from: to git a new file that is much like one the other side took
            // away is that one under another name.
            rows.retain(|row| !part.contains(&row.path));
        }
        Ok((now.status.branch, rows))
    }

    /// The files an operation changes itself at the step it is at. None between two steps.
    fn part_of(&self, at: &RepoAt, kind: Kind) -> Result<HashSet<String>, String> {
        let (from, to) = match kind {
            Kind::Merge => ("", "MERGE_HEAD"),
            Kind::CherryPick => ("CHERRY_PICK_HEAD^", "CHERRY_PICK_HEAD"),
            Kind::Revert => ("REVERT_HEAD", "REVERT_HEAD^"),
            Kind::Rebase => ("REBASE_HEAD^", "REBASE_HEAD"),
            Kind::Am => return Ok(HashSet::new()),
        };
        let between = match kind {
            Kind::Merge => format!("HEAD...{to}"),
            _ => format!("{from}..{to}"),
        };
        let mut all = self.differs(at, &between)?.unwrap_or_default();
        // A file this side renamed has the other side's change under its new name. A git before 2.40
        // does not say so.
        let base = format!("--merge-base={from}");
        let mut args = vec!["merge-tree", "--write-tree", "--no-messages", "--name-only", "-z"];
        args.extend((kind != Kind::Merge).then_some(base.as_str()));
        args.extend(["HEAD", to]);
        let out = self.run(&Call::new(&args, &at.root, &SCAN)).map_err(not_run)?;
        let tree = out.stdout.split('\0').next().filter(|id| !id.is_empty() && out.code <= 1);
        if let Some(tree) = tree {
            all.extend(self.differs(at, &format!("HEAD..{tree}"))?.unwrap_or_default());
        }
        Ok(all.into_iter().map(|it| it.path).collect())
    }

    /// Takes the operation `shown` one step on, over or back, if it is still where it was. What
    /// [`Self::beside`] names goes where discarded files go, but for a server, which has no such place.
    pub fn go(
        &self,
        at: &RepoAt,
        shown: &Operation,
        how: Go,
    ) -> Result<(Ended, Option<Kept>), String> {
        self.gate(&at.root)?;
        if how == Go::On || shown.kind == Kind::Am || at.disk != Disk::Here {
            return Ok((self.step(at, shown, how)?, None));
        }
        let (branch, rows) = self.lost_with(at, shown)?;
        if rows.iter().any(|row| !row.has_valid_name()) {
            return Err("The name of a file is not valid text. Use a terminal".into());
        }
        // The last commit has none of a new name.
        let files: Vec<(&str, bool)> =
            rows.iter().map(|row| (row.path.as_str(), "ACR".contains(row.index))).collect();
        self.keep_while(at, branch, &files, || self.step(at, shown, how))
    }

    /// The same without a look at what else is there.
    pub(crate) fn step(&self, at: &RepoAt, shown: &Operation, how: Go) -> Result<Ended, String> {
        self.gate(&at.root)?;
        let still = || match self.operation(at)? {
            Some(now) if now == *shown => Ok(()),
            _ => Err(MOVED_ON.to_owned()),
        };
        still()?;
        let how = match how {
            Go::On if self.has_conflicts(at) => return Err("Resolve the conflicts first".into()),
            Go::On => "--continue",
            Go::Over => "--skip",
            Go::Back => "--abort",
        };
        let command = shown.kind.command();
        let args = [command, how];
        let call = Call::new(&args, &at.root, &HOOKS);
        let out = self.write_while(&call, still)?.map_err(not_run)?;
        match self.operation(at).map_err(|_| UNCHECKED)? {
            None => Ok(Ended::Done),
            // At the next commit.
            Some(now) if now != *shown => Ok(Ended::Stopped(self.why_stopped(at, &out))),
            Some(_) => {
                let said = [out.stdout.as_str(), &out.stderr].concat();
                let empty = ["is now empty", "No changes - did you forget"];
                if empty.iter().any(|sign| said.contains(sign)) {
                    return Err(EMPTY.into());
                }
                Err(why(&out.stderr, &format!("git {command} failed")))
            }
        }
    }

    /// Resolves the conflict in the file `shown`, if it is still the same one. A file that is
    /// written over or deleted goes where discarded files go first. `sure`: also with conflict marks
    /// left in it.
    pub fn resolve(
        &self,
        at: &RepoAt,
        shown: &Entry,
        choice: Choice,
        sure: bool,
    ) -> Result<Resolved, String> {
        self.gate(&at.root)?;
        if !shown.has_valid_name() || !is_plain_path(&shown.path) {
            return Err(BAD_NAME.into());
        }
        let args = [&STATUS_OF_ONE[..], &[&shown.path]].concat();
        let out = self.run(&Call::new(&args, &at.root, &SCAN)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git status failed"));
        }
        let now = changes::parse(&out.stdout);
        let Some(conflict) = shown.conflict.filter(|_| now.entries.contains(shown)) else {
            return Err(FILE_MOVED.into());
        };
        let path = &[shown.path.as_str()];
        // On a server it is taken to be there: git says so itself should it not be.
        let there = at.disk != Disk::Here
            || fs::symlink_metadata(Path::new(&at.root).join(&shown.path)).is_ok();
        let side = match (choice, conflict) {
            (Choice::Ours, _) => Some("--ours"),
            (Choice::Theirs, _) => Some("--theirs"),
            // It was deleted by hand meanwhile: git still has the side that changed it.
            (Choice::AsItIs, Conflict::DeletedHere) if !there => Some("--theirs"),
            (Choice::AsItIs, Conflict::DeletedThere) if !there => Some("--ours"),
            _ => None,
        };
        let one = |verb: &[&str]| self.over_paths(at, verb, path, &Watch::default());
        let branch = now.status.branch;
        if side.is_some() || choice == Choice::Delete {
            if shown.kind != EntryKind::File {
                return Err("Resolve a repository of its own in a terminal".into());
            }
            self.keep_while(at, branch, &[(&shown.path, side.is_none())], || match side {
                Some(side) => one(&["checkout", side]),
                None => one(&["rm", "-q"]),
            })?;
        } else if !sure && self.has_marks(at, &shown.path)? {
            return Ok(Resolved::MarksLeft);
        }
        if choice != Choice::Delete {
            // `-A`: a file that is not there any more is resolved as deleted.
            one(&["add", "-A"])?;
        }
        Ok(Resolved::Done)
    }
}

impl Git {
    /// Whether the file `path` holds a conflict mark ([`first_mark`]). Yes too where a server's git
    /// took too long to say.
    fn has_marks(&self, at: &RepoAt, path: &str) -> Result<bool, String> {
        if at.disk == Disk::Here {
            return Ok(first_mark(&at.root, path).is_some());
        }
        let marks = "^(<<<<<<<|>>>>>>>) ";
        let args = ["--literal-pathspecs", "grep", "-q", "-a", "-E", "-e", marks, "--", path];
        match self.run(&Call::new(&args, &at.root, &SCAN)) {
            // 1: none.
            Ok(out) if out.code <= 1 => Ok(out.code == 0),
            Ok(out) => Err(failure(&out.stderr, "git grep failed")),
            Err(Failed::TimedOut) => Ok(true),
            Err(failed) => Err(not_run(failed)),
        }
    }
}

/// The line of the first conflict mark in a file of the checkout `root`, from 1. `None` for none, and
/// for a file that cannot be read. However long that is, it is read piece by piece.
pub fn first_mark(root: &str, path: &str) -> Option<u32> {
    if !is_plain_path(path) {
        return None;
    }
    let mut file = BufReader::new(preflight::open(&Path::new(root).join(path)).ok()?);
    // The line it is at, and how that begins.
    let (mut line, mut start) = (1u32, Vec::<u8>::new());
    loop {
        let piece = file.fill_buf().ok().filter(|piece| !piece.is_empty())?;
        let end = piece.iter().position(|byte| *byte == b'\n');
        let rest = &piece[..end.unwrap_or(piece.len())];
        start.extend(rest.iter().take(MARKS[0].len() - start.len()));
        if MARKS.iter().any(|mark| start == mark) {
            return Some(line);
        }
        let read = end.map_or(piece.len(), |end| end + 1);
        file.consume(read);
        if end.is_some() {
            line = line.checked_add(1)?;
            start.clear();
        }
    }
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
        let mut at = RepoAt {
            root: "/repo".into(),
            git_dir: tmp.path().into(),
            common_dir: tmp.path().into(),
            disk: Disk::Here,
        };
        assert_eq!(merge_message(&at), None);
        let text = "Merge branch 'x'\n\nWhy.\n\n# Conflicts:\n#\ta.txt\n";
        fs::write(tmp.path().join("MERGE_MSG"), text).unwrap();
        assert_eq!(merge_message(&at).as_deref(), Some("Merge branch 'x'\n\nWhy."));
        at.disk = Disk::Server("p1".into());
        let opened = preflight::OPENED.get();
        assert_eq!(merge_message(&at), None, "a folder of that name here is another one");
        assert_eq!(preflight::OPENED.get(), opened, "a path from a server was opened");
    }

    #[test]
    fn a_mark_is_found_however_far_down_it_stands() {
        let tmp = tempfile::tempdir().unwrap();
        let first = |text: &[u8]| {
            fs::write(tmp.path().join("a"), text).unwrap();
            first_mark(tmp.path().to_str().unwrap(), "a")
        };
        assert_eq!(first(b"a\n<<<<<<< ours\nb"), Some(2));
        assert_eq!(first(b">>>>>>> theirs"), Some(1));
        assert_eq!(first(b"a <<<<<<< b\n<<<<<<<\n=======\n<<<<<<\n< \n"), None);
        assert_eq!(first(b""), None);
        // Past 16 MB, and with the mark where one piece ends and the next begins.
        for len in [17 << 20, 8 * 1024 - 5] {
            let mut text = vec![b'x'; len];
            text.extend(b"\n<<<<<<< ours\n");
            assert_eq!(first(&text), Some(2), "{len}");
        }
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
