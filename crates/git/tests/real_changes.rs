//! The changes of a checkout against a real git: what is read, staged and committed, and one file's
//! diff.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use trunkr_core::diff_lines::DiffKind;
use trunkr_git::changes::{Changes, Entry, EntryKind, Left, Lines, NO_IDENTITY};
use trunkr_git::diff::{FileDiff, Hunks, Side};
use trunkr_git::operation::{self, Kind};
use trunkr_git::refresh::Stamp;
use trunkr_git::run::{Failed, Output, Watch, run_git};
use trunkr_git::service::{Disk, RepoAt};
use trunkr_git::ticks::{Tick, Ticked, Ticks};
use trunkr_git::tree::Mark;

mod common;
use common::{Checkout, around, filter, path, plain, repo, service, spelled, trap, with_global};

fn watch() -> Watch {
    Watch::default()
}

/// Names git reads as patterns or options unless told otherwise. Windows has no file with the
/// last ones.
fn odd_names() -> Vec<&'static str> {
    let odd = ["-x", "[a].txt", "a b.txt", "\u{fc}ml\u{e4}ut.txt"];
    let unix = ["*.txt", ":(top)x", "tab\there", "line\nbreak"];
    odd.into_iter().chain(unix.into_iter().filter(|_| cfg!(unix))).collect()
}

#[test]
fn stage_and_unstage_take_each_name_as_it_is_before_the_first_commit_too() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("new");
    fs::create_dir(&dir).unwrap();
    let dir = common::real(&dir);
    plain(&dir, &["-c", "init.defaultBranch=main", "init", "-q"]);
    let open = Checkout::at(&dir, Box::new(run_git));
    // What a pattern would match beside its own file.
    open.write("a.txt", "a\n");
    for name in odd_names() {
        open.write(name, "x\n");
    }
    for round in ["no commit yet", "a commit"] {
        for name in odd_names() {
            let staged = |found: &Changes| -> Vec<String> {
                found.entries.iter().filter(|e| e.is_staged()).map(|e| e.path.clone()).collect()
            };
            assert_eq!(
                open.git.stage(&open.at, &open.rows(&[name]), &watch()),
                Ok(vec![]),
                "{name}"
            );
            assert_eq!(staged(&open.changes()), [name], "{round}");
            assert_eq!(
                open.git.unstage(&open.at, &open.rows(&[name]), &watch()),
                Ok(vec![]),
                "{name}"
            );
            assert_eq!(staged(&open.changes()), Vec::<String>::new(), "{round}: {name}");
        }
        open.commit("all");
        for name in odd_names() {
            open.write(name, "changed\n");
        }
        open.write("a.txt", "changed\n");
    }
}

/// On a new PC git knows nobody: that is said before anything is staged for the commit, also where git
/// would make a name and an address up, and once the user has said who they are it goes through.
#[test]
fn whoever_git_does_not_know_is_asked_before_anything_is_staged() {
    let tmp = tempfile::tempdir().unwrap();
    let theirs = tmp.path().join("gitconfig");
    let open = Checkout::at(&repo(tmp.path(), "app"), with_global(&theirs));
    for key in ["user.name", "user.email"] {
        plain(&open.dir, &["config", "--unset", key]);
    }
    open.write("b.txt", "b\n");
    let shown = open.changes();
    let all = at_start(&open);
    let commit = || open.git.commit(&open.at, "Add b", &all, false, &watch());
    assert_eq!(commit(), Err(NO_IDENTITY.to_owned()));
    assert_eq!(open.changes(), shown, "a file was staged for a commit that was not made");
    assert!(open.git.set_identity(&open.at, "--unset-all", "ada@example.org").is_err());
    assert_eq!(open.git.set_identity(&open.at, " Ada L ", "ada@example.org"), Ok(()));
    assert!(commit().is_ok());
    assert_eq!(plain(&open.dir, &["log", "-1", "--format=%an <%ae>"]), "Ada L <ada@example.org>");
    assert!(fs::read_to_string(&theirs).unwrap().contains("Ada L"));
}

#[test]
fn a_moved_and_a_deleted_file_are_staged_and_taken_back_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    open.write("gone.txt", "g\n");
    open.commit("two");
    fs::remove_file(open.dir.join("gone.txt")).unwrap();
    fs::rename(open.dir.join("a.txt"), open.dir.join("b.txt")).unwrap();
    assert_eq!(open.states(), [".D a.txt", ".D gone.txt", "?? b.txt"]);
    open.git.stage(&open.at, &open.changes().entries, &watch()).unwrap();
    assert_eq!(open.states(), ["R. b.txt", "D. gone.txt"]);
    let moved = open.rows(&["b.txt"]);
    assert_eq!(moved[0].from.as_deref(), Some("a.txt"));
    // Both of its names, or `a.txt` would stay staged as deleted.
    open.git.unstage(&open.at, &moved, &watch()).unwrap();
    assert_eq!(open.states(), [".D a.txt", "D. gone.txt", "?? b.txt"]);
    // Moved by hand and made known by name: staged with both names too.
    plain(&open.dir, &["add", "-N", "b.txt"]);
    assert_eq!(open.states(), [".R b.txt", "D. gone.txt"]);
    open.git.stage(&open.at, &open.rows(&["b.txt"]), &watch()).unwrap();
    assert_eq!(open.states(), ["R. b.txt", "D. gone.txt"]);
}

#[test]
fn a_repository_inside_and_a_file_gone_meanwhile_are_left_out() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    repo(&open.dir, "nested");
    open.write("gone.txt", "g\n");
    open.write("new.txt", "n\n");
    let shown = open.changes().entries;
    assert_eq!(shown[1].kind, EntryKind::Repository);
    fs::remove_file(open.dir.join("gone.txt")).unwrap();
    let left = open.git.stage(&open.at, &shown, &watch()).unwrap();
    let left: Vec<_> = left.iter().map(|l| (l.path.as_str(), l.why.as_str())).collect();
    let expected = [("gone.txt", "gone meanwhile"), ("nested/", "a repository of its own")];
    assert_eq!(left, expected);
    assert_eq!(open.states(), ["A. new.txt", "?? nested/"]);
}

/// The rows as they are now with a tick for each, `x` whole, `-` its staged part and nothing for none.
fn ticked(open: &Checkout, marks: &[(&str, char)]) -> Ticked {
    let changes = open.changes();
    let tick = |entry: &Entry| match marks.iter().find(|(path, _)| *path == entry.path) {
        Some((_, 'x')) => Tick::On,
        Some(_) => Tick::Half,
        None => Tick::Off,
    };
    let ticks = changes.entries.iter().map(tick).collect();
    Ticked { changes, ticks }
}

/// As at the start: everything goes in, or what is staged.
fn at_start(open: &Checkout) -> Ticked {
    let merging = open.git.operation(&open.at).unwrap().is_some();
    Ticks::default().of(&open.changes(), merging)
}

/// What a commit changed, each file as `M a.txt`.
fn last_commit(open: &Checkout) -> Vec<String> {
    let args = ["show", "--format=", "--name-status", "--no-renames", "HEAD"];
    plain(&open.dir, &args).lines().map(|line| line.replace('\t', " ")).collect()
}

#[test]
fn a_commit_takes_the_ticked_files_and_nothing_else() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    let commit = |message: &str, shown: &Ticked, amend: bool| {
        open.git.commit(&open.at, message, shown, amend, &watch())
    };
    for name in ["staged.txt", "both.txt", "gone.txt"] {
        open.write(name, "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n");
    }
    open.commit("more files");
    open.write("a.txt", "mine\n");
    assert_eq!(commit("x", &ticked(&open, &[]), false), Err("Tick the files to commit".into()));
    assert_eq!(commit(" \n ", &at_start(&open), false), Err("Write a message first".into()));

    // An agent staged one, and a part of another. Both stay out of this commit.
    open.write("staged.txt", "the agent's\n");
    open.write("both.txt", "the agent's part\n");
    plain(&open.dir, &["add", "staged.txt", "both.txt"]);
    open.write("both.txt", "and what it did since\n");
    open.write("src/new.txt", "n\n");
    open.write("src/late.txt", "l\n");
    fs::remove_file(open.dir.join("gone.txt")).unwrap();
    let shown = ticked(&open, &[("a.txt", 'x'), ("gone.txt", 'x'), ("src/new.txt", 'x')]);
    let index = plain(&open.dir, &["ls-files", "-s", "staged.txt", "both.txt"]);
    let id = commit("# 1 is no comment\n\nWhy.  \n", &shown, false).unwrap().id;
    assert_eq!(id, plain(&open.dir, &["rev-parse", "HEAD"]));
    assert_eq!(last_commit(&open), ["M a.txt", "D gone.txt", "A src/new.txt"]);
    assert_eq!(open.git.last_message(&open.at).unwrap(), "# 1 is no comment\n\nWhy.");
    assert_eq!(open.states(), ["MM both.txt", "M. staged.txt", "?? src/late.txt"]);
    assert_eq!(plain(&open.dir, &["ls-files", "-s", "staged.txt", "both.txt"]), index);

    // The part of the one alone, then the rest of it with the other one.
    commit("part", &ticked(&open, &[("both.txt", '-')]), false).unwrap();
    assert_eq!(plain(&open.dir, &["show", "HEAD:both.txt"]), "the agent's part");
    assert_eq!(open.states(), [".M both.txt", "M. staged.txt", "?? src/late.txt"]);
    commit("rest", &ticked(&open, &[("both.txt", 'x'), ("staged.txt", 'x')]), false).unwrap();
    assert_eq!(plain(&open.dir, &["show", "HEAD:both.txt"]), "and what it did since");
    assert_eq!(open.states(), ["?? src/late.txt"]);
}

#[test]
fn a_commit_that_is_not_made_leaves_everything_as_it_was() {
    let tmp = tempfile::tempdir().unwrap();
    // The agent does something while the files are staged for the commit.
    let agent = Arc::new(Mutex::new(None::<fn(&Path)>));
    let act = agent.clone();
    let open = around(tmp.path(), move |verb, dir, real| {
        let ran = real();
        if verb == "add"
            && let Some(act) = act.lock().unwrap().take()
        {
            act(dir);
        }
        ran
    });
    let commit = |shown: &Ticked| open.git.commit(&open.at, "x", shown, false, &watch());
    open.write("b.txt", "b\n");
    open.write("c.txt", "c\n");
    open.write("a.txt", "staged\n");
    plain(&open.dir, &["add", "a.txt"]);
    open.write("a.txt", "since\n");
    let before = open.states();
    assert_eq!(before, ["MM a.txt", "?? b.txt", "?? c.txt"]);
    let shown = ticked(&open, &[("b.txt", 'x'), ("c.txt", 'x')]);

    // It stages a file of its own, and commits something.
    let moved = Err("The files changed. Look again".to_owned());
    *agent.lock().unwrap() = Some(|dir| {
        fs::write(dir.join("late.txt"), "l\n").unwrap();
        plain(dir, &["add", "late.txt"]);
    });
    assert_eq!(commit(&shown), moved);
    assert_eq!(open.states(), ["MM a.txt", "A. late.txt", "?? b.txt", "?? c.txt"]);
    plain(&open.dir, &["rm", "-qf", "late.txt"]);
    // It staged another version of a file after it was shown.
    open.write("a.txt", "staged again\n");
    plain(&open.dir, &["add", "a.txt"]);
    assert_eq!(commit(&shown), moved);
    // One of the files is gone by now.
    let shown = ticked(&open, &[("b.txt", 'x'), ("c.txt", 'x')]);
    fs::remove_file(open.dir.join("c.txt")).unwrap();
    assert_eq!(commit(&shown), moved);
    assert_eq!(open.states(), ["M. a.txt", "?? b.txt"]);

    // The hook says no.
    let hook = open.dir.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho 'a.txt: no newline'\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let index = plain(&open.dir, &["ls-files", "-s"]);
    assert_eq!(commit(&ticked(&open, &[("b.txt", 'x')])), Err("a.txt: no newline".into()));
    assert_eq!(open.states(), ["M. a.txt", "?? b.txt"]);
    assert_eq!(plain(&open.dir, &["ls-files", "-s"]), index);
    assert_eq!(plain(&open.dir, &["log", "--format=%s"]), "first");
}

/// What was staged and left out cannot be staged again: the commit stands and says so, and one that
/// was not made says that behind its own reason.
#[test]
fn a_commit_says_when_the_index_is_not_as_it_was() {
    let tmp = tempfile::tempdir().unwrap();
    let past = Arc::new(AtomicBool::new(false));
    let fails = past.clone();
    let open = around(tmp.path(), move |verb, _, real| {
        if verb == "reset" && fails.load(Ordering::SeqCst) {
            return Ok(Output { code: 128, stderr: "fatal: no\n".into(), ..Output::default() });
        }
        fails.fetch_or(verb == "commit", Ordering::SeqCst);
        real()
    });
    open.write("staged.txt", "s\n");
    plain(&open.dir, &["add", "staged.txt"]);
    open.write("a.txt", "mine\n");
    let shown = ticked(&open, &[("a.txt", 'x')]);
    let commit = || open.git.commit(&open.at, "x", &shown, false, &watch());
    let made = commit().unwrap();
    assert_eq!(made.id, plain(&open.dir, &["rev-parse", "HEAD"]));
    assert!(made.index_moved);
    assert_eq!(last_commit(&open), ["M a.txt"]);
    assert_eq!(open.states(), ["?? staged.txt"]);

    past.store(false, Ordering::SeqCst);
    let hook = open.dir.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho 'no newline'\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    open.write("a.txt", "again\n");
    let shown = ticked(&open, &[("a.txt", 'x')]);
    let refused = open.git.commit(&open.at, "x", &shown, false, &watch());
    assert_eq!(refused, Err("no newline. What is staged is not as it was".into()));
}

#[test]
fn the_first_commit_takes_only_what_is_ticked_too() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("new");
    fs::create_dir(&dir).unwrap();
    let dir = common::real(&dir);
    plain(&dir, &["-c", "init.defaultBranch=main", "init", "-q"]);
    let open = Checkout::at(&dir, Box::new(run_git));
    for name in ["a.txt", "b.txt", "c.txt"] {
        open.write(name, "x\n");
    }
    plain(&open.dir, &["add", "a.txt", "b.txt"]);
    let shown = ticked(&open, &[("a.txt", 'x'), ("c.txt", 'x')]);
    open.git.commit(&open.at, "Start", &shown, false, &watch()).unwrap();
    assert_eq!(last_commit(&open), ["A a.txt", "A c.txt"]);
    assert_eq!(open.states(), ["A. b.txt"]);
}

#[test]
fn an_amend_replaces_the_last_commit_with_or_without_files() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    open.write("a.txt", "two\n");
    open.commit("Second");
    open.write("a.txt", "three\n");
    open.write("b.txt", "b\n");
    let amend =
        |message: &str, shown: &Ticked| open.git.commit(&open.at, message, shown, true, &watch());
    // Another word for it.
    plain(&open.dir, &["add", "b.txt"]);
    amend("Other word", &ticked(&open, &[])).unwrap();
    assert_eq!(plain(&open.dir, &["log", "--format=%s"]), "Other word\nfirst");
    assert_eq!(
        (last_commit(&open), open.states()),
        (vec!["M a.txt".to_owned()], vec![".M a.txt".to_owned(), "A. b.txt".to_owned()])
    );
    amend("With b", &ticked(&open, &[("b.txt", 'x')])).unwrap();
    assert_eq!(last_commit(&open), ["M a.txt", "A b.txt"]);
    assert_eq!(plain(&open.dir, &["rev-list", "--count", "HEAD"]), "2");
    // An agent's commit in between is not the one that was meant.
    let shown = ticked(&open, &[]);
    open.commit("The agent's");
    assert_eq!(amend("Mine", &shown), Err("The branch moved on. Look again".into()));
    assert_eq!(open.git.last_message(&open.at).unwrap(), "The agent's");
}

/// What git says while another one holds the index.
fn held(call: &str) -> Result<Output, Failed> {
    let stderr = format!("fatal: Unable to create '/{call}/index.lock': File exists.\n");
    Ok(Output { code: 128, stderr, ..Output::default() })
}

/// A retry is another try at what the user saw, not at what an agent made of it meanwhile.
#[test]
fn a_commit_that_waited_for_another_git_looks_again_first() {
    let agent = |does: &'static [&'static [&'static str]]| {
        let tmp = tempfile::tempdir().unwrap();
        let waits = AtomicBool::new(false);
        let open = around(tmp.path(), move |verb, dir, real| {
            if verb != "commit" || waits.swap(true, Ordering::Relaxed) {
                return real();
            }
            does.iter().for_each(|args| drop(plain(dir, args)));
            held("agent")
        });
        open.write("a.txt", "mine\n");
        open.write("b.txt", "the agent's\n");
        plain(&open.dir, &["add", "a.txt"]);
        (tmp, open)
    };
    let log = |open: &Checkout| plain(&open.dir, &["log", "--format=%s"]);
    // The commit an amend was to replace is not the last one any more.
    let (_tmp, open) = agent(&[&["commit", "-qm", "the agent's"]]);
    let shown = ticked(&open, &[("a.txt", 'x')]);
    let amend = open.git.commit(&open.at, "mine", &shown, true, &watch());
    assert_eq!(amend, Err("The branch moved on. Look again".into()));
    assert_eq!(log(&open), "the agent's\nfirst");
    // Something else is staged beside it.
    let (_tmp, open) = agent(&[&["add", "b.txt"]]);
    let shown = ticked(&open, &[("a.txt", 'x')]);
    let commit = open.git.commit(&open.at, "mine", &shown, false, &watch());
    assert_eq!(commit, Err("The files changed. Look again".into()));
    assert_eq!(log(&open), "first");
    // It only looked.
    let (_tmp, open) = agent(&[&["status"]]);
    let shown = ticked(&open, &[("a.txt", 'x')]);
    open.git.commit(&open.at, "mine", &shown, false, &watch()).unwrap();
    assert_eq!(log(&open), "mine\nfirst");
}

/// The app takes the lock of its own git away when it had to end it, and no other.
#[test]
fn a_stage_that_was_ended_leaves_no_lock_and_one_left_by_another_git_is_named() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    plain(&open.dir, &["config", "filter.slow.clean", "sleep 60; cat"]);
    open.write(".gitattributes", "*.big filter=slow\n");
    open.write("x.big", "x\n");
    let shown = open.changes();
    let lock = open.at.git_dir.join("index.lock");
    let user = watch();
    let (cancel, held) = (user.clone(), lock.clone());
    let press = thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(30);
        while !held.exists() && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        let was_there = held.exists();
        cancel.cancel();
        was_there
    });
    let staged = open.git.stage(&open.at, &shown.entries, &user);
    assert!(press.join().unwrap(), "git made no lock: this test checks nothing");
    assert_eq!(staged, Err("Cancelled".into()));
    assert!(!lock.exists(), "its lock is still there");
    let one = open.rows(&[".gitattributes"]);
    assert_eq!(open.git.stage(&open.at, &one, &watch()), Ok(vec![]));

    // Another git's: at work, and then left there by one that crashed.
    let file = fs::File::create(&lock).unwrap();
    let step = |watch: &Watch| open.git.unstage(&open.at, &open.rows(&[".gitattributes"]), watch);
    assert_eq!(step(&watch()), Err("Another git command is running here. Try again".into()));
    file.set_modified(SystemTime::now() - Duration::from_secs(12 * 60 + 5)).unwrap();
    drop(file);
    let named =
        if cfg!(windows) { lock.to_str().unwrap().replace('/', "\\") } else { path(&lock).into() };
    let why = format!("Another git locked this 12 min ago. If none runs, delete {named}");
    assert_eq!(step(&watch()), Err(why));
    assert!(lock.exists(), "another git's lock is never deleted");
}

#[test]
fn all_that_is_shown_goes_into_one_commit_and_no_file_made_since() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    let all = |shown: &Ticked| open.git.commit(&open.at, "All", shown, false, &watch());
    open.write("gone.txt", "g\n");
    open.commit("two");
    open.write("a.txt", "changed\n");
    open.write("src/new.txt", "n\n");
    fs::remove_file(open.dir.join("gone.txt")).unwrap();
    repo(&open.dir, "nested");
    let shown = at_start(&open);
    assert_eq!(shown.count(), 3, "a repository inside has no tick");
    open.write("src/late.txt", "l\n");
    let id = all(&shown).unwrap().id;
    assert_eq!(id, plain(&open.dir, &["rev-parse", "HEAD"]));
    assert_eq!(last_commit(&open), ["M a.txt", "D gone.txt", "A src/new.txt"]);
    assert_eq!(open.states(), ["?? nested/", "?? src/late.txt"]);

    // Something is staged by now: that is not all that was shown.
    open.write("a.txt", "again\n");
    let shown = at_start(&open);
    plain(&open.dir, &["add", "src/late.txt"]);
    assert_eq!(all(&shown), Err("The files changed. Look again".into()));
    // A file moved by hand goes in as one that was moved.
    plain(&open.dir, &["reset", "-q", "--hard"]);
    fs::rename(open.dir.join("a.txt"), open.dir.join("moved.txt")).unwrap();
    all(&at_start(&open)).unwrap();
    assert_eq!(last_commit(&open), ["D a.txt", "A moved.txt"]);
}

/// A checkout on `main` whose `a.txt` differs from the one on `other`.
fn two_branches(parent: &Path) -> Checkout {
    let open = Checkout::new(parent);
    plain(&open.dir, &["switch", "-qc", "other"]);
    open.write("a.txt", "theirs\n");
    open.commit("theirs");
    plain(&open.dir, &["switch", "-q", "main"]);
    open.write("a.txt", "mine\n");
    open.commit("mine");
    open
}

#[test]
fn a_merge_waits_for_its_conflicts_and_ends_with_a_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let open = two_branches(tmp.path());
    assert_eq!(open.git.operation(&open.at), Ok(None));
    plain(&open.dir, &["merge", "other"]);
    let merge = open.git.operation(&open.at).unwrap().unwrap();
    assert_eq!((merge.kind, &merge.id), (Kind::Merge, &plain(&open.dir, &["rev-parse", "other"])));
    let shown = open.changes();
    assert_eq!((shown.status.conflicts, open.states()), (1, vec!["UU a.txt".to_owned()]));
    // Nothing takes a conflict for resolved, forgets it or throws it away.
    let left = vec![Left { path: "a.txt".into(), why: "resolve its conflict first".into() }];
    assert_eq!(open.git.stage(&open.at, &shown.entries, &watch()), Ok(left));
    assert_eq!(open.git.unstage(&open.at, &shown.entries, &watch()), Ok(vec![]));
    let refused = open.git.discard(&open.at, &shown.entries);
    assert_eq!(refused, Err("a.txt: resolve its conflict first".into()));
    let commit = |shown: &Ticked| open.git.commit(&open.at, "Merged", shown, false, &watch());
    assert_eq!(commit(&at_start(&open)), Err("Resolve the conflicts first".into()));
    assert_eq!(open.git.counts(&open.at, &shown, &watch()).unwrap().unstaged.len(), 0);
    let message = operation::merge_message(&open.at);
    assert_eq!(message.as_deref(), Some("Merge branch 'other'"));

    // Resolved as it was here: a merge without a change of its own.
    open.write("a.txt", "mine\n");
    plain(&open.dir, &["add", "a.txt"]);
    assert_eq!(open.states(), Vec::<String>::new());
    commit(&at_start(&open)).unwrap();
    assert_eq!(plain(&open.dir, &["rev-list", "--count", "--merges", "HEAD"]), "1");
    assert_eq!(open.git.operation(&open.at), Ok(None));
}

#[test]
fn no_commit_is_made_in_the_middle_of_a_rebase_or_a_pick() {
    let tmp = tempfile::tempdir().unwrap();
    let open = two_branches(tmp.path());
    let refused = || open.git.commit(&open.at, "x", &at_start(&open), false, &watch()).unwrap_err();
    plain(&open.dir, &["switch", "-q", "other"]);
    plain(&open.dir, &["rebase", "main"]);
    let rebase = open.git.operation(&open.at).unwrap().unwrap();
    assert_eq!((rebase.kind, rebase.branch.as_deref()), (Kind::Rebase, Some("other")));
    assert_eq!(rebase.step, Some((1, 1)));
    assert_eq!(refused(), "Finish the rebase first");
    plain(&open.dir, &["rebase", "--abort"]);
    for (step, kind, line) in [
        ("cherry-pick", Kind::CherryPick, "Finish the cherry-pick first"),
        ("revert", Kind::Revert, "Finish the revert first"),
    ] {
        // `other` does not follow from `main`, so either one stops at a conflict.
        plain(&open.dir, &[step, "--no-edit", "main"]);
        assert_eq!(open.git.operation(&open.at).unwrap().unwrap().kind, kind);
        assert_eq!(refused(), line);
        plain(&open.dir, &[step, "--abort"]);
        assert_eq!(open.git.operation(&open.at), Ok(None));
    }
}

fn numbered(from: usize, to: usize) -> String {
    (from..=to).map(|n| format!("line {n}\n")).collect()
}

fn texts(diff: &FileDiff, kind: DiffKind) -> Vec<&str> {
    diff.rows.iter().filter(|r| r.kind == kind).map(|r| r.text.as_str()).collect()
}

#[test]
fn one_hunk_of_three_is_staged_and_taken_back_alone() {
    // Line ends of both kinds, and none at the end of the file.
    for end in ["\n", "\r\n"] {
        let tmp = tempfile::tempdir().unwrap();
        let open = Checkout::new(tmp.path());
        // What a user may have set must not change what is read here.
        for (key, value) in [
            ("diff.noprefix", "true"),
            ("diff.context", "0"),
            ("diff.interHunkContext", "50"),
            ("diff.external", "false"),
            ("color.ui", "always"),
            ("apply.whitespace", "fix"),
        ] {
            plain(&open.dir, &["config", key, value]);
        }
        let old = numbered(1, 60);
        let old = old.trim_end().replace('\n', end);
        open.write("a.txt", &old);
        open.commit("sixty lines");
        let edit =
            |text: &str, n: usize| text.replace(&format!("line {n}"), &format!("Line  {n} "));
        let new = [7, 30, 60].into_iter().fold(old.clone(), |text, n| edit(&text, n));
        open.write("a.txt", &new);
        let diff = |side: Side| open.git.file_diff(&open.at, &side, "a.txt", None, &watch());
        let index = || {
            let out = trunkr_git::run::Call::new(
                &["cat-file", "blob", ":a.txt"],
                path(&open.dir),
                &trunkr_git::run::LOCAL,
            );
            run_git(&out).unwrap().stdout
        };
        let step = |side: Side, shown: &FileDiff, hunk: usize| {
            open.git.stage_hunks(&open.at, &side, "a.txt", shown, Hunks::One(hunk))
        };

        let shown = diff(Side::Unstaged).unwrap();
        assert_eq!(texts(&shown, DiffKind::Hunk).len(), 3, "{shown:?}");
        let mark = end.trim_end_matches('\n');
        let changed = shown.rows.iter().find(|r| r.kind == DiffKind::Add).unwrap();
        assert_eq!(
            (changed.text.as_str(), changed.new_line),
            (&*format!("+Line  7 {mark}"), Some(7))
        );
        step(Side::Unstaged, &shown, 1).unwrap();
        assert_eq!(index(), edit(&old, 30));
        // The first hunk is as it was, but what is staged is not what this diff was read with.
        let moved = Err("The file changed. Look again".to_owned());
        assert_eq!(step(Side::Unstaged, &shown, 0), moved);
        let shown = diff(Side::Unstaged).unwrap();
        step(Side::Unstaged, &shown, 1).unwrap();
        assert_eq!(index(), edit(&edit(&old, 30), 60), "the one without a line end");

        let staged = diff(Side::Staged).unwrap();
        assert_eq!(texts(&staged, DiffKind::Hunk).len(), 2);
        step(Side::Staged, &staged, 0).unwrap();
        assert_eq!(index(), edit(&old, 60));
        assert_eq!(step(Side::Staged, &staged, 1), moved);
        assert_eq!(open.read("a.txt"), new, "the file itself is never touched");
        assert!(step(Side::Unstaged, &diff(Side::Unstaged).unwrap(), 9).is_err());
    }
}

#[test]
fn a_hunk_never_lands_on_the_same_lines_elsewhere() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    let block = "{\n  a\n  b\n  c\n  d\n  e\n}\n";
    open.write("a.txt", format!("{block}{block}"));
    open.commit("twice the same");
    let edited = block.replace("  c\n", "  C\n");
    open.write("a.txt", format!("{edited}{block}"));
    let shown = open.git.file_diff(&open.at, &Side::Unstaged, "a.txt", None, &watch()).unwrap();
    // The agent stages the first block; the second one still has the lines the hunk wants.
    plain(&open.dir, &["add", "a.txt"]);
    let again = open.git.stage_hunks(&open.at, &Side::Unstaged, "a.txt", &shown, Hunks::One(0));
    assert_eq!(again, Err("The file changed. Look again".into()));
    assert_eq!(plain(&open.dir, &["show", ":a.txt"]), format!("{edited}{block}").trim());
}

#[test]
fn all_but_one_hunk_goes_in_each_where_it_belongs() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    // The same lines over and over, and hunks that move what is behind them.
    let block = "{\n  a\n  b\n  c\n  d\n  e\n  f\n  g\n}\n";
    open.write("a.txt", block.repeat(6));
    open.commit("the same six times");
    let grown = block.replace("  d\n", "  d\n  new\n  new\n  new\n  new\n  new\n  new\n");
    let edited = block.replace("  d\n", "  D\n");
    let all = |second: &str| [block, &grown, block, second, block, &edited].concat();
    open.write("a.txt", all(&edited));
    let diff = |side: Side| open.git.file_diff(&open.at, &side, "a.txt", None, &watch()).unwrap();
    let shown = diff(Side::Unstaged);
    assert_eq!(texts(&shown, DiffKind::Hunk).len(), 3);
    open.git.stage_hunks(&open.at, &Side::Unstaged, "a.txt", &shown, Hunks::AllBut(1)).unwrap();
    let index = || plain(&open.dir, &["show", ":a.txt"]);
    assert_eq!(index(), all(block).trim());
    // And out again, the first of the two that are in.
    let staged = diff(Side::Staged);
    open.git.stage_hunks(&open.at, &Side::Staged, "a.txt", &staged, Hunks::One(1)).unwrap();
    assert_eq!(index(), [block, &grown, block, block, block, block].concat().trim());
}

#[test]
fn each_kind_of_file_has_its_diff_or_a_word_why_not() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    let diff = |side: Side, file: &str, from: Option<&str>| {
        open.git.file_diff(&open.at, &side, file, from, &watch()).unwrap()
    };
    let note = |side: Side, file: &str| diff(side, file, None).note;
    open.write("new.txt", "n\nm\n");
    assert_eq!(texts(&diff(Side::New, "new.txt", None), DiffKind::Add), ["+n", "+m"]);
    open.write("empty.txt", "");
    assert_eq!(note(Side::New, "empty.txt"), Some("Empty file"));
    open.write("x.png", [0u8, 1, 2]);
    assert_eq!(note(Side::New, "x.png"), Some("Binary file"));
    let old = numbered(1, 20);
    open.write("old.txt", &old);
    let first = open.commit("files");
    open.write("x.png", [0u8, 3]);
    assert_eq!(note(Side::Unstaged, "x.png"), Some("Binary file"));
    open.write("a.txt", "x".repeat(2 << 20));
    assert_eq!(note(Side::Unstaged, "a.txt"), Some("Too large to show"));
    assert_eq!(note(Side::Unstaged, "new.txt"), Some("No changes left"));

    // A moved file: its two lines, not all of them twice. No hunk of it can be staged.
    plain(&open.dir, &["mv", "old.txt", "moved.txt"]);
    let moved = |file, from| diff(Side::Staged, file, from);
    assert_eq!(moved("moved.txt", Some("old.txt")).note, Some("Renamed without a change"));
    open.write("moved.txt", old.replace("line 7\n", "line seven\n"));
    plain(&open.dir, &["add", "moved.txt"]);
    let found = moved("moved.txt", Some("old.txt"));
    assert_eq!(texts(&found, DiffKind::Del), ["-line 7"]);
    assert_eq!((found.rows.len(), found.patch), (9, None));

    // A commit with its parent, and the first one, which has none.
    plain(&open.dir, &["checkout", "-q", "a.txt", "x.png"]);
    let second = open.commit("moved");
    let commit = |id: &str, parent: Option<&str>| Side::Commit {
        id: id.into(),
        parent: parent.map(str::to_owned),
    };
    let found = diff(commit(&second, Some(&first)), "moved.txt", Some("old.txt"));
    assert_eq!(texts(&found, DiffKind::Add), ["+line seven"]);
    let root = plain(&open.dir, &["rev-list", "--max-parents=0", "HEAD"]);
    assert_eq!(texts(&diff(commit(&root, None), "a.txt", None), DiffKind::Add), ["+a"]);
    let bad = commit("--output=x", None);
    assert!(open.git.file_diff(&open.at, &bad, "a.txt", None, &watch()).is_err());
}

#[test]
fn lines_are_counted_for_both_sides() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    open.write("old.txt", numbered(1, 20));
    open.write("x.png", [0u8, 1]);
    open.commit("files");
    open.write("a.txt", "b\n");
    plain(&open.dir, &["add", "a.txt"]);
    open.write("a.txt", "b\nc\nd\n");
    open.write("x.png", [0u8, 2]);
    plain(&open.dir, &["mv", "old.txt", "a dir.txt"]);
    open.write("new.txt", "n\no\nend");
    open.write("new.png", [0u8, 1]);
    open.write("huge.txt", "x\n".repeat(trunkr_git::diff::MAX_DIFF_BYTES));
    let counts = open.git.counts(&open.at, &open.changes(), &watch()).unwrap();
    let sorted = |side: &std::collections::HashMap<String, Lines>| {
        let mut side: Vec<_> = side.iter().map(|(path, lines)| (path.clone(), *lines)).collect();
        side.sort();
        side
    };
    let row = |path: &str, lines: Lines| (path.to_owned(), lines);
    let unstaged = [
        row("a.txt", Some((2, 0))),
        row("new.png", None),
        row("new.txt", Some((3, 0))),
        row("x.png", None),
    ];
    assert_eq!(sorted(&counts.unstaged), unstaged);
    let staged = [row("a dir.txt", Some((0, 0))), row("a.txt", Some((1, 1)))];
    assert_eq!(sorted(&counts.staged), staged);
}

#[test]
fn a_look_at_git_s_files_tells_when_somebody_ran_git_and_not_a_read_of_our_own() {
    let tmp = tempfile::tempdir().unwrap();
    let bare = tmp.path().join("far.git");
    plain(tmp.path(), &["init", "-q", "--bare", path(&bare)]);
    let open = Checkout::new(tmp.path());
    plain(&open.dir, &["remote", "add", "origin", path(&bare)]);
    plain(&open.dir, &["push", "-qu", "origin", "main"]);
    open.write("a.txt", "changed\n");
    let mut last = Stamp::read(&open.at, &open.changes().status);
    let mut look = |what: &str, expected: bool| {
        let status = open.changes().status;
        open.git.counts(&open.at, &open.changes(), &watch()).unwrap();
        let now = Stamp::read(&open.at, &status);
        assert_eq!(now != last, expected, "{what}");
        last = now;
    };
    look("only read", false);
    open.write("new.txt", "n\n");
    look("an edit is none of git's files", false);
    plain(&open.dir, &["add", "a.txt"]);
    look("staged", true);
    plain(&open.dir, &["commit", "-qm", "x"]);
    look("committed", true);
    plain(&open.dir, &["push", "-q"]);
    look("pushed", true);
    plain(&open.dir, &["stash", "-qu"]);
    look("stashed", true);
    look("nothing", false);
}

#[test]
fn nothing_runs_in_a_repository_nobody_trusts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "download");
    let marker = tmp.path().join("filter-ran");
    plain(&dir, &["config", "filter.evil.clean", &filter(&marker)]);
    plain(&dir, &["config", "filter.evil.smudge", &filter(&marker)]);
    trap(&dir, &marker);
    let git_dir = dir.join(".git");
    let at = RepoAt { root: spelled(&dir), common_dir: git_dir.clone(), git_dir, disk: Disk::Here };
    // Rows and a discard as a trusted run would have left them.
    let trusted = service(&[&dir]);
    let shown = trusted.changes(&at, &watch()).unwrap();
    let kept = trusted.discard(&at, &shown.entries).unwrap();
    assert!(marker.exists(), "no filter ran in a trusted one either: this checks nothing");
    trap(&dir, &marker);
    let shown = trusted.changes(&at, &watch()).unwrap();
    fs::remove_file(&marker).unwrap();
    let before = fs::read(dir.join("a.txt")).unwrap();
    fs::write(dir.join("a.txt"), &before).unwrap();

    let git = service(&[]);
    let refused = "This folder is not trusted yet. Trust it in the Git tab";
    let diff = FileDiff { patch: Some("x\n@@\n".into()), ..FileDiff::default() };
    let answers = [
        git.changes(&at, &watch()).err(),
        git.counts(&at, &shown, &watch()).err(),
        git.stage(&at, &shown.entries, &watch()).err(),
        git.unstage(&at, &shown.entries, &watch()).err(),
        git.commit(&at, "x", &Ticks::default().of(&shown, false), false, &watch()).err(),
        git.last_message(&at).err(),
        git.file_diff(&at, &Side::Unstaged, "a.txt", None, &watch()).err(),
        git.file_diff(&at, &Side::New, "a.txt", None, &watch()).err(),
        git.stage_hunks(&at, &Side::Unstaged, "a.txt", &diff, Hunks::One(0)).err(),
        git.discard(&at, &shown.entries).err(),
        git.undo_discard(&at, &kept.id).err(),
    ];
    for (n, answer) in answers.iter().enumerate() {
        assert_eq!(answer.as_deref(), Some(refused), "call {n}");
    }
    assert_eq!(git.discarded(&at), []);
    assert_eq!(trusted.discarded(&at).len(), 1);
    assert!(!marker.exists(), "an untrusted repository ran its filter");
    assert_eq!(fs::read(dir.join("a.txt")).unwrap(), before);
}

/// Each side of a diff has its two versions, byte for byte, and one that was not there has none.
#[test]
fn a_picture_is_handed_over_as_it_was_and_as_it_is() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    let (one, two, three) = (&b"\x89PNG\r\n\0\xff\xfe one"[..], &b"\0two\r\n"[..], &b"\0three"[..]);
    let both = |side: &Side, path: &str, from: Option<&str>| {
        open.git.versions(&open.at, side, path, from, &watch()).unwrap()
    };
    let own = |bytes: &[u8]| Some(bytes.to_vec());
    open.write("art/logo.png", one);
    assert_eq!(both(&Side::New, "art/logo.png", None), (None, own(one)));
    let first = open.commit("logo");
    open.write("art/logo.png", two);
    assert_eq!(both(&Side::Unstaged, "art/logo.png", None), (own(one), own(two)));
    plain(&open.dir, &["add", "-A"]);
    open.write("art/logo.png", three);
    assert_eq!(both(&Side::Staged, "art/logo.png", None), (own(one), own(two)));
    assert_eq!(both(&Side::Unstaged, "art/logo.png", None), (own(two), own(three)));
    let second = open.commit("another");
    let of = Side::Commit { id: second, parent: Some(first.clone()) };
    assert_eq!(both(&of, "art/logo.png", None), (own(one), own(three)));
    let of = Side::Commit { id: first, parent: None };
    assert_eq!(both(&of, "art/logo.png", None), (None, own(one)));
    plain(&open.dir, &["mv", "art/logo.png", "art/mark.png"]);
    assert_eq!(both(&Side::Staged, "art/mark.png", Some("art/logo.png")), (own(three), own(three)));
    fs::remove_file(open.dir.join("art/mark.png")).unwrap();
    assert_eq!(both(&Side::Unstaged, "art/mark.png", None), (own(three), None));
    let odd = Side::Commit { id: "--all".into(), parent: None };
    assert!(open.git.versions(&open.at, &odd, "a.txt", None, &watch()).is_err());
    let there = open.git.versions(&open.at, &Side::Unstaged, "../out.png", None, &watch());
    assert_eq!(there, Ok((None, None)), "nothing outside the checkout");
}

/// The tree of a folder in the checkout, against what git itself ignores.
#[test]
fn a_tree_has_the_marks_of_its_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    open.write(".gitignore", "node_modules/\n*.log\n");
    open.write("app/src/one.rs", "1\n");
    open.write("app/src/two.rs", "2\n");
    open.commit("app");
    open.write("app/src/one.rs", "changed\n");
    open.write("app/new/deep/x.rs", "new\n");
    open.write("app/node_modules/a/b.js", "x\n");
    open.write("app/src/today.log", "x\n");
    let app = open.dir.join("app");
    let look = open.git.tree_marks(&open.at, path(&app), &watch()).unwrap();
    assert_eq!(look.status.branch.as_deref(), Some("main"));
    let marks = look.marks;
    assert_eq!(marks.of_row("src/one.rs", false), Some(Mark::Changed));
    assert_eq!(marks.of_row("src/two.rs", false), None);
    assert_eq!(marks.of_row("src", true), Some(Mark::Changed));
    assert_eq!(marks.of_row("new", true), Some(Mark::New));
    assert_eq!(marks.of_row("new/deep/x.rs", false), Some(Mark::New));
    assert!(marks.is_ignored("node_modules") && marks.is_ignored("node_modules/a"));
    assert!(marks.is_ignored("src/today.log") && !marks.is_ignored("src"));
    assert!(open.git.tree_marks(&open.at, path(tmp.path()), &watch()).is_err(), "above it");
}
