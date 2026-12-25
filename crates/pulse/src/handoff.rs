//! Handoff (#290), the pure model: one Claude session writes a brief for its
//! successor, and a new pane next to it (any account, fresh context) is told to read it. The brief
//! is `<data folder>/handoffs/<id>.md`; nothing here deletes one, and the old pane is never touched
//! after the request.

use std::fs;
use std::path::Path;

use trunkr_core::pane_names::clamp_pane_name;

/// The briefs' folder in the data folder.
pub const HANDOFFS_DIR: &str = "handoffs";
/// How long a handoff waits for the brief and for the agent back at its prompt.
pub const WAIT_MS: u64 = 5 * 60_000;
/// How often the wait looks.
pub const TICK_MS: u64 = 1000;
/// How long the agent may sit at its prompt again, its turn over and no brief written, before the
/// handoff stops waiting (rate-limited, refused, or it asked something back).
pub const GRACE_MS: u64 = 10_000;

/// A path with a blank in it (a user name, say) would end early inside a sentence.
fn named(path: &Path) -> String {
    let path = path.to_string_lossy();
    if path.contains(char::is_whitespace) { format!("\"{path}\"") } else { path.into_owned() }
}

/// The line the handing-over agent gets.
pub fn brief_request_line(path: &Path) -> String {
    let path = named(path);
    format!(
        "Write a handoff brief for a fresh session to {path}: goal, current state, open steps, \
         relevant files, decisions. Then do nothing more."
    )
}

/// The line the new pane's agent gets, once it is up.
pub fn follow_up_line(path: &Path) -> String {
    format!("Read the handoff brief at {} and continue the work.", named(path))
}

/// The line the new pane's agent gets when another agent asked for it (#443): it continues beside
/// that agent in the same folder, or `apart` from it in another checkout of the project.
pub fn continue_line(path: &Path, apart: bool) -> String {
    let brief = follow_up_line(path);
    if apart {
        return format!("{brief} You work in this folder, the agent who wrote it in another one.");
    }
    format!(
        "{brief} The agent who wrote it works on in this folder too: keep to your part, and leave \
         its changes as they are."
    )
}

/// The new pane's name: the old one and an arrow, within what a pane name may be.
pub fn pane_name(old: &str) -> String {
    clamp_pane_name(&format!("{} \u{2192}", old.trim()))
}

/// Whether the brief is there and holds something.
pub fn brief_written(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// The turn a TYPED request started, followed one look at a time: over when the agent is back at
/// its prompt after having been seen away. Not followed: a turn shorter than one look, and a QUEUED
/// request, which goes out at the end of some later turn. Both leave the wait to [`WAIT_MS`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    away: bool,
    /// When it was seen back; `None` while it is away, or before it left.
    pub back_at: Option<u64>,
}

pub fn next_turn(turn: Turn, at_prompt: bool, now: u64) -> Turn {
    match (at_prompt, turn.away) {
        (false, _) => Turn { away: true, back_at: None },
        (true, true) => Turn { away: false, back_at: Some(now) },
        (true, false) => turn,
    }
}

/// What one look of the wait says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    Wait,
    Go,
    Timeout,
    /// The request's turn is over, and no brief came for [`GRACE_MS`] since.
    Stopped,
}

/// One look. [`Wait::Go`] needs the file AND the agent at its prompt on this look and the one
/// before (`stable`): a status is only as fresh as the hook's last report, and one sighting could
/// be the stale one from before the agent started writing. `back_for`: how long the request's turn
/// has been over, when it is followed ([`Turn`]).
pub fn look(
    elapsed: u64,
    written: bool,
    at_prompt: bool,
    stable: bool,
    back_for: Option<u64>,
) -> Wait {
    if written && at_prompt && stable {
        return Wait::Go;
    }
    if !written && back_for.is_some_and(|ms| ms >= GRACE_MS) {
        return Wait::Stopped;
    }
    if elapsed >= WAIT_MS { Wait::Timeout } else { Wait::Wait }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_with_a_blank_stays_one_word_in_the_sentence() {
        let plain = Path::new("/d/handoffs/a.md");
        assert!(brief_request_line(plain).contains("session to /d/handoffs/a.md: goal"));
        assert_eq!(
            follow_up_line(Path::new("C:\\Users\\A B\\a.md")),
            "Read the handoff brief at \"C:\\Users\\A B\\a.md\" and continue the work."
        );
    }

    #[test]
    fn the_new_panes_name_is_the_old_one_with_an_arrow_and_fits() {
        assert_eq!(pane_name(" Friedrich "), "Friedrich \u{2192}");
        let long = pane_name(&"x".repeat(200));
        assert_eq!(long, clamp_pane_name(&long));
    }

    #[test]
    fn a_brief_counts_once_it_holds_something() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        assert!(!brief_written(&path));
        fs::write(&path, "").unwrap();
        assert!(!brief_written(&path), "an empty file is one still being written");
        fs::write(&path, "goal").unwrap();
        assert!(brief_written(&path));
        assert!(!brief_written(dir.path()), "a folder is no brief");
    }

    #[test]
    fn a_turn_is_over_only_after_the_agent_was_seen_away() {
        let quick = next_turn(Turn::default(), true, 10);
        assert_eq!(quick.back_at, None, "never seen away: not followed");
        let away = next_turn(Turn::default(), false, 10);
        assert_eq!(away.back_at, None);
        let back = next_turn(away, true, 20);
        assert_eq!(back.back_at, Some(20));
        assert_eq!(next_turn(back, true, 30).back_at, Some(20), "the first sighting counts");
        assert_eq!(next_turn(back, false, 40).back_at, None, "a new turn after all");
    }

    #[test]
    fn it_goes_on_a_written_brief_and_an_agent_at_its_prompt_twice() {
        assert_eq!(look(0, true, true, true, None), Wait::Go);
        assert_eq!(look(0, true, true, false, None), Wait::Wait, "one sighting may be stale");
        assert_eq!(look(0, true, false, true, None), Wait::Wait, "still writing");
        assert_eq!(look(0, false, true, true, None), Wait::Wait, "no brief");
        assert_eq!(look(WAIT_MS * 2, true, true, true, None), Wait::Go, "go beats the clock");
    }

    #[test]
    fn it_gives_up_when_the_turn_ended_without_a_brief_or_at_the_limit() {
        assert_eq!(look(0, false, true, false, Some(GRACE_MS - 1)), Wait::Wait);
        assert_eq!(look(0, false, true, false, Some(GRACE_MS)), Wait::Stopped);
        assert_eq!(look(0, true, true, false, Some(GRACE_MS)), Wait::Wait, "the brief is there");
        assert_eq!(look(WAIT_MS - 1, false, false, false, None), Wait::Wait);
        assert_eq!(look(WAIT_MS, false, false, false, None), Wait::Timeout);
    }
}
