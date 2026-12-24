//! Whether a quit keeps the terminals running (#765, flag `KEEP_TERMINALS`): the device-local
//! `settings.keepTerminals`, `"always"` or `"never"`; absent (or anything else), each quit asks
//! "Keep terminals running?", where Remember sets one of the two.

use serde_json::Value;

use crate::dialog::quit_question;

/// The setting's key in `settings`: never synced (a device's own processes).
pub const KEY: &str = "keepTerminals";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepTerminals {
    Ask,
    Always,
    Never,
}

impl KeepTerminals {
    /// The choice `settings` holds.
    pub fn of(settings: Option<&Value>) -> KeepTerminals {
        match settings.and_then(|s| s.get(KEY)).and_then(Value::as_str) {
            Some("always") => KeepTerminals::Always,
            Some("never") => KeepTerminals::Never,
            _ => KeepTerminals::Ask,
        }
    }

    /// What the setting holds for it; `None`: nothing (ask).
    pub fn id(self) -> Option<&'static str> {
        match self {
            KeepTerminals::Ask => None,
            KeepTerminals::Always => Some("always"),
            KeepTerminals::Never => Some("never"),
        }
    }
}

/// The body of "Keep terminals running?": the `kept` terminals, then what the quit ends anyway
/// (`others`: sessions that run in no holder) and loses (`unsaved`), as "Quit Manifold?" says it.
pub fn keep_question(kept: usize, others: usize, unsaved: &[String]) -> String {
    let running = if kept == 1 {
        "1 terminal is running.".to_owned()
    } else {
        format!("{kept} terminals are running.")
    };
    match quit_question(others, unsaved) {
        Some(rest) => format!("{running} {rest}"),
        None => running,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{KeepTerminals, keep_question};

    #[test]
    fn a_quit_asks_unless_the_user_chose() {
        let of = |v| KeepTerminals::of(Some(&json!({ "keepTerminals": v })));
        assert_eq!(KeepTerminals::of(None), KeepTerminals::Ask);
        assert_eq!(KeepTerminals::of(Some(&json!({}))), KeepTerminals::Ask);
        assert_eq!(of(json!("always")), KeepTerminals::Always);
        assert_eq!(of(json!("never")), KeepTerminals::Never);
        assert_eq!(of(json!(true)), KeepTerminals::Ask, "only the two words count");
        for keep in [KeepTerminals::Always, KeepTerminals::Never] {
            assert_eq!(of(json!(keep.id().unwrap())), keep);
        }
        assert_eq!(KeepTerminals::Ask.id(), None);
    }

    #[test]
    fn the_question_names_the_terminals_then_what_goes_anyway() {
        assert_eq!(keep_question(1, 0, &[]), "1 terminal is running.");
        assert_eq!(keep_question(3, 0, &[]), "3 terminals are running.");
        assert_eq!(
            keep_question(2, 1, &["notes.md".into()]),
            "2 terminals are running. 1 running session will be terminated. \
             Unsaved changes in \u{201c}notes.md\u{201d} will be lost."
        );
    }
}
