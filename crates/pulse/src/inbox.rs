//! The agent inbox (#624): which panes want the user, behind the title bar's Activity: each pane
//! with a state, most urgent first.

use crate::PulseInfo;
use crate::state::AgentState;
use crate::wait::wait_kind_of;

/// One pane, as the app collects it across every tab.
#[derive(Clone, Copy, Debug)]
pub struct InboxPane<'a> {
    pub leaf_id: &'a str,
    pub pane_name: Option<&'a str>,
    pub tab_title: &'a str,
    pub pulse: Option<&'a PulseInfo>,
    /// What the user reads of it ([`crate::state::shown_state`]).
    pub state: Option<AgentState>,
}

/// One row of Activity's list (#583): `<pane> · <tab>` under its group's caption, the state on the
/// right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxRow {
    pub leaf_id: String,
    pub label: String,
    /// Needs you, Done or Working: the caption the row sits under.
    pub group: &'static str,
    /// What it waits for, or how long a finished turn took.
    pub says: Option<String>,
    /// Its state, for its mark (#752).
    pub state: AgentState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inbox {
    pub rows: Vec<InboxRow>,
    /// Activity's number: the panes blocked on the user, else the finished ones, else the working.
    pub count: usize,
    /// The first row's state: Activity's colour.
    pub state: AgentState,
    /// Something is blocked on the user: Activity's ping.
    pub urgent: bool,
    /// Activity's tooltip.
    pub title: String,
}

/// The rows' order: who needs the user, then what is done, then what still works.
const ORDER: [AgentState; 3] = [AgentState::NeedsYou, AgentState::Done, AgentState::Working];

/// How a row names its pane: `<pane> · <tab>`.
/// A tab named as its pane (#976) is not said twice.
pub fn label(p: &InboxPane) -> String {
    let name = p.pane_name.unwrap_or("Terminal");
    if p.tab_title == name {
        return name.to_owned();
    }
    format!("{name} \u{b7} {}", p.tab_title)
}

/// Activity's tooltip: what its list holds, and how long the agent that has waited on the user
/// longest has waited (#753).
pub fn tip(inbox: Option<&Inbox>, longest_wait_ms: Option<u64>) -> String {
    let mut tip =
        inbox.map_or_else(|| "Activity".to_owned(), |i| format!("Activity · {}", i.title));
    if let Some(ms) = longest_wait_ms {
        tip.push_str(&format!(" · longest wait {}", crate::display::age(ms)));
    }
    tip
}

/// Activity's count and list, or `None` when nothing wants the user.
pub fn build_inbox(panes: &[InboxPane]) -> Option<Inbox> {
    let mut rows = Vec::new();
    for state in ORDER {
        // The tab order stands within a state.
        for p in panes.iter().filter(|p| p.state == Some(state)) {
            let says = match state {
                AgentState::NeedsYou => wait_kind_of(p.pulse).map(|kind| kind.text().to_owned()),
                AgentState::Done => {
                    let dur = p.pulse.and_then(|i| i.dur.as_deref()).filter(|d| !d.is_empty());
                    dur.map(|dur| format!("took {dur}"))
                }
                AgentState::Working => None,
            };
            let (leaf_id, label) = (p.leaf_id.into(), label(p));
            rows.push(InboxRow { leaf_id, label, group: state.word(), says, state });
        }
    }
    let state = rows.first()?.state;
    let of = |state| rows.iter().filter(|r| r.state == state).count();
    let [needs_you, done, working] = ORDER.map(of);
    let count = of(state);
    let mut parts = Vec::new();
    if needs_you > 0 {
        parts.push(format!("{needs_you} need{} you", if needs_you == 1 { "s" } else { "" }));
    }
    if done > 0 {
        parts.push(format!("{done} done"));
    }
    if working > 0 {
        parts.push(format!("{working} working"));
    }
    let total = rows.len();
    let title = format!("{total} agent{}: {}", if total == 1 { "" } else { "s" }, parts.join(", "));
    Some(Inbox { rows, count, state, urgent: needs_you > 0, title })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Status;
    use crate::state::shown_state;

    fn info(status: Status) -> PulseInfo {
        PulseInfo { status, label: "x".into(), ..PulseInfo::default() }
    }

    fn approval() -> PulseInfo {
        PulseInfo { needs_approval: true, ..info(Status::Waiting) }
    }

    fn pane<'a>(id: &'a str, pulse: Option<&'a PulseInfo>) -> InboxPane<'a> {
        named(id, "Tab", pulse)
    }

    fn named<'a>(id: &'a str, tab: &'a str, pulse: Option<&'a PulseInfo>) -> InboxPane<'a> {
        let state = shown_state(pulse, false);
        InboxPane { leaf_id: id, pane_name: Some(id), tab_title: tab, pulse, state }
    }

    fn ids(inbox: &Inbox) -> Vec<&str> {
        inbox.rows.iter().map(|r| r.leaf_id.as_str()).collect()
    }

    /// #753: Activity's tooltip names the longest wait on the user, and says nothing of one
    /// while no agent waits.
    #[test]
    fn the_tooltip_names_the_longest_wait() {
        let wait = info(Status::Waiting);
        let inbox = build_inbox(&[pane("a", Some(&wait))]);
        let four = Some(4 * 60_000 + 10);
        assert_eq!(tip(inbox.as_ref(), four), "Activity · 1 agent: 1 needs you · longest wait 4m");
        assert_eq!(tip(inbox.as_ref(), None), "Activity · 1 agent: 1 needs you");
        assert_eq!(tip(None, None), "Activity");
    }

    #[test]
    fn nothing_running_or_wanting_the_user_is_no_inbox() {
        assert_eq!(build_inbox(&[]), None);
        let (idle, exited) = (info(Status::Idle), info(Status::Exited));
        assert_eq!(
            build_inbox(&[pane("b", Some(&idle)), pane("c", None), pane("d", Some(&exited))]),
            None
        );
    }

    #[test]
    fn who_needs_the_user_leads_then_done_then_working_in_tab_order() {
        let (work, done, wait, appr) =
            (info(Status::Working), info(Status::Done), info(Status::Waiting), approval());
        let m = build_inbox(&[
            pane("work1", Some(&work)),
            pane("done1", Some(&done)),
            pane("wait1", Some(&wait)),
            pane("appr1", Some(&appr)),
        ])
        .unwrap();
        assert_eq!(ids(&m), ["wait1", "appr1", "done1", "work1"]);
        assert_eq!((m.count, m.state, m.urgent), (2, AgentState::NeedsYou, true));
        assert_eq!(m.title, "4 agents: 2 need you, 1 done, 1 working");
        let one = build_inbox(&[pane("w", Some(&wait))]).unwrap();
        assert_eq!(one.title, "1 agent: 1 needs you");
    }

    #[test]
    fn without_a_blocked_pane_done_then_working_counts_without_the_ping() {
        let (done, work) = (info(Status::Done), info(Status::Working));
        let m = build_inbox(&[
            pane("d1", Some(&done)),
            pane("d2", Some(&done)),
            pane("r", Some(&work)),
        ])
        .unwrap();
        assert_eq!((m.count, m.state, m.urgent), (2, AgentState::Done, false));
        assert_eq!(m.title, "3 agents: 2 done, 1 working");
        let m = build_inbox(&[pane("r", Some(&work))]).unwrap();
        assert_eq!((m.count, m.state, m.urgent), (1, AgentState::Working, false));
        assert_eq!(m.title, "1 agent: 1 working");
    }

    /// #976: a tab named as its pane is not said twice.
    #[test]
    fn a_tab_named_as_its_pane_is_said_once() {
        assert_eq!(label(&named("Fix login", "Fix login", None)), "Fix login");
        assert_eq!(label(&named("Fix login", "Backend", None)), "Fix login \u{b7} Backend");
    }

    #[test]
    fn rows_name_pane_tab_and_state_with_the_done_duration() {
        let appr = approval();
        let done = PulseInfo { dur: Some("1m4s".into()), ..info(Status::Done) };
        let (wait, work) = (info(Status::Waiting), info(Status::Working));
        let nameless = InboxPane { pane_name: None, ..named("c", "Play", Some(&wait)) };
        let m = build_inbox(&[
            named("Alpha", "Work", Some(&appr)),
            named("Beta", "Play", Some(&done)),
            nameless,
            named("Delta", "Work", Some(&work)),
        ])
        .unwrap();
        let rows: Vec<(&str, &str, Option<&str>)> =
            m.rows.iter().map(|r| (r.group, r.label.as_str(), r.says.as_deref())).collect();
        assert_eq!(
            rows,
            [
                ("Needs you", "Alpha \u{b7} Work", Some("Wants your approval")),
                ("Needs you", "Terminal \u{b7} Play", Some("Waits for your answer")),
                ("Done", "Beta \u{b7} Play", Some("took 1m4s")),
                ("Working", "Delta \u{b7} Work", None),
            ]
        );
    }
}
