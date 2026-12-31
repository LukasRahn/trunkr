//! What can be wrong with a page an answer shows, told from what the engine says of it. A page has
//! its say in all of that, as it writes into its own console: nothing it says is more than one of
//! these states and, for the agent that wrote it, one short line of an error.

use trunkr_core::own_page::without_mentions;

use crate::model::line;

/// What a page's picture has besides the page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Around {
    /// The page goes on below its picture.
    pub below: bool,
    /// It goes on to the right of it: by so many columns of a table, 0 for anything else.
    pub right: Option<u32>,
    /// Nothing shows on it.
    pub empty: bool,
    pub wrong: Option<Wrong>,
}

/// What went wrong with a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wrong {
    /// The answer broke off within it.
    BrokeOff,
    /// It asked for something from elsewhere, which its rules hold back, or for a file that is not
    /// there. What it asked for, where that is known.
    Load(String),
    /// A script of it failed: the first error.
    Script(String),
    /// Nothing shows on it.
    Empty,
    /// It did not come to an end.
    TookLong,
    /// The engine gave no picture of it.
    NoPicture,
}

/// The one thing to do about a [`Wrong`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Tell,
    Again,
}

impl Way {
    pub fn words(self) -> &'static str {
        match self {
            Self::Tell => "Tell the agent",
            Self::Again => "Try again",
        }
    }
}

/// So much of an error an agent is told.
const MOST: usize = 160;

impl Wrong {
    /// What the foot of the page says.
    pub fn words(&self) -> &'static str {
        match self {
            Self::BrokeOff => "It broke off",
            Self::Load(_) => "Part of it did not load",
            Self::Script(_) => "A script failed",
            Self::Empty => "Empty page",
            Self::TookLong => "It took too long",
            Self::NoPicture => "No picture",
        }
    }

    /// What it is about, for a tooltip: the page's own words.
    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Load(what) | Self::Script(what) => Some(what).filter(|what| !what.is_empty()),
            Self::BrokeOff | Self::Empty | Self::TookLong | Self::NoPicture => None,
        }
        .map(String::as_str)
    }

    pub fn way(&self) -> Way {
        match self {
            Self::BrokeOff | Self::Load(_) | Self::Script(_) | Self::Empty => Way::Tell,
            Self::TookLong | Self::NoPicture => Way::Again,
        }
    }

    /// What the agent is told of the page called `title`: one line for the message field.
    pub fn told(&self, title: &str) -> String {
        let title = without_mentions(&line(title)).replace('"', "'");
        let what = self.detail().map(|what| format!(": {}", without_mentions(what)));
        let what = what.unwrap_or_default();
        match self {
            Self::BrokeOff => format!("The page \"{title}\" broke off before its end"),
            Self::Load(_) => {
                format!("On the page \"{title}\" something did not load, it has no network{what}")
            }
            Self::Script(_) => format!("On the page \"{title}\" a script failed{what}"),
            Self::Empty => format!("The page \"{title}\" is empty"),
            Self::TookLong => format!("The page \"{title}\" did not come to an end"),
            Self::NoPicture => format!("The page \"{title}\" could not be shown"),
        }
    }

    /// What the console's lines tell of a page: what did not load goes before a script that failed,
    /// as the one is mostly why. A font or a style sheet that is not there is no loss: the page has
    /// the app's.
    pub fn in_console<'a>(lines: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let mut script = None;
        let mut load = None;
        for said in lines {
            let Some(said) = said.strip_prefix("error: ") else { continue };
            if let Some(error) = said.strip_prefix("Uncaught ") {
                script.get_or_insert_with(|| cut(without_place(error)));
            } else if let Some(what) = held(said) {
                load.get_or_insert_with(|| cut(&what));
            }
        }
        load.map(Self::Load).or(script.map(Self::Script))
    }
}

fn cut(text: &str) -> String {
    let text = line(text);
    if text.chars().count() <= MOST {
        return text;
    }
    let kept: String = text.chars().take(MOST).collect();
    format!("{}\u{2026}", kept.trim_end())
}

/// An error without where it was, which is an address of the app's own.
fn without_place(error: &str) -> &str {
    let error = error.strip_prefix("(in promise) ").unwrap_or(error);
    error.rfind(" (http://").map_or(error, |at| &error[..at])
}

/// What was asked for and held back, or not there; `None` where the line tells of something else, or
/// of what a page does without.
fn held(said: &str) -> Option<String> {
    let low = said.to_ascii_lowercase();
    let rule = low.contains("content security policy directive");
    let missing = low.starts_with("failed to load resource");
    if !rule && !missing {
        return None;
    }
    if rule
        && ["style-src", "font-src"].iter().any(|of| low.contains(&format!("directive: \"{of}")))
    {
        return None;
    }
    let what = if missing {
        // Beside an agent's file: its name alone, the address before it is the app's.
        let url = said.rsplit_once(" (")?.1.trim_end_matches(')');
        let path = url
            .split(['?', '#'])
            .next()?
            .trim_end_matches(|c: char| c == ':' || c.is_ascii_digit());
        path.rsplit('/').next()?.to_owned()
    } else {
        // Between its first quotes stands the address.
        let mut parts = said.split('\'');
        let url = parts.nth(1).unwrap_or_default();
        if url.contains("://") { url.to_owned() } else { String::new() }
    };
    // Every page is asked for one, by the engine alone.
    if what.starts_with("favicon.") { None } else { Some(what) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OF: &str = "http://127.0.0.1:5123/k3y/";

    /// WHEN a script of a page fails or something of it does not load THEN its foot says which, and
    /// the agent gets the first error without the app's own address.
    #[test]
    fn the_console_tells_what_is_wrong() {
        let script =
            format!("error: Uncaught ReferenceError: data is not defined ({OF}a.html:9:3)");
        let blocked = "error: Loading the script 'https://cdn.example/chart.js' violates the \
            following Content Security Policy directive: \"script-src 'unsafe-inline'\". The \
            action has been blocked. (http://127.0.0.1:5123/k3y/a.html)";
        let font = "error: Loading the stylesheet 'https://fonts.example/css2' violates the \
            following Content Security Policy directive: \"style-src 'unsafe-inline'\".";
        let missing = format!("error: Failed to load resource: 404 ({OF}pictures/chart.png)");
        let icon = format!("error: Failed to load resource: 404 ({OF}favicon.ico)");
        let wrong = |lines: &[&str]| Wrong::in_console(lines.iter().copied());

        let failed = wrong(&["warning: a", &script, "error: Uncaught (in promise) b"]).unwrap();
        assert_eq!(failed, Wrong::Script("ReferenceError: data is not defined".into()));
        assert_eq!(
            failed.told("Seats \"now\""),
            "On the page \"Seats 'now'\" a script failed: ReferenceError: data is not defined"
        );
        // The library that did not come is why the script failed.
        let held = wrong(&[&script, blocked]).unwrap();
        assert_eq!(held, Wrong::Load("https://cdn.example/chart.js".into()));
        assert_eq!(wrong(&[&missing]), Some(Wrong::Load("chart.png".into())));
        for none in [font, &icon, "error: its own words", "warning: Uncaught x", ""] {
            assert_eq!(wrong(&[none]), None, "{none}");
        }
    }

    /// WHEN a page writes much or odd into its console THEN one cut line of it is all that is taken.
    #[test]
    fn an_error_is_one_short_line() {
        let long = format!("error: Uncaught Error: {}\u{7}\u{202e}\nnext", "ab ".repeat(400));
        let Some(Wrong::Script(what)) = Wrong::in_console([long.as_str()]) else {
            panic!("a script")
        };
        assert!(what.chars().count() <= MOST + 1 && what.ends_with('\u{2026}'), "{what}");
        assert!(!what.contains(['\u{7}', '\u{202e}', '\n']));
        let bare = [Wrong::BrokeOff, Wrong::Empty, Wrong::TookLong, Wrong::NoPicture];
        for wrong in bare.into_iter().chain([Wrong::Load(String::new())]) {
            assert!(!wrong.told("A").contains(['\n', ':']) && wrong.detail().is_none());
        }
        assert_eq!([Wrong::Empty.way(), Wrong::TookLong.way()], [Way::Tell, Way::Again]);
    }
}
