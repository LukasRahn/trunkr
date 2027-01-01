//! Settings Sync in the app (#25): one [`SyncManager`] for the process, its state as a global the
//! views read, and the triggers: a sign-in, a window that gets the focus, and a config change
//! (debounced).
//!
//! The manager runs on threads of its own and never sees the UI: it reads the config from a copy
//! kept current here ([`SettingsSync::mirror`]) and hands a synced one back through a channel,
//! which the UI thread lays over the config it has by then. Only the synced fields are taken from
//! it, so a window's session or sidebar saved meanwhile stays. The views read secrets only as
//! ciphertext from the config anyway, so nothing needs redacting on the way. The VMK never leaves
//! the manager.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Weak;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{App, BorrowAppContext, Global, Task};
use serde_json::Value;
use trunkr_account::copy::SyncShown;
use trunkr_account::{AuthManager, AuthState, AuthStatus};
use trunkr_config::paths::trunkr_home;
use trunkr_config::repair::{Config, Platform, repair};
use trunkr_config::store::Fallback;
use trunkr_core::path_links::is_network_path;
use trunkr_pulse::accounts::profile_dir;
use trunkr_secrets::SafeStorage;
use trunkr_sync::copy;
use trunkr_sync::manager::{
    ConfigReset, FileMemory, FileVaults, MEMORY_KEYS, MEMORY_PACE, MemoryDisk, SYNC_DEBOUNCE,
    Saved, SyncDeps, SyncManager, SyncState, Written, memory_switched, switch_memory_sync,
};
use trunkr_sync::origin::Origins;
use trunkr_sync::payload::keep_local_settings;
use trunkr_sync::report::{Area, Status, off_areas};
use trunkr_sync::reset::MarkerReset;
use trunkr_sync::themes::ThemeDisk;
use trunkr_ui::MenuItem;

use crate::account::AuthHook;
use crate::config::AppConfig;
use crate::icons;

/// The config fields a sync carries; every other one stays this device's. The workspaces' Abouts
/// (#1091) go with the workspaces' area.
const SYNCED: [&str; 7] = [
    "settings",
    "claudeAccounts",
    "sshProfiles",
    "sshGroups",
    "workspaces",
    "favorites",
    trunkr_core::workspace_about::KEY,
];

/// The list of the saved entries, as [`Origins`] marks it.
const SAVED: &str = "workspaces";

/// Where Claude Code keeps a login account's claude.ai session.
const CREDENTIALS: &str = ".credentials.json";

/// How often a synced config whose write failed looks whether a later save landed.
const WRITE_CHECK: std::time::Duration = std::time::Duration::from_secs(1);

pub struct SettingsSync {
    manager: Arc<SyncManager>,
    pub state: SyncState,
    /// The config as the manager reads it.
    mirror: Arc<Mutex<Config>>,
    /// Synced configs handed to this thread and not taken yet, counted under the copy's lock:
    /// while one waits, the copy stays the newest of them ([`follow`]).
    queued: Arc<AtomicUsize>,
    /// The synced fields as last seen: a change to anything else (a window's session) syncs
    /// nothing.
    fingerprint: String,
    debounce: Option<Task<()>>,
    /// The running flow's token (its dialogs included): while it lives, a second click starts
    /// nothing. See [`SettingsSync::busy`].
    pub flow: Weak<()>,
    /// What the running flow is doing ("Setting up…"), shown as the status line.
    pub doing: Option<&'static str>,
    /// An unlock just failed while off: a fresh device's version of a locked vault (#690).
    pub unlock_failed: bool,
    pub details_open: bool,
    /// The areas whose reasons are unfolded; kept across the re-renders every round causes.
    pub why_open: HashSet<usize>,
    /// The account the question about another account's entries last came up for: not asked
    /// again on its own while it stays signed in; Settings offers it again.
    pub foreign_asked: Option<String>,
    /// Which account's sync brought each entry in: a mark goes with its entry.
    origins: Arc<Origins>,
    /// Claude Code's memory notes sync in this build (#280, the flag `MEMORY_SYNC`): the manager
    /// was given the memory folders. Without it no switch, line or question shows.
    pub memory: bool,
    /// This device has an OS keystore: what the notes last synced is kept sealed with it.
    pub keystore: bool,
    /// The buckets (key, profile) the moved-folder question came up for in this run: the notes'
    /// base knows it a moment later, and a state from before that must not ask again.
    pub moved_asked: Vec<(String, String)>,
}

impl Global for SettingsSync {}

impl SettingsSync {
    /// A flow runs. It holds its token to its end, so one whose dialog went unanswered (its window
    /// closed) is over with it.
    pub fn busy(&self) -> bool {
        self.flow.strong_count() > 0
    }
}

enum Event {
    State(Box<SyncState>),
    /// A synced config, the config its round read, and where to answer.
    Config(Config, Config, std::sync::mpsc::Sender<Written>),
    SignedIn,
}

/// The synced fields this device syncs, and which areas it keeps off: switching one syncs, a
/// change inside one that is off does not. Which memory folders it syncs too (#280): the notes go
/// with the round "Sync Claude memory" starts so.
fn fingerprint(config: &Config) -> String {
    let off = off_areas(config);
    let mut print: String = synced_here(&off)
        .map(|k| config.get(k).map(Value::to_string).unwrap_or_default())
        .collect();
    print.extend(off.iter().map(|a| format!("|{}", a.key())));
    let memory = config.get("ui").and_then(|ui| ui.get(MEMORY_KEYS));
    print.extend(memory.map(|keys| format!("|{keys}")));
    print
}

/// The [`SYNCED`] fields of the areas not kept `off` ([`Area::fields`]).
fn synced_here(off: &[Area]) -> impl Iterator<Item = &'static str> + '_ {
    SYNCED.into_iter().filter(|k| !off.iter().any(|a| a.fields().contains(k)))
}

fn session_file(id: &str) -> Option<PathBuf> {
    profile_dir(&trunkr_home()?, id).map(|dir| dir.join(CREDENTIALS))
}

/// Seeds a login account's session, only where it has none here: never clobber an active login.
/// Claude Code dictates the file, so it is a token in clear: private to this user.
fn seed_session(id: &str, content: &str) {
    let Some(file) = session_file(id) else { return };
    if file.exists() {
        return;
    }
    let written = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            if let Some(dir) = file.parent() {
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
            }
            use std::io::Write;
            let mut f =
                std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file)?;
            f.write_all(content.as_bytes())
        }
        #[cfg(not(unix))]
        {
            std::fs::write(&file, content)
        }
    });
    if let Err(e) = written {
        log::warn!("sync: a login session was not seeded: {e}");
    }
}

/// Builds the manager on the data folder `dir`, through the account's server session. Without an
/// account (no data folder) there is no sync either.
pub fn start(cx: &mut App, dir: &Path, storage: Arc<SafeStorage>) {
    let Some((auth, hook)) = crate::account::manager(cx) else { return };
    let reset = cx.try_global::<AppConfig>().and_then(|c| {
        let file = &c.0;
        let fell_back = file.fallback != Fallback::None;
        let read_only = file.fallback.keeps_file();
        let reset = MarkerReset::open(file.path()?, fell_back, read_only);
        Some(Arc::new(reset) as Arc<dyn ConfigReset>)
    });
    // The one way in for memory sync (#280): without its flag the manager gets no memory folders.
    let memory = trunkr_core::flags::Flags::this_build().memory_sync.then(|| {
        let home = trunkr_config::paths::home_dir().map(|h| h.to_string_lossy().into_owned());
        let profiles = Arc::new(crate::pulse::memory_profiles);
        Arc::new(FileMemory { profiles, home: home.unwrap_or_default() }) as Arc<dyn MemoryDisk>
    });
    install(cx, dir, storage, auth, hook, reset, memory);
}

/// `memory`: this device's memory folders, for the notes' sync (#280); `None` runs none.
pub(crate) fn install(
    cx: &mut App,
    dir: &Path,
    storage: Arc<SafeStorage>,
    auth: Arc<AuthManager>,
    hook: AuthHook,
    config_reset: Option<Arc<dyn ConfigReset>>,
    memory: Option<Arc<dyn MemoryDisk>>,
) {
    let config = cx.try_global::<AppConfig>().map(|c| c.0.config.clone()).unwrap_or_default();
    let mirror = Arc::new(Mutex::new(config.clone()));
    let queued = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = async_channel::unbounded::<Event>();
    let read = mirror.clone();
    let (config_tx, state_tx) = (tx.clone(), tx.clone());
    let reauth = auth.clone();
    // Unreadable or corrupt at the start: this session's config is not the file's, so the entries
    // it lacks keep their marks.
    let not_the_file = cx
        .try_global::<AppConfig>()
        .is_some_and(|c| !matches!(c.0.fallback, Fallback::None | Fallback::Missing));
    let origins = Arc::new(Origins::open(dir, not_the_file));
    let (keystore, with_memory) = (storage.is_available(), memory.is_some());
    let manager = Arc::new(SyncManager::new(SyncDeps {
        api: auth,
        vaults: Arc::new(FileVaults { data_dir: dir.to_path_buf(), storage: storage.clone() }),
        secrets: storage,
        // As the sidebar's probe: a network path counts as there, so a round neither opens an SMB
        // connection to what a synced config names nor waits ~21 s on each dead share (#258).
        exists_path: Arc::new(|p| is_network_path(p) || Path::new(p).exists()),
        now: Arc::new(trunkr_core::clock::epoch_now_ms),
        read_config: Arc::new(move || read.lock().unwrap_or_else(|e| e.into_inner()).clone()),
        write_config: Arc::new(config_writer(mirror.clone(), queued.clone(), config_tx)),
        read_session: Arc::new(|id| std::fs::read_to_string(session_file(id)?).ok()),
        seed_session: Arc::new(seed_session),
        reauthenticate: Arc::new(move |password| reauth.reauthenticate(password)),
        on_state: Arc::new(move |s| {
            let _ = state_tx.try_send(Event::State(Box::new(s.clone())));
        }),
        config_reset,
        origins: origins.clone(),
        memory,
        themes: crate::theme_sync::AppThemes::of(dir).map(|t| Arc::new(t) as Arc<dyn ThemeDisk>),
    }));
    // On the account's thread, before the UI hears the state: the vault is bound to the signed-in
    // account (or dropped) before any sync can run for it. The first sign-in of a run syncs once.
    let bound = manager.clone();
    let was_signed_in = AtomicBool::new(false);
    let _ = hook.set(Box::new(move |s: &AuthState| {
        bound.set_account(s.email.as_deref());
        let signed_in = s.status == AuthStatus::LoggedIn;
        if signed_in && !was_signed_in.swap(signed_in, Ordering::SeqCst) {
            let _ = tx.try_send(Event::SignedIn);
        } else {
            was_signed_in.store(signed_in, Ordering::SeqCst);
        }
    }));
    cx.set_global(SettingsSync {
        state: manager.state(),
        manager,
        fingerprint: fingerprint(&config),
        mirror,
        queued,
        debounce: None,
        flow: Weak::new(),
        doing: None,
        unlock_failed: false,
        details_open: false,
        why_open: HashSet::new(),
        foreign_asked: None,
        origins,
        memory: with_memory,
        keystore,
        moved_asked: Vec::new(),
    });
    cx.observe_global::<AppConfig>(config_changed).detach();
    cx.spawn(async move |cx| {
        while let Ok(event) = rx.recv().await {
            cx.update(|cx| on_event(cx, event));
        }
    })
    .detach();
    if with_memory {
        // Notes leave a device the user walked away from (#280): a round where one changed since
        // the last. The manager looks at the folders, off the UI thread.
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(MEMORY_PACE).await;
                cx.update(|cx| run(cx, |m| m.memory_tick())).await;
            }
        })
        .detach();
    }
}

/// The manager's `write_config`. Repaired as every config this app loads, and in the copy at once,
/// where it stays until the UI thread took it: the manager reads it back, and its base holds what
/// it brought. The UI thread lays it over its own and answers on the [`Saved`].
fn config_writer(
    mirror: Arc<Mutex<Config>>,
    queued: Arc<AtomicUsize>,
    events: async_channel::Sender<Event>,
) -> impl Fn(&Config, Config) -> Saved + Send + Sync {
    move |before, c| {
        let c = repair(&Value::Object(c), Platform::current());
        {
            let mut copy = mirror.lock().unwrap_or_else(|e| e.into_inner());
            queued.fetch_add(1, Ordering::SeqCst);
            *copy = c.clone();
        }
        let (saved, said) = std::sync::mpsc::channel();
        if events.try_send(Event::Config(c, before.clone(), saved)).is_err() {
            taken(&queued);
        }
        said
    }
}

/// One synced config fewer waits for the UI thread (never below none: a test's own writer).
fn taken(queued: &AtomicUsize) {
    let _ = queued.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
}

/// The manager's copy becomes `config`, unless a synced config still waits for this thread: the
/// copy stays that one, as the manager's base holds what it brought, and a config without it
/// (a change of the user's made meanwhile) would read that as deleted here (#896). `said` runs
/// first, under the copy's lock. `true` if it became `config`.
fn follow(sync: &SettingsSync, config: Config, said: impl FnOnce()) -> bool {
    let mut copy = sync.mirror.lock().unwrap_or_else(|e| e.into_inner());
    said();
    let follows = sync.queued.load(Ordering::SeqCst) == 0;
    if follows {
        *copy = config;
    }
    follows
}

/// What the manager's threads hand the UI thread.
fn on_event(cx: &mut App, event: Event) {
    match event {
        Event::State(state) => {
            let foreign = !state.foreign.is_empty();
            let moved = state.memory.as_ref().is_some_and(|m| !m.moved.is_empty());
            cx.update_global::<SettingsSync, _>(|s, _| {
                if state.status != Status::Off {
                    s.unlock_failed = false;
                }
                s.state = *state;
                // Kept only until the base knows it asked (a later move is asked again): a state
                // from a round that read the base before that still says not asked.
                if let Some(m) = &s.state.memory {
                    let still = |(k, p): &(String, String)| {
                        let mut open = m.moved.iter().filter(|v| !v.asked);
                        open.any(|v| v.bucket.key == *k && v.bucket.profile == *p)
                    };
                    s.moved_asked.retain(still);
                }
            });
            if foreign {
                crate::sync_dialogs::ask_foreign(cx);
            }
            if moved {
                crate::sync_dialogs::ask_moved(cx);
            }
        }
        // The manager stores the base this config holds only once it is on disk.
        // A config laid over (or not) reaches the copy through `config_changed`.
        Event::Config(synced, before, saved) => {
            if let Some(sync) = cx.try_global::<SettingsSync>() {
                taken(&sync.queued);
            }
            match apply_synced(cx, synced, &before) {
                Applied::Saved => {
                    let _ = saved.send(Written::Saved);
                }
                Applied::Changed => {
                    // Said under the copy's lock, with the copy put back: a round that read the
                    // copy before meets the answer before its write, and none reads the refused
                    // config after it (its base went back). A round takes the change up: the one
                    // its debounce started may have read the copy before.
                    let say = || {
                        let _ = saved.send(Written::Changed);
                    };
                    let config = cx.try_global::<AppConfig>().map(|c| c.0.config.clone());
                    let back = match (cx.try_global::<SettingsSync>(), config) {
                        (Some(sync), Some(config)) => follow(sync, config, say),
                        _ => {
                            say();
                            false
                        }
                    };
                    if back {
                        run(cx, |m| m.sync_now()).detach();
                    }
                }
                Applied::Unwritten => answer_once_written(cx, saved),
                Applied::Refused => {}
            }
        }
        Event::SignedIn => run(cx, |m| m.sync_now()).detach(),
    }
}

/// What became of a synced config here ([`apply_synced`]).
#[derive(Debug, PartialEq)]
enum Applied {
    /// On disk.
    Saved,
    /// Not laid over: a synced field changed after its round read the config.
    Changed,
    /// In the config, not on disk yet: its write failed, and the autosave writes it again.
    Unwritten,
    /// Not saved, and nothing will: no config, or a file this app does not write over.
    Refused,
}

/// Lays the synced fields over the config as it is now, and saves it. An area the round kept off
/// stays as it is now: the round's copy of it may be older. One it merged is taken even if it was
/// switched off since: the base holds the merge, so the config must too. The settings that never
/// sync stay as they are now, too (a port forward switched on meanwhile). Nothing is laid over
/// where a field it takes changed since `before`, the config its round read: that change would be
/// replaced and never pushed (#896); the manager runs the round again over it.
fn apply_synced(cx: &mut App, synced: Config, before: &Config) -> Applied {
    let Some(current) = cx.try_global::<AppConfig>().map(|c| c.0.config.clone()) else {
        return Applied::Refused;
    };
    let off = off_areas(&synced);
    if synced_changed(before, &current, &off) {
        return Applied::Changed;
    }
    let local = current.get("settings").and_then(Value::as_object).cloned();
    let mut next = current;
    for key in synced_here(&off) {
        match synced.get(key) {
            Some(v) => next.insert(key.into(), v.clone()),
            None => next.shift_remove(key),
        };
    }
    if let Some(settings) = next.get_mut("settings").and_then(Value::as_object_mut) {
        keep_local_settings(settings, local.as_ref());
    }
    // A sync's own write is no change of the user's to push back.
    cx.update_global::<SettingsSync, _>(|s, _| s.fingerprint = fingerprint(&next));
    match crate::config::update_saved(cx, |_| next) {
        Ok(true) => Applied::Saved,
        Ok(false) => Applied::Refused,
        Err(_) => Applied::Unwritten,
    }
}

/// Whether a field a synced config takes ([`apply_synced`]) differs between `a` and `b`: those of
/// the areas `off` leaves on, the settings without this device's own.
fn synced_changed(a: &Config, b: &Config, off: &[Area]) -> bool {
    let part = |c: &Config, key: &str| {
        let mut v = c.get(key).cloned();
        if let Some(Value::Object(settings)) = v.as_mut().filter(|_| key == "settings") {
            keep_local_settings(settings, None);
        }
        v
    };
    synced_here(off).any(|key| part(a, key) != part(b, key))
}

/// A synced config whose write failed is in the config, and the autosave writes it again
/// (`Saver::failed`): once a save at least as new lands, it is on disk, and the manager may store
/// the base it holds (#896). Until then the store keeps the one before. A round takes the answer
/// in at once: the next might come only after a quit.
fn answer_once_written(cx: &mut App, saved: std::sync::mpsc::Sender<Written>) {
    let Some(saver) = cx.try_global::<AppConfig>().map(|c| c.0.saver()) else { return };
    cx.spawn(async move |cx| {
        while saver.failed() {
            cx.background_executor().timer(WRITE_CHECK).await;
        }
        let _ = saved.send(Written::Saved);
        cx.update(|cx| run(cx, |m| m.sync_now()).detach());
    })
    .detach();
}

/// Every config change: the copy follows, and a change to a synced field syncs, debounced, while
/// the vault is open (off or locked there is nothing to push).
fn config_changed(cx: &mut App) {
    let Some(config) = cx.try_global::<AppConfig>().map(|c| c.0.config.clone()) else { return };
    let print = fingerprint(&config);
    let Some(sync) = cx.try_global::<SettingsSync>() else { return };
    // An entry deleted here, held or not, loses its mark: made again, it is this device's own.
    sync.origins.prune(&config);
    follow(sync, config, || {});
    let changed = print != sync.fingerprint;
    let open = !matches!(sync.state.status, Status::Off | Status::Locked);
    cx.update_global::<SettingsSync, _>(|s, _| s.fingerprint = print);
    if !changed || !open {
        return;
    }
    let debounce = cx.spawn(async move |cx| {
        cx.background_executor().timer(SYNC_DEBOUNCE).await;
        cx.update(|cx| run(cx, |m| m.sync_now()).detach());
    });
    cx.update_global::<SettingsSync, _>(|s, _| s.debounce = Some(debounce));
}

/// The manager, for work of the app that no round may run into ([`SyncManager::between_rounds`]).
pub fn manager(cx: &App) -> Option<Arc<SyncManager>> {
    cx.try_global::<SettingsSync>().map(|sync| sync.manager.clone())
}

/// Runs `call` on the manager on a thread of its own. Without sync it never runs, and the task
/// ends with `None`.
pub fn run<T: Send + 'static>(
    cx: &mut App,
    call: impl FnOnce(&SyncManager) -> T + Send + 'static,
) -> Task<Option<T>> {
    let manager = cx.try_global::<SettingsSync>().map(|s| s.manager.clone());
    crate::account::off_thread(cx, "sync", manager.map(|m| move || call(&m)))
}

/// The account `email` was deleted (#633): its sealed vault on this device goes too, and its
/// memory notes' base (#280). The sign-out that came with it dropped the vault from memory
/// already; another account's store stays.
pub fn forget(cx: &App, email: &str) {
    if let Some(dir) = crate::config::data_dir(cx) {
        trunkr_sync::store::clear(&trunkr_sync::store::store_path(&dir, email));
        trunkr_sync::store::clear(&trunkr_sync::memory_store::memory_path(&dir, email));
    }
}

/// Whether the entry `key` of `list` came in through another account's sync than the one signed
/// in, and the user has not kept it (#285): what the last round held back from the push; before
/// any round (and for an area kept off, which a round does not look at), what the origins file
/// marks so. Signed out, or with marks that cannot be read, no entry is another account's.
pub fn held_back(cx: &App, list: &str, key: &str) -> bool {
    let Some(sync) = cx.try_global::<SettingsSync>() else { return false };
    if sync.state.foreign.iter().any(|(l, k)| *l == list && k == key) {
        return true;
    }
    let area = Area::ALL.into_iter().find(|a| a.fields().contains(&list));
    let round =
        sync.state.areas.as_ref().zip(area).is_some_and(|(facts, a)| !facts[a as usize].off);
    let account = crate::account::state(cx);
    let email = account.email.as_deref().filter(|_| !round);
    email.is_some_and(|email| sync.origins.brought_by_other(list, key, email))
}

/// Whose sync brought in the saved entries a Remove takes away, for its Undo.
#[derive(Default)]
pub struct Whose {
    marks: Config,
    held: Vec<String>,
}

impl Whose {
    /// Whose the saved entries `ids` are.
    pub fn of(cx: &App, ids: &[String]) -> Self {
        let Some(sync) = cx.try_global::<SettingsSync>() else { return Self::default() };
        let held = ids.iter().filter(|id| held_back(cx, SAVED, id));
        Whose { marks: sync.origins.marks(SAVED, ids), held: held.cloned().collect() }
    }

    /// They come back into the config: nobody kept them, so what was held back is so at once.
    pub fn put_back(&self, cx: &mut App) {
        if self.marks.is_empty() || !cx.has_global::<SettingsSync>() {
            return;
        }
        let me = crate::account::state(cx).email;
        cx.update_global::<SettingsSync, _>(|sync, _| {
            sync.origins.mark_again(SAVED, &self.marks);
            let anothers = |id: &str| {
                me.as_ref().is_some_and(|me| sync.origins.brought_by_other(SAVED, id, me))
            };
            for id in self.held.iter().filter(|id| anothers(id)) {
                let entry = (SAVED, id.clone());
                if !sync.state.foreign.contains(&entry) {
                    sync.state.foreign.push(entry);
                }
            }
        });
    }
}

/// The sync state, off when there is no sync.
pub fn state(cx: &App) -> Option<&SyncState> {
    cx.try_global::<SettingsSync>().map(|s| &s.state)
}

/// "Sync Claude memory" for the bucket `key` (#280), as a saved workspace's menu and the memory
/// panel's show it: ✓ while this device syncs that memory, and a click switches it. Where it
/// cannot be switched it is disabled and says why on hover: no keystore, sync not set up and
/// unlocked, or no `key` (a memory folder the panel cannot pick). `None` while memory sync does
/// not run in this build.
pub fn memory_switch(key: Option<&str>, cx: &App) -> Option<MenuItem> {
    let sync = cx.try_global::<SettingsSync>().filter(|s| s.memory)?;
    let account = crate::account::state(cx);
    let signed_out = account.status == AuthStatus::LoggedOut;
    let off = |why: &'static str| {
        let row = MenuItem::item(copy::MEMORY_SWITCH, |_, _| {});
        Some(row.icon(icons::TURN).disabled().tip(why))
    };
    if let Some(why) = copy::memory_switch_block(&sync.state, signed_out, sync.keystore) {
        return off(why);
    }
    let Some(key) = key else { return off(copy::MEMORY_SWITCH_NO_FOLDER) };
    let (email, config) = (account.email.as_deref()?, &cx.try_global::<AppConfig>()?.0.config);
    let on = memory_switched(config, email, sync.state.memory.as_ref(), key);
    let key = key.to_owned();
    let item = MenuItem::item(copy::MEMORY_SWITCH, move |_, cx| set_memory_switch(cx, &key, !on));
    Some(item.icon(icons::TURN).current(on).tip(copy::MEMORY_SWITCH_TIP))
}

/// Switches the bucket `key`'s memory sync for the signed-in account, on this device only
/// (`ui.memorySync`). The config change starts the round ([`fingerprint`]).
pub fn set_memory_switch(cx: &mut App, key: &str, on: bool) {
    let Some(email) = crate::account::state(cx).email.clone() else { return };
    let memory = state(cx).and_then(|s| s.memory.clone());
    crate::config::update(cx, |c| switch_memory_sync(c, &email, memory.as_ref(), key, on));
}

/// What the account button says about sync; signed out it says nothing anyway.
pub fn shown(cx: &App) -> Option<SyncShown> {
    state(cx).and_then(copy::shown)
}

/// Whether nothing syncs on this device for who is signed in, at this moment: [`state`] hears of
/// another account only a moment later. `false` without sync.
pub fn is_off(cx: &App) -> bool {
    manager(cx).is_some_and(|manager| manager.state().status == Status::Off)
}

/// Where else what is deleted here goes too: nowhere, unless sync is on.
pub fn everywhere(cx: &App) -> &'static str {
    if shown(cx).is_some() { " on every device" } else { "" }
}

/// The account's server answers again after a refresh it had not answered, the status online all
/// along (#547): a round, as a sign-in starts one. Sync has no timer of its own, so its "Sync
/// offline" would otherwise stand until the next focus or change.
pub fn server_back(cx: &mut App) {
    run(cx, |m| m.sync_now()).detach();
}

/// A window got the focus: sync, unless the last focus sync is recent.
pub fn window_focused(cx: &mut App) {
    if crate::account::state(cx).status == AuthStatus::LoggedIn {
        run(cx, |m| m.sync_on_focus()).detach();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::account::testing::{resp, session, settle, setup};
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::json;
    use std::sync::Mutex as StdMutex;
    use trunkr_account::manager::NO_NOTES;
    use trunkr_account::transport::Response;
    use trunkr_core::own_login::OWN_LOGIN;
    use trunkr_pulse::memory::{Profile, mangle_project_dir};
    use trunkr_sync::manager::{MemoryBucket, MemoryState, Moved, Profiles, memory_keys};

    /// The server's vault: what was put, and its revision.
    #[derive(Default)]
    pub(crate) struct Vault {
        pub blob: Option<(String, u64)>,
        /// The memory notes' vault (#280), kept as the settings' one.
        pub notes: Option<(String, u64)>,
        /// The sync routes answer as a server in trouble does.
        pub down: bool,
        /// Another device ended this one's session.
        pub ended: bool,
        /// How often the settings' vault was read: once per round.
        pub reads: usize,
    }

    /// One of the server's two vaults: read with no body, else put over the revision it names.
    fn stored(slot: &mut Option<(String, u64)>, body: &Value, none: &str) -> Response {
        if body.is_null() {
            return match slot {
                Some((env, rev)) => resp(200, json!({ "envelope": env, "rev": rev })),
                None => resp(404, json!({ "error": none })),
            };
        }
        let rev = slot.as_ref().map_or(0, |b| b.1);
        if body["baseRev"].as_u64() != Some(rev) {
            let (env, rev) = slot.clone().unwrap();
            return resp(409, json!({ "current": { "envelope": env, "rev": rev } }));
        }
        *slot = Some((body["envelope"].as_str().unwrap().into(), rev + 1));
        resp(200, json!({ "rev": rev + 1 }))
    }

    /// The account on a fake server with a vault, a config, and sync on top; signed in.
    pub(crate) fn signed_in_with_sync(
        cx: &mut TestAppContext,
    ) -> (Arc<StdMutex<Vault>>, tempfile::TempDir, &mut VisualTestContext) {
        signed_in_on(cx, None, None)
    }

    /// The entry `key` of `list` marked as `account`'s sync brought it in, as a round marks it.
    pub(crate) fn brought_in(cx: &mut App, list: &str, key: &str, account: &str) {
        let config = |entries: Value| [(list.to_owned(), entries)].into_iter().collect::<Config>();
        let origins = cx.global::<SettingsSync>().origins.clone();
        origins.record(&config(json!([])), &config(json!([{"id": key}])), account);
    }

    /// WHEN an account that is new here has Premium and no sync THEN its one message says that sync is
    /// off and what comes next, and leads there; where sync is on it says Premium.
    #[gpui::test]
    fn a_new_account_hears_that_its_sync_is_off(cx: &mut TestAppContext) {
        use crate::account::testing::{ann, premium, set_state};
        let (_, _dir, cx) = signed_in_with_sync(cx);
        let news = |id: i64, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let alpha = premium(true, Some("alpha"), None);
                let alpha = trunkr_account::state::Premium { confirm_to_keep: true, ..alpha };
                set_state(cx, AuthState { id: Some(id), ..ann(Some(alpha)) });
                crate::account_dialogs::premium_news(cx)
            })
        };
        let off = ("Sync is off", "Confirm your address, then set it up", "Sync");
        assert_eq!(news(1, cx), Some(off));
        cx.update(|_, cx| run(cx, |m| m.setup("a long passphrase")).detach());
        cx.run_until_parked();
        let on = ("Premium", "Confirm your address to keep it", "Account");
        assert_eq!(news(2, cx), Some(on));
    }

    /// #1091: a workspace another account's sync brought in is held back before any round says
    /// so, until the signed-in account keeps it; this device's own never is.
    #[gpui::test]
    fn a_workspace_another_account_brought_in_is_held_back_at_once(cx: &mut TestAppContext) {
        let (_, _dir, cx) = signed_in_with_sync(cx);
        let held = |cx: &mut VisualTestContext, id: &str| {
            cx.update(|_, cx| held_back(cx, "workspaces", id))
        };
        cx.update(|_, cx| brought_in(cx, "workspaces", "w", "other@x.de"));
        assert!(held(cx, "w") && !held(cx, "mine"));
        let me = cx.update(|_, cx| crate::account::state(cx).email.unwrap());
        cx.update(|_, cx| {
            cx.global::<SettingsSync>().origins.claim(&[("workspaces", "w".into())], &me)
        });
        assert!(!held(cx, "w"), "kept");
        // Held back by the last round: so too.
        let foreign = vec![("workspaces", "v".to_string())];
        let state = SyncState { foreign, ..cx.update(|_, cx| state(cx).unwrap().clone()) };
        cx.cx.update(|cx| cx.global_mut::<SettingsSync>().state = state);
        assert!(held(cx, "v"));
        // Once a round has looked at Workspaces, it alone says: what this account's vault has
        // already is not held, marked or not. With the area kept off, the marks still do.
        cx.update(|_, cx| brought_in(cx, "workspaces", "t", "other@x.de"));
        let mut facts: trunkr_sync::report::AreaFacts = Default::default();
        cx.cx.update(|cx| cx.global_mut::<SettingsSync>().state.areas = Some(facts.clone()));
        assert!(held(cx, "v") && !held(cx, "t"), "the round's word");
        facts[Area::Workspaces as usize].off = true;
        cx.cx.update(|cx| cx.global_mut::<SettingsSync>().state.areas = Some(facts));
        assert!(held(cx, "t"), "an area kept off: the marks");
        cx.cx.update(|cx| cx.global_mut::<SettingsSync>().state.areas = None);
        // Signed out: no account's entries are another's.
        cx.cx.update(|cx| {
            cx.update_global::<crate::account::Account, _>(|a, _| a.state.email = None);
            cx.global_mut::<SettingsSync>().state.foreign.clear();
        });
        cx.update(|_, cx| brought_in(cx, "workspaces", "u", "other@x.de"));
        assert!(!held(cx, "u"));
    }

    /// The temp folder's real path, as a memory folder is compared by it.
    fn real(dir: &tempfile::TempDir) -> PathBuf {
        let real = dir.path().canonicalize().unwrap();
        let verbatim = real.to_string_lossy().strip_prefix(r"\\?\").map(PathBuf::from);
        verbatim.unwrap_or(real)
    }

    /// Claude Code writes the note `name` and its row into the memory folder `dir`.
    pub(crate) fn claude_writes(dir: &Path, name: &str) {
        let stem = name.trim_end_matches(".md");
        let note = format!("---\nname: {stem}\ndescription: about {stem}\ntype: user\n---\nBody\n");
        std::fs::write(dir.join(name), note).unwrap();
        let index = std::fs::read_to_string(dir.join("MEMORY.md")).unwrap_or_default();
        let row = format!("- [{stem}]({name}) — about {stem}\n");
        std::fs::write(dir.join("MEMORY.md"), index + &row).unwrap();
    }

    /// Lets the debounced round a config change starts run to its end.
    pub(crate) fn after_the_debounce(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(SYNC_DEBOUNCE * 2);
        cx.run_until_parked();
    }

    /// [`signed_in_with_sync`] with memory sync running (#280) over `storage` as the keystore and
    /// one Claude profile, System, in the temp folder's `claude`.
    fn signed_in_on_memory(
        cx: &mut TestAppContext,
        storage: SafeStorage,
    ) -> (Arc<StdMutex<Vault>>, tempfile::TempDir, &mut VisualTestContext) {
        signed_in_on(cx, None, Some(Arc::new(storage)))
    }

    /// Memory sync as a device runs it: sync set up on a keystore, and the saved workspace `w1`
    /// ("App"), whose System memory holds the note `a.md`. That memory folder comes back too.
    /// "Sync Claude memory" is still off.
    pub(crate) fn signed_in_with_memory(
        cx: &mut TestAppContext,
    ) -> (Arc<StdMutex<Vault>>, tempfile::TempDir, &mut VisualTestContext, PathBuf) {
        let (vault, dir, cx) = signed_in_on_memory(cx, SafeStorage::with_random_key());
        let app = real(&dir).join("app");
        // A checkout of its own, so no repository around the temp folder counts.
        std::fs::create_dir_all(app.join(".git").join("worktrees")).unwrap();
        let cwd = app.to_string_lossy().into_owned();
        let notes = real(&dir).join("claude").join("projects").join(mangle_project_dir(&cwd));
        let notes = notes.join("memory");
        std::fs::create_dir_all(&notes).unwrap();
        claude_writes(&notes, "a.md");
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                let saved = json!([{ "id": "w1", "name": "App", "rootCwd": cwd }]);
                c.insert("workspaces".into(), saved);
                c
            });
            run(cx, |m| m.setup("a long passphrase")).detach();
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| state(cx).unwrap().status), Status::Synced);
        (vault, dir, cx, notes)
    }

    /// [`signed_in_with_sync`], its config loaded as `fallback` says; with `memory`, memory sync
    /// runs on that keystore ([`signed_in_on_memory`]).
    fn signed_in_on(
        cx: &mut TestAppContext,
        fallback: Option<Fallback>,
        memory: Option<Arc<SafeStorage>>,
    ) -> (Arc<StdMutex<Vault>>, tempfile::TempDir, &mut VisualTestContext) {
        let vault = Arc::new(StdMutex::new(Vault::default()));
        let server = vault.clone();
        let (_, dir, cx) = setup(cx, move |path, body| {
            let mut v = server.lock().unwrap();
            match path {
                "/v1/login" => session(),
                _ if v.ended => resp(401, json!({})),
                "/v1/refresh" if v.down => resp(502, json!({})),
                "/v1/refresh" => session(),
                "/v1/sync" | "/v1/sync/memory" if v.down => resp(500, json!({})),
                "/v1/sync" => {
                    v.reads += usize::from(body.is_null());
                    stored(&mut v.blob, body, "not-found")
                }
                "/v1/sync/memory" => stored(&mut v.notes, body, NO_NOTES),
                _ => resp(404, json!({})),
            }
        });
        let config_dir = dir.path().join("data");
        let claude = real(&dir).join("claude");
        cx.update(|_, cx| {
            let mut file = crate::config::load_isolated(&config_dir);
            if let Some(f) = fallback {
                file.fallback = f;
            }
            cx.set_global(AppConfig(file));
            let (auth, hook) = crate::account::manager(cx).unwrap();
            let disk = memory.is_some().then(|| {
                let system =
                    Profile { id: "default".into(), label: OWN_LOGIN.into(), root: claude };
                let profiles: Profiles = Arc::new(move |_| vec![system.clone()]);
                Arc::new(FileMemory { profiles, home: String::new() }) as Arc<dyn MemoryDisk>
            });
            let storage = memory.unwrap_or_else(|| Arc::new(SafeStorage::unavailable()));
            install(cx, &config_dir, storage, auth, hook, None, disk);
            crate::account::run(cx, |m| m.login("ann@b.de", "a-long-password", false)).detach();
        });
        settle(cx, |cx| crate::account::state(cx).status == AuthStatus::LoggedIn);
        (vault, dir, cx)
    }

    /// "Sync Claude memory" as `w1`'s menu shows it: whether it takes a click, its ✓, what it
    /// says on hover, and its click.
    fn switch(
        cx: &mut VisualTestContext,
    ) -> (bool, bool, String, impl Fn(&mut VisualTestContext) + use<>) {
        let item = cx.update(|_, cx| memory_switch(Some("ws:w1"), cx));
        let Some(MenuItem::Item { disabled, current, tip, on_select, .. }) = item else {
            panic!("the menu has no \"Sync Claude memory\"")
        };
        let click = move |cx: &mut VisualTestContext| cx.update(|window, cx| on_select(window, cx));
        (!disabled, current == Some(true), tip.map(|t| t.to_string()).unwrap_or_default(), click)
    }

    fn notes_rev(vault: &Arc<StdMutex<Vault>>) -> Option<u64> {
        vault.lock().unwrap().notes.as_ref().map(|n| n.1)
    }

    /// #888: off, a workspace's notes neither leave this device nor come to it; switched on in
    /// the workspace's menu, they sync in the next round, on this device's own setting.
    #[gpui::test]
    fn the_workspace_menus_switch_syncs_its_notes_from_the_next_round(cx: &mut TestAppContext) {
        let (vault, _dir, cx, notes) = signed_in_with_memory(cx);
        assert_eq!(notes_rev(&vault), None, "off: the first round sent no note");
        assert!(cx.update(|_, cx| state(cx).unwrap().memory.is_none()));
        let (enabled, on, _, click) = switch(cx);
        assert!(enabled && !on);
        click(cx);
        cx.run_until_parked();
        assert_eq!(notes_rev(&vault), None, "not before the debounce");
        after_the_debounce(cx);
        assert_eq!(notes_rev(&vault), Some(1), "the next round sends them");
        let config = cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone());
        assert_eq!(memory_keys(&config, "ann@b.de"), ["ws:w1"]);
        assert!(config["ui"].get(MEMORY_KEYS).is_some(), "this device's, under ui");
        assert!(config["settings"].get(MEMORY_KEYS).is_none(), "nothing a sync carries");
        // Off again: what Claude Code writes from now on stays here.
        let (enabled, on, _, click) = switch(cx);
        assert!(enabled && on, "a ✓ while it syncs");
        click(cx);
        after_the_debounce(cx);
        claude_writes(&notes, "b.md");
        cx.update(|_, cx| run(cx, |m| m.sync_now()).detach());
        cx.run_until_parked();
        assert_eq!(notes_rev(&vault), Some(1), "off: nothing more was sent");
    }

    /// #888: while sync is not set up and unlocked the item takes no click and says why.
    #[gpui::test]
    fn the_switch_waits_for_an_open_sync_and_says_so(cx: &mut TestAppContext) {
        let (_, _dir, cx) = signed_in_on_memory(cx, SafeStorage::with_random_key());
        let (enabled, _, why, click) = switch(cx);
        assert!(!enabled);
        assert!(why.contains("Set up Settings Sync"), "{why}");
        click(cx);
        let config = cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone());
        assert!(memory_keys(&config, "ann@b.de").is_empty(), "a disabled row switched it");
        // Set up and open: it can be switched.
        cx.update(|_, cx| run(cx, |m| m.setup("a long passphrase")).detach());
        cx.run_until_parked();
        assert!(switch(cx).0);
    }

    /// #888: a device with no keystore cannot keep what the notes last synced, so the item takes
    /// no click there, sync set up or not.
    #[gpui::test]
    fn the_switch_is_off_without_a_keystore_and_says_so(cx: &mut TestAppContext) {
        let (_, _dir, cx) = signed_in_on_memory(cx, SafeStorage::unavailable());
        cx.update(|_, cx| run(cx, |m| m.setup("a long passphrase")).detach());
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| state(cx).unwrap().status), Status::Synced);
        let (enabled, _, why, _) = switch(cx);
        assert!(!enabled);
        assert!(why.contains("keystore"), "{why}");
    }

    /// The flag's one gate: a build without memory sync shows no switch at all.
    #[gpui::test]
    fn without_memory_sync_no_switch_shows(cx: &mut TestAppContext) {
        let (_, _dir, cx) = signed_in_with_sync(cx);
        assert!(cx.update(|_, cx| memory_switch(Some("ws:w1"), cx)).is_none());
    }

    /// #888: a workspace whose memory is in another folder now is asked about once; Enter is
    /// "Not now", and until a yes no round is started for it.
    #[gpui::test]
    fn the_moved_folder_question_comes_up_once_and_enter_is_not_now(cx: &mut TestAppContext) {
        let (vault, _dir, cx, _) = signed_in_with_memory(cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let bucket =
            MemoryBucket { key: "ws:w1".into(), profile: "default".into(), label: "App".into() };
        let moved = vec![Moved { bucket, notes: 3, asked: false }];
        let memory = Some(MemoryState { moved, ..MemoryState::default() });
        let asks = SyncState { memory, ..cx.update(|_, cx| state(cx).unwrap().clone()) };
        let up = std::time::Instant::now();
        cx.cx.update(|cx| on_event(cx, Event::State(Box::new(asks.clone()))));
        assert_eq!(dialogs(cx), 1);
        // It comes unbidden (#926): a key in its first moment answers nothing. On a busy computer that
        // moment may be over before the key is there.
        cx.simulate_keystrokes("enter");
        let first = up.elapsed() < trunkr_ui::GUARD;
        cx.run_until_parked();
        assert!(dialogs(cx) == 1 || !first, "answered in its first moment");
        std::thread::sleep(trunkr_ui::GUARD);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 0);
        assert!(!cx.update(|_, cx| cx.global::<SettingsSync>().busy()), "Enter started a round");
        assert_eq!(notes_rev(&vault), None, "nothing was joined");
        // The same state again, from a later round: not asked a second time.
        cx.cx.update(|cx| on_event(cx, Event::State(Box::new(asks.clone()))));
        assert_eq!(dialogs(cx), 0);
        // Back in its folder, then moved again in the same run: asked again.
        let back = SyncState { memory: Some(MemoryState::default()), ..asks.clone() };
        cx.cx.update(|cx| on_event(cx, Event::State(Box::new(back))));
        cx.cx.update(|cx| on_event(cx, Event::State(Box::new(asks.clone()))));
        assert_eq!(dialogs(cx), 1);
        std::thread::sleep(trunkr_ui::GUARD);
        cx.executor().advance_clock(trunkr_ui::QUIET);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 0);
        // The base knows it asked; then a move on to a third folder: asked again.
        let mut known = asks.clone();
        known.memory.as_mut().unwrap().moved[0].asked = true;
        cx.cx.update(|cx| on_event(cx, Event::State(Box::new(known))));
        assert_eq!(dialogs(cx), 0);
        cx.cx.update(|cx| on_event(cx, Event::State(Box::new(asks))));
        assert_eq!(dialogs(cx), 1);
    }

    #[test]
    fn only_the_synced_fields_make_a_change() {
        let a = json!({"settings": {"theme": "nord"}, "lastLayout": {"x": 1}, "ui": {}});
        let mut b = a.clone();
        b["lastLayout"] = json!({"x": 2});
        let (a, b) = (a.as_object().unwrap(), b.as_object().unwrap());
        assert_eq!(fingerprint(a), fingerprint(b));
        let mut c = b.clone();
        c["settings"] = json!({"theme": "ocean"});
        assert_ne!(fingerprint(a), fingerprint(&c));
    }

    #[test]
    fn switching_an_area_syncs_and_a_change_inside_one_that_is_off_does_not() {
        let a = json!({"settings": {"theme": "nord"}, "workspaces": [], "ui": {}});
        let a = a.as_object().unwrap().clone();
        let off = trunkr_sync::report::set_off(&a, Area::Workspaces, true);
        assert_ne!(fingerprint(&a), fingerprint(&off));
        let mut edited = off.clone();
        edited.insert("workspaces".into(), json!([{"id": "w1"}]));
        assert_eq!(fingerprint(&off), fingerprint(&edited));
        let back = trunkr_sync::report::set_off(&edited, Area::Workspaces, false);
        assert_ne!(fingerprint(&edited), fingerprint(&back));
    }

    #[gpui::test]
    fn setup_uploads_and_a_synced_config_keeps_this_windows_session(cx: &mut TestAppContext) {
        let (vault, _dir, cx) = signed_in_with_sync(cx);
        assert_eq!(cx.update(|_, cx| state(cx).unwrap().status), Status::Off);
        cx.update(|_, cx| run(cx, |m| m.setup("a long passphrase")).detach());
        cx.run_until_parked();
        assert!(vault.lock().unwrap().blob.is_some(), "the first upload");
        assert_eq!(cx.update(|_, cx| state(cx).unwrap().status), Status::Synced);
        // A synced config takes only the synced fields: the session saved meanwhile stays, and so
        // does a port forward switched on after the round read the config.
        cx.update(|_, cx| {
            let mut synced = cx.global::<AppConfig>().0.config.clone();
            let before = synced.clone();
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("lastLayout".into(), json!({"mine": true}));
                c["settings"]["portForwardsOn"] = json!({"f1": "on"});
                c
            });
            synced.insert("lastLayout".into(), json!({"stale": true}));
            synced["settings"]["theme"] = json!("nord");
            assert_eq!(apply_synced(cx, synced, &before), Applied::Saved);
            let config = &cx.global::<AppConfig>().0.config;
            assert_eq!(config["lastLayout"], json!({"mine": true}));
            assert_eq!(config["settings"]["theme"], "nord");
            assert_eq!(config["settings"]["portForwardsOn"], json!({"f1": "on"}));
        });
    }

    #[gpui::test]
    fn a_synced_config_is_said_saved_only_once_the_ui_thread_saved_it(cx: &mut TestAppContext) {
        let (_, _dir, cx) = signed_in_with_sync(cx);
        let (events, queued) = async_channel::unbounded();
        let mirror = Arc::new(Mutex::new(Config::new()));
        let writer = config_writer(mirror.clone(), Arc::default(), events);
        let before = cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone());
        let mut synced = before.clone();
        synced["settings"]["theme"] = json!("nord");
        let said = writer(&before, synced);
        assert_eq!(mirror.lock().unwrap()["settings"]["theme"], "nord", "the copy at once");
        assert!(said.try_recv().is_err(), "said before the UI thread saved it");
        let event = queued.try_recv().unwrap();
        cx.update(|_, cx| on_event(cx, event));
        assert_eq!(said.try_recv(), Ok(Written::Saved));
        let theme =
            cx.update(|_, cx| cx.global::<AppConfig>().0.config["settings"]["theme"].clone());
        assert_eq!(theme, "nord");
    }

    /// #1091: a synced config's Abouts are taken with the workspaces; an About changed here
    /// starts a round, unless the Workspaces area is kept off; and one changed after a round read
    /// the config is not laid over.
    #[gpui::test]
    fn a_synced_config_brings_the_abouts_along(cx: &mut TestAppContext) {
        use trunkr_core::workspace_about::{self, KEY};
        let (_, _dir, cx) = signed_in_with_sync(cx);
        let config = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone())
        };
        let before = config(cx);
        let mut synced = before.clone();
        synced.insert("workspaces".into(), json!([{"id": "w1", "name": "W", "rootCwd": "/x"}]));
        synced.insert(KEY.into(), json!([{"id": "w1", "text": "From the other PC."}]));
        cx.update(|_, cx| assert_eq!(apply_synced(cx, synced.clone(), &before), Applied::Saved));
        let now = config(cx);
        assert_eq!(now.get(KEY), synced.get(KEY));
        // An About changed here is a change to sync; kept off with the workspaces, it is not.
        let print = fingerprint(&now);
        assert_ne!(
            fingerprint(&workspace_about::set(
                &now,
                "w1",
                "Edited here.",
                &workspace_about::Changed::default()
            )),
            print
        );
        let off = trunkr_sync::report::set_off(&now, Area::Workspaces, true);
        let print = fingerprint(&off);
        assert_eq!(
            fingerprint(&workspace_about::set(
                &off,
                "w1",
                "Edited here.",
                &workspace_about::Changed::default()
            )),
            print
        );
        // #896: changed after the round read the config: not laid over.
        let before = now;
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                workspace_about::set(c, "w1", "Mine.", &workspace_about::Changed::default())
            })
        });
        let mut synced = before.clone();
        synced.insert(KEY.into(), json!([{"id": "w1", "text": "Theirs."}]));
        cx.update(|_, cx| assert_eq!(apply_synced(cx, synced, &before), Applied::Changed));
        let kept = config(cx);
        assert_eq!(workspace_about::text(&kept, "w1"), Some("Mine."));
    }

    /// #896: a synced config is not laid over a synced field the user changed after its round
    /// read the config: that change stays, the manager hears so, and its copy is the config as
    /// it is, which its next round merges.
    #[gpui::test]
    fn a_synced_config_is_not_laid_over_a_change_its_round_did_not_see(cx: &mut TestAppContext) {
        let (_, _dir, cx) = signed_in_with_sync(cx);
        let (events, queued) = async_channel::unbounded();
        let (mirror, count) = cx.update(|_, cx| {
            let sync = cx.global::<SettingsSync>();
            (sync.mirror.clone(), sync.queued.clone())
        });
        let writer = config_writer(mirror.clone(), count, events);
        let before = cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone());
        let mut synced = before.clone();
        synced["settings"]["theme"] = json!("nord");
        cx.update(|_, cx| crate::config::set_setting(cx, "fontSize", json!(20)));
        let said = writer(&before, synced);
        cx.update(|_, cx| on_event(cx, queued.try_recv().unwrap()));
        assert_eq!(said.try_recv(), Ok(Written::Changed));
        let config = cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone());
        assert_eq!(config["settings"]["fontSize"], 20, "the change stays");
        assert_ne!(config["settings"]["theme"], "nord", "nothing laid over it");
        assert_eq!(*mirror.lock().unwrap(), config, "the manager's copy is the config again");
        // A setting that never syncs changed meanwhile: that is no reason to hold it back.
        let before = config.clone();
        let mut synced = before.clone();
        synced["settings"]["theme"] = json!("nord");
        cx.update(|_, cx| {
            crate::config::set_setting(cx, "portForwardsOn", json!({"f1": "on"}));
            assert_eq!(apply_synced(cx, synced, &before), Applied::Saved);
        });
    }

    /// #896: while a synced config waits for the UI thread, the manager's copy stays that config:
    /// a change of the user's made meanwhile would put a config there without what it brought,
    /// which the manager's base holds, and the next round would read that as deleted here. Once
    /// it is taken (not laid over the change), the copy is the config again and a round runs.
    #[gpui::test]
    fn the_copy_keeps_a_waiting_synced_config_over_a_change_made_meanwhile(
        cx: &mut TestAppContext,
    ) {
        let (vault, _dir, cx) = signed_in_with_sync(cx);
        cx.update(|_, cx| run(cx, |m| m.setup("a long passphrase")).detach());
        cx.run_until_parked();
        let (events, queued) = async_channel::unbounded();
        let (mirror, count) = cx.update(|_, cx| {
            let sync = cx.global::<SettingsSync>();
            (sync.mirror.clone(), sync.queued.clone())
        });
        let writer = config_writer(mirror.clone(), count, events);
        let before = cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone());
        let mut synced = before.clone();
        synced["settings"]["theme"] = json!("nord");
        let said = writer(&before, synced);
        cx.update(|_, cx| crate::config::set_setting(cx, "fontSize", json!(20)));
        cx.run_until_parked();
        let copy = mirror.lock().unwrap().clone();
        assert_eq!(copy["settings"]["theme"], "nord", "the copy lost what the waiting one brought");
        assert_ne!(copy["settings"]["fontSize"], 20);
        let reads = || vault.lock().unwrap().reads;
        let before_taken = reads();
        cx.update(|_, cx| on_event(cx, queued.try_recv().unwrap()));
        cx.run_until_parked();
        assert_eq!(said.try_recv(), Ok(Written::Changed));
        let config = cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone());
        assert_eq!(config["settings"]["fontSize"], 20);
        assert_eq!(*mirror.lock().unwrap(), config, "the copy is the config again");
        assert!(reads() > before_taken, "no round took the change up");
        // Nothing waits: the copy follows the next change at once.
        cx.update(|_, cx| crate::config::set_setting(cx, "fontSize", json!(21)));
        cx.run_until_parked();
        assert_eq!(mirror.lock().unwrap()["settings"]["fontSize"], 21);
    }

    /// #896: a synced config whose write failed is in the config, and is said saved only once a
    /// later save (the autosave's) got it on disk: until then the stored base stays the one
    /// before, which the config on disk matches. A round takes the answer in at once.
    #[gpui::test]
    fn a_synced_config_whose_write_failed_is_said_saved_once_a_later_save_lands(
        cx: &mut TestAppContext,
    ) {
        let (vault, _dir, cx) = signed_in_with_sync(cx);
        cx.update(|_, cx| run(cx, |m| m.setup("a long passphrase")).detach());
        cx.run_until_parked();
        let path = cx.update(|_, cx| cx.global::<AppConfig>().0.path().unwrap().to_path_buf());
        // A folder where the file goes: no write lands.
        let _ = std::fs::remove_file(&path);
        std::fs::create_dir(&path).unwrap();
        let (events, queued) = async_channel::unbounded();
        let (mirror, count) = cx.update(|_, cx| {
            let sync = cx.global::<SettingsSync>();
            (sync.mirror.clone(), sync.queued.clone())
        });
        let writer = config_writer(mirror, count, events);
        let before = cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone());
        let mut synced = before.clone();
        synced["settings"]["theme"] = json!("nord");
        let said = writer(&before, synced);
        cx.update(|_, cx| on_event(cx, queued.try_recv().unwrap()));
        cx.executor().advance_clock(WRITE_CHECK * 3);
        cx.run_until_parked();
        assert!(said.try_recv().is_err(), "said saved while nothing is on disk");
        let theme =
            cx.update(|_, cx| cx.global::<AppConfig>().0.config["settings"]["theme"].clone());
        assert_eq!(theme, "nord", "in the config, for the next save");
        let reads = || vault.lock().unwrap().reads;
        let before_the_save = reads();
        // The next save lands.
        std::fs::remove_dir(&path).unwrap();
        cx.update(|_, cx| crate::config::update(cx, Config::clone));
        cx.executor().advance_clock(WRITE_CHECK * 2);
        cx.run_until_parked();
        assert_eq!(said.try_recv(), Ok(Written::Saved));
        assert!(std::fs::read_to_string(&path).unwrap().contains("nord"));
        assert!(reads() > before_the_save, "no round took the answer in");
    }

    #[gpui::test]
    fn a_change_to_a_synced_field_pushes_after_the_debounce(cx: &mut TestAppContext) {
        let (vault, _dir, cx) = signed_in_with_sync(cx);
        cx.update(|_, cx| run(cx, |m| m.setup("a long passphrase")).detach());
        cx.run_until_parked();
        let rev = || vault.lock().unwrap().blob.as_ref().unwrap().1;
        let first = rev();
        // The window's session alone: nothing to push.
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("lastLayout".into(), json!({"x": 1}));
                c
            })
        });
        cx.executor().advance_clock(SYNC_DEBOUNCE * 2);
        cx.run_until_parked();
        assert_eq!(rev(), first);
        cx.update(|_, cx| crate::config::set_setting(cx, "theme", json!("nord")));
        cx.run_until_parked();
        assert_eq!(rev(), first, "not before the debounce");
        cx.executor().advance_clock(SYNC_DEBOUNCE * 2);
        cx.run_until_parked();
        assert_eq!(rev(), first + 1);
    }

    fn dialogs(cx: &mut VisualTestContext) -> usize {
        cx.update(|window, cx| {
            trunkr_ui::OverlayHost::for_window(window, cx).map_or(0, |h| h.read(cx).dialog_count())
        })
    }

    #[gpui::test]
    fn another_accounts_entries_are_asked_about_once_per_account(cx: &mut TestAppContext) {
        let (_, _dir, cx) = signed_in_with_sync(cx);
        let foreign = vec![("workspaces", "w".to_string()), ("favorites", "/p".to_string())];
        let held = SyncState { foreign, ..cx.update(|_, cx| state(cx).unwrap().clone()) };
        let busy =
            |cx: &mut VisualTestContext| cx.cx.update(|cx| cx.global::<SettingsSync>().busy());
        cx.cx.update(|cx| on_event(cx, Event::State(Box::new(held.clone()))));
        assert_eq!(dialogs(cx), 1);
        // Later: not asked again this run, however many rounds still hold them back.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 0);
        cx.cx.update(|cx| on_event(cx, Event::State(Box::new(held.clone()))));
        assert_eq!(dialogs(cx), 0);
        assert!(!busy(cx));
        // Settings asks again; Enter is Later, never Keep. In front, and not in its first moment:
        // it is a question that comes unbidden (#926).
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.update(crate::sync_dialogs::review_foreign);
        assert_eq!(dialogs(cx), 1);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 1, "answered in its first moment");
        std::thread::sleep(trunkr_ui::GUARD);
        cx.executor().advance_clock(trunkr_ui::QUIET);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 0);
        assert!(!busy(cx));
        assert_eq!(cx.update(|_, cx| state(cx).unwrap().foreign.len()), 2, "nothing settled");
        // Another account signed in: asked again, for it.
        cx.cx.update(|cx| {
            let other = Some("cy@b.de".to_string());
            cx.update_global::<crate::account::Account, _>(|a, _| a.state.email = other);
            on_event(cx, Event::State(Box::new(held)));
        });
        assert_eq!(dialogs(cx), 1);
    }

    fn with_p(c: &Config, on: bool) -> Config {
        let mut c = c.clone();
        let favs = if on { json!([{"path": "/p", "label": "p"}]) } else { json!([]) };
        c.insert("favorites".into(), favs);
        c
    }

    /// Another account's sync brings a favorite in, the app lays it over its config, then the
    /// favorite is deleted here and added again by hand: whether it is still held.
    fn held_after_deleting_and_adding_again(cx: &mut VisualTestContext) -> usize {
        let origins = cx.update(|_, cx| cx.global::<SettingsSync>().origins.clone());
        let config = cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone());
        origins.record(&with_p(&config, false), &with_p(&config, true), "other@x.de");
        let held = |c: &Config| origins.foreign(c, "ann@b.de", None, &[]).len();
        cx.update(|_, cx| crate::config::update(cx, |c| with_p(c, true)));
        assert_eq!(held(&with_p(&config, true)), 1);
        cx.update(|_, cx| crate::config::update(cx, |c| with_p(c, false)));
        cx.update(|_, cx| crate::config::update(cx, |c| with_p(c, true)));
        let now = cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone());
        held(&now)
    }

    #[gpui::test]
    fn an_entry_deleted_here_loses_its_mark(cx: &mut TestAppContext) {
        let (_, _dir, cx) = signed_in_with_sync(cx);
        assert_eq!(held_after_deleting_and_adding_again(cx), 0);
    }

    #[gpui::test]
    fn a_session_on_an_unreadable_config_drops_no_mark(cx: &mut TestAppContext) {
        // The file is still the user's: the defaults lacking an entry say nothing about it.
        let (_, _dir, cx) = signed_in_on(cx, Some(Fallback::Unreadable), None);
        assert_eq!(held_after_deleting_and_adding_again(cx), 1);
    }

    /// #547: an outage too short to leave "signed in" changes no status when it ends, so the
    /// first refresh the server answers again starts a round: sync has no timer of its own.
    #[gpui::test]
    fn sync_goes_on_when_the_server_answers_again(cx: &mut TestAppContext) {
        let (vault, _dir, cx) = signed_in_with_sync(cx);
        cx.update(|_, cx| run(cx, |m| m.setup("a long passphrase")).detach());
        cx.run_until_parked();
        let rev = || vault.lock().unwrap().blob.as_ref().unwrap().1;
        let first = rev();
        let status = |cx: &mut VisualTestContext| cx.update(|_, cx| state(cx).unwrap().status);
        let refresh = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::account::refresh(cx, |m| m.refresh_now()));
            cx.run_until_parked();
        };
        // Control: a refresh the server answers, with none missed before it, starts no round.
        cx.update(|_, cx| crate::config::set_setting(cx, "theme", json!("nord")));
        refresh(cx);
        assert_eq!(rev(), first, "the change still waits out its debounce");
        vault.lock().unwrap().down = true;
        cx.executor().advance_clock(SYNC_DEBOUNCE * 2);
        cx.run_until_parked();
        assert_eq!(status(cx), Status::Offline, "the change could not be pushed");
        refresh(cx);
        assert_eq!(status(cx), Status::Offline);
        vault.lock().unwrap().down = false;
        refresh(cx);
        assert_eq!(status(cx), Status::Synced);
        assert_eq!(rev(), first + 1, "pushed with the first answer");
        let account = cx.update(|_, cx| crate::account::state(cx).status);
        assert_eq!(account, AuthStatus::LoggedIn, "online all along");
    }

    #[gpui::test]
    fn a_sign_out_turns_sync_off(cx: &mut TestAppContext) {
        let (_, _dir, cx) = signed_in_with_sync(cx);
        cx.update(|_, cx| run(cx, |m| m.setup("a long passphrase")).detach());
        cx.run_until_parked();
        assert!(matches!(cx.update(|_, cx| shown(cx)), Some(SyncShown::Synced(Some(_)))));
        cx.update(crate::account::logout);
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| state(cx).unwrap().status), Status::Off);
    }
}
