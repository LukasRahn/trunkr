//! The changes of a checkout against a real git: what is read, staged and committed, and one file's
//! diff.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use trunkr_core::diff_lines::DiffKind;
use trunkr_git::changes::{Changes, Committed, EntryKind, Left, Lines, NO_IDENTITY};
use trunkr_git::diff::{FileDiff, Side};
use trunkr_git::operation::{self, Kind};
use trunkr_git::refresh::Stamp;
use trunkr_git::run::{Failed, Output, Watch, run_git};
use trunkr_git::service::{Disk, RepoAt};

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

/// On a new PC git knows nobody: that is said before anything is staged for the commit, and once
/// the user has said who they are it goes through.
#[test]
fn whoever_git_does_not_know_is_asked_before_anything_is_staged() {
    let tmp = tempfile::tempdir().unwrap();
    let theirs = tmp.path().join("gitconfig");
    fs::write(&theirs, "[user]\n\tuseConfigOnly = true\n").unwrap();
    let open = Checkout::at(&repo(tmp.path(), "app"), with_global(&theirs));
    for key in ["user.name", "user.email"] {
        plain(&open.dir, &["config", "--unset", key]);
    }
    open.write("b.txt", "b\n");
    let shown = open.changes();
    let commit = || open.git.commit_all(&open.at, "Add b", &shown, &watch());
    assert_eq!(commit().map(|done| done.left), Err(NO_IDENTITY.to_owned()));
    assert_eq!(open.changes(), shown, "a file was staged for a commit that was not made");
    assert!(open.git.set_identity(&open.at, "--unset-all", "ada@example.org").is_err());
    assert_eq!(open.git.set_identity(&open.at, " Ada L ", "ada@example.org"), Ok(()));
    assert_eq!(commit().map(|done| done.left), Ok(vec![]));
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
    assert_eq!(shown[1].kind, EntryKind::Folder);
    fs::remove_file(open.dir.join("gone.txt")).unwrap();
    let left = open.git.stage(&open.at, &shown, &watch()).unwrap();
    let left: Vec<_> = left.iter().map(|l| (l.path.as_str(), l.why.as_str())).collect();
    let expected = [("gone.txt", "gone meanwhile"), ("nested/", "a repository of its own")];
    assert_eq!(left, expected);
    assert_eq!(open.states(), ["A. new.txt", "?? nested/"]);
}

#[test]
fn a_commit_takes_what_was_shown_and_nothing_else() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    let commit = |message: &str, shown: &Changes, amend: bool| {
        open.git.commit(&open.at, message, shown, amend, &watch())
    };
    let log = || plain(&open.dir, &["log", "--format=%s", "--name-only", "-1"]);
    open.write("a.txt", "one\n");
    assert_eq!(commit("x", &open.changes(), false), Err("Nothing is staged".into()));
    open.git.stage(&open.at, &open.rows(&["a.txt"]), &watch()).unwrap();
    let shown = open.changes();
    assert_eq!(commit(" \n ", &shown, false), Err("Write a message first".into()));

    // An agent stages a file, then another version of the same one.
    let moved = Err("Staged files changed. Look again".to_owned());
    open.write("b.txt", "b\n");
    plain(&open.dir, &["add", "b.txt"]);
    assert_eq!(commit("x", &shown, false), moved);
    plain(&open.dir, &["reset", "-q", "b.txt"]);
    open.write("a.txt", "two\n");
    plain(&open.dir, &["add", "a.txt"]);
    assert_eq!(commit("x", &shown, false), moved);
    // A change that is not staged is none of the commit's.
    let shown = open.changes();
    open.write("a.txt", "three\n");
    let id = commit("# 1 is no comment\n\nWhy.  \n", &shown, false).unwrap();
    assert_eq!(id, plain(&open.dir, &["rev-parse", "HEAD"]));
    assert_eq!(log(), "# 1 is no comment\n\na.txt");
    assert_eq!(open.git.last_message(&open.at).unwrap(), "# 1 is no comment\n\nWhy.");
    assert_eq!(open.states(), [".M a.txt", "?? b.txt"]);

    // Another word for it, and an agent's commit in between, whose message that must not take.
    let shown = open.changes();
    commit("First", &shown, true).unwrap();
    assert_eq!(plain(&open.dir, &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(log(), "First\n\na.txt");
    let shown = open.changes();
    open.commit("The agent's");
    assert_eq!(commit("Mine", &shown, true), Err("The branch moved on. Look again".into()));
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
    let amend = open.git.commit(&open.at, "mine", &open.changes(), true, &watch());
    assert_eq!(amend, Err("The branch moved on. Look again".into()));
    assert_eq!(log(&open), "the agent's\nfirst");
    // Something else is staged beside it.
    let (_tmp, open) = agent(&[&["add", "b.txt"]]);
    let commit = open.git.commit(&open.at, "mine", &open.changes(), false, &watch());
    assert_eq!(commit, Err("Staged files changed. Look again".into()));
    assert_eq!(log(&open), "first");
    // It only looked.
    let (_tmp, open) = agent(&[&["status"]]);
    open.git.commit(&open.at, "mine", &open.changes(), false, &watch()).unwrap();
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
    let all = |shown: &Changes| open.git.commit_all(&open.at, "All", shown, &watch());
    open.write("gone.txt", "g\n");
    open.commit("two");
    open.write("a.txt", "changed\n");
    open.write("src/new.txt", "n\n");
    fs::remove_file(open.dir.join("gone.txt")).unwrap();
    repo(&open.dir, "nested");
    let shown = open.changes();
    open.write("src/late.txt", "l\n");
    let done = all(&shown).unwrap();
    let left = Left { path: "nested/".into(), why: "a repository of its own".into() };
    let id = plain(&open.dir, &["rev-parse", "HEAD"]);
    assert_eq!(done, Committed { id: id.clone(), left: vec![left] });
    let files = plain(&open.dir, &["show", "--format=", "--name-status", "HEAD"]);
    assert_eq!(files, "M\ta.txt\nD\tgone.txt\nA\tsrc/new.txt");
    assert_eq!(open.states(), ["?? nested/", "?? src/late.txt"]);

    // Something is staged by now: that is not all that was shown.
    open.write("a.txt", "again\n");
    let shown = open.changes();
    plain(&open.dir, &["add", "src/late.txt"]);
    assert_eq!(all(&shown), Err("Staged files changed. Look again".into()));
    plain(&open.dir, &["reset", "-q"]);
    // Only what cannot be staged is there.
    plain(&open.dir, &["checkout", "-q", "a.txt"]);
    fs::remove_file(open.dir.join("src/late.txt")).unwrap();
    assert_eq!(all(&open.changes()), Err("nested: a repository of its own".into()));
    assert_eq!(plain(&open.dir, &["rev-parse", "HEAD"]), id);
}

#[test]
fn a_refused_commit_says_what_the_hook_said_and_keeps_the_files_staged() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    let hook = open.dir.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho 'a.txt: no newline'\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    open.write("a.txt", "x");
    open.git.stage(&open.at, &open.changes().entries, &watch()).unwrap();
    let refused = open.git.commit(&open.at, "x", &open.changes(), false, &watch());
    assert_eq!(refused, Err("a.txt: no newline".into()));
    assert_eq!(open.states(), ["M. a.txt"]);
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
    let commit = |shown: &Changes| open.git.commit(&open.at, "Merged", shown, false, &watch());
    assert_eq!(commit(&shown), Err("Resolve the conflicts first".into()));
    assert_eq!(open.git.counts(&open.at, &shown, &watch()).unwrap().unstaged.len(), 0);
    let message = operation::merge_message(&open.at);
    assert_eq!(message.as_deref(), Some("Merge branch 'other'"));

    // Resolved as it was here: a merge without a change of its own.
    open.write("a.txt", "mine\n");
    plain(&open.dir, &["add", "a.txt"]);
    assert_eq!(open.states(), Vec::<String>::new());
    commit(&open.changes()).unwrap();
    assert_eq!(plain(&open.dir, &["rev-list", "--count", "--merges", "HEAD"]), "1");
    assert_eq!(open.git.operation(&open.at), Ok(None));
}

#[test]
fn no_commit_is_made_in_the_middle_of_a_rebase_or_a_pick() {
    let tmp = tempfile::tempdir().unwrap();
    let open = two_branches(tmp.path());
    let refused = || {
        let shown = open.changes();
        let one = open.git.commit(&open.at, "x", &shown, false, &watch()).unwrap_err();
        assert_eq!(open.git.commit_all(&open.at, "x", &shown, &watch()), Err(one.clone()));
        one
    };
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
            open.git.stage_hunk(&open.at, &side, "a.txt", shown, hunk)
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
    let again = open.git.stage_hunk(&open.at, &Side::Unstaged, "a.txt", &shown, 0);
    assert_eq!(again, Err("The file changed. Look again".into()));
    assert_eq!(plain(&open.dir, &["show", ":a.txt"]), format!("{edited}{block}").trim());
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
        git.commit(&at, "x", &shown, false, &watch()).err(),
        git.commit_all(&at, "x", &shown, &watch()).err(),
        git.last_message(&at).err(),
        git.file_diff(&at, &Side::Unstaged, "a.txt", None, &watch()).err(),
        git.file_diff(&at, &Side::New, "a.txt", None, &watch()).err(),
        git.stage_hunk(&at, &Side::Unstaged, "a.txt", &diff, 0).err(),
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
