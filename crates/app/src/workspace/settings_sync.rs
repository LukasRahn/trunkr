//! Settings › Sync (Electron's `settings-sync.ts` and its `#set-sync-*` rows at
//! 1d9af70f): the status line, the buttons the state offers, the trust switch, the per-area
//! breakdown behind a toggle, and the synced folders this device lacks, each with Re-link and
//! "Path is fine", and the entries another account's sync brought in (#285). The flows behind
//! the buttons are `crate::sync_dialogs`.

use std::collections::HashSet;

use gpui::{AnyElement, App, Div, FontWeight, div, prelude::*, px};
use manifold_account::AuthStatus;
use manifold_account::copy::{Mode, relative_time};
use manifold_config::repair::Config;
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::path_links::{PathIssue, ack_path_link, path_issues};
use manifold_sync::copy::{
    FOREIGN_TIP, HELD_BACK_LABEL, HELD_BACK_TIP, area_switches, areas_on_label,
    details_toggle_label, foreign_label, memory_asks, section, status_label, status_level,
    status_tip,
};
use manifold_sync::report::{self, Area, Level};
use manifold_ui::{Button, ButtonVariant, Size, Tip, cut_text, hsla};

use super::settings::{card, icheck, irow, row};
use crate::sync::SettingsSync;
use crate::sync_dialogs as flows;
use manifold_core::clock::epoch_now_ms;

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
    Button::new(id, label).size(Size::Compact).variant(ButtonVariant::Ghost)
}

/// An accent text link (`.bug-link`): the reset and the details toggle.
fn text_link(id: impl Into<gpui::ElementId>, label: impl Into<gpui::SharedString>) -> Button {
    Button::new(id, label).variant(ButtonVariant::Link)
}

fn dot(level: Level, t: &ChromeTheme) -> Div {
    let colour = match level {
        Level::Ok => t.accent,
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
    state: &manifold_sync::manager::SyncState,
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
        .gap(px(6.0))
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

/// A row of its own content, padded as the card's rows are.
fn plain(content: impl IntoElement) -> AnyElement {
    div().px(px(14.0)).py(px(10.0)).child(content).into_any_element()
}

/// A row holding one text link: 8 px above (`.sync-toggle-row`) and under (`.bug-link`'s margin).
fn link_row(content: impl IntoElement) -> AnyElement {
    div().px(px(14.0)).py(px(8.0)).child(content).into_any_element()
}

/// Whether indexed row `id` of the Sync page is drawn now, as [`sync_section`] decides it.
pub(super) fn row_shown(id: &str, cx: &App) -> bool {
    let Some(sync) = cx.try_global::<SettingsSync>() else { return false };
    let signed_out = crate::account::state(cx).status == AuthStatus::LoggedOut;
    let s = section(&sync.state, signed_out, sync.unlock_failed);
    match id {
        "set-sync-trust" => s.trust,
        // "Sync on this device" and its area rows.
        _ => !s.sign_in,
    }
}

/// The section, or nothing without sync (no data folder, the gallery). `missing`: the window's
/// synced folders missing here, by key.
pub(super) fn sync_section(t: &ChromeTheme, missing: &HashSet<String>, cx: &App) -> Option<Div> {
    let sync = cx.try_global::<SettingsSync>()?;
    let state = &sync.state;
    let signed_out = crate::account::state(cx).status == AuthStatus::LoggedOut;
    let s = section(state, signed_out, sync.unlock_failed);
    let now = epoch_now_ms();
    let status = match sync.doing {
        Some(doing) => doing.to_owned(),
        None => status_label(state, signed_out, |at| {
            relative_time(at as i64, now as i64, crate::account::date_label)
        }),
    };
    let value = |text: String| {
        div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child(text)
    };
    let mut rows = vec![row(
        "Sync",
        Some("End-to-end encrypted, across devices."),
        Some((
            "set-sync-tip",
            "Your passphrase and recovery key never leave this device. On a new device, choose \
             Unlock to receive your settings.",
        )),
        status_value(status, sync.doing.is_none(), state, signed_out, t),
        t,
    )];
    if s.sign_in {
        let sign_in = Button::new("set-sync-signin", "Sign in")
            .size(Size::Compact)
            .variant(ButtonVariant::Primary)
            .on_press(|_, window, cx| crate::account_card::open(Mode::Login, window, cx));
        rows.push(row("Needs a Manifold account", None, None, sign_in, t));
    } else {
        let busy = sync.busy();
        let buttons = div()
            .flex()
            .justify_end()
            .flex_wrap()
            .gap(px(8.0))
            .when(s.setup, |d| {
                d.child(
                    Button::new("set-sync-setup", "Set up sync")
                        .size(Size::Compact)
                        .variant(ButtonVariant::Primary)
                        .disabled(busy)
                        .on_press(|_, window, cx| flows::setup(window, cx)),
                )
            })
            .when(s.unlock, |d| {
                d.child(
                    link("set-sync-unlock", "Unlock")
                        .disabled(busy)
                        .on_press(|_, window, cx| flows::unlock(window, cx)),
                )
            })
            .when_some(s.now, |d, label| {
                d.child(
                    Button::new("set-sync-now", label)
                        .size(Size::Compact)
                        .variant(ButtonVariant::Primary)
                        .disabled(busy)
                        .on_press(|_, window, cx| flows::sync_now(window, cx)),
                )
            })
            .when(s.disable, |d| {
                d.child(
                    link("set-sync-disable", "Disable sync")
                        .disabled(busy)
                        .on_press(|_, window, cx| flows::disable(window, cx)),
                )
            });
        rows.push(plain(buttons));
        if !state.foreign.is_empty() {
            let review = link("set-sync-foreign", "Review\u{2026}")
                .disabled(busy)
                .on_press(|_, window, cx| flows::review_foreign(window, cx));
            let line = Tip::new(
                "set-sync-foreign-tip",
                FOREIGN_TIP,
                value(foreign_label(state.foreign.len())),
            );
            let held = div().flex().items_center().justify_between().gap(px(8.0));
            rows.push(plain(held.child(line).child(review)));
        }
        if state.held_back > 0 {
            let line = Tip::new("set-sync-held-tip", HELD_BACK_TIP, value(HELD_BACK_LABEL.into()));
            rows.push(plain(line));
        }
    }
    if s.reset {
        rows.push(link_row(
            text_link("set-sync-reset", "Lost your passphrase and recovery key?")
                .disabled(sync.busy())
                .on_press(|_, window, cx| flows::reset(window, cx)),
        ));
    }
    // Settings search finds these two (#612); `row_shown` says when they are here.
    if s.trust {
        rows.push(icheck("set-sync-trust", state.trusted, flows::set_trusted).into_any_element());
    }
    if !s.sign_in {
        rows.extend(area_rows(t, cx));
        rows.extend(memory_rows(sync, t));
    }
    if s.details {
        let open = sync.details_open;
        rows.push(link_row(
            text_link("set-sync-details", details_toggle_label(open, s.trouble)).on_press(
                |_, _, cx| {
                    cx.update_global::<SettingsSync, _>(|s, _| s.details_open = !s.details_open)
                },
            ),
        ));
        if open {
            rows.push(plain(areas(sync, t)));
            if s.any_trouble {
                let ctrl = div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        link("set-sync-copy", "Copy details")
                            .on_press(|_, window, cx| flows::copy_details(window, cx)),
                    )
                    .child(
                        link("set-sync-report", "Copy details & report")
                            .on_press(|_, window, cx| flows::report_bug(window, cx)),
                    );
                rows.push(row("Did something not sync?", None, None, ctrl, t));
            }
        }
    }
    let missing = if signed_out { Vec::new() } else { issues(missing, cx) };
    if !missing.is_empty() {
        rows.push(plain(relink_list(&missing, t)));
    }
    Some(div().child(card(rows, t)))
}

/// "Sync on this device" (#395): a heading row with "All" or "7 of 8", then a switch row per
/// area, Claude logins under Claude accounts. One switched off stays off on this device only
/// (`ui.syncOff`; theme files are off until switched on, `ui.syncOn`, #943).
fn area_rows(t: &ChromeTheme, cx: &App) -> Vec<AnyElement> {
    let config = cx.try_global::<crate::config::AppConfig>().map(|c| &c.0.config);
    let off = config.map(report::off_areas).unwrap_or_default();
    let count = div()
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_dim))
        .child(areas_on_label(&off));
    let switches = area_switches(&off).into_iter().map(|s| {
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
    std::iter::once(irow("set-sync-areas", count, t)).chain(switches).collect()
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
fn areas(sync: &SettingsSync, t: &ChromeTheme) -> Div {
    let state = &sync.state;
    let rows = report::rows(state.status, state.areas.as_ref(), state.note.map(|n| n.as_str()));
    let lines = rows
        .into_iter()
        .enumerate()
        .map(|(i, r)| report_line(i, r.level, r.area.label(), r.summary, &r.details, sync, t));
    div().flex().flex_col().gap(px(6.0)).children(lines)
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
            .size(px(18.0))
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(hsla(t.border))
            .rounded_full()
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .hover(|s| s.text_color(hsla(t.text)))
            .on_click(move |_, _, cx| {
                cx.update_global::<SettingsSync, _>(|s, _| {
                    if !s.why_open.remove(&i) {
                        s.why_open.insert(i);
                    }
                })
            })
            .child("i");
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
            manifold_ui::cut_text(("set-sync-summary", i), summary)
                .flex_1()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint)),
        )
        .children(why);
    let reasons = (unfolded && !details.is_empty()).then(|| {
        div()
            .pl(px(16.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .text_size(px(tokens::UI_FONT_XS))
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
        let text = manifold_ui::cut_text(("set-sync-memory-ask", i), ask.text)
            .flex_1()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim));
        plain(div().flex().items_center().gap(px(8.0)).child(text).children(buttons))
    });
    std::iter::once(plain(said)).chain(asks).collect()
}

/// The synced folders this device lacks: Re-link picks where it is here, "Path is fine" keeps
/// quiet about it (an unplugged drive).
fn relink_list(missing: &[PathIssue], t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(tokens::UI_FONT_XS))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(t.danger))
                .child("Not on this device"),
        )
        .children(missing.iter().enumerate().map(|(i, issue)| {
            let (relink, ack) = (issue.key.clone(), issue.key.clone());
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div().flex_1().min_w(px(0.0)).child(Tip::new(
                        ("set-relink-name", i),
                        issue.path.clone(),
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(tokens::UI_FONT_SM))
                            .text_color(hsla(t.text))
                            .child(issue.name.clone()),
                    )),
                )
                .child(link(("set-relink", i), "Re-link\u{2026}").on_press(move |_, _, cx| {
                    super::saved::pick_relink(relink.clone(), cx, |_| {})
                }))
                .child(Tip::new(
                    ("set-relink-ack-tip", i),
                    "Keep this path (an external drive that is unplugged now)",
                    link(("set-relink-ack", i), "Path is fine")
                        .on_press(move |_, _, cx| edit_config(cx, |c| ack_path_link(c, &ack))),
                ))
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use manifold_config::repair::Platform;
    use manifold_config::store::ConfigFile;
    use manifold_core::settings_index::row_of;

    /// Just the area rows, on the app's config.
    struct Rows;

    impl Render for Rows {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div().children(area_rows(&ChromeTheme::GRAPHITE, cx))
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
        use manifold_sync::manager::{Held, MemoryBucket, MemoryProblem, MemoryState, memory_keys};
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
    struct StatusRow(manifold_sync::manager::SyncState);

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
        use manifold_sync::manager::{Note, SyncState};
        let synced = SyncState {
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
        };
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
}
