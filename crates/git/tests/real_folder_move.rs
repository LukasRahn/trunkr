//! A repository whose folder gets another name, with a real git: its worktrees find it again, and what is
//! kept of its checkouts goes along.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use trunkr_config::folder_move::rename;
use trunkr_core::folder_move::Moves;
use trunkr_git::folder_move::{RENAMING, linked_worktrees};
use trunkr_git::run::run_git;
use trunkr_git::service::{Git, NoRepo, NoRoot};
use trunkr_git::{discard, worktrees};

mod common;
use common::{Checkout, new_worktree, path, plain, repo, service, spelled};

fn moves(dir: &Path, name: &str) -> Moves {
    Moves::rename(path(dir), name, true, cfg!(windows))
}

/// The folders `git worktree list` names that are there, and that a plain git works in each.
fn listed(git: &Git, root: &Path) -> Vec<String> {
    let rows = git.list_worktrees(&spelled(root), &[]).unwrap();
    let rows: Vec<String> =
        rows.into_iter().filter(|row| !row.gone).map(|row| row.entry.path).collect();
    for row in &rows {
        let top = plain(Path::new(row), &["rev-parse", "--show-toplevel"]);
        assert!(worktrees::same_path(&top, row), "{top} is not {row}");
        assert_eq!(plain(Path::new(row), &["status", "--porcelain"]), "", "{row}");
    }
    rows
}

#[test]
fn a_repository_gets_a_new_name_with_every_worktree_and_the_old_one_again() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "shop");
    fs::write(dir.join(".gitignore"), ".agents\n").unwrap();
    plain(&dir, &["add", "."]);
    plain(&dir, &["commit", "-qm", "ignore"]);
    let git = service(&[&dir]);
    // Beside it, inside it, far from it, and one whose folder is gone.
    new_worktree(&git, &spelled(&dir), "fix");
    let far = common::real(tmp.path()).join("far away/x");
    for (at, branch) in [(".agents/one", "one"), (path(&far), "two"), ("../gone", "three")] {
        plain(&dir, &["worktree", "add", "-q", "-b", branch, at]);
    }
    fs::remove_dir_all(tmp.path().join("gone")).unwrap();
    let before = listed(&git, &dir);
    assert_eq!(before.len(), 4);
    let at = git.repo_at(path(&dir)).unwrap();
    git.can_move(&at).unwrap();
    // The one that is gone among them.
    let linked = linked_worktrees(&dir);
    assert_eq!(linked.len(), 4);
    for it in &linked {
        assert_eq!(
            it.whole,
            before.iter().any(|at| worktrees::same_path(at, &it.folder)),
            "{it:?}"
        );
    }

    let new = dir.with_file_name("store");
    let there = moves(&dir, "store");
    for (moves, from, to) in [(there.clone(), &dir, &new), (there.back(), &new, &dir)] {
        let now = listed(&git, from);
        let held = git.hold(&moves);
        assert!(git.follow_folders(&moves));
        assert_eq!(git.list_worktrees(&spelled(from), &[]).unwrap_err(), RENAMING);
        rename(&moves, Duration::from_secs(5)).unwrap();
        let after: Vec<String> = now.iter().map(|path| moves.now(path)).collect();
        git.repair_worktrees(&spelled(to), &after).unwrap();
        git.repair_worktrees(&spelled(to), &after).expect("again: all is well");
        assert!(git.leave_folders(&moves));
        drop(held);
        assert_eq!(listed(&git, to), after);
        assert!(!git.is_trusted(path(from)), "another repository may come there");
        assert!(after.iter().all(|row| git.adopt_linked(path(to), row)));
    }
    assert_eq!(listed(&git, &dir), before);
}

/// The second folder could not follow, so the first one is back: git mends what it had mended already,
/// while everybody else is still kept out.
#[test]
fn a_rename_that_is_taken_back_leaves_the_worktrees_as_they_were() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "shop");
    let git = service(&[&dir]);
    let fix = new_worktree(&git, &spelled(&dir), "fix").path;
    let there = moves(&dir, "store");
    let _held = git.hold(&there);
    git.follow_folders(&there);
    rename(&there, Duration::ZERO).unwrap();
    git.repair_worktrees(&spelled(&dir.with_file_name("store")), &[there.now(&fix)]).unwrap();
    rename(&there.back(), Duration::ZERO).unwrap();
    git.repair_worktrees(&spelled(&dir), std::slice::from_ref(&fix)).unwrap();
    git.leave_folders(&there.back());
    let top = plain(Path::new(&fix), &["rev-parse", "--show-toplevel"]);
    assert!(worktrees::same_path(&top, &fix), "{top}");
    let refused = git.repo_at(path(&dir)).unwrap_err();
    assert_eq!(refused, NoRepo::No(NoRoot::Failed(RENAMING.into())));
}

#[test]
fn a_worktree_that_is_broken_is_named() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "shop");
    let git = service(&[&dir]);
    let fix = new_worktree(&git, &spelled(&dir), "fix").path;
    fs::remove_file(Path::new(&fix).join(".git")).unwrap();
    let fix = [fix];
    git.repair_worktrees(&spelled(&dir), &fix).expect("git knows where it was");
    assert_eq!(listed(&git, &dir).len(), 2);
    fs::remove_dir_all(dir.join(".git/worktrees/fix")).unwrap();
    let why = git.repair_worktrees(&spelled(&dir), &fix).unwrap_err();
    assert!(!why.is_empty() && !why.contains('\n'), "{why}");
    let other = repo(tmp.path(), "other");
    assert!(git.repair_worktrees(&spelled(&other), &[]).is_err(), "nobody trusts it");
    // One that never had a worktree has nothing to mend.
    service(&[&other]).repair_worktrees(&spelled(&other), &[]).unwrap();
}

#[test]
fn what_was_discarded_can_be_brought_back_under_the_new_name() {
    let tmp = tempfile::tempdir().unwrap();
    let app = Checkout::at(&repo(tmp.path(), "shop"), Box::new(run_git));
    app.write("a.txt", "mine\n");
    let discarded = app.git.discard(&app.at, &app.rows(&["a.txt"])).unwrap();
    assert!(discarded.left.is_empty());
    assert_eq!(app.read("a.txt"), "a\n");

    let there = moves(&app.dir, "store");
    let held = app.git.hold(&there);
    app.git.follow_folders(&there);
    rename(&there, Duration::ZERO).unwrap();
    let new = app.dir.with_file_name("store");
    discard::move_roots(&new.join(".git"), &there).unwrap();
    discard::move_roots(&new.join(".git"), &there).expect("again: nothing left to do");
    app.git.leave_folders(&there);
    drop(held);
    let at = app.git.repo_at(path(&new)).unwrap();
    let kept = app.git.discarded(&at);
    assert_eq!(kept.len(), 1);
    app.git.undo_discard(&at, &kept[0].id).unwrap();
    assert_eq!(fs::read_to_string(new.join("a.txt")).unwrap(), "mine\n");
}

#[test]
fn a_folder_that_something_hangs_on_keeps_its_name() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "shop");
    let git = service(&[&dir]);
    let why = |git: &Git, dir: &Path| {
        let at = git.repo_at(path(dir)).unwrap();
        git.can_move(&at).unwrap_err()
    };
    let at = git.repo_at(path(&dir)).unwrap();
    git.can_move(&at).unwrap();

    let fix = PathBuf::from(new_worktree(&git, &spelled(&dir), "fix").path);
    assert_eq!(why(&git, &fix), "It is a worktree of another folder");
    // Another git writes, in it or in a worktree.
    for lock in [".git/index.lock", ".git/worktrees/fix/index.lock"] {
        fs::write(dir.join(lock), "").unwrap();
        assert!(why(&git, &dir).starts_with("Another git"), "{lock}");
        fs::remove_file(dir.join(lock)).unwrap();
    }
    // git mends no submodule of a worktree.
    fs::create_dir(dir.join(".git/worktrees/fix/modules")).unwrap();
    assert_eq!(why(&git, &dir), "A worktree of it has submodules");
    fs::remove_dir(dir.join(".git/worktrees/fix/modules")).unwrap();
    // A merge that stopped at a conflict.
    plain(&dir, &["branch", "other"]);
    for (branch, text) in [("other", "theirs\n"), ("main", "ours\n")] {
        plain(&dir, &["checkout", "-q", branch]);
        fs::write(dir.join("a.txt"), text).unwrap();
        plain(&dir, &["commit", "-qam", branch]);
    }
    plain(&dir, &["merge", "-q", "other"]);
    assert_eq!(why(&git, &dir), "Finish the merge first");
    plain(&dir, &["merge", "--abort"]);
    git.can_move(&at).unwrap();

    // One of the repositories that this one holds.
    let part = repo(tmp.path(), "part");
    let add = ["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", path(&part), "p"];
    plain(&dir, &add);
    let git = service(&[&dir, &dir.join("p")]);
    assert_eq!(why(&git, &dir.join("p")), "Its git files are in another folder");
    let at = git.repo_at(path(&dir)).unwrap();
    git.can_move(&at).expect("its own submodules go along");
}
