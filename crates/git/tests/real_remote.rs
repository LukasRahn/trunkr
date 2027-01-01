//! Fetch, pull, push and stash against a real git, and the way out of a merge and a rebase. Every
//! remote is a bare repository in the test's own folder: nothing goes over a network.

use std::fs;
use std::path::{Path, PathBuf};

use trunkr_git::changes::Entry;
use trunkr_git::operation::{self, Choice, Go, Kind, Operation, Resolved};
use trunkr_git::remote::{Apart, Ended, Overwrites, Pulled, Pushed, Standing, Step, There};
use trunkr_git::run::{Watch, run_git};
use trunkr_git::service::NewBranch;
use trunkr_git::stash::Back;
use trunkr_git::ticks::Ticks;

mod common;
use common::{Checkout, filter, path, plain, real, repo, service, spelled, trap};

/// A bare repository with one commit on `main`, and a checkout of it.
struct Pair {
    tmp: tempfile::TempDir,
    server: PathBuf,
    here: Checkout,
}

impl Pair {
    fn new() -> Pair {
        let tmp = tempfile::tempdir().unwrap();
        let first = repo(tmp.path(), "first");
        plain(tmp.path(), &["clone", "-q", "--bare", path(&first), "server.git"]);
        let server = real(&tmp.path().join("server.git"));
        let here = clone(tmp.path(), &server, "here");
        Pair { tmp, server, here }
    }

    /// Somebody else's checkout of the same repository.
    fn other(&self) -> Checkout {
        clone(self.tmp.path(), &self.server, "other")
    }

    fn at_server(&self, branch: &str) -> String {
        plain(&self.server, &["rev-parse", &format!("refs/heads/{branch}")])
    }
}

fn clone(parent: &Path, server: &Path, name: &str) -> Checkout {
    plain(parent, &["-c", "core.autocrlf=false", "clone", "-q", path(server), name]);
    Checkout::at(&real(&parent.join(name)), Box::new(run_git))
}

/// Where the branch checked out stands.
fn stands(here: &Checkout) -> Standing {
    let branch = here.changes().status.branch;
    here.git.standing(&here.at, branch.as_deref()).unwrap()
}

fn push(here: &Checkout) -> Result<Pushed, String> {
    let at = stands(here);
    let (branch, to) = (at.branch.clone().unwrap(), at.target.clone().unwrap());
    here.git.push(&here.at, &branch, &to, at.set_upstream, &Watch::default())
}

fn fetch(here: &Checkout) {
    let at = stands(here);
    here.git.fetch(&here.at, at.fetch_from(), &Watch::default()).unwrap();
}

fn pull(here: &Checkout) -> Result<Pulled, String> {
    fetch(here);
    let at = stands(here);
    here.git.pull(&here.at, at.branch.as_ref().unwrap(), &at.pull_from().unwrap().full)
}

/// A junction `name` in `dir` that leads to the folder `to`.
#[cfg(windows)]
fn junction(dir: &Path, name: &str, to: &Path) {
    let mut make = std::process::Command::new("cmd");
    let made = make.args(["/C", "mklink", "/J", name, path(to)]).current_dir(dir).output();
    assert!(made.unwrap().status.success());
}

fn head(here: &Checkout) -> String {
    plain(&here.dir, &["rev-parse", "HEAD"])
}

fn open(here: &Checkout) -> Option<Operation> {
    here.git.operation(&here.at).unwrap()
}

fn row(here: &Checkout, path: &str) -> Entry {
    here.rows(&[path]).remove(0)
}

fn resolve(here: &Checkout, path: &str, choice: Choice) -> Result<Resolved, String> {
    here.git.resolve(&here.at, &row(here, path), choice, false)
}

#[test]
fn a_new_branch_is_published_under_its_own_name_and_then_only_pushed() {
    let pair = Pair::new();
    let here = &pair.here;
    // Made from the remote's main, which it follows until then.
    plain(&here.dir, &["checkout", "-q", "-b", "feat/x", "--track", "origin/main"]);
    let at = stands(here);
    assert_eq!((at.next_step(), at.fresh), (None, true), "nothing of its own to publish yet");
    here.write("a.txt", "mine\n");
    let mine = here.commit("mine");
    let at = stands(here);
    let to = at.target.clone().unwrap();
    assert_eq!(
        (at.next_step(), to.shown(), at.set_upstream, at.unpublished),
        (Some(Step::Publish), "origin/feat/x", true, 1)
    );
    let main = pair.at_server("main");
    assert_eq!(push(here), Ok(Pushed::Sent));
    assert_eq!((pair.at_server("feat/x"), pair.at_server("main")), (mine, main));
    let at = stands(here);
    assert_eq!((at.next_step(), at.removed, at.unpublished), (None, false, 0));
    assert_eq!(at.upstream.as_ref().unwrap().shown(), "origin/feat/x");
    assert_eq!(push(here), Ok(Pushed::UpToDate));
    here.write("a.txt", "more\n");
    here.commit("more");
    assert_eq!(stands(here).next_step(), Some(Step::Push(1)));
    // Taken in there and deleted: nobody is asked to publish it again.
    plain(&pair.server, &["update-ref", "-d", "refs/heads/feat/x"]);
    fetch(here);
    let at = stands(here);
    assert_eq!((at.next_step(), at.removed), (None, true));
}

/// The names of the refs below `at` of the repository `dir`.
fn refs(dir: &Path, at: &str) -> Vec<String> {
    let all = plain(dir, &["for-each-ref", "--format=%(refname:short)", at]);
    all.lines().map(str::to_owned).collect()
}

/// In a worktree of a `git clone --mirror` the remote's branches are the local ones: no fetch deletes
/// those that only exist here, nor puts one back to where the remote has it.
#[test]
fn a_fetch_in_a_mirror_keeps_the_branches_made_here() {
    let tmp = tempfile::tempdir().unwrap();
    let first = repo(tmp.path(), "first");
    plain(tmp.path(), &["clone", "-q", "--mirror", path(&first), "app.git"]);
    let mirror = real(&tmp.path().join("app.git"));
    plain(&mirror, &["worktree", "add", "-q", "-b", "feature", "../wt", "main"]);
    plain(&mirror, &["branch", "idle", "main"]);
    plain(&mirror, &["tag", "mine"]);
    let here = Checkout::at(&real(&tmp.path().join("wt")), Box::new(run_git));
    here.write("mine.txt", "mine\n");
    here.commit("not pushed");
    here.write("mine.txt", "put aside\n");
    here.git.stash(&here.at, &here.changes()).unwrap();
    let before = refs(&mirror, "refs");
    assert_eq!(refs(&mirror, "refs/heads"), ["feature", "idle", "main"]);
    let why = Err("A fetch would overwrite local branches here".to_owned());
    let watch = Watch::default();
    assert_eq!(here.git.fetch_quietly(&here.at, "origin", &watch), why);
    assert_eq!(refs(&mirror, "refs"), before);
    assert_eq!(here.git.fetch(&here.at, Some("origin"), &watch), why);
    assert_eq!(here.git.fetch(&here.at, None, &watch), why);
    assert_eq!(refs(&mirror, "refs"), before);
    assert_eq!(here.git.stashes(&here.at).unwrap().len(), 1);
}

/// A remote that also has a place outside `refs/remotes/` is asked only for what belongs there, and
/// what is only here stays.
#[test]
fn a_fetch_writes_only_what_is_known_of_the_remote() {
    let pair = Pair::new();
    let (here, other) = (&pair.here, pair.other());
    for name in ["dev", "gone"] {
        plain(&other.dir, &["push", "-q", "origin", &format!("main:refs/heads/{name}")]);
    }
    fetch(here);
    plain(&here.dir, &["checkout", "-q", "-b", "dev", "origin/dev"]);
    here.write("mine.txt", "mine\n");
    let mine = here.commit("mine");
    plain(&here.dir, &["checkout", "-q", "main"]);
    plain(&here.dir, &["tag", "mine"]);
    for spec in ["+refs/heads/*:refs/heads/*", "+refs/tags/*:refs/tags/*"] {
        plain(&here.dir, &["config", "--add", "remote.origin.fetch", spec]);
    }
    let news = |text: &str| {
        plain(&other.dir, &["checkout", "-q", "-B", "dev", "origin/dev"]);
        other.write("theirs.txt", text);
        let id = other.commit(text);
        plain(&other.dir, &["push", "-q", "origin", "dev"]);
        id
    };
    let at = |name: &str| plain(&here.dir, &["rev-parse", name]);
    let quietly = || here.git.fetch_quietly(&here.at, "origin", &Watch::default()).unwrap();
    let all = || here.git.fetch(&here.at, None, &Watch::default()).unwrap();
    let ways: [(&str, &dyn Fn()); 3] =
        [("quietly", &quietly), ("one", &|| fetch(here)), ("all", &all)];
    for (way, fetched) in ways {
        plain(&other.dir, &["push", "-q", "origin", "main:refs/heads/gone"]);
        let theirs = news(way);
        fetched();
        let now = (at("refs/heads/dev"), at("refs/remotes/origin/dev"));
        assert_eq!(now, (mine.clone(), theirs), "{way}");
        // What is gone there goes from what is known of it.
        plain(&here.dir, &["rev-parse", "--verify", "-q", "refs/remotes/origin/gone"]);
        plain(&other.dir, &["push", "-q", "origin", ":refs/heads/gone"]);
        fetched();
        let known = refs(&here.dir, "refs/remotes");
        assert!(!known.contains(&"origin/gone".to_owned()), "{way}: {known:?}");
    }
    // A worktree that starts from the remote's branch has that one fetched first.
    let theirs = news("three\n");
    let branches = here.git.branches(&here.at.root).unwrap().all;
    let base = branches.iter().find(|it| it.full == "refs/remotes/origin/dev").unwrap();
    let new = NewBranch::From { name: "next", base };
    let made = here.git.add_worktree(&here.at.root, &new, &Watch::default()).unwrap();
    assert_eq!((made.note, at("refs/heads/next")), (None, theirs.clone()));
    assert_eq!((at("refs/heads/dev"), at("refs/remotes/origin/dev")), (mine, theirs));
    assert_eq!(refs(&here.dir, "refs/tags"), ["mine"]);
}

/// Settings that have a fetch tidy up the tags too are for the user's own.
#[test]
fn a_fetch_keeps_the_tags_made_here() {
    let pair = Pair::new();
    let here = &pair.here;
    plain(&here.dir, &["tag", "mine"]);
    for key in ["fetch.pruneTags", "remote.origin.pruneTags"] {
        plain(&here.dir, &["config", key, "true"]);
        here.git.fetch_quietly(&here.at, "origin", &Watch::default()).unwrap();
        fetch(here);
        here.git.fetch(&here.at, None, &Watch::default()).unwrap();
        assert_eq!(refs(&here.dir, "refs/tags"), ["mine"], "{key}");
    }
}

#[test]
fn the_branch_of_an_empty_repository_is_published() {
    let tmp = tempfile::tempdir().unwrap();
    plain(tmp.path(), &["-c", "init.defaultBranch=main", "init", "-q", "--bare", "server.git"]);
    let here = clone(tmp.path(), &tmp.path().join("server.git"), "here");
    let at = stands(&here);
    assert_eq!((at.branch.as_ref(), at.next_step(), at.has_remote()), (None, None, true));
    here.write("a.txt", "a\n");
    here.commit("first");
    let at = stands(&here);
    assert_eq!((at.next_step(), at.removed), (Some(Step::Publish), false));
    assert_eq!(push(&here), Ok(Pushed::Sent));
    assert_eq!(stands(&here).next_step(), None);
}

#[test]
fn what_is_pushed_from_a_clone_of_one_branch_is_followed_too() {
    let pair = Pair::new();
    let address = format!("file:///{}", spelled(&pair.server).trim_start_matches('/'));
    plain(pair.tmp.path(), &["clone", "-q", "--depth=1", &address, "small"]);
    let small = Checkout::at(&real(&pair.tmp.path().join("small")), Box::new(run_git));
    plain(&small.dir, &["checkout", "-q", "-b", "x"]);
    small.write("a.txt", "x\n");
    small.commit("x");
    assert_eq!(stands(&small).next_step(), Some(Step::Publish));
    assert_eq!(push(&small), Ok(Pushed::Sent));
    assert_eq!(stands(&small).next_step(), None);
    small.write("a.txt", "y\n");
    small.commit("y");
    assert_eq!(stands(&small).next_step(), Some(Step::Push(1)));
}

#[test]
fn settings_that_push_a_branch_to_the_one_it_follows_do_not_reach_main() {
    let pair = Pair::new();
    let here = &pair.here;
    plain(&here.dir, &["config", "push.default", "upstream"]);
    plain(&here.dir, &["checkout", "-q", "-b", "x", "--track", "origin/main"]);
    let at = stands(here);
    assert_eq!(at.target.as_ref().unwrap().shown(), "origin/x");
    assert!(at.set_upstream);
    plain(&here.dir, &["checkout", "-q", "main"]);
    assert_eq!(stands(here).target.unwrap().shown(), "origin/main");
}

#[test]
fn a_branch_that_takes_from_one_remote_and_goes_to_another_keeps_doing_so() {
    let pair = Pair::new();
    let here = &pair.here;
    plain(pair.tmp.path(), &["clone", "-q", "--bare", path(&pair.server), "fork.git"]);
    let fork = real(&pair.tmp.path().join("fork.git"));
    plain(&here.dir, &["remote", "add", "fork", path(&fork)]);
    plain(&here.dir, &["config", "remote.pushDefault", "fork"]);
    plain(&here.dir, &["checkout", "-q", "-b", "x", "--track", "origin/main"]);
    here.write("a.txt", "x\n");
    let mine = here.commit("x");
    let at = stands(here);
    assert_eq!((at.target.as_ref().unwrap().shown(), at.set_upstream), ("fork/x", false));
    assert_eq!(push(here), Ok(Pushed::Sent));
    assert_eq!(plain(&fork, &["rev-parse", "refs/heads/x"]), mine);
    let at = stands(here);
    assert_eq!((at.next_step(), at.fetch_from()), (None, Some("origin")));
    assert_eq!(at.upstream.unwrap().shown(), "origin/main");
}

#[test]
fn both_sides_with_commits_are_told_apart_merged_and_pushed() {
    let pair = Pair::new();
    let (here, other) = (&pair.here, pair.other());
    other.write("theirs.txt", "t\n");
    other.commit("theirs");
    push(&other).unwrap();
    // Not known here yet: the push is refused, and nothing forced.
    here.write("mine.txt", "m\n");
    here.commit("mine");
    let theirs = pair.at_server("main");
    assert_eq!(push(here), Err("The remote has new commits. Pull first".into()));
    assert_eq!(pair.at_server("main"), theirs);
    let before = head(here);
    let apart = Apart { ahead: 1, behind: 1 };
    assert_eq!(pull(here), Ok(Pulled::Apart(apart)));
    assert_eq!((head(here), open(here)), (before, None), "a pull never merges by itself");
    assert_eq!(stands(here).next_step(), Some(Step::Sync(apart)));
    assert_eq!(here.git.merge(&here.at, "main", "refs/remotes/origin/main"), Ok(Ended::Done));
    assert!(here.has("theirs.txt") && here.has("mine.txt"));
    // As after `git merge origin/main`: everybody reads that.
    let message = plain(&here.dir, &["log", "-1", "--format=%B"]);
    assert_eq!(message.trim(), "Merge remote-tracking branch 'origin/main'");
    assert_eq!(push(here), Ok(Pushed::Sent));
    // The other one has nothing of its own: that comes in as it is.
    assert_eq!(pull(&other), Ok(Pulled::New(2)));
    assert_eq!(pull(&other), Ok(Pulled::UpToDate));
    // An agent switched while the fetch ran: nothing lands on its branch.
    let moved = other.git.pull(&other.at, "another", "refs/remotes/origin/main").unwrap_err();
    assert_eq!(moved, "The branch moved on. Look again");
    // A file that is not committed is never written over.
    here.write("mine.txt", "more\n");
    here.commit("more");
    push(here).unwrap();
    other.write("mine.txt", "not yet committed\n");
    assert_eq!(pull(&other), Err("Commit your changes or put them aside first".into()));
    assert_eq!(other.read("mine.txt"), "not yet committed\n");
}

#[test]
fn a_forced_push_takes_away_what_was_shown_and_nothing_newer() {
    let pair = Pair::new();
    let (here, other) = (&pair.here, pair.other());
    let watch = Watch::default();
    plain(&here.dir, &["checkout", "-q", "-b", "x"]);
    here.write("a.txt", "one\n");
    here.commit("one");
    push(here).unwrap();
    plain(&here.dir, &["commit", "-q", "--amend", "-m", "one, better"]);
    let force = |shown: &Overwrites| {
        let at = stands(here);
        here.git.force_push(&here.at, "x", at.target.as_ref().unwrap(), false, shown, &watch)
    };
    let shown = |here: &Checkout| {
        here.git.overwrites(&here.at, "x", stands(here).target.as_ref().unwrap(), &watch).unwrap()
    };
    let first = shown(here);
    assert_eq!((first.commits, &first.subjects[..]), (1, &["one".to_owned()][..]));
    // Somebody pushes on top meanwhile, and it is not even fetched here.
    fetch(&other);
    plain(&other.dir, &["checkout", "-q", "x"]);
    other.write("b.txt", "b\n");
    other.commit("theirs");
    push(&other).unwrap();
    let theirs = pair.at_server("x");
    assert_eq!(force(&first), Err("The remote moved since. Look again".into()));
    fetch(here);
    assert_eq!(force(&first), Err("The remote moved since. Look again".into()));
    assert_eq!(pair.at_server("x"), theirs);
    // Asked again, with what it takes away now.
    let now = shown(here);
    assert_eq!((now.commits, &now.subjects[..]), (2, &["theirs".into(), "one".to_owned()][..]));
    // An agent throws the branch's own work away while the question is open.
    let mine = head(here);
    plain(&here.dir, &["reset", "-q", "--hard", "origin/main"]);
    assert_eq!(force(&now), Err("The branch moved on. Look again".into()));
    assert_eq!(pair.at_server("x"), theirs);
    plain(&here.dir, &["reset", "-q", "--hard", &mine]);
    assert_eq!(force(&now), Ok(Pushed::Sent));
    assert_eq!(pair.at_server("x"), head(here));
    // Never on the branch everybody works on.
    plain(&here.dir, &["checkout", "-q", "main"]);
    let main = stands(here).target.unwrap();
    let no = here.git.overwrites(&here.at, "main", &main, &watch).unwrap_err();
    assert_eq!(no, "Not on the default branch. Use a terminal");
    assert!(here.git.force_push(&here.at, "main", &main, false, &now, &watch).is_err());
}

/// A remote that was added by hand never said which branch is its default: it is asked.
#[test]
fn nothing_is_forced_onto_a_default_branch_of_any_name() {
    let pair = Pair::new();
    let here = &pair.here;
    let watch = Watch::default();
    for name in ["develop", "main"] {
        plain(&here.dir, &["branch", "-f", name, "origin/main"]);
        plain(&here.dir, &["push", "-q", "-u", "origin", name]);
    }
    plain(&pair.server, &["symbolic-ref", "HEAD", "refs/heads/develop"]);
    plain(&here.dir, &["remote", "set-head", "origin", "--delete"]);
    let ask = |branch: &str| {
        let there = There { apart: Some(Apart::default()), ..There::new("origin", branch) };
        here.git.overwrites(&here.at, branch, &there, &watch)
    };
    assert_eq!(ask("develop"), Err("Not on the default branch. Use a terminal".into()));
    assert!(ask("main").is_ok(), "it is a branch like any other here");
    // Without an answer nothing is taken away.
    plain(&here.dir, &["remote", "set-url", "origin", "gone.git"]);
    assert_eq!(ask("main"), Err("The remote was not found".into()));
}

#[test]
fn a_refusal_says_why_and_not_where() {
    let pair = Pair::new();
    let here = &pair.here;
    here.write("a.txt", "x\n");
    here.commit("x");
    let hook = |folder: &Path, name: &str, says: &str| {
        let file = folder.join("hooks").join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, format!("#!/bin/sh\necho '{says}' >&2\nexit 1\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        file
    };
    hook(&pair.server, "pre-receive", "no pushes on Fridays");
    assert_eq!(push(here), Err("Refused by the server: no pushes on Fridays".into()));
    let mine = hook(&here.dir.join(".git"), "pre-push", "the tests are red");
    assert_eq!(push(here), Err("the tests are red".into()));
    fs::remove_file(mine).unwrap();
    plain(&here.dir, &["remote", "set-url", "origin", path(&pair.tmp.path().join("gone.git"))]);
    assert_eq!(push(here), Err("The remote was not found".into()));
}

/// A checkout on `x`, whose one commit and the one of `main` change `a.txt` both. `gone.txt` is
/// changed on `x` and deleted on `main`.
fn two_ways(parent: &Path) -> Checkout {
    let here = Checkout::new(parent);
    here.write("gone.txt", "g\n");
    here.commit("second");
    plain(&here.dir, &["branch", "x"]);
    here.write("a.txt", "main\n");
    fs::remove_file(here.dir.join("gone.txt")).unwrap();
    here.commit("on main");
    plain(&here.dir, &["checkout", "-q", "x"]);
    here.write("a.txt", "x\n");
    here.write("gone.txt", "g, changed\n");
    here.commit("on x");
    here
}

#[test]
fn a_merge_is_resolved_side_by_side_and_committed() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &two_ways(tmp.path());
    assert_eq!(here.git.merge(&here.at, "x", "refs/heads/main"), Ok(Ended::Stopped(None)));
    assert_eq!(open(here).unwrap().kind, Kind::Merge);
    assert_eq!(here.states(), ["UU a.txt", "UD gone.txt"]);
    // The marks are still there: that needs a second word.
    assert_eq!(operation::first_mark(&here.at.root, "a.txt"), Some(1));
    assert!(here.read("a.txt").ends_with(">>>>>>> main\n"), "{}", here.read("a.txt"));
    assert_eq!(resolve(here, "a.txt", Choice::AsItIs), Ok(Resolved::MarksLeft));
    assert_eq!(here.states(), ["UU a.txt", "UD gone.txt"]);
    let shown = row(here, "a.txt");
    here.write("a.txt", "half resolved by hand\n");
    assert_eq!(resolve(here, "a.txt", Choice::Theirs), Ok(Resolved::Done));
    assert_eq!(here.read("a.txt"), "main\n");
    // What was done by hand until then is kept, and comes back.
    let kept = here.git.discarded(&here.at);
    assert_eq!((kept.len(), kept[0].first.as_str()), (1, "a.txt"));
    here.git.undo_discard(&here.at, &kept[0].id).unwrap();
    assert_eq!(here.read("a.txt"), "half resolved by hand\n");
    let again = here.git.resolve(&here.at, &shown, Choice::Ours, true).unwrap_err();
    assert_eq!(again, "This file changed. Look again");
    here.git.stage(&here.at, &here.rows(&["a.txt"]), &Watch::default()).unwrap();
    assert_eq!(resolve(here, "gone.txt", Choice::Delete), Ok(Resolved::Done));
    assert!(!here.has("gone.txt"));
    let commit = |here: &Checkout| {
        let shown = Ticks::default().of(&here.changes(), true);
        here.git.commit(&here.at, "Both", &shown, false, &Watch::default())
    };
    commit(here).unwrap();
    assert_eq!(open(here), None);
    assert_eq!(plain(&here.dir, &["rev-list", "--parents", "-n1", "HEAD"]).split(' ').count(), 3);
}

/// A branch of one's own called `origin/main` is what git takes that name for.
#[test]
fn a_merge_takes_the_remote_s_branch_whatever_else_has_its_name() {
    let pair = Pair::new();
    let (here, other) = (&pair.here, pair.other());
    other.write("theirs.txt", "t\n");
    other.commit("theirs");
    push(&other).unwrap();
    here.write("mine.txt", "m\n");
    here.commit("mine");
    fetch(here);
    plain(&here.dir, &["branch", "origin/main"]);
    assert_eq!(here.git.merge(&here.at, "main", "refs/remotes/origin/main"), Ok(Ended::Done));
    assert!(here.has("theirs.txt"));
}

#[test]
fn a_file_only_one_side_deleted_can_stay() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &two_ways(tmp.path());
    here.git.merge(&here.at, "x", "refs/heads/main").unwrap();
    // Also when it was deleted here by hand in between.
    fs::remove_file(here.dir.join("gone.txt")).unwrap();
    assert_eq!(resolve(here, "gone.txt", Choice::AsItIs), Ok(Resolved::Done));
    assert_eq!(here.read("gone.txt"), "g, changed\n");
    assert_eq!(resolve(here, "a.txt", Choice::Ours), Ok(Resolved::Done));
    assert_eq!((here.read("a.txt").as_str(), here.states().len()), ("x\n", 0));
}

#[test]
fn a_merge_is_taken_back() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &two_ways(tmp.path());
    let before = head(here);
    here.git.merge(&here.at, "x", "refs/heads/main").unwrap();
    let shown = open(here).unwrap();
    let on = here.git.go(&here.at, &shown, Go::On).unwrap_err();
    assert_eq!(on, "Resolve the conflicts first");
    // One of the two is open at a time.
    let second = here.git.rebase(&here.at, "x", "refs/heads/main").unwrap_err();
    assert_eq!(second, "Finish the merge first");
    let moved = Operation { id: "something else".into(), ..shown.clone() };
    let refused = here.git.go(&here.at, &moved, Go::Back).unwrap_err();
    assert_eq!(refused, "This moved on. Look again");
    assert_eq!(here.git.go(&here.at, &shown, Go::Back), Ok((Ended::Done, None)));
    assert_eq!((open(here), head(here), here.read("a.txt").as_str()), (None, before, "x\n"));
}

/// What was staged beside a merge goes with it, and is kept: git would delete it for good.
#[test]
fn what_is_no_part_of_a_merge_can_be_brought_back_once_it_is_taken_back() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &two_ways(tmp.path());
    here.write("own.txt", "own\n");
    here.write("moved.txt", "1\n2\n3\n4\n5\n6\n");
    here.commit("own");
    plain(&here.dir, &["checkout", "-q", "-b", "y"]);
    here.write("moved.txt", "1\n2\n3\n4\n5\nsix\n");
    here.commit("on y");
    plain(&here.dir, &["checkout", "-q", "x"]);
    plain(&here.dir, &["mv", "moved.txt", "to.txt"]);
    here.write("a.txt", "x again\n");
    here.commit("moved");
    plain(&here.dir, &["checkout", "-q", "y"]);
    here.write("a.txt", "y\n");
    here.commit("a on y");
    plain(&here.dir, &["checkout", "-q", "x"]);

    here.write("own.txt", "mine\n");
    here.write("new/notes.txt", "mine\n");
    let merge = || here.git.merge(&here.at, "x", "refs/heads/y").unwrap();
    merge();
    // Only what is staged goes.
    let shown = open(here).unwrap();
    let beside = || -> Vec<String> {
        let rows = here.git.beside(&here.at, &shown, Go::Back).unwrap();
        rows.into_iter().map(|row| row.path).collect()
    };
    assert_eq!(beside(), Vec::<String>::new());
    here.write("a.txt", "both\n");
    plain(&here.dir, &["add", "-A"]);
    // Not "to.txt", where the other side's change went.
    assert_eq!(beside(), ["new/notes.txt", "own.txt"]);
    let (ended, kept) = here.git.go(&here.at, &shown, Go::Back).unwrap();
    let kept = kept.unwrap();
    assert_eq!((ended, open(here)), (Ended::Done, None));
    assert_eq!((kept.files, kept.first.as_str()), (2, "new/notes.txt"));
    assert_eq!((here.read("own.txt").as_str(), here.has("new/notes.txt")), ("own\n", false));
    assert_eq!(here.git.discarded(&here.at), std::slice::from_ref(&kept));
    let back = here.git.undo_discard(&here.at, &kept.id).unwrap();
    assert_eq!((back.files, back.left), (2, vec![]));
    assert_eq!(here.states(), [".M own.txt", "?? new/notes.txt"]);
    assert_eq!(
        (here.read("own.txt"), here.read("new/notes.txt")),
        ("mine\n".into(), "mine\n".into())
    );

    // git does not take it back: all is as it was.
    merge();
    let shown = open(here).unwrap();
    here.write("a.txt", "both\n");
    plain(&here.dir, &["add", "-A"]);
    here.write("a.txt", "both and more\n");
    assert!(here.git.go(&here.at, &shown, Go::Back).is_err());
    assert_eq!(
        (here.read("own.txt"), here.read("new/notes.txt")),
        ("mine\n".into(), "mine\n".into())
    );
    assert_eq!(here.git.discarded(&here.at), []);
}

/// To git it is the file the other side took away, under another name.
#[test]
fn a_new_file_like_one_the_merge_takes_away_is_no_part_of_it() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &two_ways(tmp.path());
    let lines = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
    here.write("old.yml", lines);
    here.commit("old");
    plain(&here.dir, &["checkout", "-q", "-b", "y"]);
    plain(&here.dir, &["rm", "-q", "old.yml"]);
    here.write("a.txt", "y\n");
    here.commit("on y");
    plain(&here.dir, &["checkout", "-q", "x"]);
    here.write("a.txt", "x again\n");
    here.commit("on x");
    here.write("new.yml", &format!("{lines}mine\n"));
    here.git.merge(&here.at, "x", "refs/heads/y").unwrap();
    let shown = open(here).unwrap();
    here.write("a.txt", "both\n");
    plain(&here.dir, &["add", "-A"]);
    let rows = here.git.beside(&here.at, &shown, Go::Back).unwrap();
    assert_eq!(rows.iter().map(|row| row.path.as_str()).collect::<Vec<_>>(), ["new.yml"]);
    let (_, kept) = here.git.go(&here.at, &shown, Go::Back).unwrap();
    assert!(!here.has("new.yml"));
    here.git.undo_discard(&here.at, &kept.unwrap().id).unwrap();
    assert_eq!(here.read("new.yml"), format!("{lines}mine\n"));
}

/// A rebase begins without open changes, so whatever else changed came while it was open.
#[test]
fn what_is_no_part_of_a_rebase_can_be_brought_back_once_it_is_taken_back() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &two_ways(tmp.path());
    here.write("own.txt", "own\n");
    here.commit("own");
    here.git.rebase(&here.at, "x", "refs/heads/main").unwrap();
    let shown = open(here).unwrap();
    plain(&here.dir, &["checkout", "-q", "x", "--", "own.txt"]);
    here.write("own.txt", "mine\n");
    let (ended, kept) = here.git.go(&here.at, &shown, Go::Back).unwrap();
    assert_eq!((ended, here.read("own.txt").as_str()), (Ended::Done, "own\n"));
    here.git.undo_discard(&here.at, &kept.unwrap().id).unwrap();
    assert_eq!(here.read("own.txt"), "mine\n");
}

#[test]
fn in_a_rebase_the_commit_s_side_is_theirs() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &two_ways(tmp.path());
    here.write("a.txt", "x, second\n");
    here.commit("on x, second");
    assert_eq!(here.git.rebase(&here.at, "x", "refs/heads/main"), Ok(Ended::Stopped(None)));
    let first = open(here).unwrap();
    assert_eq!(
        (first.kind, first.step, first.branch.as_deref()),
        (Kind::Rebase, Some((1, 2)), Some("x"))
    );
    assert_eq!(resolve(here, "a.txt", Choice::Theirs), Ok(Resolved::Done));
    assert_eq!(here.read("a.txt"), "x\n", "the commit's own side");
    assert_eq!(resolve(here, "gone.txt", Choice::AsItIs), Ok(Resolved::Done));
    assert_eq!(here.git.go(&here.at, &first, Go::On), Ok((Ended::Done, None)));
    assert_eq!((open(here), here.read("a.txt").as_str()), (None, "x, second\n"));
    let subjects = plain(&here.dir, &["log", "--format=%s", "-3"]);
    assert_eq!(subjects.lines().collect::<Vec<_>>(), ["on x, second", "on x", "on main"]);
}

#[test]
fn a_commit_is_left_out_of_a_rebase_or_all_of_it_taken_back() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &two_ways(tmp.path());
    here.write("new.txt", "n\n");
    here.commit("another");
    let before = head(here);
    here.git.rebase(&here.at, "x", "refs/heads/main").unwrap();
    let shown = open(here).unwrap();
    assert_eq!(here.git.go(&here.at, &shown, Go::Back), Ok((Ended::Done, None)));
    assert_eq!((head(here), open(here)), (before, None));
    here.git.rebase(&here.at, "x", "refs/heads/main").unwrap();
    let shown = open(here).unwrap();
    assert_eq!(here.git.go(&here.at, &shown, Go::Over), Ok((Ended::Done, None)));
    assert_eq!((here.read("a.txt").as_str(), here.read("new.txt").as_str()), ("main\n", "n\n"));
}

#[test]
fn a_pick_nothing_is_left_of_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &two_ways(tmp.path());
    plain(&here.dir, &["cherry-pick", "main"]);
    let shown = open(here).unwrap();
    assert_eq!(shown.kind, Kind::CherryPick);
    resolve(here, "a.txt", Choice::Ours).unwrap();
    resolve(here, "gone.txt", Choice::AsItIs).unwrap();
    let empty = here.git.go(&here.at, &shown, Go::On).unwrap_err();
    assert_eq!(empty, "Nothing is left of this commit. Skip it");
    assert_eq!(here.git.go(&here.at, &shown, Go::Over), Ok((Ended::Done, None)));
}

#[test]
fn branches_are_switched_made_and_deleted() {
    let pair = Pair::new();
    let here = &pair.here;
    let other = pair.other();
    plain(&other.dir, &["checkout", "-q", "-b", "far/away"]);
    push(&other).unwrap();
    fetch(here);
    let find = |full: &str| {
        let all = here.git.branches(&here.at.root).unwrap().all;
        all.into_iter().find(|branch| branch.full == full).unwrap()
    };
    let on = || here.changes().status.branch;
    here.git.switch(&here.at, &find("refs/remotes/origin/far/away")).unwrap();
    assert_eq!(on().as_deref(), Some("far/away"));
    assert_eq!(stands(here).upstream.unwrap().shown(), "origin/far/away");
    here.git.new_branch(&here.at, "new").unwrap();
    assert_eq!(on().as_deref(), Some("new"));
    // A file of a branch's name is no branch.
    here.write("a.txt", "not committed\n");
    plain(&here.dir, &["branch", "a.txt"]);
    here.git.switch(&here.at, &find("refs/heads/a.txt")).unwrap();
    assert_eq!((on().as_deref(), here.read("a.txt").as_str()), (Some("a.txt"), "not committed\n"));
    here.git.delete_branch(&here.at, "new").unwrap();
    here.commit("only here");
    here.git.switch(&here.at, &find("refs/heads/main")).unwrap();
    let kept = here.git.delete_branch(&here.at, "a.txt").unwrap_err();
    assert_eq!(kept, "Not merged. Delete it in a terminal");
    // A commit on no branch.
    assert_eq!(here.git.is_adrift(&here.at), Ok(false));
    plain(&here.dir, &["checkout", "-q", "--detach"]);
    assert_eq!(here.git.is_adrift(&here.at), Ok(false));
    here.write("a.txt", "adrift\n");
    here.commit("adrift");
    assert_eq!(here.git.is_adrift(&here.at), Ok(true));
}

/// Where a link to another folder took the place of one git knows, git would go into that one: no step
/// to another commit deletes, writes or replaces anything there.
#[cfg(windows)]
#[test]
fn a_step_to_another_commit_goes_through_no_link() {
    let pair = Pair::new();
    let here = &pair.here;
    here.write("lib/deep/x.txt", "x\n");
    here.write("other/y.txt", "y\n");
    here.commit("files");
    plain(&here.dir, &["push", "-q"]);
    plain(&here.dir, &["checkout", "-q", "-b", "feat"]);
    plain(&here.dir, &["rm", "-q", "-r", "lib"]);
    here.write("other/y.txt", "changed\n");
    here.commit("without lib");
    plain(&here.dir, &["push", "-q", "-u", "origin", "feat"]);
    plain(&here.dir, &["checkout", "-q", "main"]);
    plain(&here.dir, &["branch", "-q", "elsewhere"]);
    // The same files as git has them: to git nothing changed.
    let outside = pair.tmp.path().join("outside");
    fs::rename(here.dir.join("lib"), &outside).unwrap();
    junction(&here.dir, "lib", &outside);
    assert_eq!(here.states(), Vec::<String>::new());
    let find = |full: &str| {
        let all = here.git.branches(&here.at.root).unwrap().all;
        all.into_iter().find(|branch| branch.full == full).unwrap()
    };
    let no = "lib leads to another folder, where files would change. Use a terminal".to_owned();
    let (at, git, feat) = (&here.at, &here.git, "refs/remotes/origin/feat");
    assert_eq!(git.switch(at, &find("refs/heads/feat")), Err(no.clone()));
    assert_eq!(git.pull(at, "main", feat), Err(no.clone()));
    assert_eq!(git.merge(at, "main", feat), Err(no.clone()));
    assert_eq!(git.rebase(at, "main", feat), Err(no));
    assert_eq!(fs::read_to_string(outside.join("deep/x.txt")).unwrap(), "x\n");
    // A step that changes nothing below the link goes on.
    git.switch(at, &find("refs/heads/elsewhere")).unwrap();
    git.switch(at, &find("refs/heads/main")).unwrap();
    // Nor does a merge that brings what is here already: both sides have the same new file there.
    for branch in ["ours", "theirs"] {
        plain(&here.dir, &["checkout", "-q", "-b", branch, "main"]);
        here.write("lib/deep/both.txt", "both\n");
        here.write(&format!("other/{branch}.txt"), "one side\n");
        here.commit(branch);
    }
    assert_eq!(git.merge(at, "theirs", "refs/heads/ours"), Ok(Ended::Done));
    assert!(here.has("other/ours.txt") && here.states().is_empty());
    plain(&here.dir, &["checkout", "-q", "main"]);
    fs::remove_dir(here.dir.join("lib")).unwrap();
    git.switch(at, &find("refs/heads/feat")).unwrap();
    assert_eq!(here.read("other/y.txt"), "changed\n");
    assert_eq!(fs::read_to_string(outside.join("deep/x.txt")).unwrap(), "x\n");
}

#[test]
fn a_stash_comes_back_as_it_was_and_a_dropped_one_too() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &Checkout::new(tmp.path());
    let stash = || here.git.stash(&here.at, &here.changes());
    assert_eq!(stash(), Err("There is nothing to put aside".into()));
    here.write("a.txt", "staged\n");
    plain(&here.dir, &["add", "a.txt"]);
    here.write("new.txt", "n\n");
    let before = here.states();
    let first = stash().unwrap().unwrap();
    assert!(here.states().is_empty() && !here.has("new.txt"));
    assert_eq!(here.git.stashes(&here.at).unwrap(), std::slice::from_ref(&first));
    assert_eq!(first.text, "On main: a.txt and 1 more");
    // Another one takes its place in the list.
    here.write("a.txt", "second\n");
    stash().unwrap();
    let moved = Err("The list changed. Look again".to_owned());
    assert_eq!(here.git.drop_stash(&here.at, &first), moved);
    assert!(here.git.unstash(&here.at, &first).is_err());
    let all = here.git.stashes(&here.at).unwrap();
    assert_eq!((all.len(), &all[1].id), (2, &first.id));
    here.git.drop_stash(&here.at, &all[0]).unwrap();
    let first = here.git.stashes(&here.at).unwrap().remove(0);
    here.git.drop_stash(&here.at, &first).unwrap();
    assert_eq!(here.git.stashes(&here.at), Ok(Vec::new()));
    here.git.keep_stash(&here.at, &first).unwrap();
    assert_eq!(here.git.stashes(&here.at).unwrap(), std::slice::from_ref(&first));
    assert_eq!(here.git.unstash(&here.at, &first), Ok(Back::Done));
    assert_eq!(here.states(), before);
    assert_eq!(here.git.stashes(&here.at), Ok(Vec::new()));
}

#[test]
fn a_stash_that_does_not_fit_is_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &Checkout::new(tmp.path());
    here.write("a.txt", "staged\n");
    plain(&here.dir, &["add", "a.txt"]);
    here.git.stash(&here.at, &here.changes()).unwrap();
    let stash = here.git.stashes(&here.at).unwrap().remove(0);
    here.write("a.txt", "in the way\n");
    let refused = here.git.unstash(&here.at, &stash).unwrap_err();
    assert_eq!(refused, "Commit your changes or put them aside first");
    here.commit("moved on");
    assert_eq!(here.git.unstash(&here.at, &stash), Ok(Back::Conflicts));
    assert_eq!(here.states(), ["UU a.txt"]);
    assert_eq!(here.git.stashes(&here.at).unwrap(), std::slice::from_ref(&stash));
    assert!(here.git.unstash(&here.at, &stash).is_err(), "not twice");
    // No operation is open: the sides are told by the choice all the same.
    assert_eq!((resolve(here, "a.txt", Choice::Theirs), open(here)), (Ok(Resolved::Done), None));
    assert_eq!(here.read("a.txt"), "staged\n");
}

#[test]
fn a_stash_whose_new_files_have_no_room_changes_nothing_until_they_do() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &Checkout::new(tmp.path());
    here.write("a.txt", "changed\n");
    here.write("new.txt", "n\n");
    here.write("docs/one.txt", "1\n");
    let put_aside = here.states();
    here.git.stash(&here.at, &here.changes()).unwrap();
    let stash = here.git.stashes(&here.at).unwrap().remove(0);
    here.write("new.txt", "another\n");
    here.write("docs", "a file\n");
    let refused = || here.git.unstash(&here.at, &stash).unwrap_err();
    assert_eq!(refused(), "docs and 1 more are in the way. Your changes are still put aside");
    fs::remove_file(here.dir.join("docs")).unwrap();
    assert_eq!(refused(), "new.txt is in the way. Your changes are still put aside");
    assert_eq!((here.read("a.txt"), here.read("new.txt")), ("a\n".into(), "another\n".into()));
    assert_eq!(here.git.stashes(&here.at).unwrap(), std::slice::from_ref(&stash));
    fs::rename(here.dir.join("new.txt"), tmp.path().join("another.txt")).unwrap();
    assert_eq!(here.git.unstash(&here.at, &stash), Ok(Back::Done));
    assert_eq!((here.states(), here.read("new.txt").as_str()), (put_aside, "n\n"));
    assert_eq!(here.git.stashes(&here.at), Ok(Vec::new()));
}

/// What was put aside from behind a junction, which git takes for the folder it stands in place of,
/// goes back there.
#[cfg(windows)]
#[test]
fn a_stash_goes_back_through_a_junction() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &Checkout::new(tmp.path());
    here.write("lib/a.txt", "a\n");
    here.write("r.txt", "r\n");
    here.commit("lib");
    let outside = tmp.path().join("outside");
    fs::rename(here.dir.join("lib"), &outside).unwrap();
    junction(&here.dir, "lib", &outside);
    here.write("r.txt", "changed\n");
    here.write("lib/a.txt", "changed\n");
    here.write("lib/new.txt", "new\n");
    let put = here.git.stash(&here.at, &here.changes()).unwrap().unwrap();
    assert!(!outside.join("new.txt").exists());
    // Another one there is in the way as anywhere else.
    fs::write(outside.join("new.txt"), "theirs\n").unwrap();
    let no = Err("lib/new.txt is in the way. Your changes are still put aside".to_owned());
    assert_eq!(here.git.unstash(&here.at, &put), no);
    fs::remove_file(outside.join("new.txt")).unwrap();
    // So is the junction itself while its folder is gone, and nothing comes back halfway.
    let gone = tmp.path().join("gone");
    fs::rename(&outside, &gone).unwrap();
    let no = Err("lib is in the way. Your changes are still put aside".to_owned());
    assert_eq!((here.git.unstash(&here.at, &put), here.read("r.txt")), (no, "r\n".into()));
    fs::rename(&gone, &outside).unwrap();
    assert_eq!(here.git.unstash(&here.at, &put), Ok(Back::Done));
    let text = |name: &str| fs::read_to_string(outside.join(name)).unwrap();
    assert_eq!((text("a.txt"), text("new.txt")), ("changed\n".into(), "new\n".into()));
    assert_eq!(here.git.stashes(&here.at), Ok(Vec::new()));
}

/// What a stash takes away itself stands in nobody's way: a file or a folder that became the other.
#[test]
fn a_stash_makes_room_for_its_own_new_files() {
    let tmp = tempfile::tempdir().unwrap();
    let here = &Checkout::new(tmp.path());
    here.write("dir/x.txt", "x\n");
    here.commit("files");
    plain(&here.dir, &["rm", "-q", "a.txt", "dir/x.txt"]);
    here.write("a.txt/in.txt", "in\n");
    here.write("dir", "now a file\n");
    let put_aside = here.states();
    here.git.stash(&here.at, &here.changes()).unwrap();
    assert_eq!((here.read("a.txt").as_str(), here.read("dir/x.txt").as_str()), ("a\n", "x\n"));
    let stash = here.git.stashes(&here.at).unwrap().remove(0);
    assert_eq!(here.git.unstash(&here.at, &stash), Ok(Back::Done));
    assert_eq!((here.states(), here.read("dir").as_str()), (put_aside, "now a file\n"));
}

#[test]
fn an_untrusted_repository_runs_none_of_its_commands() {
    let pair = Pair::new();
    let here = &pair.here;
    plain(&here.dir, &["checkout", "-q", "-b", "x", "--track", "origin/main"]);
    here.write("a.txt", "a, changed\n");
    let stash = {
        here.git.stash(&here.at, &here.changes()).unwrap();
        here.git.stashes(&here.at).unwrap().remove(0)
    };
    let (standing, branches) = (stands(here), here.git.branches(&here.at.root).unwrap());
    let marker = pair.tmp.path().join("ran");
    let command = format!("touch '{}'", spelled(&marker));
    for (key, value) in [
        ("filter.evil.clean", filter(&marker)),
        ("filter.evil.smudge", filter(&marker)),
        ("core.sshCommand", command.clone()),
        ("remote.origin.uploadpack", command.clone()),
        ("remote.origin.receivepack", command),
    ] {
        plain(&here.dir, &["config", key, &value]);
    }
    trap(&here.dir, &marker);
    let changes = trunkr_git::changes::parse("u UU N... 1 1 1 1 a b c a.txt\0");
    let to = standing.target.unwrap();
    let (git, at, watch) = (service(&[]), &here.at, Watch::default());
    let (ours, id) = (stash.id.clone(), stash.id.clone());
    let over = Overwrites { ours, id, commits: 1, subjects: Vec::new() };
    let merge = Operation { kind: Kind::Merge, id: String::new(), branch: None, step: None };
    let refused = [
        git.standing(at, Some("x")).is_err(),
        git.fetch(at, Some("origin"), &watch).is_err(),
        git.pull(at, "x", &to.full).is_err(),
        git.merge(at, "x", &to.full).is_err(),
        git.rebase(at, "x", &to.full).is_err(),
        git.push(at, "x", &to, true, &watch).is_err(),
        git.overwrites(at, "x", &to, &watch).is_err(),
        git.force_push(at, "x", &to, false, &over, &watch).is_err(),
        git.switch(at, &branches.all[0]).is_err(),
        git.new_branch(at, "y").is_err(),
        git.delete_branch(at, "main").is_err(),
        git.is_adrift(at).is_err(),
        git.stashes(at).is_err(),
        git.stash(at, &changes).is_err(),
        git.unstash(at, &stash).is_err(),
        git.drop_stash(at, &stash).is_err(),
        git.keep_stash(at, &stash).is_err(),
        git.go(at, &merge, Go::Back).is_err(),
        git.resolve(at, &changes.entries[0], Choice::Ours, true).is_err(),
    ];
    assert_eq!(refused, [true; 19]);
    assert!(!marker.exists(), "an untrusted repository ran a command of its own");
}
