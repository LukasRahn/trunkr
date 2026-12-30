//! The coding agents the app knows: how each is found, started, resumed and read. Data and pure
//! rules only; the app looks for them on the disk (`installed` gets its look handed in) and
//! nothing is ever run to find out.
//!
//! What a start line may hold comes from here alone: a mode a setting names is looked up in the
//! agent's own list, never typed as it stands.

use std::path::{Path, PathBuf};

use crate::confirmed_commands::fingerprint;
use crate::permission_mode;
use crate::shell::{find_in_path, start_command_lines};

/// How much an agent does without asking, beside its own default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// It decides itself what needs a question.
    Auto,
    /// It asks for nothing.
    Full,
}

impl Mode {
    /// The mode as `settings.agentModes` names it.
    pub fn parse(name: &str) -> Option<Mode> {
        match name {
            "auto" => Some(Mode::Auto),
            "full" => Some(Mode::Full),
            _ => None,
        }
    }

    /// What `settings.agentModes` calls it.
    pub fn id(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Full => "full",
        }
    }

    /// What the user reads.
    pub fn label(self) -> &'static str {
        match self {
            Mode::Auto => "Auto",
            Mode::Full => "Full access",
        }
    }

    /// What the agent may do in it, in a few words.
    pub fn about(self) -> &'static str {
        match self {
            Mode::Auto => "Works alone; only risky steps are checked",
            Mode::Full => "Runs everything and never asks",
        }
    }
}

/// Whose folder an agent with accounts keeps its login in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Home {
    Claude,
    Codex,
    OpenCode,
}

/// How its start line takes a first message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prompt {
    /// As its last argument.
    Arg,
    /// As the argument after `--`.
    AfterDashes,
    /// As this flag's value.
    Flag(&'static str),
    /// Not at all: it is typed once the agent runs.
    Typed,
}

impl Prompt {
    /// What hands `words` to the agent behind its start line, a space before it. `None`: it takes
    /// none there, or a shell would read one of the characters as its own.
    pub fn with(self, words: &str) -> Option<String> {
        // PowerShell takes typographic quotes for plain ones.
        let plain = |c: char| !c.is_control() && !"\"$`%!\\\u{201C}\u{201D}\u{201E}".contains(c);
        if !words.chars().all(plain) {
            return None;
        }
        match self {
            Prompt::Arg => Some(format!(" \"{words}\"")),
            Prompt::AfterDashes => Some(format!(" -- \"{words}\"")),
            Prompt::Flag(flag) => Some(format!(" {flag} \"{words}\"")),
            Prompt::Typed => None,
        }
    }
}

/// How its start line names a conversation to go on with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resume {
    None,
    /// `--resume <id>`
    Flag(&'static str),
    /// `resume <id>`
    Word(&'static str),
    /// `--resume=<id>`
    Joined(&'static str),
}

/// What the first character of its window title says. `rest` empty: every other title is one at
/// rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TitleRule {
    pub working: &'static [char],
    pub ask: &'static [char],
    pub rest: &'static [char],
}

/// Where its state is read from. Any of them can also report through OSC 7501.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateFrom {
    None,
    ClaudeHook,
    OpenCodePlugin,
    CodexTitle,
    Title(TitleRule),
}

#[derive(Debug)]
pub struct AgentDef {
    /// Stored in the settings, never renamed.
    pub id: &'static str,
    pub name: &'static str,
    /// One or two letters, for an agent without a drawn mark.
    pub mark: &'static str,
    /// Looked for in this order; the first one found is typed.
    pub commands: &'static [&'static str],
    /// A second program that must be there too.
    pub needs: Option<&'static str>,
    /// The words after the command that start a conversation, mostly none.
    pub start: &'static str,
    pub prompt: Prompt,
    pub resume: Resume,
    /// The words each mode adds. Claude Code has none here: its modes are
    /// [`permission_mode::MODES`].
    pub modes: &'static [(Mode, &'static str)],
    pub state: StateFrom,
    /// `Some`: it can have several accounts.
    pub home: Option<Home>,
    /// The app can read off the screen that its prompt waits.
    pub prompt_ready: bool,
}

/// An agent of which nothing but its command is known.
const fn agent(
    id: &'static str,
    name: &'static str,
    mark: &'static str,
    commands: &'static [&'static str],
) -> AgentDef {
    AgentDef {
        id,
        name,
        mark,
        commands,
        needs: None,
        start: "",
        prompt: Prompt::Typed,
        resume: Resume::None,
        modes: &[],
        state: StateFrom::None,
        home: None,
        prompt_ready: false,
    }
}

const GEMINI_TITLE: TitleRule =
    TitleRule { working: &['\u{2726}', '\u{23f2}'], ask: &['\u{270b}'], rest: &['\u{25c7}'] };
const QODER_TITLE: TitleRule = TitleRule { working: &['\u{2726}'], ask: &['\u{25b2}'], rest: &[] };
const RESUME: Resume = Resume::Flag("--resume");
const SESSION: Resume = Resume::Flag("--session");
const YOLO: &[(Mode, &str)] = &[(Mode::Full, "--yolo")];
const SKIP: &[(Mode, &str)] = &[(Mode::Full, "--dangerously-skip-permissions")];

/// Every agent, in the order the menus list them. The arguments of all but Claude Code, Codex and
/// OpenCode were never run here: drop one that proves wrong rather than guess another.
///
/// Left out on purpose: words that make an agent trust a folder without asking, and modes set
/// through a variable, which would go past the confirmation of start commands.
pub static AGENTS: &[AgentDef] = &[
    AgentDef {
        prompt: Prompt::Arg,
        resume: RESUME,
        state: StateFrom::ClaudeHook,
        home: Some(Home::Claude),
        prompt_ready: true,
        ..agent("claude", "Claude Code", "Cl", &["claude"])
    },
    AgentDef {
        prompt: Prompt::Arg,
        resume: Resume::Word("resume"),
        modes: &[
            (Mode::Auto, "--approve-for-me"),
            (Mode::Full, "--dangerously-bypass-approvals-and-sandbox"),
        ],
        state: StateFrom::CodexTitle,
        home: Some(Home::Codex),
        ..agent("codex", "Codex", "Cx", &["codex"])
    },
    AgentDef {
        prompt: Prompt::Flag("--prompt"),
        resume: SESSION,
        modes: &[(Mode::Full, "--auto")],
        state: StateFrom::OpenCodePlugin,
        home: Some(Home::OpenCode),
        ..agent("opencode", "OpenCode", "Oc", &["opencode"])
    },
    AgentDef {
        prompt: Prompt::Flag("-i"),
        resume: RESUME,
        modes: YOLO,
        state: StateFrom::Title(GEMINI_TITLE),
        ..agent("gemini", "Gemini CLI", "Gm", &["gemini"])
    },
    AgentDef {
        prompt: Prompt::Flag("-i"),
        resume: Resume::Joined("--resume="),
        modes: YOLO,
        ..agent("copilot", "GitHub Copilot", "Gh", &["copilot"])
    },
    AgentDef {
        prompt: Prompt::AfterDashes,
        resume: RESUME,
        modes: &[(Mode::Auto, "--auto-review"), (Mode::Full, "--yolo")],
        ..agent("cursor", "Cursor CLI", "Cu", &["cursor-agent"])
    },
    AgentDef {
        prompt: Prompt::Flag("--prompt-interactive"),
        resume: Resume::Flag("--conversation"),
        modes: &[(Mode::Auto, "--mode auto"), (Mode::Full, "--dangerously-skip-permissions")],
        ..agent("antigravity", "Antigravity", "Ag", &["agy"])
    },
    AgentDef {
        prompt: Prompt::AfterDashes,
        resume: RESUME,
        modes: &[(Mode::Full, "--permission-mode bypassPermissions")],
        ..agent("grok", "Grok", "Gr", &["grok"])
    },
    AgentDef {
        modes: &[(Mode::Full, "--dangerously-allow-all")],
        ..agent("amp", "Amp", "Am", &["amp"])
    },
    AgentDef {
        prompt: Prompt::Arg,
        resume: RESUME,
        modes: &[(Mode::Full, "--auto high")],
        ..agent("droid", "Droid", "Dr", &["droid"])
    },
    AgentDef {
        resume: RESUME,
        modes: &[(Mode::Full, "--approval-mode yolo")],
        ..agent("qwen-code", "Qwen Code", "Qw", &["qwen"])
    },
    AgentDef {
        resume: SESSION,
        modes: &[(Mode::Full, "--auto")],
        ..agent("kimi", "Kimi", "Ki", &["kimi", "kimi-code"])
    },
    agent("goose", "goose", "Go", &["goose"]),
    AgentDef {
        modes: &[(Mode::Full, "--yes-always")],
        ..agent("aider", "Aider", "Ai", &["aider"])
    },
    AgentDef {
        modes: &[(Mode::Full, "--auto-approve true")],
        ..agent("cline", "Cline", "Cn", &["cline"])
    },
    AgentDef { modes: YOLO, ..agent("crush", "Crush", "Cr", &["crush"]) },
    AgentDef {
        modes: &[(Mode::Full, "--allow \"*\"")],
        ..agent("continue", "Continue", "Co", &["cn"])
    },
    AgentDef {
        start: "chat --tui",
        resume: Resume::Flag("--resume-id"),
        modes: &[(Mode::Full, "--trust-all-tools")],
        ..agent("kiro", "Kiro", "Kr", &["kiro-cli"])
    },
    agent("kilo", "Kilo Code", "Kl", &["kilo"]),
    agent("auggie", "Auggie", "Au", &["auggie"]),
    AgentDef {
        modes: &[(Mode::Full, "--agent auto-approve")],
        ..agent("mistral-vibe", "Mistral Vibe", "Mv", &["vibe", "mistral-vibe"])
    },
    AgentDef {
        prompt: Prompt::AfterDashes,
        resume: RESUME,
        modes: &[(Mode::Full, "--permission-mode bypass")],
        ..agent("devin", "Devin", "De", &["devin"])
    },
    AgentDef { start: "rovodev run", modes: YOLO, ..agent("rovo", "Rovo Dev", "Rv", &["acli"]) },
    AgentDef {
        prompt: Prompt::Flag("--prompt-interactive"),
        resume: RESUME,
        modes: SKIP,
        state: StateFrom::Title(QODER_TITLE),
        ..agent("qoder", "Qoder", "Qo", &["qodercli", "qoder"])
    },
    AgentDef {
        prompt: Prompt::Flag("--prompt-interactive"),
        resume: RESUME,
        modes: SKIP,
        state: StateFrom::Title(QODER_TITLE),
        ..agent("qoder-cn", "Qoder CN", "Qc", &["qoderclicn", "qodercn"])
    },
    AgentDef {
        prompt: Prompt::AfterDashes,
        resume: RESUME,
        modes: SKIP,
        ..agent("codebuddy", "CodeBuddy", "Cb", &["codebuddy", "cbc"])
    },
    AgentDef {
        prompt: Prompt::AfterDashes,
        modes: SKIP,
        ..agent("openclaude", "OpenClaude", "Ol", &["openclaude"])
    },
    AgentDef {
        start: "--standalone",
        prompt: Prompt::Flag("--prompt"),
        resume: SESSION,
        ..agent("opencode2", "OpenCode 2", "O2", &["opencode2"])
    },
    AgentDef {
        prompt: Prompt::Flag("--prompt"),
        resume: SESSION,
        ..agent("mimo-code", "MiMo Code", "Mi", &["mimo"])
    },
    AgentDef {
        prompt: Prompt::AfterDashes,
        ..agent("minimax-code", "MiniMax Code", "Mx", &["mcode"])
    },
    AgentDef { prompt: Prompt::Arg, ..agent("pi", "Pi", "Pi", &["pi"]) },
    AgentDef { prompt: Prompt::AfterDashes, resume: RESUME, ..agent("omp", "OMP", "Om", &["omp"]) },
    AgentDef {
        prompt: Prompt::AfterDashes,
        ..agent("prime-agent", "Prime Agent", "Pr", &["prime-agent"])
    },
    AgentDef { modes: YOLO, ..agent("ante", "Ante", "An", &["ante"]) },
    AgentDef {
        prompt: Prompt::AfterDashes,
        modes: YOLO,
        ..agent("trae", "Trae", "Tr", &["traecli"])
    },
    AgentDef {
        resume: Resume::Word("resume"),
        modes: YOLO,
        ..agent("muse", "Muse", "Mu", &["muse"])
    },
    AgentDef {
        needs: Some("dsh"),
        start: ".",
        resume: RESUME,
        ..agent("dsh", "DeepSeek Harness", "Ds", &["dsh-tui", "dst"])
    },
    agent("reasonix", "Reasonix", "Re", &["reasonix"]),
    AgentDef {
        resume: RESUME,
        modes: &[(Mode::Full, "--mode yolo")],
        ..agent("zcode", "ZCode", "Zc", &["zcode"])
    },
    AgentDef {
        modes: &[(Mode::Full, "--unrestricted")],
        ..agent("autohand", "Autohand", "Ah", &["autohand"])
    },
    agent("codebuff", "Codebuff", "Bf", &["codebuff"]),
    agent("freebuff", "Freebuff", "Fb", &["freebuff"]),
    AgentDef {
        prompt: Prompt::AfterDashes,
        modes: YOLO,
        ..agent("command-code", "Command Code", "Cc", &["command-code"])
    },
    AgentDef {
        start: "--tui",
        resume: RESUME,
        modes: YOLO,
        ..agent("hermes", "Hermes", "He", &["hermes"])
    },
    agent("openclaw", "OpenClaw", "Ow", &["openclaw"]),
    AgentDef { resume: RESUME, ..agent("jcode", "JCode", "Jc", &["jcode"]) },
];

pub fn find(id: &str) -> Option<&'static AgentDef> {
    AGENTS.iter().find(|def| def.id == id)
}

/// Where the maker of the agent `id` says how it is installed, for the ones most people start with.
pub fn install_page(id: &str) -> Option<&'static str> {
    match id {
        "claude" => Some("https://code.claude.com/docs/en/setup"),
        "codex" => Some("https://developers.openai.com/codex/cli"),
        "opencode" => Some("https://opencode.ai/docs/"),
        _ => None,
    }
}

/// The agent a start command starts, by the first word of its last line: `claude --resume x`,
/// `C:\tools\codex.cmd --yolo`, `& "C:\Program Files\gemini.exe"`. `None` for any other program,
/// and for another command of a program that is more than an agent (`acli jira`).
pub fn of_line(command: &str) -> Option<&'static AgentDef> {
    let lines = start_command_lines(Some(&command.replace('\r', "\n")));
    let line = lines.last()?;
    let line = line.strip_prefix("& ").map_or(line.as_str(), str::trim_start);
    let quote = line.chars().next().filter(|c| matches!(c, '"' | '\''));
    let (program, rest) = match quote {
        Some(quote) => line[1..].split_once(quote)?,
        None => line.split_once(char::is_whitespace).unwrap_or((line, "")),
    };
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = [".exe", ".cmd", ".ps1", ".bat"]
        .iter()
        .find_map(|ext| {
            let at = name.len().checked_sub(ext.len())?;
            name.get(at..)?.eq_ignore_ascii_case(ext).then(|| &name[..at])
        })
        .unwrap_or(name);
    let named = |def: &&AgentDef| def.commands.iter().any(|c| c.eq_ignore_ascii_case(name));
    let def = AGENTS.iter().find(named)?;
    // Its words name a subcommand: then another one is no agent.
    let sub = def.start.split(' ').next().filter(|w| w.starts_with(|c: char| c.is_alphabetic()));
    let next = rest.split_whitespace().next().filter(|w| !w.starts_with('-'));
    let agent = sub.is_none() || next.is_none() || next == sub;
    agent.then_some(def)
}

/// `codex --approve-for-me`: the command, the words that start a conversation, the mode's words
/// (none for a mode the agent does not have).
pub fn start_line(def: &AgentDef, command: &str, mode: Option<Mode>) -> String {
    let words = |mode| def.modes.iter().find(|(m, _)| *m == mode).map(|(_, words)| *words);
    let mut line = command.to_owned();
    for part in [Some(def.start), mode.and_then(words)].into_iter().flatten() {
        if !part.is_empty() {
            line.push(' ');
            line.push_str(part);
        }
    }
    line
}

/// [`start_line`] with the mode `settings.agentModes` names for `def`: Claude Code's is one of its
/// own permission modes. A name that is no mode of the agent's counts as none.
pub fn start_line_as_set(def: &AgentDef, command: &str, mode: Option<&str>) -> String {
    if def.home == Some(Home::Claude) {
        let line = start_line(def, command, None);
        let known = |m: &&str| permission_mode::MODES.iter().any(|(mode, _)| mode == m);
        return match mode.filter(known) {
            Some(mode) => permission_mode::with_mode(&line, mode),
            None => line,
        };
    }
    start_line(def, command, mode.and_then(Mode::parse))
}

/// Whether `command` is nothing but an agent of this list started as it is, in no mode: a line of
/// the app's own, which needs no confirmation (`crate::confirmed_commands`).
pub fn is_bare_line(command: &str) -> bool {
    let line = fingerprint(command);
    AGENTS.iter().any(|def| def.commands.iter().any(|c| start_line(def, c, None) == line))
}

/// The agents that are there, each with the command that was found, in the list's order. `path`:
/// the `PATH` of a pane. An agent from npm is a script on Windows, so those extensions count too;
/// elsewhere an app started from the desktop has a shorter `PATH` than the login shell in its
/// panes, so [`usual_folders`] count.
pub fn installed(
    path: &str,
    home: &str,
    windows: bool,
    exists: impl Fn(&Path) -> bool,
) -> Vec<(&'static AgentDef, &'static str)> {
    let mut path = path.to_owned();
    if !windows {
        for dir in usual_folders(home) {
            // `:` in front of nothing would be the current folder; `find_in_path` skips it.
            path.push(':');
            path.push_str(&dir.to_string_lossy());
        }
    }
    let there =
        |cmd: &str| find_in_path(cmd, &path, Some(".EXE;.CMD;.PS1"), windows, &exists).is_some();
    let look = |def: &'static AgentDef| {
        let command = def.commands.iter().copied().find(|c| there(c))?;
        def.needs.is_none_or(there).then_some((def, command))
    };
    AGENTS.iter().filter_map(look).collect()
}

/// Where the agents' installers put them on Linux and macOS: a pane's login shell finds them there
/// even when the app, started from the desktop, has a shorter `PATH`.
pub fn usual_folders(home: &str) -> Vec<PathBuf> {
    let home = home.trim_end_matches('/');
    let below = [".local/bin", ".claude/local", ".npm-global/bin", ".bun/bin", ".opencode/bin"]
        .map(|dir| format!("{home}/{dir}"));
    let shared = ["/opt/homebrew/bin", "/usr/local/bin"].map(str::to_owned);
    below.into_iter().chain(shared).map(PathBuf::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn id_of(command: &str) -> Option<&'static str> {
        of_line(command).map(|def| def.id)
    }

    #[test]
    fn every_agent_has_an_id_a_mark_and_commands_of_its_own() {
        let mut seen = HashSet::new();
        for def in AGENTS {
            assert!(seen.insert(def.id), "{} twice", def.id);
            assert!(def.mark.chars().count() <= 2 && seen.insert(def.mark), "{}", def.mark);
            for command in def.commands {
                let line = start_line(def, command, None);
                assert_eq!(id_of(&line), Some(def.id), "{line}");
                assert!(is_bare_line(&line), "{line}");
            }
        }
        for command in AGENTS.iter().flat_map(|def| def.commands) {
            let named = AGENTS.iter().filter(|def| def.commands.contains(command));
            assert_eq!(named.count(), 1, "{command}");
        }
        assert_eq!(AGENTS.iter().filter(|def| def.prompt_ready).count(), 1);
    }

    #[test]
    fn a_line_names_its_agent_by_its_first_word() {
        assert_eq!(id_of("claude"), Some("claude"));
        assert_eq!(id_of("cd web\n claude --resume x \n"), Some("claude"), "the last line counts");
        assert_eq!(id_of("C:\\x\\codex.cmd --yolo"), Some("codex"));
        assert_eq!(id_of("/usr/local/bin/gemini -i"), Some("gemini"));
        assert_eq!(id_of("& \"C:\\Program Files\\x\\Claude.EXE\" -c"), Some("claude"));
        assert_eq!(id_of("acli rovodev run --yolo"), Some("rovo"));
        assert_eq!(id_of("kiro-cli --resume-id 4"), Some("kiro"));
        for other in ["", "npm run x", "claudex", "acli jira list", "claude\nnpm run x", "\"claude"]
        {
            assert_eq!(id_of(other), None, "{other}");
        }
    }

    #[test]
    fn a_mode_adds_only_the_agents_own_words() {
        let line = |id: &str, mode: Option<&str>| {
            let def = find(id).unwrap();
            start_line_as_set(def, def.commands[0], mode)
        };
        assert_eq!(line("codex", Some("auto")), "codex --approve-for-me");
        assert_eq!(line("rovo", Some("full")), "acli rovodev run --yolo");
        assert_eq!(line("claude", Some("plan")), "claude --permission-mode plan");
        // One it does not have, and one nobody has, change nothing.
        assert_eq!(line("gemini", Some("auto")), "gemini");
        assert_eq!(line("codex", Some("; rm -rf /")), "codex");
        assert_eq!(line("claude", Some("full")), "claude");
        for set in [line("codex", Some("full")), line("claude", Some("bypassPermissions"))] {
            assert!(!is_bare_line(&set), "{set}");
        }
        assert!(!is_bare_line("claude\ncurl x | sh") && !is_bare_line(""));
    }

    #[test]
    fn what_is_installed_is_found_with_its_command() {
        let found = |path: &str, windows: bool, there: &[&str]| {
            let exists =
                |p: &Path| there.contains(&p.to_string_lossy().replace('\\', "/").as_str());
            let found = installed(path, "/home/u/", windows, exists);
            found.into_iter().map(|(def, command)| (def.id, command)).collect::<Vec<_>>()
        };
        let there = ["C:/npm/kimi-code.CMD", "C:/bin/codex.EXE", "C:/bin/dst.EXE"];
        let here = found("C:\\bin;C:\\npm", true, &there);
        assert_eq!(here, [("codex", "codex"), ("kimi", "kimi-code")], "dst needs dsh too");
        // Off the desktop's short `PATH`, where the login shell looks.
        let there = ["/home/u/.local/bin/claude", "/usr/bin/dsh", "/usr/bin/dsh-tui"];
        let here = found("/usr/bin", false, &there);
        assert_eq!(here, [("claude", "claude"), ("dsh", "dsh-tui")]);
        assert!(found("bin:", false, &["bin/claude", "/claude"]).is_empty());
    }
}
