//! What a new worktree gets of the files git ignores, against a real git.

mod common;

use std::fs;
use std::path::Path;

use common::{Checkout, new_worktree, path, plain};
use trunkr_git::run::{Watch, run_git};
use trunkr_git::setup::Why;

/// A project whose git ignores its keys and what it is built into, with some of both.
fn project(at: &Path) -> Checkout {
    let main = Checkout::new(at);
    main.write(".gitignore", ".env*\ncerts/\nnode_modules/\n*.log\nlocal.txt\n");
    main.write("package-lock.json", "{}\n");
    main.commit("ignore");
    main.write(".env", "KEY=1\n");
    main.write("local.txt", "mine\n");
    main.write("server.log", "started\n");
    for (folder, file) in [("certs", "dev.pem"), ("certs/old", "old.pem"), ("node_modules", "x.js")]
    {
        fs::create_dir_all(main.dir.join(folder)).unwrap();
        main.write(&format!("{folder}/{file}"), "x\n");
    }
    main
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// Found by itself: what holds settings and keys first, the rest after it, and never what is made
/// again or a log. A lock file says what installs it.
#[test]
fn it_finds_what_a_worktree_lacks() {
    let tmp = tempfile::tempdir().unwrap();
    let main = project(tmp.path());
    let offers = main.git.setup_offers(&main.at.root, &Watch::default()).unwrap();
    let found: Vec<(&str, bool)> =
        offers.files.iter().map(|file| (file.path.as_str(), file.likely)).collect();
    assert_eq!(found, [(".env", true), ("certs/", true), ("local.txt", false)]);
    assert_eq!(offers.run, Some("npm ci"));
    // Asked in a worktree it is the project's own folder that counts.
    let new = new_worktree(&main.git, &main.at.root, "fix");
    let there = main.git.setup_offers(&new.path, &Watch::default()).unwrap();
    assert_eq!(there, offers);
}

/// The files and whole folders are there, and git sees nothing new in the worktree.
#[test]
fn a_new_worktree_gets_them() {
    let tmp = tempfile::tempdir().unwrap();
    let main = project(tmp.path());
    let new = new_worktree(&main.git, &main.at.root, "fix");
    let picked = names(&[".env", "certs/", ".env.gone"]);
    let copied =
        main.git.copy_ignored(&main.at.root, &new.path, &picked, &Watch::default()).unwrap();
    assert_eq!((copied.files, &copied.left), (3, &vec![(".env.gone".to_owned(), Why::Gone)]));
    assert_eq!(copied.problem().as_deref(), Some("Not copied: .env.gone (not there)"));
    let there = Path::new(&new.path);
    let read = |name: &str| fs::read_to_string(there.join(name)).unwrap();
    assert_eq!((read(".env"), read("certs/old/old.pem")), ("KEY=1\n".into(), "x\n".into()));
    assert_eq!(plain(there, &["status", "--porcelain"]), "");
    // Once more: what is there already is the user's, whatever it says by now.
    fs::write(there.join(".env"), "KEY=2\n").unwrap();
    let again =
        main.git.copy_ignored(&main.at.root, &new.path, &picked, &Watch::default()).unwrap();
    assert_eq!((again.files, read(".env")), (0, "KEY=2\n".into()));
}

/// A key never becomes a file git would commit, and a branch that has the file keeps its own.
#[test]
fn only_what_the_new_branch_ignores_is_copied() {
    let tmp = tempfile::tempdir().unwrap();
    let main = project(tmp.path());
    let new = new_worktree(&main.git, &main.at.root, "old");
    let there = Checkout::at(Path::new(&new.path), Box::new(run_git));
    there.write(".gitignore", "certs/\n");
    there.write("local.txt", "of the branch\n");
    there.commit("ignores less");
    let picked = names(&[".env", "certs/", "local.txt"]);
    let copied =
        main.git.copy_ignored(&main.at.root, &new.path, &picked, &Watch::default()).unwrap();
    assert_eq!(copied.left, [(".env".to_owned(), Why::NotIgnored)]);
    assert!(!there.dir.join(".env").exists() && there.dir.join("certs/dev.pem").exists());
    assert_eq!(fs::read_to_string(there.dir.join("local.txt")).unwrap(), "of the branch\n");
}

/// What a link leads to is not the project's: neither the file nor a folder on the way is followed.
#[cfg(unix)]
#[test]
fn no_link_is_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let main = project(tmp.path());
    let secret = tmp.path().join("secret");
    fs::create_dir(&secret).unwrap();
    fs::write(secret.join("key.pem"), "secret\n").unwrap();
    std::os::unix::fs::symlink(secret.join("key.pem"), main.dir.join(".env.local")).unwrap();
    std::os::unix::fs::symlink(&secret, main.dir.join("certs/linked")).unwrap();
    let new = new_worktree(&main.git, &main.at.root, "fix");
    let picked = names(&[".env.local", "certs/"]);
    let copied =
        main.git.copy_ignored(&main.at.root, &new.path, &picked, &Watch::default()).unwrap();
    assert_eq!(copied.left, [(".env.local".to_owned(), Why::Link)]);
    assert!(!Path::new(&new.path).join("certs/linked").exists());
}

/// Nothing leaves a repository the user did not vouch for, nor goes to a folder that is not its own.
#[test]
fn only_between_the_checkouts_of_one_trusted_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let main = project(tmp.path());
    let other = tmp.path().join("other");
    fs::create_dir(&other).unwrap();
    let copy = |to: &Path| {
        main.git.copy_ignored(&main.at.root, path(to), &names(&[".env"]), &Watch::default())
    };
    assert!(copy(&other).is_err() && !other.join(".env").exists());
    let stranger = common::repo(tmp.path(), "stranger");
    assert!(copy(&stranger).is_err() && !stranger.join(".env").exists());
    assert!(common::service(&[]).setup_offers(&main.at.root, &Watch::default()).is_err());
}
