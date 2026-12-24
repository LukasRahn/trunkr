//! The agent inbox (Electron's `src/renderer/inbox-model.ts` at 1d9af70f, #624): which panes want
//! the user, behind the title bar's Activity. Only the come-back states are rows (needs approval,
//! waiting, done), plus working panes at the bottom so Activity says something while agents run.
//! Idle and exited panes are what the sidebar dots already cover.

use crate::display::RowStatus;
use crate::wait::{WaitKind, wait_kind_of};
use crate::{APPROVAL_COLOR, APPROVAL_LABEL, INPUT_LABEL, PulseInfo, Status};

/// One pane, as the app collects it across every tab.
#[derive(Clone, Copy, Debug)]
pub struct InboxPane<'a> {
    pub leaf_id: &'a str,
    pub pane_name: Option<&'a str>,
    pub tab_title: &'a str,
    pub pulse: Option<&'a PulseInfo>,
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
    pub state: Option<String>,
    /// The colour every other Pulse dot of that state has.
    pub color: u32,
    /// Its state, for its mark and badge (#752).
    pub status: RowStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inbox {
    pub rows: Vec<InboxRow>,
    /// Activity's number: the panes blocked on the user, else the finished ones, else the working.
    pub count: usize,
    /// The worst state's colour (approval, waiting, done, working).
    pub color: u32,
    /// Something is blocked on the user: Activity's ping.
    pub urgent: bool,
    /// Activity's tooltip.
    pub title: String,
}

/// The pane's bucket, most urgent first. Working is one bucket whatever the tool, so Activity and
/// its rows never flap with each tool call. Blocked on the user is [`wait_kind_of`]'s call, the
/// one definition the agent office counts by too.
pub(crate) fn bucket(p: &PulseInfo) -> Option<usize> {
    match wait_kind_of(Some(p)) {
        Some(WaitKind::Approval) => Some(0),
        Some(WaitKind::Input) => Some(1),
        None if p.status == Status::Done => Some(2),
        None if p.status == Status::Working => Some(3),
        None => None,
    }
}

const GROUP: [&str; 4] = ["Needs you", "Needs you", "Done", "Working"];

/// How a row names its pane, here and in the activity log: `<pane> · <tab>`.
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
    let mut entries: Vec<(usize, InboxRow)> = panes
        .iter()
        .filter_map(|p| {
            let pulse = p.pulse?;
            let b = bucket(pulse)?;
            let state = match (b, pulse.dur.as_deref()) {
                (0, _) => Some(APPROVAL_LABEL.to_owned()),
                (1, _) => Some(INPUT_LABEL.to_owned()),
                (2, Some(dur)) if !dur.is_empty() => Some(format!("took {dur}")),
                _ => None,
            };
            let color = if b == 0 { APPROVAL_COLOR } else { pulse.status.color() };
            let row = InboxRow {
                leaf_id: p.leaf_id.into(),
                label: label(p),
                group: GROUP[b],
                state,
                color,
                status: RowStatus::of(pulse),
            };
            Some((b, row))
        })
        .collect();
    if entries.is_empty() {
        return None;
    }
    // Stable: the tab order stands within a bucket.
    entries.sort_by_key(|(b, _)| *b);
    let in_bucket = |pick: fn(usize) -> bool| entries.iter().filter(|(b, _)| pick(*b)).count();
    let (needs_you, done, working) =
        (in_bucket(|b| b < 2), in_bucket(|b| b == 2), in_bucket(|b| b == 3));
    let count = if needs_you > 0 {
        needs_you
    } else if done > 0 {
        done
    } else {
        working
    };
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
    let total = entries.len();
    let title = format!("{total} agent{}: {}", if total == 1 { "" } else { "s" }, parts.join(", "));
    let color = entries[0].1.color;
    let rows = entries.into_iter().map(|(_, row)| row).collect();
    Some(Inbox { rows, count, color, urgent: needs_you > 0, title })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(status: Status) -> PulseInfo {
        PulseInfo { status, label: "x".into(), ..PulseInfo::default() }
    }

    fn approval() -> PulseInfo {
        PulseInfo { needs_approval: true, ..info(Status::Waiting) }
    }

    fn pane<'a>(id: &'a str, pulse: Option<&'a PulseInfo>) -> InboxPane<'a> {
        InboxPane { leaf_id: id, pane_name: Some(id), tab_title: "Tab", pulse }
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
    fn approval_before_waiting_before_done_before_working_in_tab_order() {
        let (work, done, wait, appr) =
            (info(Status::Working), info(Status::Done), info(Status::Waiting), approval());
        let m = build_inbox(&[
            pane("work1", Some(&work)),
            pane("done1", Some(&done)),
            pane("wait1", Some(&wait)),
            pane("appr1", Some(&appr)),
            pane("wait2", Some(&wait)),
        ])
        .unwrap();
        assert_eq!(ids(&m), ["appr1", "wait1", "wait2", "done1", "work1"]);
    }

    #[test]
    fn the_most_urgent_tier_counts_and_the_worst_state_colours() {
        let (done, wait, appr, work) =
            (info(Status::Done), info(Status::Waiting), approval(), info(Status::Working));
        let m = build_inbox(&[
            pane("d", Some(&done)),
            pane("w", Some(&wait)),
            pane("a", Some(&appr)),
            pane("r", Some(&work)),
        ])
        .unwrap();
        assert_eq!((m.count, m.color, m.urgent), (2, APPROVAL_COLOR, true));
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
        assert_eq!((m.count, m.color, m.urgent), (2, Status::Done.color(), false));
        assert_eq!(m.title, "3 agents: 2 done, 1 working");
        let m = build_inbox(&[pane("r", Some(&work))]).unwrap();
        assert_eq!((m.count, m.color, m.urgent), (1, Status::Working.color(), false));
        assert_eq!(m.title, "1 agent: 1 working");
    }

    /// #976: a tab named as its pane is not said twice.
    #[test]
    fn a_tab_named_as_its_pane_is_said_once() {
        let p = |tab| InboxPane {
            leaf_id: "a",
            pane_name: Some("Fix login"),
            tab_title: tab,
            pulse: None,
        };
        assert_eq!(label(&p("Fix login")), "Fix login");
        assert_eq!(label(&p("Backend")), "Fix login \u{b7} Backend");
        let rows = crate::activity_log::agents(
            &[InboxPane { pulse: Some(&info(Status::Working)), ..p("Fix login") }],
            false,
        );
        assert_eq!(rows[0].tab, "");
        let rows = crate::activity_log::agents(
            &[InboxPane { pulse: Some(&info(Status::Working)), ..p("Backend") }],
            false,
        );
        assert_eq!(rows[0].tab, "Backend");
    }

    #[test]
    fn rows_name_pane_tab_and_state_with_the_done_duration() {
        let appr = approval();
        let done = PulseInfo { dur: Some("1m4s".into()), ..info(Status::Done) };
        let (wait, work) = (info(Status::Waiting), info(Status::Working));
        let m = build_inbox(&[
            InboxPane {
                leaf_id: "a",
                pane_name: Some("Alpha"),
                tab_title: "Work",
                pulse: Some(&appr),
            },
            InboxPane {
                leaf_id: "b",
                pane_name: Some("Beta"),
                tab_title: "Play",
                pulse: Some(&done),
            },
            InboxPane { leaf_id: "c", pane_name: None, tab_title: "Play", pulse: Some(&wait) },
            InboxPane {
                leaf_id: "d",
                pane_name: Some("Delta"),
                tab_title: "Work",
                pulse: Some(&work),
            },
        ])
        .unwrap();
        let rows: Vec<(&str, &str, Option<&str>)> =
            m.rows.iter().map(|r| (r.group, r.label.as_str(), r.state.as_deref())).collect();
        assert_eq!(
            rows,
            [
                ("Needs you", "Alpha \u{b7} Work", Some("Needs approval")),
                ("Needs you", "Terminal \u{b7} Play", Some("Needs input")),
                ("Done", "Beta \u{b7} Play", Some("took 1m4s")),
                ("Working", "Delta \u{b7} Work", None),
            ]
        );
    }

    /// The panes blocked on the user, over every Pulse shape a pane can be in, the odd ones
    /// included: an approval riding a working or a finished turn, or a dead shell (#1260). The
    /// agent office counts by the same `wait_kind_of`.
    #[test]
    fn blocked_means_the_same_for_every_shape() {
        let with = |status, needs_approval| PulseInfo { needs_approval, ..info(status) };
        let shapes = [
            (with(Status::Idle, false), false),
            (with(Status::Exited, false), false),
            (with(Status::Working, false), false),
            (with(Status::Done, false), false),
            (with(Status::Waiting, false), true),
            (with(Status::Waiting, true), true),
            (with(Status::Working, true), true),
            (with(Status::Done, true), true),
            (with(Status::Exited, true), true),
        ];
        for (p, blocked) in &shapes {
            let m = build_inbox(&[pane("p", Some(p))]);
            let needs_you = m.as_ref().is_some_and(|m| m.urgent);
            assert_eq!(needs_you, *blocked, "{:?} approval={}", p.status, p.needs_approval);
            assert_eq!(wait_kind_of(Some(p)).is_some(), *blocked);
        }
        let all: Vec<InboxPane> = shapes.iter().map(|(p, _)| pane("p", Some(p))).collect();
        assert_eq!(build_inbox(&all).unwrap().count, 5);
    }
}
