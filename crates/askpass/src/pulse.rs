//! Claude Code's hook as a program: the helper's `--pulse <event>`. [`trunkr_pulse::hook`] decides
//! what it says; here are its input and output, and the worker that asks for the plan's usage.
//!
//! Claude Code runs it at every tool call and waits for it: whatever goes wrong, it prints one JSON
//! object, writes nothing to stderr and exits with 0.

use std::ffi::OsString;
use std::io::{self, IsTerminal, Read, Write};
use std::panic::{self, catch_unwind};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use trunkr_core::clock::epoch_now_ms;
use trunkr_core::names;
use trunkr_pulse::hook::{Hook, SILENT, USAGE_HEADERS, USAGE_URL};
use trunkr_pulse::hooks::{PULSE_ARG, USAGE_ARG, is_hook};

use crate::run_bounded;

/// How long the usage endpoint may be silent, and how long the worker lives at most.
const SILENCE: Duration = Duration::from_secs(5);
const WORKER: Duration = Duration::from_secs(8);
/// A longer answer is none.
const MAX_ANSWER: usize = 100_000;
/// How long a new copy may take to answer: a virus scanner looks at it first.
const FIRST_RUN: Duration = Duration::from_secs(20);

/// Does the hook's work if this process was started for it, and says so. By its argument, or as the
/// copy in Claude Code's folder, which is nothing else: a Claude Code before 2.1.139 starts that one
/// without arguments, and any other job of the helper's would wait for a user there.
pub fn run_if_called(args: &[OsString]) -> bool {
    let word = match args {
        [_, mode, word] if mode == PULSE_ARG => Some(word.to_string_lossy()),
        _ if std::env::current_exe().is_ok_and(|exe| is_hook(&exe)) => None,
        _ => return false,
    };
    panic::set_hook(Box::new(|_| {}));
    if word.as_deref() == Some(USAGE_ARG) {
        // So long at most, whatever the network does.
        let cap = thread::Builder::new().spawn(|| {
            thread::sleep(WORKER);
            std::process::exit(0);
        });
        if cap.is_ok() {
            let _ = catch_unwind(|| Hook::here().refresh_usage(epoch_now_ms, ask_usage));
        }
        return true;
    }
    let said =
        catch_unwind(|| Hook::here().answer(word.as_deref(), payload, epoch_now_ms, start_worker));
    let said = said.as_deref().unwrap_or(SILENT);
    let mut out = io::stdout().lock();
    let _ = out.write_all(said.as_bytes()).and_then(|()| out.flush());
    true
}

/// The event's payload. A terminal has none to give, and would never end.
fn payload() -> String {
    let mut stdin = io::stdin().lock();
    let mut bytes = Vec::new();
    if !stdin.is_terminal() {
        let _ = stdin.read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Starts the worker apart from this process. Nobody waits for it: it has nothing of the hook's open,
/// whose output Claude Code reads to its end, and is in no folder of the user's.
fn start_worker() {
    let Ok(program) = std::env::current_exe() else { return };
    let mut cmd = Command::new(&program);
    cmd.args([PULSE_ARG, USAGE_ARG]).stdin(Stdio::null()).stdout(Stdio::null());
    cmd.stderr(Stdio::null());
    if let Some(folder) = program.parent() {
        cmd.current_dir(folder);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        use windows_sys::Win32::System::Console::{
            GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
        // A child gets every handle that may be inherited, and these came that way.
        for std in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: a flag of this process's own handle; one that is none is refused.
            unsafe { SetHandleInformation(GetStdHandle(std), HANDLE_FLAG_INHERIT, 0) };
        }
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: between fork and exec only async-signal-safe calls (setsid, fcntl).
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                for fd in 3..16 {
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                }
                Ok(())
            });
        }
    }
    let _ = cmd.spawn();
}

/// Asks for the usage of the account that `token` signs in.
fn ask_usage(token: &str) -> Option<String> {
    ask(USAGE_URL, token)
}

/// The text `url` answers with, where it answers at all. Over the system's certificates and the
/// proxy of the environment, as Claude Code itself.
fn ask(url: &str, token: &str) -> Option<String> {
    let tls =
        ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            // The login goes to this address and to no other.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_resolve(Some(SILENCE))
            .timeout_connect(Some(SILENCE))
            .timeout_recv_response(Some(SILENCE))
            .timeout_global(Some(WORKER))
            .build(),
    );
    let mut request = agent.get(url).header("authorization", format!("Bearer {token}"));
    for (name, value) in USAGE_HEADERS {
        request = request.header(name, value);
    }
    let response = request.call().ok().filter(|response| response.status() == 200)?;
    let mut answer = String::new();
    let mut body = response.into_body().into_reader().take(MAX_ANSWER as u64 + 1);
    body.read_to_string(&mut answer).ok()?;
    (answer.len() <= MAX_ANSWER).then_some(answer)
}

/// Whether `program` runs here and answers as the hook does: outside a pane, that it has nothing to
/// say. A start alone does not tell: macOS runs a file it cannot run as a script instead.
pub fn runs(program: &Path) -> io::Result<()> {
    let until = Instant::now() + FIRST_RUN;
    // Again for a moment: a scanner may still hold a file that was just written, and on Linux another
    // program the app starts just then.
    for _ in 0..4 {
        let mut cmd = Command::new(program);
        cmd.args([PULSE_ARG, "start"]);
        cmd.env_remove(names::PANE_ID_VAR).env_remove(names::OLD_PANE_ID_VAR);
        let left = until.saturating_duration_since(Instant::now());
        if let Some((status, said, _)) = run_bounded(&mut cmd, left, 1024)
            && status.success()
            && said == SILENT.as_bytes()
        {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(200));
    }
    Err(io::Error::other(format!("{} does not answer as the hook", program.display())))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::{MAX_ANSWER, ask};

    /// Answers one request with `answer` and gives back the request's head.
    fn asked(answer: String) -> (Option<String>, Vec<String>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api/oauth/usage?cedar_ember=1", server.local_addr().unwrap());
        let served = thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let lines = BufReader::new(stream.try_clone().unwrap()).lines().map(Result::unwrap);
            let head: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
            let _ = stream.write_all(answer.as_bytes());
            head
        });
        (ask(&url, "a-login"), served.join().unwrap())
    }

    fn with(status: &str, more: &str, body: &str) -> String {
        format!("HTTP/1.1 {status}\r\n{more}content-length: {}\r\n\r\n{body}", body.len())
    }

    #[test]
    fn the_worker_asks_as_the_endpoint_expects_it() {
        let (answer, mut head) = asked(with("200 OK", "", r#"{"five_hour":null}"#));
        assert_eq!(answer.as_deref(), Some(r#"{"five_hour":null}"#));
        assert_eq!(head.remove(0), "GET /api/oauth/usage?cedar_ember=1 HTTP/1.1");
        let sent = [
            "accept: application/json",
            "anthropic-beta: oauth-2025-04-20",
            "anthropic-version: 2023-06-01",
            "authorization: Bearer a-login",
            "user-agent: trunkr-pulse",
        ];
        for line in sent {
            assert!(head.iter().any(|h| h.eq_ignore_ascii_case(line)), "{line} in {head:?}");
        }
    }

    /// The login goes nowhere else, and only a whole answer counts.
    #[test]
    fn any_other_answer_is_none() {
        let elsewhere = "location: http://127.0.0.1:9/\r\n";
        assert_eq!(asked(with("302 Found", elsewhere, "")).0, None);
        assert_eq!(asked(with("401 Unauthorized", "", "{}")).0, None);
        assert_eq!(asked(with("200 OK", "", &"x".repeat(MAX_ANSWER + 1))).0, None);
        assert_eq!(asked("HTTP/1.1 200 OK\r\ncontent-length: 50\r\n\r\n{}".into()).0, None);
    }
}
