//! The one way into git for the app.
//!
//! A folder the user opens is untrusted input: its `.git/config` can name commands git starts on
//! its own. Two halves keep that shut:
//! - Every call goes through `Git::run`, which puts [`UNTRUSTED_REPO_ARGS`] in front. An
//!   fsmonitor hook is a command `git status` starts, and a command-line `-c` beats every config
//!   file.
//! - The trust gate: in a repository the user has not vouched for on this device, nothing runs but
//!   the root probe (`rev-parse --show-toplevel --is-inside-work-tree`), which converts no file and
//!   so starts no filter driver; in a linked worktree of a trusted repository, also the `rev-parse`
//!   that tells whether it is one ([`Git::adopt_linked`]). `filter.<name>.clean` carries a name only
//!   the folder knows, so no `-c` switches it off; [`Git::status`] and every action refuse instead.
//! - Even the probe reads the folder's config, with its includes, and goes where it points: a
//!   share there is an SMB login on Windows. [`preflight`] reads all that first, and in a folder
//!   whose files name anything outside the probe does not run.
//!
//! A server's git ([`Git::on_server`]) is the same service: the guard and the gate hold as they do
//! here. What reads this disk does not, [`preflight`] among it: a config that names a share makes
//! only Windows log in somewhere. Where a function needs a look at files, [`Disk`] says whose they are.
//!
//! What the gate cannot cover: a `git status` the user types in the pane (their own shell), and
//! filters and hooks in a TRUSTED repository, which run as git runs them.
//!
//! The service works per repository, not per pane: which pane is in which repository, the poll and
//! the last status are the app's. After an action, its caller refreshes the status.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::ffi::OsStr;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use trunkr_core::clock::{epoch_ms, epoch_now_ms};
use trunkr_core::git_names::{
    validate_branch_name, worktree_path, worktree_path_there, worktrees_folder,
};
use trunkr_core::home::age;
use trunkr_core::js::js_space;
use trunkr_core::path_links::{is_network_path, too_long_to_start_in};
use trunkr_core::projects::free_folder;

use crate::branches::Branch;
use crate::clone::remove_made;
use crate::diff::{GIT_DIRS_ARGS, is_linked_git_dir, is_object_id};
use crate::folder_links::Aside;
use crate::folder_move::{Holds, RENAMING};
use crate::github::Repository;
use crate::merged::Taken;
use crate::preflight;
use crate::refresh::Stamp;
use crate::run::{
    Call, Failed, HOOKS, LOCAL, NET, NET_BATCH, Opts, Output, Run, SCAN, UNTRUSTED_REPO_ARGS,
    WRITE, Watch, one_line,
};
use crate::status::{GitStatus, RepoStatus, parse_head_v2};
use crate::trust::{TrustStore, UNTRUSTED_ACTION_MESSAGE};
use crate::worktrees::{
    Entry, LIST_ARGS, MERGED_ARGS, Row, build_rows, parse_list, parse_names, plan_removal,
    removal_needs_force, same_path,
};

/// `--no-optional-locks`: no `index.lock`, which would race an agent's own git in the repository.
/// `core.quotepath=false`: non-ASCII paths verbatim. Only the headers are read, so git need not look
/// for new files or into submodules.
const STATUS_ARGS: [&str; 9] = [
    "--no-optional-locks",
    "-c",
    "core.quotepath=false",
    "status",
    "--porcelain=v2",
    "--branch",
    "-z",
    "--untracked-files=no",
    "--ignore-submodules=all",
];

/// How old a status gets though nothing it depends on seems to have changed: a repository can keep
/// its branches where the look does not see them.
const STATUS_EVERY: Duration = Duration::from_secs(60);

/// The one call before the trust decision. `--is-inside-work-tree` is load-bearing: a
/// `.git/config` can set `core.worktree`, and git then names THAT path as the toplevel, from a
/// folder nowhere near it. Without the check a prepared download could name a repository the user
/// trusted, pass the gate, and point every menu action at it.
const ROOT_PROBE: [&str; 3] = ["rev-parse", "--show-toplevel", "--is-inside-work-tree"];

/// Said where the user was asked about another state of the folder than it is in.
const ANOTHER_BY_NOW: &str = "The folder changed. Try again";
const HAS_ONE: &str = "This folder is in a repository already";
const COULD_NOT_RUN: &str = "Could not run git";
const TOO_LONG: &str = "This folder's path is too long for git";
const DID_NOT_FINISH: &str = "git did not finish";
const LOCKED: &str = "Another git command is running here. Try again";
/// What the line begins with that [`Git::write`] puts behind git's own ones ([`Git::left_over`]).
const LEFT_OVER: &str = "trunkr: ";
const NOT_ADDED: &str = "git worktree add failed";
const IN_USE: &str = "A program still uses the folder";
/// Why git keeps a worktree locked while it makes it.
const IN_THE_MAKING: &str = "initializing";

/// What an action answers that works on this disk alone.
pub const NOT_ON_A_SERVER: &str = "Does not work on a server yet";

/// How long the branch a new worktree starts from may take to fetch.
const FETCH_FIRST: Duration = Duration::from_secs(20);

/// How long the programs that were ended in a worktree have until its folder must be free.
const ENDS_WITHIN: Duration = Duration::from_secs(5);

/// How long a call that writes waits before each new try while another git holds the index.
const LOCK_WAITS: [Duration; 3] =
    [Duration::from_millis(100), Duration::from_millis(300), Duration::from_millis(600)];

/// A lock is as old as this before it may be one a git left behind that is gone.
const OLD_LOCK_MS: u64 = 2 * 60 * 1000;

/// The message for a call that did not run to an exit code.
pub(crate) fn not_run(failed: Failed) -> String {
    match failed {
        Failed::Spawn | Failed::Broken => COULD_NOT_RUN.into(),
        Failed::TimedOut => DID_NOT_FINISH.into(),
        Failed::Cancelled => "Cancelled".into(),
        Failed::NoFolder => NoRoot::NoFolder.message().into(),
        Failed::Lost => "Connection lost".into(),
        Failed::Held => RENAMING.into(),
    }
}

/// Why a folder has no repository root to work with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoRoot {
    NotRepo,
    /// A repository without files of its own: a bare one, or the folder git keeps its things in.
    Bare,
    NoGit,
    /// The probe timed out: no verdict, so the next poll asks again.
    Unknown,
    /// The folder's git files name something outside it ([`preflight`]): the probe did not run.
    Unsafe,
    /// git refuses a repository that belongs to another user, until its `safe.directory` names it.
    Owner,
    /// A server says that there is no such folder.
    NoFolder,
    /// Why git itself does not work here: its own line (a mistake in the user's settings), or ours.
    Failed(String),
}

impl NoRoot {
    /// The sentence shown for it.
    pub fn message(&self) -> &str {
        match self {
            NoRoot::NotRepo => "This folder is not a git repository",
            NoRoot::Bare => "This is a repository without files",
            NoRoot::NoGit => "git is not available here",
            NoRoot::Unknown => "git has not responded here yet. Try again",
            NoRoot::Unsafe => "This repository's git files point outside it",
            NoRoot::Owner => "This folder belongs to another user",
            NoRoot::NoFolder => "The folder is not there",
            NoRoot::Failed(why) => why,
        }
    }
}

/// Whose disk a checkout is on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Disk {
    #[default]
    Here,
    /// A server's, by the id of its SSH profile. Every look at it goes through git.
    Server(Arc<str>),
}

/// A checkout git may be asked about: where it starts, and the two folders git keeps its files in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoAt {
    pub root: String,
    /// This checkout's own: `HEAD`, the index, an operation under way.
    pub git_dir: PathBuf,
    /// The repository's, which all its worktrees share: branches, stashes, the config. The same as
    /// `git_dir` in the main one.
    pub common_dir: PathBuf,
    pub disk: Disk,
}

/// What the key of a checkout on a server begins with ([`RepoAt::key`]). No whole path here does.
pub(crate) const THERE: &str = "ssh:";

impl RepoAt {
    /// The file a git that writes the index makes first, for [`Call::lock`]. `None` on a server:
    /// its git is asked to end, and takes it away itself.
    pub(crate) fn index_lock(&self) -> Option<PathBuf> {
        (self.disk == Disk::Here).then(|| self.git_dir.join("index.lock"))
    }

    /// What tells it from every other checkout, on this disk and on any server: a map's key, never
    /// opened.
    pub fn key(&self) -> String {
        match &self.disk {
            Disk::Here => self.root.clone(),
            Disk::Server(profile) => format!("{THERE}{profile}:{}", self.root),
        }
    }

    /// [`Self::key`] of its repository, the same for all worktrees.
    pub fn repository(&self) -> String {
        let common = self.common_dir.to_string_lossy();
        match &self.disk {
            Disk::Here => common.into_owned(),
            Disk::Server(profile) => format!("{THERE}{profile}:{common}"),
        }
    }
}

/// Why git is not asked about a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoRepo {
    No(NoRoot),
    Untrusted {
        root: String,
    },
    /// Before 2.31, which cannot name its folders as whole paths.
    OldGit,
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

/// The branch a new worktree is on.
#[derive(Clone, Copy, Debug)]
pub enum NewBranch<'a> {
    /// A new one that starts where `base` is.
    From { name: &'a str, base: &'a Branch },
    /// One the repository has.
    Local { name: &'a str },
    /// A new one that follows `remote`'s of the same name.
    Remote { name: &'a str, remote: &'a str },
}

impl<'a> NewBranch<'a> {
    fn name(&self) -> &'a str {
        match *self {
            NewBranch::From { name, .. }
            | NewBranch::Local { name }
            | NewBranch::Remote { name, .. } => name,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct NewWorktree {
    pub path: String,
    pub branch: String,
    /// What went wrong on the way, though the worktree is there.
    pub note: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Removed {
    pub path: String,
    /// The branch deleted with the folder.
    pub branch: Option<String>,
    /// Why a merged branch stayed after all (`git branch -d` refused).
    pub branch_error: Option<String>,
    /// git forgot the worktree, but something of its folder could not be deleted.
    pub left: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RemoveFailed {
    pub error: String,
    /// git's "the tree has changes, use --force": the one refusal the user may override.
    pub needs_force: bool,
    /// A program works in the folder. Nothing was deleted.
    pub in_use: bool,
}

pub struct Git {
    run: Run,
    disk: Disk,
    trust: Arc<Mutex<TrustStore>>,
    /// The keys that were on the trust list at the start, those since forgotten too.
    at_start: Vec<String>,
    /// Locked before `trust` where both are needed.
    pub(crate) linked: Mutex<Linked>,
    /// What each root's last status said.
    pub(crate) said: Mutex<HashMap<String, Said>>,
    /// The checkouts whose new folders are listed as one row each ([`crate::changes`]).
    pub(crate) whole_folders: Mutex<HashSet<String>>,
    /// What a lost connection kept from being taken back on the server.
    unfinished: Mutex<Vec<Unfinished>>,
    /// Which branches are merged though their commits are not in the base ([`crate::merged`]).
    pub(crate) taken: Mutex<Taken>,
    /// The folders that are being renamed.
    pub(crate) holds: Holds,
    /// What a repository that was pushed to goes by there, and when that was said
    /// ([`crate::github`]).
    pub(crate) names: Mutex<HashMap<Repository, (Instant, Repository)>>,
}

/// What [`Git::add_worktree`] leaves when it does not finish.
pub(crate) struct Unfinished {
    pub(crate) root: String,
    pub(crate) path: String,
    /// The branch it is on.
    pub(crate) name: String,
    /// git's arguments that delete the branch. Empty for one that was there before.
    pub(crate) undo: Vec<String>,
}

/// A status, when it ran, and what the files it depends on looked like before; `None`: nobody knew
/// yet which those are.
#[derive(Clone)]
pub(crate) struct Said {
    at: Instant,
    stamp: Option<Stamp>,
    status: RepoStatus,
}

/// What this run knows of the trusted repositories' worktrees, by the keys of the trust list. In
/// memory only: a worktree's trust is cheap to look at again, and one on disk would outlive a folder
/// somebody replaced.
#[derive(Default)]
pub(crate) struct Linked {
    /// The folders `git worktree list` named last, the main one first, by the root it was asked in.
    pub(crate) rows: HashMap<String, Vec<String>>,
    /// The worktrees that count as trusted, and the root on the trust list each has that from.
    pub(crate) adopted: HashMap<String, String>,
    /// git's common folder by root, for [`Git::worktrees_stamp`], which looks every few seconds.
    pub(crate) common: HashMap<String, PathBuf>,
}

impl Linked {
    /// Everything known of the folders `keys`, and every trust taken from one of them.
    pub(crate) fn forget(&mut self, keys: &[String]) {
        self.rows.retain(|root, _| !keys.contains(root));
        self.rows.values_mut().for_each(|rows| rows.retain(|row| !keys.contains(row)));
        self.adopted.retain(|path, from| !keys.contains(path) && !keys.contains(from));
        self.common.retain(|root, _| !keys.contains(root));
    }
}

impl Git {
    /// A root trusted at an earlier start whose folder is gone since is forgotten: a repository put
    /// there later is another one, and asks again. On a thread of its own, as a look at a dead
    /// mount can block for good.
    pub fn new(run: Run, mut trust: TrustStore) -> Git {
        let read = trust.take_read();
        let trust = Arc::new(Mutex::new(trust));
        if !read.is_empty() {
            let (store, read) = (trust.clone(), read.clone());
            thread::spawn(move || forget_gone(&store, &read));
        }
        Git { at_start: read, ..Git::make(run, Disk::Here, trust) }
    }

    /// The git of the server SSH profile `profile` names, over a [`Run`] that reaches it. `trust`
    /// is that server's view of the list ([`crate::trust::ServerTrust::on`]). Nothing here looks at
    /// this disk.
    pub fn on_server(run: Run, trust: TrustStore, profile: &str) -> Git {
        Git::make(run, Disk::Server(profile.into()), Arc::new(Mutex::new(trust)))
    }

    fn make(run: Run, disk: Disk, trust: Arc<Mutex<TrustStore>>) -> Git {
        Git {
            run,
            disk,
            trust,
            at_start: Vec::new(),
            linked: Mutex::default(),
            said: Mutex::default(),
            whole_folders: Mutex::default(),
            unfinished: Mutex::default(),
            taken: Mutex::default(),
            holds: Holds::default(),
            names: Mutex::default(),
        }
    }

    /// Whether the folders it works in are on this disk.
    pub fn is_here(&self) -> bool {
        self.disk == Disk::Here
    }

    /// Whether something is at `path`, and on a server a folder: git is started there. `Err`: the
    /// server did not say.
    pub(crate) fn is_there(&self, path: &str, watch: Option<&Watch>) -> Result<bool, Failed> {
        if self.is_here() {
            return Ok(!is_missing(path));
        }
        match self.run(&Call { watch, ..Call::new(&["--version"], path, &LOCAL) }) {
            Ok(_) => Ok(true),
            Err(Failed::NoFolder) => Ok(false),
            Err(failed) => Err(failed),
        }
    }

    /// The ONLY way to git: every call gets the guard in front. None runs in a folder that is being
    /// renamed ([`Self::hold`]).
    pub(crate) fn run(&self, call: &Call) -> Result<Output, Failed> {
        if self.is_held(call.cwd) { Err(Failed::Held) } else { self.run_held(call) }
    }

    /// [`Self::run`] for whoever renames the folder.
    pub(crate) fn run_held(&self, call: &Call) -> Result<Output, Failed> {
        let args: Vec<&str> = UNTRUSTED_REPO_ARGS.iter().chain(call.args).copied().collect();
        (self.run)(&Call { args: &args, ..*call })
    }

    /// [`Self::run`] for a call that writes: while another git holds the index (an agent's, or the
    /// user's in a terminal) it is tried again, three times in a second. git takes that lock before it
    /// changes a file, so a refused call can simply run once more. The app never deletes a lock but
    /// that of a git it had to end itself ([`Call::lock`]).
    pub(crate) fn write(&self, call: &Call) -> Result<Output, Failed> {
        let Ok(ran) = self.write_while(call, || Ok::<(), Infallible>(()));
        ran
    }

    /// [`Self::write`] for a call that is right only as long as `still` says so: whoever held the index
    /// may have committed, staged or switched, so that is asked again before each new try.
    pub(crate) fn write_while<E>(
        &self,
        call: &Call,
        still: impl Fn() -> Result<(), E>,
    ) -> Result<Result<Output, Failed>, E> {
        let mut ran = self.run(call);
        let held = |ran: &Result<Output, Failed>| {
            ran.as_ref().is_ok_and(|out| out.code != 0 && is_locked(&out.stderr))
        };
        for wait in LOCK_WAITS {
            if !held(&ran) {
                return Ok(ran);
            }
            thread::sleep(wait);
            still()?;
            ran = self.run(call);
        }
        if held(&ran)
            && let Ok(out) = &mut ran
            && let Some(line) = self.left_over(&out.stderr)
        {
            out.stderr.push_str(&format!("\n{LEFT_OVER}{line}\n"));
        }
        Ok(ran)
    }

    /// The way out where the lock git names in `stderr` may be nobody's any more: a git that crashed
    /// or was ended leaves it, and the app does not delete what may be another's. How old it is only
    /// this disk tells.
    fn left_over(&self, stderr: &str) -> Option<String> {
        let name = "index.lock";
        let rest = stderr.lines().find_map(|l| l.strip_prefix("fatal: Unable to create '"))?;
        let path = &rest[..rest.find(&format!("{name}': File exists"))? + name.len()];
        if !self.is_here() {
            return Some(format!("Another git locked this. If none runs, delete {path}"));
        }
        // What was printed leads to no share.
        if is_network_path(path) {
            return None;
        }
        let since = epoch_ms(fs::symlink_metadata(path).ok()?.modified().ok()?);
        let now = epoch_now_ms();
        let since = age(since, now).filter(|_| now - since >= OLD_LOCK_MS)?;
        let path = if cfg!(windows) { path.replace('/', "\\") } else { path.to_owned() };
        Some(format!("Another git locked this {since}. If none runs, delete {path}"))
    }

    /// The options of a call that goes to a remote of `root`. The ssh git starts by itself must not
    /// wait for an answer on a console nobody sees ([`NET_BATCH`]). One the user set up (their
    /// `core.sshCommand`, `GIT_SSH`) is left as it is, and so is it when git cannot say.
    pub(crate) fn net(&self, root: &str) -> Opts {
        if self.has_own_ssh(&[], root) { NET } else { NET_BATCH }
    }

    /// Whether the user set up the ssh git runs, or git cannot say. `scope` is whose settings count
    /// (`--global`); none: those of `cwd`'s repository too.
    pub(crate) fn has_own_ssh(&self, scope: &[&str], cwd: &str) -> bool {
        let own = ["GIT_SSH", "GIT_SSH_COMMAND"];
        if self.is_here() && own.iter().any(|var| std::env::var_os(var).is_some()) {
            return true;
        }
        let ask = ["--get-regexp", "-z", r"^core\.sshcommand$"];
        let args = [&["config"], scope, &ask].concat();
        // 1: no such key.
        !matches!(self.run(&Call::new(&args, cwd, &LOCAL)), Ok(out) if out.code == 1)
    }

    pub(crate) fn store(&self) -> MutexGuard<'_, TrustStore> {
        lock(&self.trust)
    }

    /// Whether git may run in `root`: the user vouched for it, or it is a worktree of a repository
    /// they vouched for ([`Self::adopt_linked`]).
    pub fn is_trusted(&self, root: &str) -> bool {
        self.trusted_by(root).is_some()
    }

    /// Whether `root` is a repository the user vouched for, or was one at the start and its folder is
    /// gone since. No reason to run anything there.
    pub fn was_trusted(&self, root: &str) -> bool {
        self.is_trusted(root) || self.key(root).is_some_and(|key| self.at_start.contains(&key))
    }

    /// The key the trust list keeps `path` under.
    fn key(&self, path: &str) -> Option<String> {
        self.store().key(path)
    }

    /// The key on the trust list `root`'s trust comes from: its own, or the one it was adopted from.
    fn trusted_by(&self, root: &str) -> Option<String> {
        let key = {
            let store = self.store();
            let key = store.key(root)?;
            if store.is_trusted(root) {
                return Some(key);
            }
            key
        };
        let from = lock(&self.linked).adopted.get(&key).cloned()?;
        self.store().is_trusted(&from).then_some(from)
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
    /// elsewhere by now. A server's folder has no such look: see the module's own words.
    pub fn resolve_root(&self, cwd: &str) -> Result<String, NoRoot> {
        // Before the look at its files: they may be on their way.
        if self.is_held(cwd) {
            return Err(NoRoot::Failed(RENAMING.into()));
        }
        let mut real = PathBuf::from(cwd);
        if self.is_here() {
            real = preflight::real(&real);
            preflight::check(&real).map_err(|_| NoRoot::Unsafe)?;
        }
        let real = real.to_str().ok_or(NoRoot::Unsafe)?;
        let out =
            self.run(&Call::new(&ROOT_PROBE, real, &LOCAL)).map_err(|e| no_answer(e, real))?;
        match out.stdout.split('\n').collect::<Vec<_>>().as_slice() {
            [root, "true", ""] if out.code == 0 && self.may_say(root) => Ok((*root).to_owned()),
            _ if out.code != 0 && out.stderr.contains("dubious ownership") => Err(NoRoot::Owner),
            _ => Err(no_root(&out)),
        }
    }

    /// Whether git may answer with the folder `path`. A server that calls one a share says so to have
    /// it opened here: Windows would log in there.
    fn may_say(&self, path: &str) -> bool {
        !path.is_empty() && (self.is_here() || !is_network_path(path))
    }

    /// The checkout `path` is in, when git may be asked about it. This hands out no trust: a
    /// worktree has its repository's once the listing adopted it ([`Self::adopt_linked`]).
    pub fn repo_at(&self, path: &str) -> Result<RepoAt, NoRepo> {
        let root = self.resolve_root(path).map_err(NoRepo::No)?;
        if !self.is_trusted(&root) {
            return Err(NoRepo::Untrusted { root });
        }
        let (git_dir, common_dir) = self.git_dirs(&root)?;
        let (git_dir, common_dir) = (git_dir.into(), common_dir.into());
        Ok(RepoAt { root, git_dir, common_dir, disk: self.disk.clone() })
    }

    /// `dir`'s own git folder and the repository's ([`GIT_DIRS_ARGS`]). Like the root probe it
    /// converts no file and starts nothing.
    fn git_dirs(&self, dir: &str) -> Result<(String, String), NoRepo> {
        let run = self.run(&Call::new(&GIT_DIRS_ARGS, dir, &LOCAL));
        let out = run.map_err(|failed| NoRepo::No(no_answer(failed, dir)))?;
        if out.code != 0 {
            return Err(NoRepo::No(no_root(&out)));
        }
        // A fake's `/repo` is no absolute path to Windows.
        let whole = |path: &str| {
            self.may_say(path) && (path.starts_with('/') || Path::new(path).is_absolute())
        };
        match out.stdout.split('\n').collect::<Vec<_>>().as_slice() {
            [own, common, ""] if whole(own) && whole(common) => {
                Ok(((*own).to_owned(), (*common).to_owned()))
            }
            _ => Err(NoRepo::OldGit),
        }
    }

    /// Which git this is ("2.25.1"), for the line that asks for a newer one. It reads no repository.
    pub fn version(&self, cwd: &str) -> Option<String> {
        let out = self.run(&Call::new(&["--version"], cwd, &LOCAL)).ok()?;
        Some(out.stdout.trim().strip_prefix("git version ")?.to_owned())
    }

    /// The branch a repository is on, its commit, and how far that is from its upstream; its changes
    /// are not counted ([`Self::changes`] is for those). Git runs only once a file that says so was
    /// written, and every [`STATUS_EVERY`] anyway; on a server, whose files nobody looks at, each time.
    /// In an untrusted one nothing runs: `git status` is what starts a hostile clean filter. A failed
    /// run keeps `last`, but never a trust prompt: by now the repository IS trusted.
    pub fn status(&self, root: &str, last: Option<&GitStatus>) -> GitStatus {
        if !self.is_trusted(root) {
            return GitStatus::Untrusted { root: root.to_owned() };
        }
        let said = lock(&self.said).get(root).cloned();
        // Before git runs: what is written meanwhile shows at the next look.
        let stamp = said.as_ref().filter(|_| self.is_here()).and_then(|said| {
            let (own, common) = preflight::dirs_at(Path::new(root))?;
            Some(Stamp::of_refs(&own, &common, &said.status))
        });
        if let Some(said) = &said
            && stamp.is_some()
            && stamp == said.stamp
            && said.at.elapsed() < STATUS_EVERY
        {
            return GitStatus::Repo(said.status.clone());
        }
        let last = last.filter(|s| !matches!(s, GitStatus::Untrusted { .. })).cloned();
        let at = Instant::now();
        match self.run(&Call::new(&STATUS_ARGS, root, &SCAN)) {
            Ok(out) if out.code == 0 => {
                let status = parse_head_v2(&out.stdout);
                // On another branch by now, the files looked at were not its own.
                let on = |s: &RepoStatus| (s.branch.clone(), s.upstream.clone());
                let stamp = stamp.filter(|_| said.is_some_and(|s| on(&s.status) == on(&status)));
                let now = Said { at, stamp, status: status.clone() };
                lock(&self.said).insert(root.to_owned(), now);
                GitStatus::Repo(status)
            }
            Ok(_) => last.unwrap_or(GitStatus::NotRepo),
            Err(_) => last.unwrap_or(GitStatus::NoGit),
        }
    }

    /// The user vouched for a pane's repository. A root the pane reached only through a reported
    /// cwd is not trusted on one click: [`Trust::Confirm`] asks about that folder by name, and only
    /// a call naming it back as `confirmed` trusts it. A name that is not the root (a stale dialog,
    /// another folder) trusts nothing and asks again, for any root.
    pub fn trust(&self, at: &PaneRoot, confirmed: Option<&str>) -> Trust {
        if (at.reported || confirmed.is_some()) && confirmed != Some(at.root.as_str()) {
            return Trust::Confirm(at.root.clone());
        }
        if !self.trust_root(&at.root) {
            return Trust::Refused("This folder cannot be trusted");
        }
        Trust::Trusted(at.root.clone())
    }

    /// Makes a repository in `folder`, which is in none. That trusts nothing: whoever asked the user
    /// goes on with [`Self::trust`].
    pub fn init(&self, folder: &str) -> Result<(), String> {
        // Somebody made one meanwhile, there or above it, or left git files there that git takes up
        // now: the user was asked about a folder without any.
        let other = || Err(ANOTHER_BY_NOW.into());
        match self.resolve_root(folder) {
            Err(NoRoot::NotRepo) => {}
            Err(NoRoot::Bare) => return Err(HAS_ONE.into()),
            Err(why) => return Err(why.message().into()),
            Ok(_) => return other(),
        }
        // Where the look went, as the root probe.
        let real = if self.is_here() { preflight::real(Path::new(folder)) } else { folder.into() };
        let real = real.to_str().ok_or(NoRoot::Unsafe.message())?;
        // A bare repository has no work tree, so the look above finds none: git init would change it,
        // or make one inside it.
        let ask = Call::new(&["rev-parse", "--git-dir"], real, &LOCAL);
        if self.run(&ask).map_err(not_run)?.code == 0 {
            return Err(HAS_ONE.into());
        }
        // Git files without a HEAD are no repository to git, but git init keeps their config and hooks
        // and does not say so. On a server a folder of them is seen; a file git cannot read as one of
        // its own fails git init itself.
        let left = if self.is_here() {
            Path::new(real).join(".git").symlink_metadata().is_ok()
        } else {
            self.is_there(&format!("{}/.git", real.trim_end_matches('/')), None).map_err(not_run)?
        };
        if left {
            return Err("This folder has git files already".into());
        }
        let out = self.run(&Call::new(&["init"], real, &WRITE)).map_err(not_run)?;
        match out.code {
            0 if out.stdout.starts_with("Reinitialized") => other(),
            0 => Ok(()),
            _ => Err(failure(&out.stderr, "git init failed")),
        }
    }

    /// Records the trust under the lock and writes it after: a slow disk must not hold up every
    /// [`Self::is_trusted`].
    pub(crate) fn trust_root(&self, root: &str) -> bool {
        let (usable, write) = self.store().record(root);
        if let Some(write) = write {
            write.write();
        }
        usable
    }

    /// Every action starts here: checkout, pull and worktree add run the repository's own filters and
    /// hooks, so an untrusted one is not reached by clicking around.
    pub(crate) fn gate(&self, root: &str) -> Result<(), String> {
        if self.is_held(root) {
            return Err(RENAMING.into());
        }
        if self.is_trusted(root) { Ok(()) } else { Err(UNTRUSTED_ACTION_MESSAGE.into()) }
    }

    /// The one way a linked worktree gets its repository's trust: in memory, for this run. True when
    /// `path` counts as trusted now. It shares the repository's `.git/config`, so that grants nothing
    /// new, and asking for each one an agent makes would teach the user to click yes. But a folder is
    /// only a worktree of `root` when three agree: `root`'s own listing ([`Self::list_worktrees`], so
    /// that comes first), the folder's git files, which lead to the folder itself, and the git folder
    /// they name, which lies where the repository keeps its worktrees' ([`is_linked_git_dir`]). For
    /// the main checkout of a `root` that is a linked worktree itself, that is the common folder. Until
    /// then only `rev-parse` runs there.
    ///
    /// shortcut: looked at once. An agent that may write nowhere but in its worktree could make the
    /// `.git` file there a repository of its own later, and the next status runs that one's filters.
    /// Look again before each status should an agent ever be confined like that.
    pub fn adopt_linked(&self, root: &str, path: &str) -> bool {
        if self.is_trusted(path) {
            return true;
        }
        let (Some(from), Some(root_key), Some(key)) =
            (self.trusted_by(root), self.key(root), self.key(path))
        else {
            return false;
        };
        let place = |linked: &Linked| linked.rows.get(&root_key)?.iter().position(|r| *r == key);
        let Some(at) = place(&lock(&self.linked)) else { return false };
        let same = |a: &str, b: &str| self.key(a).is_some_and(|a| self.key(b) == Some(a));
        if !self.resolve_root(path).is_ok_and(|found| same(&found, path)) {
            return false;
        }
        let (Ok((own, common)), Ok((_, shared))) = (self.git_dirs(path), self.git_dirs(root))
        else {
            return false;
        };
        let windows = cfg!(windows) && self.is_here();
        let its_place =
            if at == 0 { same(&own, &shared) } else { is_linked_git_dir(&own, &shared, windows) };
        if !its_place || !same(&common, &shared) {
            return false;
        }
        // Not when the row or the trust went while git was asked.
        let mut linked = lock(&self.linked);
        let still = place(&linked).is_some() && self.store().is_trusted(&from);
        if still {
            linked.adopted.insert(key, from);
        }
        still
    }

    /// Forgets the trust of the repository `root` is a checkout of: `root`'s own, that of every
    /// worktree git lists, and that of the ones made here ([`Self::add_worktree`]) which are gone from
    /// that list. `Err` when it could not be saved: then it holds for this run only.
    pub fn distrust(&self, root: &str) -> Result<(), String> {
        let mut folders = vec![root.to_owned()];
        folders.extend(self.trusted_by(root));
        // git's list while it may still be asked. It may not answer, so the last one counts too.
        if self.is_trusted(root)
            && let Ok(entries) = self.worktree_entries(root)
        {
            folders.extend(entries.into_iter().map(|e| e.path));
        }
        let write = {
            let mut linked = lock(&self.linked);
            let mut store = self.store();
            let last = store.key(root).and_then(|key| linked.rows.get(&key).cloned());
            folders.extend(last.unwrap_or_default());
            linked.forget(&folders.iter().filter_map(|f| store.key(f)).collect::<Vec<_>>());
            store.forget_all(&folders)
        };
        if write.is_none_or(|write| write.write()) {
            Ok(())
        } else {
            Err("Could not save this. It is trusted again after a restart".into())
        }
    }

    /// Makes a worktree beside the repository's main checkout ([`worktree_path`]), on a branch as `new`
    /// says. Where the branch it starts from is a remote's, that one is fetched first. It takes the
    /// repository's trust ([`Self::adopt_linked`]). Not finished, or cancelled through `watch`:
    /// nothing of it stays.
    pub fn add_worktree(
        &self,
        root: &str,
        new: &NewBranch,
        watch: &Watch,
    ) -> Result<NewWorktree, String> {
        self.gate(root)?;
        let name = new.name().trim_matches(js_space);
        if let Some(invalid) = validate_branch_name(name) {
            return Err(invalid.into());
        }
        self.clear_unfinished(root);
        let branches = self.branches(root)?.all;
        let there = |full: &str| branches.iter().find(|b| b.full == full);
        let start = match new {
            NewBranch::Local { .. } => None,
            NewBranch::From { base, .. } => Some(base.full.clone()),
            NewBranch::Remote { remote, .. } => Some(format!("refs/remotes/{remote}/{name}")),
        };
        if there(&format!("refs/heads/{name}")).is_some() != start.is_none() {
            let is = if start.is_none() { "is no" } else { "is already a" };
            return Err(format!("There {is} branch \u{201c}{}\u{201d}", one_line(name)));
        }
        let start = match start.as_deref().map(there) {
            Some(None) => return Err("The branch to start from is gone".into()),
            start => start.flatten(),
        };
        let mut note = None;
        if let Some(Branch { remote: Some(remote), name, .. }) = start
            && !self.fetch_first(root, remote, name, watch)?
        {
            let known = one_line(&format!("{remote}/{name}"));
            note = Some(format!("Could not fetch, started from the last known {known}"));
        }
        // An id sets no upstream, so a new branch does not follow main by accident.
        let id = start.map(|start| self.commit_of(root, &start.full)).transpose()?;

        let entries = self.worktree_entries(root)?;
        let path = self.free_worktree_dir(root, name, &entries, watch)?;
        let args = match (new, start, &id) {
            (NewBranch::From { .. }, _, Some(id)) => {
                vec!["worktree", "add", "-b", name, "--", &path, id]
            }
            (NewBranch::Remote { .. }, Some(start), _) => {
                vec!["worktree", "add", "--track", "-b", name, "--", &path, &start.full]
            }
            _ => vec!["worktree", "add", "--", &path, name],
        };
        let full = format!("refs/heads/{name}");
        let undo = match (new, id.as_deref()) {
            (NewBranch::From { .. }, Some(id)) => vec!["update-ref", "-d", &full, id],
            (NewBranch::Remote { .. }, _) => vec!["branch", "-d", "--", name],
            _ => Vec::new(),
        };
        let left = Unfinished {
            root: root.to_owned(),
            path: path.clone(),
            name: name.to_owned(),
            undo: undo.into_iter().map(str::to_owned).collect(),
        };
        note = self.make_worktree(&args, left, watch)?.or(note);
        Ok(NewWorktree { path, branch: name.to_owned(), note })
    }

    /// Runs the `git worktree add` in `args`, and gives what it makes the repository's trust. Not
    /// finished, or cancelled through `watch`: `left` is taken back. Answers what there is to say of a
    /// worktree that is there all the same.
    pub(crate) fn make_worktree(
        &self,
        args: &[&str],
        left: Unfinished,
        watch: &Watch,
    ) -> Result<Option<String>, String> {
        let Unfinished { root, path, .. } = &left;
        // The repository's hooks run, and a large one takes its time.
        let call = Call { watch: Some(watch), ..Call::new(args, root, &HOOKS) };
        let (why, last) = match self.write(&call) {
            Ok(out) if out.code == 0 => (String::new(), None),
            // Git leaves nothing behind where one of the two was there already.
            Ok(out) if out.stderr.contains("already exists") => {
                return Err(failure(&out.stderr, NOT_ADDED));
            }
            Ok(out) => (failure(&out.stderr, NOT_ADDED), last_line(&out.stderr)),
            Err(failed) => (not_run(failed), None),
        };
        // git makes the worktree first, then runs a hook, and fails as that one does.
        let made = why.is_empty() || last.is_some() && self.is_made(root, path);
        if !made {
            if !self.take_back(&left, false) {
                lock(&self.unfinished).push(left);
            }
            return Err(why);
        }
        self.list_worktrees(root, &[])?;
        self.adopt_linked(root, path);
        Ok(last.map(|last| format!("A hook of the repository failed: {last}")))
    }

    /// Fetches one branch of a remote, and writes nothing but what is known of it ([`Git::reach`]).
    /// `Ok(false)`: it could not, and what is known of it stays.
    fn fetch_first(
        &self,
        root: &str,
        remote: &str,
        name: &str,
        watch: &Watch,
    ) -> Result<bool, String> {
        let opts = Opts { timeout: FETCH_FIRST, ..self.net(root) };
        let name = format!("refs/heads/{name}");
        let Ok(reach) = self.reach(root) else { return Ok(false) };
        let inside = reach.outside.get(remote);
        let maps: Vec<String> =
            inside.into_iter().flatten().map(|spec| format!("--refmap={spec}")).collect();
        let mut args = vec!["fetch", "--no-tags", "--no-recurse-submodules"];
        args.extend(inside.map(|_| "--refmap="));
        args.extend(maps.iter().map(String::as_str));
        args.extend(["--", remote, &name]);
        match self.run(&Call { watch: Some(watch), ..Call::new(&args, root, &opts) }) {
            Err(Failed::Cancelled) => Err(not_run(Failed::Cancelled)),
            run => Ok(run.is_ok_and(|out| out.code == 0)),
        }
    }

    /// The commit the full ref `full` stands at.
    fn commit_of(&self, root: &str, full: &str) -> Result<String, String> {
        let ask = format!("{full}^{{commit}}");
        let args = ["rev-parse", "--verify", "--end-of-options", &ask];
        let out = self.run(&Call::new(&args, root, &LOCAL)).map_err(not_run)?;
        let id = out.stdout.trim_end();
        if out.code != 0 || !is_object_id(id) {
            return Err(failure(&out.stderr, "The branch to start from has no commit"));
        }
        Ok(id.to_owned())
    }

    /// Whether git lists a finished worktree at `path`: it keeps one locked while it makes it.
    fn is_made(&self, root: &str, path: &str) -> bool {
        let entries = self.worktree_entries(root).unwrap_or_default();
        entries.iter().any(|e| same_path(&e.path, path) && e.locked.is_none())
    }

    /// Removes what [`Self::add_worktree`] left when it did not finish: the folder, which was not
    /// there before, and the new branch where it still stands at the commit it began with. Not
    /// `branch -d` for one that follows nothing: git goes by the branch checked out here then, which
    /// may be behind. `late`: only a worktree that git was still making, as one that was finished may
    /// be in use by now. False when the server could not be asked.
    fn take_back(&self, left: &Unfinished, late: bool) -> bool {
        let Unfinished { root, path, name, undo } = left;
        let entries = match self.worktree_entries(root) {
            Ok(entries) => entries,
            Err(_) if !self.is_here() => return false,
            Err(_) => Vec::new(),
        };
        match entries.iter().find(|e| same_path(&e.path, path)) {
            Some(entry) if late && entry.locked.as_deref() != Some(IN_THE_MAKING) => return true,
            Some(_) => {
                // A hook may have linked folders already. One that cannot leave keeps the worktree.
                let Ok(links) = self.links_aside(path) else { return true };
                // Twice: a git that was ended leaves the lock it works under.
                let args = ["worktree", "remove", "--force", "--force", "--", path];
                if self.run(&Call::new(&args, root, &WRITE)) == Err(Failed::Lost) {
                    return false;
                }
                if self.is_here() {
                    remove_made(Path::new(path));
                }
                if let Some(links) = links {
                    links.remove();
                }
            }
            None if self.is_here() => {
                // Only an empty one goes.
                let _ = fs::remove_dir(path);
            }
            None => {}
        }
        let elsewhere = |e: &Entry| !same_path(&e.path, path) && e.branch.as_ref() == Some(name);
        if undo.is_empty() || entries.iter().any(elsewhere) {
            return true;
        }
        let args: Vec<&str> = undo.iter().map(String::as_str).collect();
        self.run(&Call::new(&args, root, &WRITE)) != Err(Failed::Lost)
    }

    /// Whether something is at `path`, or git still keeps a worktree of `root`'s repository there: then
    /// nothing may be made in it, as [`Self::take_back`] would take away what was there before.
    pub(crate) fn is_taken(&self, root: &str, path: &str, watch: &Watch) -> Result<bool, String> {
        let there = match self.is_here() {
            true => fs::symlink_metadata(path).is_ok(),
            false => self.is_there(path, Some(watch)).map_err(not_run)?,
        };
        Ok(there || self.worktree_entries(root)?.iter().any(|e| same_path(&e.path, path)))
    }

    /// The links to other folders out of the worktree at `path`, which git is about to remove: it would
    /// delete what they lead to ([`Aside`]).
    fn links_aside(&self, path: &str) -> io::Result<Option<Aside>> {
        if self.is_here() { Aside::of(Path::new(path)) } else { Ok(None) }
    }

    /// Takes back what a lost connection kept in `root`'s repository, now that there may be one again.
    fn clear_unfinished(&self, root: &str) {
        let mut all = lock(&self.unfinished);
        let (mut left, others): (Vec<_>, Vec<_>) =
            std::mem::take(&mut *all).into_iter().partition(|left| left.root == root);
        *all = others;
        drop(all);
        left.retain(|left| !self.take_back(left, true));
        lock(&self.unfinished).extend(left);
    }

    /// Every worktree of the repository. `panes` is (pane id, folder) for every pane in a repository,
    /// to tell which rows are in use ([`build_rows`]).
    pub fn list_worktrees(&self, root: &str, panes: &[(&str, &str)]) -> Result<Vec<Row>, String> {
        self.gate(root)?;
        self.clear_unfinished(root);
        self.worktree_rows(root, panes).map(|(rows, _)| rows)
    }

    /// What `git worktree list` names, the main worktree first.
    fn worktree_entries(&self, root: &str) -> Result<Vec<Entry>, String> {
        self.entries_by(root, |call| self.run(call))
    }

    /// [`Self::worktree_entries`] by `run`.
    pub(crate) fn entries_by(
        &self,
        root: &str,
        run: impl Fn(&Call) -> Result<Output, Failed>,
    ) -> Result<Vec<Entry>, String> {
        let mut out = run(&Call::new(&LIST_ARGS, root, &LOCAL)).map_err(not_run)?;
        // A git before 2.36 knows no `-z` (a usage error): the list as lines then.
        if out.code == 129 {
            out = run(&Call::new(&LIST_ARGS[..3], root, &LOCAL)).map_err(not_run)?;
        }
        if out.code != 0 {
            return Err(failure(&out.stderr, "git worktree list failed"));
        }
        let entries = parse_list(&out.stdout);
        if entries.is_empty() {
            return Err("git listed no worktrees for this repository".into());
        }
        Ok(entries)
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
        let entries = self.worktree_entries(root)?;
        let main = entries[0].path.clone();
        let merged = match self.run(&Call::new(&MERGED_ARGS, &main, &LOCAL)) {
            Ok(out) if out.code == 0 => parse_names(&out.stdout),
            _ => Vec::new(),
        };
        let mut rows = build_rows(entries, &merged, panes);
        for row in &mut rows {
            // A git before 2.31 does not say so. A locked one may be on a drive that is not there
            // now, which is what the lock is for. A server is not asked about each of them.
            row.gone |= self.is_here() && row.entry.locked.is_none() && is_missing(&row.entry.path);
        }
        self.saw_rows(root, &rows);
        Ok((rows, main))
    }

    /// Keeps which worktrees git listed, for [`Self::adopt_linked`]. One that is no longer listed, or
    /// whose folder is gone, loses the trust it had from there: what stands at its path later is looked
    /// at again.
    fn saw_rows(&self, root: &str, rows: &[Row]) {
        let (Some(from), Some(root)) = (self.trusted_by(root), self.key(root)) else { return };
        let key = |row: &Row| self.key(&row.entry.path);
        let all: Vec<String> = rows.iter().filter_map(key).collect();
        let there: Vec<String> = rows.iter().filter(|r| !r.gone).filter_map(key).collect();
        let mut linked = lock(&self.linked);
        linked.adopted.retain(|path, by| *by != from || there.contains(path));
        linked.rows.insert(root, all);
    }

    /// A number that changes when a worktree of `root`'s repository was added, removed, moved or
    /// locked, or switched its branch: a look at a few small files instead of a git process, so it can
    /// be asked every few seconds. `None` when there is nothing to compare (not trusted, no answer,
    /// a repository on a server).
    /// Repositories that keep their refs in another format say less here; a listing now and then
    /// covers those.
    pub fn worktrees_stamp(&self, root: &str) -> Option<u64> {
        self.trusted_by(root).filter(|_| self.is_here())?;
        let key = self.key(root)?;
        let known = lock(&self.linked).common.get(&key).cloned();
        let common = match known {
            Some(common) => common,
            None => {
                let (_, common) = self.git_dirs(root).ok()?;
                let common = PathBuf::from(common);
                lock(&self.linked).common.insert(key.clone(), common.clone());
                common
            }
        };
        let stamp = stamp(&common);
        if stamp.is_none() {
            // The folder moved, or is another one now: git is asked again.
            lock(&self.linked).common.remove(&key);
        }
        stamp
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
        let refused = |error: String| RemoveFailed { error, needs_force: false, in_use: false };
        self.gate(root).map_err(refused)?;
        let (mut rows, main) = self.worktree_rows(root, panes).map_err(refused)?;
        let beyond = self.know_merged(&mut rows, path);
        let plan = plan_removal(&rows, path, force).map_err(|e| refused(e.into()))?;
        let here = self.is_here();
        if here && !is_missing(&plan.path) && !gets_free(Path::new(&plan.path)) {
            return Err(RemoveFailed { in_use: true, ..refused(IN_USE.into()) });
        }
        let links = self.links_aside(&plan.path).map_err(|e| {
            refused(format!("The links in this worktree could not be kept safe: {e}"))
        })?;
        let args: Vec<&str> = plan.remove_args.iter().map(String::as_str).collect();
        // A large folder takes git a while, and half a removal is no use to anyone.
        let out = self.run(&Call::new(&args, &main, &HOOKS)).map_err(|f| refused(not_run(f)))?;
        let mut left = false;
        if out.code != 0 {
            // Where a file could not go, git forgets the worktree all the same.
            let listed = self.worktree_entries(&main).map_err(refused)?;
            if listed.iter().any(|e| e.path == plan.path) {
                let error = failure(&out.stderr, "git worktree remove failed");
                let needs_force = removal_needs_force(&out.stderr);
                return Err(RemoveFailed { needs_force, ..refused(error) });
            }
            if here {
                remove_made(Path::new(&plan.path));
            }
            left = self.is_there(&plan.path, None).unwrap_or(true);
        }
        if let Some(links) = links {
            links.remove();
        }
        if here {
            clear_folder_of(Path::new(&main), Path::new(&plan.path));
        }
        // The folder is gone, and its name is predictable: a repository put there later is
        // another one, and asks again.
        let write = self.store().forget(&plan.path);
        if let Some(write) = write {
            write.write();
        }
        if let Some(key) = self.key(&plan.path) {
            lock(&self.linked).forget(&[key]);
        }
        let mut removed = Removed { path: plan.path, branch: None, branch_error: None, left };
        if let Some(branch) = plan.branch {
            let args = ["branch", "-d", "--", &branch];
            removed.branch_error = match beyond {
                Some(tip) => self.delete_at(&main, &branch, &tip).err(),
                None => match self.run(&Call::new(&args, &main, &WRITE)) {
                    Ok(out) if out.code == 0 => None,
                    Ok(out) => Some(failure(&out.stderr, "git branch -d failed")),
                    Err(failed) => Some(not_run(failed)),
                },
            };
            removed.branch = removed.branch_error.is_none().then_some(branch);
        }
        Ok(removed)
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why a call without an answer says nothing about the folder `at` it ran in.
fn no_answer(failed: Failed, at: &str) -> NoRoot {
    match failed {
        Failed::Spawn => NoRoot::NoGit,
        Failed::Broken if too_long_to_start_in(at) => NoRoot::Failed(TOO_LONG.into()),
        Failed::Broken => NoRoot::Failed(COULD_NOT_RUN.into()),
        Failed::TimedOut | Failed::Cancelled | Failed::Lost => NoRoot::Unknown,
        Failed::NoFolder => NoRoot::NoFolder,
        Failed::Held => NoRoot::Failed(RENAMING.into()),
    }
}

/// What a git that ran and named no repository means: there is none, or it says what is wrong with
/// it. A mistake in the user's own settings ends every call: no folder would have a repository.
fn no_root(out: &Output) -> NoRoot {
    match error_line(&out.stderr) {
        line if out.code == 0 || line.is_empty() => NoRoot::NotRepo,
        _ if out.stderr.contains("not a git repository") => NoRoot::NotRepo,
        _ if out.stderr.contains("must be run in a work tree") => NoRoot::Bare,
        line => NoRoot::Failed(line),
    }
}

/// Takes away the folder that keeps the worktrees made here of the repository `main` once `gone` was
/// the last one in it: `remove_dir` takes only an empty one. A link the user put there stays.
fn clear_folder_of(main: &Path, gone: &Path) {
    let folder = worktrees_folder(main);
    if gone.parent() == Some(&folder)
        && !is_network_path(&folder.to_string_lossy())
        && fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir())
    {
        let _ = fs::remove_dir(&folder);
    }
}

/// Whether nothing is at `path`. A share is not looked at (a look there is a login), and what cannot
/// be looked at is there.
pub(crate) fn is_missing(path: &str) -> bool {
    use io::ErrorKind::{NotADirectory, NotFound};
    let none = |e: io::Error| matches!(e.kind(), NotFound | NotADirectory);
    !is_network_path(path) && fs::symlink_metadata(path).is_err_and(none)
}

/// The most a file [`stamp`] reads may hold: git writes one line into each.
const STAMP_FILE: u64 = 4 * 1024;

/// [`Git::worktrees_stamp`] over git's common folder. Links are not followed.
fn stamp(common: &Path) -> Option<u64> {
    if is_network_path(&common.to_string_lossy()) {
        return None;
    }
    let read = |path: PathBuf| preflight::read(&path, STAMP_FILE).ok();
    let mut hash = DefaultHasher::new();
    read(common.join("HEAD"))?.hash(&mut hash);
    let worktrees = common.join("worktrees");
    let there = fs::symlink_metadata(&worktrees).is_ok_and(|m| m.is_dir());
    let entries = there.then(|| fs::read_dir(&worktrees).ok()).flatten();
    let mut names: Vec<_> =
        entries.into_iter().flatten().flatten().map(|e| e.file_name()).collect();
    // The system lists them in any order.
    names.sort();
    for name in names {
        let own = worktrees.join(&name);
        let locked = fs::symlink_metadata(own.join("locked")).is_ok();
        (name, read(own.join("HEAD")), read(own.join("gitdir")), locked).hash(&mut hash);
    }
    Some(hash.finish())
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
pub(crate) fn is_gone(root: &str) -> bool {
    let path = Path::new(root);
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return false };
    let Ok(mut entries) = fs::read_dir(parent) else { return false };
    let fold = |name: &OsStr| {
        let name = name.to_string_lossy();
        if cfg!(windows) { name.to_lowercase() } else { name.into_owned() }
    };
    let name = fold(name);
    // An entry that cannot be read may be this one.
    !entries.any(|entry| entry.is_err() || entry.is_ok_and(|e| fold(&e.file_name()) == name))
}

/// The line of git's stderr that names the failure. Not simply the first: git writes progress
/// there too, and first ("Preparing worktree (new branch 'x')" before "fatal: a branch named 'x'
/// already exists"). Falls back to the first line, so a failure git does not prefix still shows.
///
/// Fit to be shown, whoever wrote it ([`one_line`]).
pub fn error_line(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let fatal = lines.iter().find(|l| l.starts_with("fatal:") || l.starts_with("error:"));
    fatal.or(lines.first()).copied().map(one_line).unwrap_or_default()
}

/// What to say of a git that ran and failed.
pub(crate) fn failure(stderr: &str, fallback: &str) -> String {
    if is_locked(stderr) {
        // The last one: a hook may print what it wants before.
        let line = stderr.lines().rev().find_map(|line| line.strip_prefix(LEFT_OVER));
        return line.map_or(LOCKED.into(), one_line);
    }
    // It signs the commits of whoever set that.
    if ["cannot run gpg:", "cannot spawn gpg:"].iter().any(|sign| stderr.contains(sign)) {
        return "gpg was not found".into();
    }
    let line = error_line(stderr);
    if line.is_empty() { fallback.into() } else { line }
}

/// Whether git failed because another one is writing the index.
fn is_locked(stderr: &str) -> bool {
    stderr.contains("index.lock': File exists")
}

/// The last line that says something, fit to be shown.
fn last_line(stderr: &str) -> Option<String> {
    stderr.lines().map(str::trim).rfind(|line| !line.is_empty()).map(one_line)
}

impl Git {
    /// Where [`Self::add_worktree`] puts the worktree for `branch`, as the string git is handed: beside
    /// the main checkout, also when `root` is a worktree itself, and with a number where there is
    /// something. `Err`: the server did not say what is there.
    pub fn free_worktree_dir(
        &self,
        root: &str,
        branch: &str,
        entries: &[Entry],
        watch: &Watch,
    ) -> Result<String, String> {
        let linked = entries.iter().skip(1).any(|e| same_path(&e.path, root));
        let main = if linked { entries[0].path.as_str() } else { root };
        let first = if self.is_here() {
            worktree_path(Path::new(main), branch).to_string_lossy().into_owned()
        } else {
            worktree_path_there(main, branch)
        };
        let is_separator = |c: char| c == '/' || (self.is_here() && std::path::is_separator(c));
        let (folder, name) = first.split_at(first.rfind(is_separator).map_or(0, |at| at + 1));
        let at = |name: &str| format!("{folder}{name}");
        let failed = Cell::new(None);
        // One whose folder is gone is still git's.
        let taken = |name: &str| {
            let path = at(name);
            let there = if self.is_here() {
                !is_network_path(&path) && fs::symlink_metadata(&path).is_ok()
            } else {
                // No answer ends the search: with "taken" it would go on for ever.
                self.is_there(&path, Some(watch)).unwrap_or_else(|why| {
                    failed.set(Some(why));
                    false
                })
            };
            there || failed.get().is_none() && entries.iter().any(|e| same_path(&e.path, &path))
        };
        let free = at(&free_folder(name, taken));
        failed.get().map_or(Ok(free), |why| Err(not_run(why)))
    }
}

/// Waits until no program works in `folder` any more, five seconds at most: one that was just ended
/// takes a moment. On Windows git deletes file by file and stops at the first a program holds, with
/// half of the worktree gone and its own record of it too. A folder renamed to the name it has stays
/// as it is, and Windows refuses that while something in it is open. Elsewhere a file in use can go.
pub(crate) fn gets_free(folder: &Path) -> bool {
    let until = Instant::now() + ENDS_WITHIN;
    while cfg!(windows) && fs::rename(folder, folder).is_err() {
        if Instant::now() >= until {
            return false;
        }
        thread::sleep(Duration::from_millis(100));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::{self, BRANCH_MOVED, Changes};
    use crate::graph::Oid;
    use crate::history::{NoPage, Part};
    use crate::ignore::Ignore;
    use crate::operation::{Choice, Go, Kind, Operation, UNCHECKED};
    use crate::remote::{Apart, Overwrites, Pulled, Pushed, Standing, There};
    use crate::stash::Stash;
    use crate::status::RepoStatus;
    use crate::steps::{Plan, ToCommit};
    use crate::ticks::Ticked;
    use crate::trust::{ServerTrust, trust_key};
    use crate::worktrees::SHOW_UNTRACKED;
    use std::time::Instant;
    use trunkr_config::repair::Platform;

    const REV_PARSE_OK: &str = "/repo\ntrue\n";
    const STATUS: &str = "# branch.oid a\0# branch.head main\0";
    const TAKEN: &str =
        "Preparing worktree (new branch 'feat')\nfatal: a branch named 'feat' already exists\n";

    /// One call as the fake git saw it: the argv WITH the guard, where and how it ran.
    #[derive(Clone, Debug)]
    struct Seen {
        argv: Vec<String>,
        cwd: String,
        opts: Opts,
    }

    impl Seen {
        /// The command without the guard, as one line.
        fn line(&self) -> String {
            let line = self.argv[2..].join(" ");
            let opts = SHOW_UNTRACKED.join(" ") + " ";
            line.strip_prefix(&opts).unwrap_or(&line).to_owned()
        }
    }

    type Calls = Arc<Mutex<Vec<Seen>>>;

    fn ok(stdout: &str) -> Result<Output, Failed> {
        Ok(Output { stdout: stdout.into(), ..Output::default() })
    }

    fn fail(code: i32, stderr: &str) -> Result<Output, Failed> {
        Ok(Output { code, stderr: stderr.into(), ..Output::default() })
    }

    /// A service on a fake git that trusts `trusted`. `answer` gets the argv without the guard.
    fn make(
        trusted: &[&str],
        answer: impl Fn(&[&str], &str) -> Result<Output, Failed> + Send + Sync + 'static,
    ) -> (Git, Calls) {
        let calls = Calls::default();
        let seen = calls.clone();
        let run: Run = Box::new(move |call: &Call| {
            let argv = call.args.iter().map(|a| a.to_string()).collect();
            seen.lock().unwrap().push(Seen { argv, cwd: call.cwd.into(), opts: *call.opts });
            let args = call.args.strip_prefix(&UNTRUSTED_REPO_ARGS[..]).unwrap_or(call.args);
            answer(args.strip_prefix(&SHOW_UNTRACKED[..]).unwrap_or(args), call.cwd)
        });
        let mut store = TrustStore::open(None, Platform::Linux);
        for root in trusted {
            store.trust(root);
        }
        (Git::new(run, store), calls)
    }

    fn lines(calls: &Calls) -> Vec<String> {
        calls.lock().unwrap().iter().map(Seen::line).collect()
    }

    /// The root probe answers /repo, everything else a clean status: a gated call cannot fail for
    /// want of an answer, so an assertion that it did not run is about the gate.
    fn repo(args: &[&str], _: &str) -> Result<Output, Failed> {
        if args[0] == "rev-parse" { ok(REV_PARSE_OK) } else { ok(STATUS) }
    }

    const WT_LIST: &str = "worktree /repo\nHEAD aaa\nbranch refs/heads/develop\n\n\
        worktree /repo.worktrees/done\nHEAD bbb\nbranch refs/heads/mani/done\n\n\
        worktree /repo.worktrees/open\nHEAD ccc\nbranch refs/heads/mani/open\n";

    /// The commit every branch stands at.
    const ID: &str = "1111111111111111111111111111111111111111";

    const FAR: &str = "refs/remotes/origin/far";

    fn overwrites(commits: u32) -> Overwrites {
        Overwrites { ours: ID.into(), id: ID.into(), commits, subjects: Vec::new() }
    }

    fn at_repo() -> RepoAt {
        // No git folder is there: nothing is open.
        RepoAt {
            root: "/repo".into(),
            git_dir: "/repo/.git".into(),
            common_dir: "/repo/.git".into(),
            disk: Disk::Here,
        }
    }

    /// A local branch.
    fn branch(name: &str) -> Branch {
        Branch {
            full: format!("refs/heads/{name}"),
            name: name.into(),
            remote: None,
            id: ID.into(),
            upstream: None,
            upstream_remote: None,
            push: None,
            push_remote: None,
            worktree: None,
            when: 0,
        }
    }

    /// A repository with three worktrees, of which `mani/done` is merged, and two branches of a
    /// remote.
    fn worktrees(args: &[&str], _: &str) -> Result<Output, Failed> {
        match args {
            ["rev-parse", "--verify", ..] => ok(ID),
            ["rev-parse", ..] => ok(REV_PARSE_OK),
            ["worktree", "list", ..] => ok(WT_LIST),
            ["for-each-ref", format, ..] if format.contains("%00") => {
                let all = ["heads/develop", "heads/old", "remotes/origin/main", "remotes/origin/x"];
                let line = |name: &&str| format!("refs/{name}\0 \0{ID}{}1\0\n", "\0".repeat(7));
                ok(&all.iter().map(line).collect::<String>())
            }
            ["for-each-ref", ..] => ok("develop\nmani/done\n"),
            // No ssh of the user's own; and nothing of a branch is in another.
            ["config" | "merge-base", ..] => fail(1, ""),
            _ => ok(""),
        }
    }

    /// A new branch `name` from the branch `full` of [`worktrees`].
    fn add(git: &Git, name: &str, full: &str) -> Result<NewWorktree, String> {
        let all = git.branches("/repo")?.all;
        let base = all.iter().find(|b| b.full == full).unwrap();
        git.add_worktree("/repo", &NewBranch::From { name, base }, &Watch::default())
    }

    fn add_to(git: &Git, name: &str) -> Result<NewWorktree, String> {
        git.add_worktree(
            "/repo",
            &NewBranch::From { name, base: &branch("develop") },
            &Watch::default(),
        )
    }

    /// The new worktree's folder, as git is handed it.
    fn beside(name: &str) -> String {
        let path = worktree_path(Path::new("/repo"), name);
        path.to_string_lossy().into_owned()
    }

    /// The calls that begin with `what`.
    fn only(calls: &Calls, what: &str) -> Vec<String> {
        lines(calls).into_iter().filter(|line| line.starts_with(what)).collect()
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
    fn a_repository_is_made_only_where_there_is_none() {
        let git = |root: fn() -> Result<Output, Failed>, init: &'static str| {
            make(&[], move |args, _| if args == ["init"] { ok(init) } else { root() })
        };
        let none = || fail(128, "fatal: not a git repository");
        let new = "Initialized empty Git repository in /x/.git/\n";
        let (new_one, calls) = git(none, new);
        assert_eq!(new_one.init("/x"), Ok(()));
        let looks =
            ["rev-parse --show-toplevel --is-inside-work-tree", "rev-parse --git-dir", "init"];
        assert_eq!(lines(&calls), looks);
        assert!(calls.lock().unwrap().iter().all(|c| c.argv[..2] == UNTRUSTED_REPO_ARGS));
        assert!(!new_one.is_trusted("/x"), "nobody vouched for it here");
        // Somebody was faster, before the look or after it.
        let (there, calls) = git(|| ok("/x\ntrue\n"), new);
        assert_eq!(there.init("/x"), Err(ANOTHER_BY_NOW.into()));
        assert_eq!(lines(&calls).len(), 1, "git init ran in a repository");
        let (there, _) = git(none, "Reinitialized existing Git repository in /x/.git/\n");
        assert_eq!(there.init("/x"), Err(ANOTHER_BY_NOW.into()));
        let (no_git, _) = git(|| Err(Failed::TimedOut), new);
        assert_eq!(no_git.init("/x"), Err(NoRoot::Unknown.message().into()));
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
        let foreign =
            "fatal: detected dubious ownership in repository at '/x'\nTo add an exception\n";
        let settings = "fatal: bad config line 2 in file C:/Users/mara/.gitconfig\n";
        let cases = [
            (fail(128, "fatal: not a git repository"), NoRoot::NotRepo),
            (fail(128, foreign), NoRoot::Owner),
            (fail(128, "fatal: this operation must be run in a work tree"), NoRoot::Bare),
            (fail(128, settings), NoRoot::Failed(settings.trim_end().into())),
            (Err(Failed::Spawn), NoRoot::NoGit),
            (Err(Failed::Broken), NoRoot::Failed("Could not run git".into())),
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
        assert_eq!(NoRoot::Owner.message(), "This folder belongs to another user");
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
        assert_eq!(git.status("/repo", None), GitStatus::Repo(parse_head_v2(STATUS)));
        let status = "--no-optional-locks -c core.quotepath=false status --porcelain=v2 --branch \
                      -z --untracked-files=no --ignore-submodules=all";
        assert_eq!(lines(&calls), [status]);
        let call = calls.lock().unwrap()[0].clone();
        // A big repository's status passes LOCAL's 4 s, and a killed one says nothing.
        assert_eq!((call.cwd.as_str(), call.opts), ("/repo", SCAN));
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
        assert_eq!(git.status("/repo", None), GitStatus::Repo(parse_head_v2(STATUS)));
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
        assert_eq!(git.branches("/repo").err(), refused);
        let (at, watch) = (at_repo(), Watch::default());
        assert_eq!(git.standing(&at, Some("main")).err(), refused);
        assert_eq!(git.fetch(&at, None, &watch).err(), refused);
        assert_eq!(git.pull(&at, "main", FAR).err(), refused);
        assert_eq!(git.merge(&at, "main", FAR).err(), refused);
        assert_eq!(git.rebase(&at, "main", FAR).err(), refused);
        let to = There {
            full: FAR.into(),
            remote: Some("origin".into()),
            name: "far".into(),
            apart: None,
        };
        assert_eq!(git.push(&at, "main", &to, true, &watch).err(), refused);
        assert_eq!(git.fetch_quietly(&at, "origin", &watch).err(), refused);
        assert_eq!(git.unpushed(&at, &Standing::default()).err(), refused);
        assert_eq!(git.undo_commit(&at, Oid::parse(ID).unwrap()).err(), refused);
        assert_eq!(git.brief(&at, &Ticked::default(), &watch).err(), refused);
        assert_eq!(git.commit(&at, "x", &Ticked::default(), false, &watch).err(), refused);
        let new = changes::parse("? a.log\0").entries.remove(0);
        assert_eq!(git.ignore(&at, &new, Ignore::One, &[]).err(), refused);
        let commit = ToCommit { message: "x".into(), shown: Ticked::default(), amend: false };
        for plan in [
            Plan { commit: Some(commit), ..Plan::default() },
            Plan { pull: Some(to.clone()), branch: Some("main".into()), ..Plan::default() },
            Plan { push: Some((to.clone(), true)), branch: Some("main".into()), ..Plan::default() },
        ] {
            let report = git.carry_out(&at, &plan, &watch, &|_| {});
            assert_eq!(report.stopped.map(|stopped| stopped.why), refused);
        }
        assert_eq!(git.overwrites(&at, "main", &to, &watch).err(), refused);
        let shown = overwrites(1);
        assert_eq!(git.force_push(&at, "main", &to, false, &shown, &watch).err(), refused);
        assert_eq!(git.switch(&at, &branch("main")).err(), refused);
        assert_eq!(git.new_branch(&at, "feat").err(), refused);
        assert_eq!(git.delete_branch(&at, "feat").err(), refused);
        assert_eq!(git.is_adrift(&at).err(), refused);
        let id = Oid::parse(ID).unwrap();
        let part = Part { skip: 0, count: 1, by_date: false };
        assert_eq!(git.refs(&at, Some(id), &watch).err(), refused);
        let page = git.commits(&at, &[id], part, &watch);
        assert_eq!(page.err(), refused.clone().map(NoPage::Failed));
        assert_eq!(git.message(&at, id, &watch).err(), refused);
        assert_eq!(git.details(&at, id, None, &watch).err(), refused);
        assert_eq!(git.branch_at(&at, "feat", id).err(), refused);
        assert_eq!(git.github_remotes(&at).err(), refused);
        assert_eq!(git.commit_page(&at, &[], id).err(), refused);
        let stash = Stash { id: ID.into(), place: 0, when: 0, text: "x".into() };
        assert_eq!(git.stashes(&at).err(), refused);
        assert_eq!(git.stash(&at, &Changes::default()).err(), refused);
        assert_eq!(git.unstash(&at, &stash).err(), refused);
        assert_eq!(git.drop_stash(&at, &stash).err(), refused);
        assert_eq!(git.keep_stash(&at, &stash).err(), refused);
        let merge = Operation { kind: Kind::Merge, id: ID.into(), branch: None, step: None };
        assert_eq!(git.go(&at, &merge, Go::Back).err(), refused);
        let row = "u UU N... 100644 100644 100644 100644 a b c a.txt\0";
        let row = &changes::parse(row).entries[0];
        assert_eq!(git.resolve(&at, row, Choice::Ours, true).err(), refused);
        let local = NewBranch::Local { name: "feat" };
        assert_eq!(git.add_worktree("/repo", &local, &Watch::default()).err(), refused);
        let check = git.removal_check("/repo", "/repo.worktrees/feat");
        assert_eq!(check.err(), refused);
        assert_eq!(git.list_worktrees("/repo", &[]).err(), refused);
        let removed = git.remove_worktree("/repo", &[], "/repo.worktrees/feat", false);
        assert_eq!(removed.err().map(|e| e.error), refused);
        assert_eq!(git.branches("/repo").err(), refused);
        assert!(!git.adopt_linked("/repo", "/repo.worktrees/feat"));
        assert_eq!(git.worktrees_stamp("/repo"), None);
        assert_eq!(git.distrust("/repo"), Ok(()));
        assert!(lines(&calls).is_empty());
    }

    #[test]
    fn a_new_branch_starts_at_the_commit_its_base_has_after_a_fetch() {
        let (git, calls) = make(&["/repo"], worktrees);
        let new = add(&git, " mani/otto ", "refs/remotes/origin/main").unwrap();
        let path = beside("mani/otto");
        assert_eq!(new, NewWorktree { path: path.clone(), branch: "mani/otto".into(), note: None });
        let fetch = "fetch --no-tags --no-recurse-submodules -- origin refs/heads/main";
        assert_eq!(only(&calls, "fetch"), [fetch]);
        let made = format!("worktree add -b mani/otto -- {path} {ID}");
        assert_eq!(only(&calls, "worktree add"), [made.as_str()]);
        for call in calls.lock().unwrap().iter() {
            let line = call.line();
            assert_eq!(call.cwd, "/repo", "{line}");
            if line == fetch {
                assert_eq!(call.opts.timeout, FETCH_FIRST);
                assert!(call.opts.env.contains(&("GIT_TERMINAL_PROMPT", "0")));
            } else if line == made {
                assert_eq!(call.opts, HOOKS);
            }
        }
        // Nothing to fetch for a branch of this repository.
        let (git, calls) = make(&["/repo"], worktrees);
        add(&git, "feat", "refs/heads/develop").unwrap();
        assert!(only(&calls, "fetch").is_empty());
    }

    #[test]
    fn a_branch_that_is_there_opens_and_a_remote_one_is_followed() {
        let (git, calls) = make(&["/repo"], worktrees);
        let watch = Watch::default();
        let open = |new: NewBranch| git.add_worktree("/repo", &new, &watch).map(|new| new.branch);
        assert_eq!(open(NewBranch::Local { name: "old" }), Ok("old".into()));
        assert_eq!(open(NewBranch::Remote { name: "x", remote: "origin" }), Ok("x".into()));
        let (old, x) = (beside("old"), beside("x"));
        let want = [
            format!("worktree add -- {old} old"),
            format!("worktree add --track -b x -- {x} refs/remotes/origin/x"),
        ];
        assert_eq!(only(&calls, "worktree add"), want);
        // The names as they are now, not as a dialog had them.
        let gone = "There is no branch \u{201c}feat\u{201d}".to_owned();
        assert_eq!(open(NewBranch::Local { name: "feat" }), Err(gone));
        let taken = "There is already a branch \u{201c}old\u{201d}".to_owned();
        assert_eq!(open(NewBranch::Remote { name: "old", remote: "origin" }), Err(taken));
        let gone = "The branch to start from is gone".to_owned();
        assert_eq!(open(NewBranch::Remote { name: "x", remote: "fork" }), Err(gone));
        assert_eq!(only(&calls, "worktree add").len(), 2);
    }

    #[test]
    fn a_worktree_starts_from_what_is_known_when_the_fetch_fails() {
        let (git, _) = make(&["/repo"], |args, cwd| match args {
            ["fetch", ..] => fail(128, "fatal: unable to access the server"),
            _ => worktrees(args, cwd),
        });
        let new = add(&git, "feat", "refs/remotes/origin/main").unwrap();
        let note = "Could not fetch, started from the last known origin/main";
        assert_eq!(new.note.as_deref(), Some(note));
    }

    #[test]
    fn a_worktree_goes_beside_the_main_checkout_under_a_name_that_is_free() {
        let list = parse_list(WT_LIST);
        let (git, _) = make(&[], repo);
        let free = |root: &str, name: &str, list: &[Entry]| {
            git.free_worktree_dir(root, name, list, &Watch::default()).unwrap()
        };
        assert_eq!(free("/repo", "feat", &list), beside("feat"));
        // From a worktree too, and never where git lists one, there or not.
        assert_eq!(free("/repo.worktrees/open", "feat", &list), beside("feat"));
        assert_eq!(free("/repo", "open", &list), beside("open-2"));
        // A root git does not list as such (a submodule's) is its own main checkout.
        let other = worktree_path(Path::new("/app/lib"), "feat");
        assert_eq!(Path::new(&free("/app/lib", "feat", &list)), other);
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("app");
        fs::create_dir_all(tmp.path().join("app.worktrees/feat")).unwrap();
        fs::create_dir_all(tmp.path().join("app.worktrees/feat-2")).unwrap();
        let path = free(root.to_str().unwrap(), "feat", &[]);
        assert_eq!(Path::new(&path), tmp.path().join("app.worktrees").join("feat-3"));
    }

    /// [`make`] for a server's git, which trusts `/repo`.
    fn make_far(
        answer: impl Fn(&[&str], &str) -> Result<Output, Failed> + Send + Sync + 'static,
    ) -> (Git, Calls) {
        let (Git { run, .. }, calls) = make(&[], answer);
        let git = Git::on_server(run, ServerTrust::open(None).on("me@box"), "p1");
        assert!(git.trust_root("/repo"));
        (git, calls)
    }

    /// Every folder counted as taken while nobody answered, so the search for a free one never ended.
    #[test]
    fn a_lost_connection_ends_the_search_for_a_free_folder() {
        for failed in [Failed::Lost, Failed::TimedOut, Failed::Cancelled, Failed::Spawn] {
            let (git, calls) = make_far(move |args, cwd| match args {
                ["--version"] => Err(failed),
                _ => worktrees(args, cwd),
            });
            let list = parse_list(WT_LIST);
            let free = git.free_worktree_dir("/repo", "feat", &list, &Watch::default());
            assert_eq!(free, Err(not_run(failed)));
            assert_eq!(add_to(&git, "feat"), Err(not_run(failed)));
            assert_eq!(only(&calls, "--version").len(), 2, "asked once each");
            assert!(only(&calls, "worktree add").is_empty());
        }
    }

    /// What a drop leaves on the server goes once it answers again, and nothing that is in use by then.
    #[test]
    fn a_worktree_that_lost_its_connection_is_taken_back_later() {
        let path = "/repo.worktrees/feat";
        let remove = format!("worktree remove --force --force -- {path}");
        let back = format!("update-ref -d refs/heads/feat {ID}");
        let half = format!("\nworktree {path}\nHEAD {ID}\nbranch refs/heads/feat\n");
        let elsewhere = format!("\nworktree /else\nHEAD {ID}\nbranch refs/heads/feat\n");
        let gone = [remove.as_str(), back.as_str()];
        for (left, takes) in [
            (format!("{half}locked initializing\n"), &gone[..]),
            // The drop came before git had made it.
            (String::new(), &gone[1..]),
            // git went on there and finished, or somebody works with the branch.
            (half.clone(), &[]),
            (format!("{half}locked mine\n"), &[]),
            (elsewhere, &[]),
        ] {
            let list = format!("{WT_LIST}{left}");
            let down = Arc::new(Mutex::new(false));
            let (line, added) = (down.clone(), Mutex::new(false));
            let (git, calls) = make_far(move |args, cwd| match args {
                ["worktree", "add", ..] => {
                    *added.lock().unwrap() = true;
                    *line.lock().unwrap() = true;
                    Err(Failed::Lost)
                }
                _ if *line.lock().unwrap() => Err(Failed::Lost),
                ["--version"] => Err(Failed::NoFolder),
                ["worktree", "list", ..] if *added.lock().unwrap() => ok(&list),
                _ => worktrees(args, cwd),
            });
            assert_eq!(add_to(&git, "feat"), Err("Connection lost".into()));
            assert!(git.list_worktrees("/repo", &[]).is_err(), "still down");
            *down.lock().unwrap() = false;
            for _ in 0..2 {
                git.list_worktrees("/repo", &[]).unwrap();
            }
            let took = [only(&calls, "worktree remove"), only(&calls, "update-ref")].concat();
            assert_eq!(took, takes, "{left}");
        }
    }

    /// A step whose end nobody saw is not over, and an operation nobody could ask about may be open.
    #[test]
    fn an_operation_a_server_does_not_tell_of_is_not_none() {
        let rebasing = "interactive rebase in progress; onto 1234567\n\
            Last command done (1 command done):\n";
        let at = RepoAt { disk: Disk::Server("p1".into()), ..at_repo() };
        let stepped = Arc::new(Mutex::new(false));
        let done = stepped.clone();
        let (git, calls) = make_far(move |args, cwd| match args {
            ["rebase", ..] => {
                *done.lock().unwrap() = true;
                ok("")
            }
            [_, "status", "--long", ..] if *done.lock().unwrap() => Err(Failed::Lost),
            [_, "status", "--long", ..] => ok(rebasing),
            _ => worktrees(args, cwd),
        });
        let open = git.operation(&at).unwrap().unwrap();
        assert_eq!(git.go(&at, &open, Go::On), Err(UNCHECKED.into()));
        assert_eq!(only(&calls, "rebase").len(), 1);
        let commit = git.commit(&at, "x", &Ticked::default(), false, &Watch::default());
        assert_eq!(commit, Err("Connection lost".into()));
        assert_eq!(git.merge(&at, "main", FAR), Err("Connection lost".into()));
    }

    /// The guard and the gate hold on a server as they do here, and its paths have `/` on every system.
    #[test]
    fn a_server_s_git_has_the_same_guard_and_gate() {
        let calls = Calls::default();
        let seen = calls.clone();
        let run: Run = Box::new(move |call: &Call| {
            let argv = call.args.iter().map(|a| a.to_string()).collect();
            seen.lock().unwrap().push(Seen { argv, cwd: call.cwd.into(), opts: *call.opts });
            match &call.args[2..] {
                ["--version"] if call.cwd != "/repo.worktrees/feat" => Err(Failed::NoFolder),
                args => worktrees(args.strip_prefix(&SHOW_UNTRACKED[..]).unwrap_or(args), call.cwd),
            }
        });
        let git = Git::on_server(run, ServerTrust::open(None).on("me@box"), "p1");
        assert_eq!(git.resolve_root("/repo/sub"), Ok("/repo".into()));
        assert_eq!(git.status("/repo", None), GitStatus::Untrusted { root: "/repo".into() });
        assert_eq!(git.repo_at("/repo"), Err(NoRepo::Untrusted { root: "/repo".into() }));
        assert_eq!(add_to(&git, "feat"), Err(UNTRUSTED_ACTION_MESSAGE.into()));
        let at = RepoAt { disk: Disk::Server("p1".into()), ..at_repo() };
        assert_eq!(git.operation(&at), Err(UNTRUSTED_ACTION_MESSAGE.into()));
        assert!(only(&calls, "").iter().all(|line| *line == ROOT_PROBE.join(" ")));

        assert!(git.trust_root("/repo"));
        assert_eq!(git.worktrees_stamp("/repo"), None);
        assert_eq!(add_to(&git, "feat").unwrap().path, "/repo.worktrees/feat-2");
        for call in calls.lock().unwrap().iter() {
            assert_eq!(call.argv[..2], UNTRUSTED_REPO_ARGS, "{}", call.line());
        }

        let lost = Git::on_server(
            Box::new(|_: &Call| Err(Failed::Lost)),
            ServerTrust::open(None).on("me@box"),
            "p1",
        );
        assert_eq!(lost.resolve_root("/repo"), Err(NoRoot::Unknown));
        lost.trust_root("/repo");
        let to =
            There { full: FAR.into(), remote: Some("o".into()), name: "x".into(), apart: None };
        let pushed = lost.push(&at, "x", &to, false, &Watch::default());
        assert_eq!(pushed, Err("Connection lost. The push may have gone through".into()));
        assert_eq!(lost.switch(&at, &branch("x")), Err("Connection lost".into()));
    }

    /// Its git may call its folder a share (`git init --separate-git-dir`): Windows would log in
    /// there with the user's name at the first look.
    #[test]
    fn a_share_is_no_answer_of_a_server_s_git() {
        for share in ["//evil.example/s", "\\\\evil.example\\s", "/??/UNC/evil.example/s"] {
            let says = share.to_owned();
            let run: Run = Box::new(move |call: &Call| match call.args[2..].last() {
                Some(&"--is-inside-work-tree") if call.cwd == "/repo" => ok(REV_PARSE_OK),
                Some(&"--is-inside-work-tree") => ok(&format!("{says}\ntrue\n")),
                _ => ok(&format!("/repo/.git\n{says}\n")),
            });
            let git = Git::on_server(run, ServerTrust::open(None).on("me@box"), "p1");
            assert_eq!(git.resolve_root("/x"), Err(NoRoot::NotRepo), "{share}");
            git.trust_root("/repo");
            assert_eq!(git.repo_at("/repo"), Err(NoRepo::OldGit), "{share}");
        }
    }

    #[test]
    fn a_bad_branch_name_never_reaches_git() {
        let (git, calls) = make(&["/repo"], repo);
        let bad = NewBranch::Local { name: "-rf" };
        assert!(git.add_worktree("/repo", &bad, &Watch::default()).is_err());
        assert!(git.switch(&at_repo(), &branch("-rf")).is_err());
        assert!(git.new_branch(&at_repo(), "a..b").is_err());
        assert!(git.branch_at(&at_repo(), "-D", Oid::parse(ID).unwrap()).is_err());
        assert!(lines(&calls).is_empty());
    }

    #[test]
    fn an_add_that_fails_takes_back_only_what_it_made() {
        let develop = "refs/heads/develop";
        let back = format!("update-ref -d refs/heads/feat {ID}");
        // Somebody else's branch of that name, made in between.
        let (git, calls) = make(&["/repo"], |args, cwd| match args {
            ["worktree", "add", ..] => fail(255, TAKEN),
            _ => worktrees(args, cwd),
        });
        let taken = "fatal: a branch named 'feat' already exists";
        assert_eq!(add(&git, "feat", develop), Err(taken.into()));
        assert!(!git.is_trusted(&beside("feat")) && only(&calls, "update-ref").is_empty());

        let (git, calls) = make(&["/repo"], |args, cwd| match args {
            ["worktree", "add", ..] => fail(128, "something went sideways\n"),
            _ => worktrees(args, cwd),
        });
        assert_eq!(add(&git, "feat", develop), Err("something went sideways".into()));
        assert_eq!(only(&calls, "update-ref"), [back.as_str()]);
        assert!(only(&calls, "worktree remove").is_empty(), "git lists none: nothing to remove");

        // Ended half way: git lists it, with the lock it works under.
        let made = Mutex::new(false);
        let (git, calls) = make(&["/repo"], move |args, cwd| match args {
            ["worktree", "add", ..] => {
                *made.lock().unwrap() = true;
                Err(Failed::Cancelled)
            }
            ["worktree", "list", ..] if *made.lock().unwrap() => {
                let feat = beside("feat");
                ok(&format!("{WT_LIST}\nworktree {feat}\nHEAD {ID}\nlocked initializing\n"))
            }
            _ => worktrees(args, cwd),
        });
        assert_eq!(add(&git, "feat", develop), Err("Cancelled".into()));
        let remove = format!("worktree remove --force --force -- {}", beside("feat"));
        assert_eq!(only(&calls, "worktree remove"), [remove]);
        assert_eq!(only(&calls, "update-ref"), [back]);
    }

    #[test]
    fn a_worktree_whose_hook_failed_is_there_and_says_so() {
        let made = Mutex::new(false);
        let (git, calls) = make(&["/repo"], move |args, cwd| match args {
            ["worktree", "add", ..] => {
                *made.lock().unwrap() = true;
                fail(1, "Preparing worktree (new branch 'feat')\nno lfs on your path\n")
            }
            ["worktree", "list", ..] if *made.lock().unwrap() => {
                ok(&format!("{WT_LIST}\nworktree {}\nHEAD {ID}\n", beside("feat")))
            }
            _ => worktrees(args, cwd),
        });
        let new = add(&git, "feat", "refs/heads/develop").unwrap();
        let note = "A hook of the repository failed: no lfs on your path";
        assert_eq!(new.note.as_deref(), Some(note));
        assert!(only(&calls, "update-ref").is_empty());
    }

    /// `lines` without the look for links a step would go through, and for what is in its way.
    fn but_the_look(mut lines: Vec<String>) -> Vec<String> {
        lines.retain(|line| !line.starts_with("diff --raw "));
        lines
    }

    #[test]
    fn a_pull_takes_in_what_is_only_there_and_nothing_else() {
        let pull = |counts: &'static str| {
            let (git, calls) = make(&["/repo"], move |args, _| match args {
                ["rev-list", ..] => ok(counts),
                ["symbolic-ref", ..] => ok("refs/heads/main\n"),
                _ => ok(""),
            });
            (git.pull(&at_repo(), "main", FAR), lines(&calls), calls)
        };
        let on = "symbolic-ref -q HEAD".to_owned();
        let count = format!("rev-list --left-right --count HEAD...{FAR} --");
        let (pulled, ran, calls) = pull("0\t3\n");
        assert_eq!(pulled, Ok(Pulled::New(3)));
        let merge = format!("merge --ff-only {FAR}");
        assert_eq!(but_the_look(ran), [on.clone(), count.clone(), merge]);
        assert_eq!(calls.lock().unwrap().last().unwrap().opts, HOOKS);
        assert_eq!(pull("2\t0\n").0, Ok(Pulled::UpToDate));
        let (pulled, ran, _) = pull("2\t3\n");
        assert_eq!(pulled, Ok(Pulled::Apart(Apart { ahead: 2, behind: 3 })));
        assert_eq!(ran, [on, count]);
        assert!(pull("").0.is_err(), "the branch is gone there");
    }

    #[test]
    fn a_push_names_both_ends_and_forces_only_over_what_was_shown() {
        let sent = |answer: &'static str| {
            make(&["/repo"], move |args, _| match args {
                ["push", ..] => ok(answer),
                ["symbolic-ref", ..] => ok("refs/remotes/origin/main\n"),
                ["rev-parse", ..] => ok(ID),
                ["config", ..] => fail(1, ""),
                _ => ok(""),
            })
        };
        let to = |name: &str| There {
            full: format!("refs/remotes/origin/{name}"),
            remote: Some("origin".into()),
            name: name.into(),
            apart: Some(Apart::default()),
        };
        let (watch, at) = (Watch::default(), at_repo());
        let (git, calls) = sent("*\trefs/heads/x:refs/heads/x\t[new branch]\nDone\n");
        assert_eq!(git.push(&at, "x", &to("x"), true, &watch), Ok(Pushed::Sent));
        let refs = "refs/heads/x:refs/heads/x";
        let push = format!("push --porcelain --set-upstream -- origin {refs}");
        assert_eq!(only(&calls, "push"), [push]);
        let shown = overwrites(2);
        git.force_push(&at, "x", &to("x"), false, &shown, &watch).unwrap();
        let lease = format!("--force-with-lease=refs/heads/x:{ID}");
        let push = format!("push --porcelain {lease} -- origin {refs}");
        assert_eq!(only(&calls, "push")[1..], [push]);
        assert!(git.force_push(&at, "main", &to("main"), false, &shown, &watch).is_err());
        assert_eq!(only(&calls, "push").len(), 2, "never on the default branch");
        let moved = Overwrites { ours: "2".repeat(40), ..shown };
        let ran = git.force_push(&at, "x", &to("x"), false, &moved, &watch);
        assert_eq!(ran, Err(BRANCH_MOVED.into()));
        assert_eq!(only(&calls, "push").len(), 2, "not what was asked about");
    }

    #[test]
    fn git_s_own_ssh_never_waits_for_an_answer_but_the_user_s_is_left_alone() {
        if ["GIT_SSH", "GIT_SSH_COMMAND"].iter().any(|var| std::env::var_os(var).is_some()) {
            return;
        }
        let net = |answer: Result<Output, Failed>| {
            make(&["/repo"], move |_, _| answer.clone()).0.net("/repo")
        };
        assert_eq!(net(fail(1, "")), NET_BATCH);
        assert!(NET_BATCH.env.contains(&("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")));
        assert!(NET.env.iter().all(|pair| NET_BATCH.env.contains(pair)));
        assert_eq!(net(ok("core.sshcommand\nplink\0")), NET);
        assert_eq!(net(Err(Failed::TimedOut)), NET, "not known: nothing is changed");
    }

    #[test]
    fn a_write_waits_for_another_git_s_lock_and_then_says_so() {
        let held = "fatal: Unable to create '/repo/.git/index.lock': File exists.\n\n\
                    Another git process seems to be running in this repository, e.g.\n";
        let tries = Arc::new(Mutex::new(0));
        let count = tries.clone();
        let (git, _) = make(&["/repo"], move |args, cwd| {
            if args[0] != "checkout" {
                return repo(args, cwd);
            }
            let mut tries = count.lock().unwrap();
            *tries += 1;
            if *tries < 2 { fail(128, held) } else { ok("") }
        });
        let switch = |git: &Git| git.switch(&at_repo(), &branch("feat/x"));
        assert_eq!(switch(&git), Ok(()));
        assert_eq!(*tries.lock().unwrap(), 2);
        let (git, calls) = make(&["/repo"], move |_, _| fail(128, held));
        assert_eq!(switch(&git), Err(LOCKED.into()));
        assert_eq!(only(&calls, "checkout").len(), 1 + LOCK_WAITS.len());
        // Any other refusal is final.
        let (git, calls) = make(&["/repo"], |_, _| fail(128, "fatal: Unable to create '/x': No"));
        assert!(switch(&git).is_err());
        assert_eq!(only(&calls, "checkout").len(), 1);
    }

    #[test]
    fn a_checkout_is_named_with_its_two_git_folders_once_it_is_trusted() {
        let own = "/repo/.git/worktrees/x\n/repo/.git\n";
        let answer = move |args: &[&str], _: &str| match args {
            ["rev-parse", "--show-toplevel", ..] => ok(REV_PARSE_OK),
            _ => ok(own),
        };
        let at = RepoAt {
            root: "/repo".into(),
            git_dir: "/repo/.git/worktrees/x".into(),
            common_dir: "/repo/.git".into(),
            disk: Disk::Here,
        };
        assert_eq!(make(&["/repo"], answer).0.repo_at("/repo/sub"), Ok(at));
        let (git, calls) = make(&[], answer);
        assert_eq!(git.repo_at("/repo/sub"), Err(NoRepo::Untrusted { root: "/repo".into() }));
        assert_eq!(lines(&calls).len(), 1, "only the root probe");
        // Before 2.31 git prints the option it does not know, and paths of its own.
        let (git, _) = make(&["/repo"], |args, _| match args {
            ["rev-parse", "--show-toplevel", ..] => ok(REV_PARSE_OK),
            _ => ok("--path-format=absolute\n.git\n.git\n"),
        });
        assert_eq!(git.repo_at("/repo"), Err(NoRepo::OldGit));
        let (git, _) = make(&["/repo"], |_, _| Err(Failed::Spawn));
        assert_eq!(git.repo_at("/repo"), Err(NoRepo::No(NoRoot::NoGit)));
    }

    #[test]
    fn a_checkout_takes_refs_only() {
        let (git, calls) = make(&["/repo"], repo);
        let at = at_repo();
        git.switch(&at, &branch("feat/x")).unwrap();
        let far = Branch { full: FAR.into(), remote: Some("origin".into()), ..branch("far") };
        git.switch(&at, &far).unwrap();
        git.new_branch(&at, "new").unwrap();
        let track = format!("checkout --track -b far {FAR} --");
        let ran = but_the_look(lines(&calls));
        assert_eq!(ran, ["checkout feat/x --", &track, "checkout -b new --"]);
        let dirty = "error: Your local changes would be overwritten by checkout.";
        let (git, _) = make(&["/repo"], move |_, _| fail(1, dirty));
        let commit = "Commit your changes or put them aside first".to_owned();
        assert_eq!(git.switch(&at, &branch("feat/x")), Err(commit));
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
        let calls = lines(&calls);
        let removed = "worktree remove --force -- /repo.worktrees/open";
        assert_eq!(calls.last().map(String::as_str), Some(removed));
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
        let failed = RemoveFailed { error: dirty.into(), needs_force: true, in_use: false };
        assert_eq!(refused, Err(failed));
        let locked = "fatal: is a locked working tree, use 'remove -f -f'";
        let (git, _) = make(&["/repo"], move |args, cwd| match args {
            ["worktree", "remove", ..] => fail(128, locked),
            _ => worktrees(args, cwd),
        });
        let refused = git.remove_worktree("/repo", &[], "/repo.worktrees/done", false);
        let failed = RemoveFailed { error: locked.into(), needs_force: false, in_use: false };
        assert_eq!(refused, Err(failed));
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
        git.switch(&at_repo(), &branch("main")).unwrap();
        git.remove_worktree("/repo", &[], "/repo.worktrees/done", false).unwrap();
        let calls = calls.lock().unwrap();
        for c in calls.iter() {
            let line = c.line();
            let is = |all: &[&str]| all.iter().any(|w| line.starts_with(w));
            let long = is(&["worktree remove", "checkout"]);
            let want = if is(&["branch -d"]) { WRITE } else { LOCAL };
            // What the switch would change, which takes a look at both commits.
            let want = if is(&["diff --raw"]) { crate::in_the_way::FAR } else { want };
            assert_eq!(c.opts, if long { HOOKS } else { want }, "{line}");
        }
        assert!(HOOKS.timeout > WRITE.timeout && WRITE.timeout > LOCAL.timeout);

        let late = "git did not finish".to_owned();
        let (git, _) = make(&["/repo"], |_, _| Err(Failed::TimedOut));
        assert_eq!(git.switch(&at_repo(), &branch("main")), Err(late.clone()));
        let feat = NewBranch::Local { name: "feat" };
        assert_eq!(git.add_worktree("/repo", &feat, &Watch::default()), Err(late.clone()));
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
        assert_eq!(git.switch(&at_repo(), &branch("main")), Err(COULD_NOT_RUN.into()));
    }

    #[test]
    fn every_call_on_every_path_carries_the_guard() {
        let (git, calls) = make(&["/repo"], worktrees);
        git.resolve_root("/repo/sub").unwrap();
        git.status("/repo", None);
        git.switch(&at_repo(), &branch("main")).unwrap();
        add(&git, "feat-x", "refs/remotes/origin/main").unwrap();
        git.removal_check("/repo", "/repo.worktrees/open").unwrap();
        git.fetch(&at_repo(), None, &Watch::default()).unwrap();
        git.list_worktrees("/repo", &[]).unwrap();
        git.adopt_linked("/repo", "/repo.worktrees/open");
        git.branches("/repo").unwrap();
        git.remove_worktree("/repo", &[], "/repo.worktrees/done", false).unwrap();
        git.distrust("/repo").unwrap();
        let calls = calls.lock().unwrap();
        for sub in ["rev-parse", "status", "for-each-ref", "checkout", "fetch"] {
            assert!(calls.iter().any(|c| c.argv.iter().any(|a| a == sub)), "{sub} never ran");
        }
        for sub in ["worktree add", "worktree list", "worktree remove", "branch -d"] {
            assert!(calls.iter().any(|c| c.line().starts_with(sub)), "{sub} never ran");
        }
        assert!(calls.iter().all(|c| c.argv[..2] == UNTRUSTED_REPO_ARGS));
    }

    #[test]
    fn the_guarded_run_is_the_only_way_to_git() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        // Every line of every file, but comments and what comes behind the tests module's start.
        let mut code: Vec<(String, String)> = Vec::new();
        let mut files: Vec<PathBuf> = vec![src.clone()];
        while let Some(folder) = files.iter().position(|file| file.is_dir()) {
            let inside = fs::read_dir(files.swap_remove(folder)).unwrap();
            files.extend(inside.map(|e| e.unwrap().path()));
        }
        for file in files {
            let name = file.strip_prefix(&src).unwrap().to_str().unwrap().to_owned();
            assert!(name.ends_with(".rs"), "{name} is no code");
            let source = fs::read_to_string(&file).unwrap();
            let lines = source.lines().take_while(|l| *l != "mod tests {");
            let lines = lines.filter(|l| !l.trim_start().starts_with("//"));
            code.extend(lines.map(|l| (name.clone(), l.to_owned())));
        }
        let sites = |needle: &[&str]| -> Vec<usize> {
            let needle = needle.concat();
            (0..code.len()).filter(|&i| code[i].1.contains(&needle)).collect()
        };
        let only = |needle: &[&str], file: &str, why: &str| -> usize {
            let sites = sites(needle);
            let files: Vec<&str> = sites.iter().map(|&i| code[i].0.as_str()).collect();
            assert_eq!(files, [file], "{why}");
            sites[0]
        };
        let call = only(&["(self", ".run)("], "service.rs", "git is reached around the guard");
        let wrapper = only(&["fn run_held(&self, ", "call: &Call)"], "service.rs", "run() is gone");
        assert!(call > wrapper && call <= wrapper + 3, "the call is outside the guarded run()");
        // Nobody but the rename itself works in a folder that is being renamed.
        let held = sites(&[".run_held", "("]).into_iter().map(|i| code[i].0.as_str());
        let held: Vec<&str> = held.filter(|file| *file != "folder_move.rs").collect();
        assert_eq!(held, ["service.rs"], "git runs in a folder that is held");
        // And nothing starts git but `run_git`, which nothing here calls past the guard.
        only(&["Command", "::new("], "run.rs", "git is started outside run_git");
        only(&["run_git", "("], "run.rs", "run_git is called past the guard");
        // gh starts by itself too, and only for the one that asks in no repository.
        only(&["(self", ".start)("], "github.rs", "gh is asked around its queue");
    }

    #[test]
    fn git_says_whether_case_tells_two_branches_apart() {
        let says = |answer: fn() -> Result<Output, Failed>| {
            let (git, calls) = make(&["/repo"], move |_, _| answer());
            assert!(!git.folds_case("/untrusted"));
            let folds = git.folds_case("/repo");
            assert_eq!(lines(&calls), ["config --type=bool --get core.ignorecase"]);
            folds
        };
        assert!(says(|| ok("true\n")));
        assert!(!says(|| ok("false\n")) && !says(|| fail(1, "")));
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
        let run: Run = Box::new(|_: &Call| Err(Failed::Spawn));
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
        assert!(!git.is_trusted(&roots[2]) && git.was_trusted(&roots[2]));
        assert!(!git.was_trusted(&at("other")));
    }

    #[test]
    fn the_failure_line_is_cut_and_shows_no_control_character() {
        let hook = format!("remote: \x1b[31mno\x1b[0m \u{202e}exe.txt {}\n", "x".repeat(1000));
        let (git, _) = make(&["/repo"], move |args, _| match args {
            ["symbolic-ref", ..] => ok("refs/heads/main\n"),
            _ => fail(1, &hook),
        });
        let shown = git.merge(&at_repo(), "main", FAR).unwrap_err();
        assert!(shown.starts_with("remote: \u{241b}[31mno"), "{shown}");
        assert!(!shown.chars().any(|c| c.is_control() || c == '\u{202e}'), "{shown}");
        assert_eq!(shown.chars().count(), 301);
        assert!(shown.ends_with('\u{2026}'));
        // A remote may carry a password, and git's line quotes it.
        let line = error_line("fatal: unable to access 'https://me:pw@host/x.git/': no\n");
        assert_eq!(line, "fatal: unable to access 'https://host/x.git/': no");
    }

    #[test]
    fn the_failure_line_beats_progress_and_falls_back_to_the_first() {
        assert_eq!(error_line(TAKEN), "fatal: a branch named 'feat' already exists");
        assert_eq!(error_line("warning: x\r\nerror: y\r\n"), "error: y");
        assert_eq!(error_line("  plain words  \n"), "plain words");
        assert_eq!(error_line(""), "");
    }
}
