//! Trunkr's `SSH_ASKPASS` helper (#20). ssh runs it for EVERY prompt
//! (`SSH_ASKPASS_REQUIRE=force`), with the prompt as its one argument and `SSH_ASKPASS_PROMPT` as a
//! hint (`confirm` for a yes/no, `none` for a notification).
//!
//! Deliberately DUMB: it asks the app's broker (`names::ASKPASS_SOCK_VAR`, `names::ASKPASS_TOKEN_VAR`)
//! what to do, then prints the secret it is given, or RELAYS the prompt to the terminal ssh runs in
//! and prints what the user types there. Which prompt is the password is never decided here. Any
//! failure to reach the broker is a relay, by the broker's own rule.
//!
//! stdout carries the answer and NOTHING else: ssh reads it as the reply. No logging anywhere.
//!
//! Its second job is the SSH exit relay (`trunkr_askpass::relay`): run as
//! `--ssh-relay <capture> <ssh> <args…>`, it runs ssh and copies ssh's stderr into the pane and
//! the capture. ssh never runs it with more than one argument, so the two never meet.
//!
//! Its third job is the agent tools' MCP server (`trunkr_askpass::tools`, flag `AGENT_TOOLS`):
//! Claude Code runs it as `--mcp stdio` in a Trunkr pane. Two arguments, so ssh never starts it.
//!
//! Its fourth job is a library server's launcher (`trunkr_askpass::library`, flag
//! `MCP_LIBRARY`): an agent runs it as `--mcp-run <id>` and it becomes that server of the MCP
//! library, once the app has said what it runs. Two arguments again.
//!
//! Its fifth job is Claude Code's hook (`trunkr_askpass::pulse`): run as `--pulse <event>` at every
//! event of a session, it tells the pane what the agent does. That is a copy of this program in
//! Claude Code's folder, under the hook's own name.

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;
use trunkr_core::names;

use serde_json::json;
use trunkr_askpass::net::ask;
use trunkr_askpass::parse_reply;
use trunkr_askpass::relay::{self, RELAY_ARG};
use trunkr_core::agent_tools::{ABOUT_ARGS, SERVER_ARGS};
use trunkr_core::askpass::{Reply, relay_reply};
use trunkr_core::flags::Flags;
use trunkr_core::mcp_library::RUN_ARG;
use zeroize::Zeroizing;

/// How long the broker may take: its wait for `ssh -G`, or for the user's answer to a question
/// the app asks in a dialog (an SFTP connection has no terminal). A server's own LoginGraceTime
/// (two minutes by default) ends a login that waits longer anyway.
const BROKER_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// A notification stays until ssh ends it; this long at most if ssh died first.
const NOTIFY_MAX: Duration = Duration::from_secs(10 * 60);

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    // First: it runs at every tool call, and its copy never does anything else.
    if trunkr_askpass::pulse::run_if_called(&args) {
        return ExitCode::SUCCESS;
    }
    if let [_, mode, how] = args.as_slice()
        && Flags::this_build().agent_tools
        && mode.as_os_str() == SERVER_ARGS[0]
        && how.as_os_str() == SERVER_ARGS[1]
    {
        return trunkr_askpass::tools::serve_stdio();
    }
    if let [_, mode, how] = args.as_slice()
        && trunkr_core::agent_tools::about_on()
        && mode.as_os_str() == ABOUT_ARGS[0]
        && how.as_os_str() == ABOUT_ARGS[1]
    {
        return trunkr_askpass::tools::serve_about();
    }
    if let [_, mode, id] = args.as_slice()
        && Flags::this_build().mcp_library
        && mode.as_os_str() == RUN_ARG
    {
        return trunkr_askpass::library::run(&id.to_string_lossy());
    }
    if let [_, mode, capture, ssh, rest @ ..] = args.as_slice()
        && mode.as_os_str() == RELAY_ARG
    {
        relay::run(capture.into(), ssh.clone(), rest.to_vec());
    }
    let prompt = args.get(1).map(|p| p.to_string_lossy().into_owned());
    let prompt = prompt.unwrap_or_default();
    let hint = std::env::var("SSH_ASKPASS_PROMPT").unwrap_or_default();
    let reply = ask_broker(&prompt, &hint).unwrap_or_else(|| relay_reply(&prompt, &hint));
    match reply {
        Reply::Answer(secret) => answer(&Zeroizing::new(secret)),
        Reply::Notify => {
            term::show(&prompt);
            std::thread::sleep(NOTIFY_MAX);
            ExitCode::SUCCESS
        }
        Reply::Relay { echo } => match term::relay(&prompt, echo) {
            Some(typed) => answer(&typed),
            None => ExitCode::FAILURE,
        },
        Reply::Cancel => ExitCode::FAILURE,
    }
}

fn ask_broker(prompt: &str, hint: &str) -> Option<Reply> {
    let now = (names::ASKPASS_SOCK_VAR, names::ASKPASS_TOKEN_VAR);
    let former = (names::OLD_ASKPASS_SOCK_VAR, names::OLD_ASKPASS_TOKEN_VAR);
    let (sock, token) = names::first_pair([now, former], |var| std::env::var(var).ok())?;
    let line = json!({"token": token, "prompt": prompt, "hint": hint}).to_string();
    parse_reply(&ask(&sock, &line, BROKER_TIMEOUT)?)
}

/// The answer for ssh, the one line on stdout.
fn answer(text: &str) -> ExitCode {
    let mut line = Zeroizing::new(String::with_capacity(text.len() + 1));
    line.push_str(text);
    line.push('\n');
    let mut out = std::io::stdout().lock();
    match out.write_all(line.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// The console ssh runs in: `CONIN$` / `CONOUT$`, never stdin/stdout (stdout is ssh's pipe).
#[cfg(windows)]
mod term {
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, GetConsoleMode, ReadConsoleW, SetConsoleCtrlHandler, SetConsoleMode,
        WriteConsoleW,
    };
    use zeroize::Zeroizing;

    struct Console(HANDLE);

    impl Drop for Console {
        fn drop(&mut self) {
            // SAFETY: opened by `open`, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn open(name: &str) -> Option<Console> {
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: NUL-terminated name; no security attributes, no template.
        let h = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        (h != INVALID_HANDLE_VALUE).then_some(Console(h))
    }

    fn write(out: &Console, text: &str) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut written = 0;
        // SAFETY: `wide` is valid for its length.
        unsafe {
            WriteConsoleW(out.0, wide.as_ptr().cast(), wide.len() as u32, &mut written, null())
        };
    }

    // What Ctrl+C must put back while echo is off.
    static HIDDEN: AtomicBool = AtomicBool::new(false);
    static INPUT: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());
    static SAVED: AtomicU32 = AtomicU32::new(0);

    unsafe extern "system" fn restore(_: u32) -> i32 {
        if HIDDEN.load(Ordering::SeqCst) {
            // SAFETY: the input handle is open while HIDDEN is set.
            unsafe { SetConsoleMode(INPUT.load(Ordering::SeqCst), SAVED.load(Ordering::SeqCst)) };
        }
        0 // and on to the default: the process ends
    }

    /// A notification (a FIDO key's "Confirm user presence"): shown, nothing read, the console
    /// mode left alone.
    pub fn show(prompt: &str) {
        if let Some(out) = open("CONOUT$") {
            write(&out, &format!("{prompt}\r\n"));
        }
    }

    /// `prompt` in the console and the line typed after it, hidden unless `echo`; `None` without
    /// a console, when the input ends, or when the echo cannot be turned off (a secret is never
    /// read visibly). The console mode is restored on every way out.
    pub fn relay(prompt: &str, echo: bool) -> Option<Zeroizing<String>> {
        let input = open("CONIN$")?;
        let out = open("CONOUT$")?;
        let mut saved = 0;
        // SAFETY: an open console input handle.
        let known = unsafe { GetConsoleMode(input.0, &mut saved) } != 0;
        if !echo && !known {
            return None;
        }
        let hide = !echo;
        if hide {
            INPUT.store(input.0, Ordering::SeqCst);
            SAVED.store(saved, Ordering::SeqCst);
            HIDDEN.store(true, Ordering::SeqCst);
            // SAFETY: `restore` is a valid handler for the whole process lifetime.
            let hidden = unsafe {
                SetConsoleCtrlHandler(Some(restore), 1);
                SetConsoleMode(input.0, saved & !ENABLE_ECHO_INPUT)
            };
            if hidden == 0 {
                HIDDEN.store(false, Ordering::SeqCst);
                return None;
            }
        }
        write(&out, prompt);
        let mut typed: Zeroizing<Vec<u16>> = Zeroizing::new(Vec::new());
        let mut buf = Zeroizing::new([0u16; 256]);
        let mut ended = false;
        while !ended {
            let mut n = 0;
            // SAFETY: `buf` is valid for its length.
            let ok = unsafe {
                ReadConsoleW(input.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n, null())
            };
            if ok == 0 || n == 0 {
                break;
            }
            for &c in &buf[..n as usize] {
                if c == u16::from(b'\r') || c == u16::from(b'\n') {
                    ended = true;
                    break;
                }
                typed.push(c);
            }
        }
        if hide {
            // SAFETY: the input handle is still open.
            unsafe { SetConsoleMode(input.0, saved) };
            HIDDEN.store(false, Ordering::SeqCst);
            write(&out, "\r\n");
        }
        ended.then(|| Zeroizing::new(String::from_utf16_lossy(&typed)))
    }
}

/// The terminal ssh runs in: `/dev/tty`, never stdin/stdout (stdout is ssh's pipe).
#[cfg(unix)]
mod term {
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use zeroize::Zeroizing;

    static HIDDEN: AtomicBool = AtomicBool::new(false);
    static FD: AtomicI32 = AtomicI32::new(-1);
    static SAVED: OnceLock<libc::termios> = OnceLock::new();

    extern "C" fn restore(_: libc::c_int) {
        if HIDDEN.load(Ordering::SeqCst)
            && let Some(saved) = SAVED.get()
        {
            // SAFETY: async-signal-safe calls on a descriptor that is open while HIDDEN is set.
            unsafe { libc::tcsetattr(FD.load(Ordering::SeqCst), libc::TCSANOW, saved) };
        }
        // SAFETY: async-signal-safe.
        unsafe { libc::_exit(1) };
    }

    fn tty() -> Option<File> {
        OpenOptions::new().read(true).write(true).open("/dev/tty").ok()
    }

    pub fn show(prompt: &str) {
        if let Some(mut tty) = tty() {
            let _ = write!(tty, "{prompt}\r\n");
        }
    }

    /// `prompt` on the tty and the line typed after it, hidden unless `echo`; `None` without a
    /// tty, when the input ends, or when the echo cannot be turned off (a secret is never read
    /// visibly). The terminal is restored on every way out, signals that stop or end it included.
    pub fn relay(prompt: &str, echo: bool) -> Option<Zeroizing<String>> {
        let mut tty = tty()?;
        let fd = tty.as_raw_fd();
        // SAFETY: an all-zero termios is valid storage for tcgetattr.
        let mut saved: libc::termios = unsafe { std::mem::zeroed() };
        let hide = !echo;
        // SAFETY: `fd` is the open tty.
        if hide && unsafe { libc::tcgetattr(fd, &mut saved) } != 0 {
            return None;
        }
        if hide {
            let _ = SAVED.set(saved);
            FD.store(fd, Ordering::SeqCst);
            HIDDEN.store(true, Ordering::SeqCst);
            let mut quiet = saved;
            quiet.c_lflag &= !libc::ECHO;
            // SAFETY: `restore` only makes async-signal-safe calls; `fd` is open.
            let hidden = unsafe {
                for sig in [
                    libc::SIGINT,
                    libc::SIGTERM,
                    libc::SIGHUP,
                    libc::SIGQUIT,
                    libc::SIGTSTP,
                    libc::SIGTTIN,
                    libc::SIGTTOU,
                ] {
                    let handler: extern "C" fn(libc::c_int) = restore;
                    libc::signal(sig, handler as libc::sighandler_t);
                }
                libc::tcsetattr(fd, libc::TCSANOW, &quiet)
            };
            if hidden != 0 {
                HIDDEN.store(false, Ordering::SeqCst);
                return None;
            }
        }
        let _ = tty.write_all(prompt.as_bytes());
        let mut typed = Zeroizing::new(Vec::new());
        let mut byte = [0u8; 1];
        let ended = loop {
            match tty.read(&mut byte) {
                Ok(1) if byte[0] == b'\n' || byte[0] == b'\r' => break true,
                Ok(1) => typed.push(byte[0]),
                _ => break false,
            }
        };
        if hide {
            // SAFETY: `fd` is still open.
            unsafe { libc::tcsetattr(fd, libc::TCSANOW, &saved) };
            HIDDEN.store(false, Ordering::SeqCst);
            let _ = tty.write_all(b"\r\n");
        }
        ended.then(|| Zeroizing::new(String::from_utf8_lossy(&typed).into_owned()))
    }
}
