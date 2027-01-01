//! What is left to do here once GitHub merged a pull request: the branch it went into gets what is new
//! there, the repository's own checkout goes back to that branch, and the merged branch goes. A
//! worktree goes as any other one does ([`crate::removal`]). And the way back: a branch, and the
//! worktree it was in, come again from the commit they were at.

use trunkr_core::sftp::visible_name;

use crate::branches::Branch;
use crate::github::Repository;
use crate::remote::{Apart, Pulled, There};
use crate::run::{Call, LOCAL, SCAN, WRITE, Watch};
use crate::service::{Git, NoRepo, NoRoot, RepoAt, Unfinished, failure, is_missing, lock, not_run};
use crate::worktrees::same_path;

/// The pull request that was merged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merged {
    /// Where, and into which branch.
    pub repository: Repository,
    pub base: String,
    /// The commit it was at. Empty: nobody said.
    pub head: String,
}

/// How the branch a pull request went into stands here once it was brought up to date.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Base {
    /// It is at the commit it has at the remote, which so many commits brought it to.
    New(u32),
    /// There is none of that name here.
    None,
    /// It is as it was, and why.
    Stays(String),
}

/// What a checkout was at, so that it can come back.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Was {
    /// `None`: a detached HEAD.
    pub branch: Option<String>,
    /// The commit.
    pub tip: String,
    /// What the branch followed: a remote, and the full name of the branch there.
    follows: Option<(String, String)>,
}

const AGENT_THERE: &str = "an agent works in it";
const OWN_COMMITS: &str = "it has commits of its own";

impl Git {
    /// Brings the branch `merged` went into up to date, where it is checked out too, but for one of the
    /// folders `busy`: files do not change under an agent at work. Nothing but what the remote has goes
    /// in, and nothing goes away. Merged there with a commit or more than `folder` has, what is in
    /// `folder` counts as merged too.
    pub fn renew(
        &self,
        root: &str,
        merged: &Merged,
        folder: &str,
        busy: &[String],
        watch: &Watch,
    ) -> Base {
        let done = self.repo_at(root).map_err(|_| "git could not look into it".to_owned());
        let done = done.and_then(|at| {
            let answer = self.bring_up(&at, merged, busy, watch);
            self.know_head(&at.root, merged, folder);
            answer
        });
        done.unwrap_or_else(Base::Stays)
    }

    /// The pull request may have got commits that `folder` never had.
    fn know_head(&self, root: &str, merged: &Merged, folder: &str) {
        let tip = self.what_was(root, folder).map(|was| was.tip).unwrap_or_default();
        if tip.is_empty() || merged.head.is_empty() || tip == merged.head {
            return;
        }
        let args = ["merge-base", "--is-ancestor", &tip, &merged.head];
        if self.run(&Call::new(&args, root, &SCAN)).is_ok_and(|out| out.code == 0) {
            self.merged_at_github(&tip);
        }
    }

    fn bring_up(
        &self,
        at: &RepoAt,
        merged: &Merged,
        busy: &[String],
        watch: &Watch,
    ) -> Result<Base, String> {
        let remote =
            self.remote_of(at, &merged.repository)?.ok_or("its remote is not known here")?;
        let base = &merged.base;
        let (ours, there) = (format!("refs/heads/{base}"), There::new(&remote, base).full);
        let fetched = self.fetch(at, Some(&remote), watch);
        let branches = self.branches(&at.root)?.all;
        let Some(here) = branches.iter().find(|branch| branch.full == ours) else {
            return fetched.map(|()| Base::None);
        };
        fetched?;
        if let Some(folder) = &here.worktree {
            if busy.iter().any(|busy| same_path(busy, folder)) {
                return Ok(Base::Stays(AGENT_THERE.into()));
            }
            if !same_path(folder, &at.root) && !self.adopt_linked(&at.root, folder) {
                return Ok(Base::Stays("git could not look into its worktree".into()));
            }
            let own = self.repo_at(folder).map_err(|_| "git could not look into its worktree")?;
            return Ok(match self.pull(&own, base, &there)? {
                Pulled::UpToDate => Base::New(0),
                Pulled::New(new) => Base::New(new),
                Pulled::Apart(_) => Base::Stays(OWN_COMMITS.into()),
            });
        }
        let Some(to) = branches.iter().find(|branch| branch.full == there) else {
            return Ok(Base::Stays("it is gone from the remote".into()));
        };
        match self.apart(at, &ours, &there)?.unwrap_or_default() {
            Apart { behind: 0, .. } => Ok(Base::New(0)),
            Apart { ahead: 0, behind } => {
                let args =
                    ["update-ref", "-m", "pull: Fast-forward", ours.as_str(), &to.id, &here.id];
                let out = self.write(&Call::new(&args, &at.root, &WRITE)).map_err(not_run)?;
                match out.code {
                    0 => Ok(Base::New(behind)),
                    _ => Err(failure(&out.stderr, "git update-ref failed")),
                }
            }
            _ => Ok(Base::Stays(OWN_COMMITS.into())),
        }
    }

    /// What the checkout in `folder`, one of `root`'s repository, is at.
    pub fn what_was(&self, root: &str, folder: &str) -> Result<Was, String> {
        self.gate(root)?;
        if !same_path(root, folder) && !self.adopt_linked(root, folder) {
            return Err("git could not look into this worktree".into());
        }
        let args = ["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"];
        let out = self.run(&Call::new(&args, folder, &LOCAL)).map_err(not_run)?;
        let mut lines = out.stdout.lines();
        let (tip, full) = (lines.next().unwrap_or_default(), lines.next().unwrap_or_default());
        if out.code != 0 || tip.is_empty() {
            return Err(failure(&out.stderr, "git rev-parse failed"));
        }
        let mut was = Was { tip: tip.to_owned(), ..Was::default() };
        let Some(branch) = full.strip_prefix("refs/heads/") else { return Ok(was) };
        was.branch = Some(branch.to_owned());
        let format = "--format=%(refname)%00%(upstream:remotename)%00%(upstream:remoteref)";
        let out = self.run(&Call::new(&["for-each-ref", format, full], folder, &LOCAL));
        let listed = out.map_err(not_run)?.stdout;
        let own = listed.lines().find_map(|line| line.strip_prefix(full)?.strip_prefix('\0'));
        let follows = own.and_then(|own| own.split_once('\0'));
        let named = follows.filter(|(remote, there)| !remote.is_empty() && !there.is_empty());
        was.follows = named.map(|(remote, there)| (remote.to_owned(), there.to_owned()));
        Ok(was)
    }

    /// The repository's own checkout goes from the branch it `was` on to the one that took it in, and
    /// the merged one goes, unless it has something the other does not. What is not committed comes
    /// along, as with any switch. Answers whether the branch is gone.
    pub fn go_to_base(&self, root: &str, was: &Was, merged: &Merged) -> Result<bool, String> {
        let at = self.repo_at(root).map_err(|_| "git could not look into it")?;
        if let Some(open) = self.operation(&at)? {
            return Err(open.kind.finish_first().into());
        }
        let branch = was.branch.as_deref().ok_or("No branch is checked out")?;
        let (base, branches) = (&merged.base, self.branches(root)?.all);
        let local = |it: &&Branch| it.remote.is_none() && it.name == *base;
        let to = match branches.iter().find(local) {
            Some(Branch { worktree: Some(_), .. }) => {
                return Err(format!("{} is open in another folder", visible_name(base)));
            }
            Some(to) => to.clone(),
            None => {
                let remote = self.remote_of(&at, &merged.repository)?;
                let there = branches.iter().find(|it| it.remote == remote && it.name == *base);
                there.ok_or("The branch it went into is not here")?.clone()
            }
        };
        self.switch(&at, &to)?;
        let taken = lock(&self.taken).at_github.contains(&was.tip);
        let is_merged = taken || self.is_in(root, &to.id, &was.tip);
        Ok(is_merged && self.delete_at(root, branch, &was.tip).is_ok())
    }

    /// Brings back what [`Self::what_was`] saw in `folder`: the branch at its commit, with what it
    /// followed, and its worktree, or in the repository's own checkout the switch to it. `Err` where
    /// the branch is another one by now, or something is in the folder.
    pub fn bring_back(
        &self,
        root: &str,
        folder: &str,
        was: &Was,
        watch: &Watch,
    ) -> Result<(), String> {
        let at = self.repo_at(root).map_err(|why| match why {
            NoRepo::No(NoRoot::Failed(why)) => why,
            _ if self.is_here() && is_missing(root) => "Its project's folder is not there".into(),
            _ => "git could not look into it".to_owned(),
        })?;
        let own = same_path(&at.root, folder);
        if !own && self.is_taken(root, folder, watch)? {
            return Err("Something else is in its folder by now".into());
        }
        let made = was.branch.as_deref().map(|name| self.make_again(&at, name, was)).transpose()?;
        let done = match was.branch.as_deref() {
            Some(name) if own => {
                let to = self.branches(root)?.all.into_iter();
                let full = format!("refs/heads/{name}");
                let to = to.into_iter().find(|it| it.full == full).ok_or("The branch is gone")?;
                self.switch(&at, &to)
            }
            _ if own => Err("It was on no branch".into()),
            name => {
                let at = name.unwrap_or(&was.tip);
                let mut args = vec!["worktree", "add"];
                args.extend(name.is_none().then_some("--detach"));
                args.extend(["--", folder, at]);
                let left = Unfinished {
                    root: root.to_owned(),
                    path: folder.to_owned(),
                    name: at.to_owned(),
                    undo: Vec::new(),
                };
                self.make_worktree(&args, left, watch).map(|_| ())
            }
        };
        if let (Err(_), Some(true), Some(name)) = (&done, made, was.branch.as_deref()) {
            let _ = self.delete_at(root, name, &was.tip);
        }
        done
    }

    /// The branch `name` as it `was`. Answers whether it was gone.
    fn make_again(&self, at: &RepoAt, name: &str, was: &Was) -> Result<bool, String> {
        let full = format!("refs/heads/{name}");
        let branches = self.branches(&at.root)?.all;
        if let Some(there) = branches.iter().find(|branch| branch.full == full) {
            return match there.id == was.tip {
                true => Ok(false),
                false => Err("There is another branch of its name by now".into()),
            };
        }
        let run = |args: &[&str]| {
            let out = self.write(&Call::new(args, &at.root, &WRITE)).map_err(not_run)?;
            match out.code {
                0 => Ok(()),
                _ => Err(failure(&out.stderr, "git could not make the branch again")),
            }
        };
        // With words of its own: one just made reads as one that never got a commit.
        run(&["update-ref", "-m", "branch: Brought back", &full, &was.tip, ""])?;
        if let Some((remote, there)) = &was.follows {
            // `branch --track` needs the remote's branch, which is gone where it was merged.
            for (key, value) in [("remote", remote), ("merge", there)] {
                run(&["config", &format!("branch.{name}.{key}"), value])?;
            }
        }
        Ok(true)
    }
}
