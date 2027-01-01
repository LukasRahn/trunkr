//! The keys of a chat's message field. No setting moves them, and none of them is kept from a
//! shortcut of the user's own: an action set to one has it there too. The Keyboard page lists them,
//! and the line that names a held modifier's chords says what they do.

use crate::chord_hints::{HeldModifier, HintRow, Mods};

/// One of them, as the Keyboard page has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatKey {
    pub name: &'static str,
    pub keys: &'static str,
    /// Only while nothing is written.
    pub empty: bool,
    /// What the chords' line says it did; none for a key without a modifier it names.
    hint: Option<&'static str>,
}

const fn key(name: &'static str, keys: &'static str) -> ChatKey {
    ChatKey { name, keys, empty: false, hint: None }
}

const fn hinted(name: &'static str, keys: &'static str, hint: &'static str) -> ChatKey {
    ChatKey { hint: Some(hint), ..key(name, keys) }
}

const fn in_empty(key: ChatKey) -> ChatKey {
    ChatKey { empty: true, ..key }
}

/// All of them, in the order the page lists them.
pub fn chat_keys(mac: bool) -> [ChatKey; 11] {
    // The two that Cmd would take to the pane on a Mac are Ctrl's there too.
    let (now, changes) = ("Ctrl+Enter", "Ctrl+D");
    let find = if mac { "Cmd+F" } else { "Ctrl+F" };
    // macOS keeps Ctrl with the arrows for itself (Mission Control); a chat takes either.
    let (messages, marks) = match mac {
        true => ("Alt+Up, Alt+Down", "Alt+Shift+Up, Alt+Shift+Down"),
        false => ("Ctrl+Up, Ctrl+Down", "Ctrl+Shift+Up, Ctrl+Shift+Down"),
    };
    [
        key("New line", "Shift+Enter"),
        hinted("Send without waiting for the turn", now, "sends now"),
        in_empty(key("Send the next waiting message now", now)),
        in_empty(key("Edit the last waiting message", "Up")),
        in_empty(key("More or less effort", "Shift+Up, Shift+Down")),
        key("Next permission mode", "Shift+Tab"),
        key("Stop", "Esc, Esc"),
        hinted("Your message before or after", messages, "your messages"),
        key("Page or pin before or after", marks),
        hinted("Find in the chat", find, "finds in the chat"),
        hinted("Changes of the last turn", changes, "shows the changes"),
    ]
}

/// `held` with what the held modifiers `mods` do in a chat's field. Not for a Mac's Option, which is
/// held to type `@` as well.
pub fn with_chat(held: Option<HeldModifier>, mods: Mods, mac: bool) -> Option<HeldModifier> {
    let label = match mods {
        Mods { ctrl: true, alt: false, shift: false, meta: false } => "Ctrl",
        Mods { ctrl: false, alt: false, shift: false, meta: true } if mac => "Cmd",
        _ => return held,
    };
    let rows = chat_keys(mac).into_iter().filter_map(|key| {
        let combos = key.keys.split(", ").filter_map(|chord| chord.strip_prefix(label));
        let combos: Vec<Vec<String>> =
            combos.map(|rest| vec![rest.trim_start_matches('+').to_owned()]).collect();
        (!combos.is_empty()).then_some(HintRow { combos, desc: key.hint? })
    });
    let mut held = held.unwrap_or_else(|| HeldModifier { label: label.into(), rows: Vec::new() });
    // A shortcut set to one of them is what it does.
    let taken =
        |row: &HintRow| held.rows.iter().any(|r| r.combos.iter().any(|c| row.combos.contains(c)));
    let rows: Vec<HintRow> = rows.filter(|row| !taken(row)).collect();
    held.rows.extend(rows);
    (!held.rows.is_empty()).then_some(held)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chord_hints::resolve_chord;

    const CTRL: Mods = Mods { ctrl: true, alt: false, shift: false, meta: false };

    /// WHEN Ctrl is held in a chat THEN the line knows what its keys do there, but for one the user
    /// set a shortcut of their own to.
    #[test]
    fn a_held_modifier_names_the_chats_keys() {
        let held = with_chat(None, CTRL, false).unwrap();
        let does = |key, held: &HeldModifier| {
            resolve_chord(key, CTRL, held).and_then(|(_, row)| row.map(|row| row.desc))
        };
        assert_eq!(does("enter", &held), Some("sends now"));
        assert_eq!(does("up", &held), Some("your messages"));
        assert_eq!(does("j", &held), None);
        let own = HintRow { combos: vec![vec!["Enter".into()]], desc: "splits" };
        let own = HeldModifier { label: "Ctrl".into(), rows: vec![own] };
        assert_eq!(does("enter", &with_chat(Some(own), CTRL, false).unwrap()), Some("splits"));
        assert_eq!(with_chat(None, Mods { alt: true, ..Mods::default() }, false), None);
    }

    /// WHEN the app runs on a Mac THEN no key of a chat is named that macOS takes before it: Ctrl with
    /// an arrow shows all windows there.
    #[test]
    fn a_mac_names_keys_that_reach_the_chat() {
        let all = chat_keys(true).map(|key| key.keys);
        let taken = |chord: &str| chord.starts_with("Ctrl") && chord.ends_with(['p', 'n']);
        assert!(!all.iter().flat_map(|keys| keys.split(", ")).any(taken), "{all:?}");
        assert!(all.contains(&"Alt+Up, Alt+Down"));
        let held = with_chat(None, CTRL, true).unwrap();
        let does = |key| resolve_chord(key, CTRL, &held).and_then(|(_, row)| Some(row?.desc));
        assert_eq!((does("up"), does("enter")), (None, Some("sends now")));
    }
}
