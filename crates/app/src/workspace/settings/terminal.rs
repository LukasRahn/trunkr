//! Settings › Terminal: the shell, scrolling, what a quit keeps running, the text and the cursor
//! ([`super::terminal_text`]), the mouse and the clipboard, and what a new terminal starts with.

use gpui::{
    AnyElement, App, Context, Div, Entity, KeyDownEvent, WeakEntity, Window, div, prelude::*, px,
};
use serde_json::{Value, json};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::link_ways::{self, LinksOpen};
use trunkr_core::settings_index::row_of;
use trunkr_core::zoom::{DEFAULT_FONT_SIZE, clamp_font_size, clamp_to_range};
use trunkr_ui::{Button, Pressed, Size, TextArea, Tip, hsla, pressable};

use super::rows::{
    Line, card, heading, icheck, irow, irow_with, label_block, off_while, seg, spot,
};
use super::{SettingsPanel, set_setting, setting, setting_value};
use crate::helpers::Program;
use crate::icons::{self, icon};
use crate::pane::menu::RIGHT_CLICK_PASTES;
use crate::workspace::Workspace;

/// The scrollback choices.
const SCROLLBACK: [(&str, u64); 4] =
    [("1k", 1_000), ("5k", 5_000), ("10k", 10_000), ("25k", 25_000)];

/// #765: "Keep agents and terminals running" when Trunkr quits (the device-local `settings.keepTerminals`).
/// Without the program that keeps them the row says so.
pub(in crate::workspace) fn keep_row(t: &ChromeTheme, cx: &App) -> AnyElement {
    use trunkr_core::keep_terminals::{self, KeepTerminals};
    const CHOICES: [(&str, KeepTerminals); 3] = [
        ("Keep", KeepTerminals::Always),
        ("End", KeepTerminals::Never),
        ("Ask", KeepTerminals::Ask),
    ];
    let now = KeepTerminals::of(crate::config::settings(cx));
    let keep = seg("set-keep-terminals", &CHOICES.map(|(l, k)| (l, k == now)), t, |i, cx| {
        set_setting(cx, keep_terminals::KEY, json!(CHOICES[i].1.id()))
    });
    let gone = Program::Terminals.not_working(cx);
    let keep = off_while(gone.is_none(), keep);
    let line = match gone {
        Some(gone) => Line::wrong_whole(gone),
        None => row_of("set-keep-terminals").desc.expect("its line").into(),
    };
    irow_with("set-keep-terminals", Some(line), keep, t)
}

/// [`keep_row`], and under it the button that ends them all, which asks first.
fn keep_terminals_rows(
    t: &ChromeTheme,
    workspace: WeakEntity<Workspace>,
    cx: &App,
) -> Vec<AnyElement> {
    let mut rows = vec![keep_row(t, cx)];
    if crate::holders::of(cx).is_some() {
        let end = Button::new("set-end-terminals-button", "End all\u{2026}")
            .size(Size::Compact)
            .on_press(move |_, window, cx| ask_end_terminals(&workspace, window, cx));
        rows.push(irow("set-end-terminals", end, t));
    }
    rows
}

/// Whether the page has "Keep agents and terminals running".
pub(in crate::workspace) fn keeps_terminals(cx: &App) -> bool {
    crate::holders::of(cx).is_some() || Program::Terminals.is_gone(cx)
}

/// The font size, with its − and +.
pub(in crate::workspace) fn font_row(t: &ChromeTheme, cx: &App) -> AnyElement {
    let font = setting_value(cx, "fontSize").and_then(Value::as_f64);
    let font = font.map_or(DEFAULT_FONT_SIZE, clamp_to_range);
    irow("set-font-size", stepper(font, t), t)
}

/// "End all agents and terminals?": each that is kept ends, those no tab shows too, after one confirm. A
/// pane whose program already ended is not among them (#837).
fn ask_end_terminals(workspace: &WeakEntity<Workspace>, window: &mut Window, cx: &mut App) {
    let Some(holders) = crate::holders::of(cx) else { return };
    let known = workspace.read_with(cx, |ws, cx| (ws.ended_leaves(), ws.agents_in_terminals(cx)));
    let (ended, agents) = known.unwrap_or_default();
    let mut running = holders.running_except(&ended);
    // A terminal an agent runs in counts as that, as the quit counts it.
    let agents = agents.min(running.terminals);
    (running.agents, running.terminals) = (running.agents + agents, running.terminals - agents);
    let body = match running.said() {
        None => "Nothing is kept running.".to_owned(),
        Some(one) if running.count() == 1 => format!("{one} ends, with what runs in it."),
        Some(all) => format!("{all} end, with what runs in them."),
    };
    let end = move |yes: bool, _: &mut Window, _: &mut App| {
        if yes {
            holders.end_all();
        }
    };
    trunkr_ui::confirm(window, cx, "End all agents and terminals?", body, "End all", "Cancel", end);
}

impl SettingsPanel {
    pub(super) fn render_terminal(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        div()
            .child(heading("Shell & rendering", true, t))
            .child(card(self.shell_rows(t, cx), t))
            .child(heading("Text & cursor", false, t))
            .child(card(self.text_rows(t, cx), t))
            .child(heading("Mouse & clipboard", false, t))
            .child(card(clipboard_rows(t, cx), t))
            .child(heading("Startup", false, t))
            .child(card(vec![self.startup_block(t, cx)], t))
    }

    /// Terminal's Text & cursor: how it looks, live; the font and its size, the zoom, the cursor.
    fn text_rows(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let per_pane = setting_value(cx, "zoomScope").and_then(Value::as_str) == Some("pane");
        let mut rows = self.terminal_text.rows(t, cx);
        let zoom =
            seg("set-zoomscope", &[("Global", !per_pane), ("Per pane", per_pane)], t, |i, cx| {
                set_setting(cx, "zoomScope", json!(if i == 0 { "global" } else { "pane" }))
            });
        // Behind the live line and the font.
        rows.splice(2..2, [font_row(t, cx), irow("set-zoom", zoom, t)]);
        rows
    }

    /// Terminal's Shell & rendering: the shell, the scrollback and the wheel in full-screen apps.
    fn shell_rows(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let lines = setting_value(cx, "scrollback").and_then(Value::as_u64).unwrap_or(10_000);
        let page = setting_value(cx, "fullscreenWheel").and_then(Value::as_str) == Some("page");
        let mut rows = vec![
            irow("set-shell", div().w(px(220.0)).child(self.shell.clone()), t),
            irow(
                "set-scrollback",
                seg("set-scrollback", &SCROLLBACK.map(|(l, n)| (l, lines == n)), t, |i, cx| {
                    set_setting(cx, "scrollback", json!(SCROLLBACK[i].1))
                }),
                t,
            ),
            irow(
                "set-wheel",
                seg("set-wheel", &[("Line by line", !page), ("Page by page", page)], t, |i, cx| {
                    set_setting(
                        cx,
                        "fullscreenWheel",
                        json!(if i == 0 { "arrows" } else { "page" }),
                    )
                }),
                t,
            ),
        ];
        // #765: whether a quit keeps the terminals running, in a run with holders (the flag on, the
        // folder this run's), or that it cannot: the holder beside the app is gone.
        if keeps_terminals(cx) {
            let keep = keep_terminals_rows(t, self.workspace.clone(), cx);
            rows.splice(2..2, keep);
        }
        rows
    }

    /// Terminal's Startup: the command typed into every new local terminal, and its presets.
    fn startup_block(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let mut chips = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(tokens::SPACE_SM))
            .mt(px(tokens::SPACE_MD))
            .text_size(px(tokens::UI_FONT_SM))
            .child(div().text_color(hsla(t.text_dim)).child("Presets"));
        for (i, command) in ["", "claude", "codex"].into_iter().enumerate() {
            let chip = div()
                .id(("set-startcmd", i))
                .px(px(tokens::SPACE_SM))
                .py(px(tokens::SPACE_XS))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .bg(hsla(t.bg_active))
                .text_color(hsla(t.text_dim))
                .hover(|s| s.text_color(hsla(t.text)).bg(hsla(t.button_hover())))
                .child(if command.is_empty() { "none" } else { command });
            let set = cx.listener(move |this, _, _, cx| this.set_start_command(command, cx));
            chips = chips.child(pressable(("set-startcmd", i), chip, tokens::RADIUS_XS, set));
        }
        // Claude Code's permission mode, while a line starts it (#681).
        let text = self.start_command.read(cx).text(cx);
        if let Some(mode) = trunkr_core::permission_mode::mode_of(&text) {
            let now = mode.to_owned();
            let chip = div()
                .id("set-startcmd-mode")
                .debug_selector(|| "set-startcmd-mode".into())
                .relative()
                .child(trunkr_ui::menu_anchor(trunkr_ui::Align::Left))
                .max_w(px(260.0))
                .whitespace_nowrap()
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_XS))
                .px(px(tokens::SPACE_SM))
                .py(px(tokens::SPACE_XS))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .bg(hsla(t.bg_active))
                .text_color(hsla(if mode.is_empty() { t.text_dim } else { t.text }))
                .hover(|s| s.bg(hsla(t.button_hover())))
                .child(div().text_color(hsla(t.text_dim)).child("Mode"))
                .child(trunkr_ui::cut_text(
                    (gpui::ElementId::from("set-startcmd-mode"), "value"),
                    trunkr_core::permission_mode::label(mode).to_owned(),
                ))
                .child(icons::icon(icons::CHEVRON, tokens::ICON).text_color(hsla(t.text_dim)));
            let pick = cx.listener(move |_, _: &Pressed, window, cx| {
                let (this, at) = (cx.weak_entity(), window.mouse_position());
                crate::wizard::permission_menu(&now, at, window, cx, move |mode, window, cx| {
                    let _ = this.update(cx, |p, cx| p.pick_mode(mode, window, cx));
                });
            });
            let chip = pressable("set-startcmd-mode", chip, tokens::RADIUS_XS, pick);
            chips = chips.child(Tip::new(
                "set-startcmd-mode-tip",
                "Claude Code's permission mode",
                chip,
            ));
        }
        let area = div()
            .mt(px(tokens::SPACE_MD))
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                let k = &e.keystroke;
                if k.key == "enter" && (k.modifiers.control || k.modifiers.platform) {
                    cx.stop_propagation();
                    this.commit_start_command(cx);
                }
            }))
            .child(self.start_command.clone());
        let r = row_of("set-startcmd");
        let block = div()
            .px(px(tokens::SPACE_LG))
            .py(px(tokens::SPACE_MD))
            .child(label_block(r.label, r.desc, r.tip.map(|tip| (r.id, tip)), t))
            .child(area)
            .child(chips);
        spot(r.id, block)
    }

    pub(super) fn set_start_command(&mut self, command: &str, cx: &mut Context<Self>) {
        save_start_command(&self.start_command, command, cx);
    }

    /// Mode `mode` picked for Run on open's `claude` line (#681): saved at once. Through the
    /// field, not the panel: a pick without the warning saves while the panel updates. A pick
    /// never confirms on its own (#742): only a command confirmed here before, or typed here,
    /// stays confirmed; a synced one still waits for its card, which shows all of it.
    pub(super) fn pick_mode(&mut self, mode: &str, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.start_command.clone();
        let text = area.read(cx).text(cx).to_string();
        let keep = crate::config::confirmed(cx, &text)
            || trunkr_core::confirmed_commands::edited(&self.shown_start, &text);
        let this = cx.weak_entity();
        crate::wizard::pick_permission_mode(&text, mode, window, cx, move |next, _, cx| {
            if keep {
                return save_start_command(&area, &next, cx);
            }
            area.update(cx, |area, cx| area.set_text(&next, cx));
            set_setting(cx, "startCommand", json!(next));
            // What the field shows now was not typed: closing the panel confirms nothing. Later:
            // without the warning, the pick runs while the panel is being updated.
            let shown = area.read(cx).text(cx).to_string();
            cx.defer(move |cx| {
                let _ = this.update(cx, |panel, _| panel.shown_start = shown);
            });
        });
    }

    /// Run on open is saved by Ctrl+Enter, a preset, or when the panel or the app closes. Only what
    /// was typed here is, and counts as confirmed (#500): a synced command the field merely shows
    /// does not, and one that came in since stays.
    pub(in crate::workspace) fn commit_start_command(&mut self, cx: &mut Context<Self>) {
        let typed = self.start_command.read(cx).text(cx).to_string();
        if typed == self.shown_start {
            return;
        }
        if !same_lines(saved_start_command(cx), &typed) {
            set_setting(cx, "startCommand", json!(typed));
        }
        crate::config::confirm_typed(cx, &self.shown_start, &typed);
        self.shown_start = typed;
    }

    /// Run on open after a save: a command that came in, from a sync say, shows in the field while
    /// nothing is typed there.
    pub(super) fn follow_start_command(&mut self, cx: &mut Context<Self>) {
        let saved = saved_start_command(cx).to_owned();
        let shown = self.start_command.read(cx).text(cx).to_string();
        if same_lines(&saved, &shown) {
            // Saved by a preset or a pick, which confirm it themselves: nothing typed is left. One
            // that only came in the same waits for its commit.
            if crate::config::confirmed(cx, &saved) {
                self.shown_start = shown;
            }
        } else if shown == self.shown_start {
            self.start_command.update(cx, |area, cx| area.set_text(&saved, cx));
            self.shown_start = self.start_command.read(cx).text(cx).to_string();
        }
    }
}

fn saved_start_command(cx: &App) -> &str {
    setting_value(cx, "startCommand").and_then(Value::as_str).unwrap_or_default()
}

/// Whether a field that shows `saved` holds `text`: it has any line break as its own.
fn same_lines(saved: &str, text: &str) -> bool {
    saved.replace("\r\n", "\n").replace('\r', "\n") == text
}

/// Run on open set to `command` in `area` and the config, confirmed as typed here (#500).
fn save_start_command(area: &Entity<TextArea>, command: &str, cx: &mut App) {
    area.update(cx, |area, cx| area.set_text(command, cx));
    set_setting(cx, "startCommand", json!(command));
    crate::config::confirm_commands(cx, [command]);
}

/// Terminal's Mouse & clipboard: where a link opens, what a right-click does, auto-copy, and the
/// question before a multi-line paste.
fn clipboard_rows(t: &ChromeTheme, cx: &App) -> Vec<AnyElement> {
    let open = LinksOpen::of(setting_value(cx, link_ways::KEY));
    let links = LinksOpen::ALL.map(|(way, name)| (name, way == open));
    let links = seg("set-links-seg", &links, t, |i, cx| {
        let all = LinksOpen::ALL[i].0.into_setting(setting_value(cx, link_ways::KEY));
        set_setting(cx, link_ways::KEY, all);
    });
    let pastes = icheck("set-right-click", setting(cx, RIGHT_CLICK_PASTES, false), |on, _, cx| {
        set_setting(cx, RIGHT_CLICK_PASTES, json!(on))
    });
    vec![
        irow("set-links", links, t),
        pastes.into_any_element(),
        icheck("set-autocopy", setting(cx, "autoCopyPaste", true), |on, _, cx| {
            set_setting(cx, "autoCopyPaste", json!(on))
        })
        .into_any_element(),
        icheck("set-warn-multiline", setting(cx, "warnMultilinePaste", true), |on, _, cx| {
            set_setting(cx, "warnMultilinePaste", json!(on))
        })
        .into_any_element(),
    ]
}

/// The font size's − value +.
fn stepper(size: f64, t: &ChromeTheme) -> Div {
    let button = |id: &'static str, sign: &'static [u8], delta: f64| {
        let step = div()
            .id(id)
            .w(px(28.0))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .hover(|s| s.bg(hsla(t.hover_on(t.bg_elev))))
            .child(icon(sign, 14.0).text_color(hsla(t.text_dim)));
        pressable(id, step, tokens::CTL_RADIUS_SM, move |_, _, cx| {
            let next = clamp_font_size(size, delta);
            set_setting(cx, "fontSize", json!(next));
        })
    };
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .h(px(tokens::CTL_H_SM))
                .bg(hsla(t.button()))
                .rounded(trunkr_ui::rpx(tokens::CTL_RADIUS_SM))
                .overflow_hidden()
                .child(button("set-fontsize-dec", icons::MINUS, -1.0))
                .child(
                    div()
                        .w(px(44.0))
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(tokens::CTL_FONT_SM))
                        .child(format!("{size}")),
                )
                .child(button("set-fontsize-inc", icons::PLUS, 1.0)),
        )
        .child(div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child("px"))
}
