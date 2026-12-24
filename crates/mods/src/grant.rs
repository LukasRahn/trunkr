//! What the app seals with the keystore's key for a mod (#941, #1020). An entry counts only when
//! it opens to exactly this text, so a value written into the config without the key gives
//! nothing, and the tag keeps any other sealed value (an Allow, a server's key) from standing in
//! for one.

use crate::trust::Origin;

/// The start of every text sealed for mods.
pub const SEAL_TAG: &str = "manifold-mod:";

/// The user confirmed mod `id` on this device, on the card of a mod that came through Settings
/// Sync. Its own text (`on <id>` was what any switch-on sealed, #941): no other yes to a mod of
/// this id stands in for it.
pub fn confirm_text(id: &str) -> String {
    format!("{SEAL_TAG}confirm {id}")
}

/// The user saw the notice of mod `id` for the code of `hash` (someone else's mod).
pub fn seen_text(id: &str, hash: &str) -> String {
    format!("{SEAL_TAG}seen {id} {hash}")
}

/// What a mod was before a Customise run first changed it (#1162). The drawer's No puts that
/// version back, which then runs without asking: sealed as a yes is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Before {
    /// There was none: the run made it.
    New,
    /// The code of `hash` (`folder::hash`), the user's own or synced (`from`), switched off or not.
    Was { hash: String, from: Origin, off: bool },
}

impl Before {
    /// The text sealed for mod `id`.
    pub fn text(&self, id: &str) -> String {
        match self {
            Before::New => format!("{SEAL_TAG}before {id} new"),
            Before::Was { hash, from, off } => {
                let from = from.word().unwrap_or("own");
                let off = if *off { "off" } else { "on" };
                format!("{SEAL_TAG}before {id} {hash} {from} {off}")
            }
        }
    }

    /// What `text`, opened from mod `id`'s entry, says; `None` for any other text, one sealed for
    /// another mod included, and for a version of anyone but the user or a synced one.
    pub fn parse(id: &str, text: &str) -> Option<Before> {
        let rest = text.strip_prefix(SEAL_TAG)?.strip_prefix("before ")?;
        let rest = rest.strip_prefix(id)?.strip_prefix(' ')?;
        let words: Vec<&str> = rest.split(' ').collect();
        let [hash, from, off] = words.as_slice() else {
            return (words == ["new"]).then_some(Before::New);
        };
        let from = match *from {
            "own" => Origin::Own,
            "sync" => Origin::Sync,
            _ => return None,
        };
        let off = match *off {
            "off" => true,
            "on" => false,
            _ => return None,
        };
        let hex = !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_hexdigit());
        hex.then(|| Before::Was { hash: (*hash).to_owned(), from, off })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1162: what a mod was reads back only for its own id, and only as the user's own or a
    /// synced one.
    #[test]
    fn what_a_mod_was_reads_back_for_its_own_id_only() {
        let was = Before::Was { hash: "ab12".into(), from: Origin::Sync, off: true };
        for before in [Before::New, was] {
            assert_eq!(Before::parse("clock", &before.text("clock")), Some(before.clone()));
            assert_eq!(Before::parse("clock-2", &before.text("clock")), None);
            assert_eq!(Before::parse("cloc", &before.text("clock")), None);
        }
        let own = Before::Was { hash: "ab12".into(), from: Origin::Own, off: false };
        assert_eq!(own.text("x"), format!("{SEAL_TAG}before x ab12 own on"));
        assert_eq!(Before::parse("x", &own.text("x")), Some(own));
        for odd in [
            "before x ab12 customise on",
            "before x ab12 gallery on",
            "before x ab12 own maybe",
            "before x zz own on",
            "before x  own on",
            "before x ab12 own on more",
            "before x old",
            "seen x ab12",
        ] {
            assert_eq!(Before::parse("x", &format!("{SEAL_TAG}{odd}")), None, "{odd}");
        }
        assert_ne!(Before::New.text("x"), seen_text("x", "new"));
    }

    #[test]
    fn each_text_is_its_mods_and_versions_own() {
        let base = seen_text("ci-status", "aa");
        assert!(base.starts_with(SEAL_TAG));
        assert_ne!(base, seen_text("ci-status", "ab"));
        assert_ne!(base, seen_text("ci-stat", "aa"));
        assert_ne!(confirm_text("ci-status"), confirm_text("ci-statu"));
        assert_ne!(confirm_text("x"), seen_text("x", ""));
        // What a switch-on sealed before (#941) is no confirm.
        assert_ne!(confirm_text("x"), format!("{SEAL_TAG}on x"));
    }
}
