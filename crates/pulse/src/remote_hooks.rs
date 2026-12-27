//! How a `claude` started in a folder of a server tells its state: hooks in a settings file there,
//! named on its start line, so nothing of the user's own Claude Code settings changes. Each hook
//! prints one fixed line; nothing on the server has to be installed for it, no Node.js either.
//!
//! Claude Code writes a hook's `terminalSequence` into its terminal itself, wrapped for tmux where
//! it runs in one. The line is also kept in the tmux session's option [`names::TMUX_STATE`], which
//! a pane that attaches again reads first (`trunkr_core::ssh::project_command`). Nothing of the
//! conversation is in it, nor its id or the plan's usage.
//!
//! The same file has the hook that tells `claude` its project's note ([`NOTE`]).
//!
//! Its first and its last line Claude Code never writes: its screen is not up yet, or gone already.
//! Those two hooks write into the tmux pane or the terminal themselves, so that the first message
//! goes to a `claude` that is ready, and one that ended does not stay "Done" or "Working".

use serde_json::{Map, Value, json};
use trunkr_core::names;

/// Claude Code's event, its matcher where it has kinds, and the line it prints. A call of
/// `AskUserQuestion` waits for the user, so the patterns of the other tools leave it out: Claude
/// Code runs every hook that matches, in no order. A session that starts again after a compaction
/// goes on with its turn: it is not ready. The notifications are the ones somebody has to
/// answer ([`crate::hook`] has the same list); the one of a permission prompt comes 6 s after it.
const EVENTS: [(&str, Option<&str>, &str); 11] = [
    ("SessionStart", Some("^(?!compact$)"), r#"{"k":"ready","label":"Ready"}"#),
    ("UserPromptSubmit", None, WORKING),
    ("PreToolUse", Some("^(?!AskUserQuestion$)"), WORKING),
    ("PreToolUse", Some("AskUserQuestion"), INPUT),
    ("PermissionRequest", Some("^(?!AskUserQuestion$)"), APPROVE),
    ("PostToolUse", Some("*"), WORKING),
    ("Notification", Some("permission_prompt"), APPROVE),
    ("Notification", Some("elicitation_dialog|elicitation_url_dialog|agent_needs_input"), INPUT),
    ("Stop", None, r#"{"k":"done","label":"Done"}"#),
    ("StopFailure", None, r#"{"k":"done","label":"Done","failed":true}"#),
    ("SessionEnd", None, r#"{"k":"idle","label":"Idle"}"#),
];
const WORKING: &str = r#"{"k":"thinking","label":"Working"}"#;
const INPUT: &str = r#"{"k":"input","label":"Needs input"}"#;
const APPROVE: &str = r#"{"k":"input","label":"Needs input","needsApproval":true}"#;

/// The command of the hook of `event`, which reports `line`. All of them are part of the one line
/// that starts ssh, and Windows takes no longer one: each sign but a letter costs five there.
fn command(event: &str, line: &str) -> String {
    let osc = names::PULSE_OSC;
    let told = format!("\u{1b}]777;{osc}{line}\u{7}");
    let answer = json!({"suppressOutput": true, "terminalSequence": told});
    let state = names::TMUX_STATE;
    let mut keep =
        format!("[ -n \"$TMUX\" ] && tmux set-option -q {state} '{line}' >/dev/null 2>&1");
    if matches!(event, "SessionStart" | "SessionEnd") {
        // The hook has no terminal of its own, but Claude Code, which runs it, has.
        keep = format!(
            "{{ l='{line}' a= z=; if [ -n \"$TMUX\" ]; then tmux set-option -q {state} \"$l\"; \
             t=$(tmux display-message -p -t \"$TMUX_PANE\" \"#{{pane_tty}}\") \
             a='\\033Ptmux;\\033' z='\\033\\\\'; \
             else t=/dev/$(ps -o tty= -p $PPID | tr -d \" \"); fi; \
             [ -c \"$t\" ] && printf \"$a\\033]777;{osc}%s\\007$z\" \"$l\" >\"$t\"; }} >/dev/null 2>&1"
        );
    }
    format!("{keep}; printf %s '{answer}'")
}

/// Prints the project note of the tmux session it runs in, or of the shell without tmux: Claude Code
/// hands what a `SessionStart` hook prints to the agent. It has no matcher, so that the note is
/// there again after a `/clear` and a compaction. Nothing where there is none, and never through a
/// link.
const NOTE: &str = "k=; [ -n \"$TMUX\" ] && k=$(tmux show-options -qv @TMUX_NOTE@ 2>/dev/null); \
    k=${k:-$@NOTE_VAR@}; h=$HOME/@DIR@; f=$h/@NOTE_FILE@$k.md; \
    case $k in ''|*[!0-9a-f]*) ;; *) [ ! -L \"$h\" ] && [ ! -L \"$f\" ] && [ -f \"$f\" ] && \
    cat \"$f\";; esac; exit 0";

/// The command of the hook that tells the project note.
fn note_command() -> String {
    NOTE.replace("@TMUX_NOTE@", names::TMUX_NOTE)
        .replace("@NOTE_VAR@", names::NOTE_VAR)
        .replace("@DIR@", names::HOST_DIR)
        .replace("@NOTE_FILE@", names::NOTE_PREFIX)
}

/// What a `claude` started on a server is given beyond its command: a settings file there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tells {
    /// The hooks that report its state, and the one that tells it the project note.
    StateAndNote,
    /// Only the project note: status reports are switched off.
    Note,
}

impl Tells {
    /// The file's name in the app's folder on the server.
    pub fn file(self) -> &'static str {
        match self {
            Tells::StateAndNote => names::CLAUDE_STATUS,
            Tells::Note => names::CLAUDE_NOTE,
        }
    }
}

/// The settings file, as one line of JSON.
pub fn settings_json(tells: Tells) -> String {
    let mut hooks = Map::new();
    let note = json!({"hooks": [{"type": "command", "command": note_command()}]});
    hooks.insert("SessionStart".into(), json!([note]));
    let events = EVENTS.iter().filter(|_| tells == Tells::StateAndNote);
    for (event, matcher, line) in events {
        let mut group = json!({"hooks": [{"type": "command", "command": command(event, line)}]});
        if let Some(matcher) = matcher {
            group["matcher"] = (*matcher).into();
        }
        let groups = hooks.entry(*event).or_insert_with(|| json!([]));
        groups.as_array_mut().expect("made as a list").push(group);
    }
    Value::from_iter([("hooks", Value::Object(hooks))]).to_string()
}

/// `command` as it is typed on a server, its `claude` naming the settings file of `tells` there;
/// `None` when its last line starts no `claude`, or one with settings of its own.
pub fn with_settings(command: &str, tells: Tells) -> Option<String> {
    let command = command.trim_end();
    let at = command.rfind(['\n', '\r']).map_or(0, |at| at + 1);
    let (before, line) = command.split_at(at);
    let line = line.trim_start();
    let (program, rest) = line.split_once(' ').unwrap_or((line, ""));
    let own = |w: &str| w == "--settings" || w.starts_with("--settings=");
    if program.rsplit('/').next() != Some("claude") || rest.split_whitespace().any(own) {
        return None;
    }
    let file = format!("~/{}/{}", names::HOST_DIR, tells.file());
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
        let settings = settings_json(Tells::StateAndNote);
        let settings: Value = serde_json::from_str(&settings).unwrap();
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
        assert_eq!(shows("PermissionRequest", Some("^(?!AskUserQuestion$)")), approve);
        assert_eq!(shows("Stop", None), (Some(AgentState::Done), false, false));
        assert!(shows("StopFailure", None).2);
        assert_eq!(state("SessionStart", Some("^(?!compact$)")).key, Some(crate::Key::Ready));
        assert_eq!(state("SessionEnd", None).key, Some(crate::Key::Idle));
    }

    /// The shell on the server reads the file's text and the hooks' commands in single quotes.
    #[test]
    fn the_settings_are_one_line_whose_lines_break_no_quotes() {
        assert!(!settings_json(Tells::StateAndNote).contains(['\n', '\r']));
        for (.., line) in EVENTS {
            assert!(!line.contains('\''), "{line}");
        }
    }

    #[test]
    fn a_claude_on_a_server_names_the_settings_file() {
        let typed = |c: &str| with_settings(c, Tells::StateAndNote);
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
        let note = with_settings("claude -c", Tells::Note).unwrap();
        assert_eq!(note, "claude --settings ~/.trunkr/claude-note.json -c");
    }

    /// One hook more at a start tells the note, whatever started it; without the status it is the
    /// only one.
    #[test]
    fn a_start_tells_the_project_note() {
        let hooks = |tells| {
            let settings: Value = serde_json::from_str(&settings_json(tells)).unwrap();
            settings["hooks"].as_object().unwrap().clone()
        };
        let note = json!({"hooks": [{"type": "command", "command": note_command()}]});
        assert_eq!(hooks(Tells::StateAndNote)["SessionStart"][0], note);
        assert_eq!(Value::Object(hooks(Tells::Note)), json!({"SessionStart": [note]}));
    }

    /// The hook's command in a shell: the note its session or its shell names, and nothing else.
    #[cfg(unix)]
    #[test]
    fn the_note_is_printed_as_it_is_and_never_through_a_link() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let dir = home.join(names::HOST_DIR);
        std::fs::create_dir(&dir).unwrap();
        let tmux = home.join("tmux");
        std::fs::write(&tmux, "#!/bin/sh\necho \"$KEY\"\n").unwrap();
        std::fs::set_permissions(&tmux, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", home.display(), std::env::var("PATH").unwrap());
        let told = |vars: &[(&str, &str)]| {
            let out = std::process::Command::new("sh")
                .args(["-c", &note_command()])
                .env_remove("TMUX")
                .env_remove(names::NOTE_VAR)
                .envs([("HOME", home.to_str().unwrap()), ("PATH", path.as_str())])
                .envs(vars.iter().copied())
                .output()
                .unwrap();
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap()
        };
        std::fs::write(dir.join("note-0a.md"), "This terminal $(x)\n'").unwrap();
        std::fs::write(dir.join("note-0b.md"), "Another").unwrap();
        assert_eq!(told(&[(names::NOTE_VAR, "0a")]), "This terminal $(x)\n'");
        assert_eq!(told(&[("TMUX", "x"), ("KEY", "0b"), (names::NOTE_VAR, "0a")]), "Another");
        // No tmux of ours asks the user's own for its option.
        assert_eq!(told(&[("KEY", "0b")]), "");
        for bad in ["", "0c", "../note-0a", "0a.md\n"] {
            assert_eq!(told(&[(names::NOTE_VAR, bad)]), "", "{bad:?}");
        }
        symlink(dir.join("note-0a.md"), dir.join("note-0d.md")).unwrap();
        assert_eq!(told(&[(names::NOTE_VAR, "0d")]), "", "a link");
        std::fs::rename(&dir, home.join("else")).unwrap();
        symlink(home.join("else"), &dir).unwrap();
        assert_eq!(told(&[(names::NOTE_VAR, "0a")]), "", "a folder that is a link");
    }
}
