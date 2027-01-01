//! macOS's menu bar. It exists so the system's shortcuts work: Cmd+Q, Cmd+H and Cmd+M, and Cut,
//! Copy and Paste in the app's own text fields. The terminal's copy and paste are its own chords,
//! and everything else is the app's chrome. Compiled everywhere, so CI's own runners check it, and
//! used on macOS only.

use gpui::{App, KeyBinding, Menu, MenuItem, OsAction, Window, actions};
use trunkr_ui::text_input_actions as text;

use trunkr_core::flags::Flags;
use trunkr_core::keep_terminals::KeepTerminals;

use crate::workspace::{ClosePane, OpenSettings, SplitDown, SplitRight, ToggleMaximize, Workspace};

actions!(mac_menu, [Hide, HideOthers, ShowAll, Quit, QuitAndEnd, Minimize, Zoom]);

/// What the menu's items do. Once at the start: unlike the keys, these outlive a rebinding.
pub fn init(cx: &mut App) {
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Quit, cx| quit(cx));
    cx.on_action(|_: &QuitAndEnd, cx| cx.defer(|cx| quit_as(Some(KeepTerminals::Never), cx)));
    cx.on_action(|_: &Minimize, cx| on_active_window(cx, Window::minimize_window));
    cx.on_action(|_: &Zoom, cx| on_active_window(cx, Window::zoom_window));
}

/// The system's chords, which `keybindings::OS_RESERVED_MAC` keeps out of Settings.
pub fn keys() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimize, None),
    ]
}

/// No About item: gpui has no system About panel. No Close in Window: Cmd+W is the app's own.
/// Settings and the Pane menu dispatch the app's own actions, so their shortcuts are the keymap's
/// chords; `bind_all_keys` builds the menus again after every rebinding (#583).
pub fn menus() -> Vec<Menu> {
    let mut app = vec![
        MenuItem::action("Settings\u{2026}", OpenSettings),
        MenuItem::separator(),
        MenuItem::action("Hide Trunkr", Hide),
        MenuItem::action("Hide Others", HideOthers),
        MenuItem::action("Show All", ShowAll),
        MenuItem::separator(),
        MenuItem::action("Quit Trunkr", Quit),
    ];
    // #765: with terminals kept, a quit that ends them whatever the setting says.
    if Flags::this_build().keep_terminals {
        app.push(MenuItem::action("Quit and End Everything", QuitAndEnd));
    }
    vec![
        Menu::new("Trunkr").items(app),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", text::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", text::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", text::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", text::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", text::Paste, OsAction::Paste),
            MenuItem::os_action("Select All", text::SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("Pane").items([
            MenuItem::action("Split right", SplitRight),
            MenuItem::action("Split down", SplitDown),
            MenuItem::action("Maximize pane", ToggleMaximize),
            MenuItem::separator(),
            MenuItem::action("Close pane", ClosePane),
        ]),
        Menu::new("Window")
            .items([MenuItem::action("Minimize", Minimize), MenuItem::action("Zoom", Zoom)]),
    ]
}

fn on_active_window(cx: &mut App, act: fn(&Window)) {
    if let Some(window) = cx.active_window() {
        let _ = window.update(cx, |_, window, _| act(window));
    }
}

/// Quit asks what the main window's × asks, about running sessions and unsaved edits; the other
/// windows go with it (#856). The Dock's Quit and a log-out come past it and ask nothing: what is
/// unsaved then is offered at the next start (`workspace::unsaved`).
/// Deferred: a menu item or Cmd+Q is dispatched inside the active window's update, and a window
/// cannot be updated again from in there (the call fails, and Quit would do nothing).
fn quit(cx: &mut App) {
    cx.defer(quit_now);
}

fn quit_now(cx: &mut App) {
    quit_as(None, cx);
}

/// A quit as the main window's × asks it, with `choice` for its terminals (#765).
fn quit_as(choice: Option<KeepTerminals>, cx: &mut App) {
    let main = cx.windows().iter().find_map(|w| w.downcast::<Workspace>());
    let _ = if let Some(main) = main {
        main.update(cx, |ws, window, cx| {
            if ws.close_as(choice, window, cx) {
                window.remove_window();
            }
        })
    } else {
        cx.quit();
        Ok(())
    };
}
