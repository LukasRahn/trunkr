//! What goes to a remote and comes from it: fetch, pull, push, and where the branch checked out
//! stands to them.
//!
//! A push names the branch at both ends, so it goes where the panel said, whatever is checked out
//! by then. It never forces but by [`Git::force_push`], which takes only what was shown away, and
//! never from the remote's default branch.

use std::collections::HashMap;

use crate::changes::BRANCH_MOVED;
use crate::operation::UNCHECKED;
use crate::run::{Call, Failed, HOOKS, LOCAL, Output, SCAN, Watch, one_line};
use crate::service::{Git, RepoAt, failure, not_run};
use trunkr_core::sftp::visible_name;

/// The branch itself, what it follows and where git would push it, each with how far apart they are.
pub(crate) const FORMAT: &str = "--format=%(refname)%00%(upstream)%00%(upstream:remotename)%00\
                      %(upstream:track,nobracket)%00%(push)%00%(push:remotename)%00\
                      %(push:track,nobracket)%00";
const FIELDS: usize = 7;

/// How many of the commits a forced push takes away are named.
const SUBJECTS: usize = 5;

pub(crate) const PULL_FIRST: &str = "The remote has new commits. Pull first";
const REMOTE_MOVED: &str = "The remote moved since. Look again";
const NOT_ON_DEFAULT: &str = "Not on the default branch. Use a terminal";
pub const COMMIT_FIRST: &str = "Commit your changes or put them aside first";
pub const SIGN_IN: &str = "Sign-in failed. Push once in a terminal";
pub const SSH_SIGN_IN: &str = "SSH sign-in failed";
/// Said of a push as of a fetch.
const NO_RIGHTS: &str = "This account has no rights there";
/// Of a remote whose settings leave nothing to fetch but over what is here ([`Reach`]).
pub(crate) const OVER_OWN: &str = "A fetch would overwrite local branches here";
const BAD_CERTIFICATE: &str = "The server's certificate is not trusted";

/// What a server says to one who is signed in and may not do it: with its answer's number, or before
/// it ends the ssh.
pub(crate) const REFUSES: [&str; 3] =
    ["error: 403", "ERROR: Permission to ", "has been marked as read only"];
/// What the libraries git reaches a server with say of its certificate, Windows' own by a number.
pub(crate) const NOT_TRUSTED: [&str; 7] = [
    "SSL certificate problem",
    "SSL certificate OpenSSL verify result",
    "certificate verification failed",
    // It is another server's.
    "certificate subject name",
    "SEC_E_UNTRUSTED_ROOT",
    "SEC_E_WRONG_PRINCIPAL",
    "SEC_E_CERT_EXPIRED",
];

/// What git and the programs it asks say for each cause, the first that fits. All but the last say
/// that the remote gave no answer ([`is_no_answer`]).
const CAUSES: [(&str, &[&str]); 7] = [
    (
        SIGN_IN,
        &[
            "could not read Username",
            "could not read Password",
            "Authentication failed",
            "terminal prompts disabled",
            "error: 401",
        ],
    ),
    (NO_RIGHTS, &REFUSES),
    (SSH_SIGN_IN, &["Permission denied (", "Host key verification failed"]),
    // A server says the same to one who may not see it.
    (
        "The remote was not found",
        &["does not appear to be a git repository", "epository not found", "/' not found"],
    ),
    (BAD_CERTIFICATE, &NOT_TRUSTED),
    (
        "The remote was not reached",
        &[
            "Could not resolve host",
            "unable to access",
            "timed out",
            "Connection refused",
            "Could not read from remote repository",
        ],
    ),
    (COMMIT_FIRST, &["would be overwritten", "commit or stash them"]),
];

/// How many commits only one of the two has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Apart {
    pub ahead: u32,
    pub behind: u32,
}

/// A ref the branch checked out goes by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct There {
    /// `refs/remotes/origin/feat/x`, or `refs/heads/dev` for a branch that follows a local one.
    pub full: String,
    /// `None`: a local branch.
    pub remote: Option<String>,
    /// Its name there, without the remote.
    pub name: String,
    /// `None`: there is no such ref.
    pub apart: Option<Apart>,
}

impl There {
    /// The branch `name` at `remote`, which is not there yet.
    pub fn new(remote: &str, name: &str) -> There {
        let full = format!("refs/remotes/{remote}/{name}");
        There { full, remote: Some(remote.into()), name: name.into(), apart: None }
    }

    /// `origin/feat/x`.
    pub fn shown(&self) -> &str {
        let short = |start| self.full.strip_prefix(start);
        short("refs/remotes/").or_else(|| short("refs/heads/")).unwrap_or(&self.full)
    }
}

/// What the branch everybody's work goes to is called where nothing says so.
pub(crate) const DEFAULTS: [&str; 2] = ["main", "master"];

/// Where a checkout stands to its remotes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    /// The remotes' names. Only looked up where the branch does not name one itself.
    pub remotes: Vec<String>,
    /// The branch checked out. `None`: a detached HEAD, or one without a commit yet.
    pub branch: Option<String>,
    /// It is the one everybody's work goes to: a pull request starts on another one.
    pub default: bool,
    pub upstream: Option<There>,
    /// Where a push goes. `None`: there is no remote, or nothing says which of several.
    pub target: Option<There>,
    /// A push there also makes the branch follow it.
    pub set_upstream: bool,
    /// It followed the target, which is gone from the remote: its work was taken in there.
    pub removed: bool,
    /// Not published, and without a commit another branch does not have: just made.
    pub fresh: bool,
    /// How many of its commits no remote has, while it is not published.
    pub unpublished: u32,
    /// Both sides have commits, and what the target has was on this branch before: somebody amended or
    /// rebased here. Taking it in again would bring back what was replaced.
    pub replaced: bool,
}

/// What is next once everything is committed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The branch is not there yet.
    Publish,
    Pull(u32),
    Push(u32),
    /// Both sides have commits of their own.
    Sync(Apart),
}

impl Standing {
    pub fn next_step(&self) -> Option<Step> {
        self.branch.as_ref()?;
        let Some(target) = &self.target else {
            return (self.has_remote() && !self.fresh).then_some(Step::Publish);
        };
        let Some(apart) = target.apart else {
            return (!self.removed && !self.fresh).then_some(Step::Publish);
        };
        match (apart.ahead, apart.behind) {
            (0, 0) => {
                // A branch pushed to one place that follows another: only what can simply come in.
                let upstream = self.upstream.as_ref().filter(|it| it.full != target.full)?;
                let apart = upstream.apart.filter(|apart| apart.ahead == 0 && apart.behind > 0)?;
                Some(Step::Pull(apart.behind))
            }
            (0, behind) => Some(Step::Pull(behind)),
            (ahead, 0) => Some(Step::Push(ahead)),
            _ => Some(Step::Sync(apart)),
        }
    }

    /// Whether the last commit is at a remote already.
    pub fn is_pushed(&self) -> bool {
        let there = [&self.target, &self.upstream].into_iter().flatten();
        let mut remote = there.filter(|there| there.remote.is_some());
        remote.any(|there| there.apart.is_some_and(|apart| apart.ahead == 0))
    }

    pub fn has_remote(&self) -> bool {
        !self.remotes.is_empty() || self.fetch_from().is_some()
    }

    /// The remote a fetch asks. `None` with [`Self::has_remote`]: all of them.
    pub fn fetch_from(&self) -> Option<&str> {
        let followed = remote_of(&self.upstream);
        followed.or_else(|| remote_of(&self.target)).or_else(|| usual(&self.remotes))
    }

    /// What a pull takes in: the branch pushed to while that has something new, else the one it
    /// follows. `None`: there is neither.
    pub fn pull_from(&self) -> Option<&There> {
        let there = |it: &&There| it.apart.is_some();
        let target = self.target.as_ref().filter(there);
        let has_new = |it: &&There| it.apart.is_some_and(|apart| apart.behind > 0);
        target.filter(has_new).or_else(|| self.upstream.as_ref().filter(there)).or(target)
    }
}

fn remote_of(there: &Option<There>) -> Option<&str> {
    there.as_ref()?.remote.as_deref()
}

/// The remote to take where nothing names one.
fn usual(remotes: &[String]) -> Option<&str> {
    let only = || remotes.first().filter(|_| remotes.len() == 1);
    remotes.iter().find(|name| *name == "origin").or_else(only).map(String::as_str)
}

/// What git's own settings say about one branch.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Own {
    pub(crate) upstream: Option<There>,
    pub(crate) push: Option<There>,
    push_remote: Option<String>,
}

/// One record of [`FORMAT`]. `None`: there is no such branch.
pub(crate) fn own(stdout: &str, full: &str) -> Option<Own> {
    let fields: Vec<&str> = stdout.split('\0').collect();
    let (records, _) = fields.as_chunks::<FIELDS>();
    let record = records.iter().find(|r| r[0].trim_start_matches('\n') == full)?;
    let given = |field: &str| (!field.is_empty() && field != ".").then(|| field.to_owned());
    let there = |full: &str, remote: &str, track: &str| {
        let full = given(full)?;
        let remote = given(remote);
        let start = match &remote {
            Some(remote) => format!("refs/remotes/{remote}/"),
            None => "refs/heads/".into(),
        };
        // Kept under a name that says nothing about the one at the remote.
        let name = full.strip_prefix(&start)?.to_owned();
        Some(There { full, remote, name, apart: apart(track) })
    };
    Some(Own {
        upstream: there(record[1], record[2], record[3]),
        push: there(record[4], record[5], record[6]).filter(|it| it.remote.is_some()),
        push_remote: given(record[5]),
    })
}

/// `ahead 2, behind 1`, nothing for neither. `None` for `gone`.
fn apart(track: &str) -> Option<Apart> {
    let mut found = Apart::default();
    for part in track.split(", ").filter(|part| !part.is_empty()) {
        let (word, count) = part.split_once(' ')?;
        let count = count.parse().ok()?;
        match word {
            "ahead" => found.ahead = count,
            "behind" => found.behind = count,
            _ => return None,
        }
    }
    Some(found)
}

/// Where the branch goes when git's settings name no ref for it: to its own name, never to the one
/// it was made from.
pub(crate) fn own_name(branch: &str, own: &Own, remotes: &[String]) -> Option<There> {
    let remote = match own.push_remote.as_deref() {
        // Not a remote but an address: nothing here says what is known of it.
        Some(address) if address.contains(':') || address.starts_with(['/', '.']) => return None,
        Some(remote) => remote,
        None => usual(remotes)?,
    };
    Some(There::new(remote, branch))
}

/// What a pull did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pulled {
    UpToDate,
    /// So many commits came in.
    New(u32),
    /// Both sides have commits of their own, so nothing was done.
    Apart(Apart),
}

/// How a merge, a rebase or a step of one ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ended {
    Done,
    /// It is open now, for the user to go on with. With a reason where that is no conflict.
    Stopped(Option<String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pushed {
    UpToDate,
    Sent,
}

/// What a forced push takes away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overwrites {
    /// The commit the branch here is at: what goes there.
    pub ours: String,
    /// The commit the branch there is at, as far as this repository knows. The push goes through
    /// only while it still is.
    pub id: String,
    pub commits: u32,
    /// The newest first, not all of them.
    pub subjects: Vec<String>,
}

impl Git {
    /// Where `branch`, the one checked out, stands to its remotes. Nothing goes over the network: it
    /// is what the last fetch or push left.
    pub fn standing(&self, at: &RepoAt, branch: Option<&str>) -> Result<Standing, String> {
        self.gate(&at.root)?;
        let none = |remotes| Standing { remotes, ..Standing::default() };
        let Some(branch) = branch else { return Ok(none(self.remotes(at)?)) };
        let full = format!("refs/heads/{branch}");
        let out = self.ask(at, &["for-each-ref", FORMAT, &full])?;
        let Some(own) = own(&out, &full) else { return Ok(none(self.remotes(at)?)) };

        // Settings may send every branch to the one it follows: the default branch still gets no
        // push from a branch of another name.
        let named = own.push.clone();
        let mut target = named.filter(|to| to.name == branch || !self.is_default(at, to));
        // One that takes its commits from another branch than it is pushed to goes on doing so.
        let mut set_upstream = target.is_none() || own.upstream.is_none();
        let mut remotes = Vec::new();
        if target.is_none() {
            if own.push_remote.is_none() {
                remotes = self.remotes(at)?;
            }
            target = own_name(branch, &own, &remotes);
            if let Some(target) = &mut target {
                target.apart = match own.upstream.as_ref().filter(|it| it.full == target.full) {
                    Some(upstream) => upstream.apart,
                    None => self.apart(at, &full, &target.full)?,
                };
            } else if remotes.is_empty() {
                remotes = self.remotes(at)?;
            }
        }
        if let Some(remote) = remote_of(&own.upstream) {
            set_upstream &= Some(remote) == remote_of(&target);
        }
        let mut removed = false;
        if let (Some(target), Some(upstream)) = (&target, &own.upstream)
            && target.apart.is_none()
            && target.full == upstream.full
        {
            let others = format!("refs/remotes/{}", upstream.remote.as_deref().unwrap_or_default());
            let args = ["for-each-ref", "--count=1", "--format=%(refname)", &others];
            // Without any this is the clone of an empty repository.
            removed = !self.ask(at, &args)?.trim().is_empty();
        }
        let mut upstream = own.upstream;
        self.count_merged(at, &full, [&mut target, &mut upstream]);
        let missing = target.as_ref().is_none_or(|to| to.apart.is_none());
        let default = match &target {
            Some(target) => self.is_default(at, target),
            None => DEFAULTS.contains(&branch),
        };
        // The others are made from the default one, which is never just made itself.
        let fresh = missing && !default && self.holds_nothing_new(at, branch);
        let unpublished = if missing && !fresh { self.unpublished(at, &full) } else { 0 };
        let both = |to: &&There| to.apart.is_some_and(|it| it.ahead > 0 && it.behind > 0);
        let replaced = target.as_ref().filter(both).is_some_and(|to| self.had(at, &full, &to.full));
        let branch = Some(branch.to_owned());
        Ok(Standing {
            remotes,
            branch,
            default,
            upstream,
            target,
            set_upstream,
            removed,
            fresh,
            unpublished,
            replaced,
        })
    }

    /// While a merge is open, what it takes in is not to be pulled any more: its commit brings it.
    fn count_merged(&self, at: &RepoAt, full: &str, sides: [&mut Option<There>; 2]) {
        let mut behind: Vec<_> = sides.into_iter().flatten().collect();
        behind.retain(|there| there.apart.is_some_and(|it| it.behind > 0));
        let ask = |args: &[&str]| {
            let out = self.run(&Call::new(args, &at.root, &SCAN)).ok()?;
            (out.code == 0).then_some(out.stdout)
        };
        if behind.is_empty() || ask(&["rev-parse", "--verify", "-q", "MERGE_HEAD"]).is_none() {
            return;
        }
        for there in behind {
            let args = ["rev-list", "--count", &there.full, "--not", full, "MERGE_HEAD", "--"];
            let left = ask(&args).and_then(|left| left.trim().parse().ok());
            if let (Some(left), Some(apart)) = (left, &mut there.apart) {
                apart.behind = left;
            }
        }
    }

    /// Whether the branch `full` was at the commit `there` is at now, as far as git remembers.
    fn had(&self, at: &RepoAt, full: &str, there: &str) -> bool {
        let ids = |args: &[&str]| {
            let out = self.run(&Call::new(args, &at.root, &LOCAL)).ok()?;
            (out.code == 0).then_some(out.stdout)
        };
        let Some(tip) = ids(&["rev-parse", "--verify", "-q", there]) else { return false };
        let before = ids(&["log", "-g", "--format=%H", "--max-count=300", full, "--"]);
        before.is_some_and(|before| before.lines().any(|id| id == tip.trim()))
    }

    /// How many commits of the branch `full` no remote has. 0 where git does not say.
    pub(crate) fn unpublished(&self, at: &RepoAt, full: &str) -> u32 {
        let args = ["rev-list", "--count", full, "--not", "--remotes", "--"];
        let out = self.run(&Call::new(&args, &at.root, &SCAN)).ok();
        out.and_then(|out| out.stdout.trim().parse().ok()).unwrap_or_default()
    }

    /// Whether every commit of `branch` is on another branch, here or at a remote.
    fn holds_nothing_new(&self, at: &RepoAt, branch: &str) -> bool {
        let (own, but) = (format!("refs/heads/{branch}"), format!("--exclude={branch}"));
        let others = ["--not", &but, "--branches", "--remotes", "--"];
        let args = [&["rev-list", "--max-count=1", &own], &others[..]].concat();
        let out = self.run(&Call::new(&args, &at.root, &SCAN));
        out.is_ok_and(|out| out.code == 0 && out.stdout.trim().is_empty())
    }

    /// The answer of a call that only reads refs.
    pub(crate) fn ask(&self, at: &RepoAt, args: &[&str]) -> Result<String, String> {
        let out = self.run(&Call::new(args, &at.root, &LOCAL)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, &format!("git {} failed", args[0])));
        }
        Ok(out.stdout)
    }

    fn remotes(&self, at: &RepoAt) -> Result<Vec<String>, String> {
        Ok(self.ask(at, &["remote"])?.lines().map(str::to_owned).collect())
    }

    /// How far the two refs are apart. `None` when one is not there.
    pub(crate) fn apart(
        &self,
        at: &RepoAt,
        ours: &str,
        theirs: &str,
    ) -> Result<Option<Apart>, String> {
        let between = format!("{ours}...{theirs}");
        let args = ["rev-list", "--left-right", "--count", &between, "--"];
        let out = self.run(&Call::new(&args, &at.root, &SCAN)).map_err(not_run)?;
        let mut counts = out.stdout.split_whitespace().map_while(|count| count.parse().ok());
        let (ahead, behind) = (counts.next(), counts.next());
        Ok(ahead.zip(behind).map(|(ahead, behind)| Apart { ahead, behind }))
    }

    /// Whether this is the branch everybody's work goes to: what the remote names as its default,
    /// as far as known, else one of the usual two.
    fn is_default(&self, at: &RepoAt, there: &There) -> bool {
        let usual = DEFAULTS.contains(&there.name.as_str());
        self.known_default(at, there).unwrap_or(usual)
    }

    /// The same as far as this repository knows: a clone keeps what the remote names. `None`: it does
    /// not.
    fn known_default(&self, at: &RepoAt, there: &There) -> Option<bool> {
        let head = format!("refs/remotes/{}/HEAD", there.remote.as_deref().unwrap_or_default());
        let default = self.ask(at, &["symbolic-ref", "-q", &head]).ok()?;
        Some(default.trim() == there.full)
    }

    /// The same from the remote itself: one that was added by hand never said. One that names none has
    /// one of the usual two.
    fn ask_default(&self, at: &RepoAt, there: &There, watch: &Watch) -> Result<bool, String> {
        let remote = there.remote.as_deref().ok_or("It goes to no remote")?;
        let (args, opts) = (["ls-remote", "--symref", "--", remote, "HEAD"], self.net(&at.root));
        let call = Call { watch: Some(watch), ..Call::new(&args, &at.root, &opts) };
        let out = self.run(&call).map_err(not_run)?;
        if out.code != 0 {
            return Err(why(&out.stderr, "git ls-remote failed"));
        }
        let name = |line: &str| {
            Some(line.strip_prefix("ref: refs/heads/")?.strip_suffix("\tHEAD")?.to_owned())
        };
        Ok(match out.stdout.lines().find_map(name) {
            Some(default) => default == there.name,
            None => DEFAULTS.contains(&there.name.as_str()),
        })
    }

    /// Asks `remote`, or all of them, what is new. What is gone there goes from `refs/remotes/` too.
    /// The local branches, the tags and the rest stay as they are, whatever the remote's settings say
    /// ([`Reach`]).
    pub fn fetch(&self, at: &RepoAt, remote: Option<&str>, watch: &Watch) -> Result<(), String> {
        self.gate(&at.root)?;
        let reach = self.reach(&at.root)?;
        let remotes = match remote {
            None if !reach.outside.is_empty() => self.remotes(at)?,
            remote => vec![remote.unwrap_or("--all").to_owned()],
        };
        let mut done = Ok(());
        for remote in &remotes {
            let asked = self.fetch_one(at, remote, &reach, watch);
            done = done.and(asked);
        }
        done
    }

    /// `remote`: `--all` too, where none of them writes outside `refs/remotes/`.
    fn fetch_one(
        &self,
        at: &RepoAt,
        remote: &str,
        reach: &Reach,
        watch: &Watch,
    ) -> Result<(), String> {
        let mut args = vec!["fetch", "--prune"];
        // Only where it says something: an older git on a server does not know the word.
        args.extend(reach.prunes_tags.then_some("--no-prune-tags"));
        match remote {
            "--all" => args.push(remote),
            _ => args.extend(reach.only_known(remote)?),
        }
        let opts = self.net(&at.root);
        let call = Call { watch: Some(watch), ..Call::new(&args, &at.root, &opts) };
        worked("fetch", self.write(&call))
    }

    /// What the settings let a fetch write.
    pub(crate) fn reach(&self, root: &str) -> Result<Reach, String> {
        let args = ["config", "-z", "--get-regexp", r"^(remote\..*|fetch)\.(fetch|prunetags)$"];
        let out = self.run(&Call::new(&args, root, &LOCAL)).map_err(not_run)?;
        match out.code {
            0 => Ok(Reach::of(&out.stdout)),
            // There is no such setting.
            1 => Ok(Reach::default()),
            _ => Err(failure(&out.stderr, "git config failed")),
        }
    }

    /// Whether `branch` is still the one checked out: a fetch or a question may take a while, and an
    /// agent may switch meanwhile.
    pub(crate) fn still_on(&self, at: &RepoAt, branch: &str) -> Result<(), String> {
        let head = self.ask(at, &["symbolic-ref", "-q", "HEAD"]).unwrap_or_default();
        if head.trim().strip_prefix("refs/heads/") == Some(branch) {
            return Ok(());
        }
        Err(BRANCH_MOVED.into())
    }

    /// Takes in what `from` has into `branch`, the one checked out, if that is all there is to do.
    /// [`Self::fetch`] comes first.
    pub fn pull(&self, at: &RepoAt, branch: &str, from: &str) -> Result<Pulled, String> {
        self.gate(&at.root)?;
        self.still_on(at, branch)?;
        let Some(apart) = self.apart(at, "HEAD", from)? else {
            return Err("That branch is gone from the remote".into());
        };
        match (apart.ahead, apart.behind) {
            (_, 0) => Ok(Pulled::UpToDate),
            (0, new) => {
                self.may_step(at, &[&format!("HEAD..{from}")])?;
                let args = ["merge", "--ff-only", from];
                let call = Call::new(&args, &at.root, &HOOKS);
                let ran = self.write_while(&call, || self.still_on(at, branch))?;
                worked("merge", ran).map(|()| Pulled::New(new))
            }
            _ => Ok(Pulled::Apart(apart)),
        }
    }

    /// Merges `from` into `branch`, the one checked out.
    pub fn merge(&self, at: &RepoAt, branch: &str, from: &str) -> Result<Ended, String> {
        self.gate(&at.root)?;
        // What is new there, but for what is here already.
        self.may_step(at, &[&format!("HEAD...{from}"), &format!("HEAD..{from}")])?;
        let short = self.short_name(at, from);
        self.join(at, branch, &["merge", "--no-edit", short.unwrap_or(from)])
    }

    /// `origin/main` for the ref `full`, where git takes that for this ref and no other. A merge
    /// writes the name it is given into its message, which goes into everybody's history, and into the
    /// marks of a conflict.
    fn short_name<'a>(&self, at: &RepoAt, full: &'a str) -> Option<&'a str> {
        let short = |start| full.strip_prefix(start);
        let short = short("refs/remotes/").or_else(|| short("refs/heads/"))?;
        let means = self.ask(at, &["rev-parse", "--symbolic-full-name", short]).ok()?;
        (means.trim() == full).then_some(short)
    }

    /// Puts the commits of `branch`, the one checked out, on top of `onto`.
    pub fn rebase(&self, at: &RepoAt, branch: &str, onto: &str) -> Result<Ended, String> {
        self.gate(&at.root)?;
        self.may_step(at, &[&format!("HEAD..{onto}")])?;
        self.may_replay(at, onto)?;
        self.join(at, branch, &["rebase", onto])
    }

    fn join(&self, at: &RepoAt, branch: &str, args: &[&str]) -> Result<Ended, String> {
        self.gate(&at.root)?;
        let still = || match self.operation(at)? {
            Some(open) => Err(open.kind.finish_first().into()),
            None => self.still_on(at, branch),
        };
        still()?;
        let out = self.write_while(&Call::new(args, &at.root, &HOOKS), still)?.map_err(not_run)?;
        if out.code == 0 {
            return Ok(Ended::Done);
        }
        if self.operation(at).map_err(|_| UNCHECKED)?.is_none() {
            return Err(why(&out.stderr, &format!("git {} failed", args[0])));
        }
        Ok(Ended::Stopped(self.why_stopped(at, &out)))
    }

    /// Why an operation stopped, where no conflict says it already.
    pub(crate) fn why_stopped(&self, at: &RepoAt, out: &Output) -> Option<String> {
        if self.has_conflicts(at) {
            return None;
        }
        Some(failure(&out.stderr, "It stopped. See what git status says"))
    }

    pub(crate) fn has_conflicts(&self, at: &RepoAt) -> bool {
        let args = ["ls-files", "--unmerged", "-z"];
        let out = self.run(&Call::new(&args, &at.root, &SCAN));
        out.is_ok_and(|out| !out.stdout.is_empty())
    }

    /// Pushes `branch` to `to`. With `set_upstream` it follows that from then on.
    pub fn push(
        &self,
        at: &RepoAt,
        branch: &str,
        to: &There,
        set_upstream: bool,
        watch: &Watch,
    ) -> Result<Pushed, String> {
        self.send(at, branch, to, set_upstream, None, watch)
    }

    /// What a forced push of `branch` would take away at `to`. `Err` where there will be none. Over the
    /// network only where nothing here says which branch is the remote's default.
    pub fn overwrites(
        &self,
        at: &RepoAt,
        branch: &str,
        to: &There,
        watch: &Watch,
    ) -> Result<Overwrites, String> {
        self.gate(&at.root)?;
        if self.known_default(at, to).map_or_else(|| self.ask_default(at, to, watch), Ok)? {
            return Err(NOT_ON_DEFAULT.into());
        }
        let Some(id) = self.tip_of(at, &to.full) else {
            return Err("There is nothing to overwrite".into());
        };
        let ours = self.tip_of(at, &format!("refs/heads/{branch}")).ok_or(BRANCH_MOVED)?;
        let lost = format!("{ours}..{id}");
        let commits = self.ask(at, &["rev-list", "--count", &lost, "--"])?;
        let count = format!("--max-count={SUBJECTS}");
        let args =
            ["log", "--no-show-signature", "--encoding=UTF-8", "--format=%s", &count, &lost, "--"];
        let subjects = self.ask(at, &args)?.lines().map(one_line).collect();
        Ok(Overwrites { ours, id, commits: commits.trim().parse().unwrap_or(0), subjects })
    }

    /// The commit the ref `name` is at. `None`: there is no such ref.
    fn tip_of(&self, at: &RepoAt, name: &str) -> Option<String> {
        let args = ["rev-parse", "--verify", "-q", &format!("{name}^{{commit}}")];
        self.ask(at, &args).ok().map(|id| id.trim().to_owned())
    }

    /// Pushes `branch` over what is at `to`, if both are still at the commits `shown` was about.
    pub fn force_push(
        &self,
        at: &RepoAt,
        branch: &str,
        to: &There,
        set_upstream: bool,
        shown: &Overwrites,
        watch: &Watch,
    ) -> Result<Pushed, String> {
        self.gate(&at.root)?;
        if self.known_default(at, to) == Some(true) {
            return Err(NOT_ON_DEFAULT.into());
        }
        // An agent may have committed, or thrown commits away, while the question was open.
        if self.tip_of(at, &format!("refs/heads/{branch}")).as_ref() != Some(&shown.ours) {
            return Err(BRANCH_MOVED.into());
        }
        self.send(at, branch, to, set_upstream, Some(&shown.id), watch)
    }

    fn send(
        &self,
        at: &RepoAt,
        branch: &str,
        to: &There,
        set_upstream: bool,
        over: Option<&str>,
        watch: &Watch,
    ) -> Result<Pushed, String> {
        self.gate(&at.root)?;
        let remote = to.remote.as_deref().ok_or("It goes to no remote")?;
        let refs = format!("refs/heads/{branch}:refs/heads/{}", to.name);
        let lease = over.map(|id| format!("--force-with-lease=refs/heads/{}:{id}", to.name));
        let mut args = vec!["push", "--porcelain"];
        args.extend(set_upstream.then_some("--set-upstream"));
        args.extend(lease.as_deref());
        args.extend(["--", remote, &refs]);
        let opts = self.net(&at.root);
        let call = Call { watch: Some(watch), ..Call::new(&args, &at.root, &opts) };
        let ran = self.write(&call).map_err(|failed| match failed {
            Failed::Lost => "Connection lost. The push may have gone through".into(),
            failed => not_run(failed),
        });
        let out = ran?;
        let pushed = answer(&out)?;
        self.hear_name(at, remote, &out.stderr);
        if to.apart.is_none() {
            self.follow(at, remote, to);
        }
        Ok(pushed)
    }

    /// A clone of one branch asks for no other one, so git would not know what was just pushed. It
    /// asks for this one too from now on.
    fn follow(&self, at: &RepoAt, remote: &str, to: &There) {
        if self.ask(at, &["rev-parse", "--verify", "-q", &to.full]).is_ok() {
            return;
        }
        let add = ["remote", "set-branches", "--add", "--", remote, &to.name];
        if self.ask(at, &add).is_ok() {
            // Should it fail, the next one does it.
            let _ = self.fetch(at, Some(remote), &Watch::default());
        }
    }
}

/// What the remotes' settings let a fetch write besides `refs/remotes/`, where git keeps what it knows
/// of them. In a clone made with `--mirror` a remote's branches are the local ones: a fetch there puts
/// them back to where the remote has them and deletes those it does not have.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reach {
    /// The remotes that reach further, each with those of its refspecs that do not.
    pub outside: HashMap<String, Vec<String>>,
    /// A tag the remote does not have goes with a fetch that tidies up.
    prunes_tags: bool,
}

impl Reach {
    /// From `git config -z --get-regexp`: a name, a line break and the value of each setting.
    fn of(stdout: &str) -> Reach {
        let mut reach = Reach::default();
        let mut inside: HashMap<&str, Vec<&str>> = HashMap::new();
        for (key, value) in stdout.split('\0').filter_map(|line| line.split_once('\n')) {
            let remote = key.strip_prefix("remote.").and_then(|key| key.strip_suffix(".fetch"));
            let Some(remote) = remote else {
                reach.prunes_tags = true;
                continue;
            };
            // One without a place here (`refs/heads/x`, `^refs/heads/y`) writes nothing.
            let place = value.split_once(':').map(|(_, place)| place).filter(|it| !it.is_empty());
            if place.is_none_or(|place| place.starts_with("refs/remotes/")) {
                inside.entry(remote).or_default().push(value);
            } else {
                reach.outside.insert(remote.to_owned(), Vec::new());
            }
        }
        for (remote, stays) in &mut reach.outside {
            let own = inside.remove(remote.as_str()).unwrap_or_default();
            // What is only left out says nothing of what to ask for.
            if own.iter().any(|spec| !spec.starts_with('^')) {
                *stays = own.into_iter().map(str::to_owned).collect();
            }
        }
        reach
    }

    /// How a fetch of `remote` ends that writes and tidies up only what is known of it. Refspecs that
    /// are named are all git goes by.
    pub(crate) fn only_known<'a>(&'a self, remote: &'a str) -> Result<Vec<&'a str>, String> {
        match self.outside.get(remote) {
            None => Ok(vec!["--", remote]),
            Some(inside) if inside.is_empty() => Err(OVER_OWN.into()),
            Some(inside) => {
                let named = inside.iter().map(String::as_str);
                Ok(["--refmap=", "--", remote].into_iter().chain(named).collect())
            }
        }
    }
}

/// What came of the call `git <verb>`, which has nothing to answer but that it worked.
fn worked(verb: &str, ran: Result<Output, Failed>) -> Result<(), String> {
    let out = ran.map_err(not_run)?;
    if out.code == 0 { Ok(()) } else { Err(why(&out.stderr, &format!("git {verb} failed"))) }
}

/// What `git push --porcelain` says about the one ref it was given: a flag, the ref at both ends and
/// a summary, with the reason of a refusal in brackets behind it.
fn answer(out: &Output) -> Result<Pushed, String> {
    let mut lines = out.stdout.lines().filter_map(|line| {
        let mut fields = line.splitn(3, '\t');
        Some((fields.next()?, fields.next()?, fields.next()?))
    });
    let said = lines.find(|(flag, refs, _)| flag.chars().count() == 1 && refs.contains(':'));
    match said {
        Some(("!", refs, summary)) => Err(refused(refs, summary, &out.stderr)),
        Some(("=", ..)) if out.code == 0 => Ok(Pushed::UpToDate),
        _ if out.code == 0 => Ok(Pushed::Sent),
        // A hook of the repository, or no way to the remote.
        _ => Err(why(&out.stderr, "git push failed")),
    }
}

/// What servers say of a branch nobody pushes to: each has words of its own.
const PROTECTED: [&str; 5] = [
    "protected branch",
    "protected ref",
    "through a pull request",
    "through pull requests",
    "use a pull request",
];

fn refused(refs: &str, summary: &str, stderr: &str) -> String {
    let reason = summary.rsplit_once(" (").map_or(summary, |(_, reason)| reason);
    let reason = reason.trim().trim_end_matches(')');
    if ["fetch first", "non-fast-forward", "needs force"].contains(&reason) {
        return PULL_FIRST.into();
    }
    if reason == "stale info" {
        return REMOTE_MOVED.into();
    }
    if !summary.contains("[remote rejected]") {
        return format!("Not pushed: {}", one_line(reason));
    }
    // A hook there says why in lines of its own, git only that there was one.
    let said = stderr.lines().filter_map(|line| line.strip_prefix("remote:")).map(str::trim);
    let said: Vec<&str> = said.filter(|line| !line.is_empty()).collect();
    let all = [&said[..], &[summary]].concat().join("\n").to_lowercase();
    if PROTECTED.iter().any(|sign| all.contains(sign)) {
        let to = refs.rsplit(':').next().unwrap_or_default();
        let branch = visible_name(to.strip_prefix("refs/heads/").unwrap_or(to));
        let instead = if all.contains("pull request") { ". Use a pull request" } else { "" };
        return format!("{branch} is protected{instead}");
    }
    let error = said.iter().find(|line| line.starts_with("error:")).or(said.last());
    let reason = error.filter(|_| reason.ends_with("hook declined")).copied().unwrap_or(reason);
    format!("Refused by the server: {}", one_line(reason.trim_start_matches("error:").trim()))
}

/// Whether `why`, of a fetch or a pull, says that the remote gave no answer, or none to this account:
/// that is over once it gives one.
pub fn is_no_answer(why: &str) -> bool {
    CAUSES[..CAUSES.len() - 1].iter().any(|(cause, _)| why.ends_with(cause))
}

/// What to say of a call that failed, without the remote's address, which may hold a password.
pub(crate) fn why(stderr: &str, fallback: &str) -> String {
    let known = CAUSES.iter().find(|(_, signs)| signs.iter().any(|sign| stderr.contains(sign)));
    if let Some((cause, _)) = known {
        return (*cause).into();
    }
    let address = |line: &&str| {
        line.starts_with("To ") || line.starts_with("error: failed to push some refs to")
    };
    let rest: Vec<&str> = stderr.lines().filter(|line| !address(line)).collect();
    failure(&rest.join("\n"), fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there(remote: &str, name: &str, apart: Option<(u32, u32)>) -> There {
        There {
            full: format!("refs/remotes/{remote}/{name}"),
            remote: Some(remote.into()),
            name: name.into(),
            apart: apart.map(|(ahead, behind)| Apart { ahead, behind }),
        }
    }

    /// A branch `x` that goes to `target`, which it follows.
    fn on(target: There) -> Standing {
        Standing {
            branch: Some("x".into()),
            upstream: Some(target.clone()),
            target: Some(target),
            ..Standing::default()
        }
    }

    #[test]
    fn the_next_step_follows_from_where_the_branch_stands() {
        let apart = |ahead, behind| on(there("origin", "x", Some((ahead, behind)))).next_step();
        assert_eq!(apart(0, 0), None);
        assert_eq!(apart(2, 0), Some(Step::Push(2)));
        assert_eq!(apart(0, 3), Some(Step::Pull(3)));
        assert_eq!(apart(2, 3), Some(Step::Sync(Apart { ahead: 2, behind: 3 })));
        let missing = on(there("origin", "x", None));
        assert_eq!(missing.next_step(), Some(Step::Publish));
        assert_eq!(Standing { removed: true, ..missing.clone() }.next_step(), None);
        assert_eq!(Standing { fresh: true, ..missing.clone() }.next_step(), None);
        // No branch, no remote, and several of which none is named.
        assert_eq!(Standing { branch: None, ..missing }.next_step(), None);
        let several = |remotes: &[&str]| Standing {
            remotes: remotes.iter().map(|name| (*name).into()).collect(),
            branch: Some("x".into()),
            ..Standing::default()
        };
        assert_eq!(several(&[]).next_step(), None);
        let two = several(&["me", "you"]);
        assert_eq!((two.next_step(), two.fetch_from()), (Some(Step::Publish), None));
        assert!(two.has_remote());
        assert_eq!(several(&["me"]).fetch_from(), Some("me"));
        assert_eq!(several(&["me", "origin"]).fetch_from(), Some("origin"));
    }

    #[test]
    fn a_remote_that_writes_outside_its_own_refs_is_known_by_its_settings() {
        let of = |lines: &[&str]| {
            let raw: String = lines.iter().map(|line| format!("{line}\0")).collect();
            Reach::of(&raw)
        };
        let usual = "remote.origin.fetch\n+refs/heads/*:refs/remotes/origin/*";
        assert_eq!(of(&[]), Reach::default());
        // Of one branch, of one left out, and what goes nowhere but into `FETCH_HEAD`.
        let some = "remote.a.b.fetch\n+refs/heads/main:refs/remotes/a.b/main";
        let harmless = [usual, some, "remote.a.b.fetch\n^refs/heads/x", "remote.c.fetch\nHEAD"];
        assert_eq!(of(&harmless), Reach::default());
        let outside = |lines: &[&str], remote: &str| of(lines).outside.get(remote).cloned();
        let mirror = "remote.origin.fetch\n+refs/*:refs/*";
        assert_eq!(outside(&[mirror], "origin"), Some(Vec::new()));
        assert_eq!(outside(&[mirror, "remote.origin.fetch\n^refs/pull/*"], "origin"), Some(vec![]));
        let tags = "remote.origin.fetch\n+refs/tags/*:refs/tags/*";
        let left = vec!["+refs/heads/*:refs/remotes/origin/*".to_owned()];
        assert_eq!(outside(&[usual, tags, some], "origin"), Some(left));
        assert_eq!(outside(&[usual, tags, some], "a.b"), None);
        // A name without `refs/` in front is a branch here.
        assert_eq!(outside(&["remote.x.fetch\nmain:main"], "x"), Some(Vec::new()));
        for tags in ["fetch.prunetags\ntrue", "remote.origin.prunetags\ntrue"] {
            assert!(of(&[usual, tags]).prunes_tags && of(&[usual, tags]).outside.is_empty());
        }
    }

    #[test]
    fn a_branch_that_follows_another_remote_than_it_pushes_to_goes_by_both() {
        let with = |mine: (u32, u32), theirs: (u32, u32)| Standing {
            upstream: Some(there("origin", "main", Some(theirs))),
            ..on(there("fork", "x", Some(mine)))
        };
        let from = |standing: &Standing| standing.pull_from().unwrap().shown().to_owned();
        let level = with((0, 0), (0, 2));
        assert_eq!((level.next_step(), from(&level)), (Some(Step::Pull(2)), "origin/main".into()));
        assert_eq!(level.fetch_from(), Some("origin"));
        // Work of its own on top: that is not over with every commit of the others.
        assert_eq!(with((0, 0), (3, 2)).next_step(), None);
        assert_eq!(with((1, 0), (3, 2)).next_step(), Some(Step::Push(1)));
        let behind = with((0, 1), (0, 2));
        assert_eq!((behind.next_step(), from(&behind)), (Some(Step::Pull(1)), "fork/x".into()));
    }

    #[test]
    fn what_git_says_of_a_branch_is_read_field_by_field() {
        let raw =
            "refs/heads/x\0refs/remotes/me/fork/x\0me/fork\0ahead 2, behind 1\0\0me/fork\0\0\n";
        let read = own(raw, "refs/heads/x").unwrap();
        let upstream = read.upstream.unwrap();
        assert_eq!((upstream.name.as_str(), upstream.shown()), ("x", "me/fork/x"));
        assert_eq!(upstream.apart, Some(Apart { ahead: 2, behind: 1 }));
        assert_eq!((read.push, read.push_remote.as_deref()), (None, Some("me/fork")));
        assert_eq!(own(raw, "refs/heads/y"), None);
        // It follows a local branch, and is pushed nowhere.
        let raw = "refs/heads/x\0refs/heads/dev\0.\0behind 4\0\0\0\0\n";
        let read = own(raw, "refs/heads/x").unwrap();
        let upstream = read.upstream.unwrap();
        assert_eq!((upstream.remote, upstream.name.as_str()), (None, "dev"));
        assert_eq!((read.push, read.push_remote), (None, None));
        assert_eq!(apart("gone"), None);
        assert_eq!(apart(""), Some(Apart::default()));
    }

    #[test]
    fn a_push_without_a_ref_of_its_own_goes_to_the_branch_s_own_name() {
        let to = |push_remote: Option<&str>, remotes: &[&str]| {
            let own = Own {
                upstream: Some(there("origin", "main", Some((1, 0)))),
                push_remote: push_remote.map(str::to_owned),
                push: None,
            };
            let remotes: Vec<String> = remotes.iter().map(|name| (*name).into()).collect();
            own_name("feat/x", &own, &remotes).map(|it| it.full)
        };
        assert_eq!(to(Some("fork"), &[]).as_deref(), Some("refs/remotes/fork/feat/x"));
        assert_eq!(to(None, &["a", "origin"]).as_deref(), Some("refs/remotes/origin/feat/x"));
        assert_eq!(to(None, &["a"]).as_deref(), Some("refs/remotes/a/feat/x"));
        assert_eq!(to(None, &["a", "b"]), None);
        assert_eq!(to(Some("https://t:s@example.com/x.git"), &["origin"]), None);
    }

    #[test]
    fn each_answer_of_a_push_has_its_words() {
        let said = |line: &str, code: i32, stderr: &str| {
            let refs = "refs/heads/x:refs/heads/x";
            let stdout = format!("To /tmp/s.git\n{}\nDone\n", line.replace("REFS", refs));
            answer(&Output { code, stdout, stderr: stderr.into(), cut: false })
        };
        assert_eq!(said("*\tREFS\t[new branch]", 0, ""), Ok(Pushed::Sent));
        assert_eq!(said(" \tREFS\t1a..2b", 0, ""), Ok(Pushed::Sent));
        assert_eq!(said("=\tREFS\t[up to date]", 0, ""), Ok(Pushed::UpToDate));
        let no = |summary: &str, stderr: &str| {
            said(&format!("!\tREFS\t{summary}"), 1, stderr).unwrap_err()
        };
        assert_eq!(no("[rejected] (fetch first)", ""), PULL_FIRST);
        assert_eq!(no("[rejected] (non-fast-forward)", ""), PULL_FIRST);
        assert_eq!(no("[rejected] (stale info)", ""), REMOTE_MOVED);
        let hook = "remote: \nremote: no pushes on Fridays        \nTo /tmp/s.git\n";
        let declined = "[remote rejected] (pre-receive hook declined)";
        assert_eq!(no(declined, hook), "Refused by the server: no pushes on Fridays");
        let two = "remote: error: main is protected\nremote: See the rules\n";
        assert_eq!(no(declined, two), "Refused by the server: main is protected");
        assert_eq!(no("[remote rejected] (locked)", hook), "Refused by the server: locked");
        // A branch nobody pushes to, as GitHub and others say it.
        let old = "remote: error: GH006: Protected branch update failed for refs/heads/x.\nremote: \
                   error: Changes must be made through a pull request.\n";
        let by_hook = "[remote rejected] (protected branch hook declined)";
        assert_eq!(no(by_hook, old), "x is protected. Use a pull request");
        let rules = "remote: error: GH013: Repository rule violations found for refs/heads/x.\n\
                     remote: - Changes must be made through a pull request.\n";
        let by_rules = "[remote rejected] (push declined due to repository rule violations)";
        assert_eq!(no(by_rules, rules), "x is protected. Use a pull request");
        let other = "remote: GitLab: You are not allowed to push code to protected branches on this \
                     project.\n";
        assert_eq!(no(declined, other), "x is protected");
        let locked = "remote: error: GH013: Repository rule violations found for refs/heads/x.\n\
                      remote: - Cannot update this protected ref.\n";
        assert_eq!(no(by_rules, locked), "x is protected");
        // A rule about something else.
        let secret = "remote: error: GH013: Repository rule violations found for refs/heads/x.\n\
                      remote: - Push cannot contain secrets\n";
        let line = "Refused by the server: push declined due to repository rule violations";
        assert_eq!(no(by_rules, secret), line);
    }

    #[test]
    fn a_failure_has_its_words_and_never_the_address() {
        let address = "error: failed to push some refs to 'https://me:secret@example.com/x.git'";
        let read = "fatal: could not read Username for 'https://example.com': terminal prompts \
                    disabled";
        assert_eq!(why(read, "x"), SIGN_IN);
        assert_eq!(why("git@example.com: Permission denied (publickey).", "x"), SSH_SIGN_IN);
        assert_eq!(why("ssh: Could not resolve host", "x"), "The remote was not reached");
        // Signed in, and not allowed to: signing in again helps nobody.
        let reach =
            |why: &str| format!("fatal: unable to access 'https://me@example.com/x': {why}");
        let forbidden = reach("The requested URL returned error: 403");
        let over_ssh = "ERROR: Permission to a/b.git denied to me.\nfatal: Could not read from remote \
                        repository.";
        assert_eq!([&forbidden, over_ssh].map(|said| why(said, "x")), [NO_RIGHTS; 2]);
        assert_eq!(why(&reach("The requested URL returned error: 401"), "x"), SIGN_IN);
        for library in [
            "server certificate verification failed. CAfile: none CRLfile: none",
            "SSL certificate problem: self-signed certificate",
            "SSL certificate OpenSSL verify result: self-signed certificate (18)",
            "schannel: next InitializeSecurityContext failed: SEC_E_UNTRUSTED_ROOT (0x80090325)",
            "schannel: next InitializeSecurityContext failed: SEC_E_CERT_EXPIRED (0x80090328)",
            // Another server's.
            "SSL: no alternative certificate subject name matches target hostname 'example.com'",
            "SSL: certificate subject name (a.test) does not match target hostname 'example.com'",
        ] {
            assert_eq!(why(&reach(library), "x"), BAD_CERTIFICATE);
        }
        let gone = "fatal: '/tmp/far.git' does not appear to be a git repository\nfatal: Could not \
                    read from remote repository.";
        assert_eq!(why(gone, "x"), "The remote was not found");
        let gone = "fatal: repository 'https://example.test/a/b.git/' not found";
        assert_eq!(why(gone, "x"), "The remote was not found");
        let merge = "error: Your local changes to the following files would be overwritten by \
                     merge:\n\ta.txt";
        assert_eq!(why(merge, "x"), COMMIT_FIRST);
        assert!(is_no_answer(&format!("Committed 1 file. {SIGN_IN}")));
        assert!(!is_no_answer(COMMIT_FIRST) && !is_no_answer("tests are red"));
        // A hook here says why, and git only that it failed.
        let hook = format!("tests are red\n{address}\n");
        assert_eq!(why(&hook, "x"), "tests are red");
        assert_eq!(why(address, "git push failed"), "git push failed");
    }
}
