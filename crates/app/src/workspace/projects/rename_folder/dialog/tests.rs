//! "Rename project" with its two ticks, over the disk, the git and the GitHub of the folder's tests: that
//! last one is made up.

use std::sync::Mutex;

use gpui::{TestAppContext, VisualTestContext};
use serde_json::json;
use trunkr_git::run::{Call, Failed, Output};

use super::super::super::clone::tests::{draw, title, until};
use super::super::super::tests::{change, plain, shown};
use super::super::tests::{Shop, is_linked, is_over, open, press_message, project, said};
use super::*;
use crate::git_panel::use_gh;

type Cx = VisualTestContext;

/// What GitHub calls the repository, what it says to another name, and those it was asked for.
struct Hub {
    name: String,
    refuses: Option<&'static str>,
    asked: Vec<String>,
}

/// The repository of `shop` is at a GitHub that has it as "shop" too.
fn at_github(shop: &Shop, cx: &mut Cx) -> Arc<Mutex<Hub>> {
    let address = "https://github.com/jane/shop.git";
    plain(&shop.at("shop"), &["remote", "add", "origin", address]);
    let hub = Hub { name: "shop".into(), refuses: None, asked: Vec::new() };
    let hub = Arc::new(Mutex::new(hub));
    let own = hub.clone();
    let answer = move |call: &Call| -> Result<Output, Failed> {
        let mut hub = own.lock().unwrap();
        let failed = |why: &str| Output { code: 1, stderr: why.into(), ..Output::default() };
        let stdout = match call.args[..] {
            ["repo", "view", ..] => json!({
                "nameWithOwner": format!("jane/{}", hub.name),
                "defaultBranchRef": {"name": "main"}, "isArchived": false,
                "squashMergeAllowed": true, "mergeCommitAllowed": true,
                "rebaseMergeAllowed": false, "viewerPermission": "ADMIN",
            })
            .to_string(),
            ["repo", "rename", name, ..] => {
                hub.asked.push(name.to_owned());
                if let Some(why) = hub.refuses {
                    return Ok(failed(why));
                }
                hub.name = name.to_owned();
                String::new()
            }
            ["pr", "list", ..] => "[]".into(),
            _ => String::new(),
        };
        Ok(Output { stdout, ..Output::default() })
    };
    cx.update(|_, cx| use_gh(Box::new(answer), cx));
    hub
}

/// Opens the dialog, and waits for the ticks it is to have.
fn ask(view: &Entity<Workspace>, ticks: &[&str], cx: &mut Cx) {
    let id = cx.update(|_, cx| view.read(cx).projects.built[0].id.clone());
    change(view, cx, |ws, window, cx| ws.ask_rename_project(&id, window, cx));
    waits_for(ticks, cx);
}

fn waits_for(texts: &[&str], cx: &mut Cx) {
    let mut all = Vec::new();
    for _ in 0..500 {
        draw(cx);
        all = shown(cx);
        // The letters of a test are wide.
        let is = |it: &str, text: &str| {
            it == text || it.strip_suffix('\u{2026}').is_some_and(|it| text.starts_with(it))
        };
        if texts.iter().all(|text| all.iter().any(|it| is(it, text))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }
    panic!("no {texts:?} in {all:?}");
}

fn tick(selector: &str, cx: &mut Cx) {
    draw(cx);
    let at = cx.debug_bounds(selector.to_owned().leak()).expect("a tick");
    let left = gpui::point(at.left() + px(6.0), at.center().y);
    cx.simulate_click(left, gpui::Modifiers::none());
    cx.run_until_parked();
}

fn address(shop: &Shop, name: &str) -> String {
    plain(&shop.at(name), &["config", "remote.origin.url"])
}

const FOLDER_TOO: &str = "rename-folder-too";
const GITHUB_TOO: &str = "rename-github-too";

/// Without a tick it is the project's name alone. With the one for the folder the dialog says what
/// restarts, asks nothing more, and Undo puts both names back.
#[gpui::test]
fn the_folder_gets_the_name_on_a_tick(cx: &mut TestAppContext) {
    let (view, cx, shop) = open(cx);
    ask(&view, &["The folder too"], cx);
    assert!(!shown(cx).iter().any(|it| it == "On GitHub too"), "it has no address there");
    cx.simulate_input("Mall");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!((title(&view, cx), said(&view, cx)), (None, Vec::new()));
    let at = project(&view, cx);
    assert_eq!((&*at.0, at.1), ("Mall", shop.at("shop")));

    ask(&view, &["The folder too", "shop"], cx);
    tick(FOLDER_TOO, cx);
    cx.simulate_input("store");
    waits_for(&["store", "1 worktree", "1 agent and 1 terminal"], cx);
    assert!(Path::new(&shop.at("shop")).is_dir(), "before the user said so");
    cx.simulate_keystrokes("enter");
    is_over(&view, cx);
    assert_eq!(title(&view, cx), None, "it said all of it");
    assert_eq!(said(&view, cx), ["Renamed to store: 1 worktree and 1 agent went along"]);
    is_linked(&shop, "store");
    assert_eq!(project(&view, cx).0, "store");

    press_message(&view, cx);
    until(&view, cx, |ws| ws.projects.renaming.is_none() && ws.projects.built[0].name == "Mall");
    is_linked(&shop, "shop");
}

/// A name that nothing can have turns the tick off and says why, for the folder and for GitHub on its own;
/// what is still ticked goes on.
#[gpui::test]
fn a_tick_goes_off_where_the_name_does_not_do(cx: &mut TestAppContext) {
    let (view, cx, shop) = open(cx);
    let hub = at_github(&shop, cx);
    fs::create_dir(shop.at("taken")).unwrap();
    ask(&view, &["The folder too", "On GitHub too"], cx);
    tick(FOLDER_TOO, cx);
    tick(GITHUB_TOO, cx);
    let no_folder = "Not a name for a folder";
    let no_name = "Only letters, digits, - _ and .";
    cx.simulate_input("a/b");
    waits_for(&[no_folder, no_name], cx);
    // It has no spaces, which a folder may have.
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("My shop");
    waits_for(&["My shop", "My-shop", "1 worktree"], cx);
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("taken");
    waits_for(&["taken is there already", "taken"], cx);
    assert!(!shown(cx).iter().any(|it| it == no_name));
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("My+shop");
    waits_for(&["My+shop", no_name, "1 worktree"], cx);
    cx.simulate_keystrokes("enter");
    is_over(&view, cx);
    assert_eq!(project(&view, cx).1, shop.at("My+shop"));
    assert_eq!(hub.lock().unwrap().asked, Vec::<String>::new());
    is_linked(&shop, "My+shop");
}

/// Folder and repository of a project with a name for people are written as they were: "new-mall" for "New
/// mall".
#[gpui::test]
fn folder_and_repository_are_written_as_they_were(cx: &mut TestAppContext) {
    let (view, cx, shop) = open(cx);
    let hub = at_github(&shop, cx);
    let id = cx.update(|_, cx| view.read(cx).projects.built[0].id.clone());
    change(&view, cx, |ws, window, cx| ws.rename_project(&id, "Shop", window, cx));
    ask(&view, &["The folder too", "On GitHub too"], cx);
    tick(FOLDER_TOO, cx);
    tick(GITHUB_TOO, cx);
    cx.simulate_input("New mall");
    waits_for(&["new-mall", "1 worktree"], cx);
    cx.simulate_keystrokes("enter");
    is_over(&view, cx);
    assert_eq!(said(&view, cx), ["Renamed to New mall: 1 worktree and 1 agent went along"]);
    let at = project(&view, cx);
    assert_eq!((&*at.0, at.1), ("New mall", shop.at("new-mall")));
    assert_eq!(hub.lock().unwrap().asked, ["new-mall"]);
    is_linked(&shop, "new-mall");
}

/// GitHub goes first. When it refuses, nothing has changed and the dialog says why. Then the repository, its
/// address here, the folder and the project all have the name, and Undo brings the old one back, there too.
#[gpui::test]
fn github_first_and_nothing_when_it_refuses(cx: &mut TestAppContext) {
    let (view, cx, shop) = open(cx);
    let hub = at_github(&shop, cx);
    hub.lock().unwrap().refuses = Some("HTTP 422: name already exists on this account");
    ask(&view, &["The folder too", "On GitHub too"], cx);
    tick(FOLDER_TOO, cx);
    tick(GITHUB_TOO, cx);
    cx.simulate_input("store");
    waits_for(&["1 worktree"], cx);
    cx.simulate_keystrokes("enter");
    waits_for(&["The name is taken on GitHub"], cx);
    assert!(cx.update(|_, cx| view.read(cx).projects.renaming.is_none()));
    assert_eq!(project(&view, cx).0, "shop");
    is_linked(&shop, "shop");
    assert_eq!(address(&shop, "shop"), "https://github.com/jane/shop.git");
    assert_eq!(said(&view, cx), Vec::<String>::new());

    hub.lock().unwrap().refuses = None;
    cx.simulate_keystrokes("enter");
    is_over(&view, cx);
    let line = "Renamed to store: 1 worktree and 1 agent went along";
    assert_eq!((title(&view, cx), said(&view, cx)), (None, vec![line.to_owned()]));
    assert_eq!(hub.lock().unwrap().name, "store");
    is_linked(&shop, "store");
    assert_eq!(address(&shop, "store"), "https://github.com/jane/store.git");
    assert_eq!(project(&view, cx).0, "store");

    press_message(&view, cx);
    until(&view, cx, |ws| ws.projects.renaming.is_none() && ws.projects.built[0].name == "shop");
    until(&view, cx, |_| address(&shop, "shop") == "https://github.com/jane/shop.git");
    assert_eq!(hub.lock().unwrap().asked, ["store", "store", "shop"]);
    is_linked(&shop, "shop");
    assert_eq!((title(&view, cx), said(&view, cx)), (None, Vec::new()));
}

/// The folder cannot follow once GitHub has the name: the address and the project do all the same, and
/// another try is about the folder alone.
#[cfg(windows)]
#[gpui::test]
fn what_github_did_holds_when_the_folder_cannot_follow(cx: &mut TestAppContext) {
    use std::os::windows::fs::OpenOptionsExt;
    let (view, cx, shop) = open(cx);
    let hub = at_github(&shop, cx);
    ask(&view, &["The folder too", "On GitHub too"], cx);
    tick(FOLDER_TOO, cx);
    tick(GITHUB_TOO, cx);
    cx.simulate_input("store");
    waits_for(&["1 worktree"], cx);
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(shop.at("shop/a.txt")).unwrap();
    cx.simulate_keystrokes("enter");
    is_over(&view, cx);
    let line = &said(&view, cx)[0];
    assert!(line.starts_with("shop: Only renamed on GitHub. ") && line.contains("open"), "{line}");
    until(&view, cx, |_| address(&shop, "shop") == "https://github.com/jane/store.git");
    let at = project(&view, cx);
    assert_eq!((&*at.0, at.1), ("store", shop.at("shop")));
    is_linked(&shop, "shop");

    drop(held);
    press_message(&view, cx);
    waits_for(&["Rename \u{201c}shop\u{201d} to \u{201c}store\u{201d}?"], cx);
    cx.simulate_keystrokes("enter");
    until(&view, cx, |ws| ws.projects.built[0].folder == shop.at("store"));
    is_over(&view, cx);
    assert_eq!(hub.lock().unwrap().asked, ["store"], "GitHub is not asked again");
    assert_eq!(address(&shop, "store"), "https://github.com/jane/store.git");
    assert_eq!(project(&view, cx).0, "store");
}

/// The repository alone: the folder and what runs in it stay as they are, and Undo is a way back there too.
#[gpui::test]
fn the_repository_gets_the_name_alone(cx: &mut TestAppContext) {
    let (view, cx, shop) = open(cx);
    let hub = at_github(&shop, cx);
    ask(&view, &["On GitHub too"], cx);
    tick(GITHUB_TOO, cx);
    cx.simulate_input("store");
    cx.simulate_keystrokes("enter");
    until(&view, cx, |ws| !ws.messages().is_empty());
    assert_eq!(said(&view, cx), ["Renamed to store: Repository and address went along"]);
    assert_eq!(address(&shop, "shop"), "https://github.com/jane/store.git");
    let at = project(&view, cx);
    assert_eq!((&*at.0, at.1), ("store", shop.at("shop")));

    press_message(&view, cx);
    until(&view, cx, |_| address(&shop, "shop") == "https://github.com/jane/shop.git");
    assert_eq!(
        (hub.lock().unwrap().name.clone(), project(&view, cx).0),
        ("shop".into(), "shop".into())
    );

    // GitHub is away meanwhile: the way back is offered again.
    ask(&view, &["On GitHub too"], cx);
    tick(GITHUB_TOO, cx);
    cx.simulate_input("store");
    cx.simulate_keystrokes("enter");
    until(&view, cx, |ws| !ws.messages().is_empty());
    hub.lock().unwrap().refuses = Some("error connecting to github.com");
    press_message(&view, cx);
    until(&view, cx, |ws| ws.messages().iter().any(|(title, _)| title == "shop"));
    assert_eq!(said(&view, cx), ["shop: Not renamed. GitHub not reached"]);
    assert_eq!(
        (hub.lock().unwrap().name.clone(), project(&view, cx).0),
        ("store".into(), "store".into())
    );
    hub.lock().unwrap().refuses = None;
    press_message(&view, cx);
    until(&view, cx, |ws| ws.projects.built[0].name == "shop");
    until(&view, cx, |_| address(&shop, "shop") == "https://github.com/jane/shop.git");
}
