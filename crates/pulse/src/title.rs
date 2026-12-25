//! Codex's status without a hook (#283, spec option B): Codex has hooks, but
//! what they say does not reach the pane (Windows, measured), and registering them would write into
//! Codex's own config. Its window title says whether it works, though: a Braille spinner in front
//! while a turn runs (`⠇ proj`, `⠇ renaming... ⠴ | proj`), none at rest (`proj`). So a pane reads
//! it as working or not, never as waiting or needing approval (the title does not say), and calls
//! the agent Codex on that shape alone, which other programs could share. The title is
//! undocumented and may change with any Codex update.
//!
//! Since 0.166 Codex also reports its status itself, as any program can ([`crate::program`]). That
//! says more and wins, but names nobody: the title still tells that it is Codex.
//!
//! A status another agent reported itself wins: Claude Code animates its title too, and its own
//! lines say more. Only a pane where no agent reports, the last one's session ended, or Codex was
//! already read keeps reading the title.

use crate::{Agent, Key, PulseInfo, Status};

/// Whether `title` is Codex's while a turn runs: a Braille pattern (not the blank one) first, then
/// a space.
pub fn spinner_title(title: &str) -> bool {
    let mut chars = title.chars();
    matches!(chars.next(), Some('\u{2801}'..='\u{28ff}')) && chars.next() == Some(' ')
}

/// The pane's new status after its title became `title` (`None`: no title), with `current` the
/// status it holds; `None` for no change. Working while the spinner shows, Ready once it went.
pub fn title_status(title: Option<&str>, current: Option<&PulseInfo>) -> Option<PulseInfo> {
    let codex = current.is_some_and(|c| c.agent == Agent::Codex);
    // A program's own status at rest (#759: done, error, idle) leaves the title to Codex.
    let resting = |c: &PulseInfo| c.agent == Agent::Program && !crate::program::running(Some(c));
    let silent = current
        .is_none_or(|c| c.key == Some(Key::Idle) || c.status == Status::Exited || resting(c));
    if !codex && !silent {
        return None;
    }
    let was_working = codex && current.is_some_and(|c| c.status == Status::Working);
    match (title.is_some_and(spinner_title), was_working) {
        (true, false) => Some(status(Status::Working, Key::Tool, "Working")),
        (false, true) => Some(status(Status::Idle, Key::Ready, "Ready")),
        _ => None,
    }
}

fn status(status: Status, key: Key, label: &str) -> PulseInfo {
    PulseInfo {
        agent: Agent::Codex,
        status,
        key: Some(key),
        label: label.into(),
        ..PulseInfo::default()
    }
}

#[cfg(test)]
mod tests {
    use super::{spinner_title, title_status};
    use crate::{Agent, Key, PulseInfo, Status};

    fn claude(status: Status, key: Key) -> PulseInfo {
        PulseInfo { status, key: Some(key), ..PulseInfo::default() }
    }

    /// The titles measured on Codex CLI 0.155.1.
    #[test]
    fn codex_titles_read_as_measured() {
        for working in ["\u{2807} proj", "\u{2807} renaming... \u{2834} | proj", "\u{280b} x"] {
            assert!(spinner_title(working), "{working}");
        }
        for rest in ["proj", "", "\u{2800} blank pattern", "\u{2807}proj", "x \u{2807} y", "* proj"]
        {
            assert!(!spinner_title(rest), "{rest}");
        }
    }

    #[test]
    fn the_spinner_makes_a_silent_pane_a_working_codex_and_its_end_ready() {
        let working = title_status(Some("\u{2807} proj"), None).unwrap();
        assert_eq!((working.agent, working.status), (Agent::Codex, Status::Working));
        assert_eq!(working.key, Some(Key::Tool));
        // The spinner turns: the same status, nothing new.
        assert_eq!(title_status(Some("\u{2834} proj"), Some(&working)), None);
        let ready = title_status(Some("proj"), Some(&working)).unwrap();
        assert_eq!((ready.agent, ready.key), (Agent::Codex, Some(Key::Ready)));
        assert_eq!(ready.status, Status::Idle, "working or not: never Done, never a notice");
        assert_eq!(title_status(None, Some(&working)).map(|i| i.key), Some(Some(Key::Ready)));
        assert_eq!(title_status(Some("proj"), Some(&ready)), None);
        assert!(title_status(Some("\u{2807} proj"), Some(&ready)).is_some(), "the next turn");
        // A title without the spinner in a pane nobody spoke in says nothing.
        assert_eq!(title_status(Some("proj"), None), None);
    }

    /// Claude Code animates its title too: a pane where Claude reports keeps Claude's status.
    #[test]
    fn an_agent_that_reports_itself_wins_until_its_session_ends() {
        for (status, key) in [(Status::Working, Key::Thinking), (Status::Idle, Key::Ready)] {
            let info = claude(status, key);
            assert_eq!(title_status(Some("\u{2807} proj"), Some(&info)), None);
        }
        let opencode = PulseInfo { agent: Agent::OpenCode, ..claude(Status::Done, Key::Done) };
        assert_eq!(title_status(Some("\u{2807} proj"), Some(&opencode)), None);
        // OpenCode's plugin says `idle` when OpenCode exits: then Codex can follow it.
        let quit = PulseInfo { agent: Agent::OpenCode, ..claude(Status::Idle, Key::Idle) };
        assert!(title_status(Some("\u{2807} proj"), Some(&quit)).is_some());
        let ended = claude(Status::Idle, Key::Idle);
        let codex = title_status(Some("\u{2807} proj"), Some(&ended)).unwrap();
        assert_eq!(codex.agent, Agent::Codex);
        let exited = PulseInfo { status: Status::Exited, key: None, ..PulseInfo::default() };
        assert!(title_status(Some("\u{2807} proj"), Some(&exited)).is_some());
        // #759: a program's status at rest leaves the title to Codex; one that runs does not.
        let program = |status| PulseInfo { agent: Agent::Program, ..claude(status, Key::Done) };
        assert!(title_status(Some("\u{2807} proj"), Some(&program(Status::Done))).is_some());
        assert_eq!(title_status(Some("\u{2807} proj"), Some(&program(Status::Working))), None);
    }
}
