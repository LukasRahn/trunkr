//! How the Library shows an entry of its lists: a picture, a topic and a few words. All three are
//! this build's own (`library_looks.txt`), not the lists': the text there is written for an agent,
//! and a list from the website may be newer than this build. An entry this build does not know
//! gets its category's topic, that topic's symbol, and its own description.
//!
//! A line of the file is `kind|id|topic|symbol|logo|words`: the symbol may carry a colour of its own
//! (`table#4cc38a`), and the logo may be missing. The pictures themselves are the app's.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::chrome::Rgba;

/// What an entry is for. In the order the page groups its entries by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Topic {
    Developer,
    Data,
    Cloud,
    Ai,
    Work,
    Web,
    Business,
    Design,
    Files,
    Security,
    Monitoring,
}

impl Topic {
    pub const ALL: [Topic; 11] = [
        Topic::Developer,
        Topic::Data,
        Topic::Cloud,
        Topic::Ai,
        Topic::Work,
        Topic::Web,
        Topic::Business,
        Topic::Design,
        Topic::Files,
        Topic::Security,
        Topic::Monitoring,
    ];

    /// Its word in `library_looks.txt`, its name for the user, its symbol and its colour.
    const fn facts(self) -> (&'static str, &'static str, &'static str, u32) {
        match self {
            Topic::Developer => ("code", "Developer", "code", 0xa88bfa),
            Topic::Data => ("data", "Data", "database", 0x4cc38a),
            Topic::Cloud => ("cloud", "Cloud", "cloud", 0x5b9dff),
            Topic::Ai => ("ai", "AI", "sparkles", 0xff8a5c),
            Topic::Work => ("work", "Work", "list-checks", 0xf0b13c),
            Topic::Web => ("web", "Search & web", "globe", 0x3fc1c9),
            Topic::Business => ("biz", "Business", "briefcase", 0x7cb85c),
            Topic::Design => ("design", "Design", "palette", 0xf27fb2),
            Topic::Files => ("files", "Files", "file-text", 0x7fa6d6),
            Topic::Security => ("sec", "Security", "shield", 0xff6b5e),
            Topic::Monitoring => ("mon", "Monitoring", "activity", 0xc58bf2),
        }
    }

    pub fn word(self) -> &'static str {
        self.facts().0
    }

    pub fn label(self) -> &'static str {
        self.facts().1
    }

    pub fn symbol(self) -> &'static str {
        self.facts().2
    }

    pub fn colour(self) -> Rgba {
        Rgba::hex(self.facts().3)
    }

    fn of_word(word: &str) -> Option<Topic> {
        Topic::ALL.into_iter().find(|topic| topic.word() == word)
    }

    /// The topic of an entry this build does not know, from its list's category: a server's or a
    /// plugin's says what it is for, a skill's whose it is.
    fn of_category(kind: &str, category: &str) -> Topic {
        let category = category.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| category.contains(word));
        match () {
            _ if kind == "skill" => Topic::Ai,
            _ if has(&["data"]) => Topic::Data,
            _ if has(&["cloud", "deploy"]) => Topic::Cloud,
            _ if has(&["secur"]) => Topic::Security,
            _ if has(&["monitor"]) => Topic::Monitoring,
            _ if has(&["design", "3d"]) => Topic::Design,
            _ if has(&["browser", "web"]) => Topic::Web,
            _ if has(&["business"]) => Topic::Business,
            _ if has(&["file"]) => Topic::Files,
            _ if has(&["project", "note", "product", "automat", "learn", "math"]) => Topic::Work,
            _ => Topic::Developer,
        }
    }
}

/// How one entry shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub topic: Topic,
    /// The name of its symbol, and the symbol's colour.
    pub symbol: &'static str,
    pub colour: Rgba,
    /// The name of the logo of what it works with, where there is one to show.
    pub logo: Option<&'static str>,
    /// What it does, in a few words; `None`: this build does not know it.
    pub words: Option<&'static str>,
}

type Key = (&'static str, &'static str);

static LOOKS: LazyLock<HashMap<Key, Look>> =
    LazyLock::new(|| include_str!("library_looks.txt").lines().filter_map(parsed).collect());

fn parsed(line: &'static str) -> Option<(Key, Look)> {
    let mut parts = line.split('|');
    let mut next = || parts.next();
    let (kind, id, topic, symbol) = (next()?, next()?, Topic::of_word(next()?)?, next()?);
    let (logo, words) = (next()?, next()?);
    let (symbol, colour) = match symbol.split_once('#') {
        Some((symbol, hex)) => (symbol, Rgba::hex(u32::from_str_radix(hex, 16).ok()?)),
        None => (symbol, topic.colour()),
    };
    let logo = Some(logo).filter(|logo| !logo.is_empty());
    Some(((kind, id), Look { topic, symbol, colour, logo, words: Some(words) }))
}

/// How the entry `id` of the servers (`kind`: "server"), the skills or the plugins shows.
pub fn look(kind: &str, id: &str, category: &str) -> Look {
    LOOKS.get(&(kind, id)).copied().unwrap_or_else(|| {
        let topic = Topic::of_category(kind, category);
        let (symbol, colour) = (topic.symbol(), topic.colour());
        Look { topic, symbol, colour, logo: None, words: None }
    })
}

/// Every look of this build, for a check that the app has their pictures.
pub fn all() -> impl Iterator<Item = &'static Look> {
    LOOKS.values()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_items::{Kind, bundled};
    use crate::mcp_library;

    /// Every entry of the bundled lists has a look with words that fit a card, every line of the
    /// file reads, and none is of an entry that is gone.
    #[test]
    fn every_bundled_entry_has_a_look() {
        let servers = mcp_library::parse_catalog(mcp_library::BUNDLED).expect("the list").entries;
        let mut ids: Vec<(&str, String)> = servers.into_iter().map(|e| ("server", e.id)).collect();
        for kind in [Kind::Skill, Kind::Plugin] {
            ids.extend(bundled(kind).items.into_iter().map(|item| (kind.word(), item.id)));
        }
        for (kind, id) in &ids {
            let words = look(kind, id, "").words.unwrap_or_else(|| panic!("{kind} {id} has none"));
            assert!((3..=36).contains(&words.chars().count()), "{kind} {id}: {words}");
        }
        assert_eq!(LOOKS.len(), ids.len(), "a line of an entry that is gone");
        assert_eq!(include_str!("library_looks.txt").lines().count(), LOOKS.len());
    }

    /// One from a newer list has its category's topic and symbol, and says so by having no words.
    #[test]
    fn an_unknown_entry_shows_its_category() {
        for (kind, category, topic) in [
            ("server", "Cloud & infrastructure", Topic::Cloud),
            ("server", "Search & web", Topic::Web),
            ("plugin", "database", Topic::Data),
            ("plugin", "security", Topic::Security),
            ("plugin", "something new", Topic::Developer),
            ("skill", "Microsoft", Topic::Ai),
        ] {
            let look = look(kind, "not-in-this-build", category);
            assert_eq!((look.topic, look.symbol), (topic, topic.symbol()), "{kind} {category}");
            assert_eq!((look.logo, look.words), (None, None));
        }
    }
}
