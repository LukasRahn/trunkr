//! Pane names (Electron's `src/shared/names.ts`): an old German first name for every new pane, so
//! panes in a grid are easy to tell apart ("the Gustav terminal"), and the rule for a name the
//! user types. Plus the session colours of the pane header menu (`renderer/color-menu.ts`).

use std::collections::HashSet;

use serde_json::{Value, json};

use crate::chrome::Rgba;

/// Electron's list, in its order. Names with Nazi-era associations are left out on purpose.
pub const PANE_NAMES: [&str; 64] = [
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

/// A name not in `used`: a random free one while there is one, else a random base with the next
/// free number ("Gustav 2", "Gustav 3", ...). `rand` gives a number in `0..1`, as `Math.random`.
pub fn pick_name(used: &HashSet<String>, rand: impl FnOnce() -> f64) -> String {
    let free: Vec<&str> = PANE_NAMES.iter().copied().filter(|n| !used.contains(*n)).collect();
    let pool: &[&str] = if free.is_empty() { &PANE_NAMES } else { &free };
    let at = ((rand().clamp(0.0, 1.0) * pool.len() as f64) as usize).min(pool.len() - 1);
    let base = pool[at];
    if !free.is_empty() {
        return base.to_owned();
    }
    (2..).map(|n| format!("{base} {n}")).find(|name| !used.contains(name)).unwrap_or_default()
}

/// The note a leaf keeps beside its name (`nameBy`, #553): who gave it (`"user"`: typed it;
/// `"agent"`: its `name_pane`, or a name no title replaces, as a lane's branch; `"title"`:
/// Manifold, from a session's title or a hand-off), the name itself, and for an agent's the
/// session it was given in. The name is in it so that the note ends with the name: a rename that
/// knows no note (Electron's) leaves it in the leaf, where it then says nothing.
pub fn name_note(by: &str, name: &str, sid: Option<&str>) -> Value {
    match sid {
        Some(sid) => json!({"by": by, "name": name, "sid": sid}),
        None => json!({"by": by, "name": name}),
    }
}

/// Whether `name` is one a new pane gets ([`pick_name`]): nobody chose it.
pub fn is_first_name(name: &str) -> bool {
    let numbered = name.rsplit_once(' ').filter(|(_, n)| n.parse::<u32>().is_ok());
    PANE_NAMES.contains(&numbered.map_or(name, |(base, _)| base))
}

/// The longest name the user can give a pane (`MAX_PANE_NAME_LEN`), in UTF-16 units as
/// JavaScript counts. Since #1184 more than Electron's 32: the header cuts it with "…" and shows
/// it whole on hover.
pub const MAX_PANE_NAME_LEN: usize = 100;

/// The longest name an agent or a session's title gives a pane: a few words (#1184).
pub const AGENT_PANE_NAME_LEN: usize = 32;

/// What a rename says when the typed name was longer than a pane name may be (#1184).
pub const NAME_CUT: &str = "Name cut to 100 characters";

/// A typed name trimmed, then cut to [`MAX_PANE_NAME_LEN`] (`clampPaneName`); empty for a blank
/// one, which the caller takes as "no change". Where JavaScript's `slice` would cut a surrogate
/// pair in half, the whole character goes; a space the cut leaves at the end goes too.
pub fn clamp_pane_name(raw: &str) -> String {
    clamp_to(raw, MAX_PANE_NAME_LEN)
}

/// [`clamp_pane_name`] to an agent's [`AGENT_PANE_NAME_LEN`].
pub fn clamp_agent_pane_name(raw: &str) -> String {
    clamp_to(raw, AGENT_PANE_NAME_LEN)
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

/// The session colours of the pane header menu (`SESSION_COLORS`), as Electron writes them into
/// a leaf's `color`.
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

    fn set(names: &[&str]) -> HashSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn a_first_name_is_one_a_new_pane_gets() {
        assert!(is_first_name("Gustav") && is_first_name("Käthe") && is_first_name("Gustav 12"));
        assert!(!is_first_name("Backend") && !is_first_name("Gustav x") && !is_first_name(""));
        assert!(!is_first_name("gustav"), "typed by the user");
    }

    #[test]
    fn a_name_is_never_one_in_use() {
        assert_eq!(pick_name(&set(&[]), || 0.0), "Gustav");
        // rand 0 picks the first FREE name.
        assert_eq!(pick_name(&set(&["Gustav"]), || 0.0), "Friedrich");
        assert_eq!(pick_name(&set(&[]), || 0.999_999), "Walburga");
        // Out-of-range randomness still picks a name of the list.
        assert_eq!(pick_name(&set(&[]), || 1.0), "Walburga");
        assert_eq!(pick_name(&set(&[]), || f64::NAN), "Gustav");
        let mut used = HashSet::new();
        let mut seed = 0.37;
        for _ in 0..PANE_NAMES.len() {
            seed = (seed * 7.13) % 1.0;
            let name = pick_name(&used, || seed);
            assert!(used.insert(name));
        }
        assert_eq!(used.len(), PANE_NAMES.len());
    }

    #[test]
    fn once_all_are_taken_a_base_is_numbered() {
        let mut used: HashSet<String> = PANE_NAMES.iter().map(|n| n.to_string()).collect();
        let first = pick_name(&used, || 0.0);
        assert_eq!(first, "Gustav 2");
        used.insert(first);
        assert_eq!(pick_name(&used, || 0.0), "Gustav 3");
    }

    #[test]
    fn the_list_has_no_duplicates() {
        let unique: HashSet<&str> = PANE_NAMES.iter().copied().collect();
        assert_eq!(unique.len(), PANE_NAMES.len());
    }

    #[test]
    fn a_typed_name_is_trimmed_then_cut() {
        assert_eq!(clamp_pane_name("  Frontend UI  "), "Frontend UI");
        assert_eq!(clamp_pane_name("   "), "");
        assert_eq!(clamp_pane_name(&"x".repeat(180)), "x".repeat(MAX_PANE_NAME_LEN));
        // Leading spaces do not eat the budget.
        assert_eq!(clamp_agent_pane_name(&format!("   {}", "a".repeat(40))), "a".repeat(32));
        // Counted as JavaScript counts: an emoji is two units, and is never cut in half.
        assert_eq!(clamp_agent_pane_name(&"😀".repeat(20)), "😀".repeat(16));
        assert_eq!(clamp_agent_pane_name(&format!("{}😀", "a".repeat(31))), "a".repeat(31));
        assert_eq!(clamp_agent_pane_name(&"ä".repeat(40)), "ä".repeat(32));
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
    fn session_colours_read_as_electron_writes_them() {
        assert_eq!(session_rgba("#5fa3a3"), Some(Rgba::hex(0x5fa3a3)));
        assert_eq!(session_rgba("#ABC"), Some(Rgba::hex(0xaabbcc)));
        for bad in ["red", "#12345", "#gggggg", "5fa3a3", "", "#", "#+1+1+1"] {
            assert_eq!(session_rgba(bad), None, "{bad}");
        }
        assert!(SESSION_COLORS.iter().all(|c| session_rgba(c).is_some()));
    }
}
