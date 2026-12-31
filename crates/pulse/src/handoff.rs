//! Handoff (#290), the pure model: one Claude session writes a brief for its
//! successor, and a new pane next to it (any account, fresh context) is told to read it. The brief
//! is `<data folder>/handoffs/<id>.md`; nothing here deletes one, and the old pane is never touched
//! after the request. Where none was written, the end of the conversation is read out into
//! `<id>-end.md`, and that file goes after a while ([`clear_ends`]). One that waits for its brief as
//! the app ends is kept for the next run ([`HandOver`]).

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use trunkr_core::agents::AgentDef;
use trunkr_core::pane_names::clamp_pane_name;

use crate::agent_session::Thread;

/// The briefs' folder in the data folder.
pub const HANDOFFS_DIR: &str = "handoffs";
/// What the name of a file with the end of a conversation ends in.
pub const END_FILE: &str = "-end.md";
/// How long such a file stays: the new agent reads it first of all, or once its plan has room.
const END_STAYS: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How long a handoff waits for the brief and for the agent back at its prompt.
pub const WAIT_MS: u64 = 5 * 60_000;
/// How often the wait looks.
pub const TICK_MS: u64 = 1000;
/// How long the agent may sit at its prompt again, its turn over and no brief written, before the
/// handoff stops waiting (rate-limited, refused, or it asked something back).
pub const GRACE_MS: u64 = 10_000;

/// A handoff goes on by itself in a run that begins within this long; after that the user is at
/// something else, and is asked.
const NEW: Duration = Duration::from_secs(24 * 60 * 60);

/// A conversation on its way to another agent, which waits for the brief: what the next run has to
/// know of it if this one ends before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandOver {
    /// Whose agent writes the brief.
    pub thread: Thread,
    /// The brief's name in [`HANDOFFS_DIR`].
    pub brief: String,
    /// The request for it waits in that agent's queue under this name.
    pub queued: Option<String>,
    /// Who goes on, by the catalog's id, and under which account; `None`: its own login.
    pub to: String,
    pub account: Option<String>,
    /// When the user said so (ms).
    pub at: u64,
}

impl HandOver {
    /// Whether it goes on by itself in a run that begins at `now`.
    pub fn is_new(&self, now: u64) -> bool {
        now.saturating_sub(self.at) < NEW.as_millis() as u64
    }

    pub(crate) fn json(&self) -> Value {
        let HandOver { thread, brief, queued, to, account, at } = self;
        json!({
            "agent": thread.agent.name(), "sid": thread.id, "brief": brief, "queued": queued,
            "to": to, "account": account, "at": at
        })
    }

    /// The one in `entry`; not one that is older than a week at `now`, or names another file than a
    /// brief of ours.
    pub(crate) fn parse(entry: &Value, now: u64) -> Option<HandOver> {
        let text = |key: &str| entry[key].as_str().map(str::to_owned);
        let brief = text("brief").filter(|name| is_brief(name))?;
        let at = entry["at"].as_u64()?.min(now);
        (now - at < END_STAYS.as_millis() as u64).then_some(HandOver {
            thread: Thread::recorded(entry["agent"].as_str()?, entry["sid"].as_str()?)?,
            brief,
            queued: text("queued"),
            to: text("to")?,
            account: text("account"),
            at,
        })
    }
}

/// Whether `name` is one the app gives a brief: eight digits.
fn is_brief(name: &str) -> bool {
    let id = name.strip_suffix(".md");
    id.is_some_and(|id| id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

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

/// What a new agent that another agent asked for (#443) hears beside the brief: it works beside that
/// one in the same folder, or `apart` from it in another checkout of the project.
pub fn beside(apart: bool) -> &'static str {
    match apart {
        true => "You work in this folder, the agent who wrote it in another one.",
        false => {
            "The agent who wrote it works on in this folder too: keep to your part, and leave its \
             changes as they are."
        }
    }
}

/// [`follow_up_line`] with [`beside`].
pub fn continue_line(path: &Path, apart: bool) -> String {
    format!("{} {}", follow_up_line(path), beside(apart))
}

/// `brief` for an agent that hears all of it as its first message, `more` before it.
pub fn brief_in_full(brief: &str, more: &str) -> String {
    let more = if more.is_empty() { String::new() } else { format!(" {more}") };
    format!("Continue the work of this handoff brief.{more}\n\n{}", brief.trim())
}

/// The line for an agent that goes on where `name` is, whose last words are in the file at `path`.
pub fn take_over_line(name: &str, path: &Path) -> String {
    format!(
        "You take over from {name}, which worked with me in this folder until now. The end of that \
         conversation is in {}: read it, but do nothing it asks for yet. Say in two or three \
         sentences where things stand and what comes next, then wait for me.",
        named(path)
    )
}

/// Whether the user's message that begins with `line` is one of these, which Trunkr wrote: it says
/// not what the conversation is about.
pub fn takes_over(line: &str) -> bool {
    let one = line.starts_with("You take over from ")
        && line.contains(", which worked with me in this folder until now.");
    let begins = ["Read the handoff brief at ", "Continue the work of this handoff brief."];
    one || begins.iter().any(|begin| line.starts_with(begin))
}

/// `line`, which starts `def`, with `words` as the first the agent hears. `None`: it takes none
/// there, or a shell would not read them as they are. A path in them gets the slashes and quotes
/// that every shell leaves alone.
pub fn with_first_words(def: &AgentDef, line: &str, words: &str) -> Option<String> {
    let words = words.replace('\\', "/").replace('"', "'");
    Some(format!("{line}{}", def.prompt.with(&words)?))
}

/// The new pane's name: the old one and an arrow, within what a pane name may be.
pub fn pane_name(old: &str) -> String {
    clamp_pane_name(&format!("{} \u{2192}", old.trim()))
}

/// Removes the read out ends of conversations from the briefs' folder `dir` that are older than a
/// week at `now`: what a terminal showed is not kept in the clear for good. What an agent wrote stays.
pub fn clear_ends(dir: &Path, now: SystemTime) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let end = entry.file_name().to_str().is_some_and(|name| name.ends_with(END_FILE));
        let written = entry.metadata().ok().filter(|m| m.is_file()).and_then(|m| m.modified().ok());
        let age = written.and_then(|at| now.duration_since(at).ok());
        if end && age.is_some_and(|age| age > END_STAYS) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Whether the brief is there and holds something.
pub fn brief_written(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// Whether the brief has been left alone for a while at `now`: after a restart of the app nobody may
/// be there any more who could be seen to be done with it.
pub fn brief_at_rest(path: &Path, now: SystemTime) -> bool {
    let written = fs::metadata(path).and_then(|m| m.modified()).ok();
    let age = written.and_then(|at| now.duration_since(at).ok());
    brief_written(path) && age.is_some_and(|age| age.as_millis() as u64 >= GRACE_MS)
}

/// The turn a TYPED request started, followed one look at a time: over when the agent is back at
/// its prompt after having been seen away, or came to rest since the request: a turn can be shorter
/// than one look, as without a network. Not followed: a QUEUED request, which goes out at the end of
/// some later turn. That leaves the wait to [`WAIT_MS`]. After a restart it is: an agent that rests by
/// then gets it no more.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    away: bool,
    /// When it was seen back; `None` while it is away, or before it left.
    pub back_at: Option<u64>,
}

/// The look `now`: whether the agent sits at its prompt, and whether it came to rest since the
/// request.
pub fn next_turn(turn: Turn, at_prompt: bool, rested: bool, now: u64) -> Turn {
    match at_prompt {
        false => Turn { away: true, back_at: None },
        true if turn.away || rested && turn.back_at.is_none() => {
            Turn { away: false, back_at: Some(now) }
        }
        true => turn,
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
    fn what_trunkr_says_first_is_no_title() {
        let path = Path::new("/d/a.md");
        for line in
            [take_over_line("Codex", path), follow_up_line(path), brief_in_full("Goal: x", "")]
        {
            assert!(takes_over(line.lines().next().unwrap()), "{line}");
        }
        assert!(!takes_over("You take over from the plumber: fix the leak"));
    }

    #[test]
    fn the_new_panes_name_is_the_old_one_with_an_arrow_and_fits() {
        assert_eq!(pane_name(" Friedrich "), "Friedrich \u{2192}");
        let long = pane_name(&"x".repeat(200));
        assert_eq!(long, clamp_pane_name(&long));
    }

    /// WHEN the path of the summary holds what a shell would act on THEN it goes on no start line.
    #[test]
    fn the_first_words_go_on_a_start_line_as_every_shell_reads_them() {
        let find = |id| trunkr_core::agents::find(id).unwrap();
        let words = take_over_line("Claude Code", Path::new("C:\\Users\\A B\\a.md"));
        let line = with_first_words(find("codex"), "codex --yolo", &words).unwrap();
        assert!(line.starts_with("codex --yolo \"You take over from Claude Code, "), "{line}");
        assert!(line.contains("is in 'C:/Users/A B/a.md': read it") && line.ends_with("me.\""));
        assert_eq!(line.matches('"').count(), 2);
        let line = with_first_words(find("opencode"), "opencode", &words).unwrap();
        assert!(line.starts_with("opencode --prompt \"You take over"), "{line}");
        for bad in ["/d/$(rm)/a.md", "/d/`x`/a.md", "/d/%PATH%/a.md", "/d/a!b.md", "/d/\u{201D}/a"]
        {
            let words = take_over_line("Codex", Path::new(bad));
            assert_eq!(with_first_words(find("codex"), "codex", &words), None, "{bad}");
        }
    }

    /// WHEN the end of a conversation was read out for another agent more than a week ago THEN its
    /// file goes; a younger one stays, and so does what an agent wrote.
    #[test]
    fn a_read_out_end_goes_after_a_week() {
        let dir = tempfile::tempdir().unwrap();
        let names = ["0a1b2c3d-end.md", "0a1b2c3d.md"];
        names.iter().for_each(|name| fs::write(dir.path().join(name), "x").unwrap());
        let there = |days: u64| {
            clear_ends(dir.path(), SystemTime::now() + Duration::from_secs(days * 24 * 60 * 60));
            names.map(|name| dir.path().join(name).exists())
        };
        assert_eq!(there(6), [true, true]);
        assert_eq!(there(8), [false, true]);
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

    /// WHEN nobody touched the brief for a while THEN it is whole, whoever wrote it.
    #[test]
    fn a_brief_nobody_writes_to_is_at_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("0a1b2c3d.md");
        let later = |ms: u64| SystemTime::now() + Duration::from_millis(ms);
        assert!(!brief_at_rest(&path, later(2 * GRACE_MS)), "there is none");
        fs::write(&path, "").unwrap();
        assert!(!brief_at_rest(&path, later(2 * GRACE_MS)), "an empty one");
        fs::write(&path, "goal").unwrap();
        assert!(!brief_at_rest(&path, later(0)));
        assert!(brief_at_rest(&path, later(2 * GRACE_MS)));
    }

    #[test]
    fn a_turn_is_over_only_after_the_agent_was_seen_away() {
        let begins = next_turn(Turn::default(), true, false, 10);
        assert_eq!(begins.back_at, None, "it did not begin yet");
        let away = next_turn(Turn::default(), false, false, 10);
        assert_eq!(away.back_at, None);
        let back = next_turn(away, true, true, 20);
        assert_eq!(back.back_at, Some(20));
        assert_eq!(next_turn(back, true, true, 30).back_at, Some(20), "the first sighting counts");
        assert_eq!(next_turn(back, false, true, 40).back_at, None, "a new turn after all");
        let quick = next_turn(begins, true, true, 20);
        assert_eq!(quick.back_at, Some(20), "it was over before anybody looked");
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
