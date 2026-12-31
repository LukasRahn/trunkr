//! "Just start" from the first press to the project it becomes, in a window without a screen.

use std::time::{Duration, Instant};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::json;
use trunkr_core::projects::folder_name;
use trunkr_ui::motion::{Mode, Motion};
use trunkr_ui::{Choice, ChoiceKind, DialogOptions, open_dialog};

use super::*;
use crate::workspace::projects::add::tests::untrusted;
use crate::workspace::projects::clone::tests::draw;
use crate::workspace::projects::tests::{change, folders, shown, tab, window};

type Window<'a> = (Entity<Workspace>, &'a mut VisualTestContext);

/// A window with the project Shop in `root`: a draft goes beside it.
fn beside<'a>(root: &tempfile::TempDir, cx: &'a mut TestAppContext) -> Window<'a> {
    let [shop] = folders(root, ["shop"]);
    let entry = json!([{"id": "shop", "name": "Shop", "rootCwd": shop}]);
    window(entry, vec![tab(1, "Tab 1", &shop, None)], cx)
}

/// Just starts a terminal; its pane and its folder.
fn start(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> (PaneId, String) {
    change(view, cx, |ws, window, cx| ws.just_start(&JustStart::terminal(), window, cx));
    change(view, cx, |ws, _, _| {
        let index = ws.tabs.active_index();
        let draft = ws.draft_of_tab(index).expect("the tab in front is in no draft");
        (ws.active, draft.folder.clone())
    })
}

/// Waits for `is`, while time passes in the window: a shell that ends holds its folder for a while.
fn until(
    view: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    what: &str,
    is: impl Fn(&Workspace) -> bool,
) {
    let begun = Instant::now();
    while !cx.update(|_, cx| is(view.read(cx))) {
        assert!(begun.elapsed() < Duration::from_secs(20), "waited too long: {what}");
        std::thread::sleep(Duration::from_millis(20));
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
    }
}

fn close(view: &Entity<Workspace>, pane: PaneId, cx: &mut VisualTestContext) {
    change(view, cx, |ws, window, cx| {
        let index = ws.tab_index_of_pane(pane).unwrap();
        ws.close_tab_at(index, window, cx)
    });
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    draw(cx);
    let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
    cx.simulate_mouse_move(at, None, Modifiers::none());
    draw(cx);
    cx.simulate_click(at, Modifiers::none());
    draw(cx);
}

/// WHEN the user just starts THEN a tab of no project is in front in a new folder beside their
/// projects, and the next one is in another; a new terminal in it is in the same folder.
#[gpui::test]
fn it_opens_in_a_folder_of_its_own(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (view, cx) = beside(&root, cx);
    let (_, one) = start(&view, cx);
    let there = Path::new(&one);
    assert!(there.is_dir() && there.parent() == Some(&trunkr_git::preflight::real(root.path())));
    assert!(folder_name(&one).starts_with("draft-"), "{one}");
    change(&view, cx, |ws, window, cx| {
        assert_eq!((ws.tabs.count(), ws.tabs.active_index()), (2, 1));
        assert!(ws.in_other_tabs());
        ws.new_tab(&crate::workspace::NewTab, window, cx);
    });
    change(&view, cx, |ws, _, _| {
        assert_eq!(ws.tab_folder(2).as_deref(), Some(one.as_str()), "the new terminal is elsewhere")
    });
    let (_, two) = start(&view, cx);
    assert_eq!(two, format!("{one}-2"));
}

/// WHEN a draft is closed with nothing in its folder THEN the folder is gone and no row is left of
/// it; brought back with Undo, its folder is there again.
#[gpui::test]
fn an_empty_one_goes_without_a_word(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (view, cx) = beside(&root, cx);
    let (pane, folder) = start(&view, cx);
    close(&view, pane, cx);
    until(&view, cx, "the folder stays", |ws| ws.projects.kept.drafts.is_empty());
    assert!(!Path::new(&folder).exists());
    draw(cx);
    assert!(cx.debug_bounds("other-tabs").is_none());
    change(&view, cx, |ws, window, cx| ws.reopen_tab(&crate::workspace::ReopenTab, window, cx));
    assert!(Path::new(&folder).is_dir(), "the tab came back without its folder");
    change(&view, cx, |ws, _, _| {
        assert!(ws.draft_of_tab(ws.tabs.active_index()).is_some());
    });
}

/// WHEN a draft is closed with a file in it THEN the file stays, a row says so, and a click on that
/// goes on in the same folder. Off the list it stays on the disk, and Undo lists it again.
#[gpui::test]
fn one_with_files_is_gone_on_with(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (view, cx) = beside(&root, cx);
    let (pane, folder) = start(&view, cx);
    let notes = Path::new(&folder).join("notes.md");
    std::fs::write(&notes, "a try").unwrap();
    change(&view, cx, |ws, _, cx| ws.rename_pane(pane, "Try it out", cx));
    close(&view, pane, cx);
    until(&view, cx, "no row for it", |ws| !ws.resting_drafts().is_empty());
    assert!(shown(cx).iter().any(|line| line == "Try it out"));
    click("draft-row-Try it out", cx);
    change(&view, cx, |ws, _, _| {
        assert_eq!(ws.tab_folder(ws.tabs.active_index()).as_deref(), Some(folder.as_str()));
        assert!(ws.resting_drafts().is_empty(), "its row is there twice");
    });
    let pane = change(&view, cx, |ws, _, _| ws.active);
    close(&view, pane, cx);
    until(&view, cx, "no row for it", |ws| !ws.resting_drafts().is_empty());
    click("draft-off", cx);
    change(&view, cx, |ws, _, _| assert!(ws.projects.kept.drafts.is_empty()));
    assert!(notes.is_file());
    let undo = change(&view, cx, |ws, _, _| ws.last_message().expect("nothing to undo it with"));
    crate::workspace::messages::tests::a_moment(cx);
    click(format!("button:message-action-{undo}").leak(), cx);
    until(&view, cx, "Undo did not list it", |ws| !ws.resting_drafts().is_empty());
}

/// WHEN "Make it a project" is confirmed THEN the tab is the project's, at the end of the list,
/// under the name that was typed, with the pane it had, and it stays in front.
#[gpui::test]
fn it_becomes_a_project_and_nothing_restarts(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (view, cx) = beside(&root, cx);
    let (pane, folder) = start(&view, cx);
    let shell = |ws: &Workspace| ws.panes[&pane].view.entity_id();
    let before = change(&view, cx, |ws, _, _| shell(ws));
    change(&view, cx, |ws, window, cx| ws.ask_to_make(pane, window, cx));
    // Taken: it gets a number.
    cx.simulate_input("Shop");
    cx.simulate_keystrokes("enter");
    draw(cx);
    change(&view, cx, |ws, _, cx| {
        assert_eq!(ws.projects.built.len(), 2);
        let project = &ws.projects.built[1];
        assert_eq!((project.name.as_str(), project.folder.as_str()), ("Shop 2", folder.as_str()));
        assert_eq!(ws.name_of_project(&project.id, cx).as_deref(), Some("Shop 2"));
        assert_eq!(ws.tabs.active_index(), 1);
        assert_eq!(ws.spot_of_tab(1), Some((1, 0)));
        assert_eq!(shell(ws), before, "the pane is another one");
        assert!(ws.projects.kept.drafts.is_empty(), "it is a draft still");
        assert!(ws.folder_to_make(pane).is_none());
    });
}

/// WHEN a project is on the home folder itself THEN "Just start" opens a draft all the same, which is
/// no part of that project and can become one of its own.
#[gpui::test]
fn a_project_on_the_home_folder_is_not_in_its_way(cx: &mut TestAppContext) {
    let entry = json!([{"id": "all", "name": "All", "rootCwd": home()}]);
    let (view, cx) = window(entry, vec![tab(1, "Tab 1", &home(), None)], cx);
    let (pane, folder) = start(&view, cx);
    assert!(inside(&folder, &home(), WINDOWS), "{folder}");
    let name = folder_name(&folder);
    let _gone = Emptied(PathBuf::from(&folder));
    change(&view, cx, |ws, window, cx| {
        assert!(ws.in_other_tabs());
        assert_eq!(ws.folder_to_make(pane).as_deref(), Some(folder.as_str()));
        ws.make_project_of(pane, "", window, cx);
    });
    cx.run_until_parked();
    change(&view, cx, |ws, _, _| {
        let names: Vec<&str> = ws.projects.built.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["All", name.as_str()]);
        assert_eq!(ws.spot_of_tab(ws.tabs.active_index()), Some((1, 0)));
    });
}

/// The folder of a test in the tests' shared home goes with it.
struct Emptied(PathBuf);

impl Drop for Emptied {
    fn drop(&mut self) {
        clear_draft(&self.0);
    }
}

/// Nothing is made of a tab whose field was left, and a blank name is the one that was suggested.
#[gpui::test]
fn only_enter_makes_it_one(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (view, cx) = beside(&root, cx);
    let (pane, folder) = start(&view, cx);
    let ask = |cx: &mut VisualTestContext| {
        change(&view, cx, |ws, window, cx| ws.ask_to_make(pane, window, cx));
        cx.simulate_input("Weather");
    };
    ask(cx);
    cx.simulate_keystrokes("escape");
    ask(cx);
    click("project-shop", cx);
    let projects = |cx: &mut VisualTestContext| {
        change(&view, cx, |ws, _, _| {
            assert!(ws.renaming.is_none(), "the field is still there");
            ws.projects.built.iter().map(|p| p.name.clone()).collect::<Vec<_>>()
        })
    };
    assert_eq!(projects(cx), ["Shop"]);
    ask(cx);
    cx.simulate_keystrokes("secondary-a backspace enter");
    cx.run_until_parked();
    assert_eq!(projects(cx), ["Shop".to_owned(), folder_name(&folder)]);
}

/// WHEN what a tool sets a new project up with is in the draft THEN it offers to become one, once:
/// closed, it does not ask again.
#[gpui::test]
fn it_offers_itself_once(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (view, cx) = beside(&root, cx);
    let (pane, folder) = start(&view, cx);
    let offer: &'static str = format!("offer-{pane}").leak();
    let look = |cx: &mut VisualTestContext| {
        change(&view, cx, |ws, _, cx| ws.look_at_drafts(cx));
        draw(cx);
        cx.debug_bounds(offer).is_some()
    };
    assert!(!look(cx), "an empty one is no project");
    std::fs::write(Path::new(&folder).join("package.json"), "{}").unwrap();
    // A second tab in it is no second offer.
    change(&view, cx, |ws, window, cx| ws.new_tab(&crate::workspace::NewTab, window, cx));
    let second = change(&view, cx, |ws, _, _| ws.active);
    assert!(look(cx));
    let twice = cx.debug_bounds(format!("offer-{second}").leak());
    assert!(second != pane && twice.is_none(), "it is offered twice");
    // Its button is there while the mouse is on it.
    let at = cx.debug_bounds(offer).unwrap().center();
    cx.simulate_mouse_move(at, None, Modifiers::none());
    click("offer-close", cx);
    assert!(!look(cx), "it asks again");
    let kept = change(&view, cx, |ws, _, _| ws.projects.to_save().map(|(_, more)| more));
    let kept = kept.expect("nothing is kept");
    assert_eq!(kept["drafts"][0]["declined"], true, "{kept}");
}

/// WHEN a tab becomes a project THEN its row goes there under a second, and the list is as it would
/// be without it; with reduced motion it is there at once.
#[gpui::test]
fn its_way_into_the_list_ends(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (view, cx) = beside(&root, cx);
    let make = |name: &'static str, cx: &mut VisualTestContext| {
        let (pane, _) = start(&view, cx);
        draw(cx);
        let row = cx.debug_bounds("tab-row-1").or(cx.debug_bounds("tab-row-2")).unwrap();
        change(&view, cx, |ws, window, cx| ws.make_project_of(pane, name, window, cx));
        (pane, row)
    };
    let (pane, row) = make("Weather", cx);
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    let on_its_way = cx.debug_bounds("arriving").expect("nothing comes into the list");
    let begun = Instant::now();
    let mut seconds = 0.0;
    while cx.debug_bounds("arriving").is_some() {
        assert!(begun.elapsed() < Duration::from_secs(20), "it never ends");
        std::thread::sleep(Duration::from_millis(16));
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        seconds = begun.elapsed().as_secs_f32();
    }
    println!("it took {seconds} s");
    let pane_row: &'static str = format!("pane-row-{pane}").leak();
    let at = cx.debug_bounds(pane_row).expect("its pane is not listed");
    // It is seen between the row it was and the place of its box, whose head is over that row.
    let way = at.top() - gpui::px(50.0)..=row.top() + gpui::px(8.0);
    assert!(way.contains(&on_its_way.top()), "{on_its_way:?} from {row:?} to {at:?}");
    // Another frame moves nothing.
    draw(cx);
    assert_eq!(cx.debug_bounds(pane_row), Some(at));

    cx.update(|_, cx| trunkr_ui::motion::set(cx, Motion { mode: Mode::Off, ..Motion::default() }));
    make("Letters", cx);
    draw(cx);
    assert!(cx.debug_bounds("arriving").is_none());
}

/// WHEN the folder for projects is in a repository itself THEN a draft in it becomes a project
/// without the question whether that repository is meant: the folder was only made there.
#[gpui::test]
fn it_is_no_part_of_the_repository_around_it(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let around = trunkr_git::preflight::real(root.path()).to_string_lossy().into_owned();
    untrusted(&[&around], cx);
    let (view, cx) = beside(&root, cx);
    let (pane, folder) = start(&view, cx);
    change(&view, cx, |ws, window, cx| ws.make_project_of(pane, "Weather", window, cx));
    change(&view, cx, |ws, _, cx| {
        assert_eq!(ws.overlay.read(cx).top_dialog_title(cx), None);
        let last = ws.projects.built.last().unwrap();
        assert_eq!((last.name.as_str(), last.folder.as_str()), ("Weather", folder.as_str()));
    });
}

/// It waits behind a question about the project, and is over when the list is hidden meanwhile:
/// nothing asks for another frame then.
#[gpui::test]
fn its_way_waits_for_a_question_and_ends_with_the_list(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (view, cx) = beside(&root, cx);
    let (pane, _) = start(&view, cx);
    draw(cx);
    cx.update(|window, cx| {
        let choices = vec![Choice::new("Not now", ChoiceKind::Normal, ())];
        open_dialog(window, cx, DialogOptions::new("Trust it?", choices), |_, _, _| {});
    });
    let time = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).arrival_time());
    change(&view, cx, |ws, window, cx| ws.make_project_of(pane, "Weather", window, cx));
    for _ in 0..8 {
        draw(cx);
    }
    assert_eq!(time(cx), Some(0.0), "it is missed behind the question");
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(time(cx).is_some_and(|time| time > 0.0), "it does not go on");
    change(&view, cx, |ws, _, cx| {
        ws.sidebar.visible = false;
        cx.notify();
    });
    for _ in 0..4 {
        draw(cx);
    }
    assert_eq!(time(cx), None);
}
