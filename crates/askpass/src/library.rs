//! A library server's launcher (#629, flag `MCP_LIBRARY`): an agent in a Trunkr pane starts
//! the helper as `trunkr-askpass --mcp-run <id>` where its config names a server of the MCP
//! library ([`trunkr_core::mcp_library`]). The helper asks the app, on the tools' pipe and with
//! the pane's token, what that server runs, and becomes it: the server's program on the helper's
//! own stdin, stdout and stderr, with the keys the app opened in its environment. So no agent's
//! config holds a command or a key, and the app decides at every start; a caller outside the pane
//! gets nothing (#503).
//!
//! An agent that reads its servers from a file of its own (Codex, Gemini CLI) starts the helper
//! wherever it runs. For a server that is not for the pane's project, switched off or removed, and
//! outside a pane, the helper is a server without tools ([`Spawn::Nothing`]): no error at each
//! start of the agent, and no tool of that server.
//!
//! Rules:
//! - stdout is the server's alone: MCP is spoken there. What the helper has to say (a key cannot
//!   be read, its runner is not installed) is one line on stderr, where an agent shows it.
//! - The server never gets the pane's way to the app (the helper, the pipe, the token), by today's
//!   names or the former ones: it is a program of someone else's.
//! - The server ends with the helper. Off Windows the helper becomes it (`exec`). On Windows it
//!   sits in a job that ends the server (and what it started) when the helper goes, however.

use std::io::{self, BufRead as _, Write as _};
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Duration;

use trunkr_core::agent_tools::{
    TOOL_VARS, UNREACHABLE, handle_nothing, parse_reply, request_line, way_to_app,
};
use trunkr_core::mcp_library::{
    FAILED, SPAWN, Spawn, failed_args, needs, parse_spawn, program_path, spawn_args,
};

use crate::net::ask;

/// How long the app may take to say what the server runs: it only reads its settings.
const ASK_TIMEOUT: Duration = Duration::from_secs(20);
/// How long it may take to hear that one did not start.
const TELL_TIMEOUT: Duration = Duration::from_secs(5);

/// What the app says server `id` runs, or the line that says why it does not start.
fn asked(id: &str) -> Result<Spawn, String> {
    // Outside a pane.
    let Some((sock, token)) = way_to_app(|var| std::env::var(var).ok()) else {
        return Ok(Spawn::Nothing);
    };
    let reply = ask(&sock, &request_line(&token, SPAWN, &spawn_args(id)), ASK_TIMEOUT);
    let told = reply.and_then(|r| parse_reply(&r)).ok_or(UNREACHABLE)?;
    if told.is_error {
        return Err(told.text);
    }
    parse_spawn(&told.text).ok_or_else(|| UNREACHABLE.into())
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

/// The server's process, not yet started: found on the pane's `PATH`, with its variables, without
/// the pane's way to the app.
fn command(program: &str, args: &[String], env: &[(String, String)]) -> Result<Command, String> {
    let path = std::env::var("PATH").unwrap_or_default();
    let found =
        program_path(program, &path, cfg!(windows), is_program).ok_or_else(|| {
            match needs(program) {
                Some(what) => format!("{program} was not found: this server needs {what}."),
                None => format!("{program} was not found."),
            }
        })?;
    let mut cmd = Command::new(found);
    cmd.args(args).envs(env.iter().map(|(k, v)| (k, v)));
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
    let (program, args, env) = match asked(id) {
        Ok(Spawn::Program { command, args, env }) => (command, args, env),
        Ok(Spawn::Nothing) => return serve_nothing(),
        Err(why) => {
            eprintln!("Trunkr: {why}");
            return ExitCode::FAILURE;
        }
    };
    match command(&program, &args, &env).and_then(|mut cmd| become_it(&mut cmd)) {
        Ok(code) => code,
        Err(why) => {
            eprintln!("Trunkr: {why}");
            tell_failed(id, &why);
            ExitCode::FAILURE
        }
    }
}

/// A server without tools on this process's stdio, until its agent closes it.
fn serve_nothing() -> ExitCode {
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = handle_nothing(&line)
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
