//! The keyboard across the window: every part is reached by a shortcut, worked with the arrows, and
//! left with Esc, back to the terminal. Tests alone: each part has its keys in its own file.

use gpui::{Entity, FocusHandle, TestAppContext, VisualTestContext, Window, px, size};
use serde_json::json;
use trunkr_core::doc_tabs::DocKind;
use trunkr_core::keybindings::Action;

use super::Workspace;
use super::projects::tests::{change, folders, real_repository, repository, tab, window};

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }
}

fn keys(keys: &str, cx: &mut VisualTestContext) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        draw(cx);
    }
}

/// The shortcut of `action` as Settings lists it on this system: Cmd on a Mac where it is Ctrl
/// elsewhere.
fn press(action: Action, cx: &mut VisualTestContext) {
    let stroke = crate::stroke_of(&crate::resolved_bindings(None), action);
    keys(&stroke.expect("it has no key"), cx);
}

/// The window in front with the keyboard in its active pane.
fn begin(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.simulate_resize(size(px(1280.0), px(800.0)));
    cx.update(|window, _| window.activate_window());
    draw(cx);
    change(view, cx, |ws, window, cx| ws.activate_in_tab(window, cx));
    draw(cx);
    assert!(in_pane(view, cx));
}

fn pane_keys(ws: &Workspace, cx: &gpui::App) -> FocusHandle {
    ws.panes[&ws.active].view.read(cx).focus_handle().clone()
}

/// Whether the active pane has the keyboard.
fn in_pane(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    read(view, cx, |ws, window, cx| pane_keys(ws, cx).is_focused(window))
}

fn read<R>(
    view: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    read: impl FnOnce(&Workspace, &Window, &gpui::App) -> R,
) -> R {
    cx.update(|window, cx| read(view.read(cx), window, cx))
}

/// The open menu hangs off the row that has the keys.
fn menu_of_the_row(cx: &mut VisualTestContext) {
    let row = cx.debug_bounds("row-keys").expect("no row has the keys");
    let menu = cx.debug_bounds("menu").expect("no menu");
    let hangs = (row.bottom() - menu.top()).abs() < px(20.0) && menu.left() < row.right();
    assert!(hangs, "{menu:?} is not at {row:?}");
}

/// The menu key opens the menu of the pane, wherever the pointer is.
#[gpui::test]
fn the_menu_key_opens_the_menu_of_the_pane(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop] = &folders(&root, ["shop"]);
    let (view, cx) = window(json!([]), vec![tab(1, "One", shop, None)], cx);
    begin(&view, cx);
    keys("shift-f10", cx);
    let menu = cx.debug_bounds("menu").expect("no menu");
    assert!(menu.left() > px(640.0), "not at the pane's button");
    keys("escape", cx);
    assert!(cx.debug_bounds("menu").is_none() && in_pane(&view, cx));
}

#[gpui::test]
fn the_next_tab_and_the_next_pane_have_a_key_each(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop] = &folders(&root, ["shop"]);
    let mut first = tab(1, "One", shop, None);
    first.tree = json!({"type": "split", "id": "split-1", "direction": "row", "sizes": [0.5, 0.5],
        "children": [
            {"type": "leaf", "id": "pane-1", "cwd": shop},
            {"type": "leaf", "id": "pane-3", "cwd": shop}]});
    let (view, cx) = window(json!([]), vec![first, tab(2, "Two", shop, None)], cx);
    begin(&view, cx);
    let at = |cx: &mut VisualTestContext| {
        read(&view, cx, |ws, _, _| (ws.tabs.active_index(), ws.active))
    };
    assert_eq!(at(cx), (0, 1));
    press(Action::NextPane, cx);
    assert_eq!(at(cx), (0, 3));
    press(Action::NextSession, cx);
    assert_eq!(at(cx), (1, 2));
    press(Action::PrevSession, cx);
    assert_eq!(at(cx), (0, 3));
    assert!(in_pane(&view, cx));
}

/// "Go to projects" shows the list and goes into it, at the row of what the user is in.
#[gpui::test]
fn the_project_list_works_by_key(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [notes, shop] = &folders(&root, ["notes", "shop"]);
    repository(std::slice::from_ref(shop), true, cx);
    let entry = |id: &str, name: &str, folder: &str| json!({"id": id, "name": name, "rootCwd": folder, "grid": {"rows": 1, "cols": 1}});
    let entries = json!([entry("notes", "Notes", notes), entry("shop", "Shop", shop)]);
    let tabs = vec![tab(1, "Notes", notes, Some("notes")), tab(2, "Shop", shop, Some("shop"))];
    let (view, cx) = window(entries, tabs, cx);
    change(&view, cx, |ws, _, _| ws.sidebar.visible = false);
    begin(&view, cx);
    let in_list = |cx: &mut VisualTestContext| {
        read(&view, cx, |ws, window, _| ws.list_has_keys(window).is_some())
    };
    press(Action::ProjectList, cx);
    assert!(in_list(cx) && read(&view, cx, |ws, _, _| ws.sidebar.visible));
    assert!(cx.debug_bounds("row-keys").is_some(), "no row shows that it has the keys");
    keys("escape", cx);
    assert!(in_pane(&view, cx) && cx.debug_bounds("row-keys").is_none());

    // The menu of a row, and back in the list after it.
    press(Action::ProjectList, cx);
    keys("menu", cx);
    menu_of_the_row(cx);
    keys("escape", cx);
    assert!(cx.debug_bounds("menu").is_none() && in_list(cx));

    // Down to "Just start", which stands last, and in the project over it.
    keys("end", cx);
    let last = cx.debug_bounds("just-start").expect("nothing starts without a project");
    assert!(last.contains(&cx.debug_bounds("row-keys").unwrap().center()));
    keys("up enter", cx);
    let shown = read(&view, cx, |ws, _, _| (ws.active, ws.on_empty_place()));
    assert_eq!(shown, (2, false));
    assert!(in_pane(&view, cx), "an opened row leaves the keyboard in the list");
}

/// "Go to right sidebar" goes in, Enter opens a file's changes, closing them leads back to the
/// list, and Esc to the terminal.
#[gpui::test]
fn the_right_panel_works_by_key(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop] = &folders(&root, ["shop"]);
    real_repository(shop, true, cx);
    for file in ["a.txt", "b.txt"] {
        std::fs::write(std::path::Path::new(shop).join(file), "changed\n").unwrap();
    }
    let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
        "grid": {"rows": 1, "cols": 1}}]);
    let (view, cx) = window(entries, vec![tab(1, "Shop", shop, Some("shop"))], cx);
    begin(&view, cx);
    // A row of its list shows that it has the keyboard.
    let has = |cx: &mut VisualTestContext| cx.debug_bounds("row-keys").is_some();
    let front = |cx: &mut VisualTestContext| read(&view, cx, |ws, _, _| ws.side.front());

    press(Action::PanelKeys, cx);
    // git answers on threads of its own.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !has(cx) {
        assert!(std::time::Instant::now() < until, "the keyboard did not go into the panel");
        std::thread::sleep(std::time::Duration::from_millis(50));
        draw(cx);
    }
    keys("shift-f10", cx);
    menu_of_the_row(cx);
    keys("escape down enter", cx);
    assert_eq!(front(cx), Some(DocKind::Diff), "Enter opened no changes");
    keys("escape", cx);
    assert_eq!(front(cx), None);
    assert!(has(cx), "back from the changes the list has the keyboard again");
    keys("escape", cx);
    assert!(in_pane(&view, cx));

    // Put away with the keyboard in it, the terminal has it again.
    press(Action::PanelKeys, cx);
    assert!(has(cx));
    press(Action::SidePanel, cx);
    assert!(!has(cx));
    assert!(in_pane(&view, cx), "the keyboard went with the panel");
}

/// Home and the Library are left with Esc, wherever Tab went on them.
#[gpui::test]
fn home_and_the_library_are_left_by_key(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let [shop] = &folders(&root, ["shop"]);
    let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
        "grid": {"rows": 1, "cols": 1}}]);
    let (view, cx) = window(entries, vec![tab(1, "Shop", shop, Some("shop"))], cx);
    begin(&view, cx);
    for tabs in [0, 1, 4, 15] {
        press(Action::Home, cx);
        assert!(read(&view, cx, |ws, _, _| ws.on_home()));
        for _ in 0..tabs {
            keys("tab", cx);
        }
        keys("escape", cx);
        assert!(!read(&view, cx, |ws, _, _| ws.on_home()), "Esc after {tabs} Tabs left Home open");
        assert!(in_pane(&view, cx));

        change(&view, cx, |ws, window, cx| ws.show_library(None, window, cx));
        draw(cx);
        for _ in 0..tabs {
            keys("tab", cx);
        }
        assert!(read(&view, cx, |ws, _, _| ws.on_library()));
        keys("escape", cx);
        assert!(!read(&view, cx, |ws, _, _| ws.on_library()), "Esc after {tabs} Tabs");
        assert!(in_pane(&view, cx));
    }
}
