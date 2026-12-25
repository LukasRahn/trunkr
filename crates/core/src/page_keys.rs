//! The browser's own keys, and which keys a web page never gets: the browser's and the app's chords
//! work while the page has the keyboard, everything else is the page's.
//!
//! The browser's are fixed (Settings lists the app's only), and win over an app chord while a
//! browser pane is the active one. Editing keys are never kept from a page, whatever the user
//! bound them to, nor is a character: a plain key, one with Shift, or one AltGr types.

use std::collections::HashSet;

use crate::keybindings::{PaneModifier, chord_tokens, keystroke_of};

/// What a key of the browser's own does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageKey {
    Address,
    Find,
    Reload,
    HardReload,
    ZoomIn,
    ZoomOut,
    ActualSize,
    DevTools,
    Pick,
    Back,
    Forward,
}

impl PageKey {
    pub const ALL: [PageKey; 11] = [
        PageKey::Address,
        PageKey::Find,
        PageKey::Reload,
        PageKey::HardReload,
        PageKey::ZoomIn,
        PageKey::ZoomOut,
        PageKey::ActualSize,
        PageKey::DevTools,
        PageKey::Pick,
        PageKey::Back,
        PageKey::Forward,
    ];

    /// Its chords, the one the menus show first. Back and Forward have none where Alt and the
    /// arrows move between panes.
    pub fn chords(self, mac: bool, pane: PaneModifier) -> &'static [&'static str] {
        if mac {
            return match self {
                PageKey::Address => &["Cmd+L"],
                PageKey::Find => &["Cmd+F"],
                PageKey::Reload => &["Cmd+R", "F5"],
                PageKey::HardReload => &["Shift+F5"],
                PageKey::ZoomIn => &["Cmd++", "Cmd+=", "Shift+Cmd+="],
                PageKey::ZoomOut => &["Cmd+-"],
                PageKey::ActualSize => &["Cmd+0"],
                PageKey::DevTools => &["F12"],
                PageKey::Pick => &["Shift+Cmd+X"],
                PageKey::Back => &["Cmd+["],
                PageKey::Forward => &["Cmd+]"],
            };
        }
        match self {
            PageKey::Address => &["Ctrl+L"],
            PageKey::Find => &["Ctrl+F"],
            PageKey::Reload => &["Ctrl+R", "F5"],
            PageKey::HardReload => &["Shift+F5"],
            PageKey::ZoomIn => &["Ctrl++", "Ctrl+=", "Ctrl+Shift+="],
            PageKey::ZoomOut => &["Ctrl+-"],
            PageKey::ActualSize => &["Ctrl+0"],
            PageKey::DevTools => &["F12"],
            PageKey::Pick => &["Ctrl+Shift+X"],
            PageKey::Back if pane != PaneModifier::Alt => &["Alt+Left"],
            PageKey::Forward if pane != PaneModifier::Alt => &["Alt+Right"],
            PageKey::Back | PageKey::Forward => &[],
        }
    }
}

/// Whether a page may lose `chord` to the app.
fn may_be_kept(chord: &str, mac: bool) -> bool {
    let tokens = chord_tokens(chord);
    let Some((&key, mods)) = tokens.split_last() else { return false };
    let has = |m: &str| mods.contains(&m);
    let function = key.len() > 1 && key.starts_with('F');
    if mods.iter().all(|m| *m == "Shift") {
        return function;
    }
    if !mac && has("Ctrl") && has("Alt") {
        return false;
    }
    let primary = if mac { "Cmd" } else { "Ctrl" };
    let edits = match mods {
        [m] if *m == primary => ["C", "V", "X", "A", "Z", "Y"].contains(&key),
        [a, b] if (*a == primary && *b == "Shift") || (*a == "Shift" && *b == primary) => {
            ["V", "Z"].contains(&key)
        }
        _ => false,
    };
    !edits
}

/// The keystrokes (as [`keystroke_of`] spells them) a page never gets: the browser's own and those
/// of `app`, the chords of the app that work from any pane.
pub fn kept_from_page<'a>(
    app: impl IntoIterator<Item = &'a str>,
    mac: bool,
    pane: PaneModifier,
    shift_folds: bool,
) -> HashSet<String> {
    let own = PageKey::ALL.into_iter().flat_map(|key| key.chords(mac, pane)).copied();
    let kept = own.chain(app).filter(|chord| may_be_kept(chord, mac));
    kept.filter_map(|chord| keystroke_of(chord, shift_folds)).collect()
}

/// A key press in the spelling of [`keystroke_of`], for a look into [`kept_from_page`].
pub fn spelled(key: &str, ctrl: bool, alt: bool, shift: bool, cmd: bool) -> String {
    let mods = [(ctrl, "ctrl-"), (alt, "alt-"), (shift, "shift-"), (cmd, "cmd-")];
    let mods = mods.into_iter().filter_map(|(held, name)| held.then_some(name));
    mods.chain([key]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: [&str; 9] = [
        "Ctrl+K",
        "Ctrl+W",
        "Alt+Left",
        "Ctrl+Shift+H",
        "Ctrl+Tab",
        "Ctrl+PageDown",
        // What a user may have bound, but a page keeps.
        "Ctrl+C",
        "Ctrl+Shift+Z",
        "Ctrl+Alt+Q",
    ];

    #[test]
    fn a_page_keeps_what_types_and_edits() {
        let kept = kept_from_page(APP, false, PaneModifier::Alt, true);
        let has =
            |key: &str, ctrl, alt, shift| kept.contains(&spelled(key, ctrl, alt, shift, false));
        assert!(has("k", true, false, false) && has("w", true, false, false));
        assert!(has("left", false, true, false) && has("h", true, false, true));
        assert!(has("tab", true, false, false) && has("pagedown", true, false, false));
        // The browser's own: + is Ctrl and Shift and = on a US keyboard, whose Shift Windows folds.
        assert!(has("f", true, false, false) && has("f5", false, false, false));
        assert!(has("+", true, false, false) && has("=", true, false, false));
        assert!(has("f5", false, false, true) && has("f12", false, false, false));
        for (key, ctrl, alt, shift) in [
            ("c", true, false, false),
            ("v", true, false, false),
            ("z", true, false, true),
            ("q", true, true, false),
            ("a", false, false, false),
            ("a", false, false, true),
            ("left", true, false, false),
            ("enter", false, false, false),
            // Alt and an arrow go between panes, so it is no Back, and Forward has no key.
            ("right", false, true, false),
        ] {
            assert!(!has(key, ctrl, alt, shift), "{key}");
        }
    }

    #[test]
    fn every_key_of_the_browser_is_spelled_as_one_arrives() {
        for (mac, pane) in [
            (false, PaneModifier::Alt),
            (false, PaneModifier::CtrlShift),
            (true, PaneModifier::Cmd),
        ] {
            for key in PageKey::ALL {
                for chord in key.chords(mac, pane) {
                    assert!(crate::keybindings::is_well_formed_chord(chord), "{chord}");
                    assert!(may_be_kept(chord, mac), "{chord}");
                }
            }
        }
    }
}
