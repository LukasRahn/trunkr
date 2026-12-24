//! A pane blocked on the user for too long, said a second time. Pulse notifies on the TRANSITION
//! only, once, so a pane blocked for 25 minutes looks like one blocked for two seconds, and whoever
//! missed that one notice missed it for good.
//!
//! The escalation fires ONCE per stretch of waiting (a repeat every few minutes is noise); the
//! breathing frame is what keeps signalling while the pane is blocked. Do not make the notice
//! repeat: the frame already is the repetition. No clock here: the caller ticks and passes `now`
//! (ms).

use crate::{PulseInfo, Status};

/// Why a pane is blocked on the user. Approval outranks input: it is the more urgent of the two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitKind {
    Approval,
    Input,
}

impl WaitKind {
    /// What the user reads of it. Both kinds are one state ([`crate::state::AgentState::NeedsYou`]);
    /// which of the two it is stands in tooltips and messages.
    pub fn text(self) -> &'static str {
        match self {
            WaitKind::Approval => "Wants your approval",
            WaitKind::Input => "Waits for your answer",
        }
    }
}

/// How long a pane may sit blocked before Trunkr says something a second time.
pub const DEFAULT_STUCK_AFTER_MS: i64 = 10 * 60 * 1000;

/// Whether this report means the pane is blocked ON THE USER, and how: the one definition the
/// inbox and the escalation both ask. Approval is checked before the status: a
/// permission prompt can be up while the turn still reads as working, and that pane is every bit
/// as blocked. `Done` is no wait: it holds nothing up.
pub fn wait_kind_of(info: Option<&PulseInfo>) -> Option<WaitKind> {
    let info = info?;
    if info.needs_approval {
        return Some(WaitKind::Approval);
    }
    (info.status == Status::Waiting).then_some(WaitKind::Input)
}

/// One stretch of waiting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaitState {
    pub kind: WaitKind,
    /// When this stretch began, in ms.
    pub since: i64,
    /// Escalations already fired for THIS stretch.
    pub escalations: u32,
}

/// A fresh report folded into a pane's wait. Not blocked: `None`, which ends the stretch (the
/// caller drops it and re-arms). Newly blocked: a fresh stretch. Still blocked the same way: the
/// SAME stretch, so `since` cannot creep forward with every report (a pane that never stops
/// reporting would never escalate). Blocked another way: a fresh stretch, since input turning into
/// approval is a new thing to answer, and its count must reset or it could never announce itself.
pub fn next_wait(prev: Option<WaitState>, kind: Option<WaitKind>, now: i64) -> Option<WaitState> {
    let kind = kind?;
    match prev {
        Some(prev) if prev.kind == kind => Some(prev),
        _ => Some(WaitState { kind, since: now, escalations: 0 }),
    }
}

/// The same stretch, counted as announced.
pub fn mark_escalated(s: WaitState) -> WaitState {
    WaitState { escalations: s.escalations + 1, ..s }
}

/// A pane to announce.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DueEscalation {
    pub leaf_id: String,
    pub kind: WaitKind,
    /// How long the pane REALLY waited, which is what the notification says.
    pub waited_ms: i64,
}

/// Every pane whose wait passed `after_ms` and was not announced yet, in the order `waits` gives
/// them (the caller's pane order; a `HashMap` would not keep it).
pub fn due_escalations<'a>(
    waits: impl IntoIterator<Item = (&'a str, &'a WaitState)>,
    now: i64,
    after_ms: i64,
) -> Vec<DueEscalation> {
    waits
        .into_iter()
        .filter(|(_, s)| s.escalations == 0)
        // Deliberately not clamped at 0: a clock that stepped back makes this negative, below any
        // positive threshold, so nothing fires. A clamp would turn it into an instant escalation
        // with a threshold of 0. `waited_label` guards its own floor.
        .map(|(id, s)| (id, s, now - s.since))
        .filter(|&(_, _, waited)| waited >= after_ms)
        .map(|(id, s, waited)| DueEscalation {
            leaf_id: id.into(),
            kind: s.kind,
            waited_ms: waited,
        })
        .collect()
}

/// "12 min": whole minutes, floored, never below one, so a threshold under a minute still reads.
pub fn waited_label(ms: i64) -> String {
    format!("{} min", ms.div_euclid(60_000).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;
    const AFTER: i64 = DEFAULT_STUCK_AFTER_MS;

    fn info(status: Status, needs_approval: bool) -> PulseInfo {
        PulseInfo { status, needs_approval, ..PulseInfo::default() }
    }

    fn input(since: i64, escalations: u32) -> WaitState {
        WaitState { kind: WaitKind::Input, since, escalations }
    }

    #[test]
    fn approval_is_the_more_urgent_kind_whatever_the_status_says() {
        assert_eq!(wait_kind_of(Some(&info(Status::Waiting, true))), Some(WaitKind::Approval));
        // Approval can ride along with working: the tool call is up, the turn has not ended.
        assert_eq!(wait_kind_of(Some(&info(Status::Working, true))), Some(WaitKind::Approval));
        assert_eq!(wait_kind_of(Some(&info(Status::Waiting, false))), Some(WaitKind::Input));
    }

    #[test]
    fn nothing_that_holds_nothing_up_is_a_wait() {
        for status in [Status::Done, Status::Working, Status::Idle, Status::Exited] {
            assert_eq!(wait_kind_of(Some(&info(status, false))), None, "{status:?}");
        }
        assert_eq!(wait_kind_of(None), None);
    }

    #[test]
    fn a_stretch_starts_keeps_its_since_and_ends() {
        let first = next_wait(None, Some(WaitKind::Input), 1000).unwrap();
        assert_eq!(first, input(1000, 0));
        // The clock must not restart on every report.
        assert_eq!(next_wait(Some(first), Some(WaitKind::Input), 9999), Some(first));
        assert_eq!(next_wait(Some(first), None, 2000), None);
    }

    #[test]
    fn another_kind_restarts_the_clock_and_the_count() {
        let next = next_wait(Some(input(1000, 1)), Some(WaitKind::Approval), 5000);
        assert_eq!(next, Some(WaitState { kind: WaitKind::Approval, since: 5000, escalations: 0 }));
    }

    #[test]
    fn after_a_wait_ended_a_new_one_is_armed_again() {
        let escalated = mark_escalated(next_wait(None, Some(WaitKind::Input), 1000).unwrap());
        assert_eq!(escalated.escalations, 1);
        assert_eq!(next_wait(Some(escalated), None, 2000), None);
        assert_eq!(next_wait(None, Some(WaitKind::Input), 3000), Some(input(3000, 0)));
    }

    #[test]
    fn nothing_before_the_threshold_then_the_pane_once() {
        let w = input(0, 0);
        assert!(due_escalations([("p1", &w)], AFTER - 1, AFTER).is_empty());
        let due = due_escalations([("p1", &w)], AFTER, AFTER);
        let want = DueEscalation { leaf_id: "p1".into(), kind: WaitKind::Input, waited_ms: AFTER };
        assert_eq!(due, [want]);
        // Once per stretch: the breathing frame is the repeating signal, not the notice.
        assert!(due_escalations([("p1", &input(0, 1))], AFTER * 5, AFTER).is_empty());
    }

    #[test]
    fn every_due_pane_in_order_with_how_long_it_really_waited() {
        let approval = WaitState { kind: WaitKind::Approval, since: 0, escalations: 0 };
        let (p1, p3) = (input(0, 0), input(AFTER, 0));
        let due = due_escalations([("p1", &p1), ("p2", &approval), ("p3", &p3)], AFTER, AFTER);
        let ids: Vec<&str> = due.iter().map(|d| d.leaf_id.as_str()).collect();
        assert_eq!(ids, ["p1", "p2"]);
        assert_eq!(due_escalations([("p1", &p1)], AFTER * 3, AFTER)[0].waited_ms, AFTER * 3);
        assert!(due_escalations([], 123, AFTER).is_empty());
    }

    #[test]
    fn a_clock_that_jumped_back_never_fires() {
        assert!(due_escalations([("p1", &input(10 * AFTER, 0))], 0, AFTER).is_empty());
        // Not even with a threshold of 0, which a clamp at 0 would set off at once.
        assert!(due_escalations([("p1", &input(10 * AFTER, 0))], 0, 0).is_empty());
    }

    #[test]
    fn the_label_is_whole_minutes_and_never_below_one() {
        assert_eq!(waited_label(10 * MIN), "10 min");
        assert_eq!(waited_label(10 * MIN + 59_000), "10 min");
        assert_eq!(waited_label(90 * MIN), "90 min");
        assert_eq!(waited_label(0), "1 min");
        assert_eq!(waited_label(-5), "1 min");
    }
}
