//! The branch everybody's work goes to, and the worktrees that are behind it: which of them can take in
//! what is new there without a question, taking it in, and the way back. Nothing of it goes to a
//! remote.

use std::collections::HashSet;

use crate::changes::Entry;
use crate::finish::Was;
use crate::in_the_way::new_in;
use crate::operation::Go;
use crate::remote::{DEFAULTS, Ended, Pulled};
use crate::run::{Call, LOCAL, SCAN, WRITE, Watch};
use crate::service::{Git, RepoAt, failure, lock, not_run};

/// The branch everybody's work goes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trunk {
    /// `main`
    pub name: String,
    /// The one here or the one of the remote, whichever has more: its full name.
    pub full: String,
    /// The commit it is at.
    pub tip: String,
}

/// Whether what is new comes in by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fit {
    Fits,
    /// Both sides changed the same lines of these files.
    Clash(Vec<String>),
    /// These files are not committed there, and would change.
    Open(Vec<String>),
    /// These stand where new ones would come, and git does not know them.
    InTheWay(Vec<String>),
}

/// A worktree that is behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Follows {
    pub folder: String,
    /// So many commits are new to it.
    pub behind: u32,
    pub fit: Fit,
    /// When something was last committed, ticked or switched there, in milliseconds since 1970.
    pub used: u64,
}

/// What it was at before, and is at since.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    pub was: String,
    pub now: String,
}

/// What came of taking it in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Took {
    /// `None`: there was nothing new.
    Done(Option<Moved>),
    /// Both sides changed the same lines of these files. Whether the merge stays open is the caller's.
    Clash(Vec<String>),
}

const NOT_THERE: &str = "git could not look into this worktree";
const NO_DIFF: &str = "git diff failed";

impl Git {
    /// The branch everybody's work goes to in `root`'s repository, as the last fetch left it. `None`:
    /// nothing says which that is.
    pub fn trunk(&self, root: &str) -> Result<Option<Trunk>, String> {
        self.gate(root)?;
        let list = |refs: &[String]| {
            let mut args = vec!["for-each-ref", "--format=%(refname) %(objectname) %(symref)"];
            args.extend(refs.iter().map(String::as_str));
            let out = self.run(&Call::new(&args, root, &LOCAL)).map_err(not_run)?;
            match out.code {
                0 => Ok(out.stdout),
                _ => Err(failure(&out.stderr, "git for-each-ref failed")),
            }
        };
        let both =
            |name: &str| [format!("refs/heads/{name}"), format!("refs/remotes/origin/{name}")];
        let mut refs = vec!["refs/remotes/origin/HEAD".to_owned()];
        refs.extend(DEFAULTS.iter().flat_map(|name| both(name)));
        let mut listed = list(&refs)?;
        let head = listed.lines().find_map(|line| line.strip_prefix(&*format!("{} ", refs[0])));
        let named = head.and_then(|line| line.split_once(" refs/remotes/origin/"));
        let named = named.map(|(_, name)| name.to_owned());
        let find = |listed: &str, full: &str| {
            let mut lines = listed.lines().map(|line| line.split(' '));
            lines.find_map(|mut line| {
                (line.next() == Some(full)).then(|| line.next().unwrap_or_default().to_owned())
            })
        };
        let there = |name: &&str| both(name).iter().any(|full| find(&listed, full).is_some());
        let name = named.or_else(|| Some((*DEFAULTS.iter().find(|name| there(name))?).to_owned()));
        let Some(name) = name else { return Ok(None) };
        if !DEFAULTS.contains(&&*name) {
            listed = list(&both(&name))?;
        }
        let [here, at_remote] = both(&name).map(|full| (find(&listed, &full), full));
        let (tip, full) = match (here, at_remote) {
            ((Some(tip), full), (None, _)) | ((None, _), (Some(tip), full)) => (tip, full),
            ((Some(here), full), (Some(there), at_remote)) => {
                let args = ["merge-base", "--is-ancestor", &here, &there];
                let newer = here != there
                    && self.run(&Call::new(&args, root, &SCAN)).map_err(not_run)?.code == 0;
                if newer { (there, at_remote) } else { (here, full) }
            }
            _ => return Ok(None),
        };
        Ok(Some(Trunk { name, full, tip }))
    }

    /// How many commits `trunk` got since it was at `before`. 0 as well where it does not go on from
    /// there.
    pub fn new_in(&self, root: &str, trunk: &Trunk, before: &str) -> Result<u32, String> {
        self.gate(root)?;
        let is_on = ["merge-base", "--is-ancestor", before, &trunk.tip];
        if self.run(&Call::new(&is_on, root, &SCAN)).map_err(not_run)?.code != 0 {
            return Ok(0);
        }
        let args = ["rev-list", "--count", &trunk.tip, "--not", before, "--"];
        let out = self.run(&Call::new(&args, root, &SCAN)).map_err(not_run)?;
        match out.code {
            0 => Ok(out.stdout.trim().parse().unwrap_or(0)),
            _ => Err(failure(&out.stderr, "git rev-list failed")),
        }
    }

    /// Which of the worktrees in `folders` are behind `trunk`, but for those that are amid something of
    /// their own (a merge, a rebase) or on no branch.
    pub fn who_is_behind(
        &self,
        root: &str,
        trunk: &Trunk,
        folders: &[String],
        watch: &Watch,
    ) -> Result<Vec<Follows>, String> {
        self.gate(root)?;
        let mut found = Vec::new();
        for folder in folders {
            if watch.cancelled() {
                break;
            }
            // One that cannot be looked at is no reason to leave out the others.
            found.extend(self.is_behind(root, trunk, folder, watch).ok().flatten());
        }
        Ok(found)
    }

    fn is_behind(
        &self,
        root: &str,
        trunk: &Trunk,
        folder: &str,
        watch: &Watch,
    ) -> Result<Option<Follows>, String> {
        let (at, was) = self.there(root, folder)?;
        let on_it = was.branch.as_deref().is_none_or(|branch| branch == trunk.name);
        if on_it || self.operation(&at)?.is_some() {
            return Ok(None);
        }
        let apart = self.apart(&at, "HEAD", &trunk.tip)?.unwrap_or_default();
        let branch = was.branch.as_deref().unwrap_or_default();
        if apart.behind == 0 || self.is_done(&at, branch, trunk, &was.tip, apart.ahead) {
            return Ok(None);
        }
        let changes = self.differs(&at, &format!("HEAD...{}", trunk.tip))?.ok_or(NO_DIFF)?;
        let incoming: HashSet<String> = changes.iter().map(|it| it.path.clone()).collect();
        let open: Vec<String> =
            self.changes(&at, watch)?.entries.into_iter().map(path_of).collect();
        let under: Vec<String> = open.into_iter().filter(|path| incoming.contains(path)).collect();
        let fit = if !under.is_empty() {
            Fit::Open(under)
        } else {
            match self.unknown_at(&at, &new_in(&changes))? {
                there if !there.is_empty() => Fit::InTheWay(there),
                _ => {
                    let own = (apart.ahead > 0).then(|| self.would_clash(&at, trunk, &incoming));
                    match own.transpose()?.unwrap_or_default() {
                        clash if clash.is_empty() => Fit::Fits,
                        clash => Fit::Clash(clash),
                    }
                }
            }
        };
        let used = self.used(&at, &[]);
        Ok(Some(Follows { folder: folder.to_owned(), behind: apart.behind, fit, used }))
    }

    /// Whether all that `branch` ever had is in `trunk`: nobody goes on with it.
    pub(crate) fn is_done(
        &self,
        at: &RepoAt,
        branch: &str,
        trunk: &Trunk,
        tip: &str,
        ahead: u32,
    ) -> bool {
        match ahead {
            0 => !self.is_fresh(at, branch),
            _ => lock(&self.taken).at_github.contains(tip) || self.is_in(&at.root, &trunk.tip, tip),
        }
    }

    /// The files in which the branch checked out and `trunk` cannot come together. A git before 2.38
    /// cannot say so without doing it: every file both sides changed counts then.
    fn would_clash(
        &self,
        at: &RepoAt,
        trunk: &Trunk,
        incoming: &HashSet<String>,
    ) -> Result<Vec<String>, String> {
        let args = ["merge-tree", "--write-tree", "--no-messages", "--name-only", "-z", "HEAD"];
        let args = [&args[..], &[trunk.tip.as_str()]].concat();
        let out = self.run(&Call::new(&args, &at.root, &SCAN)).map_err(not_run)?;
        match out.code {
            0 => Ok(Vec::new()),
            // The tree it made comes first.
            1 => Ok(distinct(out.stdout.split('\0').skip(1).filter(|name| !name.is_empty()))),
            _ => {
                let own = self.differs(at, &format!("{}...HEAD", trunk.tip))?.ok_or(NO_DIFF)?;
                let own = own.iter().map(|it| it.path.as_str());
                Ok(distinct(own.filter(|path| incoming.contains(*path))))
            }
        }
    }

    /// The checkout in `folder`, one of `root`'s repository, and what it is at.
    fn there(&self, root: &str, folder: &str) -> Result<(RepoAt, Was), String> {
        let was = self.what_was(root, folder)?;
        Ok((self.repo_at(folder).map_err(|_| NOT_THERE)?, was))
    }

    /// Takes what is new in `trunk` into the branch checked out in `folder`. Where the two clash the
    /// merge is undone, unless it `stays` for the user to resolve.
    pub fn bring_in(
        &self,
        root: &str,
        folder: &str,
        trunk: &Trunk,
        stays: bool,
    ) -> Result<Took, String> {
        let (at, was) = self.there(root, folder)?;
        let branch = was.branch.as_deref().ok_or("No branch is checked out")?;
        if let Some(open) = self.operation(&at)? {
            return Err(open.kind.finish_first().into());
        }
        match self.pull(&at, branch, &trunk.full)? {
            Pulled::UpToDate => return Ok(Took::Done(None)),
            Pulled::New(_) => {}
            Pulled::Apart(_) => {
                self.who_commits(&at)?;
                if let Ended::Stopped(why) = self.merge(&at, branch, &trunk.full)? {
                    return self.stopped(&at, why, stays);
                }
            }
        }
        let now = self.head(&at).ok_or(NOT_THERE)?;
        Ok(Took::Done(Some(Moved { was: was.tip, now })))
    }

    fn stopped(&self, at: &RepoAt, why: Option<String>, stays: bool) -> Result<Took, String> {
        let changes = self.changes(at, &Watch::default())?;
        let conflicts = changes.entries.into_iter().filter(|entry| entry.conflict.is_some());
        let files: Vec<String> = conflicts.map(path_of).collect();
        if !stays || files.is_empty() {
            let open = self.operation(at)?;
            open.map(|open| self.step(at, &open, Go::Back)).transpose()?;
        }
        match why {
            Some(why) if files.is_empty() => Err(why),
            _ => Ok(Took::Clash(files)),
        }
    }

    /// Takes back what [`Self::bring_in`] did in `folder`, as long as nothing was committed there since.
    /// What is not committed stays.
    pub fn back(&self, root: &str, folder: &str, moved: &Moved) -> Result<(), String> {
        let (at, was) = self.there(root, folder)?;
        if let Some(open) = self.operation(&at)? {
            return Err(open.kind.finish_first().into());
        }
        if was.tip != moved.now {
            return Err("There are new commits".into());
        }
        self.may_step(&at, &[&format!("{}..{}", moved.now, moved.was)])?;
        let args = ["reset", "-q", "--keep", &moved.was];
        let out = self.write(&Call::new(&args, &at.root, &WRITE)).map_err(not_run)?;
        match out.code {
            0 => Ok(()),
            _ => Err(failure(&out.stderr, "git reset failed")),
        }
    }

    /// Asks the remote for what is new in `trunk`.
    pub fn renew_trunk(&self, root: &str, watch: &Watch) -> Result<Option<Trunk>, String> {
        let at = self.repo_at(root).map_err(|_| "git could not look into it")?;
        let out = self.run(&Call::new(&["remote"], &at.root, &LOCAL)).map_err(not_run)?;
        if out.stdout.lines().any(|name| name == "origin") {
            self.fetch(&at, Some("origin"), watch)?;
        }
        self.trunk(&at.root)
    }
}

fn path_of(entry: Entry) -> String {
    entry.path
}

fn distinct<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut names: Vec<String> = names.map(str::to_owned).collect();
    names.sort_unstable();
    names.dedup();
    names
}
