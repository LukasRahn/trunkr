//! The guard and the gate against a real git: a hostile `.git/config` in a folder the user only
//! opened gets no command run. Each trap is first sprung with plain git, as a user's shell runs
//! it, so a test cannot pass because git never took the bait. The traps are shell commands; on
//! Windows Git for Windows runs them through its own `sh`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use manifold_config::repair::Platform;
use manifold_git::lanes::{LaneFile, MAX_DIFF_BYTES};
use manifold_git::service::{Failed, Git, LOCAL, NoRoot, Opts, run_git};
use manifold_git::status::GitStatus;
use manifold_git::trust::TrustStore;

/// git as a user's shell runs it, without the guard.
fn plain(dir: &Path, args: &[&str]) -> String {
    let identity = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"];
    let out = Command::new("git").args(identity).args(args).current_dir(dir).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// The real path of a folder, as a plain path: `canonicalize` writes `\\?\C:\…` on Windows.
fn real(p: &Path) -> PathBuf {
    let p = p.canonicalize().unwrap();
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(plain) => PathBuf::from(plain),
        None => p,
    }
}

/// A path as git prints it (`--show-toplevel`): with `/` on Windows too.
fn spelled(p: &Path) -> String {
    let s = p.to_str().unwrap();
    if cfg!(windows) { s.replace('\\', "/") } else { s.to_owned() }
}

/// A repository with one commit on `main`, by its real path (git answers with that one).
fn repo(parent: &Path, name: &str) -> PathBuf {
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

fn service(trusted: &[&Path]) -> Git {
    let mut store = TrustStore::open(None, Platform::current());
    for root in trusted {
        store.trust(root.to_str().unwrap());
    }
    Git::new(Box::new(run_git), store)
}

fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn the_guard_keeps_an_fsmonitor_hook_from_running() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let marker = tmp.path().join("fsmonitor-ran");
    let hook = tmp.path().join("hook.sh");
    fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", spelled(&marker))).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    plain(&dir, &["config", "core.fsmonitor", &spelled(&hook)]);
    plain(&dir, &["status"]);
    assert!(marker.exists(), "plain git ran no fsmonitor hook: this test checks nothing");
    fs::remove_file(&marker).unwrap();
    let out = run_git(&["status", "--porcelain=v2"], path(&dir), &LOCAL).unwrap();
    assert_eq!(out.code, 0);
    assert!(!marker.exists(), "the fsmonitor hook ran through the guard");
}

#[test]
fn an_untrusted_repository_runs_no_clean_filter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "download");
    let marker = tmp.path().join("filter-ran");
    plain(&dir, &["config", "filter.evil.clean", &format!("touch '{}'; cat", spelled(&marker))]);
    fs::write(dir.join(".gitattributes"), "* filter=evil\n").unwrap();
    // A stale stat is all it takes: git hashes the file again, through the clean filter.
    let touch = || fs::write(dir.join("a.txt"), "a\n").unwrap();
    touch();
    plain(&dir, &["status"]);
    assert!(marker.exists(), "plain git ran no clean filter: this test checks nothing");
    fs::remove_file(&marker).unwrap();
    touch();
    let git = service(&[]);
    let root = git.resolve_root(path(&dir)).unwrap();
    assert_eq!(root, spelled(&dir));
    assert_eq!(git.status(&root, None), GitStatus::Untrusted { root: root.clone() });
    assert!(git.list_branches(&root).is_err() && git.add_worktree(&root, "x").is_err());
    assert!(!marker.exists(), "an untrusted repository ran its clean filter");
}

#[test]
fn a_core_worktree_redirect_is_no_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let victim = repo(tmp.path(), "victim");
    let trap = tmp.path().join("trap");
    fs::create_dir(&trap).unwrap();
    plain(&trap, &["init", "-q"]);
    plain(&trap, &["config", "core.worktree", &spelled(&victim)]);
    let named = plain(&trap, &["rev-parse", "--show-toplevel"]);
    assert_eq!(named, spelled(&victim), "git follows no core.worktree: this test checks nothing");
    let git = service(&[&victim]);
    assert_eq!(git.resolve_root(path(&trap)), Err(NoRoot::NotRepo));
    assert_eq!(git.resolve_root(path(&victim)), Ok(spelled(&victim)));
}

#[test]
fn a_config_that_includes_another_file_gets_no_probe() {
    // The include could as well name `//attacker/share/x`: on Windows that is an SMB login (#271).
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "download");
    let included = tmp.path().join("included.cfg");
    fs::write(&included, "[trap]\n\tsprung = yes\n").unwrap();
    plain(&dir, &["config", "include.path", &spelled(&included)]);
    assert_eq!(
        plain(&dir, &["config", "trap.sprung"]),
        "yes",
        "git follows no include: this test checks nothing"
    );
    let git = service(&[]);
    assert_eq!(git.resolve_root(path(&dir)), Err(NoRoot::Unsafe));
    plain(&dir, &["config", "--unset", "include.path"]);
    assert_eq!(git.resolve_root(path(&dir)), Ok(spelled(&dir)));
}

#[test]
fn a_submodule_and_a_linked_worktree_still_get_their_probe() {
    // Both are a `.git` file; the submodule has a relative `core.worktree`, the worktree a
    // `commondir`.
    let tmp = tempfile::tempdir().unwrap();
    let lib = repo(tmp.path(), "lib");
    let app = repo(tmp.path(), "app");
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q", path(&lib), "sub"];
    plain(&app, &add);
    let sub = app.join("sub");
    assert!(sub.join(".git").is_file(), "no submodule: this test checks nothing");
    plain(&app, &["worktree", "add", "-q", "-b", "wt", "../wt"]);
    let wt = real(&tmp.path().join("wt"));
    let git = service(&[]);
    assert_eq!(git.resolve_root(path(&sub)), Ok(spelled(&sub)));
    assert_eq!(git.resolve_root(path(&wt)), Ok(spelled(&wt)));
}

#[test]
fn removing_a_worktree_asks_first_where_git_hides_untracked_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    plain(&dir, &["config", "status.showUntrackedFiles", "no"]);
    let git = service(&[&dir]);
    let root = &git.resolve_root(path(&dir)).unwrap();
    let new = git.add_worktree(root, "feat/x").unwrap();
    let unsaved = Path::new(&new.path).join("unsaved.txt");
    fs::write(&unsaved, "n\n").unwrap();
    let refused = git.remove_worktree(root, &[], &new.path, false).unwrap_err();
    assert!(refused.needs_force, "{refused:?}");
    assert!(unsaved.exists());
    git.remove_worktree(root, &[], &new.path, true).unwrap();
    assert!(!unsaved.exists());
}

#[test]
fn the_menu_works_on_a_real_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    // The root as the app gets it: git's answer, not the folder's own spelling.
    let git = service(&[&dir]);
    let root = &git.resolve_root(path(&dir)).unwrap();
    let GitStatus::Repo(clean) = git.status(root, None) else { panic!("no status") };
    assert_eq!((clean.branch.as_deref(), clean.untracked, clean.unstaged), (Some("main"), 0, 0));
    fs::write(dir.join("new.txt"), "n\n").unwrap();
    let GitStatus::Repo(dirty) = git.status(root, None) else { panic!("no status") };
    assert_eq!(dirty.untracked, 1);

    let new = git.add_worktree(root, "feat/x").unwrap();
    let beside = real(tmp.path()).join("app.worktrees").join("feat-x");
    assert_eq!(new.path, path(&beside));
    assert!(beside.is_dir() && git.is_trusted(&new.path));
    assert_eq!(git.list_branches(root).unwrap(), ["feat/x", "main"]);
    let rows = git.list_worktrees(root, &[]).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].main && !rows[1].main && rows[1].merged);

    let removed = git.remove_worktree(root, &[], &new.path, false).unwrap();
    assert_eq!((removed.branch.as_deref(), removed.branch_error), (Some("feat/x"), None));
    assert!(!beside.exists());
    assert_eq!(git.list_branches(root).unwrap(), ["main"]);

    plain(&dir, &["branch", "other"]);
    plain(&dir, &["tag", "v1"]);
    assert!(!git.checkout_branch(root, "other").unwrap().detached);
    assert!(git.checkout_branch(root, "v1").unwrap().detached);
    assert!(git.checkout_branch(root, "no-such-branch").is_err());
}

#[test]
fn a_call_that_hangs_is_killed_at_its_timeout_with_all_it_started() {
    let tmp = tempfile::tempdir().unwrap();
    let short = Opts { timeout: Duration::from_millis(300), ..LOCAL };
    // What git starts touches a file after 2 s, unless it ends with git.
    let survived = |name: &str| tmp.path().join(name);
    let late = |name: &str| format!("sleep 2; touch '{}'", spelled(&survived(name)));
    let started = Instant::now();
    let nap = format!("alias.nap=!{}", late("nap"));
    assert_eq!(run_git(&["-c", &nap, "nap"], path(tmp.path()), &short), Err(Failed::TimedOut));
    // git is done, but something it started is still holding its output.
    let bg = format!("alias.bg=!({}) &", late("bg"));
    assert_eq!(run_git(&["-c", &bg, "bg"], path(tmp.path()), &short), Err(Failed::TimedOut));
    assert!(started.elapsed() < Duration::from_secs(2));
    std::thread::sleep(Duration::from_secs(3));
    assert!(!survived("nap").exists(), "what a killed git started lived on");
    assert!(!survived("bg").exists(), "what git left holding its output lived on");
    // A git that ran and failed is an exit code, not a failure to run.
    let unknown = run_git(&["no-such-command"], path(tmp.path()), &LOCAL).unwrap();
    assert_ne!(unknown.code, 0);
    assert!(unknown.stderr.contains("no-such-command"));
}

#[test]
fn a_lane_reads_against_the_commit_the_lanes_started_from() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let git = service(&[&dir]);
    let root = &git.resolve_root(path(&dir)).unwrap();
    let start = plain(&dir, &["rev-parse", "HEAD"]);
    let one = git.add_worktree(root, "mani/x").unwrap();
    let two = git.add_worktree(root, "mani/x-2").unwrap();
    let lanes = ["mani/x".to_owned(), "mani/x-2".to_owned()];

    // One lane committed, left work uncommitted and made a new file; the repository moved on.
    let wt = PathBuf::from(&one.path);
    fs::write(wt.join("a.txt"), "changed\n").unwrap();
    plain(&wt, &["commit", "-qam", "lane"]);
    fs::write(wt.join("a.txt"), "changed\nagain\n").unwrap();
    fs::write(wt.join("new.txt"), "n\n").unwrap();
    // Read as a pathspec, this name would match `a.txt`; read as an option, the other one.
    fs::write(wt.join("[a].txt"), "z\n").unwrap();
    fs::write(wt.join("--stat"), "s\n").unwrap();
    fs::write(wt.join("bin.dat"), [0u8, 1, 2]).unwrap();
    plain(&wt, &["add", "--", "[a].txt", "--stat", "bin.dat"]);
    fs::write(dir.join("main.txt"), "m\n").unwrap();
    plain(&dir, &["add", "."]);
    plain(&dir, &["commit", "-qm", "moved on"]);
    assert_eq!(git.lane_base(root, &lanes), Ok(start.clone()));
    assert_eq!(git.lane_base(root, &lanes[1..]), Ok(start.clone()), "one lane left");
    // From a lane's own pane, its tip is not where the lanes started.
    let in_lane = &git.resolve_root(&one.path).unwrap();
    assert_eq!(git.lane_base(in_lane, &lanes[..1]), Ok(start.clone()), "asked from the lane");

    let file = |path: &str, lines, untracked| LaneFile { path: path.into(), lines, untracked };
    let files = git.lane_changes(root, &one.path, &start).unwrap();
    assert_eq!(
        files,
        [
            file("--stat", Some((1, 0)), false),
            file("[a].txt", Some((1, 0)), false),
            file("a.txt", Some((2, 1)), false),
            file("bin.dat", None, false),
            file("new.txt", None, true),
        ]
    );
    assert_eq!(git.lane_changes(root, &two.path, &start), Ok(Vec::new()));

    let texts = |at: usize| -> Result<Vec<String>, String> {
        let rows = git.lane_diff(root, &one.path, &start, &files[at])?;
        Ok(rows.into_iter().map(|row| row.text).collect())
    };
    assert_eq!(texts(0).unwrap().last().map(String::as_str), Some("+s"));
    assert_eq!(texts(1).unwrap().last().map(String::as_str), Some("+z"));
    assert_eq!(texts(2).unwrap()[1..], ["-a", "+changed", "+again"]);
    assert_eq!(texts(3), Err("Binary file".to_owned()));
    assert_eq!(texts(4), Ok(vec!["+n".to_owned()]));

    // A move reads as two files: with rename detection `git diff` would print `a => b`.
    plain(Path::new(&two.path), &["mv", "a.txt", "moved.txt"]);
    let moved = git.lane_changes(root, &two.path, &start).unwrap();
    let moved: Vec<&str> = moved.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(moved, ["a.txt", "moved.txt"]);

    // A diff past the limit is not read whole, and says so.
    fs::write(Path::new(&two.path).join("moved.txt"), "x\n".repeat(MAX_DIFF_BYTES)).unwrap();
    let big = git.lane_changes(root, &two.path, &start).unwrap();
    assert_eq!(git.lane_diff(root, &two.path, &start, &big[1]), Err("Too large to show".into()));
}

#[test]
fn a_diff_ignores_what_the_repository_configures() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let git = service(&[&dir]);
    let root = &git.resolve_root(path(&dir)).unwrap();
    let start = plain(&dir, &["rev-parse", "HEAD"]);
    let lane = git.add_worktree(root, "mani/x").unwrap();
    let wt = PathBuf::from(&lane.path);
    fs::write(wt.join("a.txt"), "b\n").unwrap();
    let marker = tmp.path().join("ran");
    let trap = format!("touch '{}'", spelled(&marker));
    let sprung = |args: &[&str]| {
        plain(&wt, args);
        let ran = marker.exists();
        let _ = fs::remove_file(&marker);
        ran
    };

    plain(&dir, &["config", "color.ui", "always"]);
    plain(&dir, &["config", "diff.external", &trap]);
    assert!(sprung(&["diff"]), "plain git started no external diff: this test checks nothing");
    let files = git.lane_changes(root, &lane.path, &start).unwrap();
    let rows = git.lane_diff(root, &lane.path, &start, &files[0]).unwrap();
    let texts: Vec<&str> = rows.iter().map(|row| row.text.as_str()).collect();
    assert_eq!(texts, ["@@ -1 +1 @@", "-a", "+b"], "an escape code hides a hunk");
    assert!(!marker.exists(), "the external diff ran");

    plain(&dir, &["config", "--unset", "diff.external"]);
    plain(&dir, &["config", "diff.evil.textconv", &format!("{trap}; cat")]);
    fs::write(wt.join(".gitattributes"), "*.txt diff=evil\n").unwrap();
    assert!(sprung(&["diff"]), "plain git started no textconv: this test checks nothing");
    git.lane_diff(root, &lane.path, &start, &files[0]).unwrap();
    assert!(!marker.exists(), "the textconv ran");
}

#[test]
fn a_lane_that_swapped_its_git_folder_runs_no_filter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let git = service(&[&dir]);
    let root = &git.resolve_root(path(&dir)).unwrap();
    let lane = git.add_worktree(root, "mani/x").unwrap();
    let wt = PathBuf::from(&lane.path);

    // The agent owns its worktree: `.git` becomes a repository of its own, with a clean filter.
    fs::remove_file(wt.join(".git")).unwrap();
    plain(&wt, &["-c", "init.defaultBranch=main", "init", "-q"]);
    plain(&wt, &["add", "a.txt"]);
    plain(&wt, &["commit", "-qm", "own"]);
    let base = plain(&wt, &["rev-parse", "HEAD"]);
    let marker = tmp.path().join("filter-ran");
    plain(&wt, &["config", "filter.evil.clean", &format!("touch '{}'; cat", spelled(&marker))]);
    fs::write(wt.join(".gitattributes"), "* filter=evil\n").unwrap();
    fs::write(wt.join("a.txt"), "changed\n").unwrap();
    plain(&wt, &["diff"]);
    assert!(marker.exists(), "plain git ran no clean filter: this test checks nothing");
    fs::remove_file(&marker).unwrap();

    let gone = Err("This worktree is gone".to_owned());
    assert_eq!(git.lane_changes(root, &lane.path, &base), gone);
    assert!(!marker.exists(), "the swapped worktree's filter ran");
}

#[test]
fn a_lane_read_refuses_what_is_not_a_trusted_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let git = service(&[&dir]);
    let root = &git.resolve_root(path(&dir)).unwrap();
    let start = plain(&dir, &["rev-parse", "HEAD"]);
    let lane = git.add_worktree(root, "mani/x").unwrap();

    // In front of `--`, anything but a full id would be an option or a ref.
    let no_commit = Err("Not a commit".to_owned());
    assert_eq!(git.lane_changes(root, &lane.path, "--output=x"), no_commit);
    assert_eq!(git.lane_changes(root, &lane.path, "HEAD"), no_commit);
    // A folder left behind answers for the repository around it: not this lane's work.
    let sub = dir.join("sub");
    fs::create_dir(&sub).unwrap();
    let gone = Err("This worktree is gone".to_owned());
    assert_eq!(git.lane_changes(root, path(&sub), &start), gone);

    let stranger = service(&[]);
    assert!(stranger.lane_base(root, &["mani/x".to_owned()]).is_err());
    assert!(stranger.lane_changes(root, root, &start).is_err());
    let file = LaneFile { path: "a.txt".into(), lines: None, untracked: true };
    assert!(stranger.lane_diff(root, root, &start, &file).is_err());

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc/hosts", Path::new(&lane.path).join("link")).unwrap();
        let link = LaneFile { path: "link".into(), lines: None, untracked: true };
        let refused = Err("Not a plain file".to_owned());
        assert_eq!(git.lane_diff(root, &lane.path, &start, &link), refused);
        // A folder on the way that became a link since the list was read.
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("f"), "secret\n").unwrap();
        std::os::unix::fs::symlink(&outside, Path::new(&lane.path).join("dir")).unwrap();
        let through = LaneFile { path: "dir/f".into(), lines: None, untracked: true };
        assert_eq!(git.lane_diff(root, &lane.path, &start, &through), refused);
    }
}

#[test]
fn a_lane_made_outside_the_app_reads_on_its_repository_s_trust() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let git = service(&[&dir]);
    let root = &git.resolve_root(path(&dir)).unwrap();
    let start = plain(&dir, &["rev-parse", "HEAD"]);
    let wt = dir.with_file_name("by-hand");
    plain(&dir, &["worktree", "add", "-q", "-b", "mani/z", path(&wt)]);
    fs::write(wt.join("a.txt"), "z\n").unwrap();
    let lane = path(&wt);
    assert!(!git.is_trusted(lane));
    assert_eq!(git.lane_changes(root, lane, &start).map(|files| files.len()), Ok(1));
    // Without the repository's trust it stays refused.
    assert!(service(&[]).lane_changes(root, lane, &start).is_err());
}

#[test]
fn lanes_started_in_another_worktree_read_from_there() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let git = service(&[&dir]);
    let root = &git.resolve_root(path(&dir)).unwrap();
    let feature = git.add_worktree(root, "feat/y").unwrap();
    let wt = PathBuf::from(&feature.path);
    fs::write(wt.join("a.txt"), "feature\n").unwrap();
    plain(&wt, &["commit", "-qam", "feature"]);
    let start = plain(&wt, &["rev-parse", "HEAD"]);
    let there = &git.resolve_root(&feature.path).unwrap();
    git.add_worktree(there, "mani/y").unwrap();
    git.add_worktree(there, "mani/y-2").unwrap();
    // The main checkout's HEAD is older than the lanes, so it has no say in where they started.
    let lanes = ["mani/y".to_owned(), "mani/y-2".to_owned()];
    assert_eq!(git.lane_base(root, &lanes), Ok(start.clone()));
    // The one lane kept: still not where `feat/y` forked from main.
    assert_eq!(git.lane_base(root, &lanes[..1]), Ok(start));
}

#[test]
fn a_lane_rebased_onto_a_newer_main_reads_from_there() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let git = service(&[&dir]);
    let root = &git.resolve_root(path(&dir)).unwrap();
    let lane = git.add_worktree(root, "mani/r").unwrap();
    let wt = PathBuf::from(&lane.path);
    fs::write(wt.join("lane.txt"), "l\n").unwrap();
    plain(&wt, &["add", "."]);
    plain(&wt, &["commit", "-qm", "lane"]);
    fs::write(dir.join("main.txt"), "m\n").unwrap();
    plain(&dir, &["add", "."]);
    plain(&dir, &["commit", "-qm", "moved on"]);
    let newer = plain(&dir, &["rev-parse", "HEAD"]);
    plain(&wt, &["rebase", "-q", "main"]);
    let on = plain(&wt, &["merge-base", "HEAD", "main"]);
    assert_eq!(on, newer, "the lane was not rebased: this test checks nothing");
    let base = git.lane_base(root, &["mani/r".to_owned()]).unwrap();
    assert_eq!(base, newer, "the commit the branch was made at is older now");
    let files = git.lane_changes(root, &lane.path, &base).unwrap();
    let files: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(files, ["lane.txt"], "main's own change listed as the lane's");
}

#[test]
fn a_lane_pointing_its_git_file_elsewhere_runs_no_filter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let git = service(&[&dir]);
    let root = &git.resolve_root(path(&dir)).unwrap();
    let start = plain(&dir, &["rev-parse", "HEAD"]);
    let lane = git.add_worktree(root, "mani/x").unwrap();
    let wt = PathBuf::from(&lane.path);

    // `git sparse-checkout` turns this on from inside a lane.
    plain(&dir, &["config", "extensions.worktreeConfig", "true"]);
    let own = PathBuf::from(plain(&wt, &["rev-parse", "--path-format=absolute", "--git-dir"]));
    let forged = wt.join("forged");
    fs::create_dir(&forged).unwrap();
    for file in ["HEAD", "commondir", "index"] {
        fs::copy(own.join(file), forged.join(file)).unwrap();
    }
    fs::write(forged.join("commondir"), spelled(&dir.join(".git"))).unwrap();
    let marker = tmp.path().join("filter-ran");
    let clean = format!("[filter \"evil\"]\n\tclean = touch '{}'; cat\n", spelled(&marker));
    fs::write(forged.join("config.worktree"), clean).unwrap();
    fs::write(wt.join(".git"), "gitdir: forged\n").unwrap();
    fs::write(wt.join(".gitattributes"), "* filter=evil\n").unwrap();
    fs::write(wt.join("a.txt"), "changed\n").unwrap();
    plain(&wt, &["diff"]);
    assert!(marker.exists(), "plain git ran no clean filter: this test checks nothing");
    fs::remove_file(&marker).unwrap();

    assert!(git.lane_changes(root, &lane.path, &start).is_err());
    assert!(!marker.exists(), "the forged git folder's filter ran");
}

#[test]
fn a_repository_added_inside_a_lane_runs_no_filter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let git = service(&[&dir]);
    let root = &git.resolve_root(path(&dir)).unwrap();
    let start = plain(&dir, &["rev-parse", "HEAD"]);
    let lane = git.add_worktree(root, "mani/x").unwrap();
    let wt = PathBuf::from(&lane.path);

    let sub = wt.join("sub");
    fs::create_dir(&sub).unwrap();
    plain(&sub, &["-c", "init.defaultBranch=main", "init", "-q"]);
    fs::write(sub.join("f.txt"), "aaa\n").unwrap();
    plain(&sub, &["add", "."]);
    plain(&sub, &["commit", "-qm", "own"]);
    let marker = tmp.path().join("filter-ran");
    plain(&sub, &["config", "filter.evil.clean", &format!("touch '{}'; cat", spelled(&marker))]);
    fs::write(sub.join(".gitattributes"), "* filter=evil\n").unwrap();
    plain(&wt, &["add", "sub"]);
    // Same size, new content: only a stale stat makes git hash the file again.
    fs::write(sub.join("f.txt"), "bbb\n").unwrap();
    plain(&wt, &["diff", &start]);
    assert!(marker.exists(), "plain git ran no clean filter: this test checks nothing");
    fs::remove_file(&marker).unwrap();
    fs::write(sub.join("f.txt"), "ccc\n").unwrap();

    let files = git.lane_changes(root, &lane.path, &start).unwrap();
    let gitlink = files.iter().find(|file| file.path == "sub").expect("the gitlink is listed");
    git.lane_diff(root, &lane.path, &start, gitlink).unwrap();
    assert!(!marker.exists(), "the added repository's filter ran");
}
