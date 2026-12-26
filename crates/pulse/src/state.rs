//! What the user reads of a pane's agent, everywhere the same three states, and nothing when it is
//! idle: working, needs the user, done until looked at. Sidebar, headers, Ctrl+K, messages and
//! Discord take it from here (the app's `Workspace::pane_state`), never from a status itself.

use trunkr_core::theme_file::STATE_DEFAULTS;

use crate::wait::{wait_kind_of, waited_label};
use crate::{Agent, PulseInfo, Status};

/// In order of urgency, so `max` is the one a tab or a project shows ([`roll_up`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AgentState {
    Done,
    Working,
    NeedsYou,
}

impl AgentState {
    /// The state in words: tooltips, messages and Ctrl+K. A row, a tab and a header show its mark.
    pub fn word(self) -> &'static str {
        match self {
            AgentState::Done => "Done",
            AgentState::Working => "Working",
            AgentState::NeedsYou => "Needs you",
        }
    }

    /// Its colour in the built-in themes; a theme file can change it (`theme_file::STATE_KEYS`).
    pub fn color(self) -> u32 {
        STATE_DEFAULTS[match self {
            AgentState::Working => 0,
            AgentState::NeedsYou => 1,
            AgentState::Done => 2,
        }]
    }
}

/// The state of a pane whose agent last reported `info`. `seen`: the user has been in the pane
/// since it finished. An approval and a question are one state, as the user does the same in both
/// cases: go there. An error a program reported (its shell runs on) is Done until looked at: no
/// later report has to come, so a mark of its own might never go.
pub fn shown_state(info: Option<&PulseInfo>, seen: bool) -> Option<AgentState> {
    let info = info?;
    if wait_kind_of(Some(info)).is_some() {
        return Some(AgentState::NeedsYou);
    }
    let finished = match info.status {
        Status::Working => return Some(AgentState::Working),
        Status::Done => true,
        Status::Exited => info.agent == Agent::Program,
        Status::Waiting | Status::Idle => false,
    };
    (finished && !seen).then_some(AgentState::Done)
}

/// A tab's, a worktree's or a project's state: the most urgent of its panes.
pub fn roll_up(states: impl IntoIterator<Item = Option<AgentState>>) -> Option<AgentState> {
    states.into_iter().max().flatten()
}

/// What stands behind a pane's state: what it waits for, what it works on, or that a program ended
/// with an error; `None` when there is no more to say than the state.
pub fn doing(info: &PulseInfo) -> Option<String> {
    let (what, gap) = match (wait_kind_of(Some(info)), info.status) {
        (Some(kind), _) => {
            let text = kind.text();
            (text[..1].to_lowercase() + &text[1..], " \u{b7} ")
        }
        (None, Status::Working) => (info.label.clone(), " "),
        (None, Status::Exited) if info.agent == Agent::Program => {
            ("stopped with an error".to_owned(), " \u{b7} ")
        }
        _ => return None,
    };
    let said = [what.as_str(), info.detail.as_deref().unwrap_or_default()];
    let said: Vec<&str> = said.into_iter().filter(|s| !s.is_empty()).collect();
    (!said.is_empty()).then(|| said.join(gap))
}

/// A state in one line: `Needs you: wants your approval, 4 min`, `Working: Editing main.rs, 3
/// min`, `Done, 12 min`. `held_ms`: how long it has held, left out under a minute.
pub fn state_line(state: AgentState, doing: Option<&str>, held_ms: u64) -> String {
    let doing = doing.map_or(String::new(), |d| format!(": {d}"));
    let held = match i64::try_from(held_ms).unwrap_or(i64::MAX) {
        ..60_000 => String::new(),
        ms => format!(", {}", waited_label(ms)),
    };
    format!("{}{doing}{held}", state.word())
}

/// What the tooltip of a pane's header has to say: all that the header itself leaves out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TipFacts {
    /// The pane's name, where the header cuts it.
    pub name: Option<String>,
    /// The state of its agent, and for how long in ms.
    pub state: Option<(AgentState, u64)>,
    pub doing: Option<String>,
    /// Its project and branch, or its tab.
    pub place: Option<String>,
    pub folder: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub account: Option<String>,
    /// What is wrong with that account here.
    pub trouble: Option<String>,
    /// How full the context window is: a share, or the tokens in it where its size is not known.
    pub context: Option<String>,
    /// What the account has used of its plan.
    pub plan: Option<String>,
    /// The server the pane is on.
    pub connection: Option<String>,
    /// Nothing there keeps the pane's program running without the connection.
    pub ends_with_it: bool,
    pub queued: usize,
}

/// The tooltip's lines, each only where it says something: the name, the state, where the pane is,
/// its folder, its agent, what that has used, its server, its queue.
pub fn tip(facts: &TipFacts) -> String {
    let dots = |parts: [Option<String>; 3]| {
        let parts: Vec<String> = parts.into_iter().flatten().filter(|p| !p.is_empty()).collect();
        (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
    };
    let state = facts.state.map(|(s, held)| state_line(s, facts.doing.as_deref(), held));
    let agent = dots([facts.agent.clone(), facts.model.clone(), facts.account.clone()]);
    let used = facts.context.as_ref().map(|c| format!("Context {c}"));
    // Without the context the plan starts the line.
    let used = dots([used, facts.plan.clone(), None]).map(|line| {
        let mut chars = line.chars();
        chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
    });
    let queued = match facts.queued {
        0 => None,
        1 => Some("1 prompt queued".to_owned()),
        n => Some(format!("{n} prompts queued")),
    };
    let lines = [
        facts.name.clone(),
        state,
        facts.place.clone(),
        facts.folder.clone(),
        agent,
        facts.trouble.clone(),
        used,
        facts.connection.as_ref().map(|on| format!("On {on}")),
        facts.ends_with_it.then(|| "Ends with the connection".to_owned()),
        queued,
    ];
    let lines: Vec<String> = lines.into_iter().flatten().filter(|l| !l.is_empty()).collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::AgentState::{Done, NeedsYou, Working};
    use super::*;

    fn info(status: Status) -> PulseInfo {
        PulseInfo { status, label: "Editing".into(), ..PulseInfo::default() }
    }

    #[test]
    fn a_status_is_one_of_three_states_or_none() {
        let approval = |status| PulseInfo { needs_approval: true, ..info(status) };
        let error = PulseInfo { agent: Agent::Program, ..info(Status::Exited) };
        let table = [
            // An approval counts whatever the turn reads: working, done, a dead shell.
            (approval(Status::Waiting), Some(NeedsYou), Some(NeedsYou)),
            (approval(Status::Working), Some(NeedsYou), Some(NeedsYou)),
            (approval(Status::Done), Some(NeedsYou), Some(NeedsYou)),
            (info(Status::Waiting), Some(NeedsYou), Some(NeedsYou)),
            (info(Status::Working), Some(Working), Some(Working)),
            (info(Status::Done), Some(Done), None),
            (error, Some(Done), None),
            (info(Status::Idle), None, None),
            (info(Status::Exited), None, None),
        ];
        for (info, fresh, seen) in table {
            assert_eq!(shown_state(Some(&info), false), fresh, "{info:?}");
            assert_eq!(shown_state(Some(&info), true), seen, "seen, {info:?}");
        }
        assert_eq!(shown_state(None, false), None);
    }

    #[test]
    fn a_group_shows_its_most_urgent_pane() {
        assert_eq!(roll_up([Some(Done), Some(Working), None]), Some(Working));
        assert_eq!(roll_up([Some(Working), Some(NeedsYou), Some(Done)]), Some(NeedsYou));
        assert_eq!(roll_up([None, Some(Done)]), Some(Done));
        assert_eq!(roll_up([None, None]), None);
        assert_eq!(roll_up([]), None);
    }

    #[test]
    fn a_state_in_one_line_says_what_for_and_how_long() {
        let line = |info: &PulseInfo, held| {
            let state = shown_state(Some(info), false).expect("a state");
            state_line(state, doing(info).as_deref(), held)
        };
        let min = 60_000;
        let approval = PulseInfo { needs_approval: true, ..info(Status::Working) };
        assert_eq!(line(&approval, 4 * min), "Needs you: wants your approval, 4 min");
        let asks = PulseInfo { detail: Some("Delete 3 files?".into()), ..info(Status::Waiting) };
        let said = "Needs you: waits for your answer \u{b7} Delete 3 files?, 1 min";
        assert_eq!(line(&asks, min), said);
        let works = PulseInfo { detail: Some("main.rs".into()), ..info(Status::Working) };
        assert_eq!(line(&works, 3 * min), "Working: Editing main.rs, 3 min");
        let bare = PulseInfo { label: String::new(), ..info(Status::Working) };
        assert_eq!(line(&bare, 3 * min), "Working, 3 min");
        assert_eq!(line(&bare, min - 1), "Working");
        assert_eq!(line(&info(Status::Done), 12 * min), "Done, 12 min");
        let error = PulseInfo { agent: Agent::Program, ..info(Status::Exited) };
        assert_eq!(line(&error, min), "Done: stopped with an error, 1 min");
    }

    #[test]
    fn a_headers_tooltip_leaves_out_what_says_nothing() {
        let all = TipFacts {
            name: Some("api tests".into()),
            state: Some((NeedsYou, 4 * 60_000)),
            doing: Some("wants your approval".into()),
            place: Some("shop · fix/header".into()),
            folder: Some("~/code/shop".into()),
            agent: Some("Claude Code".into()),
            model: Some("Opus".into()),
            account: Some("work".into()),
            trouble: Some("Signed out".into()),
            context: Some("62%".into()),
            plan: Some("week 41% · 5 h 12%".into()),
            connection: Some("build-box".into()),
            ends_with_it: true,
            queued: 2,
        };
        let said = [
            "api tests",
            "Needs you: wants your approval, 4 min",
            "shop · fix/header",
            "~/code/shop",
            "Claude Code · Opus · work",
            "Signed out",
            "Context 62% · week 41% · 5 h 12%",
            "On build-box",
            "Ends with the connection",
            "2 prompts queued",
        ];
        assert_eq!(tip(&all), said.join("\n"));
        assert_eq!(tip(&TipFacts::default()), "");
        let shell = TipFacts { folder: Some("~/code".into()), ..TipFacts::default() };
        assert_eq!(tip(&shell), "~/code");
        let plan = TipFacts { plan: Some("week 41%".into()), queued: 1, ..TipFacts::default() };
        assert_eq!(tip(&plan), "Week 41%\n1 prompt queued");
    }

    /// #815: the colours theme files change, and what the built-in themes have there.
    #[test]
    fn the_states_take_the_theme_files_colours() {
        assert_eq!([Working, NeedsYou, Done].map(AgentState::color)[..], STATE_DEFAULTS[..3]);
        assert_eq!(STATE_DEFAULTS[..3], [0x5fa3a3, 0xd9b06c, 0x6c9ed9]);
    }
}
