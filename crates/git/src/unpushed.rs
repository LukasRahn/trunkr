//! The commits that are only here: which they are, and the newest of them taken back. Without a
//! remote every commit is, and the last one stands for them.

use crate::changes::BRANCH_MOVED;
use crate::graph::Oid;
use crate::history::{Commit, log_of};
use crate::remote::{Standing, There};
use crate::run::{Call, LOCAL, SCAN, WRITE, Watch};
use crate::service::{Git, RepoAt, failure, not_run};

/// The most that are listed.
const LISTED: usize = 20;

/// The commits a push would take along, the newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unpushed {
    /// Not all of them where there are many.
    pub commits: Vec<Commit>,
    pub count: usize,
}

impl Unpushed {
    /// Whether the newest can be taken back: not a merge, whose other side would be lost from sight.
    pub fn can_undo(&self) -> bool {
        self.commits.first().is_some_and(|commit| commit.parents.len() < 2)
    }
}

impl Git {
    /// What the branch checked out has that its remote does not. Without a remote nothing waits to be
    /// pushed: then it is the last commit alone.
    pub fn unpushed(&self, at: &RepoAt, standing: &Standing) -> Result<Unpushed, String> {
        self.gate(&at.root)?;
        let count = match &standing.target {
            _ if standing.branch.is_none() || standing.removed => 0,
            Some(There { apart: Some(apart), .. }) => apart.ahead,
            _ => standing.unpublished,
        };
        let there = standing.target.as_ref().filter(|there| there.apart.is_some());
        if standing.branch.is_some() && !standing.has_remote() {
            let commits = log_of(self, at, &["--max-count=1", "HEAD", "--"])?;
            return Ok(Unpushed { count: commits.len(), commits });
        }
        if count == 0 {
            return Ok(Unpushed::default());
        }
        let max = format!("--max-count={LISTED}");
        let not = there.map_or("--remotes", |there| there.full.as_str());
        let commits = log_of(self, at, &[&max, "HEAD", "--not", not, "--"])?;
        Ok(Unpushed { commits, count: count as usize })
    }

    /// How many commits a push of `branch` to `to` would take there.
    pub(crate) fn to_send(&self, at: &RepoAt, branch: &str, to: &There) -> u32 {
        let full = format!("refs/heads/{branch}");
        match to.apart {
            Some(_) => self.apart(at, &full, &to.full).ok().flatten().map_or(0, |it| it.ahead),
            None => self.unpublished(at, &full),
        }
    }

    /// Takes the commit `id` back, the last one here: its changes stay and are staged. Answers its
    /// message. Not one that is at a remote, nor while git is in the middle of something.
    pub fn undo_commit(&self, at: &RepoAt, id: Oid) -> Result<String, String> {
        self.gate(&at.root)?;
        if let Some(open) = self.operation(at)? {
            return Err(open.kind.finish_first().into());
        }
        let one = id.to_string();
        let ask = |args: &[&str], opts| {
            let out = self.run(&Call::new(args, &at.root, opts)).map_err(not_run)?;
            if out.code != 0 {
                return Err(failure(&out.stderr, &format!("git {} failed", args[0])));
            }
            Ok(out.stdout)
        };
        // Which commit is checked out, and the ones before it.
        let own = ask(&["rev-list", "--parents", "--max-count=1", "HEAD", "--"], &LOCAL)?;
        let mut ids = own.split_whitespace();
        if ids.next() != Some(&one) {
            return Err(BRANCH_MOVED.into());
        }
        let parents: Vec<&str> = ids.collect();
        if parents.len() > 1 {
            return Err("A merge cannot be undone here".into());
        }
        let has_it = format!("--contains={one}");
        let there = ["for-each-ref", "--count=1", "--format=%(refname)", &has_it, "refs/remotes"];
        if !ask(&there, &SCAN)?.trim().is_empty() {
            return Err("It is pushed already".into());
        }
        let message = self.message(at, id, &Watch::default())?;
        // Moves the branch only while it is still at that commit. No file and nothing staged changes.
        let back = match parents.first() {
            Some(parent) => vec!["update-ref", "-m", "undo the last commit", "HEAD", parent, &one],
            None => vec!["update-ref", "-d", "HEAD", &one],
        };
        let out = self.write(&Call::new(&back, &at.root, &WRITE)).map_err(not_run)?;
        if out.code != 0 {
            return Err(BRANCH_MOVED.into());
        }
        Ok(message)
    }
}
