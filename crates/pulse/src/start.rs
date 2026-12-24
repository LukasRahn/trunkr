//! The agent start Claude Code never shows a pane (Electron's `agent-start.ts` and `startInfo` in
//! `tasks-host.ts` at 1d9af70f, #1356). At an ordinary start Claude Code drops the hook's `ready`
//! line, since its screen is not up yet, so a pane with an agent at its prompt stayed silent until
//! the first prompt. The hook also writes that state into the pane's queue folder
//! ([`crate::queue::read_session_start`]), and a pane takes it from there when it is news.

use crate::{Agent, Key, PULSE_PREFIX, PulseInfo, parse_pulse_osc};

/// The status a start report's state carries; only `ready` comes through this door.
pub fn start_info(state: &str) -> Option<PulseInfo> {
    parse_pulse_osc(&format!("{PULSE_PREFIX}{state}")).filter(|i| i.key == Some(Key::Ready))
}

/// Whether a report written at `at` is news to a pane holding `pulse`, whose shell started at
/// `spawned` and whose last status came at `status_at` (all ms, 0 for never). The report must be
/// from the current shell and newer than the last status: a line that came in the meantime wins,
/// and a file left by an earlier shell in this pane does not count. Only a pane with no status or
/// an ended session takes one: any other status means an agent of this pane is in a session, and
/// a start then is a nested `claude` that inherited the pane's queue folder (a tool, a Stop hook,
/// a background `claude -p`), whose model and session id are not the pane's.
pub fn is_new_start(at: u64, pulse: Option<&PulseInfo>, spawned: u64, status_at: u64) -> bool {
    open_for_start(pulse) && spawned > 0 && at >= spawned && at > status_at
}

/// Whether a pane with status `pulse` could take a start report: no agent has said anything, the
/// last one's session ended, or the last status was another agent's than Claude (#283: Codex's
/// title never says that Codex ended, and a Claude started after it reports its start this way).
pub fn open_for_start(pulse: Option<&PulseInfo>) -> bool {
    pulse.is_none_or(|p| p.key == Some(Key::Idle) || p.agent != Agent::Claude)
}

#[cfg(test)]
mod tests {
    use super::{is_new_start, open_for_start, start_info};
    use crate::{Agent, Key, PulseInfo, Status};

    const READY: &str = r#"{"k":"ready","label":"Ready","model":"claude-opus-5-5","sid":"abc"}"#;

    fn with(status: Status, key: Key) -> PulseInfo {
        PulseInfo { status, key: Some(key), ..PulseInfo::default() }
    }

    #[test]
    fn takes_a_report_from_the_current_shell_newer_than_the_last_status() {
        assert!(is_new_start(1500, None, 1000, 0));
        assert!(is_new_start(1500, None, 1000, 1200));
        assert!(is_new_start(1000, None, 1000, 0));
    }

    #[test]
    fn refuses_one_from_before_the_shell_or_not_newer_than_the_last_status() {
        assert!(!is_new_start(999, None, 1000, 0));
        assert!(!is_new_start(1500, None, 1000, 1500));
        assert!(!is_new_start(1500, None, 1000, 1600));
        assert!(!is_new_start(1500, None, 0, 0));
    }

    #[test]
    fn only_a_silent_pane_or_an_ended_session_takes_one() {
        assert!(is_new_start(1500, Some(&with(Status::Idle, Key::Idle)), 1000, 1200));
        let busy = [
            with(Status::Working, Key::Shell),
            with(Status::Waiting, Key::Input),
            with(Status::Done, Key::Done),
            with(Status::Idle, Key::Ready),
        ];
        for pulse in &busy {
            assert!(!is_new_start(1500, Some(pulse), 1000, 0), "{:?}", pulse.key);
        }
    }

    #[test]
    fn only_ready_comes_through() {
        let info = start_info(READY).unwrap();
        assert_eq!((info.key, info.status), (Some(Key::Ready), Status::Idle));
        assert_eq!(info.sid.as_deref(), Some("abc"));
        assert_eq!(start_info(r#"{"k":"done","label":"Done"}"#), None);
        assert_eq!(start_info("not json"), None);
    }

    #[test]
    fn a_pane_another_agent_spoke_in_takes_claudes_start() {
        let codex = PulseInfo { agent: Agent::Codex, ..with(Status::Idle, Key::Ready) };
        assert!(open_for_start(Some(&codex)));
        assert!(is_new_start(1500, Some(&codex), 1000, 1200));
        assert!(!open_for_start(Some(&with(Status::Idle, Key::Ready))), "Claude's own Ready");
    }
}
