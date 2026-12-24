//! The agents a pane can run over ACP, and how each starts in ACP mode (the ACP registry's command
//! lines). Only an agent installed on `PATH` is offered: nothing is downloaded on the user's
//! behalf, no `npx` runs a package the user did not install.

use std::path::{Path, PathBuf};

use manifold_core::shell::find_in_path;

/// An agent this client knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentDef {
    /// Stored in the pane's leaf (`acp.agent`).
    pub id: &'static str,
    pub label: &'static str,
    /// The program on `PATH`.
    pub program: &'static str,
    pub args: &'static [&'static str],
    /// How to install it, for the tooltip of an agent not found.
    pub install: &'static str,
}

pub const AGENTS: [AgentDef; 7] = [
    AgentDef {
        id: "opencode",
        label: "OpenCode",
        program: "opencode",
        args: &["acp"],
        install: "npm i -g opencode-ai",
    },
    AgentDef {
        id: "gemini",
        label: "Gemini CLI",
        program: "gemini",
        args: &["--acp"],
        install: "npm i -g @google/gemini-cli",
    },
    AgentDef {
        id: "claude",
        label: "Claude Code",
        program: "claude-agent-acp",
        args: &[],
        install: "npm i -g @agentclientprotocol/claude-agent-acp",
    },
    AgentDef {
        id: "codex",
        label: "Codex",
        program: "codex-acp",
        args: &[],
        install: "npm i -g @agentclientprotocol/codex-acp",
    },
    AgentDef {
        id: "qwen",
        label: "Qwen Code",
        program: "qwen",
        args: &["--acp"],
        install: "npm i -g @qwen-code/qwen-code",
    },
    AgentDef {
        id: "copilot",
        label: "GitHub Copilot",
        program: "copilot",
        args: &["--acp"],
        install: "npm i -g @github/copilot",
    },
    AgentDef {
        id: "goose",
        label: "goose",
        program: "goose",
        args: &["acp"],
        install: "See block.github.io/goose",
    },
];

/// The scripted agent of a debug build ([`crate::demo`], run by [`crate::process::demo`]).
pub const DEMO_ID: &str = "demo";

/// A known agent by its id.
pub fn find(id: &str) -> Option<&'static AgentDef> {
    AGENTS.iter().find(|a| a.id == id)
}

/// What to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl AgentDef {
    /// Where its program is on `path` (a `PATH` value). On Windows an npm install is a `.cmd`
    /// shim, so `.exe` and `.cmd` are tried.
    pub fn locate(&self, path: &str, windows: bool) -> Option<Launch> {
        let program = find_in_path(self.program, path, Some(".EXE;.CMD"), windows, is_program)?;
        Some(Launch { program, args: self.args.iter().map(|a| (*a).to_owned()).collect() })
    }

    /// Where its program is on this process's `PATH`.
    pub fn locate_here(&self) -> Option<Launch> {
        let path = std::env::var("PATH").ok()?;
        self.locate(&path, cfg!(windows))
    }
}

fn is_program(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_distinct_and_found() {
        for a in AGENTS {
            assert_eq!(find(a.id), Some(&a));
            assert_ne!(a.id, DEMO_ID);
            assert_eq!(AGENTS.iter().filter(|b| b.id == a.id).count(), 1);
        }
        assert_eq!(find("nope"), None);
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_is_offered_only_where_its_program_is() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("opencode");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        let opencode = find("opencode").unwrap();
        let path = dir.path().to_str().unwrap();
        // Not executable: not a program.
        assert_eq!(opencode.locate(path, false), None);
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let launch = opencode.locate(path, false).unwrap();
        assert_eq!(launch, Launch { program: bin, args: vec!["acp".into()] });
        assert_eq!(find("gemini").unwrap().locate(path, false), None);
        // A relative PATH entry is never searched.
        assert_eq!(opencode.locate(".", false), None);
    }
}
