//! Settings › Keyboard: the panes' modifier, every action's shortcut with its recorder, and the way
//! back.

use gpui::{AnyElement, App, ClickEvent, Context, Div, KeyDownEvent, Window, div, prelude::*, px};
use serde_json::{Map, Value, json};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::keybindings::{
    Action as KeyAction, Group, PaneModifier, Refusal, ResolvedBindings, Verdict, Warning,
    actions_for, chord_from_key, chord_tokens, default_pane_modifier, pane_modifier_options,
    record_verdict, reset_binding, set_binding,
};
use trunkr_core::settings_index::row_of;
use trunkr_ui::{
    Button, ButtonVariant, IconButton, IconKind, Size, Tip, agree, flash_result, hsla, info_tip,
};

use super::rows::{card, heading, icheck, irow, note_row, seg, spot};
use super::{SettingsPanel, config_of, set_setting, setting, setting_value};
use crate::icons;
use crate::workspace::{Message, Workspace, chord_hud, say};

/// A shortcut's row.
const KEY_ROW_H: f32 = 40.0;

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
        let hints = icheck("set-chord-hints", setting(cx, "chordHints", true), |on, _, cx| {
            set_setting(cx, "chordHints", json!(on))
        });
        let mut general = vec![modifier];
        general.extend(match pane {
            PaneModifier::CtrlShift => {
                Some(note_row("With this one, swapping panes has no keys.", t))
            }
            PaneModifier::Cmd => {
                Some(note_row("Cmd+W still closes the tab: Cmd+Shift+W closes a pane.", t))
            }
            PaneModifier::Alt => None,
        });
        general.push(hints.into_any_element());
        let bindings = crate::resolved_bindings(config_of(cx));
        let mut page = div().child(card(general, t));
        for (title, group) in [("Panes", Group::Pane), ("App", Group::App)] {
            let actions =
                actions_for(MAC, crate::global_key::SUPPORTED).filter(|def| def.group == group);
            let mut rows: Vec<AnyElement> = actions
                .map(|def| spot(def.id, self.key_row(def.action, &bindings, t, cx)))
                .collect();
            if group == Group::App {
                rows.push(way_back_row(t));
            }
            page = page.child(heading(title, false, t)).child(card(rows, t));
        }
        if !has_own_chords(cx) {
            return page;
        }
        let reset = row_of("set-keys-reset");
        let reset_all = Button::new("set-keys-reset", reset.label)
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .on_press(|_, window, cx| reset_chords(window, cx));
        let foot = div()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .mt(px(tokens::SPACE_LG))
            .child(reset_all)
            .children(reset.tip.map(|tip| info_tip("set-keys-info", tip)));
        page.child(spot(reset.id, foot))
    }

    /// An action's name, its shortcut as key caps (a click records a new one), and the way back while
    /// it is not the default.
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
            Some(chord) => key_caps(chord, overridden, t),
            None => div().text_color(hsla(t.text_faint)).child("\u{2014}"),
        };
        let cell = div()
            .id(("set-key", i))
            .flex()
            .justify_end()
            .min_w(px(120.0))
            .px(px(tokens::SPACE_SM))
            .py(px(tokens::SPACE_XS))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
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
        let back = overridden.then(|| {
            let back = IconButton::svg(("set-key-reset", i), IconKind::Close, icons::DISCARD)
                .on_press(move |_, _, cx| edit_settings(cx, |s| reset_binding(s, action)));
            Tip::new(("set-key-reset-tip", i), "Reset to default", back)
        });
        let refused = match action {
            KeyAction::BringToFront => crate::global_key::refused(cx),
            _ => None,
        };
        key_line(t)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_XS))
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
                            .text_size(px(tokens::UI_FONT_SM))
                            .text_color(hsla(t.warning))
                            .child(why.says())
                    })),
            )
            .child(cell)
            .child(back_slot().children(back))
            .into_any_element()
    }

    /// A key press while a row records: Escape cancels, Backspace unbinds, anything else is the new
    /// shortcut, as `record_verdict` judges it.
    pub(super) fn record_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(action) = self.recording else { return };
        cx.stop_propagation();
        self.problem.clear();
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
            Verdict::Refuse(why) => self.problem.set(refusal_text(why, &chord)),
            Verdict::Ok => {
                self.recording = None;
                edit_settings(cx, |s| set_binding(s, action, Some(&chord)));
            }
            Verdict::Conflict(holder) => {
                self.recording = None;
                let body = format!("{chord} is {}. Use it here instead?", holder.def().name);
                agree(window, cx, "Already used", body, "Use here", "Cancel", move |ok, _, cx| {
                    if ok {
                        edit_settings(cx, |s| {
                            set_binding(s, holder, None);
                            set_binding(s, action, Some(&chord));
                        });
                    }
                });
            }
            Verdict::Warn(warning) => {
                self.recording = None;
                let body = warning_text(warning, &chord);
                agree(window, cx, "Bind anyway?", body, "Bind", "Cancel", move |ok, _, cx| {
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
    let tip = "Graphite, from any theme. Fixed.";
    let caps =
        div().id("set-key-way-back").px(px(tokens::SPACE_SM)).child(key_caps(chord, false, t));
    key_line(t)
        .debug_selector(|| "set-key-way-back".into())
        .child(div().flex_1().child("Back to default"))
        .child(Tip::new("set-key-way-back-tip", tip, caps))
        .child(back_slot())
        .into_any_element()
}

/// A shortcut's row: its name, its keys, and room for the way back.
fn key_line(t: &ChromeTheme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .min_h(px(KEY_ROW_H))
        .pl(px(tokens::SPACE_LG))
        .pr(px(tokens::SPACE_SM))
        .text_size(px(tokens::UI_FONT_MD))
        .text_color(hsla(t.text))
}

/// Where a changed shortcut's way back stands; empty beside the others, so that the keys line up.
fn back_slot() -> Div {
    div().flex_none().size(px(28.0))
}

/// `chord` as key caps, a "+" between two of them.
fn key_caps(chord: &str, overridden: bool, t: &ChromeTheme) -> Div {
    let caps = div().flex().items_center().gap(px(tokens::SPACE_XS));
    chord_tokens(chord).into_iter().enumerate().fold(caps, |caps, (n, token)| {
        let plus = (n > 0).then(|| div().text_color(hsla(t.text_dim)).child("+"));
        caps.children(plus).child(key_cap(token, overridden, t))
    })
}

/// Why a shortcut is refused: the page says it until the next key.
fn refusal_text(why: Refusal, chord: &str) -> String {
    match why {
        Refusal::WinKey => "The Windows key belongs to the system.".into(),
        Refusal::Malformed => format!("{chord} is no shortcut Trunkr can keep."),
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

/// Whether any shortcut is not the default.
pub(super) fn has_own_chords(cx: &App) -> bool {
    let own = setting_value(cx, "keybindings").and_then(Value::as_object);
    own.is_some_and(|own| !own.is_empty())
}

/// Every shortcut the default again. Those recorded by hand come back by Undo, unless one was
/// recorded since.
fn reset_chords(window: &Window, cx: &mut App) {
    let mut own = None;
    edit_settings(cx, |s| own = s.shift_remove("keybindings"));
    let Some(own) = own else { return };
    let undo = move |_: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
        let free = !has_own_chords(cx);
        if free {
            edit_settings(cx, |s| {
                s.insert("keybindings".into(), own.clone());
            });
        }
        let said = if free { Ok("Undone") } else { Err("Not undone: one was set since") };
        flash_result(window, cx, said);
    };
    say(window, cx, Message::news("Keyboard", "Shortcuts reset").action("Undo", undo));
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

/// A key of a shortcut; a rebound one has a brighter line.
fn key_cap(token: &str, overridden: bool, t: &ChromeTheme) -> Div {
    div()
        .px(px(8.0))
        .py(px(1.0))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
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

    /// WHEN all shortcuts are reset THEN Undo brings back the user's own, but not over one recorded
    /// since.
    #[gpui::test]
    fn the_shortcuts_come_back_by_undo(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let own = json!({"new-tab": "Alt+N", "close-tab": null});
        let undo = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    let card = &ws.messages.stack.visible()[0];
                    let (label, run) = card.action.clone().expect("no Undo");
                    assert_eq!((label.as_str(), card.line.as_str()), ("Undo", "Shortcuts reset"));
                    run(ws, window, cx);
                })
            });
        };
        let now = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| setting_value(cx, "keybindings").cloned())
        };
        cx.update(|window, cx| {
            set_setting(cx, "keybindings", own.clone());
            reset_chords(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(now(cx), None);
        undo(cx);
        assert_eq!(now(cx), Some(own));
        cx.update(|window, cx| reset_chords(window, cx));
        cx.run_until_parked();
        let newer = json!({"new-tab": "Alt+M"});
        cx.update(|_, cx| set_setting(cx, "keybindings", newer.clone()));
        undo(cx);
        assert_eq!(now(cx), Some(newer), "Undo took a newer one");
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
