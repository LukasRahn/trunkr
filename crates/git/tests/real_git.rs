//! The guard and the gate against a real git: a hostile `.git/config` in a folder the user only
//! opened gets no command run. Each trap is first sprung with plain git, as a user's shell runs
//! it, so a test cannot pass because git never took the bait. The traps are shell commands; on
//! Windows Git for Windows runs them through its own `sh`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use trunkr_config::repair::Platform;
use trunkr_git::run::{Call, Failed, LOCAL, Opts, Output, WRITE, Watch, run_git};
use trunkr_git::service::{Disk, Git, NewBranch, NoRepo, NoRoot, RepoAt};
use trunkr_git::status::GitStatus;
use trunkr_git::trust::TrustStore;

mod common;
use common::{filter, new_worktree, path, plain, real, repo, service, spelled, trap};

/// One guarded call past the service.
fn run(args: &[&str], dir: &Path, opts: &Opts) -> Result<Output, Failed> {
    run_git(&Call::new(args, path(dir), opts))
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
    let out = run(&["status", "--porcelain=v2"], &dir, &LOCAL).unwrap();
    assert_eq!(out.code, 0);
    assert!(!marker.exists(), "the fsmonitor hook ran through the guard");
}

#[test]
fn an_untrusted_repository_runs_no_clean_filter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "download");
    let marker = tmp.path().join("filter-ran");
    plain(&dir, &["config", "filter.evil.clean", &filter(&marker)]);
    trap(&dir, &marker);
    let git = service(&[]);
    let root = git.resolve_root(path(&dir)).unwrap();
    assert_eq!(root, spelled(&dir));
    assert_eq!(git.status(&root, None), GitStatus::Untrusted { root: root.clone() });
    let main = NewBranch::Local { name: "main" };
    assert!(git.branches(&root).is_err());
    assert!(git.add_worktree(&root, &main, &Watch::default()).is_err());
    assert!(git.removal_check(&root, &root).is_err());
    assert!(!marker.exists(), "an untrusted repository ran its clean filter");
}

#[test]
fn a_repository_is_made_in_a_plain_folder_and_only_there() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("shop");
    fs::create_dir(&folder).unwrap();
    // On a Mac the temporary folder is behind a link.
    let folder = real(&folder);
    let git = service(&[]);
    assert_eq!(git.init(path(&folder)), Ok(()));
    let root = git.resolve_root(path(&folder)).unwrap();
    assert_eq!((root.as_str(), git.is_trusted(&root)), (spelled(&folder).as_str(), false));
    let again = git.init(path(&folder));
    assert_eq!(again, Err("The folder changed. Try again".into()));
    // A folder of that repository gets none of its own.
    let part = folder.join("part");
    fs::create_dir(&part).unwrap();
    assert!(git.init(path(&part)).is_err() && !part.join(".git").exists());
}

/// Git files without a HEAD are no repository to git, but git init would keep their config and hooks.
#[test]
fn a_repository_takes_up_no_git_files_somebody_left() {
    let tmp = tempfile::tempdir().unwrap();
    let left = tmp.path().join(".git");
    fs::create_dir(&left).unwrap();
    fs::write(left.join("config"), "[filter \"x\"]\n\tclean = cat\n").unwrap();
    let git = service(&[]);
    assert_eq!(git.resolve_root(path(tmp.path())), Err(NoRoot::NotRepo));
    assert_eq!(git.init(path(tmp.path())), Err("This folder has git files already".into()));
    assert!(!left.join("HEAD").exists());
}

/// A bare repository, and a folder that keeps its worktrees beside one: git init would turn it into
/// one with files, all of them deleted.
#[test]
fn a_bare_repository_is_not_made_anew() {
    let tmp = tempfile::tempdir().unwrap();
    let app = repo(tmp.path(), "app");
    let project = tmp.path().join("project");
    let bare = project.join(".bare");
    plain(tmp.path(), &["clone", "-q", "--bare", &spelled(&app), &spelled(&bare)]);
    fs::write(project.join(".git"), "gitdir: ./.bare\n").unwrap();
    let git = service(&[]);
    let before = fs::read_to_string(bare.join("config")).unwrap();
    assert!(before.contains("bare = true"), "{before}");
    for folder in [&project, &bare] {
        assert_eq!(git.resolve_root(path(folder)), Err(NoRoot::NotRepo));
        let refused = Err("This folder is in a repository already".into());
        assert_eq!(git.init(path(folder)), refused);
    }
    assert_eq!(fs::read_to_string(bare.join("config")).unwrap(), before);
    assert!(!bare.join(".git").exists());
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
    let new = new_worktree(&git, root, "feat/x");
    let unsaved = Path::new(&new.path).join("unsaved.txt");
    fs::write(&unsaved, "n\n").unwrap();
    let refused = git.remove_worktree(root, &[], &new.path, false).unwrap_err();
    assert!(refused.needs_force, "{refused:?}");
    assert!(unsaved.exists());
    git.remove_worktree(root, &[], &new.path, true).unwrap();
    assert!(!unsaved.exists());
}

/// The app asks every few seconds: git runs for that only once something was written that changes
/// the answer, wherever it was done.
#[test]
fn a_status_runs_git_only_after_a_change() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let far = tmp.path().join("far.git");
    plain(tmp.path(), &["init", "-q", "--bare", path(&far)]);
    plain(&dir, &["remote", "add", "origin", path(&far)]);
    plain(&dir, &["push", "-q", "-u", "origin", "main"]);
    plain(&dir, &["worktree", "add", "-q", "-b", "side", "../side"]);
    let ran = Arc::new(AtomicUsize::new(0));
    let counter = ran.clone();
    let run = Box::new(move |call: &Call| {
        counter.fetch_add(usize::from(call.args.contains(&"status")), Ordering::SeqCst);
        run_git(call)
    });
    let side = real(&tmp.path().join("side"));
    let mut store = TrustStore::open(None, Platform::current());
    for root in [&dir, &side] {
        store.trust(path(root));
    }
    let git = Git::new(run, store);
    // What it says, and how often git ran for it since the last time asked here.
    let says = |root: &Path| {
        let GitStatus::Repo(s) = git.status(path(root), None) else { panic!("no status") };
        let on = s.branch.unwrap_or_default();
        ((on, s.ahead, s.behind), ran.swap(0, Ordering::SeqCst))
    };
    let on = |branch: &str, ahead: Option<i64>| (branch.to_owned(), ahead, ahead.map(|_| 0));
    for root in [&dir, &side] {
        says(root);
        says(root);
    }
    assert_eq!(says(&dir), (on("main", Some(0)), 0), "nothing changed");
    assert_eq!(says(&side), (on("side", None), 0), "nothing changed in the worktree");
    let settled = |root: &Path, want: (String, Option<i64>, Option<i64>), what: &str| {
        assert_eq!(says(root), (want.clone(), 1), "{what}");
        says(root);
        assert_eq!(says(root), (want, 0), "after {what}");
    };
    fs::write(dir.join("new.txt"), "n\n").unwrap();
    assert_eq!(says(&dir).1, 0, "a new file");
    plain(&dir, &["add", "new.txt"]);
    plain(&dir, &["commit", "-qm", "two"]);
    settled(&dir, on("main", Some(1)), "a commit");
    plain(&dir, &["push", "-q"]);
    settled(&dir, on("main", Some(0)), "a push");
    plain(&dir, &["pack-refs", "--all"]);
    settled(&dir, on("main", Some(0)), "packed refs");
    plain(&side, &["checkout", "-qb", "other"]);
    settled(&side, on("other", None), "a switch in the worktree");
    plain(&side, &["branch", "-qu", "main"]);
    settled(&side, ("other".into(), Some(0), Some(1)), "an upstream");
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
    assert_eq!(git.status(root, None), GitStatus::Repo(clean), "it counts files");

    let new = new_worktree(&git, root, "feat/x");
    let beside = real(tmp.path()).join("app.worktrees").join("feat-x");
    assert_eq!(new.path, path(&beside));
    assert!(beside.is_dir() && git.is_trusted(&new.path));
    let branches = || {
        let all = git.branches(root).unwrap().all;
        all.into_iter().map(|branch| branch.name).collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(branches(), ["feat/x", "main"].map(String::from).into());
    let rows = git.list_worktrees(root, &[]).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].main && !rows[1].main && rows[1].merged);

    let removed = git.remove_worktree(root, &[], &new.path, false).unwrap();
    assert_eq!((removed.branch.as_deref(), removed.branch_error), (Some("feat/x"), None));
    assert!(!beside.parent().unwrap().exists(), "nor an empty folder beside the repository");
    assert_eq!(branches(), ["main"].map(String::from).into());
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
    assert_eq!(run(&["-c", &nap, "nap"], tmp.path(), &short), Err(Failed::TimedOut));
    // git is done, but something it started is still holding its output.
    let bg = format!("alias.bg=!({}) &", late("bg"));
    assert_eq!(run(&["-c", &bg, "bg"], tmp.path(), &short), Err(Failed::TimedOut));
    assert!(started.elapsed() < Duration::from_secs(2));
    std::thread::sleep(Duration::from_secs(3));
    assert!(!survived("nap").exists(), "what a killed git started lived on");
    assert!(!survived("bg").exists(), "what git left holding its output lived on");
    // A git that ran and failed is an exit code, not a failure to run.
    let unknown = run(&["no-such-command"], tmp.path(), &LOCAL).unwrap();
    assert_ne!(unknown.code, 0);
    assert!(unknown.stderr.contains("no-such-command"));
}

#[test]
fn a_watched_call_says_what_git_said_last_and_ends_when_it_is_cancelled() {
    let tmp = tempfile::tempdir().unwrap();
    let survived = tmp.path().join("survived");
    // The program says two things on stderr, then works on: it would touch the file after 3 s.
    let long = format!(
        "alias.long=!printf 'one\\ntwo 43%% (3/7)\\r' >&2; sleep 3; touch '{}'",
        spelled(&survived)
    );
    let watch = Watch::default();
    let started = Instant::now();
    let args = ["-c", &long, "long"];
    let call = Call { watch: Some(&watch), ..Call::new(&args, path(tmp.path()), &WRITE) };
    let ended = std::thread::scope(|s| {
        let running = s.spawn(move || run_git(&call));
        while watch.line() != "two 43% (3/7)" {
            assert!(started.elapsed() < Duration::from_secs(10), "it said: {}", watch.line());
            std::thread::sleep(Duration::from_millis(5));
        }
        watch.cancel();
        running.join().unwrap()
    });
    assert_eq!(ended, Err(Failed::Cancelled));
    std::thread::sleep(Duration::from_secs(4));
    assert!(!survived.exists(), "what a cancelled git started lived on");
    // The job's next call does not start.
    let call = Call { watch: Some(&watch), ..Call::new(&["version"], path(tmp.path()), &LOCAL) };
    assert_eq!(run_git(&call), Err(Failed::Cancelled));
}

#[test]
fn git_reads_what_a_call_hands_it_and_a_long_answer_is_cut() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    // More than a pipe holds, both ways: git answers while it still reads.
    let ids = format!("{}\n", plain(&dir, &["rev-parse", "HEAD"])).repeat(5000);
    let args = ["cat-file", "--batch-check"];
    let call = Call { stdin: Some(ids.as_bytes()), ..Call::new(&args, path(&dir), &LOCAL) };
    let out = run_git(&call).unwrap();
    assert_eq!((out.code, out.stdout.lines().count(), out.cut), (0, 5000, false));
    let short = Opts { max_out: 100, ..LOCAL };
    let out = run_git(&Call { opts: &short, ..call }).unwrap();
    assert_eq!((out.code, out.stdout.len(), out.cut), (0, 100, true));
    // Without anything to hand over, git finds its input at an end.
    assert_eq!(run(&args, &dir, &LOCAL).unwrap().stdout, "");
}

#[test]
fn branches_say_where_they_are_checked_out_and_where_they_go() {
    let tmp = tempfile::tempdir().unwrap();
    let origin = repo(tmp.path(), "origin");
    plain(&origin, &["branch", "feat/far"]);
    plain(tmp.path(), &["clone", "-q", path(&origin), "app"]);
    let dir = real(&tmp.path().join("app"));
    plain(&dir, &["worktree", "add", "-q", "--no-track", "-b", "feat/x", "../wt"]);
    // A tag of a branch's name must not blur which is which.
    plain(&dir, &["tag", "feat/x"]);
    let git = service(&[&dir]);
    let found = git.branches(&spelled(&dir)).unwrap();
    let mut names: Vec<&str> = found.all.iter().map(|b| b.full.as_str()).collect();
    names.sort();
    let far = "refs/remotes/origin/feat/far";
    let origin_main = "refs/remotes/origin/main";
    assert_eq!(names, ["refs/heads/feat/x", "refs/heads/main", far, origin_main]);
    assert_eq!(found.here.as_deref(), Some("refs/heads/main"));
    assert_eq!(found.default.as_deref(), Some(origin_main));
    let get = |full: &str| found.all.iter().find(|b| b.full == full).unwrap();
    let main = get("refs/heads/main");
    assert_eq!(main.upstream.as_deref(), Some(origin_main));
    assert_eq!(main.upstream_remote.as_deref(), Some("origin"));
    assert_eq!(main.worktree.as_deref(), Some(&*spelled(&dir)));
    assert_eq!(main.id, plain(&dir, &["rev-parse", "HEAD"]));
    assert!(main.when > 1_600_000_000, "{}", main.when);
    let x = get("refs/heads/feat/x");
    let wt = spelled(&real(&tmp.path().join("wt")));
    assert_eq!((x.worktree.as_deref(), &x.upstream), (Some(&*wt), &None));
    assert_eq!((get(far).remote.as_deref(), &*get(far).name), (Some("origin"), "feat/far"));
    // Asked in the worktree, its own branch is the one here.
    plain(&dir, &["remote", "remove", "origin"]);
    let there = service(&[&real(&tmp.path().join("wt"))]).branches(&wt).unwrap();
    assert_eq!(there.here.as_deref(), Some("refs/heads/feat/x"));
    assert_eq!(there.default, there.here, "no remote: from the branch here");
}

#[test]
fn a_worktree_made_by_hand_takes_its_repository_s_trust_for_this_run() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    plain(&dir, &["worktree", "add", "-q", "-b", "by-hand", "../by-hand"]);
    let wt = spelled(&real(&tmp.path().join("by-hand")));
    let file = tmp.path().join("trust.json");
    let mut store = TrustStore::open(Some(file.clone()), Platform::current());
    store.trust(path(&dir));
    let git = Git::new(Box::new(run_git), store);
    let root = spelled(&dir);
    assert_eq!(git.repo_at(&wt), Err(NoRepo::Untrusted { root: wt.clone() }));
    assert!(!git.adopt_linked(&root, &wt), "nothing listed it yet");
    let rows = git.list_worktrees(&root, &[]).unwrap();
    assert_eq!(rows[1].entry.path, wt);
    assert!(git.adopt_linked(&root, &wt) && git.is_trusted(&wt));
    let common_dir = dir.join(".git");
    let git_dir = common_dir.join("worktrees").join("by-hand");
    assert_eq!(
        git.repo_at(&wt),
        Ok(RepoAt { root: wt.clone(), git_dir, common_dir, disk: Disk::Here })
    );
    let kept = TrustStore::open(Some(file.clone()), Platform::current());
    assert_eq!(kept.list().len(), 1, "a worktree's trust is never written down");

    // Its folder is gone, and with the next listing its trust: what stands there later is new.
    fs::remove_dir_all(&wt).unwrap();
    let rows = git.list_worktrees(&root, &[]).unwrap();
    assert!(rows[1].gone && !rows[0].gone);
    assert!(!git.is_trusted(&wt));
    // A locked one may be on a drive that is only not there now.
    plain(&dir, &["worktree", "lock", "--reason", "on a stick", &wt]);
    let rows = git.list_worktrees(&root, &[]).unwrap();
    assert!(!rows[1].gone);
    assert_eq!(rows[1].entry.locked.as_deref(), Some("on a stick"));

    // The project may be the linked worktree itself: its main checkout is adopted then.
    plain(&dir, &["worktree", "add", "-q", "-b", "two", "../two"]);
    let two = spelled(&real(&tmp.path().join("two")));
    let git = service(&[Path::new(&two)]);
    git.list_worktrees(&two, &[]).unwrap();
    assert!(git.adopt_linked(&two, &root) && git.is_trusted(&root));
}

#[test]
fn what_only_looks_like_a_worktree_takes_no_trust_and_runs_no_filter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let root = spelled(&dir);
    let marker = tmp.path().join("filter-ran");
    let git = service(&[&dir]);
    let add = |name: &str| {
        plain(&dir, &["worktree", "add", "-q", "-b", name, &format!("../{name}")]);
        real(&tmp.path().join(name))
    };

    // A repository of its own where the worktree was.
    let own = add("own");
    fs::remove_file(own.join(".git")).unwrap();
    plain(&own, &["-c", "init.defaultBranch=main", "init", "-q"]);
    plain(&own, &["add", "a.txt"]);
    plain(&own, &["config", "filter.evil.clean", &filter(&marker)]);
    trap(&own, &marker);
    // A git folder outside the repository, whose `commondir` names it all the same.
    let forged = add("forged");
    plain(&dir, &["config", "extensions.worktreeConfig", "true"]);
    let its = PathBuf::from(plain(&forged, &["rev-parse", "--path-format=absolute", "--git-dir"]));
    let copy = forged.join("copy");
    fs::create_dir(&copy).unwrap();
    for file in ["HEAD", "index"] {
        fs::copy(its.join(file), copy.join(file)).unwrap();
    }
    fs::write(copy.join("commondir"), spelled(&dir.join(".git"))).unwrap();
    let clean = format!("[filter \"evil\"]\n\tclean = \"{}\"\n", filter(&marker));
    fs::write(copy.join("config.worktree"), clean).unwrap();
    fs::write(forged.join(".git"), "gitdir: copy\n").unwrap();
    trap(&forged, &marker);
    // The `.git` file of another repository's worktree.
    let other = repo(tmp.path(), "other");
    plain(&other, &["worktree", "add", "-q", "-b", "theirs", "../theirs"]);
    let theirs = real(&tmp.path().join("theirs"));
    let swapped = add("swapped");
    fs::copy(theirs.join(".git"), swapped.join(".git")).unwrap();

    let rows = git.list_worktrees(&root, &[]).unwrap();
    let listed: Vec<&str> = rows.iter().map(|r| r.entry.path.as_str()).collect();
    for folder in [&own, &forged, &swapped, &theirs] {
        let folder = spelled(folder);
        assert_eq!(listed.contains(&folder.as_str()), folder != spelled(&theirs), "{folder}");
        assert!(!git.adopt_linked(&root, &folder) && !git.is_trusted(&folder), "{folder}");
        assert!(matches!(git.repo_at(&folder), Err(NoRepo::Untrusted { .. })), "{folder}");
        assert!(git.branches(&folder).is_err() && git.worktrees_stamp(&folder).is_none());
        git.status(&folder, None);
    }
    assert!(!marker.exists(), "a folder that only looks like a worktree ran its filter");
    // A real one of a repository nobody trusts.
    assert!(!git.adopt_linked(&spelled(&other), &spelled(&theirs)));
}

#[test]
fn a_repository_no_longer_trusted_takes_all_its_worktrees_along() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let other = repo(tmp.path(), "other");
    let file = tmp.path().join("trust.json");
    let mut store = TrustStore::open(Some(file.clone()), Platform::current());
    for root in [&dir, &other] {
        store.trust(path(root));
    }
    let git = Git::new(Box::new(run_git), store);
    let root = spelled(&dir);
    let made = new_worktree(&git, &root, "made").path;
    let lost = new_worktree(&git, &root, "lost").path;
    plain(&dir, &["worktree", "add", "-q", "-b", "by-hand", "../by-hand"]);
    let by_hand = spelled(&real(&tmp.path().join("by-hand")));
    git.list_worktrees(&root, &[]).unwrap();
    assert!(git.adopt_linked(&root, &by_hand));
    // One made here that git forgot since: its folder's name is still on the list.
    plain(&dir, &["worktree", "remove", &lost]);
    assert!([&root, &made, &lost, &by_hand].iter().all(|folder| git.is_trusted(folder)));

    // From a worktree of it: they all share the one `.git/config` the trust is about.
    let marker = tmp.path().join("filter-ran");
    plain(&dir, &["config", "filter.evil.clean", &filter(&marker)]);
    trap(&dir, &marker);
    git.distrust(&by_hand).unwrap();
    for folder in [&root, &made, &lost, &by_hand] {
        assert!(!git.is_trusted(folder), "{folder}");
    }
    assert_eq!(git.status(&root, None), GitStatus::Untrusted { root: root.clone() });
    assert!(git.list_worktrees(&root, &[]).is_err() && !git.adopt_linked(&root, &by_hand));
    assert!(!marker.exists(), "a repository no longer trusted ran its filter");
    assert!(git.is_trusted(path(&other)));
    let kept = TrustStore::open(Some(file), Platform::current());
    assert!(kept.is_trusted(path(&other)) && kept.list().len() == 1, "{:?}", kept.list());
}

/// Windows starts no program there, git neither: the folder says so, and not that git is missing.
#[cfg(windows)]
#[test]
fn a_folder_with_too_long_a_path_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("d".repeat(120)).join("e".repeat(120)).join("f".repeat(40));
    fs::create_dir_all(&dir).unwrap();
    let verdict = NoRoot::Failed("This folder's path is too long for git".into());
    assert_eq!(service(&[&dir]).resolve_root(path(&dir)), Err(verdict));
}

#[test]
fn the_stamp_changes_with_what_a_listing_would_show() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let root = spelled(&dir);
    let git = service(&[&dir]);
    let mut last = git.worktrees_stamp(&root);
    assert!(last.is_some());
    assert_eq!(git.worktrees_stamp(&root), last, "nothing happened");
    let mut changed = |what: &str| {
        let now = git.worktrees_stamp(&root);
        assert!(now.is_some() && now != last, "{what}");
        assert_eq!(git.worktrees_stamp(&root), now, "{what}, once");
        last = now;
    };
    plain(&dir, &["worktree", "add", "-q", "-b", "x", "../x"]);
    changed("a worktree added");
    plain(&dir, &["worktree", "lock", "../x"]);
    changed("locked");
    plain(&dir, &["worktree", "unlock", "../x"]);
    changed("unlocked");
    plain(&tmp.path().join("x"), &["switch", "-q", "-c", "y"]);
    changed("its branch switched");
    plain(&dir, &["worktree", "move", "../x", "../z"]);
    changed("moved");
    plain(&dir, &["worktree", "remove", "../z"]);
    changed("removed");
    plain(&dir, &["switch", "-q", "-c", "main-two"]);
    changed("the main checkout's branch switched");
    assert_eq!(service(&[]).worktrees_stamp(&root), None, "not trusted");
    // The repository went: git is asked again next time, not a folder that was there once.
    fs::remove_dir_all(dir.join(".git")).unwrap();
    assert_eq!(git.worktrees_stamp(&root), None);
}
