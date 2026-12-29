//! A library server's launcher (#629, flag `MCP_LIBRARY`): an agent in a Trunkr pane starts
//! the helper as `trunkr-askpass --mcp-run <id>` where its config names a server of the MCP
//! library ([`trunkr_core::mcp_library`]). The helper asks the app, on the tools' pipe and with
//! the pane's token, what that server runs, and becomes it: the server's program on the helper's
//! own stdin, stdout and stderr, with the keys the app opened in its environment. So no agent's
//! config holds a command or a key, and the app decides at every start; a caller outside the pane
//! gets nothing (#503).
//!
//! A server at an address has no program: there the helper speaks to it for the agent
//! ([`trunkr_mcp::bridge`]), with the headers the app opened, which no agent sees either. The app is
//! asked for them again whenever the server wants others.
//!
//! An agent that reads its servers from a file of its own (Codex, Gemini CLI) starts the helper
//! wherever it runs. For a server that is not for the pane's project, switched off or removed, and
//! outside a pane, the helper is a server without tools ([`Spawn::Nothing`]): no error at each
//! start of the agent, and no tool of that server. For one that wants a sign-in it says so to every
//! request ([`Spawn::SignIn`]).
//!
//! Rules:
//! - stdout is the server's alone: MCP is spoken there. What the helper has to say (a key cannot
//!   be read, its runner is not installed) is one line on stderr, where an agent shows it.
//! - The server never gets the pane's way to the app (the helper, the pipe, the token), by today's
//!   names or the former ones: it is a program of someone else's.
//! - A server from a list runs as its list names it, and with its own keys alone: the project has no
//!   say in what npx runs, a server with a key starts in a folder of its own, and the key of the
//!   agent's account stays with the agent. One of the user's own with a key gets such a folder too
//!   where npx or its like runs it, and nothing else ([`trunkr_core::mcp_library::spawn_reply`]): it
//!   finds what the user installed.
//! - No program is taken from the folder a server starts in because it has the name of one.
//! - The server ends with the helper. Off Windows the helper becomes it (`exec`). On Windows it
//!   sits in a job that ends the server (and what it started) when the helper goes, however.

use std::io::{self, BufRead as _, Write as _};
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Duration;

use serde_json::Value;
use trunkr_core::agent_tools::{
    TOOL_VARS, UNREACHABLE, handle_nothing, handle_refused, parse_reply, request_line, way_to_app,
};
use trunkr_core::mcp_library::{
    ACCOUNT_KEY, FAILED, NPX_FOLDER, SPAWN, Spawn, failed_args, needs, parse_spawn, program_path,
    spawn_args, spawn_args_refused,
};

use trunkr_mcp::bridge::{self, App};
use trunkr_mcp::http::Address;

use crate::net::ask;

/// How long the app may take to say what the server runs: it only reads its settings.
const ASK_TIMEOUT: Duration = Duration::from_secs(20);
/// How long it may take to hear that one did not start.
const TELL_TIMEOUT: Duration = Duration::from_secs(5);

/// What the app says to the question `args` for a server, or the line that says why it does not
/// start; `None`: the app cannot be asked.
fn asked(args: &Value) -> Result<Option<Spawn>, String> {
    // Outside a pane.
    let Some((sock, token)) = way_to_app(|var| std::env::var(var).ok()) else {
        return Ok(Some(Spawn::Nothing));
    };
    let reply = ask(&sock, &request_line(&token, SPAWN, args), ASK_TIMEOUT);
    match reply.and_then(|reply| parse_reply(&reply)) {
        Some(told) if told.is_error => Err(told.text),
        told => Ok(told.and_then(|told| parse_spawn(&told.text))),
    }
}

/// The app, for a server at an address that this helper speaks to.
struct Library {
    id: String,
}

impl App for Library {
    fn ask(&self, refused: Option<&Address>) -> Result<Option<Address>, String> {
        let args = match refused {
            Some(address) => spawn_args_refused(&self.id, &address.headers),
            None => spawn_args(&self.id),
        };
        match asked(&args)? {
            Some(Spawn::Http { url, headers, until }) => Ok(Some(Address { url, headers, until })),
            Some(Spawn::SignIn(line)) => Err(line),
            Some(Spawn::Nothing) => Err("This server is switched off in Trunkr's Library.".into()),
            Some(Spawn::Program { .. }) => {
                Err("This server is another one now: start your agent again.".into())
            }
            None => Ok(None),
        }
    }

    fn failed(&self, why: &str) {
        eprintln!("Trunkr: {why}");
        tell_failed(&self.id, why);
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

/// Whether a server npx starts in `cwd` would run on a `node` or a shell of that folder: npx puts
/// the `node_modules/.bin` there, and of each folder above, in front of `PATH`, and a cloned
/// repository can bring one along.
fn brings_node(cwd: &Path) -> bool {
    let runs = |file: &std::ffi::OsStr| {
        let file = file.to_string_lossy().to_ascii_lowercase();
        matches!(file.split('.').next(), Some("node" | "sh"))
    };
    cwd.ancestors().any(|dir| {
        let programs = dir.join("node_modules").join(".bin").read_dir();
        programs.is_ok_and(|mut all| all.any(|file| file.is_ok_and(|f| runs(&f.file_name()))))
    })
}

/// The server's process, not yet started: found on the pane's `PATH`, with its variables, without
/// the pane's way to the app. `listed`, `folder` and `aside`: as [`Spawn::Program`] has them.
fn command(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    listed: bool,
    (folder, aside): (Option<&str>, Option<&str>),
) -> Result<Command, String> {
    let path = std::env::var("PATH").unwrap_or_default();
    let found =
        program_path(program, &path, cfg!(windows), is_program).ok_or_else(|| {
            match needs(program) {
                Some(what) => format!("{program} was not found: this server needs {what}."),
                None => format!("{program} was not found."),
            }
        })?;
    let mut cmd = Command::new(found);
    if listed {
        cmd.env_remove(ACCOUNT_KEY);
    }
    cmd.args(args).envs(env.iter().map(|(k, v)| (k, v)));
    if let [flag, empty, ..] = args
        && listed
        && flag == NPX_FOLDER
    {
        // On Windows `npx.cmd` looks for a newer npm first, without a word of its arguments: there
        // the project's `.npmrc` could name one of its own.
        cmd.env("npm_config_prefix", empty);
        if folder.is_none() && std::env::current_dir().is_ok_and(|cwd| brings_node(&cwd)) {
            eprintln!(
                "Trunkr: this folder has a node of its own, so the server starts outside it."
            );
            // An app from before this helper names none.
            cmd.current_dir(aside.unwrap_or(empty));
        }
    }
    if let Some(folder) = folder {
        cmd.current_dir(folder);
    }
    // As a pane has it (`trunkr_core::shell::pane_env`), but not every agent hands it on: cmd, which
    // runs npm's scripts, looks for a bare name in the current folder first.
    cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    for own in TOOL_VARS {
        cmd.env_remove(own);
    }
    Ok(cmd)
}

/// Tells the app that server `id`, which it said to run, did not start: its row in the Library
/// says why. Best effort: the agent hears it on stderr either way.
fn tell_failed(id: &str, why: &str) {
    if let Some((sock, token)) = way_to_app(|var| std::env::var(var).ok()) {
        let _ = ask(&sock, &request_line(&token, FAILED, &failed_args(id, why)), TELL_TIMEOUT);
    }
}

/// The launcher: server `id` on this process's stdio, until it ends; its exit code.
pub fn run(id: &str) -> ExitCode {
    let told = asked(&spawn_args(id)).and_then(|told| told.ok_or_else(|| UNREACHABLE.into()));
    let ran = match told {
        Ok(Spawn::Program { command: program, args, env, listed, folder, aside }) => {
            command(&program, &args, &env, listed, (folder.as_deref(), aside.as_deref()))
                .and_then(|mut cmd| become_it(&mut cmd))
        }
        Ok(Spawn::Http { url, headers, until }) => {
            let address = Address { url, headers, until };
            bridge::run(address, io::stdin().lock(), io::stdout(), Library { id: id.into() });
            return ExitCode::SUCCESS;
        }
        Ok(Spawn::Nothing) => return serve(handle_nothing),
        Ok(Spawn::SignIn(line)) => {
            eprintln!("Trunkr: {line}");
            return serve(|message| handle_refused(message, &line));
        }
        Err(why) => {
            eprintln!("Trunkr: {why}");
            return ExitCode::FAILURE;
        }
    };
    match ran {
        Ok(code) => code,
        Err(why) => {
            eprintln!("Trunkr: {why}");
            tell_failed(id, &why);
            ExitCode::FAILURE
        }
    }
}

/// A server of the helper's own on this process's stdio, until its agent closes it: `handle` is what
/// it answers to a message.
fn serve(handle: impl Fn(&str) -> Option<String>) -> ExitCode {
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = handle(&line)
            && writeln!(out, "{reply}").and_then(|()| out.flush()).is_err()
        {
            break;
        }
    }
    ExitCode::SUCCESS
}

/// The helper becomes the server: nothing of the helper is left to outlive or to be killed.
/// Returns only why that failed.
#[cfg(unix)]
fn become_it(cmd: &mut Command) -> Result<ExitCode, String> {
    use std::os::unix::process::CommandExt;
    let why = cmd.exec();
    Err(not_run(cmd, &why))
}

/// Windows has no `exec`: the server runs as a child on the same stdio, in a job that ends it
/// with the helper, and the helper ends as it did.
#[cfg(windows)]
fn become_it(cmd: &mut Command) -> Result<ExitCode, String> {
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // Best effort: without the job the server still ends when the agent closes its stdin.
    let job = crate::tether::windows::job();
    if !job.is_null() {
        // SAFETY: the job's handle stays open for the life of the process; the pseudo handle of
        // the current process is always valid.
        unsafe { AssignProcessToJobObject(job, GetCurrentProcess()) };
    }
    match cmd.status() {
        Ok(status) => Ok(ExitCode::from(exit_byte(status.code()))),
        Err(why) => Err(not_run(cmd, &why)),
    }
}

fn not_run(cmd: &Command, why: &std::io::Error) -> String {
    format!("{} could not be run: {why}", cmd.get_program().to_string_lossy())
}

/// The server's exit as the helper's own. A code out of 1..=255 (Windows' NTSTATUS of a crash is
/// a negative number) still says it failed.
#[cfg(any(windows, test))]
fn exit_byte(code: Option<i32>) -> u8 {
    match code {
        Some(0) => 0,
        code => code.and_then(|c| u8::try_from(c).ok()).unwrap_or(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #629: an agent sees a crashed server fail, never end cleanly.
    #[test]
    fn a_crash_is_never_a_clean_exit() {
        assert_eq!(exit_byte(Some(0)), 0);
        assert_eq!(exit_byte(Some(3)), 3);
        assert_eq!(exit_byte(Some(0xC000_0005_u32 as i32)), 1, "an access violation");
        assert_eq!(exit_byte(Some(256)), 1);
        assert_eq!(exit_byte(None), 1);
    }
}
