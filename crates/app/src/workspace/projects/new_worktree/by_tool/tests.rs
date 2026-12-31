//! What a user sees of a worktree an agent asks for, on a real git.

use std::fs;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use trunkr_core::agent_tools::create_worktree_args;

use super::*;
use crate::agent_tools::ToolRequest;
use crate::workspace::agent_asks::tests::{asked, card_of, click_of};
use crate::workspace::projects::clone::tests::until;
use crate::workspace::projects::tests::{change, folders, plain, real_repository, tab, window_in};

/// A window on the project "Shop" in `shop`, a repository the user trusts, with the loose tab of pane 1
/// elsewhere.
fn on<'a>(
    root: &tempfile::TempDir,
    shop: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    real_repository(shop, true, cx);
    let shell = if cfg!(windows) { "cmd" } else { "sh" };
    let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop, "shell": shell}]);
    let elsewhere = root.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let tabs = vec![tab(1, "1", &elsewhere.to_string_lossy(), None)];
    let data = root.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let (view, cx) = window_in(&data, entries, tabs, cx);
    cx.update(|window, _| window.activate_window());
    crate::workspace::ssh_exit::wait_until_ended(&view, cx);
    until(&view, cx, |ws| ws.projects.built[0].git == GitState::Repo);
    (view, cx)
}

/// Pane 1's agent calls `create_worktree` with `args`; what it hears comes once git was asked.
fn create(view: &Entity<Workspace>, args: Value, cx: &mut VisualTestContext) -> Receiver<Outcome> {
    let ask = create_worktree_args(&args).unwrap();
    let until = Instant::now() + Duration::from_secs(600);
    asked(view, |reply| ToolRequest::CreateWorktree { pane: 1, ask, until, reply }, cx)
}

/// The same for a call no card comes of.
fn refused(view: &Entity<Workspace>, args: Value, cx: &mut VisualTestContext) -> Outcome {
    let heard = create(view, args, cx);
    let answer = heard.recv_timeout(Duration::from_secs(60)).unwrap();
    assert!(card_of(view, 1, cx).is_none(), "{answer:?}");
    answer
}

/// The card says all of it, nothing is made before the click, and then the worktree is under its
/// project, the user still where they were. A folded project opens for it.
#[gpui::test]
fn an_agent_gets_a_worktree_with_one_click(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop] = &folders(&root, ["shop"]);
    let (view, cx) = on(&root, shop, cx);
    plain(shop, &["branch", "next"]);
    let args = json!({"project": "shop", "branch": "fix/login", "base": "next"});
    let heard = create(&view, args, cx);
    let (title, lines, button) = card_of(&view, 1, cx).expect("no card came up");
    assert_eq!((title.as_str(), button), ("Create worktree fix/login?", "Create"));
    assert_eq!(lines[..2], ["Shop", "From next"]);
    assert!(lines[2].starts_with("Into ") && lines.len() == 3, "{lines:?}");
    assert_eq!(plain(shop, &["branch", "--list", "fix/login"]), "", "made before the click");

    click_of(1, "Create", cx);
    until(&view, cx, |ws| ws.projects.built[0].checkouts.len() == 2);
    let folder = cx.update(|_, cx| {
        let ws = view.read(cx);
        assert!(ws.projects.pending.is_empty());
        assert!(ws.place_of_tab(0).is_none() && ws.tabs.count() == 1, "it took the user away");
        assert_eq!(ws.messages(), [("fix/login".to_owned(), "Created".to_owned())]);
        ws.projects.built[0].checkouts[1].folder.clone()
    });
    assert!(Path::new(&folder).join("a.txt").is_file());
    let answer = heard.try_recv().unwrap();
    assert!(!answer.is_error && answer.text.contains(&folder), "{answer:?}");

    let there = refused(&view, json!({"project": "Shop", "branch": "fix/login"}), cx);
    assert!(there.text.contains("checked out already") && !there.is_error, "{there:?}");
    assert!(!there.text.contains(":/"), "{there:?}");
}

/// What there is nothing to ask the user about is said at once, in words that tell what to give
/// instead.
#[gpui::test]
fn a_worktree_there_can_be_none_of_is_refused_in_words(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop] = &folders(&root, ["shop"]);
    let (view, cx) = on(&root, shop, cx);
    plain(shop, &["branch", "next"]);
    for (args, says) in [
        (json!({"branch": "x"}), "This tab is in no project"),
        (
            json!({"branch": "x", "project": "Blog"}),
            "No project is called \"Blog\". There are: \"Shop\"",
        ),
        (
            json!({"branch": "x", "project": "Shop", "base": "nope"}),
            "There are: \"main\", \"next\".",
        ),
        (json!({"branch": "next", "project": "Shop", "base": "main"}), "Leave out `base`"),
        (json!({"branch": "next/one", "project": shop}), "beside \"next\""),
    ] {
        let answer = refused(&view, args.clone(), cx);
        assert!(answer.is_error && answer.text.contains(says), "{args}: {answer:?}");
    }
    // Agents say what the folder is called as well.
    cx.update(|_, cx| view.update(cx, |ws, _| ws.projects.built[0].name = "Till".into()));
    let answer = refused(&view, json!({"branch": "next", "project": "shop", "base": "main"}), cx);
    assert!(answer.text.contains("Leave out `base`"), "{answer:?}");
    // Nor is git asked in a repository the user has not trusted.
    for (state, says) in [(GitState::Untrusted, "only they can"), (GitState::Folder, "no git")] {
        cx.update(|_, cx| view.update(cx, |ws, _| ws.projects.built[0].git = state));
        let answer = refused(&view, json!({"branch": "x", "project": "shop"}), cx);
        assert!(answer.is_error && answer.text.contains(says), "{answer:?}");
    }
}

/// With a brief an agent starts in the worktree, in a tab behind the user's, as the helper of the one
/// that asked. Declined, the brief is gone from the disk with it.
#[gpui::test]
fn an_agent_starts_in_the_worktree_it_was_made_for(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop] = &folders(&root, ["shop"]);
    let (view, cx) = on(&root, shop, cx);
    let briefs = root.path().join("data").join(trunkr_pulse::handoff::HANDOFFS_DIR);
    let kept = || fs::read_dir(&briefs).map(|all| all.count()).unwrap_or_default();
    // Without the agents' status nobody can tell when the new one is ready: refused at once.
    let brief = json!({"project": "Shop", "branch": "fix/login", "brief": "# Fix login"});
    assert!(refused(&view, brief, cx).text.contains("Agent status is off"));
    let on = crate::pulse::PulseSettings(json!({"enabled": true}));
    cx.update(|_, cx| cx.set_global(on));
    let args =
        || json!({"project": "Shop", "branch": "fix/login", "brief": "# Fix login\nThe steps"});
    let heard = create(&view, args(), cx);
    let (_, lines, _) = card_of(&view, 1, cx).expect("no card came up");
    assert_eq!(lines[4..], ["Brief # Fix login", "The steps"]);
    assert_eq!(kept(), 1);
    click_of(1, "No", cx);
    assert_eq!(heard.try_recv().unwrap().text, "The user declined.");
    assert_eq!(kept(), 0);

    let heard = create(&view, args(), cx);
    click_of(1, "Create", cx);
    until(&view, cx, |ws| ws.tabs.count() == 2);
    cx.update(|_, cx| {
        let ws = view.read(cx);
        assert_eq!(ws.active, 1, "it took the user away");
        let place = ws.place_of_tab(1).expect("its tab is in no project");
        assert_eq!(place.folder, ws.projects.built[0].checkouts[1].folder);
        let new = ws.panes_in_tab(1)[0];
        assert_eq!(ws.panes[&new].cwd, Path::new(&place.folder));
        assert_eq!(ws.pane_label(new, cx), "Fix login");
    });
    let answer = heard.try_recv().unwrap().text;
    assert!(answer.contains("A new agent starts") && answer.contains("fix/login"), "{answer}");
    assert_eq!(kept(), 1);
}

/// The files and the command the user picked for the project's worktrees stand on the card. The command
/// runs in what an agent asked for as in the user's own, and an agent starts there only after it.
#[gpui::test]
fn what_an_agent_asks_for_is_set_up_as_the_users_own(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop] = &folders(&root, ["shop"]);
    let (view, cx) = on(&root, shop, cx);
    fs::write(Path::new(shop).join(".git/info/exclude"), ".env\n").unwrap();
    fs::write(Path::new(shop).join(".env"), "KEY=1\n").unwrap();
    cx.update(|_, cx| cx.set_global(crate::pulse::PulseSettings(json!({"enabled": true}))));
    change(&view, cx, |ws, _, cx| {
        let project = ws.projects.built[0].clone();
        ws.keep_setup(&project, Setup::new([".env".to_owned()], "echo set> made.txt"), cx);
    });
    for (branch, brief, tabs, says) in [
        ("fix/one", None, 1, "echo runs there now"),
        ("fix/two", Some("# Fix two"), 2, "echo runs there first"),
    ] {
        let heard = create(&view, json!({"project": "Shop", "branch": branch, "brief": brief}), cx);
        let (_, lines, _) = card_of(&view, 1, cx).expect("no card came up");
        assert_eq!(lines[3..5], ["Copies .env", "Runs echo set> made.txt"], "{lines:?}");
        click_of(1, "Create", cx);
        let made = |ws: &Workspace| {
            let there = ws.projects.built[0].checkouts.iter();
            let mut there = there.filter(|at| at.branch.as_deref() == Some(branch));
            there.next().map(|at| PathBuf::from(&at.folder))
        };
        until(&view, cx, |ws| {
            made(ws).is_some_and(|at| at.join("made.txt").is_file()) && ws.tabs.count() == tabs
        });
        let folder = cx.update(|_, cx| made(view.read(cx))).unwrap();
        assert!(folder.join(".env").is_file(), "its file was not copied");
        let answer = heard.try_recv().unwrap();
        assert!(!answer.is_error && answer.text.contains(says), "{answer:?}");
    }
}
