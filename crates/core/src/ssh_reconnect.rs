//! What a keep-alive SSH pane does when its ssh ends: try again after a backoff, or stop and wait
//! for the Reconnect button. Pure: the caller passes the exit code, why ssh ended ([`Evidence`])
//! and how long the connection stood.
//!
//! Two ceilings bound it (#515): failed attempts since the last connection that stood a minute,
//! and reconnects of any kind since the last one that stood half an hour. Without the second a
//! host that drops every 90 s was reconnected all night, each time with the stored password.
//!
//! The evidence is ssh's own stderr when the SSH exit relay (#850) captured it, mapped onto
//! [`ExitReason`] here, else the screen's last line.

/// Failed attempts in a row before it gives up.
pub const MAX_ATTEMPTS: u32 = 10;
/// A connection that stood this long resets the attempts.
pub const STABLE_MS: u64 = 60_000;
/// A connection that stood this long resets the reconnects.
pub const HEALTHY_MS: u64 = 30 * 60_000;
/// Reconnects since the last healthy connection before it stops: the host keeps dropping it.
pub const MAX_RECONNECTS: u32 = 30;
/// Every this many reconnects the backoff climbs a rung, however stable each one looked.
const FLAP_RUNG_EVERY: u32 = 10;
const DELAYS_S: [u64; 5] = [2, 4, 8, 16, 30];

/// The two counters (`SshReconnectState`). `Default` is a fresh ladder, which a Reconnect click
/// also starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reconnect {
    pub attempts: u32,
    pub reconnects: u32,
}

/// Why it stopped trying (`SshReconnectManualReason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// Exit code 0: the user ended it.
    CleanExit,
    /// ssh said the login failed: trying again would only fail again (or lock the account).
    Auth,
    GaveUp,
    Flapping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Connect again in `delay_s`; the overlay shows `attempt` of `max`.
    Retry {
        delay_s: u64,
        attempt: u32,
        max: u32,
        state: Reconnect,
    },
    Manual(Stopped),
}

/// Why ssh ended, from its own stderr (`SshExitReason`). A fixed vocabulary: the text itself
/// names hosts, users, key paths and fingerprints, and goes nowhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitReason {
    /// `Permission denied (publickey,password).`: every method was rejected.
    Auth,
    /// `Host key verification failed.` (a changed key, or the user answered no).
    HostKey,
    /// The server's MaxAuthTries disconnect.
    TooManyAuth,
    /// The TCP connect or the banner exchange timed out.
    Timeout,
    Refused,
    /// `Could not resolve hostname`.
    Unresolved,
    /// No route, or the network is unreachable.
    Unreachable,
    Reset,
    BrokenPipe,
    /// `Timeout, server … not responding.` (ServerAliveCountMax reached).
    ServerUnresponsive,
    ClosedByRemote,
    /// `Connection to X closed.`: the session ended normally.
    Closed,
}

impl ExitReason {
    /// Retrying cannot help, and with a stored password must not be tried again.
    pub fn is_auth(self) -> bool {
        matches!(self, ExitReason::Auth | ExitReason::HostKey | ExitReason::TooManyAuth)
    }

    /// What the user reads; ssh's own line is for the tooltip.
    pub fn text(self) -> &'static str {
        match self {
            ExitReason::Auth | ExitReason::TooManyAuth => "Login failed",
            ExitReason::HostKey => "Server not verified",
            ExitReason::Timeout
            | ExitReason::Refused
            | ExitReason::Unresolved
            | ExitReason::Unreachable => "Not reachable",
            ExitReason::Reset
            | ExitReason::BrokenPipe
            | ExitReason::ServerUnresponsive
            | ExitReason::ClosedByRemote => "Connection lost",
            ExitReason::Closed => "Connection ended",
        }
    }
}

/// Why there is no connection, in a few words: ssh's `line` in the user's, any other without the host
/// in front.
pub fn in_words(line: &str) -> &str {
    if let Some(why) = exit_reason_from_log(line) {
        return why.text();
    }
    line.rsplit(": ").next().unwrap_or(line).trim_end_matches('.')
}

/// What the ladder decides on, and where it came from (`SshExitEvidence`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence<'a> {
    /// ssh's own stderr, from the relay's capture; `None`: nothing in it says why.
    Log(Option<ExitReason>),
    /// The screen's last line (where ssh prints why), when ssh ran without the relay or its
    /// capture was empty or unreadable.
    Screen(Option<&'a str>),
}

/// How many trailing lines of a capture are looked at.
const MAX_LINES: usize = 400;

/// One ssh session's captured stderr mapped onto the vocabulary (`sshExitReasonFromLog`); `None`:
/// nothing in it looks like ssh saying why it ended. Only ssh's own message shapes count, matched
/// against the whole line: a remote `cat: /etc/shadow: Permission denied` is not ssh's.
///
/// An auth-class line anywhere decides, since it ends the ssh that printed it: a ProxyJump hop's
/// is followed by the outer ssh's generic close. Otherwise the last ending line decides, except
/// the clean `Connection to X closed.`, which ssh also prints right after the specific one.
pub fn exit_reason_from_log(log: &str) -> Option<ExitReason> {
    let lines: Vec<&str> =
        log.split(['\r', '\n']).map(str::trim).filter(|l| !l.is_empty()).collect();
    let (mut end, mut closed) = (None, false);
    for line in lines.iter().rev().take(MAX_LINES) {
        if let Some(auth) = auth_shape(line) {
            return Some(auth);
        }
        if end.is_none() {
            match end_shape(line) {
                Some(ExitReason::Closed) => closed = true,
                hit => end = hit,
            }
        }
    }
    end.or(closed.then_some(ExitReason::Closed))
}

/// The lines that end an ssh in its login. The retry `Permission denied, please try again.` is
/// not one: the next try can still get in.
fn auth_shape(line: &str) -> Option<ExitReason> {
    if permission_denied(line) {
        return Some(ExitReason::Auth);
    }
    if line == "Host key verification failed." {
        return Some(ExitReason::HostKey);
    }
    too_many_auth(line).then_some(ExitReason::TooManyAuth)
}

/// `Permission denied (publickey,password).`, with or without a `user@host: ` in front.
fn permission_denied(line: &str) -> bool {
    let methods = match line.split_once(": Permission denied (") {
        Some((who, rest)) if !who.is_empty() && !who.contains(char::is_whitespace) => rest,
        _ => match line.strip_prefix("Permission denied (") {
            Some(rest) => rest,
            None => return false,
        },
    };
    methods.strip_suffix(").").is_some_and(|m| {
        !m.is_empty() && m.chars().all(|c| c.is_ascii_alphanumeric() || "_,@.-".contains(c))
    })
}

/// The server's MaxAuthTries disconnect, alone, after `Disconnecting: `, or after any `:` of a
/// `Received disconnect from …` line.
fn too_many_auth(line: &str) -> bool {
    const PHRASE: &str = "Too many authentication failures";
    if let Some(rest) = line.strip_prefix("Received disconnect from ") {
        let mut parts = rest.split(':').skip(1);
        return parts.any(|part| word_at(part.strip_prefix(' ').unwrap_or(part), PHRASE));
    }
    word_at(line.strip_prefix("Disconnecting: ").unwrap_or(line), PHRASE)
}

/// How a connection ended, from one line.
fn end_shape(line: &str) -> Option<ExitReason> {
    let connect = connect_error(line);
    let kex = line.strip_prefix("kex_exchange_identification: ").unwrap_or(line);
    let closed_by = kex.strip_prefix("Connection closed by ");
    let reason = if matches!(connect, Some("Connection timed out" | "Operation timed out"))
        || line == "Connection timed out during banner exchange"
    {
        ExitReason::Timeout
    } else if connect == Some("Connection refused") {
        ExitReason::Refused
    } else if line.starts_with("ssh: Could not resolve hostname ") {
        ExitReason::Unresolved
    } else if matches!(connect, Some("No route to host" | "Network is unreachable")) {
        ExitReason::Unreachable
    } else if line.ends_with(": Connection reset by peer") {
        ExitReason::Reset
    } else if line.ends_with(": Broken pipe") {
        ExitReason::BrokenPipe
    } else if wrapped(line, "Timeout, server ", " not responding.") {
        ExitReason::ServerUnresponsive
    } else if wrapped(line, "Connection to ", " closed by remote host.")
        || closed_by.is_some_and(|who| !who.is_empty())
    {
        ExitReason::ClosedByRemote
    } else if wrapped(line, "Connection to ", " closed.") {
        ExitReason::Closed
    } else {
        return None;
    };
    Some(reason)
}

/// The error of `ssh: connect to host <host> port <n>: <error>`.
fn connect_error(line: &str) -> Option<&str> {
    let (target, error) = line.strip_prefix("ssh: connect to host ")?.split_once(": ")?;
    let (host, port) = target.rsplit_once(" port ")?;
    let port_ok = !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
    (!host.is_empty() && port_ok).then_some(error)
}

/// `line` is `prefix`, at least one character, `suffix`.
fn wrapped(line: &str, prefix: &str, suffix: &str) -> bool {
    line.len() > prefix.len() + suffix.len() && line.starts_with(prefix) && line.ends_with(suffix)
}

/// `s` starts with the word `word` (a regex `^word\b`).
fn word_at(s: &str, word: &str) -> bool {
    s.strip_prefix(word)
        .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
}

impl Reconnect {
    /// ssh ended with `code` after the connection stood `connected_ms`, for the reason
    /// `evidence` says.
    pub fn on_exit(self, code: i64, evidence: Evidence, connected_ms: u64) -> Decision {
        if code == 0 {
            return Decision::Manual(Stopped::CleanExit);
        }
        if auth_failed(evidence, connected_ms) {
            return Decision::Manual(Stopped::Auth);
        }
        let attempts = if connected_ms >= STABLE_MS { 1 } else { self.attempts + 1 };
        let reconnects = if connected_ms >= HEALTHY_MS { 0 } else { self.reconnects } + 1;
        if attempts > MAX_ATTEMPTS {
            return Decision::Manual(Stopped::GaveUp);
        }
        if reconnects > MAX_RECONNECTS {
            return Decision::Manual(Stopped::Flapping);
        }
        let rung = (attempts - 1).max(reconnects / FLAP_RUNG_EVERY).min(DELAYS_S.len() as u32 - 1);
        let delay_s = DELAYS_S[rung as usize];
        let state = Reconnect { attempts, reconnects };
        // Report against the ceiling being approached faster.
        let (attempt, max) = if reconnects * MAX_ATTEMPTS > attempts * MAX_RECONNECTS {
            (reconnects, MAX_RECONNECTS)
        } else {
            (attempts, MAX_ATTEMPTS)
        };
        Decision::Retry { delay_s, attempt, max, state }
    }
}

/// Whether the login (or the host key check) failed. ssh's stderr says so however long the
/// session stood. The screen counts only before the connection stood: later, its last line is
/// whatever the session printed (a `cat` that was denied, #163).
fn auth_failed(evidence: Evidence, connected_ms: u64) -> bool {
    let last_line = match evidence {
        Evidence::Log(reason) => return reason.is_some_and(ExitReason::is_auth),
        Evidence::Screen(line) => line,
    };
    let Some(line) = last_line.filter(|_| connected_ms < STABLE_MS) else { return false };
    let line = line.to_lowercase();
    ["permission denied", "host key verification failed", "too many authentication failures"]
        .iter()
        .any(|shape| line.contains(shape))
}

/// Whether `why` says that ssh never got as far as a session.
pub fn is_before_login(why: ExitReason) -> bool {
    use ExitReason::*;
    why.is_auth() || matches!(why, Timeout | Refused | Unresolved | Unreachable)
}

/// Why a server could not be connected to, in a sentence about it: `line` is what ssh said last, whose
/// port it names. `None`: nobody knows.
pub fn why_not(evidence: Evidence, line: Option<&str>) -> Option<String> {
    let why = match evidence {
        Evidence::Log(why) => why,
        Evidence::Screen(line) => line.and_then(exit_reason_from_log),
    };
    let port = line.and_then(connect_port).map(|port| format!(" on port {port}"));
    let port = port.unwrap_or_default();
    Some(match why? {
        ExitReason::Refused => format!("It refused the connection{port}"),
        ExitReason::Timeout | ExitReason::ServerUnresponsive => format!("It did not answer{port}"),
        ExitReason::Unresolved => "There is no computer with this address".into(),
        ExitReason::Unreachable => "It cannot be reached from this network".into(),
        ExitReason::Auth | ExitReason::TooManyAuth => "It did not accept the login".into(),
        ExitReason::HostKey => "Its key is not the one known here, or was not accepted".into(),
        ExitReason::Reset
        | ExitReason::BrokenPipe
        | ExitReason::ClosedByRemote
        | ExitReason::Closed => "It closed the connection".into(),
    })
}

/// The port in `ssh: connect to host <host> port <n>: <error>`.
fn connect_port(line: &str) -> Option<&str> {
    connect_error(line)?;
    let (target, _) = line.strip_prefix("ssh: connect to host ")?.split_once(": ")?;
    Some(target.rsplit_once(" port ")?.1)
}

/// What an SSH pane says that does not connect again by itself.
pub fn ended_message(stopped: Stopped, evidence: Evidence) -> String {
    let why = match evidence {
        Evidence::Log(why) => why,
        Evidence::Screen(line) => line.and_then(exit_reason_from_log),
    };
    match stopped {
        Stopped::GaveUp => format!("Not reachable. Gave up after {MAX_ATTEMPTS} tries"),
        Stopped::Flapping => "The connection keeps dropping".into(),
        Stopped::Auth => why.unwrap_or(ExitReason::Auth).text().into(),
        Stopped::CleanExit => why.unwrap_or(ExitReason::Closed).text().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_connect_says_why_in_a_sentence() {
        let says = |line: &str| {
            let on_screen = why_not(Evidence::Screen(Some(line)), Some(line));
            let log = Evidence::Log(exit_reason_from_log(line));
            assert_eq!(why_not(log, Some(line)), on_screen, "{line}");
            on_screen
        };
        let refused = "ssh: connect to host build.example port 22: Connection refused";
        assert_eq!(says(refused).unwrap(), "It refused the connection on port 22");
        let silent = "ssh: connect to host 10.0.0.7 port 2222: Connection timed out";
        assert_eq!(says(silent).unwrap(), "It did not answer on port 2222");
        let denied = "me@build.example: Permission denied (publickey,password).";
        assert_eq!(says(denied).unwrap(), "It did not accept the login");
        assert_eq!(says("make: *** [all] Error 2"), None);
        // The screen shows another line than ssh's own log.
        let log = Evidence::Log(Some(ExitReason::Refused));
        assert_eq!(why_not(log, Some("me@box:~$")).unwrap(), "It refused the connection");
    }

    /// No relay, and nothing on the screen.
    const NO_LINE: Evidence<'static> = Evidence::Screen(None);

    fn screen(line: &str) -> Evidence<'_> {
        Evidence::Screen(Some(line))
    }

    /// Runs the ladder until it stops, every connection standing `connected_ms`: the delays it
    /// asked for and how it ended.
    fn run_ladder(connected_ms: u64) -> (Vec<u64>, Option<Stopped>) {
        let mut s = Reconnect::default();
        let mut delays = Vec::new();
        for _ in 0..5_000 {
            match s.on_exit(255, NO_LINE, connected_ms) {
                Decision::Manual(reason) => return (delays, Some(reason)),
                Decision::Retry { delay_s, state, .. } => {
                    delays.push(delay_s);
                    s = state;
                }
            }
        }
        (delays, None)
    }

    fn retry_state(d: Decision) -> Reconnect {
        match d {
            Decision::Retry { state, .. } => state,
            other => panic!("expected a retry, got {other:?}"),
        }
    }

    #[test]
    fn a_clean_exit_never_reconnects() {
        let d = Reconnect::default().on_exit(0, NO_LINE, 500_000);
        assert_eq!(d, Decision::Manual(Stopped::CleanExit));
    }

    #[test]
    fn an_auth_failure_stops_only_before_the_connection_stood() {
        for line in [
            "user@h: Permission denied (publickey,password).",
            "Host key verification failed.",
            "Received disconnect: Too many authentication failures",
        ] {
            let d = Reconnect::default().on_exit(255, screen(line), 1_000);
            assert_eq!(d, Decision::Manual(Stopped::Auth), "{line}");
        }
        // #163: a long session's last line is its own output.
        let late =
            Reconnect::default().on_exit(255, screen("cat: /x: Permission denied"), STABLE_MS);
        assert!(matches!(late, Decision::Retry { .. }));
        let line = screen("Permission denied (publickey).");
        let d = Reconnect::default().on_exit(255, line, STABLE_MS - 1);
        assert_eq!(d, Decision::Manual(Stopped::Auth));
        let closed = screen("Connection closed by 1.2.3.4 port 22");
        assert!(matches!(Reconnect::default().on_exit(255, closed, 1_000), Decision::Retry { .. }));
    }

    #[test]
    fn ssh_own_words_stop_it_however_long_the_session_stood() {
        // #850: the capture is ssh's stderr, never the session's output.
        for reason in [ExitReason::Auth, ExitReason::HostKey, ExitReason::TooManyAuth] {
            let d = Reconnect::default().on_exit(255, Evidence::Log(Some(reason)), HEALTHY_MS);
            assert_eq!(d, Decision::Manual(Stopped::Auth), "{reason:?}");
        }
        let dropped = Reconnect::default().on_exit(255, Evidence::Log(Some(ExitReason::Reset)), 1);
        assert!(matches!(dropped, Decision::Retry { .. }));
        // A capture that said nothing ssh-shaped is still ssh's word: no screen guess behind it.
        let silent = Reconnect::default().on_exit(255, Evidence::Log(None), 1_000);
        assert!(matches!(silent, Decision::Retry { .. }));
    }

    /// ssh's own wording (OpenSSH's source strings, some measured through the relay on macOS). ssh
    /// writes `\r\n` once the terminal is raw.
    #[test]
    fn a_capture_maps_onto_the_vocabulary() {
        let host_key_changed = [
            "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@",
            "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @",
            "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@",
            "IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!",
            "The fingerprint for the ED25519 key sent by the remote host is",
            "SHA256:2Xq3a9wq8m3vB1c2d3e4f5g6h7i8j9k0lAbCdEfGhIj.",
            "Offending ED25519 key in /Users/someone/.ssh/known_hosts:12",
            "Host key for example.org has changed and you have requested strict checking.",
            "Host key verification failed.",
        ]
        .join("\n");
        use ExitReason::*;
        let cases: [(&str, Option<ExitReason>); 19] = [
            ("someone@example.org: Permission denied (publickey,password).\n", Some(Auth)),
            ("Permission denied (publickey,gssapi-keyex,keyboard-interactive).", Some(Auth)),
            (&host_key_changed, Some(HostKey)),
            (
                "Received disconnect from 192.0.2.7 port 22:2: Too many authentication failures\r\n\
                 Disconnected from 192.0.2.7 port 22\r\n",
                Some(TooManyAuth),
            ),
            ("Disconnecting: Too many authentication failures", Some(TooManyAuth)),
            ("ssh: connect to host 192.0.2.7 port 22: Connection timed out\n", Some(Timeout)),
            ("ssh: connect to host 10.255.255.1 port 22: Operation timed out\n", Some(Timeout)),
            ("Connection timed out during banner exchange\n", Some(Timeout)),
            ("ssh: connect to host localhost port 1: Connection refused\n", Some(Refused)),
            ("ssh: Could not resolve hostname nonexistent.invalid: not known\n", Some(Unresolved)),
            ("ssh: connect to host 192.0.2.7 port 22: No route to host\n", Some(Unreachable)),
            (
                "kex_exchange_identification: read: Connection reset by peer\r\n\
                 Connection reset by 192.0.2.7 port 22\r\n",
                Some(Reset),
            ),
            ("Read from remote host example.org: Connection reset by peer\r\n", Some(Reset)),
            ("client_loop: send disconnect: Broken pipe\r\n", Some(BrokenPipe)),
            ("Timeout, server example.org not responding.\r\n", Some(ServerUnresponsive)),
            (
                "Connection to example.org closed by remote host.\r\n\
                 Connection to example.org closed.\r\n",
                Some(ClosedByRemote),
            ),
            ("Connection to example.org closed.\r\n", Some(Closed)),
            ("Warning: Permanently added 'example.org' (ED25519) to the list.\r\n", None),
            ("", None),
        ];
        for (log, want) in cases {
            assert_eq!(exit_reason_from_log(log), want, "{log:?}");
        }
    }

    #[test]
    fn which_line_of_a_capture_decides() {
        let last_ending = "ssh: connect to host a port 22: Connection refused\n\
                           client_loop: send disconnect: Broken pipe\n";
        assert_eq!(exit_reason_from_log(last_ending), Some(ExitReason::BrokenPipe));
        // ProxyJump: a hop's auth failure, then the outer ssh only says the channel went away.
        let hop = "jump@bastion: Permission denied (publickey).\r\n\
                   Connection closed by UNKNOWN port 65535\r\n";
        assert_eq!(exit_reason_from_log(hop), Some(ExitReason::Auth));
        // The password retry is not a failure: the next try can still get in.
        let retry = "Permission denied, please try again.\r\n\
                     client_loop: send disconnect: Broken pipe\r\n";
        assert_eq!(exit_reason_from_log(retry), Some(ExitReason::BrokenPipe));
        // A remote program's "Permission denied" is not ssh's.
        assert_eq!(exit_reason_from_log("cat: /etc/shadow: Permission denied\n"), None);
        let script = "bash: ./x: Permission denied\nConnection to h closed.\n";
        assert_eq!(exit_reason_from_log(script), Some(ExitReason::Closed));
        // `kex_exchange_identification: Connection closed by …` is a remote close too.
        let kex = "kex_exchange_identification: Connection closed by remote host\r\n";
        assert_eq!(exit_reason_from_log(kex), Some(ExitReason::ClosedByRemote));
    }

    #[test]
    fn it_backs_off_and_gives_up_after_the_attempts() {
        let (delays, end) = run_ladder(1_000);
        assert_eq!(delays, [2, 4, 8, 16, 30, 30, 30, 30, 30, 30]);
        assert_eq!(end, Some(Stopped::GaveUp));
    }

    #[test]
    fn a_connection_that_stood_starts_the_attempts_over() {
        let mut s = Reconnect::default();
        for _ in 0..4 {
            s = retry_state(s.on_exit(255, NO_LINE, 1_000));
        }
        match s.on_exit(255, NO_LINE, STABLE_MS) {
            Decision::Retry { delay_s, state, .. } => assert_eq!((delay_s, state.attempts), (2, 1)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_host_that_keeps_dropping_is_given_up_on_too() {
        // #515: 90 s stands "stable", so only the reconnect ceiling ends it.
        let (delays, end) = run_ladder(90_000);
        assert_eq!(end, Some(Stopped::Flapping));
        assert_eq!(delays.len(), MAX_RECONNECTS as usize);
        assert_eq!(delays[0], 2);
        assert!(delays.windows(2).all(|w| w[1] >= w[0]) && *delays.last().unwrap() > 2);
        // One millisecond short of healthy still counts.
        assert_eq!(run_ladder(HEALTHY_MS - 1).1, Some(Stopped::Flapping));
    }

    #[test]
    fn the_overlay_counts_against_the_nearer_ceiling() {
        let mut s = Reconnect::default();
        let mut last = None;
        for _ in 0..12 {
            match s.on_exit(255, NO_LINE, 90_000) {
                Decision::Retry { attempt, max, state, .. } => {
                    last = Some((attempt, max));
                    s = state;
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(last, Some((12, MAX_RECONNECTS)));
        let first = Reconnect::default().on_exit(255, NO_LINE, 1_000);
        assert!(matches!(first, Decision::Retry { attempt: 1, max: MAX_ATTEMPTS, .. }));
    }

    #[test]
    fn a_healthy_session_never_runs_into_the_ceiling() {
        let mut s = Reconnect::default();
        for _ in 0..MAX_RECONNECTS * 3 {
            let d = s.on_exit(255, NO_LINE, HEALTHY_MS);
            assert!(matches!(d, Decision::Retry { delay_s: 2, .. }), "{d:?}");
            s = retry_state(d);
            assert_eq!(s, Reconnect { attempts: 1, reconnects: 1 });
        }
    }

    #[test]
    fn the_overlay_says_why_it_stopped() {
        assert!(ended_message(Stopped::Flapping, NO_LINE).contains("keeps dropping"));
        assert!(ended_message(Stopped::GaveUp, NO_LINE).contains("10 tries"));
        assert_eq!(ended_message(Stopped::CleanExit, NO_LINE), "Connection ended");
        assert_eq!(ended_message(Stopped::Auth, NO_LINE), "Login failed");
        let refused = "ssh: connect to host build-box port 22: Connection refused";
        assert_eq!(ended_message(Stopped::CleanExit, screen(refused)), "Not reachable");
        assert_eq!(in_words(refused), "Not reachable");
        assert_eq!(in_words("me@build-box: Permission denied (publickey)."), "Login failed");
        assert_eq!(in_words("build-box did not start a shell"), "build-box did not start a shell");
    }
}
