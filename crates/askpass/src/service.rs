//! Everything between a pane's ssh spawn and the broker (Electron's `startSshAskpass`): is askpass
//! usable for THIS spawn, where the helper is, and the env the ssh process gets.
//!
//! Three conditions, all required, else no lease (the pane then asks as it always did):
//!   1. the profile has a stored password;
//!   2. the ssh is OpenSSH 8.5 or later (`ssh -V`, once per binary): an older one ignores
//!      `SSH_ASKPASS_REQUIRE`, or names no host in a server's prompt (`supports_askpass_require`).
//!      The probe runs on a thread of its own, never on the spawn path; until it has answered, a
//!      lease is refused;
//!   3. the helper is on disk and the broker listens (and still does).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use manifold_core::askpass::{parse_openssh_version, supports_askpass_require};
use manifold_core::ssh_config::PathEnv;
use zeroize::Zeroizing;

use crate::net::{Server, listen};
use crate::{Broker, LEASE_ENV_REMOVE, Opts, lease_env, resolve_target, run_bounded};

/// `ssh -V` of a binary: what it printed (stderr and stdout), `""` when it could not run.
pub type Probe = Arc<dyn Fn(&Path) -> String + Send + Sync>;

/// The helper's file name, beside the app and in the holders' copy.
pub const HELPER: &str = if cfg!(windows) { "manifold-askpass.exe" } else { "manifold-askpass" };

/// Where a helper is, asked when a spawn needs it (#844).
pub type HelperAt = Box<dyn Fn() -> Option<PathBuf> + Send + Sync>;
/// Where a pane's programs find the helper instead (#806), set once.
static HELPER_COPY: OnceLock<HelperAt> = OnceLock::new();

/// From now on [`installed_helper`] is what `copy` gives (the holders' copy of the helper), while
/// it gives one. Once per process; a second call changes nothing.
pub fn run_helper_from(copy: impl Fn() -> Option<PathBuf> + Send + Sync + 'static) {
    let _ = HELPER_COPY.set(Box::new(copy));
}

/// The helper a pane's programs run: the copy [`run_helper_from`] names, so an update (or an
/// AppImage's mount going away) never pulls it from under a kept pane; else [`app_helper`].
pub fn installed_helper() -> Option<PathBuf> {
    HELPER_COPY.get().and_then(|copy| copy()).or_else(app_helper)
}

/// The helper next to the app's own executable, if it is there: what a file outside the data
/// folder names (Codex's config), which outlives every copy.
pub fn app_helper() -> Option<PathBuf> {
    let helper = std::env::current_exe().ok()?.with_file_name(HELPER);
    helper.is_file().then_some(helper)
}

/// How long `ssh -V` may take before it is killed.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// `ssh -V`, bounded: it prints to stderr. One that does not end in time is killed.
pub fn probe_ssh_version(ssh: &Path) -> String {
    probe_output(Command::new(ssh).arg("-V"), PROBE_TIMEOUT)
}

/// What `cmd` printed (stderr, then stdout, each read on a thread of its own), or `""` when it
/// could not run or did not end within `timeout`; then it is killed, never left running.
fn probe_output(cmd: &mut Command, timeout: Duration) -> String {
    let Some((_, out, err)) = run_bounded(cmd, timeout, 64 * 1024) else { return String::new() };
    let mut text = String::from_utf8_lossy(&err).into_owned();
    text.push_str(&String::from_utf8_lossy(&out));
    text
}

/// One spawn's lease: merge `env` into the ssh process's environment before the spawn, and take
/// `remove` out of it.
pub struct SpawnLease {
    pub token: String,
    pub env: Vec<(&'static str, String)>,
    pub remove: &'static [&'static str],
}

/// Askpass for the whole app: one broker, the `ssh -V` verdicts. Which helper a lease names is
/// its spawn's to say.
pub struct Askpass {
    broker: Arc<Broker>,
    server: Option<Server>,
    env: PathEnv,
    probe: Probe,
    /// Per ssh binary: the verdict once known, `None` while its probe runs.
    verdicts: Arc<Mutex<HashMap<PathBuf, Option<bool>>>>,
}

impl Askpass {
    /// The broker on its pipe (socket in `dir` elsewhere). It asks nothing about the helper: the
    /// holders' copy of it may still be on its way, and the start must not wait for it (#844). So
    /// it listens even where no helper turns up later. A broker that cannot listen, or no helper
    /// at a spawn, means no lease for it: that pane asks as before.
    pub fn start(dir: &Path, env: PathEnv, probe: Probe) -> Askpass {
        let broker = Arc::new(Broker::new(Opts::default()));
        let server = listen(broker.clone(), dir).ok();
        Askpass { broker, server, env, probe, verdicts: Arc::default() }
    }

    /// Starts (or joins) the `ssh -V` probe of `ssh`; [`Askpass::wait_warm`] waits for its verdict.
    pub fn warm(&self, ssh: &Path) {
        let mut verdicts = self.verdicts.lock().unwrap_or_else(PoisonError::into_inner);
        if verdicts.contains_key(ssh) {
            return;
        }
        verdicts.insert(ssh.to_path_buf(), None);
        let (key, probe, all) = (ssh.to_path_buf(), self.probe.clone(), self.verdicts.clone());
        let spawned = thread::Builder::new().name("askpass-probe".into()).spawn(move || {
            let ok = supports_askpass_require(parse_openssh_version(&probe(&key)));
            all.lock().unwrap_or_else(PoisonError::into_inner).insert(key, Some(ok));
        });
        if spawned.is_err() {
            // No probe, no verdict: this binary gets no lease (the spawn path never panics).
            verdicts.insert(ssh.to_path_buf(), Some(false));
        }
    }

    /// The verdict for `ssh`, waiting for its probe up to `max` (tests and startup).
    pub fn wait_warm(&self, ssh: &Path, max: Duration) -> Option<bool> {
        self.warm(ssh);
        let deadline = Instant::now() + max;
        loop {
            let known =
                self.verdicts.lock().unwrap_or_else(PoisonError::into_inner).get(ssh).copied();
            match known.flatten() {
                Some(ok) => return Some(ok),
                None if Instant::now() >= deadline => return None,
                None => thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    /// The verdict now; the first sight of a binary starts its probe and says no for now.
    fn supported(&self, ssh: &Path) -> bool {
        self.warm(ssh);
        self.verdicts.lock().unwrap_or_else(PoisonError::into_inner).get(ssh) == Some(&Some(true))
    }

    /// A lease for one ssh spawn with `args` (the pane's exact ssh arguments), or `None` when askpass
    /// cannot be used for it. `helper` is the one the spawn looked up for all it runs (#852): a
    /// pane's relay runs it too. `password_enc` is the profile's stored password, `decrypt` turns
    /// it into the secret at the moment of the answer, never before. `profile_key` is the
    /// profile's own key file: required, so no call site leaves it out by accident (a key that went
    /// missing here would quietly stop its stored passphrase from being answered).
    pub fn lease(
        &self,
        ssh: &Path,
        args: &[String],
        helper: Option<&Path>,
        password_enc: Option<&str>,
        profile_key: Option<&str>,
        decrypt: impl FnOnce(&str) -> Option<Zeroizing<String>> + Send + 'static,
    ) -> Option<SpawnLease> {
        let enc = password_enc.filter(|p| !p.is_empty())?.to_owned();
        let server = self.server.as_ref()?;
        // A listener that gave up has left its pipe name free for anyone to take.
        if !server.is_alive() || !self.supported(ssh) {
            return None;
        }
        let helper = helper.filter(|h| h.is_file())?;
        let (ssh, args, env) = (ssh.to_path_buf(), args.to_vec(), self.env.clone());
        let key = profile_key.map(str::to_owned);
        let token = self.broker.lease(
            move || resolve_target(&ssh, &args, &env, key.as_deref()),
            Box::new(move || decrypt(&enc)),
        )?;
        let env = lease_env(&helper.to_string_lossy(), server.address(), &token).to_vec();
        Some(SpawnLease { token, env, remove: &LEASE_ENV_REMOVE })
    }

    /// A lease for an ssh with no terminal (the SFTP browser), naming `helper` as
    /// [`Askpass::lease`] does: every question goes to `prompter`, the profile's stored password
    /// (if any) answers its own prompt once. `None` when askpass cannot be used for `ssh`: that
    /// connection then gets no question answered at all. Released with [`Askpass::cancel`] once the
    /// connection is made or failed.
    #[allow(clippy::too_many_arguments)]
    pub fn lease_asking(
        &self,
        ssh: &Path,
        args: &[String],
        helper: Option<&Path>,
        password_enc: Option<&str>,
        profile_key: Option<&str>,
        decrypt: impl FnOnce(&str) -> Option<Zeroizing<String>> + Send + 'static,
        prompter: crate::Prompter,
    ) -> Option<SpawnLease> {
        let server = self.server.as_ref()?;
        if !server.is_alive() || !self.supported(ssh) {
            return None;
        }
        let helper = helper.filter(|h| h.is_file())?;
        let reveal = password_enc.filter(|p| !p.is_empty()).map(|enc| {
            let enc = enc.to_owned();
            Box::new(move || decrypt(&enc)) as crate::Reveal
        });
        let (ssh, args, env) = (ssh.to_path_buf(), args.to_vec(), self.env.clone());
        let key = profile_key.map(str::to_owned);
        let token = self.broker.lease_asking(
            move || resolve_target(&ssh, &args, &env, key.as_deref()),
            reveal,
            prompter,
        )?;
        let env = lease_env(&helper.to_string_lossy(), server.address(), &token).to_vec();
        Some(SpawnLease { token, env, remove: &LEASE_ENV_REMOVE })
    }

    /// Ties a lease to its pty, so the pty's exit drops it.
    pub fn attach(&self, token: &str, pty: u64) {
        self.broker.attach(token, pty);
    }

    /// [`Broker::bind`]: the ssh of lease `token` is process `pid`.
    pub fn bind(&self, token: &str, pid: u32) {
        self.broker.bind(token, pid);
    }

    /// [`Broker::bind_pty`]: pty `pty` runs process `pid`.
    pub fn bind_pty(&self, pty: u64, pid: u32) {
        self.broker.bind_pty(pty, pid);
    }

    /// The spawn failed: the lease goes.
    pub fn cancel(&self, token: &str) {
        self.broker.release(token);
    }

    pub fn drop_pty(&self, pty: u64) {
        self.broker.drop_pty(pty);
    }

    pub fn broker(&self) -> &Broker {
        &self.broker
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> PathEnv {
        PathEnv {
            windows: cfg!(windows),
            home: "/home/alice".into(),
            program_data: None,
            username: None,
        }
    }

    fn probe(output: &'static str) -> Probe {
        Arc::new(move |_| output.to_owned())
    }

    /// A file that stands in for the helper.
    fn helper(dir: &Path) -> PathBuf {
        let h = dir.join(HELPER);
        std::fs::write(&h, b"").unwrap();
        h
    }

    fn lease(a: &Askpass, enc: Option<&str>, helper: Option<&Path>) -> Option<SpawnLease> {
        let decrypt = |e: &str| Some(Zeroizing::new(e.into()));
        a.lease(Path::new("ssh"), &["host".into()], helper, enc, None, decrypt)
    }

    /// A command that writes `marker` after about two seconds.
    #[cfg(windows)]
    fn late(marker: &Path) -> Command {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        // Raw: cmd.exe does not read the \" escapes Rust puts around inner quotes.
        let line = format!("ping -n 3 127.0.0.1 >nul & echo late> \"{}\"", marker.display());
        c.raw_arg("/c").raw_arg(line);
        c
    }

    /// A command that writes `marker` after about two seconds.
    #[cfg(not(windows))]
    fn late(marker: &Path) -> Command {
        let mut c = Command::new("sh");
        c.arg("-c").arg(format!("sleep 2; touch '{}'", marker.display()));
        c
    }

    /// A probe that does not end in time is killed: what it would do later never happens.
    #[test]
    fn a_probe_past_its_timeout_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let killed = dir.path().join("killed");
        let since = Instant::now();
        assert_eq!(probe_output(&mut late(&killed), Duration::from_millis(300)), "");
        assert!(since.elapsed() < Duration::from_secs(2), "waited {:?}", since.elapsed());
        // The same command given its time does write its marker, so its absence above means
        // something.
        let finished = dir.path().join("finished");
        probe_output(&mut late(&finished), Duration::from_secs(20));
        assert!(finished.exists(), "the command never writes its marker");
        thread::sleep(Duration::from_secs(1));
        assert!(!killed.exists(), "the probe kept running after its timeout");
    }

    #[test]
    fn a_probe_that_ends_gives_what_it_printed() {
        let mut cmd = if cfg!(windows) { Command::new("cmd") } else { Command::new("sh") };
        if cfg!(windows) {
            cmd.args(["/c", "echo OpenSSH_9.5p2 1>&2"]);
        } else {
            cmd.args(["-c", "echo OpenSSH_9.5p2 >&2"]);
        }
        assert!(probe_output(&mut cmd, Duration::from_secs(10)).starts_with("OpenSSH_9.5p2"));
    }

    #[test]
    fn a_lease_carries_the_helper_the_broker_and_its_token_in_the_env() {
        let dir = tempfile::tempdir().unwrap();
        let h = helper(dir.path());
        let a = Askpass::start(&dir.path().join("askpass"), env(), probe("OpenSSH_9.5p2"));
        assert_eq!(a.wait_warm(Path::new("ssh"), Duration::from_secs(5)), Some(true));
        let l = lease(&a, Some("enc"), Some(&h)).expect("a lease");
        let get = |k: &str| l.env.iter().find(|(key, _)| *key == k).map(|(_, v)| v.clone());
        assert_eq!(get("SSH_ASKPASS"), Some(h.to_string_lossy().into_owned()));
        assert_eq!(get("SSH_ASKPASS_REQUIRE").as_deref(), Some("force"));
        assert_eq!(get("MANIFOLD_ASKPASS_TOKEN"), Some(l.token.clone()));
        assert_eq!(l.remove, ["SSH_ASKPASS_PROMPT"]);
        assert_eq!(a.broker().len(), 1);
        a.cancel(&l.token);
        assert!(a.broker().is_empty());
    }

    #[test]
    fn an_ssh_older_than_8_5_gets_no_lease() {
        let dir = tempfile::tempdir().unwrap();
        let old = probe("OpenSSH_8.4p1, OpenSSL 1.1.1k  25 Mar 2021");
        let a = Askpass::start(&dir.path().join("askpass"), env(), old);
        assert_eq!(a.wait_warm(Path::new("ssh"), Duration::from_secs(5)), Some(false));
        assert!(lease(&a, Some("enc"), Some(&helper(dir.path()))).is_none());
    }

    #[test]
    fn until_the_probe_answers_there_is_no_lease() {
        let dir = tempfile::tempdir().unwrap();
        let slow: Probe = Arc::new(|_| {
            thread::sleep(Duration::from_millis(300));
            "OpenSSH_9.5p2".into()
        });
        let a = Askpass::start(&dir.path().join("askpass"), env(), slow);
        let h = helper(dir.path());
        assert!(lease(&a, Some("enc"), Some(&h)).is_none(), "the spawn waited for ssh -V");
        assert_eq!(a.wait_warm(Path::new("ssh"), Duration::from_secs(5)), Some(true));
        assert!(lease(&a, Some("enc"), Some(&h)).is_some());
    }

    #[test]
    fn no_helper_or_no_stored_password_means_no_lease() {
        let dir = tempfile::tempdir().unwrap();
        let a = Askpass::start(&dir.path().join("askpass"), env(), probe("OpenSSH_9.5p2"));
        a.wait_warm(Path::new("ssh"), Duration::from_secs(5));
        assert!(lease(&a, Some("enc"), None).is_none(), "no helper");
        assert!(lease(&a, Some("enc"), Some(&dir.path().join("gone"))).is_none(), "not on disk");
        let ask: crate::Prompter = Arc::new(|_: &str, _: &str| None);
        let decrypt = |e: &str| Some(Zeroizing::new(e.into()));
        let args = ["host".to_owned()];
        let asking = a.lease_asking(Path::new("ssh"), &args, None, Some("enc"), None, decrypt, ask);
        assert!(asking.is_none(), "no helper for an asking lease either");
        assert!(a.broker().is_empty(), "and no token handed out for any of them");
        let h = helper(dir.path());
        assert!(lease(&a, None, Some(&h)).is_none() && lease(&a, Some(""), Some(&h)).is_none());
        assert!(lease(&a, Some("enc"), Some(&h)).is_some());
    }

    /// #806: once the holders' copy is set, a pane's programs get it, not the one beside the app
    /// (which an update replaces); without a copy, the one beside the app as before.
    #[test]
    fn a_pane_runs_the_helper_from_the_copy_once_one_is_set() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static COPIED: AtomicBool = AtomicBool::new(false);
        let copy = std::env::temp_dir().join("bin").join("0.0.1-0123456789abcdef").join(HELPER);
        let given = copy.clone();
        run_helper_from(move || COPIED.load(Ordering::SeqCst).then(|| given.clone()));
        assert_eq!(installed_helper(), app_helper(), "no copy yet");
        COPIED.store(true, Ordering::SeqCst);
        assert_eq!(installed_helper(), Some(copy.clone()));
        run_helper_from(|| None);
        assert_eq!(installed_helper(), Some(copy), "set once");
    }
}
