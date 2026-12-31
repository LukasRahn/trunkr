//! The chord HUD in the window: hold Alt, Ctrl or Cmd and it shows in one small line at the bottom,
//! then the chord typed and what it did. The rules are `trunkr_core::chord_hints`; this feeds them the
//! window's keys and draws what they say.

use std::time::Duration;

use gpui::{
    AnimationExt, AnyElement, App, Context, Div, KeyUpEvent, Keystroke, Modifiers,
    ModifiersChangedEvent, MouseDownEvent, SharedString, Task, Window, div, prelude::*, px,
};
use trunkr_core::chat_keys::with_chat;
use trunkr_core::chord_hints::{ChordHud, HudLine, Mods, SHOW_DELAY_MS, held_modifier};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_ui::motion::{self, Curve, Side};
use trunkr_ui::{between, chrome, hsla, mono_ms, shadow};

use super::Workspace;
use crate::config::{AppConfig, setting};

const MAC: bool = cfg!(target_os = "macos");
/// The HUD's timings: its slide, a key cap's colours, the result's and the count's pop.
const SLIDE_MS: u64 = 320;
const KEY_MS: u64 = 250;
const POP_MS: u64 = 280;
/// From the window's lower edge up to it.
const ROOM: f32 = 20.0;

/// The key contexts that have the keys while no chord would fire: a text field, a dialog, a list
/// box, the picker, the wizard, the tour (but for its card's own shortcut, which ends it). Settings is
/// checked by the workspace itself.
const BLOCKING: [&str; 6] = ["UiTextField", "UiDialog", "UiSelect", "Picker", "Wizard", "Tour"];

/// gpui's names of the modifier keys, which a key press alone never spells a chord with.
const MODIFIER_KEYS: [&str; 5] = ["shift", "control", "alt", "platform", "function"];

#[derive(Default)]
pub(super) struct HudState {
    hud: ChordHud,
    /// The modifiers as the last change left them.
    mods: Modifiers,
    /// Since when the tabs' own key alone is held (`tab_numbers`).
    numbers: Option<u64>,
    /// Wakes the window when what shows changes next.
    timer: Option<Task<()>>,
}

impl HudState {
    /// Whether the tabs show their numbers: that key was held as long as the line takes to show.
    pub(super) fn shows_numbers(&self, now: u64) -> bool {
        self.numbers.is_some_and(|since| now >= since + SHOW_DELAY_MS)
    }

    fn next_change(&self, now: u64) -> Option<u64> {
        let numbers = self.numbers.map(|since| since + SHOW_DELAY_MS).filter(|&at| at > now);
        self.hud.next_change(now).into_iter().chain(numbers).min()
    }
}

/// The modifiers of `k`. Shift comes from the window: on Windows gpui folds it into a digit's or
/// punctuation key's character and clears it (Ctrl+Shift+1 arrives as Ctrl+!), where the chord
/// keeps it (`Ctrl+Shift+!`).
pub(super) fn mods_of(k: &Modifiers, window: &Window) -> Mods {
    let shift = k.shift || window.modifiers().shift;
    Mods { ctrl: k.control, alt: k.alt, shift, meta: k.platform }
}

/// The keys are in a chat's message field, where the app's chords fire as in a terminal.
fn in_chat(window: &Window) -> bool {
    let stack = window.context_stack();
    let blocks = |c: &gpui::KeyContext| BLOCKING[1..].iter().any(|b| c.contains(b));
    stack.iter().any(|c| c.contains("Chat")) && !stack.iter().any(blocks)
}

impl Workspace {
    /// The window root with the HUD's listeners. The keys themselves come from a keystroke
    /// interceptor ([`Workspace::hud_keystroke`]).
    pub(super) fn with_hud(&self, root: Div, cx: &mut Context<Self>) -> Div {
        root.on_modifiers_changed(cx.listener(Self::hud_modifiers))
            .capture_key_up(cx.listener(|this, _: &KeyUpEvent, _, _| this.hud.hud.key_up()))
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.hud_reset(cx);
            }))
    }

    /// The HUD while it shows: over the picker and Settings, which a chord may just have opened, but
    /// not beside a question.
    pub(super) fn render_hud(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.overlay.read(cx).dialog_count() > 0 {
            return None;
        }
        let line = self.hud.hud.line(mono_ms())?;
        Some(render(line, chrome(cx), cx))
    }

    /// What the HUD says the last chord did, while it says so.
    #[cfg(test)]
    pub(super) fn hud_result(&self) -> Option<&'static str> {
        self.hud.hud.line(mono_ms())?.result
    }

    /// The window lost the focus: nothing is held any more.
    pub(super) fn hud_reset(&mut self, cx: &mut Context<Self>) {
        self.hud.mods = Modifiers::default();
        self.hud.numbers = None;
        self.hud.hud.reset();
        self.hud_follow(cx);
    }

    fn hud_modifiers(
        &mut self,
        e: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = std::mem::replace(&mut self.hud.mods, e.modifiers);
        let after = e.modifiers;
        let pairs = [
            (before.control, after.control),
            (before.alt, after.alt),
            (before.shift, after.shift),
            (before.platform, after.platform),
        ];
        let now = mono_ms();
        let numbers = self.asks_for_numbers(&after, window, cx) && !self.hud_blocked(window, cx);
        self.hud.numbers = numbers.then(|| self.hud.numbers.unwrap_or(now));
        if pairs.iter().any(|&(b, a)| b && !a) {
            self.hud.hud.release(now);
        }
        if pairs.iter().any(|&(b, a)| !b && a) {
            if self.hud_blocked(window, cx) {
                self.hud.hud.reset();
            } else {
                let bindings =
                    crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
                let held = Mods {
                    ctrl: after.control,
                    alt: after.alt,
                    shift: after.shift,
                    meta: after.platform,
                };
                let mut names = held_modifier(held, MAC, &bindings);
                if in_chat(window) {
                    names = with_chat(names, held, MAC);
                }
                self.hud.hud.press(names, now);
            }
        }
        self.hud_follow(cx);
    }

    /// Every key press of this window, before any binding or listener acts on it (a keystroke
    /// interceptor): a chord that opens the picker or Settings is judged as the window was when it
    /// was typed, and a key the pane takes is seen too.
    pub(super) fn hud_keystroke(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if MODIFIER_KEYS.contains(&k.key.as_str()) {
            return;
        }
        if self.hud_blocked(window, cx) {
            self.hud.hud.reset();
        } else {
            self.hud.hud.key(&k.key, mods_of(&k.modifiers, window), mono_ms());
        }
        self.hud_follow(cx);
    }

    /// The setting is off, or the keys are where no chord fires: Settings, the picker, a dialog, a
    /// document in front of the panes, a field.
    fn hud_blocked(&self, window: &Window, cx: &mut Context<Self>) -> bool {
        !setting(cx, "chordHints", true)
            || self.open.settings.is_some()
            || self.open.picker.is_some()
            || self.open.prompts.is_some()
            || self.overlay.read(cx).dialog_count() > 0
            || self.side.front().is_some()
            || window.context_stack().iter().any(|c| BLOCKING.iter().any(|b| c.contains(b)))
                && !in_chat(window)
    }

    /// Redraws now and when what shows changes next.
    fn hud_follow(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let now = mono_ms();
        self.hud.timer = self.hud.next_change(now).map(|at| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(at - now)).await;
                let _ = this.update(cx, |this, cx| this.hud_follow(cx));
            })
        });
    }
}

/// Bottom centre. It slides up into view, a typed key's cap eases into its look, and the result and
/// the count pop in (`chord-pop`).
fn render(line: &HudLine, t: &ChromeTheme, cx: &App) -> Div {
    let ok = line.result.is_some();
    let cap = |text: &str| {
        div()
            .px(px(6.0))
            .py(px(1.0))
            .rounded(trunkr_ui::rpx(4.0))
            .font_family(trunkr_ui::mono_font())
            .text_size(px(12.0))
            .text_color(hsla(t.text))
            .bg(hsla(t.bg_active))
            .border_1()
            .border_color(hsla(t.border))
            .child(text.to_owned())
    };
    // The cap's colours and opacity ease over 250 ms (`.chord kbd`'s transition): a key that
    // comes in from the dashed place, a chord that turns out to do something gets a brighter line.
    let (border, done) = (t.border, t.ring());
    let key: AnyElement = if line.key.is_empty() {
        cap("").min_w(px(24.0)).min_h(px(20.0)).opacity(0.35).border_dashed().into_any_element()
    } else {
        let id = SharedString::from(format!("hud-key-{}-{ok}", line.key));
        cap(&line.key)
            .with_animation(id, motion::animation(cx, KEY_MS, Curve::EASE), move |cap, d| {
                if ok {
                    cap.border_color(hsla(between(border, done, d)))
                } else {
                    cap.opacity(0.35 + 0.65 * d)
                }
            })
            .into_any_element()
    };
    // Up 4 px and in: the result and the count each time they change.
    let pop = |id: SharedString, base_top: f32| {
        let curve = motion::animation(cx, POP_MS, Curve::SNAP);
        move |el: Div| {
            el.with_animation(id, curve, move |el, d| {
                el.opacity(d).top(px(base_top + 3.0 * (1.0 - d)))
            })
        }
    };
    let chord = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_dim))
        .child(cap(&line.modifier))
        .child("+")
        .child(key)
        .children(line.result.map(|r| {
            let id = SharedString::from(format!("hud-res-{r}"));
            pop(id, 0.0)(div().relative().child(format!("\u{2192} {r}")))
        }));
    let count = (line.count > 1).then(|| {
        let id = SharedString::from(format!("hud-count-{}", line.count));
        pop(id, -7.0)(
            div()
                .absolute()
                .right(px(-7.0))
                .min_w(px(16.0))
                .h(px(16.0))
                .px(px(4.0))
                .rounded(trunkr_ui::rpx(8.0))
                .bg(hsla(t.text))
                .text_color(hsla(t.bg))
                .text_size(px(10.0))
                .line_height(px(16.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .flex()
                .justify_center()
                .items_center()
                .child(format!("{}\u{00d7}", line.count)),
        )
    });
    let card = div()
        .debug_selector(|| "chord-hud".into())
        .px(px(10.0))
        .py(px(5.0))
        .bg(hsla(t.bg_elev))
        .border_1()
        .border_color(hsla(t.border))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
        .child(chord);
    // Beside the card, not in it: gpui draws a border over the children.
    let card = div().relative().child(card).children(count);
    // It slides up 8 px into view.
    let card = motion::card_in(card, "hud-in", SLIDE_MS, Side::Below, Curve::SNAP, cx);
    div().absolute().left_0().bottom(px(ROOM)).w_full().flex().justify_center().child(card)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::Modifiers;
    use trunkr_ui::mono_ms;

    use super::super::onboarding::bare_window;

    /// The HUD's own clock is the real one: wait past the show delay.
    fn after_the_delay() {
        std::thread::sleep(Duration::from_millis(450));
    }

    #[gpui::test]
    fn holding_alt_shows_the_hud_and_a_dialog_keeps_it_away(cx: &mut gpui::TestAppContext) {
        let (view, cx) = bare_window(cx);
        let shown = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).hud.hud.line(mono_ms()).map(|l| l.modifier.clone()))
        };
        cx.simulate_modifiers_change(Modifiers::alt());
        after_the_delay();
        assert_eq!(shown(cx).as_deref(), Some("Alt"));
        // Small at the bottom, away from the messages.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let at = cx.debug_bounds("chord-hud").expect("the HUD is drawn");
        let height = cx.update(|window, _| window.viewport_size().height);
        assert!(at.top() > height * 0.75 && at.bottom() < height, "{at:?}");
        assert!(at.size.height < gpui::px(40.0), "{at:?}");
        cx.simulate_modifiers_change(Modifiers::none());
        cx.dispatch_action(crate::workspace::onboarding::ShowWhatsNew);
        cx.run_until_parked();
        cx.simulate_modifiers_change(Modifiers::alt());
        after_the_delay();
        assert_eq!(shown(cx), None);
    }
}
