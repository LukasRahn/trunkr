//! The one way into git for the badge and its menu (Electron's `src/main/git-service.ts`).
//!
//! A folder the user opens is untrusted input: its `.git/config` can name commands git starts on
//! its own. Two halves keep that shut:
//! - Every call goes through [`Git::run`], which puts [`UNTRUSTED_REPO_ARGS`] in front. An
//!   fsmonitor hook is a command `git status` starts, and a command-line `-c` beats every config
//!   file.
//! - The trust gate: in a repository the user has not vouched for on this device, nothing runs but
//!   the root probe (`rev-parse --show-toplevel --is-inside-work-tree`), which converts no file and
//!   so starts no filter driver; in a lane of a trusted repository, also the `rev-parse` that tells
//!   whether it is one (`Git::lane_root`). `filter.<name>.clean` carries a name only the folder
//!   knows, so no `-c` switches it off; [`Git::status`] and every menu action refuse instead.
//! - Even the probe reads the folder's config, with its includes, and goes where it points: a
//!   share there is an SMB login on Windows. [`preflight`] reads all that first, and in a folder
//!   whose files name anything outside the probe does not run.
//!
//! What the gate cannot cover: a `git status` the user types in the pane (their own shell), and
//! filters and hooks in a TRUSTED repository, which run as git runs them.
//!
//! The service works per repository, not per pane: which pane is in which repository, the poll and
//! the status cache come with the badge. After an action, its caller refreshes the status.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use manifold_core::diff_lines::{DiffLine, added_lines, diff_lines};
use manifold_core::git_names::{validate_branch_name, worktree_path};
use manifold_core::js::js_space;
use manifold_core::path_links::is_network_path;
use manifold_core::sftp::visible_name;

use crate::lanes::{
    DIFF_ARGS, GIT_DIRS_ARGS, LaneFile, MAX_DIFF_BYTES, is_binary_diff, is_linked_git_dir,
    is_object_id, parse_changes,
};
use crate::preflight;
use crate::status::{GitStatus, parse_status_v2};
use crate::trust::{TrustStore, UNTRUSTED_ACTION_MESSAGE};
use crate::worktrees::{
    LIST_ARGS, MERGED_ARGS, Row, build_rows, parse_list, parse_names, plan_removal,
    removal_needs_force, same_path,
};

/// In front of every git call: switches off `core.fsmonitor`, a command `git status` would start.
/// It carries into submodules too.
pub const UNTRUSTED_REPO_ARGS: [&str; 2] = ["-c", "core.fsmonitor="];

/// `--no-optional-locks`: no `index.lock`, which would race an agent's own git in the repository.
/// `core.quotepath=false`: non-ASCII paths verbatim.
const STATUS_ARGS: [&str; 7] = [
    "--no-optional-locks",
    "-c",
    "core.quotepath=false",
    "status",
    "--porcelain=v2",
    "--branch",
    "-z",
];

/// The one call before the trust decision. `--is-inside-work-tree` is load-bearing: a
/// `.git/config` can set `core.worktree`, and git then names THAT path as the toplevel, from a
/// folder nowhere near it. Without the check a prepared download could name a repository the user
/// trusted, pass the gate, and point every menu action at it.
const ROOT_PROBE: [&str; 3] = ["rev-parse", "--show-toplevel", "--is-inside-work-tree"];

const COULD_NOT_RUN: &str = "Could not run git";
const WORKTREE_GONE: &str = "This worktree is gone";
const DID_NOT_FINISH: &str = "git did not finish";

/// The message for a call that did not run to an exit code.
fn not_run(failed: Failed) -> String {
    match failed {
        Failed::Spawn => COULD_NOT_RUN.into(),
        Failed::TimedOut => DID_NOT_FINISH.into(),
    }
}

/// What one git run printed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// git did not run to an exit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    /// git could not start (not installed), or ended without an exit code.
    Spawn,
    /// Killed at its timeout. That says nothing about git being there: a cold disk or a virus scan
    /// can take one call past it.
    TimedOut,
}

/// How long one call may take, what it adds to the environment, and how much of each output it
/// keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opts {
    pub timeout: Duration,
    pub env: &'static [(&'static str, &'static str)],
    /// Past this many bytes the rest is read and dropped, and the output holds one byte more, so a
    /// caller can tell.
    pub max_out: usize,
}

/// What a call keeps of each output: more than any answer here needs, and the memory stays bounded.
const MAX_OUT: usize = 64 * 1024 * 1024;

/// Every local call: they finish in milliseconds.
pub const LOCAL: Opts = Opts { timeout: Duration::from_secs(4), env: &[], max_out: MAX_OUT };

/// `pull` goes over the network. No prompt: a remote that wants a password fails at once instead
/// of waiting for an answer nobody can give, and without that a longer timeout is a longer hang.
pub const PULL: Opts = Opts {
    timeout: Duration::from_secs(60),
    env: &[("GIT_TERMINAL_PROMPT", "0")],
    max_out: MAX_OUT,
};

/// A lane's diff and the badge's status re-hash a whole worktree: longer than [`LOCAL`] in a large
/// repository.
pub const DIFF: Opts = Opts { timeout: Duration::from_secs(20), env: &[], max_out: MAX_OUT };

/// One file's diff: past [`MAX_DIFF_BYTES`] it is not shown anyway.
pub const DIFF_FILE: Opts = Opts { max_out: MAX_DIFF_BYTES, ..DIFF };

/// Calls that rewrite the working tree (worktree add and remove, checkout, branch delete). In a
/// large repository with a virus scan they outlast [`LOCAL`], and a kill half way leaves a
/// half-filled worktree or a stale `index.lock`. No prompt, as [`PULL`].
pub const WRITE: Opts = PULL;

/// Runs `git <args>` in a folder ([`run_git`], or a fake in tests).
pub type Run = Box<dyn Fn(&[&str], &str, &Opts) -> Result<Output, Failed> + Send + Sync>;

/// Why a folder has no repository root to work with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoRoot {
    NotRepo,
    NoGit,
    /// The probe timed out: no verdict, so the next poll asks again.
    Unknown,
    /// The folder's git files name something outside it ([`preflight`]): the probe did not run.
    Unsafe,
}

impl NoRoot {
    /// The sentence a toast shows.
    pub fn message(self) -> &'static str {
        match self {
            NoRoot::NotRepo => "This folder is not a git repository",
            NoRoot::NoGit => "git is not available here",
            NoRoot::Unknown => "git has not responded here yet. Try again",
            NoRoot::Unsafe => "This repository's git files point outside it",
        }
    }
}

/// A pane's repository root, and how the pane got there.
pub struct PaneRoot {
    pub root: String,
    /// The pane reached this repository only through a cwd its shell REPORTED (OSC 7, terminal
    /// output any program can print), away from the one it was opened in.
    pub reported: bool,
}

/// What [`Git::trust`] answers.
#[derive(Debug, PartialEq, Eq)]
pub enum Trust {
    Trusted(String),
    /// Nothing was trusted: ask the user about exactly this folder, and pass the answer back.
    Confirm(String),
    Refused(&'static str),
}

#[derive(Debug, PartialEq, Eq)]
pub struct NewWorktree {
    pub path: String,
    pub branch: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Checkout {
    pub branch: String,
    /// The name was a tag or a commit after all: git checks those out with exit 0 too.
    pub detached: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Removed {
    pub path: String,
    /// The branch deleted with the folder.
    pub branch: Option<String>,
    /// Why a merged branch stayed after all (`git branch -d` refused).
    pub branch_error: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RemoveFailed {
    pub error: String,
    /// git's "the tree has changes, use --force": the one refusal the dialog may offer to override.
    pub needs_force: bool,
}

pub struct Git {
    run: Run,
    trust: Arc<Mutex<TrustStore>>,
}

impl Git {
    /// A root trusted at an earlier start whose folder is gone since is forgotten: a repository put
    /// there later is another one, and asks again. On a thread of its own, as a look at a dead
    /// mount can block for good.
    pub fn new(run: Run, mut trust: TrustStore) -> Git {
        let read = trust.take_read();
        let trust = Arc::new(Mutex::new(trust));
        if !read.is_empty() {
            let store = trust.clone();
            thread::spawn(move || forget_gone(&store, &read));
        }
        Git { run, trust }
    }

    /// The ONLY way to git: every call gets the guard in front.
    fn run(&self, args: &[&str], cwd: &str, opts: &Opts) -> Result<Output, Failed> {
        let argv: Vec<&str> = UNTRUSTED_REPO_ARGS.iter().chain(args).copied().collect();
        (self.run)(&argv, cwd, opts)
    }

    fn store(&self) -> MutexGuard<'_, TrustStore> {
        lock(&self.trust)
    }

    pub fn is_trusted(&self, root: &str) -> bool {
        self.store().is_trusted(root)
    }

    /// Where `cwd`'s repository starts: the one git call that runs before the trust decision. git
    /// answers containment itself rather than a string compare: its toplevel comes back with
    /// symlinks resolved (`/tmp/x` is `/private/tmp/x` on macOS).
    ///
    /// Exactly two lines, read as they are. A `core.worktree` can hold a newline, and git prints
    /// it as is: `/home/u/proj`, newline, `true` would read as a trusted root and a `true` ahead
    /// of git's own `false`. Untrimmed, so a root `x ` or `x\r` is never the folder `x`.
    ///
    /// Not even this runs in a folder whose git files name a path outside ([`preflight`]), and it
    /// runs where that look went: the cwd with its links resolved, not a link that may lead
    /// elsewhere by now.
    pub fn resolve_root(&self, cwd: &str) -> Result<String, NoRoot> {
        let real = preflight::real(Path::new(cwd));
        let real = real.to_str().ok_or(NoRoot::Unsafe)?;
        if preflight::check(Path::new(real)).is_err() {
            return Err(NoRoot::Unsafe);
        }
        let out = match self.run(&ROOT_PROBE, real, &LOCAL) {
            Ok(out) => out,
            Err(Failed::TimedOut) => return Err(NoRoot::Unknown),
            Err(Failed::Spawn) => return Err(NoRoot::NoGit),
        };
        match out.stdout.split('\n').collect::<Vec<_>>().as_slice() {
            [root, "true", ""] if out.code == 0 && !root.is_empty() => Ok((*root).to_owned()),
            _ => Err(NoRoot::NotRepo),
        }
    }

    /// The badge for a repository root. In an untrusted one nothing runs: `git status` is what
    /// starts a hostile clean filter. A failed run keeps `last`, but never a trust prompt: by now
    /// the repository IS trusted.
    pub fn status(&self, root: &str, last: Option<&GitStatus>) -> GitStatus {
        if !self.is_trusted(root) {
            return GitStatus::Untrusted { root: root.to_owned() };
        }
        let last = last.filter(|s| !matches!(s, GitStatus::Untrusted { .. })).cloned();
        match self.run(&STATUS_ARGS, root, &DIFF) {
            Ok(out) if out.code == 0 => GitStatus::Repo(parse_status_v2(&out.stdout)),
            Ok(_) => last.unwrap_or(GitStatus::NotRepo),
            Err(_) => last.unwrap_or(GitStatus::NoGit),
        }
    }

    /// The user vouched for a pane's repository (the badge's prompt). A root the pane reached
    /// only through a reported cwd is not trusted on one click: [`Trust::Confirm`] asks about that
    /// folder by name, and only a call naming it back as `confirmed` trusts it. A name that is not
    /// the root (a stale dialog, another folder) trusts nothing and asks again, for any root.
    pub fn trust(&self, at: &PaneRoot, confirmed: Option<&str>) -> Trust {
        if (at.reported || confirmed.is_some()) && confirmed != Some(at.root.as_str()) {
            return Trust::Confirm(at.root.clone());
        }
        if !self.trust_root(&at.root) {
            return Trust::Refused("This folder cannot be trusted");
        }
        Trust::Trusted(at.root.clone())
    }

    /// Records the trust under the lock and writes it after: a slow disk must not hold up every
    /// [`Self::is_trusted`].
    fn trust_root(&self, root: &str) -> bool {
        let (usable, write) = self.store().record(root);
        if let Some(write) = write {
            write.write();
        }
        usable
    }

    /// Every menu action starts here: checkout, pull and worktree add run the repository's own
    /// filters and hooks, so an untrusted one is not reached by clicking around the badge.
    fn gate(&self, root: &str) -> Result<(), String> {
        if self.is_trusted(root) { Ok(()) } else { Err(UNTRUSTED_ACTION_MESSAGE.into()) }
    }

    /// A new branch in a new worktree beside the repository ([`worktree_path`]). The worktree
    /// inherits the repository's trust: it shares its `.git/config`, so that grants nothing new,
    /// and without it every new worktree would raise a prompt until the user clicks them blind.
    pub fn add_worktree(&self, root: &str, branch: &str) -> Result<NewWorktree, String> {
        self.gate(root)?;
        let branch = branch.trim_matches(js_space);
        if let Some(invalid) = validate_branch_name(branch) {
            return Err(invalid.into());
        }
        let path = worktree_dir(root, branch);
        let args = ["worktree", "add", "-b", branch, &path];
        let out = self.run(&args, root, &WRITE).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git worktree add failed"));
        }
        self.trust_root(&path);
        Ok(NewWorktree { path, branch: branch.to_owned() })
    }

    /// Fast-forwards the repository to its upstream: the one call that goes to the network.
    /// `--ff-only`, because a click in a folder an agent may be working in must never start a merge
    /// or a rebase: this moves HEAD forward or changes nothing and says why. Answers git's last
    /// line, the diffstat after a fast-forward, "Already up to date." otherwise.
    pub fn pull(&self, root: &str) -> Result<String, String> {
        self.gate(root)?;
        let Ok(out) = self.run(&["pull", "--ff-only"], root, &PULL) else {
            return Err("git pull did not finish".into());
        };
        if out.code != 0 {
            return Err(failure(&out.stderr, "git pull failed"));
        }
        Ok(out.stdout.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("Pulled").into())
    }

    /// The local branches, for the switch list. `lstrip=2`, not `:short`: a tag of the same name
    /// makes `:short` print `heads/x`, and checking THAT out detaches HEAD.
    pub fn list_branches(&self, root: &str) -> Result<Vec<String>, String> {
        self.gate(root)?;
        let args = ["for-each-ref", "refs/heads", "--format=%(refname:lstrip=2)"];
        let out = self.run(&args, root, &LOCAL).map_err(|_| COULD_NOT_RUN.to_owned())?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git for-each-ref failed"));
        }
        Ok(parse_names(&out.stdout))
    }

    /// Switches to an existing branch. The trailing `--` means refs only: without it a name that
    /// matches a FILE is a pathspec, and `git checkout README.md` silently reverts that file.
    pub fn checkout_branch(&self, root: &str, branch: &str) -> Result<Checkout, String> {
        self.gate(root)?;
        let branch = branch.trim_matches(js_space);
        if let Some(invalid) = validate_branch_name(branch) {
            return Err(invalid.into());
        }
        let args = ["checkout", branch, "--"];
        let out = self.run(&args, root, &WRITE).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git checkout failed"));
        }
        // HEAD itself is the only honest answer to "did that detach?". When it cannot be asked,
        // say attached rather than claim something uncertain.
        let head = self.run(&["symbolic-ref", "-q", "HEAD"], root, &LOCAL);
        Ok(Checkout { branch: branch.to_owned(), detached: head.is_ok_and(|o| o.code != 0) })
    }

    /// Every worktree of the repository, for "Manage worktrees". `panes` is (pane id, folder) for
    /// every pane in a repository, a terminal's root or an agent pane's folder, to tell which rows
    /// are in use ([`build_rows`]).
    pub fn list_worktrees(&self, root: &str, panes: &[(&str, &str)]) -> Result<Vec<Row>, String> {
        self.gate(root)?;
        self.worktree_rows(root, panes).map(|(rows, _)| rows)
    }

    /// The read half of list and remove, run again before every removal so its refusals go by what
    /// git says now. Answers the rows and the main worktree's path. The merged set is asked there
    /// ([`MERGED_ARGS`]); when that fails every branch reads unmerged, which KEEPS them. Asking
    /// there is no way around the gate: a linked worktree shares the main one's `.git/config`.
    fn worktree_rows(
        &self,
        root: &str,
        panes: &[(&str, &str)],
    ) -> Result<(Vec<Row>, String), String> {
        let mut out = self.run(&LIST_ARGS, root, &LOCAL).map_err(|_| COULD_NOT_RUN.to_owned())?;
        // A git before 2.36 knows no `-z` (a usage error): the list as lines then.
        if out.code == 129 {
            out = self.run(&LIST_ARGS[..3], root, &LOCAL).map_err(|_| COULD_NOT_RUN.to_owned())?;
        }
        if out.code != 0 {
            return Err(failure(&out.stderr, "git worktree list failed"));
        }
        let entries = parse_list(&out.stdout);
        let Some(main) = entries.first().map(|e| e.path.clone()) else {
            return Err("git listed no worktrees for this repository".into());
        };
        let merged = match self.run(&MERGED_ARGS, &main, &LOCAL) {
            Ok(out) if out.code == 0 => parse_names(&out.stdout),
            _ => Vec::new(),
        };
        Ok((build_rows(entries, &merged, panes), main))
    }

    /// The commit the lanes of one launch started from: where `branches` last met. One lane left
    /// meets the main checkout's HEAD and the commit its branch was made at, and the newer meeting
    /// point counts: the second for lanes started in another worktree, main's for a lane rebased
    /// onto it since. Asked there: `root` may be a lane itself, or a worktree older than the
    /// lanes. `branches` are names `git worktree list` gave.
    pub fn lane_base(&self, root: &str, branches: &[String]) -> Result<String, String> {
        self.gate(root)?;
        let (_, main) = self.worktree_rows(root, &[])?;
        let refs: Vec<String> = branches.iter().map(|b| format!("refs/heads/{b}")).collect();
        let mut args = vec!["merge-base", "--octopus"];
        if refs.len() < 2 {
            args.push("HEAD");
        }
        args.extend(refs.iter().map(String::as_str));
        let base = self.merge_base(&args, &main)?;
        let [lane] = refs.as_slice() else { return Ok(base) };
        let Some(made) = self.made_at(lane, &main) else { return Ok(base) };
        let Ok(since) = self.merge_base(&["merge-base", &made, lane], &main) else {
            return Ok(base);
        };
        let newer = self.run(&["merge-base", "--is-ancestor", &base, &since], &main, &LOCAL);
        Ok(if newer.is_ok_and(|out| out.code == 0) { since } else { base })
    }

    /// The commit `git <args>` (a `merge-base`) answers.
    fn merge_base(&self, args: &[&str], main: &str) -> Result<String, String> {
        let out = self.run(args, main, &LOCAL).map_err(not_run)?;
        let base = out.stdout.trim();
        if out.code != 0 || !is_object_id(base) {
            return Err(failure(&out.stderr, "These lanes share no commit"));
        }
        Ok(base.to_owned())
    }

    /// The commit branch ref `r` was made at: the oldest entry of its reflog, when that is the
    /// creation ("branch: Created from HEAD", which `add_worktree`'s `-b` writes). `None` when the
    /// reflog is off or that entry expired.
    fn made_at(&self, r: &str, main: &str) -> Option<String> {
        let args = ["log", "-g", "--format=%H %gs", r, "--"];
        let out = self.run(&args, main, &LOCAL).ok().filter(|out| out.code == 0)?;
        let (id, subject) = out.stdout.lines().rfind(|l| !l.is_empty())?.split_once(' ')?;
        (is_object_id(id) && subject.starts_with("branch: Created from")).then(|| id.to_owned())
    }

    /// What the lane at `path` changed against `base`: its work whether committed or not, then the
    /// files git does not track yet. `path` must BE a worktree: of a folder a removed lane left
    /// behind git would answer for whatever repository encloses it (`taskChanges`).
    pub fn lane_changes(
        &self,
        root: &str,
        path: &str,
        base: &str,
    ) -> Result<Vec<LaneFile>, String> {
        let root = self.lane_root(root, path, base)?;
        let args: Vec<&str> = DIFF_ARGS
            .iter()
            .chain(&["--numstat", "-z", "--no-renames", base, "--"])
            .copied()
            .collect();
        let diff = self.run(&args, &root, &DIFF).map_err(not_run)?;
        if diff.code != 0 {
            return Err(failure(&diff.stderr, "git diff failed"));
        }
        let others = ["ls-files", "--others", "--exclude-standard", "-z"];
        let others = self.run(&others, &root, &DIFF).map_err(not_run)?;
        if others.code != 0 {
            return Err(failure(&others.stderr, "git ls-files failed"));
        }
        // A list cut short would end in half a path.
        if diff.stdout.len() > DIFF.max_out || others.stdout.len() > DIFF.max_out {
            return Err("Too many changes".into());
        }
        Ok(parse_changes(&diff.stdout, &others.stdout))
    }

    /// One file of [`Git::lane_changes`] as rows. `Err` says in a few words why there are none.
    pub fn lane_diff(
        &self,
        root: &str,
        path: &str,
        base: &str,
        file: &LaneFile,
    ) -> Result<Vec<DiffLine>, String> {
        let root = self.lane_root(root, path, base)?;
        if file.untracked {
            return untracked_lines(&root, &file.path);
        }
        // Literal: a file may be called `:(top)x` or `*.rs`. `--` ends the options and revisions.
        let args: Vec<&str> = ["--literal-pathspecs"]
            .iter()
            .chain(&DIFF_ARGS)
            .chain(&[base, "--", file.path.as_str()])
            .copied()
            .collect();
        let out = self.run(&args, &root, &DIFF_FILE).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git diff failed"));
        }
        if out.stdout.len() > MAX_DIFF_BYTES {
            return Err("Too large to show".into());
        }
        if is_binary_diff(&out.stdout) {
            return Err("Binary file".into());
        }
        Ok(diff_lines(&out.stdout))
    }

    /// The gate of the two lane reads. `base` is a full id: it stands before `--`, where anything
    /// else would be read as an option or a ref. `path` is a worktree's own root, and still one of
    /// `repo`'s: an agent owns its worktree, `.git` included, and a git folder of its own there
    /// brings its own config, whose clean filter `git diff` would start. A worktree with no trust
    /// of its own (a lane made outside the app) goes on `repo`'s, as `add_worktree` hands it on,
    /// and until it shows to be one of `repo`'s only `rev-parse` runs there, which like the probe
    /// converts no file.
    ///
    /// shortcut: `repo` is the asking pane's root, so from the swapped lane's own pane this asks
    /// the agent about itself (the badge's `git status` already runs there). Record the git folder
    /// in `add_worktree` to close both. Only an agent confined to its worktree gains from either:
    /// one that can write the repository's `.git/config` needs none of this.
    fn lane_root(&self, repo: &str, path: &str, base: &str) -> Result<String, String> {
        if !is_object_id(base) {
            return Err("Not a commit".into());
        }
        // git cannot even start in a folder that is gone.
        let why = |no: NoRoot| if Path::new(path).is_dir() { no.message() } else { WORKTREE_GONE };
        let root = self.resolve_root(path).map_err(|no| why(no).to_owned())?;
        if !same_path(&root, path) {
            return Err(WORKTREE_GONE.into());
        }
        if !self.is_trusted(&root) {
            self.gate(repo)?;
        }
        let (own, _) = self.git_dirs(&root)?;
        let (_, common) = self.git_dirs(repo)?;
        if !is_linked_git_dir(&own, &common) {
            return Err(WORKTREE_GONE.into());
        }
        Ok(root)
    }

    /// `dir`'s own git folder and the repository's ([`GIT_DIRS_ARGS`]).
    fn git_dirs(&self, dir: &str) -> Result<(String, String), String> {
        let out = self.run(&GIT_DIRS_ARGS, dir, &LOCAL).map_err(not_run)?;
        match (out.code, out.stdout.lines().collect::<Vec<_>>().as_slice()) {
            (0, [own, common]) => Ok(((*own).to_owned(), (*common).to_owned())),
            _ => Err(failure(&out.stderr, "git rev-parse failed")),
        }
    }

    /// Removes one worktree, and its branch only when merged ([`plan_removal`]). The folder goes
    /// first (a branch checked out in a worktree cannot be deleted), both from the main worktree
    /// (removing the folder one stands in fails on its own). A refused `branch -d` still answers
    /// Ok: the folder is gone, which was asked, and `branch_error` says why the branch stayed.
    pub fn remove_worktree(
        &self,
        root: &str,
        panes: &[(&str, &str)],
        path: &str,
        force: bool,
    ) -> Result<Removed, RemoveFailed> {
        let refused = |error: String| RemoveFailed { error, needs_force: false };
        self.gate(root).map_err(refused)?;
        let (rows, main) = self.worktree_rows(root, panes).map_err(refused)?;
        let plan = plan_removal(&rows, path, force).map_err(|e| refused(e.into()))?;
        let args: Vec<&str> = plan.remove_args.iter().map(String::as_str).collect();
        let out = self.run(&args, &main, &WRITE).map_err(|f| refused(not_run(f)))?;
        if out.code != 0 {
            let error = failure(&out.stderr, "git worktree remove failed");
            return Err(RemoveFailed { error, needs_force: removal_needs_force(&out.stderr) });
        }
        // The folder is gone, and its name is predictable: a repository put there later is
        // another one, and asks again.
        let write = self.store().forget(&plan.path);
        if let Some(write) = write {
            write.write();
        }
        let mut removed = Removed { path: plan.path, branch: None, branch_error: None };
        if let Some(branch) = plan.branch {
            let args = ["branch", "-d", "--", &branch];
            removed.branch_error = match self.run(&args, &main, &WRITE) {
                Ok(out) if out.code == 0 => None,
                Ok(out) => Some(failure(&out.stderr, "git branch -d failed")),
                Err(failed) => Some(not_run(failed)),
            };
            removed.branch = removed.branch_error.is_none().then_some(branch);
        }
        Ok(removed)
    }
}

fn lock(store: &Mutex<TrustStore>) -> MutexGuard<'_, TrustStore> {
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Forgets each of `roots` whose folder is gone. A share is not looked at: a look there is a login.
///
/// shortcut: trust names a path, not a folder, so one removed and replaced within one run stays
/// trusted. Store the folder's identity (inode, file id) with its key should that ever matter.
fn forget_gone(store: &Mutex<TrustStore>, roots: &[String]) {
    for root in roots {
        let write =
            if !is_network_path(root) && is_gone(root) { lock(store).forget(root) } else { None };
        if let Some(write) = write {
            write.write();
        }
    }
}

/// Whether the folder `root` names is gone: its parent lists no entry of that name. A parent that
/// cannot be listed (an unplugged drive, an unmounted share) tells nothing, and nor does a failed
/// look at the folder itself: Windows keys are lower case, and a folder with case-sensitive names
/// (WSL's) spells `MyRepo` its own way.
fn is_gone(root: &str) -> bool {
    let path = Path::new(root);
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return false };
    let Ok(mut entries) = fs::read_dir(parent) else { return false };
    let fold = |name: &std::ffi::OsStr| {
        let name = name.to_string_lossy();
        if cfg!(windows) { name.to_lowercase() } else { name.into_owned() }
    };
    let name = fold(name);
    // An entry that cannot be read may be this one.
    !entries.any(|entry| entry.is_err() || entry.is_ok_and(|e| fold(&e.file_name()) == name))
}

/// An untracked file as all-added rows. Only a plain file: a link in an agent's worktree may
/// point anywhere, and this would show what it points at.
fn untracked_lines(root: &str, file: &str) -> Result<Vec<DiffLine>, String> {
    let path = Path::new(root).join(file);
    let unreadable = |_| "Could not read this file".to_owned();
    let meta = fs::symlink_metadata(&path).map_err(unreadable)?;
    // The real path too: a folder on the way may have become a link since the list was read.
    let inside = fs::canonicalize(&path).map_err(unreadable)?;
    if !meta.is_file() || !inside.starts_with(fs::canonicalize(root).map_err(unreadable)?) {
        return Err("Not a plain file".into());
    }
    if meta.len() > MAX_DIFF_BYTES as u64 {
        return Err("Too large to show".into());
    }
    let bytes = fs::read(&path).map_err(unreadable)?;
    if bytes.contains(&0) {
        return Err("Binary file".into());
    }
    Ok(added_lines(&String::from_utf8_lossy(&bytes)))
}

/// The line of git's stderr that names the failure. Not simply the first: git writes progress
/// there too, and first ("Preparing worktree (new branch 'x')" before "fatal: a branch named 'x'
/// already exists"). Falls back to the first line, so a failure git does not prefix still shows.
///
/// A hook or a server may write it: shown with no control or bidi character in force
/// ([`visible_name`]), and cut at [`MAX_ERROR`] characters.
pub fn error_line(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let fatal = lines.iter().find(|l| l.starts_with("fatal:") || l.starts_with("error:"));
    let line = fatal.or(lines.first()).copied().map(visible_name).unwrap_or_default();
    match line.char_indices().nth(MAX_ERROR) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

/// The most of git's line a toast shows: any message of git's own fits.
const MAX_ERROR: usize = 300;

fn failure(stderr: &str, fallback: &str) -> String {
    let line = error_line(stderr);
    if line.is_empty() { fallback.into() } else { line }
}

/// Where [`Git::add_worktree`] puts the worktree for `branch`, as the string git is handed.
fn worktree_dir(root: &str, branch: &str) -> String {
    worktree_path(Path::new(root), branch).to_string_lossy().into_owned()
}

/// The real [`Run`]: `git` by its absolute path ([`git_program`]), no shell, no console window.
/// `opts.timeout` covers the whole call, the pipes included: a hook or filter that leaves a
/// process behind holding them must not hold the caller. At the timeout git ends with all it
/// started ([`Tree`]), and with them the threads that drain the pipes. It repeats
/// [`UNTRUSTED_REPO_ARGS`] at the spawn: [`Git`] puts them in front already, but twice costs git
/// nothing and survives a caller that forgot.
pub fn run_git(args: &[&str], cwd: &str, opts: &Opts) -> Result<Output, Failed> {
    let deadline = Instant::now() + opts.timeout;
    let mut cmd = command(args, cwd, opts).ok_or(Failed::Spawn)?;
    let mut child = cmd.spawn().map_err(|_| Failed::Spawn)?;
    let tree = Tree::of(&child);
    // Both pipes drain on threads of their own, so a full pipe cannot stall git.
    let stdout = drain(child.stdout.take(), opts.max_out);
    let stderr = drain(child.stderr.take(), opts.max_out);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                tree.kill();
                let _ = child.kill();
                let _ = child.wait();
                return Err(Failed::TimedOut);
            }
            Err(_) => return Err(Failed::Spawn),
        }
    };
    let code = status.code().ok_or(Failed::Spawn)?;
    let left = || deadline.saturating_duration_since(Instant::now());
    // git is done, but something it started still holds its output.
    let (Ok(stdout), Ok(stderr)) = (stdout.recv_timeout(left()), stderr.recv_timeout(left()))
    else {
        tree.kill();
        return Err(Failed::TimedOut);
    };
    Ok(Output { code, stdout: text(&stdout), stderr: text(&stderr) })
}

/// What git itself drops when it moves into another repository (`git rev-parse
/// --local-env-vars`), and `GIT_NAMESPACE`, which picks the refs git reads. Started from a hook or
/// a shell with `GIT_DIR` set, the probe would answer for that, not the folder [`preflight`] read.
/// Without `GIT_CONFIG_COUNT` git reads no `GIT_CONFIG_KEY_<n>`. Kept: the user's own settings that
/// name no repository (`GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`, `GIT_CEILING_DIRECTORIES`), which
/// the git they type in a pane goes by too.
const REPO_ENV: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_DIR",
    "GIT_GRAFT_FILE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_INTERNAL_SUPER_PREFIX",
    "GIT_NAMESPACE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
    "GIT_WORK_TREE",
];

/// What [`run_git`] starts. `None`: no git on PATH.
fn command(args: &[&str], cwd: &str, opts: &Opts) -> Option<Command> {
    let mut cmd = Command::new(git_program()?);
    cmd.args(UNTRUSTED_REPO_ARGS).args(args).current_dir(cwd);
    for var in REPO_ENV {
        cmd.env_remove(var);
    }
    cmd.envs(opts.env.iter().copied());
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // A session of its own: no terminal for a prompt to wait on, and one process group to end.
    #[cfg(unix)]
    manifold_core::ssh::own_session(&mut cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: git is a console program, and the app has no console to lend it.
        cmd.creation_flags(0x0800_0000);
    }
    Some(cmd)
}

/// git and everything it started, to end together at a timeout: a killed `git pull` would leave
/// its `ssh`, a hook or a filter running, holding the pipes and maybe a prompt. On Unix git leads
/// a session of its own ([`command`]), so its process group is the tree.
#[cfg(unix)]
struct Tree(libc::pid_t);

#[cfg(unix)]
impl Tree {
    fn of(child: &Child) -> Tree {
        Tree(child.id() as libc::pid_t)
    }

    /// shortcut: once git itself is reaped, a pid wrap in this very moment could hit another
    /// group (as in `manifold_acp`); `waitid` with WNOWAIT closes that, should it ever matter.
    fn kill(&self) {
        // SAFETY: a plain signal to git's own process group.
        unsafe { libc::kill(-self.0, libc::SIGKILL) };
    }
}

/// On Windows, a job: what git starts joins it too. Not kill-on-close, so what git leaves running
/// on purpose after a normal end (a credential cache) stays.
///
/// shortcut: git joins right after the spawn, so a child it starts before that stays outside (the
/// Git for Windows launcher starts the real git within milliseconds). Should that ever show:
/// spawn with CREATE_SUSPENDED, join, then resume git's thread (a Toolhelp32 thread snapshot,
/// `OpenThread` with THREAD_SUSPEND_RESUME, `ResumeThread`).
#[cfg(windows)]
struct Tree(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Tree {
    fn of(child: &Child) -> Tree {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        // SAFETY: a fresh job, closed below or in `drop`; the child's handle is open while `child`
        // is.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !job.is_null() && AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) == 0
            {
                CloseHandle(job);
                return Tree(std::ptr::null_mut());
            }
            Tree(job)
        }
    }

    fn kill(&self) {
        if !self.0.is_null() {
            // SAFETY: the job's handle is open until `drop`.
            unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1) };
        }
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: opened in `of`, closed only here.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
        }
    }
}

/// `git` on PATH, by its absolute path. On Unix a bare name is looked up AFTER the change into
/// the opened folder, so a relative PATH entry (`.`, an empty one) would run that folder's own
/// `git` before any trust decision: only absolute entries count.
#[cfg(unix)]
fn git_program() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH")?;
    let dirs = std::env::split_paths(&path).filter(|dir| dir.is_absolute());
    let executable = |git: &PathBuf| {
        git.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    dirs.map(|dir| dir.join("git")).find(executable)
}

/// Windows never looks in the current folder for a program, so the name is enough.
#[cfg(not(unix))]
fn git_program() -> Option<PathBuf> {
    Some(PathBuf::from("git"))
}

/// Reads a pipe to its end on a thread of its own and hands over its first `max` bytes, and one
/// more when there were more. The rest is read and dropped: git must not stall on a full pipe.
fn drain(pipe: Option<impl Read + Send + 'static>, max: usize) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = (&mut pipe).take(max as u64 + 1).read_to_end(&mut bytes);
            let _ = io::copy(&mut pipe, &mut io::sink());
        }
        let _ = tx.send(bytes);
    });
    rx
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::RepoStatus;
    use crate::trust::trust_key;
    use crate::worktrees::SHOW_UNTRACKED;
    use manifold_config::repair::Platform;
    use std::ffi::OsStr;
    use std::fs;

    const REV_PARSE_OK: &str = "/repo\ntrue\n";
    const STATUS: &str = "# branch.oid a\0# branch.head main\0";
    const TAKEN: &str =
        "Preparing worktree (new branch 'feat')\nfatal: a branch named 'feat' already exists\n";

    /// One call as the fake git saw it: the argv WITH the guard, where and how it ran.
    #[derive(Clone, Debug)]
    struct Call {
        argv: Vec<String>,
        cwd: String,
        opts: Opts,
    }

    impl Call {
        /// The command without the guard, as one line.
        fn line(&self) -> String {
            let line = self.argv[2..].join(" ");
            let opts = SHOW_UNTRACKED.join(" ") + " ";
            line.strip_prefix(&opts).unwrap_or(&line).to_owned()
        }
    }

    type Calls = Arc<Mutex<Vec<Call>>>;

    fn ok(stdout: &str) -> Result<Output, Failed> {
        Ok(Output { code: 0, stdout: stdout.into(), stderr: String::new() })
    }

    fn fail(code: i32, stderr: &str) -> Result<Output, Failed> {
        Ok(Output { code, stdout: String::new(), stderr: stderr.into() })
    }

    /// A service on a fake git that trusts `trusted`. `answer` gets the argv without the guard.
    fn make(
        trusted: &[&str],
        answer: impl Fn(&[&str], &str) -> Result<Output, Failed> + Send + Sync + 'static,
    ) -> (Git, Calls) {
        let calls = Calls::default();
        let seen = calls.clone();
        let run: Run = Box::new(move |argv: &[&str], cwd: &str, opts: &Opts| {
            let recorded = argv.iter().map(|a| a.to_string()).collect();
            seen.lock().unwrap().push(Call { argv: recorded, cwd: cwd.into(), opts: *opts });
            let args = argv.strip_prefix(&UNTRUSTED_REPO_ARGS[..]).unwrap_or(argv);
            answer(args.strip_prefix(&SHOW_UNTRACKED[..]).unwrap_or(args), cwd)
        });
        let mut store = TrustStore::open(None, Platform::Linux);
        for root in trusted {
            store.trust(root);
        }
        (Git::new(run, store), calls)
    }

    fn lines(calls: &Calls) -> Vec<String> {
        calls.lock().unwrap().iter().map(Call::line).collect()
    }

    /// The root probe answers /repo, everything else a clean status: a gated call cannot fail for
    /// want of an answer, so an assertion that it did not run is about the gate.
    fn repo(args: &[&str], _: &str) -> Result<Output, Failed> {
        if args[0] == "rev-parse" { ok(REV_PARSE_OK) } else { ok(STATUS) }
    }

    const WT_LIST: &str = "worktree /repo\nHEAD aaa\nbranch refs/heads/develop\n\n\
        worktree /repo.worktrees/done\nHEAD bbb\nbranch refs/heads/mani/done\n\n\
        worktree /repo.worktrees/open\nHEAD ccc\nbranch refs/heads/mani/open\n";

    /// A repository with three worktrees, of which `mani/done` is merged.
    fn worktrees(args: &[&str], _: &str) -> Result<Output, Failed> {
        match args {
            ["rev-parse", ..] => ok(REV_PARSE_OK),
            ["worktree", "list", ..] => ok(WT_LIST),
            ["for-each-ref", ..] => ok("develop\nmani/done\n"),
            _ => ok(""),
        }
    }

    fn at(root: &str, reported: bool) -> PaneRoot {
        PaneRoot { root: root.into(), reported }
    }

    #[test]
    fn the_root_probe_is_one_call_that_also_asks_for_containment() {
        let (git, calls) = make(&[], repo);
        assert_eq!(git.resolve_root("/repo/sub"), Ok("/repo".into()));
        assert_eq!(lines(&calls), ["rev-parse --show-toplevel --is-inside-work-tree"]);
        assert_eq!(calls.lock().unwrap()[0].cwd, "/repo/sub");
    }

    #[test]
    fn a_toplevel_the_folder_is_not_inside_is_no_repository() {
        // A `.git/config` with `core.worktree` names that path, even a trusted repository.
        let (git, _) = make(&["/somewhere/else"], |_, _| ok("/somewhere/else\nfalse\n"));
        assert_eq!(git.resolve_root("/downloads/x"), Err(NoRoot::NotRepo));
        let (git, _) = make(&["/somewhere/else"], |_, _| ok("/somewhere/else\ntrue\n"));
        assert_eq!(git.resolve_root("/downloads/x"), Ok("/somewhere/else".into()));
    }

    #[test]
    fn a_root_with_a_newline_cannot_pass_for_a_trusted_one() {
        // `core.worktree = "/repo\ntrue"`, probed from outside it: git's own `false` comes third.
        let (git, _) = make(&["/repo"], |_, _| ok("/repo\ntrue\nfalse\n"));
        assert_eq!(git.resolve_root("/downloads/x"), Err(NoRoot::NotRepo));
        // Read as printed: a trailing space is part of the folder's name, and so is a `\r`.
        let (git, _) = make(&[], |_, _| ok("/repo \ntrue\n"));
        assert_eq!(git.resolve_root("/x"), Ok("/repo ".into()));
        let (git, _) = make(&["/repo"], |_, _| ok("/repo\r\ntrue\n"));
        assert_eq!(git.resolve_root("/x"), Ok("/repo\r".into()));
        let (git, _) = make(&["/repo"], |_, _| ok("/repo\ntrue\r\n"));
        assert_eq!(git.resolve_root("/x"), Err(NoRoot::NotRepo));
    }

    #[test]
    fn the_probe_runs_where_the_look_went_not_where_the_path_leads_by_now() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("a")).unwrap();
        fs::create_dir(tmp.path().join("b")).unwrap();
        let written = tmp.path().join("a").join("..").join("b");
        let (git, calls) = make(&[], repo);
        git.resolve_root(written.to_str().unwrap()).unwrap();
        let real = preflight::real(&tmp.path().join("b"));
        assert_eq!(calls.lock().unwrap()[0].cwd, real.to_str().unwrap());
    }

    #[test]
    fn each_state_without_a_repository_has_its_own_words() {
        let cases = [
            (fail(128, "fatal: not a git repository"), NoRoot::NotRepo),
            (Err(Failed::Spawn), NoRoot::NoGit),
            (Err(Failed::TimedOut), NoRoot::Unknown),
        ];
        for (answer, verdict) in cases {
            let (git, _) = make(&[], move |_, _| answer.clone());
            assert_eq!(git.resolve_root("/x"), Err(verdict));
        }
        assert_eq!(NoRoot::NotRepo.message(), "This folder is not a git repository");
        assert_eq!(NoRoot::NoGit.message(), "git is not available here");
        assert_eq!(NoRoot::Unknown.message(), "git has not responded here yet. Try again");
        assert_eq!(NoRoot::Unsafe.message(), "This repository's git files point outside it");
    }

    #[test]
    fn a_folder_whose_config_includes_another_file_gets_no_probe() {
        let tmp = tempfile::tempdir().unwrap();
        let dot = tmp.path().join(".git");
        fs::create_dir(&dot).unwrap();
        fs::write(dot.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(dot.join("config"), "[include]\n\tpath = //attacker.example/s/x\n").unwrap();
        let (git, calls) = make(&[], repo);
        assert_eq!(git.resolve_root(tmp.path().to_str().unwrap()), Err(NoRoot::Unsafe));
        assert!(lines(&calls).is_empty());
    }

    #[test]
    fn an_untrusted_repository_gets_the_prompt_and_no_status_run() {
        let (git, calls) = make(&[], repo);
        let root = git.resolve_root("/repo/sub").unwrap();
        assert_eq!(git.status(&root, None), GitStatus::Untrusted { root: "/repo".into() });
        assert_eq!(lines(&calls), ["rev-parse --show-toplevel --is-inside-work-tree"]);
    }

    #[test]
    fn a_trusted_repository_gets_its_status() {
        let (git, calls) = make(&["/repo"], repo);
        assert_eq!(git.status("/repo", None), GitStatus::Repo(parse_status_v2(STATUS)));
        let status =
            "--no-optional-locks -c core.quotepath=false status --porcelain=v2 --branch -z";
        assert_eq!(lines(&calls), [status]);
        let call = calls.lock().unwrap()[0].clone();
        // A big repository's status passes LOCAL's 4 s, and a killed one drops the badge.
        assert_eq!((call.cwd.as_str(), call.opts), ("/repo", DIFF));
    }

    #[test]
    fn a_failed_status_keeps_the_last_one_but_never_the_trust_prompt() {
        let main = RepoStatus { branch: Some("main".into()), ..Default::default() };
        let last = GitStatus::Repo(main);
        let prompt = GitStatus::Untrusted { root: "/repo".into() };
        let (git, _) = make(&["/repo"], |_, _| fail(128, "fatal: boom"));
        assert_eq!(git.status("/repo", Some(&last)), last);
        assert_eq!(git.status("/repo", Some(&prompt)), GitStatus::NotRepo);
        let (git, _) = make(&["/repo"], |_, _| Err(Failed::Spawn));
        assert_eq!(git.status("/repo", Some(&prompt)), GitStatus::NoGit);
    }

    #[test]
    fn trusting_records_the_decision_and_the_status_runs_after() {
        let (git, calls) = make(&[], repo);
        assert_eq!(git.trust(&at("/repo", false), None), Trust::Trusted("/repo".into()));
        assert!(git.is_trusted("/repo"));
        assert!(lines(&calls).is_empty());
        assert_eq!(git.status("/repo", None), GitStatus::Repo(parse_status_v2(STATUS)));
    }

    #[test]
    fn a_reported_folder_is_trusted_only_when_named_back() {
        let (git, _) = make(&[], repo);
        let reported = at("/downloads/x", true);
        let confirm = Trust::Confirm("/downloads/x".into());
        assert_eq!(git.trust(&reported, None), confirm);
        assert_eq!(git.trust(&reported, Some("/other")), confirm);
        assert!(!git.is_trusted("/downloads/x") && !git.is_trusted("/other"));
        let trusted = Trust::Trusted("/downloads/x".into());
        assert_eq!(git.trust(&reported, Some("/downloads/x")), trusted);
        assert!(git.is_trusted("/downloads/x"));
    }

    #[test]
    fn a_yes_about_one_folder_never_trusts_another() {
        let (git, _) = make(&[], repo);
        let stale = git.trust(&at("/repo", false), Some("/elsewhere"));
        assert_eq!(stale, Trust::Confirm("/repo".into()));
        assert!(!git.is_trusted("/repo") && !git.is_trusted("/elsewhere"));
    }

    #[test]
    fn a_root_the_store_refuses_is_reported_not_swallowed() {
        let (git, _) = make(&[], repo);
        let refused = Trust::Refused("This folder cannot be trusted");
        assert_eq!(git.trust(&at("/", false), None), refused);
    }

    #[test]
    fn every_menu_action_refuses_an_untrusted_repository_without_running_git() {
        let (git, calls) = make(&[], repo);
        let refused = Some(UNTRUSTED_ACTION_MESSAGE.to_owned());
        assert_eq!(git.list_branches("/repo").err(), refused);
        assert_eq!(git.checkout_branch("/repo", "main").err(), refused);
        assert_eq!(git.pull("/repo").err(), refused);
        assert_eq!(git.add_worktree("/repo", "feat").err(), refused);
        assert_eq!(git.list_worktrees("/repo", &[]).err(), refused);
        let removed = git.remove_worktree("/repo", &[], "/repo.worktrees/feat", false);
        assert_eq!(removed.err().map(|e| e.error), refused);
        assert!(lines(&calls).is_empty());
    }

    #[test]
    fn a_new_worktree_goes_beside_the_repository_and_inherits_its_trust() {
        let (git, calls) = make(&["/repo"], repo);
        let path = worktree_dir("/repo", "mani/otto");
        let new = git.add_worktree("/repo", " mani/otto ").unwrap();
        assert_eq!(new, NewWorktree { path: path.clone(), branch: "mani/otto".into() });
        assert_eq!(lines(&calls), [format!("worktree add -b mani/otto {path}")]);
        let call = calls.lock().unwrap()[0].clone();
        assert_eq!((call.cwd.as_str(), call.opts), ("/repo", WRITE));
        assert!(git.is_trusted(&path));
    }

    #[test]
    fn a_bad_branch_name_never_reaches_git() {
        let (git, calls) = make(&["/repo"], repo);
        assert!(git.add_worktree("/repo", "-rf").is_err());
        assert!(git.checkout_branch("/repo", "-rf").is_err());
        assert!(lines(&calls).is_empty());
    }

    #[test]
    fn a_failed_add_names_the_failure_and_trusts_nothing() {
        let (git, _) = make(&["/repo"], |_, _| fail(255, TAKEN));
        let taken = "fatal: a branch named 'feat' already exists";
        assert_eq!(git.add_worktree("/repo", "feat"), Err(taken.into()));
        assert!(!git.is_trusted(&worktree_dir("/repo", "feat")));
        let (git, _) = make(&["/repo"], |_, _| fail(128, "something went sideways\n"));
        assert_eq!(git.add_worktree("/repo", "feat"), Err("something went sideways".into()));
    }

    #[test]
    fn pull_fast_forwards_only_with_a_longer_timeout_and_no_prompt() {
        let ff = "Updating 213633e..17a7b99\nFast-forward\n a.txt | 1 +\n \
                  1 file changed, 1 insertion(+)\n";
        let (git, calls) = make(&["/repo"], move |_, _| ok(ff));
        assert_eq!(git.pull("/repo"), Ok("1 file changed, 1 insertion(+)".into()));
        assert_eq!(lines(&calls), ["pull --ff-only"]);
        let opts = calls.lock().unwrap()[0].opts;
        assert!(opts.timeout > LOCAL.timeout);
        assert_eq!(opts.env, [("GIT_TERMINAL_PROMPT", "0")]);
    }

    #[test]
    fn a_failed_pull_names_the_failure_and_a_dead_one_says_so() {
        let stderr = "From github.com:me/repo\n * branch main -> FETCH_HEAD\n\
                      fatal: Not possible to fast-forward, aborting.\n";
        let (git, _) = make(&["/repo"], move |_, _| fail(1, stderr));
        assert_eq!(git.pull("/repo"), Err("fatal: Not possible to fast-forward, aborting.".into()));
        let (git, _) = make(&["/repo"], |_, _| Err(Failed::TimedOut));
        assert_eq!(git.pull("/repo"), Err("git pull did not finish".into()));
    }

    #[test]
    fn branches_come_from_for_each_ref_with_lstrip() {
        let (git, calls) = make(&["/repo"], |_, _| ok("develop\nfeat/x\nmain\n"));
        let names = vec!["develop".to_owned(), "feat/x".into(), "main".into()];
        assert_eq!(git.list_branches("/repo"), Ok(names));
        assert_eq!(lines(&calls), ["for-each-ref refs/heads --format=%(refname:lstrip=2)"]);
        let (git, _) = make(&["/repo"], |_, _| fail(128, "fatal: broken ref\n"));
        assert_eq!(git.list_branches("/repo"), Err("fatal: broken ref".into()));
    }

    fn attached(args: &[&str], _: &str) -> Result<Output, Failed> {
        if args[0] == "symbolic-ref" { ok("refs/heads/feat/x\n") } else { ok("") }
    }

    fn detached(args: &[&str], _: &str) -> Result<Output, Failed> {
        if args[0] == "symbolic-ref" {
            fail(1, "fatal: ref HEAD is not a symbolic ref")
        } else {
            ok("")
        }
    }

    #[test]
    fn checkout_takes_refs_only_and_tells_a_detached_head() {
        let (git, calls) = make(&["/repo"], attached);
        let attached = Checkout { branch: "feat/x".into(), detached: false };
        assert_eq!(git.checkout_branch("/repo", "feat/x"), Ok(attached));
        assert_eq!(lines(&calls), ["checkout feat/x --", "symbolic-ref -q HEAD"]);
        let (git, _) = make(&["/repo"], detached);
        assert!(git.checkout_branch("/repo", "v1.2.3").unwrap().detached);
        let dirty = "error: Your local changes would be overwritten by checkout.";
        let (git, _) = make(&["/repo"], move |_, _| fail(1, dirty));
        assert_eq!(git.checkout_branch("/repo", "feat/x"), Err(dirty.into()));
    }

    #[test]
    fn worktrees_are_listed_with_merged_asked_in_the_main_worktree() {
        let (git, calls) = make(&["/repo.worktrees/done"], worktrees);
        let panes = [("p1", "/repo.worktrees/open")];
        let rows = git.list_worktrees("/repo.worktrees/done", &panes).unwrap();
        let branches: Vec<_> = rows.iter().map(|r| r.entry.branch.as_deref().unwrap()).collect();
        assert_eq!(branches, ["develop", "mani/done", "mani/open"]);
        assert_eq!(rows.iter().map(|r| r.main).collect::<Vec<_>>(), [true, false, false]);
        assert_eq!(rows.iter().map(|r| r.merged).collect::<Vec<_>>(), [true, true, false]);
        assert_eq!(rows[2].in_use, ["p1"]);
        let calls = calls.lock().unwrap();
        assert_eq!(calls[0].line(), LIST_ARGS.join(" "));
        assert_eq!(calls[0].cwd, "/repo.worktrees/done");
        assert_eq!((calls[1].line(), calls[1].cwd.as_str()), (MERGED_ARGS.join(" "), "/repo"));
    }

    #[test]
    fn one_lane_meets_where_its_branch_was_made_unless_main_s_head_is_newer() {
        // Where the lane meets main's HEAD (`b`), and the commit its branch was made at (`e`).
        let (at_head, at_made) = ("b".repeat(40), "e".repeat(40));
        let made = "c".repeat(40);
        let lane = format!("{} commit: lane\n", "d".repeat(40));
        let created = format!("{lane}{made} branch: Created from HEAD\n");
        let base = |reflog: String, head_is_older: bool| {
            let (head, since) = (at_head.clone(), at_made.clone());
            let (git, calls) = make(&["/repo.worktrees/open"], move |args, cwd| match args {
                ["log", ..] => ok(&reflog),
                ["merge-base", "--is-ancestor", ..] => fail(if head_is_older { 0 } else { 1 }, ""),
                ["merge-base", "--octopus", "HEAD", _] => ok(&head),
                ["merge-base", ..] => ok(&since),
                _ => worktrees(args, cwd),
            });
            let base = git.lane_base("/repo.worktrees/open", &["mani/open".to_owned()]);
            let calls = calls.lock().unwrap();
            let log = calls.iter().find(|c| c.line().starts_with("log -g"));
            assert_eq!(log.map(|c| c.cwd.as_str()), Some("/repo"), "read in the main checkout");
            (base.unwrap(), calls.iter().map(Call::line).collect::<Vec<_>>())
        };
        // Started in another worktree: main's HEAD meets the lane further back.
        let (newer, calls) = base(created.clone(), true);
        assert_eq!(newer, at_made);
        assert!(calls.contains(&format!("merge-base {made} refs/heads/mani/open")));
        assert!(calls.contains(&format!("merge-base --is-ancestor {at_head} {at_made}")));
        // Rebased onto a newer main since: main's changes are not the lane's.
        assert_eq!(base(created, false).0, at_head);
        // Expired down to a commit, or no reflog at all: main's HEAD alone, as before.
        let (expired, calls) = base(lane, true);
        assert_eq!(expired, at_head);
        assert_eq!(calls.iter().filter(|l| l.starts_with("merge-base")).count(), 1);
        assert_eq!(base(String::new(), true).0, at_head);
    }

    #[test]
    fn a_failed_merged_probe_reads_every_branch_unmerged() {
        let (git, _) = make(&["/repo"], |args, cwd| match args {
            ["for-each-ref", ..] => fail(128, "fatal: nope"),
            _ => worktrees(args, cwd),
        });
        assert!(git.list_worktrees("/repo", &[]).unwrap().iter().all(|r| !r.merged));
    }

    #[test]
    fn a_failed_list_names_the_failure() {
        let stderr = "Preparing\nfatal: not a git repository\n";
        let (git, _) = make(&["/repo"], move |_, _| fail(128, stderr));
        assert_eq!(git.list_worktrees("/repo", &[]), Err("fatal: not a git repository".into()));
    }

    #[test]
    fn a_merged_worktree_goes_first_then_its_branch_both_from_the_main_worktree() {
        // The pane sits in a LINKED worktree, so "runs in the main one" can fail.
        let open = "/repo.worktrees/open";
        let (git, calls) = make(&[open], worktrees);
        let removed = git.remove_worktree(open, &[], "/repo.worktrees/done", false).unwrap();
        assert_eq!(removed.path, "/repo.worktrees/done");
        assert_eq!((removed.branch.as_deref(), removed.branch_error), (Some("mani/done"), None));
        let order = ["worktree remove -- /repo.worktrees/done", "branch -d -- mani/done"];
        assert_eq!(lines(&calls)[2..], order);
        let calls = calls.lock().unwrap();
        assert_eq!(calls[0].cwd, open);
        assert!(calls[2..].iter().all(|c| c.cwd == "/repo"));
    }

    #[test]
    fn a_removed_worktree_takes_its_trust_along() {
        let (git, _) = make(&["/repo", "/repo.worktrees/done"], worktrees);
        git.remove_worktree("/repo", &[], "/repo.worktrees/done", false).unwrap();
        assert!(!git.is_trusted("/repo.worktrees/done"));
        assert!(git.is_trusted("/repo"));
    }

    #[test]
    fn force_only_when_asked_and_an_unmerged_branch_is_kept() {
        let (git, calls) = make(&["/repo"], worktrees);
        let kept = git.remove_worktree("/repo", &[], "/repo.worktrees/open", true).unwrap();
        assert_eq!(kept.branch, None);
        assert_eq!(lines(&calls)[2..], ["worktree remove --force -- /repo.worktrees/open"]);
    }

    #[test]
    fn the_main_worktree_and_a_used_one_are_refused_before_any_removal() {
        let (git, calls) = make(&["/repo"], worktrees);
        let main = git.remove_worktree("/repo", &[], "/repo", true).unwrap_err();
        assert_eq!(main.error, "The main worktree cannot be removed");
        let panes = [("p2", "/repo.worktrees/done")];
        let busy = git.remove_worktree("/repo", &panes, "/repo.worktrees/done", false).unwrap_err();
        assert_eq!(busy.error, "A pane is running in this worktree");
        assert!(!lines(&calls).iter().any(|l| l.starts_with("worktree remove")));
    }

    #[test]
    fn a_row_git_no_longer_lists_cannot_be_removed() {
        let (git, _) = make(&["/repo"], |args, cwd| match args {
            ["worktree", "list", ..] => ok("worktree /repo\nHEAD aaa\nbranch refs/heads/develop\n"),
            _ => worktrees(args, cwd),
        });
        let gone = git.remove_worktree("/repo", &[], "/repo.worktrees/done", false).unwrap_err();
        assert_eq!(gone.error, "That worktree is no longer listed");
    }

    #[test]
    fn a_dirty_tree_asks_for_force_and_a_locked_one_does_not() {
        let dirty = "fatal: '/repo.worktrees/done' contains modified or untracked files, \
                     use --force to delete it";
        let (git, _) = make(&["/repo"], move |args, cwd| match args {
            ["worktree", "remove", ..] => fail(128, dirty),
            _ => worktrees(args, cwd),
        });
        let refused = git.remove_worktree("/repo", &[], "/repo.worktrees/done", false);
        assert_eq!(refused, Err(RemoveFailed { error: dirty.into(), needs_force: true }));
        let locked = "fatal: is a locked working tree, use 'remove -f -f'";
        let (git, _) = make(&["/repo"], move |args, cwd| match args {
            ["worktree", "remove", ..] => fail(128, locked),
            _ => worktrees(args, cwd),
        });
        let refused = git.remove_worktree("/repo", &[], "/repo.worktrees/done", false);
        assert_eq!(refused, Err(RemoveFailed { error: locked.into(), needs_force: false }));
    }

    #[test]
    fn a_refused_branch_delete_still_removes_the_folder_and_says_why() {
        let why = "error: the branch 'mani/done' is not fully merged";
        let (git, _) = make(&["/repo"], move |args, cwd| match args {
            ["branch", ..] => fail(1, why),
            _ => worktrees(args, cwd),
        });
        let removed = git.remove_worktree("/repo", &[], "/repo.worktrees/done", false).unwrap();
        assert_eq!((removed.branch, removed.branch_error), (None, Some(why.into())));
    }

    #[test]
    fn calls_that_rewrite_the_tree_get_the_long_timeout_and_say_when_they_did_not_finish() {
        let (git, calls) = make(&["/repo"], worktrees);
        git.checkout_branch("/repo", "main").unwrap();
        git.add_worktree("/repo", "feat-x").unwrap();
        git.remove_worktree("/repo", &[], "/repo.worktrees/done", false).unwrap();
        let calls = calls.lock().unwrap();
        for c in calls.iter() {
            let line = c.line();
            let write = ["checkout", "worktree add", "worktree remove", "branch -d"];
            let want = if write.iter().any(|w| line.starts_with(w)) { WRITE } else { LOCAL };
            assert_eq!(c.opts, want, "{line}");
        }
        assert!(WRITE.timeout > LOCAL.timeout);

        let late = "git did not finish".to_owned();
        let (git, _) = make(&["/repo"], |_, _| Err(Failed::TimedOut));
        assert_eq!(git.checkout_branch("/repo", "main"), Err(late.clone()));
        assert_eq!(git.add_worktree("/repo", "feat"), Err(late.clone()));
        let (git, _) = make(&["/repo"], |args, cwd| match args {
            ["worktree", "remove", ..] => Err(Failed::TimedOut),
            _ => worktrees(args, cwd),
        });
        let refused = git.remove_worktree("/repo", &[], "/repo.worktrees/done", false);
        assert_eq!(refused.unwrap_err().error, late);
        let (git, _) = make(&["/repo"], |args, cwd| match args {
            ["branch", ..] => Err(Failed::TimedOut),
            _ => worktrees(args, cwd),
        });
        let removed = git.remove_worktree("/repo", &[], "/repo.worktrees/done", false).unwrap();
        assert_eq!(removed.branch_error, Some(late));
        let (git, _) = make(&["/repo"], |_, _| Err(Failed::Spawn));
        assert_eq!(git.checkout_branch("/repo", "main"), Err(COULD_NOT_RUN.into()));
    }

    #[test]
    fn every_call_on_every_path_carries_the_guard() {
        let (git, calls) = make(&["/repo"], worktrees);
        git.resolve_root("/repo/sub").unwrap();
        git.status("/repo", None);
        git.list_branches("/repo").unwrap();
        git.checkout_branch("/repo", "main").unwrap();
        git.add_worktree("/repo", "feat-x").unwrap();
        git.pull("/repo").unwrap();
        git.list_worktrees("/repo", &[]).unwrap();
        git.remove_worktree("/repo", &[], "/repo.worktrees/done", false).unwrap();
        let calls = calls.lock().unwrap();
        for sub in ["rev-parse", "status", "for-each-ref", "checkout", "symbolic-ref", "pull"] {
            assert!(calls.iter().any(|c| c.argv.iter().any(|a| a == sub)), "{sub} never ran");
        }
        for sub in ["worktree add", "worktree list", "worktree remove", "branch -d"] {
            assert!(calls.iter().any(|c| c.line().starts_with(sub)), "{sub} never ran");
        }
        assert!(calls.iter().all(|c| c.argv[..2] == UNTRUSTED_REPO_ARGS));
    }

    #[test]
    fn the_guarded_run_is_the_only_way_to_git() {
        let source = include_str!("service.rs");
        let code = &source[..source.find("\nmod tests {").expect("the tests module moved")];
        let needle = ["(self", ".run)("].concat();
        let code: Vec<&str> = code.lines().filter(|l| !l.trim_start().starts_with("//")).collect();
        let sites: Vec<usize> = (0..code.len()).filter(|&i| code[i].contains(&needle)).collect();
        assert_eq!(sites.len(), 1, "git is reached around the guard");
        let wrapper = ["fn run(&self, args: &[&str]", ""].concat();
        let start = code.iter().position(|l| l.contains(&wrapper));
        let start = start.expect("the guarded run() is gone");
        assert!(sites[0] > start && sites[0] <= start + 3, "the call is outside the guarded run()");
        // And nothing starts git but `run_git`, which nothing here calls past the guard.
        let count = |needle: String| code.iter().filter(|l| l.contains(&needle)).count();
        assert_eq!(count(["Command", "::new("].concat()), 1, "git is started outside run_git");
        assert_eq!(count(["run_git", "("].concat()), 1, "run_git is called past the guard");
    }

    #[test]
    fn output_past_its_limit_is_dropped_and_one_byte_more_says_so() {
        let kept = |bytes: &'static [u8]| {
            drain(Some(bytes), 3).recv_timeout(Duration::from_secs(5)).unwrap()
        };
        assert_eq!(kept(&b"abcdef"[..]), b"abcd");
        assert_eq!(kept(&b"abc"[..]), b"abc");
    }

    #[test]
    fn git_gets_none_of_the_repository_variables_of_the_app_s_own_environment() {
        let cmd = command(&["pull"], ".", &PULL).expect("git on PATH");
        let envs: Vec<_> = cmd.get_envs().collect();
        for var in ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_CONFIG_COUNT"] {
            assert!(REPO_ENV.contains(&var), "{var}");
        }
        for var in REPO_ENV {
            assert!(envs.contains(&(OsStr::new(var), None)), "{var} reaches git");
        }
        assert!(envs.contains(&(OsStr::new("GIT_TERMINAL_PROMPT"), Some(OsStr::new("0")))));
    }

    #[test]
    fn a_git_without_z_still_lists_its_worktrees() {
        let (git, calls) = make(&["/repo"], |args, cwd| match args {
            ["worktree", "list", "--porcelain", "-z"] => fail(129, "error: unknown switch `z'"),
            _ => worktrees(args, cwd),
        });
        assert_eq!(git.list_worktrees("/repo", &[]).map(|rows| rows.len()), Ok(3));
        assert_eq!(lines(&calls)[..2], [LIST_ARGS.join(" "), LIST_ARGS[..3].join(" ")]);
    }

    #[test]
    fn a_root_whose_folder_is_gone_since_the_last_start_is_forgotten() {
        let tmp = tempfile::tempdir().unwrap();
        let at = |name: &str| tmp.path().join(name).to_str().unwrap().to_owned();
        // In a case of its own: a Windows key is lower case.
        fs::create_dir(at("Kept")).unwrap();
        // A parent that is not there (an unplugged drive) tells nothing about the folder. Before
        // `gone`, so its verdict is in once `gone` is forgotten.
        let roots = [at("Kept"), at("unplugged/repo"), at("gone")];
        let file = tmp.path().join("repo-trust.json");
        let platform = Platform::current();
        let mut store = TrustStore::open(Some(file.clone()), platform);
        assert!(roots.iter().all(|root| store.trust(root)));
        let run: Run = Box::new(|_: &[&str], _: &str, _: &Opts| -> Result<Output, Failed> {
            Err(Failed::Spawn)
        });
        let git = Git::new(run, TrustStore::open(Some(file.clone()), platform));
        let left = [trust_key(&roots[0], platform), trust_key(&roots[1], platform)];
        let since = Instant::now();
        loop {
            let list = TrustStore::open(Some(file.clone()), platform).list().to_vec();
            if list == left {
                break;
            }
            assert!(since.elapsed() < Duration::from_secs(5), "trusted: {list:?}");
            thread::sleep(Duration::from_millis(10));
        }
        assert!(git.is_trusted(&roots[0]) && git.is_trusted(&roots[1]));
        assert!(!git.is_trusted(&roots[2]));
    }

    #[test]
    fn the_failure_line_is_cut_and_shows_no_control_character() {
        let hook = format!("remote: \x1b[31mno\x1b[0m \u{202e}exe.txt {}\n", "x".repeat(1000));
        let (git, _) = make(&["/repo"], move |_, _| fail(1, &hook));
        let shown = git.pull("/repo").unwrap_err();
        assert!(shown.starts_with("remote: \u{241b}[31mno"), "{shown}");
        assert!(!shown.chars().any(|c| c.is_control() || c == '\u{202e}'), "{shown}");
        assert_eq!(shown.chars().count(), MAX_ERROR + 1);
        assert!(shown.ends_with('\u{2026}'));
    }

    #[test]
    fn the_failure_line_beats_progress_and_falls_back_to_the_first() {
        assert_eq!(error_line(TAKEN), "fatal: a branch named 'feat' already exists");
        assert_eq!(error_line("warning: x\r\nerror: y\r\n"), "error: y");
        assert_eq!(error_line("  plain words  \n"), "plain words");
        assert_eq!(error_line(""), "");
    }
}
