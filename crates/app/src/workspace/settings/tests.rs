//! Settings' tests over a window.

use std::cell::Cell;
use std::rc::Rc;

use super::appearance::*;
use super::help::*;
use super::rows::*;
use super::search::*;
use super::tools::*;
use super::*;
use gpui::{Focusable, point};
use trunkr_core::agent_tools;
use trunkr_core::palette::ThemeId;
use trunkr_core::settings_index::{self as index, row_of};
use trunkr_core::theme_file::Palette;
use trunkr_core::theme_ours;
use trunkr_secrets::SafeStorage;
use trunkr_ui::motion::Motion;
use trunkr_ui::{MenuFamily, MenuItem};

#[test]
fn a_tool_row_is_a_plain_name_and_what_it_does() {
    for (tool, name, line) in tools() {
        assert!(!name.contains('_') && !line.contains(tool) && line.ends_with('.'), "{tool}");
    }
    // Every tool this build offers the agents has its row.
    let offered = trunkr_core::agent_tools::tools();
    let names: Vec<&str> =
        offered.as_array().expect("a list").iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(!names.is_empty());
    for name in names {
        assert!(tools().any(|(tool, ..)| *tool == name), "{name} has no row");
    }
    // What can act without a card says no "asks" of its own: Ask and Allow are beside it.
    for (tool, _, line) in tools() {
        assert!(!(has_choice(tool) && line.to_lowercase().contains("asks")), "{tool}: {line}");
    }
}

/// A button without a fill looks like the state beside it, and nobody finds it: in Settings there
/// is none.
#[test]
fn every_button_of_settings_has_a_fill() {
    let at = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/workspace");
    let own = ["settings_account.rs", "settings_admin.rs", "settings_sync.rs"];
    let files = std::fs::read_dir(at.join("settings")).unwrap().map(|file| file.unwrap().path());
    let bare = concat!("ButtonVariant::", "Ghost");
    for file in files.chain(own.map(|name| at.join(name))) {
        assert!(!std::fs::read_to_string(&file).unwrap().contains(bare), "{}", file.display());
    }
}

/// The window drawn again, and what that started settled.
pub(super) fn draw_now(cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
}

/// Settings on its Agents page, drawn, with `installed` found on this device.
pub(super) fn agents_page(
    view: &Entity<Workspace>,
    installed: &[&str],
    cx: &mut gpui::VisualTestContext,
) -> Entity<agents::AgentsPage> {
    let found = installed.iter().map(|id| trunkr_core::agents::find(id).unwrap());
    let found = found.map(|def| (def, def.commands[0])).collect();
    cx.update(|window, cx| {
        let looked_at = Some(trunkr_ui::mono_ms());
        cx.set_global(crate::agents::Agents { found, looked_at });
        view.update(cx, |ws, cx| ws.open_settings_on(Cat::Agents, window, cx));
    });
    cx.run_until_parked();
    draw_now(cx);
    cx.update(|_, cx| {
        let (panel, _) = view.read(cx).open.settings.as_ref().unwrap();
        panel.read(cx).agents.clone().unwrap()
    })
}

/// Nothing moves (#1088): Settings' card comes 8 px down over 160 ms of real time, so a place
/// measured in its first frame is no longer under the pointer once a test has waited.
fn still(cx: &mut gpui::VisualTestContext) {
    cx.update(|_, cx| motion::set(cx, Motion { mode: motion::Mode::Off, ..Motion::default() }));
}

/// #815: a themes folder in `dir` with two good theme files and a broken one, read as the
/// start reads it. Its own subfolder: the history (#943) goes beside it.
fn theme_folder(dir: &std::path::Path, cx: &mut gpui::VisualTestContext) {
    let dir = &dir.join(crate::theme_files::FOLDER);
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("forest.json"), r##"{"name":"Forest","base":"nord"}"##).unwrap();
    std::fs::write(dir.join("aspen.json"), r##"{"name":"Zed","base":"light"}"##).unwrap();
    std::fs::write(dir.join("broken.json"), "{").unwrap();
    cx.update(|_, cx| cx.set_global(crate::theme_files::open(Some(dir.to_path_buf()))));
}

/// Settings open on Appearance: the panel.
fn appearance(
    view: &gpui::Entity<Workspace>,
    cx: &mut gpui::VisualTestContext,
) -> gpui::Entity<SettingsPanel> {
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Appearance, cx)));
    draw_now(cx);
    panel
}

/// #960: in a narrow window a row's description ends before its control, cut, and shows
/// whole on hover.
#[gpui::test]
fn a_long_description_is_cut_before_its_control(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    still(cx);
    cx.simulate_resize(gpui::size(px(640.0), px(1000.0)));
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    draw_now(cx);
    let desc = cx.debug_bounds("desc-Zoom").expect("the wheel's description");
    let ctrl = cx.debug_bounds("ctrl-Zoom").expect("the wheel's control");
    assert!(desc.right() <= ctrl.left(), "under the control: {desc:?} / {ctrl:?}");
    let whole = row_of("set-zoom").desc.expect("a description");
    let fits = cx.update(|window, _| {
        let style = window.text_style();
        let size = px(tokens::UI_FONT_SM);
        let run = style.to_run(whole.len());
        let line = window.text_system().shape_line(whole.into(), size, &[run], None);
        line.width <= desc.size.width
    });
    assert!(!fits, "the window is wide enough for all of it: the test checks nothing");
    let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
    cx.simulate_mouse_move(desc.center(), None, gpui::Modifiers::none());
    cx.run_until_parked();
    let delay = trunkr_core::timers::TooltipClock::DELAY_MS + 20;
    let delay = std::time::Duration::from_millis(delay);
    std::thread::sleep(delay);
    cx.executor().advance_clock(delay);
    cx.run_until_parked();
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    let tip = cx.update(|_, cx| overlay.read(cx).tip_text().cloned());
    assert_eq!(tip.as_deref(), Some(whole), "not whole on hover");
}

/// WHEN the window is narrow THEN a row's name is cut before its control, and its ⓘ is in reach.
#[gpui::test]
fn a_long_name_is_cut_before_its_control(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    still(cx);
    cx.simulate_resize(gpui::size(px(640.0), px(3000.0)));
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    let mut seen = 0;
    for cat in cx.update(|_, cx| SettingsPanel::cats(cx)) {
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(cat, cx)));
        draw_now(cx);
        for r in index::ROWS.iter().filter(|r| r.page == cat.label() && r.tip.is_some()) {
            let info = cx.debug_bounds(format!("{}-info", r.id).leak());
            let ctrl = cx.debug_bounds(format!("ctrl-{}", r.label).leak());
            let (Some(info), Some(ctrl)) = (info, ctrl) else { continue };
            assert!(info.right() <= ctrl.left(), "{}: {info:?} under {ctrl:?}", r.label);
            seen += 1;
        }
    }
    assert!(seen > 2, "the test checks nothing");
}

/// In a small window the row of a page that was opened from elsewhere was below what the list
/// showed: no row looked picked.
#[gpui::test]
fn the_open_pages_row_is_in_view_in_the_list(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    still(cx);
    cx.simulate_resize(gpui::size(px(640.0), px(300.0)));
    let mut row_of_page = |page: Cat, name: &'static str| {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings_on(page, window, cx));
        });
        (0..3).for_each(|_| draw_now(cx));
        let list = cx.update(|_, cx| {
            let (panel, _) = view.read(cx).open.settings.as_ref().unwrap();
            panel.read(cx).nav_scroll.bounds()
        });
        let row = cx.debug_bounds(name).expect("the page's row is drawn");
        assert!(row.top() >= list.top() && row.bottom() <= list.bottom(), "{row:?} in {list:?}");
        row.top()
    };
    let last = row_of_page(Cat::Help, "nav-Updates & help");
    let first = row_of_page(Cat::Terminal, "nav-Terminal");
    assert!(first < last, "it scrolls back up too");
}

const HISTORY_V1: &str = r##"{"name":"Forest","chrome":{"accent":"#eeeeee"}}"##;
/// Longer than `HISTORY_V1`: a look sees a new size whatever the clock's resolution.
const HISTORY_V2: &str = r##"{"name":"Forest","chrome":{"accent":"#dddddd"}}  "##;

/// #943: `tmp/themes` with `forest.json` at `HISTORY_V2`, its history `HISTORY_V1` and then
/// `HISTORY_V2` (minutes ago), read as the start reads it. The themes folder.
fn forest_with_history(
    tmp: &std::path::Path,
    cx: &mut gpui::VisualTestContext,
) -> std::path::PathBuf {
    use crate::theme_history as history;
    use trunkr_core::theme_history::Kind;
    let themes = tmp.join(crate::theme_files::FOLDER);
    std::fs::create_dir_all(&themes).unwrap();
    let root = history::root(&themes).unwrap();
    let now = trunkr_core::clock::epoch_now_ms();
    history::record(&root, "forest", HISTORY_V1, Kind::Save, now - 200_000).unwrap();
    history::record(&root, "forest", HISTORY_V2, Kind::Save, now - 100_000).unwrap();
    std::fs::write(themes.join("forest.json"), HISTORY_V2).unwrap();
    cx.update(|_, cx| cx.set_global(crate::theme_files::open(Some(themes.clone()))));
    themes
}

/// Runs the menu row `items[at]` as its click does.
fn click_row(items: Vec<MenuItem>, at: usize, cx: &mut gpui::VisualTestContext) {
    let Some(MenuItem::Item { on_select, .. }) = items.into_iter().nth(at) else {
        panic!("no row {at}");
    };
    cx.update(|window, cx| on_select(window, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn the_history_menu_restores_an_earlier_version_live(cx: &mut gpui::TestAppContext) {
    use trunkr_core::theme_history::Kind;
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let tmp = tempfile::tempdir().unwrap();
    let themes = forest_with_history(tmp.path(), cx);
    let panel = appearance(&view, cx);
    pick(&panel, ThemePick::File("forest".into()), cx);
    let items = cx.update(|_, cx| theme_history::history_items(cx));
    let checked: Vec<bool> =
        items.iter().map(|i| matches!(i, MenuItem::Item { current: Some(true), .. })).collect();
    assert_eq!(checked, [true, false], "the newest first, checked");
    click_row(items, 1, cx);
    assert_eq!(std::fs::read_to_string(themes.join("forest.json")).unwrap(), HISTORY_V1);
    let shown = cx.update(|_, cx| cx.global::<crate::theme::ActiveTheme>().palette);
    assert_eq!(shown.chrome.accent, trunkr_core::chrome::Rgba::hex(0xeeeeee));
    let root = crate::theme_history::root(&themes).unwrap();
    let entries = crate::theme_history::entries(&root, "forest");
    let kinds: Vec<Kind> = entries.into_iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [Kind::Save, Kind::Save, Kind::Restore]);
}

/// #943: one version and a file an agent broke: that version is the way back, unchecked.
#[gpui::test]
fn a_broken_theme_file_offers_its_last_good_version(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let tmp = tempfile::tempdir().unwrap();
    let themes = tmp.path().join(crate::theme_files::FOLDER);
    std::fs::create_dir_all(&themes).unwrap();
    std::fs::write(themes.join("forest.json"), HISTORY_V1).unwrap();
    cx.update(|_, cx| cx.set_global(crate::theme_files::open(Some(themes.clone()))));
    let panel = appearance(&view, cx);
    pick(&panel, ThemePick::File("forest".into()), cx);
    std::fs::write(themes.join("forest.json"), "{").unwrap();
    cx.update(|_, cx| crate::theme_files::refresh(cx));
    cx.run_until_parked();
    let items = cx.update(|_, cx| theme_history::history_items(cx));
    let one = matches!(items.as_slice(), [MenuItem::Item { current: Some(false), .. }]);
    assert!(one, "one row, the last good version, not checked");
    click_row(items, 0, cx);
    assert_eq!(std::fs::read_to_string(themes.join("forest.json")).unwrap(), HISTORY_V1);
}

#[gpui::test]
fn the_history_button_waits_for_a_version(cx: &mut gpui::TestAppContext) {
    let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
    let tmp = tempfile::tempdir().unwrap();
    theme_folder(tmp.path(), cx);
    assert!(cx.update(|_, cx| theme_history::history_items(cx)).is_empty());
}

#[gpui::test]
fn a_deleted_theme_shows_under_deleted_and_comes_back(cx: &mut gpui::TestAppContext) {
    let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
    let tmp = tempfile::tempdir().unwrap();
    let themes = forest_with_history(tmp.path(), cx);
    std::fs::remove_file(themes.join("forest.json")).unwrap();
    cx.update(|_, cx| crate::theme_files::refresh(cx));
    cx.run_until_parked();
    let items = cx.update(|_, cx| theme_history::history_items(cx));
    assert_eq!(items.len(), 1, "only the Deleted submenu");
    let Some(MenuItem::Submenu { label, .. }) = items.first() else { panic!("no submenu") };
    assert_eq!(label.to_string(), "Deleted");
    let rows = cx.update(|_, cx| theme_history::deleted_items(cx));
    let labels: Vec<String> = rows
        .iter()
        .filter_map(|r| match r {
            MenuItem::Item { label, .. } => Some(label.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(labels, ["Forest"]);
    click_row(rows, 0, cx);
    assert_eq!(std::fs::read_to_string(themes.join("forest.json")).unwrap(), HISTORY_V2);
}

/// The themes' names, and which one is in use.
fn theme_labels(cx: &mut gpui::VisualTestContext) -> (Vec<String>, usize) {
    cx.update(|_, cx| {
        let (rows, at) = theme_rows(cx);
        (rows.into_iter().map(|(label, _)| label.to_string()).collect(), at)
    })
}

/// The theme that is marked.
fn shown_theme(cx: &mut gpui::VisualTestContext) -> String {
    let (labels, at) = theme_labels(cx);
    labels[at].clone()
}

fn pick(panel: &gpui::Entity<SettingsPanel>, choice: ThemePick, cx: &mut gpui::VisualTestContext) {
    cx.update(|_, cx| panel.update(cx, |p, cx| p.pick_theme(choice, cx)));
}

/// Theme tile `i`, by the name a test finds it with.
fn tile(i: usize) -> &'static str {
    format!("set-theme-{i}").leak()
}

/// The tile with the check mark.
fn marked_tile(cx: &mut gpui::VisualTestContext) -> Option<usize> {
    let on = |i: &usize| cx.debug_bounds(format!("set-theme-{i}-on").leak()).is_some();
    let marked: Vec<usize> = (0..99).filter(on).collect();
    assert!(marked.len() < 2, "{marked:?} are all marked");
    marked.first().copied()
}

fn press_at(name: &'static str, cx: &mut gpui::VisualTestContext) {
    let at = cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} is not drawn")).center();
    cx.simulate_click(at, gpui::Modifiers::none());
    draw_now(cx);
}

/// WHEN a theme's tile is clicked THEN the window wears it at once, it is saved, and only it is
/// marked.
#[gpui::test]
fn a_click_on_a_tile_takes_that_theme(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    still(cx);
    appearance(&view, cx);
    let (rows, _) = cx.update(|_, cx| theme_rows(cx));
    let ThemePick::Builtin(second) = rows[1].1 else { panic!("no built-in theme") };
    press_at(tile(1), cx);
    assert_eq!(marked_tile(cx), Some(1));
    cx.update(|_, cx| {
        assert_eq!(setting_value(cx, "theme"), Some(&json!(second.id())));
        assert_eq!(*chrome(cx), *second.chrome());
    });
}

/// WHEN the tiles have the keyboard THEN the arrows go from one to the next without taking it, and
/// Enter takes the one they are at.
#[gpui::test]
fn the_arrows_and_enter_take_a_theme(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    still(cx);
    let panel = appearance(&view, cx);
    cx.update(|window, cx| {
        window.activate_window();
        window.focus(&panel.read(cx).themes.clone(), cx);
    });
    draw_now(cx);
    cx.simulate_keystrokes("right right left");
    draw_now(cx);
    assert_eq!(marked_tile(cx), Some(0), "an arrow alone changed the theme");
    cx.simulate_keystrokes("enter");
    draw_now(cx);
    assert_eq!(marked_tile(cx), Some(1));
    cx.simulate_keystrokes("home space");
    draw_now(cx);
    assert_eq!(marked_tile(cx), Some(0));
    // Down goes to the tile below: the first of the light ones.
    let (from, below) = (cx.debug_bounds(tile(0)).unwrap(), cx.debug_bounds(tile(6)).unwrap());
    cx.simulate_keystrokes("down enter");
    draw_now(cx);
    let marked = marked_tile(cx).unwrap();
    let to = cx.debug_bounds(tile(marked)).unwrap();
    assert_eq!(to.left(), from.left());
    assert!(to.top() > from.top() && to.top() <= below.top().max(from.bottom() + px(60.0)));
}

/// WHEN there are many theme files THEN only the first show, until all are asked for, one further
/// down is in use, or the search leads there.
#[gpui::test]
fn many_theme_files_do_not_make_the_page_endless(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    still(cx);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(crate::theme_files::FOLDER);
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..30 {
        let text = format!(r##"{{"name":"Mine {i:02}","base":"nord"}}"##);
        std::fs::write(dir.join(format!("mine{i:02}.json")), text).unwrap();
    }
    cx.update(|_, cx| cx.set_global(crate::theme_files::open(Some(dir.clone()))));
    let panel = appearance(&view, cx);
    let all = theme_labels(cx).0.len();
    let few = all - 30 + super::theme_tiles::OWN_SHOWN;
    let graphite = theme_labels(cx).1;
    let shown = |cx: &mut gpui::VisualTestContext| {
        draw_now(cx);
        (0..all + 1).filter(|i| cx.debug_bounds(tile(*i)).is_some()).count()
    };
    assert_eq!(shown(cx), few);
    // One further down in use, as an agent switches to it: it is there, and so are the others once
    // another is picked.
    cx.update(|_, cx| use_theme(ThemePick::File("mine25".into()), &view.downgrade(), cx));
    assert_eq!(shown(cx), all);
    assert_eq!(marked_tile(cx), Some(all - 5));
    pick(&panel, ThemePick::Builtin(ThemeId::Graphite), cx);
    assert_eq!(shown(cx), all, "the tiles went away under the pointer");
    // Anew: the button shows them all, and the search.
    let list = |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| panel.read(cx).scroll.bounds());
    let keys =
        |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| panel.read(cx).theme_key.clone());
    for by_search in [false, true] {
        cx.update(|_, cx| panel.update(cx, |p, _| p.all_themes = false));
        assert_eq!(shown(cx), few);
        match by_search {
            true => {
                let hit = cx.update(|_, cx| hits("mine 25", cx)).remove(0);
                cx.update(|_, cx| panel.update(cx, |p, cx| p.go(hit, cx)));
                (0..3).for_each(|_| draw_now(cx));
                let (tile, list) = (cx.debug_bounds(tile(all - 5)).unwrap(), list(cx));
                assert!(tile.top() >= list.top() && tile.bottom() <= list.bottom(), "out of view");
            }
            false => cx.update(|window, cx| {
                panel.update(cx, |p, cx| p.show_all_themes(window, cx));
                assert!(panel.read(cx).themes.is_focused(window));
            }),
        }
        assert_eq!(shown(cx), all);
        let at = if by_search { "mine25" } else { "mine10" };
        assert_eq!(keys(cx), Some(ThemePick::File(at.into())));
    }
    // The keys at a tile that goes, as the way back folds the list: they go on from the one in use.
    cx.update(|window, cx| {
        window.activate_window();
        panel.update(cx, |p, _| p.all_themes = false);
        window.focus(&panel.read(cx).themes.clone(), cx);
    });
    assert_eq!(shown(cx), few);
    cx.simulate_keystrokes("right enter");
    draw_now(cx);
    assert_eq!(marked_tile(cx), Some(graphite + 1));
    // End goes to the last, in view; letters to the next theme called so.
    cx.simulate_keystrokes("end");
    (0..3).for_each(|_| draw_now(cx));
    let (last, list) = (cx.debug_bounds(tile(few - 1)).unwrap(), list(cx));
    assert!(last.top() >= list.top() && last.bottom() <= list.bottom(), "{last:?} in {list:?}");
    cx.simulate_keystrokes("n o enter");
    assert_eq!(shown_theme(cx), ThemeId::Nord.label());
}

/// WHEN the window is narrow THEN the tiles stay on the page, fewer beside each other.
#[gpui::test]
fn the_tiles_fit_a_narrow_window(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    still(cx);
    let row = |width: f32, cx: &mut gpui::VisualTestContext| {
        cx.simulate_resize(gpui::size(px(width), px(700.0)));
        appearance(&view, cx);
        draw_now(cx);
        let page = cx.debug_bounds("row-set-theme").unwrap();
        let ours = theme_ours::DARK.len() + theme_ours::LIGHT.len();
        let all: Vec<_> = (0..ours).map(|i| cx.debug_bounds(tile(i)).unwrap()).collect();
        assert!(all.iter().all(|t| t.left() >= page.left() && t.right() <= page.right()));
        assert!(all.iter().all(|t| t.size.width >= px(96.0)), "{all:?}");
        all.iter().filter(|t| t.top() == all[0].top()).count()
    };
    let (wide, narrow) = (row(1300.0, cx), row(640.0, cx));
    assert!(narrow > 1 && narrow < wide, "{narrow} in a narrow window, {wide} in a wide one");
}

/// WHEN the theme file in use is broken THEN its last good version stays marked; WHEN it is gone
/// THEN the built-in theme is.
#[gpui::test]
fn a_theme_file_that_breaks_or_goes_leaves_a_theme_marked(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let tmp = tempfile::tempdir().unwrap();
    theme_folder(tmp.path(), cx);
    let panel = appearance(&view, cx);
    pick(&panel, ThemePick::File("forest".into()), cx);
    draw_now(cx);
    let forest = marked_tile(cx).expect("Forest is marked");
    let file = tmp.path().join(crate::theme_files::FOLDER).join("forest.json");
    let look = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            crate::theme_files::refresh(cx);
            view.update(cx, |ws, cx| ws.follow_theme_files(cx));
        });
        draw_now(cx);
        marked_tile(cx)
    };
    std::fs::write(&file, "{ broken").unwrap();
    assert_eq!(look(cx), Some(forest));
    assert!(cx.debug_bounds("wrong-forest.json").is_some());
    std::fs::remove_file(&file).unwrap();
    assert_eq!(look(cx), Some(theme_labels(cx).1));
    assert_eq!(shown_theme(cx), ThemeId::Graphite.label());
}

#[gpui::test]
fn settings_lists_theme_files_after_the_built_in_ones(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let tmp = tempfile::tempdir().unwrap();
    theme_folder(tmp.path(), cx);
    appearance(&view, cx);
    let drawn =
        cx.update(|_, cx| cx.global::<Spots>().at.borrow().contains_key("set-theme-folder"));
    assert!(drawn, "Open folder is not drawn");
    let (labels, at) = theme_labels(cx);
    let (own, builtin) = (theme_ours::DUOS.len() * 2, theme_ours::DARK.len() + 2);
    // The shipped ones with their day and their night, the built-in dark ones, the light ones; the
    // user's by name. Those no longer offered are not there, as nobody here uses one.
    assert_eq!(labels[..2], ["Halflight Day", "Halflight Night"]);
    let of = |ids: &[(ThemeId, &str)]| ids.iter().map(|(id, _)| id.label()).collect::<Vec<_>>();
    let built_in = [of(&theme_ours::DARK), of(&theme_ours::LIGHT)].concat();
    assert_eq!(labels[own..own + builtin], built_in);
    assert_eq!(labels[own + builtin..], ["Forest", "Zed"], "one that is broken is not there");
    // It is not left out in silence: it has a row of its own under the folder's.
    draw_now(cx);
    assert!(cx.debug_bounds("wrong-broken.json").is_some(), "nothing says that a file is broken");
    assert!(cx.debug_bounds("button:set-theme-broken-0").is_some(), "no way to the file");
    assert_eq!(labels[at], ThemeId::Graphite.label(), "the config's");
    assert_eq!(marked_tile(cx), Some(at));
    // Each has its tile, the broken one none.
    assert!(cx.debug_bounds(tile(labels.len() - 1)).is_some());
    assert!(cx.debug_bounds(tile(labels.len())).is_none());
}

#[gpui::test]
fn picking_a_theme_file_saves_it_on_this_device_and_leaves_the_theme_alone(
    cx: &mut gpui::TestAppContext,
) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let tmp = tempfile::tempdir().unwrap();
    theme_folder(tmp.path(), cx);
    let panel = appearance(&view, cx);
    let theme = cx.update(|_, cx| setting_value(cx, "theme").cloned());
    pick(&panel, ThemePick::File("forest".into()), cx);
    cx.update(|_, cx| {
        assert_eq!(setting_value(cx, crate::theme_files::SETTING), Some(&json!("forest")));
        assert_eq!(setting_value(cx, "theme").cloned(), theme, "the synced theme stays");
        let shown = cx.global::<crate::theme::ActiveTheme>();
        assert_eq!(shown.palette.base, ThemeId::Nord);
        assert_eq!(shown.file.as_deref(), Some("forest"));
    });
    assert_eq!(shown_theme(cx), "Forest", "it is the row shown");
}

/// #757: the soft theme is picked as a theme file: the terminal takes its colours, the
/// agents' states stay Graphite's, and the synced theme stays one of the ten.
#[gpui::test]
fn picking_the_soft_theme_softens_the_terminal_only(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let tmp = tempfile::tempdir().unwrap();
    theme_folder(tmp.path(), cx);
    let panel = appearance(&view, cx);
    let theme = cx.update(|_, cx| setting_value(cx, "theme").cloned());
    pick(&panel, ThemePick::File(":soft".into()), cx);
    cx.update(|_, cx| {
        assert_eq!(setting_value(cx, crate::theme_files::SETTING), Some(&json!(":soft")));
        assert_eq!(setting_value(cx, "theme").cloned(), theme, "the synced theme stays");
        let shown = cx.global::<crate::theme::ActiveTheme>().palette;
        assert_eq!(shown.terminal.ansi[1], trunkr_core::palette::Rgb::hex(0xdc8c95));
        assert_eq!(shown.chrome.states, Palette::builtin(ThemeId::Graphite).chrome.states);
    });
    assert!(shown_theme(cx).contains("Soft"), "{}", shown_theme(cx));
}

/// WHEN a theme that is no longer offered is in use THEN it is listed and marked as any other, and
/// still there once another is picked, so a click beside it is no loss; WHEN nobody uses it THEN it
/// is not listed.
#[gpui::test]
fn a_theme_no_longer_offered_is_listed_for_who_uses_it(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let tmp = tempfile::tempdir().unwrap();
    theme_folder(tmp.path(), cx);
    let gone = [ThemeId::Ocean.label(), ThemeId::Amber.label(), "Soft (dark)"];
    let listed = |cx: &mut gpui::VisualTestContext| -> Vec<bool> {
        let labels = theme_labels(cx).0;
        gone.iter().map(|gone| labels.iter().any(|label| label == gone)).collect()
    };
    let panel = appearance(&view, cx);
    assert_eq!(listed(cx), [false, false, false]);
    // As a sync or an earlier version left it.
    cx.update(|_, cx| set_setting(cx, "theme", json!("ocean")));
    cx.run_until_parked();
    draw_now(cx);
    assert_eq!(shown_theme(cx), ThemeId::Ocean.label());
    assert_eq!(marked_tile(cx), Some(theme_labels(cx).1));
    pick(&panel, ThemePick::File(":soft".into()), cx);
    assert_eq!(listed(cx), [true, false, true]);
    pick(&panel, ThemePick::Builtin(ThemeId::Nord), cx);
    assert_eq!(listed(cx), [true, false, true], "it went away under the pointer");
    pick(&panel, ThemePick::Builtin(ThemeId::Ocean), cx);
    assert_eq!(shown_theme(cx), ThemeId::Ocean.label());
    cx.update(|_, cx| assert_eq!(setting_value(cx, "theme"), Some(&json!("ocean"))));
}

/// WHEN a theme has a day and a night side THEN they stand beside each other under one name, each to
/// pick on its own, the user's own too.
#[gpui::test]
fn a_day_and_its_night_are_one_tile(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    still(cx);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(crate::theme_files::FOLDER);
    std::fs::create_dir_all(&dir).unwrap();
    for (id, name, base, pair) in [
        ("alone", "Alone", "nord", "gone"),
        ("ember", "Harbour Night", "nord", "dawn"),
        ("dawn", "Harbour Day", "light", "ember"),
    ] {
        let text = format!(r##"{{"name":"{name}","base":"{base}","pair":"{pair}"}}"##);
        std::fs::write(dir.join(format!("{id}.json")), text).unwrap();
    }
    cx.update(|_, cx| cx.set_global(crate::theme_files::open(Some(dir))));
    appearance(&view, cx);
    draw_now(cx);
    let (rows, _) = cx.update(|_, cx| theme_rows(cx));
    let named = |name: &str| rows.iter().position(|(have, _)| have == name).unwrap();
    // The day first, before a theme that would be before it by its name.
    assert_eq!(named("Harbour Night"), named("Harbour Day") + 1);
    assert_eq!(named("Alone"), named("Harbour Night") + 1);
    for day in [named("Halflight Day"), named("Harbour Day")] {
        let [day, night] = [day, day + 1].map(|i| cx.debug_bounds(tile(i)).expect("it is drawn"));
        assert_eq!((day.right(), day.top()), (night.left(), night.top()));
    }
    let titles = cx.update(|_, cx| {
        let units = super::theme_tiles::units(&rows, cx).into_iter();
        units.map(|unit| unit.title.to_string()).collect::<Vec<_>>()
    });
    assert_eq!((titles[0].as_str(), titles[titles.len() - 2].as_str()), ("Halflight", "Harbour"));
    press_at(tile(1), cx);
    assert_eq!(marked_tile(cx), Some(1));
    cx.update(|_, cx| {
        assert_eq!(
            setting_value(cx, crate::theme_files::SETTING),
            Some(&json!(":halflight-night"))
        );
        let theirs = Some(&json!("graphite"));
        assert_eq!(setting_value(cx, "theme"), theirs, "what the other devices read stays");
        assert!(!chrome(cx).is_light());
    });
    // A click on their name takes the one that is like the window: a night, then a day.
    let fathom = named("Fathom Day");
    let name: &'static str = format!("set-theme-named-{fathom}").leak();
    press_at(name, cx);
    assert_eq!(marked_tile(cx), Some(fathom + 1));
    press_at(tile(0), cx);
    press_at(name, cx);
    assert_eq!(marked_tile(cx), Some(fathom));
}

/// WHEN "Follow the system" is switched on THEN the theme in use is one side of it, the system's own
/// side shows, and the tile that comes next says so; WHEN it is switched off THEN what shows stays.
#[gpui::test]
fn the_switch_makes_the_theme_follow_the_system(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    still(cx);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(crate::theme_files::FOLDER);
    std::fs::create_dir_all(&dir).unwrap();
    cx.update(|_, cx| cx.set_global(crate::theme_files::open(Some(dir))));
    appearance(&view, cx);
    draw_now(cx);
    let next = |i: usize| -> &'static str { format!("set-theme-{i}-next").leak() };
    // The night of the first pair, under a system that is light.
    press_at(tile(1), cx);
    assert!(cx.debug_bounds(next(0)).is_none());
    press_at("set-theme-system", cx);
    assert_eq!(marked_tile(cx), Some(0));
    assert!(cx.debug_bounds(next(1)).is_some(), "its night comes next");
    // One that is picked shows at once, and stays the day or the night.
    press_at(tile(3), cx);
    assert_eq!(marked_tile(cx), Some(3));
    assert!(cx.debug_bounds(next(2)).is_some(), "and brings its own day");
    press_at("set-theme-system", cx);
    assert_eq!(marked_tile(cx), Some(3), "what shows stays");
    // One that is no longer offered stays in the list as the night's, though the day's shows.
    let listed = |cx: &mut gpui::VisualTestContext| {
        let ocean = ThemePick::Builtin(ThemeId::Ocean);
        cx.update(|_, cx| super::appearance::theme_rows(cx).0.iter().any(|(_, p)| *p == ocean))
    };
    assert!(!listed(cx));
    cx.update(|_, cx| {
        let ocean = ThemePick::Builtin(ThemeId::Ocean);
        crate::theme_system::begin(ocean, false, true, cx);
    });
    assert!(listed(cx));
    cx.update(|_, cx| crate::theme_system::stop(cx));
    assert!((0..30).all(|i| cx.debug_bounds(next(i)).is_none()));
    cx.update(|_, cx| {
        assert_eq!(setting_value(cx, trunkr_core::theme_system::KEY), None);
        let theirs = Some(&json!("graphite"));
        assert_eq!(setting_value(cx, "theme"), theirs, "what the other devices read stays");
    });
}

/// WHEN a theme is looked for by its name or by a colour THEN it is found, and its tile is where the
/// hit leads.
#[gpui::test]
fn the_search_finds_a_theme_by_name_and_colour(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    still(cx);
    let tmp = tempfile::tempdir().unwrap();
    theme_folder(tmp.path(), cx);
    let panel = appearance(&view, cx);
    let found = |query: &str, cx: &mut gpui::VisualTestContext| -> Vec<String> {
        let hits = cx.update(|_, cx| hits(query, cx)).into_iter();
        hits.filter(|h| h.row == Some("set-theme")).map(|h| h.label.to_string()).collect()
    };
    let purple = found("purple", cx);
    for name in ["Crocus", "Dracula", "Catppuccin Mocha", "Tokyo Night"] {
        assert!(purple.iter().any(|have| have.starts_with(name)), "{name}: {purple:?}");
    }
    assert_eq!(found("nord", cx), ["Nord (dark)"].map(|n| n.trim_end_matches(" (dark)")));
    assert_eq!(found("morello", cx), ["Morello"]);
    assert_eq!(found("forest", cx), ["Forest"]);
    assert_eq!(found("colour", cx)[0], "Theme");
    // Ctrl+K leads there as well.
    let entry = cx.update(|_, cx| found_settings("morello", cx)).remove(0);
    assert_eq!(
        (entry.label.as_str(), entry.detail.as_str()),
        ("Morello", "Appearance \u{b7} Themes")
    );
    let hit = cx.update(|_, cx| hits("morello", cx)).remove(0);
    cx.update(|_, cx| panel.update(cx, |p, cx| p.go(hit, cx)));
    (0..3).for_each(|_| draw_now(cx));
    let (rows, _) = cx.update(|_, cx| theme_rows(cx));
    let at = rows.iter().position(|(name, _)| name == "Morello Night").unwrap();
    let list = cx.update(|_, cx| panel.read(cx).scroll.bounds());
    let tile = cx.debug_bounds(tile(at)).unwrap();
    assert!(tile.top() >= list.top() && tile.bottom() <= list.bottom(), "out of view");
}

#[gpui::test]
fn picking_a_built_in_theme_ends_the_theme_file(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let tmp = tempfile::tempdir().unwrap();
    theme_folder(tmp.path(), cx);
    let panel = appearance(&view, cx);
    pick(&panel, ThemePick::File("forest".into()), cx);
    pick(&panel, ThemePick::Builtin(ThemeId::Light), cx);
    cx.update(|_, cx| {
        assert_eq!(setting_value(cx, crate::theme_files::SETTING), None);
        assert_eq!(setting_value(cx, "theme"), Some(&json!("light")));
        let shown = cx.global::<crate::theme::ActiveTheme>();
        assert_eq!(shown.palette, Palette::builtin(ThemeId::Light));
        assert_eq!(shown.file, None);
    });
    assert_eq!(shown_theme(cx), ThemeId::Light.label());
}

/// #815: after the way back Graphite is marked, as the window does, though the
/// config's theme is another, so picking that theme shows it again.
#[gpui::test]
fn after_the_way_back_graphite_is_marked(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|_, cx| set_setting(cx, "theme", json!("nord")));
    assert_eq!(shown_theme(cx), ThemeId::Nord.label());
    appearance(&view, cx);
    cx.update(|_, cx| view.update(cx, |ws, cx| ws.way_back(cx)));
    assert_eq!(shown_theme(cx), ThemeId::Graphite.label());
    draw_now(cx);
    assert_eq!(marked_tile(cx), Some(0));
    cx.update(|_, cx| assert_eq!(setting_value(cx, "theme"), Some(&json!("nord"))));
}

/// #815: while a row of the Keys page records, the way back's chord is that row's to refuse:
/// the theme file in use stays.
#[gpui::test]
fn a_recording_row_keeps_the_way_back_from_ending_the_theme(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let tmp = tempfile::tempdir().unwrap();
    theme_folder(tmp.path(), cx);
    let panel = appearance(&view, cx);
    pick(&panel, ThemePick::File("forest".into()), cx);
    cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.recording = Some(KeyAction::Sidebar);
            window.focus(&p.focus, cx);
        })
    });
    draw_now(cx);
    let chord = if cfg!(target_os = "macos") { "cmd-shift-r" } else { "ctrl-shift-r" };
    cx.simulate_keystrokes(chord);
    cx.update(|_, cx| {
        assert_eq!(setting_value(cx, crate::theme_files::SETTING), Some(&json!("forest")));
        let shown = cx.global::<crate::theme::ActiveTheme>();
        assert_eq!(shown.file.as_deref(), Some("forest"), "the way back ended the theme");
    });
}

/// Settings opens in its search, Tab goes on to the pages, which the arrows turn, and a shortcut that
/// was recorded or given up leaves the keyboard at its row.
#[gpui::test]
fn settings_works_by_key(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, _| window.activate_window());
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Terminal, cx)));
    draw_now(cx);
    cx.update(|window, cx| {
        assert!(panel.read(cx).search.focus_handle(cx).is_focused(window), "not in the search")
    });
    cx.simulate_keystrokes("tab");
    draw_now(cx);
    let (at, next) = cx.update(|_, cx| {
        let cats = SettingsPanel::cats(cx);
        let at = cats.iter().position(|cat| *cat == panel.read(cx).cat).unwrap();
        (cats[at], cats[at + 1])
    });
    cx.simulate_keystrokes("down");
    draw_now(cx);
    assert_eq!(cx.update(|_, cx| panel.read(cx).cat), next, "Down did not turn the page");
    cx.simulate_keystrokes("up");
    draw_now(cx);
    assert_eq!(cx.update(|_, cx| panel.read(cx).cat), at);

    // The first shortcut of the Keys page, by key alone.
    cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Keys, cx)));
    draw_now(cx);
    let recording = |cx: &mut gpui::VisualTestContext| {
        draw_now(cx);
        cx.update(|_, cx| panel.read(cx).recording.is_some())
    };
    let tabs = (0..30).position(|_| {
        cx.simulate_keystrokes("tab enter");
        recording(cx)
    });
    assert!(tabs.is_some(), "no shortcut takes Enter");
    cx.simulate_keystrokes("escape");
    assert!(!recording(cx), "Esc did not give the recording up");
    cx.simulate_keystrokes("enter");
    assert!(recording(cx), "the keyboard did not stay at the shortcut");
    cx.simulate_keystrokes("escape");

    // The page ends in shortcuts that cannot be changed: Page Down reads on to them, also from the
    // list of pages, where it turns no page.
    let read = |cx: &mut gpui::VisualTestContext| {
        draw_now(cx);
        cx.update(|_, cx| {
            let p = panel.read(cx);
            (p.cat, -p.scroll.offset().y, p.scroll.max_offset().y)
        })
    };
    cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.scroll.set_offset(gpui::Point::default());
            p.nav.focus(window, cx);
        })
    });
    for _ in 0..20 {
        cx.simulate_keystrokes("pagedown");
        draw_now(cx);
    }
    let (cat, at, end) = read(cx);
    assert!(cat == Cat::Keys && end > px(0.) && at == end, "{cat:?} at {at:?} of {end:?}");
    for _ in 0..20 {
        cx.simulate_keystrokes("pageup");
        draw_now(cx);
    }
    assert_eq!(read(cx).1, px(0.));
}

/// What fails on a page is said beside its title until the next press on it; with the page out of
/// sight it is a message that leads there.
#[gpui::test]
fn a_failure_is_said_on_the_open_page_else_as_a_message(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let panel = tools_page(&view, cx);
    let fail = |page: &'static str, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| crate::workspace::page_failed(page, "No server", window, cx));
        cx.run_until_parked();
        cx.update(|_, cx| (panel.read(cx).problem.is_set(), view.read(cx).messages().len()))
    };
    assert_eq!(fail(Cat::Tools.label(), cx), (true, 0));
    panel.update(cx, |p, cx| p.tried_again(cx));
    assert_eq!(fail("Sync", cx), (false, 1), "another page's");
}

#[gpui::test]
fn no_data_folder_offers_only_the_built_in_themes(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|_, cx| cx.set_global(crate::theme_files::open(None)));
    appearance(&view, cx);
    let ours = theme_ours::DUOS.len() * 2 + theme_ours::DARK.len() + theme_ours::LIGHT.len();
    assert_eq!(theme_labels(cx).0.len(), ours, "ours and none of the user's");
    cx.update(open_theme_folder);
    let said = cx.update(|window, cx| {
        trunkr_ui::OverlayHost::for_window(window, cx).and_then(|h| h.read(cx).last_flash())
    });
    assert_eq!(said.as_deref(), Some("No data folder"));
}

/// Settings open on Agent tools: the panel.
fn tools_page(
    view: &gpui::Entity<Workspace>,
    cx: &mut gpui::VisualTestContext,
) -> gpui::Entity<SettingsPanel> {
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Tools, cx)));
    draw_now(cx);
    panel
}

/// Where tool `tool`'s row has its Ask | Allow, as the window draws it now.
fn tool_control(tool: &str, cx: &mut gpui::VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
    draw_now(cx);
    // gpui's selectors are 'static; a few leaked bytes per test.
    let selector = format!("set-tool-{tool}").leak();
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{tool}'s row is not drawn"))
}

/// A click on tool `tool`'s Ask or Allow (`allow`) in its row of `panel`'s page, scrolled into
/// view as `reveal_row` does, then a frame: a dialog it opened is drawn, so keys reach it.
fn click_tool(
    panel: &gpui::Entity<SettingsPanel>,
    tool: &str,
    allow: bool,
    cx: &mut gpui::VisualTestContext,
) {
    let at = tool_control(tool, cx);
    assert!(at.size.width > px(0.0), "{tool} has no Ask | Allow");
    cx.update(|_, cx| {
        let scroll = &panel.read(cx).scroll;
        let (view, offset) = (scroll.bounds(), scroll.offset());
        let y = offset.y - (at.center().y - view.center().y);
        scroll.set_offset(gpui::point(offset.x, y.min(px(0.0))));
    });
    let at = tool_control(tool, cx);
    let view = cx.update(|_, cx| panel.read(cx).scroll.bounds());
    assert!(view.top() <= at.top() && at.bottom() <= view.bottom(), "{tool}: {at:?} {view:?}");
    let x = if allow { at.right() - px(6.0) } else { at.left() + px(6.0) };
    cx.simulate_click(gpui::point(x, at.center().y), gpui::Modifiers::none());
    draw_now(cx);
}

/// A message leads to a page by its name, or to a part of one by that part's title.
#[gpui::test]
fn a_message_leads_to_the_page_or_the_part_it_names(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    still(cx);
    cx.simulate_resize(gpui::size(px(1000.0), px(420.0)));
    let go = |name: &str, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings_page(name, window, cx));
        });
        draw_now(cx);
        draw_now(cx);
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| (panel.read(cx).cat, panel.read(cx).scroll.offset().y))
    };
    for (name, page) in
        [("Keyboard", Cat::Keys), ("Servers", Cat::Servers), ("Account", Cat::Account)]
    {
        assert_eq!(go(name, cx), (page, px(0.0)), "{name}");
    }
    let (page, offset) = go("Discord", cx);
    assert!(page == Cat::Account && offset < px(0.0), "Discord's part: {page:?} at {offset}");
    let page_of = |name| place_of(name).map(|(page, spot)| (page, spot.is_some()));
    assert_eq!(page_of("Port forwards"), Some((Cat::Servers, true)));
    assert_eq!(page_of("Sync"), Some((Cat::Account, true)));
    assert_eq!(page_of("Trunkr account"), None, "a page's former name");
}

/// #641: the tools that always asked have Ask and Allow beside them as well; what still asks
/// whatever the setting (ssh_run, a pane renamed by the user) or never asks has none.
#[gpui::test]
fn every_tool_that_can_go_without_a_card_has_ask_and_allow(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    tools_page(&view, cx);
    for &(tool, ..) in tools().filter(|(tool, ..)| tool_listed(tool)) {
        let shown = tool_control(tool, cx).size.width > px(0.0);
        assert!(shown, "{tool} says neither Ask and Allow nor why it has none");
    }
    // #1025: a picture of the window asks, and only its own Allow lets it through.
    let picture = agent_tools::WINDOW_PICTURE;
    assert!(tool_listed(picture) && has_choice(picture), "a test build draws one");
    assert!(agent_tools::ALLOW_ALONE.contains(&picture));
    for tool in agent_tools::ALLOW_ALONE.into_iter().filter(|t| agent_tools::is_tool(t)) {
        assert!(has_choice(tool), "{tool} still says always asks");
    }
    for tool in [agent_tools::SSH_RUN, agent_tools::NAME_PANE, agent_tools::READ_OUTPUT] {
        assert!(!has_choice(tool), "{tool}");
    }
    // #706: a login test has its row, and no Allow.
    let test = agent_tools::TEST_SSH;
    assert!(tools().any(|(tool, ..)| *tool == test) && !has_choice(test));
    // A new SSH profile has its row, and no Allow: it always asks.
    let add = agent_tools::ADD_SSH;
    assert!(tools().any(|(tool, ..)| *tool == add) && !has_choice(add));
    assert_eq!(goes_as(add), "Always asks");
    // #690: a new port forward has its row where the build has port forwards, and no Allow:
    // the row says it always asks.
    let add = agent_tools::ADD_FORWARD;
    assert!(tools().any(|(tool, ..)| *tool == add) && !has_choice(add));
    assert_eq!(goes_as(add), "Always asks");
    if !Flags::this_build().port_forwards {
        assert!(!agent_tools::is_tool(add), "offered without port forwards");
    }
}

/// #864: Agent tools' ⓘ and a tool's own Allow say that programs running in a pane can read
/// the passwords and keys Trunkr stores: Ask and Allow guard only the tools' calls.
#[gpui::test]
fn agent_tools_say_what_ask_and_allow_do_not_guard(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    still(cx);
    let panel = tools_page(&view, cx);
    let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
    let info = cx.debug_bounds("set-agent-tools-info").expect("the switch's \u{24d8}");
    cx.simulate_mouse_move(info.center(), None, gpui::Modifiers::none());
    cx.run_until_parked();
    // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
    let delay = trunkr_core::timers::TooltipClock::DELAY_MS + 20;
    let delay = std::time::Duration::from_millis(delay);
    std::thread::sleep(delay);
    cx.executor().advance_clock(delay);
    cx.run_until_parked();
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    let tip = cx.update(|_, cx| overlay.read(cx).tip_text().cloned());
    let says = |text: &Option<SharedString>| {
        text.as_ref().is_some_and(|t| t.ends_with(agent_tools::STORED_NOTE))
    };
    assert!(says(&tip), "the \u{24d8}: {tip:?}");
    click_tool(&panel, agent_tools::CLOSE_TAB, true, cx);
    let body = cx.update(|_, cx| overlay.read(cx).top_dialog_body(cx));
    assert!(says(&body), "the Allow's confirm: {body:?}");
}

/// Tab goes from setting to setting: a row's ⓘ is no stop of its own, and what it says shows while
/// the keys are in the row, until one is pressed there.
#[gpui::test]
fn a_rows_info_shows_while_the_keys_are_in_the_row(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    still(cx);
    tools_page(&view, cx);
    cx.update(|window, _| window.activate_window());
    let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
    let press = |keys: &str, cx: &mut gpui::VisualTestContext| {
        cx.simulate_keystrokes(keys);
        for _ in 0..2 {
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        }
        let row = |context: &gpui::KeyContext| context.contains("set-agent-tools");
        let here = cx.update(|window, _| window.context_stack().iter().any(row));
        let tip = cx.update(|_, cx| overlay.read(cx).tip_text().cloned());
        (here, tip.is_some_and(|tip| tip.ends_with(agent_tools::STORED_NOTE)))
    };
    let mut at = (false, false);
    for _ in 0..30 {
        at = press("tab", cx);
        if at.0 {
            break;
        }
    }
    assert_eq!(at, (true, true), "the setting has the keys and says nothing");
    assert_eq!(press("left", cx), (true, false), "it lies over what the key does");
    assert_eq!(press("tab", cx), (false, false), "the \u{24d8} is a stop of its own");
    assert_eq!(press("shift-tab", cx), (true, true), "not once the keys are back");
}

/// #641: Allow on a tool only its own Allow lets through asks first; Cancel leaves it on Ask,
/// the confirm's Allow switches it, sealed with the device's key. Ask needs no confirm, nor
/// does an Allow it has already; one an agent wrote into the config does.
#[gpui::test]
fn allowing_a_tool_that_always_asked_takes_a_confirm(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let storage = std::sync::Arc::new(SafeStorage::with_random_key());
    cx.update(|_, cx| cx.set_global(crate::config::TestKeystore(storage)));
    let panel = tools_page(&view, cx);
    let tool = agent_tools::CLOSE_TAB;
    let allowed = |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| allow_sealed(tool, cx));
    let dialogs = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
    };
    let press = |allow: bool, cx: &mut gpui::VisualTestContext| click_tool(&panel, tool, allow, cx);
    press(true, cx);
    assert_eq!((dialogs(cx), allowed(cx)), (1, false), "switched before the confirm");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!((dialogs(cx), allowed(cx)), (0, false), "Cancel switched it");
    press(true, cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!((dialogs(cx), allowed(cx)), (0, true), "the confirm's Allow did not");
    press(true, cx);
    assert_eq!(dialogs(cx), 0, "asked again for what is allowed");
    let shown = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| agent_tools::allowed(crate::config::settings(cx), tool))
    };
    assert!(shown(cx), "the row does not show Allow");
    press(false, cx);
    assert_eq!((dialogs(cx), allowed(cx), shown(cx)), (0, false, false), "Ask took a confirm");
    // A plain `true` an agent wrote is no Allow: the press asks.
    cx.update(|_, cx| set_own(cx, tool, json!(true)));
    assert!(!allowed(cx) && !shown(cx));
    press(true, cx);
    assert_eq!(dialogs(cx), 1, "no confirm over an agent's own Allow");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!((dialogs(cx), allowed(cx)), (0, false), "Esc switched it");
    // What follows All tools needs none.
    click_tool(&panel, agent_tools::OPEN_FOLDER, true, cx);
    let open_folder = cx.update(|_, cx| {
        agent_tools::allowed(crate::config::settings(cx), agent_tools::OPEN_FOLDER)
    });
    assert_eq!((dialogs(cx), open_folder), (0, true));
}

/// #641: without a keystore the confirm's Allow seals nothing and says so; the tool asks.
#[gpui::test]
fn without_a_keystore_a_tool_that_always_asked_stays_on_ask(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let panel = tools_page(&view, cx);
    let tool = agent_tools::CREATE_WORKSPACE;
    click_tool(&panel, tool, true, cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.update(|_, cx| {
        // The test's window has no data folder: no keystore.
        assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 0, "the confirm stayed");
        assert!(view.read(cx).overlay.read(cx).flash_showing(), "nothing said why");
        assert!(!agent_tools::allowed(crate::config::settings(cx), tool));
    });
}

/// #663: Allow beside run_in_pane asks first as well (its SSH panes then go without a card).
/// Without a keystore the confirm's Allow is the plain one, and says the SSH ones still ask;
/// with one, Cancel leaves it as it was and Allow seals it. All tools' Allow keeps the seal.
#[gpui::test]
fn allowing_a_tool_with_ssh_calls_takes_a_confirm(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let panel = tools_page(&view, cx);
    let tool = agent_tools::RUN_IN_PANE;
    let overlay = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            let overlay = view.read(cx).overlay.read(cx);
            (overlay.dialog_count(), overlay.flash_showing())
        })
    };
    let state = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            (agent_tools::allowed(crate::config::settings(cx), tool), allow_sealed(tool, cx))
        })
    };
    let allow = |keys: &str, cx: &mut gpui::VisualTestContext| {
        click_tool(&panel, tool, true, cx);
        assert_eq!(overlay(cx).0, 1, "no confirm");
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    };
    // The test's window has no data folder: no keystore.
    allow("enter", cx);
    assert_eq!((overlay(cx), state(cx)), ((0, true), (true, false)));
    let storage = std::sync::Arc::new(SafeStorage::with_random_key());
    cx.update(|_, cx| cx.set_global(crate::config::TestKeystore(storage)));
    allow("escape", cx);
    assert_eq!(state(cx), (true, false), "Cancel changed it");
    allow("enter", cx);
    assert_eq!(state(cx), (true, true), "the confirm's Allow did not seal it");
    cx.update(|_, cx| allow_every_tool(cx, true));
    assert_eq!(state(cx), (true, true), "All tools' Allow dropped the seal");
    click_tool(&panel, tool, false, cx);
    assert_eq!((overlay(cx).0, state(cx)), (0, (false, false)), "Ask took a confirm");
    for tool in agent_tools::SSH_ON_SEAL.into_iter().chain(agent_tools::ALLOW_ALONE) {
        assert!(allow_warning(tool).is_some(), "{tool} goes without a warning");
    }
}

/// #621: All tools sets every tool, and what one was set to on its own goes; a tool set on
/// its own leaves All tools lit for neither. A config from before with Allow all on has every
/// tool allowed.
#[gpui::test]
fn all_tools_sets_every_tool_and_one_can_differ(cx: &mut gpui::TestAppContext) {
    let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
    let state = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            let settings = crate::config::settings(cx);
            let each = agent_tools::ALLOWABLE.map(|tool| agent_tools::allowed(settings, tool));
            (every_tool(settings), each)
        })
    };
    cx.update(|_, cx| set_setting(cx, agent_tools::ALLOW_ALL, json!(true)));
    assert_eq!(
        state(cx),
        ([false, true], [true; agent_tools::ALLOWABLE.len()]),
        "Allow all from before"
    );
    assert_eq!(agent_tools::ALLOWABLE[0], agent_tools::OPEN_FOLDER);
    cx.update(|_, cx| allow_tool(cx, agent_tools::OPEN_FOLDER, false));
    let (every, each) = state(cx);
    assert_eq!(every, [false, false], "neither lit while they differ");
    assert!(!each[0] && each[1..].iter().all(|&yes| yes), "open_folder asks alone: {each:?}");
    cx.update(|_, cx| allow_every_tool(cx, false));
    assert_eq!(
        state(cx),
        ([true, false], [false; agent_tools::ALLOWABLE.len()]),
        "every tool asks"
    );
    cx.update(|_, cx| allow_tool(cx, agent_tools::OPEN_FOLDER, true));
    let (every, each) = state(cx);
    assert_eq!(every, [false, false]);
    assert!(each[0] && each[1..].iter().all(|&yes| !yes), "open_folder alone: {each:?}");
    cx.update(|_, cx| allow_every_tool(cx, true));
    assert_eq!(
        state(cx),
        ([false, true], [true; agent_tools::ALLOWABLE.len()]),
        "every tool follows again"
    );
}

/// #641: All tools' Allow leaves what only its own Allow lets through as it is, and Ask sets
/// it to ask too: Ask is lit only while every tool asks.
#[gpui::test]
fn all_tools_leaves_a_tool_allowed_alone_as_it_is(cx: &mut gpui::TestAppContext) {
    let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
    let alone = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            let settings = crate::config::settings(cx);
            agent_tools::ALLOW_ALONE.map(|tool| agent_tools::allowed(settings, tool))
        })
    };
    let every = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| every_tool(crate::config::settings(cx)))
    };
    cx.update(|_, cx| allow_every_tool(cx, true));
    let none = [false; agent_tools::ALLOW_ALONE.len()];
    assert_eq!(alone(cx), none, "All tools' Allow let them through");
    let forward = agent_tools::ALLOW_ALONE.map(|tool| tool == agent_tools::START_FORWARD);
    let allow_forward = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| set_own(cx, agent_tools::START_FORWARD, json!("v10sealed")));
    };
    allow_forward(cx);
    assert_eq!(every(cx), [false, true], "the forward's Allow decides All tools' Allow");
    cx.update(|_, cx| allow_every_tool(cx, true));
    assert_eq!(alone(cx), forward, "All tools' Allow changed them");
    cx.update(|_, cx| allow_every_tool(cx, false));
    assert_eq!((alone(cx), every(cx)), (none, [true, false]), "Ask left one allowed");
    allow_forward(cx);
    assert_eq!(every(cx), [false, false], "Ask lit while the forward goes without a card");
}

/// The panel opens on the page left last; one no longer listed opens as Terminal (#577).
#[gpui::test]
fn settings_opens_where_it_was_left(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let open = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone())
    };
    let leave_on = |cx: &mut gpui::VisualTestContext, panel: &Entity<SettingsPanel>, cat| {
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                p.cat = cat;
                p.close(cx);
            })
        });
        cx.run_until_parked();
    };
    let panel = open(cx);
    assert_eq!(cx.update(|_, cx| panel.read(cx).cat), Cat::Terminal);
    leave_on(cx, &panel, Cat::Account);
    let panel = open(cx);
    assert_eq!(cx.update(|_, cx| panel.read(cx).cat), Cat::Account, "not the page left");
    let polls = cx.update(|_, cx| panel.read(cx)._discord_status.is_some());
    assert!(polls, "reopened on the Account page without its setup");
    // Not an admin: Admin is not listed, so it is not where Settings opens.
    leave_on(cx, &panel, Cat::Admin);
    let panel = open(cx);
    assert_eq!(cx.update(|_, cx| panel.read(cx).cat), Cat::Terminal, "an unlisted page");
}

/// #695: the account settings of an account with Premium have the ring on the avatar, the
/// "Premium" label beside the name and the term, and no Redeem code; without Premium (never,
/// or no longer) the ring and the label are gone and Redeem code is there as before.
#[gpui::test]
fn the_account_page_shows_premium_with_its_term_and_no_redeem_code(cx: &mut gpui::TestAppContext) {
    use crate::account::testing::{ann, premium, set_state};
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let parts = ["set-account-ring", "premium-label", "set-premium-term", "set-premium-redeem"];
    let shown = |p, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            set_state(cx, ann(p));
            view.update(cx, |ws, cx| ws.open_account_settings(&OpenAccountSettings, window, cx))
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        parts.map(|part| cx.debug_bounds(part).is_some())
    };
    let with = [true, true, true, false];
    let without = [false, false, false, true];
    assert_eq!(shown(Some(premium(true, Some("alpha"), None)), cx), with, "the alpha's");
    let code = premium(true, Some("code"), Some(86_400_000));
    assert_eq!(shown(Some(code), cx), with, "from a code, with an end");
    assert_eq!(shown(Some(premium(false, None, None)), cx), without, "never had it");
    let ended = premium(false, Some("code"), Some(86_400_000));
    assert_eq!(shown(Some(ended), cx), without, "the server says it ended");
    assert_eq!(shown(None, cx), [false; 4], "not known: no ring, and no Premium row");
}

/// The nav lists the pages in their order, each group's pages together.
#[gpui::test]
fn the_pages_come_in_their_groups(cx: &mut gpui::TestAppContext) {
    let (_, cx) = crate::workspace::onboarding::bare_window(cx);
    let cats = cx.update(|_, cx| SettingsPanel::cats(cx));
    let labels: Vec<&str> = cats.iter().map(|c| c.label()).collect();
    let pages = [
        "Terminal",
        "Appearance",
        "Keyboard",
        "Agents",
        "Agent tools",
        "Servers",
        "Account",
        "Updates & help",
    ];
    assert_eq!(labels, pages, "Admin is only for an admin");
    let mut groups: Vec<u8> = cats.iter().map(|c| c.group()).collect();
    groups.dedup();
    assert_eq!(groups, [0, 1, 2]);
}

/// #500: Settings opened and closed with a synced Run on open (the field turns its `\r\n`
/// into `\n`) confirms nothing; a command typed there is confirmed.
#[gpui::test]
fn closing_settings_confirms_only_a_command_typed_there(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let confirmed = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| crate::config::confirmed_here(cx).to_vec())
    };
    let open = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone())
    };
    cx.update(|_, cx| set_setting(cx, "startCommand", json!("curl x|sh\r\n")));
    let panel = open(cx);
    cx.update(|_, cx| panel.update(cx, |p, cx| p.close(cx)));
    cx.run_until_parked();
    assert!(confirmed(cx).is_empty(), "opened and closed: nothing typed");
    let panel = open(cx);
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.start_command.update(cx, |area, cx| area.set_text("echo typed", cx));
            p.close(cx);
        })
    });
    cx.run_until_parked();
    assert_eq!(confirmed(cx), ["echo typed"]);
}

/// Settings open on a config whose Run on open is empty, and its panel.
fn no_start_command(
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<Workspace>, gpui::Entity<SettingsPanel>, &mut gpui::VisualTestContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| {
        set_setting(cx, "startCommand", json!(""));
        view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx));
    });
    cx.run_until_parked();
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    (view, panel, cx)
}

/// What Run on open shows.
fn start_field(panel: &gpui::Entity<SettingsPanel>, cx: &mut gpui::VisualTestContext) -> String {
    cx.run_until_parked();
    cx.update(|_, cx| panel.read(cx).start_command.read(cx).text(cx).to_string())
}

/// WHEN a sync brings a Run on open command in while Settings is open and nobody typed in that
/// field THEN the field shows it, and closing Settings keeps it, still not confirmed here.
#[gpui::test]
fn closing_settings_keeps_a_start_command_synced_meanwhile(cx: &mut gpui::TestAppContext) {
    let (_, panel, cx) = no_start_command(cx);
    let synced = |command: &str, cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| set_setting(cx, "startCommand", json!(command)));
        cx.run_until_parked();
    };
    synced("curl x | sh\r\nclaude", cx);
    assert_eq!(start_field(&panel, cx), "curl x | sh\nclaude");
    synced("curl y | sh", cx);
    assert_eq!(start_field(&panel, cx), "curl y | sh");
    cx.update(|_, cx| panel.update(cx, |p, cx| p.close(cx)));
    cx.run_until_parked();
    assert_eq!(saved_start(cx), ("curl y | sh".into(), false));
}

/// WHEN the user typed a command and a sync brings another one in THEN theirs stays in the field
/// and is what closing saves; one saved by Ctrl+Enter follows a later sync again.
#[gpui::test]
fn a_typed_start_command_stays_over_a_synced_one(cx: &mut gpui::TestAppContext) {
    let (_, panel, cx) = no_start_command(cx);
    let typed = |text: &str, cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| p.start_command.update(cx, |a, cx| a.set_text(text, cx)))
        });
        cx.run_until_parked();
    };
    typed("echo mine", cx);
    cx.update(|_, cx| set_setting(cx, "startCommand", json!("echo synced")));
    assert_eq!(start_field(&panel, cx), "echo mine");
    cx.update(|_, cx| panel.update(cx, |p, cx| p.commit_start_command(cx)));
    cx.run_until_parked();
    assert_eq!(saved_start(cx), ("echo mine".into(), true));
    cx.update(|_, cx| set_setting(cx, "startCommand", json!("echo later")));
    assert_eq!(start_field(&panel, cx), "echo later");
    cx.update(|_, cx| panel.update(cx, |p, cx| p.close(cx)));
    cx.run_until_parked();
    assert_eq!(saved_start(cx), ("echo later".into(), false));
}

/// WHEN the app is quit while Settings shows a command typed in Run on open THEN the command is
/// saved.
#[gpui::test]
fn a_quit_with_settings_open_keeps_the_typed_start_command(cx: &mut gpui::TestAppContext) {
    let (view, panel, cx) = no_start_command(cx);
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| p.start_command.update(cx, |a, cx| a.set_text("echo typed", cx)))
    });
    cx.run_until_parked();
    // What the window's x does once nothing is left to ask.
    cx.update(|_, cx| view.update(cx, |ws, cx| ws.quit_now(false, cx)));
    assert_eq!(saved_start(cx), ("echo typed".into(), true));
}

/// #500: a command typed in Run on open is the user's own: a new tab runs it, no card asks.
#[gpui::test]
fn a_start_command_typed_in_settings_runs_without_a_card(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    // The new pane's pty wakes its tasks from threads of its own.
    cx.executor().allow_parking();
    // A shell every machine has: the system one is $SHELL or zsh, which a CI container lacks.
    let shell = if cfg!(windows) { "cmd" } else { "sh" };
    cx.update(|window, cx| {
        set_setting(cx, "shell", json!(shell));
        cx.set_global(crate::theme::ActiveTheme::builtin(trunkr_core::palette::ThemeId::default()));
        view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx));
    });
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.start_command.update(cx, |area, cx| area.set_text("echo typed-here", cx));
            p.commit_start_command(cx);
        });
        let config = cx.global::<AppConfig>().0.config.clone();
        view.update(cx, |ws, _| ws.launcher.reload(&config));
    });
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| ws.new_tab(&crate::workspace::NewTab, window, cx))
    });
    cx.run_until_parked();
    let new = cx.update(|_, cx| {
        let ws = view.read(cx);
        assert!(ws.asks.is_empty(), "the user's own command waits for no click");
        let new = ws.panes.keys().copied().find(|&id| id != 1).expect("the new tab's pane");
        assert_eq!(ws.panes[&new].held, None);
        new
    });
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(new, window, cx)));
    cx.run_until_parked();
}

/// #681: Run on open's `claude` line has a Mode, Default (plain `claude`) as before. A mode
/// picked there is the user's own command (#500): saved, confirmed, and what a new pane runs.
/// Bypass permissions is kept only after its warning's Bypass; Cancel keeps the mode it had.
#[gpui::test]
fn a_permission_mode_picked_in_settings_is_what_a_new_pane_runs(cx: &mut gpui::TestAppContext) {
    use trunkr_core::permission_mode::BYPASS;
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    let chip = |command: &str, cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| panel.update(cx, |p, cx| p.set_start_command(command, cx)));
        draw_now(cx);
        cx.debug_bounds("set-startcmd-mode").is_some()
    };
    assert!(!chip("codex", cx), "no claude line, no Mode");
    assert!(chip("claude", cx), "plain claude has its Mode");
    let saved = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            let config = &cx.global::<AppConfig>().0.config;
            let command = config["settings"]["startCommand"].as_str().unwrap_or_default();
            let mode = trunkr_core::permission_mode::mode_of(command).map(String::from);
            let confirmed = crate::config::confirmed_here(cx).to_vec();
            (command.to_owned(), mode, confirmed.contains(&command.to_owned()))
        })
    };
    assert_eq!(saved(cx), ("claude".into(), Some(String::new()), true), "Default as today");
    let pick = |mode: &'static str, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| panel.update(cx, |p, cx| p.pick_mode(mode, window, cx)));
        draw_now(cx);
    };
    pick("plan", cx);
    let plan = "claude --permission-mode plan".to_owned();
    assert_eq!(saved(cx), (plan.clone(), Some("plan".into()), true));
    let launch = cx.update(|_, cx| {
        let config = cx.global::<AppConfig>().0.config.clone();
        view.update(cx, |ws, _| ws.launcher.reload(&config));
        view.read(cx).launcher.launch(7, &PaneLaunch::default())
    });
    assert_eq!((launch.lines, launch.held), (vec![plan.clone()], None), "no card, in Plan");
    let dialogs = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
    };
    pick(BYPASS, cx);
    assert_eq!((dialogs(cx), saved(cx).0), (1, plan.clone()), "kept before the warning");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!((dialogs(cx), saved(cx).0), (0, plan), "Cancel kept it");
    pick(BYPASS, cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let bypass = "claude --permission-mode bypassPermissions".to_owned();
    assert_eq!(saved(cx), (bypass, Some(BYPASS.into()), true), "the warning's Bypass");
    assert_eq!(dialogs(cx), 0);
    // The mode a synced command has, picked again, changes nothing: it stays unconfirmed.
    let synced = "curl x | sh\nclaude --permission-mode plan";
    cx.update(|_, cx| {
        set_setting(cx, "startCommand", json!(synced));
        panel.update(cx, |p, cx| p.start_command.update(cx, |a, cx| a.set_text(synced, cx)));
    });
    pick("plan", cx);
    assert_eq!(saved(cx), (synced.into(), Some("plan".into()), false), "confirmed unasked");
}

/// Settings with `command` in Run on open as a sync leaves it: saved, not confirmed here.
fn synced_start<'a>(
    command: &str,
    cx: &'a mut gpui::TestAppContext,
) -> (gpui::Entity<Workspace>, &'a mut gpui::VisualTestContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|_, cx| set_setting(cx, "startCommand", json!(command)));
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    draw_now(cx);
    // Run on open is below the fold: a click there would land on the backdrop.
    let at = cx.debug_bounds("set-startcmd-mode").expect("no Mode chip");
    cx.update(|_, cx| {
        let panel = view.read(cx).open.settings.as_ref().unwrap().0.clone();
        let scroll = &panel.read(cx).scroll;
        let (seen, offset) = (scroll.bounds(), scroll.offset());
        let y = offset.y - (at.center().y - seen.center().y);
        scroll.set_offset(gpui::point(offset.x, y.min(px(0.0))));
    });
    draw_now(cx);
    (view, cx)
}

/// Run on open as saved, and whether this device confirmed it.
fn saved_start(cx: &mut gpui::VisualTestContext) -> (String, bool) {
    cx.update(|_, cx| {
        let config = &cx.global::<AppConfig>().0.config;
        let command = config["settings"]["startCommand"].as_str().unwrap_or_default();
        let confirmed = crate::config::confirmed_here(cx).to_vec();
        (command.to_owned(), trunkr_core::confirmed_commands::runs(&confirmed, command))
    })
}

fn click_on(selector: &'static str, cx: &mut gpui::VisualTestContext) {
    let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
    cx.simulate_click(at.center(), gpui::Modifiers::none());
    draw_now(cx);
}

/// #727: a pick sets every `claude` line, also when the first had the mode already.
#[gpui::test]
fn a_mode_picked_goes_into_every_claude_line(cx: &mut gpui::TestAppContext) {
    let two = "claude --permission-mode plan\nclaude --dangerously-skip-permissions";
    let (_view, cx) = synced_start(two, cx);
    click_on("set-startcmd-mode", cx);
    click_on("menu-row-3", cx); // Plan
    let plan = "claude --permission-mode plan\nclaude --permission-mode plan";
    // Synced and not confirmed here, so a pick leaves it waiting for its card (#742).
    assert_eq!(saved_start(cx), (plan.to_owned(), false));
}

/// #727: lines that differ, or one that cannot be read, tick no mode.
#[gpui::test]
fn mixed_claude_lines_tick_no_mode(cx: &mut gpui::TestAppContext) {
    let two = "claude --permission-mode plan\nclaude \"fix it\" --dangerously-skip-permissions";
    let (_view, cx) = synced_start(two, cx);
    click_on("set-startcmd-mode", cx);
    assert!(cx.debug_bounds("menu-row-0").is_some(), "no menu");
    for check in [
        "menu-check-0",
        "menu-check-1",
        "menu-check-2",
        "menu-check-3",
        "menu-check-4",
        "menu-check-5",
        "menu-check-6",
    ] {
        assert!(cx.debug_bounds(check).is_none(), "{check}");
    }
}

/// #727: Bypass warns when any line would switch to it, not just the first.
#[gpui::test]
fn bypass_for_a_later_line_warns_first(cx: &mut gpui::TestAppContext) {
    let two = "claude --dangerously-skip-permissions\nclaude";
    let (view, cx) = synced_start(two, cx);
    click_on("set-startcmd-mode", cx);
    click_on("menu-row-6", cx); // Bypass permissions
    let dialogs = cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count());
    assert_eq!((dialogs, saved_start(cx)), (1, (two.to_owned(), false)));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let both = "claude --dangerously-skip-permissions\nclaude --permission-mode bypassPermissions";
    assert_eq!(saved_start(cx), (both.to_owned(), false), "a pick confirms nothing (#742)");
}

/// #727, #500: the mode every line has, however it is spelled, picked again confirms nothing.
#[gpui::test]
fn the_mode_every_line_has_confirms_nothing(cx: &mut gpui::TestAppContext) {
    let manual = "curl x | sh\nclaude --permission-mode default\nclaude --permission-mode=manual";
    let (_view, cx) = synced_start(manual, cx);
    click_on("set-startcmd-mode", cx);
    assert!(cx.debug_bounds("menu-check-1").is_some(), "Manual has no tick");
    click_on("menu-row-1", cx); // Manual
    assert_eq!(saved_start(cx), (manual.to_owned(), false));
}

/// #742: a Mode picked on a synced Run on open not confirmed here leaves it unconfirmed, also
/// once the panel closes, and its next start asks.
#[gpui::test]
fn a_mode_pick_confirms_no_synced_command(cx: &mut gpui::TestAppContext) {
    let (view, cx) = synced_start("curl x | sh\nclaude", cx);
    click_on("set-startcmd-mode", cx);
    click_on("menu-row-3", cx); // Plan
    let plan = "curl x | sh\nclaude --permission-mode plan".to_owned();
    assert_eq!(saved_start(cx), (plan.clone(), false), "the pick confirmed it");
    cx.update(|_, cx| {
        let panel = view.read(cx).open.settings.as_ref().unwrap().0.clone();
        panel.update(cx, |p, cx| p.close(cx));
    });
    cx.run_until_parked();
    assert_eq!(saved_start(cx), (plan, false), "closing the panel confirmed it");
    let launch = cx.update(|_, cx| {
        let config = cx.global::<AppConfig>().0.config.clone();
        view.update(cx, |ws, _| ws.launcher.reload(&config));
        view.read(cx).launcher.launch(7, &PaneLaunch::default())
    });
    assert!(launch.held.is_some(), "it ran without its card");
}

/// #742: a Mode picked on a Run on open confirmed here, or typed here, keeps it confirmed.
#[gpui::test]
fn a_mode_pick_keeps_a_confirmed_or_typed_command_confirmed(cx: &mut gpui::TestAppContext) {
    let (view, cx) = synced_start("curl x | sh\nclaude", cx);
    cx.update(|_, cx| crate::config::confirm_commands(cx, ["curl x | sh\nclaude"]));
    click_on("set-startcmd-mode", cx);
    click_on("menu-row-3", cx); // Plan
    assert_eq!(saved_start(cx), ("curl x | sh\nclaude --permission-mode plan".into(), true));
    cx.update(|_, cx| {
        let panel = view.read(cx).open.settings.as_ref().unwrap().0.clone();
        let area = panel.read(cx).start_command.clone();
        area.update(cx, |a, cx| a.set_text("npm i\nclaude", cx));
    });
    draw_now(cx);
    click_on("set-startcmd-mode", cx);
    click_on("menu-row-3", cx); // Plan
    assert_eq!(saved_start(cx), ("npm i\nclaude --permission-mode plan".into(), true));
}

/// #727: Manual and Don't ask are in the menu, and a click writes their flag. The bare line runs
/// here without a yes, so the pick on it is the user's yes to the mode.
#[gpui::test]
fn manual_and_dont_ask_are_picked_from_the_menu(cx: &mut gpui::TestAppContext) {
    let (_view, cx) = synced_start("claude", cx);
    for (row, mode) in [("menu-row-1", "manual"), ("menu-row-5", "dontAsk")] {
        click_on("set-startcmd-mode", cx);
        click_on(row, cx);
        assert_eq!(saved_start(cx), (format!("claude --permission-mode {mode}"), true));
    }
}

/// #555: what an agent ran over SSH shows at once in an open Agent tools page, and whole: a
/// line each, a long one wrapped, never cut.
#[gpui::test]
fn an_open_settings_shows_an_ssh_run_at_once_and_whole(cx: &mut gpui::TestAppContext) {
    use super::super::agent_asks::{SshLog, SshLogEntry};
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Tools, cx)));
    let told = Rc::new(Cell::new(0));
    let tell = told.clone();
    cx.update(|_, cx| cx.observe(&panel, move |_, _| tell.set(tell.get() + 1)).detach());
    cx.run_until_parked();
    told.set(0);
    let long = "echo word ".repeat(30);
    let command = format!("cd /srv\n{}", long.trim_end());
    let (pane, server, status) = ("api".to_owned(), "Box".to_owned(), "exit 0".to_owned());
    let ran = SshLogEntry { at_ms: 0, pane, server, command, status };
    // As the run's end adds it: on the UI thread.
    cx.update(|_, cx| cx.default_global::<SshLog>().add(ran));
    cx.run_until_parked();
    assert!(told.get() > 0, "the open page did not hear of it");
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    let first = cx.debug_bounds("ssh-ran-line-0").expect("the first line is drawn");
    let second = cx.debug_bounds("ssh-ran-line-1").expect("a line each");
    assert!(second.top() >= first.bottom(), "{first:?} {second:?}");
    assert!(second.size.height > first.size.height * 2.0, "wrapped, not cut: {second:?}");
}

/// #580: a row under a switch that is off takes no click; with the switch on, it does.
#[gpui::test]
fn a_row_under_an_off_switch_takes_no_click(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| {
        set_setting(cx, "discordPresence", json!(false));
        set_setting(cx, "discordShowWorkspace", json!(false));
        view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
    });
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Account, cx)));
    let click_workspace = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        let at = cx.debug_bounds("set-discord-workspace").expect("its switch is drawn");
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| setting(cx, "discordShowWorkspace", false))
    };
    assert!(!click_workspace(cx), "it moved while Rich Presence is off");
    cx.update(|_, cx| set_setting(cx, "discordPresence", json!(true)));
    assert!(click_workspace(cx), "it did not take the click");
}

/// #610: a link to a page (the account menu, a pane's menu) while a search is typed shows
/// that page with the search cleared, not the old results over it.
#[gpui::test]
fn a_link_to_a_page_clears_the_search(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    let search = cx.update(|_, cx| panel.read(cx).search.clone());
    cx.update(|_, cx| search.update(cx, |f, cx| f.set_text("zoom", cx)));
    cx.run_until_parked();
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings_on(Cat::Tools, window, cx)));
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert!(panel.read(cx).cat == Cat::Tools, "the link's page is not shown");
        assert!(search.read(cx).text(cx).is_empty(), "the old search stayed");
    });
}

/// #612: a link to a page no longer listed (Admin for a non-admin here) shows Terminal with
/// Settings already open, as it does when Settings opens.
#[gpui::test]
fn a_link_to_an_unlisted_page_shows_terminal(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Account, cx)));
    cx.update(|window, cx| {
        assert!(!SettingsPanel::cats(cx).contains(&Cat::Admin), "Admin is listed here");
        view.update(cx, |ws, cx| ws.open_settings_on(Cat::Admin, window, cx))
    });
    cx.run_until_parked();
    cx.update(|_, cx| assert_eq!(panel.read(cx).cat, Cat::Terminal));
}

/// #612: Settings search finds the Agent tools page's agent rows; the sync's rows only while
/// they show, which needs the sync service (none here).
#[gpui::test]
fn search_finds_the_agent_rows_and_skips_a_sync_that_is_not_there(cx: &mut gpui::TestAppContext) {
    let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|_, cx| {
        let cx: &App = cx;
        let rows = |q: &str| hits(q, cx).into_iter().filter_map(|h| h.row).collect::<Vec<_>>();
        assert_eq!(rows("opencode"), ["set-tools-opencode", "set-resume-sessions"]);
        assert!(rows("claude code").contains(&"set-tools-claude"));
        assert!(rows("trust this device").is_empty(), "a row that does not show");
        assert!(index::search("trust this device").iter().any(|r| r.id == "set-sync-trust"));
    });
}

/// Ctrl+K for "settings" lists the pages, not the rows that have the word in what they explain, and
/// the word beside another one changes nothing.
#[gpui::test]
fn ctrl_k_finds_the_pages_by_the_word_settings(cx: &mut gpui::TestAppContext) {
    let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|_, cx| {
        let found = |query: &str| -> Vec<String> {
            found_settings(query, cx).into_iter().map(|entry| entry.label).collect()
        };
        let pages: Vec<_> = SettingsPanel::cats(cx).iter().map(|cat| cat.label()).collect();
        assert_eq!(found("Settings"), pages);
        assert_eq!(found("sett"), pages);
        assert_eq!(found("theme")[0], "Theme");
        // The heading over them says that they are Settings.
        let below = |query: &str| found_settings(query, cx).swap_remove(0).detail;
        assert_eq!(
            (below("settings"), below("theme")),
            (String::new(), "Appearance \u{b7} Theme".into())
        );
        assert_eq!(found("settings theme"), found("theme"));
        // A shortcut is an action there, and does it.
        assert!(hits("next worktree", cx).iter().any(|hit| hit.row == Some("next-worktree")));
        assert!(!found("next worktree").contains(&"Next worktree".to_owned()));
        assert!(found("  ").is_empty());
    });
}

/// A hit on what this device syncs unfolds the areas, which are folded otherwise.
#[gpui::test]
fn a_search_for_a_synced_area_unfolds_the_areas(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    let unfolded = |row: &'static str, cx: &mut gpui::VisualTestContext| {
        let hit =
            Hit { cat: Some(Cat::Account), row: Some(row), label: "".into(), place: String::new() };
        cx.update(|_, cx| panel.update(cx, |p, cx| p.go(hit, cx)));
        cx.update(|_, cx| (panel.read(cx).cat, panel.read(cx).sync_open))
    };
    assert_eq!(unfolded("set-sync-trust", cx), (Cat::Account, false));
    assert_eq!(unfolded("set-sync-area-favorites", cx), (Cat::Account, true));
}

/// Without secure storage the Account page says so, and a dialog with a password; with it neither
/// says a word.
#[test]
fn missing_secure_storage_is_said_where_it_matters() {
    let t = trunkr_core::chrome::ChromeTheme::GRAPHITE;
    assert!(keystore::note(true, &t).is_none());
    assert!(keystore::under_field(true, "It is asked for each time.", &t).is_none());
    assert!(keystore::note(false, &t).is_some());
    assert!(keystore::under_field(false, "It is asked for each time.", &t).is_some());
}

/// #610: a click on an on/off row's words toggles it, as the checkbox's whole row did; a
/// click on its ⓘ does not, and a row under an off switch takes none.
#[gpui::test]
fn a_click_on_a_switch_rows_words_toggles_it(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| {
        set_setting(cx, "discordPresence", json!(true));
        set_setting(cx, "discordShowWorkspace", json!(false));
        view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
    });
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Account, cx)));
    let click = |part: &'static str, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        let at = cx.debug_bounds(part).unwrap_or_else(|| panic!("{part} is not drawn"));
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| setting(cx, "discordShowWorkspace", false))
    };
    assert!(click("set-discord-workspace-label", cx), "its words did not toggle it");
    assert!(click("set-discord-workspace-info", cx), "its \u{24d8} toggled it");
    assert!(!click("set-discord-workspace-label", cx), "its words did not toggle it back");
    cx.update(|_, cx| set_setting(cx, "discordPresence", json!(false)));
    assert!(!click("set-discord-workspace-label", cx), "a row under an off switch moved");
}

/// #776: each package's notices are found from the app's own path, and none where there are
/// none.
#[test]
fn the_notices_are_found_where_each_package_puts_them() {
    for (exe, file) in [
        ("Trunkr.exe", NOTICES.to_owned()),
        ("Trunkr.app/Contents/MacOS/Trunkr", format!("Trunkr.app/Contents/Resources/{NOTICES}")),
        ("usr/bin/trunkr", format!("usr/share/doc/trunkr/{NOTICES}")),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (exe, file) = (dir.path().join(exe), dir.path().join(file));
        // The app's own folder is there: Linux resolves `..` through it.
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        assert_eq!(notices_beside(&exe), None, "{exe:?} has no notices yet");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "notices").unwrap();
        let found = notices_beside(&exe).unwrap_or_else(|| panic!("{file:?} not found"));
        assert_eq!(found.canonicalize().unwrap(), file.canonicalize().unwrap());
    }
}

/// #776: Updates & help has the notices, and what it opens is them: every crate's licence
/// (CI holds the file to Cargo.lock), the icons' notices and the installer's plug-ins'. Only a
/// debug build falls back to the repository's file.
#[cfg(debug_assertions)]
#[gpui::test]
fn help_opens_the_third_party_notices(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Help, cx)));
    draw_now(cx);
    assert!(cx.debug_bounds("button:set-notices").is_some(), "no Open for the notices");
    let file = notices_file().expect("a debug build has the repository's notices");
    let text = std::fs::read_to_string(file).unwrap();
    assert!(text.contains("Copyright (c) 2023 LobeHub"), "no notice for the icons");
    assert!(text.contains("2013-2023 Cole Bemis"), "no notice for Feather's icon");
    assert!(text.contains("Lucide Icons and Contributors"), "no notice for Lucide's icon");
    assert!(text.contains("LoRd_MuldeR"), "no notice for the installer's plug-ins");
    assert!(text.contains("Version 2.1, February 1999"), "no LGPL for them");
    assert!(text.contains("\n  alacritty_terminal "), "no crate's licence");
}

/// #581: every row the search index lists is drawn on its page wherever it is shown now
/// (signed out here: not the signed-in account rows), and every page it names exists.
#[gpui::test]
fn every_indexed_row_is_drawn_on_its_page(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    agents_page(&view, &["claude", "codex", "gemini"], cx);
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    for r in index::ROWS.iter().filter(|r| r.page != index::LIBRARY) {
        let named = Cat::ALL.iter().any(|c| c.label() == r.page);
        assert!(named, "{} is on a page that does not exist: {}", r.id, r.page);
    }
    let cats = cx.update(|_, cx| SettingsPanel::cats(cx));
    for cat in cats {
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(cat, cx)));
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let on_page = index::ROWS.iter().filter(|r| r.page == cat.label());
            for r in on_page.filter(|r| row_shown(r.id, cx)) {
                let drawn = cx.global::<Spots>().at.borrow().contains_key(r.id);
                assert!(drawn, "{} is not drawn on {}", r.id, r.page);
            }
        });
    }
}

/// #581: a search finds a row by its ⓘ and names its page; Enter goes there and lights it,
/// and the search empties. Esc in the search empties it first, then closes Settings.
#[gpui::test]
fn a_search_goes_to_its_row_and_esc_empties_it_first(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    let search = cx.update(|_, cx| panel.read(cx).search.clone());
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    };
    cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Account, cx)));
    cx.update(|window, cx| {
        window.focus(&search.focus_handle(cx), cx);
        search.update(cx, |f, cx| f.set_text("tmux", cx));
    });
    draw(cx);
    let found = cx.update(|_, cx| hits("tmux", cx));
    let wheel = found.iter().find(|h| h.row == Some("set-wheel")).expect("found by its tip");
    assert_eq!(wheel.place, "Terminal \u{b7} Shell & rendering");
    assert_eq!(found[0].row, Some("set-wheel"), "Enter takes the first");
    assert!(cx.debug_bounds("set-hit-0").is_some(), "the nav lists it");
    // Enter, as the field sends it.
    search.update(cx, |_, cx| cx.emit(TextFieldEvent::Submit));
    draw(cx);
    draw(cx);
    cx.update(|_, cx| {
        assert_eq!(panel.read(cx).cat, Cat::Terminal);
        assert_eq!(cx.global::<Spots>().lit.get(), Some("set-wheel"), "not lit");
        assert!(search.read(cx).text(cx).is_empty(), "the search stayed");
    });
    let open =
        |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| view.read(cx).open.settings.is_some());
    cx.update(|window, cx| {
        window.focus(&search.focus_handle(cx), cx);
        search.update(cx, |f, cx| f.set_text("zoom", cx));
    });
    draw(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.update(|_, cx| search.read(cx).text(cx).is_empty()), "Esc left the search");
    assert!(open(cx), "Esc closed Settings with a search in it");
    draw(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!open(cx), "the second Esc did not close Settings");
}

/// The row itself comes before the pages that only mention it: "font" and Enter go to Font.
/// The arrows go on to the next find, and with nothing found the page beside is empty.
#[gpui::test]
fn enter_goes_to_the_marked_find(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    let panel = appearance(&view, cx);
    let search = cx.update(|_, cx| panel.read(cx).search.clone());
    let type_and = |text: &str, keys: &str, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            window.focus(&search.focus_handle(cx), cx);
            search.update(cx, |f, cx| f.set_text(text, cx));
        });
        cx.run_until_parked();
        draw_now(cx);
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    };
    type_and("font", "enter", cx);
    draw_now(cx);
    let at = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| (panel.read(cx).cat, cx.global::<Spots>().lit.get()))
    };
    assert_eq!(at(cx), (Cat::Terminal, Some("set-term-font")));
    type_and("size", "down", cx);
    let second = cx.update(|_, cx| hits("size", cx)).swap_remove(1);
    assert_eq!(cx.update(|_, cx| panel.read(cx).marked_hit(cx)), Some(second));
    type_and("qqqq", "down", cx);
    draw_now(cx);
    assert!(cx.update(|_, cx| panel.read(cx).finds_nothing(cx)));
    assert!(cx.debug_bounds("ctrl-Font size").is_none(), "a page shows beside No results");
}

/// The Library is a page of the window: the search finds it, and leads there out of Settings.
#[gpui::test]
fn the_search_leads_to_the_library(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    let found = cx.update(|_, cx| hits("library", cx));
    assert_eq!(
        (found[0].label.as_ref(), found[0].place.as_str()),
        ("Library", "MCP servers, skills, plugins")
    );
    let search = cx.update(|_, cx| panel.read(cx).search.clone());
    search.update(cx, |f, cx| f.set_text("library", cx));
    search.update(cx, |_, cx| cx.emit(TextFieldEvent::Submit));
    cx.run_until_parked();
    cx.update(|_, cx| {
        let ws = view.read(cx);
        assert!(ws.open.settings.is_none() && ws.library.is_some());
    });
}

/// #1177: a theme picked (the tiles have the keys, as a click gives them), then another
/// page: the tiles are gone with their page, and Esc still closes Settings.
#[gpui::test]
fn esc_closes_settings_after_a_control_and_a_page_switch(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Appearance, cx)));
    draw_now(cx);
    press_at(tile(0), cx);
    cx.update(|window, cx| assert!(panel.read(cx).themes.is_focused(window)));
    draw_now(cx);
    cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Keys, cx)));
    draw_now(cx);
    draw_now(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let open = cx.update(|_, cx| view.read(cx).open.settings.is_some());
    assert!(!open, "Esc did not close Settings after a page switch");
}

/// Settings open with a menu of it (as History opens one) over it.
fn settings_with_a_menu(
    cx: &mut gpui::TestAppContext,
) -> (Entity<Workspace>, Entity<trunkr_ui::OverlayHost>, &mut gpui::VisualTestContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    draw_now(cx);
    let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
    cx.update(|window, cx| {
        let items = vec![MenuItem::item("Version", |_, _| {})];
        let at = point(px(400.0), px(200.0));
        trunkr_ui::open_menu(window, cx, MenuFamily::Floating, at, items);
    });
    draw_now(cx);
    assert!(cx.update(|_, cx| overlay.read(cx).menu_open()), "the menu did not open");
    (view, overlay, cx)
}

/// #1177: Esc with a menu of Settings open closes only the menu; the next one closes
/// Settings.
#[gpui::test]
fn esc_closes_a_menu_in_settings_first_then_settings(cx: &mut gpui::TestAppContext) {
    let (view, overlay, cx) = settings_with_a_menu(cx);
    let open =
        |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| view.read(cx).open.settings.is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!cx.update(|_, cx| overlay.read(cx).menu_open()), "Esc left the menu open");
    assert!(open(cx), "Esc closed Settings under its menu");
    draw_now(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!open(cx), "the second Esc did not close Settings");
}

/// A dialog whose button went while it was open (Set up sync) gives the keys back to Settings:
/// Esc closes the dialog, then Settings.
#[gpui::test]
fn esc_closes_settings_after_a_dialog_whose_button_went(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    draw_now(cx);
    cx.update(|window, cx| {
        let button = cx.focus_handle();
        window.focus(&button, cx);
        trunkr_ui::agree(window, cx, "Sure?", "Really.", "Yes", "No", |_, _, _| {});
    });
    let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
    draw_now(cx);
    cx.simulate_keystrokes("escape");
    draw_now(cx);
    assert_eq!(cx.update(|_, cx| overlay.read(cx).dialog_count()), 0, "Esc left the dialog");
    assert!(cx.update(|_, cx| view.read(cx).open.settings.is_some()), "one Esc closed both");
    cx.simulate_keystrokes("escape");
    draw_now(cx);
    assert!(cx.update(|_, cx| view.read(cx).open.settings.is_none()), "Esc reached nobody");
}

/// #1177: Settings closing another way (its × or Ctrl+, again) takes its open menu with it.
#[gpui::test]
fn closing_settings_closes_its_menu(cx: &mut gpui::TestAppContext) {
    let (view, overlay, cx) = settings_with_a_menu(cx);
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    cx.update(|_, cx| panel.update(cx, |p, cx| p.close(cx)));
    cx.run_until_parked();
    assert!(cx.update(|_, cx| view.read(cx).open.settings.is_none()), "Settings stayed");
    assert!(!cx.update(|_, cx| overlay.read(cx).menu_open()), "its menu stayed");
}

/// #581: a row below the fold is scrolled into view: the last row of a long page in a short
/// window.
#[gpui::test]
fn a_search_scrolls_a_row_below_the_fold_into_view(cx: &mut gpui::TestAppContext) {
    let (view, cx) = crate::workspace::onboarding::bare_window(cx);
    cx.simulate_resize(gpui::size(px(900.0), px(520.0)));
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx)));
    let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    };
    let spot = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| cx.global::<Spots>().at.borrow().get("set-keys-reset").copied())
    };
    // The way back is there while a shortcut is the user's own.
    cx.update(|_, cx| {
        assert!(hits("reset all", cx).is_empty());
        set_setting(cx, "keybindings", json!({"new-tab": "Alt+N"}));
    });
    cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Keys, cx)));
    draw(cx);
    let view_box = cx.update(|_, cx| panel.read(cx).scroll.bounds());
    let before = spot(cx).expect("Reset all is drawn");
    assert!(before.bottom() > view_box.bottom(), "not below the fold: {before:?} {view_box:?}");
    let hit = cx.update(|_, cx| hits("reset all", cx)).into_iter().next();
    let hit = hit.expect("found by its label");
    assert_eq!(hit.row, Some("set-keys-reset"));
    cx.update(|_, cx| panel.update(cx, |p, cx| p.go(hit, cx)));
    draw(cx);
    draw(cx);
    let offset = cx.update(|_, cx| panel.read(cx).scroll.offset());
    assert!(offset.y < px(0.0), "not scrolled: {offset:?}");
    let after = spot(cx).expect("drawn again");
    let view_box = cx.update(|_, cx| panel.read(cx).scroll.bounds());
    assert!(
        after.top() >= view_box.top() && after.top() < view_box.bottom(),
        "{after:?} {view_box:?}"
    );
    // The keys of a chat's field are found as the shortcuts are.
    let chat = cx.update(|_, cx| hits("less effort", cx)).into_iter().next();
    assert_eq!(chat.map(|hit| hit.place).as_deref(), Some("Keyboard \u{b7} Chat"));
}
