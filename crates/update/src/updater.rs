//! The updater (Electron's `update-manager.ts`, the part of electron-updater it drives, and
//! `index.ts`'s `verifyStagedInstaller` at 1d9af70f): read the feed, take only a signed and newer
//! offer, download its installer into a folder of this app's own, check the bytes, and run the
//! installer when the app quits or the user asks. On macOS ([`Updater::with_mac`]) the artifact is
//! the dmg, and installing is [`crate::mac`]'s swap of the app's own bundle. Blocking calls: the app runs them off its UI
//! thread and keeps the clock ([`BACKGROUND_POLL`], [`FOCUS_COALESCE`], [`INITIAL_DELAY`]).
//!
//! Every step fails closed: a feed without a valid signature offers nothing, a download is never
//! longer than its signed size, and the installer runs only after the signature, the version and
//! the bytes on disk were checked once more, with the file locked from that check until it has
//! ended.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::feed::{
    Artifact, NoOffer, Offer, RELEASES_URL, SignedBytes, mac_feed_url, release_signature,
    verified_artifact_at, windows_feed_url,
};
use crate::keys::UpdateKeys;
use crate::mac::{BundleInfo, StagingPaths};
use crate::manifest::{StagedVerdict, staged_install_verdict};
use crate::staged;
use crate::status::{Phase, UpdateEvent, UpdateStatus};

/// How often a running app looks again (Electron's `BACKGROUND_POLL_MS`).
pub const BACKGROUND_POLL: Duration = Duration::from_secs(15 * 60);
/// A focus does not look again within this long of the last look (`FOCUS_COALESCE_MS`).
pub const FOCUS_COALESCE: Duration = Duration::from_secs(60);
/// The first look after the start.
pub const INITIAL_DELAY: Duration = Duration::from_secs(8);
/// A feed is a few lines: anything longer is not one.
const FEED_MAX: u64 = 64 * 1024;
/// A `.part` written to within this long is a download still running.
const PART_IN_USE: Duration = Duration::from_secs(60 * 60);

/// Where releases come from and which keys sign them. A debug build may point both elsewhere
/// (`MANIFOLD_UPDATE_URL`, the `…/releases/` address of a test feed, and
/// `MANIFOLD_UPDATE_PUBKEY`, the PEM in base64), so an update can be tried end to end; a release
/// build never reads them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// Ends in `/`.
    pub releases_url: String,
    pub keys: UpdateKeys,
}

impl Endpoint {
    /// A test feed is never checked against the production key: another feed without a key of
    /// its own, or with one that does not parse, leaves no key, so every release is refused.
    pub fn resolve(dev: bool, env: impl Fn(&str) -> Option<String>) -> Endpoint {
        let var = |name: &str| if dev { env(name).filter(|v| !v.is_empty()) } else { None };
        let url = var("MANIFOLD_UPDATE_URL");
        let keys = match var("MANIFOLD_UPDATE_PUBKEY") {
            Some(b64) => {
                let pem = STANDARD.decode(b64.trim()).ok().and_then(|b| String::from_utf8(b).ok());
                UpdateKeys::from_pems(pem.as_deref())
            }
            None if url.is_some() => UpdateKeys::from_pems(None::<&str>),
            None => UpdateKeys::production(),
        };
        let releases_url = match url {
            Some(url) => format!("{}/", url.trim_end_matches('/')),
            None => RELEASES_URL.into(),
        };
        Endpoint { releases_url, keys }
    }
}

/// HTTP for the updater, behind a trait so the engine's tests run without a network.
pub trait Fetch: Send + Sync {
    /// The body at `url` (redirects followed) if it answers 200 with at most `max` bytes.
    fn text(&self, url: &str, max: u64) -> Option<String>;
    /// Streams the body at `url` into `out`, telling `progress` the bytes so far. `false` for
    /// anything but a whole 200 body of at most `max` bytes.
    fn download(
        &self,
        url: &str,
        out: &mut dyn Write,
        max: u64,
        progress: &mut dyn FnMut(u64),
    ) -> bool;
}

/// HTTPS through the system's certificate store and proxy, as the account's transport. A download
/// may take its time while bytes arrive; one that stalls for a minute fails, and so does one still
/// running after an hour (a drip of bytes would hold the look, and every later one, for good).
pub struct HttpFetch {
    agent: ureq::Agent,
}

impl HttpFetch {
    /// HTTPS only, redirects too (#511), but in a debug build, whose test feed may be a local
    /// `http://` one (`MANIFOLD_UPDATE_URL`).
    pub fn new() -> HttpFetch {
        HttpFetch::with_https_only(!cfg!(debug_assertions))
    }

    fn with_https_only(only: bool) -> HttpFetch {
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .timeout_global(Some(Duration::from_secs(60 * 60)))
            .https_only(only)
            .tls_config(tls)
            .build()
            .into();
        HttpFetch { agent }
    }
}

impl Default for HttpFetch {
    fn default() -> Self {
        HttpFetch::new()
    }
}

impl Fetch for HttpFetch {
    fn text(&self, url: &str, max: u64) -> Option<String> {
        let mut res = self.agent.get(url).call().ok()?;
        // ureq's limit refuses the read that would find the end once `limit` bytes are in, so a
        // body of exactly `max` bytes needs one more.
        res.body_mut().with_config().limit(max.saturating_add(1)).read_to_string().ok()
    }

    fn download(
        &self,
        url: &str,
        out: &mut dyn Write,
        max: u64,
        progress: &mut dyn FnMut(u64),
    ) -> bool {
        let Ok(mut res) = self.agent.get(url).call() else { return false };
        let mut body = res.body_mut().as_reader();
        let mut buf = vec![0; 1 << 16];
        let mut total = 0u64;
        loop {
            let n = match body.read(&mut buf) {
                Ok(0) => return true,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return false,
            };
            total += n as u64;
            if total > max || out.write_all(&buf[..n]).is_err() {
                return false;
            }
            progress(total);
        }
    }
}

/// Why a look or an install stopped, in a fixed vocabulary (never an error's text, which could
/// carry a local path; Electron's `UpdateInstallFailure`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Feed,
    Signature,
    Download,
    Verify,
    Stage,
    NoUpdate,
    Start,
}

impl Failure {
    pub fn label(self) -> &'static str {
        match self {
            Failure::Feed => "Could not reach the update server. Try again later.",
            Failure::Signature => "The update could not be verified, so it was not installed.",
            Failure::Download => "The download failed. Try again later.",
            Failure::Verify => {
                "The downloaded update did not match its signature, so it was not installed."
            }
            Failure::Stage => "The update could not be prepared for install. Nothing was changed.",
            Failure::NoUpdate => "There is no update to install right now.",
            Failure::Start => "The installer could not be started. Nothing was changed.",
        }
    }
}

/// The installer's arguments (electron-updater's `NsisUpdater`, which the installer also takes
/// from an Electron install updating to this app): silent, as an update, and with `--force-run`
/// the app started again once it is done.
pub fn installer_args(relaunch: bool) -> Vec<&'static str> {
    let mut args = vec!["--updated", "/S"];
    if relaunch {
        args.push("--force-run");
    }
    args
}

/// A downloaded installer and the signature it came with, for the check before it runs.
#[derive(Clone, Debug)]
struct Staged {
    path: PathBuf,
    token: String,
    version: String,
    /// macOS: the bundle copied out of the dmg, ready to swap in. `None` on macOS where the app
    /// cannot replace itself: the dmg then opens on the user's "Restart & update".
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    swap: Option<MacSwap>,
}

/// Where the macOS app runs from, for its install ([`Updater::with_mac`]).
#[derive(Clone, Debug)]
pub struct MacTarget {
    /// This process's executable, the only source of the bundle's path.
    pub exe: PathBuf,
    pub home: PathBuf,
    /// The swap helper's own log.
    pub swap_log: PathBuf,
}

/// A staged macOS bundle: what replaces what, and what it must be. Only macOS reads it.
#[derive(Clone, Debug)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct MacSwap {
    target: PathBuf,
    paths: StagingPaths,
    expected: BundleInfo,
}

struct State {
    status: UpdateStatus,
    staged: Option<Staged>,
    checking: bool,
    last_check: Option<Instant>,
}

/// Ends a look, also one that panicked: `checking` left set would return every later look at once.
struct CheckDone<'a>(&'a Updater);

impl Drop for CheckDone<'_> {
    fn drop(&mut self) {
        self.0.lock().checking = false;
    }
}

/// The updater of a running app. Its installers wait in `dir`, a folder only this app writes.
pub struct Updater {
    current: String,
    endpoint: Endpoint,
    dir: PathBuf,
    net: Box<dyn Fetch>,
    /// One line for `updates.log`.
    log: Box<dyn Fn(&str) + Send + Sync>,
    /// Every new status, for the views.
    on_status: Box<dyn Fn(&UpdateStatus) + Send + Sync>,
    /// macOS: the dmg, and the swap.
    mac: Option<MacTarget>,
    state: Mutex<State>,
}

impl Updater {
    pub fn new(
        current: &str,
        endpoint: Endpoint,
        dir: PathBuf,
        net: Box<dyn Fetch>,
        log: Box<dyn Fn(&str) + Send + Sync>,
        on_status: Box<dyn Fn(&UpdateStatus) + Send + Sync>,
    ) -> Updater {
        let state = State {
            status: UpdateStatus::idle(current, None),
            staged: None,
            checking: false,
            last_check: None,
        };
        Updater {
            current: current.to_owned(),
            endpoint,
            dir,
            net,
            log,
            on_status,
            mac: None,
            state: Mutex::new(state),
        }
    }

    /// The macOS updater: `latest-mac.yml`, the dmg, and the swap of the bundle `mac.exe` runs in.
    pub fn with_mac(mut self, mac: MacTarget) -> Updater {
        self.mac = Some(mac);
        self
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn status(&self) -> UpdateStatus {
        self.lock().status.clone()
    }

    /// An installer is staged and the status says so: a quit installs it. A newer version on its
    /// way, or its failed download, holds the older one back (Electron's `isDownloaded`).
    pub fn is_downloaded(&self) -> bool {
        let state = self.lock();
        state.staged.is_some() && state.status.phase == Phase::Downloaded
    }

    fn apply(&self, ev: UpdateEvent) {
        let status = {
            let mut state = self.lock();
            state.status = state.status.reduce(ev);
            state.status.clone()
        };
        let version = status.new_version.as_deref().map_or(String::new(), |v| format!(" ({v})"));
        (self.log)(&format!("status -> {:?}{version}", status.phase));
        (self.on_status)(&status);
    }

    /// Looks at the feed and, for a newer signed release, downloads and stages its installer. One
    /// look at a time: a call while one runs returns at once.
    pub fn check(&self) {
        {
            let mut state = self.lock();
            if state.checking {
                return;
            }
            state.checking = true;
            state.last_check = Some(Instant::now());
        }
        let _done = CheckDone(self);
        self.apply(UpdateEvent::Checking);
        if let Err(failure) = self.look() {
            (self.log)(&format!("check failed: {failure:?}"));
            self.apply(UpdateEvent::Error(failure.label()));
        }
    }

    /// [`Updater::check`] on a window's focus, unless the last look is less than
    /// [`FOCUS_COALESCE`] ago.
    pub fn check_on_focus(&self) {
        if self.lock().last_check.is_some_and(|t| t.elapsed() < FOCUS_COALESCE) {
            return;
        }
        self.check();
    }

    fn look(&self) -> Result<(), Failure> {
        let base = &self.endpoint.releases_url;
        let (url, kind) = match self.mac {
            Some(_) => (mac_feed_url(base), Artifact::MacDmg),
            None => (windows_feed_url(base), Artifact::WindowsInstaller),
        };
        let feed = self.net.text(&url, FEED_MAX).ok_or(Failure::Feed)?;
        let keys = &self.endpoint.keys;
        let found = verified_artifact_at(kind, base, &feed, &self.current, keys);
        let offer = match found {
            Ok(offer) => offer,
            Err(NoOffer::NotNewer) => {
                self.remove_mac_leftovers();
                self.apply(UpdateEvent::NotAvailable);
                return Ok(());
            }
            Err(no) => {
                (self.log)(&format!("no offer: {no:?}"));
                return Err(Failure::Signature);
            }
        };
        let token = release_signature(&feed).ok_or(Failure::Signature)?;
        let bytes = &offer.signed_bytes;
        self.apply(UpdateEvent::Available(offer.version.clone()));
        let path = self.dir.join(&offer.file_name);
        let intact = staged::verify(&path, &bytes.sha512, bytes.size).ok().flatten().is_some();
        // Staged by an earlier look of this run: nothing to download or copy again.
        if intact && self.lock().staged.as_ref().is_some_and(|s| s.version == offer.version) {
            self.apply(UpdateEvent::Downloaded(offer.version));
            return Ok(());
        }
        // Downloaded before a restart and still intact: no second download.
        if !intact {
            self.download(&offer, bytes, &path)?;
        }
        self.remove_all_but(&path);
        let swap = match &self.mac {
            Some(mac) => self.stage_mac(mac, &path, &offer.version)?,
            None => None,
        };
        let version = offer.version.clone();
        self.lock().staged = Some(Staged { path, token, version, swap });
        self.apply(UpdateEvent::Downloaded(offer.version));
        Ok(())
    }

    /// Copies the app bundle out of the verified dmg into the staging folder beside the running
    /// bundle and checks the copy is the signed release; `None` where this run cannot replace its
    /// bundle ([`crate::mac::OpenDmg`]), or the new name's bundle would go where one stands
    /// already.
    #[cfg(target_os = "macos")]
    fn stage_mac(
        &self,
        mac: &MacTarget,
        dmg: &Path,
        version: &str,
    ) -> Result<Option<MacSwap>, Failure> {
        use crate::mac::{
            STAGED_MARKER, app_bundle_from_exe, bundle_in_dmg, finished_copy_verdict,
        };
        use crate::mac::{io, self_install_mode, stage, staged_bundle_verdict, staging_paths};

        let bundle = app_bundle_from_exe(&mac.exe);
        if let Err(why) = self_install_mode(bundle.as_deref(), &mac.home, io::is_writable) {
            (self.log)(&format!("cannot replace this install ({why:?}): the dmg opens instead"));
            return Ok(None);
        }
        let Some(target) = bundle else { return Ok(None) };
        let own = io::bundle_info(&target).filter(|i| !i.bundle_id.is_empty());
        let Some(own) = own else {
            (self.log)("stage refused: the running app's Info.plist cannot be read");
            return Err(Failure::Stage);
        };
        let paths = staging_paths(&target);
        let expected = BundleInfo { version: version.to_owned(), bundle_id: own.bundle_id };
        let marker = paths.root.join(STAGED_MARKER);
        // Where the staged copy goes, by its own bundle id: `None` while a bundle of the new name
        // stands there already (never replaced; the dmg opens instead).
        let swap = |found: &BundleInfo, staged: &str| {
            let dest = crate::mac::swap_destination(&target, &expected.bundle_id, &found.bundle_id);
            if dest != target && fs::symlink_metadata(&dest).is_ok() {
                (self.log)(&format!(
                    "{version} {staged}, but Trunkr.app is there already: the dmg opens instead"
                ));
                return None;
            }
            let when = if dest == target { "quit" } else { "Restart & update" };
            (self.log)(&format!("{version} {staged}: swaps in on {when}"));
            let (target, paths, expected) = (target.clone(), paths.clone(), expected.clone());
            Some(MacSwap { target, paths, expected })
        };
        // Another run of this bundle (another data folder) staged it already and may swap it in
        // at its quit: taken as it is, never copied over (#414).
        let mark = fs::read_to_string(&marker).ok();
        let found = io::bundle_info(&paths.incoming);
        if finished_copy_verdict(mark.as_deref(), found.as_ref(), &expected, &self.current).is_ok()
            && let Some(found) = &found
        {
            return Ok(swap(found, "was staged beside the app already"));
        }
        // An earlier staging lives in this folder: forgotten before the folder is touched.
        self.lock().staged = None;
        let copy = |to: &Path| {
            let mount = io::attach(dmg).map_err(|e| format!("attach: {e}"))?;
            let Some(src) = bundle_in_dmg(mount.path()) else {
                return Err("the dmg holds no app bundle".to_owned());
            };
            io::copy_bundle(&src, to).map_err(|e| format!("copy: {e}"))
        };
        let verify = |at: &Path| {
            staged_bundle_verdict(io::bundle_info(at).as_ref(), &expected, &self.current)
                .map_err(|why| format!("staged bundle refused: {why:?}"))
        };
        if let Err(why) = stage(&paths, version, std::process::id(), copy, verify) {
            (self.log)(&format!("stage refused: {why}"));
            return Err(Failure::Stage);
        }
        let Some(found) = io::bundle_info(&paths.incoming) else {
            (self.log)("stage refused: the staged bundle cannot be read");
            return Err(Failure::Stage);
        };
        Ok(swap(&found, "staged beside the app"))
    }

    /// Elsewhere nothing can be swapped: the dmg is all there is.
    #[cfg(not(target_os = "macos"))]
    fn stage_mac(&self, _: &MacTarget, _: &Path, _: &str) -> Result<Option<MacSwap>, Failure> {
        Ok(None)
    }

    /// What an interrupted macOS install left beside the bundle (a crash mid-copy, a helper that
    /// gave up), once there is nothing newer: otherwise only the next install would clear it.
    /// Another run of the bundle (another data folder) may stage or swap there right now: only
    /// what no running process works on goes, and nothing where it is
    /// ([`crate::mac::clear_leftovers`]).
    fn remove_mac_leftovers(&self) {
        #[cfg(target_os = "macos")]
        if let Some(mac) = &self.mac
            && self.lock().staged.is_none()
            && let Some(bundle) = crate::mac::app_bundle_from_exe(&mac.exe)
            && crate::mac::self_install_mode(Some(&bundle), &mac.home, crate::mac::io::is_writable)
                .is_ok()
        {
            let root = crate::mac::staging_paths(&bundle).root;
            if crate::mac::clear_leftovers(&root, &crate::mac::io::alive) {
                (self.log)("removed what an earlier install left beside the app");
            }
        }
    }

    fn download(&self, offer: &Offer, bytes: &SignedBytes, path: &Path) -> Result<(), Failure> {
        fs::create_dir_all(&self.dir).map_err(|_| Failure::Stage)?;
        let mut part_name = path.as_os_str().to_owned();
        // Per process: two running instances must not write into one part file.
        part_name.push(format!(".{}.part", std::process::id()));
        let part = PathBuf::from(part_name);
        let mut file = File::create(&part).map_err(|_| Failure::Stage)?;
        let mut shown = 0;
        let mut progress = |n: u64| {
            let percent = u8::try_from(n.saturating_mul(100) / bytes.size.max(1)).unwrap_or(100);
            if percent != shown {
                shown = percent;
                self.apply(UpdateEvent::Progress(percent));
            }
        };
        let done = self.net.download(&offer.download_url, &mut file, bytes.size, &mut progress)
            && file.sync_all().is_ok();
        drop(file);
        if !done {
            let _ = fs::remove_file(&part);
            return Err(Failure::Download);
        }
        // A corrupt file of the same name from an earlier try goes first: a rename does not
        // replace on Windows.
        let _ = fs::remove_file(path);
        fs::rename(&part, path).map_err(|_| Failure::Stage)?;
        match staged::verify(path, &bytes.sha512, bytes.size) {
            Ok(Some(_)) => Ok(()),
            _ => {
                let _ = fs::remove_file(path);
                Err(Failure::Verify)
            }
        }
    }

    /// Clears `dir` of everything but `keep`: older installers, a broken download. A `.part`
    /// written to in the last hour stays: the folder is shared by every data folder's app, and
    /// this process's own is renamed or gone by now, so it is another one's download running.
    fn remove_all_but(&self, keep: &Path) {
        let Ok(entries) = fs::read_dir(&self.dir) else { return };
        for entry in entries.flatten().filter(|e| e.path() != keep) {
            if entry.file_name().to_string_lossy().ends_with(".part") && written_lately(&entry) {
                continue;
            }
            let _ = fs::remove_file(entry.path());
        }
    }

    /// Runs the staged installer ([`installer_args`]) once its signature, its version and its
    /// bytes on disk check out again; the file stays locked from that check until the installer
    /// has ended ([`staged::Verified::hand_to`]). The app quits right after: the installer waits
    /// for it.
    pub fn install(&self, relaunch: bool) -> Result<(), Failure> {
        let staged = self.lock().staged.clone().ok_or(Failure::NoUpdate)?;
        let keys = &self.endpoint.keys;
        let verdict = staged_install_verdict(Some(&staged.token), &self.current, keys);
        let StagedVerdict::Install { sha512, size } = verdict else {
            (self.log)(&format!("install refused: {verdict:?}"));
            return Err(Failure::Signature);
        };
        let Ok(Some(held)) = staged::verify(&staged.path, &sha512, size) else {
            (self.log)("install refused: the staged installer does not match its signature");
            self.lock().staged = None;
            return Err(Failure::Verify);
        };
        if let Some(mac) = &self.mac {
            drop(held);
            return self.install_mac(mac, &staged, relaunch);
        }
        let started = Command::new(&staged.path)
            .args(installer_args(relaunch))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .and_then(|mut child| {
                let handed = held.hand_to(&child);
                // Never an installer that runs without the lock.
                if handed.is_err() {
                    let _ = child.kill();
                }
                handed
            });
        match started {
            Ok(_) => {
                (self.log)(&format!("installer started (relaunch: {relaunch})"));
                Ok(())
            }
            Err(e) => {
                (self.log)(&format!("installer did not start: {}", e.kind()));
                Err(Failure::Start)
            }
        }
    }
}

impl Updater {
    /// macOS: the staged bundle checked once more, then the helper that swaps it in once this
    /// process is gone. Where nothing was staged, "Restart & update" opens the verified dmg, and an
    /// ordinary quit leaves it for later.
    #[cfg(target_os = "macos")]
    fn install_mac(&self, mac: &MacTarget, staged: &Staged, relaunch: bool) -> Result<(), Failure> {
        use crate::mac::{STAGED_MARKER, WAIT_TICKS, finished_copy_verdict, io, swap_command};

        let Some(swap) = &staged.swap else {
            if !relaunch {
                (self.log)("the dmg waits for Restart & update");
                return Ok(());
            }
            return match io::open_dmg(&staged.path) {
                Ok(()) => {
                    (self.log)("opened the verified dmg");
                    Ok(())
                }
                Err(e) => {
                    (self.log)(&format!("the dmg did not open: {}", e.kind()));
                    Err(Failure::Start)
                }
            };
        };
        // Whole, too: another run of this bundle may be copying over it right now (#414).
        let mark = fs::read_to_string(swap.paths.root.join(STAGED_MARKER)).ok();
        let found = io::bundle_info(&swap.paths.incoming);
        let verdict =
            finished_copy_verdict(mark.as_deref(), found.as_ref(), &swap.expected, &self.current);
        let found = match (verdict, found) {
            (Ok(_), Some(found)) => found,
            (verdict, _) => {
                (self.log)(&format!(
                    "install refused: the staged bundle no longer checks out ({verdict:?})"
                ));
                self.lock().staged = None;
                return Err(Failure::Verify);
            }
        };
        let Some(dest) = mac_swap_dest(swap, &found, relaunch) else {
            (self.log)("the new name waits for Restart & update");
            return Ok(());
        };
        let open = Path::new("/usr/bin/open");
        let pid = std::process::id();
        let Some((program, args)) = swap_command(
            pid,
            &swap.target,
            &dest,
            &swap.paths,
            relaunch,
            &mac.swap_log,
            WAIT_TICKS,
            open,
        ) else {
            (self.log)("install refused: the staging folder is not the app's own");
            return Err(Failure::Stage);
        };
        match io::spawn_detached(&program, &args) {
            Ok(()) => {
                (self.log)(&format!("swap helper started (relaunch: {relaunch})"));
                Ok(())
            }
            Err(e) => {
                (self.log)(&format!("swap helper did not start: {}", e.kind()));
                Err(Failure::Start)
            }
        }
    }

    /// Off macOS a dmg cannot be installed.
    #[cfg(not(target_os = "macos"))]
    fn install_mac(&self, _: &MacTarget, _: &Staged, _: bool) -> Result<(), Failure> {
        Err(Failure::Start)
    }
}

/// Where [`Updater::install_mac`] swaps the staged bundle in, worked out again from the bundle it
/// has just checked. `None` while a bundle of the new name waits for "Restart & update": an
/// ordinary quit would rename the app with nothing opening, so the Dock's `Manifold` would just be
/// gone (#1125).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn mac_swap_dest(swap: &MacSwap, found: &BundleInfo, relaunch: bool) -> Option<PathBuf> {
    let dest =
        crate::mac::swap_destination(&swap.target, &swap.expected.bundle_id, &found.bundle_id);
    (dest == swap.target || relaunch).then_some(dest)
}

/// Whether `entry` was written to within [`PART_IN_USE`], or ahead of a clock set back since.
fn written_lately(entry: &fs::DirEntry) -> bool {
    let Ok(at) = entry.metadata().and_then(|m| m.modified()) else { return false };
    at.elapsed().ok().is_none_or(|age| age < PART_IN_USE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::ReleaseManifest;
    use crate::manifest::testing::Signer;
    use crate::status::Phase;
    use ring::digest::{SHA512, digest};
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BASE: &str = "https://feed.test/releases/";
    const INSTALLER: &[u8] = b"pretend this is an installer";

    fn sha512(bytes: &[u8]) -> String {
        STANDARD.encode(digest(&SHA512, bytes))
    }

    /// A feed as electron-builder writes it, its signature over `version` and `bytes`.
    fn feed(signer: &Signer, version: &str, bytes: &[u8]) -> String {
        let size = bytes.len() as u64;
        let m = ReleaseManifest { version: version.into(), sha512: sha512(bytes), size };
        let name = format!("Manifold-{version}-setup.exe");
        let (hash, token) = (m.sha512.clone(), signer.token(&m));
        [
            format!("version: {version}"),
            "files:".into(),
            format!("  - url: {name}"),
            format!("    sha512: {hash}"),
            format!("    size: {size}"),
            format!("path: {name}"),
            format!("sha512: {hash}"),
            format!("releaseSignature: {token}"),
            String::new(),
        ]
        .join("\n")
    }

    /// URLs and their bodies; counts the downloads.
    #[derive(Default)]
    struct FakeNet {
        bodies: HashMap<String, Vec<u8>>,
        downloads: Arc<AtomicUsize>,
    }

    impl Fetch for FakeNet {
        fn text(&self, url: &str, max: u64) -> Option<String> {
            let body = self.bodies.get(url).filter(|b| b.len() as u64 <= max)?;
            String::from_utf8(body.clone()).ok()
        }

        fn download(
            &self,
            url: &str,
            out: &mut dyn Write,
            max: u64,
            progress: &mut dyn FnMut(u64),
        ) -> bool {
            self.downloads.fetch_add(1, Ordering::SeqCst);
            let Some(body) = self.bodies.get(url) else { return false };
            if body.len() as u64 > max || out.write_all(body).is_err() {
                return false;
            }
            progress(body.len() as u64);
            true
        }
    }

    struct Rig {
        updater: Updater,
        downloads: Arc<AtomicUsize>,
        seen: Arc<Mutex<Vec<Phase>>>,
        dir: tempfile::TempDir,
    }

    /// An updater at 0.57.0 whose feed says `feed` and serves `installer` for 0.58.0.
    fn rig(signer: &Signer, feed_text: String, installer: &[u8]) -> Rig {
        let mut net = FakeNet::default();
        net.bodies.insert(windows_feed_url(BASE), feed_text.into_bytes());
        let url = format!("{BASE}download/v0.58.0/Manifold-0.58.0-setup.exe");
        net.bodies.insert(url, installer.to_vec());
        let downloads = net.downloads.clone();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint { releases_url: BASE.into(), keys: signer.keys() };
        let updater = Updater::new(
            "0.57.0",
            endpoint,
            dir.path().join("pending"),
            Box::new(net),
            Box::new(|_: &str| {}),
            Box::new(move |s: &UpdateStatus| record.lock().unwrap().push(s.phase)),
        );
        Rig { updater, downloads, seen, dir }
    }

    fn staged_file(r: &Rig) -> PathBuf {
        r.dir.path().join("pending").join("Manifold-0.58.0-setup.exe")
    }

    /// A macOS feed for 0.58.0 and its dmg, signed by `signer`.
    fn mac_feed(signer: &Signer, dmg: &[u8]) -> String {
        let size = dmg.len() as u64;
        let m = ReleaseManifest { version: "0.58.0".into(), sha512: sha512(dmg), size };
        let name = "Manifold-0.58.0-universal.dmg";
        let hash = m.sha512.clone();
        format!(
            "version: 0.58.0\nfiles:\n  - url: {name}\n    sha512: {hash}\n    size: {size}\npath: {name}\nsha512: {hash}\nreleaseSignature: {}\n",
            signer.token(&m)
        )
    }

    /// A macOS updater at 0.57.0 whose executable is no bundle: it stages no swap, whatever the
    /// machine, and the dmg waits for "Restart & update".
    fn mac_rig(net: FakeNet, signer: &Signer) -> (Updater, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint { releases_url: BASE.into(), keys: signer.keys() };
        let mac = MacTarget {
            exe: dir.path().join("manifold-native"),
            home: dir.path().into(),
            swap_log: dir.path().join("mac-swap.log"),
        };
        let updater = Updater::new(
            "0.57.0",
            endpoint,
            dir.path().join("pending"),
            Box::new(net),
            Box::new(|_: &str| {}),
            Box::new(|_: &UpdateStatus| {}),
        )
        .with_mac(mac);
        (updater, dir)
    }

    #[test]
    fn the_mac_updater_reads_its_own_feed_and_downloads_the_dmg() {
        let signer = Signer::new(1);
        let dmg: &[u8] = b"pretend this is a dmg";
        let mut net = FakeNet::default();
        net.bodies.insert(mac_feed_url(BASE), mac_feed(&signer, dmg).into_bytes());
        // The Windows feed of the same release is not the Mac's.
        net.bodies.insert(windows_feed_url(BASE), feed(&signer, "0.59.0", INSTALLER).into_bytes());
        let url = format!("{BASE}download/v0.58.0/Manifold-0.58.0-universal.dmg");
        net.bodies.insert(url, dmg.to_vec());
        let downloads = net.downloads.clone();
        let (updater, dir) = mac_rig(net, &signer);
        updater.check();
        let status = updater.status();
        assert_eq!(status.phase, Phase::Downloaded);
        assert_eq!(status.new_version.as_deref(), Some("0.58.0"));
        let staged = dir.path().join("pending").join("Manifold-0.58.0-universal.dmg");
        assert_eq!(fs::read(&staged).unwrap(), dmg);
        // A second look finds it staged: no second download.
        updater.check();
        assert_eq!(downloads.load(Ordering::SeqCst), 1);
        assert!(updater.is_downloaded());
    }

    /// The real tools: a dmg holding `Manifold.app` 0.58.0, and the running app 0.57.0 in an
    /// Applications folder of a throwaway home. The new bundle is copied out and stands beside it.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_update_is_staged_beside_the_running_app() {
        use std::process::Command;

        fn bundle(at: &Path, version: &str) {
            fs::create_dir_all(at.join("Contents/MacOS")).unwrap();
            let plist = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
                 <key>CFBundleIdentifier</key><string>com.manifold.app</string>\
                 <key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>\n"
            );
            fs::write(at.join("Contents/Info.plist"), plist).unwrap();
            fs::write(at.join("Contents/MacOS/manifold-native"), version).unwrap();
        }

        let home = tempfile::tempdir().unwrap();
        let running = home.path().join("Applications/Manifold.app");
        bundle(&running, "0.57.0");
        let source = home.path().join("dmg-source");
        bundle(&source.join("Manifold.app"), "0.58.0");
        let dmg_path = home.path().join("built.dmg");
        let made = Command::new("/usr/bin/hdiutil")
            .args(["create", "-quiet", "-volname", "Manifold", "-format", "UDZO", "-srcfolder"])
            .arg(&source)
            .arg(&dmg_path)
            .status()
            .unwrap();
        assert!(made.success(), "hdiutil create");
        let dmg = fs::read(&dmg_path).unwrap();

        let signer = Signer::new(1);
        let mut net = FakeNet::default();
        net.bodies.insert(mac_feed_url(BASE), mac_feed(&signer, &dmg).into_bytes());
        let url = format!("{BASE}download/v0.58.0/Manifold-0.58.0-universal.dmg");
        net.bodies.insert(url, dmg);
        let bodies = net.bodies.clone();
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let journal = lines.clone();
        let endpoint = Endpoint { releases_url: BASE.into(), keys: signer.keys() };
        let mac = MacTarget {
            exe: running.join("Contents/MacOS/manifold-native"),
            home: home.path().into(),
            swap_log: home.path().join("mac-swap.log"),
        };
        let updater = Updater::new(
            "0.57.0",
            endpoint,
            home.path().join("pending"),
            Box::new(net),
            Box::new(move |l: &str| journal.lock().unwrap().push(l.to_owned())),
            Box::new(|_: &UpdateStatus| {}),
        )
        .with_mac(mac.clone());
        updater.check();
        assert_eq!(updater.status().phase, Phase::Downloaded, "{:?}", lines.lock().unwrap());
        let incoming = home.path().join("Applications/.manifold-update/incoming.app");
        let staged = fs::read_to_string(incoming.join("Contents/MacOS/manifold-native")).unwrap();
        assert_eq!(staged, "0.58.0");
        // The running app is untouched until the swap at quit.
        let running_now = fs::read_to_string(running.join("Contents/MacOS/manifold-native"));
        assert_eq!(running_now.unwrap(), "0.57.0");

        // A second run of this bundle (another data folder) takes that finished copy as it is:
        // copying over it could hand the first run half a bundle to swap in (#414).
        let left = incoming.join("Contents/left-by-the-first-run");
        fs::write(&left, "").unwrap();
        let endpoint = Endpoint { releases_url: BASE.into(), keys: signer.keys() };
        let second = Updater::new(
            "0.57.0",
            endpoint,
            home.path().join("pending-2"),
            Box::new(FakeNet { bodies, ..FakeNet::default() }),
            Box::new(|_: &str| {}),
            Box::new(|_: &UpdateStatus| {}),
        )
        .with_mac(mac);
        second.check();
        assert_eq!(second.status().phase, Phase::Downloaded);
        assert!(left.exists(), "the second run copied over the first one's staged bundle");
    }

    /// #1125, the real tools: the rename release's dmg holds `Trunkr.app` with the new bundle id.
    /// It is staged beside the running `Manifold.app` and goes in as `Trunkr.app`; with a
    /// `Trunkr.app` there already, nothing is swapped and the dmg opens instead.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_update_to_the_new_name_goes_in_as_trunkr_app() {
        use crate::mac::{SUCCESSOR_BUNDLE_ID, SUCCESSOR_BUNDLE_NAME};
        use std::process::Command;

        fn bundle(at: &Path, id: &str, version: &str) {
            fs::create_dir_all(at.join("Contents/MacOS")).unwrap();
            let plist = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
                 <key>CFBundleIdentifier</key><string>{id}</string>\
                 <key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>\n"
            );
            fs::write(at.join("Contents/Info.plist"), plist).unwrap();
            fs::write(at.join("Contents/MacOS/trunkr"), version).unwrap();
        }

        let home = tempfile::tempdir().unwrap();
        let running = home.path().join("Applications/Manifold.app");
        bundle(&running, "com.manifold.app", "0.57.0");
        let source = home.path().join("dmg-source");
        bundle(&source.join(SUCCESSOR_BUNDLE_NAME), SUCCESSOR_BUNDLE_ID, "0.58.0");
        let dmg_path = home.path().join("built.dmg");
        let made = Command::new("/usr/bin/hdiutil")
            .args(["create", "-quiet", "-volname", "Trunkr", "-format", "UDZO", "-srcfolder"])
            .arg(&source)
            .arg(&dmg_path)
            .status()
            .unwrap();
        assert!(made.success(), "hdiutil create");
        let dmg = fs::read(&dmg_path).unwrap();

        let signer = Signer::new(1);
        let mut net = FakeNet::default();
        net.bodies.insert(mac_feed_url(BASE), mac_feed(&signer, &dmg).into_bytes());
        let url = format!("{BASE}download/v0.58.0/Manifold-0.58.0-universal.dmg");
        net.bodies.insert(url, dmg);
        let bodies = net.bodies.clone();
        let mac = MacTarget {
            exe: running.join("Contents/MacOS/manifold-native"),
            home: home.path().into(),
            swap_log: home.path().join("mac-swap.log"),
        };
        let updater = |pending: &str, net: FakeNet| {
            let endpoint = Endpoint { releases_url: BASE.into(), keys: signer.keys() };
            Updater::new(
                "0.57.0",
                endpoint,
                home.path().join(pending),
                Box::new(net),
                Box::new(|_: &str| {}),
                Box::new(|_: &UpdateStatus| {}),
            )
            .with_mac(mac.clone())
        };
        let first = updater("pending", net);
        first.check();
        assert_eq!(first.status().phase, Phase::Downloaded);
        let incoming = home.path().join("Applications/.manifold-update/incoming.app");
        let staged = fs::read_to_string(incoming.join("Contents/MacOS/trunkr")).unwrap();
        assert_eq!(staged, "0.58.0");
        let swap = first.lock().staged.as_ref().and_then(|s| s.swap.clone()).unwrap();
        let found = crate::mac::io::bundle_info(&incoming).unwrap();
        let trunkr = home.path().join("Applications").join(SUCCESSOR_BUNDLE_NAME);
        assert_eq!(mac_swap_dest(&swap, &found, true), Some(trunkr));
        assert_eq!(mac_swap_dest(&swap, &found, false), None);

        // Somebody's own Trunkr.app beside it is never replaced: the dmg opens instead.
        fs::create_dir_all(home.path().join("Applications/Trunkr.app")).unwrap();
        let second = updater("pending-2", FakeNet { bodies, ..FakeNet::default() });
        second.check();
        assert_eq!(second.status().phase, Phase::Downloaded);
        assert!(second.lock().staged.as_ref().is_some_and(|s| s.swap.is_none()));
    }

    /// #1125: the new name goes in on "Restart & update" only, so Trunkr is what opens; an
    /// ordinary quit leaves `Manifold.app` as it is and the update staged. An update under the
    /// running app's own id swaps in on either, as before.
    #[test]
    fn a_rename_waits_for_restart_and_update() {
        use crate::mac::{SUCCESSOR_BUNDLE_ID, SUCCESSOR_BUNDLE_NAME, staging_paths};
        let target = PathBuf::from("/Applications/Manifold.app");
        let own = "com.manifold.app";
        let swap = MacSwap {
            target: target.clone(),
            paths: staging_paths(&target),
            expected: BundleInfo { version: "0.58.0".into(), bundle_id: own.into() },
        };
        let found = |id: &str| BundleInfo { version: "0.58.0".into(), bundle_id: id.into() };
        let trunkr = target.with_file_name(SUCCESSOR_BUNDLE_NAME);
        assert_eq!(mac_swap_dest(&swap, &found(SUCCESSOR_BUNDLE_ID), true), Some(trunkr));
        assert_eq!(mac_swap_dest(&swap, &found(SUCCESSOR_BUNDLE_ID), false), None);
        assert_eq!(mac_swap_dest(&swap, &found(own), true), Some(target.clone()));
        assert_eq!(mac_swap_dest(&swap, &found(own), false), Some(target));
    }

    #[test]
    fn a_mac_updater_takes_nothing_from_a_feed_without_a_dmg() {
        let signer = Signer::new(1);
        let mut net = FakeNet::default();
        // A Windows installer under the Mac's manifest name: no dmg, no offer.
        net.bodies.insert(mac_feed_url(BASE), feed(&signer, "0.58.0", INSTALLER).into_bytes());
        let downloads = net.downloads.clone();
        let (updater, _dir) = mac_rig(net, &signer);
        updater.check();
        assert_eq!(updater.status().phase, Phase::Error);
        assert_eq!(downloads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_signed_newer_release_is_downloaded_and_staged() {
        let signer = Signer::new(1);
        let r = rig(&signer, feed(&signer, "0.58.0", INSTALLER), INSTALLER);
        r.updater.check();
        let status = r.updater.status();
        let want = (Phase::Downloaded, Some("0.58.0"));
        assert_eq!((status.phase, status.new_version.as_deref()), want);
        assert!(r.updater.is_downloaded());
        assert_eq!(fs::read(staged_file(&r)).unwrap(), INSTALLER);
        let seen = r.seen.lock().unwrap().clone();
        assert_eq!(
            seen,
            [Phase::Checking, Phase::Available, Phase::Downloading, Phase::Downloaded]
        );
        // Looked at again (a restart, a poll): the staged file is used, not downloaded again.
        r.updater.check();
        assert_eq!(r.downloads.load(Ordering::SeqCst), 1);
        assert_eq!(r.updater.status().phase, Phase::Downloaded);
    }

    #[test]
    fn another_apps_running_download_is_left_alone() {
        let signer = Signer::new(1);
        let r = rig(&signer, feed(&signer, "0.58.0", INSTALLER), INSTALLER);
        let pending = r.dir.path().join("pending");
        fs::create_dir_all(&pending).unwrap();
        let running = pending.join("Manifold-0.58.0-setup.exe.1.part");
        let crashed = pending.join("Manifold-0.58.0-setup.exe.2.part");
        let older = pending.join("Manifold-0.57.5-setup.exe");
        for file in [&running, &crashed, &older] {
            fs::write(file, b"x").unwrap();
        }
        let two_hours = std::time::SystemTime::now() - Duration::from_secs(2 * 60 * 60);
        File::options().write(true).open(&crashed).unwrap().set_modified(two_hours).unwrap();
        r.updater.check();
        assert!(r.updater.is_downloaded());
        assert!(running.exists());
        assert!(!crashed.exists() && !older.exists());
    }

    #[test]
    fn the_same_or_an_older_version_is_up_to_date() {
        let signer = Signer::new(1);
        for version in ["0.57.0", "0.56.9"] {
            let r = rig(&signer, feed(&signer, version, INSTALLER), INSTALLER);
            r.updater.check();
            assert_eq!(r.updater.status().phase, Phase::UpToDate, "{version}");
            assert_eq!(r.downloads.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn a_feed_signed_by_another_key_or_not_at_all_offers_nothing() {
        let signer = Signer::new(1);
        let forged = feed(&Signer::new(2), "0.58.0", INSTALLER);
        let lines = forged.lines().filter(|l| !l.starts_with("releaseSignature"));
        let unsigned = lines.collect::<Vec<_>>().join("\n");
        for text in [forged, unsigned] {
            let r = rig(&signer, text, INSTALLER);
            r.updater.check();
            let status = r.updater.status();
            let want = (Phase::Error, Some(Failure::Signature.label()));
            assert_eq!((status.phase, status.error), want);
            assert_eq!(r.downloads.load(Ordering::SeqCst), 0);
            assert!(!r.updater.is_downloaded());
        }
    }

    #[test]
    fn bytes_that_differ_from_the_signed_ones_are_thrown_away() {
        let signer = Signer::new(1);
        // Signed over other bytes of the same length, so the download is not cut short.
        let r = rig(&signer, feed(&signer, "0.58.0", INSTALLER), b"pretend this is malware!!!!!");
        r.updater.check();
        assert_eq!(r.updater.status().error, Some(Failure::Verify.label()));
        assert!(!staged_file(&r).exists());
        assert!(!r.updater.is_downloaded());
        // Longer than signed: refused while it streams.
        let r = rig(&signer, feed(&signer, "0.58.0", INSTALLER), &[INSTALLER, b"!"].concat());
        r.updater.check();
        assert_eq!(r.updater.status().error, Some(Failure::Download.label()));
        assert_eq!(fs::read_dir(r.dir.path().join("pending")).unwrap().count(), 0);
    }

    #[test]
    fn an_unreachable_feed_is_an_error_that_keeps_a_staged_update() {
        let signer = Signer::new(1);
        let mut r = rig(&signer, feed(&signer, "0.58.0", INSTALLER), INSTALLER);
        r.updater.check();
        r.updater.endpoint.releases_url = "https://elsewhere.test/".into();
        r.updater.check();
        assert_eq!(r.updater.status().phase, Phase::Downloaded);
        let mut fresh = rig(&signer, String::new(), INSTALLER);
        fresh.updater.endpoint.releases_url = "https://elsewhere.test/".into();
        fresh.updater.check();
        assert_eq!(fresh.updater.status().error, Some(Failure::Feed.label()));
    }

    /// Fails every request by panicking.
    struct Panics;

    impl Fetch for Panics {
        fn text(&self, _: &str, _: u64) -> Option<String> {
            panic!("a fetch that panics")
        }

        fn download(&self, _: &str, _: &mut dyn Write, _: u64, _: &mut dyn FnMut(u64)) -> bool {
            panic!("a fetch that panics")
        }
    }

    #[test]
    fn a_look_that_panicked_does_not_block_the_next() {
        let signer = Signer::new(1);
        let mut r = rig(&signer, feed(&signer, "0.58.0", INSTALLER), INSTALLER);
        let net = std::mem::replace(&mut r.updater.net, Box::new(Panics));
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| r.updater.check()));
        assert!(panicked.is_err());
        r.updater.net = net;
        r.updater.check();
        assert_eq!(r.updater.status().phase, Phase::Downloaded);
    }

    #[test]
    fn install_checks_the_staged_bytes_again() {
        let signer = Signer::new(1);
        let r = rig(&signer, feed(&signer, "0.58.0", INSTALLER), INSTALLER);
        assert_eq!(r.updater.install(false), Err(Failure::NoUpdate));
        r.updater.check();
        // Swapped on disk after the download, while it waited for the quit.
        fs::write(staged_file(&r), b"pretend this is malware!!!!!").unwrap();
        assert_eq!(r.updater.install(true), Err(Failure::Verify));
        assert!(!r.updater.is_downloaded());
    }

    /// Answers one request with 200 and `body`.
    fn serve(body: &'static [u8]) -> String {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            // The request's head, to its empty line: nothing unread is left to reset the socket.
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let len = body.len();
            let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {len}\r\n\r\n");
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        });
        url
    }

    #[test]
    fn http_fetch_keeps_to_its_limits() {
        let http = HttpFetch::new();
        assert_eq!(http.text(&serve(b"feed"), 4).as_deref(), Some("feed"));
        assert_eq!(http.text(&serve(b"feed!"), 4), None);
        let mut out: Vec<u8> = Vec::new();
        let mut seen = 0;
        assert!(http.download(&serve(b"bytes"), &mut out, 5, &mut |n| seen = n));
        assert_eq!((out.as_slice(), seen), (&b"bytes"[..], 5));
        assert!(!http.download(&serve(b"bytes!"), &mut Vec::<u8>::new(), 5, &mut |_| {}));
    }

    #[test]
    fn a_release_builds_fetch_takes_no_plain_http() {
        // Neither a feed nor a download, nor a redirect to one (#511).
        let http = HttpFetch::with_https_only(true);
        assert_eq!(http.text(&serve(b"feed"), 4), None);
        assert!(!http.download(&serve(b"bytes"), &mut Vec::<u8>::new(), 5, &mut |_| {}));
    }

    #[test]
    fn the_installer_runs_silently_as_an_update() {
        assert_eq!(installer_args(false), ["--updated", "/S"]);
        assert_eq!(installer_args(true), ["--updated", "/S", "--force-run"]);
    }

    #[test]
    fn only_a_debug_build_takes_another_feed_or_key() {
        let signer = Signer::new(3);
        let pem = STANDARD.encode(signer.pem());
        let env = |name: &str| match name {
            "MANIFOLD_UPDATE_URL" => Some("http://127.0.0.1:9/releases".to_string()),
            "MANIFOLD_UPDATE_PUBKEY" => Some(pem.clone()),
            _ => None,
        };
        let prod = Endpoint { releases_url: RELEASES_URL.into(), keys: UpdateKeys::production() };
        assert_eq!(Endpoint::resolve(false, env), prod);
        let dev = Endpoint::resolve(true, env);
        assert_eq!(dev.releases_url, "http://127.0.0.1:9/releases/");
        assert_eq!(dev.keys, signer.keys());
        let url_only = |n: &str| (n == "MANIFOLD_UPDATE_URL").then_some(BASE.to_string());
        let mirror = Endpoint::resolve(true, url_only);
        assert_eq!(mirror.releases_url, BASE);
        assert!(mirror.keys.is_empty(), "a test feed never takes the production key");
        let bad_key = |n: &str| (n == "MANIFOLD_UPDATE_PUBKEY").then_some("!!".to_string());
        let broken = Endpoint::resolve(true, bad_key);
        assert!(broken.keys.is_empty());
        assert_eq!(broken.releases_url, RELEASES_URL);
    }
}
