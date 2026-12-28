//! From the line a pane types to an agent that is talked to over its pipes: which protocol, which
//! arguments, which conversation. A line that is more than an agent and its flags stays with the
//! terminal: nothing here runs a shell or guesses at one.

use trunkr_core::agents::{AgentDef, Mode};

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
    if !words.iter().all(|w| plain(w)) {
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

    #[test]
    fn every_agent_named_here_is_one_the_app_knows() {
        assert!(ACP.iter().all(|(id, ..)| find(id).is_some()));
    }
}
