//! Settings → Mods (#941, #1020): the folder, then a row per mod with its switch, its state and
//! what it reaches.

use std::path::PathBuf;

use gpui::{AnyElement, App, Div, ElementId, Window, div, prelude::*, px};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::clock::epoch_now_ms;
use manifold_ui::{
    Align, Button, MenuFamily, MenuItem, Pressed, Size, Switch, Tip, cut_text, hsla, menu_anchor,
    open_dropdown, toast_refused,
};

use super::{card, eyebrow, irow, row};
use crate::mod_history;
use crate::mods::{self, Listed, State};

/// The page.
pub(super) fn page(t: &ChromeTheme, cx: &App) -> Div {
    let open = Button::new("set-mods-open", "Open folder")
        .size(Size::Compact)
        .on_press(|_, window, cx| open_folder(window, cx));
    let top = vec![irow("set-mods-folder", open, t)];
    let listed = mods::list(cx);
    let rows = if listed.is_empty() {
        vec![row("None yet", None, None, div(), t)]
    } else {
        listed
            .into_iter()
            .map(|m| {
                let history = history_button(&m.id, cx);
                mod_row(m, history, t)
            })
            .collect()
    };
    div().child(card(top, t)).child(eyebrow("Installed", false, t)).child(card(rows, t))
}

/// The folder, made with its guide if it is not there.
fn prepared(cx: &App) -> Result<PathBuf, String> {
    let dir = mods::folder(cx).ok_or("No data folder")?;
    mods::ensure(&dir).map_err(|e| format!("Mods folder: {e}"))?;
    Ok(dir)
}

fn open_folder(window: &mut Window, cx: &mut App) {
    match prepared(cx) {
        Ok(dir) => cx.open_with_system(&dir),
        Err(why) => toast_refused(window, cx, why),
    }
}

/// Mod `id`'s History (#1024): its earlier versions in a menu hanging off it, newest first and
/// checked; a click brings one back whole. None while there is only one.
fn history_button(id: &str, cx: &App) -> Option<AnyElement> {
    let dir = mods::folder(cx)?;
    if mod_history::versions(&dir, id).len() < 2 {
        return None;
    }
    let of = id.to_owned();
    let button = Button::new(ElementId::Name(format!("set-mod-history-{id}").into()), "History")
        .size(Size::Compact)
        .on_press(move |_: &Pressed, window, cx| {
            let items = history_items(&of, cx);
            open_dropdown(window, cx, MenuFamily::Floating, window.mouse_position(), items);
        });
    Some(div().relative().child(button).child(menu_anchor(Align::Right)).into_any_element())
}

/// The rows of mod `id`'s History.
pub(super) fn history_items(id: &str, cx: &App) -> Vec<MenuItem> {
    let Some(dir) = mods::folder(cx) else { return Vec::new() };
    let now = chrono::Local::now();
    let versions = mod_history::versions(&dir, id);
    let ats: Vec<u64> = versions.iter().map(|e| e.at).collect();
    let labels = crate::theme_history::labels(&ats, &now);
    let rows = versions.into_iter().zip(labels).enumerate().map(|(i, (e, label))| {
        let (dir, id) = (dir.clone(), id.to_owned());
        let restore = move |window: &mut Window, cx: &mut App| {
            if let Err(err) = mod_history::restore(&dir, &id, e, epoch_now_ms()) {
                toast_refused(window, cx, format!("Restore failed: {err}"));
            }
        };
        MenuItem::item(label, restore).current(i == 0)
    });
    rows.collect()
}

/// One state word, and the reason behind it for the tooltip. A mod whose newest save does not
/// load says so (#1025): its last good version runs on, whatever its rights.
fn state_text(m: &Listed) -> (&'static str, Option<String>) {
    if let Some(line) = &m.kept {
        return ("Save not loaded", Some(format!("Its last good version runs. {line}")));
    }
    match &m.state {
        State::On => ("On", None),
        State::Off => ("Off", None),
        State::New if m.in_drawer => ("Waits", Some("Turn it on in Customise".into())),
        State::New => ("Waits", Some("Its card asks first".into())),
        State::Error(line) => ("Error", Some(line.clone())),
    }
}

/// Mod `m`'s row: its name, its state, its History (#1024), its switch, then what it reaches, a
/// line each.
fn mod_row(m: Listed, history: Option<AnyElement>, t: &ChromeTheme) -> AnyElement {
    let id = m.id.clone();
    let name = cut_text(ElementId::Name(format!("set-mod-name-{id}").into()), m.name.clone())
        .text_size(px(tokens::UI_FONT_MD))
        .text_color(hsla(t.text));
    let (word, why) = match m.unused {
        true => ("Unused", Some("Runs where a layout names it".into())),
        false => state_text(&m),
    };
    let word_el = div()
        .debug_selector({
            let id = id.clone();
            move || format!("set-mod-state-{id}")
        })
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(if matches!(m.state, State::Error(_)) || m.kept.is_some() {
            t.danger
        } else {
            t.text_dim
        }))
        .child(word);
    let word_el = match why {
        Some(why) => {
            let tip = ElementId::Name(format!("set-mod-state-tip-{id}").into());
            Tip::new(tip, why, word_el).into_any_element()
        }
        None => word_el.into_any_element(),
    };
    let of = id.clone();
    let switch = Switch::new(ElementId::Name(format!("set-mod-{id}").into()), m.on).on_toggle(
        move |on, window, cx| {
            if let Err(why) = mods::switch(cx, &of, *on) {
                toast_refused(window, cx, why);
            }
        },
    );
    let needs = m.lines.into_iter().enumerate().map(|(n, line)| {
        let id = id.clone();
        div()
            .debug_selector(move || format!("set-mod-need-{id}-{n}"))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .child(line)
    });
    let needs: Vec<_> = needs.collect();
    let head = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .child(div().min_w(px(0.0)).flex_1().child(name))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(word_el)
                .children(history)
                .when(!m.unused, |d| {
                    d.child(div().debug_selector(move || format!("set-mod-{id}")).child(switch))
                }),
        );
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .px(px(14.0))
        .py(px(12.0))
        .child(head)
        .children(needs)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::super::{Cat, OpenSettings, SettingsPanel};
    use super::*;
    use crate::workspace::Workspace;
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use manifold_mods::runner::Out;
    use std::sync::mpsc;

    const CI: &str = r#"{ "name": "CI", "needs": { "network": ["api.github.com"],
        "commands": ["gh run list"] } }"#;
    const TICK: &str = "manifold.show('tick');";

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    /// Settings open on Mods, with `mods` in a data folder of this test. Wide: a mod's card at
    /// the top right lies clear of the page.
    fn mods_page<'a>(
        cx: &'a mut TestAppContext,
        data: &std::path::Path,
        mods: &[(&str, &str, &str)],
    ) -> (Entity<Workspace>, &'a mut VisualTestContext, mpsc::Receiver<Out>) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.simulate_resize(gpui::size(px(1600.0), px(1000.0)));
        let said = cx.update(|_, cx| crate::mods::test_mods(cx, data, mods));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel: Entity<SettingsPanel> =
            cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Mods, cx)));
        draw(cx);
        (view, cx, said)
    }

    fn click(selector: &str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(selector.to_owned().leak()).expect("drawn");
        cx.simulate_click(at.center(), Modifiers::none());
        draw(cx);
    }

    fn drawn(selector: &str, cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds(selector.to_owned().leak()).is_some()
    }

    #[gpui::test]
    fn the_page_lists_each_mod_with_its_switch_and_needs(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let mods = [("ci", CI, TICK), ("clock", r#"{ "name": "Clock" }"#, TICK)];
        let (_view, cx, _said) = mods_page(cx, tmp.path(), &mods);
        assert!(drawn("set-mod-ci", cx) && drawn("set-mod-clock", cx));
        assert!(drawn("set-mod-need-ci-0", cx) && drawn("set-mod-need-ci-1", cx));
        assert!(!drawn("set-mod-need-ci-2", cx) && !drawn("set-mod-need-clock-0", cx));
        let listed = cx.update(|_, cx| crate::mods::list(cx));
        assert_eq!(listed[0].lines, ["Reaches the network", "Runs programs"]);
        // The user's own mod runs at once; its switch turns it off and on again.
        let clock = cx.update(|_, cx| crate::mods::list(cx).remove(1));
        assert!(clock.on && clock.state == State::On, "{:?}", clock.state);
        click("set-mod-clock", cx);
        let clock = cx.update(|_, cx| crate::mods::list(cx).remove(1));
        assert!(!clock.on && clock.state == State::Off, "{:?}", clock.state);
        assert_eq!(cx.update(|_, cx| crate::mods::test_rights(cx, "clock")), None, "it still runs");
        click("set-mod-clock", cx);
        let clock = cx.update(|_, cx| crate::mods::list(cx).remove(1));
        assert!(clock.on && clock.state == State::On, "{:?}", clock.state);
    }

    #[gpui::test]
    fn open_folder_creates_it_with_its_guide(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (_view, cx, _said) = mods_page(cx, tmp.path(), &[]);
        let dir = tmp.path().join("mods");
        std::fs::remove_dir_all(&dir).unwrap();
        let made = cx.update(|_, cx| prepared(cx)).unwrap();
        assert_eq!(made, dir);
        let guide = std::fs::read_to_string(dir.join("AGENTS.md")).unwrap();
        assert!(guide.contains("mod.json"), "{guide}");
    }

    /// #1025: a running mod whose newest save does not load says so in its row, the line why in
    /// the tip: its last good version runs on.
    #[gpui::test]
    fn a_save_that_does_not_load_shows_in_its_row(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let mods = [("clock", r#"{ "name": "Clock" }"#, TICK)];
        // The user's own mod runs at once (#1020).
        let (_view, cx, _said) = mods_page(cx, tmp.path(), &mods);
        let row = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| state_text(&crate::mods::list(cx).remove(0)))
        };
        assert_eq!(row(cx), ("On", None));
        std::fs::write(tmp.path().join("mods/clock/main.js"), "manifold.show(nope);").unwrap();
        cx.update(|_, cx| crate::mods::test_look(cx));
        draw(cx);
        let why = "Its last good version runs. main.js:1: nope is not defined";
        assert_eq!(row(cx), ("Save not loaded", Some(why.to_owned())));
        assert!(drawn("set-mod-state-clock", cx));
        let clock = cx.update(|_, cx| crate::mods::list(cx).remove(0));
        assert!(clock.on && clock.state == State::On, "{:?}", clock.state);
        assert!(cx.update(|_, cx| crate::mods::test_rights(cx, "clock")).is_some(), "it stopped");
    }
}
