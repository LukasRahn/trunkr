//! Getting one line to a pane's agent (Electron's `agentRoute` in `src/shared/task-view.ts` and
//! `agentLine`, `sendToAgent` in `src/renderer/tasks-host.ts` at 1d9af70f): typed into its input
//! only while it sits at its own prompt, and as one clean line.

use manifold_core::js::js_space;

use crate::wait::wait_kind_of;
use crate::{Agent, Key, PulseInfo, Status, strippable};

/// How a line reaches an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// Typed into its input, then Enter.
    Type,
    /// Through its prompt queue, which Claude Code's own Stop hook delivers.
    Queue,
}

/// The pause between a typed line and its Enter: Claude Code reads one large write as a paste,
/// and an Enter in it becomes a line break instead of sending (`SUBMIT_GAP_MS`).
pub const SUBMIT_GAP_MS: u64 = 400;

/// How a line may reach the agent whose status is `pulse`: typed only while it sits at its own
/// prompt (just started, or its turn done); a working or blocked agent only through its queue,
/// since an Enter typed into a permission prompt would answer it. `None` without a live agent, and
/// for an agent other than Claude Code: the queue is delivered by Claude Code's hook, and another
/// agent's prompt is not known well enough to type into (#283).
pub fn agent_route(pulse: Option<&PulseInfo>) -> Option<Route> {
    let p = pulse.filter(|p| p.agent == Agent::Claude)?;
    if p.status == Status::Exited || p.key == Some(Key::Idle) {
        return None;
    }
    if wait_kind_of(Some(p)).is_some() {
        return Some(Route::Queue);
    }
    let at_prompt = p.status == Status::Done || p.key == Some(Key::Ready);
    Some(if at_prompt { Route::Type } else { Route::Queue })
}

/// `text` as one line an agent can take, or `None` when nothing is left: tabs and line breaks
/// become a space (a run of them one), every other control, bidi and zero-width character goes,
/// the ends are trimmed. The text ends up in a terminal, where an ESC or a line break is how it
/// would type a second command.
pub fn agent_line(text: &str) -> Option<String> {
    let mut line = String::with_capacity(text.len());
    let mut in_break = false;
    for c in text.chars() {
        if matches!(c, '\t' | '\r' | '\n') {
            if !in_break {
                line.push(' ');
            }
            in_break = true;
            continue;
        }
        in_break = false;
        if !strippable(c) {
            line.push(c);
        }
    }
    let line = line.trim_matches(js_space);
    (!line.is_empty()).then(|| line.to_owned())
}

/// What tells an agent to read the note at `path`. The path, never the text: a long text would
/// land as a paste, and `agent_line` would make one line of it.
pub fn note_line(path: &str) -> String {
    format!("Read the memory note at {path} and use it as context for what follows.")
}

#[cfg(test)]
mod tests {
    use super::{Route, agent_line, agent_route, note_line};
    use crate::{Agent, Key, PulseInfo, Status};

    fn info(status: Status, key: Key) -> PulseInfo {
        PulseInfo { status, key: Some(key), ..PulseInfo::default() }
    }

    #[test]
    fn typed_only_at_the_agents_own_prompt() {
        assert_eq!(agent_route(Some(&info(Status::Idle, Key::Ready))), Some(Route::Type));
        assert_eq!(agent_route(Some(&info(Status::Done, Key::Done))), Some(Route::Type));
        assert_eq!(agent_route(Some(&info(Status::Working, Key::Editing))), Some(Route::Queue));
        assert_eq!(agent_route(Some(&info(Status::Waiting, Key::Input))), Some(Route::Queue));
    }

    #[test]
    fn a_permission_prompt_is_never_typed_to() {
        let done = PulseInfo { needs_approval: true, ..info(Status::Done, Key::Done) };
        assert_eq!(agent_route(Some(&done)), Some(Route::Queue));
        let ready = PulseInfo { needs_approval: true, ..info(Status::Idle, Key::Ready) };
        assert_eq!(agent_route(Some(&ready)), Some(Route::Queue));
    }

    #[test]
    fn no_route_without_a_live_agent() {
        assert_eq!(agent_route(None), None);
        assert_eq!(agent_route(Some(&info(Status::Idle, Key::Idle))), None);
        let exited = PulseInfo { status: Status::Exited, ..PulseInfo::default() };
        assert_eq!(agent_route(Some(&exited)), None);
    }

    /// Nothing is typed into or queued for an agent that is not Claude Code (#283).
    #[test]
    fn no_route_to_another_agent() {
        for agent in [Agent::Codex, Agent::OpenCode] {
            for (status, key) in [(Status::Idle, Key::Ready), (Status::Working, Key::Tool)] {
                let other = PulseInfo { agent, ..info(status, key) };
                assert_eq!(agent_route(Some(&other)), None, "{agent:?} {key:?}");
            }
        }
    }

    #[test]
    fn a_note_line_keeps_its_path_whole() {
        for path in [r"C:\Users\me\My Notes\auth flow.md", "/home/me/my notes/auth flow.md"] {
            assert_eq!(agent_line(&note_line(path)), Some(note_line(path)));
            assert!(note_line(path).contains(path));
        }
    }

    #[test]
    fn a_line_has_no_breaks_and_no_controls() {
        let typed = agent_line("  fix\tthe\r\n\r\nauth tests \n");
        assert_eq!(typed.as_deref(), Some("fix the auth tests"));
        assert_eq!(agent_line("a\x1b[31mb\u{202e}c").as_deref(), Some("a[31mbc"));
        assert_eq!(agent_line("a\t\x01\tb").as_deref(), Some("a  b"));
        assert_eq!(agent_line(" \n\t\x07 "), None);
        assert_eq!(agent_line(""), None);
    }
}
