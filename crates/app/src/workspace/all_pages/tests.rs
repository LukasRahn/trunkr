use std::path::Path;

use gpui::TestAppContext;
use serde_json::json;
use trunkr_chat::pages::{Writer, Written};

use super::super::failover::tests::{Cx, SID, Two, claude_in, setup, until};
use super::super::pulse::tests::draw;
use super::*;
use crate::config::AppConfig;

/// A window with the projects "Shop", where both panes are, and "Docs", and four pages: two of
/// Claude Code's in Shop, one of them in two versions, one of Codex's in Docs, one in a folder of no
/// project's. Pane 1 has the conversation of the first two.
pub(in crate::workspace) fn window(
    cx: &mut TestAppContext,
) -> (Entity<Workspace>, &mut Cx, Two, tempfile::TempDir) {
    // A link on the way to a page is none to follow: macOS has one there.
    let temp = std::env::temp_dir();
    let temp = if cfg!(windows) { temp } else { temp.canonicalize().unwrap() };
    let data = tempfile::tempdir_in(temp).unwrap();
    let (view, cx, two) = setup(cx);
    let docs = two.tmp.path().join("docs");
    std::fs::create_dir(&docs).unwrap();
    let (shop, docs) = (two.work.to_string_lossy(), docs.to_string_lossy());
    let mut config = crate::config::load_isolated(data.path());
    config.config.insert(
        "workspaces".into(),
        json!([
            {"id": "shop", "name": "Shop", "rootCwd": shop, "grid": {"rows": 1, "cols": 1}},
            {"id": "docs", "name": "Docs", "rootCwd": docs, "grid": {"rows": 1, "cols": 1}},
        ]),
    );
    cx.update(|_, cx| {
        cx.bind_keys(crate::key_bindings(None));
        cx.bind_keys(crate::picker::bindings(None));
        cx.set_global(AppConfig(config));
        view.update(cx, |ws, cx| ws.refresh_projects(cx));
    });
    writes("claude", SID, &shop, "Checkout", "<h1>Pay</h1> with a card", 4, cx);
    writes("claude", SID, &shop, "Sales", "<h1>Sales</h1> <p>Nobody bought a ticket", 3, cx);
    writes("codex", "c-1", &docs, "Guide", "<h1>How to</h1> <p>Buy a ticket first", 2, cx);
    writes("claude", "a-1", "/elsewhere", "Lost", "<p>Nowhere", 1, cx);
    writes("claude", SID, &shop, "Checkout", "<h1>Pay</h1> with a voucher", 5, cx);
    (view, cx, two, data)
}

fn writes(agent: &str, talk: &str, folder: &str, title: &str, html: &str, at: u64, cx: &mut Cx) {
    let writer =
        Writer { agent: agent.into(), conversation: Some(talk.into()), folder: folder.into() };
    let page =
        Written { block: 0, title: title.into(), nth: 0, html: html.into(), at: Some(at * 1000) };
    cx.update(|_, cx| store(cx).read(cx).note(writer, vec![page], "a{}\n".into()));
    until(cx, "the page", |cx| {
        cx.update(|_, cx| {
            store(cx).read(cx).pages().all().iter().any(|p| p.newest().at == at * 1000)
        })
    });
}

fn open(view: &Entity<Workspace>, project: Option<&str>, cx: &mut Cx) {
    let action = AllPages { project: project.map(str::to_owned) };
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_pages(&action, window, cx)));
    cx.run_until_parked();
    draw(cx);
}

fn card(view: &Entity<Workspace>, cx: &mut Cx) -> Option<Entity<PagesCard>> {
    cx.update(|_, cx| view.read(cx).open.pages.as_ref().map(|(card, _)| card.clone()))
}

/// The names in the list, and which of them is marked.
fn names(view: &Entity<Workspace>, cx: &mut Cx) -> (Vec<String>, Option<usize>) {
    let card = card(view, cx).expect("no list");
    cx.update(|_, cx| (card.read(cx).names(), card.read(cx).marked()))
}

/// `keys` in the list, and what comes of it once it looked in the pages too.
fn press(view: &Entity<Workspace>, keys: &str, cx: &mut Cx) {
    cx.simulate_keystrokes(keys);
    until(cx, "the search", |cx| {
        let Some(card) = card(view, cx) else { return true };
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.update(|_, cx| !card.read(cx).looks())
    });
    draw(cx);
}

fn types(view: &Entity<Workspace>, text: &str, cx: &mut Cx) {
    cx.simulate_input(text);
    press(view, "", cx);
}

pub(in crate::workspace) fn page(name: &str, cx: &mut Cx) -> Option<Page> {
    cx.update(|_, cx| {
        let pages = store(cx).read(cx).pages().all();
        pages.into_iter().find(|page| page.name() == name).cloned()
    })
}

/// What the message on the window says, and its button pressed.
fn undo_of(view: &Entity<Workspace>, cx: &mut Cx) -> (String, String) {
    let said = cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            let card = ws.messages.stack.visible().pop().expect("nothing is said");
            let said = (card.title.clone(), card.line.clone());
            let (label, run) = card.action.clone().expect("it has no button");
            assert_eq!(label, "Undo");
            run(ws, window, cx);
            said
        })
    });
    cx.run_until_parked();
    said
}

/// WHEN the list of all pages is opened THEN it has those of the project the user is in, the one
/// written last first, and Tab shows those of all; Esc gives the pane its keys back.
#[gpui::test]
fn the_list_has_the_pages_of_the_project(cx: &mut TestAppContext) {
    let (view, cx, _two, _data) = window(cx);
    let had = cx.update(|window, cx| window.focused(cx));
    open(&view, None, cx);
    assert_eq!(names(&view, cx), (vec!["Checkout".into(), "Sales".into()], Some(0)));
    press(&view, "tab", cx);
    let all = ["Checkout", "Sales", "Guide", "Lost"].map(String::from).to_vec();
    assert_eq!(names(&view, cx), (all.clone(), Some(0)));
    press(&view, "escape", cx);
    assert!(card(&view, cx).is_none());
    assert_eq!(cx.update(|window, cx| window.focused(cx)), had);

    // From a project's menu; the same way closes it again.
    open(&view, Some("docs"), cx);
    assert_eq!(names(&view, cx).0, ["Guide"]);
    open(&view, None, cx);
    assert!(card(&view, cx).is_none());

    // One project without any: empty where it was asked for, else all there is.
    let ids = ["Checkout", "Sales"].map(|name| page(name, cx).unwrap().id);
    cx.update(|_, cx| {
        store(cx).update(cx, |store, cx| ids.iter().for_each(|id| drop(store.remove(id, cx))));
    });
    open(&view, Some("shop"), cx);
    assert!(names(&view, cx).0.is_empty());
    assert!(cx.debug_bounds("pages-empty").is_some());
    press(&view, "escape", cx);
    open(&view, None, cx);
    assert_eq!(names(&view, cx).0, all[2..]);
}

/// WHEN something is typed THEN the names that have it are there at once, and after a moment the
/// pages that say it, with the words round it.
#[gpui::test]
fn a_page_is_found_by_its_name_and_by_its_words(cx: &mut TestAppContext) {
    let (view, cx, _two, _data) = window(cx);
    open(&view, None, cx);
    press(&view, "tab", cx);
    cx.simulate_input("sal");
    assert_eq!(names(&view, cx).0, ["Sales"]);
    press(&view, "secondary-a", cx);
    types(&view, "ticket", cx);
    assert_eq!(names(&view, cx).0, ["Sales", "Guide"]);
    let list = card(&view, cx).unwrap();
    let said = cx.update(|_, cx| list.read(cx).said());
    assert_eq!(said, ["\u{2026}bought a ticket", "How to Buy a ticket first"]);
    // The words of the newest version alone: the one before is not what opens.
    press(&view, "secondary-a", cx);
    types(&view, "card", cx);
    assert!(names(&view, cx).0.is_empty());
    press(&view, "secondary-a", cx);
    // The project it is of finds it too.
    types(&view, "docs", cx);
    assert_eq!(names(&view, cx).0, ["Guide"]);
}

/// WHEN a page is removed THEN nothing asks, and Undo brings it back: in the list, and from the
/// message once the list is closed.
#[gpui::test]
fn a_removed_page_comes_back(cx: &mut TestAppContext) {
    let (view, cx, _two, data) = window(cx);
    let sales = page("Sales", cx).unwrap();
    open(&view, None, cx);
    press(&view, "delete", cx);
    assert_eq!(names(&view, cx), (vec!["Sales".into()], Some(0)));
    // A key that is held down takes one.
    press(&view, "delete", cx);
    assert_eq!(names(&view, cx).0, ["Sales"]);
    press(&view, "secondary-z", cx);
    assert_eq!(names(&view, cx), (vec!["Checkout".into(), "Sales".into()], Some(0)));

    std::thread::sleep(Duration::from_millis(super::super::super::prompt_list::HELD_MS + 50));
    press(&view, "right delete escape", cx);
    assert!(page("Sales", cx).is_none());
    assert_eq!(undo_of(&view, cx), ("Sales".into(), "Removed".into()));
    assert_eq!(page("Sales", cx), Some(sales.clone()));
    let file = data.path().join(crate::page_store::FOLDER).join(&sales.newest().file);
    assert!(file.is_file(), "its file went");
}

/// WHEN a page gets a name THEN it stands in the list, the page is kept, and the keys are the
/// list's again.
#[gpui::test]
fn a_page_gets_a_name_of_the_users(cx: &mut TestAppContext) {
    let (view, cx, _two, _data) = window(cx);
    open(&view, None, cx);
    press(&view, "right f2", cx);
    press(&view, "secondary-a", cx);
    // The keys of the list are the name's for as long.
    types(&view, "What we sold", cx);
    press(&view, "enter", cx);
    assert_eq!(names(&view, cx), (vec!["Checkout".into(), "What we sold".into()], Some(1)));
    let named = page("What we sold", cx).unwrap();
    assert_eq!((named.kept, named.title()), (true, "Sales"));
    types(&view, "sales", cx);
    assert_eq!(names(&view, cx).0, ["What we sold"], "by its agent's name too");
    press(&view, "secondary-a backspace right", cx);
    press(&view, "f2", cx);
    types(&view, "x", cx);
    press(&view, "escape", cx);
    assert!(card(&view, cx).is_some(), "Esc is the name's");
    assert_eq!(names(&view, cx).0[1], "What we sold");
    press(&view, "left enter", cx);
    assert!(card(&view, cx).is_none(), "Enter opens the one before");
}

/// WHEN a page is opened from the list THEN it stands beside the pane the user is in; without a tab
/// in front it has one of its own, where its agent worked.
#[cfg(page)]
#[gpui::test]
fn a_page_opens_beside_or_in_a_tab(cx: &mut TestAppContext) {
    trunkr_core::flags::set_page_support(true);
    cx.update(|cx| cx.set_global(crate::browser_pane::look::TestEngine));
    let (view, cx, _two, data) = window(cx);
    let shown = |view: &Entity<Workspace>, pane, cx: &mut Cx| {
        cx.update(|_, cx| view.read(cx).browser_view_of(pane).map(|v| v.read(cx).url().to_owned()))
    };
    let folder = data.path().join(crate::page_store::FOLDER);
    let url = |page: &Page| url_of(&folder.join(&page.newest().file));
    let checkout = page("Checkout", cx).unwrap();
    open(&view, None, cx);
    press(&view, "enter", cx);
    until(cx, "the page beside", |cx| cx.update(|_, cx| view.read(cx).panes_in_tab(0).len() == 3));
    assert_eq!(shown(&view, 3, cx), url(&checkout));
    assert_eq!(cx.update(|_, cx| view.read(cx).active), 1, "the keyboard stays");

    cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
    let guide = page("Guide", cx).unwrap();
    let open = OpenPage { id: guide.id.clone() };
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_page(&open, window, cx)));
    until(cx, "a tab of its own", |cx| cx.update(|_, cx| view.read(cx).tabs.count() == 2));
    cx.update(|_, cx| {
        let ws = view.read(cx);
        let project = ws.tabs.place(1).and_then(|place| ws.project_of_place(place));
        assert_eq!(project, Some("docs"));
        assert!(ws.panes_in_front(), "nobody sees it");
    });
    let its = cx.update(|_, cx| view.read(cx).active);
    assert_eq!(shown(&view, its, cx), url(&guide));

    // Somebody deleted it: that is said, and it leaves the list.
    std::fs::remove_file(folder.join(&guide.newest().file)).unwrap();
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_page(&open, window, cx)));
    until(cx, "it is out of the list", |cx| page("Guide", cx).is_none());
    assert_eq!(cx.update(|_, cx| view.read(cx).tabs.count()), 2);
    assert!(page("Checkout", cx).is_some());
}

/// WHEN a page that is open is chosen again THEN the pane that has it comes in front, from Home, from
/// another tab and while it was not on screen since the start, and no second one opens. WHEN several
/// panes are in front that have nothing to do with a page THEN it has a tab of its own.
#[cfg(page)]
#[gpui::test]
fn a_page_that_is_open_is_gone_to(cx: &mut TestAppContext) {
    trunkr_core::flags::set_page_support(true);
    cx.update(|cx| cx.set_global(crate::browser_pane::look::TestEngine));
    let (view, cx, _two, data) = window(cx);
    // How many tabs, how many panes the first has, which tab is in front, and the active pane.
    let stands = |cx: &mut Cx| {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let first = ws.panes_in_tab(0).len();
            (ws.tabs.count(), first, ws.tabs.active_index(), ws.active, ws.panes_in_front())
        })
    };
    let open = OpenPage { id: page("Guide", cx).unwrap().id };
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_page(&open, window, cx)));
    until(cx, "the first page", |cx| stands(cx).3 > 2);
    draw(cx);
    let guide = stands(cx).3;
    assert_eq!(stands(cx), (2, 2, 1, guide, true), "it squeezed the panes");

    let checkout = page("Checkout", cx).unwrap();
    change(&view, cx, |ws, window, cx| {
        ws.show_pane_of(&leaf_id(1), window, cx);
        ws.open_page(&OpenPage { id: checkout.id.clone() }, window, cx);
    });
    until(cx, "the page beside", |cx| stands(cx).1 == 3);
    let beside = cx.update(|_, cx| view.update(cx, |ws, cx| ws.pane_with_page(&checkout, cx)));
    let beside = beside.expect("it is open nowhere");
    for round in 0..3 {
        match round {
            0 => change(&view, cx, |ws, window, cx| ws.show_home(window, cx)),
            1 => change(&view, cx, |ws, window, cx| ws.show_pane_of(&leaf_id(guide), window, cx)),
            _ => change(&view, cx, |ws, window, cx| {
                ws.show_pane_of(&leaf_id(guide), window, cx);
                ws.was_not_seen(beside);
            }),
        }
        choose_until(&view, &checkout, beside, cx);
        assert_eq!(stands(cx), (2, 3, 0, beside, true), "round {round}");
    }
    let folder = data.path().join(crate::page_store::FOLDER);
    let url = url_of(&folder.join(&checkout.newest().file));
    let shows = cx.update(|_, cx| {
        view.read(cx).browser_view_of(beside).map(|view| view.read(cx).url().to_owned())
    });
    assert_eq!(shows, url);
}

/// `page` chosen in the list, until pane `pane` is the active one.
#[cfg(page)]
fn choose_until(view: &Entity<Workspace>, page: &Page, pane: PaneId, cx: &mut Cx) {
    let open = OpenPage { id: page.id.clone() };
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_page(&open, window, cx)));
    until(cx, "the pane it is open in", |cx| {
        cx.update(|_, cx| view.read(cx).active == pane && view.read(cx).panes_in_front())
    });
    draw(cx);
}

#[cfg(page)]
fn change(
    view: &Entity<Workspace>,
    cx: &mut Cx,
    f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>),
) {
    cx.update(|window, cx| view.update(cx, |ws, cx| f(ws, window, cx)));
    cx.run_until_parked();
    draw(cx);
}

/// WHEN a page has the whole tab THEN its way back says where that leads: to its chat or its agent, and to
/// any other pane by its name.
#[cfg(page)]
#[gpui::test]
fn the_way_back_says_where_it_leads(cx: &mut TestAppContext) {
    trunkr_core::flags::set_page_support(true);
    cx.update(|cx| cx.set_global(crate::browser_pane::look::TestEngine));
    let (view, cx, _two, _data) = window(cx);
    cx.simulate_resize(gpui::size(gpui::px(900.0), gpui::px(700.0)));
    change(&view, cx, |ws, window, cx| {
        ws.rename_pane(2, "Dev server", cx);
        ws.activate(1, window, cx);
    });
    let open = |name: &str, cx: &mut Cx| {
        let open = OpenPage { id: page(name, cx).unwrap().id };
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_page(&open, window, cx)));
        until(cx, "the page", |cx| cx.update(|_, cx| view.read(cx).active > 2));
        draw(cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            (ws.active, ws.browser_view_of(ws.active).unwrap().read(cx).way_back())
        })
    };
    let says = |label: &str, tip: &str| Some((label.to_owned(), tip.to_owned()));
    let (new, back) = open("Checkout", cx);
    assert_eq!(back, says("Back to its agent", "Back to its agent"));
    change(&view, cx, |ws, window, cx| {
        ws.close_pane(new, window, cx);
        ws.close_pane(1, window, cx);
        ws.activate(2, window, cx);
    });
    let (_, back) = open("Guide", cx);
    assert_eq!(back, says("Back", "Back to Dev server"));
}

/// WHEN the answer a page is from is asked for THEN the pane with its conversation comes in front; a
/// conversation that is gone is said, and one nobody knows has no such row.
#[gpui::test]
fn a_page_leads_to_its_answer(cx: &mut TestAppContext) {
    let (view, cx, _two, _data) = window(cx);
    let [sales, guide] = ["Sales", "Guide"].map(|name| page(name, cx).unwrap());
    let go = |page: &Page, cx: &mut Cx| {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.go_to_answer(page.clone(), None, window, cx))
        });
    };
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            ws.activate(2, window, cx);
            assert_eq!(ws.home_of_page(&sales, cx), Some(1));
            assert!(ws.has_page_answer(&sales, cx) && ws.has_page_answer(&guide, cx));
            let mut lost = sales.clone();
            lost.conversation = None;
            assert!(!ws.has_page_answer(&lost, cx));
        });
    });
    go(&sales, cx);
    cx.run_until_parked();
    assert_eq!(cx.update(|_, cx| view.read(cx).active), 1);
    // Another conversation is in the pane since, and this one is nowhere on the disk.
    cx.update(|_, cx| {
        let ws = view.read(cx);
        ws.panes[&1].view.clone().update(cx, |v, cx| v.set_status(claude_in("another"), cx));
    });
    cx.run_until_parked();
    go(&sales, cx);
    until(cx, "a word about it", |cx| {
        cx.update(|window, cx| {
            let host = trunkr_ui::OverlayHost::for_window(window, cx);
            host.and_then(|host| host.read(cx).last_flash()).is_some_and(|said| said == NO_ANSWER)
        })
    });
}

/// The rows of a page's menu fit what became of it, and those of a file of the user's say nothing of
/// the list.
#[gpui::test]
fn the_menu_of_a_page_keeps_it_or_not(cx: &mut TestAppContext) {
    let (view, cx, _two, data) = window(cx);
    let sales = page("Sales", cx).unwrap();
    let file = data.path().join(crate::page_store::FOLDER).join(&sales.newest().file);
    let ways = |file: &Path, cx: &mut Cx| -> Vec<(&str, PageWay)> {
        let rows = cx.update(|_, cx| crate::page_rows::of(file, None, cx));
        rows.into_iter()
            .map(|row| (row.label, row.way))
            .skip_while(|(l, _)| *l != "Copy as picture")
            .skip(1)
            .collect()
    };
    let all = (NAME, PageWay::All);
    assert_eq!(ways(&file, cx), [("Keep", PageWay::Keep(true)), all]);
    let go = |way: PageWay, cx: &mut Cx| {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_page_way(1, &file, way, window, cx));
        });
        cx.run_until_parked();
    };
    go(PageWay::Keep(true), cx);
    assert!(page("Sales", cx).unwrap().kept);
    assert_eq!(ways(&file, cx), [("Do not keep", PageWay::Keep(false)), all]);
    assert!(ways(Path::new("/x/mine.html"), cx).is_empty());
    go(PageWay::All, cx);
    draw(cx);
    let all = vec!["Checkout".into(), "Sales".into()];
    assert_eq!(names(&view, cx), (all, Some(1)), "those of its project, and itself marked");
}

/// WHEN a page's menu in a window of its pane's own leads to the list THEN that opens in the main
/// window and has its keys.
#[gpui::test]
fn the_list_opens_in_the_main_window(cx: &mut TestAppContext) {
    let (view, cx, _two, data) = window(cx);
    let sales = page("Sales", cx).unwrap();
    let file = data.path().join(crate::page_store::FOLDER).join(&sales.newest().file);
    super::super::tearoff::tests::tear_off(&view, 1, cx);
    let own = cx.update(|_, cx| view.read(cx).window_of(1));
    own.update(cx, |_, window, cx| {
        view.update(cx, |ws, cx| ws.open_page_way(1, &file, PageWay::All, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    draw(cx);
    assert_eq!(names(&view, cx).1, Some(1));
    let list = card(&view, cx).unwrap();
    assert!(cx.update(|window, cx| list.read(cx).has_focus(window, cx)));
}

/// WHEN a page's name is typed into Ctrl+K THEN it is there, and Enter opens it; nothing is there
/// before anything is typed.
#[gpui::test]
fn a_page_is_found_everywhere(cx: &mut TestAppContext) {
    let (view, cx, _two, _data) = window(cx);
    let found = |query: &str, cx: &mut Cx| {
        cx.update(|_, cx| found_pages(query, &view.read(cx).projects.built, cx))
    };
    assert!(found("", cx).is_empty() && found("check sales", cx).is_empty());
    let pages = found("CHECK", cx);
    let id = page("Checkout", cx).unwrap().id;
    let [Entry { label, target, detail, .. }] = &pages[..] else { panic!("{pages:?}") };
    assert_eq!((label.as_str(), target), ("Checkout", &Target::Page { id }));
    assert!(detail.starts_with("Shop \u{b7} "), "{detail}");
    assert!(found("lost", cx)[0].detail.starts_with("Claude Code"), "it is of no project");
}
