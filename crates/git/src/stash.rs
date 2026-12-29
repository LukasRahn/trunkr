//! Changes put aside: all of a checkout's at once, and back again.
//!
//! git keeps them in one list for all worktrees of a repository and names each by its place in it,
//! which moves with every new one. So a step on one goes by its commit: it is looked up first
//! whether that still stands at the place it was shown at.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use trunkr_core::sftp::visible_name;

use crate::changes::Changes;
use crate::discard::is_plain_path;
use crate::folder_links::is_junction;
use crate::remote::why;
use crate::run::{Call, HOOKS, LOCAL, Output, SCAN, WRITE, one_line};
use crate::service::{Git, RepoAt, failure, not_run};

/// No name of the place in the list (`%gd`): with some settings that is a date.
const LIST: [&str; 4] = ["stash", "list", "-z", "--format=%H%x00%ct%x00%gs"];
const FIELDS: usize = 3;

const MOVED: &str = "The list changed. Look again";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stash {
    /// The commit git keeps it as.
    pub id: String,
    /// Its place in the list, the newest at 0.
    pub place: usize,
    /// When it was put aside, in unix seconds.
    pub when: i64,
    /// `On main: app.rs and 2 more`. Fit to be shown only through [`one_line`].
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Back {
    Done,
    /// They meet what changed since. The stash is kept.
    Conflicts,
}

impl Git {
    /// What is put aside in the repository, the newest first.
    pub fn stashes(&self, at: &RepoAt) -> Result<Vec<Stash>, String> {
        self.gate(&at.root)?;
        let out = self.run(&Call::new(&LIST, &at.root, &LOCAL)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git stash list failed"));
        }
        Ok(parse(&out.stdout))
    }

    /// Puts everything aside that `shown` lists and whatever came since: staged, unstaged and new
    /// files, not the ignored ones. Answers what the list has of it now, if that can be read.
    pub fn stash(&self, at: &RepoAt, shown: &Changes) -> Result<Option<Stash>, String> {
        self.gate(&at.root)?;
        let last = |git: &Git| git.stash_at(at, 0);
        let before = last(self);
        let name = name(shown);
        let args = ["stash", "push", "--include-untracked", "--quiet", "-m", &name];
        // The long time of a hook: a filter may be slow, and git ended half way would leave some of
        // the files here and some there.
        let out = self.write(&Call::new(&args, &at.root, &HOOKS)).map_err(not_run)?;
        if out.code != 0 {
            return Err(why(&out.stderr, "git stash failed"));
        }
        if last(self) == before {
            return Err("There is nothing to put aside".into());
        }
        Ok(self.stashes(at).ok().and_then(|all| all.into_iter().next()))
    }

    /// The commit of the stash at `place`. `None`: there is none.
    fn stash_at(&self, at: &RepoAt, place: usize) -> Option<String> {
        let args = ["rev-parse", "--verify", "-q", &format!("stash@{{{place}}}")];
        let out = self.run(&Call::new(&args, &at.root, &LOCAL)).ok()?;
        (out.code == 0).then(|| out.stdout.trim().to_owned())
    }

    /// Runs `git stash <args> stash@{n}` for `stash`, if that is still the one there.
    fn on_stash(&self, at: &RepoAt, args: &[&str], stash: &Stash) -> Result<Output, String> {
        self.gate(&at.root)?;
        let still = || match self.stash_at(at, stash.place) {
            Some(id) if id == stash.id => Ok(()),
            _ => Err(MOVED.to_owned()),
        };
        still()?;
        let name = format!("stash@{{{}}}", stash.place);
        let args = [&["stash"], args, &[&name]].concat();
        self.write_while(&Call::new(&args, &at.root, &HOOKS), still)?.map_err(not_run)
    }

    /// Brings a stash back, what was staged staged again, and takes it off the list. Where something
    /// stands in its way it stays there.
    pub fn unstash(&self, at: &RepoAt, stash: &Stash) -> Result<Back, String> {
        if self.is_trusted(&at.root) && self.has_conflicts(at) {
            return Err("Resolve the conflicts first".into());
        }
        // git brings the changes back before it sees that a new file has no room, and a second try
        // would bring them once more.
        if let [first, more @ ..] = &self.in_the_way(at, &stash.id)?[..] {
            let first = visible_name(first);
            let what = match more.len() {
                0 => format!("{first} is in the way"),
                more => format!("{first} and {more} more are in the way"),
            };
            return Err(format!("{what}. Your changes are still put aside"));
        }
        let mut out = self.on_stash(at, &["pop", "--index", "--quiet"], stash)?;
        // What was staged does not fit any more. Nothing changed so far.
        if out.code != 0 && out.stderr.contains("Try without --index") {
            out = self.on_stash(at, &["pop", "--quiet"], stash)?;
        }
        if out.code == 0 {
            return Ok(Back::Done);
        }
        if self.has_conflicts(at) {
            return Ok(Back::Conflicts);
        }
        if out.stderr.contains("could not restore untracked files") {
            return Err(
                "The changes are back, some new files are not. All is still put aside".into()
            );
        }
        Err(why(&out.stderr, "git stash pop failed"))
    }

    /// What stands where the stash `id` has a new file, or on the way to it. Only what git could not
    /// make room for: not a file of the last commit that the stash itself takes away. A server's files
    /// are not looked at from here.
    fn in_the_way(&self, at: &RepoAt, id: &str) -> Result<Vec<String>, String> {
        self.gate(&at.root)?;
        if !self.is_here() {
            return Ok(Vec::new());
        }
        let list = |args: &[&str]| {
            let out = self.run(&Call::new(args, &at.root, &SCAN)).map_err(not_run)?;
            let all = out.stdout.split('\0').filter(|path| !path.is_empty() && out.code == 0);
            Ok::<_, String>(all.map(str::to_owned).collect::<Vec<_>>())
        };
        // git keeps them in a commit of their own, which is not there without any.
        let new = list(&["ls-tree", "-r", "-z", "--name-only", &format!("{id}^3")])?;
        let mut taken: Vec<String> = Vec::new();
        for path in new {
            let found = stands_at(Path::new(&at.root), &path);
            taken.extend(found.filter(|found| !taken.contains(found)));
        }
        if taken.is_empty() {
            return Ok(taken);
        }
        let last = format!("{id}^1");
        let mut goes = Vec::new();
        for to in [format!("{id}^2"), id.to_owned()] {
            let what = ["diff", "--name-only", "--no-renames", "--diff-filter=D", "-z"];
            goes.extend(list(&[&what[..], &[&last, &to, "--"]].concat())?);
        }
        // A file, or all there is of a folder.
        taken.retain(|path| {
            let is_in =
                |gone: &String| gone.strip_prefix(path).is_some_and(|it| it.starts_with('/'));
            !goes.iter().any(|gone| gone == path || is_in(gone))
        });
        Ok(taken)
    }

    /// Takes a stash off the list. [`Self::keep_stash`] brings it back while git still has it.
    pub fn drop_stash(&self, at: &RepoAt, stash: &Stash) -> Result<(), String> {
        let out = self.on_stash(at, &["drop", "--quiet"], stash)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git stash drop failed"));
        }
        Ok(())
    }

    /// Puts a dropped stash on the list again, as the newest.
    pub fn keep_stash(&self, at: &RepoAt, stash: &Stash) -> Result<(), String> {
        self.gate(&at.root)?;
        let args = ["stash", "store", "--quiet", "-m", &stash.text, &stash.id];
        let out = self.write(&Call::new(&args, &at.root, &WRITE)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git does not have it any more"));
        }
        Ok(())
    }
}

fn parse(stdout: &str) -> Vec<Stash> {
    let fields: Vec<&str> = stdout.split('\0').collect();
    let (records, _) = fields.as_chunks::<FIELDS>();
    let stash = |(place, [id, when, text]): (usize, &[&str; FIELDS])| Stash {
        id: (*id).to_owned(),
        place,
        when: when.parse().unwrap_or(0),
        text: (*text).to_owned(),
    };
    records.iter().enumerate().map(stash).collect()
}

/// The file or link at `path` below `root`, or the folder, or whichever of them is in place of a folder
/// on the way there. `None`: a file has room. A junction on the way is a folder, as it is to git, but
/// only where it leads to one.
fn stands_at(root: &Path, path: &str) -> Option<String> {
    let ends = path.match_indices('/').map(|(end, _)| end).chain([path.len()]);
    let leads_on = |at: &Path| is_junction(at) && fs::metadata(at).is_ok_and(|it| it.is_dir());
    for end in ends.filter(|_| is_plain_path(path)) {
        let at = root.join(&path[..end]);
        match fs::symlink_metadata(&at) {
            Ok(meta) if end < path.len() && (meta.is_dir() || leads_on(&at)) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => return None,
            _ => return Some(path[..end].to_owned()),
        }
    }
    None
}

/// What to call a stash: git puts the branch in front.
fn name(shown: &Changes) -> String {
    let Some(first) = shown.entries.first() else { return "changes".into() };
    let name = first.path.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    match shown.entries.len() - 1 {
        0 => one_line(name),
        more => format!("{} and {more} more", one_line(name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stash_is_known_by_its_commit_and_its_place() {
        let raw = "aaa\x0017\0On main: a.txt\0bbb\x0016\0WIP on main: 1a2b first\0";
        let found = parse(raw);
        let read: Vec<_> = found.iter().map(|it| (it.place, &*it.id, it.when, &*it.text)).collect();
        let second = (1, "bbb", 16, "WIP on main: 1a2b first");
        assert_eq!(read, [(0, "aaa", 17, "On main: a.txt"), second]);
        assert_eq!(parse(""), []);
    }

    #[test]
    fn a_stash_is_called_after_its_files() {
        let named = |raw: &str| name(&crate::changes::parse(raw));
        assert_eq!(named("? src/new.rs\0"), "new.rs");
        assert_eq!(named("? src/new.rs\0? docs/\0? b\0"), "new.rs and 2 more");
        assert_eq!(named(""), "changes");
    }
}
