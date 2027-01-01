//! A folder's files and a text in them, against a real git.

mod common;

use std::fs;

use common::{Checkout, filter, path, plain, repo, service, spelled, trap};
use trunkr_core::text_find::{Found, Needle};
use trunkr_git::run::Watch;
use trunkr_git::search::IGNORED;

fn files(main: &Checkout, folder: &str) -> Vec<String> {
    let mut of = main.git.files(&main.at, folder, &Watch::default()).unwrap().paths;
    of.sort();
    of
}

/// Each line as `path:number:text`.
fn hits(found: &Found) -> Vec<String> {
    let of = |file: &trunkr_core::text_find::InFile| {
        let row = |line: &trunkr_core::text_find::Line| {
            format!("{}:{}:{}", file.path, line.number, line.text)
        };
        file.lines.iter().map(row).collect::<Vec<_>>()
    };
    let mut all: Vec<String> = found.files.iter().flat_map(of).collect();
    all.sort();
    all
}

fn search(main: &Checkout, folder: &str, text: &str, case: bool) -> Vec<String> {
    let needle = Needle::new(text, case).unwrap();
    hits(&main.git.search(&main.at, folder, &needle, &Watch::default()).unwrap())
}

#[test]
fn the_files_are_what_git_keeps_and_what_is_new() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    main.write(".gitignore", "out/\n");
    main.write("src/seats/hold.ts", "hold(seats)\n");
    main.write("src/Größe.ts", "größe\n");
    main.write("src/old.ts", "old\n");
    main.commit("seats");
    fs::remove_file(main.dir.join("src/old.ts")).unwrap();
    main.write("src/new.ts", "new\n");
    main.write("out/built.js", "hold\n");
    // A repository of its own in this one is one row, and no file.
    let inner = main.dir.join("src/inner");
    fs::create_dir(&inner).unwrap();
    plain(&inner, &["init", "-q"]);
    fs::write(inner.join("own.ts"), "hold\n").unwrap();
    let root = path(&main.dir);
    let all = [".gitignore", "a.txt", "src/Größe.ts", "src/new.ts", "src/seats/hold.ts"];
    assert_eq!(files(&main, root), all);
    // A folder's own: from there, and no other's.
    let src = spelled(&main.dir.join("src"));
    assert_eq!(files(&main, &src), ["Größe.ts", "new.ts", "seats/hold.ts"]);
    assert_eq!(search(&main, &src, "HOLD", false), ["seats/hold.ts:1:hold(seats)"]);
}

/// Whoever asks for a folder git ignores gets no empty list for an answer.
#[test]
fn a_folder_that_is_ignored_is_not_git_s_to_list() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    main.write(".gitignore", "scratch/\n");
    main.write("scratch/deep/draft.md", "zebra\n");
    main.write("scratch/kept.md", "zebra\n");
    main.write("src/a.ts", "a\n");
    main.commit("one");
    let needle = Needle::new("zebra", false).unwrap();
    let asked = |folder: &str| {
        let folder = spelled(&main.dir.join(folder));
        let files = main.git.files(&main.at, &folder, &Watch::default()).map(|of| of.paths);
        let found = main.git.search(&main.at, &folder, &needle, &Watch::default());
        (files, found.map(|found| found.files.len()))
    };
    let ignored = (Err(IGNORED.into()), Err(IGNORED.into()));
    assert_eq!((asked("scratch"), asked("scratch/deep")), (ignored.clone(), ignored.clone()));
    assert_eq!(asked("src"), (Ok(vec!["a.ts".into()]), Ok(0)));
    // Also where git keeps a file of it.
    plain(&main.dir, &["add", "-f", "scratch/kept.md"]);
    main.commit("kept");
    assert_eq!(asked("scratch"), ignored);
}

#[test]
fn the_files_have_no_link_and_one_in_conflict_once() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    // As a commit has a link, also where this disk makes none.
    let to = main.dir.join("to");
    fs::write(&to, "a.txt").unwrap();
    let hash = plain(&main.dir, &["hash-object", "-w", "to"]);
    fs::remove_file(&to).unwrap();
    let link = format!("120000,{hash},link");
    plain(&main.dir, &["update-index", "--add", "--cacheinfo", &link]);
    plain(&main.dir, &["commit", "-qm", "link"]);
    plain(&main.dir, &["checkout", "-qb", "other"]);
    main.write("a.txt", "theirs\n");
    main.commit("theirs");
    plain(&main.dir, &["checkout", "-q", "main"]);
    main.write("a.txt", "ours\n");
    main.commit("ours");
    plain(&main.dir, &["merge", "other"]);
    assert!(main.read("a.txt").contains("<<<<<<<"), "{}", main.read("a.txt"));
    assert_eq!(files(&main, path(&main.dir)), ["a.txt"]);
    let root = path(&main.dir);
    assert_eq!(search(&main, root, "ours", false), ["a.txt:2:ours"]);
}

/// What is typed is no pattern and no option, and what a line holds cannot be taken for a path.
#[test]
fn a_text_is_found_as_it_is_written() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    main.write("a.txt", "a.c\nabc\n--help me\n\tFit: Über\n");
    main.write("b 1.txt", "  a.c\r\n");
    main.write("bin.dat", b"a.c\0a.c\n");
    main.commit("texts");
    let root = path(&main.dir);
    assert_eq!(search(&main, root, "a.c", false), ["a.txt:1:a.c", "b 1.txt:1:a.c"]);
    assert_eq!(search(&main, root, "--help", false), ["a.txt:3:--help me"]);
    assert_eq!(search(&main, root, "fit: über", false), ["a.txt:4:Fit: Über"]);
    assert!(search(&main, root, "fit", true).is_empty());
    assert_eq!(search(&main, root, "Fit", true), ["a.txt:4:Fit: Über"]);
    assert!(search(&main, root, "nowhere at all", false).is_empty());
}

/// More than anyone reads of one file is not carried over, and it says so.
#[test]
fn one_file_does_not_fill_the_search() {
    let tmp = tempfile::tempdir().unwrap();
    let main = Checkout::new(tmp.path());
    main.write("many.txt", "hold\n".repeat(1000));
    main.write("other.txt", "hold\n");
    main.commit("many");
    let needle = Needle::new("hold", false).unwrap();
    let found = main.git.search(&main.at, path(&main.dir), &needle, &Watch::default()).unwrap();
    let of: Vec<_> = found.files.iter().map(|f| (f.path.as_str(), f.lines.len(), f.more)).collect();
    assert_eq!(of, [("many.txt", 200, true), ("other.txt", 1, false)]);
    assert!(!found.cut);
}

/// Neither runs in a repository nobody vouched for, and what a trusted one's settings name is not
/// run by a search.
#[test]
fn a_search_runs_nothing_of_the_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "app");
    let other = service(&[&dir]);
    let at = other.repo_at(path(&dir)).unwrap();
    let git = service(&[]);
    let needle = Needle::new("aa", false).unwrap();
    assert!(git.files(&at, path(&dir), &Watch::default()).is_err());
    assert!(git.search(&at, path(&dir), &needle, &Watch::default()).is_err());

    let marker = tmp.path().join("ran");
    plain(&dir, &["config", "filter.evil.clean", &filter(&marker)]);
    plain(&dir, &["config", "diff.evil.textconv", &filter(&marker)]);
    trap(&dir, &marker);
    fs::write(dir.join(".gitattributes"), "* filter=evil diff=evil\n").unwrap();
    let main = Checkout { git: other, at, dir };
    assert_eq!(files(&main, path(&main.dir)), [".gitattributes", "a.txt"]);
    assert_eq!(search(&main, path(&main.dir), "evil", false).len(), 1);
    assert!(!marker.exists());
}
