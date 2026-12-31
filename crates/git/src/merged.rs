//! Whether the work of a branch is all taken in, so that nothing goes with it. git itself goes by the
//! commits: one that was squashed or rebased on its way in left none of its own there, and reads
//! unmerged for ever. So what the branch would still bring is asked too, and GitHub's word counts for
//! the commit it was said of.

use std::collections::{HashMap, HashSet};

use crate::remote::DEFAULTS;
use crate::run::{Call, LOCAL, SCAN, WRITE};
use crate::service::{Git, failure, lock, not_run};
use crate::worktrees::{Entry, Row, same_path};

/// How much is kept of each kind.
const KEPT: usize = 512;

/// What is known of commits, so it holds for good.
#[derive(Default)]
pub(crate) struct Taken {
    /// Those GitHub merged a pull request at.
    pub(crate) at_github: HashSet<String>,
    /// Whether nothing of the second is missing in the first.
    asked: HashMap<(String, String), bool>,
}

/// What the remote's own branch is, as far as it was fetched: the first of these there is.
const AT_ORIGIN: [&str; 3] =
    ["refs/remotes/origin/HEAD", "refs/remotes/origin/main", "refs/remotes/origin/master"];

impl Git {
    /// GitHub merged the pull request of a branch that was at the commit `tip`.
    pub fn merged_at_github(&self, tip: &str) {
        let mut taken = lock(&self.taken);
        if taken.at_github.len() >= KEPT {
            taken.at_github.clear();
        }
        taken.at_github.insert(tip.to_owned());
    }

    /// Marks the row at `path` as merged where its branch is and git does not say so. Answers the
    /// commit this holds for: git would refuse to delete the branch ([`Self::delete_at`]).
    pub(crate) fn know_merged(&self, rows: &mut [Row], path: &str) -> Option<String> {
        let main = rows.first()?.entry.clone();
        let at = rows.iter().position(|r| r.entry.path == path);
        let at = at.or_else(|| rows.iter().position(|r| same_path(&r.entry.path, path)))?;
        let row = rows.get_mut(at).filter(|row| !row.main && !row.merged)?;
        let branch = row.entry.branch.as_deref()?;
        let tip = row.entry.head.clone();
        if DEFAULTS.contains(&branch) || tip.is_empty() {
            return None;
        }
        let at_github = lock(&self.taken).at_github.contains(&tip);
        row.merged = at_github || self.is_taken_in(&main, branch, &tip);
        row.merged.then_some(tip)
    }

    /// Whether what `branch` brings is all in what the main checkout is at, or in the remote's own
    /// branch, which may be ahead of that.
    fn is_taken_in(&self, main: &Entry, branch: &str, tip: &str) -> bool {
        let format = "--format=%(objectname) %(refname) %(symref)";
        let args = [&["for-each-ref", format], &AT_ORIGIN[..]].concat();
        let out = self.run(&Call::new(&args, &main.path, &LOCAL)).ok();
        let listed = out.filter(|out| out.code == 0).map(|out| out.stdout).unwrap_or_default();
        let there = AT_ORIGIN.iter().find_map(|name| {
            let mut lines = listed.lines().map(|line| line.split(' ').collect::<Vec<_>>());
            let line = lines.find(|line| line.get(1) == Some(name))?;
            // The remote's own branch itself is no work that was taken in.
            let own = line.get(2).filter(|to| !to.is_empty()).unwrap_or(name);
            let same = own.strip_prefix("refs/remotes/origin/") == Some(branch);
            Some(if same { String::new() } else { line[0].to_owned() })
        });
        let bases = [Some(main.head.clone()), there];
        let mut bases = bases.into_iter().flatten().filter(|base| !base.is_empty());
        bases.any(|base| self.is_in(&main.path, &base, tip))
    }

    /// Whether nothing of the commit `tip` is missing in `base`.
    pub(crate) fn is_in(&self, at: &str, base: &str, tip: &str) -> bool {
        if base == tip {
            return true;
        }
        let key = (base.to_owned(), tip.to_owned());
        if let Some(known) = lock(&self.taken).asked.get(&key) {
            return *known;
        }
        let Some(is) = self.ask_is_in(at, base, tip) else { return false };
        let asked = &mut lock(&self.taken).asked;
        if asked.len() >= KEPT {
            asked.clear();
        }
        asked.insert(key, is);
        is
    }

    /// `None`: git gave no answer.
    fn ask_is_in(&self, at: &str, base: &str, tip: &str) -> Option<bool> {
        let run = |args: &[&str]| self.run(&Call::new(args, at, &SCAN)).ok();
        if run(&["merge-base", "--is-ancestor", tip, base])?.code == 0 {
            return Some(true);
        }
        // Merged now, it would change nothing. A git before 2.38 cannot say so without a checkout:
        // GitHub's word alone counts then.
        let merged = run(&["merge-tree", "--write-tree", "--no-messages", base, tip])?;
        let of = run(&["rev-parse", "--verify", "-q", &format!("{base}^{{tree}}")])?;
        if merged.code != 0 || of.code != 0 || merged.stdout.trim() != of.stdout.trim() {
            return Some(false);
        }
        // Commits that undo each other bring nothing either, and nobody took them in.
        let between = format!("{base}...{tip}");
        let quiet = ["diff", "--quiet", "--no-ext-diff", "--no-textconv", &between, "--"];
        Some(run(&quiet)?.code == 1)
    }

    /// Deletes `branch`, known to be merged at the commit `tip` though git does not see it. With a
    /// commit more it stays.
    pub(crate) fn delete_at(&self, main: &str, branch: &str, tip: &str) -> Result<(), String> {
        let full = format!("refs/heads/{branch}");
        let now = self.run(&Call::new(&["rev-parse", "--verify", "-q", &full], main, &LOCAL));
        if now.map_err(not_run)?.stdout.trim() != tip {
            return Err("The branch has new commits".into());
        }
        let out = self.run(&Call::new(&["branch", "-D", "--", branch], main, &WRITE));
        match out.map_err(not_run)? {
            out if out.code == 0 => Ok(()),
            out => Err(failure(&out.stderr, "git branch -D failed")),
        }
    }
}
