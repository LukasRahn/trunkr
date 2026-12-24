//! A library server's launcher (#629, flag `MCP_LIBRARY`): an agent in a Manifold pane starts
//! the helper as `manifold-askpass --mcp-run <id>` where its config names a server of the MCP
//! library ([`manifold_core::mcp_library`]). The helper asks the app, on the tools' pipe and with
//! the pane's token, what that server runs, and becomes it: the server's program on the helper's
//! own stdin, stdout and stderr, with the keys the app opened in its environment. So no agent's
//! config holds a command or a key, and the app decides at every start (a server removed or
//! switched off starts no more; a caller outside the pane gets nothing, #503).
//!
//! Rules:
//! - stdout is the server's alone: MCP is spoken there. What the helper has to say (the server
//!   is gone, its runner is not installed) is one line on stderr, where an agent shows it.
//! - The server never gets the pane's way to the app (the helper, the pipe, the token): it is a
//!   program of someone else's.
//! - The server ends with the helper. Off Windows the helper becomes it (`exec`). On Windows it
//!   sits in a job that ends the server (and what it started) when the helper goes, however.

use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Duration;

use manifold_core::agent_tools::{
    HELPER_VAR, SOCK_VAR, TOKEN_VAR, UNREACHABLE, parse_reply, request_line,
};
use manifold_core::mcp_library::{SPAWN, Spawn, needs, parse_spawn, program_path, spawn_args};

use crate::net::ask;

/// How long the app may take to say what the server runs: it only reads its settings.
const ASK_TIMEOUT: Duration = Duration::from_secs(20);

/// What the app says server `id` runs, or the line that says why it does not start.
fn asked(id: &str) -> Result<Spawn, String> {
    let var = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
    let (Some(sock), Some(token)) = (var(SOCK_VAR), var(TOKEN_VAR)) else {
        return Err(UNREACHABLE.into());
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
fn command(spawn: &Spawn) -> Result<Command, String> {
    let path = std::env::var("PATH").unwrap_or_default();
    let program = program_path(&spawn.command, &path, cfg!(windows), is_program).ok_or_else(
        || match needs(&spawn.command) {
            Some(what) => format!("{} was not found: this server needs {what}.", spawn.command),
            None => format!("{} was not found.", spawn.command),
        },
    )?;
    let mut cmd = Command::new(program);
    cmd.args(&spawn.args).envs(spawn.env.iter().map(|(k, v)| (k, v)));
    for own in [HELPER_VAR, SOCK_VAR, TOKEN_VAR] {
        cmd.env_remove(own);
    }
    Ok(cmd)
}

/// The launcher: server `id` on this process's stdio, until it ends; its exit code.
pub fn run(id: &str) -> ExitCode {
    let mut cmd = match asked(id).and_then(|spawn| command(&spawn)) {
        Ok(cmd) => cmd,
        Err(why) => {
            eprintln!("Manifold: {why}");
            return ExitCode::FAILURE;
        }
    };
    become_it(&mut cmd)
}

/// The helper becomes the server: nothing of the helper is left to outlive or to be killed.
#[cfg(unix)]
fn become_it(cmd: &mut Command) -> ExitCode {
    use std::os::unix::process::CommandExt;
    // Only returns when it failed.
    let failed = cmd.exec();
    eprintln!("Manifold: the server did not start: {failed}");
    ExitCode::FAILURE
}

/// Windows has no `exec`: the server runs as a child on the same stdio, in a job that ends it
/// with the helper, and the helper ends as it did.
#[cfg(windows)]
fn become_it(cmd: &mut Command) -> ExitCode {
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
        Ok(status) => ExitCode::from(exit_byte(status.code())),
        Err(e) => {
            eprintln!("Manifold: the server did not start: {e}");
            ExitCode::FAILURE
        }
    }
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
