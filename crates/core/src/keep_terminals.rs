//! Whether a quit keeps the agents and terminals running (#765, flag `KEEP_TERMINALS`): the device-local
//! `settings.keepTerminals`. `"never"` ends them with the app; `"ask"` asks "Keep them
//! running?" at each quit, where Remember sets one of the other two; anything else, `"always"` and
//! nothing among it, keeps them without a question.

use serde_json::Value;

use crate::dialog::{Running, quit_question};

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
            Some("ask") => KeepTerminals::Ask,
            Some("never") => KeepTerminals::Never,
            _ => KeepTerminals::Always,
        }
    }

    /// What the setting holds for it.
    pub fn id(self) -> &'static str {
        match self {
            KeepTerminals::Ask => "ask",
            KeepTerminals::Always => "always",
            KeepTerminals::Never => "never",
        }
    }
}

/// The body of "Keep them running?": what is `kept`, agents and terminals, then what the quit
/// ends anyway (`others`: panes that run in no holder) and loses (`unsaved`), as "Quit Trunkr?"
/// says it.
pub fn keep_question(kept: Running, others: usize, unsaved: &[String]) -> String {
    let are = if kept.count() == 1 { "is" } else { "are" };
    let running = kept.said().map(|what| format!("{what} {are} running."));
    let others = match others {
        0 => None,
        1 => Some("1 more ends either way.".to_owned()),
        n => Some(format!("{n} more end either way.")),
    };
    let lines = [running, others, quit_question(Running::default(), unsaved)];
    lines.into_iter().flatten().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{KeepTerminals, keep_question};
    use crate::dialog::Running;

    #[test]
    fn a_quit_keeps_unless_the_user_chose_otherwise() {
        let of = |v| KeepTerminals::of(Some(&json!({ "keepTerminals": v })));
        assert_eq!(KeepTerminals::of(None), KeepTerminals::Always);
        assert_eq!(KeepTerminals::of(Some(&json!({}))), KeepTerminals::Always);
        assert_eq!(of(json!(true)), KeepTerminals::Always, "only the words count");
        for keep in [KeepTerminals::Ask, KeepTerminals::Always, KeepTerminals::Never] {
            assert_eq!(of(json!(keep.id())), keep);
        }
    }

    #[test]
    fn the_question_names_what_runs_then_what_goes_anyway() {
        let runs = |agents, terminals| Running { agents, terminals };
        assert_eq!(keep_question(runs(0, 1), 0, &[]), "1 terminal is running.");
        assert_eq!(keep_question(runs(2, 1), 0, &[]), "2 agents and 1 terminal are running.");
        let more = "1 agent is running. 2 more end either way.";
        assert_eq!(keep_question(runs(1, 0), 2, &[]), more);
        assert_eq!(
            keep_question(runs(0, 2), 1, &["notes.md".into()]),
            "2 terminals are running. 1 more ends either way. \
             Unsaved changes in \u{201c}notes.md\u{201d} will be lost."
        );
    }
}
