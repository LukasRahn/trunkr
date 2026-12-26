//! Pane names: the rules for one somebody gives, the handle agents call a pane by, and the first
//! names every new pane had before they came from the work. Plus the session colours of the pane
//! header menu.

use serde_json::{Value, json};

use crate::chrome::Rgba;

/// What a new pane was called until names came from the work: a layout saved then still has them.
const FIRST_NAMES: [&str; 64] = [
    "Gustav",
    "Friedrich",
    "Wilhelm",
    "Otto",
    "Heinrich",
    "Ludwig",
    "Konrad",
    "Bruno",
    "Hugo",
    "Kurt",
    "Emil",
    "Karl",
    "Hermann",
    "Walter",
    "Ernst",
    "Fritz",
    "Reinhold",
    "Siegfried",
    "Bernhard",
    "Dietrich",
    "Gottfried",
    "Rudolf",
    "Albrecht",
    "Werner",
    "Horst",
    "Günther",
    "Theodor",
    "Wolfgang",
    "Georg",
    "Manfred",
    "Norbert",
    "Egon",
    "Alois",
    "Ottmar",
    "Kaspar",
    "Balthasar",
    "Melchior",
    "Wendelin",
    "Sepp",
    "Adelheid",
    "Hildegard",
    "Gertrud",
    "Wilhelmine",
    "Bertha",
    "Frieda",
    "Käthe",
    "Ottilie",
    "Mathilde",
    "Elfriede",
    "Irmgard",
    "Waltraud",
    "Hedwig",
    "Gisela",
    "Ingeborg",
    "Brunhilde",
    "Kunigunde",
    "Roswitha",
    "Herta",
    "Gudrun",
    "Adele",
    "Auguste",
    "Wilma",
    "Cäcilie",
    "Walburga",
];

/// The note a leaf keeps beside its name (`nameBy`, #553): who gave it (`"user"`: typed it;
/// `"agent"`: its `name_pane`; `"title"`: Trunkr, from a session's title or a hand-off;
/// `"server"`: Trunkr, from the server the pane is on), the name itself, and for one that is about a
/// conversation that one's id: the name goes with it. The name is in it so that the note ends with the name: a rename that
/// knows no note leaves it in the leaf, where it then says nothing.
pub fn name_note(by: &str, name: &str, sid: Option<&str>) -> Value {
    match sid {
        Some(sid) => json!({"by": by, "name": name, "sid": sid}),
        None => json!({"by": by, "name": name}),
    }
}

/// Whether `name` is one a new pane got before names came from the work ("Gustav", "Gustav 2"): with
/// no note on it nobody chose it, and the pane counts as unnamed.
pub fn is_first_name(name: &str) -> bool {
    let numbered = name.rsplit_once(' ').filter(|(_, n)| n.parse::<u32>().is_ok());
    FIRST_NAMES.contains(&numbered.map_or(name, |(base, _)| base))
}

/// What agents call a pane by: the `given` name while no other pane has it (`alone`), else what kind
/// of pane it is with its `number`, which no other pane of the window has ("Terminal 1",
/// "Claude Code 2").
pub fn handle(given: Option<&str>, alone: bool, kind: &str, number: u64) -> String {
    match given {
        Some(name) if alone => name.to_owned(),
        Some(name) => format!("{name} {number}"),
        None => format!("{kind} {number}"),
    }
}

/// `name`, or with a number behind it that `taken` has not: "Fix login (2)".
pub fn free_pane_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let numbered = (2..).map(|n| format!("{name} ({n})"));
    let mut names = std::iter::once(name.to_owned()).chain(numbered);
    names.find(|name| !taken(name)).unwrap_or_default()
}

/// The longest name the user can give a pane (`MAX_PANE_NAME_LEN`), in UTF-16 units as JavaScript
/// counts. The header cuts it with "…" and shows it whole on hover.
pub const MAX_PANE_NAME_LEN: usize = 100;

/// The longest name an agent or a session's title gives a pane: a short title (#1184), long enough
/// that the word that matters is in it.
pub const AGENT_PANE_NAME_LEN: usize = 48;

/// What a rename says when the typed name was longer than a pane name may be (#1184).
pub const NAME_CUT: &str = "Name cut to 100 characters";

/// A typed name trimmed, then cut to [`MAX_PANE_NAME_LEN`] (`clampPaneName`); empty for a blank
/// one, which the caller takes as "no change". Where JavaScript's `slice` would cut a surrogate
/// pair in half, the whole character goes; a space the cut leaves at the end goes too.
pub fn clamp_pane_name(raw: &str) -> String {
    clamp_to(raw, MAX_PANE_NAME_LEN)
}

/// [`clamp_pane_name`] to an agent's [`AGENT_PANE_NAME_LEN`]. Where that cuts, it ends with a whole
/// word that says something, if it has one: what is left reads as a title.
pub fn clamp_agent_pane_name(raw: &str) -> String {
    let mut cut = clamp_to(raw, AGENT_PANE_NAME_LEN);
    let rest = &raw.trim()[cut.len()..];
    let mut inside = rest.starts_with(|c: char| !c.is_whitespace());
    while let Some((words, last)) = cut.rsplit_once(' ')
        && !rest.is_empty()
        && (std::mem::take(&mut inside) || says_little(last))
    {
        cut = words.trim_end().to_owned();
    }
    cut
}

/// Whether a name that was cut does not end with `word`: nobody misses it there.
pub fn says_little(word: &str) -> bool {
    const SMALL: [&str; 24] = [
        "a", "an", "and", "are", "as", "at", "by", "every", "for", "from", "in", "into", "is",
        "of", "on", "or", "so", "that", "the", "their", "to", "when", "which", "with",
    ];
    SMALL.iter().any(|small| small.eq_ignore_ascii_case(word))
}

/// Whether [`clamp_pane_name`] cuts `raw` (#1184): the user is told.
pub fn pane_name_cut(raw: &str) -> bool {
    clamp_pane_name(raw) != raw.trim()
}

fn clamp_to(raw: &str, max: usize) -> String {
    let mut units = 0;
    let cut: String = raw
        .trim()
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= max
        })
        .collect();
    cut.trim_end().to_owned()
}

/// The session colours of the pane header menu as a leaf's `color` holds them.
pub const SESSION_COLORS: [&str; 7] = [
    "#5fa3a3", // teal
    "#d98a8a", // coral
    "#d9b06c", // amber
    "#7bbf8f", // green
    "#6f9bd1", // blue
    "#a78bd0", // purple
    "#9a9a9a", // gray
];

/// A leaf's `color` as a colour to draw: `#rgb` or `#rrggbb` (any case); `None` for anything else
/// (a hand-edited config can hold a CSS name, which this app does not know).
pub fn session_rgba(color: &str) -> Option<Rgba> {
    let hex = color.strip_prefix('#')?;
    // `from_str_radix` takes a leading sign, which no colour has.
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        // #abc is #aabbcc: each nibble doubled.
        3 => {
            Some(Rgba::hex((v >> 8 & 0xf) * 0x11_0000 + (v >> 4 & 0xf) * 0x1100 + (v & 0xf) * 0x11))
        }
        6 => Some(Rgba::hex(v)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_names_of_old_are_told_from_given_ones() {
        assert!(is_first_name("Gustav") && is_first_name("Käthe") && is_first_name("Gustav 12"));
        assert!(!is_first_name("Backend") && !is_first_name("Gustav x") && !is_first_name(""));
        assert!(!is_first_name("gustav"), "typed by the user");
    }

    #[test]
    fn a_handle_names_one_pane() {
        assert_eq!(handle(Some("Backend"), true, "Terminal", 3), "Backend");
        assert_eq!(handle(Some("Backend"), false, "Terminal", 3), "Backend 3");
        assert_eq!(handle(None, true, "Claude Code", 2), "Claude Code 2");
        let taken = |name: &str| ["Fix login", "Fix login (2)"].contains(&name);
        assert_eq!(free_pane_name("Fix login", taken), "Fix login (3)");
        assert_eq!(free_pane_name("Fix", taken), "Fix");
    }

    #[test]
    fn a_typed_name_is_trimmed_then_cut() {
        assert_eq!(clamp_pane_name("  Frontend UI  "), "Frontend UI");
        assert_eq!(clamp_pane_name("   "), "");
        assert_eq!(clamp_pane_name(&"x".repeat(180)), "x".repeat(MAX_PANE_NAME_LEN));
        // Leading spaces do not eat the budget.
        assert_eq!(clamp_agent_pane_name(&format!("   {}", "a".repeat(60))), "a".repeat(48));
        // Counted as JavaScript counts: an emoji is two units, and is never cut in half.
        assert_eq!(clamp_agent_pane_name(&"😀".repeat(30)), "😀".repeat(24));
        assert_eq!(clamp_agent_pane_name(&format!("{}😀", "a".repeat(47))), "a".repeat(47));
        assert_eq!(clamp_agent_pane_name(&"ä".repeat(60)), "ä".repeat(48));
    }

    #[test]
    fn an_agents_name_ends_with_a_whole_word() {
        let long = "Add a coupon field to the checkout and to the order confirmation";
        assert_eq!(clamp_agent_pane_name(long), "Add a coupon field to the checkout");
        let fits = "Add a coupon field to the checkout";
        assert_eq!(clamp_agent_pane_name(fits), fits);
        // The cut falls right behind a word.
        let edge = format!("{} b", "a".repeat(48));
        assert_eq!(clamp_agent_pane_name(&edge), "a".repeat(48));
    }

    /// #1184: WHEN a name is too long to keep THEN the user is told, and no trailing
    /// space stays; a long name up to the limit is kept whole.
    #[test]
    fn a_long_name_is_kept_and_a_cut_leaves_no_space() {
        let long = "A pane name that is extraordinarily long and still readable";
        assert_eq!(clamp_pane_name(long), long);
        assert!(!pane_name_cut(long) && !pane_name_cut("  Spaced  "));
        let words = format!("{} tail", "a".repeat(99));
        assert_eq!(clamp_pane_name(&words), "a".repeat(99), "a trailing space stayed");
        assert!(pane_name_cut(&words));
    }

    #[test]
    fn session_colours_read_back() {
        assert_eq!(session_rgba("#5fa3a3"), Some(Rgba::hex(0x5fa3a3)));
        assert_eq!(session_rgba("#ABC"), Some(Rgba::hex(0xaabbcc)));
        for bad in ["red", "#12345", "#gggggg", "5fa3a3", "", "#", "#+1+1+1"] {
            assert_eq!(session_rgba(bad), None, "{bad}");
        }
        assert!(SESSION_COLORS.iter().all(|c| session_rgba(c).is_some()));
    }
}
