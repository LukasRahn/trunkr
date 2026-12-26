//! Programs on a server, over one ssh that stays open. A login for every question would be slow, may
//! ask for a password each time, and on Windows OpenSSH cannot share a connection. So the ssh runs a
//! small loop there ([`loop_command`], `loop.sh`), and [`Runner`] asks it, one request after the
//! other. Nothing is installed on the server but the programs themselves.
//!
//! Who starts the ssh, with which profile, and who answers its questions is the app's. Here is what
//! holds whatever is on the other side:
//! - only the programs of [`Program`] start, and what a caller hands in is data
//!   ([`trunkr_core::server_place::word`]);
//! - all a server says is checked and bounded before it is taken.

mod answer;
mod runner;

pub use runner::{Ended, Runner};

use std::time::Duration;

use trunkr_core::git_names::REPO_ENV;
use trunkr_core::server_place::sh_command;
use trunkr_core::ssh::PROGRAM_FOLDERS;
use trunkr_core::ssh_tmux::error_text;

/// Variables that would have gh ask about another repository or host than the one a call names.
const GH_ENV: [&str; 5] =
    ["GH_REPO", "GH_HOST", "GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN", "CLICOLOR_FORCE"];

/// The only programs a [`Runner`] starts. Never a string from a caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    Git,
    Gh,
    Tmux,
    /// Which of the commands named in the arguments the user's login shell finds; the answer is for
    /// [`found_agents`].
    FindAgents,
}

impl Program {
    /// Its name in the loop.
    fn name(self) -> &'static str {
        match self {
            Program::Git => "git",
            Program::Gh => "gh",
            Program::Tmux => "tmux",
            Program::FindAgents => "agents",
        }
    }
}

/// One program to run on the server.
pub struct Request<'a> {
    pub program: Program,
    pub args: &'a [&'a str],
    /// The folder it runs in: a whole path there.
    pub folder: &'a str,
    /// Set for this program alone.
    pub env: &'a [(&'a str, &'a str)],
    /// What it reads on its stdin. `None`: nothing.
    pub stdin: Option<&'a [u8]>,
    /// How long it may run. Waiting for its turn is not in it.
    pub limit: Duration,
    /// Of each of its two outputs so many bytes are sent.
    pub max_out: usize,
    /// Of a longer stdout its end is sent, not its start.
    pub tail: bool,
    /// Asked while it waits and while it runs: true ends it.
    pub cancelled: &'a dyn Fn() -> bool,
    /// Told when its turn has come.
    pub begins: &'a dyn Fn(),
}

/// What a program printed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// More came on stdout than [`Request::max_out`].
    pub cut: bool,
}

/// Why there is no [`Output`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    /// The server does not have it.
    NoProgram,
    /// The folder is not there, or may not be entered.
    NoFolder,
    /// The server's folder for temporary files takes nothing.
    NoTemp,
    /// It ran past its limit and was ended.
    TimedOut,
    Cancelled,
    /// The connection is gone. What ran may have done its work all the same.
    Lost,
}

/// The server's system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum System {
    Linux,
    MacOs,
    /// What `uname` calls it, fit to be shown.
    Other(String),
}

/// Why a started ssh gives no [`Runner`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    /// ssh ended by itself: no connection, or no login.
    Ended(Ended),
    /// Logged in, but there is no `sh`.
    NoShell,
    /// There is no folder for temporary files.
    NoTemp,
    /// Logged in, and the loop never said a word: a start-up file of the server waits or prints on.
    Silent,
    /// The caller gave up.
    Stopped,
}

impl StartError {
    /// The one line the user reads.
    pub fn text(&self, server: &str) -> String {
        match self {
            StartError::Ended(ended) => ended.text(),
            StartError::NoShell => {
                format!("{server} has no sh: a Linux or macOS server is needed")
            }
            StartError::NoTemp => format!("Can't write to /tmp on {server}"),
            StartError::Silent => format!("{server} did not start a shell"),
            StartError::Stopped => "Not connected".into(),
        }
    }
}

impl Ended {
    /// ssh's own last word, without the notes it makes of a connection that stands.
    pub fn text(&self) -> String {
        let notes = ["Authenticated to ", "Transferred: ", "Bytes per second"];
        let kept = self.stderr.lines().filter(|line| {
            let line = line.trim_start();
            !notes.iter().any(|note| line.starts_with(note))
        });
        error_text(&kept.collect::<Vec<_>>().join("\n"), false)
    }
}

/// What ssh gets as its last argument: `loop.sh`, as [`sh_command`] writes a script.
pub fn loop_command() -> String {
    let lines = include_str!("loop.sh").lines().map(str::trim);
    let script: Vec<&str> =
        lines.filter(|line| !line.is_empty() && !line.starts_with('#')).collect();
    let script = script.join("\n");
    let script = script.replace("@REPO@", &REPO_ENV.join(" ")).replace("@GH@", &GH_ENV.join(" "));
    sh_command(&script.replace("@FOLDERS@", PROGRAM_FOLDERS))
}

/// The commands a login shell on the server found, of those [`Program::FindAgents`] asked for. `None`:
/// it gave no answer, so nothing is known.
pub fn found_agents<'a>(stdout: &'a str, asked: &[&str]) -> Option<Vec<&'a str>> {
    // What the shell's start-up files print comes before.
    let (_, rest) = stdout.split_once("trunkr-agents\n")?;
    let (found, _) = rest.split_once("trunkr-agents-end")?;
    Some(found.lines().filter(|name| asked.contains(name)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loop_is_filled_in_and_fits_a_command_line() {
        let command = loop_command();
        for name in ["REPO", "GH", "FOLDERS"] {
            assert!(!command.contains(&format!("\\0100{name}")), "{command}");
        }
        assert!(command.contains("GIT_DIR") && command.contains("GH_REPO"));
        // Windows takes 32767 characters for a whole command line.
        assert!(command.len() < 16 * 1024, "{}", command.len());
    }

    #[test]
    fn the_agents_are_read_between_their_marks() {
        let asked = ["claude", "codex", "gemini"];
        let said = "Welcome\ncodex\ntrunkr-agents\nclaude\nevil name\ngemini\ntrunkr-agents-end\n";
        assert_eq!(found_agents(said, &asked), Some(vec!["claude", "gemini"]));
        assert_eq!(found_agents("trunkr-agents\ntrunkr-agents-end\n", &asked), Some(vec![]));
        assert_eq!(
            found_agents("trunkr-agents\nclaude\n", &asked),
            None,
            "it did not come to an end"
        );
        assert_eq!(found_agents("", &asked), None);
    }

    #[test]
    fn a_start_that_failed_says_why_in_one_line() {
        let ended = |stderr: &str| Ended { code: 255, stderr: stderr.into(), ran_ms: 1 };
        let gone = "Authenticated to h ([10.0.0.4]:22) using \"publickey\".\nConnection to h closed by \
                    remote host.\nTransferred: sent 1, received 2 bytes, in 0.1 seconds\nBytes per second: 3";
        assert_eq!(ended(gone).text(), "Connection to h closed by remote host.");
        assert_eq!(ended("").text(), "ssh failed");
        assert_eq!(StartError::Silent.text("build-box"), "build-box did not start a shell");
    }
}
