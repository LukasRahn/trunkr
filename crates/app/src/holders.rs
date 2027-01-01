//! Terminals that outlive the app (#765, flag `KEEP_TERMINALS`): a pane's program runs in a
//! `trunkr-holder` of its own, and the pane is a terminal attached to it
//! (`trunkr_holder::client`). `holders.json` in the data folder (device-local, never synced)
//! names each leaf's holder: its address, its process (pid and start), and its token sealed with
//! the keystore's key together with that holder's identity. A start attaches to a leaf's holder
//! while it runs instead of starting a shell; closing or restarting a pane ends its holder, and
//! nothing else does: not the quit ([`Holders::keep`]), not a start that fails, not a panic.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use trunkr_core::names;

use portable_pty::{Child, ChildKiller, ExitStatus};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use trunkr_askpass::service::HELPER;
use trunkr_config::atomic::write_atomic;
use trunkr_config::paths::instance_key;
use trunkr_core::agent_tools::{SOCK_VAR, TOKEN_VAR};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::dialog::Running;
use trunkr_core::palette::{Theme, ThemeId};
use trunkr_core::ssh_guard::SshGuards;
use trunkr_holder::{Spec, client, launch, token_ok};
use trunkr_secrets::SafeStorage;
use trunkr_term::{Before, Remote, SpawnSpec, Terminal, WindowSize};
use zeroize::Zeroizing;

use crate::pane_start::GUESS;

pub(crate) mod chat;

/// The registry, in the data folder.
const REGISTRY: &str = "holders.json";
/// The same text once more: it is read where the registry is damaged, or the terminals it names
/// would run on with nobody to show or end them.
const COPY: &str = "holders.json.bak";
/// The holders' folder in the data folder: their sockets (off Windows; [`socket_folders`]), and
/// `bin/`.
const FOLDER: &str = "holders";
/// The holder's file name, beside the app and in its copies.
pub const BINARY: &str = if cfg!(windows) { "trunkr-holder.exe" } else { "trunkr-holder" };

/// What a sealed token starts with (#510): no other sealed value (an SSH password an agent copies
/// into the registry) opens as one and is sent to whatever the entry names.
const SEAL_TAG: &str = names::SEAL_HOLDER_TOKEN;
/// What a pane's sealed agent tools token starts with: no holder token opens as one.
const TOOLS_TAG: &str = names::SEAL_HOLDER_TOOLS;
/// How long the entries of ended holders are collected for one write ([`Holders::forget`]).
const ENDED_WAIT: Duration = Duration::from_millis(200);
/// What a pane shows until its holder answers.
const UNREACHED: &str = "Its terminal still runs. Connecting\u{2026}\r\n";
/// Why a pane did not start: its terminal from before runs, or may, and cannot be shown.
pub const MAY_RUN: &str = "Its terminal from before may still run";
/// The same of a chat, whose agent does not end.
pub const AGENT_MAY_RUN: &str = "Its agent from before may still run";
/// The agent tools listener's name for this data folder (#765), in [`FOLDER`].
const TOOLS_NAME: &str = "tools.id";

/// One leaf's holder, as the registry keeps it.
#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    address: String,
    /// The holder's process, and when it started: a pid another process took since is not it.
    holder: u32,
    start: u64,
    /// The token, sealed with the keystore's key ([`sealed_text`]).
    token: String,
    /// The pane's agent tools (#765, step 4): the listener its shell was told, the process its
    /// token is bound to, and the token, sealed with all of the entry's identity.
    #[serde(default)]
    tools_address: Option<String>,
    #[serde(default)]
    root: Option<(u32, u64)>,
    #[serde(default)]
    tools: Option<String>,
    /// The folder in `bin/` it runs from (#806): its pane's ssh, relay and agent tools run the
    /// helper there, so it stays while the holder runs. `None`: an older build's, which names none.
    #[serde(default)]
    bin: Option<String>,
    /// Its program's process, and when it started (#869): a holder runs on for a while after its
    /// program ended. `None`: an older build's, which names none.
    #[serde(default)]
    process: Option<(u32, u64)>,
    /// The boot it started in ([`this_boot`], #899): a pid and start of another boot may name
    /// another process now. `None`: an older build's, or a system whose starts never repeat.
    #[serde(default)]
    boot: Option<String>,
    /// The account its program started with, by id: a terminal that comes back without its tab
    /// (`Workspace::reopen_lost`) still runs on that one.
    #[serde(default)]
    account: Option<String>,
    /// Why it started without its account (`Launch::account_error`): it runs on without it.
    #[serde(default)]
    account_error: Option<String>,
    /// The command it started without, not confirmed here (`Launch::held`), until its card is
    /// answered ([`Holders::note_held`]).
    #[serde(default)]
    held: Option<String>,
    /// What the pane shows of it after a restart: the program its pty runs, the folder it
    /// started in, and when (ms since the epoch).
    program: PathBuf,
    cwd: PathBuf,
    started: u64,
    /// It is a chat's agent, without a terminal ([`chat`]).
    #[serde(default)]
    chat: bool,
}

impl Entry {
    /// Its holder ends, and its program with it.
    fn end(&self) {
        if self.chat {
            launch::end_chat(self.holder);
        } else {
            end_process(self.holder);
        }
    }

    /// Whether its holder still runs.
    fn runs(&self) -> bool {
        self.boot.as_deref().is_none_or(|boot| this_boot() == Some(boot))
            && alive(self.holder, self.start)
    }

    /// Whether its holder's program still runs; where the entry does not say, yes.
    fn program_runs(&self) -> bool {
        self.process.is_none_or(|(pid, start)| alive(pid, start))
    }
}

/// This boot of the system, where a process's start counts from it (#899): Linux's starts are
/// clock ticks since the boot, so the same pid and start come back after a reboot. Elsewhere a
/// start is a time of day, which never repeats: `None`.
fn this_boot() -> Option<&'static str> {
    #[cfg(target_os = "linux")]
    {
        static BOOT: OnceLock<Option<String>> = OnceLock::new();
        BOOT.get_or_init(|| {
            let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
            Some(id.trim().to_owned())
        })
        .as_deref()
    }
    #[cfg(not(target_os = "linux"))]
    None
}

/// Whether process `pid` that started at `start` still runs: not ended (Windows keeps an ended
/// process's pid and start while anything holds it, unread bytes of its pipe too).
fn alive(pid: u32, start: u64) -> bool {
    trunkr_askpass::peer::root(pid) == Some((pid, start)) && !ended(pid)
}

/// Whether process `pid` has ended (an exit code, not `STILL_ACTIVE`); off Windows, `peer::root`
/// already finds no ended process once it is reaped.
#[cfg(windows)]
fn ended(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: plain calls on a handle opened and closed here.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return true;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        ok && code != STILL_ACTIVE as u32
    }
}

#[cfg(not(windows))]
fn ended(_pid: u32) -> bool {
    false
}

/// Ends process `pid` (a holder: its program ends with its pty).
#[cfg(windows)]
fn end_process(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    // SAFETY: plain calls on a handle opened and closed here.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !handle.is_null() {
            TerminateProcess(handle, 1);
            CloseHandle(handle);
        }
    }
}

#[cfg(unix)]
fn end_process(pid: u32) {
    if let Ok(pid) = libc::pid_t::try_from(pid) {
        // SAFETY: a plain signal to one process.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
}

/// What a token is sealed as: its kind's tag, and the identity of what it is for, so a token
/// copied into another entry (another address or process) opens to nothing.
fn sealed_text(tag: &str, token: &str, identity: &str) -> Zeroizing<String> {
    Zeroizing::new(format!("{tag}{token} {identity}"))
}

/// A holder's identity: its process and its address.
fn identity(holder: u32, start: u64, address: &str) -> String {
    format!("{holder} {start} {address}")
}

/// A pane's tools identity: its holder's, the process its token is bound to, and the listener.
fn tools_identity(entry: &Entry, root: (u32, u64), tools_address: &str) -> String {
    let holder = identity(entry.holder, entry.start, &entry.address);
    format!("{holder} {} {} {tools_address}", root.0, root.1)
}

/// The app's holders, for what is not the workspace's (Settings' "End all agents and terminals"); `None`
/// while terminals run in the app.
pub struct AppHolders(pub Option<Arc<Holders>>);

impl gpui::Global for AppHolders {}

/// The data folder's holders, when this run has them.
pub fn of(cx: &gpui::App) -> Option<Arc<Holders>> {
    cx.try_global::<AppHolders>().and_then(|app| app.0.clone())
}

/// The holder beside the app, if it is there.
pub fn program() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?.with_file_name(BINARY);
    program.is_file().then_some(program)
}

/// The holders of one data folder: for the run that owns it (its instance lock) only.
pub struct Holders {
    /// The data folder.
    dir: PathBuf,
    /// `trunkr-holder` beside the app, which [`Holders::binary`] copies.
    installed: PathBuf,
    /// This user's folder of the system for sockets the data folder is too deep for (#1164,
    /// `launch::short_root`): macOS's only.
    short: Option<PathBuf>,
    storage: SafeStorage,
    /// One change of the registry at a time.
    registry: Mutex<()>,
    /// The holders this run ended whose entries are still in the file, by address: they go with its
    /// next change, one of their own soon ([`Holders::forget`]).
    ended: Mutex<Vec<String>>,
    copied: OnceLock<Option<PathBuf>>,
    /// The askpass helper went into the copy too.
    helper_copied: AtomicBool,
    /// Whether the copy ran here once ([`Holders::copy_runs`]): only a yes is kept.
    copy_ran: Mutex<bool>,
    /// No pane's end ends its holder: until the workspace is up ([`Holders::end_with_panes`]),
    /// and once the app quits ([`Holders::keep`]).
    keeping: AtomicBool,
    /// The workspace was up in this run. Never off again: at the quit an agent nobody let go ends.
    up: AtomicBool,
}

/// A terminal's end on a holder, sized as the holder's program is.
pub struct Hold {
    pub remote: Remote,
    pub size: WindowSize,
    /// The title the program set before this attach (the holder's `State`), if any.
    pub title: Option<String>,
    pub on_holder: OnHolder,
}

impl Hold {
    /// The pane's terminal on this holder, showing the program's title at once (#807).
    pub fn terminal(
        self,
        theme: Theme,
        wake: async_channel::Sender<()>,
        guards: Option<SshGuards>,
    ) -> anyhow::Result<(Terminal, OnHolder)> {
        let terminal = Terminal::remote(self.remote, self.size, theme, wake, guards)?;
        terminal.seed_title(self.title);
        Ok((terminal, self.on_holder))
    }
}

/// What a pane shows of a holder it attached to at the start.
pub struct Kept {
    pub hold: Hold,
    /// The account its program started with.
    pub account: Option<String>,
    /// Why it started without its account.
    pub account_error: Option<String>,
    /// The command it started without, whose card nobody answered.
    pub held: Option<String>,
    pub program: PathBuf,
    pub cwd: PathBuf,
    pub started: u64,
    /// Its agent tools from before, to take back (`AgentTools::restore`).
    pub tools: Option<KeptTools>,
}

/// A kept pane's agent tools: the listener its shell was told, its token, and the process the
/// token is bound to.
pub struct KeptTools {
    pub address: String,
    pub token: Zeroizing<String>,
    pub root: (u32, u64),
}

impl Holders {
    /// The holders of data folder `dir`, with `trunkr-holder` beside the app; `None` without
    /// it or a keystore to seal their tokens with.
    pub fn open(dir: &Path) -> Option<Arc<Holders>> {
        let installed = std::env::current_exe().ok()?.with_file_name(BINARY);
        let storage = SafeStorage::open(dir).ok().filter(SafeStorage::is_available);
        let holders = Self::at(dir, installed, storage?, launch::short_root())?;
        // #806: a pane's programs run the helper copied beside the holder, never the one an
        // update replaces. Only a copy that runs here: an app-control policy or a `noexec` home
        // may let the app's folder run programs and not the data folder; then the panes keep the
        // app's helper. Asked at a pane's spawn, which waits for the copy as its holder does.
        let copy = holders.clone();
        trunkr_askpass::service::run_helper_from(move || copy.pane_helper());
        // The copy and its check off the UI thread, beside the first window's opening (#844):
        // nothing at the start waits for them, a pane's spawn waits for what is not done yet.
        let warm = holders.clone();
        let _ = std::thread::Builder::new().name("holder-copy".into()).spawn(move || {
            warm.copy_runs();
        });
        Some(holders)
    }

    /// [`Holders::at`] with no folder of the system for sockets.
    #[cfg(test)]
    fn with(dir: &Path, installed: PathBuf, storage: SafeStorage) -> Option<Arc<Holders>> {
        Self::at(dir, installed, storage, None)
    }

    /// The holders of data folder `dir`, with `installed` and `short` for this user's folder of
    /// the system for sockets.
    fn at(
        dir: &Path,
        installed: PathBuf,
        storage: SafeStorage,
        short: Option<PathBuf>,
    ) -> Option<Arc<Holders>> {
        if !installed.is_file() {
            log::warn!("no {} beside the app: panes run as before", installed.display());
            return None;
        }
        Some(Arc::new(Holders {
            dir: dir.to_owned(),
            installed,
            short,
            storage,
            registry: Mutex::default(),
            ended: Mutex::default(),
            copied: OnceLock::new(),
            helper_copied: AtomicBool::new(false),
            copy_ran: Mutex::new(false),
            keeping: AtomicBool::new(true),
            up: AtomicBool::new(false),
        }))
    }

    /// The workspace is up: from now on closing or restarting a pane ends its holder. Before, a
    /// start that fails drops its panes and must leave their programs running.
    pub fn end_with_panes(&self) {
        self.keeping.store(false, Ordering::SeqCst);
        self.up.store(true, Ordering::SeqCst);
    }

    /// The app is quitting: every holder runs on.
    pub fn keep(&self) {
        self.keeping.store(true, Ordering::SeqCst);
        self.write_ended();
    }

    /// How many holders the registry names that still run.
    #[cfg(test)]
    pub fn running(&self) -> usize {
        self.running_except(&[]).count()
    }

    /// The chats' agents and the terminals that still run and that none of `leaves` names (#837): those no pane shows, when
    /// `leaves` are the open panes', or those whose program still runs, when they are the panes
    /// that show their program's end. Not one whose program ended (#869): it waits only to show
    /// that end.
    pub fn running_except(&self, leaves: &[String]) -> Running {
        let Ok(all) = self.read() else { return Running::default() };
        let counts = |(key, entry): &(&String, &Entry)| {
            !leaves.contains(key) && entry.runs() && entry.program_runs()
        };
        let all: Vec<bool> = all.iter().filter(counts).map(|(_, entry)| entry.chat).collect();
        let agents = all.iter().filter(|chat| **chat).count();
        Running { agents, terminals: all.len() - agents }
    }

    /// Ends every holder the registry names, those no pane names too (the quit's End): each one
    /// that still is that process ends at once, its program with it, and the registry is emptied.
    /// Not through their connections: a kill queued there may not be written before the app
    /// ends. One unreadable registry ends nothing.
    pub fn end_all(&self) {
        let Ok(all) = self.read() else { return };
        all.values().filter(|entry| entry.runs()).for_each(Entry::end);
        let _ = self.change(BTreeMap::clear);
    }

    /// The holders that run but that no leaf of `leaves` names (#765): one whose tab closed
    /// while the app was down. Each is named `<leaf>@<pid>`
    /// from now on, a key no pane ever has, so a new pane's leaf never takes its entry over; one
    /// that ended goes. By key.
    pub fn lost(&self, leaves: &[String]) -> Vec<String> {
        let mut lost = Vec::new();
        let _ = self.change(|all| {
            let unnamed: Vec<String> =
                all.keys().filter(|k| !leaves.contains(k)).cloned().collect();
            for key in unnamed {
                let Some(entry) = all.remove(&key) else { continue };
                if !entry.runs() {
                    continue;
                }
                // Its conversation is among the earlier ones, and nobody sees what it does.
                if entry.chat {
                    entry.end();
                    continue;
                }
                let key = if key.contains('@') { key } else { format!("{key}@{}", entry.holder) };
                lost.push(key.clone());
                all.insert(key, entry);
            }
        });
        lost
    }

    /// Lost holder `key` attached to as leaf `leaf`'s from now on: its pane in a new tab. A
    /// holder the leaf names already and that runs is set aside as lost, never written over.
    pub fn adopt(self: &Arc<Self>, key: &str, leaf: &str) -> Option<Kept> {
        let mut moved = false;
        self.change(|all| {
            if let Some(entry) = all.remove(key) {
                make_room(all, leaf);
                all.insert(leaf.to_owned(), entry);
                moved = true;
            }
        })
        .ok()?;
        if !moved {
            return None;
        }
        self.attach(leaf)
    }

    /// The agent tools listener's name for this data folder (32 hex digits, `net::listen_named`),
    /// made at the first ask; `None` when it cannot be kept.
    pub fn tools_name(&self) -> Option<String> {
        let file = self.dir.join(FOLDER).join(TOOLS_NAME);
        let kept = std::fs::read_to_string(&file).unwrap_or_default();
        let kept = kept.trim();
        if trunkr_askpass::net::is_name(kept) {
            return Some(kept.to_owned());
        }
        let name = launch::new_token().ok()?[..32].to_owned();
        std::fs::create_dir_all(self.dir.join(FOLDER)).ok()?;
        write_atomic(&file, name.as_bytes()).ok()?;
        Some(name)
    }

    /// Where the agent tools' listener named `name` ([`Holders::tools_name`]) goes in place of
    /// `sock_dir`, its own (#1164): `None` while its socket's path fits there.
    pub fn tools_folder(&self, sock_dir: &Path, name: &str) -> Option<PathBuf> {
        tools_folder(sock_dir, &self.dir, self.short.as_deref(), name)
    }

    /// The holder a pane starts: a copy of the one beside the app, made once per build, so an
    /// update (or an AppImage's mount going away) never pulls it from under a running program.
    fn binary(&self) -> Option<PathBuf> {
        let bins = self.dir.join(FOLDER).join("bin");
        let copied = self.copied.get_or_init(|| {
            copy_binary(&self.installed, &bins, self.bins_in_use().as_deref())
                .inspect_err(|e| {
                    log::error!("the holder was not copied to {}: {e}", bins.display())
                })
                .inspect(|holder| {
                    let helper = holder.with_file_name(HELPER).is_file();
                    self.helper_copied.store(helper, Ordering::SeqCst);
                })
                .ok()
        });
        copied.clone()
    }

    /// Whether the holder's copy, and the helper's beside it, went since they were made: the panes
    /// run these.
    pub fn copies_lost(&self) -> [bool; 2] {
        let Some(Some(holder)) = self.copied.get() else { return [false; 2] };
        let helper = self.helper_copied.load(Ordering::SeqCst);
        [!holder.is_file(), helper && !holder.with_file_name(HELPER).is_file()]
    }

    /// The helper a pane's programs run: the copy beside the holder, only where that runs here.
    fn pane_helper(&self) -> Option<PathBuf> {
        let helper = self.helper()?;
        self.copy_runs().then_some(helper)
    }

    /// Whether the copied holder runs here ([`can_run`]), the copy made first. A yes is kept; a no
    /// is asked again at the next pane's spawn: one spawn that failed by chance must not send
    /// every pane of the run to the app's helper, which an update then finds in use.
    fn copy_runs(&self) -> bool {
        yes_kept(&self.copy_ran, || self.binary().is_some_and(|holder| can_run(&holder)))
    }

    /// The askpass helper copied beside the holder ([`Holders::binary`], waited for as a spawn
    /// waits for it); `None` when the app has none beside it or it could not be copied.
    fn helper(&self) -> Option<PathBuf> {
        self.binary().map(|holder| holder.with_file_name(HELPER)).filter(|h| h.is_file())
    }

    /// The `bin/` folders running holders run from; `None` when one runs that names none, or
    /// the registry cannot be read: then every folder stays.
    fn bins_in_use(&self) -> Option<Vec<String>> {
        let all = self.read().ok()?;
        all.values().filter(|entry| entry.runs()).map(|entry| entry.bin.clone()).collect()
    }

    /// Starts `spec`, which runs on `account` (`Err`: why it runs without it), in a new holder for
    /// leaf `leaf` (`layout::leaf_id`) and attaches to it. One that cannot be attached to or named
    /// in the registry is ended again. The holder comes up while `size` waits for the pane's, which
    /// is `None` once the start is not wanted any more.
    pub fn spawn(
        self: &Arc<Self>,
        leaf: &str,
        account: Option<Result<&str, &str>>,
        spec: &SpawnSpec,
        size: impl FnOnce() -> Option<WindowSize>,
        theme: ThemeId,
    ) -> io::Result<Hold> {
        let mut its_size = GUESS;
        let sized = |its: Spec| {
            its_size = size()?;
            Some(Spec {
                cols: its_size.num_cols,
                rows: its_size.num_lines,
                cell_width: its_size.cell_width,
                cell_height: its_size.cell_height,
                theme: theme.id().into(),
                ..its
            })
        };
        let hold = self.start((leaf, account, spec), false, sized, |entry, token| {
            self.connect(leaf, entry, token)
        })?;
        Ok(Hold { size: its_size, ..hold })
    }

    /// Starts a holder for `spec`, as `fits` completes that (`None`: it is not wanted any more), and
    /// attaches to it with `connect`. One that cannot be attached to or named is ended again.
    fn start<T>(
        self: &Arc<Self>,
        (leaf, account, spec): (&str, Option<Result<&str, &str>>, &SpawnSpec),
        chat: bool,
        fits: impl FnOnce(Spec) -> Option<Spec>,
        connect: impl FnOnce(&Entry, &str) -> io::Result<T>,
    ) -> io::Result<T> {
        let binary = self.binary().ok_or_else(|| io::Error::other("no holder to start"))?;
        // One that could not be named would only start and end again.
        self.read()?;
        let token = Zeroizing::new(launch::new_token()?);
        let address = launch::new_address(&socket_folders(&self.dir, self.short.as_deref()))?;
        let started = launch::start(&binary, || {
            fits(Spec {
                address: address.clone(),
                token: String::clone(&token),
                program: spec.program.clone(),
                args: spec.args.clone(),
                cwd: spec.cwd.clone(),
                env: spec.env.clone(),
                cols: 0,
                rows: 0,
                cell_width: 0,
                cell_height: 0,
                theme: String::new(),
                chat: None,
            })
        })?;
        let processes = (started.holder, started.program);
        let about = (leaf, account, spec);
        match self.register(about, chat, &token, &address, processes, connect) {
            Ok(held) => {
                started.keep();
                Ok(held)
            }
            Err(e) => {
                started.end();
                Err(e)
            }
        }
    }

    /// The holder that just started for `leaf` at `address`, attached to and named in the
    /// registry.
    fn register<T>(
        self: &Arc<Self>,
        (leaf, account, spec): (&str, Option<Result<&str, &str>>, &SpawnSpec),
        chat: bool,
        token: &str,
        address: &str,
        (holder, program): (u32, u32),
        connect: impl FnOnce(&Entry, &str) -> io::Result<T>,
    ) -> io::Result<T> {
        let root = trunkr_askpass::peer::root(holder);
        let start = root.ok_or_else(|| io::Error::other("the holder ended at its start"))?.1;
        let sealed = sealed_text(SEAL_TAG, token, &identity(holder, start, address));
        let process = trunkr_askpass::peer::root(program);
        let mut entry = Entry {
            address: address.to_owned(),
            holder,
            start,
            token: self.storage.encrypt_string(&sealed).map_err(io::Error::other)?,
            tools_address: None,
            root: None,
            tools: None,
            bin: self.binary().as_deref().and_then(bin_name),
            process,
            boot: this_boot().map(Into::into),
            account: account.and_then(Result::ok).map(Into::into),
            account_error: account.and_then(Result::err).map(Into::into),
            held: None,
            program: spec.program.clone(),
            cwd: spec.cwd.clone(),
            started: epoch_now_ms(),
            chat,
        };
        // Its agent tools, as the launcher gave them: bound to its program, as `bind_pane` binds.
        let var = |key: &str| spec.env.iter().find(|(k, _)| k == key).and_then(|(_, v)| v.clone());
        let tools = (var(SOCK_VAR), var(TOKEN_VAR), process);
        if let (Some(tools_address), Some(tools_token), Some(root)) = tools {
            let sealed =
                sealed_text(TOOLS_TAG, &tools_token, &tools_identity(&entry, root, &tools_address));
            entry.tools = self.storage.encrypt_string(&sealed).ok();
            (entry.tools_address, entry.root) = (Some(tools_address), Some(root));
        }
        // Named before the attach (#899): the attach is what tells the holder an app came, so an
        // app that ended after it and before the entry would leave a holder that never ends on
        // its own and that no start finds. Ended before this, the holder ends itself.
        self.change(|all| {
            make_room(all, leaf);
            all.insert(leaf.to_owned(), entry.clone());
        })?;
        connect(&entry, token).inspect_err(|_| self.forget(&entry.address))
    }

    /// Leaf `leaf`'s holder, attached to, while it runs: its pane after a restart. One that runs
    /// but does not answer is the pane's all the same ([`unreached`]): nothing starts beside it,
    /// and the pane tries again. `None` when none runs for it (an entry of one that ended goes).
    pub fn attach(self: &Arc<Self>, leaf: &str) -> Option<Kept> {
        self.attach_at(leaf, None)
    }

    /// [`Holders::attach`]; with `address` only to the holder there, and `None` where that does
    /// not answer: its pane, attaching again, tries later (#809).
    fn attach_at(self: &Arc<Self>, leaf: &str, address: Option<&str>) -> Option<Kept> {
        let entry = self.read().ok()?.remove(leaf).filter(|entry| !entry.chat)?;
        if address.is_some_and(|address| address != entry.address) {
            return None;
        }
        if !entry.runs() {
            self.forget(&entry.address);
            return None;
        }
        let hold = match self.token_of(&entry).and_then(|t| self.connect(leaf, &entry, &t)) {
            Ok(hold) => hold,
            Err(e) => {
                log::error!("the holder of {leaf} runs, but no attach: {e}");
                if address.is_some() {
                    return None;
                }
                self.hold(leaf, &entry, unreached(&entry), GUESS, None)
            }
        };
        let tools = self.tools_of(&entry);
        let Entry { account, account_error, held, program, cwd, started, .. } = entry;
        Some(Kept { hold, account, account_error, held, program, cwd, started, tools })
    }

    /// Leaf `leaf`'s program started without `command`, and its card asks (`None`: it is answered):
    /// so it asks again after a restart, or the pane would never have run it and not say so.
    pub fn note_held(&self, leaf: &str, command: Option<&str>) {
        let _ = self.change(|all| {
            if let Some(entry) = all.get_mut(leaf) {
                entry.held = command.map(Into::into);
            }
        });
    }

    /// The token of `entry`, if it was sealed for that very holder.
    fn token_of(&self, entry: &Entry) -> io::Result<Zeroizing<String>> {
        let identity = identity(entry.holder, entry.start, &entry.address);
        self.unseal(SEAL_TAG, &entry.token, &identity)
    }

    /// The agent tools of `entry`, if their token was sealed for all of what the entry names.
    fn tools_of(&self, entry: &Entry) -> Option<KeptTools> {
        let (address, root, sealed) =
            (entry.tools_address.clone()?, entry.root?, entry.tools.as_deref()?);
        let token = self.unseal(TOOLS_TAG, sealed, &tools_identity(entry, root, &address)).ok()?;
        Some(KeptTools { address, token, root })
    }

    /// The token `sealed` holds, if it was sealed with `tag` for `identity`.
    fn unseal(&self, tag: &str, sealed: &str, identity: &str) -> io::Result<Zeroizing<String>> {
        let opened = self.storage.decrypt_string(sealed).map_err(io::Error::other)?;
        let token = opened.strip_prefix(tag).and_then(|rest| rest.split_once(' '));
        let token = token.map(|(token, _)| token).filter(|token| token_ok(token));
        match token {
            Some(token) if *opened == *sealed_text(tag, token, identity) => {
                Ok(Zeroizing::new(token.to_owned()))
            }
            _ => Err(io::Error::new(io::ErrorKind::InvalidData, "not this holder's token")),
        }
    }

    fn connect(self: &Arc<Self>, leaf: &str, entry: &Entry, token: &str) -> io::Result<Hold> {
        let attached = client::attach(&entry.address, entry.holder, token)?;
        let (cols, rows) = (attached.state.cols, attached.state.rows);
        let size = WindowSize { num_cols: cols, num_lines: rows, ..GUESS };
        Ok(self.hold(leaf, entry, attached.remote, size, attached.state.title))
    }

    /// The end of leaf `leaf`'s terminal on `entry`'s holder, over `remote`.
    fn hold(
        self: &Arc<Self>,
        leaf: &str,
        entry: &Entry,
        remote: Remote,
        size: WindowSize,
        title: Option<String>,
    ) -> Hold {
        let armed = Arc::new(AtomicBool::new(true));
        let child = remote.child;
        let ender = Ender {
            inner: child.clone_killer(),
            holders: self.clone(),
            leaf: leaf.to_owned(),
            address: entry.address.clone(),
            armed: armed.clone(),
        };
        let remote = Remote { child: Box::new(Held { child, ender }), ..remote };
        let on_holder = OnHolder {
            holders: self.clone(),
            leaf: leaf.to_owned(),
            address: entry.address.clone(),
            armed,
        };
        Hold { remote, size, title, on_holder }
    }

    /// The registry, without the holders this run ended; empty when there is none yet. One that
    /// cannot be read is an error: it is never written over.
    fn read(&self) -> io::Result<BTreeMap<String, Entry>> {
        let mut all = read_registry(&self.dir)?;
        take_out(&mut all, &lock(&self.ended));
        Ok(all)
    }

    /// One change of the registry, written whole.
    fn change(&self, edit: impl FnOnce(&mut BTreeMap<String, Entry>)) -> io::Result<()> {
        let _one = lock(&self.registry);
        let mut all = read_registry(&self.dir)?;
        let ended = std::mem::take(&mut *lock(&self.ended));
        take_out(&mut all, &ended);
        edit(&mut all);
        let text = serde_json::to_vec_pretty(&all).map_err(io::Error::other)?;
        write_atomic(&self.dir.join(REGISTRY), &text)
            .inspect_err(|e| log::error!("{REGISTRY} not written: {e}"))?;
        if let Err(e) = write_atomic(&self.dir.join(COPY), &text) {
            log::warn!("{COPY} not written: {e}");
        }
        Ok(())
    }

    /// Leaf `leaf`'s holder at `address` ends by its process, and only then its entry goes
    /// (#809): a kill queued on its connection may never be written before the app ends, and a
    /// holder never runs on that no entry names. Its socket goes too: it cannot remove it itself.
    fn end_one(self: &Arc<Self>, leaf: &str, address: &str) -> io::Result<()> {
        let entry = self.read()?.remove(leaf).filter(|entry| entry.address == address);
        let Some(entry) = entry else { return Ok(()) };
        if entry.runs() {
            entry.end();
            // A chat's holder ends by itself, and takes its socket along.
            if !entry.chat {
                trunkr_holder::transport::remove(&entry.address);
            }
        }
        self.forget(address);
        Ok(())
    }

    /// The entry of the holder at `address` goes, whatever it is named for by now (a pane started
    /// again has a new one by the time the old terminal ends). For this run at once, in the file with
    /// all that go about now in one write off the caller's thread, the UI's when panes close. An
    /// app that ends before leaves the entry of a holder that runs no more, which the next start
    /// passes over.
    fn forget(self: &Arc<Self>, address: &str) {
        let mut ended = lock(&self.ended);
        ended.push(address.to_owned());
        if ended.len() > 1 {
            return;
        }
        drop(ended);
        let holders = Arc::downgrade(self);
        let write = std::thread::Builder::new().name("holders-ended".into()).spawn(move || {
            std::thread::sleep(ENDED_WAIT);
            if let Some(holders) = holders.upgrade() {
                holders.write_ended();
            }
        });
        if write.is_err() {
            self.write_ended();
        }
    }

    /// The entries of the holders this run ended go from the file now.
    fn write_ended(&self) {
        if !lock(&self.ended).is_empty() {
            let _ = self.change(|_| {});
        }
    }
}

fn lock<T>(of: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `all` without the entries `ended` names, by address.
fn take_out(all: &mut BTreeMap<String, Entry>, ended: &[String]) {
    all.retain(|_, entry| !ended.contains(&entry.address));
}

/// The end of a terminal on a holder that runs but did not answer, or whose token does not open:
/// it says so and its connection is lost at once, with no exit, so its pane attaches again until
/// it works (#809), and a close of it ends the holder.
fn unreached(entry: &Entry) -> Remote {
    Remote {
        reader: Box::new(io::Cursor::new(UNREACHED)),
        writer: Box::new(io::sink()),
        resize: Box::new(|_| {}),
        scrollback: Box::new(|_| {}),
        clear: None,
        child: Box::new(Unreached(entry.process.map(|(pid, _)| pid))),
        before: Before::default(),
    }
}

/// The program of a holder that did not answer, by its pid where the registry has it.
#[derive(Clone, Debug)]
struct Unreached(Option<u32>);

impl ChildKiller for Unreached {
    fn kill(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(self.clone())
    }
}

impl Child for Unreached {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.wait().map(Some)
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        Err(io::Error::new(io::ErrorKind::NotConnected, "its holder did not answer"))
    }

    fn process_id(&self) -> Option<u32> {
        self.0
    }

    #[cfg(windows)]
    fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
        None
    }
}

/// Data folder `dir`'s registry ([`Holders::read`]). An entry that does not read (a newer
/// build's) goes, the others stay. `InvalidData`: it is no registry at all, and neither is its
/// [`COPY`]; any other error says nothing about it.
fn read_registry(dir: &Path) -> io::Result<BTreeMap<String, Entry>> {
    let all = match read_entries(&dir.join(REGISTRY)) {
        Err(e) if e.kind() == io::ErrorKind::InvalidData => match read_entries(&dir.join(COPY)) {
            Ok(Some(all)) => {
                log::warn!("{REGISTRY} is damaged ({e}): {COPY} is read");
                Some(all)
            }
            Err(copy) if copy.kind() != io::ErrorKind::InvalidData => return Err(copy),
            _ => return Err(e),
        },
        read => read?,
    };
    let entry = |(leaf, entry): (String, Value)| match serde_json::from_value(entry) {
        Ok(entry) => Some((leaf, entry)),
        Err(e) => {
            log::error!("the kept terminal of {leaf} does not read: {e}");
            None
        }
    };
    Ok(all.unwrap_or_default().into_iter().filter_map(entry).collect())
}

/// What is in `file`, unread entry by entry; `None` without one. An error that says nothing about it
/// (a virus scanner has it open) is asked again a few times.
fn read_entries(file: &Path) -> io::Result<Option<BTreeMap<String, Value>>> {
    let mut tries = 0;
    let text = loop {
        match std::fs::read(file) {
            Ok(text) => break text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) if tries == 5 => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
        tries += 1;
    };
    let read = serde_json::from_slice(&text).map(Some);
    read.map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

/// The session's terminals that run on from before, by leaf, as the registry names them at a
/// start: none of their programs is started a second time beside itself, nor its conversation
/// resumed, where this run cannot show them.
#[derive(Default)]
pub struct RunsOn(BTreeMap<String, Entry>);

impl RunsOn {
    /// Those of `leaves`, from data folder `dir`'s registry. `None`: it does not say, so any of
    /// them may run on. One that is no registry (a disk fault, a hand edit) is set aside: later
    /// panes have a new one. From before the system started it names none: no holder outlives that.
    pub fn of(dir: &Path, leaves: &[String]) -> Option<RunsOn> {
        let e = match read_registry(dir) {
            Ok(mut all) => {
                all.retain(|leaf, _| leaves.contains(leaf));
                return Some(RunsOn(all));
            }
            Err(e) => e,
        };
        let file = dir.join(REGISTRY);
        log::error!("the kept terminals could not be read: {e}");
        let old = before_boot(&file);
        if e.kind() == io::ErrorKind::InvalidData
            && let Err(e) = set_aside(&file)
        {
            log::error!("{REGISTRY} was not set aside: {e}");
        }
        old.then(RunsOn::default)
    }

    /// Whether `leaf`'s still runs.
    pub fn runs(&self, leaf: &str) -> bool {
        self.0.get(leaf).is_some_and(|entry| entry.runs() && entry.program_runs())
    }
}

/// Whether a holder in data folder `dir`'s registry still runs: its files are in use and its
/// address is in there, so the folder keeps its name (`crate::rename`). A registry that does not
/// read may name one, until the system started anew: no holder outlives that, so an older one is
/// set aside.
pub fn any_runs(dir: &Path) -> bool {
    match read_registry(dir) {
        Ok(all) => all.values().any(Entry::runs),
        Err(e) => {
            log::warn!("the kept terminals could not be read: {e}");
            !(before_boot(&dir.join(REGISTRY)) && set_aside(&dir.join(REGISTRY)).is_ok())
        }
    }
}

fn set_aside(file: &Path) -> io::Result<()> {
    std::fs::rename(file, trunkr_core::rename::aside(file, epoch_now_ms()))
}

/// Whether `file` was last written before the system started.
fn before_boot(file: &Path) -> bool {
    let written = std::fs::metadata(file).and_then(|meta| meta.modified()).ok();
    written.and_then(|at| at.elapsed().ok()).is_some_and(|age| age > since_boot())
}

/// How long the system has run, asleep too: the longest there is where it does not say.
pub fn since_boot() -> Duration {
    // SAFETY: plain calls; `clock_gettime` writes the struct it is given.
    #[cfg(windows)]
    unsafe {
        Duration::from_millis(windows_sys::Win32::System::SystemInformation::GetTickCount64())
    }
    #[cfg(unix)]
    unsafe {
        // The clock that counts a sleep: macOS' monotonic one does.
        #[cfg(target_os = "linux")]
        let clock = libc::CLOCK_BOOTTIME;
        #[cfg(not(target_os = "linux"))]
        let clock = libc::CLOCK_MONOTONIC;
        let mut now: libc::timespec = std::mem::zeroed();
        match libc::clock_gettime(clock, &mut now) {
            0 => Duration::new(now.tv_sec as u64, now.tv_nsec as u32),
            _ => Duration::MAX,
        }
    }
}

/// The folders a holder's socket may go in, in order (#1164): the data folder `dir`'s own; where
/// its path is too long for a socket (macOS: a user name over about 18 characters), one of `dir`'s
/// own in this user's `short` folder of the system (`launch::short_root`), named by its instance
/// key so two data folders never share one.
fn socket_folders(dir: &Path, short: Option<&Path>) -> Vec<PathBuf> {
    let own = short.map(|short| short_folder(short, names::SOCKET_DIR, dir));
    std::iter::once(dir.join(FOLDER)).chain(own).collect()
}

/// Data folder `dir`'s own folder in this user's `short` folder of the system.
fn short_folder(short: &Path, prefix: &str, dir: &Path) -> PathBuf {
    short.join(format!("{prefix}{}", instance_key(dir)))
}

/// [`Holders::tools_folder`]: `dir`'s own folder in `short` ([`socket_folders`]) where the
/// tools' socket `name` is too long in `sock_dir` and fits there; else `None`, `sock_dir` stays.
fn tools_folder(sock_dir: &Path, dir: &Path, short: Option<&Path>, name: &str) -> Option<PathBuf> {
    let file = trunkr_askpass::net::named_socket(name)?;
    let short = socket_folders(dir, short).into_iter().skip(1);
    let folders: Vec<PathBuf> = std::iter::once(sock_dir.to_owned()).chain(short).collect();
    let path = launch::socket_path(&folders, &file).ok()?;
    path.parent().filter(|folder| *folder != sock_dir).map(Path::to_path_buf)
}

/// "Delete my data" (#806) and every other uninstall (`--end-kept-terminals`), once the app was
/// found not running: every holder data folder `dir`'s registry names ends, its program with it.
/// Nothing of the data folder is deleted here: its own delete follows no link and tries again while
/// the holders' copies are let go (`uninstall`). The sockets' folder outside it goes here (#1164),
/// which that delete does not reach.
pub fn end_for_uninstall(dir: &Path) {
    end_and_sweep(dir, launch::short_root().as_deref());
}

/// [`end_for_uninstall`], with `short` for this user's folder of the system.
fn end_and_sweep(dir: &Path, short: Option<&Path>) {
    match read_registry(dir) {
        Ok(all) => {
            let bins = dir.join(FOLDER).join("bin");
            for entry in all.values().filter(|entry| entry.runs()) {
                end_holder(entry, &bins);
            }
        }
        Err(e) => log::error!("the kept terminals could not be read: {e}"),
    }
    // The former one too: a holder from before the rename has its socket there.
    let former = short.map(|short| short_folder(short, names::OLD_SOCKET_DIR, dir));
    for folder in socket_folders(dir, short).into_iter().skip(1).chain(former) {
        remove_sockets(&folder);
    }
}

/// The sockets in `folder` go, then the folder once that left it empty; a link is not followed,
/// and nothing else in it is touched.
#[cfg(unix)]
fn remove_sockets(folder: &Path) {
    use std::os::unix::fs::FileTypeExt;
    if !std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_socket()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    if let Err(e) = std::fs::remove_dir(folder) {
        log::warn!("{} not deleted: {e}", folder.display());
    }
}

/// None on Windows: a holder's address is a pipe ([`socket_folders`] has no folder outside).
#[cfg(windows)]
fn remove_sockets(_folder: &Path) {}

/// Ends the holder of `entry` if it is one copied to `bins` (#806). A per-machine uninstall runs
/// "Delete my data" elevated, and the registry naming the pid is the user's to write: no other
/// process ends. Its image is read and the process ended through one handle, so a pid taken
/// over in between is not ended.
#[cfg(windows)]
fn end_holder(entry: &Entry, bins: &Path) {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        QueryFullProcessImageNameW, TerminateProcess,
    };
    let Ok(bins) = std::fs::canonicalize(bins) else { return };
    // SAFETY: plain calls on a handle opened and closed here; `name` is valid for `len`.
    unsafe {
        let handle =
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, 0, entry.holder);
        if handle.is_null() {
            return;
        }
        let mut name = [0u16; 1024];
        let mut len = name.len() as u32;
        let named =
            QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, name.as_mut_ptr(), &mut len);
        let image = PathBuf::from(std::ffi::OsString::from_wide(&name[..len as usize]));
        if named != 0 && is_holder_in(&image, &bins) {
            if entry.chat {
                launch::end_chat_now(entry.holder);
            }
            TerminateProcess(handle, 1);
        }
        CloseHandle(handle);
    }
}

// shortcut: off Windows the uninstall runs as the user, who may end these processes anyway; read
// `/proc/<pid>/exe` there if it ever runs with more rights.
#[cfg(unix)]
fn end_holder(entry: &Entry, _bins: &Path) {
    entry.end();
}

/// Whether `image` is a holder in a folder of `bins` (canonical): both as the file system has
/// them, so another spelling of one path (case, 8.3 names, a link) matches.
#[cfg(windows)]
fn is_holder_in(image: &Path, bins: &Path) -> bool {
    let Ok(image) = std::fs::canonicalize(image) else { return false };
    let named = |p: &Path, name: &str| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name));
    // An older install's holder has the name of its day.
    let old = format!("{}.exe", names::OLD_HOLDER);
    (named(&image, BINARY) || named(&image, &old))
        && image.parent().and_then(Path::parent) == Some(bins)
}

/// The `bin/` folder a copy `holder` is in.
fn bin_name(holder: &Path) -> Option<String> {
    Some(holder.parent()?.file_name()?.to_str()?.to_owned())
}

/// Leaf `leaf`'s place in the registry made free: a holder it names that still runs is set
/// aside as lost (`<leaf>@<pid>`), so a new one never leaves it running unnamed.
fn make_room(all: &mut BTreeMap<String, Entry>, leaf: &str) {
    if let Some(old) = all.remove(leaf).filter(Entry::runs) {
        all.insert(format!("{leaf}@{}", old.holder), old);
    }
}

/// `installed` and the askpass helper beside it (#806; when it is there) copied into
/// `bins/<version>-<hash>/`, the hash over all, once: the same bytes are not written again (a
/// running file cannot be on Windows). On Windows the pinned pseudoconsole beside it goes too
/// (#1152), only with its pinned bytes: the holder loads it from beside itself. The holder's copy,
/// or an error. The other folders there go, but those `keep` names, and none while `keep` is
/// `None` (a holder runs that names none): a kept pane's ssh, relay and agent tools run the helper
/// of the build that started them, and its programs that build's pseudoconsole.
fn copy_binary(installed: &Path, bins: &Path, keep: Option<&[String]>) -> io::Result<PathBuf> {
    let mut files = vec![(BINARY, std::fs::read(installed)?)];
    // Optional, as beside the app: `cargo build -p trunkr` alone does not build it.
    if let Ok(bytes) = std::fs::read(installed.with_file_name(HELPER)) {
        files.push((HELPER, bytes));
    }
    // Optional too: without it the holder's programs run on Windows' own pseudoconsole.
    #[cfg(windows)]
    for (file, sha256) in trunkr_term::conpty::FILES {
        match std::fs::read(installed.with_file_name(file)) {
            Ok(bytes) if trunkr_term::conpty::is_pinned(&bytes, sha256) => {
                files.push((*file, bytes));
            }
            // The holder keeps no log, so why its programs run on Windows' own is said here.
            Ok(_) => log::warn!("{file} beside the app is not the pinned one: not copied"),
            Err(e) => log::warn!("{file} beside the app: {e}"),
        }
    }
    let mut hash = Sha256::new();
    for (_, bytes) in &files {
        hash.update(bytes);
    }
    let hash: String = hash.finalize()[..8].iter().map(|b| format!("{b:02x}")).collect();
    let name = format!("{}-{hash}", env!("CARGO_PKG_VERSION"));
    for (file, bytes) in &files {
        let target = bins.join(&name).join(file);
        let copied = copy_file(&target, bytes);
        // All but the holder's are best effort: without the helper the panes run the app's
        // (`Holders::helper`), without the pseudoconsole Windows' own.
        if *file != BINARY
            && let Err(e) = copied
        {
            log::warn!("{file} was not copied to {}: {e}", target.display());
            // One with other bytes that cannot go either (in use) would be handed to the panes.
            if std::fs::remove_file(&target).is_err() && target.is_file() {
                return Err(e);
            }
            continue;
        }
        copied?;
    }
    let kept = |old: &std::fs::DirEntry| {
        let old = old.file_name();
        old == name.as_str() || keep.is_none_or(|keep| keep.iter().any(|k| old == k.as_str()))
    };
    for old in std::fs::read_dir(bins)?.flatten().filter(|old| !kept(old)) {
        let _ = std::fs::remove_dir_all(old.path());
    }
    Ok(bins.join(name).join(BINARY))
}

/// `bytes` at `target`, written only when they differ (a running file cannot be on Windows).
fn copy_file(target: &Path, bytes: &[u8]) -> io::Result<()> {
    if std::fs::read(target).ok().as_deref() != Some(bytes) {
        if let Some(folder) = target.parent() {
            std::fs::create_dir_all(folder)?;
        }
        write_atomic(target, bytes)?;
    }
    // Every time: a copy a crash left between its write and this would never run.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// `ask`'s answer, asked again until it was yes once; one ask at a time, the others waiting for
/// its answer.
fn yes_kept(ran: &Mutex<bool>, ask: impl FnOnce() -> bool) -> bool {
    let mut ran = ran.lock().unwrap_or_else(PoisonError::into_inner);
    if !*ran {
        *ran = ask();
    }
    *ran
}

/// Whether a program in `holder`'s folder may run here: the copied holder, started as a pane's
/// is, answers as a holder ([`launch::probe`]). That it started is not enough: macOS runs a copy
/// that cannot run as a shell script (#1138).
fn can_run(holder: &Path) -> bool {
    match launch::probe(holder) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("{} cannot run here ({e}): panes run the app's helper", holder.display());
            false
        }
    }
}

/// A pane's terminal on a holder: it attaches to that holder again when its connection is lost.
pub struct OnHolder {
    holders: Arc<Holders>,
    leaf: String,
    /// The holder's address: a late attach never takes another holder the leaf has since.
    address: String,
    /// Whether this terminal's end ends the holder.
    armed: Arc<AtomicBool>,
}

impl OnHolder {
    /// The pane's terminal no longer ends the holder: its connection went, and the next one
    /// takes over that end.
    pub fn let_go(&self) {
        self.armed.store(false, Ordering::SeqCst);
    }

    /// The terminal again on this pane's holder, after its connection was lost while the program
    /// ran (no exit came); the old terminal no longer ends the holder. Nothing is armed: what it
    /// paints is what the pane showed already. `Err(true)`: it failed while the holder still runs
    /// for this pane (#809): the old terminal ends it again (the pane's close), and the pane
    /// tries later instead of showing as ended. `Err(false)`: the holder is gone.
    pub fn reattach(
        &self,
        theme: Theme,
        wake: async_channel::Sender<()>,
    ) -> Result<(Terminal, OnHolder), bool> {
        self.let_go();
        let attached = self.holders.attach_at(&self.leaf, Some(&self.address)).and_then(|kept| {
            let terminal = kept.hold.terminal(theme, wake, None);
            terminal.inspect_err(|e| log::error!("{}: {e:#}", self.leaf)).ok()
        });
        if let Some(attached) = attached {
            return Ok(attached);
        }
        let runs = self.runs();
        self.armed.store(runs, Ordering::SeqCst);
        Err(runs)
    }

    /// Whether this pane's holder still runs, named for it.
    fn runs(&self) -> bool {
        let entry = self.holders.read().ok().and_then(|mut all| all.remove(&self.leaf));
        entry.is_some_and(|entry| entry.address == self.address && entry.runs())
    }

    /// The pane went while it was not attached (#809): its holder ends, unless the app quits.
    pub fn end(&self) {
        if !self.holders.keeping.load(Ordering::SeqCst) {
            let _ = self.holders.end_one(&self.leaf, &self.address);
        }
    }
}

/// Ends a pane's holder (closing or starting the pane again), its entry with it: not while the
/// holders are kept, nor once a terminal that attached again took over, nor in a panic's unwind
/// (the app is crashing, not closing a pane).
struct Ender {
    inner: Box<dyn ChildKiller + Send + Sync>,
    holders: Arc<Holders>,
    leaf: String,
    address: String,
    armed: Arc<AtomicBool>,
}

impl fmt::Debug for Ender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ender").field("leaf", &self.leaf).finish()
    }
}

impl ChildKiller for Ender {
    fn kill(&mut self) -> io::Result<()> {
        let kept = self.holders.keeping.load(Ordering::SeqCst) || std::thread::panicking();
        if kept || !self.armed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let _ = self.holders.end_one(&self.leaf, &self.address);
        self.inner.kill()
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(Ender {
            inner: self.inner.clone_killer(),
            holders: self.holders.clone(),
            leaf: self.leaf.clone(),
            address: self.address.clone(),
            armed: self.armed.clone(),
        })
    }
}

/// The holder's program as the terminal's child, ended through [`Ender`].
#[derive(Debug)]
struct Held {
    child: Box<dyn Child + Send + Sync>,
    ender: Ender,
}

impl ChildKiller for Held {
    fn kill(&mut self) -> io::Result<()> {
        self.ender.kill()
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        self.ender.clone_killer()
    }
}

impl Child for Held {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait()
    }

    fn process_id(&self) -> Option<u32> {
        self.child.process_id()
    }

    #[cfg(windows)]
    fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
        None
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use trunkr_core::names;

    use portable_pty::ChildKiller;
    use trunkr_core::agent_tools::{SOCK_VAR, TOKEN_VAR};
    use trunkr_core::palette::ThemeId;
    use trunkr_secrets::SafeStorage;
    use trunkr_term::{SpawnSpec, Terminal};

    use super::{
        BINARY, COPY, Ender, Entry, FOLDER, GUESS, HELPER, Hold, Holders, OnHolder, REGISTRY,
        RunsOn, SEAL_TAG, TOOLS_TAG, bin_name, copy_binary, end_for_uninstall, identity,
        sealed_text, socket_folders, this_boot, tools_folder, tools_identity, yes_kept,
    };
    use crate::launch::{Keep, Launch};
    use crate::pane::Shell;

    /// A line the shell answers with 37035, which neither the line nor a prompt shows.
    pub(crate) const ASK: &str =
        if cfg!(windows) { "set /a 12345*3\r" } else { "echo $((12345*3))\r" };
    pub(crate) const ANSWER: &str = "37035";

    /// Holders on `dir` with a stand-in for the binary, which starts nothing.
    pub(crate) fn fake(dir: &Path) -> Arc<Holders> {
        let installed = dir.join(BINARY);
        std::fs::write(&installed, b"not a holder").unwrap();
        Holders::with(dir, installed, SafeStorage::with_random_key()).unwrap()
    }

    /// The holder the workspace's build put beside the test's folder.
    pub(crate) fn built_holder() -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        let holder = exe.parent().and_then(Path::parent).unwrap().join(BINARY);
        assert!(holder.is_file(), "{} is built with the workspace", holder.display());
        holder
    }

    /// #806: a copy that cannot run here is not handed to the panes; one that runs is.
    #[test]
    fn only_a_copy_that_runs_is_handed_to_the_panes() {
        let tmp = tempfile::tempdir().unwrap();
        let blocked = tmp.path().join(BINARY);
        std::fs::write(&blocked, b"not a program").unwrap();
        assert!(!super::can_run(&blocked));
        assert!(super::can_run(&built_holder()));
    }

    fn shell() -> PathBuf {
        if cfg!(windows) {
            std::env::var_os("COMSPEC")
                .map_or_else(|| r"C:\Windows\System32\cmd.exe".into(), PathBuf::from)
        } else {
            "/bin/sh".into()
        }
    }

    /// Ends a holder the test started apart from itself, if it still runs.
    pub(crate) struct Reap(Entry);

    impl Drop for Reap {
        fn drop(&mut self) {
            if !self.0.runs() {
                return;
            }
            let pid = self.0.holder.to_string();
            let _ = if cfg!(windows) {
                Command::new("taskkill").args(["/F", "/T", "/PID", &pid]).output()
            } else {
                Command::new("kill").args(["-9", &pid]).output()
            };
        }
    }

    /// Whether `check` holds within 30 s, looked at every 50 ms.
    pub(crate) fn soon(mut check: impl FnMut() -> bool) -> bool {
        let until = Instant::now() + Duration::from_secs(30);
        while Instant::now() < until {
            if check() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    pub(crate) fn shows(terminal: &Terminal, text: &str) -> bool {
        terminal.screen_rows().iter().any(|row| row.contains(text))
    }

    /// Holders whose workspace is up, and a shell in a holder of its own for leaf `pane-1`, as a
    /// pane starts one; the guard ends that holder should the test not.
    pub(crate) fn shell_on_a_holder(dir: &Path) -> (Arc<Holders>, Hold, Reap) {
        let holders = Holders::with(dir, built_holder(), SafeStorage::with_random_key()).unwrap();
        holders.end_with_panes();
        let spec =
            SpawnSpec { program: shell(), args: Vec::new(), cwd: dir.into(), env: Vec::new() };
        let hold =
            holders.spawn("pane-1", None, &spec, || Some(GUESS), ThemeId::default()).unwrap();
        let entry = holders.read().unwrap().remove("pane-1").expect("in the registry");
        (holders, hold, Reap(entry))
    }

    /// Leaf `leaf`'s attach fails from now on: its entry's token opens to nothing. The sealed
    /// token it had, for [`mend_attach`].
    pub(crate) fn break_attach(holders: &Holders, leaf: &str) -> String {
        let sealed = holders.read().unwrap()[leaf].token.clone();
        let broken = holders.storage.encrypt_string("hunter2").unwrap();
        holders.change(|all| all.get_mut(leaf).unwrap().token = broken).unwrap();
        sealed
    }

    /// Leaf `leaf`'s attach works again: `sealed` is its token once more.
    pub(crate) fn mend_attach(holders: &Holders, leaf: &str, sealed: String) {
        holders.change(|all| all.get_mut(leaf).unwrap().token = sealed).unwrap();
    }

    #[test]
    fn the_holder_runs_from_a_copy_made_once_per_build() {
        let dir = tempfile::tempdir().unwrap();
        let installed = dir.path().join(BINARY);
        std::fs::write(&installed, b"build one").unwrap();
        let bins = dir.path().join("bin");
        std::fs::create_dir_all(bins.join("0.0.1-0123456789abcdef")).unwrap();
        let copy = copy_binary(&installed, &bins, Some(&[])).unwrap();
        assert!(copy.starts_with(&bins) && copy.ends_with(BINARY), "{}", copy.display());
        assert_eq!(std::fs::read(&copy).unwrap(), b"build one");
        assert!(!bins.join("0.0.1-0123456789abcdef").exists(), "an older build's copy goes");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "it runs, for this user");
        }
        let written = std::fs::metadata(&copy).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(copy_binary(&installed, &bins, Some(&[])).unwrap(), copy);
        let again = std::fs::metadata(&copy).unwrap().modified().unwrap();
        assert_eq!(written, again, "the same build is not written again");
        std::fs::write(&installed, b"build two").unwrap();
        let next = copy_binary(&installed, &bins, Some(&[])).unwrap();
        assert_ne!(next, copy);
        assert_eq!(std::fs::read(&next).unwrap(), b"build two");
        assert!(!copy.exists(), "the last build's copy goes when nothing runs it");
    }

    /// #806, an update while kept terminals run: the helper is copied beside the holder (so the
    /// installer finds neither in use), and an older build's folder stays while a holder that
    /// runs from it runs: its pane's ssh, relay and agent tools run the helper there.
    #[test]
    fn an_update_keeps_the_copies_running_holders_run_from() {
        let dir = tempfile::tempdir().unwrap();
        let holders = fake(dir.path());
        std::fs::write(dir.path().join(HELPER), b"the helper").unwrap();
        let bins = dir.path().join("holders").join("bin");
        for old in ["0.0.1-runs", "0.0.1-ended"] {
            std::fs::create_dir_all(bins.join(old)).unwrap();
        }
        let (_, start) = me();
        let named =
            |bin: Option<&str>, start: u64| Entry { bin: bin.map(str::to_owned), ..mine(start) };
        holders
            .change(|all| {
                all.insert("pane-1".into(), named(Some("0.0.1-runs"), start));
                all.insert("pane-2".into(), named(Some("0.0.1-ended"), start + 1));
            })
            .unwrap();
        let copy = holders.binary().expect("copied");
        let folder = copy.parent().unwrap();
        assert_eq!(std::fs::read(folder.join(HELPER)).unwrap(), b"the helper", "the helper too");
        assert_eq!(holders.helper(), Some(folder.join(HELPER)));
        assert!(bins.join("0.0.1-runs").is_dir(), "a running holder's folder stays");
        assert!(!bins.join("0.0.1-ended").exists(), "an ended one's goes");

        // The hash covers both: a new helper is a new folder.
        let again = copy_binary(&dir.path().join(BINARY), &bins, None).unwrap();
        assert_eq!(again, copy, "the same bytes, the same folder");
        std::fs::write(dir.path().join(HELPER), b"the next helper").unwrap();
        let next = copy_binary(&dir.path().join(BINARY), &bins, None).unwrap();
        assert_ne!(next, copy);
        assert!(copy.exists() && bins.join("0.0.1-runs").is_dir(), "none goes without a list");
    }

    /// #1152: the pinned pseudoconsole beside the app goes into the holder's folder, which the
    /// holder loads it from; files of that name with other bytes stay behind.
    #[cfg(windows)]
    #[test]
    fn the_pinned_pseudoconsole_goes_with_the_holder() {
        use trunkr_term::conpty::{FILES, check};
        let dir = tempfile::tempdir().unwrap();
        let installed = dir.path().join(BINARY);
        std::fs::write(&installed, b"the holder").unwrap();
        let bins = dir.path().join("bin");
        for (file, _) in FILES {
            std::fs::write(dir.path().join(file), b"not the pinned bytes").unwrap();
        }
        let copy = copy_binary(&installed, &bins, Some(&[])).unwrap();
        for (file, _) in FILES {
            assert!(!copy.with_file_name(file).exists(), "{file} with other bytes was copied");
        }
        // The pinned files: `TRUNKR_CONPTY_DIR` (CI), else where `node scripts/conpty.mjs
        // target/debug` puts them.
        let exe = std::env::current_exe().unwrap();
        let pinned = match std::env::var_os("TRUNKR_CONPTY_DIR") {
            Some(pinned) => PathBuf::from(pinned),
            None => exe.parent().and_then(Path::parent).unwrap().to_path_buf(),
        };
        for (file, _) in FILES {
            if let Err(e) = std::fs::copy(pinned.join(file), dir.path().join(file)) {
                panic!("{}: {e}: node scripts/conpty.mjs {0}", pinned.display());
            }
        }
        let next = copy_binary(&installed, &bins, Some(&[])).unwrap();
        assert_ne!(next, copy, "the hash covers them: a new folder");
        assert_eq!(check(next.parent().unwrap()), Ok(()), "the holder finds them there");
    }

    /// #844: a pane asking for the helper while the copy thread may still be at it gets the copy,
    /// one copy for both (the wait itself is `copied`'s and `copy_ran`'s: one init, one ask).
    #[test]
    fn a_pane_asking_beside_the_copy_thread_gets_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::copy(built_holder(), app.join(BINARY)).unwrap();
        std::fs::write(app.join(HELPER), b"the helper").unwrap();
        let data = dir.path().join("data");
        let holders =
            Holders::with(&data, app.join(BINARY), SafeStorage::with_random_key()).unwrap();
        let warm = holders.clone();
        let copying = std::thread::spawn(move || warm.copy_runs());
        // What a pane's spawn asks the helper hook.
        let helper = holders.pane_helper().expect("waited for the copy");
        assert!(copying.join().unwrap());
        assert!(helper.starts_with(data.join("holders").join("bin")), "{}", helper.display());
        assert!(*holders.copy_ran.lock().unwrap(), "the yes is kept");
        // A copy that cannot run here (an app-control policy, a `noexec` home) is not handed on:
        // the panes keep the app's helper.
        let blocked = dir.path().join("blocked");
        std::fs::create_dir_all(&blocked).unwrap();
        std::fs::write(blocked.join(BINARY), b"not a program").unwrap();
        std::fs::write(blocked.join(HELPER), b"the helper").unwrap();
        let other = dir.path().join("other-data");
        let holders =
            Holders::with(&other, blocked.join(BINARY), SafeStorage::with_random_key()).unwrap();
        assert!(holders.helper().is_some(), "copied all the same");
        assert_eq!(holders.pane_helper(), None);
    }

    /// #844: whether the copy runs is kept only once it did; a no is asked again, never two asks
    /// at once.
    #[test]
    fn only_a_yes_of_the_copy_check_is_kept() {
        let ran = Mutex::new(false);
        let mut asked = 0;
        let mut ask = |answer| {
            asked += 1;
            answer
        };
        assert!(!yes_kept(&ran, || ask(false)));
        assert!(yes_kept(&ran, || ask(true)), "asked again after a no");
        assert!(yes_kept(&ran, || ask(false)), "a yes stays");
        assert_eq!(asked, 2);
    }

    /// #806, an AppImage closed with terminals kept: its mount, the folder beside the app, goes
    /// with it, and a kept pane's next ssh and its agent tools still find their helper.
    #[test]
    fn the_helper_stays_when_the_folder_beside_the_app_goes() {
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(&mount).unwrap();
        std::fs::write(mount.join(BINARY), b"the holder").unwrap();
        std::fs::write(mount.join(HELPER), b"the helper").unwrap();
        let data = dir.path().join("data");
        let holders =
            Holders::with(&data, mount.join(BINARY), SafeStorage::with_random_key()).unwrap();
        let helper = holders.helper().expect("copied");
        assert!(helper.starts_with(data.join("holders").join("bin")), "{}", helper.display());
        std::fs::remove_dir_all(&mount).unwrap();
        assert_eq!(holders.helper(), Some(helper.clone()));
        assert_eq!(std::fs::read(&helper).unwrap(), b"the helper");
    }

    /// #806: "Delete my data" while terminals are kept ends them, and the data folder goes whole,
    /// the holder's copy it ran from too.
    #[test]
    fn delete_my_data_ends_kept_terminals_and_deletes_the_folder() {
        use trunkr_pulse::uninstall::{Targets, delete_user_data};
        // Under `/tmp` off Windows: macOS' own temp folder leaves too little of the 100 bytes a
        // socket's path may have for `<data folder>/holders/<name>.sock` (#1138).
        let root = if cfg!(unix) { tempfile::tempdir_in("/tmp") } else { tempfile::tempdir() };
        let root = root.unwrap();
        let dir = root.path().join(names::DATA_DIR);
        let holders = Holders::with(&dir, built_holder(), SafeStorage::with_random_key()).unwrap();
        // Its program runs outside the folder, as a pane's does.
        let cwd = root.path().into();
        let spec = SpawnSpec { program: shell(), args: Vec::new(), cwd, env: Vec::new() };
        let theme = ThemeId::default();
        let hold = holders.spawn("pane-1", None, &spec, || Some(GUESS), theme).unwrap();
        let entry = holders.read().unwrap().remove("pane-1").expect("in the registry");
        let _reap = Reap(entry.clone());
        assert_eq!(entry.bin, holders.binary().as_deref().and_then(bin_name), "its folder named");
        // The app quit with it kept.
        holders.keep();
        drop(hold);
        drop(holders);
        assert!(entry.runs());

        let targets = Targets {
            data_dirs: vec![dir.clone()],
            before: Some(end_for_uninstall),
            ..Targets::default()
        };
        let report = delete_user_data(&targets).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(!dir.exists(), "the data folder is gone");
        assert!(soon(|| !entry.runs()), "the kept terminal ended");
    }

    /// #806: Delete my data ends no process but a holder run from the data folder's `bin/`: the
    /// registry is the user's to write, and a per-machine uninstall runs it elevated.
    #[cfg(windows)]
    #[test]
    fn delete_my_data_ends_only_a_holder() {
        let dir = tempfile::tempdir().unwrap();
        let holders = fake(dir.path());
        // There, so the image is what decides.
        std::fs::create_dir_all(dir.path().join("holders").join("bin")).unwrap();
        let mut other = Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let start = trunkr_askpass::peer::root(other.id()).unwrap().1;
        let named = Entry { holder: other.id(), start, ..mine(start) };
        let _reap = Reap(named.clone());
        holders
            .change(|all| {
                all.insert("pane-1".into(), named.clone());
            })
            .unwrap();
        assert!(named.runs());
        end_for_uninstall(dir.path());
        std::thread::sleep(Duration::from_millis(300));
        let ran = named.runs();
        let _ = other.kill();
        let _ = other.wait();
        assert!(ran, "not a holder: it runs on");
    }

    /// #806: a link in the data folder is not followed: Delete my data, elevated at a per-machine
    /// uninstall, deletes the link and nothing it points at.
    #[cfg(windows)]
    #[test]
    fn delete_my_data_follows_no_link_in_the_data_folder() {
        use trunkr_pulse::uninstall::{Targets, delete_user_data};
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(names::DATA_DIR);
        let elsewhere = root.path().join("elsewhere");
        std::fs::create_dir_all(elsewhere.join("bin").join("kept")).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let link = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(dir.join("holders"))
            .arg(&elsewhere)
            .output()
            .unwrap();
        assert!(link.status.success(), "{}", String::from_utf8_lossy(&link.stderr));
        let targets = Targets {
            data_dirs: vec![dir.clone()],
            before: Some(end_for_uninstall),
            ..Targets::default()
        };
        let report = delete_user_data(&targets).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(!dir.exists(), "the data folder is gone");
        assert!(elsewhere.join("bin").join("kept").is_dir(), "what the link names stays");
    }

    /// #806: a helper that cannot be copied leaves the holder's copy (the panes run the app's
    /// helper then), and kept terminals stay on.
    #[test]
    fn a_helper_that_cannot_be_copied_leaves_the_holder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(BINARY), b"the holder").unwrap();
        std::fs::write(dir.path().join(HELPER), b"the helper").unwrap();
        let bins = dir.path().join("bins");
        let copy = copy_binary(&dir.path().join(BINARY), &bins, None).unwrap();
        let helper = copy.with_file_name(HELPER);
        std::fs::remove_file(&helper).unwrap();
        std::fs::create_dir(&helper).unwrap();
        assert_eq!(copy_binary(&dir.path().join(BINARY), &bins, None).unwrap(), copy);
        assert!(!helper.is_file(), "no helper is named in the copy's folder");
    }

    #[test]
    fn a_pane_started_again_keeps_its_new_holders_entry() {
        let dir = tempfile::tempdir().unwrap();
        let holders = fake(dir.path());
        let (_, start) = me();
        let entry = |address: &str, start: u64| Entry { address: address.into(), ..mine(start) };
        assert!(entry("a", start).runs());
        assert!(!entry("a", start + 1).runs(), "a pid another process took since is not it");
        holders
            .change(|all| {
                all.insert("pane-1".into(), entry("new", start));
            })
            .unwrap();
        holders.forget("old");
        let all = holders.read().unwrap();
        assert!(all.contains_key("pane-1"), "the old terminal's end leaves the new one");
        holders.forget("new");
        assert!(holders.read().unwrap().is_empty(), "gone at once for this run");
        let file = || std::fs::read_to_string(dir.path().join(REGISTRY)).unwrap();
        assert!(file().contains("pane-1"), "written once for all that end about now");
        assert!(soon(|| !file().contains("pane-1")));
    }

    /// A holder no tab names, as a start finds one (#809): process `pid` stands in for it.
    pub(crate) fn name_lost(holders: &Holders, pid: u32) {
        name_as(holders, &format!("pane-9@{pid}"), pid);
    }

    /// Process `pid` named as the holder of `key` (a pane's leaf, or a lost one's).
    pub(crate) fn name_as(holders: &Holders, key: &str, pid: u32) {
        let start = trunkr_askpass::peer::root(pid).expect("it runs").1;
        let entry = Entry { holder: pid, start, ..mine(start) };
        holders
            .change(|all| {
                all.insert(key.to_owned(), entry);
            })
            .unwrap();
    }

    /// The program of the holder of `key` started on `account`; `Err`: why without it.
    pub(crate) fn name_account(holders: &Holders, key: &str, account: Result<&str, &str>) {
        holders
            .change(|all| {
                let entry = all.get_mut(key).unwrap();
                entry.account = account.ok().map(Into::into);
                entry.account_error = account.err().map(Into::into);
            })
            .unwrap();
    }

    /// Process `pid` named as the program of the holder of `key` (#869).
    pub(crate) fn name_program(holders: &Holders, key: &str, pid: u32) {
        let process = trunkr_askpass::peer::root(pid).expect("it runs");
        holders.change(|all| all.get_mut(key).unwrap().process = Some(process)).unwrap();
    }

    /// A pane's kill that is never written: the app ended first.
    #[derive(Debug)]
    struct Unsent;

    impl ChildKiller for Unsent {
        fn kill(&mut self) -> std::io::Result<()> {
            Ok(())
        }

        fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
            Box::new(Unsent)
        }
    }

    /// #809: closing a pane ends its holder by its process before its entry goes. The app may end
    /// before its connection writes the kill: the pane's program has ended anyway, and no holder
    /// runs on that "End all terminals" cannot reach.
    #[test]
    fn a_closed_panes_holder_ends_though_its_kill_is_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let (holders, hold, reap) = shell_on_a_holder(dir.path());
        let entry = &reap.0;
        // Its program, watched as a holder is: the pid with its start.
        let pid = hold.remote.child.process_id().unwrap();
        let start = trunkr_askpass::peer::root(pid).unwrap().1;
        let program = Entry { holder: pid, start, ..mine(start) };
        let _reap = Reap(program.clone());
        let mut ender = Ender {
            inner: Box::new(Unsent),
            holders: holders.clone(),
            leaf: "pane-1".into(),
            address: entry.address.clone(),
            armed: Arc::new(AtomicBool::new(true)),
        };
        ender.kill().unwrap();
        assert!(soon(|| !entry.runs()), "the closed pane's holder ended");
        assert!(soon(|| !program.runs()), "its program with it");
        assert!(holders.read().unwrap().is_empty(), "its entry went after it");
        drop(hold);
    }

    /// #831: a holder ended as it starts (a pane closed at once, End all terminals, Delete my data)
    /// takes its program with it: on Windows its pseudoconsole, asking for the cursor then, never
    /// notices, and the program would run on with a console nobody shows. That moment is a few ms
    /// wide, so the end comes after each of a few waits.
    #[test]
    fn a_holder_ended_as_it_starts_ends_its_program() {
        for wait in [0, 2, 4, 8, 16, 32] {
            let dir = tempfile::tempdir().unwrap();
            let (_holders, hold, reap) = shell_on_a_holder(dir.path());
            let pid = hold.remote.child.process_id().unwrap();
            let start = trunkr_askpass::peer::root(pid).unwrap().1;
            let program = Entry { holder: pid, start, ..mine(start) };
            let _reap = Reap(program.clone());
            std::thread::sleep(Duration::from_millis(wait));
            super::end_process(reap.0.holder);
            assert!(soon(|| !reap.0.runs()), "the holder ended ({wait} ms)");
            assert!(soon(|| !program.runs()), "its program with it ({wait} ms)");
            drop(hold);
        }
    }

    /// #831: what a kept program starts is not ended with its holder, as from a pane that is not
    /// kept: here a program with a console of its own, which no console's end reaches either.
    #[cfg(windows)]
    #[test]
    fn what_a_kept_program_starts_outlives_its_holder() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data");
        let holders = Holders::with(&dir, built_holder(), SafeStorage::with_random_key()).unwrap();
        holders.end_with_panes();
        let said = root.path().join("child.pid");
        let start = "$p = Start-Process ping '-n','60','127.0.0.1' -WindowStyle Hidden -PassThru";
        let line =
            format!("{start}; Set-Content -LiteralPath '{}' $p.Id; Start-Sleep 60", said.display());
        let args = vec!["-NoProfile".into(), "-Command".into(), line];
        let spec = SpawnSpec {
            program: "powershell.exe".into(),
            args,
            cwd: root.path().into(),
            env: vec![],
        };
        let hold =
            holders.spawn("pane-1", None, &spec, || Some(GUESS), ThemeId::default()).unwrap();
        let reap = Reap(holders.read().unwrap().remove("pane-1").expect("in the registry"));
        let watched = |pid: u32| {
            let start = trunkr_askpass::peer::root(pid).unwrap().1;
            Entry { holder: pid, start, ..mine(start) }
        };
        let program = watched(hold.remote.child.process_id().unwrap());
        let _program = Reap(program.clone());
        let child = || std::fs::read_to_string(&said).ok()?.trim().parse::<u32>().ok();
        assert!(soon(|| child().is_some()), "the program started its child");
        let child = watched(child().unwrap());
        let _child = Reap(child.clone());
        super::end_process(reap.0.holder);
        assert!(soon(|| !program.runs()), "the program ended with its holder");
        std::thread::sleep(Duration::from_secs(1));
        assert!(child.runs(), "what it started runs on");
        drop(hold);
    }

    /// #809: a pane whose connection dropped and whose attach again fails while its program runs
    /// is not ended: its holder stays named for it, its close would end it, and the next try
    /// attaches.
    #[test]
    fn a_failed_attach_again_leaves_the_pane_running_and_tries_again() {
        let dir = tempfile::tempdir().unwrap();
        let (holders, hold, reap) = shell_on_a_holder(dir.path());
        let entry = &reap.0;
        let theme = *ThemeId::default().terminal();
        let (wake, woken) = async_channel::bounded(1);
        let first = Terminal::remote(hold.remote, hold.size, theme, wake, None).unwrap();
        first.input(ASK.as_bytes());
        assert!(soon(|| shows(&first, ANSWER)), "{:?}", first.screen_rows());
        let other = holders.attach("pane-1").expect("it runs");
        assert!(soon(|| woken.is_closed()), "the first connection ends");

        // Its attach again fails: the entry's token opens to nothing for a while.
        let sealed = break_attach(&holders, "pane-1");
        let (wake, _woken) = async_channel::bounded(1);
        assert_eq!(hold.on_holder.reattach(theme, wake).err(), Some(true), "it runs on");
        assert!(hold.on_holder.armed.load(Ordering::SeqCst), "the pane's close ends it again");
        assert!(holders.read().unwrap().contains_key("pane-1"), "still the pane's, not lost");
        assert!(entry.runs());

        mend_attach(&holders, "pane-1", sealed);
        let (wake, _woken) = async_channel::bounded(1);
        let (again, _) = hold.on_holder.reattach(theme, wake).expect("the next try attaches");
        assert!(soon(|| shows(&again, ANSWER)), "{:?}", again.screen_rows());
        drop(first);
        other.hold.on_holder.armed.store(false, Ordering::SeqCst);
        drop(other);
        drop(again);
        assert!(soon(|| !entry.runs()), "the pane's close ends it");
    }

    /// "Delete my data" ends the holders of either name, and nothing else in their folder.
    #[cfg(windows)]
    #[test]
    fn a_holder_is_known_by_its_former_name_too() {
        let dir = tempfile::tempdir().unwrap();
        let bins = std::fs::canonicalize(dir.path()).unwrap();
        let build = bins.join("0.1.0-ab");
        std::fs::create_dir(&build).unwrap();
        let former = format!("{}.exe", names::OLD_HOLDER);
        for (file, holder) in [(BINARY, true), (&former, true), (HELPER, false)] {
            std::fs::write(build.join(file), b"x").unwrap();
            assert_eq!(super::is_holder_in(&build.join(file), &bins), holder, "{file}");
        }
        std::fs::write(bins.join(&former), b"x").unwrap();
        assert!(!super::is_holder_in(&bins.join(&former), &bins), "not in a build's folder");
    }

    /// This test's process, as a holder's: it runs.
    fn me() -> (u32, u64) {
        let me = std::process::id();
        (me, trunkr_askpass::peer::root(me).unwrap().1)
    }

    /// An entry for this test's process, started at `start`.
    fn mine(start: u64) -> Entry {
        Entry {
            address: "here".into(),
            holder: std::process::id(),
            start,
            token: String::new(),
            tools_address: None,
            root: None,
            tools: None,
            bin: None,
            process: None,
            boot: this_boot().map(Into::into),
            account: None,
            account_error: None,
            held: None,
            program: PathBuf::new(),
            cwd: PathBuf::new(),
            started: 0,
            chat: false,
        }
    }

    /// #899: Linux counts a start from the boot, so after a reboot an entry's pid and start can
    /// name another process: an entry of another boot runs no more, and nothing ends by it.
    #[test]
    fn an_entry_of_another_boot_names_no_process() {
        #[cfg(target_os = "linux")]
        assert!(this_boot().is_some(), "Linux names its boot");
        let dir = tempfile::tempdir().unwrap();
        let holders = fake(dir.path());
        let (_, start) = me();
        assert!(mine(start).runs());
        assert!(Entry { boot: None, ..mine(start) }.runs(), "an older build's entry");
        let earlier = Entry { boot: Some("an earlier boot".into()), ..mine(start) };
        assert!(!earlier.runs());
        holders
            .change(|all| {
                all.insert("pane-1".into(), earlier);
            })
            .unwrap();
        assert_eq!(holders.running(), 0);
        // This test's own process has its pid and start: ending it would end the test.
        holders.end_all();
        assert!(holders.read().unwrap().is_empty());
    }

    /// #899: a holder is named before the attach, so an app that ends after the attach leaves
    /// one a start finds. Shown by a failed attach: the leaf's running holder was set aside
    /// first, and the new entry goes again.
    #[test]
    fn a_holder_is_named_before_the_attach() {
        let dir = tempfile::tempdir().unwrap();
        let holders = fake(dir.path());
        let (me, start) = me();
        holders
            .change(|all| {
                all.insert("pane-1".into(), mine(start));
            })
            .unwrap();
        let spec = SpawnSpec {
            program: PathBuf::from("none"),
            args: Vec::new(),
            cwd: dir.path().into(),
            env: Vec::new(),
        };
        let token = "0".repeat(64);
        let connect = |entry: &Entry, token: &str| holders.connect("pane-1", entry, token);
        let about = ("pane-1", None, &spec);
        assert!(holders.register(about, false, &token, "nowhere", (me, me), connect).is_err());
        let keys: Vec<String> = holders.read().unwrap().into_keys().collect();
        assert_eq!(keys, [format!("pane-1@{me}")]);
    }

    /// #510: the token goes only to the holder it was sealed for. An agent that copies another
    /// sealed value (an SSH password) into the registry, or a token into another entry, gets
    /// nothing sent.
    #[test]
    fn a_token_opens_only_for_the_holder_it_was_sealed_for() {
        let dir = tempfile::tempdir().unwrap();
        let holders = fake(dir.path());
        let (_, start) = me();
        let token = "ab".repeat(32);
        let seal = |text: &str| holders.storage.encrypt_string(text).unwrap();
        let here = identity(std::process::id(), start, "here");
        let own =
            Entry { token: seal(sealed_text(SEAL_TAG, &token, &here).as_str()), ..mine(start) };
        assert_eq!(holders.token_of(&own).unwrap().as_str(), token);
        let elsewhere = Entry { address: "elsewhere".into(), ..own.clone() };
        let other = Entry { holder: own.holder + 1, ..own.clone() };
        let later = Entry { start: start + 1, ..own.clone() };
        let password = Entry { token: seal("hunter2"), ..own.clone() };
        let tagged = Entry { token: seal(&format!("{SEAL_TAG}hunter2 1 2 here")), ..own.clone() };
        let tools =
            Entry { token: seal(sealed_text(TOOLS_TAG, &token, &here).as_str()), ..mine(start) };
        for entry in [elsewhere, other, later, password, tagged, tools] {
            assert!(holders.token_of(&entry).is_err(), "{}", entry.address);
        }

        // A pane's tools token opens only for what it was sealed with: its holder, the process
        // it is bound to and the listener; a holder token is never one.
        let root = (std::process::id(), start);
        let with_tools = |entry: Entry, sealed: &str| Entry {
            tools_address: Some("tools".into()),
            root: Some(root),
            tools: Some(seal(sealed)),
            ..entry
        };
        let tools_text = sealed_text(TOOLS_TAG, &token, &tools_identity(&own, root, "tools"));
        let kept = with_tools(own.clone(), &tools_text);
        let opened = holders.tools_of(&kept).expect("its own");
        assert_eq!(
            (opened.token.as_str(), opened.root, opened.address.as_str()),
            (token.as_str(), root, "tools")
        );
        let moved = Entry { root: Some((root.0, root.1 + 1)), ..kept.clone() };
        let elsewhere = Entry { tools_address: Some("other".into()), ..kept.clone() };
        let other_holder = Entry { holder: kept.holder + 1, ..kept.clone() };
        let holder_token = with_tools(own.clone(), &sealed_text(SEAL_TAG, &token, &here));
        for entry in [moved, elsewhere, other_holder, holder_token, own.clone()] {
            assert!(holders.tools_of(&entry).is_none());
        }

        // One that runs but opens to nothing gets nothing sent, and stays its leaf's: the pane
        // says that it runs on, and tries again.
        let foreign = Entry { token: seal("hunter2"), ..mine(start) };
        holders
            .change(|all| {
                all.insert("pane-1".into(), foreign);
            })
            .unwrap();
        let kept = holders.attach("pane-1").expect("its pane shows that it runs");
        assert!(holders.read().unwrap().contains_key("pane-1"));
        let theme = *ThemeId::default().terminal();
        let (wake, woken) = async_channel::bounded(1);
        let (terminal, on_holder) = kept.hold.terminal(theme, wake, None).unwrap();
        assert!(soon(|| woken.is_closed()), "its connection is lost, so the pane tries again");
        assert!(shows(&terminal, "still runs"), "{:?}", terminal.screen_rows());
        assert!(terminal.exit_code().is_none(), "not shown as ended");
        let (wake, _woken) = async_channel::bounded(1);
        assert_eq!(on_holder.reattach(theme, wake).err(), Some(true), "it runs on");
    }

    /// What a start without holders of its own goes by: a leaf whose terminal runs on is named,
    /// and a registry that does not say so names none for sure. An entry that does not read takes
    /// no other with it; what is no registry at all is set aside, so later panes have a new one.
    #[test]
    fn a_start_knows_which_terminals_run_on() {
        let dir = tempfile::tempdir().unwrap();
        let holders = fake(dir.path());
        let (_, start) = me();
        holders
            .change(|all| {
                all.insert("runs".into(), mine(start));
                all.insert("ended".into(), mine(start + 1));
                all.insert("odd".into(), mine(start));
                all.insert("no-tab".into(), mine(start));
            })
            .unwrap();
        let file = dir.path().join(REGISTRY);
        let mut all: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        all["odd"]["holder"] = "of a later build".into();
        std::fs::write(&file, all.to_string()).unwrap();
        let leaves = ["runs", "ended", "odd"].map(String::from);
        let of = || RunsOn::of(dir.path(), &leaves);
        let runs_on = of().expect("it reads");
        assert!(runs_on.runs("runs"));
        assert!(!runs_on.runs("ended") && !runs_on.runs("no-tab"));
        assert_eq!(holders.running(), 2, "the entries that read are still known");

        std::fs::write(&file, b"{ half").unwrap();
        std::fs::write(dir.path().join(COPY), b"{ half").unwrap();
        assert!(of().is_none(), "any may run on");
        assert!(!file.exists(), "set aside");
        assert!(of().is_some_and(|runs_on| !runs_on.runs("runs")));
        std::fs::write(&file, b"{ half").unwrap();
        let long_ago = std::time::SystemTime::now() - super::since_boot() - Duration::from_secs(60);
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(long_ago).unwrap();
        assert!(of().is_some(), "no terminal outlives the system's start");
    }

    /// What keeps the data folder where it is at a start (`crate::rename`): a holder that runs, and
    /// a registry that may name one. Not one from before the system started, which is set aside.
    #[test]
    fn a_holder_that_runs_or_may_run_holds_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let holders = fake(dir.path());
        assert!(!super::any_runs(dir.path()), "no registry");
        let start = trunkr_askpass::peer::root(std::process::id()).unwrap().1;
        let set = |start| {
            holders.change(|all| drop(all.insert("pane-1".into(), mine(start)))).unwrap();
        };
        set(start);
        assert!(super::any_runs(dir.path()));
        // The same process id, started at another time: it ended.
        set(start + 1);
        assert!(!super::any_runs(dir.path()));

        let file = dir.path().join(REGISTRY);
        std::fs::write(&file, b"{ half").unwrap();
        std::fs::remove_file(dir.path().join(COPY)).unwrap();
        assert!(super::any_runs(dir.path()), "it may name one");
        assert!(file.is_file());
        let long_ago = std::time::SystemTime::now() - super::since_boot() - Duration::from_secs(60);
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(long_ago).unwrap();
        assert!(!super::any_runs(dir.path()));
        assert!(!file.exists());
        let entries = std::fs::read_dir(dir.path()).unwrap().flatten();
        let aside = entries.map(|e| e.file_name().to_string_lossy().into_owned());
        let aside = aside.filter(|n| n.starts_with(REGISTRY)).collect::<Vec<_>>();
        assert!(aside.len() == 1 && aside[0].contains(".aside-"), "{aside:?}");
    }

    /// A registry that a disk fault or a hand edit damaged loses sight of no terminal: the next start
    /// goes by its copy, shows the terminal in its pane, and the next change writes both anew.
    #[test]
    fn a_damaged_registry_is_read_from_its_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (holders, hold, reap) = shell_on_a_holder(dir.path());
        holders.keep();
        drop(hold);
        let file = dir.path().join(REGISTRY);
        for damaged in [&b"{ half"[..], b""] {
            std::fs::write(&file, damaged).unwrap();
            let runs_on = RunsOn::of(dir.path(), &["pane-1".into()]).expect("it reads");
            assert!(runs_on.runs("pane-1") && super::any_runs(dir.path()));
            assert_eq!(holders.running(), 1);
        }
        let kept = holders.attach("pane-1").expect("it runs");
        assert_eq!(kept.program, shell());
        holders.end_with_panes();
        drop(kept);
        holders.end_one("pane-1", &reap.0.address).unwrap();
        holders.write_ended();
        assert!(soon(|| !reap.0.runs()), "a close still ends it");
        for file in [REGISTRY, COPY] {
            assert_eq!(std::fs::read(dir.path().join(file)).unwrap(), b"{}", "{file}");
        }
    }

    #[test]
    fn a_registry_that_cannot_be_read_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let holders = fake(dir.path());
        let file = dir.path().join(REGISTRY);
        std::fs::write(&file, b"{ half").unwrap();
        assert!(holders.read().is_err());
        assert!(holders.change(|all| all.clear()).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"{ half");
        std::fs::remove_file(&file).unwrap();
        assert!(holders.read().unwrap().is_empty(), "none yet is an empty one");
    }

    /// #765, step 3's lines: a pane's program runs on while the app is closed, the next start
    /// shows it with its screen, and closing the pane ends it.
    #[test]
    fn a_pane_on_a_holder_outlives_the_app_and_ends_when_closed() {
        let dir = tempfile::tempdir().unwrap();
        // As the start has them: the workspace is not up yet.
        let holders =
            Holders::with(dir.path(), built_holder(), SafeStorage::with_random_key()).unwrap();
        // With its agent tools, as the launcher gives them.
        let tools_token = "ab".repeat(32);
        let env = vec![
            (SOCK_VAR.to_owned(), Some("tools-address".to_owned())),
            (TOKEN_VAR.to_owned(), Some(tools_token.clone())),
        ];
        let spec = SpawnSpec { program: shell(), args: Vec::new(), cwd: dir.path().into(), env };
        let theme = ThemeId::default();
        let hold = holders.spawn("pane-1", None, &spec, || Some(GUESS), theme).unwrap();
        let entry = holders.read().unwrap().remove("pane-1").expect("in the registry");
        let _reap = Reap(entry.clone());
        assert!(entry.runs());
        assert_eq!(entry.boot.as_deref(), this_boot(), "its boot named (#899)");
        let token = holders.token_of(&entry).expect("sealed for it");
        assert!(trunkr_holder::token_ok(&token));
        let file = std::fs::read_to_string(dir.path().join(REGISTRY)).unwrap();
        assert!(!file.contains(token.as_str()), "no token in the clear");
        assert!(!file.contains(&tools_token) && entry.tools.is_some(), "its tools token, sealed");

        let (wake, _woken) = async_channel::bounded(1);
        let terminal =
            Terminal::remote(hold.remote, hold.size, *theme.terminal(), wake, None).unwrap();
        terminal.input(ASK.as_bytes());
        assert!(soon(|| shows(&terminal, ANSWER)), "{:?}", terminal.screen_rows());
        let runs_on = |why: &str| {
            std::thread::sleep(Duration::from_millis(500));
            assert!(entry.runs(), "{why}: the program runs on");
            assert!(holders.read().unwrap().contains_key("pane-1"), "{why}: still named");
        };
        let again = || {
            let kept = holders.attach("pane-1").expect("it runs");
            let (wake, woken) = async_channel::bounded(1);
            let hold = kept.hold;
            let terminal =
                Terminal::remote(hold.remote, hold.size, *theme.terminal(), wake, None).unwrap();
            assert!(soon(|| shows(&terminal, ANSWER)), "{:?}", terminal.screen_rows());
            (kept.program, kept.cwd, terminal, woken, kept.tools)
        };

        // A start that fails before its window is up drops its panes.
        drop(terminal);
        runs_on("a start that failed");

        // The workspace is up, and the app crashes: a panic's unwind drops the pane.
        holders.end_with_panes();
        let (program, cwd, terminal, _woken, tools) = again();
        assert_eq!((&program, &cwd), (&spec.program, &spec.cwd));
        let tools = tools.expect("its agent tools, to take back");
        assert_eq!(
            (tools.token.as_str(), tools.address.as_str()),
            (tools_token.as_str(), "tools-address")
        );
        assert_eq!(Some(tools.root), trunkr_askpass::peer::root(tools.root.0), "its shell's");
        assert_eq!(Some(tools.root.0), terminal.pid(), "the program's, as `bind_pane` binds");
        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _pane = terminal;
            panic!("the app crashes");
        }));
        assert!(crashed.is_err());
        runs_on("a crash");

        // The app quits.
        let (_, _, terminal, _woken, _) = again();
        holders.keep();
        drop(terminal);
        runs_on("a quit");

        // The next start attaches to it: the screen as it was.
        holders.end_with_panes();
        let (_, _, terminal, _woken, _) = again();

        // Closing the pane ends it, and its entry goes.
        drop(terminal);
        assert!(holders.read().unwrap().is_empty());
        assert!(soon(|| !entry.runs()), "the holder ends");
        assert!(holders.attach("pane-1").is_none());
    }

    /// #765: a pane whose connection is lost while its program runs (another attach took the
    /// holder over) attaches again: its screen comes back, its old terminal ends nothing, and a
    /// late attach never takes another holder the leaf has since.
    #[test]
    fn a_pane_that_lost_its_holder_attaches_again() {
        let dir = tempfile::tempdir().unwrap();
        let holders =
            Holders::with(dir.path(), built_holder(), SafeStorage::with_random_key()).unwrap();
        holders.end_with_panes();
        let spec = SpawnSpec {
            program: shell(),
            args: Vec::new(),
            cwd: dir.path().into(),
            env: Vec::new(),
        };
        let theme = ThemeId::default();
        let hold = holders.spawn("pane-1", None, &spec, || Some(GUESS), theme).unwrap();
        let entry = holders.read().unwrap().remove("pane-1").expect("in the registry");
        let _reap = Reap(entry.clone());
        let (wake, woken) = async_channel::bounded(1);
        let first =
            Terminal::remote(hold.remote, hold.size, *theme.terminal(), wake, None).unwrap();
        first.input(ASK.as_bytes());
        assert!(soon(|| shows(&first, ANSWER)), "{:?}", first.screen_rows());

        // Another attach takes the holder over: the first terminal's stream ends, with no exit.
        let other = holders.attach("pane-1").expect("it runs");
        assert!(soon(|| woken.is_closed()), "the first connection ends");
        assert_eq!(first.exit_code(), None, "no exit came: the program runs");

        let late = OnHolder { address: "elsewhere".into(), ..clone_of(&hold.on_holder) };
        let (wake, _woken) = async_channel::bounded(1);
        assert_eq!(
            late.reattach(*theme.terminal(), wake).err(),
            Some(false),
            "not another holder of the leaf"
        );

        let (wake, _woken) = async_channel::bounded(1);
        let (again, _) =
            hold.on_holder.reattach(*theme.terminal(), wake).expect("it attaches again");
        assert!(soon(|| shows(&again, ANSWER)), "{:?}", again.screen_rows());
        drop(first);
        other.hold.on_holder.armed.store(false, Ordering::SeqCst);
        drop(other);
        std::thread::sleep(Duration::from_millis(500));
        assert!(entry.runs(), "the old terminals end nothing");
        assert!(holders.read().unwrap().contains_key("pane-1"));

        drop(again);
        assert!(soon(|| !entry.runs()), "the pane's close ends it");
    }

    /// #869: the registry names the program a holder runs; once that program ended, the holder,
    /// which runs on to show that end, counts as running no more.
    #[test]
    fn a_holder_whose_program_ended_counts_no_more() {
        let dir = tempfile::tempdir().unwrap();
        let (holders, hold, _reap) = shell_on_a_holder(dir.path());
        let program = hold.remote.child.process_id().expect("its program");
        let entry = holders.read().unwrap().remove("pane-1").expect("in the registry");
        assert_eq!(entry.process, trunkr_askpass::peer::root(program));
        assert_eq!(holders.running(), 1);
        let pid = program.to_string();
        let _ = if cfg!(windows) {
            Command::new("taskkill").args(["/F", "/PID", &pid]).output()
        } else {
            Command::new("kill").args(["-9", &pid]).output()
        };
        assert!(soon(|| holders.running() == 0), "its program ended");
        assert!(entry.runs(), "its holder runs on to show that end");
    }

    /// #807: a pane that attaches to its holder shows the title its program set before, at once.
    #[test]
    fn a_kept_programs_title_shows_at_attach() {
        const SET: &str =
            if cfg!(windows) { "title kept-title\r" } else { "printf '\\033]2;kept-title\\007'\r" };
        let dir = tempfile::tempdir().unwrap();
        let holders =
            Holders::with(dir.path(), built_holder(), SafeStorage::with_random_key()).unwrap();
        holders.end_with_panes();
        let spec = SpawnSpec {
            program: shell(),
            args: Vec::new(),
            cwd: dir.path().into(),
            env: Vec::new(),
        };
        let theme = ThemeId::default();
        let hold = holders.spawn("pane-1", None, &spec, || Some(GUESS), theme).unwrap();
        let entry = holders.read().unwrap().remove("pane-1").expect("in the registry");
        let _reap = Reap(entry.clone());
        let (wake, _woken) = async_channel::bounded(1);
        let (first, _) = hold.terminal(*theme.terminal(), wake, None).unwrap();
        first.input(SET.as_bytes());
        let titled = |t: &Terminal| t.title().is_some_and(|t| t.contains("kept-title"));
        assert!(soon(|| titled(&first)), "{:?}", first.title());

        // The app is closed and starts again: the new terminal has the title before any output.
        holders.keep();
        drop(first);
        holders.end_with_panes();
        let kept = holders.attach("pane-1").expect("it runs");
        assert!(kept.hold.title.as_deref().is_some_and(|t| t.contains("kept-title")));
        let (wake, _woken) = async_channel::bounded(1);
        let (again, _) = kept.hold.terminal(*theme.terminal(), wake, None).unwrap();
        assert!(titled(&again), "{:?}", again.title());
        drop(again);
        assert!(soon(|| !entry.runs()), "the pane's close ends it");
    }

    /// #765: the quit's End ends every holder the registry names, those no pane names too, and
    /// empties it; their programs end with them.
    /// WHEN a terminal started without its command, whose card nobody answered, and the app is
    /// started anew THEN that is known of it still, and no more once the card was answered.
    #[test]
    fn a_command_that_waits_for_a_yes_is_kept_with_its_terminal() {
        let dir = tempfile::tempdir().unwrap();
        let holders =
            Holders::with(dir.path(), built_holder(), SafeStorage::with_random_key()).unwrap();
        let keep = Keep { holders: holders.clone(), leaf: "pane-1".into(), account: None };
        let launch = Launch {
            spec: SpawnSpec {
                program: shell(),
                args: Vec::new(),
                cwd: dir.path().into(),
                env: Vec::new(),
            },
            lines: Vec::new(),
            account_error: None,
            ready: None,
            guards: None,
            ssh_label: None,
            held: Some("npm run dev".into()),
            keep: Some(keep),
            start: crate::pane_start::PaneStart::now(),
            after: None,
            far: None,
        };
        let theme = ThemeId::default();
        let started = Shell::start(launch, trunkr_core::theme_file::Palette::builtin(theme));
        let _reap = Reap(holders.read().unwrap().remove("pane-1").expect("in the registry"));
        // The app quits, and is started anew.
        drop(started.unwrap());
        let again = || {
            let kept = holders.attach("pane-1").expect("it runs");
            Shell::kept(kept, None, *theme.terminal()).unwrap().held
        };
        assert_eq!(again().as_deref(), Some("npm run dev"));
        holders.note_held("pane-1", None);
        assert_eq!(again(), None);
    }

    #[test]
    fn end_all_ends_every_holder_the_registry_names() {
        let dir = tempfile::tempdir().unwrap();
        let holders =
            Holders::with(dir.path(), built_holder(), SafeStorage::with_random_key()).unwrap();
        let spec = |_| SpawnSpec {
            program: shell(),
            args: Vec::new(),
            cwd: dir.path().into(),
            env: Vec::new(),
        };
        let theme = ThemeId::default();
        let first = holders.spawn("pane-1", None, &spec(1), || Some(GUESS), theme).unwrap();
        let second = holders.spawn("pane-2", None, &spec(2), || Some(GUESS), theme).unwrap();
        let all = holders.read().unwrap();
        let mut entries: Vec<Entry> = all.values().cloned().collect();
        // Their programs, watched as a holder is: the pid with its start.
        for hold in [&first, &second] {
            let program = hold.remote.child.process_id().unwrap();
            let start = trunkr_askpass::peer::root(program).unwrap().1;
            entries.push(Entry { holder: program, start, ..mine(start) });
        }
        let _reap: Vec<Reap> = entries.iter().cloned().map(Reap).collect();
        // One no pane names any more (a lost holder).
        holders
            .change(|all| {
                let lost = all.remove("pane-2").unwrap();
                all.insert(format!("pane-2@{}", lost.holder), lost);
            })
            .unwrap();
        assert!(entries.iter().all(Entry::runs));
        assert_eq!(holders.running(), 2, "the lost one too");
        holders.end_all();
        assert!(holders.read().unwrap().is_empty());
        assert_eq!(holders.running(), 0);
        assert!(soon(|| entries.iter().all(|e| !e.runs())), "every holder ends, its program too");
    }

    /// #765: holders no leaf names are listed, one is adopted as a new leaf's, and ending the
    /// others leaves the adopted one running.
    #[test]
    fn lost_holders_are_listed_adopted_or_ended() {
        let dir = tempfile::tempdir().unwrap();
        let holders =
            Holders::with(dir.path(), built_holder(), SafeStorage::with_random_key()).unwrap();
        holders.end_with_panes();
        let spec = SpawnSpec {
            program: shell(),
            args: Vec::new(),
            cwd: dir.path().into(),
            env: Vec::new(),
        };
        let theme = ThemeId::default();
        let _one = holders.spawn("pane-1", None, &spec, || Some(GUESS), theme).unwrap();
        let _nine = holders.spawn("pane-9", None, &spec, || Some(GUESS), theme).unwrap();
        let _ten = holders.spawn("pane-10", None, &spec, || Some(GUESS), theme).unwrap();
        let entries: Vec<Entry> = holders.read().unwrap().values().cloned().collect();
        let _reap: Vec<Reap> = entries.iter().cloned().map(Reap).collect();
        // Lost ones get names no pane has: a new tab's pane-9 or pane-10 takes no entry over.
        let mut lost = holders.lost(&["pane-1".to_owned()]);
        lost.sort();
        assert_eq!(lost.len(), 2);
        assert!(lost.iter().all(|k| k.starts_with("pane-") && k.contains('@')), "{lost:?}");
        assert_eq!(holders.lost(&["pane-1".to_owned()]), lost, "the same names next time");
        // Reopened as pane-9: whichever lost one, the other stays lost and named.
        let adopted = holders.adopt(&lost[0], "pane-9").expect("it runs");
        assert_eq!(adopted.cwd, spec.cwd);
        let leaves = ["pane-1".to_owned(), "pane-9".to_owned()];
        assert_eq!(holders.lost(&leaves), [lost[1].clone()]);
        assert!(holders.adopt("pane-77@1", "pane-12").is_none(), "no such holder");
        // A holder the leaf names already is set aside, not written over.
        let one = holders.read().unwrap().remove("pane-1").unwrap();
        let moved = holders.adopt(&lost[1], "pane-1").expect("it runs");
        let aside = format!("pane-1@{}", one.holder);
        assert!(holders.read().unwrap().contains_key(&aside), "the old pane-1 is lost, not gone");
        super::end_process(one.holder);
        assert!(soon(|| !one.runs()), "ended");
        assert!(holders.lost(&["pane-1".to_owned(), "pane-9".to_owned()]).is_empty());
        assert_eq!(holders.running(), 2, "the two adopted run on");
        drop((adopted, moved));
    }

    /// #1164: a Mac user's name of 32 characters makes the data folder too deep for a socket's
    /// path: a holder's socket and the agent tools' named one go in the data folder's own folder
    /// in the system's short one. With a short name they stay in the data folder, as before.
    #[test]
    fn a_32_character_user_name_puts_the_sockets_in_the_short_folder() {
        use trunkr_config::paths::instance_key;
        let short = Path::new("/var/folders/7k/c8hx7qrj6wl5bqqx_hgsrdk00000gn/C/");
        let data = |user: &str| {
            Path::new("/Users").join(user).join("Library/Application Support").join(names::DATA_DIR)
        };
        let (holder, tools) = ("0123456789abcdef.sock", "0123456789abcdef".repeat(2));
        let path = |dir: &Path, short| {
            trunkr_holder::launch::socket_path(&socket_folders(dir, short), holder)
        };
        let alex = data("alex");
        assert_eq!(path(&alex, Some(short)).unwrap(), alex.join(FOLDER).join(holder));
        assert_eq!(tools_folder(&alex.join("askpass"), &alex, Some(short), &tools), None);
        let long = data(&"a".repeat(32));
        let own = short.join(format!("{}{}", names::SOCKET_DIR, instance_key(&long)));
        let socket = path(&long, Some(short)).unwrap();
        assert_eq!(socket, own.join(holder));
        assert!(socket.to_str().unwrap().len() <= 100, "{}", socket.display());
        let moved = tools_folder(&long.join("askpass"), &long, Some(short), &tools);
        assert_eq!(moved, Some(own));
        // Without that folder (Linux, Windows) it fits nowhere: the pane runs in the app.
        assert!(path(&long, None).is_err());
        assert_eq!(tools_folder(&long.join("askpass"), &long, None, &tools), None);
        assert_ne!(socket_folders(&long, Some(short))[1], socket_folders(&alex, Some(short))[1]);
    }

    /// #1164: a data folder too deep for a socket's path keeps its terminals: the holder listens
    /// in the data folder's own folder in the short one, made this user's alone; the next start
    /// attaches to it there, and Delete my data ends it and leaves nothing of it there.
    #[cfg(unix)]
    #[test]
    fn a_data_folder_too_deep_for_a_socket_keeps_its_terminals() {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        // Under `/tmp`: macOS' own temp folder is deep already (#1138).
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let dir = root.path().join("u".repeat(90)).join(names::DATA_DIR);
        // As the system makes it.
        let short = root.path().join("C");
        std::fs::DirBuilder::new().mode(0o700).create(&short).unwrap();
        let storage = SafeStorage::with_random_key();
        let holders = Holders::at(&dir, built_holder(), storage, Some(short.clone())).unwrap();
        holders.end_with_panes();
        let cwd = root.path().into();
        let spec = SpawnSpec { program: shell(), args: Vec::new(), cwd, env: Vec::new() };
        let theme = ThemeId::default();
        let hold = holders.spawn("pane-1", None, &spec, || Some(GUESS), theme).unwrap();
        let entry = holders.read().unwrap().remove("pane-1").expect("in the registry");
        let _reap = Reap(entry.clone());
        let own = socket_folders(&dir, Some(short.as_path())).remove(1);
        assert_eq!(Path::new(&entry.address).parent(), Some(own.as_path()));
        let mode = std::fs::metadata(&own).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "this user's alone");
        let (wake, _woken) = async_channel::bounded(1);
        let terminal =
            Terminal::remote(hold.remote, hold.size, *theme.terminal(), wake, None).unwrap();
        terminal.input(ASK.as_bytes());
        assert!(soon(|| shows(&terminal, ANSWER)), "{:?}", terminal.screen_rows());
        // The app quits; the next start attaches to it there.
        holders.keep();
        drop(terminal);
        let hold = holders.attach("pane-1").expect("it runs").hold;
        let (wake, _woken) = async_channel::bounded(1);
        let terminal =
            Terminal::remote(hold.remote, hold.size, *theme.terminal(), wake, None).unwrap();
        assert!(soon(|| shows(&terminal, ANSWER)), "{:?}", terminal.screen_rows());
        drop(terminal);
        drop(holders);
        // Delete my data, with a socket from before the rename.
        let former = super::short_folder(&short, names::OLD_SOCKET_DIR, &dir);
        std::fs::create_dir(&former).unwrap();
        drop(std::os::unix::net::UnixListener::bind(former.join("a.sock")).unwrap());
        super::end_and_sweep(&dir, Some(short.as_path()));
        assert!(soon(|| !entry.runs()), "the kept terminal ended");
        assert!(!own.exists() && !former.exists(), "nothing of it left in the short folder");
        assert!(short.is_dir(), "the system's folder stays");
    }

    /// #1164: where no socket's path fits (a data folder too deep, and no folder of the system
    /// for sockets, as on Linux), a holder's start fails saying why, and nothing starts. The
    /// pane logs that and runs in the app (`pane::tests`).
    #[cfg(unix)]
    #[test]
    fn a_socket_that_cannot_be_made_says_why() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let dir = root.path().join("u".repeat(90));
        std::fs::create_dir(&dir).unwrap();
        let holders = fake(&dir);
        let spec = SpawnSpec { program: shell(), args: Vec::new(), cwd: dir.clone(), env: vec![] };
        let Err(why) = holders.spawn("pane-1", None, &spec, || Some(GUESS), ThemeId::default())
        else {
            panic!("a holder without a socket");
        };
        let why = why.to_string();
        let folder = dir.join(FOLDER).display().to_string();
        assert!(why.contains("too long") && why.contains(&folder), "{why}");
        assert!(holders.read().unwrap().is_empty(), "nothing started");
    }

    fn clone_of(on: &OnHolder) -> OnHolder {
        OnHolder {
            holders: on.holders.clone(),
            leaf: on.leaf.clone(),
            address: on.address.clone(),
            armed: Arc::new(AtomicBool::new(true)),
        }
    }
}
