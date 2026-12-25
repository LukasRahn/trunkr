//! Settings › Terminal: the shell, the font, scrolling, what a quit keeps running, the clipboard and
//! what a new terminal starts with.

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, KeyDownEvent, MouseButton, MouseDownEvent,
    WeakEntity, Window, div, prelude::*, px,
};
use serde_json::{Value, json};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::settings_index::row_of;
use trunkr_core::zoom::{DEFAULT_FONT_SIZE, clamp_font_size, clamp_to_range};
use trunkr_ui::{Button, Size, TextArea, Tip, hsla};

use super::rows::{card, eyebrow, icheck, irow, label_block, seg, spot};
use super::{SettingsPanel, set_setting, setting, setting_value};
use crate::workspace::Workspace;

/// The scrollback choices.
const SCROLLBACK: [(&str, u64); 4] =
    [("1k", 1_000), ("5k", 5_000), ("10k", 10_000), ("25k", 25_000)];

/// #765: "Keep terminals running" (Ask, Always, Never: the device-local `settings.keepTerminals`)
/// and "End all terminals", which asks first.
fn keep_terminal_rows(
    t: &ChromeTheme,
    workspace: WeakEntity<Workspace>,
    cx: &App,
) -> [AnyElement; 2] {
    use trunkr_core::keep_terminals::{self, KeepTerminals};
    const CHOICES: [KeepTerminals; 3] =
        [KeepTerminals::Ask, KeepTerminals::Always, KeepTerminals::Never];
    let now = KeepTerminals::of(crate::config::settings(cx));
    let labels = ["Ask", "Always", "Never"];
    let picks: Vec<(&str, bool)> =
        labels.iter().zip(CHOICES).map(|(l, k)| (*l, k == now)).collect();
    let keep = seg("set-keep-terminals", &picks, t, |i, cx| {
        set_setting(cx, keep_terminals::KEY, json!(CHOICES[i].id()))
    });
    let end = Button::new("set-end-terminals-button", "End all\u{2026}")
        .size(Size::Compact)
        .on_press(move |_, window, cx| ask_end_terminals(&workspace, window, cx));
    [irow("set-keep-terminals", keep, t), irow("set-end-terminals", end, t)]
}

/// "End all terminals?": every kept terminal ends, those no tab shows too, after one confirm. A
/// pane whose program already ended is not among them (#837).
fn ask_end_terminals(workspace: &WeakEntity<Workspace>, window: &mut Window, cx: &mut App) {
    let Some(holders) = crate::holders::of(cx) else { return };
    let ended = workspace.read_with(cx, |ws, _| ws.ended_leaves()).unwrap_or_default();
    let body = match holders.running_except(&ended) {
        0 => "No terminal is kept running.".to_owned(),
        1 => "1 terminal ends, with what runs in it.".to_owned(),
        n => format!("{n} terminals end, with what runs in them."),
    };
    let end = move |yes: bool, _: &mut Window, _: &mut App| {
        if yes {
            holders.end_all();
        }
    };
    trunkr_ui::confirm(window, cx, "End all terminals?", body, "End all", "Cancel", end);
}

impl SettingsPanel {
    pub(super) fn render_terminal(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        div()
            .child(eyebrow("Shell & rendering", true, t))
            .child(card(self.shell_rows(t, cx), t))
            .child(eyebrow("Clipboard", false, t))
            .child(card(clipboard_rows(cx), t))
            .child(eyebrow("Startup", false, t))
            .child(card(vec![self.startup_block(t, cx)], t))
    }

    /// Terminal's Shell & rendering: the shell, the font size, the zoom, the scrollback and the
    /// wheel in full-screen apps.
    fn shell_rows(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let font = setting_value(cx, "fontSize").and_then(Value::as_f64);
        let font = font.map_or(DEFAULT_FONT_SIZE, clamp_to_range);
        let per_pane = setting_value(cx, "zoomScope").and_then(Value::as_str) == Some("pane");
        let lines = setting_value(cx, "scrollback").and_then(Value::as_u64).unwrap_or(10_000);
        let page = setting_value(cx, "fullscreenWheel").and_then(Value::as_str) == Some("page");
        let mut rows = vec![
            irow("set-shell", div().w(px(220.0)).child(self.shell.clone()), t),
            irow("set-font-size", stepper(font, t), t),
            irow(
                "set-zoom",
                seg(
                    "set-zoomscope",
                    &[("Global", !per_pane), ("Per pane", per_pane)],
                    t,
                    |i, cx| {
                        set_setting(cx, "zoomScope", json!(if i == 0 { "global" } else { "pane" }))
                    },
                ),
                t,
            ),
            irow(
                "set-scrollback",
                seg("set-scrollback", &SCROLLBACK.map(|(l, n)| (l, lines == n)), t, |i, cx| {
                    set_setting(cx, "scrollback", json!(SCROLLBACK[i].1))
                }),
                t,
            ),
            irow(
                "set-wheel",
                seg("set-wheel", &[("Arrow keys", !page), ("Page Up/Down", page)], t, |i, cx| {
                    set_setting(
                        cx,
                        "fullscreenWheel",
                        json!(if i == 0 { "arrows" } else { "page" }),
                    )
                }),
                t,
            ),
        ];
        // #765: whether a quit keeps the terminals running, and the way to end them all: in a
        // run with holders (the flag on, the folder this run's, the holder beside the app).
        if crate::holders::of(cx).is_some() {
            rows.splice(4..4, keep_terminal_rows(t, self.workspace.clone(), cx));
        }
        rows
    }

    /// Terminal's Startup: the command typed into every new local terminal, and its presets.
    fn startup_block(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let mut chips = div().flex().items_center().gap(px(6.0)).mt(px(8.0)).child(
            div()
                .mr(px(2.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child("Presets"),
        );
        for (i, command) in ["", "claude", "codex"].into_iter().enumerate() {
            chips = chips.child(
                div()
                    .id(("set-startcmd", i))
                    .px(px(tokens::SPACE_SM))
                    .py(px(tokens::SPACE_XS))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                    .cursor_pointer()
                    .text_size(px(tokens::UI_FONT_XS))
                    .bg(hsla(t.bg_active))
                    .text_color(hsla(t.text_dim))
                    .hover(|s| s.text_color(hsla(t.text)).bg(hsla(t.button_hover())))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_start_command(command, cx)
                    }))
                    .child(if command.is_empty() { "none" } else { command }),
            );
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
                .ml(px(8.0))
                .max_w(px(260.0))
                .whitespace_nowrap()
                .flex()
                .items_center()
                .gap(px(5.0))
                .px(px(tokens::SPACE_SM))
                .py(px(tokens::SPACE_XS))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .cursor_pointer()
                .text_size(px(tokens::UI_FONT_XS))
                .bg(hsla(t.bg_active))
                .text_color(hsla(if mode.is_empty() { t.text_dim } else { t.text }))
                .hover(|s| s.bg(hsla(t.button_hover())))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_, e: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let this = cx.weak_entity();
                        crate::wizard::permission_menu(&now, e.position, window, cx, {
                            move |mode, window, cx| {
                                let _ = this.update(cx, |p, cx| p.pick_mode(mode, window, cx));
                            }
                        });
                    }),
                )
                .child(div().text_color(hsla(t.text_faint)).child("Mode"))
                .child(trunkr_ui::cut_text(
                    (gpui::ElementId::from("set-startcmd-mode"), "value"),
                    trunkr_core::permission_mode::label(mode).to_owned(),
                ))
                .child(div().text_color(hsla(t.text_faint)).child("\u{25be}"));
            chips = chips.child(Tip::new(
                "set-startcmd-mode-tip",
                "Claude Code's permission mode",
                chip,
            ));
        }
        let area = div()
            .mt(px(10.0))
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
            .px(px(14.0))
            .py(px(12.0))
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

    /// Run on open is saved by Ctrl+Enter, a preset, or when the panel closes. Only what was
    /// typed here counts as confirmed (#500): a synced command the field merely shows does not.
    pub(super) fn commit_start_command(&mut self, cx: &mut Context<Self>) {
        let typed = self.start_command.read(cx).text(cx).to_string();
        let saved = setting_value(cx, "startCommand").and_then(Value::as_str).unwrap_or_default();
        if typed != saved {
            set_setting(cx, "startCommand", json!(typed));
        }
        crate::config::confirm_typed(cx, &self.shown_start, &typed);
    }
}

/// Run on open set to `command` in `area` and the config, confirmed as typed here (#500).
fn save_start_command(area: &Entity<TextArea>, command: &str, cx: &mut App) {
    area.update(cx, |area, cx| area.set_text(command, cx));
    set_setting(cx, "startCommand", json!(command));
    crate::config::confirm_commands(cx, [command]);
}

/// Terminal's Clipboard: auto-copy, and the question before a multi-line paste.
fn clipboard_rows(cx: &App) -> Vec<AnyElement> {
    vec![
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
    let button = |id: &'static str, glyph: &'static str, delta: f64| {
        div()
            .id(id)
            .w(px(28.0))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_size(px(15.0))
            .text_color(hsla(t.text_dim))
            .hover(|s| s.bg(hsla(t.hover_on(t.bg_elev))).text_color(hsla(t.text)))
            .on_click(move |_, _, cx| {
                let next = clamp_font_size(size, delta);
                set_setting(cx, "fontSize", json!(next));
            })
            .child(glyph)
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
                .child(button("set-fontsize-dec", "\u{2212}", -1.0))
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
                .child(button("set-fontsize-inc", "+", 1.0)),
        )
        .child(div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint)).child("px"))
}
