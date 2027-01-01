//! A commit taken back by another one (`git revert`), and that one taken back again while it is the
//! last one here. The commit itself stays: it may be at the remote, and others may build on it.

use crate::changes::BRANCH_MOVED;
use crate::graph::Oid;
use crate::operation::UNCHECKED;
use crate::remote::{COMMIT_FIRST, why};
use crate::run::{Call, HOOKS, SCAN};
use crate::service::{Git, RepoAt, not_run};

const NOT_HERE: &str = "It is not on this branch";
const NOTHING_LEFT: &str = "Nothing of it is left to revert";
const PUSHED: &str = "It is pushed already";

/// The branch before and behind a commit that was just made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moved {
    pub before: Oid,
    pub after: Oid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reverted {
    Done(Moved),
    /// It is open now, for the user to go on with. With a reason where that is no conflict.
    Stopped(Option<String>),
}

impl Git {
    /// Makes a commit on `branch`, the one checked out, that takes back what the commit `id` did. Of a
    /// merge it is what that brought in.
    pub fn revert(&self, at: &RepoAt, branch: &str, id: Oid) -> Result<Reverted, String> {
        self.gate(&at.root)?;
        let one = id.to_string();
        let on_it = ["merge-base", "--is-ancestor", &one, "HEAD"];
        if self.run(&Call::new(&on_it, &at.root, &SCAN)).map_err(not_run)?.code != 0 {
            return Err(NOT_HERE.into());
        }
        self.who_commits(at)?;
        let own = self.ask(at, &["rev-list", "--parents", "--max-count=1", &one, "--"])?;
        let parents = own.split_whitespace().skip(1).count();
        // What it changed, the other way around, and is not so here. The first commit has nothing
        // before it.
        if parents > 0 {
            self.may_step(at, &[&format!("{one}..{one}^1"), &format!("HEAD..{one}^1")])?;
        }
        let before = self.tip(at)?;
        let mut args = vec!["revert", "--no-edit"];
        if parents > 1 {
            // Its own line stays, and the other side goes.
            args.push("--mainline=1");
        }
        args.push(&one);
        let still = || match self.operation(at)? {
            Some(open) => Err(open.kind.finish_first().into()),
            None if self.has_conflicts(at) => Err("Resolve the conflicts first".into()),
            None => self.still_on(at, branch),
        };
        still()?;
        let out = self.write_while(&Call::new(&args, &at.root, &HOOKS), still)?.map_err(not_run)?;
        if out.code == 0 {
            return Ok(Reverted::Done(Moved { before, after: self.tip(at)? }));
        }
        if self.operation(at).map_err(|_| UNCHECKED)?.is_some() {
            return Ok(Reverted::Stopped(self.why_stopped(at, &out)));
        }
        // A commit after it took it back already.
        let none = ["nothing to commit", "nothing added to commit", "no changes added to commit"];
        if none.iter().any(|it| out.stdout.contains(it)) {
            return Err(NOTHING_LEFT.into());
        }
        Err(why(&out.stderr, "git revert failed"))
    }

    /// Takes the revert `made` back, while it is the last commit and only here. What changed since
    /// then in its files keeps it.
    pub fn undo_revert(&self, at: &RepoAt, branch: &str, made: Moved) -> Result<(), String> {
        self.gate(&at.root)?;
        let still = || {
            if let Some(open) = self.operation(at)? {
                return Err(open.kind.finish_first().into());
            }
            self.still_on(at, branch)?;
            match self.tip(at)? == made.after {
                true => Ok(()),
                false => Err(BRANCH_MOVED.to_owned()),
            }
        };
        still()?;
        let (before, after) = (made.before.to_string(), made.after.to_string());
        let has_it = format!("--contains={after}");
        let there = ["for-each-ref", "--count=1", "--format=%(refname)", &has_it, "refs/remotes"];
        if !self.ask(at, &there)?.trim().is_empty() {
            return Err(PUSHED.into());
        }
        self.may_step(at, &[&format!("{after}..{before}")])?;
        let args = ["reset", "--keep", &before, "--"];
        let out = self.write_while(&Call::new(&args, &at.root, &HOOKS), still)?.map_err(not_run)?;
        match out.code {
            0 => Ok(()),
            _ if out.stderr.contains("not uptodate") => Err(COMMIT_FIRST.into()),
            _ => Err(why(&out.stderr, "git reset failed")),
        }
    }

    fn tip(&self, at: &RepoAt) -> Result<Oid, String> {
        let id = self.ask(at, &["rev-parse", "--verify", "HEAD^{commit}"])?;
        Oid::parse(id.trim()).ok_or("git rev-parse failed".into())
    }
}
