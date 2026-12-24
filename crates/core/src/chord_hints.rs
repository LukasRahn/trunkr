//! The chord HUD (Electron's `src/shared/chord-hints.ts` and `src/renderer/chord-hints.ts` at
//! 1d9af70f): hold a modifier alone for a beat and the HUD shows it big (`Alt +`), then the second
//! key and what the chord did (`Alt + K → folders`). A key Manifold's own table does not have shows
//! nothing, the HUD hides (#688 there): that key goes to the pane, and Manifold cannot know what it
//! does there. Purely visual. Times are milliseconds on any monotonic clock.

use crate::keybindings::{Action, ResolvedBindings, binding_rows, key_token};

/// The modifiers a key event holds. `meta` is Cmd on macOS and the Windows key elsewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

/// A row of the bindings with the held modifiers taken out of every combo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HintRow {
    pub combos: Vec<Vec<String>>,
    pub desc: &'static str,
}

/// What is held, and the chords it opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldModifier {
    /// `Alt`, `Ctrl`, `Cmd`, `Ctrl+Shift`.
    pub label: String,
    pub rows: Vec<HintRow>,
}

/// For a press of a modifier key, `mods` held after it: the chords it opens. A row counts when its
/// combo holds every held modifier, so Alt alone also shows the Alt+Shift swaps (`Shift + ←↑↓→`).
/// `None` for the Windows key (never a stored token), Shift alone (it would show on every capital
/// letter) and a held set no binding has.
pub fn held_modifier(mods: Mods, mac: bool, bindings: &ResolvedBindings) -> Option<HeldModifier> {
    if mods.meta && !mac {
        return None;
    }
    let held: Vec<&str> =
        [(mods.ctrl, "Ctrl"), (mods.alt, "Alt"), (mods.shift, "Shift"), (mods.meta, "Cmd")]
            .into_iter()
            .filter_map(|(on, m)| on.then_some(m))
            .collect();
    if !held.iter().any(|&h| h != "Shift") {
        return None;
    }
    // Bring to front's press never reaches the window, and its default's Ctrl+Alt is AltGr: holding
    // that to type `@` would show the HUD.
    let rows: Vec<HintRow> = binding_rows(bindings, None)
        .into_iter()
        .filter(|r| r.action != Action::BringToFront)
        .filter_map(|r| {
            let combos: Vec<Vec<String>> = r
                .combos
                .iter()
                .filter(|c| held.iter().all(|h| c.iter().any(|t| t == h)))
                .map(|c| c.iter().filter(|t| !held.contains(&t.as_str())).cloned().collect())
                .collect();
            (!combos.is_empty()).then_some(HintRow { combos, desc: r.desc })
        })
        .collect();
    (!rows.is_empty()).then(|| HeldModifier { label: held.join("+"), rows })
}

const ARROW_GLYPH: &str = "←↑↓→";

/// The second key of a chord against what is held: its token for the key cap (an arrow is `←↑↓→`)
/// and the row it hits; `None` for a key no chord can end in. Modifiers beyond the held ones
/// (Shift for a swap) must be exactly the combo's. A combo names an arrow by the glyph, or by its
/// own name when one arrow was rebound away from the others, so both match.
pub fn resolve_chord<'a>(
    key: &str,
    mods: Mods,
    held: &'a HeldModifier,
) -> Option<(String, Option<&'a HintRow>)> {
    let real = key_token(key)?;
    let arrow = matches!(real.as_str(), "Left" | "Right" | "Up" | "Down");
    let token = if arrow { ARROW_GLYPH.to_owned() } else { real.clone() };
    let held_tokens: Vec<&str> = held.label.split('+').collect();
    let extra: Vec<&str> = [(mods.shift, "Shift"), (mods.alt, "Alt"), (mods.ctrl, "Ctrl")]
        .into_iter()
        .filter(|(on, m)| *on && !held_tokens.contains(m))
        .map(|(_, m)| m)
        .collect();
    let hit = held.rows.iter().find(|r| {
        r.combos.iter().any(|c| {
            let Some((last, mods)) = c.split_last() else { return false };
            (*last == token || *last == real)
                && mods.len() == extra.len()
                && mods.iter().all(|m| extra.contains(&m.as_str()))
        })
    });
    Some((token, hit))
}

/// How long a modifier is held before the HUD shows it.
pub const SHOW_DELAY_MS: u64 = 400;
/// How long the HUD stays after a chord.
pub const LINGER_MS: u64 = 900;
/// How long it stays after the modifier is let go.
pub const RELEASE_MS: u64 = 200;

/// What the HUD shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HudLine {
    pub modifier: String,
    /// Empty while only the modifier is held.
    pub key: String,
    /// What the chord did; `None` while only the modifier is held.
    pub result: Option<&'static str>,
    /// The same chord again while the HUD still showed it; shown from 2 on.
    pub count: u32,
}

#[derive(Debug)]
struct Shown {
    line: HudLine,
    until: Option<u64>,
}

/// The HUD's state. Every event takes the time, and [`ChordHud::line`] says what shows at a time,
/// so a view only redraws at [`ChordHud::next_change`].
#[derive(Debug, Default)]
pub struct ChordHud {
    held: Option<HeldModifier>,
    shown: Option<Shown>,
    /// The modifier alone, shown once it was held long enough.
    pending: Option<(u64, HudLine)>,
    last_chord: String,
    repeats: u32,
    /// The key down since its press: its auto-repeat is no new chord (Electron's `e.repeat`).
    pressed: Option<String>,
}

impl ChordHud {
    /// What shows at `now`.
    pub fn line(&self, now: u64) -> Option<&HudLine> {
        if let Some((at, line)) = &self.pending
            && now >= *at
        {
            return Some(line);
        }
        let shown = self.shown.as_ref()?;
        shown.until.is_none_or(|until| now < until).then_some(&shown.line)
    }

    /// When what shows changes next without another event.
    pub fn next_change(&self, now: u64) -> Option<u64> {
        let pending = self.pending.as_ref().map(|(at, _)| *at);
        let until = self.shown.as_ref().and_then(|s| s.until);
        [pending, until].into_iter().flatten().filter(|&t| t > now).min()
    }

    /// A modifier key went down; `held` is [`held_modifier`] of what is held now.
    pub fn press(&mut self, held: Option<HeldModifier>, now: u64) {
        self.settle(now);
        let Some(held) = held else {
            // A modifier combo no binding has.
            self.reset();
            return;
        };
        if let Some(shown) = &mut self.shown {
            shown.until = None;
        }
        let line =
            HudLine { modifier: held.label.clone(), key: String::new(), result: None, count: 0 };
        self.pending = Some((now + SHOW_DELAY_MS, line));
        self.held = Some(held);
    }

    /// A modifier key came up: what shows goes shortly, what was about to show never does.
    pub fn release(&mut self, now: u64) {
        self.settle(now);
        self.held = None;
        self.pending = None;
        if let Some(shown) = &mut self.shown {
            shown.until = Some(now + RELEASE_MS);
        }
    }

    /// Any other key went down, with `mods` held. The same key again before [`ChordHud::key_up`]
    /// is its auto-repeat and counts nothing.
    pub fn key(&mut self, key: &str, mods: Mods, now: u64) {
        self.settle(now);
        if self.pressed.as_deref() == Some(key) {
            return;
        }
        self.pressed = Some(key.to_owned());
        let Some(held) = &self.held else { return };
        let Some((token, hit)) = resolve_chord(key, mods, held) else { return };
        let Some(hit) = hit else {
            // Not Manifold's key: it went to the pane, and the HUD says nothing about it.
            self.hide();
            return;
        };
        let chord = format!("{}+{token}", held.label);
        let showing = self.shown.is_some();
        self.repeats = if showing && chord == self.last_chord { self.repeats + 1 } else { 1 };
        let line = HudLine {
            modifier: held.label.clone(),
            key: token,
            result: Some(hit.desc),
            count: self.repeats,
        };
        self.last_chord = chord;
        self.pending = None;
        self.shown = Some(Shown { line, until: Some(now + LINGER_MS) });
    }

    /// A key came up.
    pub fn key_up(&mut self) {
        self.pressed = None;
    }

    /// Gone at once, and nothing held: a click, the window losing focus, a dialog or Settings
    /// taking the keys, the setting off.
    pub fn reset(&mut self) {
        self.held = None;
        self.pressed = None;
        self.hide();
    }

    fn hide(&mut self) {
        self.shown = None;
        self.pending = None;
        self.last_chord.clear();
        self.repeats = 0;
    }

    /// What became due by `now`.
    fn settle(&mut self, now: u64) {
        if let Some((at, _)) = &self.pending
            && now >= *at
        {
            let (_, line) = self.pending.take().expect("checked");
            self.shown = Some(Shown { line, until: None });
        }
        if self.shown.as_ref().and_then(|s| s.until).is_some_and(|until| now >= until) {
            self.hide();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::{PaneModifier, resolve_bindings};
    use serde_json::json;

    const WIN: bool = false;
    const MAC: bool = true;

    fn mods(spec: &str) -> Mods {
        Mods {
            ctrl: spec.contains("ctrl"),
            alt: spec.contains("alt"),
            shift: spec.contains("shift"),
            meta: spec.contains("meta"),
        }
    }

    fn win() -> ResolvedBindings {
        resolve_bindings(WIN, true, PaneModifier::Alt, None)
    }

    fn row<'a>(h: &'a HeldModifier, desc: &str) -> Option<&'a HintRow> {
        h.rows.iter().find(|r| r.desc == desc)
    }

    fn combos(list: &[&[&str]]) -> Vec<Vec<String>> {
        list.iter().map(|c| c.iter().map(|t| (*t).to_owned()).collect()).collect()
    }

    fn descs(h: &HeldModifier) -> Vec<&str> {
        h.rows.iter().map(|r| r.desc).collect()
    }

    #[test]
    fn alt_alone_opens_every_alt_binding_and_the_swaps_keep_their_shift() {
        let h = held_modifier(mods("alt"), WIN, &win()).unwrap();
        assert_eq!(h.label, "Alt");
        assert_eq!(row(&h, "split").unwrap().combos, combos(&[&["S"], &["E"]]));
        assert_eq!(row(&h, "swap").unwrap().combos, combos(&[&["Shift", "←↑↓→"]]));
        assert!(!descs(&h).contains(&"new tab"));
    }

    #[test]
    fn ctrl_alone_opens_the_ctrl_bindings_with_shift_shown() {
        let h = held_modifier(mods("ctrl"), WIN, &win()).unwrap();
        assert_eq!(h.label, "Ctrl");
        assert_eq!(row(&h, "folders").unwrap().combos, combos(&[&["K"]]));
        assert_eq!(row(&h, "home").unwrap().combos, combos(&[&["Shift", "H"]]));
    }

    #[test]
    fn ctrl_and_shift_open_only_the_ctrl_shift_bindings() {
        let cs = resolve_bindings(WIN, true, PaneModifier::CtrlShift, None);
        let h = held_modifier(mods("ctrl shift"), WIN, &cs).unwrap();
        assert_eq!(h.label, "Ctrl+Shift");
        assert!(descs(&h).contains(&"close"));
        assert!(!descs(&h).contains(&"new tab"));
        assert_eq!(row(&h, "close").unwrap().combos, combos(&[&["W"]]));
    }

    #[test]
    fn cmd_on_macos_opens_app_and_pane_bindings() {
        let mac = resolve_bindings(MAC, false, PaneModifier::Cmd, None);
        let h = held_modifier(mods("meta"), MAC, &mac).unwrap();
        assert_eq!(h.label, "Cmd");
        assert!(descs(&h).contains(&"new tab") && descs(&h).contains(&"split"));
        assert_eq!(row(&h, "focus").unwrap().combos, combos(&[&["Alt", "←↑↓→"]]));
    }

    #[test]
    fn a_rebinding_moves_the_row() {
        let r = resolve_bindings(WIN, true, PaneModifier::Alt, Some(&json!({"sidebar": "Alt+B"})));
        assert!(descs(&held_modifier(mods("alt"), WIN, &r).unwrap()).contains(&"sidebar"));
        assert!(!descs(&held_modifier(mods("ctrl"), WIN, &r).unwrap()).contains(&"sidebar"));
    }

    #[test]
    fn shift_alone_the_windows_key_and_an_unused_set_open_nothing() {
        assert_eq!(held_modifier(mods("shift"), WIN, &win()), None);
        assert_eq!(held_modifier(mods("meta"), WIN, &win()), None);
        assert_eq!(held_modifier(mods("ctrl meta"), WIN, &win()), None);
        // AltGr is Ctrl+Alt: Bring to front's default there shows nothing (#620).
        assert_eq!(win().chord(Action::BringToFront), Some("Ctrl+Alt+1"));
        assert_eq!(held_modifier(mods("alt ctrl"), WIN, &win()), None);
        let ctrl = held_modifier(mods("ctrl"), WIN, &win()).unwrap();
        assert!(!descs(&ctrl).contains(&"bring to front"));
        // macOS with the Alt preset and session cycling unbound: no binding starts with Ctrl.
        let unbound = json!({"next-session": null, "prev-session": null});
        let r = resolve_bindings(MAC, false, PaneModifier::Alt, Some(&unbound));
        assert_eq!(held_modifier(mods("ctrl"), MAC, &r), None);
    }

    #[test]
    fn a_known_second_key_hits_its_row() {
        let w = win();
        let ctrl = held_modifier(mods("ctrl"), WIN, &w).unwrap();
        let alt = held_modifier(mods("alt"), WIN, &w).unwrap();
        let hit = |key, m, h| resolve_chord(key, mods(m), h).and_then(|(_, r)| r).map(|r| r.desc);
        let (token, r) = resolve_chord("k", mods("ctrl"), &ctrl).unwrap();
        assert_eq!((token.as_str(), r.map(|r| r.desc)), ("K", Some("folders")));
        assert_eq!(hit("left", "alt", &alt), Some("focus"));
        assert_eq!(hit("enter", "alt", &alt), Some("maximize"));
        assert_eq!(hit(",", "ctrl", &ctrl), Some("settings"));
        // A wrong key: its token, no row.
        assert_eq!(resolve_chord("x", mods("ctrl"), &ctrl), Some(("X".to_owned(), None)));
        // Keys no chord ends in.
        assert_eq!(hit("f5", "ctrl", &ctrl), None);
        assert_eq!(hit("escape", "alt", &alt), None);
        assert_eq!(hit("space", "alt", &alt), None);
        assert_eq!(resolve_chord("shift", mods("ctrl"), &ctrl), None);
    }

    #[test]
    fn extra_modifiers_must_match_the_combo() {
        let w = win();
        let ctrl = held_modifier(mods("ctrl"), WIN, &w).unwrap();
        let alt = held_modifier(mods("alt"), WIN, &w).unwrap();
        let mac = resolve_bindings(MAC, false, PaneModifier::Cmd, None);
        let cmd = held_modifier(mods("meta"), MAC, &mac).unwrap();
        let hit = |key, m, h| resolve_chord(key, mods(m), h).and_then(|(_, r)| r).map(|r| r.desc);
        assert_eq!(hit("up", "alt shift", &alt), Some("swap"));
        assert_eq!(resolve_chord("up", mods("alt shift"), &alt).unwrap().0, "←↑↓→");
        assert_eq!(hit("k", "ctrl shift", &ctrl), None);
        assert_eq!(hit("up", "meta alt", &cmd), Some("focus"));
        assert_eq!(hit("up", "meta", &cmd), None);
    }

    #[test]
    fn a_rebound_single_arrow_still_hits_by_its_own_name() {
        let r = resolve_bindings(
            WIN,
            true,
            PaneModifier::Alt,
            Some(&json!({"focus-left": "Ctrl+Alt+Left"})),
        );
        let held = held_modifier(mods("ctrl alt"), WIN, &r).unwrap();
        assert_eq!(held.label, "Ctrl+Alt");
        let hit = resolve_chord("left", mods("ctrl alt"), &held).unwrap().1;
        assert_eq!(hit.map(|r| r.desc), Some("focus"));
    }

    fn alt(w: &ResolvedBindings) -> Option<HeldModifier> {
        held_modifier(mods("alt"), WIN, w)
    }

    fn line(modifier: &str, key: &str, result: Option<&'static str>, count: u32) -> HudLine {
        HudLine { modifier: modifier.into(), key: key.into(), result, count }
    }

    #[test]
    fn a_held_modifier_shows_after_a_beat_and_goes_shortly_after_release() {
        let w = win();
        let mut hud = ChordHud::default();
        hud.press(alt(&w), 1000);
        assert_eq!(hud.line(1399), None);
        assert_eq!(hud.next_change(1000), Some(1400));
        assert_eq!(hud.line(1400), Some(&line("Alt", "", None, 0)));
        hud.release(2000);
        assert!(hud.line(2199).is_some());
        assert_eq!(hud.next_change(2000), Some(2200));
        assert_eq!(hud.line(2200), None);
        assert_eq!(hud.next_change(2200), None);
    }

    #[test]
    fn a_quick_release_never_shows() {
        let w = win();
        let mut hud = ChordHud::default();
        hud.press(alt(&w), 1000);
        hud.release(1200);
        assert_eq!(hud.line(5000), None);
        assert_eq!(hud.next_change(1200), None);
    }

    #[test]
    fn a_chord_shows_at_once_lingers_and_counts_repeats() {
        let w = win();
        let mut hud = ChordHud::default();
        hud.press(alt(&w), 1000);
        hud.key("s", mods("alt"), 1100);
        assert_eq!(hud.line(1100), Some(&line("Alt", "S", Some("split"), 1)));
        // The pending "Alt +" never replaces the result.
        assert_eq!(hud.line(1500), Some(&line("Alt", "S", Some("split"), 1)));
        hud.key_up();
        hud.key("s", mods("alt"), 1800);
        assert_eq!(hud.line(1800).unwrap().count, 2);
        assert_eq!(hud.line(2699).unwrap().count, 2);
        assert_eq!(hud.line(2700), None);
        // After the HUD went, the same chord counts from 1 again.
        hud.key_up();
        hud.key("s", mods("alt"), 3000);
        assert_eq!(hud.line(3000).unwrap().count, 1);
        // Another chord starts its own count.
        hud.key("e", mods("alt"), 3100);
        assert_eq!(hud.line(3100), Some(&line("Alt", "E", Some("split"), 1)));
    }

    #[test]
    fn a_held_key_repeating_counts_once() {
        let w = win();
        let mut hud = ChordHud::default();
        hud.press(alt(&w), 1000);
        for t in [1100, 1130, 1160, 1190] {
            hud.key("down", mods("alt"), t);
        }
        assert_eq!(hud.line(1190), Some(&line("Alt", "←↑↓→", Some("focus"), 1)));
        hud.key_up();
        hud.key("down", mods("alt"), 1300);
        assert_eq!(hud.line(1300).unwrap().count, 2);
    }

    #[test]
    fn a_key_that_is_not_manifolds_hides_the_hud() {
        let w = win();
        let mut hud = ChordHud::default();
        hud.press(alt(&w), 1000);
        assert!(hud.line(1500).is_some());
        hud.key("v", mods("alt"), 1600);
        assert_eq!(hud.line(1600), None);
        assert_eq!(hud.next_change(1600), None);
    }

    #[test]
    fn keys_without_a_held_modifier_and_after_a_reset_do_nothing() {
        let w = win();
        let mut hud = ChordHud::default();
        hud.key("s", mods("alt"), 1000);
        assert_eq!(hud.line(1000), None);
        hud.press(alt(&w), 1000);
        hud.reset();
        assert_eq!(hud.line(2000), None);
        hud.key("s", mods("alt"), 2000);
        assert_eq!(hud.line(2000), None);
        // A modifier set no binding has hides what showed.
        hud.press(alt(&w), 3000);
        assert!(hud.line(3400).is_some());
        hud.press(None, 3500);
        assert_eq!(hud.line(3500), None);
    }

    #[test]
    fn adding_shift_to_alt_reaches_the_swaps_and_keeps_the_hud_up() {
        let w = win();
        let mut hud = ChordHud::default();
        hud.press(alt(&w), 1000);
        hud.key("s", mods("alt"), 1100);
        // Shift joins: what shows stays until "Alt+Shift +" is due.
        hud.press(held_modifier(mods("alt shift"), WIN, &w), 1200);
        assert_eq!(hud.line(2500).map(|l| l.modifier.as_str()), Some("Alt+Shift"));
        hud.key("up", mods("alt shift"), 2600);
        assert_eq!(hud.line(2600), Some(&line("Alt+Shift", "←↑↓→", Some("swap"), 1)));
    }
}
