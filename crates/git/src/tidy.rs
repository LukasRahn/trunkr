//! What can go in a repository that has many worktrees: how each stands, and the folders in it that a
//! build makes again, with how much room they take.
//!
//! Such a folder has one of the names in [`MADE_AGAIN`], git ignores it, and tracks nothing in it. That
//! is looked at once more right before it goes. Nothing is counted or deleted behind a link.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::removal::{MADE_AGAIN, RemovalCheck};
use crate::run::{Call, SCAN, Watch};
use crate::service::{Git, RepoAt, failure, gets_free, is_gone, not_run};
use crate::setup::below;
use crate::worktrees::{same_path, within};

/// Of the names in [`MADE_AGAIN`] those that are fetched again, not built: that needs the network.
const FETCHED: [&str; 3] = ["node_modules", ".venv", "venv"];
/// How many changed files are asked when they changed.
const ASKED: usize = 200;
/// How many folders of a checkout are listed.
const LISTED: usize = 40;

/// How a worktree stands that may go.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rests {
    /// What goes with it.
    pub check: RemovalCheck,
    /// Its commits that are neither at a remote nor in the main checkout's branch.
    pub own: usize,
    /// Its branch never got a commit.
    pub fresh: bool,
    /// Its folder is not there, and nor is what it was in: it may be on a drive that is unplugged.
    pub away: bool,
    /// When something was last done there, in milliseconds since 1970; 0: nobody knows.
    pub used: u64,
}

/// A folder a build makes again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    /// Its path in the checkout, with `/`.
    pub path: String,
    /// It is fetched again rather than built.
    pub fetched: bool,
}

const WORKS_THERE: &str = "A program works in it";

fn when(time: SystemTime) -> u64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
    u64::try_from(since.as_millis()).unwrap_or(0)
}

impl Git {
    /// How the worktree in `path` of `root`'s repository stands.
    pub fn rests(&self, root: &str, path: &str) -> Result<Rests, String> {
        let check = self.removal_check(root, path)?;
        if check.gone {
            return Ok(Rests { check, away: !is_gone(path), ..Rests::default() });
        }
        let at = self.repo_at(path).map_err(|_| "git could not look into this worktree")?;
        let lines = |args: &[&str]| {
            let out = self.run(&Call::new(args, &at.root, &SCAN)).map_err(not_run)?;
            match out.code {
                0 => Ok(out.stdout),
                _ => Err(failure(&out.stderr, "git could not look into this worktree")),
            }
        };
        let mut rests = Rests { used: self.used(&at, &check.changed), ..Rests::default() };
        if let Some((branch, merged)) = &check.branch {
            let main = self.list_worktrees(root, &[])?.into_iter().next();
            let main = main.map(|main| main.entry.head).unwrap_or_default();
            if !merged {
                let mut args = vec!["rev-list", "--count", "HEAD", "--not", "--remotes"];
                args.extend((!main.is_empty()).then_some(main.as_str()));
                rests.own = lines(&args)?.trim().parse().unwrap_or(0);
            }
            rests.fresh = self.is_fresh(&at, branch);
        }
        Ok(Rests { check, ..rests })
    }

    /// Whether `branch` never got a commit of its own: it was made, and at most went along with another
    /// one since.
    pub(crate) fn is_fresh(&self, at: &RepoAt, branch: &str) -> bool {
        let full = format!("refs/heads/{branch}");
        let args = ["log", "-g", "-n", "30", "--format=%gs", &full, "--"];
        let log = self.run(&Call::new(&args, &at.root, &SCAN)).ok().filter(|out| out.code == 0);
        let is_none = |did: &str| {
            did.starts_with("branch: Created")
                || did.starts_with("Branch: renamed")
                || did.starts_with("reset: moving to")
                || did.ends_with(": Fast-forward")
        };
        log.is_some_and(|log| !log.stdout.is_empty() && log.stdout.lines().all(is_none))
    }

    /// The last commit, tick or switch, or the last change of a file that is not committed.
    pub(crate) fn used(&self, at: &RepoAt, changed: &[String]) -> u64 {
        let of_git = ["index", "HEAD", "logs/HEAD"].map(|name| at.git_dir.join(name));
        let root = Path::new(&at.root);
        let files = changed.iter().take(ASKED).map(|name| root.join(name));
        let times = of_git.into_iter().chain(files).filter_map(|file| {
            let file = fs::symlink_metadata(file).ok()?;
            Some(when(file.modified().ok()?))
        });
        times.max().unwrap_or(0)
    }

    /// The folders in the checkout `path` of `root`'s repository that a build makes again.
    pub fn made_again(&self, root: &str, path: &str) -> Result<Vec<Made>, String> {
        self.gate(root)?;
        if !self.is_here() {
            return Ok(Vec::new());
        }
        if !same_path(root, path) && !self.adopt_linked(root, path) {
            return Err("git could not look into this worktree".into());
        }
        let args = ["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"];
        let out = self.run(&Call::new(&args, path, &SCAN)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git ls-files failed"));
        }
        let named = |entry: &&str| {
            let folder = entry.strip_suffix('/').map(|it| it.rsplit('/').next().unwrap_or(it));
            folder.is_some_and(|name| MADE_AGAIN.contains(&name))
        };
        let folders: Vec<&str> = out.stdout.split_terminator('\0').filter(named).collect();
        if folders.is_empty() {
            return Ok(Vec::new());
        }
        // One that holds nothing but ignored files is among them, whatever git says of the folder.
        let all = folders.join("\0");
        let args = ["check-ignore", "--stdin", "-z"];
        let call = Call { stdin: Some(all.as_bytes()), ..Call::new(&args, path, &SCAN) };
        let out = self.run(&call).map_err(not_run)?;
        if out.code > 1 {
            return Err(failure(&out.stderr, "git check-ignore failed"));
        }
        let mut made = Vec::new();
        for name in out.stdout.split_terminator('\0').take(LISTED) {
            let name = name.trim_end_matches('/');
            let last = name.rsplit('/').next().unwrap_or(name);
            let Ok(Some((folder, meta))) = below(Path::new(path), name) else { continue };
            // A repository of its own is somebody's work, whatever its folder is called.
            if meta.is_dir() && fs::symlink_metadata(folder.join(".git")).is_err() {
                made.push(Made { path: name.to_owned(), fetched: FETCHED.contains(&last) });
            }
        }
        Ok(made)
    }

    /// Deletes the folder `name`, one of [`Self::made_again`]. `Err`: it is none of those any more, a
    /// program works in it, or some of it is still there.
    pub fn free(&self, root: &str, path: &str, name: &str) -> Result<(), String> {
        if !self.made_again(root, path)?.iter().any(|made| made.path == name) {
            return Err("It is no build output any more".into());
        }
        let args = ["--literal-pathspecs", "ls-files", "-z", "--", name];
        let tracked = self.run(&Call::new(&args, path, &SCAN)).map_err(not_run)?;
        if tracked.code != 0 || !tracked.stdout.is_empty() {
            return Err("Git tracks files in it".into());
        }
        let folder = Path::new(path).join(name);
        let text = folder.to_string_lossy();
        let rows = self.list_worktrees(root, &[])?;
        if rows.iter().any(|row| within(&row.entry.path, &text)) {
            return Err("A worktree is in it".into());
        }
        if !gets_free(&folder) {
            return Err(WORKS_THERE.into());
        }
        match fs::remove_dir_all(&folder) {
            Err(_) if fs::symlink_metadata(&folder).is_ok() => {
                Err("Some of it is in use and still there".into())
            }
            _ => Ok(()),
        }
    }
}

/// Adds what the files in `folder` take to `sum`, but for those below one of `without`. It follows no
/// link. `false`: `watch` ended it before it was through.
pub fn measure(folder: &Path, without: &[&Path], sum: &AtomicU64, watch: &Watch) -> bool {
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            if watch.cancelled() {
                return false;
            }
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                let path = entry.path();
                if !without.contains(&path.as_path()) {
                    folders.push(path);
                }
            } else if kind.is_file()
                && let Ok(file) = entry.metadata()
            {
                sum.fetch_add(file.len(), Ordering::Relaxed);
            }
        }
    }
    true
}
