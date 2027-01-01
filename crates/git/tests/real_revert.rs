//! A commit taken back by another one, against a real git.

use std::fs;

use trunkr_git::changes::{BRANCH_MOVED, NO_IDENTITY};
use trunkr_git::graph::Oid;
use trunkr_git::operation::{Go, Kind};
use trunkr_git::remote::COMMIT_FIRST;
use trunkr_git::revert::{Moved, Reverted};

mod common;
use common::{Checkout, plain, with_global};

fn oid(hex: &str) -> Oid {
    Oid::parse(hex).unwrap()
}

fn log(here: &Checkout) -> String {
    plain(&here.dir, &["log", "--topo-order", "--format=%s"])
}

fn done(made: Result<Reverted, String>) -> Moved {
    match made {
        Ok(Reverted::Done(moved)) => moved,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_commit_is_taken_back_by_another_one_which_undo_takes_away() {
    let tmp = tempfile::tempdir().unwrap();
    let here = Checkout::new(tmp.path());
    here.write("b.txt", "b\n");
    let second = oid(&here.commit("second"));
    here.write("c.txt", "c\n");
    here.commit("third");
    // Work in another file is not in the way, and stays.
    here.write("c.txt", "mine\n");

    let moved = done(here.git.revert(&here.at, "main", second));
    assert_eq!(log(&here), "Revert \"second\"\nthird\nsecond\nfirst");
    assert!(!here.has("b.txt"));
    assert_eq!((here.read("c.txt").as_str(), here.states()), ("mine\n", vec![".M c.txt".into()]));
    // Once more there is nothing of it left.
    let again = here.git.revert(&here.at, "main", second);
    assert_eq!(again, Err("Nothing of it is left to revert".into()));
    assert_eq!(here.git.operation(&here.at), Ok(None));

    assert_eq!(here.git.undo_revert(&here.at, "main", moved), Ok(()));
    assert_eq!((log(&here).as_str(), here.read("b.txt")), ("third\nsecond\nfirst", "b\n".into()));
    assert_eq!(here.read("c.txt"), "mine\n");
    // Its commit is not the last one by now.
    assert_eq!(here.git.undo_revert(&here.at, "main", moved), Err(BRANCH_MOVED.into()));

    // The very first commit has none before it.
    let first = oid(&plain(&here.dir, &["rev-list", "--max-parents=0", "HEAD"]));
    done(here.git.revert(&here.at, "main", first));
    assert!(!here.has("a.txt"));
}

#[test]
fn work_in_its_files_and_another_branch_keep_a_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let here = Checkout::new(tmp.path());
    here.write("a.txt", "a\nmore\n");
    let more = oid(&here.commit("more"));
    here.write("a.txt", "a\nmore\nmine\n");
    assert_eq!(here.git.revert(&here.at, "main", more), Err(COMMIT_FIRST.into()));
    assert_eq!(here.read("a.txt"), "a\nmore\nmine\n");
    plain(&here.dir, &["restore", "a.txt"]);

    let moved = done(here.git.revert(&here.at, "main", more));
    // What was written in the file since then is not lost to Undo.
    here.write("a.txt", "a\nsince\n");
    assert_eq!(here.git.undo_revert(&here.at, "main", moved), Err(COMMIT_FIRST.into()));
    assert_eq!(here.read("a.txt"), "a\nsince\n");
    plain(&here.dir, &["restore", "a.txt"]);

    plain(&here.dir, &["switch", "-qc", "other"]);
    assert_eq!(here.git.undo_revert(&here.at, "main", moved), Err(BRANCH_MOVED.into()));
    assert_eq!(here.git.revert(&here.at, "main", more), Err(BRANCH_MOVED.into()));
    here.write("o.txt", "o\n");
    let theirs = oid(&here.commit("theirs"));
    plain(&here.dir, &["switch", "-q", "main"]);
    let why = here.git.revert(&here.at, "main", theirs);
    assert_eq!(why, Err("It is not on this branch".into()));
}

#[test]
fn a_revert_that_meets_later_work_stops_at_a_conflict() {
    let tmp = tempfile::tempdir().unwrap();
    let here = Checkout::new(tmp.path());
    here.write("a.txt", "b\n");
    let b = oid(&here.commit("b"));
    here.write("a.txt", "c\n");
    here.commit("c");
    assert_eq!(here.git.revert(&here.at, "main", b), Ok(Reverted::Stopped(None)));
    let open = here.git.operation(&here.at).unwrap().unwrap();
    assert_eq!(open.kind, Kind::Revert);
    let again = here.git.revert(&here.at, "main", b);
    assert_eq!(again, Err("Finish the revert first".into()));
    here.git.go(&here.at, &open, Go::Back).unwrap();
    assert_eq!((here.read("a.txt").as_str(), log(&here).as_str()), ("c\n", "c\nb\nfirst"));
}

#[test]
fn of_a_merge_goes_what_it_brought_in() {
    let tmp = tempfile::tempdir().unwrap();
    let here = Checkout::new(tmp.path());
    plain(&here.dir, &["switch", "-qc", "side"]);
    here.write("side.txt", "s\n");
    here.commit("side");
    plain(&here.dir, &["switch", "-q", "main"]);
    here.write("own.txt", "o\n");
    here.commit("own");
    plain(&here.dir, &["merge", "-q", "--no-edit", "side"]);
    let merge = oid(&plain(&here.dir, &["rev-parse", "HEAD"]));
    done(here.git.revert(&here.at, "main", merge));
    assert!(here.has("own.txt") && !here.has("side.txt"));
}

#[test]
fn a_pushed_revert_stays_and_nobody_commits_without_a_name() {
    let tmp = tempfile::tempdir().unwrap();
    let here = Checkout::new(tmp.path());
    here.write("b.txt", "b\n");
    let second = oid(&here.commit("second"));
    let moved = done(here.git.revert(&here.at, "main", second));
    let at = moved.after.to_string();
    plain(&here.dir, &["update-ref", "refs/remotes/origin/main", &at]);
    let why = here.git.undo_revert(&here.at, "main", moved);
    assert_eq!(why, Err("It is pushed already".into()));
    assert!(!here.has("b.txt"));

    let global = tmp.path().join("gitconfig");
    fs::write(&global, "").unwrap();
    let nobody = Checkout::at(&here.dir, with_global(&global));
    for key in ["user.name", "user.email"] {
        plain(&here.dir, &["config", "--unset-all", key]);
    }
    let why = nobody.git.revert(&nobody.at, "main", moved.after);
    assert_eq!(why, Err(NO_IDENTITY.into()));
}
