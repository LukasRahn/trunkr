//! Turns a key press into the bytes a shell expects, following xterm.

/// A key press, independent of the UI toolkit.
pub struct Key<'a> {
    /// The key's name: "a", "enter", "left", "f5", ...
    pub name: &'a str,
    /// What the key types with the current layout and modifiers, if anything.
    pub typed: Option<&'a str>,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Cmd on macOS, the Windows key on Windows: always the app's, never the shell's.
    pub platform: bool,
    /// The layout needs the modifiers to type `typed` (AltGr on Windows): send it as it is.
    pub layout_char: bool,
    /// A Mac's keys: Option types the layout's characters, a bare Option+arrow moves by word.
    pub mac: bool,
}

/// The Kitty keyboard protocol's flag "disambiguate escape codes" (#1153): Esc, and a key with
/// Ctrl or Alt or a modified Enter, Tab or Backspace, are sent as `CSI <code>;<mods> u`.
pub const KITTY_DISAMBIGUATE: u8 = 1;

/// The bytes for `key`, or `None` when the shell gets nothing (a lone modifier, a Cmd chord).
/// `app_cursor` is the terminal's application cursor mode (DECCKM).
pub fn encode(key: &Key<'_>, app_cursor: bool) -> Option<Vec<u8>> {
    encode_for(key, app_cursor, 0)
}

/// [`encode`] for a terminal whose program turned on the Kitty keyboard protocol's flags
/// `keyboard` (#1153; 0: none, every key as xterm sends it). Only "disambiguate escape codes" is
/// followed: a program that asks for more (event types, alternate keys, all keys as escape codes,
/// associated text: 2, 4, 8, 16) gets its keys as that flag has them, and its text as text.
pub fn encode_for(key: &Key<'_>, app_cursor: bool, keyboard: u8) -> Option<Vec<u8>> {
    if key.platform {
        return None;
    }
    if (key.layout_char || option_types(key))
        && let Some(typed) = key.typed
    {
        return Some(typed.as_bytes().to_vec());
    }
    let name = key.name.to_ascii_lowercase();
    if key.alt
        && !key.ctrl
        && !key.shift
        && let Some(sequence) = alt_arrow(&name, key.mac)
    {
        return Some(sequence.as_bytes().to_vec());
    }
    if let Some(sequence) = with_modifier_param(&name, modifier_param(key), app_cursor) {
        return Some(sequence.into_bytes());
    }
    if keyboard & KITTY_DISAMBIGUATE != 0
        && let Some(sequence) = kitty_disambiguated(&name, key)
    {
        return Some(sequence.into_bytes());
    }
    let base = match name.as_str() {
        "enter" => vec![b'\r'],
        "tab" if key.shift => return Some(b"\x1b[Z".to_vec()),
        "tab" => vec![b'\t'],
        "escape" => vec![0x1b],
        "backspace" if key.ctrl => vec![0x08],
        "backspace" => vec![0x7f],
        _ if key.ctrl => match control_byte(&name) {
            Some(byte) => vec![byte],
            None => key.typed?.as_bytes().to_vec(),
        },
        _ => key.typed?.as_bytes().to_vec(),
    };
    let mut bytes = if key.alt { vec![0x1b] } else { Vec::new() };
    bytes.extend(base);
    Some(bytes)
}

/// Shift+Enter alone in an agent's prompt: what that agent takes for a line break in any terminal,
/// where Enter would send the half-written message. `agent` runs in the pane, by its id in
/// [`crate::agents`]; `composer`: Claude Code's prompt is on screen, whoever says that it runs.
/// `None`: the key is what it always is, as in a shell, in a question of Claude Code's and in an
/// agent this was not tried with.
pub fn line_break(
    key: &Key<'_>,
    agent: Option<&str>,
    composer: impl FnOnce() -> bool,
) -> Option<Vec<u8>> {
    let alone = key.shift && !key.ctrl && !key.alt && !key.platform;
    if !alone || !key.name.eq_ignore_ascii_case("enter") {
        return None;
    }
    let bytes: &[u8] = match agent {
        // Alt+Enter: Windows hands Codex a Ctrl+J as Ctrl+Enter, which it ignores.
        Some("codex") => b"\x1b\r",
        // Ctrl+J.
        Some("opencode") => b"\n",
        _ if composer() => b"\n",
        _ => return None,
    };
    Some(bytes.to_vec())
}

/// Whether `key` only types its text: the shell would get exactly what the layout types. Such a
/// key is left to the system's text input, which composes dead keys (`^` then `e` is `ê`) and
/// runs the IME; its text then arrives as typed text, not as this key.
pub fn types_text(key: &Key<'_>, app_cursor: bool) -> bool {
    types_text_for(key, app_cursor, 0)
}

/// [`types_text`] under the Kitty keyboard protocol's flags `keyboard` ([`encode_for`]).
pub fn types_text_for(key: &Key<'_>, app_cursor: bool, keyboard: u8) -> bool {
    let Some(typed) = key.typed.filter(|t| !t.chars().any(char::is_control)) else { return false };
    // The system would type Option+Space as a no-break space, which breaks a command line typed
    // with Option still held (`| grep` after Option+7): the pane sends a plain space itself.
    let option_space = option_types(key) && key.name.eq_ignore_ascii_case("space");
    let sent = encode_for(key, app_cursor, keyboard);
    !option_space && sent.is_some_and(|bytes| bytes == typed.as_bytes())
}

/// A key as the Kitty keyboard protocol's "disambiguate escape codes" sends it (#1153):
/// `CSI <code>;<mods> u`, the code the key's own (unshifted) character, or Esc's, Enter's, Tab's
/// or Backspace's. `None` for a key it leaves as xterm sends it: a plain Enter, Tab or
/// Backspace, a key that types its text with no modifier or Shift alone, one it has no code for.
fn kitty_disambiguated(name: &str, key: &Key<'_>) -> Option<String> {
    let m = modifier_param(key);
    let code = match name {
        "escape" => 27,
        "enter" if m > 1 => 13,
        "tab" if m > 1 => 9,
        "backspace" if m > 1 => 127,
        "enter" | "tab" | "backspace" => return None,
        _ if !key.ctrl && !key.alt => return None,
        "space" => 32,
        _ => {
            let mut chars = name.chars();
            let c = chars.next().filter(|_| chars.next().is_none())?;
            if c.is_control() {
                return None;
            }
            u32::from(c)
        }
    };
    Some(if m == 1 { format!("\x1b[{code}u") } else { format!("\x1b[{code};{m}u") })
}

/// Shift+PageUp/PageDown, no other modifier: a page through the scrollback, as in xterm.js; the
/// shell never gets them. `Some(true)` pages back, `Some(false)` forward. On the alternate screen
/// (no scrollback) they stay the program's, as alacritty has them: tmux and vim bind them.
pub fn scrollback_page(key: &Key<'_>, alt_screen: bool) -> Option<bool> {
    if alt_screen || !key.shift || key.ctrl || key.alt || key.platform {
        return None;
    }
    match key.name.to_ascii_lowercase().as_str() {
        "pageup" => Some(true),
        "pagedown" => Some(false),
        _ => None,
    }
}

/// On a Mac Option is a level of the layout, as AltGr is on Windows: Option+L types `@` on a German
/// layout (#560). A key whose text is a control (Enter, Tab) or that has none
/// (arrows, Backspace) keeps its sequence.
fn option_types(key: &Key<'_>) -> bool {
    key.mac && key.alt && !key.ctrl && key.typed.is_some_and(|t| !t.chars().any(char::is_control))
}

/// A bare Alt/Option + arrow: xterm.js 5.5's word move. Shells bind Ctrl+arrow and, on macOS,
/// readline's `ESC b` / `ESC f`, never `ESC[1;3D`; Up and Down stay as they are on macOS.
fn alt_arrow(name: &str, mac: bool) -> Option<&'static str> {
    Some(match (name, mac) {
        ("left", true) => "\x1bb",
        ("right", true) => "\x1bf",
        ("left", false) => "\x1b[1;5D",
        ("right", false) => "\x1b[1;5C",
        ("up", false) => "\x1b[1;5A",
        ("down", false) => "\x1b[1;5B",
        _ => return None,
    })
}

/// xterm's modifier parameter: 1 + shift + 2 * alt + 4 * ctrl.
fn modifier_param(key: &Key<'_>) -> u8 {
    1 + u8::from(key.shift) + 2 * u8::from(key.alt) + 4 * u8::from(key.ctrl)
}

/// Keys whose sequence carries the modifiers inside it rather than as an ESC prefix.
fn with_modifier_param(name: &str, m: u8, app_cursor: bool) -> Option<String> {
    let tilde = match name {
        "insert" => Some(2),
        "delete" => Some(3),
        "pageup" => Some(5),
        "pagedown" => Some(6),
        "f5" => Some(15),
        "f6" => Some(17),
        "f7" => Some(18),
        "f8" => Some(19),
        "f9" => Some(20),
        "f10" => Some(21),
        "f11" => Some(23),
        "f12" => Some(24),
        _ => None,
    };
    if let Some(n) = tilde {
        return Some(if m == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{m}~") });
    }
    let (letter, always_ss3) = match name {
        "up" => ('A', false),
        "down" => ('B', false),
        "right" => ('C', false),
        "left" => ('D', false),
        "home" => ('H', false),
        "end" => ('F', false),
        "f1" => ('P', true),
        "f2" => ('Q', true),
        "f3" => ('R', true),
        "f4" => ('S', true),
        _ => return None,
    };
    Some(if m > 1 {
        format!("\x1b[1;{m}{letter}")
    } else if app_cursor || always_ss3 {
        format!("\x1bO{letter}")
    } else {
        format!("\x1b[{letter}")
    })
}

/// Ctrl plus a key: the C0 control byte xterm sends for it.
fn control_byte(name: &str) -> Option<u8> {
    match name {
        "space" | "2" | "@" => Some(0),
        "[" | "3" => Some(0x1b),
        "\\" | "4" => Some(0x1c),
        "]" | "5" => Some(0x1d),
        "6" | "^" => Some(0x1e),
        "-" | "_" | "7" | "/" => Some(0x1f),
        _ => match name.as_bytes() {
            [c @ b'a'..=b'z'] => Some(c - b'a' + 1),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{
        KITTY_DISAMBIGUATE, Key, alt_arrow, encode, encode_for, line_break, scrollback_page,
        types_text, types_text_for,
    };

    fn key<'a>(name: &'a str, typed: Option<&'a str>) -> Key<'a> {
        Key {
            name,
            typed,
            ctrl: false,
            alt: false,
            shift: false,
            platform: false,
            layout_char: false,
            mac: false,
        }
    }

    fn bytes(key: Key<'_>) -> Option<Vec<u8>> {
        encode(&key, false)
    }

    #[test]
    fn typed_characters_go_through_as_utf8() {
        assert_eq!(bytes(key("a", Some("a"))), Some(b"a".to_vec()));
        assert_eq!(bytes(Key { shift: true, ..key("a", Some("A")) }), Some(b"A".to_vec()));
        assert_eq!(bytes(key("[", Some("ü"))), Some("ü".as_bytes().to_vec()));
        assert_eq!(bytes(key("space", Some(" "))), Some(b" ".to_vec()));
    }

    #[test]
    fn editing_keys() {
        assert_eq!(bytes(key("enter", None)), Some(b"\r".to_vec()));
        assert_eq!(bytes(key("tab", None)), Some(b"\t".to_vec()));
        assert_eq!(bytes(Key { shift: true, ..key("tab", None) }), Some(b"\x1b[Z".to_vec()));
        assert_eq!(bytes(key("escape", None)), Some(b"\x1b".to_vec()));
        assert_eq!(bytes(key("backspace", None)), Some(b"\x7f".to_vec()));
        assert_eq!(bytes(Key { ctrl: true, ..key("backspace", None) }), Some(b"\x08".to_vec()));
    }

    /// Shift+Enter in an agent's prompt breaks the line; every other key, and the same key in a
    /// shell, a question of Claude Code's or an unknown agent, stays what it is.
    #[test]
    fn shift_enter_breaks_the_line_in_an_agents_prompt() {
        let shift_enter = || Key { shift: true, ..key("enter", Some("\n")) };
        let taken = |key: Key<'_>, agent, composer| line_break(&key, agent, || composer);
        for (agent, composer, breaks) in [
            (Some("claude"), true, Some(&b"\n"[..])),
            (Some("claude"), false, None),
            // Typed into the shell: its prompt shows before it says a word.
            (None, true, Some(b"\n")),
            (None, false, None),
            (Some("codex"), false, Some(b"\x1b\r")),
            (Some("opencode"), false, Some(b"\n")),
            (Some("gemini"), false, None),
        ] {
            let sent = taken(shift_enter(), agent, composer);
            assert_eq!(sent.as_deref(), breaks, "{agent:?} {composer}");
        }
        for other in [
            key("enter", Some("\n")),
            Key { ctrl: true, ..shift_enter() },
            Key { alt: true, ..shift_enter() },
            Key { platform: true, ..shift_enter() },
            Key { shift: true, ..key("tab", None) },
        ] {
            assert_eq!(taken(other, Some("codex"), true), None);
        }
        // The Enter it is everywhere else.
        assert_eq!(bytes(shift_enter()), Some(b"\r".to_vec()));
    }

    #[test]
    fn ctrl_sends_the_control_byte() {
        assert_eq!(bytes(Key { ctrl: true, ..key("c", None) }), Some(b"\x03".to_vec()));
        assert_eq!(bytes(Key { ctrl: true, ..key("C", None) }), Some(b"\x03".to_vec()));
        assert_eq!(bytes(Key { ctrl: true, ..key("space", None) }), Some(b"\x00".to_vec()));
        assert_eq!(bytes(Key { ctrl: true, ..key("[", None) }), Some(b"\x1b".to_vec()));
    }

    #[test]
    fn alt_prefixes_escape() {
        assert_eq!(bytes(Key { alt: true, ..key("x", Some("x")) }), Some(b"\x1bx".to_vec()));
        assert_eq!(bytes(Key { alt: true, ..key("enter", None) }), Some(b"\x1b\r".to_vec()));
        assert_eq!(
            bytes(Key { alt: true, ctrl: true, ..key("c", None) }),
            Some(b"\x1b\x03".to_vec())
        );
    }

    #[test]
    fn altgr_types_the_layout_character() {
        let altgr_q = Key { ctrl: true, alt: true, layout_char: true, ..key("q", Some("@")) };
        assert_eq!(bytes(altgr_q), Some(b"@".to_vec()));
    }

    /// #560: on a German Mac Option+L is `@`, Option+5 `[`, Option+7 `|`, Option+N a dead `~`.
    #[test]
    fn option_types_the_layout_character_on_a_mac() {
        let option = |name, typed| Key { alt: true, mac: true, ..key(name, typed) };
        // gpui reports Option+Shift+7 (`\`) as `/`, its Shift level, with Shift cleared.
        let typing = [("l", "@"), ("5", "["), ("7", "|"), ("/", "\\"), ("n", "~"), ("e", "€")];
        for (name, typed) in typing {
            assert_eq!(bytes(option(name, Some(typed))), Some(typed.as_bytes().to_vec()), "{name}");
            // Left to the system's text input, which composes the dead keys.
            assert!(types_text(&option(name, Some(typed)), false), "{name}");
        }
        // A plain space, sent by the pane: the text input would type a no-break space.
        assert_eq!(bytes(option("space", Some(" "))), Some(b" ".to_vec()));
        assert!(!types_text(&option("space", Some(" ")), false));
        // A key with no text, or a control as its text, keeps its sequence.
        assert_eq!(bytes(option("left", None)), Some(b"\x1bb".to_vec()));
        assert_eq!(bytes(option("backspace", None)), Some(b"\x1b\x7f".to_vec()));
        assert_eq!(bytes(option("enter", Some("\n"))), Some(b"\x1b\r".to_vec()));
        assert_eq!(bytes(option("tab", Some("\t"))), Some(b"\x1b\t".to_vec()));
        assert!(!types_text(&option("enter", Some("\n")), false));
        // With Ctrl or Cmd it stays a chord.
        assert_eq!(bytes(Key { ctrl: true, ..option("c", Some("ç")) }), Some(b"\x1b\x03".to_vec()));
        assert_eq!(bytes(Key { platform: true, ..option("l", Some("@")) }), None);
        // Windows and Linux: Alt still puts ESC in front.
        assert_eq!(bytes(Key { mac: false, ..option("l", Some("@")) }), Some(b"\x1b@".to_vec()));
    }

    #[test]
    fn cursor_keys_follow_application_cursor_mode() {
        assert_eq!(bytes(key("up", None)), Some(b"\x1b[A".to_vec()));
        assert_eq!(encode(&key("up", None), true), Some(b"\x1bOA".to_vec()));
        assert_eq!(bytes(key("home", None)), Some(b"\x1b[H".to_vec()));
    }

    #[test]
    fn modifiers_become_a_parameter() {
        assert_eq!(bytes(Key { ctrl: true, ..key("left", None) }), Some(b"\x1b[1;5D".to_vec()));
        // A modified cursor key is CSI even in application cursor mode.
        assert_eq!(
            encode(&Key { shift: true, ..key("up", None) }, true),
            Some(b"\x1b[1;2A".to_vec())
        );
        assert_eq!(bytes(Key { shift: true, ..key("delete", None) }), Some(b"\x1b[3;2~".to_vec()));
        assert_eq!(bytes(Key { ctrl: true, ..key("f5", None) }), Some(b"\x1b[15;5~".to_vec()));
    }

    #[test]
    fn function_and_navigation_keys() {
        assert_eq!(bytes(key("f1", None)), Some(b"\x1bOP".to_vec()));
        assert_eq!(bytes(key("f12", None)), Some(b"\x1b[24~".to_vec()));
        assert_eq!(bytes(key("pageup", None)), Some(b"\x1b[5~".to_vec()));
        assert_eq!(bytes(key("delete", None)), Some(b"\x1b[3~".to_vec()));
    }

    #[test]
    fn shift_page_keys_page_through_the_scrollback() {
        let shift = |name| Key { shift: true, ..key(name, None) };
        let page = |k: Key<'_>| scrollback_page(&k, false);
        assert_eq!(page(shift("pageup")), Some(true));
        assert_eq!(page(shift("pagedown")), Some(false));
        // Without Shift, or with another modifier too, the key is the program's.
        assert_eq!(page(key("pageup", None)), None);
        assert_eq!(page(Key { ctrl: true, ..shift("pageup") }), None);
        assert_eq!(page(Key { alt: true, ..shift("pagedown") }), None);
        assert_eq!(page(Key { platform: true, ..shift("pageup") }), None);
        assert_eq!(page(shift("up")), None);
        // On the alternate screen the program gets them (tmux's `S-PPage`, vim's `<S-PageUp>`).
        assert_eq!(scrollback_page(&shift("pageup"), true), None);
        assert_eq!(bytes(shift("pageup")), Some(b"\x1b[5;2~".to_vec()));
        assert_eq!(bytes(shift("pagedown")), Some(b"\x1b[6;2~".to_vec()));
    }

    /// xterm.js 5.5's mapping.
    #[test]
    fn a_bare_alt_arrow_is_a_word_move() {
        assert_eq!(alt_arrow("left", true), Some("\x1bb"));
        assert_eq!(alt_arrow("right", true), Some("\x1bf"));
        // macOS leaves Up and Down to the modifier parameter, as 5.5 did.
        assert_eq!(alt_arrow("up", true), None);
        assert_eq!(alt_arrow("down", true), None);
        assert_eq!(alt_arrow("left", false), Some("\x1b[1;5D"));
        assert_eq!(alt_arrow("right", false), Some("\x1b[1;5C"));
        assert_eq!(alt_arrow("up", false), Some("\x1b[1;5A"));
        assert_eq!(alt_arrow("down", false), Some("\x1b[1;5B"));
        assert_eq!(alt_arrow("b", false), None);
        // Through `encode`, on both platforms.
        for mac in [false, true] {
            let alt = |name| Key { alt: true, mac, ..key(name, None) };
            let left: &[u8] = if mac { b"\x1bb" } else { b"\x1b[1;5D" };
            assert_eq!(bytes(alt("left")).as_deref(), Some(left));
            let up: &[u8] = if mac { b"\x1b[1;3A" } else { b"\x1b[1;5A" };
            assert_eq!(bytes(alt("up")).as_deref(), Some(up));
            // Only a bare Alt: every other combination keeps xterm's sequence.
            assert_eq!(bytes(Key { shift: true, ..alt("left") }), Some(b"\x1b[1;4D".to_vec()));
            assert_eq!(bytes(Key { ctrl: true, ..alt("left") }), Some(b"\x1b[1;7D".to_vec()));
            assert_eq!(bytes(Key { platform: true, ..alt("left") }), None);
            assert_eq!(bytes(Key { mac, ..key("left", None) }), Some(b"\x1b[D".to_vec()));
        }
        assert_eq!(bytes(Key { alt: true, ..key("b", Some("b")) }), Some(b"\x1bb".to_vec()));
    }

    #[test]
    fn the_shell_gets_nothing_for_app_chords_and_lone_modifiers() {
        assert_eq!(bytes(Key { platform: true, ..key("c", Some("c")) }), None);
        assert_eq!(bytes(key("shift", None)), None);
    }

    #[test]
    fn plain_text_is_left_to_the_system_and_everything_else_is_a_key() {
        let text = |k: Key<'_>| types_text(&k, false);
        assert!(text(key("a", Some("a"))));
        assert!(text(Key { shift: true, ..key("a", Some("A")) }));
        assert!(text(key("space", Some(" "))));
        // A dead key, and AltGr's @ on a German layout: the layout needs the modifiers.
        assert!(text(Key { layout_char: true, ..key("6", Some("^")) }));
        let altgr = Key { ctrl: true, alt: true, layout_char: true, ..key("q", Some("@")) };
        assert!(text(altgr));
        // Alt prefixes ESC, Ctrl makes a control byte, the rest have sequences of their own.
        assert!(!text(Key { alt: true, ..key("x", Some("x")) }));
        assert!(!text(Key { ctrl: true, ..key("c", Some("c")) }));
        assert!(!text(Key { ctrl: true, ..key("space", Some(" ")) }));
        for name in ["enter", "tab", "escape", "backspace", "up", "f5"] {
            assert!(!text(key(name, None)), "{name}");
        }
        // macOS reports Tab with the text "\t": still a key, not text.
        assert!(!text(key("tab", Some("\t"))));
        assert!(!text(Key { platform: true, ..key("v", Some("v")) }));
    }

    fn kitty(key: Key<'_>) -> Option<String> {
        encode_for(&key, false, KITTY_DISAMBIGUATE).map(|b| String::from_utf8(b).unwrap())
    }

    /// #1153: WHEN a program turns the Kitty keyboard protocol on and the user presses
    /// Shift+Enter THEN it gets `ESC[13;2u`, not Enter; Ctrl+Enter and Ctrl+I are their own keys.
    #[test]
    fn the_kitty_protocol_tells_modified_keys_apart() {
        let shift = |name, typed| Key { shift: true, ..key(name, typed) };
        let ctrl = |name, typed| Key { ctrl: true, ..key(name, typed) };
        let alt = |name, typed| Key { alt: true, ..key(name, typed) };
        assert_eq!(kitty(shift("enter", Some("\r"))).as_deref(), Some("\x1b[13;2u"));
        assert_eq!(kitty(ctrl("enter", None)).as_deref(), Some("\x1b[13;5u"));
        assert_eq!(kitty(alt("enter", None)).as_deref(), Some("\x1b[13;3u"));
        assert_eq!(kitty(ctrl("i", None)).as_deref(), Some("\x1b[105;5u"));
        assert_eq!(kitty(ctrl("c", None)).as_deref(), Some("\x1b[99;5u"));
        assert_eq!(kitty(Key { shift: true, ..ctrl("a", None) }).as_deref(), Some("\x1b[97;6u"));
        assert_eq!(kitty(alt("x", Some("x"))).as_deref(), Some("\x1b[120;3u"));
        assert_eq!(kitty(ctrl("space", None)).as_deref(), Some("\x1b[32;5u"));
        assert_eq!(kitty(shift("tab", None)).as_deref(), Some("\x1b[9;2u"));
        assert_eq!(kitty(ctrl("backspace", None)).as_deref(), Some("\x1b[127;5u"));
        assert_eq!(kitty(key("escape", None)).as_deref(), Some("\x1b[27u"));
        // What stays as it was: plain Enter, Tab and Backspace, text, Shift's text, the keys
        // that already carry their modifiers, AltGr's and a Mac's Option's characters.
        assert_eq!(kitty(key("enter", Some("\r"))).as_deref(), Some("\r"));
        assert_eq!(kitty(key("tab", None)).as_deref(), Some("\t"));
        assert_eq!(kitty(key("backspace", None)).as_deref(), Some("\x7f"));
        assert_eq!(kitty(key("a", Some("a"))).as_deref(), Some("a"));
        assert_eq!(kitty(shift("a", Some("A"))).as_deref(), Some("A"));
        assert_eq!(kitty(ctrl("up", None)).as_deref(), Some("\x1b[1;5A"));
        assert_eq!(kitty(key("f5", None)).as_deref(), Some("\x1b[15~"));
        let altgr = Key { ctrl: true, alt: true, layout_char: true, ..key("q", Some("@")) };
        assert_eq!(kitty(altgr).as_deref(), Some("@"));
        let option = Key { alt: true, mac: true, ..key("l", Some("@")) };
        assert_eq!(kitty(option).as_deref(), Some("@"));
        assert_eq!(kitty(Key { platform: true, ..key("c", Some("c")) }), None);
        // Text still goes to the system's text input; a chord does not.
        let types = |k: Key<'_>| types_text_for(&k, false, KITTY_DISAMBIGUATE);
        assert!(types(key("a", Some("a"))) && types(shift("a", Some("A"))));
        assert!(!types(alt("x", Some("x"))));
    }
}
