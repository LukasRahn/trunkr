//! Cloning with a real git, from throwaway repositories on this disk: nothing here goes over a
//! network.

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use trunkr_config::repair::Platform;
use trunkr_git::run::{Call, Opts, Watch, run_git};
use trunkr_git::service::Git;
use trunkr_git::trust::TrustStore;

mod common;
use common::{plain, real, repo, spelled};

/// The app clones from no path of this disk ([`trunkr_core::projects::clone_address`]) and git may
/// use no `file` protocol: these tests allow it, and take `ssh` for the program.
fn service(env: &'static [(&'static str, &'static str)]) -> Git {
    let run = move |call: &Call| run_git(&Call { opts: &Opts { env, ..*call.opts }, ..*call });
    Git::new(Box::new(run), TrustStore::open(None, Platform::current()))
}

const FILES: &[(&str, &str)] = &[("GIT_ALLOW_PROTOCOL", "file")];
/// An ssh that never answers.
const STUCK: &[(&str, &str)] = &[("GIT_ALLOW_PROTOCOL", "ssh"), ("GIT_SSH_COMMAND", "sleep 60; :")];

fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name());
    let mut names: Vec<String> = entries.map(|n| n.into_string().unwrap()).collect();
    names.sort();
    names
}

#[test]
fn a_clone_is_there_whole_and_trusted_and_a_failed_one_leaves_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let from = repo(&real(tmp.path()), "from");
    let into = real(tmp.path()).join("code");
    fs::create_dir(&into).unwrap();
    let (git, watch) = (service(FILES), Watch::default());
    let clone =
        |name: &str, address: &str| git.clone_repo(address, into.to_str().unwrap(), name, &watch);
    let folder = clone("shop", from.to_str().unwrap()).unwrap();
    assert_eq!(folder, into.join("shop").to_str().unwrap());
    assert_eq!(fs::read_to_string(into.join("shop").join("a.txt")).unwrap().trim(), "a");
    let root = git.resolve_root(&folder).unwrap();
    assert_eq!(root, spelled(&into.join("shop")));
    assert!(git.is_trusted(&root));
    assert_eq!(git.list_worktrees(&root, &[]).unwrap().len(), 1);

    // One nobody agreed to trust: whole too, and git is asked nothing in it.
    let other = git.clone_untrusted(from.to_str().unwrap(), into.to_str().unwrap(), "api", &watch);
    let other = git.resolve_root(&other.unwrap()).unwrap();
    assert!(into.join("api").join("a.txt").is_file() && !git.is_trusted(&other));
    assert!(git.list_worktrees(&other, &[]).is_err());

    // What is there already is not this call's: neither written to nor removed.
    fs::create_dir(into.join("mine")).unwrap();
    fs::write(into.join("mine").join("notes.txt"), "keep").unwrap();
    let taken = clone("mine", from.to_str().unwrap());
    assert_eq!(taken, Err("\u{201c}mine\u{201d} is there already".into()));
    assert_eq!(names(&into.join("mine")), ["notes.txt"]);

    let gone = clone("new", tmp.path().join("nothing").to_str().unwrap());
    let why = gone.unwrap_err();
    assert_eq!(why.lines().next(), Some("No repository at this address."), "{why}");
    assert_eq!(names(&into), ["api", "mine", "shop"]);
}

/// 15. Cancel ends the process and removes only the folder the call made.
#[test]
fn a_cancelled_clone_ends_at_once_and_takes_only_its_own_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let into = real(tmp.path());
    repo(&into, "beside");
    let watch = Watch::default();
    let job = {
        let (watch, into) = (watch.clone(), into.to_str().unwrap().to_owned());
        thread::spawn(move || {
            service(STUCK).clone_repo("git@example.test:acme/shop.git", &into, "shop", &watch)
        })
    };
    let until = Instant::now() + Duration::from_secs(20);
    // git has made its own folder in the new one: it runs, and waits for the ssh.
    while !into.join("shop").join(".git").exists() {
        assert!(Instant::now() < until && !job.is_finished(), "git never started");
        thread::sleep(Duration::from_millis(20));
    }
    let at = Instant::now();
    watch.cancel();
    assert_eq!(job.join().unwrap(), Err("Cancelled".into()));
    assert!(at.elapsed() < Duration::from_secs(10), "it waited for the ssh");
    assert_eq!(names(&into), ["beside"]);
    assert_eq!(plain(&into.join("beside"), &["status", "--porcelain"]), "");
}
