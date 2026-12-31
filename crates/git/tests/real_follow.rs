//! Worktrees that are behind the branch everybody's work goes to, and those that change the same lines,
//! against a real git.

mod common;

use std::path::Path;

use common::{Checkout, new_worktree, plain, spelled};
use trunkr_git::clash::Clash;
use trunkr_git::follow::{Fit, Took, Trunk};
use trunkr_git::run::{Watch, run_git};
use trunkr_git::service::Git;

const LINES: [&str; 12] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12"];

/// The twelve lines, some of them as `new` says.
fn lines(new: &[(usize, &str)]) -> String {
    let mut lines = LINES.map(str::to_owned);
    new.iter().for_each(|(at, text)| lines[at - 1] = (*text).to_owned());
    lines.join("\n") + "\n"
}

/// A repository with the file "list.txt" of twelve lines.
fn listed(tmp: &Path) -> Checkout {
    let main = Checkout::new(tmp);
    main.write("list.txt", lines(&[]));
    main.commit("list");
    main
}

/// A worktree of `main` on the new branch `name`.
fn beside(main: &Checkout, name: &str) -> Checkout {
    let new = new_worktree(&main.git, &main.at.root, name);
    Checkout::at(Path::new(&new.path), Box::new(run_git))
}

fn trunk(main: &Checkout) -> Trunk {
    main.git.trunk(&main.at.root).unwrap().unwrap()
}

/// How each of `folders` stands, those that are behind.
fn behind(main: &Checkout, folders: &[&Checkout]) -> Vec<(String, u32, Fit)> {
    let asked: Vec<String> = folders.iter().map(|it| it.at.root.clone()).collect();
    let found = main.git.who_is_behind(&main.at.root, &trunk(main), &asked, &Watch::default());
    let name = |folder: &str| folder.rsplit(['/', '\\']).next().unwrap().to_owned();
    found.unwrap().into_iter().map(|it| (name(&it.folder), it.behind, it.fit)).collect()
}

#[test]
fn the_trunk_is_the_one_that_has_more() {
    let tmp = tempfile::tempdir().unwrap();
    let main = listed(tmp.path());
    let first = trunk(&main);
    assert_eq!((first.name.as_str(), first.full.as_str()), ("main", "refs/heads/main"));
    let far = tmp.path().join("far.git");
    plain(tmp.path(), &["init", "-q", "--bare", "-b", "main", far.to_str().unwrap()]);
    plain(&main.dir, &["remote", "add", "origin", far.to_str().unwrap()]);
    main.write("more.txt", "more\n");
    main.commit("more");
    plain(&main.dir, &["push", "-q", "origin", "main"]);
    plain(&main.dir, &["fetch", "-q", "origin"]);
    plain(&main.dir, &["reset", "-q", "--hard", "HEAD~1"]);
    let there = trunk(&main);
    assert_eq!(there.full, "refs/remotes/origin/main");
    assert_eq!(main.git.new_in(&main.at.root, &there, &first.tip), Ok(1));
    assert_eq!(main.git.new_in(&main.at.root, &first, &there.tip), Ok(0), "it went back");
    // Both have commits of their own: the one here is worked on.
    main.write("own.txt", "own\n");
    main.commit("own");
    assert_eq!(trunk(&main).full, "refs/heads/main");
    // The remote says what it is called.
    plain(&main.dir, &["branch", "-m", "main", "trunk"]);
    plain(&main.dir, &["push", "-q", "origin", "trunk"]);
    plain(&main.dir, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/trunk"]);
    assert_eq!(trunk(&main).name, "trunk");

    let none = Checkout::new(&{
        let other = tmp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        other
    });
    plain(&none.dir, &["branch", "-m", "main", "work"]);
    assert_eq!(none.git.trunk(&none.at.root), Ok(None));
}

/// Who can take in what is new, who would clash, and who has it open; and none that is through.
#[test]
fn each_worktree_says_whether_it_can_follow() {
    let tmp = tempfile::tempdir().unwrap();
    let main = listed(tmp.path());
    let names = ["fresh", "far", "same", "open", "merged", "squashed", "amid"];
    let [fresh, far, same, open, merged, squashed, amid] = names.map(|name| beside(&main, name));
    far.write("list.txt", lines(&[(12, "twelve")]));
    far.commit("far");
    same.write("list.txt", lines(&[(2, "TWO")]));
    same.commit("same");
    open.write("list.txt", lines(&[(12, "typed")]));
    merged.write("merged.txt", "m\n");
    merged.commit("merged");
    squashed.write("squashed.txt", "s\n");
    squashed.commit("squashed");
    amid.write("list.txt", lines(&[(2, "zwei")]));
    amid.commit("amid");
    let all = [&main, &fresh, &far, &same, &open, &merged, &squashed, &amid];
    assert_eq!(behind(&main, &all), [], "main has nothing new");

    plain(&main.dir, &["merge", "-q", "--no-ff", "-m", "in", "merged"]);
    plain(&main.dir, &["merge", "-q", "--squash", "squashed"]);
    main.commit("squashed (#1)");
    main.write("list.txt", lines(&[(2, "two")]));
    main.commit("two");
    plain(&amid.dir, &["merge", "main"]);
    let clash = Fit::Clash(vec!["list.txt".into()]);
    let typed = Fit::Open(vec!["list.txt".into()]);
    let want =
        [("fresh", 4, Fit::Fits), ("far", 4, Fit::Fits), ("same", 4, clash), ("open", 4, typed)];
    let want = want.map(|(name, behind, fit)| (name.to_owned(), behind, fit));
    assert_eq!(behind(&main, &all), want);
}

#[test]
fn a_worktree_follows_and_goes_back() {
    let tmp = tempfile::tempdir().unwrap();
    let main = listed(tmp.path());
    let [fresh, far, same] = ["fresh", "far", "same"].map(|name| beside(&main, name));
    far.write("list.txt", lines(&[(12, "twelve")]));
    far.commit("far");
    same.write("list.txt", lines(&[(2, "TWO")]));
    same.commit("same");
    main.write("list.txt", lines(&[(2, "two")]));
    main.commit("two");
    let (git, root, to) = (&main.git, &main.at.root, trunk(&main));
    let bring = |it: &Checkout, stays| git.bring_in(root, &it.at.root, &to, stays);

    // Something that is not committed stays, and comes along on the way back.
    far.write("notes.txt", "mine\n");
    let Ok(Took::Done(Some(moved))) = bring(&far, false) else { panic!("it did not follow") };
    assert_eq!(far.read("list.txt"), lines(&[(2, "two"), (12, "twelve")]));
    assert_eq!(plain(&far.dir, &["log", "-1", "--format=%s"]), "Merge branch 'main' into far");
    assert_eq!(bring(&far, false), Ok(Took::Done(None)), "nothing new is left");
    git.back(root, &far.at.root, &moved).unwrap();
    assert_eq!(plain(&far.dir, &["rev-parse", "HEAD"]), moved.was);
    assert!(far.read("list.txt") == lines(&[(12, "twelve")]) && far.has("notes.txt"));

    let Ok(Took::Done(Some(moved))) = bring(&fresh, false) else { panic!("it did not follow") };
    assert_eq!(moved.now, to.tip);
    // It still never had a commit of its own, so it goes on following.
    main.write("later.txt", "later\n");
    main.commit("later");
    assert_eq!(behind(&main, &[&fresh]), [("fresh".to_owned(), 1, Fit::Fits)]);
    fresh.write("own.txt", "own\n");
    fresh.commit("own");
    assert_eq!(git.back(root, &fresh.at.root, &moved), Err("There are new commits".into()));
    assert!(fresh.has("own.txt"));

    // A clash leaves all as it was, or stays for the user to resolve.
    let files = Ok(Took::Clash(vec!["list.txt".into()]));
    let before = plain(&same.dir, &["rev-parse", "HEAD"]);
    assert_eq!(bring(&same, false), files);
    assert_eq!(same.states(), Vec::<String>::new());
    assert_eq!(
        (same.read("list.txt"), plain(&same.dir, &["rev-parse", "HEAD"])),
        (lines(&[(2, "TWO")]), before)
    );
    assert_eq!(bring(&same, true), files);
    assert_eq!(same.states(), ["A. later.txt", "UU list.txt"]);
    assert_eq!(bring(&same, true), Err("Finish the merge first".into()));
}

/// One that goes on from the other's commits changes the same files, and still takes nothing from it.
#[test]
fn a_worktree_on_top_of_another_does_not_clash_with_it() {
    let tmp = tempfile::tempdir().unwrap();
    let main = listed(tmp.path());
    let below = beside(&main, "below");
    below.write("list.txt", lines(&[(2, "two")]));
    below.write("own.txt", "own\n");
    below.commit("below");
    let top = beside(&main, "top");
    plain(&top.dir, &["reset", "-q", "--hard", "below"]);
    let all = [&main, &below, &top];
    top.write("list.txt", lines(&[(2, "two and more")]));
    top.write("own.txt", "own\nmore\n");
    top.commit("top");
    assert_eq!(clashing(&main, &all), Vec::<String>::new());
    // Both go on from there.
    below.write("list.txt", lines(&[(2, "TWO")]));
    assert_eq!(clashing(&main, &all), ["below+top list.txt: line 2 / line 2"]);
}

/// Which of `all` clash, by their folders' names, and in which lines.
fn clashing(main: &Checkout, all: &[&Checkout]) -> Vec<String> {
    let folders: Vec<String> = all.iter().map(|it| it.at.root.clone()).collect();
    let git: &Git = &main.git;
    let found = git.clashes(&main.at.root, &trunk(main), &folders, &Watch::default()).unwrap();
    let name = |folder: &str| folder.rsplit(['/', '\\']).next().unwrap().to_owned();
    let of = |Clash { sides: (a, b), files }: Clash| {
        let files = files.iter().map(|file| {
            let places = file.places.iter().map(|(a, b)| format!("{} / {}", a.says(), b.says()));
            format!("{}: {}", file.path, places.collect::<Vec<_>>().join(", "))
        });
        format!("{}+{} {}", name(&a), name(&b), files.collect::<Vec<_>>().join("; "))
    };
    found.into_iter().map(of).collect()
}

/// What two of them have in the same lines, committed or not; and nothing where git would merge it.
#[test]
fn worktrees_that_change_the_same_lines_clash() {
    let tmp = tempfile::tempdir().unwrap();
    let main = listed(tmp.path());
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|name| beside(&main, name));
    let all = [&main, &a, &b, &c, &d];
    assert_eq!(clashing(&main, &all), Vec::<String>::new());
    a.write("list.txt", lines(&[(2, "two"), (6, "six")]));
    a.commit("a");
    b.write("list.txt", lines(&[(7, "seven"), (12, "twelve")]));
    c.write("list.txt", lines(&[(4, "four"), (10, "ten")]));
    assert_eq!(clashing(&main, &all), ["a+b list.txt: line 6 / line 7"]);
    // The same change is none.
    d.write("list.txt", lines(&[(10, "ten")]));
    assert_eq!(clashing(&main, &all), ["a+b list.txt: line 6 / line 7"]);
    // Files that git does not know yet are compared whole, and what a program writes is nobody's.
    for (at, text) in [(&c, "c\n"), (&d, "d\n")] {
        at.write("new.txt", text);
        at.write("Cargo.lock", text);
    }
    let both = ["a+b list.txt: line 6 / line 7", "c+d new.txt: "];
    assert_eq!(clashing(&main, &all), both);
    // The work in the project's own folder counts too, and what was taken in does not any more.
    main.write("new.txt", "main\n");
    d.write("new.txt", "c\n");
    let three = ["app+c new.txt: ", "app+d new.txt: ", "a+b list.txt: line 6 / line 7"];
    assert_eq!(clashing(&main, &all), three);
    std::fs::remove_file(main.dir.join("new.txt")).unwrap();
    plain(&main.dir, &["merge", "-q", "--squash", "a"]);
    main.commit("a (#1)");
    assert_eq!(clashing(&main, &all), Vec::<String>::new());
    assert_ne!(spelled(&main.dir), "");
}
