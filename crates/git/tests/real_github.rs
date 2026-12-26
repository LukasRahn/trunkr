//! What GitHub is asked about a branch, and what is made of it: a real git, and a gh of the test's
//! own. Nothing goes over a network, and no gh of this computer runs.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use trunkr_git::github::{Ask, Blank, Found, Gh, New, PullRequest, Stage, Taken, Trouble, Way};
use trunkr_git::run::{Call, Failed, Output, Watch, run_git};

mod common;
use common::{Checkout, plain};

/// A GitHub with one repository, and what it was asked.
#[derive(Default)]
struct Hub {
    pulls: Vec<Value>,
    calls: Vec<String>,
    /// The main branch has a merge queue: a merge only stands in it.
    queue: bool,
    /// Said once in place of the answer. One that got lost was done all the same.
    fails: Option<Result<(i32, &'static str), Failed>>,
}

impl Hub {
    fn answer(&mut self, call: &Call) -> Result<Output, Failed> {
        let said = call.stdin.map(|text| format!(" < {}", String::from_utf8_lossy(text)));
        self.calls.push(format!("{}{}", call.args.join(" "), said.unwrap_or_default()));
        if let Some(Ok((code, stderr))) = self.fails {
            self.fails = None;
            return Ok(Output { code, stderr: stderr.into(), ..Output::default() });
        }
        let value = |flag: &str| call.args.iter().find_map(|arg| arg.strip_prefix(flag));
        let number = || call.args[2].parse::<u64>().unwrap();
        let own = |pull: &&mut Value| pull["number"] == number();
        let stdout = match call.args[..2] {
            ["repo", "view"] => json!({
                "defaultBranchRef": {"name": "main"}, "isArchived": false,
                "squashMergeAllowed": true, "mergeCommitAllowed": false,
                "rebaseMergeAllowed": false, "viewerPermission": "ADMIN",
            })
            .to_string(),
            ["pr", "list"] => {
                let head = value("--head=").unwrap();
                let of = |pull: &&Value| pull["headRefName"] == head;
                json!(self.pulls.iter().filter(of).collect::<Vec<_>>()).to_string()
            }
            ["pr", "view"] => self.pulls.iter_mut().find(own).unwrap().to_string(),
            ["pr", "create"] => {
                let number = self.pulls.len() + 1;
                let head = value("--head=").unwrap();
                self.pulls.push(pull(number as u64, head, "OPEN", "none yet"));
                format!("https://github.com/jane/app/pull/{number}\n")
            }
            ["pr", "merge"] if self.queue => String::new(),
            ["pr", "merge"] => {
                self.pulls.iter_mut().find(own).unwrap()["state"] = json!("MERGED");
                String::new()
            }
            _ => String::new(),
        };
        match self.fails.take() {
            Some(Err(failed)) => Err(failed),
            _ => Ok(Output { stdout, ..Output::default() }),
        }
    }
}

fn pull(number: u64, branch: &str, state: &str, head: &str) -> Value {
    json!({
        "number": number, "title": "One", "state": state, "isDraft": false, "headRefOid": head,
        "headRefName": branch, "baseRefName": "main", "mergeable": "MERGEABLE",
        "mergeStateStatus": "CLEAN", "reviewDecision": "", "statusCheckRollup": [],
        "headRepositoryOwner": {"login": "jane"}, "updatedAt": "2026-12-25T10:00:00Z",
    })
}

struct Test {
    _tmp: tempfile::TempDir,
    here: Checkout,
    hub: Arc<Mutex<Hub>>,
    gh: Gh,
}

/// A checkout of `jane/app` on `main`, and the server's branches as the last fetch left them.
fn test() -> Test {
    let tmp = tempfile::tempdir().unwrap();
    let here = Checkout::new(tmp.path());
    let git = |args: &[&str]| plain(&here.dir, args);
    git(&["remote", "add", "origin", "https://github.com/jane/app.git"]);
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&["update-ref", "refs/remotes/origin/next", "HEAD"]);
    let hub: Arc<Mutex<Hub>> = Arc::default();
    let asked = hub.clone();
    let run = Box::new(move |call: &Call| asked.lock().unwrap().answer(call));
    let gh = Gh::new(run, tmp.path().to_str().unwrap());
    Test { _tmp: tmp, here, hub, gh }
}

impl Test {
    fn git(&self, args: &[&str]) -> String {
        plain(&self.here.dir, args)
    }

    /// A commit on the new branch `name`.
    fn branch(&self, name: &str) -> String {
        self.git(&["checkout", "-qb", name]);
        self.here.write("b.txt", name);
        self.here.commit("Add b\n\nIt was missing.")
    }

    /// As a push leaves it.
    fn published(&self, name: &str) {
        self.git(&["update-ref", &format!("refs/remotes/origin/{name}"), "HEAD"]);
    }

    fn look(&self, last: Option<&PullRequest>) -> Result<Found, Trouble> {
        let status = self.here.changes().status;
        let standing = self.here.git.standing(&self.here.at, status.branch.as_deref()).unwrap();
        let ask = Ask { at: self.here.at.clone(), standing, head: status.oid };
        self.gh.look(&self.here.git, &ask, last, &Watch::default())
    }

    fn blank(&self) -> Blank {
        match self.look(None) {
            Ok(Found::None(blank)) => *blank,
            other => panic!("{other:?}"),
        }
    }

    fn shown(&self, last: Option<&PullRequest>) -> PullRequest {
        match self.look(last) {
            Ok(Found::Pull(shown)) => shown.pull,
            other => panic!("{other:?}"),
        }
    }

    fn add(&self, pull: Value) {
        self.hub.lock().unwrap().pulls.push(pull);
    }

    fn fail(&self, how: Result<(i32, &'static str), Failed>) {
        self.hub.lock().unwrap().fails = Some(how);
    }

    /// What gh was asked since the last look, each as far as its flags' values.
    fn asked(&self) -> Vec<String> {
        let calls = std::mem::take(&mut self.hub.lock().unwrap().calls);
        let words = |call: &String| call.split(' ').take(2).collect::<Vec<_>>().join(" ");
        calls.iter().map(words).collect()
    }
}

#[test]
fn a_branch_is_looked_up_by_where_it_was_pushed() {
    let test = test();
    assert_eq!(test.look(None), Ok(Found::Default));
    let tip = test.branch("feat/login");
    assert_eq!(test.look(None), Ok(Found::Unpublished));
    assert_eq!(test.asked(), ["repo view"], "what a repository allows is asked once");
    test.published("feat/login");
    let blank = test.blank();
    assert_eq!((&*blank.proposal.title, &*blank.proposal.text), ("Add b", "It was missing."));
    assert_eq!(blank.proposal.commits, Some(1));
    assert_eq!(blank.bases, ["main", "next"], "not into itself");
    // Last year's branch of that name.
    test.add(pull(1, "feat/login", "MERGED", "0123"));
    test.blank();
    test.add(pull(2, "feat/login", "OPEN", "0123"));
    let shown = test.shown(None);
    assert_eq!((shown.number, shown.stage), (2, Stage::Open));
    // The one that is open is read again without a search.
    test.asked();
    test.shown(Some(&shown));
    assert_eq!(test.asked(), ["pr view"]);
    // It was taken in and its branch deleted there.
    test.hub.lock().unwrap().pulls[1] = pull(2, "feat/login", "MERGED", &tip);
    test.git(&["config", "branch.feat/login.remote", "origin"]);
    test.git(&["config", "branch.feat/login.merge", "refs/heads/feat/login"]);
    test.git(&["update-ref", "-d", "refs/remotes/origin/feat/login"]);
    assert_eq!(test.shown(Some(&shown)).stage, Stage::Merged);
    // And went on here.
    test.here.write("c.txt", "c");
    test.here.commit("More");
    assert_eq!(test.look(None), Ok(Found::Unpublished));
    test.git(&["remote", "set-url", "origin", "/srv/app.git"]);
    assert_eq!(test.look(None), Ok(Found::NoGitHub));
}

#[test]
fn a_pull_request_is_made_once_whatever_gh_says() {
    let test = test();
    test.branch("feat/login");
    test.published("feat/login");
    let blank = test.blank();
    let new = New {
        title: "--web \"x\"".into(),
        text: "Why\n--draft".into(),
        base: "next".into(),
        draft: true,
    };
    test.asked();
    let made = test.gh.create(&blank, &new, &Watch::default()).unwrap();
    assert_eq!(made.number, 1);
    assert_eq!(test.asked(), ["pr create", "pr view"]);
    // No answer, though GitHub made it.
    test.hub.lock().unwrap().pulls.clear();
    test.fail(Err(Failed::TimedOut));
    assert_eq!(test.gh.create(&blank, &new, &Watch::default()).unwrap().number, 1);
    assert_eq!(test.asked(), ["pr create", "pr list", "pr view"]);
    // It was there before.
    test.hub.lock().unwrap().pulls[0] = pull(1, "feat/login", "OPEN", "0123");
    test.fail(Ok((
        1,
        "a pull request for branch \"feat/login\" into branch \"main\" already exists:",
    )));
    assert_eq!(test.gh.create(&blank, &new, &Watch::default()).unwrap().number, 1);
    // Nothing was made.
    test.hub.lock().unwrap().pulls.clear();
    test.fail(Err(Failed::Spawn));
    let failed = test.gh.create(&blank, &new, &Watch::default());
    assert_eq!(failed, Err(Trouble::NoGh));
}

/// Every value stands in its own argument, behind its flag: none is taken for another flag.
#[test]
fn what_the_user_writes_is_never_a_flag() {
    let test = test();
    test.branch("feat/login");
    test.published("feat/login");
    let blank = test.blank();
    let new = New { title: "--web".into(), text: "-".into(), base: "main".into(), draft: false };
    test.gh.create(&blank, &new, &Watch::default()).unwrap();
    let calls = std::mem::take(&mut test.hub.lock().unwrap().calls);
    let made = calls.iter().find(|call| call.starts_with("pr create")).unwrap();
    assert_eq!(
        made,
        "pr create --repo=github.com/jane/app --head=feat/login --base=main --title=--web \
         --body-file=- < -"
    );
}

#[test]
fn it_is_merged_as_it_was_shown() {
    let test = test();
    let tip = test.branch("feat/login");
    test.published("feat/login");
    test.add(pull(1, "feat/login", "OPEN", &tip));
    let shown = test.shown(None);
    // GitHub merged it, and the answer got lost.
    test.hub.lock().unwrap().calls.clear();
    test.fail(Err(Failed::TimedOut));
    assert_eq!(test.gh.merge(&shown, Way::Squash), Ok(Taken::Merged));
    let first = test.hub.lock().unwrap().calls[0].clone();
    let want = format!("pr merge 1 --squash --match-head-commit={tip} --repo=github.com/jane/app");
    assert_eq!(first, want);
    // It said no, and GitHub has it open still.
    test.hub.lock().unwrap().pulls[0]["state"] = json!("OPEN");
    test.fail(Ok((1, "GraphQL: Head branch was modified. Review and try the merge again.")));
    let no = "Head branch was modified. Review and try the merge again.";
    assert_eq!(test.gh.merge(&shown, Way::Squash), Err(Trouble::Failed(no.into())));
    // It said yes, and merges it later.
    test.hub.lock().unwrap().queue = true;
    assert_eq!(test.gh.merge(&shown, Way::Squash), Ok(Taken::Queued));
    test.hub.lock().unwrap().queue = false;
    assert_eq!(test.gh.merge(&shown, Way::Squash), Ok(Taken::Merged));
}

#[test]
fn a_limit_stops_all_questions() {
    let test = test();
    test.fail(Ok((1, "HTTP 403: API rate limit exceeded for user ID 1.")));
    let limited = |found: Result<Found, Trouble>| matches!(found, Err(Trouble::Limited(_)));
    assert!(limited(test.look(None)));
    assert_eq!(test.asked(), ["repo view"]);
    assert!(limited(test.look(None)));
    assert!(test.asked().is_empty(), "GitHub was asked again");
}

/// A remote at any other host counts only once gh is signed in there.
#[test]
fn another_host_is_asked_about_once() {
    let test = test();
    test.git(&["remote", "set-url", "origin", "git@git.example:jane/app.git"]);
    let no = "You are not logged into any accounts on git.example\n";
    test.fail(Ok((1, no)));
    assert_eq!(test.look(None), Ok(Found::NoGitHub));
    assert_eq!(test.asked(), ["auth status"]);
    assert_eq!(test.look(None), Ok(Found::NoGitHub));
    assert!(test.asked().is_empty());
    // The user signed in and asks again.
    test.gh.ask_hosts_again();
    assert_eq!(test.look(None), Ok(Found::Default));
    assert_eq!(test.asked(), ["auth status", "repo view"]);
}

/// Without the user's trust git tells nothing, and so nothing is asked.
#[test]
fn an_untrusted_repository_is_asked_nothing() {
    let test = test();
    let git = trunkr_git::service::Git::new(
        Box::new(run_git),
        trunkr_git::trust::TrustStore::open(None, trunkr_config::repair::Platform::current()),
    );
    let at = test.here.at.clone();
    let standing = test.here.git.standing(&at, Some("main")).unwrap();
    let ask = Ask { at: at.clone(), standing, head: "aa".into() };
    let found = test.gh.look(&git, &ask, None, &Watch::default());
    assert!(matches!(found, Err(Trouble::Failed(_))), "{found:?}");
    assert!(test.asked().is_empty());
    assert!(git.proposal(&at, "origin", "main", "x").is_err());
    assert!(git.branches_at(&at, "origin").is_err());
}
