//! Throwaway repositories for the tests against a real git.

// Each test binary takes the ones it needs.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use trunkr_config::repair::Platform;
use trunkr_git::changes::{Changes, Entry};
use trunkr_git::run::{Call, Failed, Opts, Output, Run, Watch, run_git};
use trunkr_git::service::{Git, NewBranch, NewWorktree, RepoAt};
use trunkr_git::trust::TrustStore;

/// git as a user's shell runs it, without the guard.
pub fn plain(dir: &Path, args: &[&str]) -> String {
    let identity = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"];
    let out = Command::new("git").args(identity).args(args).current_dir(dir).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// The real path of a folder, as a plain path: `canonicalize` writes `\\?\C:\…` on Windows.
pub fn real(p: &Path) -> PathBuf {
    let p = p.canonicalize().unwrap();
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(plain) => PathBuf::from(plain),
        None => p,
    }
}

/// A path as git prints it (`--show-toplevel`): with `/` on Windows too.
pub fn spelled(p: &Path) -> String {
    let s = p.to_str().unwrap();
    if cfg!(windows) { s.replace('\\', "/") } else { s.to_owned() }
}

/// A repository with one commit on `main`, by its real path (git answers with that one).
pub fn repo(parent: &Path, name: &str) -> PathBuf {
    let dir = parent.join(name);
    fs::create_dir(&dir).unwrap();
    let dir = real(&dir);
    plain(&dir, &["-c", "init.defaultBranch=main", "init", "-q"]);
    fs::write(dir.join("a.txt"), "a\n").unwrap();
    plain(&dir, &["add", "."]);
    plain(&dir, &["commit", "-qm", "first"]);
    assert_eq!(plain(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    dir
}

pub fn service(trusted: &[&Path]) -> Git {
    let mut store = TrustStore::open(None, Platform::current());
    for root in trusted {
        store.trust(root.to_str().unwrap());
    }
    Git::new(Box::new(run_git), store)
}

/// git with `file` as the settings of its user, and none of this PC's. It finds an address by itself,
/// as on a computer whose name has a domain.
pub fn with_global(file: &Path) -> Run {
    let file: &'static str = Box::leak(path(file).to_owned().into_boxed_str());
    Box::new(move |call| {
        let found = ("EMAIL", "root@srv1.example.net");
        let own = [("GIT_CONFIG_GLOBAL", file), ("GIT_CONFIG_NOSYSTEM", "1"), found];
        let env: Vec<_> = call.opts.env.iter().copied().chain(own).collect();
        let opts = Opts { env: Box::leak(env.into_boxed_slice()), ..*call.opts };
        run_git(&Call { opts: &opts, ..*call })
    })
}

/// A new worktree on the new branch `name`, from the branch checked out at `root`.
pub fn new_worktree(git: &Git, root: &str, name: &str) -> NewWorktree {
    let branches = git.branches(root).unwrap();
    let base = branches.all.iter().find(|b| branches.here.as_ref() == Some(&b.full)).unwrap();
    git.add_worktree(root, &NewBranch::From { name, base }, &Watch::default()).unwrap()
}

/// A checkout the user trusts, as the Git tab holds one.
pub struct Checkout {
    pub git: Git,
    pub at: RepoAt,
    pub dir: PathBuf,
}

impl Checkout {
    /// The checkout at `dir`, whose git runs through `run`. A name and an address to commit with,
    /// and files as they are written, whatever this PC's own settings say.
    pub fn at(dir: &Path, run: Run) -> Checkout {
        for (key, value) in [
            ("user.name", "t"),
            ("user.email", "t@t"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
        ] {
            plain(dir, &["config", key, value]);
        }
        let mut store = TrustStore::open(None, Platform::current());
        store.trust(path(dir));
        let git = Git::new(run, store);
        let at = git.repo_at(path(dir)).unwrap();
        Checkout { git, at, dir: dir.to_owned() }
    }

    /// A new repository with one commit, of `a.txt`.
    pub fn new(parent: &Path) -> Checkout {
        Checkout::at(&repo(parent, "app"), Box::new(run_git))
    }

    pub fn write(&self, name: &str, text: impl AsRef<[u8]>) {
        let file = self.dir.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join(name)).unwrap_or_else(|e| format!("{name}: {e}"))
    }

    pub fn has(&self, name: &str) -> bool {
        fs::symlink_metadata(self.dir.join(name)).is_ok()
    }

    /// Commits everything as it is, with plain git.
    pub fn commit(&self, message: &str) -> String {
        plain(&self.dir, &["add", "-A"]);
        plain(&self.dir, &["commit", "-qm", message]);
        plain(&self.dir, &["rev-parse", "HEAD"])
    }

    pub fn changes(&self) -> Changes {
        self.git.changes(&self.at, &Watch::default()).unwrap()
    }

    /// The rows of these paths as they are now, in this order.
    pub fn rows(&self, paths: &[&str]) -> Vec<Entry> {
        let changes = self.changes();
        let row = |path: &&str| changes.entries.iter().find(|e| e.path == *path).cloned();
        paths.iter().map(|p| row(p).unwrap_or_else(|| panic!("{p}: {changes:?}"))).collect()
    }

    /// Each row as `XY path`.
    pub fn states(&self) -> Vec<String> {
        let entries = self.changes().entries;
        entries.iter().map(|e| format!("{}{} {}", e.index, e.tree, e.path)).collect()
    }
}

/// A new repository whose git goes through `around`, which is told the command (`checkout-index`)
/// and the checkout's folder, and runs the real one by calling what it is handed.
pub fn around(
    parent: &Path,
    around: impl Fn(&str, &Path, &dyn Fn() -> Result<Output, Failed>) -> Result<Output, Failed>
    + Send
    + Sync
    + 'static,
) -> Checkout {
    let run = move |call: &Call| {
        let own = ["-c", "core.fsmonitor=", "--literal-pathspecs", "--no-optional-locks"];
        let verb = call.args.iter().find(|arg| !own.contains(arg)).copied().unwrap_or_default();
        around(verb, Path::new(call.cwd), &|| run_git(call))
    };
    Checkout::at(&repo(parent, "app"), Box::new(run))
}

pub fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// The clean filter "evil", which leaves `marker` when git runs it.
pub fn filter(marker: &Path) -> String {
    format!("touch '{}'; cat", spelled(marker))
}

/// Puts the filter "evil" on every file of the checkout at `dir`, proves with plain git that a
/// status there runs it, and leaves it set for the next one: a stale stat is all it takes, git
/// hashes the file again, through the filter.
pub fn trap(dir: &Path, marker: &Path) {
    fs::write(dir.join(".gitattributes"), "* filter=evil\n").unwrap();
    // The same bytes (a checkout may have ended the line with CRLF): git looks no further at a
    // file of another size.
    let same = fs::read(dir.join("a.txt")).unwrap();
    let touch = || fs::write(dir.join("a.txt"), &same).unwrap();
    touch();
    plain(dir, &["status"]);
    assert!(marker.exists(), "plain git ran no clean filter: this test checks nothing");
    fs::remove_file(marker).unwrap();
    touch();
}
