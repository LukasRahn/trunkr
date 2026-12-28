//! Worktrees made and removed with a real git, and what a removal finds in one before it goes.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use trunkr_git::branches::NamedBranch;
use trunkr_git::run::Watch;
use trunkr_git::service::{Git, NewBranch};

mod common;
use common::{Checkout, new_worktree, path, plain, repo, service, spelled};

fn there(path: &str) -> &Path {
    Path::new(path)
}

/// Where a hook of the repository at `dir` goes, for git's own `sh`.
fn hook(dir: &Path, name: &str, script: &str) {
    let file = dir.join(".git/hooks").join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn names(git: &Git, root: &str) -> Vec<String> {
    let mut names: Vec<String> =
        git.branches(root).unwrap().all.into_iter().map(|b| b.full).collect();
    names.sort();
    names
}

#[test]
fn a_new_branch_starts_from_what_the_remote_has_by_now() {
    let tmp = tempfile::tempdir().unwrap();
    let origin = repo(tmp.path(), "origin");
    plain(&origin, &["branch", "theirs"]);
    plain(tmp.path(), &["clone", "-q", "origin", "app"]);
    let dir = common::real(&tmp.path().join("app"));
    fs::write(origin.join("b.txt"), "b\n").unwrap();
    plain(&origin, &["add", "."]);
    plain(&origin, &["commit", "-qm", "second"]);
    let newest = plain(&origin, &["rev-parse", "HEAD"]);

    let git = service(&[&dir]);
    let root = &spelled(&dir);
    let watch = Watch::default();
    let branches = git.branches(root).unwrap();
    let base = branches.all.iter().find(|b| branches.default.as_ref() == Some(&b.full)).unwrap();
    assert_eq!(base.full, "refs/remotes/origin/main");
    assert_ne!(base.id, newest);
    let new = git.add_worktree(root, &NewBranch::From { name: "fix", base }, &watch).unwrap();
    assert_eq!(new.note, None);
    let fix = there(&new.path);
    assert_eq!(plain(fix, &["rev-parse", "HEAD"]), newest);
    assert_eq!(plain(fix, &["config", "branch.fix.remote"]), "", "it follows nothing");
    assert!(git.is_trusted(&new.path));

    let remote = NewBranch::Remote { name: "theirs", remote: "origin" };
    let new = git.add_worktree(root, &remote, &watch).unwrap();
    let upstream = plain(there(&new.path), &["rev-parse", "--abbrev-ref", "@{u}"]);
    assert_eq!(upstream, "origin/theirs");

    // From a worktree it goes beside the main checkout, and one that is there keeps its folder.
    let from = &spelled(fix);
    git.list_worktrees(from, &[]).unwrap();
    fs::create_dir(dir.with_file_name("app.worktrees").join("old")).unwrap();
    plain(&dir, &["branch", "old"]);
    let new = git.add_worktree(from, &NewBranch::Local { name: "old" }, &watch).unwrap();
    assert_eq!(there(&new.path), dir.with_file_name("app.worktrees").join("old-2"));
    assert_eq!(plain(there(&new.path), &["rev-parse", "--abbrev-ref", "HEAD"]), "old");

    // The remote is gone: from what is known.
    fs::rename(&origin, tmp.path().join("moved")).unwrap();
    let base = &git.branches(root).unwrap().all.into_iter().find(|b| b.full == base.full).unwrap();
    let new = git.add_worktree(root, &NewBranch::From { name: "late", base }, &watch).unwrap();
    let note = "Could not fetch, started from the last known origin/main";
    assert_eq!(new.note.as_deref(), Some(note));
}

#[test]
fn a_cancelled_worktree_leaves_nothing_and_ends_its_programs() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let begun = tmp.path().join("begun");
    let ended = tmp.path().join("ended");
    let script = format!("touch '{}'; sleep 5; touch '{}'", spelled(&begun), spelled(&ended));
    hook(&dir, "post-checkout", &script);
    let git = service(&[&dir]);
    let root = &spelled(&dir);
    let beside = dir.with_file_name("app.worktrees");
    // What stands beside it is not this call's.
    fs::create_dir_all(beside.join("fix")).unwrap();
    fs::write(beside.join("fix/mine.txt"), "mine\n").unwrap();
    // Where the new branch starts is behind what is checked out, or ahead of it: it goes all the same.
    plain(&dir, &["-c", "core.hooksPath=none", "checkout", "-q", "-b", "ahead"]);
    fs::write(dir.join("b.txt"), "b\n").unwrap();
    plain(&dir, &["add", "."]);
    plain(&dir, &["commit", "-qm", "second"]);
    plain(&dir, &["-c", "core.hooksPath=none", "checkout", "-q", "main"]);
    let before = names(&git, root);
    let base = &git.branches(root).unwrap().all.into_iter().find(|b| b.name == "ahead").unwrap();

    let watch = Watch::default();
    let made = thread::scope(|scope| {
        let add =
            scope.spawn(|| git.add_worktree(root, &NewBranch::From { name: "fix", base }, &watch));
        let until = Instant::now() + Duration::from_secs(30);
        while !begun.exists() && Instant::now() < until {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(begun.exists(), "the hook never ran: this test checks nothing");
        watch.cancel();
        add.join().unwrap()
    });
    assert_eq!(made.unwrap_err(), "Cancelled");
    assert_eq!(names(&git, root), before);
    assert_eq!(git.list_worktrees(root, &[]).unwrap().len(), 1);
    let left: Vec<PathBuf> =
        fs::read_dir(&beside).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(left, [beside.join("fix")]);
    assert_eq!(fs::read_to_string(beside.join("fix/mine.txt")).unwrap(), "mine\n");
    assert!(!ended.exists(), "the hook ran on");
}

#[test]
fn a_made_branch_gets_its_name_once_and_only_while_nobody_goes_by_the_old_one() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let git = service(&[&dir]);
    let root = &spelled(&dir);
    let make = |name: &str| {
        let branches = git.branches(root).unwrap();
        let base = branches.all.iter().find(|b| b.name == "main").unwrap();
        let new = NewBranch::From { name, base };
        git.add_worktree(root, &new, &Watch::default()).unwrap().path
    };
    let on = |path: &str| plain(there(path), &["rev-parse", "--abbrev-ref", "HEAD"]);
    let done = |name: &str| NamedBranch::Done(name.into());
    let one = make("work-1");
    assert_eq!(git.name_branch(&one, "work-1", "bad name"), NamedBranch::Never);
    assert_eq!(git.name_branch(&one, "work-1", "fix-login"), done("fix-login"));
    assert_eq!(on(&one), "fix-login");
    assert!(there(&one).ends_with("work-1"), "programs run in the folder");
    assert_eq!(git.name_branch(&one, "work-1", "fix-other"), NamedBranch::Never);
    // Another one for the same thing, in the middle of a merge first.
    let two = make("work-2");
    let own = git.repo_at(&two).ok().unwrap().git_dir;
    fs::write(own.join("MERGE_HEAD"), format!("{}\n", plain(&dir, &["rev-parse", "HEAD"])))
        .unwrap();
    assert_eq!(git.name_branch(&two, "work-2", "fix-login"), NamedBranch::Later);
    fs::remove_file(own.join("MERGE_HEAD")).unwrap();
    assert_eq!(git.name_branch(&two, "work-2", "fix-login"), done("fix-login-2"));
    // One that was pushed, with and without git keeping what it follows, and one that was left.
    plain(tmp.path(), &["init", "-q", "--bare", "far"]);
    plain(&dir, &["remote", "add", "origin", &spelled(&tmp.path().join("far"))]);
    for (name, how) in [("work-3", &["-q"][..]), ("work-4", &["-q", "-u"])] {
        let path = make(name);
        plain(there(&path), &[&["push"], how, &["origin", name]].concat());
        assert_eq!(git.name_branch(&path, name, "fix-it"), NamedBranch::Never);
        assert_eq!(on(&path), name);
    }
    // The same where the repository keeps track of no other branch than main.
    plain(&dir, &["config", "remote.origin.fetch", "+refs/heads/main:refs/remotes/origin/main"]);
    let six = make("work-6");
    plain(there(&six), &["push", "-q", "-u", "origin", "work-6"]);
    let refs = plain(&dir, &["for-each-ref", "refs/remotes/origin/work-6"]);
    assert_eq!(refs, "", "git tells of the push elsewhere too");
    assert_eq!(git.name_branch(&six, "work-6", "fix-it"), NamedBranch::Never);
    assert_eq!(on(&six), "work-6");
    let five = make("work-5");
    plain(there(&five), &["checkout", "-q", "-b", "own"]);
    assert_eq!(git.name_branch(&five, "work-5", "fix-it"), NamedBranch::Never);
    assert_eq!(on(&five), "own");
}

#[test]
fn a_hook_that_fails_leaves_the_worktree_and_is_told() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    hook(&dir, "post-checkout", "echo 'no such tool' >&2; exit 2");
    let git = service(&[&dir]);
    let new = new_worktree(&git, &spelled(&dir), "fix");
    assert_eq!(new.note.as_deref(), Some("A hook of the repository failed: no such tool"));
    assert!(there(&new.path).join("a.txt").is_file() && git.is_trusted(&new.path));
}

#[test]
fn the_check_finds_what_only_the_worktree_has() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    main.write(".gitignore", ".env*\nnode_modules/\nlogs/\n");
    main.commit("ignore");
    main.write(".env", "KEY=1\n");
    main.write(".env.local", "KEY=1\n");
    let (git, root) = (&main.git, main.at.root.as_str());
    let new = new_worktree(git, root, "fix");
    let check = || git.removal_check(root, &new.path).unwrap();
    let nothing = check();
    assert_eq!((nothing.lost(), nothing.branch.clone()), (vec![], Some(("fix".into(), true))));
    assert!(!nothing.force && !nothing.gone);

    let wt = Checkout::at(there(&new.path), Box::new(trunkr_git::run::run_git));
    wt.write(".env", "KEY=1\n");
    wt.write("node_modules/x/index.js", "x\n");
    assert_eq!(check(), nothing, "the same as in the main checkout, or made again");
    wt.write(".env.local", "KEY=2\n");
    wt.write("logs/today/a.log", "x\n");
    wt.write("notes.md", "n\n");
    wt.write("a.txt", "changed\n");
    let found = check();
    assert_eq!(found.changed, ["a.txt", "notes.md"]);
    let mut ignored = found.ignored.clone();
    ignored.sort();
    assert_eq!(ignored, [".env.local", "logs/today/a.log"]);
    assert!(found.says_more_than(&nothing) && !found.unknown);

    // A change git was told not to look at.
    plain(&wt.dir, &["checkout", "-q", "--", "a.txt"]);
    fs::remove_file(wt.dir.join("notes.md")).unwrap();
    plain(&wt.dir, &["update-index", "--skip-worktree", "a.txt"]);
    assert!(check().changed.is_empty());
    wt.write("a.txt", "mine\n");
    assert_eq!(check().changed, ["a.txt"]);
    plain(&wt.dir, &["update-index", "--no-skip-worktree", "a.txt"]);

    // Commits nothing but a detached HEAD has, then those of a branch.
    plain(&wt.dir, &["checkout", "-q", "--detach"]);
    wt.commit("loose");
    wt.write("b.txt", "b\n");
    wt.commit("loose too");
    let found = check();
    assert_eq!((found.loose_commits, found.branch), (2, None));
    plain(&wt.dir, &["checkout", "-q", "-b", "kept"]);
    let found = check();
    assert_eq!((found.loose_commits, found.branch), (0, Some(("kept".into(), false))));

    assert!(git.removal_check(root, root).is_err(), "the main one");
    assert!(git.removal_check(root, path(tmp.path())).is_err(), "none of its worktrees");
}

#[test]
fn submodules_are_told_and_go_only_by_force() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = repo(tmp.path(), "lib");
    let dir = repo(tmp.path(), "app");
    let local = ["-c", "protocol.file.allow=always"];
    plain(&dir, &[&local[..], &["submodule", "add", "-q", path(&lib), "lib"]].concat());
    plain(&dir, &["commit", "-qm", "lib"]);
    let git = service(&[&dir]);
    let root = &spelled(&dir);
    let new = new_worktree(&git, root, "fix");
    // Not fetched here: nothing is lost, but git wants the force.
    let check = git.removal_check(root, &new.path).unwrap();
    assert!(check.force && check.lost().is_empty());
    let update = [&local[..], &["submodule", "update", "-q", "--init"]].concat();
    plain(there(&new.path), &update);
    let check = git.removal_check(root, &new.path).unwrap();
    assert!(check.force && check.submodules && check.lost().len() == 1);
    assert!(git.remove_worktree(root, &[], &new.path, false).is_err());
    git.remove_worktree(root, &[], &new.path, true).unwrap();
    assert!(!there(&new.path).exists());
}

#[test]
fn a_worktree_whose_folder_is_gone_is_cleaned_up_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let git = service(&[&dir]);
    let root = &spelled(&dir);
    let gone = new_worktree(&git, root, "gone");
    let other = new_worktree(&git, root, "other");
    for new in [&gone, &other] {
        fs::remove_dir_all(&new.path).unwrap();
    }
    assert!(git.removal_check(root, &gone.path).unwrap().gone);
    let removed = git.remove_worktree(root, &[], &gone.path, false).unwrap();
    assert_eq!((removed.branch.as_deref(), removed.left), (Some("gone"), false));
    let rows = git.list_worktrees(root, &[]).unwrap();
    let left: Vec<_> = rows.iter().skip(1).map(|r| r.entry.branch.as_deref()).collect();
    assert_eq!(left, [Some("other")]);
}

/// Windows deletes no folder a program works in, and git would stop half way.
#[cfg(windows)]
#[test]
fn a_worktree_a_program_uses_stays_whole() {
    use std::process::{Command, Stdio};
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(dir.join("src/b.txt"), "b\n").unwrap();
    plain(&dir, &["add", "."]);
    plain(&dir, &["commit", "-qm", "src"]);
    let git = service(&[&dir]);
    let root = &spelled(&dir);
    let new = new_worktree(&git, root, "fix");
    // It waits for a line that never comes.
    let mut program = Command::new("sort.exe")
        .current_dir(there(&new.path).join("src"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let failed = git.remove_worktree(root, &[], &new.path, false);
    let whole = there(&new.path).join("a.txt").is_file() && there(&new.path).join("src").is_dir();
    program.kill().unwrap();
    program.wait().unwrap();
    let failed = failed.unwrap_err();
    assert!(failed.in_use && failed.error == "A program still uses the folder", "{failed:?}");
    assert!(whole && git.list_worktrees(root, &[]).unwrap().len() == 2);
    git.remove_worktree(root, &[], &new.path, false).unwrap();
    assert!(!there(&new.path).exists());
}

/// Windows: git goes into a junction and deletes what it leads to. `npm link` and folders of packages
/// joined with another checkout's are such, and lie where no status shows them.
#[cfg(windows)]
#[test]
fn a_removal_leaves_what_the_links_in_a_worktree_lead_to() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    main.write(".gitignore", "node_modules/\n.venv\n");
    main.commit("ignore");
    let (git, root) = (&main.git, main.at.root.as_str());
    let other = tmp.path().join("mylib");
    fs::create_dir_all(other.join("src")).unwrap();
    fs::write(other.join("src/index.js"), "not committed\n").unwrap();
    let kept = || fs::read_to_string(other.join("src/index.js")).ok();
    let junction = |at: &Path| {
        let mut call = std::process::Command::new("cmd");
        let at = path(at).replace('/', "\\");
        let made = call.args(["/C", "mklink", "/J"]).arg(at).arg(&other).output().unwrap();
        assert!(made.status.success(), "{made:?}");
    };
    let fix = new_worktree(git, root, "fix").path;
    let fix = there(&fix);
    fs::create_dir(fix.join("node_modules")).unwrap();
    fs::write(fix.join("node_modules/own.js"), "a package\n").unwrap();
    let links = [fix.join("node_modules/mylib"), fix.join(".venv")];
    links.iter().for_each(|link| junction(link));

    // git refuses this one, and the worktree is as it was, its links too.
    fs::write(fix.join("new.txt"), "new\n").unwrap();
    let refused = git.remove_worktree(root, &[], &spelled(fix), false).unwrap_err();
    assert!(refused.needs_force, "{}", refused.error);
    for link in &links {
        assert!(fs::symlink_metadata(link).unwrap().is_symlink());
        assert!(link.join("src/index.js").is_file());
    }
    let beside = |dir: &Path| fs::read_dir(dir).unwrap().count();
    assert_eq!(beside(fix.parent().unwrap()), 1, "nothing is left beside it");

    let removed = git.remove_worktree(root, &[], &spelled(fix), true).unwrap();
    assert!(!removed.left && !fix.exists());
    assert_eq!(kept().as_deref(), Some("not committed\n"));
    assert!(!fix.parent().unwrap().exists(), "nothing is left beside it");
}

/// The same where a worktree is taken back that a hook had already joined with another folder.
#[cfg(windows)]
#[test]
fn a_worktree_taken_back_leaves_what_its_links_lead_to() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    let (git, root) = (&main.git, main.at.root.as_str());
    let other = tmp.path().join("mylib");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("index.js"), "not committed\n").unwrap();
    let watch = Watch::default();
    let joined = tmp.path().join("joined");
    let script = format!(
        "cmd //C mklink //J node_modules '{}' > /dev/null && touch '{}' && sleep 60",
        other.display(),
        path(&joined)
    );
    hook(Path::new(root), "post-checkout", &script);
    thread::scope(|s| {
        let made = s.spawn(|| {
            let base = git.branches(root).unwrap().all.remove(0);
            git.add_worktree(root, &NewBranch::From { name: "fix", base: &base }, &watch)
        });
        let until = Instant::now() + Duration::from_secs(30);
        while !joined.exists() {
            assert!(Instant::now() < until, "the hook made no link");
            thread::sleep(Duration::from_millis(50));
        }
        watch.cancel();
        assert!(made.join().unwrap().is_err());
    });
    assert_eq!(fs::read_to_string(other.join("index.js")).unwrap(), "not committed\n");
    let beside = PathBuf::from(format!("{root}.worktrees"));
    let left: Vec<_> = fs::read_dir(&beside).into_iter().flatten().flatten().collect();
    assert!(left.is_empty(), "the worktree is gone, and nothing is left beside it: {left:?}");
}
