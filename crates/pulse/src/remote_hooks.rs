//! How a `claude` started in a folder of a server tells its state: hooks in a settings file there,
//! named on its start line, so nothing of the user's own Claude Code settings changes. Each hook
//! prints one fixed line; nothing on the server has to be installed for it, no Node.js either.
//!
//! Claude Code writes a hook's `terminalSequence` into its terminal itself, wrapped for tmux where
//! it runs in one. The line is also kept in the tmux session's option [`names::TMUX_STATE`], which
//! a pane that attaches again reads first (`trunkr_core::ssh::project_command`). Nothing of the
//! conversation is in it, nor its id or the plan's usage.
//!
//! Its first and its last line Claude Code never writes: its screen is not up yet, or gone already.
//! Those two hooks write into the tmux pane themselves, so that a `claude` that ended does not stay
//! "Done" or "Working".

use serde_json::{Map, Value, json};
use trunkr_core::names;

/// Claude Code's event, its matcher where it has kinds, and the line it prints. A call of
/// `AskUserQuestion` waits for the user, so the pattern of the other tools leaves it out: Claude
/// Code runs every hook that matches, in no order. A session that starts again after a compaction
/// goes on with its turn: it is not ready. The notifications are the ones somebody has to
/// answer (`isSilentNotification` in `hook.cjs`).
const EVENTS: [(&str, Option<&str>, &str); 10] = [
    ("SessionStart", Some("^(?!compact$)"), r#"{"k":"ready","label":"Ready"}"#),
    ("UserPromptSubmit", None, WORKING),
    ("PreToolUse", Some("^(?!AskUserQuestion$)"), WORKING),
    ("PreToolUse", Some("AskUserQuestion"), INPUT),
    ("PostToolUse", Some("*"), WORKING),
    (
        "Notification",
        Some("permission_prompt"),
        r#"{"k":"input","label":"Needs input","needsApproval":true}"#,
    ),
    ("Notification", Some("elicitation_dialog|elicitation_url_dialog|agent_needs_input"), INPUT),
    ("Stop", None, r#"{"k":"done","label":"Done"}"#),
    ("StopFailure", None, r#"{"k":"done","label":"Done","failed":true}"#),
    ("SessionEnd", None, r#"{"k":"idle","label":"Idle"}"#),
];
const WORKING: &str = r#"{"k":"thinking","label":"Working"}"#;
const INPUT: &str = r#"{"k":"input","label":"Needs input"}"#;

/// The command of the hook of `event`, which reports `line`.
fn command(event: &str, line: &str) -> String {
    let osc = format!("\u{1b}]777;{}{line}\u{7}", names::PULSE_OSC);
    let answer = json!({"suppressOutput": true, "terminalSequence": osc});
    let mut keep = format!("tmux set-option -q {} '{line}'", names::TMUX_STATE);
    if matches!(event, "SessionStart" | "SessionEnd") {
        let osc = names::PULSE_OSC;
        keep += &format!(
            "; printf '\\033Ptmux;\\033\\033]777;{osc}%s\\007\\033\\\\' '{line}' \
             >\"$(tmux display-message -p -t \"$TMUX_PANE\" '#{{pane_tty}}')\""
        );
    }
    format!("[ -n \"$TMUX\" ] && {{ {keep}; }} >/dev/null 2>&1; printf %s '{answer}'")
}

/// The settings file, as one line of JSON.
pub fn settings_json() -> String {
    let mut hooks = Map::new();
    for (event, matcher, line) in EVENTS {
        let mut group = json!({"hooks": [{"type": "command", "command": command(event, line)}]});
        if let Some(matcher) = matcher {
            group["matcher"] = matcher.into();
        }
        let groups = hooks.entry(event).or_insert_with(|| json!([]));
        groups.as_array_mut().expect("made as a list").push(group);
    }
    Value::from_iter([("hooks", Value::Object(hooks))]).to_string()
}

/// `command` as it is typed on a server, its `claude` naming the settings file there; `None` when
/// its last line starts no `claude`, or one with settings of its own.
pub fn with_status(command: &str) -> Option<String> {
    let command = command.trim_end();
    let at = command.rfind(['\n', '\r']).map_or(0, |at| at + 1);
    let (before, line) = command.split_at(at);
    let line = line.trim_start();
    let (program, rest) = line.split_once(' ').unwrap_or((line, ""));
    let own = |w: &str| w == "--settings" || w.starts_with("--settings=");
    if program.rsplit('/').next() != Some("claude") || rest.split_whitespace().any(own) {
        return None;
    }
    let file = format!("~/{}/{}", names::HOST_DIR, names::CLAUDE_STATUS);
    let line = format!("{program} --settings {file} {rest}");
    Some(format!("{before}{}", line.trim_end()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AgentState, shown_state};
    use crate::{Agent, parse_pulse_osc};

    /// The line the hook of `event` with `matcher` has Claude Code write, as the pane reads it.
    fn state(event: &str, matcher: Option<&str>) -> crate::PulseInfo {
        let settings: Value = serde_json::from_str(&settings_json()).unwrap();
        let groups = settings["hooks"][event].as_array().unwrap();
        let group = groups.iter().find(|g| g["matcher"].as_str() == matcher).unwrap();
        let command = group["hooks"][0]["command"].as_str().unwrap();
        let (keep, print) = command.rsplit_once("; printf %s '").unwrap();
        let answer: Value = serde_json::from_str(print.strip_suffix('\'').unwrap()).unwrap();
        assert_eq!(answer["suppressOutput"], true);
        let osc = answer["terminalSequence"].as_str().unwrap();
        let data = osc.strip_prefix("\u{1b}]777;").unwrap().strip_suffix('\u{7}').unwrap();
        // tmux keeps the same line.
        let line = keep.split('\'').nth(1).unwrap();
        assert_eq!(data, format!("trunkr;{line}"));
        parse_pulse_osc(data).unwrap()
    }

    #[test]
    fn every_hook_reports_the_state_of_its_event() {
        let ask = Some("AskUserQuestion");
        let shows = |event, matcher| {
            let info = state(event, matcher);
            assert_eq!(info.agent, Agent::Claude);
            (shown_state(Some(&info), false), info.needs_approval, info.failed)
        };
        let works = (Some(AgentState::Working), false, false);
        let waits = (Some(AgentState::NeedsYou), false, false);
        assert_eq!(shows("UserPromptSubmit", None), works);
        assert_eq!(shows("PostToolUse", Some("*")), works);
        assert_eq!(shows("PreToolUse", Some("^(?!AskUserQuestion$)")), works);
        assert_eq!(shows("PreToolUse", ask), waits);
        let approve = (Some(AgentState::NeedsYou), true, false);
        assert_eq!(shows("Notification", Some("permission_prompt")), approve);
        assert_eq!(shows("Stop", None), (Some(AgentState::Done), false, false));
        assert!(shows("StopFailure", None).2);
        assert_eq!(state("SessionStart", Some("^(?!compact$)")).key, Some(crate::Key::Ready));
        assert_eq!(state("SessionEnd", None).key, Some(crate::Key::Idle));
    }

    /// The shell on the server reads the file's text and the hooks' commands in single quotes.
    #[test]
    fn the_settings_are_one_line_whose_lines_break_no_quotes() {
        assert!(!settings_json().contains(['\n', '\r']));
        for (.., line) in EVENTS {
            assert!(!line.contains('\''), "{line}");
        }
    }

    #[test]
    fn a_claude_on_a_server_names_the_settings_file() {
        let typed = |c: &str| with_status(c);
        let file = "~/.trunkr/claude-status.json";
        assert_eq!(typed("claude").unwrap(), format!("claude --settings {file}"));
        assert_eq!(
            typed("claude --permission-mode plan").unwrap(),
            format!("claude --settings {file} --permission-mode plan")
        );
        assert_eq!(
            typed("npm i\n/opt/claude -c\n").unwrap(),
            format!("npm i\n/opt/claude --settings {file} -c")
        );
        for other in ["codex", "", "claudette", "claude --settings mine.json", "claude\nls"] {
            assert_eq!(typed(other), None, "{other}");
        }
    }
}
