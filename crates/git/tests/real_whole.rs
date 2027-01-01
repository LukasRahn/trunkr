//! All a branch changed, against a real git.

mod common;

use common::{Checkout, plain};
use trunkr_core::diff_lines::DiffKind;
use trunkr_git::diff::Side;
use trunkr_git::run::Watch;
use trunkr_git::whole::{Base, WholeFile, WholeFiles};

fn watch() -> Watch {
    Watch::default()
}

/// `src/a.rs M +1 -1`, and `+` with each line that is added, `-` with each that is gone.
fn told(open: &Checkout, whole: &WholeFiles) -> Vec<String> {
    let read = open.git.read_all(&open.at, &whole.files, &watch());
    let one = |(file, read): (&WholeFile, Option<Result<trunkr_git::whole::Read, String>>)| {
        let (added, removed) = file.lines.flatten().unwrap_or_default();
        let from = file.from().map(|from| format!(" from {from}")).unwrap_or_default();
        let diff = read.expect("it is small").expect("it reads").diff;
        let changed = |kind| matches!(kind, DiffKind::Add | DiffKind::Del);
        let lines: Vec<&str> =
            diff.rows.iter().filter(|row| changed(row.kind)).map(|row| &*row.text).collect();
        let lines = diff.note.map_or_else(|| lines.join(" "), str::to_owned);
        let (path, letter) = (&file.entry.path, file.entry.index);
        format!("{letter} {path}{from} {added} {removed}: {lines}")
    };
    whole.files.iter().zip(read).map(one).collect()
}

fn since(open: &Checkout) -> (Base, WholeFiles) {
    let changes = open.changes();
    let branch = changes.status.branch.clone();
    let base = open.git.base_of(&open.at, branch.as_deref(), None).unwrap().unwrap();
    let whole = open.git.files_since(&open.at, &base.from, &changes, &watch()).unwrap();
    (base, whole)
}

/// WHEN a branch has commits, changes that are not committed and new files, THEN all of them are told
/// as one, each file once and by its path.
#[test]
fn all_that_a_branch_changed_is_told_as_one() {
    let folder = tempfile::tempdir().unwrap();
    let open = Checkout::new(folder.path());
    let long = (0..30).map(|n| format!("line {n}\n")).collect::<String>();
    open.write("moved.txt", &long);
    open.write("gone.txt", "gone\n");
    open.write("x.png", [0, 1, 2]);
    open.commit("before");
    let from = plain(&open.dir, &["rev-parse", "HEAD"]);
    // On the branch everybody's work goes to there is nothing of its own.
    let at = &open.at;
    assert_eq!(open.git.base_of(at, Some("main"), None).unwrap(), None);
    assert_eq!(open.git.base_of(at, None, None).unwrap(), None);

    plain(&open.dir, &["switch", "-qc", "feat"]);
    open.write("a.txt", "b\n");
    // Windows takes no quotes in a name.
    let odd = if cfg!(windows) { "\u{fc} x.txt" } else { "\u{fc} \"x\".txt" };
    open.write(odd, "odd\n");
    open.commit("one");
    plain(&open.dir, &["mv", "moved.txt", "new.txt"]);
    plain(&open.dir, &["rm", "-q", "gone.txt"]);
    open.write("x.png", [0, 1, 3]);
    open.commit("two");
    // The same file once more, one that is staged and one git does not know.
    open.write("a.txt", "b\nc\n");
    open.write("new.txt", long.replace("line 3\n", "line three\n"));
    open.write("staged.txt", "s\n");
    plain(&open.dir, &["add", "staged.txt"]);
    open.write("b/new.txt", "n\n");
    // What is new on the other branch is not this one's.
    plain(&open.dir, &["branch", "-f", "main", &from]);

    let (base, whole) = since(&open);
    assert_eq!(base, Base { name: "main".into(), from: from.clone() });
    let want = [
        "M a.txt 2 1: -a +b +c",
        "? b/new.txt 1 0: +n",
        "D gone.txt 0 1: -gone",
        "R new.txt from moved.txt 1 1: -line 3 +line three",
        "A staged.txt 1 0: +s",
        "M x.png 0 0: Binary file",
        &format!("A {odd} 1 0: +odd"),
    ];
    assert_eq!(told(&open, &whole), want);
    assert!(!whole.more);
    assert_eq!(whole.files[0].side, Side::Since(from));
}

/// WHEN what is not committed gets committed, THEN each file is still the one that was looked at; WHEN
/// it changes once more, THEN it is not.
#[test]
fn a_file_stays_the_one_that_was_looked_at() {
    let folder = tempfile::tempdir().unwrap();
    let open = Checkout::new(folder.path());
    plain(&open.dir, &["switch", "-qc", "feat"]);
    open.write("a.txt", "a\nb\n");
    open.write("new.txt", "n\n");
    open.write("new.bin", [0, 9]);
    let seals = || -> Vec<(String, u64)> {
        let (_, whole) = since(&open);
        let read = open.git.read_all(&open.at, &whole.files, &watch());
        let seal = |(file, read): (&WholeFile, Option<Result<_, _>>)| {
            let read: trunkr_git::whole::Read = read.unwrap().unwrap();
            (file.entry.path.clone(), read.seal)
        };
        whole.files.iter().zip(read).map(seal).collect()
    };
    let before = seals();
    assert_eq!(before.len(), 3);
    open.commit("all");
    assert_eq!(seals(), before);
    open.write("a.txt", "a\nc\n");
    open.write("new.bin", [0, 8]);
    let changed: Vec<bool> = seals().iter().zip(&before).map(|(now, was)| now != was).collect();
    assert_eq!(changed, [true, true, false]);
}

/// WHEN a file is large, THEN it is not read with the others, and is once it is asked for.
#[test]
fn a_large_file_is_read_when_it_is_asked_for() {
    let folder = tempfile::tempdir().unwrap();
    let open = Checkout::new(folder.path());
    plain(&open.dir, &["switch", "-qc", "feat"]);
    open.write("a.txt", "b\n");
    open.write("large.txt", "x\n".repeat(5_000));
    open.commit("one");
    let (_, whole) = since(&open);
    let read = open.git.read_all(&open.at, &whole.files, &watch());
    assert_eq!(read.iter().map(Option::is_some).collect::<Vec<_>>(), [true, false]);
    let one = open.git.read_one(&open.at, &whole.files[1], &watch()).unwrap();
    assert_eq!(one.diff.rows.len(), 5_001);
    // All lines of the other one, around what changed.
    let file = &whole.files[0];
    let all = open.git.file_in_full(&open.at, &file.side, "a.txt", None, &watch()).unwrap();
    assert_eq!(all.len(), 3);
}

/// WHEN something is put aside, THEN its files can be read: what was changed, staged and new.
#[test]
fn what_is_put_aside_can_be_read() {
    let folder = tempfile::tempdir().unwrap();
    let open = Checkout::new(folder.path());
    open.write("a.txt", "b\n");
    open.write("staged.txt", "s\n");
    plain(&open.dir, &["add", "staged.txt"]);
    open.write("new.txt", "n\n");
    let stash = open.git.stash(&open.at, &open.changes()).unwrap().unwrap();
    let whole = open.git.files_aside(&open.at, &stash, &watch()).unwrap();
    assert_eq!(
        told(&open, &whole),
        ["M a.txt 1 1: -a +b", "A new.txt 1 0: +n", "A staged.txt 1 0: +s"]
    );
    // Without a new file there is no commit for one.
    open.write("a.txt", "c\n");
    let stash = open.git.stash(&open.at, &open.changes()).unwrap().unwrap();
    let whole = open.git.files_aside(&open.at, &stash, &watch()).unwrap();
    assert_eq!(told(&open, &whole), ["M a.txt 1 1: -a +c"]);
}
