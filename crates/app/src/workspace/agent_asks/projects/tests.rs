//! What an agent hears of the user's projects.

use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;

use super::*;
use crate::agent_tools::ToolRequest;
use crate::workspace::agent_asks::tests::asked;
use crate::workspace::projects::tests::{
    change, folders, plain, real_repository, tab, until, window,
};

fn listed(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Value {
    let answer = asked(view, |reply| ToolRequest::ListProjects { pane: 1, reply }, cx);
    serde_json::from_str(&answer.try_recv().expect("it asks the user").text).unwrap()
}

/// Every project with its folder, worktrees and what runs there; of a pane neither its name nor
/// anything it shows. No question comes up.
#[gpui::test]
fn list_projects_says_where_what_runs(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop, docs, elsewhere] = &folders(&root, ["shop", "docs", "elsewhere"]);
    let tree = format!("{shop}-worktree");
    real_repository(shop, true, cx);
    plain(shop, &["worktree", "add", "-q", "-b", "fix/login", &tree]);
    let entries = json!([
        {"id": "shop", "name": "Shop", "rootCwd": shop},
        {"id": "docs", "name": "Docs", "rootCwd": docs},
    ]);
    let tabs = vec![tab(1, "A secret title", &tree, None), tab(2, "2", elsewhere, None)];
    let (view, cx) = window(entries, tabs, cx);
    until(&view, cx, |ws| ws.projects.built.iter().all(|p| p.git != GitState::Unknown));
    let said = listed(&view, cx);
    let [first, second] = &said["projects"].as_array().unwrap()[..] else { panic!("{said}") };
    assert_eq!((&first["name"], &first["folder"]), (&json!("Shop"), &json!(shop)));
    assert_eq!((&first["git"], &first["branch"]), (&json!("repository"), &json!("main")));
    assert!(first.get("here").is_none(), "{first}");
    let worktree = &first["worktrees"][0];
    assert_eq!(worktree["branch"], "fix/login");
    assert_eq!(worktree["here"], true);
    assert_eq!((&second["name"], &second["git"]), (&json!("Docs"), &json!("none")));
    assert_eq!(said["this_tab_is_in_a_project"], true);
    assert!(said.get("being_made").is_none());
    assert!(!said.to_string().contains("secret"), "{said}");
    cx.update(|_, cx| assert!(view.read(cx).asks.is_empty()));
}

/// The agent of a tab in no project hears at its start that it may offer one, once; after the user's no
/// only that it may not; that of a project hears of its project as before.
#[gpui::test]
fn an_agent_without_a_project_hears_that_it_can_offer_one(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop, draft] = &folders(&root, ["shop", "2026-12-31"]);
    let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop}]);
    let tabs = vec![tab(1, "1", draft, None), tab(2, "2", shop, None)];
    let (view, cx) = window(entries, tabs, cx);
    let mut start = |pane: PaneId| {
        let heard = asked(&view, |reply| ToolRequest::AboutStart { pane, reply }, cx);
        heard.try_recv().unwrap().text
    };
    let loose = start(1);
    assert!(loose.contains("in no Trunkr project") && loose.contains("once only"), "{loose}");
    assert!(start(2).contains("\"Shop\""));
    // In a folder of the user's own, too, of which nothing is kept.
    change(&view, cx, |ws, _, cx| {
        ws.offer_no_more(1, cx);
        assert!(ws.project_declined(0));
        ws.projects.kept.drafts.begin(draft, cfg!(windows));
        assert!(!ws.project_declined(0), "a draft has a no of its own");
        ws.offer_no_more(1, cx);
    });
    let heard = asked(&view, |reply| ToolRequest::AboutStart { pane: 1, reply }, cx);
    let told = heard.try_recv().unwrap().text;
    assert!(told.contains("said no") && told.contains("not offer it again"), "{told}");
    // Where an agent looks before it offers one: the no is for all that come after it, too.
    let mut context = |pane: PaneId| {
        let heard = asked(&view, |reply| ToolRequest::GetContext { pane, reply }, cx);
        serde_json::from_str::<Value>(&heard.try_recv().unwrap().text).unwrap()
    };
    assert!(context(1)["project_offer"].as_str().unwrap().contains("said no"));
    assert!(context(2).get("project_offer").is_none());
}
