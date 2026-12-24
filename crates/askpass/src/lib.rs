//! A stored SSH password through `SSH_ASKPASS` (#20; Electron's `src/main/ssh-askpass-broker.ts`
//! and `ssh-askpass.ts` at 1d9af70f): the broker that answers the helper, and the helper's half of
//! the wire. What is answered is decided in [`manifold_core::askpass`]; this carries it out.
//!
//! Per ssh spawn the broker holds a LEASE: a 256-bit random token, the target the password belongs
//! to (from `ssh -G`, looked up on a thread of its own) and a `reveal` that decrypts the stored
//! password only at the moment an answer is given. The first answer ends the lease; everything after
//! it, and anything for a token this broker does not know, is relayed with the same reply, so a
//! caller cannot tell a spent token from a wrong one.
//!
//! The socket ([`net`]) is reachable by every process of the same user, which can read the config
//! anyway: the token gates an answer, and only for the process the lease is bound to and what it
//! started ([`peer`], #503): the token is in the environment of everything ssh starts, readable by
//! other processes of the user. Never logs, and never writes the secret anywhere but
//! the one reply. The decrypted password is held in a `Zeroizing` buffer; the reply built from it
//! is a plain `String`, so copies of it can stay in freed memory until reused.

pub mod library;
pub mod net;
pub mod peer;
pub mod relay;
pub mod service;
pub mod tether;
pub mod tools;
#[cfg(windows)]
pub mod winsec;

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use manifold_core::askpass::{
    Lease as LeaseState, Reply, Request, Target, hint_for, parse_request, relay_reply,
    should_answer, target,
};
use manifold_core::ssh_config::{PathEnv, parse_ssh_g};
use zeroize::Zeroizing;

/// A lease that never saw its password prompt is dropped after this (the connect cap).
pub const LEASE_TTL: Duration = Duration::from_secs(120);
/// An asking lease lives this long at most: the user may take their time over a host key. The
/// app releases it once its connection is made or failed.
pub const ASKING_TTL: Duration = Duration::from_secs(10 * 60);
/// How long a request waits for its lease's `ssh -G` target before relaying.
pub const TARGET_WAIT: Duration = Duration::from_secs(10);
/// A connection that has not sent its COMPLETE line this long after connecting is closed.
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// After the reply, the connection is closed this long later, whether the helper hung up or not.
pub const LINGER: Duration = Duration::from_secs(1);
/// Connections open at once; ssh runs one helper at a time per pane.
pub const MAX_CONNECTIONS: usize = 32;

/// The broker's limits; [`Default`] is Electron's.
#[derive(Clone, Copy, Debug)]
pub struct Opts {
    pub ttl: Duration,
    pub target_wait: Duration,
    pub read_timeout: Duration,
    pub linger: Duration,
    pub max_connections: usize,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            ttl: LEASE_TTL,
            target_wait: TARGET_WAIT,
            read_timeout: READ_TIMEOUT,
            linger: LINGER,
            max_connections: MAX_CONNECTIONS,
        }
    }
}

/// Decrypts the stored password. Called at most once, and only for an answer; `None` (it could
/// not be decrypted) relays the prompt, so the user types the password.
pub type Reveal = Box<dyn FnOnce() -> Option<Zeroizing<String>> + Send>;

/// Asks the user a question ssh asked (an ssh with no terminal, the SFTP browser's): the prompt
/// and its hint (`confirm`, `none`, or empty). The answer to print, or `None` for Cancel. Called
/// on the connection's own thread, which waits for it; for `none` (a notification) it must not
/// wait, its answer is not used.
pub type Prompter = Arc<dyn Fn(&str, &str) -> Option<String> + Send + Sync>;

struct Entry {
    state: LeaseState,
    /// An asking lease: every question goes here (there is no terminal to relay to), and the lease
    /// stays for the next one.
    prompter: Option<Prompter>,
    /// The `ssh -G` lookup is done, whatever it found.
    resolved: bool,
    reveal: Option<Reveal>,
    pty: Option<u64>,
    /// The process the lease was made for, its id and start ([`Broker::bind`]).
    root: Option<(u32, u64)>,
    expires: Instant,
}

#[derive(Default)]
struct Leases {
    map: Mutex<HashMap<String, Entry>>,
    /// Signalled when a lookup finishes.
    resolved: Condvar,
}

/// The leases and the rule; [`net::Server`] puts it on a pipe or socket.
pub struct Broker {
    leases: Arc<Leases>,
    opts: Opts,
}

impl Broker {
    pub fn new(opts: Opts) -> Broker {
        Broker { leases: Arc::default(), opts }
    }

    pub fn opts(&self) -> Opts {
        self.opts
    }

    fn map(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        let mut map = self.leases.map.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        map.retain(|_, e| e.expires > now);
        map
    }

    /// A lease for one ssh spawn; returns its token, the value the helper must present. `target`
    /// (`ssh -G` with the pane's arguments: who the password is for, `None` to relay everything)
    /// runs on a thread of its own, so the spawn never waits for it. `None` when the OS gives no
    /// random token: this is on the spawn path, so nothing here may panic.
    pub fn lease(
        &self,
        target: impl FnOnce() -> Option<Target> + Send + 'static,
        reveal: Reveal,
    ) -> Option<String> {
        self.lease_with(target, Some(reveal), None, self.opts.ttl)
    }

    /// A lease for an ssh with no terminal: the stored password (`reveal`, if any) answers its own
    /// prompt once, as a pane's does; every other question goes to `prompter`. It stays until it
    /// is released (or [`ASKING_TTL`]), for the questions after the first.
    pub fn lease_asking(
        &self,
        target: impl FnOnce() -> Option<Target> + Send + 'static,
        reveal: Option<Reveal>,
        prompter: Prompter,
    ) -> Option<String> {
        self.lease_with(target, reveal, Some(prompter), ASKING_TTL)
    }

    fn lease_with(
        &self,
        target: impl FnOnce() -> Option<Target> + Send + 'static,
        reveal: Option<Reveal>,
        prompter: Option<Prompter>,
        ttl: Duration,
    ) -> Option<String> {
        let token = new_token()?;
        let entry = Entry {
            state: LeaseState { target: None, used: false },
            prompter,
            resolved: false,
            reveal,
            pty: None,
            root: None,
            expires: Instant::now() + ttl,
        };
        self.map().insert(token.clone(), entry);
        let leases = self.leases.clone();
        let key = token.clone();
        let spawned = thread::Builder::new().name("askpass-target".into()).spawn(move || {
            // A lookup that panics found nothing: relay, as for a failed `ssh -G`.
            let found = catch_unwind(AssertUnwindSafe(target)).ok().flatten();
            let mut map = leases.map.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(e) = map.get_mut(&key) {
                e.state.target = found;
                e.resolved = true;
            }
            leases.resolved.notify_all();
        });
        if spawned.is_err() {
            // No thread, no lookup: resolved without a target, so the lease relays every prompt.
            if let Some(e) = self.map().get_mut(&token) {
                e.resolved = true;
            }
            self.leases.resolved.notify_all();
        }
        Some(token)
    }

    /// Ties a lease to the pty it was made for, so the pty's exit drops it ([`Broker::drop_pty`]).
    pub fn attach(&self, token: &str, pty: u64) {
        if let Some(e) = self.map().get_mut(token) {
            e.pty = Some(pty);
        }
    }

    /// Binds a lease to the process it was made for, the ssh just spawned with its token: only
    /// that process and what it started get an answer. A process whose start cannot be read is
    /// gone: its lease goes too.
    pub fn bind(&self, token: &str, pid: u32) {
        self.bind_where(pid, |t, _| t == token);
    }

    /// [`Broker::bind`] for the leases tied to pty `pty`, whose program is `pid`.
    pub fn bind_pty(&self, pty: u64, pid: u32) {
        self.bind_where(pid, |_, e| e.pty == Some(pty));
    }

    fn bind_where(&self, pid: u32, which: impl Fn(&str, &Entry) -> bool) {
        let root = peer::root(pid);
        let mut map = self.map();
        match root {
            Some(_) => map.iter_mut().filter(|(t, e)| which(t, e)).for_each(|(_, e)| e.root = root),
            None => map.retain(|t, e| !which(t, e)),
        }
        drop(map);
        self.leases.resolved.notify_all();
    }

    /// Drops a lease: its spawn failed, or it is spent.
    pub fn release(&self, token: &str) {
        self.map().remove(token);
    }

    pub fn drop_pty(&self, pty: u64) {
        self.map().retain(|_, e| e.pty != Some(pty));
    }

    /// Live leases.
    pub fn len(&self) -> usize {
        self.map().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// One request line from process `peer` (`None`: not known), the reply, and whether the user
    /// was asked: then the reply came when they answered, not within the connection's usual
    /// deadline. A peer that is not the lease's process or one it started gets what a token this
    /// broker does not know gets, the lease untouched; a lease not bound yet (its spawn has just
    /// returned) is waited for, at most [`Opts::target_wait`].
    pub fn respond_from(&self, line: &str, peer: Option<u32>) -> (Reply, bool) {
        let Some(req) = parse_request(line) else { return (relay_reply("", ""), false) };
        if !peer::made_for(peer, self.root(&req.token)) {
            return (relay_reply(&req.prompt, &req.hint), false);
        }
        self.respond(line)
    }

    /// Lease `token`'s process once bound, waited for at most [`Opts::target_wait`]; `None`
    /// without a lease or a bind.
    fn root(&self, token: &str) -> Option<(u32, u64)> {
        let deadline = Instant::now() + self.opts.target_wait;
        let mut map = self.map();
        loop {
            let root = map.get(token)?.root;
            let left = deadline.saturating_duration_since(Instant::now());
            if root.is_some() || left.is_zero() {
                return root;
            }
            map = self
                .leases
                .resolved
                .wait_timeout(map, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// [`Broker::respond`]'s reply alone.
    #[cfg(test)]
    fn handle(&self, line: &str) -> Reply {
        self.respond(line).0
    }

    /// One request line from the lease's own process ([`Broker::respond_from`] checked that).
    /// A hinted prompt (a confirmation, a notification) is never the password: answered at once,
    /// the lease untouched. Otherwise a lease whose target is still being looked up is waited
    /// for, at most [`Opts::target_wait`]; then deciding and spending happen under one lock, so
    /// two requests racing on one token never both answer.
    fn respond(&self, line: &str) -> (Reply, bool) {
        let Some(req) = parse_request(line) else { return (relay_reply("", ""), false) };
        // A hint Win32-OpenSSH left over from an earlier confirmation does not hold here.
        let hint = hint_for(&req.prompt, &req.hint);
        let prompter = self.map().get(&req.token).and_then(|e| e.prompter.clone());
        match prompter {
            Some(prompter) => (self.ask(&req, hint, &prompter), true),
            None => (self.decide(&req, hint), false),
        }
    }

    /// An asking lease's question. The stored password still answers ITS prompt, once; anything
    /// else, and that prompt again (the stored password was wrong), is the user's.
    fn ask(&self, req: &Request, hint: &str, prompter: &Prompter) -> Reply {
        let asked = |prompt: &str, hint: &str| {
            catch_unwind(AssertUnwindSafe(|| prompter(prompt, hint))).ok().flatten()
        };
        if hint == "none" {
            asked(&req.prompt, hint);
            return Reply::Notify;
        }
        if hint.is_empty() {
            let mut map = self.settled(&req.token);
            if should_answer(map.get(&req.token).map(|e| &e.state), &req.prompt, hint) {
                let reveal = map.get_mut(&req.token).and_then(|e| {
                    e.state.used = true;
                    e.reveal.take()
                });
                drop(map);
                let secret =
                    reveal.and_then(|reveal| catch_unwind(AssertUnwindSafe(reveal)).ok().flatten());
                if let Some(secret) = secret {
                    return Reply::Answer(secret.as_str().to_owned());
                }
            }
        }
        match asked(&req.prompt, hint) {
            Some(answer) => Reply::Answer(answer),
            None => Reply::Cancel,
        }
    }

    /// The map once lease `token`'s target lookup is done (waited for at most
    /// [`Opts::target_wait`]), an expired lease taken out.
    fn settled(&self, token: &str) -> MutexGuard<'_, HashMap<String, Entry>> {
        let deadline = Instant::now() + self.opts.target_wait;
        let mut map = self.map();
        loop {
            let waiting = map.get(token).is_some_and(|e| !e.resolved && !e.state.used);
            let left = deadline.saturating_duration_since(Instant::now());
            if !waiting || left.is_zero() {
                break;
            }
            map = self
                .leases
                .resolved
                .wait_timeout(map, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        if map.get(token).is_some_and(|e| e.expires <= Instant::now()) {
            map.remove(token);
        }
        map
    }

    /// A pane's lease (or none): answer the stored password's prompt once, relay everything else.
    fn decide(&self, req: &Request, hint: &str) -> Reply {
        if !hint.is_empty() {
            return relay_reply(&req.prompt, hint);
        }
        // The TTL holds while waiting too: a lease that expired meanwhile is gone.
        let mut map = self.settled(&req.token);
        if !should_answer(map.get(&req.token).map(|e| &e.state), &req.prompt, hint) {
            return relay_reply(&req.prompt, "");
        }
        let reveal = map.remove(&req.token).and_then(|e| e.reveal);
        drop(map);
        // Decrypted outside the lock, and only now. Undecryptable, or a decryption that panics:
        // the user types it.
        let secret =
            reveal.and_then(|reveal| catch_unwind(AssertUnwindSafe(reveal)).ok().flatten());
        match secret {
            Some(secret) => Reply::Answer(secret.as_str().to_owned()),
            None => relay_reply(&req.prompt, ""),
        }
    }
}

/// 256 random bits as 64 hex digits; `None` without a random source.
pub(crate) fn new_token() -> Option<String> {
    random_hex(32).ok()
}

/// `bytes` random bytes as lowercase hex: a token, or a name nobody else picks.
pub(crate) fn random_hex(bytes: usize) -> std::io::Result<String> {
    let mut random = vec![0u8; bytes];
    getrandom::getrandom(&mut random).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(random.iter().map(|b| format!("{b:02x}")).collect())
}

/// How long `ssh -G` may take (Electron's `execSsh`).
const SSH_G_TIMEOUT: Duration = Duration::from_secs(10);

/// Who a spawn's stored password is for (Electron's `resolveAskpassTarget`): `ssh -G` with the
/// pane's EXACT arguments, so the very config the spawned ssh evaluates (Host, Match, Include,
/// HostKeyAlias) decides the user and host its prompt will name. `profile_key` is the profile's
/// own key file, the only one whose passphrase may be answered. `None` when ssh cannot tell: then
/// every prompt is relayed. For [`Broker::lease`], which runs it off the spawn path.
pub fn resolve_target(
    ssh: &std::path::Path,
    args: &[String],
    env: &PathEnv,
    profile_key: Option<&str>,
) -> Option<Target> {
    let cfg = ssh_g(ssh, args, env)?;
    target(
        &cfg.user,
        &cfg.hostname,
        cfg.host_key_alias.as_deref(),
        &cfg.identity_files,
        profile_key,
        env,
    )
}

/// `ssh -G` with a spawn's exact arguments, read; `None` when it fails or takes longer than
/// [`SSH_G_TIMEOUT`]. Blocks: never on the UI thread.
pub fn ssh_g(
    ssh: &std::path::Path,
    args: &[String],
    env: &PathEnv,
) -> Option<manifold_core::ssh_config::SshConfig> {
    let mut cmd = Command::new(ssh);
    cmd.arg("-G").args(args);
    let (status, out, _) = run_bounded(&mut cmd, SSH_G_TIMEOUT, 512 * 1024)?;
    if !status.success() {
        return None;
    }
    parse_ssh_g(&String::from_utf8_lossy(&out), env)
}

/// Runs `cmd` without a stdin or a window: its exit, then what it printed to stdout and stderr
/// (each read on a thread of its own, at most `cap` bytes). `None` when it could not run or did not
/// end within `timeout`; then it is killed, never left running.
pub(crate) fn run_bounded(
    cmd: &mut Command,
    timeout: Duration,
    cap: u64,
) -> Option<(ExitStatus, Vec<u8>, Vec<u8>)> {
    use std::io::Read;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().ok()?;
    let drain = move |pipe: Option<Box<dyn Read + Send>>| {
        thread::Builder::new().spawn(move || {
            let mut text = Vec::new();
            if let Some(pipe) = pipe {
                let _ = pipe.take(cap).read_to_end(&mut text);
            }
            text
        })
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    Some((status, out.ok()?.join().ok()?, err.ok()?.join().ok()?))
}

/// The broker's reply line as the helper reads it; `None` for anything else, which is a relay.
pub fn parse_reply(line: &str) -> Option<Reply> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    match v.get("action")?.as_str()? {
        "answer" => Some(Reply::Answer(v.get("secret")?.as_str()?.to_owned())),
        "relay" => Some(Reply::Relay { echo: v.get("echo")?.as_bool()? }),
        "notify" => Some(Reply::Notify),
        "cancel" => Some(Reply::Cancel),
        _ => None,
    }
}

/// What the ssh process of a lease must NOT inherit: ssh sets `SSH_ASKPASS_PROMPT` itself for the
/// prompts it hints, and a value from the app's own environment would hint every other one.
pub const LEASE_ENV_REMOVE: [&str; 1] = ["SSH_ASKPASS_PROMPT"];

/// The environment the ssh process of one lease gets: ssh runs `helper` for every prompt
/// (`SSH_ASKPASS_REQUIRE=force`), and the helper asks the broker at `address` with `token`. The
/// variables in [`LEASE_ENV_REMOVE`] go.
pub fn lease_env(helper: &str, address: &str, token: &str) -> [(&'static str, String); 4] {
    [
        ("SSH_ASKPASS", helper.into()),
        ("SSH_ASKPASS_REQUIRE", "force".into()),
        ("MANIFOLD_ASKPASS_SOCK", address.into()),
        ("MANIFOLD_ASKPASS_TOKEN", token.into()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    const PW: &str = "alice@h.example's password: ";

    fn target() -> Target {
        Target { user: "alice".into(), hosts: vec!["h.example".into()], key_files: vec![] }
    }

    fn req(token: &str, prompt: &str) -> String {
        json!({"token": token, "prompt": prompt}).to_string()
    }

    fn secret(s: &'static str) -> Reveal {
        Box::new(move || Some(Zeroizing::new(s.into())))
    }

    /// A reveal that counts its calls.
    fn counted(calls: &Arc<AtomicUsize>) -> Reveal {
        let calls = calls.clone();
        Box::new(move || {
            calls.fetch_add(1, Ordering::SeqCst);
            Some(Zeroizing::new("s3cret".into()))
        })
    }

    fn relay(echo: bool) -> Reply {
        Reply::Relay { echo }
    }

    /// The questions a prompter was asked: prompt and hint.
    type Asked = Arc<Mutex<Vec<(String, String)>>>;

    /// A prompter that answers `answer` and keeps every question it was asked.
    fn asker(answer: Option<&'static str>) -> (Prompter, Asked) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let prompter: Prompter = Arc::new(move |prompt: &str, hint: &str| {
            log.lock().unwrap().push((prompt.to_string(), hint.to_string()));
            answer.map(str::to_string)
        });
        (prompter, asked)
    }

    fn hinted(token: &str, prompt: &str, hint: &str) -> String {
        json!({"token": token, "prompt": prompt, "hint": hint}).to_string()
    }

    #[test]
    fn an_asking_lease_answers_its_password_once_and_asks_the_user_the_rest() {
        let b = Broker::new(Opts::default());
        let (prompter, asked) = asker(Some("typed"));
        let token = b.lease_asking(|| Some(target()), Some(secret("stored")), prompter).unwrap();
        // The host key question is the user's, as yes or no.
        let host = "The authenticity of host 'h.example' can't be established.\nAre you sure?";
        assert_eq!(b.respond(&req(&token, host)), (Reply::Answer("typed".into()), true));
        // The stored password answers its prompt, once; the same prompt again (it was wrong) is
        // the user's, and so is anything else.
        assert_eq!(b.handle(&req(&token, PW)), Reply::Answer("stored".into()));
        assert_eq!(b.handle(&req(&token, PW)), Reply::Answer("typed".into()));
        assert_eq!(b.handle(&req(&token, "Verification code: ")), Reply::Answer("typed".into()));
        let prompts: Vec<String> = asked.lock().unwrap().iter().map(|(p, _)| p.clone()).collect();
        assert_eq!(prompts, [host, PW, "Verification code: "]);
        // The lease stays for the next question until it is released.
        assert_eq!(b.len(), 1);
        b.release(&token);
        assert_eq!(b.handle(&req(&token, PW)), relay(false));
    }

    #[test]
    fn a_question_the_user_cancels_is_a_cancel_and_a_notification_does_not_wait() {
        let b = Broker::new(Opts::default());
        let (prompter, asked) = asker(None);
        let token = b.lease_asking(|| None, None, prompter).unwrap();
        assert_eq!(b.respond(&req(&token, PW)), (Reply::Cancel, true));
        let confirm = hinted(&token, "Allow use of key?", "confirm");
        assert_eq!(b.handle(&confirm), Reply::Cancel);
        let touch = hinted(&token, "Confirm user presence for key", "none");
        assert_eq!(b.handle(&touch), Reply::Notify);
        assert_eq!(asked.lock().unwrap().len(), 3);
        // A pane's lease is untouched by all this: it relays, and says the user was not asked.
        let pane = b.lease(|| Some(target()), secret("s")).unwrap();
        assert_eq!(b.respond(&req(&pane, "Verification code: ")), (relay(false), false));
        assert_eq!(Reply::Cancel.line(), r#"{"action":"cancel"}"#);
        assert_eq!(parse_reply(&Reply::Cancel.line()), Some(Reply::Cancel));
    }

    /// The process a lease is bound to gets the answer; one that is not known gets what an unknown
    /// token gets, and the lease stays for its own process (#503).
    #[test]
    fn only_the_process_a_lease_is_bound_to_gets_its_answer() {
        let me = Some(std::process::id());
        // Not bound yet: relayed after the wait.
        let quick = Broker::new(Opts { target_wait: Duration::from_millis(50), ..Opts::default() });
        let unbound = quick.lease(|| Some(target()), secret("x")).unwrap();
        assert_eq!(quick.respond_from(&req(&unbound, PW), me), (relay(false), false));
        let b = Broker::new(Opts::default());
        let token = b.lease(|| Some(target()), secret("s3cret")).unwrap();
        b.bind(&token, std::process::id());
        assert_eq!(b.respond_from(&req(&token, PW), None), (relay(false), false));
        let touch = hinted(&token, "Confirm user presence for key", "none");
        assert_eq!(b.respond_from(&touch, None), (Reply::Notify, false));
        assert_eq!(b.respond_from(&req(&token, PW), me), (Reply::Answer("s3cret".into()), false));
        // A pane's lease is bound through its pty.
        let pane = b.lease(|| Some(target()), secret("pane")).unwrap();
        b.attach(&pane, 4);
        b.bind_pty(4, std::process::id());
        assert_eq!(b.respond_from(&req(&pane, PW), me), (Reply::Answer("pane".into()), false));
        // A process that is gone takes its lease along.
        let gone = b.lease(|| Some(target()), secret("x")).unwrap();
        b.bind(&gone, u32::MAX);
        assert!(b.is_empty());
    }

    #[test]
    fn an_asking_lease_asks_nothing_for_a_process_it_is_not_bound_to() {
        let b = Broker::new(Opts::default());
        let (prompter, asked) = asker(Some("typed"));
        let token = b.lease_asking(|| Some(target()), Some(secret("stored")), prompter).unwrap();
        b.bind(&token, std::process::id());
        let host = "Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
        assert_eq!(b.respond_from(&req(&token, host), None), (relay(true), false));
        assert_eq!(b.respond_from(&req(&token, PW), None), (relay(false), false));
        assert!(asked.lock().unwrap().is_empty(), "the user was asked for a stranger");
        let me = Some(std::process::id());
        assert_eq!(b.respond_from(&req(&token, PW), me), (Reply::Answer("stored".into()), true));
    }

    #[test]
    fn answers_the_leases_password_prompt_once_then_relays_and_the_lease_is_gone() {
        let b = Broker::new(Opts::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let token = b.lease(|| Some(target()), counted(&calls)).unwrap();
        assert_eq!(b.handle(&req(&token, PW)), Reply::Answer("s3cret".into()));
        assert_eq!(b.handle(&req(&token, PW)), relay(false));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(b.is_empty());
    }

    #[test]
    fn an_unknown_token_gets_the_same_reply_as_a_spent_one() {
        let b = Broker::new(Opts::default());
        let token = b.lease(|| Some(target()), secret("x")).unwrap();
        b.handle(&req(&token, PW));
        let spent = b.handle(&req(&token, PW));
        assert_eq!(b.handle(&req(&new_token().unwrap(), PW)), spent);
    }

    #[test]
    fn never_decrypts_for_a_prompt_it_relays() {
        let b = Broker::new(Opts::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let token = b.lease(|| Some(target()), counted(&calls)).unwrap();
        let host_key = "Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
        assert_eq!(b.handle(&req(&token, host_key)), relay(true));
        assert_eq!(b.handle(&req(&token, "(alice@h.example) Verification code: ")), relay(false));
        assert_eq!(b.handle(&req(&token, "alice@jump.example's password: ")), relay(false));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        // ...and the lease is still unused for the real prompt.
        assert!(matches!(b.handle(&req(&token, PW)), Reply::Answer(_)));
    }

    #[test]
    fn waits_for_the_ssh_g_target_that_is_still_being_looked_up() {
        let b = Broker::new(Opts::default());
        let (go, wait) = mpsc::channel::<()>();
        let token = b
            .lease(
                move || {
                    wait.recv().ok();
                    Some(target())
                },
                secret("x"),
            )
            .unwrap();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            go.send(()).ok();
        });
        assert!(matches!(b.handle(&req(&token, PW)), Reply::Answer(_)));
    }

    #[test]
    fn a_target_never_found_or_failed_or_none_relays_after_the_wait() {
        let opts = Opts { target_wait: Duration::from_millis(30), ..Opts::default() };
        let b = Broker::new(opts);
        let (_keep, never) = mpsc::channel::<()>();
        let t1 = b
            .lease(
                move || {
                    never.recv().ok();
                    Some(target())
                },
                secret("x"),
            )
            .unwrap();
        assert_eq!(b.handle(&req(&t1, PW)), relay(false));
        let t2 = b.lease(|| panic!("ssh -G failed"), secret("x")).unwrap();
        assert_eq!(b.handle(&req(&t2, PW)), relay(false));
        let t3 = b.lease(|| None, secret("x")).unwrap();
        assert_eq!(b.handle(&req(&t3, PW)), relay(false));
    }

    #[test]
    fn an_undecryptable_password_relays_and_the_lease_is_still_spent() {
        let b = Broker::new(Opts::default());
        let token = b.lease(|| Some(target()), Box::new(|| None)).unwrap();
        assert_eq!(b.handle(&req(&token, PW)), relay(false));
        assert!(b.is_empty());
    }

    #[test]
    fn requests_racing_on_one_token_get_exactly_one_answer() {
        let b = Arc::new(Broker::new(Opts::default()));
        let token = b.lease(|| Some(target()), secret("x")).unwrap();
        let racers: Vec<_> = (0..8)
            .map(|_| {
                let (b, line) = (b.clone(), req(&token, PW));
                thread::spawn(move || b.handle(&line))
            })
            .collect();
        let replies: Vec<Reply> = racers.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(replies.iter().filter(|r| matches!(r, Reply::Answer(_))).count(), 1);
    }

    #[test]
    fn a_hinted_prompt_is_answered_without_touching_the_lease() {
        let b = Broker::new(Opts::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let token = b.lease(|| Some(target()), counted(&calls)).unwrap();
        let hinted = |prompt: &str, hint: &str| {
            json!({"token": token, "prompt": prompt, "hint": hint}).to_string()
        };
        assert_eq!(b.handle(&hinted(PW, "none")), Reply::Notify);
        let add = "Add key /home/alice/.ssh/id_ed25519 (alice@laptop) to agent?";
        assert_eq!(b.handle(&hinted(add, "confirm")), relay(true));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(matches!(b.handle(&req(&token, PW)), Reply::Answer(_)));
    }

    /// Win32-OpenSSH leaves `SSH_ASKPASS_PROMPT=confirm` set after a confirmation: the password
    /// prompt after it still gets the stored password, and is never shown while typed.
    #[test]
    fn a_stale_confirm_hint_on_the_password_prompt_is_ignored() {
        let b = Broker::new(Opts::default());
        let token = b.lease(|| Some(target()), secret("s3cret")).unwrap();
        let stale = json!({"token": token, "prompt": PW, "hint": "confirm"}).to_string();
        assert_eq!(b.handle(&stale), Reply::Answer("s3cret".into()));
        assert_eq!(b.handle(&stale), relay(false));
    }

    #[test]
    fn malformed_input_relays_and_never_panics() {
        let b = Broker::new(Opts::default());
        let long = "x".repeat(100_000);
        for line in ["", "{", "null", "\"x\"", &req("nothex", PW), &long] {
            assert!(matches!(b.handle(line), Reply::Relay { .. }), "{line:.20}");
        }
    }

    #[test]
    fn a_ptys_exit_drops_its_lease_and_only_that_one() {
        let b = Broker::new(Opts::default());
        let a = b.lease(|| Some(target()), secret("a")).unwrap();
        let c = b.lease(|| Some(target()), secret("c")).unwrap();
        b.attach(&a, 1);
        b.attach(&c, 2);
        b.drop_pty(1);
        assert_eq!(b.len(), 1);
        assert_eq!(b.handle(&req(&a, PW)), relay(false));
        assert_eq!(b.handle(&req(&c, PW)), Reply::Answer("c".into()));
    }

    #[test]
    fn an_unused_lease_expires_after_its_ttl() {
        let b = Broker::new(Opts { ttl: Duration::from_millis(20), ..Opts::default() });
        let token = b.lease(|| Some(target()), secret("x")).unwrap();
        thread::sleep(Duration::from_millis(60));
        assert!(b.is_empty());
        assert_eq!(b.handle(&req(&token, PW)), relay(false));
    }

    #[test]
    fn a_lease_that_expires_while_its_request_waits_is_not_answered() {
        // The lookup outlasts the TTL but not the wait: the lease is gone when it resolves.
        let b = Broker::new(Opts { ttl: Duration::from_millis(50), ..Opts::default() });
        let token = b
            .lease(
                || {
                    thread::sleep(Duration::from_millis(150));
                    Some(target())
                },
                secret("x"),
            )
            .unwrap();
        assert_eq!(b.handle(&req(&token, PW)), relay(false));
    }

    #[test]
    fn a_decryption_that_panics_is_a_relay() {
        let b = Broker::new(Opts::default());
        let token = b.lease(|| Some(target()), Box::new(|| panic!("DPAPI broke"))).unwrap();
        assert_eq!(b.handle(&req(&token, PW)), relay(false));
        assert!(b.is_empty());
    }

    #[test]
    fn release_drops_a_lease_and_tokens_are_256_bit_hex_and_distinct() {
        let b = Broker::new(Opts::default());
        let t1 = b.lease(|| Some(target()), secret("x")).unwrap();
        let t2 = b.lease(|| Some(target()), secret("x")).unwrap();
        assert!(
            t1.len() == 64 && t1.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        );
        assert_ne!(t1, t2);
        b.release(&t1);
        assert_eq!(b.len(), 1);
    }
}
