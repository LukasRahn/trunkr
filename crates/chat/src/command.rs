//! From the line a pane types to an agent that is talked to over its pipes: which protocol, which
//! arguments, which conversation. A line that is more than an agent and its flags stays with the
//! terminal: nothing here runs a shell or guesses at one.

use trunkr_core::agents::{AgentDef, Mode};
use trunkr_core::permission_mode;

use crate::claude::{ULTRA_LEVEL, ULTRACODE};
use crate::offer::Choice;

/// How hard a model thinks, as the command lines of the agents take it.
const LEVELS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Claude,
    Codex,
    /// The Agent Client Protocol.
    Acp,
}

/// An agent to start for a chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    pub agent: &'static str,
    pub protocol: Protocol,
    /// The command as the line names it, still to be found on the disk.
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(&'static str, &'static str)>,
    /// The conversation it goes on with.
    pub resume: Option<String>,
    pub mode: Option<String>,
    pub model: Option<String>,
    /// What it is told first.
    pub first: Option<String>,
}

/// Why a line cannot be a chat.
pub const NOT_ONE_AGENT: &str = "Its start command does more than start the agent";
pub const NO_CHAT: &str = "This agent only works in a terminal";
pub const OTHER_FLAGS: &str = "Its start command has options only the terminal knows";

/// The words an agent needs to speak the Agent Client Protocol, and what it is told beside.
/// Its own updates are off where it knows how: one would replace a program that runs.
type Acp = (&'static str, &'static [&'static str], &'static [(&'static str, &'static str)]);
const ACP: &[Acp] = &[
    // Its question tool waits for a terminal that is not there.
    ("opencode", &["acp"], &[("OPENCODE_ENABLE_QUESTION_TOOL", "false")]),
    ("opencode2", &["acp"], &[("OPENCODE_ENABLE_QUESTION_TOOL", "false")]),
    // Named, or a saved mode would approve edits while the chat says that it asks.
    ("gemini", &["--acp", "--approval-mode", "default"], &[]),
    ("copilot", &["--acp"], &[]),
    ("cursor", &["--disable-auto-update", "acp"], &[]),
    ("antigravity", &["acp"], &[("AGY_CLI_DISABLE_AUTO_UPDATE", "true")]),
    ("grok", &["agent", "stdio"], &[]),
    ("droid", &["exec", "--output-format", "acp"], &[]),
    ("qwen-code", &["--acp"], &[]),
    ("kimi", &["acp"], &[("KIMI_CODE_NO_AUTO_UPDATE", "1")]),
    ("goose", &["acp"], &[]),
    ("cline", &["--acp"], &[]),
    ("kiro", &["acp"], &[]),
    ("kilo", &["acp"], &[("KILO_ENABLE_QUESTION_TOOL", "false")]),
    ("auggie", &["--acp"], &[]),
    ("devin", &["acp"], &[]),
    ("codebuddy", &["--acp"], &[]),
    ("mimo-code", &["acp"], &[("MIMOCODE_ENABLE_QUESTION_TOOL", "false")]),
    ("minimax-code", &["acp"], &[]),
    ("omp", &["acp"], &[]),
    ("hermes", &["acp"], &[]),
];

/// How the agent is talked to; `None`: only in a terminal.
pub fn protocol(def: &AgentDef) -> Option<Protocol> {
    match def.id {
        "claude" => Some(Protocol::Claude),
        "codex" => Some(Protocol::Codex),
        id => ACP.iter().any(|(a, ..)| *a == id).then_some(Protocol::Acp),
    }
}

/// Reads the lines a pane would type for agent `def`.
pub fn read(def: &'static AgentDef, lines: &[String]) -> Result<Start, &'static str> {
    let protocol = protocol(def).ok_or(NO_CHAT)?;
    let [text] = lines else { return Err(NOT_ONE_AGENT) };
    let (line, first) = first_message(def, text.trim());
    let mut words = line.split([' ', '\t']).filter(|w| !w.is_empty());
    let command = words.next().filter(|w| def.commands.contains(w)).ok_or(NOT_ONE_AGENT)?;
    let words: Vec<&str> = words.collect();
    let plain =
        |w: &&str| w.bytes().all(|b| b.is_ascii_alphanumeric() || b"_@+=:,./-".contains(&b));
    if !words.iter().all(plain) {
        return Err(NOT_ONE_AGENT);
    }
    let mut start = Start {
        agent: def.id,
        protocol,
        command: command.to_owned(),
        args: Vec::new(),
        env: Vec::new(),
        resume: None,
        mode: None,
        model: None,
        first,
    };
    match protocol {
        Protocol::Claude => claude(&words, &mut start)?,
        Protocol::Codex => codex(&words, &mut start)?,
        Protocol::Acp => acp(def, &words, &mut start)?,
    }
    Ok(start)
}

/// `line` starts Claude Code with Full access, which it cannot be switched to once it runs. `None`:
/// the line stands for more than the agent, or for another one, which takes it as it runs.
pub fn in_full(def: &'static AgentDef, line: &str) -> Option<String> {
    let start = read(def, &[line.to_owned()]).ok()?;
    let line = without(def, line, &["--permission-mode"], true);
    let mode = format!("--permission-mode {}", permission_mode::BYPASS);
    (start.protocol == Protocol::Claude).then(|| with(&line, &[mode]))
}

/// `line` with what was picked in its chat, for the agent's own terminal. What stands there of the
/// same kind goes: some agents take a flag only once.
pub fn picked(def: &'static AgentDef, line: &str, choice: &Choice) -> String {
    let Ok(Start { protocol, .. }) = read(def, &[line.to_owned()]) else { return line.to_owned() };
    let model = choice.model.as_deref().filter(|model| *model != "default" && name_ok(model));
    let effort = match choice.effort.as_deref() {
        // That one is no level of the command line's.
        Some(ULTRACODE) => Some(ULTRA_LEVEL),
        effort => effort.filter(|effort| LEVELS.contains(effort)),
    };
    let mode = choice.mode.as_deref();
    let (mut line, mut words) = (line.to_owned(), Vec::new());
    match protocol {
        Protocol::Claude => {
            let mode = mode.map(|mode| if mode == "default" { "manual" } else { mode });
            let known = |mode: &&str| permission_mode::MODES.iter().any(|(id, _)| id == mode);
            let mode = mode.filter(known).filter(|m| !["", permission_mode::BYPASS].contains(m));
            if mode.is_some() {
                line = without(def, &line, &["--dangerously-skip-permissions"], false);
            }
            let all = [("--model", model), ("--effort", effort), ("--permission-mode", mode)];
            for (flag, value) in all {
                if let Some(value) = value {
                    line = without(def, &line, &[flag], true);
                    words.push(format!("{flag} {}", quoted(value)));
                }
            }
        }
        Protocol::Codex => {
            if let Some(model) = model {
                line = without(def, &line, &["-m", "--model"], true);
                words.push(format!("-m {}", quoted(model)));
            }
            if let Some(effort) = effort {
                words.push(format!("-c model_reasoning_effort={effort}"));
            }
            if mode.is_some() {
                let flags: Vec<&str> = def.modes.iter().map(|(_, flag)| *flag).collect();
                line = without(def, &line, &flags, false);
            }
            let auto = def.modes.iter().find(|(m, _)| *m == Mode::Auto && mode == Some("auto"));
            words.extend(auto.map(|(_, flag)| (*flag).to_owned()));
        }
        // They start in their terminal as they are set there.
        Protocol::Acp => {}
    }
    with(&line, &words)
}

/// Whether every shell takes `name`, in double quotes, as it stands.
fn name_ok(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"_.:/-[]".contains(&b);
    !name.is_empty() && !name.starts_with('-') && name.bytes().all(plain)
}

fn quoted(name: &str) -> String {
    if name.contains(['[', ']']) { format!("\"{name}\"") } else { name.to_owned() }
}

/// `words` in `line` right behind the program: before its subcommand, and a message at the end.
fn with(line: &str, words: &[String]) -> String {
    let (command, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
    let words = std::iter::once(command).chain(words.iter().map(String::as_str)).chain([rest]);
    words.filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// `line` without `flags`, and without what each of them says (`valued`).
fn without(def: &AgentDef, line: &str, flags: &[&str], valued: bool) -> String {
    let (head, _) = first_message(def, line);
    let tail = &line[head.len()..];
    let mut words = head.split([' ', '\t']).filter(|w| !w.is_empty());
    let mut out: Vec<&str> = Vec::new();
    while let Some(word) = words.next() {
        if !flags.contains(&flag(word)) {
            out.push(word);
        } else if valued && !word.contains('=') {
            words.next();
        }
    }
    out.join(" ") + tail
}

/// The message in double quotes at the end of a line, as `agent_session` puts one there, and the
/// line without it.
fn first_message<'a>(def: &AgentDef, line: &'a str) -> (&'a str, Option<String>) {
    use trunkr_core::agents::Prompt;
    let found = line.strip_suffix('"').and_then(|l| l.split_once(" \""));
    let Some((rest, words)) = found.filter(|(_, w)| !w.contains(['"', '$', '`', '\\', '%', '!']))
    else {
        return (line, None);
    };
    let rest = rest.trim_end();
    let rest = match def.prompt {
        Prompt::AfterDashes => rest.strip_suffix("--").unwrap_or(rest),
        Prompt::Flag(flag) => rest.strip_suffix(flag).unwrap_or(rest),
        Prompt::Arg | Prompt::Typed => rest,
    };
    (rest.trim_end(), Some(words.to_owned()))
}

/// The value of the flag at `words[*i]`: behind `=`, or the next word.
fn value(words: &[&str], i: &mut usize) -> Result<String, &'static str> {
    if let Some((_, v)) = words[*i].split_once('=') {
        return Ok(v.to_owned());
    }
    *i += 1;
    let next = words.get(*i).filter(|w| !w.starts_with('-'));
    next.map(|w| (*w).to_owned()).ok_or(OTHER_FLAGS)
}

fn flag(word: &str) -> &str {
    word.split_once('=').map_or(word, |(flag, _)| flag)
}

fn claude(words: &[&str], start: &mut Start) -> Result<(), &'static str> {
    // What only means something in a terminal, or what this start decides itself.
    const NEVER: [&str; 14] = [
        "-p",
        "--print",
        "--tmux",
        "--bg",
        "--background",
        "--desktop",
        "--input-format",
        "--output-format",
        "--permission-prompt-tool",
        "--from-pr",
        "--session-id",
        "--fork-session",
        "-c",
        "--continue",
    ];
    let mut rest = Vec::new();
    let mut i = 0;
    while i < words.len() {
        match flag(words[i]) {
            "--resume" | "-r" => start.resume = Some(value(words, &mut i)?),
            "--permission-mode" => {
                let mode = value(words, &mut i)?;
                start.mode = Some(if mode == "manual" { "default".into() } else { mode });
            }
            "--dangerously-skip-permissions" => start.mode = Some("bypassPermissions".into()),
            "--model" => start.model = Some(value(words, &mut i)?),
            "--" => return Err(NOT_ONE_AGENT),
            f if NEVER.contains(&f) => return Err(OTHER_FLAGS),
            // A subcommand is no session.
            f if rest.is_empty() && !f.starts_with('-') => return Err(NOT_ONE_AGENT),
            _ => rest.push(words[i].to_owned()),
        }
        i += 1;
    }
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--replay-user-messages",
        "--forward-subagent-text",
        "--permission-prompt-tool",
        "stdio",
    ]
    .map(str::to_owned)
    .into();
    for (flag, v) in
        [("--resume", &start.resume), ("--permission-mode", &start.mode), ("--model", &start.model)]
    {
        if let Some(v) = v {
            args.extend([flag.to_owned(), v.clone()]);
        }
    }
    args.extend(rest);
    start.args = args;
    // Without it nothing says that a turn is over whose result was lost.
    start.env = vec![("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1")];
    Ok(())
}

fn codex(words: &[&str], start: &mut Start) -> Result<(), &'static str> {
    let mut args = Vec::new();
    let mut i = 0;
    while i < words.len() {
        match flag(words[i]) {
            "resume" if start.resume.is_none() => start.resume = Some(value(words, &mut i)?),
            "--approve-for-me" => start.mode = Some("auto".into()),
            "--dangerously-bypass-approvals-and-sandbox" => start.mode = Some("full".into()),
            "-m" | "--model" => start.model = Some(value(words, &mut i)?),
            f @ ("-c" | "--config" | "--enable" | "--disable") => {
                args.extend([f.to_owned(), value(words, &mut i)?]);
            }
            _ => return Err(OTHER_FLAGS),
        }
        i += 1;
    }
    args.push("app-server".to_owned());
    start.args = args;
    Ok(())
}

fn acp(def: &AgentDef, words: &[&str], start: &mut Start) -> Result<(), &'static str> {
    use trunkr_core::agents::Resume;
    let (_, args, env) = ACP.iter().find(|(id, ..)| *id == def.id).ok_or(NO_CHAT)?;
    let mut words = words.to_vec();
    let begins: Vec<&str> = def.start.split(' ').filter(|w| !w.is_empty()).collect();
    if words.starts_with(&begins) {
        words.drain(..begins.len());
    }
    // A mode that asks for nothing is the terminal's: here the agent asks and the user answers.
    for (_, mode) in def.modes.iter().filter(|(m, _)| matches!(m, Mode::Auto | Mode::Full)) {
        let mode: Vec<&str> = mode.split(' ').collect();
        if let Some(at) = words.windows(mode.len()).position(|w| w == mode.as_slice()) {
            words.drain(at..at + mode.len());
        }
    }
    start.resume = match (def.resume, words.as_slice()) {
        (_, []) => None,
        (Resume::Flag(f) | Resume::Word(f), [word, id]) if f == *word => Some((*id).to_owned()),
        (Resume::Joined(f), [word]) => Some(word.strip_prefix(f).ok_or(OTHER_FLAGS)?.to_owned()),
        _ => return Err(OTHER_FLAGS),
    };
    start.args = args.iter().map(|a| (*a).to_owned()).collect();
    start.env = env.to_vec();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::agents::find;

    fn line(id: &str, line: &str) -> Result<Start, &'static str> {
        read(find(id).unwrap(), &[line.to_owned()])
    }

    #[test]
    fn claudes_line_becomes_a_chat_with_its_mode_and_conversation() {
        let s =
            line("claude", "claude --permission-mode plan --add-dir ../b --resume a-1 \"Go on.\"");
        let s = s.unwrap();
        assert_eq!((s.resume.as_deref(), s.mode.as_deref()), (Some("a-1"), Some("plan")));
        assert_eq!(s.first.as_deref(), Some("Go on."));
        let args = s.args.join(" ");
        assert!(args.ends_with("--resume a-1 --permission-mode plan --add-dir ../b"), "{args}");
        assert!(args.contains("--permission-prompt-tool stdio"));
        let full = line("claude", "claude --dangerously-skip-permissions").unwrap();
        assert_eq!(full.mode.as_deref(), Some("bypassPermissions"));
    }

    #[test]
    fn what_is_more_than_an_agent_stays_a_terminal() {
        for l in [
            "claude && rm x",
            "claude | tee log",
            "claude mcp list",
            "claude $X",
            "claude -p hi",
            "npm run dev",
            "claude --model \"a b\" --resume",
        ] {
            assert!(line("claude", l).is_err(), "{l}");
        }
        let two = ["cd x".to_owned(), "claude".to_owned()];
        assert_eq!(read(find("claude").unwrap(), &two), Err(NOT_ONE_AGENT));
        assert_eq!(line("aider", "aider"), Err(NO_CHAT));
    }

    #[test]
    fn codex_and_the_others_get_their_own_words() {
        let s = line("codex", "codex --approve-for-me -m gpt-x resume t-9").unwrap();
        assert_eq!(s.args, ["app-server"]);
        assert_eq!(
            (s.resume.as_deref(), s.mode.as_deref(), s.model.as_deref()),
            (Some("t-9"), Some("auto"), Some("gpt-x"))
        );
        assert_eq!(line("codex", "codex -s read-only"), Err(OTHER_FLAGS));
        let s = line("opencode", "opencode --auto --session ses_1").unwrap();
        assert_eq!((s.args.join(" ").as_str(), s.resume.as_deref()), ("acp", Some("ses_1")));
        assert_eq!(line("copilot", "copilot --resume=c1").unwrap().resume.as_deref(), Some("c1"));
        assert_eq!(line("gemini", "gemini --debug"), Err(OTHER_FLAGS));
    }

    /// WHEN a chat goes on in the agent's terminal THEN it starts with what was picked, each flag
    /// once and before the message, and never with Full access.
    #[test]
    fn a_terminal_takes_over_what_was_picked() {
        let of = |id: &str, line: &str, [model, effort, mode]: [&str; 3]| {
            let some = |text: &str| Some(text.to_owned()).filter(|text| !text.is_empty());
            let choice = Choice { model: some(model), effort: some(effort), mode: some(mode) };
            picked(find(id).unwrap(), line, &choice)
        };
        for (id, line, picks, now) in [
            (
                "claude",
                "claude --model x --permission-mode=plan --resume a-1 \"Go on.\"",
                ["opus[1m]", "ultracode", "default"],
                "claude --model \"opus[1m]\" --effort xhigh --permission-mode manual --resume a-1 \
                 \"Go on.\"",
            ),
            ("claude", "claude --add-dir ../b", ["default", "", ""], "claude --add-dir ../b"),
            (
                "claude",
                "claude --dangerously-skip-permissions",
                ["", "", "auto"],
                "claude --permission-mode auto",
            ),
            ("claude", "claude", ["$(x)", "a b", "bypassPermissions"], "claude"),
            (
                "codex",
                "codex --dangerously-bypass-approvals-and-sandbox -m a resume t-9",
                ["gpt-x", "high", "auto"],
                "codex -m gpt-x -c model_reasoning_effort=high --approve-for-me resume t-9",
            ),
            ("codex", "codex", ["", "", "full"], "codex"),
            ("opencode", "opencode --session s", ["a", "high", "plan"], "opencode --session s"),
            // More than the agent: nobody knows what a flag would do there.
            ("claude", "claude && rm x", ["opus", "", ""], "claude && rm x"),
        ] {
            assert_eq!(of(id, line, picks), now);
        }
    }

    #[test]
    fn full_access_is_a_start_of_its_own() {
        let claude = find("claude").unwrap();
        let line = "claude --permission-mode plan --resume a-1";
        let full = in_full(claude, line).unwrap();
        assert_eq!(full, "claude --permission-mode bypassPermissions --resume a-1");
        assert_eq!(in_full(claude, "claude | tee x"), None);
        assert_eq!(in_full(find("codex").unwrap(), "codex"), None);
    }

    #[test]
    fn every_agent_named_here_is_one_the_app_knows() {
        assert!(ACP.iter().all(|(id, ..)| find(id).is_some()));
    }
}
