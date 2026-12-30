//! Where a click on a web address leads: one rule and one setting for the terminals and the chats.
//! What a program or an agent wrote only says what is meant; the user's setting, the key they hold
//! or their answer says which browser opens it.

use serde_json::Value;

use crate::browser_pane::is_here;

/// The setting with the ways a click takes without asking, this device's alone: `web` for pages
/// ([`LinksOpen`]) and `file` for the files a chat names.
pub const KEY: &str = "chatLinks";
/// [`KEY`]'s part for pages.
pub const WEB: &str = "web";

/// Where links open (Settings, "Links open in").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LinksOpen {
    #[default]
    Ask,
    /// A browser pane of this app.
    Trunkr,
    /// The system's browser.
    Browser,
}

impl LinksOpen {
    pub const ALL: [(LinksOpen, &'static str); 3] = [
        (LinksOpen::Ask, "Ask"),
        (LinksOpen::Trunkr, "Trunkr"),
        (LinksOpen::Browser, "Your browser"),
    ];

    /// What the value of [`KEY`] says; asks for everything else.
    pub fn of(setting: Option<&Value>) -> LinksOpen {
        match setting.and_then(|all| all.get(WEB)?.as_str()) {
            Some("here") => LinksOpen::Trunkr,
            Some("system") => LinksOpen::Browser,
            _ => LinksOpen::Ask,
        }
    }

    /// The value of [`KEY`] with this in it, what it says of files left as it is.
    pub fn into_setting(self, setting: Option<&Value>) -> Value {
        let mut all = setting.and_then(Value::as_object).cloned().unwrap_or_default();
        match self {
            LinksOpen::Ask => {
                all.shift_remove(WEB);
            }
            LinksOpen::Trunkr => {
                all.insert(WEB.to_owned(), "here".into());
            }
            LinksOpen::Browser => {
                all.insert(WEB.to_owned(), "system".into());
            }
        }
        all.into()
    }
}

/// What one click does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goes {
    Ask,
    Trunkr,
    Browser,
}

/// Where a click on `url` leads under `rule`. `other`: the key for the other way is held (Ctrl, on
/// macOS Cmd). An address of this computer is a page the user works on: it opens beside its terminal
/// unasked. `misleads`: its words name another page than it leads to, so a click asks first, always.
pub fn goes(rule: LinksOpen, url: &str, misleads: bool, other: bool) -> Goes {
    if misleads {
        return Goes::Ask;
    }
    match (rule, other) {
        (LinksOpen::Ask, false) if !is_here(url) => Goes::Ask,
        (LinksOpen::Ask, true) if !is_here(url) => Goes::Trunkr,
        (LinksOpen::Browser, false) | (LinksOpen::Ask | LinksOpen::Trunkr, true) => Goes::Browser,
        (LinksOpen::Browser, true) | (LinksOpen::Ask | LinksOpen::Trunkr, false) => Goes::Trunkr,
    }
}

/// Whether two addresses are one page: a host alone and with its `/` are.
pub fn same_address(a: &str, b: &str) -> bool {
    let whole = |url: &str| url::Url::parse(url).map_or_else(|_| url.to_owned(), String::from);
    !a.is_empty() && (a == b || whole(a) == whole(b))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const DOCS: &str = "https://docs.example/guide";
    const DEV: &str = "http://localhost:5173/";

    /// WHEN a link is clicked THEN the setting says where it opens, a held key the other way, an
    /// address of this computer opens here unasked, and one that misleads always asks.
    #[test]
    fn a_click_goes_where_the_setting_says_or_the_other_way() {
        use Goes::{Ask, Browser, Trunkr};
        for (rule, docs, dev) in [
            (LinksOpen::Ask, (Ask, Trunkr), (Trunkr, Browser)),
            (LinksOpen::Trunkr, (Trunkr, Browser), (Trunkr, Browser)),
            (LinksOpen::Browser, (Browser, Trunkr), (Browser, Trunkr)),
        ] {
            let both = |url| (goes(rule, url, false, false), goes(rule, url, false, true));
            assert_eq!((both(DOCS), both(DEV)), (docs, dev), "{rule:?}");
            assert_eq!(goes(rule, DOCS, true, true), Ask);
        }
    }

    #[test]
    fn the_setting_keeps_what_it_says_of_files() {
        let files = json!({"file": "here", "web": "copy"});
        assert_eq!(LinksOpen::of(Some(&files)), LinksOpen::Ask);
        assert_eq!(LinksOpen::of(None), LinksOpen::Ask);
        for (rule, _) in LinksOpen::ALL {
            let saved = rule.into_setting(Some(&files));
            assert_eq!((LinksOpen::of(Some(&saved)), &saved["file"]), (rule, &files["file"]));
        }
        assert_eq!(LinksOpen::Trunkr.into_setting(Some(&json!(3))), json!({"web": "here"}));
    }

    #[test]
    fn a_host_alone_is_its_first_page() {
        assert!(same_address("http://localhost:5173", "http://localhost:5173/"));
        assert!(!same_address("http://localhost:5173/", "http://localhost:5173/a"));
        assert!(!same_address("", ""), "a pane with no page");
    }
}
