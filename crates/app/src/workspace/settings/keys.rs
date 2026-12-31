//! Settings › Keyboard: the panes' modifier, every action's shortcut with its recorder, and the way
//! back.

use gpui::{
    AnyElement, App, Context, Div, KeyDownEvent, SharedString, Window, div, prelude::*, px,
};
use serde_json::{Map, Value, json};
use trunkr_core::chat_keys::{ChatKey, chat_keys};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::keybindings::{
    Action as KeyAction, Group, PaneModifier, Refusal, ResolvedBindings, TAB_NUMBERS, Verdict,
    Warning, actions_for, chord_from_key, chord_tokens, default_pane_modifier, fixed_chords,
    pane_modifier_options, record_verdict, reset_binding, set_binding, tab_number_chord,
};
use trunkr_core::settings_index::row_of;
use trunkr_ui::{
    Button, IconButton, IconKind, Pressed, Size, Tip, agree, hsla, info_tip, pressable,
};

use super::rows::{card, heading, icheck, irow, note_row, seg, spot};
use super::{SettingsPanel, config_of, set_setting, setting, setting_value};
use crate::icons;
use crate::workspace::chord_hud;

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
                Some(note_row("Cmd+W still closes the tab: Shift+Cmd+W closes a pane.", t))
            }
            PaneModifier::Alt => None,
        });
        general.push(hints.into_any_element());
        let bindings = crate::resolved_bindings(config_of(cx));
        let mut page = div().child(card(general, t));
        for (title, group) in [("Panes", Group::Pane), ("App", Group::App)] {
            let actions =
                actions_for(MAC, crate::global_key::SUPPORTED).filter(|def| def.group == group);
            let rows = actions
                .map(|def| spot(def.id, self.key_row(def.action, &bindings, t, cx)))
                .collect();
            page = page.child(heading(title, false, t)).child(card(rows, t));
        }
        let rows = chat_keys(MAC).into_iter().map(|key| spot(key.name, chat_row(key, t)));
        page = page.child(heading("Chat", false, t)).child(card(rows.collect(), t));
        let fixed = fixed_chords(MAC).into_iter();
        let rows = fixed.filter_map(|(chord, does)| Some(fixed_row(does.name()?, chord.into(), t)));
        let [first, last] = [1, TAB_NUMBERS].map(|number| tab_number_chord(MAC, number));
        let numbers = fixed_row("Tab by its number", format!("{first} to {last}").into(), t);
        let rows = std::iter::once(numbers).chain(rows);
        page = page.child(heading("Fixed", false, t)).child(card(rows.collect(), t));
        let foot = div().flex().items_center().gap(px(tokens::SPACE_SM)).mt(px(tokens::SPACE_LG));
        let button =
            |id: &'static str, label: &'static str| Button::new(id, label).size(Size::Compact);
        if has_own_chords(cx) {
            let reset = row_of("set-keys-reset");
            let press = cx.listener(|this, _, _, cx| this.reset_chords(cx));
            let foot = foot
                .child(button("set-keys-reset", reset.label).on_press(press))
                .children(reset.tip.map(|tip| info_tip("set-keys-info", tip).of_row(reset.id)));
            page.child(spot(reset.id, foot))
        } else if self.chords_before.is_some() {
            // Here and not as a message, which would lie under Settings.
            let press = cx.listener(|this, _, _, cx| this.undo_reset(cx));
            let said = div().pl(px(tokens::SPACE_MD)).text_size(px(tokens::UI_FONT_SM));
            page.child(
                foot.child(said.text_color(hsla(t.text_dim)).child("Shortcuts reset"))
                    .child(button("set-keys-undo", "Undo").on_press(press)),
            )
        } else {
            page
        }
    }

    /// Every shortcut the default again.
    fn reset_chords(&mut self, cx: &mut Context<Self>) {
        edit_settings(cx, |s| self.chords_before = s.shift_remove("keybindings"));
        cx.notify();
    }

    /// The user's own shortcuts again, but not over one set since (a sync brings them too).
    fn undo_reset(&mut self, cx: &mut Context<Self>) {
        let before = self.chords_before.take().filter(|_| !has_own_chords(cx));
        if let Some(before) = before {
            set_setting(cx, "keybindings", before);
        }
        cx.notify();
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
                div().text_color(hsla(t.text_dim)).child("Press keys, Backspace for none")
            }
            Some(chord) => key_caps(chord, overridden, t),
            None if self.emptied == Some(action) => {
                div().text_color(hsla(t.warning)).child("No shortcut now")
            }
            None => div().text_color(hsla(t.text_faint)).child("\u{2014}"),
        };
        let cell = div()
            .id(("set-key", i))
            .flex()
            .justify_end()
            .px(px(tokens::SPACE_SM))
            .py(px(tokens::SPACE_XS))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .text_size(px(tokens::UI_FONT_SM))
            .hover(|s| s.bg(hsla(t.hover_on(t.bg_elev))))
            .when(recording, |d| d.border_1().border_color(hsla(t.ring())))
            .child(caps);
        let record = cx.listener(move |this, _: &Pressed, window, cx| {
            this.record(action);
            this.recording_from = window.focused(cx);
            // The keys come to the card itself, past every field's own keys.
            window.focus(&this.focus, cx);
            cx.notify();
        });
        let cell = pressable(("set-key", i), cell, tokens::RADIUS_XS, record);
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
        let why = self.refused.clone().filter(|_| recording).map(|why| {
            div()
                .debug_selector(|| "set-key-why".into())
                .pr(px(tokens::SPACE_SM))
                .pb(px(tokens::SPACE_SM))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.warning))
                .child(why)
        });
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
                        .of_row(action.def().id)
                    }))
                    .children(refused.map(|why| {
                        div()
                            .debug_selector(|| "set-key-refused".into())
                            .text_size(px(tokens::UI_FONT_SM))
                            .text_color(hsla(t.warning))
                            .child(why.says())
                    })),
            )
            .child(div().flex().flex_col().items_end().child(cell).children(why))
            .child(back_slot().children(back))
            .into_any_element()
    }

    /// The row records no more, and the keyboard is where it was. False when none did.
    pub(super) fn end_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let from = self.recording_from.take();
        if self.recording.take().is_none() {
            return false;
        }
        if let Some(from) = from {
            window.focus(&from, cx);
        }
        cx.notify();
        true
    }

    /// `action`'s row waits for its keys.
    pub(super) fn record(&mut self, action: KeyAction) {
        (self.recording, self.refused, self.emptied) = (Some(action), None, None);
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
        self.refused = None;
        let k = &e.keystroke;
        let m = &k.modifiers;
        let plain = !(m.control || m.alt || m.shift || m.platform);
        if plain && k.key == "escape" {
            self.end_recording(window, cx);
            return;
        }
        if plain && (k.key == "backspace" || k.key == "delete") {
            self.end_recording(window, cx);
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
            Verdict::Same => _ = self.end_recording(window, cx),
            // The row keeps recording, for another try.
            Verdict::Refuse(why) => self.refused = Some(refusal_text(why, &chord)),
            Verdict::Ok => {
                self.end_recording(window, cx);
                edit_settings(cx, |s| set_binding(s, action, Some(&chord)));
            }
            Verdict::Conflict(holder) => {
                self.end_recording(window, cx);
                let title = format!("Use {chord} for {}?", action.def().name);
                let holds = holder.def().name;
                let body = format!("{holds} uses it now. It will have no shortcut then.");
                let panel = cx.weak_entity();
                agree(window, cx, title, body, "Use here", "Cancel", move |ok, _, cx| {
                    if ok {
                        edit_settings(cx, |s| {
                            set_binding(s, holder, None);
                            set_binding(s, action, Some(&chord));
                        });
                        let _ = panel.update(cx, |panel, _| panel.emptied = Some(holder));
                    }
                });
            }
            Verdict::Warn(warning) => {
                self.end_recording(window, cx);
                let title = format!("Use {chord}?");
                let body = warning_text(warning);
                agree(window, cx, title, body, "Use it", "Cancel", move |ok, _, cx| {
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

/// A shortcut no setting moves: plain words instead of caps, as nothing here can be clicked.
fn fixed_row(name: &'static str, chord: SharedString, t: &ChromeTheme) -> AnyElement {
    let keys = div().px(px(tokens::SPACE_SM)).text_size(px(tokens::UI_FONT_SM));
    key_line(t)
        .debug_selector(move || format!("set-key-{name}"))
        .child(div().flex_1().child(name))
        .child(keys.text_color(hsla(t.text_dim)).child(chord))
        .child(back_slot())
        .into_any_element()
}

/// A key of a chat's message field.
fn chat_row(key: ChatKey, t: &ChromeTheme) -> AnyElement {
    let keys = div().px(px(tokens::SPACE_SM)).text_size(px(tokens::UI_FONT_SM));
    let when = key.empty.then(|| {
        div()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_faint))
            .child("in an empty field")
    });
    let name = div()
        .flex_1()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .child(key.name)
        .children(when);
    key_line(t)
        .debug_selector(move || format!("set-key-{}", key.name))
        .child(name)
        .child(keys.text_color(hsla(t.text_dim)).child(key.keys))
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

/// Why a shortcut is refused: its row says it until the next key.
fn refusal_text(why: Refusal, chord: &str) -> String {
    match why {
        Refusal::WinKey => "The Windows key belongs to the system.".into(),
        Refusal::Malformed => format!("{chord} is no shortcut Trunkr can keep."),
        Refusal::NeedsModifier if MAC => "Needs a modifier (Ctrl, Alt or Cmd), or an F-key.".into(),
        Refusal::NeedsModifier => "Needs a modifier (Ctrl or Alt), or an F-key.".into(),
        Refusal::System => format!("{chord} belongs to the system; Trunkr never sees it."),
        Refusal::Zoom => format!("{chord} is zoom, which cannot be changed."),
        Refusal::Fixed(does) => format!("{chord} always {}.", does.does()),
    }
}

/// What a shortcut that works costs, asked before it is taken.
fn warning_text(warning: Warning) -> &'static str {
    match warning {
        Warning::AltGr => "On many keyboards it types a character, such as @ or {.",
        Warning::ControlCode => {
            "Programs in a terminal use it, as Ctrl+C to stop one. They will not get it then."
        }
    }
}

/// Whether any shortcut is not the default.
pub(super) fn has_own_chords(cx: &App) -> bool {
    let own = setting_value(cx, "keybindings").and_then(Value::as_object);
    own.is_some_and(|own| !own.is_empty())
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
        let (own, newer) = (json!({"new-tab": "Alt+N"}), json!({"new-tab": "Alt+M"}));
        cx.update(|window, cx| {
            set_setting(cx, "keybindings", own.clone());
            view.update(cx, |ws, cx| ws.open_settings(&crate::workspace::OpenSettings, window, cx));
            let panel = view.read(cx).open.settings.as_ref().unwrap().0.clone();
            panel.update(cx, |panel, cx| {
                panel.reset_chords(cx);
                assert_eq!(setting_value(cx, "keybindings"), None);
                panel.undo_reset(cx);
                assert_eq!(setting_value(cx, "keybindings"), Some(&own));
                panel.reset_chords(cx);
                set_setting(cx, "keybindings", newer.clone());
                panel.undo_reset(cx);
                assert_eq!(setting_value(cx, "keybindings"), Some(&newer), "it took a newer one");
            });
        });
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
