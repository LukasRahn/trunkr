//! Settings › Keyboard: the panes' modifier, every action's shortcut with its recorder, and the way
//! back.

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, FontWeight, KeyDownEvent, Window, div, prelude::*,
    px,
};
use serde_json::{Map, Value, json};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::keybindings::{
    Action as KeyAction, Group, PaneModifier, Refusal, ResolvedBindings, Verdict, Warning,
    actions_for, chord_from_key, chord_tokens, default_pane_modifier, pane_modifier_options,
    record_verdict, reset_binding, set_binding,
};
use trunkr_core::settings_index::row_of;
use trunkr_ui::{Button, ButtonVariant, Size, Tip, confirm, hsla, info_tip, toast_refused};

use super::rows::{card, icheck, irow, seg, spot};
use super::{SettingsPanel, config_of, set_setting, setting, setting_value};
use crate::workspace::chord_hud;

pub(super) const MAC: bool = cfg!(target_os = "macos");

impl SettingsPanel {
    pub(super) fn render_keys(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        // One this platform does not offer (Cmd from a Mac's config) reads as Alt, as its chords do.
        let pane = setting_value(cx, "paneModifier").and_then(Value::as_str);
        let pane = match pane.and_then(PaneModifier::from_config) {
            Some(m) if pane_modifier_options(MAC).contains(&m) => m,
            Some(_) => PaneModifier::Alt,
            None => default_pane_modifier(MAC),
        };
        let options: Vec<(&'static str, bool)> = pane_modifier_options(MAC)
            .iter()
            .map(|m| (pane_modifier_label(*m), *m == pane))
            .collect();
        let modifier = irow(
            "set-panemod",
            seg("set-panemod", &options, t, |i, cx| {
                if let Some(m) = pane_modifier_options(MAC).get(i) {
                    set_setting(cx, "paneModifier", json!(pane_modifier_id(*m)));
                }
            }),
            t,
        );
        let bindings = crate::resolved_bindings(config_of(cx));
        let mut list = div().flex().flex_col().gap(px(6.0)).px(px(14.0)).py(px(12.0));
        let mut group = None;
        for def in actions_for(MAC, crate::global_key::SUPPORTED) {
            if group != Some(def.group) {
                group = Some(def.group);
                let title = if def.group == Group::App { "App" } else { "Panes" };
                list = list.child(
                    div()
                        .pt(px(tokens::SPACE_XS))
                        .text_size(px(tokens::UI_FONT_XS))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(t.text_faint))
                        .child(title),
                );
            }
            list = list.child(spot(def.id, self.key_row(def.action, &bindings, t, cx)));
        }
        list = list.child(way_back_row(t));
        let reset = row_of("set-keys-reset");
        let reset_all = Button::new("set-keys-reset", reset.label)
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .on_press(|_, _, cx| {
                edit_settings(cx, |s| {
                    s.shift_remove("keybindings");
                })
            });
        // Centred between the lines above and below like every row's control (`.st-keys-foot`
        // has 4 px over 12 px, which left the button hugging the list's line).
        let foot = div()
            .debug_selector(|| "keys-foot".into())
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(14.0))
            .py(px(12.0))
            .child(div().debug_selector(|| "keys-reset".into()).child(reset_all))
            .children(reset.tip.map(|tip| info_tip("set-keys-info", tip)));
        let foot = spot(reset.id, foot);
        let hints = icheck("set-chord-hints", setting(cx, "chordHints", true), |on, _, cx| {
            set_setting(cx, "chordHints", json!(on))
        });
        let rows = vec![modifier, list.into_any_element(), foot, hints.into_any_element()];
        let note = match pane {
            PaneModifier::CtrlShift => Some("This modifier has no swap shortcut."),
            PaneModifier::Cmd => {
                Some("Cmd+W stays \u{201c}close tab\u{201d}, so closing a pane is Cmd+Shift+W.")
            }
            PaneModifier::Alt => None,
        };
        let note = note.map(|note| {
            div()
                .mt(px(8.0))
                .mx(px(2.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(note)
        });
        div().child(card(rows, t)).children(note)
    }

    /// An action's name, its chord as key caps (a click records a new one), and ↺ while it is not
    /// the default.
    fn key_row(
        &self,
        action: KeyAction,
        bindings: &ResolvedBindings,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let i = action as usize;
        let recording = self.recording == Some(action);
        let overridden = bindings.is_override(action);
        let caps = match bindings.chord(action) {
            _ if recording => {
                div().italic().text_color(hsla(t.text_dim)).child("Press keys\u{2026}")
            }
            Some(chord) => chord_tokens(chord).into_iter().enumerate().fold(
                div().flex().items_center().gap(px(4.0)),
                |d, (n, token)| {
                    d.when(n > 0, |d| d.child(div().text_color(hsla(t.text_faint)).child("+")))
                        .child(key_cap(token, overridden, t))
                },
            ),
            None => div().text_color(hsla(t.text_faint)).child("\u{2014}"),
        };
        let cell = div()
            .id(("set-key", i))
            .flex()
            .justify_end()
            .min_w(px(120.0))
            .px(px(4.0))
            .py(px(2.0))
            .rounded(trunkr_ui::rpx(4.0))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_SM))
            .hover(|s| s.bg(hsla(t.hover_on(t.bg_elev))))
            .when(recording, |d| d.border_1().border_color(hsla(t.ring())))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.recording = Some(action);
                // The keys come to the card itself, past every field's own keys.
                window.focus(&this.focus, cx);
                cx.notify();
            }))
            .child(caps);
        let cell = Tip::new(("set-key-tip", i), "Click to change", cell);
        let reset = div()
            .id(("set-key-reset", i))
            .w(px(22.0))
            .flex()
            .justify_center()
            .cursor_pointer()
            .text_color(hsla(t.text_faint))
            .hover(|s| s.text_color(hsla(t.text)))
            .when(!overridden, |d| d.invisible())
            .on_click(move |_, _, cx| edit_settings(cx, |s| reset_binding(s, action)))
            .child("\u{21ba}");
        let reset = Tip::new(("set-key-reset-tip", i), "Reset to default", reset);
        let refused = match action {
            KeyAction::BringToFront => crate::global_key::refused(cx),
            _ => None,
        };
        div()
            .flex()
            .items_center()
            .gap(px(18.0))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text))
                    .child(action.def().name)
                    .children((action == KeyAction::BringToFront).then(|| {
                        info_tip(
                            ("set-key-info", i),
                            "Works from any app. Pressed while Trunkr is in front, it \
                             minimizes it.",
                        )
                    }))
                    .children(refused.map(|why| {
                        div()
                            .debug_selector(|| "set-key-refused".into())
                            .text_size(px(tokens::UI_FONT_XS))
                            .text_color(hsla(t.warning))
                            .child(why.says())
                    })),
            )
            .child(cell)
            .child(reset)
            .into_any_element()
    }

    /// A key press while a row records: Escape cancels, Backspace unbinds, anything else is the new
    /// chord, as `record_verdict` judges it.
    pub(super) fn record_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(action) = self.recording else { return };
        cx.stop_propagation();
        let k = &e.keystroke;
        let m = &k.modifiers;
        let plain = !(m.control || m.alt || m.shift || m.platform);
        if plain && k.key == "escape" {
            self.recording = None;
            cx.notify();
            return;
        }
        if plain && (k.key == "backspace" || k.key == "delete") {
            self.recording = None;
            edit_settings(cx, |s| set_binding(s, action, None));
            return;
        }
        // Shift as the window has it: gpui folds it into a digit's or punctuation's character.
        let shift = chord_hud::mods_of(m, window).shift;
        let Some(chord) = chord_from_key(&k.key, m.control, m.alt, shift, m.platform, MAC) else {
            return; // a modifier alone: wait for the key
        };
        let bindings = crate::resolved_bindings(config_of(cx));
        match record_verdict(&chord, action, &bindings, MAC) {
            Verdict::Same => self.recording = None,
            // The row keeps recording, for another try.
            Verdict::Refuse(why) => toast_refused(window, cx, refusal_text(why, &chord)),
            Verdict::Ok => {
                self.recording = None;
                edit_settings(cx, |s| set_binding(s, action, Some(&chord)));
            }
            Verdict::Conflict(holder) => {
                self.recording = None;
                let body = format!("{chord} is {}. Use it here instead?", holder.def().name);
                confirm(
                    window,
                    cx,
                    "Already used",
                    body,
                    "Use here",
                    "Cancel",
                    move |ok, _, cx| {
                        if ok {
                            edit_settings(cx, |s| {
                                set_binding(s, holder, None);
                                set_binding(s, action, Some(&chord));
                            });
                        }
                    },
                );
            }
            Verdict::Warn(warning) => {
                self.recording = None;
                let body = warning_text(warning, &chord);
                confirm(window, cx, "Bind anyway?", body, "Bind", "Cancel", move |ok, _, cx| {
                    if ok {
                        edit_settings(cx, |s| set_binding(s, action, Some(&chord)));
                    }
                });
            }
        }
        cx.notify();
    }
}

fn pane_modifier_label(m: PaneModifier) -> &'static str {
    match m {
        PaneModifier::Alt => "Alt",
        PaneModifier::Cmd => "Cmd",
        PaneModifier::CtrlShift => "Ctrl+Shift",
    }
}

fn pane_modifier_id(m: PaneModifier) -> &'static str {
    match m {
        PaneModifier::Alt => "alt",
        PaneModifier::Cmd => "cmd",
        PaneModifier::CtrlShift => "ctrl-shift",
    }
}

/// The way back to Graphite (#815): the key list's last line, fixed, its caps never clicked.
fn way_back_row(t: &ChromeTheme) -> AnyElement {
    let chord = trunkr_core::keybindings::way_back_chord(MAC);
    let caps = chord_tokens(chord).into_iter().enumerate().fold(
        div().flex().items_center().gap(px(4.0)),
        |d, (n, token)| {
            d.when(n > 0, |d| d.child(div().text_color(hsla(t.text_faint)).child("+")))
                .child(key_cap(token, false, t))
        },
    );
    let name = div().flex_1().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text));
    let tip = "Graphite, from any theme. Fixed.";
    let caps = div().id("set-key-way-back").px(px(4.0)).child(caps);
    div()
        .debug_selector(|| "set-key-way-back".into())
        .flex()
        .items_center()
        .gap(px(18.0))
        .child(name.child("Back to default"))
        .child(Tip::new("set-key-way-back-tip", tip, caps))
        .child(div().w(px(22.0)))
        .into_any_element()
}

/// Why a chord is refused, shown as a toast.
fn refusal_text(why: Refusal, chord: &str) -> String {
    match why {
        Refusal::WinKey => "The Windows key belongs to the system.".into(),
        Refusal::Malformed => format!("{chord} is not a chord Trunkr can store."),
        Refusal::NeedsModifier if MAC => "Needs a modifier (Ctrl, Alt or Cmd), or an F-key.".into(),
        Refusal::NeedsModifier => "Needs a modifier (Ctrl or Alt), or an F-key.".into(),
        Refusal::System => format!("{chord} belongs to the system; Trunkr never sees it."),
        Refusal::Zoom => format!("{chord} is zoom, which cannot be changed."),
        Refusal::WayBack => format!("{chord} is Back to default, which cannot be changed."),
    }
}

/// The warnings, which ask before binding.
fn warning_text(warning: Warning, chord: &str) -> String {
    match warning {
        Warning::AltGr => "Ctrl+Alt is AltGr on many keyboards, which types characters like @ \
            and {. Bind it anyway?"
            .into(),
        Warning::ControlCode => format!(
            "{chord} is a control code every terminal program reads (Ctrl+C stops a program). \
             Bind it anyway? The shell will never see it again."
        ),
    }
}

/// A change to `settings`, saved at once.
fn edit_settings(cx: &mut App, edit: impl FnOnce(&mut Map<String, Value>)) {
    crate::config::update(cx, |c| {
        let mut next = c.clone();
        if let Some(settings) = next.get_mut("settings").and_then(Value::as_object_mut) {
            edit(settings);
        }
        next
    });
}

/// A key of a chord (`kbd`); a rebound one has a brighter line.
fn key_cap(token: &str, overridden: bool, t: &ChromeTheme) -> Div {
    div()
        .px(px(6.0))
        .py(px(1.0))
        .rounded(trunkr_ui::rpx(4.0))
        .bg(hsla(t.bg_active))
        .border_1()
        .border_color(hsla(if overridden { t.ring() } else { t.border }))
        .font_family(trunkr_ui::mono_font())
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text))
        .child(token.to_owned())
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn the_editor_refuses_what_the_system_keeps_and_says_why() {
        let bindings = crate::resolved_bindings(None);
        let chord = if MAC { "Cmd+Q" } else { "Alt+F4" };
        let verdict = record_verdict(chord, KeyAction::NewTab, &bindings, MAC);
        assert_eq!(verdict, Verdict::Refuse(Refusal::System));
        assert_eq!(
            refusal_text(Refusal::System, chord),
            format!("{chord} belongs to the system; Trunkr never sees it.")
        );
        // #675: only the modifiers this platform has.
        let plain = record_verdict("K", KeyAction::NewTab, &bindings, MAC);
        assert_eq!(plain, Verdict::Refuse(Refusal::NeedsModifier));
        let said = refusal_text(Refusal::NeedsModifier, "K");
        assert!(said.contains("Ctrl") && said.contains("Alt"), "{said}");
        assert_eq!(said.contains("Cmd"), MAC, "{said}");
        let ctrl_q = "Ctrl+Q";
        assert_eq!(
            record_verdict(ctrl_q, KeyAction::NewTab, &bindings, false),
            Verdict::Warn(Warning::ControlCode)
        );
    }

    #[test]
    fn a_recorded_chord_and_its_reset_land_in_the_settings() {
        let mut settings = Map::new();
        set_binding(&mut settings, KeyAction::NewTab, Some("Alt+N"));
        assert_eq!(settings["keybindings"], json!({"new-tab": "Alt+N"}));
        reset_binding(&mut settings, KeyAction::NewTab);
        assert_eq!(settings.get("keybindings"), None);
    }
}
