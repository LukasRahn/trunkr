//! Settings › Account's Sync: the status line with what the state offers, the trust switch, the entries
//! another account's sync brought in (#285), and folded under "What this device syncs" a switch per
//! area; then the per-area breakdown behind a toggle, and the synced folders this device lacks, each
//! with Re-link and "Path is fine". The flows behind the buttons are `crate::sync_dialogs`.

use std::collections::HashSet;

use gpui::{AnyElement, App, Div, FontWeight, Window, div, prelude::*, px};
use trunkr_account::AuthStatus;
use trunkr_account::copy::relative_time;
use trunkr_config::repair::Config;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::path_links::{PathIssue, ack_path_link, path_issues};
use trunkr_core::settings_index::SYNC_AREAS;
use trunkr_sync::copy::{
    FOREIGN_TIP, HELD_BACK_LABEL, HELD_BACK_TIP, area_switches, areas_on_label,
    details_toggle_label, foreign_label, memory_asks, section, status_label, status_level,
    status_tip,
};
use trunkr_sync::manager::SyncState;
use trunkr_sync::report::{self, Area, Level};
use trunkr_ui::{Button, ButtonVariant, Size, Tip, cut_text, hsla, pressable};

use super::settings::{self, cards, fold_box, fold_row, icheck, irow, row, row_box, value};
use crate::sync::SettingsSync;
use crate::sync_dialogs as flows;
use trunkr_core::clock::epoch_now_ms;

/// The synced folders missing here, by the workspace's `missing` keys: the disk is asked off the
/// UI thread (`refresh_missing`), as an offline mapped drive can block for seconds.
fn issues(missing: &HashSet<String>, cx: &App) -> Vec<PathIssue> {
    let Some(config) = cx.try_global::<crate::config::AppConfig>().map(|c| &c.0.config) else {
        return Vec::new();
    };
    path_issues(config, |key| missing.contains(key))
}

fn edit_config(cx: &mut App, change: impl FnOnce(&Config) -> Config) {
    crate::config::update(cx, change);
}

fn link(id: impl Into<gpui::ElementId>, label: impl Into<gpui::SharedString>) -> Button {
    Button::new(id, label).size(Size::Compact)
}

/// A text link: the reset.
fn text_link(id: impl Into<gpui::ElementId>, label: impl Into<gpui::SharedString>) -> Button {
    Button::new(id, label).variant(ButtonVariant::Link)
}

fn dot(level: Level, t: &ChromeTheme) -> Div {
    let colour = match level {
        Level::Ok => t.text,
        Level::Warn => t.warning,
        Level::Error => t.danger,
        Level::Idle => t.text_faint,
    };
    div().flex_none().size(px(8.0)).rounded_full().bg(hsla(colour))
}

/// The Sync row's status (#1038): a few words, cut with "…" rather than pushing the label
/// aside, a red or amber dot when something is wrong, and the reason as the tooltip.
fn status_value(
    text: String,
    settled: bool,
    state: &SyncState,
    signed_out: bool,
    t: &ChromeTheme,
) -> AnyElement {
    let level = if settled { status_level(state, signed_out) } else { Level::Idle };
    let colour = match level {
        Level::Error => t.danger,
        Level::Warn => t.warning,
        Level::Ok | Level::Idle => t.text_dim,
    };
    let tip = settled.then(|| status_tip(state, signed_out)).flatten();
    let line = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .max_w(px(220.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(colour))
        .debug_selector(|| "sync-status".into())
        .when(matches!(level, Level::Error | Level::Warn), |d| {
            d.child(dot(level, t).debug_selector(|| "sync-status-dot".into()))
        });
    match tip {
        // The reason's tooltip shows the line whole too, so the text is only cut.
        Some(tip) => Tip::new(
            "set-sync-status-tip",
            format!("{text}. {tip}"),
            line.child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(text),
            ),
        )
        .into_any_element(),
        None => line.child(cut_text("set-sync-status", text)).into_any_element(),
    }
}

/// The state as the Sync row says it: "Synced" is no word for now while the server is away (it may
/// be from the start, before any round), as the account's row above it says.
fn said(state: &SyncState, account: AuthStatus, reached: bool) -> SyncState {
    let away = account == AuthStatus::Offline || !reached;
    let mut said = state.clone();
    if away && said.status == report::Status::Synced {
        said.status = report::Status::Offline;
    }
    said
}

/// A row of its own content, padded as the card's rows are.
fn plain(content: impl IntoElement) -> AnyElement {
    row_box().child(div().flex_1().min_w(px(0.0)).child(content)).into_any_element()
}

/// Whether indexed row `id` of Sync is there now, as [`sync_section`] decides it; an area's row is
/// there while its fold is closed, too.
pub(super) fn row_shown(id: &str, cx: &App) -> bool {
    let Some(sync) = cx.try_global::<SettingsSync>() else { return false };
    let signed_out = crate::account::state(cx).status == AuthStatus::LoggedOut;
    let s = section(&sync.state, signed_out, sync.unlock_failed);
    match id {
        "set-sync-trust" => s.trust,
        "set-sync-disable" => s.disable,
        "set-sync-area-favorites" => !s.sign_in && shown_here(cx).contains(&Area::Favorites),
        // "What this device syncs" and its area rows.
        _ => !s.sign_in,
    }
}

/// The areas this device lists ([`report::shown_areas`]).
fn shown_here(cx: &App) -> Vec<Area> {
    let config = cx.try_global::<crate::config::AppConfig>().map(|c| &c.0.config);
    config.map_or_else(|| Area::ALL.to_vec(), report::shown_areas)
}

/// The section, or nothing without sync (no data folder, the gallery) or while nobody is signed in:
/// the account's Sign in is the way to it then. `missing`: the window's synced folders missing here,
/// by key; `open`: the areas are unfolded, which `fold` turns.
pub(super) fn sync_section(
    t: &ChromeTheme,
    missing: &HashSet<String>,
    open: bool,
    fold: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Option<Div> {
    let sync = cx.try_global::<SettingsSync>()?;
    let state = &sync.state;
    let account = crate::account::state(cx).status;
    let signed_out = account == AuthStatus::LoggedOut;
    let s = section(state, signed_out, sync.unlock_failed);
    let said = said(state, account, crate::account::reached(cx));
    if s.sign_in {
        return None;
    }
    let now = epoch_now_ms();
    let status = match sync.doing {
        Some(doing) => doing.to_owned(),
        None => status_label(&said, signed_out, |at| {
            relative_time(at as i64, now as i64, crate::account::date_label)
        }),
    };
    let busy = sync.busy();
    // What the state offers, its first step the main one.
    let main = |id: &'static str, label: &'static str| {
        Button::new(id, label).size(Size::Compact).variant(ButtonVariant::Primary).disabled(busy)
    };
    let setup = s.setup.then(|| {
        main("set-sync-setup", "Set up sync").on_press(|_, window, cx| flows::setup(window, cx))
    });
    let unlock = s.unlock.then(|| {
        let unlock = match s.setup {
            true => link("set-sync-unlock", "Unlock").disabled(busy),
            false => main("set-sync-unlock", "Unlock"),
        };
        unlock.on_press(|_, window, cx| flows::unlock(window, cx))
    });
    // By itself it syncs anyway: no main button.
    let now = s.now.map(|label| {
        let label = if said.status == report::Status::Offline { "Try again" } else { label };
        let now = Button::new("set-sync-now", label).size(Size::Compact).disabled(busy);
        now.on_press(|_, window, cx| flows::sync_now(window, cx))
    });
    let offers = div()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .child(status_value(status, sync.doing.is_none(), &said, signed_out, t))
        .children(unlock)
        .children(setup)
        .children(now);
    let mut rows = vec![row(
        "Your settings",
        Some("The same on every device, end-to-end encrypted."),
        Some((
            "set-sync-tip",
            "Your passphrase and recovery key never leave this device. On a new device, choose \
             Unlock to receive your settings.",
        )),
        offers,
        t,
    )];
    if !state.foreign.is_empty() {
        let review = link("set-sync-foreign", "Review\u{2026}")
            .disabled(busy)
            .on_press(|_, window, cx| flows::review_foreign(window, cx));
        let line = value(foreign_label(state.foreign.len()), t);
        let line = Tip::new("set-sync-foreign-tip", FOREIGN_TIP, line);
        let held = row_box().justify_between().child(line).child(review);
        rows.push(held.into_any_element());
    }
    if state.held_back > 0 {
        rows.push(plain(Tip::new("set-sync-held-tip", HELD_BACK_TIP, value(HELD_BACK_LABEL, t))));
    }
    if s.reset {
        rows.push(plain(
            text_link("set-sync-reset", "Lost your passphrase and recovery key?")
                .disabled(busy)
                .on_press(|_, window, cx| flows::reset(window, cx)),
        ));
    }
    // Settings search finds these (#612); `row_shown` says when they are here.
    if s.trust {
        rows.push(icheck("set-sync-trust", state.trusted, flows::set_trusted).into_any_element());
    }
    if s.disable {
        let disable = link("set-sync-disable", "Disable\u{2026}")
            .disabled(busy)
            .on_press(|_, window, cx| flows::disable(window, cx));
        rows.push(irow("set-sync-disable", disable, t));
    }
    let mut synced = area_rows(open, fold, t, cx);
    synced.extend(memory_rows(sync, t));
    if s.details {
        synced.extend(details_rows(sync, s.trouble, s.any_trouble, &shown_here(cx), t));
    }
    let missing = issues(missing, cx);
    let relink = if missing.is_empty() { Vec::new() } else { relink_rows(&missing, t) };
    let title = settings::section(settings::SYNC_SECTION, "Sync", false, t);
    Some(div().child(title).child(cards(vec![rows, synced, relink], t)))
}

/// What the last round did, area by area, behind its toggle, and what to do when an area is in
/// trouble (`any`; `trouble` counts them for the toggle). One that is not `shown` here has a line only
/// for its trouble.
fn details_rows(
    sync: &SettingsSync,
    trouble: usize,
    any: bool,
    shown: &[Area],
    t: &ChromeTheme,
) -> Vec<AnyElement> {
    let open = sync.details_open;
    let label = div()
        .text_size(px(tokens::UI_FONT_MD))
        .text_color(hsla(t.text))
        .child(details_toggle_label(open, trouble));
    let press = |_: &mut Window, cx: &mut App| {
        cx.update_global::<SettingsSync, _>(|s, _| s.details_open = !s.details_open);
        // Opened or closed, the user has read what the rows say of a conflict.
        crate::sync::run(cx, |m| m.conflicts_seen()).detach();
    };
    let mut rows =
        vec![fold_box("set-sync-details", label, div(), open, t, press).into_any_element()];
    if !open {
        return rows;
    }
    rows.push(plain(areas(sync, shown, t)));
    if any {
        let ctrl = div()
            .flex()
            .gap(px(tokens::SPACE_SM))
            .child(
                link("set-sync-copy", "Copy details")
                    .on_press(|_, window, cx| flows::copy_details(window, cx)),
            )
            .child(
                link("set-sync-report", "Copy details & report")
                    .on_press(|_, window, cx| flows::report_bug(window, cx)),
            );
        rows.push(row("Did something not sync?", None::<&'static str>, None, ctrl, t));
    }
    rows
}

/// "What this device syncs" (#395): a row with "All" or "6 of 7" that unfolds a switch row per area,
/// Claude logins under Claude accounts. One switched off stays off on this device only (`ui.syncOff`;
/// theme files are off until switched on, `ui.syncOn`, #943).
fn area_rows(
    open: bool,
    fold: impl Fn(&mut Window, &mut App) + 'static,
    t: &ChromeTheme,
    cx: &App,
) -> Vec<AnyElement> {
    let config = cx.try_global::<crate::config::AppConfig>().map(|c| &c.0.config);
    let off = config.map(report::off_areas).unwrap_or_default();
    let shown = shown_here(cx);
    let count = value(areas_on_label(&shown, &off), t);
    let mut rows = vec![fold_row(SYNC_AREAS, count, open, t, fold)];
    if !open {
        return rows;
    }
    let switches = area_switches(&shown, &off).into_iter().map(|s| {
        let area = s.area;
        let toggle = move |on: bool, _: &mut gpui::Window, cx: &mut App| {
            edit_config(cx, |c| report::set_off(c, area, !on))
        };
        let row = icheck(area_row_id(area), s.on, toggle);
        match s.under {
            Some(parent_on) => row.under(parent_on).into_any_element(),
            None => row.into_any_element(),
        }
    });
    rows.extend(switches);
    rows
}

/// An area's switch row by name: Settings search finds it by its id (`settings_index`).
fn area_row_id(area: Area) -> &'static str {
    match area {
        Area::Settings => "set-sync-area-settings",
        Area::Workspaces => "set-sync-area-workspaces",
        Area::ClaudeAccounts => "set-sync-area-claude-accounts",
        Area::ClaudeSessions => "set-sync-area-claude-logins",
        Area::SshProfiles => "set-sync-area-ssh-profiles",
        Area::SshGroups => "set-sync-area-ssh-groups",
        Area::Favorites => "set-sync-area-favorites",
        Area::Themes => "set-sync-area-theme-files",
    }
}

/// One line per area: a dot, its name and summary, and an ⓘ that unfolds the reasons.
fn areas(sync: &SettingsSync, shown: &[Area], t: &ChromeTheme) -> Div {
    let state = &sync.state;
    let rows = report::rows(state.status, state.areas.as_ref(), state.note.map(|n| n.as_str()));
    let facts = state.areas.as_ref();
    let trouble = |area: Area| facts.is_some_and(|facts| !facts[area as usize].issues.is_empty());
    let lines = rows
        .into_iter()
        .enumerate()
        .filter(|(_, r)| shown.contains(&r.area) || trouble(r.area))
        .map(|(i, r)| report_line(i, r.level, r.area.label(), r.summary, &r.details, sync, t));
    div().flex().flex_col().gap(px(tokens::SPACE_SM)).children(lines)
}

/// The memory line's place among the unfolded reasons (`why_open`), after every area's.
const MEMORY_WHY: usize = 100;

/// One line of the report: a dot, a name and its summary, and an ⓘ that unfolds the reasons.
fn report_line(
    i: usize,
    level: Level,
    label: &'static str,
    summary: String,
    details: &[String],
    sync: &SettingsSync,
    t: &ChromeTheme,
) -> Div {
    let unfolded = sync.why_open.contains(&i);
    let why = (!details.is_empty()).then(|| {
        let tip = details.join("\n\n");
        let mark = div()
            .id(("set-sync-why", i))
            .flex_none()
            .size(px(tokens::ICON))
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(hsla(t.border))
            .rounded_full()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .hover(|s| s.text_color(hsla(t.text)))
            .child("i");
        let mark = pressable(("set-sync-why", i), mark, tokens::ICON, move |_, _, cx| {
            cx.update_global::<SettingsSync, _>(|s, _| {
                if !s.why_open.remove(&i) {
                    s.why_open.insert(i);
                }
            })
        });
        Tip::new(("set-sync-why-tip", i), tip, mark)
    });
    let line = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(dot(level, t))
        .child(
            div()
                .flex_none()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text))
                .child(label),
        )
        .child(
            trunkr_ui::cut_text(("set-sync-summary", i), summary)
                .flex_1()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim)),
        )
        .children(why);
    let reasons = (unfolded && !details.is_empty()).then(|| {
        div()
            .pl(px(16.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .children(details.iter().map(|d| div().child(d.clone())))
    });
    div().flex().flex_col().gap(px(4.0)).child(line).children(reasons)
}

/// The "Claude memory" line (#280) and what the last memory round left to ask, each question one
/// short line with its buttons. Nothing while this device syncs no memory, or without the flag.
fn memory_rows(sync: &SettingsSync, t: &ChromeTheme) -> Vec<AnyElement> {
    let Some(memory) = sync.state.memory.as_ref().filter(|_| sync.memory) else {
        return Vec::new();
    };
    let line = report::memory_line(memory);
    let (level, summary) = (line.level, line.summary);
    let said = report_line(MEMORY_WHY, level, "Claude memory", summary, &line.details, sync, t)
        .debug_selector(|| "set-sync-memory-line".into());
    let busy = sync.busy();
    let asks = memory_asks(memory).into_iter().enumerate().map(|(i, ask)| {
        let buttons = ask.actions.into_iter().enumerate().map(move |(j, (label, action))| {
            link(("set-sync-memory-answer", i * 4 + j), label)
                .disabled(busy)
                .on_press(move |_, window, cx| flows::memory_answer(action.clone(), window, cx))
        });
        let text = trunkr_ui::cut_text(("set-sync-memory-ask", i), ask.text)
            .flex_1()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim));
        plain(div().flex().items_center().gap(px(8.0)).child(text).children(buttons))
    });
    std::iter::once(plain(said)).chain(asks).collect()
}

/// The synced folders this device lacks: Re-link picks where it is here, "Path is fine" keeps
/// quiet about it (an unplugged drive).
fn relink_rows(missing: &[PathIssue], t: &ChromeTheme) -> Vec<AnyElement> {
    let title = value("Not on this device", t).font_weight(FontWeight::SEMIBOLD);
    let title = title.text_color(hsla(t.warning));
    let folders = missing.iter().enumerate().map(|(i, issue)| {
        let (relink, ack) = (issue.key.clone(), issue.key.clone());
        let name = div()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(px(tokens::UI_FONT_MD))
            .text_color(hsla(t.text))
            .child(issue.name.clone());
        let name = Tip::new(("set-relink-name", i), issue.path.clone(), name);
        let relink = link(("set-relink", i), "Re-link\u{2026}")
            .on_press(move |_, _, cx| super::saved::pick_relink(relink.clone(), cx, |_| {}));
        let fine = link(("set-relink-ack", i), "Path is fine")
            .on_press(move |_, _, cx| edit_config(cx, |c| ack_path_link(c, &ack)));
        let tip = "Keep this path (an external drive that is unplugged now)";
        row_box()
            .gap(px(tokens::SPACE_SM))
            .child(div().flex_1().min_w(px(0.0)).child(name))
            .child(relink)
            .child(Tip::new(("set-relink-ack-tip", i), tip, fine))
            .into_any_element()
    });
    std::iter::once(plain(title)).chain(folders).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use trunkr_config::repair::Platform;
    use trunkr_config::store::ConfigFile;
    use trunkr_core::settings_index::row_of;

    /// Just the area rows, on the app's config.
    struct Rows;

    impl Render for Rows {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div().children(area_rows(true, |_, _| {}, &ChromeTheme::GRAPHITE, cx))
        }
    }

    /// #395: an area's row switches its area in `ui.syncOff`, Claude logins sit under Claude
    /// accounts and take no click while those are off, and Settings search names each row as
    /// the sync's report does.
    #[gpui::test]
    fn an_area_row_switches_its_area_and_logins_wait_for_accounts(cx: &mut gpui::TestAppContext) {
        for area in Area::ALL {
            assert_eq!(row_of(area_row_id(area)).label, area.label());
        }
        cx.update(|cx| cx.set_global(AppConfig(ConfigFile::detached(Platform::current()))));
        let (_, cx) = cx.add_window_view(|_, _| Rows);
        cx.update(|window, _| window.activate_window());
        let click = |id: &'static str, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
            let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is not drawn"));
            cx.simulate_click(at.center(), gpui::Modifiers::none());
            cx.run_until_parked();
            cx.update(|_, cx| report::off_areas(&cx.global::<AppConfig>().0.config))
        };
        let off = cx.update(|_, cx| report::off_areas(&cx.global::<AppConfig>().0.config));
        assert_eq!(off, [Area::Themes], "a new device: theme files wait to be switched on");
        assert!(click("set-sync-area-theme-files-label", cx).is_empty(), "theme files on");
        // Nothing makes a favorite any more: only who has one of an earlier version has the switch.
        assert!(cx.debug_bounds("set-sync-area-favorites-label").is_none());
        cx.update(|_, cx| {
            cx.update_global::<AppConfig, _>(|config, _| {
                let one = serde_json::json!([{"path": "/p", "label": "p"}]);
                config.0.config.insert("favorites".into(), one);
            })
        });
        assert_eq!(click("set-sync-area-favorites-label", cx), [Area::Favorites]);
        assert!(click("set-sync-area-favorites-label", cx).is_empty(), "not switched back on");
        let accounts_off = [Area::ClaudeAccounts];
        assert_eq!(click("set-sync-area-claude-accounts-label", cx), accounts_off);
        assert_eq!(click("set-sync-area-claude-logins-label", cx), accounts_off, "logins moved");
        assert!(click("set-sync-area-claude-accounts-label", cx).is_empty());
        let logins_off = [Area::ClaudeSessions];
        assert_eq!(click("set-sync-area-claude-logins-label", cx), logins_off);
        let themes_off = [Area::ClaudeSessions, Area::Themes];
        assert_eq!(click("set-sync-area-theme-files-label", cx), themes_off, "and off again");
    }

    /// Just the "Claude memory" line and its questions.
    struct MemoryRows;

    impl Render for MemoryRows {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div().children(memory_rows(cx.global::<SettingsSync>(), &ChromeTheme::GRAPHITE))
        }
    }

    /// #888: the Sync page asks what the last memory round left open, each question with its own
    /// buttons (held deletes, a folder another device picked, an older server copy), a server
    /// without the route gets none, and "Sync here" is this device's switch for that folder.
    #[gpui::test]
    fn the_memory_line_asks_what_the_round_left_open(cx: &mut gpui::TestAppContext) {
        use trunkr_sync::manager::{Held, MemoryBucket, MemoryProblem, MemoryState, memory_keys};
        // An answer's button by its question and its place there (`question * 4 + place`).
        const ANSWERS: [(usize, &str); 4] = [
            (0, "button:set-sync-memory-answer-0"),
            (1, "button:set-sync-memory-answer-1"),
            (4, "button:set-sync-memory-answer-4"),
            (5, "button:set-sync-memory-answer-5"),
        ];
        let (_, _dir, cx, _) = crate::sync::tests::signed_in_with_memory(cx);
        let (_, cx) = cx.cx.add_window_view(|_, _| MemoryRows);
        cx.update(|window, _| window.activate_window());
        let drawn = |memory: Option<MemoryState>, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                cx.update_global::<SettingsSync, _>(|s, _| s.state.memory = memory);
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
            let answers = ANSWERS.iter().filter(|(_, id)| cx.debug_bounds(id).is_some());
            answers.map(|(i, _)| *i).collect::<Vec<_>>()
        };
        assert!(drawn(None, cx).is_empty(), "no line before a memory round ran");
        assert!(cx.debug_bounds("set-sync-memory-line").is_none());
        let bucket =
            MemoryBucket { key: "ws:w1".into(), profile: "default".into(), label: "App".into() };
        let held = vec![Held { bucket, notes: vec!["a.md".to_string(); 4] }];
        let open = MemoryState { held, offered: vec!["folder:~/n".into()], ..Default::default() };
        // Held deletes: "Delete everywhere" and "Restore"; the offered folder: "Sync here".
        assert_eq!(drawn(Some(open.clone()), cx), [0, 1, 4]);
        assert!(cx.debug_bounds("set-sync-memory-line").is_some(), "the line itself is drawn");
        // An older server copy: only the way on from this device's notes.
        let older = MemoryState { problem: Some(MemoryProblem::Older), ..open.clone() };
        assert_eq!(drawn(Some(older), cx), [0]);
        let no_route = MemoryState { problem: Some(MemoryProblem::NoRoute), ..open.clone() };
        assert!(drawn(Some(no_route), cx).is_empty(), "a way on without the server's route");

        drawn(Some(open), cx);
        let sync_here = cx.debug_bounds(ANSWERS[2].1).expect("Sync here is drawn");
        cx.simulate_click(sync_here.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        let config = cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone());
        assert_eq!(memory_keys(&config, "ann@b.de"), ["folder:~/n"]);
    }

    /// The Sync row with one state's status, in a narrow card.
    struct StatusRow(SyncState);

    impl Render for StatusRow {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let t = &ChromeTheme::GRAPHITE;
            let text = status_label(&self.0, false, |_| String::new());
            let value = status_value(text, true, &self.0, false, t);
            let label = Some("End-to-end encrypted, across devices.");
            div().w(px(420.0)).child(row("Sync", label, None, value, t))
        }
    }

    /// #1038: a failed sync is a few words with a red dot, never wider than its slot, so the
    /// row's label keeps its room; a synced one has no dot.
    #[gpui::test]
    fn a_failed_sync_is_a_short_line_with_a_red_dot(cx: &mut gpui::TestAppContext) {
        use trunkr_sync::manager::Note;
        let synced = synced();
        let failed = SyncState {
            status: report::Status::Error,
            note: Some(Note::BadPayload),
            ..synced.clone()
        };
        let (view, cx) = cx.add_window_view(|_, _| StatusRow(failed));
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };
        draw(cx);
        let line = cx.debug_bounds("sync-status").expect("the status is drawn");
        assert!(line.size.width <= px(220.0), "the status keeps to its slot: {line:?}");
        assert!(cx.debug_bounds("sync-status-dot").is_some(), "a red dot marks the error");
        let label = cx.debug_bounds("ctrl-Sync").expect("the row's control");
        assert!(label.origin.x >= px(180.0), "the label keeps its room: {label:?}");
        cx.update(|_, cx| view.update(cx, |v, _| v.0 = synced));
        draw(cx);
        assert!(cx.debug_bounds("sync-status-dot").is_none(), "no dot while synced");
    }

    fn synced() -> SyncState {
        SyncState {
            status: report::Status::Synced,
            last_synced_at: None,
            conflicts: Vec::new(),
            unavailable: Vec::new(),
            trusted: false,
            note: None,
            areas: None,
            foreign: Vec::new(),
            memory: None,
            held_back: 0,
        }
    }

    /// Without the server the row never says "Synced", which a start says before any round; what
    /// needs the user keeps its word.
    #[test]
    fn the_sync_row_is_offline_while_the_server_is_away() {
        use report::Status;
        let row = |status, account, reached| {
            said(&SyncState { status, ..synced() }, account, reached).status
        };
        assert_eq!(row(Status::Synced, AuthStatus::LoggedIn, true), Status::Synced);
        assert_eq!(row(Status::Synced, AuthStatus::LoggedIn, false), Status::Offline);
        assert_eq!(row(Status::Synced, AuthStatus::Offline, true), Status::Offline);
        assert_eq!(row(Status::Conflict, AuthStatus::Offline, false), Status::Conflict);
        assert_eq!(row(Status::Locked, AuthStatus::Offline, false), Status::Locked);
    }
}
