//! What an agent hears that goes on after a restart: how and when the last run ended, what of its
//! own stopped with that, and how to go on: look first, do nothing twice, ask only what is open.
//! One line of plain letters and marks, as a terminal's agent gets it on its start line, where a
//! shell reads it in double quotes. It begins with a mark that tells it from the user's words
//! ([`is_told`]); what the user reads of it is [`seen`].

use chrono::TimeZone;
use trunkr_core::agents::AgentDef;

use super::{At, Ended, Entry, How};

/// What every such line begins with.
pub const MARK: &str = "[Trunkr restarted]";

/// Whether `text` is Trunkr's word on a restart, not the user's.
pub fn is_told(text: &str) -> bool {
    text.trim_start().starts_with(MARK)
}

/// What it says behind the mark.
pub fn behind_mark(text: &str) -> Option<&str> {
    Some(text.trim_start().strip_prefix(MARK)?.trim_start())
}

/// The end of what happened, and the begin of how to go on.
const FIRST_LOOK: &str = " First look at what is done";
const PUT_AGAIN: &str = " Put it to them again";

/// Whether that word has the agent put its question again.
pub fn asks_again(text: &str) -> bool {
    is_told(text) && text.contains(PUT_AGAIN)
}

/// What such a word says of the restart, for the user: a line each, the times of today without the
/// day. It stands in the conversation as the agent got it, so it may be another version's.
pub fn seen(text: &str, now: u64) -> Option<String> {
    let all = behind_mark(text)?;
    let ends = [FIRST_LOOK, PUT_AGAIN].iter().filter_map(|end| all.find(end)).min();
    let mut said: String = all[..ends.unwrap_or(all.len())].chars().take(600).collect();
    for (told, for_user) in [
        ("Your turn was cut off there.", "Its turn was cut off."),
        ("Your turn was over there, and what you had started still ran.", ITS_TURN_WAS_OVER),
        ("Commands and subagents you had in", "Its commands and subagents in"),
        (" of yours stopped too.", " of its own stopped too."),
        (
            "You were waiting for the user there, for an answer or for their leave,",
            "It waited for you,",
        ),
        (" that you started ", " that it started "),
        (". ", "\n"),
    ] {
        said = said.replace(told, for_user);
    }
    Some(short_days(said.trim_end_matches('.'), &when(now)))
}

const ITS_TURN_WAS_OVER: &str = "Its turn was over, and what it had started still ran.";

/// `text` with its times ([`when`]) as one reads them at `now`, which is such a time too: the hour
/// alone on the same day, else the day as `30 Dec`.
fn short_days(text: &str, now: &str) -> String {
    let today = now.split(' ').next().unwrap_or_default();
    let short = |word: &str| {
        let day = chrono::NaiveDate::parse_from_str(word, "%Y-%m-%d").ok()?;
        Some(if word == today { String::new() } else { day.format("%-d %b ").to_string() })
    };
    let words = text.split_inclusive(' ');
    words.map(|w| short(w.trim_end()).unwrap_or_else(|| w.to_owned())).collect()
}

/// Where a pane is that the agent started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Now {
    /// Its terminal ran on.
    RunsOn,
    GoesOn,
    /// For the user: a question, or their go.
    Waits,
    /// It was not at work.
    Rests,
}

/// What a line about a restart is made of.
#[derive(Clone, Debug)]
pub struct Told<'a> {
    pub ended: Ended,
    pub now: u64,
    pub entry: &'a Entry,
    /// The panes it started, by name.
    pub helpers: Vec<(String, Now)>,
}

/// A time of day where the user is, as `2026-12-31 03:12`.
fn when(at: u64) -> String {
    let at = i64::try_from(at).ok().and_then(|at| chrono::Local.timestamp_millis_opt(at).single());
    at.map_or_else(String::new, |at| at.format("%Y-%m-%d %H:%M").to_string())
}

/// How the last run ended, and that Trunkr is back `now`.
pub fn happened(ended: Ended, now: u64) -> String {
    let (at, back) = (when(ended.at), when(now));
    let what = match ended.how {
        How::Quit => format!("Trunkr was quit at {at}"),
        How::Update => format!("Trunkr was restarted for an update at {at}"),
        How::Computer => format!("The computer was shut down, restarted or signed out at {at}"),
        How::Crash => format!("Trunkr stopped without a warning at about {at}"),
        How::PowerCut => format!("The computer went down without a warning at about {at}"),
    };
    format!("{what} and is back since {back}.")
}

fn count(n: usize, one: &str) -> Option<String> {
    (n > 0).then(|| format!("{n} {one}{}", if n == 1 { "" } else { "s" }))
}

/// What of `entry`'s own stopped with the app.
pub fn stopped(entry: &Entry) -> String {
    let own = [count(entry.commands, "background command"), count(entry.agents, "subagent")];
    let own: Vec<String> = own.into_iter().flatten().collect();
    match own.is_empty() {
        true => "Commands and subagents you had in the background stopped too.".into(),
        false => format!("{} of yours stopped too.", own.join(" and ")),
    }
}

/// Letters every shell takes as they are in double quotes, and no more of them than a name has.
fn plain_name(name: &str) -> Option<&str> {
    let plain = |c: char| c.is_alphanumeric() || " .,:-_()/#".contains(c);
    let name = name.trim();
    (!name.is_empty() && name.chars().count() <= 60 && name.chars().all(plain)).then_some(name)
}

impl Told<'_> {
    /// The line for an agent that waited for the user: its question is gone with the app.
    pub fn asks_again(&self) -> String {
        let happened = happened(self.ended, self.now);
        format!(
            "{MARK} {happened} You were waiting for the user there, for an answer or for their leave, \
             and that question is gone.{PUT_AGAIN} in the same way, and do nothing else before they \
             have answered."
        )
    }

    /// The line for an agent that goes on.
    pub fn line(&self) -> String {
        let was = match self.entry.at {
            At::Runs => "Your turn was over there, and what you had started still ran.",
            At::Works | At::Asks | At::Limit => "Your turn was cut off there.",
        };
        let happened = happened(self.ended, self.now);
        let mut line = format!("{MARK} {happened} {was} {}", stopped(self.entry));
        for (name, now) in &self.helpers {
            let Some(name) = plain_name(name) else { continue };
            let now = match now {
                Now::RunsOn => "runs on",
                Now::GoesOn => "goes on by itself too",
                Now::Waits => "waits for the user",
                Now::Rests => "was at rest",
            };
            line += &format!(" The pane {name} that you started {now}.");
        }
        line + FIRST_LOOK
            + " already and what still runs, and do nothing twice. Then go on with your task. Ask the \
               user again only what is still open."
    }
}

/// The user's answers to the questions an agent had asked before the restart, as a message of
/// theirs. Not for a start line.
pub fn answers(all: &[(&str, String)]) -> String {
    let each = |(question, answer): &(&str, String)| format!("{question}\nMy answer: {answer}");
    let each: Vec<String> = all.iter().map(each).collect();
    format!("You asked this before Trunkr was restarted.\n\n{}", each.join("\n\n"))
}

/// `line`, with which `def` goes on with conversation `sid`, so that it hears `words` too. `None`: it
/// does not go on with that one, or takes no words there.
pub fn behind(def: &AgentDef, line: &str, sid: &str, words: &str) -> Option<String> {
    let goes_on = !sid.is_empty() && line.contains(sid);
    Some(format!("{line}{}", def.prompt.with(words).filter(|_| goes_on)?))
}

#[cfg(test)]
mod tests {
    use trunkr_core::agents::find;

    use super::*;
    use crate::Agent;
    use crate::agent_session::{Say, Thread, resume_lines};

    const SID: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";

    fn entry(agents: usize, commands: usize) -> Entry {
        Entry {
            pane: "pane-1".into(),
            thread: Thread::new(Agent::Claude, SID).unwrap(),
            at: At::Works,
            since: 0,
            agents,
            commands,
            kept: false,
            waits: None,
        }
    }

    fn told(how: How, entry: &Entry) -> Told<'_> {
        let ended = Ended { how, at: 1_767_150_720_000 };
        Told { ended, now: 1_767_150_900_000, entry, helpers: Vec::new() }
    }

    /// WHEN an agent goes on THEN it hears how the last run ended, what of its own stopped, and to
    /// look before it does anything.
    #[test]
    fn the_agent_hears_what_happened_and_how_to_go_on() {
        let with = entry(1, 2);
        let line = told(How::Crash, &with).line();
        assert!(line.starts_with("[Trunkr restarted] Trunkr stopped without a warning at about "));
        assert!(line.contains("2 background commands and 1 subagent of yours stopped too."));
        assert!(line.contains("do nothing twice") && line.contains("only what is still open"));
        assert!(is_told(&line) && !is_told("Trunkr restarted"));
        assert!(line.contains("Your turn was cut off there."));
        let ran = Entry { at: At::Runs, ..entry(0, 1) };
        let line = told(How::Crash, &ran).line();
        assert!(line.contains("Your turn was over") && !line.contains("cut off"), "{line}");
        let none = entry(0, 0);
        assert!(told(How::Quit, &none).line().contains("you had in the background stopped too."));
        let said: Vec<String> = [How::Quit, How::Update, How::Computer, How::Crash, How::PowerCut]
            .map(|how| told(how, &none).line())
            .into();
        let different: std::collections::HashSet<&String> = said.iter().collect();
        assert_eq!(different.len(), 5);
    }

    /// WHEN the user reads of a restart THEN it is what happened, to the agent and not to them, and
    /// nothing of how that is to go on.
    #[test]
    fn the_user_reads_what_happened() {
        let with = entry(1, 2);
        let mut told = told(How::Crash, &with);
        told.helpers = vec![("Tests".into(), Now::GoesOn)];
        let (at, back) = (when(told.ended.at), when(told.now));
        let hour = |time: &str| time[11..].to_owned();
        let said = seen(&told.line(), told.now).unwrap();
        let lines: Vec<&str> = said.lines().collect();
        assert_eq!(
            lines,
            [
                &*format!(
                    "Trunkr stopped without a warning at about {} and is back since {}",
                    hour(&at),
                    hour(&back)
                ),
                "Its turn was cut off",
                "2 background commands and 1 subagent of its own stopped too",
                "The pane Tests that it started goes on by itself too",
            ]
        );
        let later = seen(&told.line(), told.now + 86_400_000 * 2).unwrap();
        let day = chrono::NaiveDate::parse_from_str(&at[..10], "%Y-%m-%d").unwrap();
        assert!(
            later.contains(&format!("at about {} {}", day.format("%-d %b"), hour(&at))),
            "{later}"
        );
        let again = told.asks_again();
        assert!(asks_again(&again) && !asks_again(&told.line()));
        let said = seen(&again, told.now).unwrap();
        assert!(said.ends_with("It waited for you, and that question is gone"), "{said}");
        assert_eq!(seen("[Trunkr restarted] Else", 0).as_deref(), Some("Else"));
        assert_eq!(seen("restarted", 0), None);
    }

    /// WHEN a pane it started has a name THEN the line says where that is, but no name goes to a
    /// shell that would read it as more than letters.
    #[test]
    fn the_panes_it_started_are_named() {
        let with = entry(0, 0);
        let mut told = told(How::Quit, &with);
        told.helpers = vec![
            ("Tests".into(), Now::GoesOn),
            ("Docs".into(), Now::Rests),
            ("$(rm -rf ~)\"; x".into(), Now::Waits),
        ];
        let line = told.line();
        assert!(line.contains("The pane Tests that you started goes on by itself too."), "{line}");
        assert!(line.contains("The pane Docs that you started was at rest."));
        assert!(!line.contains("rm -rf"));
    }

    /// WHEN the line goes onto a start line THEN every agent gets it as one argument behind its
    /// conversation, and no character in it is a shell's.
    #[test]
    fn a_terminal_types_it_behind_the_conversation() {
        let with = entry(1, 1);
        let words = [told(How::PowerCut, &with).line(), told(How::Quit, &with).asks_again()];
        for words in words {
            let of = |agent: &str| {
                let def = find(agent).unwrap();
                let lines = resume_lines(def, &[], SID, Say::Nothing).unwrap();
                behind(def, lines.last().unwrap(), SID, &words)
            };
            assert_eq!(of("claude"), Some(format!("claude --resume {SID} \"{words}\"")));
            assert_eq!(of("codex"), Some(format!("codex resume {SID} \"{words}\"")));
            let open = format!("opencode --session {SID} --prompt \"{words}\"");
            assert_eq!(of("opencode"), Some(open));
        }
        let claude = find("claude").unwrap();
        assert_eq!(behind(claude, "npm run dev", SID, "Go"), None);
        assert_eq!(behind(claude, &format!("claude --resume {SID}"), SID, "$HOME"), None);
    }
}
