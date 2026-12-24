//! The activity log (#624), in the side panel's Activity tab (#760): every agent as it is now
//! ([`agents`], under its state's [`Group`]), over what the agents did ([`Log`]). The log gets one entry per change of state
//! ([`step`]), not per tool call of a turn: what an agent does right now is its row in the list.
//! The app adds what an agent asked of it through the tools. In memory only, never saved.

use std::collections::VecDeque;

use crate::display::{RowStatus, is_agent, status_parts};
use crate::inbox::{InboxPane, bucket};
use crate::wait::{WaitKind, wait_kind_of};
use crate::{APPROVAL_LABEL, PulseInfo, Status};

/// How many entries the log keeps: the oldest one goes for a new one.
pub const MAX_ENTRIES: usize = 500;
/// How many of them one pane may hold: beyond that its own oldest one goes. A status is a line
/// in a pane's output, which any program there can print without end (#510): that costs the pane
/// its own history, never the others'.
pub const MAX_PER_PANE: usize = 100;
/// Where an entry's text is cut: a command an agent asks to run can be 4000 characters.
pub const MAX_TEXT: usize = 200;

/// One line of the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// When, on the wall clock (ms since the epoch): shown as the time of day.
    pub at: u64,
    pub leaf_id: String,
    /// `<pane> · <tab>`, as they were named then.
    pub label: String,
    pub text: String,
    /// The state's Pulse colour; `None` for what an agent asked through the tools.
    pub color: Option<u32>,
}

/// The log, oldest first.
#[derive(Clone, Debug, Default)]
pub struct Log(VecDeque<Entry>);

impl Log {
    pub fn add(&mut self, mut entry: Entry) {
        if let Some((cut, _)) = entry.text.char_indices().nth(MAX_TEXT) {
            entry.text.truncate(cut);
            entry.text.push('\u{2026}');
        }
        let of_pane = |e: &Entry| e.leaf_id == entry.leaf_id;
        if self.0.iter().filter(|&e| of_pane(e)).count() >= MAX_PER_PANE {
            if let Some(oldest) = self.0.iter().position(of_pane) {
                self.0.remove(oldest);
            }
        } else if self.0.len() >= MAX_ENTRIES {
            self.0.pop_front();
        }
        self.0.push_back(entry);
    }

    /// As the panel lists it.
    pub fn newest_first(&self) -> Vec<Entry> {
        self.0.iter().rev().cloned().collect()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// A pane's new status against the state the log holds of it (`last`, kept per pane): the
/// entry's text and colour when the state changed, else `None`. Working is one state whatever
/// the tool, as in the inbox, so the steps of a turn add nothing. An agent at rest (ready, or its
/// session ended) says nothing, and its next turn is said again. Every pane's shell ends, an
/// agent's or not: that is said only of a pane an agent has reported in.
pub fn step(info: &PulseInfo, last: &mut Option<&'static str>) -> Option<(String, u32)> {
    let (state, text) = match wait_kind_of(Some(info)) {
        Some(WaitKind::Approval) => ("approval", APPROVAL_LABEL.to_owned()),
        Some(WaitKind::Input) => ("input", "Needs your input".to_owned()),
        None => match info.status {
            Status::Working => ("working", "Working".to_owned()),
            Status::Done => {
                let took = info.dur.as_deref().filter(|d| !d.is_empty());
                ("done", took.map_or("Done".to_owned(), |d| format!("Done, took {d}")))
            }
            // A program's error (#759) is said even as its first word: its own, not a shell's.
            Status::Exited if last.is_some() || info.agent == crate::Agent::Program => {
                let said = if info.label.is_empty() { "Exited" } else { info.label.as_str() };
                ("exited", said.to_owned())
            }
            Status::Exited => return None,
            Status::Idle | Status::Waiting => {
                *last = Some("rest");
                return None;
            }
        },
    };
    if *last == Some(state) {
        return None;
    }
    *last = Some(state);
    Some((text, info.color()))
}

/// Which of the panel's sections an agent is under (#760), in Activity's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    NeedsYou,
    Done,
    Working,
    Idle,
}

impl Group {
    pub const ALL: [Group; 4] = [Group::NeedsYou, Group::Done, Group::Working, Group::Idle];

    pub fn title(self) -> &'static str {
        match self {
            Group::NeedsYou => "Needs you",
            Group::Done => "Done",
            Group::Working => "Working",
            Group::Idle => "Idle",
        }
    }

    /// What the section says while no agent is in it.
    pub fn empty(self) -> &'static str {
        match self {
            Group::NeedsYou => "Nobody needs you",
            Group::Done => "Nothing done",
            Group::Working => "No agent at work",
            Group::Idle => "No idle agent",
        }
    }

    /// The app's debug selectors.
    pub fn id(self) -> &'static str {
        match self {
            Group::NeedsYou => "needs-you",
            Group::Done => "done",
            Group::Working => "working",
            Group::Idle => "idle",
        }
    }

    /// The heading's mark.
    pub fn status(self) -> RowStatus {
        RowStatus::Pulse(match self {
            Group::NeedsYou => Status::Waiting,
            Group::Done => Status::Done,
            Group::Working => Status::Working,
            Group::Idle => Status::Idle,
        })
    }

    /// The inbox's bucket's: an agent at rest (ready, a program's error) is in none.
    fn of(bucket: Option<usize>) -> Group {
        match bucket {
            Some(0 | 1) => Group::NeedsYou,
            Some(2) => Group::Done,
            Some(3) => Group::Working,
            _ => Group::Idle,
        }
    }
}

/// One agent in the panel's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentRow {
    pub leaf_id: String,
    /// Its pane's name, and its tab's.
    pub name: String,
    pub tab: String,
    /// Which agent it is: Claude, Codex, OpenCode.
    pub agent: &'static str,
    /// Its state and what it does now, in its pane header's words.
    pub state: String,
    /// What follows the state in [`state`](Self::state): the line after a badge (#752).
    pub detail: String,
    pub color: u32,
    /// Its state, for its mark and badge (#752).
    pub status: RowStatus,
    /// How long its state has held (#753): the app's to fill, it keeps the clock.
    pub age: String,
    /// The same in ms, which Needs you is sorted by.
    pub held: u64,
    pub group: Group,
}

/// Every pane with an agent: the ones that want the user first, in the inbox's order (needs
/// you, done, working), then the ones at rest; the tab order stands within each. `telemetry`
/// (`settings.pulse.telemetry`) adds what it adds to the pane header: the mode, the subagents
/// and the turn's duration.
pub fn agents(panes: &[InboxPane], telemetry: bool) -> Vec<AgentRow> {
    let mut rows: Vec<(usize, AgentRow)> = panes
        .iter()
        .filter_map(|p| {
            let pulse = p.pulse.filter(|i| is_agent(Some(*i)))?;
            let parts = status_parts(pulse, telemetry);
            let bucket = bucket(pulse);
            let name = p.pane_name.unwrap_or("Terminal");
            let row = AgentRow {
                leaf_id: p.leaf_id.into(),
                name: name.into(),
                // A tab named as its pane (#976) is not said again under it.
                tab: if p.tab_title == name { String::new() } else { p.tab_title.into() },
                agent: pulse.agent.label(),
                state: parts.join(" \u{b7} "),
                detail: parts[1..].join(" \u{b7} "),
                color: pulse.color(),
                status: RowStatus::of(pulse),
                age: String::new(),
                held: 0,
                group: Group::of(bucket),
            };
            Some((bucket.unwrap_or(usize::MAX), row))
        })
        .collect();
    // Stable: the tab order stands within a bucket.
    rows.sort_by_key(|(b, _)| *b);
    rows.into_iter().map(|(_, row)| row).collect()
}

/// The panel's sections in [`Group::ALL`]'s order: Needs you with the longest wait first, the
/// others in the order `rows` has them (the tab order).
pub fn sections(rows: &[AgentRow]) -> [(Group, Vec<&AgentRow>); 4] {
    Group::ALL.map(|group| {
        let mut of: Vec<&AgentRow> = rows.iter().filter(|r| r.group == group).collect();
        if group == Group::NeedsYou {
            of.sort_by_key(|r| std::cmp::Reverse(r.held));
        }
        (group, of)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{APPROVAL_COLOR, Agent};

    fn info(status: Status) -> PulseInfo {
        PulseInfo { status, label: "Editing".into(), ..PulseInfo::default() }
    }

    /// An entry of pane `pane`.
    fn entry(pane: u64, at: u64, text: &str) -> Entry {
        Entry {
            at,
            leaf_id: format!("pane-{pane}"),
            label: "A \u{b7} Tab".into(),
            text: text.into(),
            color: None,
        }
    }

    /// The states one after another, as the log words them.
    fn said(statuses: &[PulseInfo]) -> Vec<String> {
        let mut last = None;
        statuses.iter().filter_map(|i| step(i, &mut last)).map(|(text, _)| text).collect()
    }

    #[test]
    fn a_turn_is_one_entry_per_state_whatever_its_steps() {
        let reading = PulseInfo { detail: Some("a.rs".into()), ..info(Status::Working) };
        let editing = PulseInfo { detail: Some("b.rs".into()), ..info(Status::Working) };
        let approval = PulseInfo { needs_approval: true, ..info(Status::Working) };
        let done = PulseInfo { dur: Some("1m4s".into()), ..info(Status::Done) };
        let turn = [
            info(Status::Working),
            reading,
            editing.clone(),
            approval,
            editing,
            info(Status::Waiting),
            info(Status::Working),
            done.clone(),
            done,
        ];
        assert_eq!(
            said(&turn),
            [
                "Working",
                "Needs approval",
                "Working",
                "Needs your input",
                "Working",
                "Done, took 1m4s"
            ]
        );
        // A finished turn without its time, and each state in its Pulse colour.
        let mut last = None;
        assert_eq!(
            step(&info(Status::Done), &mut last),
            Some(("Done".into(), Status::Done.color()))
        );
        let asks = PulseInfo { needs_approval: true, ..info(Status::Waiting) };
        assert_eq!(step(&asks, &mut last), Some(("Needs approval".into(), APPROVAL_COLOR)));
    }

    #[test]
    fn ready_says_nothing_and_the_next_turn_is_said_again() {
        let turns = [
            info(Status::Idle),
            info(Status::Working),
            info(Status::Done),
            info(Status::Idle),
            info(Status::Working),
        ];
        assert_eq!(said(&turns), ["Working", "Done", "Working"]);
    }

    #[test]
    fn an_ended_shell_is_said_of_a_pane_an_agent_reported_in_and_of_no_other() {
        let exited = PulseInfo { label: "Exited (1)".into(), ..info(Status::Exited) };
        // A plain shell: nothing to say, however often it ends.
        assert!(said(&[exited.clone(), exited.clone()]).is_empty());
        // An agent's, once and in the pane's own words: mid-turn, and at rest too.
        let ended = [info(Status::Working), exited.clone(), exited.clone()];
        assert_eq!(said(&ended), ["Working", "Exited (1)"]);
        assert_eq!(said(&[info(Status::Idle), exited.clone()]), ["Exited (1)"]);
        assert_eq!(said(&[info(Status::Done), info(Status::Idle), exited]), ["Done", "Exited (1)"]);
        let unnamed = PulseInfo { label: String::new(), ..info(Status::Exited) };
        assert_eq!(said(&[info(Status::Done), unnamed]), ["Done", "Exited"]);
        let error = PulseInfo {
            agent: crate::Agent::Program,
            label: "Error".into(),
            ..info(Status::Exited)
        };
        assert_eq!(said(&[error]), ["Error"], "#759: a program's error, first or not");
    }

    #[test]
    fn the_log_keeps_the_newest_entries_and_cuts_a_long_text() {
        let mut log = Log::default();
        // Each from a pane of its own: no pane is near its own limit.
        for at in 0..MAX_ENTRIES as u64 + 3 {
            log.add(entry(at, at, "x"));
        }
        let kept = log.newest_first();
        assert_eq!(kept.len(), MAX_ENTRIES);
        assert_eq!((kept[0].at, kept[MAX_ENTRIES - 1].at), (MAX_ENTRIES as u64 + 2, 3));
        log.clear();
        assert!(log.newest_first().is_empty());
        // Cut by characters, never inside one.
        log.add(entry(1, 1, &"\u{e4}".repeat(MAX_TEXT + 50)));
        log.add(entry(1, 2, &"y".repeat(MAX_TEXT)));
        let kept = log.newest_first();
        assert_eq!(kept[0].text, "y".repeat(MAX_TEXT));
        assert_eq!(kept[1].text, format!("{}\u{2026}", "\u{e4}".repeat(MAX_TEXT)));
    }

    /// #510: a pane that reports without end loses its own oldest entries, never another's.
    #[test]
    fn a_pane_that_reports_without_end_pushes_out_only_its_own_entries() {
        let mut log = Log::default();
        log.add(entry(1, 0, "quiet"));
        for at in 1..=3 * MAX_PER_PANE as u64 {
            log.add(entry(2, at, "loud"));
        }
        let kept = log.newest_first();
        assert_eq!(kept.len(), MAX_PER_PANE + 1);
        // The quiet pane's entry is still there, and of the loud one the newest.
        assert_eq!(kept[MAX_PER_PANE].text, "quiet");
        assert_eq!((kept[0].at, kept[MAX_PER_PANE - 1].at), (300, 201));
    }

    #[test]
    fn every_agent_is_listed_the_ones_that_want_the_user_first() {
        let work = PulseInfo { detail: Some("main.rs".into()), ..info(Status::Working) };
        let done = PulseInfo { label: "Done".into(), dur: Some("4s".into()), ..info(Status::Done) };
        let asks = PulseInfo { needs_approval: true, ..info(Status::Working) };
        let rest = PulseInfo { label: "Ready".into(), agent: Agent::Codex, ..info(Status::Idle) };
        let exited = info(Status::Exited);
        let pane = |id: &'static str, pulse| InboxPane {
            leaf_id: id,
            pane_name: Some(id),
            tab_title: "Tab",
            pulse,
        };
        let panes = [
            pane("rest", Some(&rest)),
            pane("work", Some(&work)),
            pane("shell", None),
            pane("done", Some(&done)),
            pane("gone", Some(&exited)),
            pane("asks", Some(&asks)),
        ];
        // Without the telemetry the header leaves out too: no duration.
        let plain = agents(&panes, false);
        assert_eq!(plain[1].state, "Done");
        let rows = agents(&panes, true);
        let listed: Vec<(&str, &str, &str)> =
            rows.iter().map(|r| (r.leaf_id.as_str(), r.agent, r.state.as_str())).collect();
        assert_eq!(
            listed,
            [
                ("asks", "Claude", "Needs approval"),
                ("done", "Claude", "Done \u{b7} 4s"),
                ("work", "Claude", "Editing \u{b7} main.rs"),
                ("rest", "Codex", "Ready"),
            ]
        );
        assert_eq!((rows[0].name.as_str(), rows[0].tab.as_str()), ("asks", "Tab"));
        assert_eq!((rows[0].color, rows[2].color), (APPROVAL_COLOR, Status::Working.color()));
    }

    /// The panes of one tab, each with its status.
    fn rows_of(panes: &[(&'static str, Option<&PulseInfo>)]) -> Vec<AgentRow> {
        let panes: Vec<InboxPane> = panes
            .iter()
            .map(|&(id, pulse)| InboxPane {
                leaf_id: id,
                pane_name: Some(id),
                tab_title: "Tab",
                pulse,
            })
            .collect();
        agents(&panes, false)
    }

    fn ids<'a>(rows: &[&'a AgentRow]) -> Vec<&'a str> {
        rows.iter().map(|r| r.leaf_id.as_str()).collect()
    }

    /// #760: WHEN the panel is open THEN every agent sits in the section of its state.
    #[test]
    fn every_agent_sits_in_the_section_of_its_state() {
        let approval = PulseInfo { needs_approval: true, ..info(Status::Working) };
        let input = info(Status::Waiting);
        let (done, working, idle) = (info(Status::Done), info(Status::Working), info(Status::Idle));
        let error =
            PulseInfo { agent: Agent::Program, label: "Error".into(), ..info(Status::Exited) };
        let exited = info(Status::Exited);
        let rows = rows_of(&[
            ("e", Some(&idle)),
            ("a", Some(&approval)),
            ("d", Some(&working)),
            ("h", None),
            ("c", Some(&done)),
            ("f", Some(&error)),
            ("b", Some(&input)),
            ("g", Some(&exited)),
        ]);
        let got = sections(&rows);
        assert_eq!(got.each_ref().map(|(g, _)| *g), Group::ALL);
        assert_eq!(ids(&got[0].1), ["a", "b"]);
        assert_eq!(ids(&got[1].1), ["c"]);
        assert_eq!(ids(&got[2].1), ["d"]);
        // A program's error is an agent at rest, with its square mark: not dropped.
        assert_eq!(ids(&got[3].1), ["e", "f"]);
        assert_eq!(got[3].1[1].status, RowStatus::Pulse(Status::Exited));
    }

    #[test]
    fn needs_you_puts_the_longest_wait_first_and_the_rest_keep_the_tab_order() {
        let (input, working) = (info(Status::Waiting), info(Status::Working));
        let mut rows = rows_of(&[
            ("w1", Some(&working)),
            ("n1", Some(&input)),
            ("w2", Some(&working)),
            ("n5", Some(&input)),
            ("n3", Some(&input)),
        ]);
        for row in &mut rows {
            row.held = match row.leaf_id.as_str() {
                "n1" => 1_000,
                "n5" => 5_000,
                "n3" => 3_000,
                "w1" => 9_000,
                _ => 1_000,
            };
        }
        let got = sections(&rows);
        assert_eq!(ids(&got[0].1), ["n5", "n3", "n1"]);
        assert_eq!(ids(&got[2].1), ["w1", "w2"]);
    }

    /// #760: WHEN an agent changes state THEN its row moves to that section.
    #[test]
    fn a_change_of_state_moves_the_row() {
        let in_group = |info: &PulseInfo| {
            let rows = rows_of(&[("a", Some(info))]);
            let got = sections(&rows);
            got.iter().filter(|(_, r)| !r.is_empty()).map(|(g, _)| *g).collect::<Vec<_>>()
        };
        assert_eq!(in_group(&info(Status::Working)), [Group::Working]);
        assert_eq!(in_group(&info(Status::Done)), [Group::Done]);
    }

    /// #760: WHEN a section has no agent THEN it says so in one short line.
    #[test]
    fn every_section_has_its_title_and_its_empty_line() {
        assert_eq!(Group::ALL.map(Group::title), ["Needs you", "Done", "Working", "Idle"]);
        assert_eq!(
            Group::ALL.map(Group::empty),
            ["Nobody needs you", "Nothing done", "No agent at work", "No idle agent"]
        );
        assert!(sections(&[]).iter().all(|(_, rows)| rows.is_empty()));
    }
}
