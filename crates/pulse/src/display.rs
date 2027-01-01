//! What the window tells of a pane's status beside its state ([`crate::state`]), UI-free: how long
//! it has held, whether a pane is an agent's, and the notices a status gives.

use crate::bell::Kind;
use crate::wait::{wait_kind_of, waited_label};
use crate::{PulseInfo, Status};

/// How long a state has held (#753), as a row says it beside the state: `now`, `4m`, `2h`, `3d`.
pub fn age(ms: u64) -> String {
    const MIN: u64 = 60_000;
    match ms / MIN {
        0 => "now".into(),
        m if m < 60 => format!("{m}m"),
        m if m < 48 * 60 => format!("{}h", m / 60),
        m => format!("{}d", m / (24 * 60)),
    }
}

/// Whether a pane counts as an agent: its first status makes it one, a shell's exit ends that. A
/// program's OSC 7501 `error` (#759) does not: its shell still runs.
pub fn is_agent(info: Option<&PulseInfo>) -> bool {
    info.is_some_and(|i| i.status != Status::Exited || i.agent == crate::Agent::Program)
}

/// What a status tells the user: the line of its message, its row in the bell and its system
/// notification. One of the app's own fixed texts, never the agent's words: a notification can
/// show on a lock screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub kind: Kind,
    pub line: String,
}

/// A pane's new status against what it announced last (`last`, kept per pane): the notice for a
/// transition into a come-back state (waiting, needs approval, done, a program's error), else
/// `None`. The same state reported again is no transition; any other status re-arms, so the next
/// one is announced. An approval on a turn still at work is none: such prompts are often answered
/// by a mode within moments, and the reminder covers a real one. Whether and where the notice
/// shows is [`crate::notify_channel`]'s call.
pub fn next_notice(info: Option<&PulseInfo>, last: &mut Option<&'static str>) -> Option<Notice> {
    let failed = |i: &PulseInfo| i.status == Status::Exited && i.agent == crate::Agent::Program;
    let comes_back = |i: &&PulseInfo| matches!(i.status, Status::Waiting | Status::Done);
    let Some(info) = info.filter(|i| comes_back(i) || failed(i)) else {
        *last = None;
        return None;
    };
    let sig = match (info.status, info.needs_approval) {
        (Status::Waiting, false) => "waiting",
        (Status::Waiting, true) => "waiting+approval",
        (Status::Done, false) => "done",
        (Status::Done, true) => "done+approval",
        _ => "error",
    };
    if *last == Some(sig) {
        return None;
    }
    *last = Some(sig);
    if let Some(kind) = wait_kind_of(Some(info)) {
        return Some(Notice { kind: Kind::NeedsYou, line: kind.text().into() });
    }
    if failed(info) {
        return Some(Notice { kind: Kind::Failed, line: "Stopped with an error".into() });
    }
    Some(Notice { kind: Kind::Done, line: done_line(info.dur.as_deref()) })
}

/// `Done in 6 min`, `Done in 37 s`, or `Done` for a turn whose time nobody knows. `dur` in the
/// hook's shape: `37s`, `6m4s`.
pub fn done_line(dur: Option<&str>) -> String {
    match dur.and_then(|d| d.strip_suffix('s')) {
        Some(d) => match d.split_once('m') {
            Some((min, _)) => format!("Done in {min} min"),
            None => format!("Done in {d} s"),
        },
        None => "Done".into(),
    }
}

/// The least time between two notices about one pane: a status is a line the pane's output
/// carries, which any program in it can print, alternating as fast as it likes (#510).
pub const NOTICE_GAP_MS: u64 = 1000;

/// Whether a notice of `kind` about a pane whose last one went out as `last` (when, on the
/// caller's clock, and its kind) may go out at `now`; if so, it is the last from here on. Inside
/// the gap only a question after a Done still goes: the user must answer that one, and a dropped
/// notice never comes back.
pub fn notice_due(last: &mut Option<(u64, Kind)>, kind: Kind, now: u64) -> bool {
    let held = last.is_some_and(|(at, was)| {
        let question_after_done = kind == Kind::NeedsYou && was != Kind::NeedsYou;
        now.saturating_sub(at) < NOTICE_GAP_MS && !question_after_done
    });
    if held {
        return false;
    }
    *last = Some((now, kind));
    true
}

/// The second word about a pane blocked for too long ([`crate::wait::due_escalations`]): how long
/// it has waited.
pub fn escalation_notice(waited_ms: i64) -> Notice {
    let line = format!("Still needs you, {}", waited_label(waited_ms));
    Notice { kind: Kind::NeedsYou, line }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(status: Status) -> PulseInfo {
        PulseInfo { status, label: "Editing".into(), ..PulseInfo::default() }
    }

    fn approval(status: Status) -> PulseInfo {
        PulseInfo { needs_approval: true, ..info(status) }
    }

    #[test]
    fn a_pane_is_an_agent_from_its_first_status_until_it_exits() {
        assert!(!is_agent(None));
        assert!(is_agent(Some(&info(Status::Idle))));
        assert!(!is_agent(Some(&info(Status::Exited))));
        let error = PulseInfo { agent: crate::Agent::Program, ..info(Status::Exited) };
        assert!(is_agent(Some(&error)), "#759: a program's error, its shell alive");
    }

    /// #753: minutes up to an hour, then hours up to two days, then days; never a second.
    #[test]
    fn an_age_says_minutes_then_hours_then_days() {
        let min = 60_000;
        let cases = [
            (0, "now"),
            (min - 1, "now"),
            (min, "1m"),
            (4 * min + 59_999, "4m"),
            (59 * min, "59m"),
            (60 * min, "1h"),
            (47 * 60 * min + 59 * min, "47h"),
            (48 * 60 * min, "2d"),
        ];
        for (ms, want) in cases {
            assert_eq!(age(ms), want, "{ms} ms");
        }
    }

    #[test]
    fn a_come_back_state_is_announced_once_until_the_pane_moves_on() {
        let mut last = None;
        let n = next_notice(Some(&info(Status::Waiting)), &mut last).unwrap();
        assert_eq!((n.kind, n.line.as_str()), (Kind::NeedsYou, "Waits for your answer"));
        // The same line again is no transition.
        assert_eq!(next_notice(Some(&info(Status::Waiting)), &mut last), None);
        // Waiting turning into approval is a new thing to answer.
        let n = next_notice(Some(&approval(Status::Waiting)), &mut last).unwrap();
        assert_eq!((n.kind, n.line.as_str()), (Kind::NeedsYou, "Wants your approval"));
        // Working re-arms; done then speaks, with the turn's duration.
        assert_eq!(next_notice(Some(&info(Status::Working)), &mut last), None);
        assert_eq!(last, None);
        let done = PulseInfo { dur: Some("37s".into()), ..info(Status::Done) };
        let n = next_notice(Some(&done), &mut last).unwrap();
        assert_eq!((n.kind, n.line.as_str()), (Kind::Done, "Done in 37 s"));
        assert_eq!(next_notice(None, &mut last), None);
        assert_eq!(next_notice(Some(&info(Status::Done)), &mut last).unwrap().line, "Done");
    }

    #[test]
    fn a_done_says_how_long_the_turn_took() {
        let said = |dur| done_line(dur);
        assert_eq!(said(Some("4s")), "Done in 4 s");
        assert_eq!(said(Some("1m4s")), "Done in 1 min");
        assert_eq!(said(Some("75m0s")), "Done in 75 min");
        assert_eq!(said(None), "Done");
    }

    /// A program's error ends its turn, its shell runs on. A shell's own exit says nothing.
    #[test]
    fn a_programs_error_is_announced_and_an_exit_is_not() {
        let mut last = None;
        let error = PulseInfo { agent: crate::Agent::Program, ..info(Status::Exited) };
        let n = next_notice(Some(&error), &mut last).unwrap();
        assert_eq!((n.kind, n.line.as_str()), (Kind::Failed, "Stopped with an error"));
        assert_eq!(next_notice(Some(&error), &mut last), None, "twice");
        assert_eq!(next_notice(Some(&info(Status::Exited)), &mut last), None);
    }

    /// #510: forged lines that flip done and working cannot raise more than one notice a second.
    #[test]
    fn notices_about_one_pane_are_a_second_apart() {
        use Kind::{Done, Failed, NeedsYou};
        let gap = NOTICE_GAP_MS;
        let mut last = None;
        assert!(notice_due(&mut last, Done, 5_000), "the first one goes");
        assert!(!notice_due(&mut last, Done, 5_001));
        assert!(!notice_due(&mut last, Done, 5_000 + gap - 1));
        assert!(notice_due(&mut last, Done, 5_000 + gap));
        assert_eq!(last, Some((5_000 + gap, Done)), "counted from the last one that went");
        assert!(!notice_due(&mut last, Done, 5_000 + gap + 1));
        // A question right after a Done still goes, once: the user must answer it.
        let mut last = Some((9_000, Done));
        assert!(notice_due(&mut last, NeedsYou, 9_001));
        assert!(!notice_due(&mut last, NeedsYou, 9_002), "a question after a question waits");
        assert!(!notice_due(&mut last, Failed, 9_003));
        assert!(notice_due(&mut last, NeedsYou, 9_001 + gap));
    }

    #[test]
    fn an_approval_on_a_working_turn_is_no_notice() {
        // The state shows it, and the reminder comes if it stays.
        let mut last = None;
        assert_eq!(next_notice(Some(&approval(Status::Working)), &mut last), None);
    }

    #[test]
    fn an_escalation_says_how_long_it_waits() {
        let n = escalation_notice(12 * 60_000);
        assert_eq!((n.kind, n.line.as_str()), (Kind::NeedsYou, "Still needs you, 12 min"));
    }
}
