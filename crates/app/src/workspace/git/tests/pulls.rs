//! The pull request of a branch in the tab Git: a real git, whose remote is a repository on this
//! disk that passes for one at GitHub, and a gh of the test's own.

use super::*;
use crate::git_panel::use_gh;
use crate::workspace::projects::tests::shown;
use serde_json::Value;
use trunkr_git::pulls::Mark;

const APP: &str = "https://github.com/jane/app.git";

/// A GitHub with one repository and at most one pull request, and how it was asked.
#[derive(Default)]
pub(super) struct Hub {
    pub(super) pull: Option<Value>,
    /// What was written at it.
    pub(super) talk: Value,
    pub(super) calls: Vec<String>,
    /// The end of the log of every job.
    pub(super) log: String,
    /// Why nothing is answered.
    down: Option<&'static str>,
}

impl Hub {
    fn answer(&mut self, call: &Call) -> Output {
        self.calls.push(call.args.join(" "));
        if let Some(why) = self.down {
            return Output { code: 1, stderr: why.into(), ..Output::default() };
        }
        let value = |flag: &str| call.args.iter().find_map(|arg| arg.strip_prefix(flag));
        let stdout = match call.args[..2] {
            ["repo", "view"] => json!({
                "defaultBranchRef": {"name": "main"}, "isArchived": false,
                "squashMergeAllowed": true, "mergeCommitAllowed": true,
                "rebaseMergeAllowed": false, "viewerPermission": "ADMIN",
            })
            .to_string(),
            ["pr", "list"] => {
                let head = value("--head=").unwrap();
                let of = |pull: &&Value| pull["headRefName"] == head;
                json!(self.pull.iter().filter(of).collect::<Vec<_>>()).to_string()
            }
            ["pr", "view"] => self.pull.clone().unwrap().to_string(),
            ["pr", "create"] => {
                let mut pull = pull(7, value("--head=").unwrap(), "?");
                pull["title"] = json!(value("--title=").unwrap());
                pull["baseRefName"] = json!(value("--base=").unwrap());
                self.pull = Some(pull);
                "https://github.com/jane/app/pull/7\n".into()
            }
            ["pr", "merge"] => {
                self.pull.as_mut().unwrap()["state"] = json!("MERGED");
                String::new()
            }
            ["run", "view"] => self.log.clone(),
            ["api", "graphql"] if call.args.iter().any(|arg| arg.contains("TrunkrTalk")) => {
                let nothing = json!({"body": "", "author": {"login": "jane"}});
                let talk = if self.talk.is_null() { &nothing } else { &self.talk };
                json!({"data": {"repository": {"pullRequest": talk}}}).to_string()
            }
            // What the rows of the sidebar ask, for each of their branches.
            ["api", "graphql"] => {
                let asked = call.args.iter().filter_map(|arg| arg.split_once('='));
                let branches = asked.filter(|(key, _)| key.starts_with('b'));
                let of = |(key, branch): (&str, &str)| {
                    let its = self.pull.iter().filter(|pull| pull["headRefName"] == branch);
                    (key.to_owned(), json!({"nodes": its.collect::<Vec<_>>()}))
                };
                let found: serde_json::Map<String, Value> = branches.map(of).collect();
                json!({"data": {"repository": found}}).to_string()
            }
            _ => String::new(),
        };
        Output { stdout, ..Output::default() }
    }
}

pub(super) fn pull(number: u64, branch: &str, head: &str) -> Value {
    json!({
        "number": number, "title": "Add b", "state": "OPEN", "isDraft": false, "headRefOid": head,
        "headRefName": branch, "baseRefName": "main", "mergeable": "MERGEABLE",
        "mergeStateStatus": "CLEAN", "reviewDecision": "", "statusCheckRollup": [],
        "headRepositoryOwner": {"login": "jane"}, "updatedAt": "2026-12-25T10:00:00Z",
    })
}

pub(super) fn check(name: &str, conclusion: &str, job: u64) -> Value {
    let status = if conclusion.is_empty() { "IN_PROGRESS" } else { "COMPLETED" };
    json!({
        "__typename": "CheckRun", "name": name, "workflowName": "ci", "status": status,
        "conclusion": conclusion, "startedAt": "2026-12-25T10:00:00Z",
        "completedAt": "2026-12-25T10:01:05Z",
        "detailsUrl": format!("https://github.com/jane/app/actions/runs/5/job/{job}"),
    })
}

/// `shop` on the new branch `login` with one commit more than `main`, and `far` for GitHub.
pub(super) fn at_github(all: &[String; 3], cx: &mut TestAppContext) -> Arc<Mutex<Hub>> {
    with_remote(all, cx);
    let [shop, far, _] = all;
    git(shop, &["push", "-q", "origin", "main"]);
    git(shop, &["checkout", "-qb", "login"]);
    commit(shop, "b.txt", "b\n", "Add b\n\nIt was missing.");
    let far = far.clone();
    let run = move |call: &Call| {
        let mut out = run_git(call)?;
        if call.args.ends_with(&["remote", "-v"]) {
            out.stdout = out.stdout.replace(&far, APP);
        }
        Ok(out)
    };
    let mut store = TrustStore::open(None, Platform::current());
    store.trust(shop);
    let hub: Arc<Mutex<Hub>> = Arc::default();
    let asked = hub.clone();
    cx.update(|cx| {
        use_git(Git::new(Box::new(run), store), cx);
        use_gh(Box::new(move |call| Ok(asked.lock().unwrap().answer(call))), cx);
    });
    hub
}

/// The tab Git of `shop`, in a window the user is in.
pub(super) fn in_front<'a>(
    shop: &String,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let (view, cx) = tabs_in(&[shop], cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (view, cx)
}

/// The first words of what gh was asked since the last look, but for what the rows of the sidebar ask.
fn asked(hub: &Arc<Mutex<Hub>>) -> Vec<String> {
    let mut calls = std::mem::take(&mut hub.lock().unwrap().calls);
    calls.retain(|call| !call.starts_with("api graphql"));
    let words = |call: &String| call.split(' ').take(2).collect::<Vec<_>>().join(" ");
    calls.iter().map(words).collect()
}

pub(super) fn seen(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    draw(cx);
    cx.update(|_, cx| view.read(cx).git_panel.as_ref().unwrap().read(cx).pull_says(cx).0)
}

fn log(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Vec<String>> {
    draw(cx);
    cx.update(|_, cx| view.read(cx).git_panel.as_ref().unwrap().read(cx).pull_says(cx).1)
}

/// WHEN something is committed in a project that has no remote THEN the line that says so leads to
/// GitHub: there stands the command that puts it there, to be copied. Trunkr asks GitHub nothing.
#[gpui::test]
fn a_commit_that_goes_nowhere_is_shown_the_way_to_github(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let [shop] = &folders(&dir, ["shop"]);
    real_repository(shop, &[("a.txt", "a\n")], cx);
    let hub: Arc<Mutex<Hub>> = Arc::default();
    let asks = hub.clone();
    cx.update(|cx| use_gh(Box::new(move |call| Ok(asks.lock().unwrap().answer(call))), cx));
    std::fs::write(PathBuf::from(shop).join("a.txt"), "b\n").unwrap();
    let (view, cx) = in_front(shop, cx);
    draw(cx);
    click("git-message", cx);
    cx.simulate_input("Mine");
    click("git-next", cx);
    assert_eq!(said(&view, cx).as_deref(), Some("Committed 1 file"));
    click("git-offer", cx);
    assert_eq!(seen(&view, cx), ["This project is not on GitHub", "Copy command"]);
    click("button:pull-help", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("gh repo create --source=. --private --push"));
    assert_eq!(asked(&hub), Vec::<String>::new());
    // It is somewhere else by now: what is next there is a push.
    let far = PathBuf::from(shop).with_file_name("far").to_string_lossy().into_owned();
    git(shop, &["init", "-q", "--bare", &far]);
    git(shop, &["remote", "add", "lab", &far]);
    look_again(&view, cx);
    click("git-fetch", cx);
    assert_eq!(seen(&view, cx), ["This project is not on GitHub"]);
}

/// "Commit, push, pull request" on the branch everybody's work goes to asks for one of its own. That
/// goes to GitHub, and the form of the pull request is there; nothing is pushed to the other.
#[gpui::test]
fn a_pull_request_from_main_gets_a_branch_of_its_own(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    at_github(all, cx);
    let [shop, far, _] = all;
    git(shop, &["checkout", "-q", "main"]);
    git(shop, &["branch", "-q", "-u", "origin/main"]);
    let first = head(shop);
    std::fs::write(PathBuf::from(shop).join("a.txt"), "mine\n").unwrap();
    let (view, cx) = in_front(shop, cx);
    draw(cx);
    click("git-message", cx);
    cx.simulate_input("Fix the header");
    let branch = || git(shop, &["branch", "--show-current"]);
    for sure in [false, true] {
        click("git-ways", cx);
        click("menu-row-2", cx);
        assert_eq!(question(cx).as_deref(), Some("New branch for the pull request"));
        assert_eq!(branch(), "main");
        cx.simulate_keystrokes(if sure { "enter" } else { "escape" });
        draw(cx);
        assert_eq!((branch() == "main", head(shop) == first), (!sure, !sure));
    }
    assert_eq!(branch(), "fix-the-header");
    let at_far = |name: &str| git(far, &["log", "-1", "--format=%s", name]);
    assert_eq!(
        (at_far("main").as_str(), at_far("fix-the-header").as_str()),
        ("first", "Fix the header")
    );
    assert_eq!(git(shop, &["rev-parse", "main"]), first);
    assert_eq!(seen(&view, cx)[..2], ["New", "Fix the header"]);
}

/// Nobody is asked to publish what is at GitHub by now, whatever GitHub says of it next.
#[gpui::test]
fn a_pushed_branch_is_not_to_be_published(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    let hub = at_github(all, cx);
    let [shop, ..] = all;
    let (view, cx) = in_front(shop, cx);
    change(&view, cx, |ws, window, cx| ws.git_pull_request(&GitPullRequest, window, cx));
    assert_eq!(seen(&view, cx), ["Publish branch"]);
    hub.lock().unwrap().down = Some("error connecting to api.github.com");
    git(shop, &["push", "-q", "origin", "login"]);
    look_again(&view, cx);
    assert_eq!(seen(&view, cx), ["GitHub not reached", "Try again"]);
}

/// From a branch nobody has to one that is taken in: published, proposed with what its commit says,
/// pushed again before it is made, and merged as it was shown, after a question. The one button of
/// the changes leads on to it.
#[gpui::test]
fn a_pull_request_is_made_and_merged(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    let hub = at_github(all, cx);
    let [shop, far, _] = all;
    let (view, cx) = in_front(shop, cx);
    draw(cx);
    assert_eq!(asked(&hub), Vec::<String>::new(), "nobody looks at it");
    change(&view, cx, |ws, window, cx| ws.git_pull_request(&GitPullRequest, window, cx));
    assert_eq!(seen(&view, cx), ["Publish branch"]);
    click("button:pull-help", cx);
    assert_eq!(git(far, &["rev-parse", "login"]), head(shop));
    assert_eq!(seen(&view, cx), ["New", "Add b", "It was missing.", "main"]);
    click("git-part-changes", cx);
    assert_eq!(button(&view, cx), "Open pull request");
    click("git-next", cx);
    assert!(cx.debug_bounds("pull-title").is_some(), "the form does not show");

    commit(shop, "b.txt", "c\n", "More");
    look_again(&view, cx);
    let listed = "- Add b\n- More";
    assert_eq!(seen(&view, cx), ["New", "Login", listed, "main"], "until the user writes");
    asked(&hub);
    click("button:pull-create", cx);
    assert_eq!(git(far, &["rev-parse", "login"]), head(shop), "what is new goes first");
    assert_eq!(asked(&hub)[..2], ["pr create", "pr view"]);
    assert_eq!(said(&view, cx).as_deref(), Some("Created #7"));
    // The commit GitHub shows is not the one that is here: it was not told of a check run yet.
    hub.lock().unwrap().pull = Some(pull(7, "login", &head(shop)));
    click("git-fetch", cx);
    assert_eq!(seen(&view, cx), ["#7 Open", "No checks", "Now"]);
    click("git-part-changes", cx);
    assert_eq!(button(&view, cx), "Open #7");
    click("git-next", cx);
    assert!(cx.debug_bounds("button:pull-merge").is_some(), "it does not show");

    // What is not pushed would be left out of the merge.
    commit(shop, "b.txt", "d\n", "Still more");
    look_again(&view, cx);
    assert!(cx.debug_bounds("button:pull-merge").is_none());
    let tip = head(shop);
    hub.lock().unwrap().pull = Some(pull(7, "login", &tip));
    click("button:pull-push", cx);
    assert_eq!(git(far, &["rev-parse", "login"]), tip);
    assert!(asked(&hub).contains(&"pr view".to_owned()), "a push is reason to look");

    click("button:pull-merge", cx);
    click("menu-row-0", cx);
    assert_eq!(question(cx).as_deref(), Some("Squash and merge #7?"));
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!(asked(&hub), Vec::<String>::new());
    click("button:pull-merge", cx);
    click("menu-row-1", cx);
    assert_eq!(question(cx).as_deref(), Some("Merge #7?"));
    click("button:dialog-choice-1", cx);
    let calls = std::mem::take(&mut hub.lock().unwrap().calls);
    let merge = format!("pr merge 7 --merge --match-head-commit={tip} --repo=github.com/jane/app");
    assert_eq!(calls[0], merge, "the commit that was on screen");
    assert_eq!(seen(&view, cx)[0], "#7 Merged");
    assert_eq!(said(&view, cx).as_deref(), Some("Merged #7 into main"));
    // It goes by itself.
    cx.executor().advance_clock(std::time::Duration::from_secs(6));
    assert_eq!(said(&view, cx), None);
    assert!(cx.debug_bounds("button:pull-merge").is_none());
}

/// The push that goes first takes a while, and the user looks at something else by then: the pull
/// request is made all the same, by the gh of the disk its branch is on.
#[gpui::test]
fn a_pull_request_is_made_for_the_branch_it_was_asked_for(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    let [plain] = &folders(&dir, ["plain"]);
    let hub = at_github(all, cx);
    let [shop, far, _] = all;
    git(shop, &["push", "-q", "-u", "origin", "login"]);
    commit(shop, "b.txt", "c\n", "More");
    let (view, cx) = tabs_in(&[shop, plain], cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    draw(cx);
    click("git-part-pull", cx);
    click("pull-title", cx);
    asked(&hub);
    let enter = if cfg!(target_os = "macos") { "cmd-enter" } else { "ctrl-enter" };
    cx.update(|window, cx| {
        window.dispatch_keystroke(gpui::Keystroke::parse(enter).unwrap(), cx);
    });
    // The push has begun, and nothing of it has run yet.
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            ws.select_tab_of(2, window, cx);
            let context = ws.side_context(SideTab::Git);
            let panel = ws.git_panel.clone().unwrap();
            panel.update(cx, |panel, cx| panel.set_context(&context, window, cx));
        });
    });
    cx.run_until_parked();
    assert_eq!(says(&view, cx), ["This folder has no Git yet"]);
    assert_eq!(git(far, &["rev-parse", "login"]), head(shop), "it was pushed");
    assert_eq!(asked(&hub)[..1], ["pr create"]);
}

/// What the user wrote is not lost: not to what is committed, not to a branch looked at meanwhile,
/// not to a step that fails.
#[gpui::test]
fn what_is_written_for_a_pull_request_stays(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    let hub = at_github(all, cx);
    let [shop, ..] = all;
    git(shop, &["push", "-q", "-u", "origin", "login"]);
    let (view, cx) = in_front(shop, cx);
    draw(cx);
    click("git-part-pull", cx);
    assert_eq!(seen(&view, cx), ["New", "Add b", "It was missing.", "main"]);
    let title = cx.debug_bounds("pull-title").expect("no title");
    cx.simulate_click(title.center(), Modifiers::none());
    cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
    cx.simulate_input("My own words");
    commit(shop, "b.txt", "c\n", "More");
    look_again(&view, cx);
    let own = ["New", "My own words", "It was missing.", "main"];
    assert_eq!(seen(&view, cx), own);

    git(shop, &["checkout", "-q", "main"]);
    look_again(&view, cx);
    assert_eq!(seen(&view, cx), ["Pull requests start on another branch"]);
    git(shop, &["checkout", "-q", "login"]);
    look_again(&view, cx);
    assert_eq!(seen(&view, cx), own);

    hub.lock().unwrap().down = Some("HTTP 422: Validation Failed");
    let enter = if cfg!(target_os = "macos") { "cmd-enter" } else { "ctrl-enter" };
    click("pull-title", cx);
    cx.simulate_keystrokes(enter);
    let said = seen(&view, cx);
    assert_eq!(said[..4], own);
    assert_eq!(said[4], "HTTP 422: Validation Failed");
    assert_eq!(says(&view, cx)[0], "Problem");
    hub.lock().unwrap().down = None;
    click("button:pull-create", cx);
    assert_eq!(seen(&view, cx)[0], "#7 Open");
    assert_eq!(says(&view, cx), Vec::<String>::new(), "what went wrong is over");
}

/// What the user wrote for a pull request is there after a restart, a proposal is made anew, and once
/// it is created nothing of it is kept.
#[gpui::test]
fn what_is_written_for_a_pull_request_stays_when_the_app_ends(cx: &mut TestAppContext) {
    let (dir, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let all = &folders(&dir, ["shop", "far", "other"]);
    let _hub = at_github(all, cx);
    let [shop, ..] = all;
    git(shop, &["push", "-q", "-u", "origin", "login"]);
    let kept = || std::fs::read_to_string(data.path().join("git-drafts.json")).unwrap_or_default();
    let (view, cx1) = started(data.path(), shop, cx);
    click("git-part-pull", cx1);
    assert_eq!(seen(&view, cx1), ["New", "Add b", "It was missing.", "main"]);
    change(&view, cx1, |ws, _, cx| ws.flush(cx));
    assert_eq!(kept(), "", "nobody wrote it");
    click("pull-title", cx1);
    cx1.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
    cx1.simulate_input("My own words");
    change(&view, cx1, |ws, _, cx| ws.flush(cx));

    let (view, cx2) = started(data.path(), shop, cx);
    click("git-part-pull", cx2);
    assert_eq!(seen(&view, cx2), ["New", "My own words", "It was missing.", "main"]);
    click("button:pull-create", cx2);
    assert_eq!(seen(&view, cx2)[0], "#7 Open");
    change(&view, cx2, |ws, _, cx| ws.flush(cx));
    assert!(!kept().contains("My own words"), "{}", kept());
}

/// The checks that failed go to the agent with the ends of their logs; one alone opens over the
/// panes, and Esc closes it.
#[gpui::test]
fn a_failed_check_is_read_and_told(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    let hub = at_github(all, cx);
    let [shop, ..] = all;
    git(shop, &["push", "-q", "-u", "origin", "login"]);
    let mut open = pull(3, "login", &head(shop));
    open["statusCheckRollup"] =
        json!([check("lint", "SUCCESS", 1), check("test", "FAILURE", 2), check("slow", "", 3)]);
    hub.lock().unwrap().pull = Some(open);
    hub.lock().unwrap().log =
        "test\tRun tests\t2026-12-25T10:00:01.0000000Z assertion failed: 1 == 2\n".into();
    let (view, cx) = in_front(shop, cx);
    wait_until_ended(&view, cx);
    draw(cx);
    click("git-part-pull", cx);
    let tally = "1 failed \u{b7} 1 running \u{b7} 1 passed";
    assert_eq!(seen(&view, cx)[..2], ["#3 Open", tally]);
    // Those that passed need nobody.
    assert!(cx.debug_bounds("pull-check-1").is_some(), "one runs");
    assert!(cx.debug_bounds("pull-check-2").is_none());
    click("pull-passed", cx);
    assert!(cx.debug_bounds("pull-check-2").is_some());

    // A file's diff is in the same place: the log takes it over.
    std::fs::write(PathBuf::from(shop).join("a.txt"), "z\n").unwrap();
    look_again(&view, cx);
    click("git-part-changes", cx);
    click("git-row-a.txt", cx);
    assert!(diff(&view, cx).is_some());
    click("git-part-pull", cx);
    asked(&hub);
    click("pull-check-0", cx);
    assert_eq!(asked(&hub), ["run view"]);
    let lines = ["Run tests", "assertion failed: 1 == 2"].map(str::to_owned).to_vec();
    assert_eq!((log(&view, cx), diff(&view, cx)), (Some(lines), None));
    // Find goes through it, and Esc closes the bar before the log.
    let found = |cx: &mut VisualTestContext| panel(&view, cx, |panel, cx| panel.log_finds(cx));
    super::finding::look_for("ed", cx);
    assert_eq!(found(cx), Some((Some("ed".into()), 1)));
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("s");
    let steps = (0..4).map(|_| {
        cx.simulate_keystrokes("enter");
        found(cx).unwrap().1
    });
    assert_eq!(steps.collect::<Vec<_>>(), [2; 4]);
    cx.simulate_keystrokes("escape");
    assert_eq!(found(cx), None);
    assert!(log(&view, cx).is_some());
    claude_waits(&view, cx);
    let told = "1 check failed on pull request #3 (branch login). Find out why";
    click("button:log-tell", cx);
    let got = claude_got(&view, cx);
    assert!(got.starts_with(told) && got.contains("> assertion failed: 1 == 2"), "{got}");
    click("button:log-again", cx);
    assert!(asked(&hub).contains(&"run rerun".to_owned()));
    let close = cx.debug_bounds("button:log-copy").expect("no head");
    cx.simulate_click(close.center(), Modifiers::none());
    cx.simulate_keystrokes("escape");
    assert_eq!(log(&view, cx), None);

    claude_waits(&view, cx);
    click("button:pull-tell", cx);
    let got = claude_got(&view, cx);
    assert!(got.starts_with(told) && got.contains("> assertion failed: 1 == 2"), "{got}");
}

/// Tab leads through the checks and Enter opens one. Esc in its log comes back to it, and Tab goes on
/// to the next.
#[gpui::test]
fn the_checks_are_read_with_the_keyboard_alone(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    let hub = at_github(all, cx);
    let [shop, ..] = all;
    git(shop, &["push", "-q", "-u", "origin", "login"]);
    let mut open = pull(3, "login", &head(shop));
    open["statusCheckRollup"] = json!([
        check("lint", "FAILURE", 1),
        check("test", "FAILURE", 2),
        check("build", "SUCCESS", 3)
    ]);
    hub.lock().unwrap().pull = Some(open);
    let (view, cx) = in_front(shop, cx);
    draw(cx);
    change(&view, cx, |ws, window, cx| ws.git_pull_request(&GitPullRequest, window, cx));
    assert_eq!(seen(&view, cx)[0], "#3 Open");
    asked(&hub);
    // "Open on GitHub" and "All of this branch" come before them.
    for (keys, job) in [("tab tab tab enter", "--job=1"), ("tab enter", "--job=2")] {
        cx.simulate_keystrokes(keys);
        assert!(log(&view, cx).is_some(), "{keys}");
        let calls = std::mem::take(&mut hub.lock().unwrap().calls);
        assert!(calls.iter().any(|call| call.contains(job)), "{keys}: {calls:?}");
        cx.simulate_keystrokes("escape");
        assert_eq!(log(&view, cx), None);
    }
    // The menu key opens the menu of the row it is at: its log, then what failed run again.
    cx.simulate_keystrokes("shift-f10");
    menu_at("pull-check-1", cx);
    asked(&hub);
    click("menu-row-1", cx);
    let calls = asked(&hub);
    assert!(calls.contains(&"run rerun".to_owned()), "{calls:?}");
    assert!(cx.debug_bounds("pull-check-2").is_none());
    cx.simulate_keystrokes("tab enter");
    draw(cx);
    assert!(cx.debug_bounds("pull-check-2").is_some(), "those that passed are listed");
}

/// GitHub is asked while somebody looks, not again for what was just said, and no more than once at
/// a time. What it said stays while it says nothing new.
#[gpui::test]
fn github_is_asked_while_somebody_looks(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    let hub = at_github(all, cx);
    let [shop, ..] = all;
    git(shop, &["push", "-q", "-u", "origin", "login"]);
    hub.lock().unwrap().pull = Some(pull(3, "login", &head(shop)));
    let (view, cx) = in_front(shop, cx);
    draw(cx);
    // The one button of the changes goes by it too.
    assert_eq!(asked(&hub), ["repo view", "pr list", "pr view"]);
    assert_eq!(button(&view, cx), "Open #3");
    click("git-part-pull", cx);
    click("git-part-changes", cx);
    click("git-part-pull", cx);
    look_again(&view, cx);
    cx.executor().advance_clock(Duration::from_secs(4));
    draw(cx);
    assert_eq!(asked(&hub), Vec::<String>::new());
    // An agent there may have pushed, or answered a review.
    let rest = |view: &Entity<Workspace>, cx: &mut VisualTestContext| {
        let panel = cx.update(|_, cx| view.read(cx).git_panel.clone().unwrap());
        cx.update(|_, cx| panel.update(cx, |panel, cx| panel.agent_rested(cx)));
        draw(cx);
    };
    rest(&view, cx);
    assert_eq!(asked(&hub), ["pr view"]);
    click("git-fetch", cx);
    assert_eq!(asked(&hub), ["pr view"]);
    click("git-part-history", cx);
    rest(&view, cx);
    assert_eq!(asked(&hub), Vec::<String>::new());

    click("git-part-pull", cx);
    asked(&hub);
    hub.lock().unwrap().down = Some("error connecting to api.github.com");
    click("git-fetch", cx);
    let old = ["#3 Open", "No checks", "Now", "GitHub not reached"];
    assert_eq!(seen(&view, cx), old);
    hub.lock().unwrap().down = Some("To get started with GitHub CLI, please run:  gh auth login");
    click("git-fetch", cx);
    assert_eq!(seen(&view, cx), ["Not signed in to GitHub", "Copy command"]);
    click("button:pull-help", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("gh auth login --hostname github.com"));
}

/// The row of a worktree says what is not committed there, and marks its pull request, without a pane
/// in it. A click on the mark shows that; merged at GitHub, its branch counts as merged from then on.
#[gpui::test]
fn a_worktrees_row_says_how_its_work_stands(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let all = &folders(&dir, ["shop", "far", "other"]);
    let hub = at_github(all, cx);
    let [shop, ..] = all;
    let pay = PathBuf::from(shop).with_file_name("pay").to_string_lossy().into_owned();
    git(shop, &["worktree", "add", "-q", "-b", "pay", &pay, "main"]);
    commit(&pay, "pay.txt", "one\n", "Pay");
    git(&pay, &["push", "-q", "-u", "origin", "pay"]);
    commit(&pay, "pay.txt", "one\ntwo\n", "Pay again");
    std::fs::write(PathBuf::from(&pay).join("a.txt"), "a\nb\nc\n").unwrap();
    let mut open = pull(5, "pay", &head(&pay));
    open["commits"] = json!({"nodes": [{"commit": {"statusCheckRollup": {"state": "FAILURE"}}}]});
    hub.lock().unwrap().pull = Some(open);
    let (view, cx) = in_front(shop, cx);
    let row = |view: &Entity<Workspace>, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let work = ws.work_at((0, 1));
            let pull = work.pull.map(|pull| (pull.number, pull.mark()));
            (work.files.added, work.apart.ahead, pull)
        })
    };
    let until = |wanted, cx: &mut VisualTestContext| {
        let from = std::time::Instant::now();
        while row(&view, cx) != wanted {
            assert!(from.elapsed() < Duration::from_secs(20), "{:?}", row(&view, cx));
            std::thread::sleep(Duration::from_millis(20));
            cx.executor().advance_clock(Duration::from_secs(3));
            change(&view, cx, |ws, _, cx| ws.look_at_work(cx));
        }
    };
    until((2, 1, Some((5, Mark::Failed))), cx);
    let texts = shown(cx);
    let has = |text: &str| texts.iter().any(|line| line == text);
    assert!(has("+2") && has("\u{2191}1"), "{texts:?}");

    let mark: &'static str = format!("row-pull-{shop}-{pay}").leak();
    click(mark, cx);
    assert_eq!(cx.update(|_, cx| view.read(cx).chosen_spot()), Some((0, 1)));
    let from = std::time::Instant::now();
    while seen(&view, cx).first().is_none_or(|first| first != "#5 Open") {
        assert!(from.elapsed() < Duration::from_secs(20), "{:?}", seen(&view, cx));
        std::thread::sleep(Duration::from_millis(20));
        cx.executor().advance_clock(Duration::from_millis(200));
    }

    hub.lock().unwrap().pull.as_mut().unwrap()["state"] = json!("MERGED");
    click("git-fetch", cx);
    until((2, 1, Some((5, Mark::Merged))), cx);
    let merged = cx.update(|_, cx| {
        let git = service_on(&trunkr_git::service::Disk::Here, cx);
        git.removal_check(shop, &pay).unwrap().branch
    });
    assert_eq!(merged, Some(("pay".to_owned(), true)));
}
