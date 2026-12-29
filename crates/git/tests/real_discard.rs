//! Discarding changes and taking that back, against a real git: whatever goes wrong, no version of
//! a file is lost.

use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use trunkr_git::changes::{EntryKind, Left};
use trunkr_git::discard::Undone;
use trunkr_git::run::{Failed, Output, Watch, run_git};

mod common;
use common::{Checkout, around, plain, real, repo, spelled};

const GIT_OPEN: &str = "Another git command is running here. Try again";

fn left(path: &str, why: &str) -> Left {
    Left { path: path.into(), why: why.into() }
}

/// Every file in the store below `kind` (`files`, `replaced`), with its text.
fn stored(open: &Checkout, id: &str, kind: &str) -> Vec<(String, String)> {
    fn walk(folder: &Path, root: &Path, found: &mut Vec<(String, String)>) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.metadata().unwrap().is_dir() {
                walk(&path, root, found);
            } else {
                let name = path.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/");
                found.push((name, fs::read_to_string(&path).unwrap_or_default()));
            }
        }
    }
    let root = store(open).join(id).join(kind);
    let mut found = Vec::new();
    walk(&root, &root, &mut found);
    found.sort();
    found
}

fn store(open: &Checkout) -> PathBuf {
    open.at.common_dir.join("trunkr-discarded")
}

#[test]
fn each_kind_of_change_goes_and_comes_back_as_it_was() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    open.write("both.txt", "old\n");
    open.write("src/gone.txt", "g\n");
    open.write("x.bin", [0u8, 1, 2]);
    open.commit("files");
    // As large as a file in a repository gets, and nothing a text reader takes.
    let bytes: Vec<u8> = (0..40_000_000u32).map(|n| (n ^ (n >> 9)) as u8).collect();
    open.write("x.bin", &bytes);
    open.write("a.txt", "changed\r\n");
    open.write("both.txt", "staged\n");
    plain(&open.dir, &["add", "both.txt"]);
    open.write("both.txt", "staged\nand more\n");
    fs::remove_dir_all(open.dir.join("src")).unwrap();
    open.write("new folder/new.txt", "n\n");
    open.write("named.txt", "known by name\n");
    plain(&open.dir, &["add", "-N", "named.txt"]);
    let before = [
        ".M a.txt",
        "MM both.txt",
        ".A named.txt",
        ".D src/gone.txt",
        ".M x.bin",
        "?? new folder/new.txt",
    ];
    assert_eq!(open.states(), before);

    let done = open.git.discard(&open.at, &open.changes().entries).unwrap();
    assert_eq!((done.files, done.left), (6, vec![]));
    assert_eq!(open.states(), Vec::<String>::new());
    assert_eq!((open.read("a.txt"), open.read("both.txt")), ("a\n".into(), "old\n".into()));
    assert_eq!(open.read("src/gone.txt"), "g\n");
    assert!(!open.has("named.txt") && !open.has("new folder/new.txt"));
    let kept = open.git.discarded(&open.at);
    assert_eq!(kept.len(), 1);
    assert_eq!((&kept[0].id, kept[0].files, &*kept[0].first), (&done.id, 6, "a.txt"));
    assert_eq!(kept[0].branch.as_deref(), Some("main"));
    assert!(kept[0].at_ms > 1_700_000_000_000);

    let undone = open.git.undo_discard(&open.at, &done.id).unwrap();
    assert_eq!((undone.files, undone.left), (6, vec![]));
    let after = [
        ".M a.txt",
        "MM both.txt",
        ".D src/gone.txt",
        ".M x.bin",
        "?? named.txt",
        "?? new folder/new.txt",
    ];
    assert_eq!(open.states(), after, "the new file is new again, not known by name");
    assert_eq!(open.read("a.txt"), "changed\r\n");
    assert_eq!(open.read("both.txt"), "staged\nand more\n");
    assert_eq!(open.read("named.txt"), "known by name\n");
    assert!(fs::read(open.dir.join("x.bin")).unwrap() == bytes, "another file came back");
    assert_eq!(open.git.discarded(&open.at), [], "nothing is left to undo");
    let again = open.git.undo_discard(&open.at, &done.id).unwrap();
    assert_eq!((again.files, again.left), (0, vec![]));
    assert_eq!(open.read("a.txt"), "changed\r\n");
}

#[test]
fn a_file_moved_by_hand_goes_back_to_its_old_name() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    open.write("b.txt", "1\n2\n3\n4\n5\n6\n");
    open.commit("files");
    fs::rename(open.dir.join("b.txt"), open.dir.join("c.txt")).unwrap();
    plain(&open.dir, &["add", "-N", "c.txt"]);
    assert_eq!(open.states(), [".R c.txt"]);
    let done = open.git.discard(&open.at, &open.changes().entries).unwrap();
    assert_eq!(open.states(), Vec::<String>::new());
    assert!(open.has("b.txt") && !open.has("c.txt"));
    open.git.undo_discard(&open.at, &done.id).unwrap();
    assert!(open.has("c.txt") && !open.has("b.txt"));
}

/// `git mv a.txt A.txt` on a disk that ignores case, where the two names are one file: the old name
/// comes back with git's text, as the question says, and an undo brings the new one with its own.
#[cfg(any(windows, target_os = "macos"))]
#[test]
fn a_new_name_that_differs_only_in_case_goes_back() {
    let names = |open: &Checkout| {
        let all = fs::read_dir(&open.dir).unwrap().map(|entry| entry.unwrap());
        let files = all.filter(|entry| entry.file_type().unwrap().is_file());
        files.map(|entry| entry.file_name().into_string().unwrap()).collect::<Vec<_>>()
    };
    let text = "1\n2\n3\n4\n5\n6\n";
    for (staged, then, states) in [
        (text, text, vec!["R. A.txt", "R. Src/x.txt"]),
        (text, "1\n2\n3\n4\n5\n6\nmore\n", vec!["R. Src/x.txt", "RM A.txt"]),
        // Written anew: to git another file.
        ("other\n", "other\n", vec!["A. A.txt", "D. a.txt", "R. Src/x.txt"]),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let open = Checkout::new(tmp.path());
        open.write("a.txt", text);
        open.write("src/x.txt", "x\n");
        open.commit("files");
        plain(&open.dir, &["mv", "a.txt", "A.txt"]);
        // git renames a folder to its own name in another case in two steps only.
        plain(&open.dir, &["mv", "src", "aside"]);
        plain(&open.dir, &["mv", "aside", "Src"]);
        open.write("A.txt", staged);
        plain(&open.dir, &["add", "A.txt"]);
        open.write("A.txt", then);
        let mut before = open.states();
        before.sort();
        assert_eq!(before, states);
        let done = open.git.discard(&open.at, &open.changes().entries).unwrap();
        assert_eq!((open.states(), &done.left), (Vec::new(), &vec![]), "{states:?}");
        assert_eq!((open.read("a.txt").as_str(), open.read("src/x.txt").as_str()), (text, "x\n"));
        assert_eq!(names(&open), ["a.txt"]);
        assert_eq!(stored(&open, &done.id, "files")[0], ("A.txt".into(), then.into()));
        let undone = open.git.undo_discard(&open.at, &done.id).unwrap();
        assert_eq!(undone.left, vec![]);
        let mut after = open.states();
        after.sort();
        assert_eq!((after, open.read("A.txt").as_str()), (before, then));
        assert_eq!(names(&open), ["A.txt"]);
    }
}

#[test]
fn what_was_staged_goes_too_and_is_staged_again_when_it_comes_back() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    for name in ["gone.txt", "kept.txt", "old.txt", "back.txt", "stays.txt"] {
        open.write(name, "1\n2\n3\n4\n5\n6\n");
    }
    open.write(".gitignore", "*.log\n");
    open.commit("files");
    plain(&open.dir, &["rm", "-q", "gone.txt"]);
    plain(&open.dir, &["rm", "-q", "--cached", "kept.txt"]);
    plain(&open.dir, &["mv", "old.txt", "new.txt"]);
    open.write("back.txt", "staged only\n");
    open.write("own.log", "made known\n");
    plain(&open.dir, &["add", "-f", "back.txt", "own.log"]);
    open.write("back.txt", "1\n2\n3\n4\n5\n6\n");
    open.write("a.txt", "not staged\n");
    let before = open.states();
    let done = open.git.discard(&open.at, &open.changes().entries).unwrap();
    assert_eq!(done.left, vec![]);
    assert_eq!(open.states(), Vec::<String>::new());
    assert!(open.has("gone.txt") && open.has("old.txt") && open.has("kept.txt"));
    assert!(!open.has("new.txt") && !open.has("own.log"), "an ignored one goes too");
    let undone = open.git.undo_discard(&open.at, &done.id).unwrap();
    assert_eq!(undone.left, vec![]);
    assert_eq!(open.states(), before);
    // Once more, with a commit in between: the files come back, their staging does not.
    let done = open.git.discard(&open.at, &open.changes().entries).unwrap();
    open.write("stays.txt", "other\n");
    open.commit("another");
    open.git.undo_discard(&open.at, &done.id).unwrap();
    assert_eq!(open.states(), [".M a.txt", ".D gone.txt", ".D old.txt", "?? new.txt"]);
}

#[test]
fn what_a_merge_staged_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    plain(&open.dir, &["switch", "-q", "-c", "side"]);
    open.write("side.txt", "s\n");
    open.commit("side");
    plain(&open.dir, &["switch", "-q", "main"]);
    open.write("main.txt", "m\n");
    open.commit("main");
    plain(&open.dir, &["merge", "-q", "--no-commit", "side"]);
    open.write("a.txt", "mine\n");
    let done = open.git.discard(&open.at, &open.changes().entries).unwrap();
    assert_eq!((done.files, done.left), (1, vec![left("side.txt", "it came with the merge")]));
    assert_eq!(open.states(), ["A. side.txt"]);
}

#[test]
fn what_is_not_as_it_was_shown_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    for name in ["dir/b.txt", "c.txt", "d.txt", "staged.txt"] {
        open.write(name, "old\n");
    }
    open.commit("files");
    for name in ["a.txt", "dir/b.txt", "c.txt", "d.txt", "new.txt"] {
        open.write(name, "changed\n");
    }
    open.write("staged.txt", "s\n");
    plain(&open.dir, &["add", "staged.txt"]);
    repo(&open.dir, "nested");
    let shown = open.changes().entries;
    assert!(shown.iter().any(|row| row.path == "nested/" && row.kind == EntryKind::Repository));
    // An agent stages one, deletes one, and puts a whole new folder and a file in the way of two.
    plain(&open.dir, &["add", "c.txt"]);
    fs::remove_file(open.dir.join("new.txt")).unwrap();
    fs::remove_file(open.dir.join("d.txt")).unwrap();
    open.write("d.txt/work.txt", "hours of it\n");
    fs::remove_dir_all(open.dir.join("dir")).unwrap();
    open.write("dir", "a file now\n");
    let done = open.git.discard(&open.at, &shown).unwrap();
    assert_eq!(done.files, 2);
    let mut stayed: Vec<_> = done.left.iter().map(|l| (l.path.as_str(), l.why.as_str())).collect();
    stayed.sort();
    let moved = "changed meanwhile";
    let own = "a repository of its own";
    let expected = [
        ("c.txt", moved),
        ("d.txt", moved),
        ("dir/b.txt", moved),
        ("nested/", own),
        ("new.txt", moved),
    ];
    assert_eq!(stayed, expected);
    assert_eq!(open.read("a.txt"), "a\n");
    assert_eq!(open.read("d.txt/work.txt"), "hours of it\n");
    assert_eq!(open.read("dir"), "a file now\n");

    // Shown as they are now, the two deleted files still have something in their way.
    let rows = open.rows(&["d.txt", "dir/b.txt"]);
    let refused = open.git.discard(&open.at, &rows).unwrap_err();
    assert_eq!(refused, "2 files: left as they are");
    let one = open.git.discard(&open.at, &rows[..1]).unwrap_err();
    assert_eq!(one, "d.txt: a folder stands in its place");
    let one = open.git.discard(&open.at, &rows[1..]).unwrap_err();
    assert_eq!(one, "b.txt: its folder is none any more");
    assert_eq!(open.read("d.txt/work.txt"), "hours of it\n");
    assert_eq!(open.read("dir"), "a file now\n");
}

/// What stays cannot be staged again: what went is gone all the same, and comes back.
#[test]
fn a_discard_stands_when_what_stays_cannot_be_staged_again() {
    let tmp = tempfile::tempdir().unwrap();
    let resets = AtomicUsize::new(0);
    let open = around(tmp.path(), move |verb, _, real| {
        // The first one unstages them.
        if verb == "reset" && resets.fetch_add(1, Ordering::SeqCst) > 0 {
            return Ok(Output { code: 128, stderr: "fatal: no\n".into(), ..Output::default() });
        }
        real()
    });
    open.write("b.txt", "old\n");
    open.commit("files");
    open.write("a.txt", "mine\n");
    open.write("b.txt", "mine\n");
    plain(&open.dir, &["add", "a.txt", "b.txt"]);
    fs::remove_file(open.dir.join("b.txt")).unwrap();
    open.write("b.txt/work.txt", "hours of it\n");
    let shown = open.rows(&["a.txt", "b.txt"]);
    let done = open.git.discard(&open.at, &shown).unwrap();
    assert_eq!((done.files, done.index_moved), (1, true));
    assert_eq!(done.left, [left("b.txt", "a folder stands in its place")]);
    assert_eq!(open.read("a.txt"), "a\n");
    assert_eq!(stored(&open, &done.id, "files"), [("a.txt".to_owned(), "mine\n".to_owned())]);
}

#[test]
fn an_undo_never_takes_the_place_of_what_was_written_since() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    open.write("b.txt", "b\n");
    open.write("gone.txt", "g\n");
    open.commit("files");
    open.write("a.txt", "mine\n");
    open.write("b.txt", "mine\n");
    open.write("new.txt", "mine\n");
    fs::remove_file(open.dir.join("gone.txt")).unwrap();
    let done = open.git.discard(&open.at, &open.changes().entries).unwrap();
    // As long as what git wrote, so only its time tells.
    std::thread::sleep(std::time::Duration::from_millis(20));
    open.write("a.txt", "A\n");
    open.write("new.txt", "the agent's\n");
    open.write("gone.txt", "G\n");
    let undone = open.git.undo_discard(&open.at, &done.id).unwrap();
    let since = "changed since";
    let stayed = vec![left("a.txt", since), left("gone.txt", since), left("new.txt", since)];
    let folder = store(&open).join(&done.id).join("files");
    assert_eq!(undone, Undone { files: 1, left: stayed, folder });
    assert_eq!((open.read("a.txt"), open.read("b.txt")), ("A\n".into(), "mine\n".into()));
    assert_eq!(
        (open.read("new.txt"), open.read("gone.txt")),
        ("the agent's\n".into(), "G\n".into())
    );
    // Their copies are kept, and what the undo itself replaced is too.
    let mine = |name: &str| (name.to_owned(), "mine\n".to_owned());
    assert_eq!(stored(&open, &done.id, "files"), [mine("a.txt"), mine("new.txt")]);
    assert_eq!(stored(&open, &done.id, "replaced"), [("b.txt".to_owned(), "b\n".to_owned())]);
    let kept = &open.git.discarded(&open.at)[0];
    assert_eq!((kept.files, &*kept.first), (3, "a.txt"));
    // Out of the way, they come back.
    fs::remove_file(open.dir.join("new.txt")).unwrap();
    fs::remove_file(open.dir.join("a.txt")).unwrap();
    assert_eq!(open.git.undo_discard(&open.at, &done.id).unwrap().files, 2);
    assert_eq!((open.read("a.txt"), open.read("new.txt")), ("mine\n".into(), "mine\n".into()));
}

#[cfg(windows)]
#[test]
fn a_file_another_program_holds_open_stays_and_the_others_go() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    open.write("b.txt", "b\n");
    open.commit("files");
    open.write("a.txt", "mine\n");
    open.write("b.txt", "mine\n");
    open.write("new.txt", "mine\n");
    // Readable for git, but neither to be moved nor to be deleted.
    const SHARE_READ: u32 = 1;
    let hold = |name: &str| {
        let file = open.dir.join(name);
        fs::OpenOptions::new().read(true).share_mode(SHARE_READ).open(file).unwrap()
    };
    let shown = open.changes().entries;
    let held = [hold("a.txt"), hold("new.txt")];
    let why = "open in another program";
    let done = open.git.discard(&open.at, &shown).unwrap();
    assert_eq!((done.files, &done.left), (1, &vec![left("a.txt", why), left("new.txt", why)]));
    assert_eq!(open.states(), [".M a.txt", "?? new.txt"]);
    assert_eq!((open.read("a.txt"), open.read("new.txt")), ("mine\n".into(), "mine\n".into()));
    let refused = open.git.discard(&open.at, &open.changes().entries);
    assert_eq!(refused, Err("2 files: open in another program".into()));
    assert_eq!(open.git.discarded(&open.at).len(), 1, "one that moved nothing is none");
    drop(held);

    // The same on the way back: the copy stays until it can.
    let held = hold("b.txt");
    let undone = open.git.undo_discard(&open.at, &done.id).unwrap();
    assert_eq!((undone.files, undone.left), (0, vec![left("b.txt", why)]));
    assert_eq!(open.read("b.txt"), "b\n");
    drop(held);
    assert_eq!(open.git.undo_discard(&open.at, &done.id).unwrap().files, 1);
    assert_eq!(open.read("b.txt"), "mine\n");
}

#[test]
fn when_git_cannot_write_everything_goes_back() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    open.write("b.bin", "b\n");
    open.write("c.txt", "c\n");
    open.write("gone.txt", "g\n");
    open.commit("files");
    for name in ["a.txt", "b.bin", "c.txt", "new.txt"] {
        open.write(name, "mine\n");
    }
    fs::remove_file(open.dir.join("gone.txt")).unwrap();
    let as_it_was = |open: &Checkout| {
        assert_eq!(
            open.states(),
            [".M a.txt", ".M b.bin", ".M c.txt", ".D gone.txt", "?? new.txt"]
        );
        for name in ["a.txt", "b.bin", "c.txt", "new.txt"] {
            assert_eq!(open.read(name), "mine\n", "{name}");
        }
        assert_eq!(open.git.discarded(&open.at), [], "nothing is left to undo");
    };
    let shown = open.changes().entries;

    // Another git is at work.
    let lock = open.at.git_dir.join("index.lock");
    fs::write(&lock, "").unwrap();
    assert_eq!(open.git.discard(&open.at, &shown), Err(GIT_OPEN.into()));
    assert!(lock.exists(), "a lock is never deleted");
    fs::remove_file(&lock).unwrap();
    as_it_was(&open);

    // A filter that cannot give the file, after git wrote the first one.
    plain(&open.dir, &["config", "filter.far.smudge", "false"]);
    plain(&open.dir, &["config", "filter.far.clean", "cat"]);
    plain(&open.dir, &["config", "filter.far.required", "true"]);
    let attributes = open.at.common_dir.join("info").join("attributes");
    fs::create_dir_all(attributes.parent().unwrap()).unwrap();
    fs::write(attributes, "*.bin filter=far\n").unwrap();
    let refused = open.git.discard(&open.at, &shown).unwrap_err();
    assert!(refused.contains("filter"), "{refused}");
    as_it_was(&open);

    // The store cannot be made: a file has its name.
    fs::remove_dir_all(store(&open)).unwrap();
    fs::write(store(&open), "").unwrap();
    let refused = open.git.discard(&open.at, &shown).unwrap_err();
    assert_eq!(refused, "Could not keep a copy, so nothing was discarded");
    as_it_was(&open);
}

#[test]
fn a_git_that_never_ended_leaves_no_half_file_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let open = around(tmp.path(), |verb, dir, real| {
        if verb != "checkout-index" {
            return real();
        }
        fs::write(dir.join("a.txt"), "hal").unwrap();
        Err(Failed::TimedOut)
    });
    open.write("a.txt", "mine\n");
    let refused = open.git.discard(&open.at, &open.changes().entries);
    assert_eq!(refused, Err("git did not finish".into()));
    assert_eq!((open.read("a.txt"), open.states()), ("mine\n".into(), vec![".M a.txt".into()]));
}

#[test]
fn what_somebody_writes_in_the_moment_between_is_not_touched() {
    // The old files are in the store, and git has not written yet: an agent makes a new file in the
    // place of the one, and a folder in the place of the other.
    let tmp = tempfile::tempdir().unwrap();
    let open = around(tmp.path(), |verb, dir, real| {
        if verb == "checkout-index" {
            assert!(!dir.join("a.txt").exists() && !dir.join("b.txt").exists());
            fs::write(dir.join("a.txt"), "the agent's\n").unwrap();
            fs::create_dir(dir.join("b.txt")).unwrap();
            fs::write(dir.join("b.txt").join("work.txt"), "hours of it\n").unwrap();
        }
        real()
    });
    open.write("b.txt", "b\n");
    open.write("c.txt", "c\n");
    open.commit("files");
    for name in ["a.txt", "b.txt", "c.txt"] {
        open.write(name, "mine\n");
    }
    let done = open.git.discard(&open.at, &open.changes().entries).unwrap();
    assert_eq!(done.files, 3);
    assert_eq!(open.read("a.txt"), "the agent's\n");
    assert_eq!(open.read("b.txt/work.txt"), "hours of it\n");
    assert_eq!(open.read("c.txt"), "c\n");
    let undone = open.git.undo_discard(&open.at, &done.id).unwrap();
    let stayed = [left("a.txt", "changed since"), left("b.txt", "a folder stands in its place")];
    assert_eq!((undone.files, undone.left), (1, stayed.to_vec()));
    assert_eq!(open.read("a.txt"), "the agent's\n");
    let mine = |name: &str| (name.to_owned(), "mine\n".to_owned());
    assert_eq!(stored(&open, &done.id, "files"), [mine("a.txt"), mine("b.txt")]);
}

#[test]
fn an_app_that_ends_in_the_middle_can_undo_it_after_its_next_start() {
    let tmp = tempfile::tempdir().unwrap();
    // It ends when the files are in the store, once before git wrote its versions, once after.
    for (n, writes) in [false, true].into_iter().enumerate() {
        let parent = tmp.path().join(n.to_string());
        fs::create_dir(&parent).unwrap();
        let open = around(&parent, move |verb, _, real| {
            if verb != "checkout-index" {
                return real();
            }
            if writes {
                real().unwrap();
            }
            panic!("the app ends here");
        });
        open.write("a.txt", "mine\n");
        open.write("new.txt", "mine\n");
        let shown = open.changes().entries;
        let ended = catch_unwind(AssertUnwindSafe(|| open.git.discard(&open.at, &shown)));
        assert!(ended.is_err());
        assert_eq!((open.has("a.txt"), open.has("new.txt")), (writes, false));

        let next = Checkout::at(&open.dir, Box::new(run_git));
        let kept = next.git.discarded(&next.at);
        assert_eq!((kept.len(), kept[0].files), (1, 2));
        let undone = next.git.undo_discard(&next.at, &kept[0].id).unwrap();
        assert_eq!(next.read("new.txt"), "mine\n");
        if writes {
            // Whose version stands there nobody wrote down, so it stays; the copy does too.
            assert_eq!(undone.left, [left("a.txt", "changed since")]);
            assert_eq!(next.read("a.txt"), "a\n");
            assert_eq!(fs::read_to_string(undone.folder.join("a.txt")).unwrap(), "mine\n");
        } else {
            assert_eq!((undone.files, next.read("a.txt")), (2, "mine\n".into()));
        }
    }
}

/// A link to the folder `to`: a symbolic one, on Windows a junction, which needs no right.
fn link_folder(to: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).unwrap();
    #[cfg(windows)]
    {
        let [at, to] = [at, to].map(|path| path.to_str().unwrap().replace('/', "\\"));
        let args = ["/C", "mklink", "/J", &at, &to];
        let out = std::process::Command::new("cmd").args(args).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    assert!(fs::symlink_metadata(at).unwrap().file_type().is_symlink());
}

#[test]
fn nothing_is_moved_through_a_link() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    open.write("dir/b.txt", "b\n");
    open.commit("files");
    let outside = tmp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    open.write("dir/b.txt", "mine\n");
    open.write("dir/new.txt", "mine\n");
    let done = open.git.discard(&open.at, &open.changes().entries).unwrap();
    assert_eq!(done.files, 2);
    // The folder becomes a link to elsewhere: the undo does not write there.
    fs::remove_dir_all(open.dir.join("dir")).unwrap();
    link_folder(&outside, &open.dir.join("dir"));
    let undone = open.git.undo_discard(&open.at, &done.id).unwrap();
    let why = "its folder is none any more";
    assert_eq!(undone.left, [left("dir/b.txt", why), left("dir/new.txt", why)]);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    // Nor does a discard take a file from there.
    fs::write(outside.join("b.txt"), "theirs\n").unwrap();
    let rows: Vec<_> =
        open.changes().entries.into_iter().filter(|e| e.path == "dir/b.txt").collect();
    assert!(open.git.discard(&open.at, &rows).is_err());
    assert_eq!(fs::read_to_string(outside.join("b.txt")).unwrap(), "theirs\n");
    // A store that is a link is not one the app made.
    fs::remove_dir_all(store(&open)).unwrap();
    link_folder(&outside, &store(&open));
    open.write("a.txt", "mine\n");
    let refused = open.git.discard(&open.at, &open.rows(&["a.txt"])).unwrap_err();
    assert_eq!(refused, "Could not keep a copy, so nothing was discarded");
    assert_eq!(open.read("a.txt"), "mine\n");
    assert_eq!(open.git.discarded(&open.at), []);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn a_link_goes_and_comes_back_as_the_link_it_is() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    symlink("a.txt", open.dir.join("link")).unwrap();
    open.commit("a link");
    fs::write(tmp.path().join("outside.txt"), "theirs\n").unwrap();
    fs::remove_file(open.dir.join("link")).unwrap();
    symlink(tmp.path().join("outside.txt"), open.dir.join("link")).unwrap();
    symlink("no such file", open.dir.join("new")).unwrap();
    // A file that became a link.
    fs::remove_file(open.dir.join("a.txt")).unwrap();
    symlink(tmp.path().join("outside.txt"), open.dir.join("a.txt")).unwrap();
    let to = |name: &str| fs::read_link(open.dir.join(name)).ok();
    let before = [to("link"), to("new"), to("a.txt")];
    let done = open.git.discard(&open.at, &open.changes().entries).unwrap();
    assert_eq!(done.files, 3);
    assert_eq!([to("link"), to("new"), to("a.txt")], [Some("a.txt".into()), None, None]);
    assert_eq!(open.read("a.txt"), "a\n");
    assert_eq!(open.git.undo_discard(&open.at, &done.id).unwrap().files, 3);
    assert_eq!([to("link"), to("new"), to("a.txt")], before);
    assert_eq!(fs::read_to_string(tmp.path().join("outside.txt")).unwrap(), "theirs\n");
}

#[cfg(target_os = "linux")]
#[test]
fn a_worktree_on_another_disk_keeps_and_gets_its_files_the_same() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let tmp = tempfile::tempdir().unwrap();
    let Ok(far) = tempfile::tempdir_in("/dev/shm") else { return };
    if fs::metadata(tmp.path()).unwrap().dev() == fs::metadata(far.path()).unwrap().dev() {
        return;
    }
    let open = Checkout::new(tmp.path());
    let feat = far.path().join("feat");
    plain(&open.dir, &["worktree", "add", "-q", "-b", "feat", feat.to_str().unwrap()]);
    let feat = Checkout::at(&real(&feat), Box::new(run_git));
    feat.write("a.txt", "mine\n");
    feat.write("dir/run.sh", "mine\n");
    fs::set_permissions(feat.dir.join("dir/run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink("a.txt", feat.dir.join("link")).unwrap();
    let before = feat.states();
    let done = feat.git.discard(&feat.at, &feat.changes().entries).unwrap();
    assert_eq!((done.files, done.left), (3, vec![]));
    assert_eq!((feat.states(), feat.read("a.txt")), (vec![], "a\n".into()));
    let names = |folder: &Path| {
        let mut names: Vec<_> =
            fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        names
    };
    assert_eq!(names(&feat.dir), [".git", "a.txt", "dir"], "nothing lies about");
    let undone = feat.git.undo_discard(&feat.at, &done.id).unwrap();
    assert_eq!((undone.files, undone.left), (3, vec![]));
    assert_eq!((feat.states(), feat.read("a.txt")), (before, "mine\n".into()));
    let mode = fs::metadata(feat.dir.join("dir/run.sh")).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    assert_eq!(fs::read_link(feat.dir.join("link")).unwrap(), Path::new("a.txt"));
    assert_eq!(names(&feat.dir), [".git", "a.txt", "dir", "link"]);
}

#[test]
fn a_worktree_has_its_own_discards_in_the_store_they_share() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    plain(&open.dir, &["worktree", "add", "-q", "-b", "feat", "../feat"]);
    let feat = Checkout::at(&real(&tmp.path().join("feat")), Box::new(run_git));
    assert_eq!(spelled(&feat.at.common_dir), spelled(&open.at.common_dir));
    open.write("a.txt", "main's\n");
    feat.write("a.txt", "feat's\n");
    let ours = open.git.discard(&open.at, &open.changes().entries).unwrap();
    let theirs = feat.git.discard(&feat.at, &feat.changes().entries).unwrap();
    assert!(!feat.at.git_dir.join("trunkr-discarded").exists());
    let ids = |open: &Checkout| -> Vec<String> {
        open.git.discarded(&open.at).into_iter().map(|kept| kept.id).collect()
    };
    assert_eq!((ids(&open), ids(&feat)), (vec![ours.id], vec![theirs.id.clone()]));
    // Never into another checkout than its own.
    let refused = open.git.undo_discard(&open.at, &theirs.id);
    assert_eq!(refused, Err("These files are not kept any more".into()));
    assert_eq!(feat.git.undo_discard(&feat.at, &theirs.id).unwrap().files, 1);
    assert_eq!((open.read("a.txt"), feat.read("a.txt")), ("a\n".into(), "feat's\n".into()));
    // git itself does not mind the store.
    assert_eq!(plain(&open.dir, &["fsck"]), "");
    for id in ["..", "", "1/..", "x"] {
        assert!(open.git.undo_discard(&open.at, id).is_err(), "{id}");
    }
}

#[test]
fn odd_names_and_long_paths_go_and_come_back() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    // Past the 260 characters Windows used to stop at.
    let long = format!("{}/deep.txt", ["a folder with a long name"; 10].join("/"));
    let odd = ["-x", "[a].txt", "a b.txt", "\u{fc}ml\u{e4}ut.txt", long.as_str()];
    let unix = ["*.txt", ":(top)x", "line\nbreak"];
    let names: Vec<&str> = odd.into_iter().chain(unix.into_iter().filter(|_| cfg!(unix))).collect();
    // Half of them known to git, the others new.
    for name in names.iter().step_by(2) {
        write_long(&open.dir.join(name), "old\n");
    }
    plain(&open.dir, &["config", "core.longpaths", "true"]);
    open.commit("files");
    for name in &names {
        write_long(&open.dir.join(name), "mine\n");
    }
    let shown = open.git.changes(&open.at, &Watch::default()).unwrap().entries;
    assert_eq!(shown.len(), names.len(), "{shown:?}");
    let done = open.git.discard(&open.at, &shown).unwrap();
    assert_eq!((done.files, done.left), (names.len(), vec![]));
    assert_eq!(open.states(), Vec::<String>::new());
    assert_eq!(open.git.undo_discard(&open.at, &done.id).unwrap().files, names.len());
    for name in &names {
        assert_eq!(open.read(name), "mine\n", "{name}");
    }
}

fn write_long(file: &Path, text: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}
