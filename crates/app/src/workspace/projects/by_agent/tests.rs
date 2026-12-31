//! What a user sees of a project an agent asks for: nothing before their click, what the card said
//! after it, and an agent that hears what came of it.

use std::fs;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use trunkr_core::agent_tools::{CREATE_PROJECT, allowed, create_project_args};
use trunkr_core::projects::GitState;

use super::*;
use crate::agent_tools::ToolRequest;
use crate::workspace::agent_asks::tests::{asked, card_of, click_of};
use crate::workspace::projects::clone::tests::{git, says, title, until};
use crate::workspace::projects::tests::{change, folders, plain, real_repository, tab, window};

/// A window with the loose tab of pane 1 in `loose`, and the project "Shop" in `shop`.
fn on<'a>(
    shop: &str,
    loose: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop}]);
    let (view, cx) = window(entries, vec![tab(1, "1", loose, None)], cx);
    cx.update(|window, _| window.activate_window());
    crate::workspace::ssh_exit::wait_until_ended(&view, cx);
    (view, cx)
}

/// Pane 1's agent calls `create_project` with `args`.
fn create(view: &Entity<Workspace>, args: Value, cx: &mut VisualTestContext) -> Receiver<Outcome> {
    let ask = create_project_args(&args, Path::is_dir).unwrap();
    let until = Instant::now() + Duration::from_secs(600);
    asked(view, |reply| ToolRequest::CreateProject { pane: 1, ask, until, reply }, cx)
}

/// The projects there are: name and folder.
fn projects(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<[String; 2]> {
    cx.update(|_, cx| {
        let built = &view.read(cx).projects.built;
        built.iter().map(|project| [project.name.clone(), project.folder.clone()]).collect()
    })
}

/// The tab the agent runs in becomes the project, with the name it gave and all its card said; its
/// panes stay the ones they are.
#[gpui::test]
fn an_agents_own_tab_becomes_a_project_with_one_click(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop, draft] = &folders(&root, ["shop", "2026-12-31"]);
    let (view, cx) = on(shop, draft, cx);
    let heard = create(&view, json!({"from": "session", "name": "Price watcher"}), cx);
    let (says, lines, button) = card_of(&view, 1, cx).expect("no card came up");
    assert_eq!((says.as_str(), button), ("Make it a project?", "Make project"));
    assert_eq!(lines[0], "Price watcher");
    assert!(lines[1].ends_with("2026-12-31"), "{lines:?}");
    assert_eq!(projects(&view, cx).len(), 1, "it is made before the click");
    let shell = cx.update(|_, cx| view.read(cx).panes[&1].view.entity_id());

    click_of(1, "Make project", cx);
    until(&view, cx, |ws| ws.projects.built.len() == 2);
    assert_eq!(projects(&view, cx)[1], ["Price watcher".to_owned(), draft.clone()]);
    cx.update(|_, cx| {
        let ws = view.read(cx);
        assert_eq!(ws.place_of_tab(0).unwrap().folder, *draft);
        assert_eq!(ws.panes[&1].view.entity_id(), shell, "its pane started again");
        assert!(ws.messages().is_empty(), "{:?}", ws.messages());
    });
    let answer = heard.try_recv().unwrap();
    assert!(!answer.is_error && answer.text.starts_with("The user agreed: "), "{answer:?}");
    assert!(answer.text.contains("Price watcher") && answer.text.contains(draft), "{answer:?}");

    let again = create(&view, json!({"from": "session"}), cx).try_recv().unwrap();
    assert!(again.text.contains("is in the project \"Price watcher\" already"), "{again:?}");
    assert!(card_of(&view, 1, cx).is_none());
}

/// A no is heard as one for good, and nothing is there of it.
#[gpui::test]
fn a_no_to_an_agents_project_is_not_asked_again(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop, draft] = &folders(&root, ["shop", "2026-12-31"]);
    let (view, cx) = on(shop, draft, cx);
    change(&view, cx, |ws, _, _| ws.projects.kept.drafts.begin(draft, WINDOWS));
    let heard = create(&view, json!({"from": "session"}), cx);
    click_of(1, "No", cx);
    let says = heard.try_recv().unwrap().text;
    assert!(says.contains("declined") && says.contains("not offer it again"), "{says}");
    assert_eq!(projects(&view, cx).len(), 1);
    cx.update(|_, cx| {
        let drafts = &view.read(cx).projects.kept.drafts;
        assert!(drafts.of(draft, WINDOWS).unwrap().declined, "the tab's row still offers it");
    });
}

/// The user names the project themselves while the card is up: it goes, and the agent hears that.
#[gpui::test]
fn a_project_the_user_makes_meanwhile_answers_the_card(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop, draft] = &folders(&root, ["shop", "2026-12-31"]);
    let (view, cx) = on(shop, draft, cx);
    let heard = create(&view, json!({"from": "session", "name": "Prices"}), cx);
    change(&view, cx, |ws, window, cx| ws.make_project_of(1, "My own", window, cx));
    until(&view, cx, |ws| ws.projects.built.len() == 2);
    assert!(card_of(&view, 1, cx).is_none(), "it still asks");
    let says = heard.try_recv().unwrap().text;
    assert!(says.contains("themselves") && says.contains("My own"), "{says}");
}

/// A new project's folder is there with the click and not before, beside the others, under a name that
/// is free. The user stays where they are.
#[gpui::test]
fn a_new_project_gets_a_folder_beside_the_others(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop, _, elsewhere] = &folders(&root, ["shop", "price-watcher", "elsewhere"]);
    let (view, cx) = on(shop, elsewhere, cx);
    let heard = create(&view, json!({"from": "new", "name": "Price watcher"}), cx);
    let (title, lines, button) = card_of(&view, 1, cx).expect("no card came up");
    assert_eq!((title.as_str(), button), ("Create a project?", "Create"));
    assert_eq!(lines[0], "Price watcher");
    assert!(lines[1].ends_with("price-watcher-2"), "{lines:?}");
    let folder = Path::new(shop).with_file_name("price-watcher-2");
    assert!(!folder.exists(), "it is made before the click");
    click_of(1, "Create", cx);
    until(&view, cx, |ws| ws.projects.built.len() == 2);
    let folder = folder.to_string_lossy().into_owned();
    assert_eq!(projects(&view, cx)[1], ["Price watcher".to_owned(), folder.clone()]);
    assert!(heard.try_recv().unwrap().text.contains(&folder));
    cx.update(|_, cx| assert!(view.read(cx).place_of_tab(0).is_none(), "the tab moved"));

    let taken = create(&view, json!({"from": "new", "name": "price WATCHER"}), cx);
    let taken = taken.try_recv().unwrap();
    assert!(taken.is_error && taken.text.contains("there already"), "{taken:?}");
}

/// Someone else was faster with the folder, or the name: nothing is made, and both hear why.
#[gpui::test]
fn what_changed_since_the_card_is_not_made(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop, elsewhere] = &folders(&root, ["shop", "elsewhere"]);
    let (view, cx) = on(shop, elsewhere, cx);
    let heard = create(&view, json!({"from": "new", "name": "Prices"}), cx);
    let folder = Path::new(shop).with_file_name("Prices");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("mine.txt"), "mine").unwrap();
    click_of(1, "Create", cx);
    until(&view, cx, |ws| !ws.messages().is_empty());
    let answer = heard.try_recv().unwrap();
    assert!(answer.is_error && answer.text.contains("is there by now"), "{answer:?}");
    assert_eq!(projects(&view, cx).len(), 1);
    assert!(folder.join("mine.txt").is_file());
}

/// A folder comes in without a word about its repository: that the user has not trusted it stands at
/// its row, and the agent hears that only they can.
#[gpui::test]
fn an_agents_folder_never_comes_in_trusted(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop, api, elsewhere] = &folders(&root, ["shop", "api", "elsewhere"]);
    real_repository(shop, true, cx);
    plain(api, &["init", "-q"]);
    fs::create_dir(Path::new(api).join("docs")).unwrap();
    let (view, cx) = on(shop, elsewhere, cx);
    let docs = Path::new(api).join("docs");
    // Of its own tab, too, the card says that the folder is only a part.
    let own = create(&view, json!({"from": "session", "folder": docs}), cx);
    let (_, lines, _) = card_of(&view, 1, cx).expect("no card came up");
    assert!(lines[2].starts_with("Part of the repository"), "{lines:?}");
    click_of(1, "No", cx);
    assert!(own.try_recv().unwrap().text.contains("not offer it again"));
    let part = create(&view, json!({"from": "folder", "folder": docs}), cx);
    let (_, lines, _) = card_of(&view, 1, cx).expect("no card came up");
    assert!(lines[2].starts_with("Part of the repository"), "{lines:?}");
    click_of(1, "No", cx);
    assert_eq!(part.try_recv().unwrap().text, "The user declined.");

    let heard = create(&view, json!({"from": "folder", "folder": api}), cx);
    assert_eq!(card_of(&view, 1, cx).unwrap().1[0], "api");
    click_of(1, "Add", cx);
    until(&view, cx, |ws| ws.projects.built.get(1).is_some_and(|p| p.git != GitState::Unknown));
    cx.update(|_, cx| assert_eq!(view.read(cx).projects.built[1].git, GitState::Untrusted));
    assert_eq!(title(&view, cx), None, "a dialog asks for trust");
    assert!(heard.try_recv().unwrap().text.contains("only they can"));

    let there = create(&view, json!({"from": "folder", "folder": api}), cx).try_recv().unwrap();
    assert!(there.text.contains("is in the project \"api\" already"), "{there:?}");
}

/// A clone shows its address and its folder, has its row while it runs, and is a project then that the
/// user has not trusted. One that fails tells the agent why.
#[gpui::test]
fn an_agents_clone_becomes_a_project_nobody_vouched_for(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop, elsewhere] = &folders(&root, ["shop", "elsewhere"]);
    let end = git(cx);
    let (view, cx) = on(shop, elsewhere, cx);
    let address = "https://example.test/acme/api.git";
    let clone = || json!({"from": "clone", "address": address});
    let heard = create(&view, clone(), cx);
    let (card, lines, _) = card_of(&view, 1, cx).expect("no card came up");
    assert_eq!(card, "Clone a project?");
    assert_eq!(lines[..2], ["api".to_owned(), format!("From {address}")]);
    assert!(says(&view, cx).is_empty(), "it clones before the click");
    click_of(1, "Clone", cx);
    until(&view, cx, |ws| !ws.projects.pending.is_empty());
    assert_eq!(says(&view, cx), ["Cloning\u{2026}"]);
    end.send(Some("fatal: repository not found")).unwrap();
    until(&view, cx, |ws| ws.projects.pending.iter().all(|pending| pending.failed.is_some()));
    let answer = heard.try_recv().unwrap();
    assert!(answer.is_error && answer.text.contains("it did not happen"), "{answer:?}");
    assert_eq!(projects(&view, cx).len(), 1);

    let heard = create(&view, clone(), cx);
    click_of(1, "Clone", cx);
    end.send(None).unwrap();
    until(&view, cx, |ws| ws.projects.built.len() == 2);
    let folder = Path::new(shop).with_file_name("api").to_string_lossy().into_owned();
    assert_eq!(projects(&view, cx)[1], ["api".to_owned(), folder.clone()]);
    until(&view, cx, |ws| ws.projects.built[1].git != GitState::Unknown);
    cx.update(|_, cx| {
        let ws = view.read(cx);
        assert_eq!(ws.projects.built[1].git, GitState::Untrusted, "it came in trusted");
        assert!(ws.messages().contains(&("api".to_owned(), "Cloned".to_owned())));
    });
    let answer = heard.try_recv().unwrap().text;
    assert!(answer.contains(&folder) && answer.contains("only they can"), "{answer}");
}

/// A setting may let a folder or a name through, sealed as those of what lasts; a clone never.
#[gpui::test]
fn only_a_click_clones(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop, elsewhere] = &folders(&root, ["shop", "elsewhere"]);
    let (view, cx) = on(shop, elsewhere, cx);
    // As an agent could write it into the config: no seal, no leave.
    cx.update(|_, cx| {
        let all = json!({ CREATE_PROJECT: true });
        crate::config::set_setting(cx, "agentToolsAllowed", all);
        assert!(!allowed(crate::config::settings(cx), "no_such_tool"));
    });
    let _heard = create(&view, json!({"from": "new", "name": "Prices"}), cx);
    assert!(card_of(&view, 1, cx).is_some(), "a plain true let it through");
    click_of(1, "No", cx);
    let _heard = create(&view, json!({"from": "clone", "address": "https://example.test/a/b"}), cx);
    assert!(card_of(&view, 1, cx).is_some());
    assert_eq!(crate::workspace::agent_asks::tests::allowable(&view, 1, cx), None);
}
