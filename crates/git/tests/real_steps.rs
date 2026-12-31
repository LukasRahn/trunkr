//! The button's steps one after the other against a real git, the last commit taken back, the quiet
//! look for news, a file ignored, and what is told to whoever writes the message. Every remote is a
//! bare repository in the test's own folder.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use trunkr_git::brief::Writes;
use trunkr_git::changes::NO_IDENTITY;
use trunkr_git::graph::Oid;
use trunkr_git::ignore::Ignore;
use trunkr_git::remote::{Apart, Standing, Step, There};
use trunkr_git::run::{Watch, run_git};
use trunkr_git::steps::{After, Join, Order, Plan, Pull, Report, Scene, Stage, ToCommit};
use trunkr_git::ticks::{Tick, Ticks};

mod common;
use common::{Checkout, path, plain, real, repo, with_global};

/// A bare repository with one commit on `main`, and a checkout of it.
struct Pair {
    tmp: tempfile::TempDir,
    server: PathBuf,
    here: Checkout,
}

fn clone(parent: &Path, server: &Path, name: &str) -> Checkout {
    plain(parent, &["-c", "core.autocrlf=false", "clone", "-q", path(server), name]);
    // No setting of this PC's user says how a pull goes.
    let run = with_global(&parent.join("gitconfig"));
    Checkout::at(&real(&parent.join(name)), run)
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

    /// Somebody else pushes a commit that writes `text` into the file `name`.
    fn somebody_pushes(&self, name: &str, text: &str) {
        let other = self.tmp.path().join("other");
        if !other.exists() {
            clone(self.tmp.path(), &self.server, "other");
        }
        plain(&other, &["pull", "-q"]);
        fs::write(other.join(name), text).unwrap();
        plain(&other, &["add", "-A"]);
        plain(&other, &["commit", "-qm", &format!("Their {name}")]);
        plain(&other, &["push", "-q"]);
    }

    fn log(&self) -> String {
        plain(&self.here.dir, &["log", "--topo-order", "--format=%s"])
    }

    fn at_server(&self, branch: &str) -> String {
        plain(&self.server, &["log", "-1", "--format=%s", branch])
    }
}

fn stands(here: &Checkout) -> Standing {
    let branch = here.changes().status.branch;
    here.git.standing(&here.at, branch.as_deref()).unwrap()
}

/// A press on the button with `after` behind the commit, as the panel does it: with everything
/// ticked that is at the start.
fn press(here: &Checkout, after: After, message: &str) -> (Report, Vec<Stage>) {
    let standing = stands(here);
    let (changes, merging) = (here.changes(), here.git.operation(&here.at).unwrap().is_some());
    let shown = Ticks::default().of(&changes, merging);
    let scene = Scene {
        ticked: shown.count(),
        files: changes.entries.len(),
        conflicts: 0,
        operation: None,
        amend: false,
        after,
        standing: &standing,
        pull: Pull::Unknown,
        begun: true,
    };
    let order = match trunkr_git::steps::next(&scene) {
        trunkr_git::steps::Next::Do { order, .. } => order,
        other => panic!("{other:?}"),
    };
    let commit = ToCommit { message: message.into(), shown, amend: false };
    run(here, &Plan::new(order, &standing, order.commit.then_some(commit)))
}

fn run(here: &Checkout, plan: &Plan) -> (Report, Vec<Stage>) {
    let ran = RefCell::new(Vec::new());
    let report = here
        .git
        .carry_out(&here.at, plan, &Watch::default(), &|stage| ran.borrow_mut().push(stage));
    (report, ran.into_inner())
}

fn line(report: &Report) -> String {
    report.trouble().or(report.done()).unwrap_or_default()
}

#[test]
fn one_press_commits_and_pushes() {
    let pair = Pair::new();
    let here = &pair.here;
    here.write("a.txt", "mine\n");
    here.write("new.txt", "n\n");
    let (report, ran) = press(here, After::Push, "Mine");
    assert_eq!(ran, [Stage::Commit, Stage::Push]);
    assert_eq!(line(&report), "Pushed 1 commit to main");
    assert_eq!((report.committed, pair.at_server("main")), (Some(2), "Mine".into()));

    // A commit alone, then what waits goes with a press of its own.
    here.write("a.txt", "again\n");
    let (report, ran) = press(here, After::Nothing, "Again");
    assert_eq!((line(&report).as_str(), ran.len()), ("Committed 1 file", 1));
    assert_eq!(pair.at_server("main"), "Mine");
    assert_eq!(stands(here).next_step(), Some(Step::Push(1)));
    let (report, ran) = press(here, After::Push, "");
    assert_eq!((line(&report).as_str(), ran), ("Pushed 1 commit to main", vec![Stage::Push]));

    // A branch of its own is published.
    plain(&here.dir, &["switch", "-qc", "fix/x"]);
    here.write("a.txt", "fixed\n");
    let (report, ran) = press(here, After::Push, "Fix x");
    assert_eq!(ran, [Stage::Commit, Stage::Publish]);
    assert_eq!(line(&report), "Published fix/x");
    assert_eq!(pair.at_server("fix/x"), "Fix x");
    assert_eq!(stands(here).next_step(), None);
}

/// "Commit, push, pull request" on the branch everybody's work goes to: a branch is made first, and
/// the default one stays as it is, here and there.
#[test]
fn a_pull_request_from_main_goes_by_a_branch_of_its_own() {
    let pair = Pair::new();
    let here = &pair.here;
    pair.somebody_pushes("their.txt", "t\n");
    here.write("a.txt", "mine\n");
    assert!(stands(here).default);
    let plan = |message: &str| {
        let standing = stands(here);
        let shown = Ticks::default().of(&here.changes(), false);
        let order = Order {
            branch: true,
            commit: true,
            push: true,
            pull_request: true,
            ..Order::default()
        };
        let commit = ToCommit { message: message.into(), shown, amend: false };
        Plan::new(order, &standing, Some(commit))
    };
    let (report, ran) = run(here, &plan("Mine").on_new_branch("main"));
    assert_eq!((ran, report.committed), (vec![Stage::Branch], None));
    assert_eq!((report.branch.clone(), here.states()), (None, vec![".M a.txt".to_owned()]));

    let (report, ran) = run(here, &plan("Mine").on_new_branch("fix/x"));
    assert_eq!(ran, [Stage::Branch, Stage::Commit, Stage::Publish]);
    assert_eq!(line(&report), "Published fix/x");
    let of = |branch: &str| plain(&here.dir, &["log", "-1", "--format=%s", branch]);
    assert_eq!((of("main").as_str(), of("fix/x").as_str()), ("first", "Mine"));
    assert_eq!(
        (pair.at_server("main").as_str(), pair.at_server("fix/x").as_str()),
        ("Their their.txt", "Mine")
    );
    let standing = stands(here);
    assert_eq!((standing.branch.as_deref(), standing.default), (Some("fix/x"), false));
    assert_eq!(standing.upstream.unwrap().shown(), "origin/fix/x");
}

#[test]
fn a_push_the_other_side_was_faster_than_offers_a_pull_first() {
    let pair = Pair::new();
    let here = &pair.here;
    pair.somebody_pushes("their.txt", "t\n");
    here.write("mine.txt", "m\n");
    let (report, _) = press(here, After::Push, "Mine");
    let said = "Committed 1 file. Not pushed: origin/main has new commits";
    assert_eq!(line(&report), said);
    assert!(report.stopped.as_ref().unwrap().ahead);
    assert_eq!(pair.log(), "Mine\nfirst", "the commit stands");

    // "Pull and push again".
    let order = Order { pull: true, push: true, ..Order::default() };
    let (report, ran) = run(here, &Plan::new(order, &stands(here), None));
    assert_eq!(ran, [Stage::Pull, Stage::Push]);
    // The merge goes along, and is none of the commits the user made.
    assert_eq!(line(&report), "Pulled 1, pushed 1 to main");
    assert!(pair.at_server("main").starts_with("Merge "));
    assert!(here.has("their.txt") && here.has("mine.txt"));

    // Known by now, the button does all of it at once, and by a rebase for whoever set that.
    plain(&here.dir, &["config", "pull.rebase", "true"]);
    pair.somebody_pushes("more.txt", "t\n");
    here.git.fetch(&here.at, Some("origin"), &Watch::default()).unwrap();
    here.write("mine.txt", "more\n");
    let (report, ran) = press(here, After::Push, "More of mine");
    assert_eq!(ran, [Stage::Commit, Stage::Pull, Stage::Push]);
    assert_eq!(line(&report), "Pulled 1, pushed 1 to main");
    assert!(pair.log().starts_with("More of mine\nTheir more.txt\nMerge "), "{}", pair.log());
    assert_eq!(stands(here).next_step(), None);
}

/// Where git was told no name it makes one up, or stops in the middle of a rebase: the commits of both
/// sides come together only once the user has said who they are. What only comes in needs no name.
#[test]
fn both_sides_are_joined_only_once_git_knows_who_commits() {
    for rebase in ["false", "true"] {
        let pair = Pair::new();
        let here = &pair.here;
        let sync = Order { pull: true, push: true, ..Order::default() };
        let press = || run(here, &Plan::new(sync, &stands(here), None)).0;
        plain(&here.dir, &["config", "pull.rebase", rebase]);
        let nobody = || {
            for key in ["user.name", "user.email"] {
                plain(&here.dir, &["config", "--unset", key]);
            }
        };
        nobody();
        pair.somebody_pushes("their.txt", "t\n");
        let pull = Order { pull: true, ..Order::default() };
        here.git.fetch(&here.at, Some("origin"), &Watch::default()).unwrap();
        let (report, _) = run(here, &Plan::new(pull, &stands(here), None));
        assert_eq!((line(&report).as_str(), report.stopped), ("Pulled 1 commit", None));

        here.write("mine.txt", "m\n");
        let mine = here.commit("Mine");
        pair.somebody_pushes("more.txt", "t\n");
        let report = press();
        let stopped = report.stopped.unwrap();
        assert_eq!((stopped.at, stopped.why.as_str()), (Stage::Pull, NO_IDENTITY));
        assert_eq!(plain(&here.dir, &["rev-parse", "HEAD"]), mine);
        assert_eq!(here.git.operation(&here.at), Ok(None), "it stays open");
        assert_eq!(pair.at_server("main"), "Their more.txt");

        here.git.set_identity(&here.at, "Ada L", "ada@example.org").unwrap();
        assert_eq!(line(&press()), "Pulled 1, pushed 1 to main");
        let by = plain(&pair.server, &["log", "-1", "--format=%cn <%ce>", "main"]);
        assert_eq!(by, "Ada L <ada@example.org>", "rebase {rebase}");
    }
}

#[test]
fn what_was_amended_after_the_push_is_not_merged_back_in() {
    let pair = Pair::new();
    let mine = &pair.here;
    mine.write("a.txt", "one\n");
    assert_eq!(line(&press(mine, After::Push, "One").0), "Pushed 1 commit to main");
    assert!(!stands(mine).replaced);
    plain(&mine.dir, &["commit", "-q", "--amend", "-m", "Uno"]);
    let standing = stands(mine);
    assert!(standing.replaced, "{standing:?}");
    // Somebody else's commit there is another thing.
    plain(&mine.dir, &["push", "-q", "--force"]);
    pair.somebody_pushes("b.txt", "b\n");
    mine.write("a.txt", "two\n");
    mine.commit("Two");
    plain(&mine.dir, &["fetch", "-q"]);
    let standing = stands(mine);
    let apart = standing.target.as_ref().unwrap().apart.unwrap();
    assert_eq!((apart.ahead, apart.behind, standing.replaced), (1, 1, false));
}

#[test]
fn it_stops_at_the_first_step_that_fails() {
    let pair = Pair::new();
    let here = &pair.here;
    // Nothing is pushed without its commit.
    here.write("a.txt", "mine\n");
    let (report, ran) = press(here, After::Push, " ");
    assert_eq!((line(&report).as_str(), ran.len()), ("Write a message first", 1));
    assert_eq!((report.done(), pair.log().as_str()), (None, "first"));

    // Both sides changed the same line: that is for the user now, and nothing is pushed.
    pair.somebody_pushes("a.txt", "theirs\n");
    here.git.fetch(&here.at, Some("origin"), &Watch::default()).unwrap();
    let (report, ran) = press(here, After::Push, "Mine");
    assert_eq!(ran, [Stage::Commit, Stage::Pull]);
    assert_eq!(line(&report), "Committed 1 file. Both sides changed the same lines");
    assert!(report.stopped.unwrap().conflicts);
    // The merge that is open takes theirs in: nothing is left to pull.
    assert_eq!(stands(here).target.unwrap().apart, Some(Apart { ahead: 1, behind: 0 }));
    assert_eq!(
        (here.states(), pair.at_server("main")),
        (vec!["UU a.txt".into()], "Their a.txt".into())
    );
    plain(&here.dir, &["merge", "--abort"]);

    // The other way of the two, picked for once.
    let order = Order { pull: true, push: true, ..Order::default() };
    let plan = Plan { join: Join::Rebase, ..Plan::new(order, &stands(here), None) };
    assert!(run(here, &plan).0.stopped.unwrap().conflicts);
    plain(&here.dir, &["rebase", "--abort"]);

    // The remote is gone.
    let away = pair.tmp.path().join("away.git");
    fs::rename(&pair.server, &away).unwrap();
    let push = Plan::new(Order { push: true, ..Order::default() }, &stands(here), None);
    let (report, _) = run(here, &push);
    assert_eq!(line(&report), "The remote was not found");
}

#[test]
fn an_agent_that_switches_the_branch_gets_nothing_pushed_or_merged() {
    let pair = Pair::new();
    let here = &pair.here;
    pair.somebody_pushes("their.txt", "t\n");
    plain(&here.dir, &["switch", "-qc", "agent"]);
    let there = There { apart: Some(Default::default()), ..There::new("origin", "main") };
    let plan = Plan { branch: Some("main".into()), pull: Some(there), ..Plan::default() };
    let (report, _) = run(here, &plan);
    assert_eq!(line(&report), "The branch moved on. Look again");
    assert_eq!(pair.log(), "first");
}

fn newest(here: &Checkout) -> Oid {
    here.git.unpushed(&here.at, &stands(here)).unwrap().commits[0].id
}

#[test]
fn the_last_commit_comes_back_until_it_is_pushed() {
    let pair = Pair::new();
    let here = &pair.here;
    let undo = |id: Oid| here.git.undo_commit(&here.at, id);
    let first = Oid::parse(&plain(&here.dir, &["rev-parse", "HEAD"])).unwrap();
    assert_eq!(undo(first), Err("It is pushed already".into()));
    assert_eq!(here.git.unpushed(&here.at, &stands(here)).unwrap().count, 0);
    here.write("a.txt", "one\n");
    here.commit("One");
    here.write("b.txt", "b\n");
    here.commit("Two\n\nWith its reason.");
    here.write("a.txt", "one more\n");
    let waits = here.git.unpushed(&here.at, &stands(here)).unwrap();
    let subjects: Vec<&str> = waits.commits.iter().map(|commit| commit.subject.as_str()).collect();
    assert_eq!((waits.count, subjects), (2, vec!["Two", "One"]));
    assert!(waits.can_undo());

    let two = newest(here);
    assert_eq!(undo(waits.commits[1].id), Err("The branch moved on. Look again".into()));
    assert_eq!(undo(two), Ok("Two\n\nWith its reason.".into()));
    assert_eq!(
        (pair.log().as_str(), here.states()),
        ("One\nfirst", vec![".M a.txt".to_owned(), "A. b.txt".to_owned()])
    );
    assert_eq!(here.read("a.txt"), "one more\n");
    // The files it had are the ticked ones.
    let shown = Ticks::default().of(&here.changes(), false);
    assert_eq!(shown.ticks, [Tick::Off, Tick::On]);

    // The very first commit of a repository, whose branch has none then.
    let open = Checkout::new(pair.tmp.path());
    let first = Oid::parse(&plain(&open.dir, &["rev-parse", "HEAD"])).unwrap();
    assert_eq!(open.git.undo_commit(&open.at, first), Ok("first".into()));
    assert_eq!(open.states(), ["A. a.txt"]);
    assert_eq!(open.git.unpushed(&open.at, &stands(&open)).unwrap().count, 0);
    // Without a remote it is the last commit that can come back, whatever is before it.
    open.commit("again");
    open.write("a.txt", "once more\n");
    open.commit("once more");
    let last = open.git.unpushed(&open.at, &stands(&open)).unwrap();
    assert_eq!((last.count, last.commits[0].subject.as_str()), (1, "once more"));
    assert_eq!(open.git.undo_commit(&open.at, last.commits[0].id), Ok("once more".into()));
}

#[test]
fn a_merge_is_not_taken_back_nor_anything_in_the_middle_of_one() {
    let pair = Pair::new();
    let here = &pair.here;
    plain(&here.dir, &["switch", "-qc", "other"]);
    here.write("a.txt", "theirs\n");
    here.commit("theirs");
    plain(&here.dir, &["switch", "-q", "main"]);
    here.write("b.txt", "mine\n");
    here.commit("mine");
    plain(&here.dir, &["merge", "-q", "--no-edit", "other"]);
    let waits = here.git.unpushed(&here.at, &stands(here)).unwrap();
    assert!(!waits.can_undo());
    let id = waits.commits[0].id;
    assert_eq!(here.git.undo_commit(&here.at, id), Err("A merge cannot be undone here".into()));
    plain(&here.dir, &["reset", "-q", "--hard", "HEAD~"]);
    here.write("a.txt", "mine\n");
    here.commit("mine too");
    plain(&here.dir, &["merge", "-q", "other"]);
    let why = here.git.undo_commit(&here.at, newest(here));
    assert_eq!(why, Err("Finish the merge first".into()));
}

#[test]
fn a_quiet_look_brings_the_news_and_leaves_no_word_for_an_agent_s_merge() {
    let pair = Pair::new();
    let here = &pair.here;
    pair.somebody_pushes("their.txt", "t\n");
    here.git.fetch_quietly(&here.at, "origin", &Watch::default()).unwrap();
    assert_eq!(stands(here).next_step(), Some(Step::Pull(1)));
    assert!(!here.has(".git/FETCH_HEAD"), "an agent's own fetch would be forgotten");

    // One the user must sign in to: it fails at once, and nothing asks. The helper says whether it
    // was told that nobody is there.
    let asked = pair.tmp.path().join("asked");
    let helper = format!("!echo x >> '{}'; false", common::spelled(&asked));
    plain(&here.dir, &["config", "core.askPass", "touch"]);
    plain(&here.dir, &["config", "credential.helper", &helper]);
    plain(&here.dir, &["remote", "add", "away", "https://127.0.0.1:1/x.git"]);
    let refused = here.git.fetch_quietly(&here.at, "away", &Watch::default());
    assert_eq!(refused, Err("The remote was not reached".into()));
    // An ssh of the user's own may ask whatever it likes, so it is not started.
    plain(&here.dir, &["config", "core.sshCommand", "touch ran; ssh"]);
    plain(&here.dir, &["remote", "add", "own", "git@127.0.0.1:x.git"]);
    assert!(here.git.fetch_quietly(&here.at, "own", &Watch::default()).is_err());
    assert!(!here.has("ran"));
}

#[test]
fn a_new_file_is_ignored_from_then_on() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    let ignore = |path: &str, what| {
        let rows = open.changes().entries;
        open.git.ignore(&open.at, &open.rows(&[path])[0], what, &rows)
    };
    for name in ["notes [1].txt", "notes 1.txt", "logs/a.log", "b.log", "out/x"] {
        open.write(name, "x\n");
    }
    // An agent staged one of them.
    plain(&open.dir, &["add", "b.log"]);
    assert_eq!(ignore("notes [1].txt", Ignore::One).as_deref(), Ok("/notes \\[1\\].txt"));
    let rest = ["A. b.log", "?? .gitignore", "?? logs/a.log", "?? notes 1.txt", "?? out/x"];
    assert_eq!(open.states(), rest);
    assert_eq!(ignore("logs/a.log", Ignore::Kind).as_deref(), Ok("*.log"));
    assert_eq!(open.states(), ["?? .gitignore", "?? notes 1.txt", "?? out/x"]);
    assert_eq!(open.read(".gitignore"), "/notes \\[1\\].txt\n*.log\n");
    open.write("a.txt", "changed\n");
    assert_eq!(ignore("a.txt", Ignore::One), Err("Git follows this file already".into()));
}

/// A new file that leads elsewhere is not read, and one that looks like a secret only named.
#[test]
fn whoever_writes_the_message_sees_the_ticked_changes_and_no_secret() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    open.write(".env", "TOKEN=old-token\n");
    open.write("both.txt", "one\n");
    open.commit("Add the settings");
    open.write("a.txt", "changed a\n");
    open.write("both.txt", "the staged part\n");
    plain(&open.dir, &["add", "both.txt"]);
    open.write("both.txt", "not in this commit\n");
    open.write(".env", "TOKEN=new-token\n");
    open.write("deploy.pem", "-----BEGIN KEY-----\n");
    open.write("new.txt", "brand new\n");
    open.write("left.txt", "left out\n");
    open.write("big.txt", "a long line of text\n".repeat(2_000));
    let changes = open.changes();
    let mut ticks = Ticks::default();
    ticks.follow(&changes);
    let all = ["a.txt", ".env", "deploy.pem", "new.txt", "big.txt"];
    ticks.set(&changes, &all, true, false);
    let shown = ticks.of(&changes, false);
    let brief = open.git.brief(&open.at, &shown, &Watch::default()).unwrap();
    assert_eq!(brief.subjects, ["Add the settings", "first"]);
    let text = &brief.changes;
    for part in [
        "changed a.txt\n",
        "changed both.txt\n",
        "changed .env (not shown)\n",
        "new deploy.pem (not shown)\n",
        "new new.txt\n",
        "\n+changed a\n",
        "\n+the staged part\n",
        "new file new.txt\n+brand new\n",
        "[the rest is left out]\n",
    ] {
        assert!(text.contains(part), "{part:?} is missing in {text}");
    }
    for part in ["token", "BEGIN KEY", "not in this commit", "left"] {
        let rest = text.replace("the rest is left out", "");
        assert!(!rest.contains(part), "{part:?} is in {text}");
    }
    assert!(text.len() < 64 * 1024);

    // Before the first commit there is nothing to compare with.
    let dir = tmp.path().join("fresh");
    fs::create_dir(&dir).unwrap();
    plain(&dir, &["-c", "init.defaultBranch=main", "init", "-q"]);
    let fresh = Checkout::at(&real(&dir), Box::new(run_git));
    fresh.write("a.txt", "first words\n");
    fresh.write("b.txt", "more words\n");
    plain(&fresh.dir, &["add", "a.txt"]);
    let shown = Ticks::default().of(&fresh.changes(), false);
    let brief = fresh.git.brief(&fresh.at, &shown, &Watch::default()).unwrap();
    assert!(brief.changes.contains("+first words") && !brief.changes.contains("more words"));
    assert_eq!(brief.subjects, Vec::<String>::new());
}

/// WHEN a pull request is to be written THEN whoever does hears all commits of the branch, the oldest
/// first, what they change together, and the text the repository wants, and no secret.
#[test]
fn whoever_writes_the_pull_request_sees_all_that_it_brings() {
    let tmp = tempfile::tempdir().unwrap();
    let open = Checkout::new(tmp.path());
    let main = open.commit("Before");
    plain(&open.dir, &["update-ref", "refs/remotes/origin/main", &main]);
    plain(&open.dir, &["switch", "-qc", "feat/login"]);
    let brief = || open.git.pull_brief(&open.at, "origin", "main", "feat/login", &Watch::default());
    assert_eq!(brief(), Err("There is nothing to write about".into()));
    open.write("a.txt", "first try\n");
    open.write(".env", "TOKEN=a-token\n");
    open.commit("Sign in\n\nWith a password.");
    fs::create_dir(open.dir.join(".github")).unwrap();
    open.write(".github/pull_request_template.md", "## Why\n");
    open.write("a.txt", "second try\n");
    open.commit("Sign in with a key");
    open.write("a.txt", "not committed\n");
    let brief = brief().unwrap();
    let Writes::Pull { commits, template } = &brief.writes else { panic!("{:?}", brief.writes) };
    assert_eq!(commits, &["Sign in\n\nWith a password.", "Sign in with a key"]);
    assert_eq!(template.as_deref(), Some("## Why"));
    let text = &brief.changes;
    for part in ["new .env (not shown)\n", "changed a.txt\n", "\n+second try\n"] {
        assert!(text.contains(part), "{part:?} is missing in {text}");
    }
    for part in ["a-token", "first try", "not committed"] {
        assert!(!text.contains(part), "{part:?} is in {text}");
    }
}

/// The steps of a press are heard as they begin, so that the button can say which one runs.
#[test]
fn each_step_is_told_before_it_runs() {
    let pair = Pair::new();
    let here = &pair.here;
    here.write("a.txt", "x\n");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let standing = stands(here);
    let shown = Ticks::default().of(&here.changes(), false);
    let commit = ToCommit { message: "One".into(), shown, amend: false };
    let order = Order { commit: true, push: true, ..Order::default() };
    let plan = Plan::new(order, &standing, Some(commit));
    let watch = Watch::default();
    // The user ends it once the commit is made: that stands, and nothing is pushed.
    let (heard, cancel) = (seen.clone(), watch.clone());
    let report = here.git.carry_out(&here.at, &plan, &watch, &move |stage| {
        heard.lock().unwrap().push(stage);
        if stage == Stage::Push {
            cancel.cancel();
        }
    });
    assert_eq!(*seen.lock().unwrap(), [Stage::Commit, Stage::Push]);
    assert_eq!(line(&report), "Committed 1 file. Not pushed: Cancelled");
    assert_eq!((pair.log().as_str(), pair.at_server("main").as_str()), ("One\nfirst", "first"));
}
