//! Settings' History menu (#943): the versions of the theme file in use, newest first, and the
//! deleted theme files, each brought back with a click and shown at once.

use std::collections::BTreeSet;
use std::path::PathBuf;

use chrono::Local;
use gpui::{AnyElement, App, IntoElement, ParentElement, Styled, Window, div};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::theme_file;
use trunkr_core::theme_history::{Entry, Kind};
use trunkr_ui::{
    Align, Button, MenuFamily, MenuItem, Pressed, Size, Tip, menu_anchor, open_dropdown,
};

use super::{Cat, page_failed};
use crate::theme_files::{self, ThemeFiles};
use crate::theme_history::{self as history, Gone};

/// The History button beside the Theme select, its menu hanging off it; disabled while there is
/// nothing to go back to.
pub(super) fn history_button(cx: &App) -> AnyElement {
    let empty = history_items(cx).is_empty();
    let button = Button::new("set-theme-history", "History")
        .size(Size::Compact)
        .disabled(empty)
        .on_press(|_: &Pressed, window, cx| {
            let (at, items) = (window.mouse_position(), history_items(cx));
            open_dropdown(window, cx, MenuFamily::Floating, at, items);
        });
    let button = div().relative().child(button).child(menu_anchor(Align::Left));
    if empty {
        Tip::new("set-theme-history-tip", "No earlier versions yet", button).into_any_element()
    } else {
        button.into_any_element()
    }
}

/// The versions of the theme file in use, newest first and the newest checked, then "Deleted"
/// when a theme file can come back. Empty when there is nothing to go back to.
pub(super) fn history_items(cx: &App) -> Vec<MenuItem> {
    let Some(root) = root(cx) else { return Vec::new() };
    let now = Local::now();
    let mut items = Vec::new();
    if let Some(id) = theme_files::in_use(cx) {
        // A broken file is none of its versions: even its only one is a way back then.
        let problems = cx.try_global::<ThemeFiles>().map(|f| &f.look.problems);
        let broken = matches!(problems.and_then(|p| p.get(&id)), Some((Err(_), _)));
        let entries = history::entries(&root, &id);
        let versions: Vec<Entry> = entries.into_iter().rev().filter(|e| e.is_version()).collect();
        if versions.len() > 1 || broken {
            let ats: Vec<u64> = versions.iter().map(|e| e.at).collect();
            let labels = history::labels(&ats, &now);
            for (i, (e, label)) in versions.into_iter().zip(labels).enumerate() {
                let id = id.clone();
                let restore = move |window: &mut Window, cx: &mut App| {
                    restore_version(&id, e, window, cx);
                };
                let item = MenuItem::item(label, restore);
                items.push(marked(item, e.kind).current(i == 0 && !broken));
            }
        }
    }
    let deleted = deleted_items(cx);
    if !deleted.is_empty() {
        items.push(MenuItem::submenu("Deleted", deleted));
    }
    items
}

/// One row per deleted theme file, by its name, with when it went; a click brings it back.
pub(super) fn deleted_items(cx: &App) -> Vec<MenuItem> {
    let Some(root) = root(cx) else { return Vec::new() };
    let Some(files) = cx.try_global::<ThemeFiles>() else { return Vec::new() };
    let present: BTreeSet<String> = files.look.problems.keys().cloned().collect();
    let now = Local::now();
    let row = |Gone { id, version, deleted_at }: Gone| {
        let text = history::text(&root, &id, version).unwrap_or_default();
        let name = theme_file::parse(&id, &text).theme.map_or_else(|_| id.clone(), |f| f.name);
        let restore = move |window: &mut Window, cx: &mut App| {
            restore_version(&id, version, window, cx);
        };
        MenuItem::item(name, restore).right(history::label(deleted_at, &now))
    };
    history::deleted(&root, &present).into_iter().map(row).collect()
}

/// A version not saved in the themes folder says where it came from.
fn marked(item: MenuItem, kind: Kind) -> MenuItem {
    match kind {
        Kind::Sync => item.right("synced"),
        Kind::Restore => item.right("restored"),
        Kind::Kept => item.right("kept"),
        Kind::Save | Kind::Deleted => item,
    }
}

fn root(cx: &App) -> Option<PathBuf> {
    cx.try_global::<ThemeFiles>()?.history.clone()
}

/// Brings version `e` of `id` back into the themes folder (a few small files, so here and now),
/// and has the folder looked at at once, so the window shows it.
fn restore_version(id: &str, e: Entry, window: &mut Window, cx: &mut App) {
    let Some(files) = cx.try_global::<ThemeFiles>() else { return };
    let (Some(themes), Some(root)) = (files.dir.clone(), files.history.clone()) else { return };
    match history::restore(&root, &themes, id, e, epoch_now_ms()) {
        Ok(()) => theme_files::refresh(cx),
        Err(e) => page_failed(Cat::Appearance.label(), format!("Restore failed: {e}"), window, cx),
    }
}
