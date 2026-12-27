//! Any program's own status (#759): OSC 7501, the Program Status Protocol
//! (`ESC ] 7501 ; state=blocked:kind=permission ST`, draft 0.4 at
//! <https://www.superlogical.com/rex/docs/build/program-status>). A program that speaks it shows
//! working, needs you, done, idle or an error as Claude Code does, with no hook of ours.
//!
//! A pane shows one status: the root record's. A report with an `id` (a record beneath it) is
//! skipped. Every byte is untrusted output: a report that breaks one of the spec's limits, whose
//! base64 does not decode or whose text holds a control character is ignored whole, and `title`
//! and `msg` are then stripped and cut as a Pulse line's strings are (#468, #510). A status an
//! agent reports itself (the hook, OpenCode's plugin) wins: a program's is taken only where none
//! speaks, as Codex's title is ([`crate::title`]).

use trunkr_core::osc::forgiving_base64;

use crate::{Agent, Key, MAX_DETAIL, PulseInfo, Status, clamp_str};

/// The most bytes a report has, `ESC ] 7501 ;` and its end included (the spec's limit).
pub const REPORT_MAX: usize = 4096;
/// `ESC ] 7501 ;` and `ESC \`.
const FRAME: usize = 9;
const KEY_MAX: usize = 16;
/// `title` and `msg`: (base64, decoded) bytes at most.
const TITLE_MAX: (usize, usize) = (256, 192);
const MSG_MAX: (usize, usize) = (2732, 2048);

/// The answer to `OSC 7501 ; ?`: this terminal speaks the protocol, its states and kinds the spec's
/// own (a reply without `states` and `kinds` says exactly those).
pub const QUERY_REPLY: &[u8] = b"\x1b]7501;?\x1b\\";

#[derive(Clone, Debug, PartialEq)]
pub enum Report {
    /// `?`: whether the terminal speaks the protocol ([`QUERY_REPLY`]).
    Query,
    /// The pane's status as the program reports it, for [`program_status`].
    Status(Box<PulseInfo>),
}

/// A report's payload (what follows `7501;`), or `None` when it is ignored. A pair without `=`,
/// with a key that is no `[a-z]+` or a byte outside the value set is skipped, the rest still read
/// (the spec's rule); a repeated key's last value counts.
pub fn parse(payload: &str) -> Option<Report> {
    if payload.len() + FRAME > REPORT_MAX {
        return None;
    }
    if payload.trim_ascii() == "?" {
        return Some(Report::Query);
    }
    let (mut state, mut kind, mut progress, mut title, mut msg) = (None, None, None, None, None);
    for pair in payload.split(':') {
        let Some((key, value)) = pair.split_once('=') else { continue };
        let (key, value) = (key.trim_ascii(), value.trim_ascii());
        if key.len() > KEY_MAX {
            return None;
        }
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_lowercase()) {
            continue;
        }
        if !value.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b)) {
            continue;
        }
        match key {
            "state" => state = Some(value),
            // A record beneath the root (or an `id` that does not fit): not the pane's.
            "id" => return None,
            "kind" => kind = Some(value),
            "progress" => progress = Some(value),
            "title" => title = Some(value),
            "msg" => msg = Some(value),
            _ => {}
        }
    }
    let title = match title {
        Some(t) => Some(text(t, TITLE_MAX)?),
        None => None,
    };
    let msg = match msg {
        Some(m) => Some(text(m, MSG_MAX)?),
        None => None,
    };
    let (status, key, label) = match state? {
        "working" => (Status::Working, Some(Key::Tool), "Working"),
        "blocked" => (Status::Waiting, Some(Key::Input), "Needs input"),
        "done" => (Status::Done, Some(Key::Done), "Done"),
        "idle" => (Status::Idle, Some(Key::Ready), "Ready"),
        // Failed and stopped: the red of a pane whose program ended.
        "error" => (Status::Exited, None, "Error"),
        "clear" => return Some(Report::Status(Box::new(cleared()))),
        _ => return None,
    };
    let running = matches!(status, Status::Working | Status::Waiting);
    let progress = progress
        .filter(|_| running)
        .and_then(|p| p.parse::<u8>().ok())
        .filter(|p| *p <= 100)
        .map(|p| format!("{p}%"));
    let words = msg.or(title).map(|t| clamp_str(&t, MAX_DETAIL)).filter(|t| !t.is_empty());
    let detail: Vec<String> = progress.into_iter().chain(words).collect();
    Some(Report::Status(Box::new(PulseInfo {
        agent: Agent::Program,
        status,
        key,
        label: label.into(),
        detail: (!detail.is_empty()).then(|| detail.join(" \u{b7} ")),
        needs_approval: status == Status::Waiting && kind == Some("permission"),
        ..PulseInfo::default()
    })))
}

/// `title` or `msg`: base64 of UTF-8 within its `(encoded, decoded)` bytes, no control character.
/// `None` ignores the whole report.
fn text(value: &str, (encoded, decoded): (usize, usize)) -> Option<String> {
    if value.len() > encoded {
        return None;
    }
    let bytes = forgiving_base64(value).filter(|b| b.len() <= decoded)?;
    String::from_utf8(bytes).ok().filter(|t| !t.chars().any(char::is_control))
}

/// No program's status: `clear`, its own word. Idle as an agent whose session ended, so another
/// agent or a program may speak next.
pub fn cleared() -> PulseInfo {
    PulseInfo {
        agent: Agent::Program,
        status: Status::Idle,
        key: Some(Key::Idle),
        label: "Idle".into(),
        ..PulseInfo::default()
    }
}

/// The same for a program that said nothing and is gone: it crashed or was ended by force.
pub fn gone() -> PulseInfo {
    PulseInfo { unsaid: true, ..cleared() }
}

/// The pane's new status after a program's report, with `current` the status it holds; `None`
/// while an agent that reports itself speaks there: no status yet, a program's or Codex's title
/// (a guess) give way, as does one whose session or shell ended.
pub fn program_status(report: PulseInfo, current: Option<&PulseInfo>) -> Option<PulseInfo> {
    let open = current.is_none_or(|c| {
        matches!(c.agent, Agent::Program | Agent::Codex)
            || c.key == Some(Key::Idle)
            || c.status == Status::Exited
    });
    open.then_some(report)
}

/// Whether `current` is a program's working or blocked status: what goes once the program ends
/// (the spec's rule at a process exit; done, error and idle stay).
pub fn running(current: Option<&PulseInfo>) -> bool {
    current.is_some_and(|c| {
        c.agent == Agent::Program && matches!(c.status, Status::Working | Status::Waiting)
    })
}

#[cfg(test)]
mod tests {
    use super::{QUERY_REPLY, REPORT_MAX, Report, gone, parse, program_status, running};
    use crate::{Agent, Key, PulseInfo, Status};

    fn status(payload: &str) -> PulseInfo {
        match parse(payload) {
            Some(Report::Status(info)) => *info,
            other => panic!("{payload}: {other:?}"),
        }
    }

    fn b64(s: &str) -> String {
        const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in s.as_bytes().chunks(3) {
            let n =
                chunk.iter().fold(0u32, |n, &b| (n << 8) | u32::from(b)) << (8 * (3 - chunk.len()));
            for i in 0..=chunk.len() {
                out.push(ABC[((n >> (18 - 6 * i)) & 63) as usize] as char);
            }
        }
        out
    }

    /// Acceptance: blocked shows "Needs you" as a Claude pane does: Claude's waiting status, and
    /// its approval for a permission prompt.
    #[test]
    fn blocked_is_a_wait_on_the_user_and_permission_needs_approval() {
        let input = status("state=blocked:kind=question");
        assert_eq!(
            (input.agent, input.status, input.key),
            (Agent::Program, Status::Waiting, Some(Key::Input))
        );
        assert!(!input.needs_approval);
        let approval =
            status(&format!("state=blocked:kind=permission:msg={}", b64("Delete 3 files?")));
        assert!(approval.needs_approval);
        assert_eq!(approval.detail.as_deref(), Some("Delete 3 files?"));
        assert!(!status("state=blocked:kind=nope").needs_approval, "an unknown kind is none");
        assert!(!status("state=working:kind=permission").needs_approval, "only with blocked");
    }

    /// Acceptance: working, done and idle show that state, with the words Claude's hook uses.
    #[test]
    fn working_done_and_idle_show_as_claudes_do() {
        let working = status(&format!("state=working:progress=42:title={}", b64("Build")));
        assert_eq!((working.status, working.key), (Status::Working, Some(Key::Tool)));
        assert_eq!(working.label, "Working");
        assert_eq!(working.detail.as_deref(), Some("42% \u{b7} Build"));
        let done = status("state=done");
        assert_eq!(
            (done.status, done.key, done.label.as_str()),
            (Status::Done, Some(Key::Done), "Done")
        );
        assert_eq!(done.detail, None);
        assert_eq!(status("state=done:progress=50").detail, None, "progress only while it runs");
        let idle = status(" state = idle ");
        assert_eq!((idle.status, idle.key), (Status::Idle, Some(Key::Ready)));
        // msg says more than title; a progress past 100 or not a number is none.
        let both =
            status(&format!("state=working:title={}:msg={}:progress=101", b64("t"), b64("m")));
        assert_eq!(both.detail.as_deref(), Some("m"));
        assert_eq!(status("state=working:progress=x").detail, None);
    }

    /// Acceptance: error shows the program stopped with one.
    #[test]
    fn error_is_a_stop_with_its_message() {
        let error = status(&format!("state=error:msg={}", b64("Tests failed")));
        assert_eq!((error.status, error.label.as_str()), (Status::Exited, "Error"));
        assert_eq!(error.detail.as_deref(), Some("Tests failed"));
    }

    /// Acceptance: what is malformed, too long or holds a control character is ignored whole.
    #[test]
    fn a_bad_report_is_ignored_whole() {
        let long = format!("state=working:x={}", "a".repeat(REPORT_MAX));
        let control = b64("line\nbreak");
        let ignored: &[&str] = &[
            "",
            "state",
            "state=",
            "state=sleeping",
            "kind=permission",
            "State=working",
            long.as_str(),
            &format!("state=working:{}=1", "k".repeat(17)),
            &format!("state=blocked:msg={control}"),
            &format!("state=blocked:msg={}", b64("bell\u{7}")),
            &format!("state=blocked:msg={}", b64("c1\u{85}")),
            // Not base64.
            "state=blocked:msg=AB=C",
            "state=blocked:msg=A",
            &format!("state=blocked:msg={}", b64(&"m".repeat(2049))),
            &format!("state=working:title={}", b64(&"t".repeat(193))),
            // Not UTF-8 once decoded.
            "state=working:msg=/w==",
            // A record beneath the root, or an id that does not fit.
            "state=blocked:id=build/test",
            "state=clear:id=build",
        ];
        for payload in ignored {
            assert_eq!(parse(payload), None, "{payload:.60}");
        }
        // The spec's lenient part: a broken pair alone is skipped, the rest read.
        assert_eq!(status("state=done:junk:=x:k=a b:K=1").status, Status::Done);
        assert_eq!(status("state=working:state=done").status, Status::Done, "the last one counts");
        // At the limit it still goes.
        let at = REPORT_MAX - 9 - "state=done:x=".len();
        assert_eq!(status(&format!("state=done:x={}", "a".repeat(at))).status, Status::Done);
        assert_eq!(parse(&format!("state=done:x={}", "a".repeat(at + 1))), None);
    }

    /// #468, #510: what is shown of `msg` loses bidi and zero-width characters and is cut.
    #[test]
    fn a_message_is_stripped_and_cut_as_pulse_strings_are() {
        let tricky = format!("ok\u{202e}evil\u{200b}{}", "x".repeat(400));
        let detail = status(&format!("state=blocked:msg={}", b64(&tricky))).detail.unwrap();
        assert!(detail.starts_with("okevilx"), "{detail:.20}");
        assert_eq!(detail.chars().count(), crate::MAX_DETAIL);
    }

    /// Acceptance: `?` is answered that the terminal speaks the protocol.
    #[test]
    fn a_query_is_told_the_protocol_is_spoken() {
        assert_eq!(parse("?"), Some(Report::Query));
        assert_eq!(parse(" ? "), Some(Report::Query));
        assert_eq!(QUERY_REPLY, b"\x1b]7501;?\x1b\\");
        assert_ne!(parse("?:state=done"), Some(Report::Query));
    }

    /// Acceptance: where the hook reports, its status wins; a program speaks where none does.
    #[test]
    fn the_hooks_status_wins() {
        let report = status("state=blocked");
        let claude = |status, key| PulseInfo { status, key: Some(key), ..PulseInfo::default() };
        for live in [claude(Status::Working, Key::Thinking), claude(Status::Idle, Key::Ready)] {
            assert_eq!(program_status(report.clone(), Some(&live)), None, "{live:?}");
        }
        let opencode = PulseInfo { agent: Agent::OpenCode, ..claude(Status::Done, Key::Done) };
        assert_eq!(program_status(report.clone(), Some(&opencode)), None);
        let open = [
            None,
            Some(claude(Status::Idle, Key::Idle)),
            Some(PulseInfo { status: Status::Exited, ..PulseInfo::default() }),
            Some(PulseInfo { agent: Agent::Codex, ..claude(Status::Working, Key::Tool) }),
            Some(status("state=working")),
        ];
        for current in open {
            assert_eq!(program_status(report.clone(), current.as_ref()), Some(report.clone()));
        }
    }

    /// Acceptance: once its program ends, a working or blocked status goes; done, error and idle
    /// stay, and no other agent's is touched.
    #[test]
    fn working_and_blocked_go_when_the_program_ends() {
        for state in ["working", "blocked"] {
            assert!(running(Some(&status(&format!("state={state}")))), "{state}");
        }
        for state in ["done", "error", "idle", "clear"] {
            assert!(!running(Some(&status(&format!("state={state}")))), "{state}");
        }
        let claude = PulseInfo { status: Status::Working, ..PulseInfo::default() };
        assert!(!running(Some(&claude)));
        assert!(!running(None));
        let gone = gone();
        assert_eq!((gone.status, gone.key), (Status::Idle, Some(Key::Idle)));
        let word = PulseInfo { unsaid: false, ..gone.clone() };
        assert_eq!(status("state=clear"), word, "the same, but its own word");
        // Silent again: Codex's title or the next program may speak.
        assert!(crate::title::title_status(Some("\u{2807} x"), Some(&gone)).is_some());
    }

    /// Acceptance (#860): Esc in a program that waits for the user leaves its status alone: the
    /// program says itself when it goes on, and Esc may only leave an input mode of its own.
    #[test]
    fn esc_leaves_a_programs_own_status_alone() {
        for state in ["blocked", "blocked:kind=permission", "working"] {
            let info = status(&format!("state={state}"));
            assert_eq!(crate::status_after_key(b"\x1b", Some(&info)), None, "{state}");
        }
        let claude = PulseInfo { status: Status::Waiting, ..PulseInfo::default() };
        assert!(crate::status_after_key(b"\x1b", Some(&claude)).is_some(), "Claude's still goes");
    }
}
