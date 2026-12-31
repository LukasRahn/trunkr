//! What can go of many worktrees, and the folders a build makes again, against a real git.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use common::{Checkout, new_worktree, path, plain};
use trunkr_git::run::{Watch, run_git};
use trunkr_git::tidy::measure;

/// A link to the folder `to`: a symbolic one, on Windows a junction, which needs no right.
fn link(at: &Path, to: &Path) {
    if cfg!(windows) {
        let args = ["/C", "mklink", "/J", path(at), path(to)];
        assert!(Command::new("cmd").args(args).output().unwrap().status.success());
    } else {
        assert!(Command::new("ln").args(["-s", path(to), path(at)]).status().unwrap().success());
    }
}

#[test]
fn each_worktree_says_how_it_stands() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    let root = &main.at.root;
    let fresh = new_worktree(&main.git, root, "fresh").path;
    let rests = main.git.rests(root, &fresh).unwrap();
    assert!(rests.fresh && rests.own == 0 && rests.used > 0);
    assert_eq!(rests.check.branch, Some(("fresh".into(), true)), "git calls it merged");

    let work = new_worktree(&main.git, root, "work").path;
    let there = Checkout::at(Path::new(&work), Box::new(run_git));
    there.write("one.txt", "one\n");
    there.commit("one");
    let rests = main.git.rests(root, &work).unwrap();
    assert!(!rests.fresh && rests.own == 1 && rests.check.lost().is_empty());
    plain(&main.dir, &["merge", "-q", "--no-ff", "-m", "in", "work"]);
    let rests = main.git.rests(root, &work).unwrap();
    assert!(!rests.fresh && rests.own == 0);
    assert_eq!(rests.check.branch, Some(("work".into(), true)));
}

/// git calls both gone. Only one of them surely is: the other may be back with its drive.
#[test]
fn a_worktree_on_a_drive_that_is_away_is_told_from_a_deleted_one() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    let drive = tmp.path().join("drive");
    fs::create_dir(&drive).unwrap();
    let far = drive.join("far");
    plain(&main.dir, &["worktree", "add", "-q", "-b", "far", path(&far)]);
    let stands = || {
        let rows = main.git.list_worktrees(&main.at.root, &[]).unwrap();
        let rests = main.git.rests(&main.at.root, &rows[1].entry.path).unwrap();
        (rests.check.gone, rests.away)
    };
    assert_eq!(stands(), (false, false));
    fs::rename(&drive, tmp.path().join("unplugged")).unwrap();
    assert_eq!(stands(), (true, true));
    fs::create_dir(&drive).unwrap();
    assert_eq!(stands(), (true, false));
}

/// Only a folder with such a name that git ignores as a whole, and never one behind a link, with a
/// repository of its own or with a file git tracks.
#[test]
fn only_what_a_build_makes_again_can_be_freed() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    let root = main.at.root.clone();
    main.write(".gitignore", "target/\nnode_modules/\nout/\n*.o\nsecrets/\nvenv\n");
    fs::create_dir_all(main.dir.join("out")).unwrap();
    main.write("out/kept.txt", "kept\n");
    plain(&main.dir, &["add", "-f", "out/kept.txt"]);
    main.commit("ignore");
    let away = tmp.path().join("away");
    fs::create_dir_all(&away).unwrap();
    fs::write(away.join("mine.txt"), "mine\n").unwrap();
    main.write("target/debug/app.exe", vec![0; 3000]);
    main.write("target/app.d", vec![0; 24]);
    main.write("web/node_modules/x/index.js", "x\n");
    main.write("out/made.txt", "made\n");
    main.write("dist/a.o", "o\n");
    main.write("secrets/key.txt", "key\n");
    main.write("tools/target/.git/HEAD", "ref: refs/heads/main\n");
    link(&main.dir.join("venv"), &away);
    link(&main.dir.join("target").join("away"), &away);

    let made = main.git.made_again(&root, &root).unwrap();
    let made: Vec<(&str, bool)> = made.iter().map(|it| (&*it.path, it.fetched)).collect();
    assert_eq!(made, [("target", false), ("web/node_modules", true)]);

    let target = main.dir.join("target");
    let size = |folder: &Path, without: &[&Path]| {
        let sum = AtomicU64::new(0);
        assert!(measure(folder, without, &sum, &Watch::default()));
        sum.load(Ordering::Relaxed)
    };
    assert_eq!(size(&target, &[]), 3024, "nothing behind the link counts");
    let whole = size(&main.dir, &[]);
    assert_eq!(whole - size(&main.dir, &[&target]), 3024);
    let ended = Watch::default();
    ended.cancel();
    assert!(!measure(&target, &[], &AtomicU64::new(0), &ended));

    for name in ["out", "dist", "secrets", "venv", "tools/target", "../away", "web"] {
        assert!(main.git.free(&root, &root, name).is_err(), "{name}");
    }
    assert_eq!(main.git.free(&root, &root, "target"), Ok(()));
    assert!(!main.has("target") && main.has("web/node_modules/x/index.js"));
    assert!(away.join("mine.txt").exists(), "a link goes, never what it leads to");
    assert!(main.git.free(&root, &root, "target").is_err(), "it is gone");
    assert_eq!(plain(&main.dir, &["status", "--porcelain"]), "");
}
