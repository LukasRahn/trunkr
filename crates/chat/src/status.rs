//! What the rest of the app hears of a chat: the same status a terminal's agent reports, so the
//! sidebar, the messages, the limits and the way back after a restart work alike.

use trunkr_pulse::come_back::{Why, no_connection};
use trunkr_pulse::{Agent, Key, PulseInfo, Status};

use crate::model::{AskKind, Chat, Kind, Level, Live, Outcome, Phase, Tool, ToolKind, ToolStatus};

/// `agent`: whose conversation it is; `Agent::Program` for one the app has no more words for.
pub fn pulse(chat: &Chat, agent: Agent) -> PulseInfo {
    let mut detail = None;
    let key = match &chat.phase {
        Phase::Ended(_) => Key::Idle,
        _ if !chat.asks.is_empty() => Key::Input,
        Phase::Working => {
            let (key, what) = doing(chat);
            detail = what;
            key
        }
        Phase::Ready => match chat.thread.turns().last() {
            Some(turn)
                if turn.outcome.is_some()
                    && turn.started.is_some()
                    && turn.ended >= turn.started =>
            {
                Key::Done
            }
            _ => Key::Ready,
        },
        Phase::Starting => Key::Ready,
    };
    let last = chat.thread.turns().last();
    let took = last.and_then(|t| Some(t.ended?.saturating_sub(t.started?)));
    let running = chat.running().0;
    let approval = |k: &AskKind| matches!(k, AskKind::Permission { .. } | AskKind::Plan { .. });
    let failed = key == Key::Done && last.is_some_and(|t| t.outcome == Some(Outcome::Failed));
    PulseInfo {
        agent,
        status: if matches!(chat.phase, Phase::Ended(_)) { Status::Exited } else { key.status() },
        key: (!matches!(chat.phase, Phase::Ended(_))).then_some(key),
        label: label(key).to_owned(),
        detail,
        mode: match chat.mode.as_deref() {
            Some("plan") => Some("PLAN".into()),
            Some("acceptEdits") => Some("AUTO-EDIT".into()),
            Some("bypassPermissions" | "full") => Some("BYPASS".into()),
            _ => None,
        },
        needs_approval: chat.asks.first().is_some_and(|a| approval(&a.kind)),
        sub: (running > 0).then_some(running as f64),
        dur: took.filter(|_| key == Key::Done).map(duration),
        s5: chat.plan.0,
        wk: chat.plan.1,
        model: chat.model.clone(),
        sid: chat.session.clone(),
        title: chat.title.clone(),
        cwd: chat.cwd.clone(),
        failed,
        broke: if failed { why_broke_off(chat) } else { None },
        limit: chat.limit.is_some(),
        until: chat.limit.as_ref().and_then(|l| l.until),
        ..PulseInfo::default()
    }
}

/// Why the last turn broke off, by the last error said in it.
fn why_broke_off(chat: &Chat) -> Option<Why> {
    if chat.signed_out {
        return Some(Why::SignedOut);
    }
    let error = chat.thread.entries().iter().rev().take(8).find_map(|e| match &e.kind {
        Kind::Notice { text, level: Level::Error } => Some(text),
        _ => None,
    });
    error.filter(|error| no_connection(error)).map(|_| Why::Offline)
}

/// The step the agent is at.
fn running(chat: &Chat) -> Option<&Tool> {
    chat.thread.entries().iter().rev().take(32).find_map(|e| match &e.kind {
        Kind::Tool(t) if t.status == ToolStatus::Running => Some(t),
        _ => None,
    })
}

/// The whole command the agent runs right now, of which the status has the line that says most.
pub fn command(chat: &Chat) -> Option<&str> {
    let tool = running(chat).filter(|t| t.kind == ToolKind::Shell)?;
    Some(if tool.detail.is_empty() { &tool.title } else { &tool.detail })
}

fn doing(chat: &Chat) -> (Key, Option<String>) {
    if chat.live == Live::Compacting {
        return (Key::Compacting, None);
    }
    let running = running(chat);
    let Some(tool) = running else { return (Key::Thinking, None) };
    let key = match tool.kind {
        ToolKind::Shell => Key::Shell,
        ToolKind::Edit => Key::Editing,
        ToolKind::Read | ToolKind::Search => Key::Reading,
        ToolKind::Web => Key::Web,
        ToolKind::Agent | ToolKind::Flow => Key::Subagent,
        ToolKind::Skill => Key::Skill,
        ToolKind::Mcp => Key::Mcp,
        ToolKind::Todo => Key::Planning,
        ToolKind::Other => Key::Tool,
    };
    // A file by its name, as the hook says it.
    let detail = match tool.kind {
        ToolKind::Edit | ToolKind::Read => tool.title.rsplit(['/', '\\']).next().unwrap_or(""),
        _ => &tool.title,
    };
    let detail: String = detail.chars().take(160).collect();
    (key, Some(detail).filter(|d| !d.is_empty()))
}

fn label(key: Key) -> &'static str {
    match key {
        Key::Shell => "Shell",
        Key::Editing => "Editing",
        Key::Reading => "Reading",
        Key::Subagent => "Subagent",
        Key::Web => "Searching",
        Key::Planning => "Planning",
        Key::Skill => "Skill",
        Key::Mcp => "MCP",
        Key::Thinking => "Thinking",
        Key::Tool => "Working",
        Key::Compacting => "Compacting",
        Key::Done => "Done",
        Key::Input => "Needs input",
        Key::Ready => "Ready",
        Key::Idle => "Idle",
    }
}

/// `4s`, `1m4s`.
fn duration(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 { format!("{s}s") } else { format!("{}m{}s", s / 60, s % 60) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN the agent runs a command of several lines THEN the status has the one that says most, and
    /// whoever asks for the command gets all of it, for as long as it runs.
    #[test]
    fn the_command_that_runs_is_all_of_it() {
        let whole = "cd app && npm test\nsleep 600";
        let mut chat = Chat { phase: Phase::Working, ..Chat::default() };
        chat.thread.begin(Some(0));
        let tool = |status, detail: &str| {
            let kind = ToolKind::Shell;
            Tool {
                kind,
                status,
                title: "npm test".into(),
                detail: detail.into(),
                ..Tool::new("a", "Bash")
            }
        };
        chat.thread.push(None, "a", Kind::Tool(tool(ToolStatus::Running, whole)));
        assert_eq!(pulse(&chat, Agent::Claude).detail.as_deref(), Some("npm test"));
        assert_eq!(command(&chat), Some(whole));
        chat.thread.push(None, "b", Kind::Tool(tool(ToolStatus::Running, "")));
        assert_eq!(command(&chat), Some("npm test"));
        let mut chat = Chat { phase: Phase::Working, ..Chat::default() };
        chat.thread.begin(Some(0));
        chat.thread.push(None, "a", Kind::Tool(tool(ToolStatus::Done, whole)));
        assert_eq!(command(&chat), None);
    }
}
