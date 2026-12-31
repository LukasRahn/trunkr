//! Where the work in a worktree stands, and whether it is all taken in, against a real git.

mod common;

use std::path::Path;

use common::{Checkout, new_worktree, path, plain, repo};
use trunkr_git::remote::Apart;
use trunkr_git::run::{Watch, run_git};
use trunkr_git::work::Uncommitted;

/// A worktree on a new branch, with a file of its own committed in two steps.
fn with_work(main: &Checkout, name: &str) -> Checkout {
    let new = new_worktree(&main.git, &main.at.root, name);
    let there = Checkout::at(Path::new(&new.path), Box::new(run_git));
    there.write("work.txt", "one\n");
    there.commit("one");
    there.write("work.txt", "one\ntwo\n");
    there.commit("two");
    there
}

fn is_merged(main: &Checkout, there: &Checkout) -> bool {
    let check = main.git.removal_check(&main.at.root, path(&there.dir)).unwrap();
    check.branch.unwrap().1
}

fn branches(main: &Checkout) -> String {
    plain(&main.dir, &["for-each-ref", "--format=%(refname:short)", "refs/heads"])
}

/// A squashed branch has none of its commits in the base. Its changes are, also once the base went on.
#[test]
fn a_squashed_branch_is_merged_and_goes_with_its_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    let there = with_work(&main, "fix");
    assert!(!is_merged(&main, &there));
    plain(&main.dir, &["merge", "-q", "--squash", "fix"]);
    main.commit("fix, squashed");
    main.write("later.txt", "later\n");
    main.commit("later");
    assert!(is_merged(&main, &there));
    let removed = main.git.remove_worktree(&main.at.root, &[], path(&there.dir), false).unwrap();
    assert_eq!((removed.branch.as_deref(), removed.branch_error), (Some("fix"), None));
    assert_eq!(branches(&main), "main");
}

/// Where the base changed the same lines since, only GitHub can say it, and only of the commit it
/// merged.
#[test]
fn what_github_merged_is_merged_at_that_commit_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    let there = with_work(&main, "fix");
    plain(&main.dir, &["merge", "-q", "--squash", "fix"]);
    main.commit("fix, squashed");
    main.write("work.txt", "something else\n");
    main.commit("over it");
    assert!(!is_merged(&main, &there));
    main.git.merged_at_github(&plain(&there.dir, &["rev-parse", "HEAD"]));
    assert!(is_merged(&main, &there));
    there.write("more.txt", "more\n");
    there.commit("more");
    assert!(!is_merged(&main, &there), "with a commit more it is not");
    main.git.remove_worktree(&main.at.root, &[], path(&there.dir), false).unwrap();
    assert_eq!(branches(&main), "fix\nmain");
}

#[test]
fn commits_that_undo_each_other_are_not_taken_in() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    let there = with_work(&main, "fix");
    std::fs::remove_file(there.dir.join("work.txt")).unwrap();
    there.commit("not after all");
    assert!(!is_merged(&main, &there));
}

/// The rows' look: what is not committed, how far each branch is from the one it follows, and which
/// of them could have a pull request.
#[test]
fn the_work_of_every_worktree_is_told() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    let far = tmp.path().join("far.git");
    plain(tmp.path(), &["init", "-q", "--bare", "-b", "main", path(&far)]);
    plain(&main.dir, &["remote", "add", "origin", path(&far)]);
    plain(&main.dir, &["push", "-q", "-u", "origin", "main"]);
    let there = with_work(&main, "feat/x");
    plain(&there.dir, &["push", "-q", "-u", "origin", "feat/x"]);
    there.write("work.txt", "one\n2\nthree\n");
    there.commit("three");
    let of =
        |checkout: &Checkout| checkout.git.uncommitted(&checkout.at, &Watch::default()).unwrap();
    assert_eq!(of(&there), Uncommitted::default());
    there.write("work.txt", "one\n");
    there.write("new.txt", "1\n2\n3\n");
    assert_eq!(of(&there), Uncommitted { files: 2, conflicts: 0, added: 3, deleted: 2 });

    let new = new_worktree(&main.git, &main.at.root, "new");
    let tip = |dir: &Path| plain(dir, &["rev-parse", "HEAD"]);
    let asked = [("main", &*main.dir), ("feat/x", &there.dir), ("new", Path::new(&new.path))];
    let asked: Vec<_> = asked.iter().map(|(name, dir)| (name.to_string(), tip(dir))).collect();
    let stands = || main.git.branches_stand(&main.at.root, &asked).unwrap();
    let says = |n: usize| (stands()[n].apart, stands()[n].spot.is_some());
    assert_eq!(says(1), (Apart { ahead: 1, behind: 0 }, false), "no repository at GitHub");
    let github = "https://github.com/acme/shop.git";
    plain(&main.dir, &["remote", "set-url", "origin", github]);
    assert_eq!(says(0), (Apart::default(), false), "everybody's branch");
    assert_eq!(says(1), (Apart { ahead: 1, behind: 0 }, true));
    assert_eq!(says(2), (Apart::default(), false), "never published");
    // It was taken in and deleted there: that is when its pull request says so.
    plain(&main.dir, &["update-ref", "-d", "refs/remotes/origin/feat/x"]);
    assert_eq!(says(1), (Apart::default(), true));
}

#[test]
fn what_is_only_in_the_remote_s_own_branch_is_taken_in_too() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    let there = with_work(&main, "fix");
    let far = Checkout::at(&repo(tmp.path(), "far"), Box::new(run_git));
    plain(&far.dir, &["pull", "-q", "--rebase", path(&main.dir), "fix"]);
    plain(&far.dir, &["reset", "-q", "--soft", "HEAD~2"]);
    far.commit("squashed there");
    plain(&main.dir, &["fetch", "-q", path(&far.dir), "HEAD:refs/remotes/origin/main"]);
    assert!(is_merged(&main, &there), "the main checkout has not pulled it yet");
}
