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
//!
//! A few other agents show their state as the title's first character. Which one means what stands
//! in the catalog ([`TitleRule`]) and is read only in a pane that was started with that agent
//! ([`rule_status`]): the characters are common ones, and another program's title says nothing.
//!
//! Codex takes its title away as it quits ([`CodexTitles`]): from a server in tmux, which hands on no
//! report of its status, that is the only word of its end.
//!
//! Claude Code writes what it works on into its title ([`claude_topic`]). From a server, where nobody
//! reads its records, that is the only word of it; here it says when to read them ([`may_say_topic`]).

use trunkr_core::agents::TitleRule;

use crate::program::{program_status, running};
use crate::{Agent, Key, PulseInfo, Status};

/// Whether `title` is Codex's while a turn runs: a Braille pattern (not the blank one) first, then
/// a space.
pub fn spinner_title(title: &str) -> bool {
    let mut chars = title.chars();
    matches!(chars.next(), Some('\u{2801}'..='\u{28ff}')) && chars.next() == Some(' ')
}

/// `title` without the mark in front of it, which turns while its program works.
pub fn unmarked(title: &str) -> &str {
    let title = title.trim();
    let is_mark = |mark: &str| mark.chars().all(|c| !c.is_ascii() && !c.is_alphanumeric());
    match title.split_once(' ') {
        Some((mark, words)) if is_mark(mark) => words.trim_start(),
        _ => title,
    }
}

/// What a Claude Code works on by its `title`: a mark, which turns while it works, then the topic.
/// Its own name stands there until it has one. Another program's title can look like that: only for
/// a terminal whose status says that Claude Code is in it.
pub fn claude_topic(title: &str) -> Option<&str> {
    let topic = unmarked(title);
    (topic != title.trim() && may_say_topic(title)).then_some(topic)
}

/// Whether the `title` of a terminal with Claude Code in it may say a topic. It leaves the mark out
/// where the terminal hears its state (OSC 7501, 2.1.358), so without one it may as well be the
/// shell's: good for a sign, and for a name only while Claude Code is in a turn.
pub fn may_say_topic(title: &str) -> bool {
    let words = unmarked(title);
    !words.is_empty() && !words.eq_ignore_ascii_case("Claude Code")
}

/// The titles of a terminal, for the end of a Codex in it.
#[derive(Default)]
pub struct CodexTitles {
    /// The words it shows now.
    now: String,
    /// They are Codex's: it had a turn under them.
    spun: bool,
}

/// How a title says that Codex ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexLeft {
    /// Codex took its title away, as it does at its quit.
    Itself,
    /// The shell's title stands there again.
    ForTheShell,
}

impl CodexTitles {
    /// The title is `title` now: whether a Codex in the terminal ended with that. In doubt it did
    /// not, as the key that breaks a line in its prompt would send the message then.
    // shortcut: a Codex that had no turn is not seen to end where the shell puts its own title in
    // the place of Codex's at once; ask the server what runs there if that is missed.
    pub fn next(&mut self, title: Option<&str>) -> Option<CodexLeft> {
        let title = title.unwrap_or_default();
        let words = unmarked(title);
        if spinner_title(title) {
            self.spun = true;
            self.now = words.to_owned();
            return None;
        }
        if words == self.now {
            return None;
        }
        // Codex's has parts ("renaming... | proj"), and one of them stays when another changes.
        let its = self.now.split(" | ").any(|part| words.split(" | ").any(|new| new == part));
        let left = match (words.is_empty(), self.spun && !its) {
            (true, _) => Some(CodexLeft::Itself),
            (false, true) => Some(CodexLeft::ForTheShell),
            (false, false) => None,
        };
        self.spun &= left.is_none();
        self.now = words.to_owned();
        left
    }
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

/// The new status of a pane started with the agent of `rule` after its title became `title`, with
/// `current` the status it holds; `None` for no change. It is a program's status, whose end is
/// noticed as any program's. At rest after work the turn is done; at rest after a question the user
/// answered it with a no, and is there.
pub fn rule_status(
    rule: &TitleRule,
    title: Option<&str>,
    current: Option<&PulseInfo>,
) -> Option<PulseInfo> {
    let mark = title?.trim_start().chars().next();
    let shows = |marks: &[char]| mark.is_some_and(|mark| marks.contains(&mark));
    let was = current.filter(|_| running(current)).map(|c| c.status);
    let (now, key, label) = if shows(rule.working) {
        (Status::Working, Key::Tool, "Working")
    } else if shows(rule.ask) {
        (Status::Waiting, Key::Input, "Needs input")
    } else if !rule.rest.is_empty() && !shows(rule.rest) {
        return None;
    } else if was? == Status::Working {
        (Status::Done, Key::Done, "Done")
    } else {
        (Status::Idle, Key::Ready, "Ready")
    };
    if was == Some(now) {
        return None;
    }
    program_status(PulseInfo { agent: Agent::Program, ..status(now, key, label) }, current)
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
    use super::{
        CodexLeft, CodexTitles, claude_topic, may_say_topic, rule_status, spinner_title,
        title_status,
    };
    use crate::{Agent, Key, PulseInfo, Status};
    use trunkr_core::agents::{StateFrom, TitleRule, find};

    fn claude(status: Status, key: Key) -> PulseInfo {
        PulseInfo { status, key: Some(key), ..PulseInfo::default() }
    }

    /// WHEN Codex quits THEN its title says so, emptied (measured on 0.166.0) or with the shell's
    /// back in its place (tmux hands on the last of several); WHEN it only shows something else THEN
    /// not.
    #[test]
    fn codexs_title_tells_of_its_end() {
        let ends = |titles: &[&str]| {
            let mut all = CodexTitles::default();
            let said: Vec<_> = titles.iter().map(|title| all.next(Some(title))).collect();
            let (last, before) = said.split_last().unwrap();
            assert!(before.iter().all(Option::is_none), "{titles:?}: {said:?}");
            *last
        };
        let (itself, shell) = (Some(CodexLeft::Itself), Some(CodexLeft::ForTheShell));
        assert_eq!(ends(&["me@nas: ~/proj", "proj", "\u{2839} proj", "proj", ""]), itself);
        assert_eq!(ends(&["proj", ""]), itself, "no turn, no title of the shell's");
        assert_eq!(ends(&["\u{2839} proj", "proj", "me@nas: ~/proj"]), shell);
        for goes_on in [
            &["nas", "me@nas: ~/proj", "ls", "me@nas: ~/proj", "proj"][..],
            &["\u{2839} proj", "proj", "\u{2819} proj", "\u{2819} renaming... | proj"],
            &["\u{2839} proj", "proj", "Fix login | proj"],
            &["proj", "Fix login | proj", "proj"],
            &["", "proj"],
        ] {
            assert_eq!(ends(goes_on), None, "{goes_on:?}");
        }
        // The next one there is told of too.
        let mut twice = CodexTitles::default();
        for _ in 0..2 {
            let said = ["proj", "\u{2839} proj", "proj", "sh"].map(|title| twice.next(Some(title)));
            assert_eq!(said, [None, None, None, shell]);
        }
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
    fn claude_codes_title_tells_its_topic() {
        for title in ["\u{2733} Fix the login", "\u{2802} Fix the login", "\u{2810} Fix the login "]
        {
            assert_eq!(claude_topic(title), Some("Fix the login"), "{title}");
        }
        for none in [
            "\u{2733} Claude Code",
            "\u{2733} ",
            "",
            "build-box",
            "me@build-box: ~/api",
            "vim a.rs",
        ] {
            assert_eq!(claude_topic(none), None, "{none}");
        }
        // What it shows where it reports its state itself, and before it has a topic.
        for (title, may) in [("Fix the login", true), ("Claude Code", false), ("", false)] {
            assert_eq!((claude_topic(title), may_say_topic(title)), (None, may), "{title}");
        }
        assert!(may_say_topic("\u{2733} Fix the login") && !may_say_topic("\u{2733} Claude Code"));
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

    fn rule_of(agent: &str) -> &'static TitleRule {
        match &find(agent).unwrap().state {
            StateFrom::Title(rule) => rule,
            other => panic!("{agent}: {other:?}"),
        }
    }

    #[test]
    fn an_agents_first_character_is_its_state() {
        let after = |agent: &str, titles: &[&str]| {
            let mut current: Option<PulseInfo> = None;
            for title in titles {
                let next = rule_status(rule_of(agent), Some(title), current.as_ref());
                current = next.or(current);
            }
            current.map(|info| (info.agent, info.status))
        };
        let is = |status| Some((Agent::Program, status));
        let working = "\u{2726}  Working\u{2026} (shop)";
        let silent = "\u{23f2}  Working\u{2026} (shop)";
        let asks = "\u{270b}  Action Required (shop)";
        let rest = "\u{25c7}  Ready (shop)";
        assert_eq!(after("gemini", &[rest]), None, "nothing happened yet");
        assert_eq!(after("gemini", &[rest, working]), is(Status::Working));
        assert_eq!(after("gemini", &[silent]), is(Status::Working));
        assert_eq!(after("gemini", &[working, asks]), is(Status::Waiting));
        assert_eq!(after("gemini", &[working, asks, working, rest]), is(Status::Done));
        assert_eq!(after("gemini", &[working, asks, rest]), is(Status::Idle));
        assert_eq!(after("gemini", &[working, "PowerShell"]), is(Status::Working), "no word");
        // Whatever else its title is, Qoder rests.
        assert_eq!(after("qoder", &["shop"]), None);
        assert_eq!(after("qoder", &["\u{2726} shop", "\u{25b2} shop"]), is(Status::Waiting));
        assert_eq!(after("qoder", &["\u{2726} shop", "shop"]), is(Status::Done));

        let gemini = rule_of("gemini");
        let busy = rule_status(gemini, Some(working), None).unwrap();
        assert_eq!(rule_status(gemini, Some(silent), Some(&busy)), None, "the same again");
        assert_eq!(rule_status(gemini, None, Some(&busy)), None);
        // An agent that reports itself wins.
        let claude = claude(Status::Working, Key::Thinking);
        assert_eq!(rule_status(gemini, Some(working), Some(&claude)), None);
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
