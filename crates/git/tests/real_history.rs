//! The history against a real git: what it lists for each scope, its order, the lanes it makes and
//! what one commit says and changed.

mod common;

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{Checkout, path, plain, real};
use trunkr_git::changes::EntryKind;
use trunkr_git::graph::{Graph, Oid};
use trunkr_git::history::{Commit, NoPage, Page, Part, Scope, refs_stamp};
use trunkr_git::run::{Failed, Watch, run_git};

const ALL: Part = Part { skip: 0, count: 100, by_date: false };

fn oid(hex: &str) -> Oid {
    Oid::parse(hex).unwrap_or_else(|| panic!("not an id: {hex}"))
}

/// The history as the History part reads it.
fn read(app: &Checkout, scope: Scope, part: Part) -> Page {
    let watch = Watch::default();
    let head = Oid::parse(&plain(&app.dir, &["rev-parse", "HEAD"]));
    let refs = app.git.refs(&app.at, head, &watch).unwrap();
    app.git.commits(&app.at, &refs.tips(scope), part, &watch).unwrap()
}

fn subjects(commits: &[Commit]) -> Vec<&str> {
    commits.iter().map(|commit| commit.subject.as_str()).collect()
}

/// A merged branch, one that is not, one of a remote that no local branch follows, and a tag.
fn grown(app: &Checkout) {
    let git = |args: &[&str]| plain(&app.dir, args);
    git(&["checkout", "-qb", "feat"]);
    app.write("feat.txt", "1\n");
    app.commit("feat 1");
    git(&["checkout", "-q", "main"]);
    app.write("main.txt", "1\n");
    app.commit("main 1");
    git(&["merge", "-q", "--no-ff", "-m", "Merge feat", "feat"]);
    git(&["checkout", "-qb", "open"]);
    app.write("open.txt", "1\n");
    app.commit("open 1");
    git(&["checkout", "-qb", "theirs", "main"]);
    app.write("theirs.txt", "1\n");
    let theirs = app.commit("theirs 1");
    git(&["update-ref", "refs/remotes/origin/theirs", &theirs]);
    git(&["checkout", "-q", "main"]);
    git(&["branch", "-qD", "theirs"]);
    git(&["tag", "-a", "-m", "the first", "v1", "main"]);
}

#[test]
fn each_scope_lists_what_can_be_reached_and_the_lanes_end() {
    let tmp = tempfile::tempdir().unwrap();
    let app = Checkout::new(tmp.path());
    grown(&app);
    let here = read(&app, Scope::Here, ALL);
    let mut said = subjects(&here.commits);
    assert_eq!((said[0], said[3], here.more), ("Merge feat", "first", false));
    said.sort_unstable();
    assert_eq!(said, ["Merge feat", "feat 1", "first", "main 1"]);
    assert_eq!(here.commits[0].parents.len(), 2);
    assert_eq!(here.commits[0].author, "t");
    assert!(here.commits[0].when > 1_700_000_000);

    let local = read(&app, Scope::Local, ALL).commits;
    assert!(subjects(&local).contains(&"open 1") && !subjects(&local).contains(&"theirs 1"));
    let all = read(&app, Scope::Everything, ALL).commits;
    assert!(subjects(&all).contains(&"theirs 1") && all.len() == 6);

    // In pages it is the same, and the last one is the last.
    let part = |skip| Part { skip, count: 2, ..ALL };
    let pages: Vec<Page> =
        [0, 2, 4, 6].map(|skip| read(&app, Scope::Everything, part(skip))).into();
    assert_eq!(pages.iter().map(|page| page.more).collect::<Vec<_>>(), [true, true, true, false]);
    assert_eq!(pages.into_iter().flat_map(|page| page.commits).collect::<Vec<_>>(), all);

    // No line leads to a commit that is not there, and none is left over.
    let head = here.commits[0].id;
    let mut graph = Graph::new(Some(head), false);
    let rows: Vec<_> = all.iter().map(|commit| graph.push(commit.id, &commit.parents)).collect();
    let at = all.iter().position(|commit| commit.id == head).unwrap();
    assert_eq!((rows[at].column, rows[at].colour, rows[at].merge), (0, 0, true));
    let last = rows.last().unwrap();
    assert_eq!((last.column, last.edges.iter().all(|edge| edge.to == 0)), (0, true));
}

#[test]
fn a_commit_says_its_message_and_its_files() {
    let tmp = tempfile::tempdir().unwrap();
    let app = Checkout::new(tmp.path());
    let watch = Watch::default();
    let first = oid(&plain(&app.dir, &["rev-parse", "HEAD"]));
    let root = app.git.details(&app.at, first, None, &watch).unwrap();
    assert_eq!((root.message.as_str(), root.files.len()), ("first", 1));
    assert_eq!((root.files[0].entry.index, root.files[0].lines), ('A', Some(Some((1, 0)))));

    app.write("long.txt", "a\nb\nc\nd\ne\nf\ng\nh\n");
    app.write("Grüße\u{20ac}.txt", "x\n");
    app.write("bin.dat", [0, 1, 2]);
    let before = oid(&app.commit("Add two\n\nBecause of\n\n- this\n"));
    app.write("long.txt", "");
    std::fs::remove_file(app.dir.join("long.txt")).unwrap();
    app.write("sub/longer.txt", "a\nb\nc\nd\ne\nf\ng\nh\ni\n");
    app.write("bin.dat", [0, 1, 3]);
    std::fs::remove_file(app.dir.join("a.txt")).unwrap();
    let id = oid(&app.commit("Move one\nto a folder\n\nThe rest"));

    let found = app.git.details(&app.at, before, Some(first), &watch).unwrap();
    assert_eq!(found.message, "Add two\n\nBecause of\n\n- this");
    assert!(found.files.iter().any(|file| file.entry.path == "Grüße\u{20ac}.txt"));
    let found = app.git.details(&app.at, id, Some(before), &watch).unwrap();
    let said: Vec<_> = found
        .files
        .iter()
        .map(|file| (file.entry.index, &*file.entry.path, file.entry.from.as_deref(), file.lines))
        .collect();
    let want = [
        ('D', "a.txt", None, Some(Some((0, 1)))),
        ('M', "bin.dat", None, Some(None)),
        ('R', "sub/longer.txt", Some("long.txt"), Some(Some((1, 0)))),
    ];
    assert_eq!(said, want);
    assert!(!found.more && found.files.iter().all(|file| file.entry.kind == EntryKind::File));
    assert_eq!(app.git.message(&app.at, id, &watch).unwrap(), "Move one\nto a folder\n\nThe rest");
}

#[test]
fn a_branch_is_made_at_a_commit_and_nothing_else_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let app = Checkout::new(tmp.path());
    let first = plain(&app.dir, &["rev-parse", "HEAD"]);
    app.write("b.txt", "b\n");
    app.commit("second");
    app.write("b.txt", "changed\n");
    app.git.branch_at(&app.at, "from/first", oid(&first)).unwrap();
    assert_eq!(plain(&app.dir, &["rev-parse", "from/first"]), first);
    assert_eq!(plain(&app.dir, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert_eq!(app.read("b.txt"), "changed\n");
    let again = app.git.branch_at(&app.at, "from/first", oid(&first)).unwrap_err();
    assert!(again.contains("already exists"), "{again}");
}

#[test]
fn a_ref_that_moved_in_any_worktree_shows_on_the_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let app = Checkout::new(tmp.path());
    let other = real(tmp.path()).join("other");
    plain(&app.dir, &["worktree", "add", "-q", "-b", "feat/deep/other", path(&other)]);
    let mut last = refs_stamp(&app.at);
    assert_eq!(refs_stamp(&app.at), last);
    let mut moved = |what: &str, args: &[&str]| {
        // A file system may count time in steps.
        std::thread::sleep(std::time::Duration::from_millis(30));
        plain(&other, args);
        let now = refs_stamp(&app.at);
        assert_ne!(now, last, "{what}");
        last = now;
    };
    moved("a commit in another worktree", &["commit", "-q", "--allow-empty", "-m", "x"]);
    moved("a tag", &["tag", "v1"]);
    moved("all of them in one file", &["pack-refs", "--all"]);
    moved("a commit after that", &["commit", "-q", "--allow-empty", "-m", "y"]);
    moved("a new branch", &["branch", "gone"]);
    moved("a branch that went", &["branch", "-qD", "gone"]);
}

/// A repository where ordering by lines takes too long is read by date from then on, from the top.
#[test]
fn a_history_that_takes_too_long_comes_by_date() {
    let tmp = tempfile::tempdir().unwrap();
    let app = Checkout::new(tmp.path());
    grown(&app);
    let asked = std::sync::Arc::new((AtomicUsize::new(0), Mutex::new(Vec::new())));
    let seen = asked.clone();
    let slow = Checkout::at(
        &app.dir,
        Box::new(move |call| {
            if call.args.contains(&"--topo-order") {
                seen.0.fetch_add(1, Ordering::Relaxed);
                return Err(Failed::TimedOut);
            }
            if call.args.contains(&"log") {
                seen.1.lock().unwrap().push(call.args[call.args.len() - 2..].join(" "));
            }
            run_git(call)
        }),
    );
    let page = read(&slow, Scope::Here, Part { skip: 2, count: 2, by_date: false });
    assert_eq!(page.part, Part { skip: 0, count: 4, by_date: true });
    assert_eq!((page.commits.len(), page.commits[0].subject.as_str()), (4, "Merge feat"));
    read(&slow, Scope::Here, page.part);
    assert_eq!(asked.0.load(Ordering::Relaxed), 1, "not tried again");
    assert_eq!(asked.1.lock().unwrap()[0], "--skip=0 --max-count=4");

    // A commit that is gone is told apart from everything else.
    let gone = app.git.commits(&app.at, &[oid(&"1".repeat(40))], ALL, &Watch::default());
    assert_eq!(gone, Err(NoPage::Gone));
}

#[test]
fn a_repository_without_a_commit_has_no_history() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(tmp.path()).join("new");
    std::fs::create_dir(&dir).unwrap();
    plain(&dir, &["init", "-q"]);
    let app = Checkout::at(&dir, Box::new(run_git));
    let refs = app.git.refs(&app.at, None, &Watch::default()).unwrap();
    assert_eq!(refs.tips(Scope::Everything), []);
    let page = app.git.commits(&app.at, &[], ALL, &Watch::default()).unwrap();
    assert!(page.commits.is_empty() && !page.more);
}

#[test]
fn a_commit_s_page_is_at_the_remote_that_has_it() {
    let tmp = tempfile::tempdir().unwrap();
    let app = Checkout::new(tmp.path());
    let first = plain(&app.dir, &["rev-parse", "HEAD"]);
    let git = |args: &[&str]| plain(&app.dir, args);
    git(&["remote", "add", "near", path(tmp.path())]);
    assert_eq!(app.git.github_remotes(&app.at), Ok(Vec::new()));
    git(&["remote", "add", "fork", "git@github.com:me/app.git"]);
    git(&["remote", "add", "origin", "https://github.com/jane/app"]);
    let remotes = app.git.github_remotes(&app.at).unwrap();
    let page = |id: &str| app.git.commit_page(&app.at, &remotes, oid(id));
    assert_eq!(page(&first), Err("Not on GitHub yet. Push it first".into()));
    git(&["update-ref", "refs/remotes/fork/x", &first]);
    assert_eq!(page(&first), Ok(format!("https://github.com/me/app/commit/{first}")));
    app.write("b.txt", "b\n");
    let second = app.commit("second");
    git(&["update-ref", "refs/remotes/origin/main", &second]);
    assert_eq!(page(&first), Ok(format!("https://github.com/jane/app/commit/{first}")));
}
