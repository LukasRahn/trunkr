//! A file git does not know where a step to another commit puts one, against a real git: nothing of
//! the user's is written over, ignored or not, and the step says what is in its way.

mod common;

use std::fs;
use std::path::Path;

use common::{Checkout, new_worktree, path, plain};
use trunkr_git::changes::Changes;
use trunkr_git::follow::{Fit, Took, Trunk};
use trunkr_git::graph::Oid;
use trunkr_git::remote::{Ended, Pulled};
use trunkr_git::revert::Reverted;
use trunkr_git::run::{Watch, run_git};

const MINE: &str = "my own\n";
const ENV: &str = ".vscode/settings.json";

/// `main` ignores ".vscode/" and "*.local"; the branch "theirs" has a file there.
fn two_sides(tmp: &Path) -> Checkout {
    let here = Checkout::new(tmp);
    here.write(".gitignore", ".vscode/\n*.local\nout/\n");
    here.commit("ignore");
    plain(&here.dir, &["checkout", "-qb", "theirs"]);
    here.write(ENV, "theirs\n");
    plain(&here.dir, &["add", "-f", ENV]);
    here.commit("settings");
    plain(&here.dir, &["checkout", "-q", "main"]);
    assert!(!here.has(ENV));
    here
}

fn head(here: &Checkout) -> String {
    plain(&here.dir, &["rev-parse", "HEAD"])
}

fn refused(what: &str) -> String {
    format!("{what} is in the way")
}

fn switch(here: &Checkout, to: &str) -> Result<(), String> {
    let branches = here.git.branches(&here.at.root).unwrap();
    here.git.switch(&here.at, branches.all.iter().find(|branch| branch.name == to).unwrap())
}

#[test]
fn a_switch_and_a_pull_leave_an_ignored_file_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let here = two_sides(tmp.path());
    let before = head(&here);
    here.write(ENV, MINE);
    assert_eq!(switch(&here, "theirs"), Err(refused(ENV)));
    let pull = || here.git.pull(&here.at, "main", "refs/heads/theirs");
    assert_eq!(pull(), Err(refused(ENV)));
    assert_eq!((here.read(ENV).as_str(), head(&here)), (MINE, before));
    // Out of the way, it goes.
    fs::remove_dir_all(here.dir.join(".vscode")).unwrap();
    assert_eq!(pull(), Ok(Pulled::New(1)));
    assert_eq!(here.read(ENV), "theirs\n");
}

#[test]
fn a_merge_and_a_rebase_leave_an_ignored_file_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let here = two_sides(tmp.path());
    here.write("own.txt", "own\n");
    let before = here.commit("own");
    here.write(ENV, MINE);
    let merge = || here.git.merge(&here.at, "main", "refs/heads/theirs");
    assert_eq!(merge(), Err(refused(ENV)));
    assert_eq!(here.git.rebase(&here.at, "main", "refs/heads/theirs"), Err(refused(ENV)));
    assert_eq!((here.read(ENV).as_str(), head(&here)), (MINE, before));
    // What only this side took away does not come in.
    fs::remove_dir_all(here.dir.join(".vscode")).unwrap();
    assert_eq!(merge(), Ok(Ended::Done));
    plain(&here.dir, &["rm", "-q", "--cached", ENV]);
    here.commit("not ours");
    plain(&here.dir, &["checkout", "-q", "theirs"]);
    here.write("more.txt", "more\n");
    here.commit("more");
    plain(&here.dir, &["checkout", "-q", "main"]);
    here.write(ENV, MINE);
    assert_eq!(merge(), Ok(Ended::Done));
    assert_eq!((here.read(ENV).as_str(), here.has("more.txt")), (MINE, true));
}

/// Committed by mistake and taken out again: a rebase writes it once more on its way, and deletes it.
#[test]
fn a_rebase_leaves_what_a_commit_of_the_branch_took_out_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let here = two_sides(tmp.path());
    plain(&here.dir, &["checkout", "-qb", "fix"]);
    here.write("keys.local", "old\n");
    plain(&here.dir, &["add", "-f", "keys.local"]);
    here.commit("by mistake");
    plain(&here.dir, &["rm", "-q", "--cached", "keys.local"]);
    here.commit("out again");
    here.write("keys.local", MINE);
    let rebase = || here.git.rebase(&here.at, "fix", "refs/heads/theirs");
    assert_eq!(rebase(), Err(refused("keys.local")));
    assert_eq!(here.read("keys.local"), MINE);
    fs::remove_file(here.dir.join("keys.local")).unwrap();
    assert_eq!(rebase(), Ok(Ended::Done));
}

#[test]
fn a_revert_and_its_undo_leave_an_ignored_file_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let here = two_sides(tmp.path());
    plain(&here.dir, &["checkout", "-q", "theirs"]);
    plain(&here.dir, &["rm", "-q", ENV]);
    let gone = here.commit("no settings");
    here.write(ENV, MINE);
    let gone = Oid::parse(&gone).unwrap();
    assert_eq!(here.git.revert(&here.at, "theirs", gone), Err(refused(ENV)));
    assert_eq!(here.read(ENV), MINE);
    // The revert of the commit that brought it takes it away; what came there since is the user's.
    plain(&here.dir, &["reset", "-q", "--hard", "HEAD~1"]);
    let came = Oid::parse(&head(&here)).unwrap();
    let Ok(Reverted::Done(moved)) = here.git.revert(&here.at, "theirs", came) else {
        panic!("it was not reverted")
    };
    here.write(ENV, MINE);
    assert_eq!(here.git.undo_revert(&here.at, "theirs", moved), Err(refused(ENV)));
    assert_eq!(here.read(ENV), MINE);
}

#[test]
fn a_worktree_with_a_file_in_the_way_does_not_follow() {
    let tmp = tempfile::tempdir().unwrap();
    let main = two_sides(tmp.path());
    let [cart, own] = ["cart", "own"].map(|name| {
        let new = new_worktree(&main.git, &main.at.root, name);
        Checkout::at(Path::new(&new.path), Box::new(run_git))
    });
    own.write("own.txt", "own\n");
    own.commit("own");
    plain(&main.dir, &["merge", "-q", "theirs"]);
    let (git, root) = (&main.git, &main.at.root);
    let trunk: Trunk = git.trunk(root).unwrap().unwrap();
    let folders = [cart.at.root.clone(), own.at.root.clone()];
    let fits = || {
        let behind = git.who_is_behind(root, &trunk, &folders, &Watch::default()).unwrap();
        behind.into_iter().map(|it| it.fit).collect::<Vec<_>>()
    };
    assert_eq!(fits(), [Fit::Fits, Fit::Fits]);
    for it in [&cart, &own] {
        it.write(ENV, MINE);
    }
    let stands = Fit::InTheWay(vec![ENV.into()]);
    assert_eq!(fits(), [stands.clone(), stands]);
    for it in [&cart, &own] {
        assert_eq!(git.bring_in(root, &it.at.root, &trunk, false), Err(refused(ENV)));
        assert_eq!(it.read(ENV), MINE);
        fs::remove_dir_all(it.dir.join(".vscode")).unwrap();
    }
    // The way back brings in what was there before: not over what came there since.
    plain(&main.dir, &["rm", "-q", "a.txt"]);
    main.write(".gitignore", "a.txt\n");
    main.commit("no a");
    let trunk = git.trunk(root).unwrap().unwrap();
    let Ok(Took::Done(Some(moved))) = git.bring_in(root, &cart.at.root, &trunk, false) else {
        panic!("it did not follow")
    };
    cart.write("a.txt", MINE);
    assert_eq!(git.back(root, &cart.at.root, &moved), Err(refused("a.txt")));
    assert_eq!(cart.read("a.txt"), MINE);
    fs::remove_file(cart.dir.join("a.txt")).unwrap();
    assert_eq!(git.back(root, &cart.at.root, &moved), Ok(()));
    assert_eq!(cart.read("a.txt"), "a\n");
}

#[test]
fn a_stash_leaves_an_ignored_file_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let here = two_sides(tmp.path());
    let aside = |here: &Checkout| {
        let shown: Changes = here.changes();
        here.git.stash(&here.at, &shown).unwrap().unwrap()
    };
    // One that was staged as new, and one git knew then.
    here.write("new.txt", "aside\n");
    plain(&here.dir, &["add", "new.txt"]);
    here.write("a.txt", "aside\n");
    let stash = aside(&here);
    plain(&here.dir, &["rm", "-q", "a.txt"]);
    here.write(".gitignore", "a.txt\nnew.txt\n");
    here.commit("ignored now");
    here.write("new.txt", MINE);
    here.write("a.txt", MINE);
    let why = "a.txt and 1 more are in the way. Your changes are still put aside";
    assert_eq!(here.git.unstash(&here.at, &stash), Err(why.into()));
    assert_eq!((here.read("a.txt"), here.read("new.txt")), (MINE.into(), MINE.into()));
}

/// A folder where a file goes, and a file where a folder goes; and what is none of the user's.
#[test]
fn only_what_git_does_not_know_is_in_the_way() {
    let tmp = tempfile::tempdir().unwrap();
    let here = two_sides(tmp.path());
    plain(&here.dir, &["checkout", "-q", "theirs"]);
    plain(&here.dir, &["rm", "-q", "a.txt"]);
    here.write("a.txt/in.txt", "a folder now\n");
    here.write("lib", "a file now\n");
    here.write("x.local/in.txt", "x\n");
    plain(&here.dir, &["add", "-f", "x.local/in.txt"]);
    here.write("out", "a file\n");
    here.commit("turned around");
    plain(&here.dir, &["checkout", "-q", "main"]);
    here.write("lib/one.txt", "one\n");
    here.commit("lib");
    fs::create_dir_all(here.dir.join("empty")).unwrap();
    // What only git has there makes room.
    assert_eq!(switch(&here, "theirs"), Ok(()));
    assert_eq!(switch(&here, "main"), Ok(()));
    here.write("out/log.txt", MINE);
    assert_eq!(switch(&here, "theirs"), Err(refused("out")));
    fs::remove_dir_all(here.dir.join("out")).unwrap();
    here.write("x.local", MINE);
    assert_eq!(switch(&here, "theirs"), Err(refused("x.local")));
    fs::remove_file(here.dir.join("x.local")).unwrap();
    here.write("lib/two.local", MINE);
    assert_eq!(switch(&here, "theirs"), Err(refused("lib/two.local")));
    assert_eq!(here.read("lib/two.local"), MINE);
    // A new file that is not ignored, as git itself refuses it.
    fs::remove_file(here.dir.join("lib/two.local")).unwrap();
    here.write("out", MINE);
    assert_eq!(switch(&here, "theirs"), Err(refused("out")));
}

/// The folder of a repository within stays as it is on a switch, there and back.
#[test]
fn the_folder_of_a_repository_within_is_in_nobodys_way() {
    let tmp = tempfile::tempdir().unwrap();
    let inner = common::repo(tmp.path(), "inner");
    let here = two_sides(tmp.path());
    plain(&here.dir, &["checkout", "-q", "theirs"]);
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q", path(&inner), "dep"];
    plain(&here.dir, &add);
    here.commit("dep");
    plain(&here.dir, &["checkout", "-q", "main"]);
    assert!(here.has("dep/a.txt"), "git took the folder away: this test checks nothing");
    assert_eq!(switch(&here, "theirs"), Ok(()));
}

/// On these disks two spellings are one file.
#[test]
#[cfg(any(windows, target_os = "macos"))]
fn a_file_by_another_spelling_is_in_the_way_too() {
    let tmp = tempfile::tempdir().unwrap();
    let here = two_sides(tmp.path());
    here.write(".VSCode/Settings.json", MINE);
    assert_eq!(switch(&here, "theirs"), Err(refused(".VSCode/Settings.json")));
    assert_eq!(here.read(ENV), MINE);
}
