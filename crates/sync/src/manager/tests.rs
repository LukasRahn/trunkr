//! The manager's rounds. A device is a manager over its own config, keystore (a tag: `A:`
//! ciphertext opens only on device A), vault files and sessions, pointed at one fake server that
//! applies the real server's revision rule. scrypt at the unit tests' lower cost (`vault.rs`,
//! #1141); `tests/vault_cost.rs` holds the real one.

use super::*;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

type Hook = Box<dyn FnOnce() + Send>;
type MemoryGetFn = Box<dyn Fn() -> Result<Option<MemoryBlob>, SyncError> + Send>;
type MemoryPutFn = Box<dyn Fn() -> Result<MemoryPut, SyncError> + Send>;

#[derive(Default)]
struct Server {
    blob: Mutex<Option<(String, u64)>>,
    gets: AtomicUsize,
    puts: AtomicUsize,
    conflicts: AtomicUsize,
    resets: AtomicUsize,
    reset_result: Mutex<Option<SyncReset>>,
    /// Runs once, after a get has read the blob and before it answers.
    after_get: Mutex<Option<Hook>>,
    /// Runs once, between a device's put arriving and the server deciding on it.
    before_put: Mutex<Option<Hook>>,
    get_override: Mutex<Option<Box<dyn Fn() -> SyncGet + Send>>>,
    put_override: Mutex<Option<Box<dyn Fn() -> SyncPut + Send>>>,
    /// The memory notes' row (#280): `None` = none, `Some((None, rev))` = the empty row.
    pub(super) memory: Mutex<Option<(Option<String>, u64)>>,
    pub(super) memory_gets: AtomicUsize,
    pub(super) memory_puts: AtomicUsize,
    memory_get_override: Mutex<Option<MemoryGetFn>>,
    memory_put_override: Mutex<Option<MemoryPutFn>>,
    /// Runs once, between a device's memory put arriving and the server deciding on it.
    before_memory_put: Mutex<Option<Hook>>,
}

impl Server {
    fn peek(&self) -> Option<(String, u64)> {
        self.blob.lock().unwrap().clone()
    }
    fn rev(&self) -> u64 {
        self.peek().map_or(0, |(_, r)| r)
    }
    fn puts(&self) -> usize {
        self.puts.load(Ordering::SeqCst)
    }
    fn on_get(&self, f: impl FnOnce() + Send + 'static) {
        *self.after_get.lock().unwrap() = Some(Box::new(f));
    }
    fn on_put(&self, f: impl FnOnce() + Send + 'static) {
        *self.before_put.lock().unwrap() = Some(Box::new(f));
    }
    fn answer_get(&self, f: impl Fn() -> SyncGet + Send + 'static) {
        *self.get_override.lock().unwrap() = Some(Box::new(f));
    }
    fn answer_put(&self, f: impl Fn() -> SyncPut + Send + 'static) {
        *self.put_override.lock().unwrap() = Some(Box::new(f));
    }
    pub(super) fn answer_memory_get(
        &self,
        f: impl Fn() -> Result<Option<MemoryBlob>, SyncError> + Send + 'static,
    ) {
        *self.memory_get_override.lock().unwrap() = Some(Box::new(f));
    }
    pub(super) fn answer_memory_put(
        &self,
        f: impl Fn() -> Result<MemoryPut, SyncError> + Send + 'static,
    ) {
        *self.memory_put_override.lock().unwrap() = Some(Box::new(f));
    }
    pub(super) fn on_memory_put(&self, f: impl FnOnce() + Send + 'static) {
        *self.before_memory_put.lock().unwrap() = Some(Box::new(f));
    }
    /// What the server holds now, opened with `passphrase`.
    fn payload(&self, passphrase: &str) -> Value {
        let (text, _) = self.peek().expect("a vault on the server");
        let env: Value = serde_json::from_str(&text).unwrap();
        let vmk = vault::unlock_with_passphrase(&env, passphrase).unwrap();
        open_payload(&env, &vmk).unwrap()
    }
    /// The next revision, from a released app that knows no [`crate::lineage`]: `payload`, stamped
    /// now, over the envelope `own`. Its merge passes on a field it does not know; the vault it
    /// makes anew on an empty server has only [`payload::known_only`].
    fn older_app_stores(&self, clock: &AtomicU64, own: &str, mut payload: Value) {
        let env: Value = serde_json::from_str(own).unwrap();
        let vmk = vault::unlock_with_passphrase(&env, PASS).unwrap();
        payload["updatedAt"] = (clock.fetch_add(1, Ordering::SeqCst) + 1).into();
        let sealed = vault::reseal_payload(&env, &vmk, to_compact(&payload).as_bytes()).unwrap();
        let mut blob = self.blob.lock().unwrap();
        let rev = blob.as_ref().map_or(0, |(_, r)| *r) + 1;
        *blob = Some((to_compact(&sealed), rev));
    }
    /// The server lost the vault: the row is gone, and the next one starts at revision 1.
    fn lose(&self) {
        *self.blob.lock().unwrap() = None;
    }
}

impl SyncApi for Server {
    fn get(&self) -> SyncGet {
        self.gets.fetch_add(1, Ordering::SeqCst);
        let answer = match &*self.get_override.lock().unwrap() {
            Some(f) => f(),
            None => match self.peek() {
                Some((envelope, rev)) => SyncGet::Vault { envelope, rev },
                None => SyncGet::Empty,
            },
        };
        let hook = self.after_get.lock().unwrap().take();
        if let Some(h) = hook {
            h();
        }
        answer
    }

    fn put(&self, base_rev: u64, envelope: &str) -> SyncPut {
        self.puts.fetch_add(1, Ordering::SeqCst);
        let hook = self.before_put.lock().unwrap().take();
        if let Some(h) = hook {
            h();
        }
        if let Some(f) = &*self.put_override.lock().unwrap() {
            return f();
        }
        let mut blob = self.blob.lock().unwrap();
        let current = blob.as_ref().map_or(0, |(_, r)| *r);
        if base_rev != current {
            self.conflicts.fetch_add(1, Ordering::SeqCst);
            let (envelope, rev) = blob.clone().unwrap_or_default();
            return SyncPut::Conflict { envelope, rev };
        }
        *blob = Some((envelope.into(), current + 1));
        SyncPut::Stored { rev: current + 1 }
    }

    /// Replaces the blob and CONTINUES the revision, as the server does; the notes' row too,
    /// with what came or, where one was, the empty row.
    fn reset(&self, envelope: &str, memory: Option<&str>) -> SyncReset {
        self.resets.fetch_add(1, Ordering::SeqCst);
        if let Some(r) = self.reset_result.lock().unwrap().clone() {
            return r;
        }
        let mut blob = self.blob.lock().unwrap();
        let rev = blob.as_ref().map_or(0, |(_, r)| *r) + 1;
        *blob = Some((envelope.into(), rev));
        let mut notes = self.memory.lock().unwrap();
        if notes.is_some() || memory.is_some() {
            let rev = notes.as_ref().map_or(0, |(_, r)| *r) + 1;
            *notes = Some((memory.map(Into::into), rev));
        }
        SyncReset::Stored { rev }
    }

    fn memory_get(&self) -> Result<Option<MemoryBlob>, SyncError> {
        self.memory_gets.fetch_add(1, Ordering::SeqCst);
        if let Some(f) = &*self.memory_get_override.lock().unwrap() {
            return f();
        }
        let row = self.memory.lock().unwrap().clone();
        Ok(row.map(|(envelope, rev)| MemoryBlob { envelope, rev }))
    }

    /// The server's lock: a 409 carries the current row, or none while there is none.
    fn memory_put(&self, base_rev: u64, envelope: &str) -> Result<MemoryPut, SyncError> {
        self.memory_puts.fetch_add(1, Ordering::SeqCst);
        let hook = self.before_memory_put.lock().unwrap().take();
        if let Some(h) = hook {
            h();
        }
        if let Some(f) = &*self.memory_put_override.lock().unwrap() {
            return f();
        }
        let mut row = self.memory.lock().unwrap();
        let current = row.as_ref().map_or(0, |(_, r)| *r);
        if base_rev != current {
            let current = row.clone().map(|(envelope, rev)| MemoryBlob { envelope, rev });
            return Ok(MemoryPut::Conflict(current));
        }
        *row = Some((Some(envelope.into()), current + 1));
        Ok(MemoryPut::Stored { rev: current + 1 })
    }
}

/// A keystore whose ciphertext only this device's tag opens.
struct Tagged {
    tag: String,
    available: AtomicBool,
    encrypts: AtomicUsize,
}

impl Secrets for Tagged {
    fn available(&self) -> bool {
        self.available.load(Ordering::SeqCst)
    }
    fn encrypt(&self, plain: &str) -> Option<String> {
        self.encrypts.fetch_add(1, Ordering::SeqCst);
        Some(format!("{}:{plain}", self.tag))
    }
    fn decrypt(&self, enc: &str) -> Option<Zeroizing<String>> {
        enc.strip_prefix(&format!("{}:", self.tag)).map(|s| Zeroizing::new(s.into()))
    }
}

/// The vault files in memory, with the file store's rules: nothing without a keystore, and a
/// store only for the account it is bound to.
struct MemVaults {
    files: Mutex<HashMap<String, VaultStore>>,
    memory: Mutex<HashMap<String, MemoryStore>>,
    secrets: Arc<Tagged>,
    fail: AtomicBool,
    /// The memory base is there but cannot be read now (a read error).
    memory_unreadable: AtomicBool,
    /// The memory base was read and does not open (another keystore key, another shape).
    memory_shut: AtomicBool,
    saves: AtomicUsize,
    memory_saves: AtomicUsize,
    /// Runs once, as [`VaultFiles::edit_bases`] starts.
    before_edit: Mutex<Option<Hook>>,
}

impl MemVaults {
    fn get(&self, account: &str) -> Option<VaultStore> {
        self.files.lock().unwrap().get(account).cloned()
    }
    fn has(&self, account: &str) -> bool {
        self.get(account).is_some()
    }
    fn edit(&self, account: &str, f: impl FnOnce(&mut VaultStore)) {
        f(self.files.lock().unwrap().get_mut(account).unwrap());
    }
}

impl VaultFiles for MemVaults {
    fn load(&self, account: &str) -> Option<VaultStore> {
        if !self.secrets.available() {
            return None;
        }
        self.get(account).filter(|s| s.account == account)
    }
    fn present(&self, account: &str) -> bool {
        self.has(account)
    }
    fn save(&self, s: &VaultStore) -> io::Result<()> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(io::Error::other("disk full"));
        }
        if !self.secrets.available() {
            return Ok(());
        }
        self.saves.fetch_add(1, Ordering::SeqCst);
        self.files.lock().unwrap().insert(s.account.clone(), s.clone());
        Ok(())
    }
    fn clear(&self, account: &str) {
        self.files.lock().unwrap().remove(account);
        self.memory.lock().unwrap().remove(account);
    }
    fn load_memory(&self, account: &str) -> io::Result<Option<MemoryStore>> {
        if !self.secrets.available() {
            return Ok(None);
        }
        if self.memory_unreadable.load(Ordering::SeqCst) {
            return Err(io::Error::other("cannot be read"));
        }
        if self.memory_shut.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "does not open"));
        }
        Ok(self.memory.lock().unwrap().get(account).filter(|s| s.account == account).cloned())
    }
    fn save_memory(&self, s: &MemoryStore) -> io::Result<()> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(io::Error::other("disk full"));
        }
        self.memory_saves.fetch_add(1, Ordering::SeqCst);
        if self.secrets.available() {
            self.memory.lock().unwrap().insert(s.account.clone(), s.clone());
            // A base sealed anew opens again.
            self.memory_shut.store(false, Ordering::SeqCst);
        }
        Ok(())
    }
    fn edit_bases(&self, except: &str, edit: &dyn Fn(Value) -> Value) -> bool {
        let hook = self.before_edit.lock().unwrap().take();
        if let Some(h) = hook {
            h();
        }
        for (_, s) in self.files.lock().unwrap().iter_mut().filter(|(a, _)| *a != except) {
            if self.fail.load(Ordering::SeqCst) || !self.secrets.available() {
                return false;
            }
            let base: Value = serde_json::from_str(&s.base).unwrap();
            if base.is_object() {
                s.base = Zeroizing::new(to_compact(&edit(base)));
            }
        }
        true
    }
}

/// A themes folder (#943).
#[derive(Default)]
struct FakeThemes {
    files: Mutex<BTreeMap<String, String>>,
    /// The folder cannot be read.
    unreadable: AtomicBool,
    /// Every write fails.
    fail: AtomicBool,
    writes: AtomicUsize,
}

impl ThemeDisk for FakeThemes {
    fn offer(&self) -> Option<Vec<Offer>> {
        if self.unreadable.load(Ordering::SeqCst) {
            return None;
        }
        let files = self.files.lock().unwrap();
        Some(files.iter().map(|(id, t)| Offer { id: id.clone(), text: Some(t.clone()) }).collect())
    }
    fn write(&self, id: &str, text: Option<&str>) -> io::Result<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            return Err(io::Error::other("locked by another program"));
        }
        let mut files = self.files.lock().unwrap();
        match text {
            Some(text) => files.insert(id.into(), text.into()),
            None => files.remove(id),
        };
        Ok(())
    }
}

#[derive(Default)]
struct Reset {
    pending: Mutex<Vec<String>>,
}

impl ConfigReset for Reset {
    fn pending(&self, account: &str) -> bool {
        self.pending.lock().unwrap().iter().any(|a| a == account)
    }
    fn reconciled(&self, account: &str) {
        self.pending.lock().unwrap().retain(|a| a != account);
    }
}

const ACCOUNT: &str = "u@test";
const PASS: &str = "passw0rd-vault";

struct Device {
    mgr: Arc<SyncManager>,
    deps: SyncDeps,
    cfg: Arc<Mutex<Config>>,
    sessions: Arc<Mutex<HashMap<String, String>>>,
    vaults: Arc<MemVaults>,
    secrets: Arc<Tagged>,
    auth: Arc<Mutex<Proof>>,
    auth_calls: Arc<AtomicUsize>,
    states: Arc<Mutex<Vec<SyncState>>>,
    missing: Arc<Mutex<Vec<String>>>,
    writes: Arc<AtomicUsize>,
    /// The app says each written config is saved; off, it never does (a quit before it could).
    acks: Arc<AtomicBool>,
    /// While set, the answers are held here instead, for the test to send late.
    held: Arc<Mutex<Option<Vec<std::sync::mpsc::Sender<Written>>>>>,
    reset: Arc<Reset>,
    themes: Arc<FakeThemes>,
}

/// One clock for every device of a test, ticking on each read, so `updatedAt` follows call order.
fn clock() -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(1_000))
}

fn base_config(theme: &str) -> Value {
    json!({
        "version": 1,
        "settings": {
            "shell": "system", "theme": theme, "fontSize": 14, "paneModifier": "alt",
            "defaultClaudeAccountId": null, "startCommand": ""
        },
        "favorites": [], "recents": ["/home/u/x"], "workspaces": [], "claudeAccounts": [],
        "sshProfiles": [], "lastLayout": null, "ui": {"sidebarVisible": true}
    })
}

fn with_secrets(tag: &str) -> Value {
    let mut c = base_config("ocean");
    c["claudeAccounts"] = json!([{"id": "acc1", "name": "Work", "kind": "api-key", "apiKeyEnc": format!("{tag}:PLAINTEXT-APIKEY")}]);
    c["sshProfiles"] = json!([{"id": "ssh1", "name": "box", "host": "h", "passwordEnc": format!("{tag}:PLAINTEXT-SSHPW")}]);
    c
}

fn device_with(
    server: &Arc<Server>,
    clock: &Arc<AtomicU64>,
    config: Value,
    tag: &str,
    account: Option<&str>,
) -> Device {
    let secrets = Arc::new(Tagged {
        tag: tag.into(),
        available: AtomicBool::new(true),
        encrypts: AtomicUsize::new(0),
    });
    let vaults = Arc::new(MemVaults {
        files: Mutex::default(),
        memory: Mutex::default(),
        secrets: Arc::clone(&secrets),
        fail: AtomicBool::new(false),
        memory_unreadable: AtomicBool::new(false),
        memory_shut: AtomicBool::new(false),
        saves: AtomicUsize::new(0),
        memory_saves: AtomicUsize::new(0),
        before_edit: Mutex::default(),
    });
    let cfg = Arc::new(Mutex::new(config.as_object().unwrap().clone()));
    let sessions = Arc::new(Mutex::new(HashMap::<String, String>::new()));
    let auth = Arc::new(Mutex::new(Proof::Ok));
    let auth_calls = Arc::new(AtomicUsize::new(0));
    let states = Arc::new(Mutex::new(Vec::new()));
    let missing = Arc::new(Mutex::new(Vec::<String>::new()));
    let writes = Arc::new(AtomicUsize::new(0));
    let acks = Arc::new(AtomicBool::new(true));
    let held: Arc<Mutex<Option<Vec<std::sync::mpsc::Sender<Written>>>>> = Arc::default();
    let (ack, hold) = (Arc::clone(&acks), Arc::clone(&held));
    let reset = Arc::new(Reset::default());
    let themes = Arc::new(FakeThemes::default());
    let (c1, c2, s1, s2, a, ac, st, m, w, t) = (
        Arc::clone(&cfg),
        Arc::clone(&cfg),
        Arc::clone(&sessions),
        Arc::clone(&sessions),
        Arc::clone(&auth),
        Arc::clone(&auth_calls),
        Arc::clone(&states),
        Arc::clone(&missing),
        Arc::clone(&writes),
        Arc::clone(clock),
    );
    let deps = SyncDeps {
        api: server.clone(),
        vaults: vaults.clone(),
        secrets: secrets.clone(),
        exists_path: Arc::new(move |p| {
            !m.lock().unwrap().iter().any(|x| p.starts_with(x.as_str()))
        }),
        now: Arc::new(move || t.fetch_add(1, Ordering::SeqCst) + 1),
        read_config: Arc::new(move || c1.lock().unwrap().clone()),
        write_config: Arc::new(move |before: &Config, c| {
            let file = |c: &Config| c.contains_key(themes::FIELD);
            assert!(!file(before) && !file(&c), "the config file never gets the theme files");
            w.fetch_add(1, Ordering::SeqCst);
            *c2.lock().unwrap() = c;
            let (saved, said) = std::sync::mpsc::channel();
            if let Some(later) = hold.lock().unwrap().as_mut() {
                later.push(saved);
            } else if ack.load(Ordering::SeqCst) {
                let _ = saved.send(Written::Saved);
            }
            said
        }),
        read_session: Arc::new(move |id| s1.lock().unwrap().get(id).cloned()),
        seed_session: Arc::new(move |id, content| {
            s2.lock().unwrap().entry(id.into()).or_insert_with(|| content.into());
        }),
        reauthenticate: Arc::new(move |_| {
            ac.fetch_add(1, Ordering::SeqCst);
            *a.lock().unwrap()
        }),
        on_state: Arc::new(move |s| st.lock().unwrap().push(s.clone())),
        config_reset: Some(reset.clone()),
        origins: Arc::default(),
        memory: None,
        themes: Some(themes.clone()),
    };
    let mgr = Arc::new(SyncManager::new(deps.clone()));
    mgr.set_account(account);
    Device {
        mgr,
        deps,
        cfg,
        sessions,
        vaults,
        secrets,
        auth,
        auth_calls,
        states,
        missing,
        writes,
        acks,
        held,
        reset,
        themes,
    }
}

fn device(server: &Arc<Server>, clock: &Arc<AtomicU64>, theme: &str) -> Device {
    device_with(server, clock, base_config(theme), "D", Some(ACCOUNT))
}

impl Device {
    fn config(&self) -> Config {
        self.cfg.lock().unwrap().clone()
    }
    fn edit(&self, f: impl FnOnce(&mut Value)) {
        let mut c = Value::Object(self.config());
        f(&mut c);
        *self.cfg.lock().unwrap() = c.as_object().unwrap().clone();
    }
    fn set_theme(&self, theme: &str) {
        self.edit(|c| c["settings"]["theme"] = theme.into());
    }
    fn set_font(&self, size: u64) {
        self.edit(|c| c["settings"]["fontSize"] = size.into());
    }
    fn theme(&self) -> String {
        self.config()["settings"]["theme"].as_str().unwrap().into()
    }
    fn add_ssh(&self, id: &str) {
        self.edit(|c| {
            c["sshProfiles"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id": id, "name": id, "host": "h"}))
        });
    }
    fn ssh_ids(&self) -> Vec<String> {
        payload::list(&Value::Object(self.config()), "sshProfiles")
            .iter()
            .map(|p| p["id"].as_str().unwrap().into())
            .collect()
    }
    fn add_login(&self, id: &str, session: Option<&str>) {
        self.edit(|c| {
            c["claudeAccounts"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id": id, "name": id, "kind": "login"}))
        });
        if let Some(s) = session {
            self.sessions.lock().unwrap().insert(id.into(), s.into());
        }
    }
    fn session(&self, id: &str) -> Option<String> {
        self.sessions.lock().unwrap().get(id).cloned()
    }
    fn status(&self) -> Status {
        self.mgr.state().status
    }
    fn note(&self) -> Option<Note> {
        self.mgr.state().note
    }
    /// A restarted manager over the same files and config, signed in as `account`.
    fn reboot(&self, account: &str) -> Arc<SyncManager> {
        let m = Arc::new(SyncManager::new(self.deps.clone()));
        m.set_account(Some(account));
        m
    }
    fn put_theme(&self, id: &str, text: &str) {
        self.themes.files.lock().unwrap().insert(id.into(), text.into());
    }
    fn theme_files(&self) -> BTreeMap<String, String> {
        self.themes.files.lock().unwrap().clone()
    }
    /// The states emitted from now on.
    fn track(&self) {
        self.states.lock().unwrap().clear();
    }
    fn emitted(&self) -> Vec<SyncState> {
        self.states.lock().unwrap().clone()
    }
}

fn setup(d: &Device, pass: &str) -> String {
    d.mgr.setup(pass).expect("setup").to_string()
}

fn is_recovery_key(k: &str) -> bool {
    let groups: Vec<&str> = k.split('-').collect();
    groups.len() == 4
        && groups.iter().all(|g| g.len() == 5 && g.chars().all(|c| c.is_ascii_alphanumeric()))
}

// --- The core flow ---

#[test]
fn setup_uploads_and_a_second_device_unlocks_with_the_recovery_key() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    assert_eq!(a.status(), Status::Off);
    let key = setup(&a, "correct horse battery");
    assert_eq!(a.status(), Status::Synced);
    assert!(is_recovery_key(&key), "{key}");
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    b.mgr.sync_now();
    assert_eq!(b.theme(), "ocean");
    assert_eq!(b.config()["settings"]["shell"], "system", "local-only setting kept");
}

#[test]
fn setup_rolls_back_a_vault_it_cannot_store() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    a.vaults.fail.store(true, Ordering::SeqCst);
    assert_eq!(a.mgr.setup(PASS).unwrap_err(), SetupError::PersistFailed);
    assert_eq!(a.status(), Status::Off);
    a.mgr.sync_now();
    assert_eq!(s.puts(), 0);
}

#[test]
fn an_idle_sync_neither_puts_nor_rewrites_the_store_but_a_change_does() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    let (puts, saves) = (s.puts(), a.vaults.saves.load(Ordering::SeqCst));
    a.mgr.sync_now();
    a.mgr.sync_now();
    assert_eq!(s.puts(), puts);
    assert_eq!(a.vaults.saves.load(Ordering::SeqCst), saves);
    assert_eq!(a.status(), Status::Synced);
    a.set_theme("amber");
    a.mgr.sync_now();
    assert_eq!(s.puts(), puts + 1);
    assert!(a.vaults.saves.load(Ordering::SeqCst) > saves);
}

/// Puts `plain` into the vault as another build would, sealed with `pass`, at the next revision.
fn store_payload(s: &Server, pass: &str, plain: &Value) {
    let (text, rev) = s.peek().unwrap();
    let env: Value = serde_json::from_str(&text).unwrap();
    let vmk = vault::unlock_with_passphrase(&env, pass).unwrap();
    let sealed = vault::reseal_payload(&env, &vmk, to_compact(plain).as_bytes()).unwrap();
    *s.blob.lock().unwrap() = Some((to_compact(&sealed), rev + 1));
}

/// #943: a later build's `layouts` passes through this build untouched.
#[test]
fn a_field_this_build_does_not_know_stays_out_of_the_base_and_leaves_an_idle_round_idle() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    let layouts = json!([{"id": "l1", "cells": 4}]);
    let mut later = s.payload(PASS);
    later["layouts"] = layouts.clone();
    store_payload(&s, PASS, &later);
    let puts = s.puts();
    a.mgr.sync_now();
    a.mgr.sync_now();
    assert_eq!(s.puts(), puts, "nothing new here: no push");
    assert!(!a.vaults.get(ACCOUNT).unwrap().base.contains("layouts"), "not in the base");
    a.set_theme("amber");
    a.mgr.sync_now();
    assert_eq!(s.puts(), puts + 1);
    assert_eq!(s.payload(PASS)["layouts"], layouts, "a push carries it on");
}

#[test]
fn two_devices_merge_one_sided_edits_without_loss_or_conflict() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    b.mgr.sync_now();
    a.set_theme("amber");
    b.add_ssh("s1");
    a.mgr.sync_now();
    b.mgr.sync_now();
    a.mgr.sync_now();
    for d in [&a, &b] {
        assert_eq!(d.theme(), "amber");
        assert_eq!(d.ssh_ids(), ["s1"]);
        assert_eq!(d.status(), Status::Synced);
        assert!(d.mgr.state().conflicts.is_empty());
    }
}

#[test]
fn a_two_sided_edit_is_a_conflict_attributed_to_its_setting() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let b = device(&s, &c, "ocean");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    b.mgr.sync_now();
    a.set_theme("graphite");
    b.set_theme("amber");
    a.mgr.sync_now();
    b.missing.lock().unwrap().push("/".into());
    b.mgr.sync_now();
    let st = b.mgr.state();
    assert_eq!(st.status, Status::Conflict);
    assert!(st.conflicts.iter().any(|c| c.field == "theme" && c.id.is_none()));
    let areas = st.areas.unwrap();
    assert_eq!(areas[Area::Settings as usize].issues.len(), 1);
    assert_eq!(areas[Area::Settings as usize].issues[0].label.as_deref(), Some("Theme"));
    assert!(areas[Area::Workspaces as usize].issues.is_empty());
}

#[test]
fn every_completed_round_carries_the_per_area_breakdown() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let mut cfg = base_config("ocean");
    cfg["workspaces"] = json!([
        {"id": "w1", "name": "Alpha", "rootCwd": "/home/u/a"},
        {"id": "w2", "name": "Beta", "rootCwd": "/home/u/b"}
    ]);
    cfg["favorites"] = json!([{"label": "proj", "path": "/home/u/p"}]);
    let a = device_with(&s, &c, cfg, "A", Some(ACCOUNT));
    setup(&a, PASS);
    let areas = a.mgr.state().areas.unwrap();
    assert_eq!(areas[Area::Workspaces as usize].count, 2);
    assert!(areas[Area::Workspaces as usize].issues.is_empty());
    assert_eq!(areas[Area::Favorites as usize].count, 1);
    assert!(areas[Area::Settings as usize].count > 0);
    a.mgr.sync_now();
    assert_eq!(
        a.mgr.state().areas.unwrap()[Area::Workspaces as usize].count,
        2,
        "the idle round too"
    );
}

#[test]
fn a_blob_that_is_no_envelope_is_internal_and_names_no_area() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    s.answer_get(|| SyncGet::Vault { envelope: "definitely-not-json".into(), rev: 9 });
    a.mgr.sync_now();
    let st = a.mgr.state();
    assert_eq!((st.status, st.note, st.areas), (Status::Error, Some(Note::Internal), None));
}

#[test]
fn a_lost_race_retries_once_and_keeps_the_interposed_change() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let b = Arc::new(device(&s, &c, "ocean"));
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    a.set_font(22);
    let b2 = Arc::clone(&b);
    s.on_put(move || {
        b2.add_ssh("s9");
        b2.mgr.sync_now();
    });
    a.track();
    a.mgr.sync_now();
    assert_eq!(s.conflicts.load(Ordering::SeqCst), 1);
    assert_eq!(a.config()["settings"]["fontSize"], 22);
    assert_eq!(a.ssh_ids(), ["s9"]);
    assert_eq!(
        a.emitted().iter().map(|s| s.status).collect::<Vec<_>>(),
        [Status::Synced],
        "one state"
    );
}

/// `a`, `b` and `c` unlocked on one vault, and profile `w` on all three.
fn three_devices_with_a_profile(
    s: &Arc<Server>,
    clock: &Arc<AtomicU64>,
) -> (Device, Device, Arc<Device>) {
    let a = device(s, clock, "ocean");
    let key = setup(&a, PASS);
    let b = device(s, clock, "ocean");
    let c = Arc::new(device(s, clock, "ocean"));
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    assert!(c.mgr.unlock(&key, Secret::Recovery));
    b.add_ssh("w");
    b.mgr.sync_now();
    c.mgr.sync_now();
    assert_eq!(c.ssh_ids(), ["w"]);
    (a, b, c)
}

fn delete_profiles(d: &Device) {
    d.edit(|c| c["sshProfiles"] = json!([]));
    d.mgr.sync_now();
}

#[test]
fn a_deletion_that_wins_the_race_stays_deleted_after_the_retry() {
    let (s, clk) = (Arc::new(Server::default()), clock());
    let (a, b, c) = three_devices_with_a_profile(&s, &clk);
    a.set_font(22);
    // `a` pulls `w`, applies it, and loses its push to `c` deleting `w`.
    let deleter = Arc::clone(&c);
    s.on_put(move || delete_profiles(&deleter));
    a.mgr.sync_now();
    assert_eq!(s.conflicts.load(Ordering::SeqCst), 1);
    assert_eq!(a.config()["settings"]["fontSize"], 22);
    assert!(a.ssh_ids().is_empty(), "the applied remote read as an edit of this device's");
    b.mgr.sync_now();
    c.mgr.sync_now();
    assert!(b.ssh_ids().is_empty() && c.ssh_ids().is_empty());
}

/// A workspace deleted on `a` does not come back from `b`, which still had it, used it (an edit of
/// its own) and synced only after a restart: back on `a` it stays gone.
#[test]
fn a_workspace_deleted_on_one_device_never_comes_back_from_another() {
    let (s, clk) = (Arc::new(Server::default()), clock());
    let a = device(&s, &clk, "ocean");
    let key = setup(&a, PASS);
    let b = device(&s, &clk, "ocean");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    a.edit(|c| c["workspaces"] = json!([{"id": "w", "name": "W", "rootCwd": "/home/u/w"}]));
    a.mgr.sync_now();
    b.mgr.sync_now();
    let ids = |d: &Device| payload::list(&Value::Object(d.config()), "workspaces").len();
    assert_eq!(ids(&b), 1, "control: `b` has it");
    b.edit(|c| c["workspaces"][0]["lastOpenedAt"] = 5.into());
    a.edit(|c| c["workspaces"] = json!([]));
    a.mgr.sync_now();
    let restarted = b.reboot(ACCOUNT);
    assert!(restarted.unlock(PASS, Secret::Passphrase));
    restarted.sync_now();
    assert_eq!(ids(&b), 0, "the deletion reached `b`");
    a.mgr.sync_now();
    restarted.sync_now();
    assert_eq!((ids(&a), ids(&b)), (0, 0), "nothing came back");
}

#[test]
fn a_failed_push_merges_against_the_remote_it_applied_even_after_a_restart() {
    let (s, clk) = (Arc::new(Server::default()), clock());
    let (a, _b, c) = three_devices_with_a_profile(&s, &clk);
    a.set_font(22);
    s.answer_put(|| SyncPut::Network);
    a.mgr.sync_now();
    assert_eq!(a.status(), Status::Offline);
    assert_eq!(a.ssh_ids(), ["w"], "applied, not pushed");
    *s.put_override.lock().unwrap() = None;
    delete_profiles(&c);
    let restarted = a.reboot(ACCOUNT);
    assert!(restarted.unlock(PASS, Secret::Passphrase));
    restarted.sync_now();
    assert!(a.ssh_ids().is_empty(), "the deletion came back");
    assert_eq!(a.config()["settings"]["fontSize"], 22, "the unpushed edit stays");
}

#[test]
fn the_stored_base_moves_only_once_the_push_has_answered() {
    let (s, clk) = (Arc::new(Server::default()), clock());
    let (a, _b, _c) = three_devices_with_a_profile(&s, &clk);
    a.set_font(22);
    let (vaults, at_put) = (Arc::clone(&a.vaults), Arc::new(Mutex::new(String::new())));
    let seen = Arc::clone(&at_put);
    s.on_put(move || *seen.lock().unwrap() = vaults.get(ACCOUNT).unwrap().base.to_string());
    a.mgr.sync_now();
    assert_eq!(a.ssh_ids(), ["w"], "applied");
    assert!(
        !at_put.lock().unwrap().contains(r#""id":"w""#),
        "a store ahead of the config on disk: a crash now would read `w` as deleted"
    );
}

#[test]
fn a_store_that_cannot_take_the_moved_base_is_said() {
    let (s, clk) = (Arc::new(Server::default()), clock());
    let (a, _b, _c) = three_devices_with_a_profile(&s, &clk);
    a.set_font(22);
    s.answer_put(|| SyncPut::Network);
    a.vaults.fail.store(true, Ordering::SeqCst);
    a.mgr.sync_now();
    assert_eq!((a.status(), a.note()), (Status::Error, Some(Note::Internal)));
}

#[test]
fn a_clash_stays_reported_until_the_user_has_seen_it() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let b = device(&s, &c, "ocean");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    b.mgr.sync_now();
    a.set_theme("graphite");
    b.set_theme("amber");
    a.mgr.sync_now();
    s.answer_put(|| SyncPut::Network);
    b.mgr.sync_now();
    assert_eq!(b.status(), Status::Offline);
    *s.put_override.lock().unwrap() = None;
    b.mgr.sync_now();
    let st = b.mgr.state();
    assert_eq!(st.status, Status::Conflict);
    assert!(st.conflicts.iter().any(|c| c.field == "theme"));
    assert_eq!(st.areas.unwrap()[Area::Settings as usize].issues.len(), 1);
    // Rounds go by, one with a change of its own: still said, once.
    b.mgr.sync_now();
    b.set_font(22);
    b.mgr.sync_now();
    let st = b.mgr.state();
    assert_eq!((st.status, st.conflicts.len()), (Status::Conflict, 1));
    assert_eq!(st.areas.unwrap()[Area::Settings as usize].issues.len(), 1);
    b.mgr.conflicts_seen();
    assert_eq!(b.status(), Status::Conflict, "the reasons stay while the user reads them");
    b.mgr.sync_now();
    assert_eq!(b.status(), Status::Synced);
}

/// A device without the vault needs the server for it: with no answer the secret may be right, so
/// the unlock names the reason; also where a reset elsewhere left the device locked. A device
/// that holds the vault checks the secret itself.
#[test]
fn an_unlock_says_whether_the_server_could_be_asked() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    let b = device(&s, &c, "ocean");
    s.answer_get(|| SyncGet::Network);
    let unlock = |d: &Device, pass| d.mgr.try_unlock(pass, Secret::Passphrase);
    assert_eq!(unlock(&b, PASS), Err(UnlockError::Unreachable));
    let restarted = a.reboot(ACCOUNT);
    let wrong = restarted.try_unlock("not-the-pass", Secret::Passphrase);
    assert_eq!(wrong, Err(UnlockError::Refused));
    *s.get_override.lock().unwrap() = None;
    assert_eq!(unlock(&b, "not-the-pass"), Err(UnlockError::Refused));
    assert_eq!(unlock(&b, PASS), Ok(()));
}

/// The server's 401 signs this device out in the middle of the unlock: that is what it says then,
/// whether the device holds the vault or not. An answer that leaves it signed in comes from
/// something in front of the server.
#[test]
fn an_unlock_says_that_the_session_ended() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    let b = device(&s, &c, "ocean");
    s.answer_get(|| SyncGet::Unauthorized);
    let unlock = |mgr: &SyncManager| mgr.try_unlock("a-new-passphrase", Secret::Passphrase);
    assert_eq!(unlock(&b.mgr), Err(UnlockError::Unreachable));
    for mgr in [b.mgr.clone(), a.reboot(ACCOUNT)] {
        let asked = mgr.clone();
        s.on_get(move || asked.set_account(None));
        assert_eq!(unlock(&mgr), Err(UnlockError::SignedOut));
        assert_eq!(unlock(&mgr), Err(UnlockError::SignedOut), "nor is it signed in after that");
    }
}

#[test]
fn wrong_secrets_are_refused_and_change_nothing() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    let b = device(&s, &c, "graphite");
    assert!(!b.mgr.unlock("ZZZZZ-ZZZZZ-ZZZZZ-ZZZZZ", Secret::Recovery));
    assert!(!b.mgr.unlock("not-the-pass", Secret::Passphrase));
    assert_eq!(b.theme(), "graphite");
    assert!(!b.mgr.unlock("00000-00000-00000-00000", Secret::Recovery));
}

#[test]
fn a_restart_comes_up_locked_and_a_trusted_device_unlocked() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    let r = Arc::new(SyncManager::new(a.deps.clone()));
    assert_eq!(r.state().status, Status::Off, "the account is not known at boot");
    r.set_account(Some(ACCOUNT));
    assert_eq!(r.state().status, Status::Locked);
    assert!(r.unlock(PASS, Secret::Passphrase));
    r.trust_device().unwrap();
    assert!(r.state().trusted);
    let t = a.reboot(ACCOUNT);
    assert_eq!(t.state().status, Status::Synced);
    assert!(t.state().trusted);
}

#[test]
fn a_store_the_keystore_cannot_read_yet_is_no_first_unlock() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let b = device(&s, &c, "ocean");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    a.add_ssh("x");
    a.add_ssh("y");
    a.mgr.sync_now();
    b.mgr.sync_now();
    b.edit(|c| c["sshProfiles"].as_array_mut().unwrap().retain(|p| p["id"] != "x"));
    b.mgr.sync_now();
    assert_eq!(b.ssh_ids(), ["y"]);

    // `a` starts before its keystore is up: the store is there, unread.
    a.secrets.available.store(false, Ordering::SeqCst);
    let early = a.reboot(ACCOUNT);
    assert_eq!(early.state().status, Status::Error);
    assert_eq!(early.state().note, Some(Note::StoreUnreadable));
    assert!(!early.unlock(PASS, Secret::Passphrase), "a union without the base");
    assert_eq!(a.ssh_ids(), ["x", "y"], "nothing merged");

    // The next start reads it, and the deletion arrives as one.
    a.secrets.available.store(true, Ordering::SeqCst);
    let late = a.reboot(ACCOUNT);
    assert_eq!(late.state().status, Status::Locked);
    assert!(late.unlock(PASS, Secret::Passphrase));
    late.sync_now();
    b.mgr.sync_now();
    assert_eq!((a.ssh_ids(), b.ssh_ids()), (vec!["y".to_string()], vec!["y".to_string()]));
}

#[test]
fn disabling_gives_up_a_store_that_cannot_be_read() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    a.secrets.available.store(false, Ordering::SeqCst);
    let unreadable = a.reboot(ACCOUNT);
    assert_eq!(unreadable.state().note, Some(Note::StoreUnreadable));
    unreadable.disable();
    assert_eq!(unreadable.state().status, Status::Off);
    assert!(!a.vaults.has(ACCOUNT));
    assert!(unreadable.unlock(PASS, Secret::Passphrase), "a fresh start is the user's call");
}

#[test]
fn disable_drops_the_vault_and_this_accounts_store() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    assert!(a.vaults.has(ACCOUNT));
    a.mgr.disable();
    assert_eq!(a.status(), Status::Off);
    assert!(!a.vaults.has(ACCOUNT));
    assert!(s.peek().is_some(), "the server's vault stays for the other devices");
}

#[test]
fn an_unlock_offline_says_offline() {
    let (s, c) = (Arc::new(Server::default()), clock());
    s.answer_get(|| SyncGet::Network);
    let b = device(&s, &c, "ocean");
    assert!(!b.mgr.unlock("x", Secret::Recovery));
    assert_eq!(b.status(), Status::Offline);
}

#[test]
fn setup_refuses_a_weak_passphrase_a_second_vault_and_an_existing_or_unknown_server_vault() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    assert_eq!(
        a.mgr.setup("short").unwrap_err(),
        SetupError::Passphrase(PassphraseError::TooShort)
    );
    assert_eq!(
        a.mgr.setup("Password123").unwrap_err(),
        SetupError::Passphrase(PassphraseError::TooCommon)
    );
    assert_eq!(s.puts(), 0);
    assert_eq!(a.status(), Status::Off);
    setup(&a, "Paskwordl23");
    assert_eq!(a.mgr.setup("anotherpass-vault").unwrap_err(), SetupError::AlreadySetup);

    // A fresh device of the same account: the server already holds a vault.
    let before = s.peek();
    let b = device(&s, &c, "amber");
    b.track();
    assert_eq!(b.mgr.setup("passphrase-b-vault").unwrap_err(), SetupError::VaultExists);
    assert_eq!(b.status(), Status::Off);
    assert_eq!(s.peek(), before);
    // Refused before minting: no vault was ever stored or reported on B.
    assert_eq!(b.vaults.saves.load(Ordering::SeqCst), 0);
    assert!(b.emitted().is_empty());

    // And one that cannot ask the server mints nothing.
    let (s2, c2) = (Arc::new(Server::default()), clock());
    s2.answer_get(|| SyncGet::Network);
    let d = device(&s2, &c2, "ocean");
    assert_eq!(d.mgr.setup(PASS).unwrap_err(), SetupError::Network);
    assert_eq!(d.status(), Status::Off);
}

#[test]
fn the_passphrase_floor_is_exact() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let min = crate::recovery::PASSPHRASE_MIN;
    let short: String = "a1b2c3d4e5f6g7h8".chars().take(min - 1).collect();
    let exact: String = "a1b2c3d4e5f6g7h8".chars().take(min).collect();
    assert_eq!(a.mgr.setup(&short).unwrap_err().as_str(), "passphrase-too-short");
    assert!(a.mgr.setup(&exact).is_ok());
}

#[test]
fn an_older_remote_is_a_rollback_refused_before_any_write_or_push() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    let stale = s.peek().unwrap();
    // Control: the equal stamp of the steady state is no rollback.
    a.mgr.sync_now();
    assert_eq!((a.status(), a.note()), (Status::Synced, None));
    a.set_theme("amber");
    a.mgr.sync_now();
    let (puts, writes) = (s.puts(), a.writes.load(Ordering::SeqCst));
    s.answer_get(move || SyncGet::Vault { envelope: stale.0.clone(), rev: stale.1 });
    a.mgr.sync_now();
    assert_eq!((a.status(), a.note()), (Status::Error, Some(Note::Rollback)));
    assert_eq!(s.puts(), puts);
    assert_eq!(a.writes.load(Ordering::SeqCst), writes);
    assert_eq!(a.theme(), "amber");
}

#[test]
fn disable_waits_for_a_round_in_flight_which_pushes_a_valid_vault() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = Arc::new(device(&s, &c, "ocean"));
    let key = setup(&a, PASS);
    a.set_font(20);
    let handle: Arc<Mutex<Option<std::thread::JoinHandle<()>>>> = Arc::default();
    let (a2, h2) = (Arc::clone(&a), Arc::clone(&handle));
    s.on_get(move || {
        let t = std::thread::spawn(move || a2.mgr.disable());
        *h2.lock().unwrap() = Some(t);
    });
    a.mgr.sync_now();
    handle.lock().unwrap().take().unwrap().join().unwrap();
    assert_eq!(a.status(), Status::Off);
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    assert_eq!(b.config()["settings"]["fontSize"], 20);
}

#[test]
fn signing_out_mid_pull_aborts_the_round_without_a_push() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = Arc::new(device(&s, &c, "ocean"));
    setup(&a, PASS);
    a.set_font(20);
    let puts = s.puts();
    let a2 = Arc::clone(&a);
    s.on_get(move || a2.mgr.set_account(None));
    a.mgr.sync_now();
    assert_eq!(s.puts(), puts);
    assert_eq!(a.status(), Status::Off);
}

#[test]
fn another_account_drops_the_vault_and_the_same_one_returning_adopts_it() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&s, &c, base_config("ocean"), "A", Some("a@x.de"));
    setup(&a, PASS);
    a.mgr.trust_device().unwrap();
    // The same account again (a re-proof re-emits the auth state) changes nothing.
    a.mgr.set_account(Some("a@x.de"));
    assert_eq!(a.status(), Status::Synced);
    a.mgr.set_account(Some("b@x.de"));
    assert_eq!(a.status(), Status::Off, "a fresh account: Set up, never a stale Locked");
    let puts = s.puts();
    a.mgr.sync_now();
    assert_eq!(s.puts(), puts);
    a.mgr.set_account(None);
    assert_eq!(a.status(), Status::Off);
    a.mgr.set_account(Some("a@x.de"));
    assert_eq!(a.status(), Status::Synced, "re-adopted, unlocked by its trust");
}

#[test]
fn unlock_and_setup_abort_when_the_account_changes_mid_pull() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&s, &c, base_config("ocean"), "A", Some("a@x.de"));
    setup(&a, PASS);
    let b = Arc::new(device_with(&s, &c, base_config("graphite"), "B", Some("a@x.de")));
    let b2 = Arc::clone(&b);
    s.on_get(move || b2.mgr.set_account(Some("c@x.de")));
    assert!(!b.mgr.unlock(PASS, Secret::Passphrase));
    assert!(!b.vaults.has("a@x.de") && !b.vaults.has("c@x.de"));
    assert_eq!(b.theme(), "graphite");

    let (s2, c2) = (Arc::new(Server::default()), clock());
    let d = Arc::new(device_with(&s2, &c2, base_config("ocean"), "A", Some("a@x.de")));
    let d2 = Arc::clone(&d);
    s2.on_get(move || d2.mgr.set_account(Some("b@x.de")));
    assert_eq!(d.mgr.setup("passphrase-a-vault").unwrap_err(), SetupError::AccountChanged);
    assert!(!d.vaults.has("a@x.de") && !d.vaults.has("b@x.de"));
    assert_eq!(s2.puts(), 0);
    assert_eq!(d.status(), Status::Off);
}

#[test]
fn a_switch_during_the_first_unlocks_merge_lands_nothing_under_the_new_account() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    a.add_login("L1", Some("SESSION-A"));
    setup(&a, PASS);
    let mut b = device_with(&s, &c, base_config("graphite"), "B", Some(ACCOUNT));
    let hook = hooked_reads(&mut b);
    // The union's read of the config is the unlock's first.
    let m = Arc::clone(&b.mgr);
    *hook.lock().unwrap() = Some(Box::new(move || m.set_account(Some("b@x.de"))));
    b.reset.pending.lock().unwrap().push(ACCOUNT.into());
    assert!(!b.mgr.unlock(PASS, Secret::Passphrase));
    // Nothing of the aborted union counts: no config, no reset reconciled, no session seeded.
    assert_eq!(b.writes.load(Ordering::SeqCst), 0, "the old account's config was written");
    assert_eq!(b.theme(), "graphite");
    assert!(b.reset.pending(ACCOUNT));
    assert!(b.sessions.lock().unwrap().is_empty());
    assert_ne!(b.status(), Status::Synced);
    assert!(!b.vaults.has(ACCOUNT) && !b.vaults.has("b@x.de"));
    let puts = s.puts();
    b.set_theme("amber");
    b.mgr.sync_now();
    assert_eq!(s.puts(), puts);
}

#[test]
fn a_setup_that_loses_the_race_to_another_device_rolls_back() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&s, &c, base_config("ocean"), "A", Some("u@x"));
    let b = Arc::new(device_with(&s, &c, base_config("graphite"), "B", Some("u@x")));
    let b2 = Arc::clone(&b);
    s.on_put(move || {
        b2.mgr.setup("passphrase-b-vault").unwrap();
    });
    assert_eq!(a.mgr.setup("passphrase-a-vault").unwrap_err(), SetupError::VaultExists);
    assert_eq!(a.status(), Status::Off);
    assert!(!a.vaults.has("u@x"));
}

#[test]
fn a_corrupt_stored_base_is_dropped_and_sync_still_works() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    a.mgr.trust_device().unwrap();
    a.vaults.edit(ACCOUNT, |v| v.base = Zeroizing::new(r#"{"schema":1,"settings":{}}"#.into()));
    let r = a.reboot(ACCOUNT);
    assert_eq!(r.state().status, Status::Synced);
    r.sync_now();
    assert_eq!(r.state().status, Status::Synced);
}

#[test]
fn a_wrap_this_keystore_cannot_open_boots_locked() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    a.mgr.trust_device().unwrap();
    a.vaults.edit(ACCOUNT, |v| v.wrap_device = Some("OTHER:!!".into()));
    let r = a.reboot(ACCOUNT);
    assert_eq!(r.state().status, Status::Locked);
    assert!(!r.state().trusted);
}

// --- Secrets and sessions ---

#[test]
fn a_secret_is_rewrapped_for_the_receiving_device() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&s, &c, with_secrets("A"), "A", Some("u@x"));
    setup(&a, "passphrase-1234");
    assert!(s.payload("passphrase-1234").to_string().contains("PLAINTEXT-APIKEY"), "control");
    let b = device_with(&s, &c, base_config("graphite"), "B", Some("u@x"));
    assert!(b.mgr.unlock("passphrase-1234", Secret::Passphrase));
    let cfg = Value::Object(b.config());
    assert_eq!(cfg["claudeAccounts"][0]["apiKeyEnc"], "B:PLAINTEXT-APIKEY");
    assert_eq!(cfg["sshProfiles"][0]["passwordEnc"], "B:PLAINTEXT-SSHPW");
    let wire = cfg.to_string();
    assert!(
        !wire.contains("Plain")
            && !wire.contains("A:PLAINTEXT")
            && !wire.contains("claudeSessions")
    );
}

/// `a` holds the secrets and set the vault up, `b` unlocked it and holds its own copies.
fn two_devices_with_secrets(s: &Arc<Server>, c: &Arc<AtomicU64>) -> (Device, Device) {
    let a = device_with(s, c, with_secrets("A"), "A", Some("u@x"));
    setup(&a, PASS);
    let b = device_with(s, c, base_config("graphite"), "B", Some("u@x"));
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    (a, b)
}

fn ssh_password(d: &Device) -> Value {
    Value::Object(d.config())["sshProfiles"][0].get("passwordEnc").cloned().unwrap_or_default()
}

/// The profile form's save of `ssh1` with `enc` as its password, `None` removing it.
fn save_password(d: &Device, enc: Option<&str>) {
    d.edit(|cfg| {
        let list = cfg["sshProfiles"].as_array().unwrap().clone();
        let patch = trunkr_core::ssh::ProfilePatch {
            name: "box",
            host: "h",
            password_enc: Some(enc),
            secret_id: "g2",
            ..Default::default()
        };
        cfg["sshProfiles"] = trunkr_core::ssh::update_profile(&list, "ssh1", &patch).into();
    });
}

#[test]
fn a_saved_secret_removed_on_one_device_stays_removed_on_every_device() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_devices_with_secrets(&s, &c);
    assert_eq!(ssh_password(&b), "B:PLAINTEXT-SSHPW", "control");
    save_password(&a, None);
    // Without the marker `b`'s first round puts its copy back, its second pushes it, and `a`
    // takes it from there.
    for d in [&a, &b, &b, &a] {
        d.mgr.sync_now();
    }
    assert_eq!(ssh_password(&a), Value::Null);
    assert_eq!(ssh_password(&b), Value::Null);
    let sealed = s.payload(PASS).to_string();
    assert!(!sealed.contains("PLAINTEXT-SSHPW"), "the vault still has it");
    assert!(sealed.contains("PLAINTEXT-APIKEY"), "control: the other secret stays");
}

#[test]
fn a_device_that_only_lost_a_secret_gets_it_back_and_takes_it_from_nobody() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_devices_with_secrets(&s, &c);
    // What a round in a session without a keystore leaves behind: no `...Enc`, and no marker.
    b.edit(|cfg| {
        cfg["sshProfiles"][0].as_object_mut().unwrap().shift_remove("passwordEnc");
    });
    // `a` keeps its copy on the first round and pushes it on the second, which heals `b`.
    for d in [&b, &a, &a, &b] {
        d.mgr.sync_now();
    }
    assert_eq!(ssh_password(&a), "A:PLAINTEXT-SSHPW");
    assert_eq!(ssh_password(&b), "B:PLAINTEXT-SSHPW");
    assert!(s.payload(PASS).to_string().contains("PLAINTEXT-SSHPW"));
}

#[test]
fn an_old_removal_on_the_device_that_syncs_last_takes_no_newer_password_away() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_devices_with_secrets(&s, &c);
    save_password(&a, None);
    for d in [&a, &b] {
        d.mgr.sync_now();
    }
    // `b` sets a new password while `a`, offline, edits the same profile, marker and all.
    save_password(&b, Some("B:NEW-SSHPW"));
    b.mgr.sync_now();
    a.edit(|cfg| cfg["sshProfiles"][0]["name"] = "renamed".into());
    // `a` wins the clash and pushes its marker, which names another copy: `b` keeps its own and
    // pushes it back on its next round.
    for d in [&a, &b, &b, &a] {
        d.mgr.sync_now();
    }
    assert_eq!(ssh_password(&a), "A:NEW-SSHPW");
    assert_eq!(ssh_password(&b), "B:NEW-SSHPW");
    assert_eq!(a.config()["sshProfiles"][0]["name"], "renamed");
    assert_eq!(a.config()["sshProfiles"][0].get("secretRemoved"), None);
}

#[test]
fn a_first_unlock_with_an_old_removal_takes_no_newer_password_away() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (_a, b) = two_devices_with_secrets(&s, &c);
    save_password(&b, Some("B:NEW-SSHPW"));
    b.mgr.sync_now();
    // `n` last saw this profile with its old password removed, then left the vault for a while.
    let mut config = with_secrets("N");
    let profile = config["sshProfiles"][0].as_object_mut().unwrap();
    profile.shift_remove("passwordEnc");
    profile.insert("secretRemoved".into(), true.into());
    let n = device_with(&s, &c, config, "N", Some("u@x"));
    assert!(n.mgr.unlock(PASS, Secret::Passphrase));
    for d in [&n, &b, &b, &n] {
        d.mgr.sync_now();
    }
    assert_eq!(ssh_password(&n), "N:NEW-SSHPW");
    assert_eq!(ssh_password(&b), "B:NEW-SSHPW");
}

#[test]
fn a_device_without_a_keystore_passes_a_new_password_on_under_its_own_id() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_devices_with_secrets(&s, &c);
    b.secrets.available.store(false, Ordering::SeqCst);
    save_password(&a, Some("A:NEW-SSHPW"));
    for d in [&a, &b] {
        d.mgr.sync_now();
    }
    assert_eq!(b.status(), Status::Synced, "a new password of a peer's is no clash");
    let sealed = s.payload(PASS);
    assert_eq!(sealed["sshProfiles"][0]["secretId"], "g2");
    assert_eq!(sealed["sshProfiles"][0]["passwordPlain"], "NEW-SSHPW");
}

#[test]
fn a_late_removal_takes_no_password_typed_before_a_session_without_a_keystore() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_devices_with_secrets(&s, &c);
    // Both offline: `a` removes the password, `b` types a new one.
    save_password(&a, None);
    save_password(&b, Some("B:NEW-SSHPW"));
    // `b` applies a round it cannot read its copy in: the vault's secret fills its side, and the
    // copy must not take that secret's label.
    b.secrets.available.store(false, Ordering::SeqCst);
    b.set_theme("nord");
    b.mgr.sync_now();
    assert_eq!(b.config()["sshProfiles"][0]["secretId"], "g2");
    b.secrets.available.store(true, Ordering::SeqCst);
    b.mgr.sync_now();
    // `a` wins the clash with its marker, which names the old password only.
    for d in [&a, &b, &b, &a] {
        d.mgr.sync_now();
    }
    assert_eq!(ssh_password(&a), "A:NEW-SSHPW");
    assert_eq!(ssh_password(&b), "B:NEW-SSHPW");
}

#[test]
fn a_password_typed_offline_survives_a_removal_seen_without_a_keystore() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_devices_with_secrets(&s, &c);
    save_password(&b, Some("B:NEW-SSHPW"));
    save_password(&a, None);
    a.mgr.sync_now();
    // `b` cannot read its copy now, and a change of its own makes the next round apply.
    b.secrets.available.store(false, Ordering::SeqCst);
    b.mgr.sync_now();
    b.set_theme("nord");
    b.mgr.sync_now();
    assert_eq!(ssh_password(&b), "B:NEW-SSHPW");
    b.secrets.available.store(true, Ordering::SeqCst);
    for d in [&b, &a] {
        d.mgr.sync_now();
    }
    assert_eq!(ssh_password(&a), "A:NEW-SSHPW");
}

#[test]
fn without_a_keystore_no_secret_reaches_the_config_or_leaves_the_device() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&s, &c, with_secrets("A"), "A", Some("u@x"));
    setup(&a, "passphrase-1234");
    let b = device_with(&s, &c, base_config("graphite"), "B", Some("u@x"));
    b.secrets.available.store(false, Ordering::SeqCst);
    assert!(b.mgr.unlock("passphrase-1234", Secret::Passphrase));
    let wire = Value::Object(b.config()).to_string();
    assert!(!wire.contains("PLAINTEXT") && !wire.contains("Plain") && !wire.contains("apiKeyEnc"));
    assert_eq!(b.note(), Some(Note::NoKeystore));

    // And a keystore-less device that could decrypt (the tag matches) still pushes none.
    let (s2, c2) = (Arc::new(Server::default()), clock());
    let d = device_with(&s2, &c2, with_secrets("D"), "D", Some("u@x"));
    d.secrets.available.store(false, Ordering::SeqCst);
    setup(&d, "passphrase-1234");
    let sealed = s2.payload("passphrase-1234").to_string();
    assert!(!sealed.contains("PLAINTEXT") && !sealed.contains("Plain"));
    assert!(sealed.contains("acc1") && sealed.contains("ssh1"), "control: the entries synced");
}

#[test]
fn a_first_unlock_unions_local_data_with_the_vault() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let mut ca = base_config("ocean");
    ca["workspaces"] = json!([{"id": "wa", "name": "A-ws", "rootCwd": "/a"}]);
    let a = device_with(&s, &c, ca, "A", Some(ACCOUNT));
    setup(&a, PASS);
    let mut cb = base_config("graphite");
    cb["workspaces"] = json!([{"id": "wb", "name": "B-ws", "rootCwd": "/b"}]);
    cb["sshProfiles"] = json!([{"id": "sb", "name": "sb", "host": "h"}]);
    let b = device_with(&s, &c, cb, "B", Some(ACCOUNT));
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    let ids = |d: &Device| {
        let mut v: Vec<String> = payload::list(&Value::Object(d.config()), "workspaces")
            .iter()
            .map(|w| w["id"].as_str().unwrap().into())
            .collect();
        v.sort();
        v
    };
    assert_eq!(ids(&b), ["wa", "wb"]);
    assert_eq!(b.ssh_ids(), ["sb"]);
    assert_eq!(b.theme(), "ocean", "settings from the vault");
    assert!(b.mgr.state().conflicts.is_empty());
    b.mgr.sync_now();
    a.mgr.sync_now();
    assert_eq!(ids(&a), ["wa", "wb"]);
    assert_eq!(a.ssh_ids(), ["sb"]);
}

#[test]
fn a_login_session_is_seeded_but_never_clobbers_and_a_refresh_does_not_churn() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    a.add_login("L1", Some("SESSION-A"));
    let key = setup(&a, PASS);
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    assert_eq!(b.session("L1").as_deref(), Some("SESSION-A"));
    assert!(!Value::Object(b.config()).to_string().contains("claudeSessions"));

    let d = device(&s, &c, "graphite");
    d.add_login("L1", Some("SESSION-D"));
    assert!(d.mgr.unlock(&key, Secret::Recovery));
    d.mgr.sync_now();
    assert_eq!(d.session("L1").as_deref(), Some("SESSION-D"));

    // A login added later reaches an unlocked device in an ordinary round too.
    a.add_login("L2", Some("SESSION-A2"));
    a.mgr.sync_now();
    b.mgr.sync_now();
    assert_eq!(b.session("L2").as_deref(), Some("SESSION-A2"));

    let puts = s.puts();
    a.sessions.lock().unwrap().insert("L1".into(), "SESSION-A-REFRESHED".into());
    a.mgr.sync_now();
    assert_eq!(s.puts(), puts);
    assert_eq!(a.status(), Status::Synced);
}

#[test]
fn focus_syncs_are_coalesced_and_a_too_large_vault_stops_them() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    let puts = s.puts();
    a.set_font(20);
    a.mgr.sync_on_focus();
    assert_eq!(s.puts(), puts + 1);
    a.set_font(21);
    a.mgr.sync_on_focus();
    assert_eq!(s.puts(), puts + 1, "within the window");
    c.fetch_add(60_000, Ordering::SeqCst);
    a.mgr.sync_on_focus();
    assert_eq!(s.puts(), puts + 2);
    // The clock set back: the next focus still syncs.
    a.set_font(22);
    c.fetch_sub(30_000, Ordering::SeqCst);
    a.mgr.sync_on_focus();
    assert_eq!(s.puts(), puts + 3, "after the clock went back");

    a.set_theme("graphite");
    s.answer_put(|| SyncPut::TooLarge);
    a.mgr.sync_now();
    assert_eq!((a.status(), a.note()), (Status::Error, Some(Note::PayloadTooLarge)));
    let n = s.puts();
    c.fetch_add(120_000, Ordering::SeqCst);
    a.mgr.sync_on_focus();
    assert_eq!(s.puts(), n, "focus changes nothing about the size");
    a.mgr.sync_now();
    assert_eq!(s.puts(), n + 1, "an explicit retry still tries");
}

// --- Per-account stores ---

/// One server slot per account, routed by the account the test says is signed in.
struct Routed {
    servers: HashMap<String, Arc<Server>>,
    current: Mutex<String>,
}

impl SyncApi for Routed {
    fn get(&self) -> SyncGet {
        self.servers[&*self.current.lock().unwrap()].get()
    }
    fn put(&self, r: u64, e: &str) -> SyncPut {
        self.servers[&*self.current.lock().unwrap()].put(r, e)
    }
    fn reset(&self, e: &str, m: Option<&str>) -> SyncReset {
        self.servers[&*self.current.lock().unwrap()].reset(e, m)
    }
    fn memory_get(&self) -> Result<Option<MemoryBlob>, SyncError> {
        self.servers[&*self.current.lock().unwrap()].memory_get()
    }
    fn memory_put(&self, r: u64, e: &str) -> Result<MemoryPut, SyncError> {
        self.servers[&*self.current.lock().unwrap()].memory_put(r, e)
    }
}

#[test]
fn two_accounts_keep_their_own_vaults_and_disable_touches_only_the_current_one() {
    let routed = Arc::new(Routed {
        servers: [("a@x.de", Arc::default()), ("b@x.de", Arc::default())]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        current: Mutex::new("a@x.de".into()),
    });
    let c = clock();
    let s = Arc::new(Server::default());
    let mut d = device_with(&s, &c, base_config("ocean"), "D", Some("a@x.de"));
    d.deps.api = routed.clone();
    d.mgr = Arc::new(SyncManager::new(d.deps.clone()));
    d.mgr.set_account(Some("a@x.de"));
    setup(&d, "passphrase-a-vault");
    d.mgr.trust_device().unwrap();
    *routed.current.lock().unwrap() = "b@x.de".into();
    d.mgr.set_account(Some("b@x.de"));
    assert_eq!(d.status(), Status::Off);
    setup(&d, "passphrase-b-vault");
    assert!(d.vaults.has("a@x.de") && d.vaults.has("b@x.de"));
    d.mgr.disable();
    assert!(!d.vaults.has("b@x.de") && d.vaults.has("a@x.de"));
    *routed.current.lock().unwrap() = "a@x.de".into();
    d.mgr.set_account(Some("a@x.de"));
    assert_eq!(d.status(), Status::Synced);
    assert!(d.mgr.state().trusted);
}

#[test]
fn setup_and_unlock_refuse_while_signed_out() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&s, &c, base_config("ocean"), "A", None);
    assert_eq!(a.mgr.setup(PASS).unwrap_err(), SetupError::NotSignedIn);
    assert!(!a.mgr.unlock(PASS, Secret::Passphrase));
    assert_eq!(
        a.mgr.reset_vault("pw", "brand-new-passphrase").unwrap_err(),
        SetupError::NotSignedIn
    );
    assert_eq!(s.resets.load(Ordering::SeqCst), 0);
    assert_eq!(a.status(), Status::Off);
}

#[test]
fn an_unlock_stands_when_its_store_cannot_be_written() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let b = device(&s, &c, "graphite");
    b.vaults.fail.store(true, Ordering::SeqCst);
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    assert_eq!(b.status(), Status::Synced);
    assert_eq!(b.theme(), "ocean");
    assert!(!b.vaults.has(ACCOUNT));
}

#[test]
fn a_reset_stands_when_its_store_cannot_be_written() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    a.vaults.fail.store(true, Ordering::SeqCst);
    // The server holds the new vault already: its recovery key must reach the user.
    let key = a.mgr.reset_vault("pw", "brand-new-passphrase").unwrap().to_string();
    assert_eq!(a.status(), Status::Synced);
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    assert_eq!(b.theme(), "ocean");
}

#[test]
fn trust_needs_a_key_a_keystore_and_a_write_that_lands() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    // A failed write takes the trust back.
    a.vaults.fail.store(true, Ordering::SeqCst);
    assert!(a.mgr.trust_device().is_err());
    a.vaults.fail.store(false, Ordering::SeqCst);
    a.set_theme("amber");
    a.mgr.sync_now();
    assert_eq!(a.status(), Status::Synced);
    assert!(!a.mgr.state().trusted);
    assert_eq!(a.reboot(ACCOUNT).state().status, Status::Locked);
    // No keystore: nothing handed to encrypt at all.
    a.secrets.available.store(false, Ordering::SeqCst);
    let n = a.secrets.encrypts.load(Ordering::SeqCst);
    a.mgr.trust_device().unwrap();
    assert_eq!(a.secrets.encrypts.load(Ordering::SeqCst), n);
    assert!(!a.mgr.state().trusted);
    a.secrets.available.store(true, Ordering::SeqCst);
    a.mgr.trust_device().unwrap();
    assert!(a.mgr.state().trusted, "control");
    // Locked: no key to remember.
    let (s2, c2) = (Arc::new(Server::default()), clock());
    let d = device(&s2, &c2, "ocean");
    setup(&d, PASS);
    let r = d.reboot(ACCOUNT);
    r.trust_device().unwrap();
    assert!(!r.state().trusted);
    assert_eq!(d.reboot(ACCOUNT).state().status, Status::Locked);
}

#[test]
fn the_vault_is_stored_under_its_owner_only() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&s, &c, base_config("ocean"), "A", Some("a@x.de"));
    setup(&a, PASS);
    assert!(a.vaults.has("a@x.de"));
    assert!(!a.vaults.has("b@x.de"));
    assert_eq!(a.vaults.get("a@x.de").unwrap().account, "a@x.de");
}

// --- Payloads that must not merge ---

/// Reseals the server's vault with `plain` as its payload, under the same key.
fn forge(s: &Server, pass: &str, plain: &str) {
    let (text, rev) = s.peek().unwrap();
    let env: Value = serde_json::from_str(&text).unwrap();
    let vmk = vault::unlock_with_passphrase(&env, pass).unwrap();
    let forged = to_compact(&vault::reseal_payload(&env, &vmk, plain.as_bytes()).unwrap());
    s.answer_get(move || SyncGet::Vault { envelope: forged.clone(), rev });
}

#[test]
fn an_authentic_but_invalid_payload_is_bad_payload_with_nothing_applied_or_pushed() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    forge(&s, PASS, r#"{"schema":3,"settings":{},"updatedAt":9999999}"#);
    a.set_theme("amber");
    let puts = s.puts();
    a.mgr.sync_now();
    let st = a.mgr.state();
    assert_eq!((st.status, st.note, st.areas), (Status::Error, Some(Note::BadPayload), None));
    assert_eq!(s.puts(), puts);
    assert_eq!(a.theme(), "amber");
    let b = device(&s, &c, "graphite");
    assert!(!b.mgr.unlock(&key, Secret::Recovery));
    assert_eq!((b.status(), b.note()), (Status::Error, Some(Note::BadPayload)));
    assert_eq!(b.theme(), "graphite");
}

#[test]
fn no_state_carries_decrypted_text_and_every_note_renders() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    // Decrypts under our own key to text that is no JSON and carries a marker. serde's message
    // does not quote its input (V8's does); the note must be a code either way.
    let bad = "PLAINKEY42 trailing";
    forge(&s, PASS, bad);
    a.set_theme("amber");
    a.mgr.sync_now();
    let st = a.mgr.state();
    assert_eq!((st.status, st.note), (Status::Error, Some(Note::Internal)));
    let shown = format!("{st:?}");
    assert!(!shown.contains("PLAINKEY42") && !shown.contains("trailing"));
    for n in Note::ALL {
        assert_ne!(report::note_label(n.as_str()), n.as_str(), "{n:?} renders as a sentence");
    }
}

#[test]
fn the_retry_is_bounded() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    let (env, rev) = s.peek().unwrap();
    let e2 = env.clone();
    s.answer_get(move || SyncGet::Vault { envelope: env.clone(), rev });
    s.answer_put(move || SyncPut::Conflict { envelope: e2.clone(), rev });
    let (gets, puts) = (s.gets.load(Ordering::SeqCst), s.puts());
    a.set_theme("amber");
    a.mgr.sync_now();
    assert_eq!((a.status(), a.note()), (Status::Error, Some(Note::RetryExhausted)));
    assert_eq!(s.gets.load(Ordering::SeqCst) - gets, MAX_SYNC_ATTEMPTS);
    assert_eq!(s.puts() - puts, MAX_SYNC_ATTEMPTS);
}

#[test]
fn each_refused_put_maps_to_one_state_and_adopts_nothing() {
    for (answer, status, note) in [
        (SyncPut::Network, Status::Offline, None),
        (SyncPut::Unauthorized, Status::Error, Some(Note::Unauthorized)),
        (SyncPut::TooLarge, Status::Error, Some(Note::PayloadTooLarge)),
        (SyncPut::EmailUnconfirmed, Status::Error, Some(Note::EmailUnconfirmed)),
        (SyncPut::PremiumRequired, Status::Error, Some(Note::PremiumRequired)),
    ] {
        let (s, c) = (Arc::new(Server::default()), clock());
        let a = device(&s, &c, "ocean");
        setup(&a, PASS);
        let before = a.vaults.get(ACCOUNT);
        let a2 = answer.clone();
        s.answer_put(move || a2.clone());
        a.set_theme("amber");
        a.track();
        let puts = s.puts();
        a.mgr.sync_now();
        assert_eq!(s.puts(), puts + 1, "{answer:?} is not retried");
        let seen = a.emitted();
        assert_eq!(seen.len(), 1);
        assert_eq!((seen[0].status, seen[0].note, seen[0].areas.is_none()), (status, note, true));
        assert_eq!(a.vaults.get(ACCOUNT), before);
    }
}

#[test]
fn a_pull_that_fails_says_offline_once() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    a.track();
    let puts = s.puts();
    s.answer_get(|| SyncGet::Network);
    a.set_theme("amber");
    a.mgr.sync_now();
    let seen = a.emitted();
    assert_eq!(seen.len(), 1);
    assert_eq!((seen[0].status, seen[0].note), (Status::Offline, None));
    assert_eq!(s.puts(), puts);
    // An expired session reads the same way.
    s.answer_get(|| SyncGet::Unauthorized);
    a.mgr.sync_now();
    assert_eq!(a.status(), Status::Offline);
}

#[test]
fn the_first_upload_publishes_the_live_config() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    a.set_theme("amber");
    // The server lost the blob: the next round is a first upload again.
    *s.blob.lock().unwrap() = None;
    a.mgr.sync_now();
    assert_eq!(s.payload(PASS)["settings"]["theme"], "amber");
    assert_eq!(a.status(), Status::Synced);
}

#[test]
fn missing_folders_are_unavailable_unless_relinked_here() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let mut cfg = base_config("ocean");
    cfg["workspaces"] = json!([{"id": "w1", "name": "Alpha", "rootCwd": "/home/u/a"}]);
    cfg["favorites"] = json!([{"label": "Fav", "path": "/home/u/f"}, {"label": "/home/u/legacy", "path": "/home/u/legacy"}]);
    cfg["pathLinks"] =
        json!({"links": {"workspace:w1": "/here/a", "favorite:/home/u/f": "/here/f"}});
    let a = device_with(&s, &c, cfg, "A", Some(ACCOUNT));
    a.missing.lock().unwrap().push("/home/".into());
    setup(&a, PASS);
    a.mgr.sync_now();
    let st = a.mgr.state();
    assert_eq!(st.status, Status::Synced);
    // The re-linked ones are found where they live here; the legacy favorite shows its name.
    assert_eq!(st.unavailable, ["legacy"]);
    assert!(st.areas.unwrap()[Area::Workspaces as usize].issues.is_empty());
    a.edit(|c| {
        c.as_object_mut().unwrap().remove("pathLinks");
    });
    a.mgr.sync_now();
    assert_eq!(a.mgr.state().unavailable, ["Alpha", "Fav", "legacy"]);
}

// --- Unlock ---

#[test]
fn unlock_with_no_vault_anywhere_is_a_quiet_false_and_a_broken_blob_is_bad_payload() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let b = device(&s, &c, "graphite");
    b.track();
    assert!(!b.mgr.unlock(PASS, Secret::Passphrase));
    assert!(b.emitted().is_empty());
    s.answer_get(|| SyncGet::Vault { envelope: "not-json-at-all".into(), rev: 3 });
    assert!(!b.mgr.unlock(PASS, Secret::Passphrase));
    let seen = b.emitted();
    assert_eq!(
        (seen.len(), seen[0].status, seen[0].note),
        (1, Status::Error, Some(Note::BadPayload))
    );
    assert!(!format!("{seen:?}").contains("not-json"));
}

#[test]
fn a_first_unlock_reports_areas_and_a_known_vaults_unlock_writes_nothing() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    let b = device(&s, &c, "graphite");
    b.track();
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    let seen = b.emitted();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].areas.is_some() && seen[0].note.is_none());
    let r = b.reboot(ACCOUNT);
    assert_eq!(r.state().status, Status::Locked);
    b.track();
    let writes = b.writes.load(Ordering::SeqCst);
    assert!(r.unlock(PASS, Secret::Passphrase));
    assert_eq!(b.writes.load(Ordering::SeqCst), writes);
    let seen = b.emitted();
    assert_eq!((seen.len(), seen[0].status, seen[0].areas.is_none()), (1, Status::Synced, true));
}

#[test]
fn a_recovery_key_typed_loosely_still_opens() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock(&key.to_lowercase().replace('-', ""), Secret::Recovery));
}

#[test]
fn an_old_weak_vault_still_unlocks_locally_and_from_the_server() {
    // Minted the way a client before the passphrase rules did: straight through `vault::create`.
    let legacy = |pass: &str, cfg: &Value| {
        let p = payload::pick(cfg.as_object().unwrap(), 1_000, |_| None, |_| None);
        let (env, _) = vault::create(pass, "LEGACY-RECOVERY-KEY", to_compact(&p).as_bytes());
        (env, p)
    };
    for pass in ["p4ssw0rd", "password123"] {
        assert!(passphrase_error(pass).is_some(), "control: setup would refuse {pass}");
        let (s, c) = (Arc::new(Server::default()), clock());
        let a = device(&s, &c, "ocean");
        let (env, p) = legacy(pass, &base_config("ocean"));
        a.vaults
            .save(&VaultStore {
                account: ACCOUNT.into(),
                envelope: env,
                base: Zeroizing::new(to_compact(&p)),
                last_rev: 1,
                wrap_device: None,
                device: None,
            })
            .unwrap();
        let r = a.reboot(ACCOUNT);
        assert_eq!(r.state().status, Status::Locked);
        assert!(!r.unlock("definitely-wrong", Secret::Passphrase));
        assert!(r.unlock(pass, Secret::Passphrase));
    }
    let (s, c) = (Arc::new(Server::default()), clock());
    let (env, _) = legacy("password1", &base_config("graphite"));
    assert_eq!(s.put(0, &to_compact(&env)), SyncPut::Stored { rev: 1 });
    let b = device(&s, &c, "ocean");
    assert!(b.mgr.unlock("password1", Secret::Passphrase));
    assert_eq!(b.status(), Status::Synced);
}

// --- Reset (#605) and the vault that was reset away ---

#[test]
fn a_reset_mints_publishes_and_opens_only_with_the_new_secrets() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, "the-old-passphrase");
    let before = s.peek().unwrap().0;
    let key = a.mgr.reset_vault("pw", "brand-new-passphrase").unwrap().to_string();
    assert!(is_recovery_key(&key));
    assert_ne!(s.peek().unwrap().0, before);
    assert_eq!(s.rev(), 2, "the revision continues");
    assert_eq!(a.status(), Status::Synced);
    assert!(device(&s, &c, "graphite").mgr.unlock("brand-new-passphrase", Secret::Passphrase));
    assert!(device(&s, &c, "graphite").mgr.unlock(&key, Secret::Recovery));
    assert!(!device(&s, &c, "graphite").mgr.unlock("the-old-passphrase", Secret::Passphrase));
}

#[test]
fn a_refused_reset_changes_nothing() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, "the-old-passphrase");
    let before = s.peek();
    *a.auth.lock().unwrap() = Proof::BadCredentials;
    assert_eq!(
        a.mgr.reset_vault("wrong", "brand-new-passphrase").unwrap_err(),
        SetupError::BadCredentials
    );
    *a.auth.lock().unwrap() = Proof::TotpRequired;
    assert_eq!(
        a.mgr.reset_vault("pw", "brand-new-passphrase").unwrap_err(),
        SetupError::TotpRequired
    );
    assert_eq!(s.resets.load(Ordering::SeqCst), 0);
    assert_eq!(s.peek(), before);
    assert_eq!(a.status(), Status::Synced);
    // A weak passphrase is refused before even the password goes out.
    let calls = a.auth_calls.load(Ordering::SeqCst);
    assert_eq!(a.mgr.reset_vault("pw", "short").unwrap_err().as_str(), "passphrase-too-short");
    // So is the account password as the passphrase (#511): the server sees it at every login.
    let same = "brand-new-passphrase";
    assert_eq!(a.mgr.reset_vault(same, same).unwrap_err(), SetupError::PassphraseIsPassword);
    assert_eq!(a.auth_calls.load(Ordering::SeqCst), calls);
    // A push that fails leaves the old vault on the server and this device as it was.
    *a.auth.lock().unwrap() = Proof::Ok;
    for (answer, err) in [
        (SyncReset::Network, SetupError::Network),
        (SyncReset::TooLarge, SetupError::TooLarge),
        (SyncReset::EmailUnconfirmed, SetupError::EmailUnconfirmed),
        (SyncReset::PremiumRequired, SetupError::PremiumRequired),
    ] {
        *s.reset_result.lock().unwrap() = Some(answer);
        assert_eq!(a.mgr.reset_vault("pw", "brand-new-passphrase").unwrap_err(), err);
        assert_eq!(s.peek(), before);
        assert_eq!(a.status(), Status::Synced);
    }
}

#[test]
fn a_reset_works_from_a_locked_vault_and_carries_this_devices_config() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, "the-old-passphrase");
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock("the-old-passphrase", Secret::Passphrase));
    let r = b.reboot(ACCOUNT);
    assert_eq!(r.state().status, Status::Locked);
    b.set_theme("amber");
    r.reset_vault("pw", "brand-new-passphrase").unwrap();
    assert_eq!(r.state().status, Status::Synced);
    let d = device(&s, &c, "ocean");
    assert!(d.mgr.unlock("brand-new-passphrase", Secret::Passphrase));
    assert_eq!(d.theme(), "amber");
}

#[test]
fn a_reset_on_a_trusted_device_keeps_it_trusted_on_the_new_key() {
    // The old wrap would boot into a key that opens nothing.
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, "the-old-passphrase");
    a.mgr.trust_device().unwrap();
    a.mgr.reset_vault("pw", "brand-new-passphrase").unwrap();
    assert!(a.mgr.state().trusted);
    let r = a.reboot(ACCOUNT);
    assert_eq!(r.state().status, Status::Synced);
    r.sync_now();
    assert_eq!((r.state().status, r.state().note), (Status::Synced, None));
}

#[test]
fn a_vault_reset_elsewhere_locks_this_device_and_a_racing_push_never_resurrects_it() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = Arc::new(device(&s, &c, "ocean"));
    setup(&a, "the-old-passphrase");
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock("the-old-passphrase", Secret::Passphrase));
    b.mgr.sync_now();
    assert_eq!((b.status(), b.note()), (Status::Synced, None), "control: same salts sync");
    a.mgr.reset_vault("pw", "brand-new-passphrase").unwrap();
    b.mgr.sync_now();
    assert_eq!((b.status(), b.note()), (Status::Locked, Some(Note::VaultReset)));
    assert_eq!(b.emitted().last().unwrap().note, Some(Note::VaultReset));

    // The race: the reset lands between B's pull and B's push.
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = Arc::new(device(&s, &c, "ocean"));
    setup(&a, "the-old-passphrase");
    let b = device(&s, &c, "ocean");
    assert!(b.mgr.unlock("the-old-passphrase", Secret::Passphrase));
    assert_eq!(s.rev(), 1);
    b.set_theme("amber");
    let a2 = Arc::clone(&a);
    s.on_put(move || {
        a2.mgr.reset_vault("pw", "brand-new-passphrase").unwrap();
    });
    b.mgr.sync_now();
    assert_eq!((b.status(), b.note()), (Status::Locked, Some(Note::VaultReset)));
    assert!(device(&s, &c, "graphite").mgr.unlock("brand-new-passphrase", Secret::Passphrase));
}

#[test]
fn an_untrusted_device_unlocks_with_the_new_passphrase_after_a_reset_and_keeps_its_entries() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, "the-old-passphrase");
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock("the-old-passphrase", Secret::Passphrase));
    b.add_ssh("only-on-b");
    b.mgr.sync_now();
    let r = b.reboot(ACCOUNT);
    assert_eq!(r.state().status, Status::Locked);
    a.mgr.reset_vault("account-password", "brand-new-passphrase").unwrap();
    assert!(r.unlock("brand-new-passphrase", Secret::Passphrase));
    assert_eq!(r.state().status, Status::Synced);
    r.sync_now();
    assert!(b.ssh_ids().contains(&"only-on-b".to_string()));
    assert!(s.payload("brand-new-passphrase").to_string().contains("only-on-b"));
}

#[test]
fn an_adopted_new_vault_gets_this_devices_trust_never_the_dead_one() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, "the-old-passphrase");
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock("the-old-passphrase", Secret::Passphrase));
    b.mgr.trust_device().unwrap();
    a.mgr.reset_vault("account-password", "brand-new-passphrase").unwrap();
    assert!(b.mgr.unlock("brand-new-passphrase", Secret::Passphrase));
    assert!(b.mgr.state().trusted);
    let r = b.reboot(ACCOUNT);
    assert_eq!(r.state().status, Status::Synced);
    r.sync_now();
    assert_eq!((r.state().status, r.state().note), (Status::Synced, None));
}

#[test]
fn a_failed_unlock_on_a_locked_device_touches_nothing() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, "the-old-passphrase");
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock("the-old-passphrase", Secret::Passphrase));
    let r = b.reboot(ACCOUNT);
    let before = b.vaults.get(ACCOUNT);
    b.track();
    // Same vault on the server: the secret really is wrong.
    assert!(!r.unlock("not-the-passphrase", Secret::Passphrase));
    // Offline: still a failed unlock, not "offline" (that would hide the Unlock button).
    s.answer_get(|| SyncGet::Network);
    assert!(!r.unlock("brand-new-passphrase", Secret::Passphrase));
    // A re-pull that is no envelope.
    s.answer_get(|| SyncGet::Vault { envelope: "{broken".into(), rev: 7 });
    assert!(!r.unlock("not-the-passphrase", Secret::Passphrase));
    assert!(b.emitted().is_empty());
    assert_eq!(r.state().status, Status::Locked);
    assert_eq!(b.vaults.get(ACCOUNT), before);
    *s.get_override.lock().unwrap() = None;
    // A foreign vault this secret does not open either.
    a.mgr.reset_vault("pw", "brand-new-passphrase").unwrap();
    assert!(!r.unlock("neither-passphrase", Secret::Passphrase));
    assert!(b.emitted().is_empty());
    assert_eq!(b.vaults.get(ACCOUNT), before);
    assert!(r.unlock("brand-new-passphrase", Secret::Passphrase), "control");
}

#[test]
fn a_wrong_secret_against_a_fresh_envelope_is_not_pulled_again() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, "the-old-passphrase");
    let b = device(&s, &c, "graphite");
    let gets = s.gets.load(Ordering::SeqCst);
    assert!(!b.mgr.unlock("not-the-passphrase", Secret::Passphrase));
    assert_eq!(s.gets.load(Ordering::SeqCst) - gets, 1);
}

// --- Secrets this device cannot read (#770) ---

#[test]
fn a_keystore_less_device_neither_strips_the_vaults_secrets_nor_churns() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&s, &c, with_secrets("A"), "A", Some("u@x"));
    setup(&a, "passphrase-1234");
    let b = device_with(&s, &c, with_secrets("A"), "B", Some("u@x"));
    b.secrets.available.store(false, Ordering::SeqCst);
    assert!(b.mgr.unlock("passphrase-1234", Secret::Passphrase));
    let areas = b.mgr.state().areas.unwrap();
    for area in [Area::SshProfiles, Area::ClaudeAccounts] {
        assert!(areas[area as usize].issues.iter().all(|i| i.code != report::IssueCode::Conflict));
        assert_eq!(areas[area as usize].count, 1);
    }
    b.mgr.sync_now();
    let after = s.payload("passphrase-1234").to_string();
    assert!(after.contains("PLAINTEXT-APIKEY") && after.contains("PLAINTEXT-SSHPW"));
    let rev = s.rev();
    b.mgr.sync_now();
    b.mgr.sync_now();
    assert_eq!(s.rev(), rev);
    assert_eq!(b.status(), Status::Synced);
}

#[test]
fn a_keystore_less_device_takes_a_peers_edit_to_a_secret_bearing_entry() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&s, &c, with_secrets("A"), "A", Some("u@x"));
    setup(&a, "passphrase-1234");
    let b = device_with(&s, &c, with_secrets("A"), "B", Some("u@x"));
    b.secrets.available.store(false, Ordering::SeqCst);
    assert!(b.mgr.unlock("passphrase-1234", Secret::Passphrase));
    b.mgr.sync_now();
    a.edit(|cfg| cfg["sshProfiles"][0]["host"] = "edited-by-a".into());
    a.mgr.sync_now();
    b.mgr.sync_now();
    let after = s.payload("passphrase-1234").to_string();
    assert!(after.contains("edited-by-a") && after.contains("PLAINTEXT-SSHPW"));
    assert_eq!(Value::Object(b.config())["sshProfiles"][0]["host"], "edited-by-a");
    assert!(b.mgr.state().conflicts.is_empty());
}

#[test]
fn a_secret_the_user_removed_still_goes_out_as_removed() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&s, &c, with_secrets("A"), "A", Some("u@x"));
    setup(&a, "passphrase-1234");
    let mut bare = base_config("ocean");
    bare["claudeAccounts"] = json!([{"id": "acc1", "name": "Work", "kind": "api-key"}]);
    bare["sshProfiles"] = json!([{"id": "ssh1", "name": "box", "host": "h"}]);
    let d = device_with(&s, &c, bare, "C", Some("u@x"));
    assert!(d.mgr.unlock("passphrase-1234", Secret::Passphrase));
    d.mgr.sync_now();
    let after = s.payload("passphrase-1234").to_string();
    assert!(!after.contains("PLAINTEXT"));
    assert!(after.contains("acc1"));
}

/// The remote's stamp is capped at this device's pick, whatever the time has moved on to since.
#[test]
fn a_clock_in_the_future_does_not_win_a_clash() {
    let s = Arc::new(Server::default());
    let a = device(&s, &Arc::new(AtomicU64::new(1 << 40)), "ocean");
    setup(&a, PASS);
    let b = device(&s, &clock(), "ocean");
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    a.set_theme("amber");
    a.mgr.sync_now();
    b.set_theme("nord");
    b.mgr.sync_now();
    assert_eq!(b.theme(), "nord");
}

#[test]
fn a_keystore_less_device_that_pushes_says_no_keystore() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&s, &c, base_config("ocean"), "A", Some("u@x"));
    setup(&a, "passphrase-1234");
    let b = device_with(&s, &c, base_config("ocean"), "B", Some("u@x"));
    b.secrets.available.store(false, Ordering::SeqCst);
    assert!(b.mgr.unlock("passphrase-1234", Secret::Passphrase));
    a.set_theme("amber");
    a.mgr.sync_now();
    b.set_font(19);
    let puts = s.puts();
    b.mgr.sync_now();
    assert_eq!(s.puts(), puts + 1);
    assert_eq!((b.status(), b.note()), (Status::Synced, Some(Note::NoKeystore)));
}

// --- A vault that does not go back to the copy this device last synced ---

/// Two devices of one vault, in step.
fn two_in_step(s: &Arc<Server>, c: &Arc<AtomicU64>) -> (Device, Device) {
    let a = device(s, c, "ocean");
    let key = setup(&a, PASS);
    let b = device(s, c, "ocean");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    b.mgr.sync_now();
    (a, b)
}

/// `payload` without the SSH profile `id`.
fn without_ssh(mut payload: Value, id: &str) -> Value {
    payload["sshProfiles"].as_array_mut().unwrap().retain(|p| p["id"] != id);
    payload
}

/// The server removed the vault, and the first device to sync again last did so before the others.
#[test]
fn a_vault_made_anew_by_a_device_behind_deletes_nothing_on_the_others() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_in_step(&s, &c);
    // `b` stays off from here.
    a.add_ssh("w");
    a.mgr.sync_now();
    assert_eq!(a.status(), Status::Synced);
    s.lose();
    b.mgr.sync_now();
    assert_eq!(b.status(), Status::Synced);
    a.mgr.sync_now();
    assert_eq!((a.status(), a.ssh_ids()), (Status::Synced, vec!["w".to_owned()]));
    b.mgr.sync_now();
    assert_eq!(b.ssh_ids(), ["w"], "and it goes on to the device behind");
    // From here a deletion is one again.
    b.edit(|c| c["sshProfiles"] = json!([]));
    b.mgr.sync_now();
    a.mgr.sync_now();
    assert!(a.ssh_ids().is_empty());
}

/// Settings have no list of their own to join, but a port forward is an entry and a setting the
/// device behind never had is no deletion.
#[test]
fn a_vault_made_anew_by_a_device_behind_takes_no_setting_away() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_in_step(&s, &c);
    a.edit(|c| {
        c["settings"]["portForwards"] = json!([{"id": "f1", "name": "Web"}]);
        c["settings"]["sounds"] = json!(false);
    });
    a.mgr.sync_now();
    s.lose();
    b.edit(|c| c["settings"]["portForwards"] = json!([{"id": "f2", "name": "Db"}]));
    b.set_font(20);
    b.mgr.sync_now();
    // Changed here and not synced yet.
    a.set_theme("amber");
    a.mgr.sync_now();
    let settings = a.config()["settings"].clone();
    let forwards = settings["portForwards"].as_array().unwrap();
    let mut ids: Vec<&str> = forwards.iter().map(|f| f["id"].as_str().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["f1", "f2"]);
    assert_eq!(settings["sounds"], json!(false));
    assert_eq!((settings["fontSize"].as_u64(), a.theme()), (Some(20), "amber".into()));
    assert_eq!((a.status(), a.mgr.state().conflicts), (Status::Synced, vec![]));
}

/// A settings file that fell back to defaults is nobody's word on an empty server either: what
/// the device last synced goes up, and comes back to it.
#[test]
fn a_reset_config_on_an_empty_server_deletes_nothing_on_the_others() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_in_step(&s, &c);
    a.add_ssh("w");
    a.set_theme("amber");
    a.mgr.sync_now();
    b.mgr.sync_now();
    assert_eq!(b.ssh_ids(), ["w"], "control: both have it");
    *b.cfg.lock().unwrap() = base_config("graphite").as_object().unwrap().clone();
    b.reset.pending.lock().unwrap().push(ACCOUNT.into());
    s.lose();
    b.mgr.sync_now();
    assert!(!b.reset.pending(ACCOUNT));
    assert_eq!((s.rev(), b.theme(), b.ssh_ids()), (1, "amber".into(), vec!["w".to_owned()]));
    a.mgr.sync_now();
    assert_eq!((a.theme(), a.ssh_ids()), ("amber".into(), vec!["w".to_owned()]));
}

/// The same with another device's vault there instead, made anew without what only this one had
/// synced: its settings file has lost that as well, its own copy of the vault has not.
#[test]
fn a_reset_config_brings_back_what_only_this_devices_copy_still_has() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_in_step(&s, &c);
    a.add_ssh("w");
    a.mgr.sync_now();
    s.lose();
    b.add_ssh("v");
    b.mgr.sync_now();
    *a.cfg.lock().unwrap() = base_config("graphite").as_object().unwrap().clone();
    a.reset.pending.lock().unwrap().push(ACCOUNT.into());
    a.mgr.sync_now();
    assert_eq!((a.status(), a.theme()), (Status::Synced, "ocean".to_owned()));
    b.mgr.sync_now();
    for d in [&a, &b] {
        assert_eq!(sorted(d.ssh_ids()), ["v", "w"]);
    }
    a.edit(|c| c["sshProfiles"] = json!([]));
    a.mgr.sync_now();
    b.mgr.sync_now();
    assert!(b.ssh_ids().is_empty(), "from here a deletion is one again");
}

/// The same where the other device's clock is far ahead: what it changed since is the newer one still.
#[test]
fn a_reset_config_takes_the_newer_edit_of_a_device_whose_clock_is_ahead() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let ahead = Arc::new(AtomicU64::new(1_000_000_000));
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    a.add_ssh("e");
    a.mgr.sync_now();
    let b = device(&s, &ahead, "ocean");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    b.set_font(20);
    b.mgr.sync_now();
    a.mgr.sync_now();
    s.lose();
    ahead.fetch_add(1_000, Ordering::SeqCst);
    b.edit(|c| c["sshProfiles"][0]["host"] = json!("new.example"));
    b.mgr.sync_now();
    *a.cfg.lock().unwrap() = base_config("graphite").as_object().unwrap().clone();
    a.reset.pending.lock().unwrap().push(ACCOUNT.into());
    a.mgr.sync_now();
    b.mgr.sync_now();
    for d in [&a, &b] {
        assert_eq!(d.cfg.lock().unwrap()["sshProfiles"][0]["host"], "new.example");
    }
}

/// The server went back to a backup from before `a`'s last push. `a` alone stops there; a push of
/// a device behind it onto that copy lifts the stop.
#[test]
fn a_push_onto_a_restored_backup_deletes_nothing_on_the_device_ahead() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_in_step(&s, &c);
    let backup = s.peek();
    a.add_ssh("w");
    a.mgr.sync_now();
    *s.blob.lock().unwrap() = backup;
    a.mgr.sync_now();
    assert_eq!(a.note(), Some(Note::Rollback), "control: the older copy alone is refused");
    // More pushes than `a` had made: the revision no longer tells.
    for size in 20..25 {
        b.set_font(size);
        b.mgr.sync_now();
    }
    a.mgr.sync_now();
    assert_eq!(a.ssh_ids(), ["w"]);
    b.mgr.sync_now();
    assert_eq!(b.ssh_ids(), ["w"]);
}

/// A device that had all of it makes the vault anew: what it deleted stays deleted.
#[test]
fn a_vault_made_anew_from_the_latest_copy_still_deletes() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_in_step(&s, &c);
    a.add_ssh("w");
    a.mgr.sync_now();
    b.mgr.sync_now();
    // `b` pushed as it took it.
    a.mgr.sync_now();
    s.lose();
    a.edit(|c| c["sshProfiles"] = json!([]));
    a.mgr.sync_now();
    b.mgr.sync_now();
    assert!(b.ssh_ids().is_empty());
}

/// A released app shares the vault: it passes the lineage on with its pushes, so its deletions
/// count, and loses it only where it makes the vault anew.
#[test]
fn an_older_app_syncs_on_and_what_it_makes_anew_deletes_nothing() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    a.add_ssh("v");
    a.add_ssh("w");
    a.mgr.sync_now();
    let (own, _) = s.peek().unwrap();
    s.older_app_stores(&c, &own, without_ssh(s.payload(PASS), "v"));
    a.mgr.sync_now();
    assert_eq!(a.ssh_ids(), ["w"], "its deletion counts");
    let behind = payload::known_only(s.payload(PASS));
    a.add_ssh("x");
    a.mgr.sync_now();
    s.lose();
    s.older_app_stores(&c, &own, behind);
    // It goes on pushing there, past the revision `a` knew.
    for _ in 0..5 {
        s.older_app_stores(&c, &own, s.payload(PASS));
    }
    a.mgr.sync_now();
    assert_eq!((a.status(), a.ssh_ids()), (Status::Synced, vec!["w".to_owned(), "x".to_owned()]));
}

/// A vault only older apps have pushed so far: a deletion is one, as before, and a vault whose
/// revision went back is another one all the same.
#[test]
fn a_vault_without_a_lineage_merges_as_before_until_its_revision_goes_back() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    let (own, _) = s.peek().unwrap();
    let first = payload::known_only(s.payload(PASS));
    let store = |ids: &[&str]| {
        let mut p = first.clone();
        p["sshProfiles"] = ids.iter().map(|id| json!({"id": id, "name": id})).collect();
        s.older_app_stores(&c, &own, p);
    };
    // `a` pushes, and so names the vault, where it takes something: the older app is the last to
    // store it, so that the copy `a` keeps has no name.
    let taken = |ids: &[&str]| {
        store(ids);
        a.mgr.sync_now();
        store(ids);
        a.mgr.sync_now();
        assert!(s.payload(PASS)[lineage::FIELD].is_null());
        a.ssh_ids()
    };
    assert_eq!(taken(&["v"]), ["v"]);
    let backup = s.peek();
    assert_eq!(taken(&["v", "w"]), ["v", "w"]);
    assert_eq!(taken(&["w"]), ["w"], "the deletion counts");
    let known = s.rev();
    // The backup, and pushes onto it up to the very revision `a` knows.
    *s.blob.lock().unwrap() = backup;
    while s.rev() < known {
        store(&["v"]);
    }
    a.mgr.sync_now();
    assert_eq!(a.ssh_ids(), ["w", "v"]);
    // Only the older app again, and then the server loses the vault.
    assert_eq!(taken(&["w", "v"]), ["w", "v"]);
    s.lose();
    store(&["v"]);
    a.mgr.sync_now();
    assert_eq!(a.ssh_ids(), ["w", "v"]);
}

/// The first push of an app that knows the lineage names a vault that has none: the others go on
/// merging against what they had.
#[test]
fn a_vault_that_gets_its_lineage_is_the_same_vault() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_in_step(&s, &c);
    a.add_ssh("v");
    a.mgr.sync_now();
    let (own, _) = s.peek().unwrap();
    s.older_app_stores(&c, &own, payload::known_only(s.payload(PASS)));
    a.mgr.sync_now();
    b.mgr.sync_now();
    assert_eq!(b.ssh_ids(), ["v"]);
    b.edit(|c| c["sshProfiles"] = json!([]));
    b.mgr.sync_now();
    a.mgr.sync_now();
    assert!(a.ssh_ids().is_empty(), "read as a vault made anew");
}

/// Without a keystore a device keeps no id over a restart, so to the vault it is another one at
/// each run. Its runs push each other out of the lineage, and that is no push the vault lost.
#[test]
fn what_a_device_without_a_keystore_changes_counts_after_any_number_of_runs() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    a.add_ssh("v");
    a.add_ssh("w");
    a.mgr.sync_now();
    let k = device(&s, &c, "ocean");
    k.secrets.available.store(false, Ordering::SeqCst);
    let run = || {
        let mgr = k.reboot(ACCOUNT);
        assert!(mgr.unlock(PASS, Secret::Passphrase));
        mgr
    };
    for size in 20..90 {
        let mgr = run();
        k.set_font(size);
        mgr.sync_now();
    }
    a.mgr.sync_now();
    assert_eq!((a.config()["settings"]["fontSize"].as_u64(), a.ssh_ids().len()), (Some(89), 2));
    let mgr = run();
    k.edit(|c| c["sshProfiles"] = json!([{"id": "w", "name": "renamed", "host": "h"}]));
    mgr.sync_now();
    a.mgr.sync_now();
    assert_eq!(a.ssh_ids(), ["w"], "the deletion counts");
    assert_eq!(a.config()["sshProfiles"][0]["name"], "renamed");
    assert_eq!((a.status(), a.mgr.state().conflicts), (Status::Synced, vec![]));
}

/// A port forward is an entry like any other there: one changed or deleted here and not synced
/// yet stays so, and one changed on both sides is a clash.
#[test]
fn a_forward_changed_here_stands_against_a_vault_made_anew() {
    let forward = |id: &str, port: u64| json!({"id": id, "name": id, "localPort": port});
    let set = |d: &Device, of: &[(&str, u64)]| {
        let of: Value = of.iter().map(|(id, port)| forward(id, *port)).collect();
        d.edit(|c| c["settings"]["portForwards"] = of);
    };
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    set(&a, &[("changed", 1), ("deleted", 1), ("both", 1), ("kept", 1)]);
    let key = setup(&a, PASS);
    let b = device(&s, &c, "ocean");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    b.mgr.sync_now();
    a.add_ssh("w");
    a.mgr.sync_now();
    s.lose();
    set(&b, &[("changed", 1), ("deleted", 1), ("both", 3), ("kept", 1), ("new", 1)]);
    b.mgr.sync_now();
    set(&a, &[("changed", 2), ("both", 2), ("kept", 1)]);
    a.mgr.sync_now();
    let expected =
        json!([forward("changed", 2), forward("both", 2), forward("kept", 1), forward("new", 1)]);
    assert_eq!(a.config()["settings"]["portForwards"], expected);
    let clash = Conflict {
        field: "portForwards".into(),
        id: Some("both".into()),
        kept_from: payload::Side::Mine,
    };
    assert_eq!((a.status(), a.mgr.state().conflicts), (Status::Conflict, vec![clash]));
    b.mgr.sync_now();
    assert_eq!(b.config()["settings"]["portForwards"], expected);
}

/// The server loses the vault while the app has not said that a config is saved, the push that
/// would bring this device's entries back fails, and the app ends: what it stored must not read
/// the new vault's gaps as deletions either.
#[test]
fn a_base_kept_for_an_unsaved_config_deletes_nothing_a_new_vault_lacks() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_in_step(&s, &c);
    a.mgr.trust_device().unwrap();
    a.add_ssh("w");
    a.mgr.sync_now();
    // `b` stays off from here. A write of `a`'s gets no answer.
    *a.held.lock().unwrap() = Some(Vec::new());
    a.set_font(20);
    a.mgr.sync_now();
    s.lose();
    b.mgr.sync_now();
    s.answer_put(|| SyncPut::Network);
    a.mgr.sync_now();
    assert_eq!((a.status(), a.ssh_ids()), (Status::Offline, vec!["w".to_owned()]));
    *s.put_override.lock().unwrap() = None;
    *a.held.lock().unwrap() = None;
    let restarted = a.reboot(ACCOUNT);
    restarted.sync_now();
    assert_eq!(a.ssh_ids(), ["w"]);
    b.mgr.sync_now();
    assert_eq!(b.ssh_ids(), ["w"]);
}

// --- A config that fell back to defaults (#1334) ---

#[test]
fn a_reset_config_is_no_list_of_deletions_and_the_next_round_merges_normally() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let mut cfg = base_config("ocean");
    cfg["workspaces"] = json!([{"id": "w1", "name": "Alpha", "rootCwd": "/a"}]);
    let a = device_with(&s, &c, cfg, "A", Some(ACCOUNT));
    setup(&a, PASS);
    a.mgr.trust_device().unwrap();
    // The file fell back to defaults on this device.
    *a.cfg.lock().unwrap() = base_config("graphite").as_object().unwrap().clone();
    a.reset.pending.lock().unwrap().push(ACCOUNT.into());
    a.mgr.sync_now();
    assert!(s.payload(PASS).to_string().contains("Alpha"), "nothing deleted fleet-wide");
    assert_eq!(a.theme(), "ocean", "settings from the vault");
    assert!(!a.reset.pending(ACCOUNT), "reconciled once the round landed");
    assert!(a.vaults.get(ACCOUNT).unwrap().base.contains("Alpha"), "a saved union's base stored");
    // Afterwards a deletion is a deletion again.
    a.edit(|c| c["workspaces"] = json!([]));
    a.mgr.sync_now();
    assert!(!s.payload(PASS).to_string().contains("Alpha"));
}

#[test]
fn a_reset_whose_union_was_never_saved_unions_again_after_a_restart() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let mut cfg = base_config("ocean");
    cfg["workspaces"] = json!([{"id": "w1", "name": "Alpha", "rootCwd": "/a"}]);
    let a = device_with(&s, &c, cfg, "A", Some(ACCOUNT));
    setup(&a, PASS);
    a.mgr.trust_device().unwrap();
    // The file fell back to defaults; the round pushes its union, and the app ends before it
    // saved that config.
    let defaults = base_config("graphite").as_object().unwrap().clone();
    *a.cfg.lock().unwrap() = defaults.clone();
    a.reset.pending.lock().unwrap().push(ACCOUNT.into());
    a.acks.store(false, Ordering::SeqCst);
    a.mgr.sync_now();
    assert!(s.payload(PASS).to_string().contains("Alpha"));
    assert_eq!(a.vaults.get(ACCOUNT).unwrap().base.as_str(), "null", "no base for the defaults");
    // The next start reads the defaults again.
    *a.cfg.lock().unwrap() = defaults;
    a.acks.store(true, Ordering::SeqCst);
    let restarted = a.reboot(ACCOUNT);
    restarted.sync_now();
    assert!(s.payload(PASS).to_string().contains("Alpha"), "deleted fleet-wide");
    assert_eq!(a.theme(), "ocean", "settings from the vault");
}

#[test]
fn a_reset_whose_store_write_failed_is_written_before_it_counts_as_reconciled() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let mut cfg = base_config("ocean");
    cfg["workspaces"] = json!([{"id": "w1", "name": "Alpha", "rootCwd": "/a"}]);
    let a = device_with(&s, &c, cfg, "A", Some(ACCOUNT));
    setup(&a, PASS);
    a.mgr.trust_device().unwrap();
    let defaults = base_config("graphite").as_object().unwrap().clone();
    *a.cfg.lock().unwrap() = defaults.clone();
    a.reset.pending.lock().unwrap().push(ACCOUNT.into());
    // The union lands on the server; neither its config nor the store reach the disk.
    a.acks.store(false, Ordering::SeqCst);
    a.vaults.fail.store(true, Ordering::SeqCst);
    a.mgr.sync_now();
    assert!(s.payload(PASS).to_string().contains("Alpha"));
    assert!(a.reset.pending(ACCOUNT), "not reconciled without its store");
    // Tried again: nothing left to merge or push, and the store is still written first.
    a.vaults.fail.store(false, Ordering::SeqCst);
    a.mgr.sync_now();
    assert!(!a.reset.pending(ACCOUNT));
    assert_eq!(a.vaults.get(ACCOUNT).unwrap().base.as_str(), "null", "the old base stayed");
    *a.cfg.lock().unwrap() = defaults;
    a.acks.store(true, Ordering::SeqCst);
    a.reboot(ACCOUNT).sync_now();
    assert!(s.payload(PASS).to_string().contains("Alpha"), "deleted fleet-wide");
}

/// A server that takes no push (Premium ended) must not keep the reset open: once this device has
/// the joined config, a deletion is one, whether the server still has the vault or not.
#[test]
fn a_reset_is_over_with_its_joined_config_even_where_no_push_lands() {
    for lost in [false, true] {
        let (s, c) = (Arc::new(Server::default()), clock());
        let a = device(&s, &c, "ocean");
        a.add_ssh("w");
        a.add_ssh("x");
        setup(&a, PASS);
        a.mgr.trust_device().unwrap();
        if lost {
            s.lose();
        }
        s.answer_put(|| SyncPut::PremiumRequired);
        *a.cfg.lock().unwrap() = base_config("graphite").as_object().unwrap().clone();
        a.reset.pending.lock().unwrap().push(ACCOUNT.into());
        a.add_ssh("mine");
        a.mgr.sync_now();
        assert_eq!(a.note(), Some(Note::PremiumRequired));
        assert_eq!(sorted(a.ssh_ids()), ["mine", "w", "x"], "joined, lost: {lost}");
        a.edit(|c| c["sshProfiles"].as_array_mut().unwrap().retain(|p| p["id"] != "w"));
        a.mgr.sync_now();
        a.reboot(ACCOUNT).sync_now();
        assert_eq!(sorted(a.ssh_ids()), ["mine", "x"], "deleted, lost: {lost}");
        *s.put_override.lock().unwrap() = None;
        a.mgr.sync_now();
        assert_eq!(sorted(ids(&s.payload(PASS), "sshProfiles")), ["mine", "x"], "lost: {lost}");
    }
}

/// The same, the app ending before it saved the joined config: the next start joins again.
#[test]
fn a_reset_whose_push_was_refused_joins_again_where_its_config_was_never_saved() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    a.add_ssh("w");
    setup(&a, PASS);
    a.mgr.trust_device().unwrap();
    s.answer_put(|| SyncPut::PremiumRequired);
    let defaults = base_config("graphite").as_object().unwrap().clone();
    *a.cfg.lock().unwrap() = defaults.clone();
    a.reset.pending.lock().unwrap().push(ACCOUNT.into());
    a.acks.store(false, Ordering::SeqCst);
    a.mgr.sync_now();
    assert_eq!(a.ssh_ids(), ["w"]);
    *a.cfg.lock().unwrap() = defaults;
    a.acks.store(true, Ordering::SeqCst);
    *s.put_override.lock().unwrap() = None;
    a.reboot(ACCOUNT).sync_now();
    assert_eq!((a.ssh_ids(), a.theme()), (vec!["w".to_owned()], "ocean".to_owned()));
}

// --- The real file store ---

#[test]
fn the_file_vaults_keep_a_trusted_vault_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(SafeStorage::with_random_key());
    let (s, c) = (Arc::new(Server::default()), clock());
    let mut a = device(&s, &c, "ocean");
    a.deps.vaults =
        Arc::new(FileVaults { data_dir: dir.path().into(), storage: Arc::clone(&storage) });
    a.mgr = Arc::new(SyncManager::new(a.deps.clone()));
    a.mgr.set_account(Some(ACCOUNT));
    setup(&a, PASS);
    a.mgr.trust_device().unwrap();
    let path = store::store_path(dir.path(), ACCOUNT);
    assert!(path.exists());
    assert!(!std::fs::read_to_string(&path).unwrap().contains("ocean"), "sealed on disk");
    assert_eq!(a.reboot(ACCOUNT).state().status, Status::Synced);
    a.mgr.disable();
    assert!(!path.exists());
}

// --- Found by the review: what the threads add ---

/// `read_config` runs `hook` (once) before reading; `d.mgr` is rebuilt over it.
fn hooked_reads(d: &mut Device) -> Arc<Mutex<Option<Hook>>> {
    let hook: Arc<Mutex<Option<Hook>>> = Arc::default();
    let (read, h) = (d.deps.read_config.clone(), Arc::clone(&hook));
    d.deps.read_config = Arc::new(move || {
        let f = h.lock().unwrap().take();
        if let Some(f) = f {
            f();
        }
        read()
    });
    d.mgr = Arc::new(SyncManager::new(d.deps.clone()));
    d.mgr.set_account(Some(ACCOUNT));
    hook
}

const RACE_WAIT: Duration = Duration::from_secs(2);

#[test]
fn a_round_asked_for_during_a_first_unlock_deletes_nothing_fleet_wide() {
    // The round waits for the unlock. Without that it merged the vault against the config
    // before the union and pushed every vault-only entry as deleted.
    let (s, c) = (Arc::new(Server::default()), clock());
    let mut ca = base_config("ocean");
    ca["workspaces"] = json!([{"id": "wa", "name": "A-ws", "rootCwd": "/a"}]);
    let a = device_with(&s, &c, ca, "A", Some(ACCOUNT));
    setup(&a, PASS);
    let mut b = device_with(&s, &c, base_config("graphite"), "B", Some(ACCOUNT));
    let hook = hooked_reads(&mut b);
    let (m, round): (_, Arc<Mutex<Option<std::thread::JoinHandle<()>>>>) =
        (Arc::clone(&b.mgr), Arc::default());
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let r2 = Arc::clone(&round);
    *hook.lock().unwrap() = Some(Box::new(move || {
        *r2.lock().unwrap() = Some(std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            m.sync_now();
        }));
        // Give the round every chance to run inside the unlock.
        let _ = started_rx.recv_timeout(RACE_WAIT);
        std::thread::sleep(Duration::from_millis(200));
    }));
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    round.lock().unwrap().take().unwrap().join().unwrap();
    assert!(s.payload(PASS).to_string().contains("A-ws"), "the vault lost A's workspace");
}

#[test]
fn an_edit_made_while_a_round_merges_is_neither_replaced_nor_left_unpushed() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let mut b = device(&s, &c, "ocean");
    let hook = hooked_reads(&mut b);
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    a.set_font(20);
    a.mgr.sync_now();
    // The round reads the config for its merge, then again before it applies: the user's edit
    // lands in between.
    let (h, cfg) = (Arc::clone(&hook), Arc::clone(&b.cfg));
    *hook.lock().unwrap() = Some(Box::new(move || {
        *h.lock().unwrap() = Some(Box::new(move || {
            cfg.lock().unwrap()["settings"]["theme"] = "amber".into();
        }));
    }));
    b.mgr.sync_now();
    assert_eq!(b.theme(), "amber", "the merge replaced the edit");
    assert_eq!(b.config()["settings"]["fontSize"], 20, "the remote change applies");
    assert!(s.payload(PASS).to_string().contains("amber"), "the edit was not pushed");
}

/// #896: a first unlock probes the synced folders (a dead mapped drive blocks each probe for
/// seconds) without the manager's lock, so a sign-out meanwhile does not wait for them.
#[test]
fn a_sign_out_does_not_wait_for_a_first_unlocks_folder_probes() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let mut ca = base_config("ocean");
    ca["workspaces"] = json!([{"id": "wa", "name": "A-ws", "rootCwd": "/a"}]);
    let a = device_with(&s, &c, ca, "A", Some(ACCOUNT));
    let key = setup(&a, PASS);
    let mut b = device(&s, &c, "graphite");
    // The first probe says it started, then holds until the sign-out is through (or a watchdog
    // longer than the test's own wait runs out, so the sign-out cannot get through on its own).
    let (probing_tx, probing_rx) = std::sync::mpsc::channel::<()>();
    let (out_tx, out_rx) = std::sync::mpsc::channel::<()>();
    let (probing_tx, out_rx) = (Mutex::new(Some(probing_tx)), Mutex::new(out_rx));
    b.deps.exists_path = Arc::new(move |_: &str| {
        if let Some(tx) = probing_tx.lock().unwrap().take() {
            let _ = tx.send(());
            let _ = out_rx.lock().unwrap().recv_timeout(RACE_WAIT * 3);
        }
        true
    });
    b.mgr = Arc::new(SyncManager::new(b.deps.clone()));
    b.mgr.set_account(Some(ACCOUNT));
    let m = Arc::clone(&b.mgr);
    let unlock = std::thread::spawn(move || m.unlock(&key, Secret::Recovery));
    // Only a guard against a hang: the unlock's scrypt may be slow on a busy runner.
    probing_rx.recv_timeout(Duration::from_secs(60)).expect("the first unlock probes a folder");
    let (m, (done_tx, done_rx)) = (Arc::clone(&b.mgr), std::sync::mpsc::channel::<()>());
    let out = std::thread::spawn(move || {
        m.set_account(None);
        let _ = done_tx.send(());
    });
    let signed_out = done_rx.recv_timeout(RACE_WAIT).is_ok();
    let _ = out_tx.send(());
    out.join().unwrap();
    unlock.join().unwrap();
    assert!(signed_out, "the sign-out waited for the folder probes");
}

#[test]
fn an_unlock_never_adopts_a_vault_replaced_while_it_ran() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, "the-old-passphrase");
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock("the-old-passphrase", Secret::Passphrase));
    let r = b.reboot(ACCOUNT);
    a.mgr.reset_vault("pw", "passphrase-two-xx").unwrap();
    // B unlocks with the new passphrase (the #771 re-pull) while its own reset is asked for.
    let (r2, reset): (_, Arc<Mutex<Option<std::thread::JoinHandle<()>>>>) =
        (Arc::clone(&r), Arc::default());
    let h2 = Arc::clone(&reset);
    s.on_get(move || {
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        *h2.lock().unwrap() = Some(std::thread::spawn(move || {
            r2.reset_vault("pw", "passphrase-three").unwrap();
            let _ = done_tx.send(());
        }));
        let _ = done_rx.recv_timeout(RACE_WAIT);
    });
    assert!(r.unlock("passphrase-two-xx", Secret::Passphrase));
    reset.lock().unwrap().take().unwrap().join().unwrap();
    r.sync_now();
    assert_eq!(
        (r.state().status, r.state().note),
        (Status::Synced, None),
        "the reset this device made stands"
    );
    assert!(device(&s, &c, "graphite").mgr.unlock("passphrase-three", Secret::Passphrase));
}

#[test]
fn a_switch_mid_push_adopts_nothing_for_the_new_account() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = Arc::new(device_with(&s, &c, base_config("ocean"), "A", Some("a@x.de")));
    setup(&a, PASS);
    a.set_font(20);
    let a2 = Arc::clone(&a);
    s.on_put(move || a2.mgr.set_account(Some("b@x.de")));
    a.mgr.sync_now();
    assert_eq!(a.status(), Status::Off);
    assert!(!a.vaults.has("b@x.de"));
    assert_ne!(a.mgr.setup("passphrase-b-vault").unwrap_err(), SetupError::AlreadySetup);
}

#[test]
fn a_switch_while_a_round_merges_writes_and_pushes_nothing() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    let mut b = device_with(&s, &c, base_config("graphite"), "B", Some(ACCOUNT));
    let hook = hooked_reads(&mut b);
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    a.set_theme("amber");
    a.mgr.sync_now();
    let (writes, puts) = (b.writes.load(Ordering::SeqCst), s.puts());
    // The round's first read of the config comes after its pull, before its write.
    let m = Arc::clone(&b.mgr);
    *hook.lock().unwrap() = Some(Box::new(move || m.set_account(Some("b@x.de"))));
    b.mgr.sync_now();
    assert_eq!(b.writes.load(Ordering::SeqCst), writes, "the old account's config was written");
    assert_eq!(b.theme(), "ocean");
    assert_eq!(s.puts(), puts, "pushed after the account changed");
}

/// The wraps sit outside the payload's seal: a server that swaps them under the same salts gets
/// this device's back, and they never reach its store.
#[test]
fn wraps_swapped_under_the_same_salts_are_neither_stored_nor_pushed() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let (text, rev) = s.peek().unwrap();
    let mut env: Value = serde_json::from_str(&text).unwrap();
    let (pass, recovery) = (env["wrapPass"].clone(), env["wrapRecovery"].clone());
    env["wrapPass"] = recovery;
    env["wrapRecovery"] = pass;
    *s.blob.lock().unwrap() = Some((to_compact(&env), rev));
    a.set_theme("amber");
    a.mgr.sync_now();
    assert_eq!(a.status(), Status::Synced);
    assert_eq!(s.rev(), rev + 1, "the round pushed");
    // `payload` opens the server's vault with the passphrase: its wraps are the true ones again.
    assert_eq!(s.payload(PASS)["settings"]["theme"], "amber");
    let stored = a.vaults.get(ACCOUNT).unwrap().envelope;
    assert!(vault::unlock_with_passphrase(&stored, PASS).is_ok());
    assert!(vault::unlock_with_recovery(&stored, &key).is_ok());
}

#[test]
fn an_idle_round_on_a_newer_revision_stores_it() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let b = device(&s, &c, "ocean");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    // Both make the same edit; A's push moves the revision, B then has nothing to push.
    a.set_theme("amber");
    b.set_theme("amber");
    a.mgr.sync_now();
    let (rev, puts) = (s.rev(), s.puts());
    b.mgr.sync_now();
    assert_eq!(s.puts(), puts, "idle");
    assert_eq!(b.vaults.get(ACCOUNT).unwrap().last_rev, rev);
}

#[test]
fn a_second_setup_that_lands_meanwhile_keeps_the_first_vault() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = Arc::new(device(&s, &c, "ocean"));
    let a2 = Arc::clone(&a);
    let other: Arc<Mutex<Option<Result<String, SetupError>>>> = Arc::default();
    let o2 = Arc::clone(&other);
    // A double click: the second setup runs to the end inside the first one's pull.
    s.on_get(move || {
        *o2.lock().unwrap() = Some(a2.mgr.setup("second-passphrase").map(|k| k.to_string()))
    });
    assert_eq!(a.mgr.setup("first-passphrase").unwrap_err(), SetupError::AlreadySetup);
    let key = other.lock().unwrap().take().unwrap().unwrap();
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock(&key, Secret::Recovery), "the key handed out opens the server's vault");
}

#[test]
fn two_devices_that_each_added_something_settle_instead_of_pushing_their_order_for_ever() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let mut ca = base_config("ocean");
    ca["workspaces"] = json!([{"id": "wa", "name": "A-ws", "rootCwd": "/a"}]);
    let a = device_with(&s, &c, ca, "A", Some(ACCOUNT));
    setup(&a, PASS);
    let mut cb = base_config("graphite");
    cb["workspaces"] = json!([{"id": "wb", "name": "B-ws", "rootCwd": "/b"}]);
    let b = device_with(&s, &c, cb, "B", Some(ACCOUNT));
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    // Settings each device came to know in another order, too.
    a.edit(|c| c["settings"]["onlyA"] = 1.into());
    b.edit(|c| c["settings"]["onlyB"] = 2.into());
    for _ in 0..2 {
        b.mgr.sync_now();
        a.mgr.sync_now();
    }
    let ids = |d: &Device| -> Vec<String> {
        payload::list(&Value::Object(d.config()), "workspaces")
            .iter()
            .map(|w| w["id"].as_str().unwrap().into())
            .collect()
    };
    // The point of the test: both hold the same, each in its own order.
    assert_eq!(
        (ids(&a), ids(&b)),
        (vec!["wa".to_string(), "wb".into()], vec!["wb".into(), "wa".into()])
    );
    let written = |d: &Device| d.writes.load(Ordering::SeqCst);
    let (puts, writes) = (s.puts(), (written(&a), written(&b)));
    for _ in 0..3 {
        b.mgr.sync_now();
        a.mgr.sync_now();
    }
    assert_eq!(s.puts(), puts, "two idle devices push nothing");
    assert_eq!((written(&a), written(&b)), writes, "nor rewrite a config");
    assert_eq!((a.status(), b.status()), (Status::Synced, Status::Synced));
    // Control: a real change still travels.
    a.set_theme("amber");
    a.mgr.sync_now();
    b.mgr.sync_now();
    assert_eq!(b.theme(), "amber");
}

#[test]
fn a_setup_whose_first_upload_is_refused_says_why_and_leaves_nothing() {
    for (answer, error) in [
        (SyncPut::TooLarge, SetupError::TooLarge),
        (SyncPut::Unauthorized, SetupError::Network),
        (SyncPut::EmailUnconfirmed, SetupError::EmailUnconfirmed),
        (SyncPut::PremiumRequired, SetupError::PremiumRequired),
    ] {
        let (s, c) = (Arc::new(Server::default()), clock());
        let a = device(&s, &c, "ocean");
        s.answer_put(move || answer.clone());
        assert_eq!(a.mgr.setup(PASS).err(), Some(error));
        assert_eq!(a.status(), Status::Off);
        assert!(!a.vaults.has(ACCOUNT), "its recovery key was never shown");
    }
}

#[test]
fn try_again_clears_what_a_failed_unlock_left_and_nothing_else() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let offer = |d: &Device| crate::copy::section(&d.mgr.state(), false, false).unlock;

    // With the vault open it is a round, and after a lost connection too.
    a.set_theme("amber");
    let puts = s.puts();
    a.mgr.try_again();
    assert_eq!(s.puts(), puts + 1);
    s.answer_get(|| SyncGet::Network);
    a.mgr.sync_now();
    assert_eq!(a.status(), Status::Offline);
    *s.get_override.lock().unwrap() = None;
    a.mgr.try_again();
    assert_eq!(a.status(), Status::Synced);

    // Offline: no Unlock on offer until the button, then it is back and works.
    let b = device(&s, &c, "graphite");
    s.answer_get(|| SyncGet::Network);
    assert!(!b.mgr.unlock(&key, Secret::Recovery));
    assert_eq!(b.status(), Status::Offline);
    assert!(!offer(&b));
    *s.get_override.lock().unwrap() = None;
    b.mgr.try_again();
    assert_eq!(b.status(), Status::Off);
    assert!(offer(&b));
    assert!(b.mgr.unlock(&key, Secret::Recovery));

    // A payload this version cannot read: a focus or a save leaves the reason standing, and the
    // button goes back to where this device was, with no store here and with one.
    forge(&s, PASS, r#"{"schema":3,"settings":{},"updatedAt":9999999}"#);
    let fresh = device(&s, &c, "graphite");
    assert!(!fresh.mgr.unlock(&key, Secret::Recovery));
    fresh.mgr.sync_now();
    fresh.mgr.sync_on_focus();
    assert_eq!((fresh.status(), fresh.note()), (Status::Error, Some(Note::BadPayload)));
    fresh.mgr.try_again();
    assert_eq!((fresh.status(), fresh.note()), (Status::Off, None));
    let SyncGet::Vault { envelope, .. } = s.get() else { panic!("the forged vault") };
    a.vaults.edit(ACCOUNT, |v| v.envelope = serde_json::from_str(&envelope).unwrap());
    let locked = a.reboot(ACCOUNT);
    assert!(!locked.unlock(PASS, Secret::Passphrase));
    assert_eq!(locked.state().note, Some(Note::BadPayload));
    locked.sync_now();
    assert_eq!(locked.state().note, Some(Note::BadPayload));
    locked.try_again();
    assert_eq!((locked.state().status, locked.state().note), (Status::Locked, None));

    // An unreadable store is no failed unlock: only a restart or Disable ends it.
    a.secrets.available.store(false, Ordering::SeqCst);
    let unreadable = a.reboot(ACCOUNT);
    unreadable.try_again();
    assert_eq!(unreadable.state().note, Some(Note::StoreUnreadable));
}

#[test]
fn a_device_locked_by_a_reset_stays_locked_through_an_offline_unlock() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, "the-old-passphrase");
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock("the-old-passphrase", Secret::Passphrase));
    a.mgr.reset_vault("pw", "brand-new-passphrase").unwrap();
    b.mgr.sync_now();
    assert_eq!((b.status(), b.note()), (Status::Locked, Some(Note::VaultReset)));
    s.answer_get(|| SyncGet::Network);
    assert!(!b.mgr.unlock("brand-new-passphrase", Secret::Passphrase));
    assert_eq!((b.status(), b.note()), (Status::Locked, Some(Note::VaultReset)));
    *s.get_override.lock().unwrap() = None;
    assert!(b.mgr.unlock("brand-new-passphrase", Secret::Passphrase));
}

#[test]
fn a_key_file_in_the_home_folder_is_looked_for_there() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let mut cfg = base_config("ocean");
    cfg["sshProfiles"] =
        json!([{"id": "s1", "name": "work", "host": "h", "identityFile": "~/.ssh/work"}]);
    let a = device_with(&s, &c, cfg, "A", Some(ACCOUNT));
    // The probe knows nothing spelled with a tilde: only the expanded path can pass.
    a.missing.lock().unwrap().push("~".into());
    setup(&a, PASS);
    assert_eq!(a.mgr.state().unavailable, Vec::<String>::new());
    // Control: gone from the home folder, it is reported.
    let home = trunkr_config::paths::home_dir().unwrap().to_string_lossy().into_owned();
    a.missing.lock().unwrap().push(home);
    a.mgr.sync_now();
    assert_eq!(a.mgr.state().unavailable, ["work"]);
    // A key file this device picked for it (#569) is looked for in its place.
    let own = if cfg!(windows) { r"C:\keys\work" } else { "/keys/work" };
    a.edit(|c| c["settings"]["sshKeyFiles"] = json!({"s1": own}));
    a.mgr.sync_now();
    assert_eq!(a.mgr.state().unavailable, Vec::<String>::new());
}

// --- Areas kept off on one device (#388) ---

fn sync_off(d: &Device, area: Area, off: bool) {
    let next = report::set_off(&d.config(), area, off);
    *d.cfg.lock().unwrap() = next;
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

#[test]
fn an_area_kept_off_neither_goes_out_nor_comes_in_and_the_vault_keeps_it() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    a.add_ssh("shared");
    a.mgr.sync_now();
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    b.mgr.sync_now();
    assert_eq!(b.ssh_ids(), ["shared"]);
    sync_off(&b, Area::SshProfiles, true);
    sync_off(&b, Area::Settings, true);
    b.add_ssh("b-only");
    b.set_theme("amber");
    a.add_ssh("a-new");
    a.set_theme("nord");
    a.mgr.sync_now();
    b.mgr.sync_now();
    a.mgr.sync_now();
    assert_eq!(b.ssh_ids(), ["shared", "b-only"]);
    assert_eq!(b.theme(), "amber");
    assert_eq!(a.ssh_ids(), ["shared", "a-new"]);
    assert_eq!(a.theme(), "nord");
    let vault = s.payload(PASS);
    let ids: Vec<&str> =
        payload::list(&vault, "sshProfiles").iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["shared", "a-new"]);
    assert_eq!(vault["settings"]["theme"], "nord");
    let areas = b.mgr.state().areas.unwrap();
    assert!(areas[Area::SshProfiles as usize].off && areas[Area::Settings as usize].off);
    assert!(!areas[Area::Workspaces as usize].off);
    // Idle with areas off: no push, no store rewrite.
    let (puts, saves) = (s.puts(), b.vaults.saves.load(Ordering::SeqCst));
    b.mgr.sync_now();
    b.mgr.sync_now();
    assert_eq!((s.puts(), b.vaults.saves.load(Ordering::SeqCst)), (puts, saves));
}

#[test]
fn a_new_vault_carries_no_list_kept_off_and_no_secret_of_one() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&s, &c, with_secrets("A"), "A", Some(ACCOUNT));
    sync_off(&a, Area::SshProfiles, true);
    sync_off(&a, Area::Settings, true);
    setup(&a, PASS);
    let vault = s.payload(PASS);
    assert_eq!(vault["sshProfiles"], json!([]));
    assert!(!vault.to_string().contains("PLAINTEXT-SSHPW"));
    assert_eq!(vault["claudeAccounts"][0]["apiKeyPlain"], "PLAINTEXT-APIKEY");
    // Settings hold no secret, and a device that unlocks a vault takes its settings.
    assert_eq!(vault["settings"]["theme"], "ocean");
    assert_eq!(a.ssh_ids(), ["ssh1"]);
}

#[test]
fn an_area_turned_back_on_merges_as_after_a_pause() {
    let (s, clk) = (Arc::new(Server::default()), clock());
    let (a, b, _c) = three_devices_with_a_profile(&s, &clk);
    a.mgr.sync_now();
    assert_eq!(a.ssh_ids(), ["w"]);
    sync_off(&b, Area::SshProfiles, true);
    b.mgr.sync_now();
    // Meanwhile `a` deletes `w` and adds `x`, and `b` adds `y`.
    a.edit(|c| c["sshProfiles"] = json!([]));
    a.add_ssh("x");
    a.mgr.sync_now();
    b.add_ssh("y");
    b.mgr.sync_now();
    assert_eq!(b.ssh_ids(), ["w", "y"]);
    sync_off(&b, Area::SshProfiles, false);
    b.mgr.sync_now();
    a.mgr.sync_now();
    // Both sides' changes count: `w` does not come back, `x` is not read as deleted.
    assert_eq!(sorted(b.ssh_ids()), ["x", "y"]);
    assert_eq!(sorted(a.ssh_ids()), ["x", "y"]);
    assert!(b.mgr.state().conflicts.is_empty());
}

#[test]
fn an_area_off_through_a_config_reset_reads_nothing_as_deleted_when_back_on() {
    let (s, clk) = (Arc::new(Server::default()), clock());
    let (_a, b, _c) = three_devices_with_a_profile(&s, &clk);
    // `b`'s config fell back to defaults, and SSH profiles went off before it synced.
    b.edit(|c| c["sshProfiles"] = json!([]));
    b.reset.pending.lock().unwrap().push(ACCOUNT.into());
    sync_off(&b, Area::SshProfiles, true);
    b.mgr.sync_now();
    assert!(!b.reset.pending(ACCOUNT));
    sync_off(&b, Area::SshProfiles, false);
    b.mgr.sync_now();
    assert_eq!(b.ssh_ids(), ["w"]);
    assert_eq!(s.payload(PASS)["sshProfiles"][0]["id"], "w");
}

#[test]
fn an_area_switched_during_a_round_starts_it_over() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let mut b = device(&s, &c, "graphite");
    let hook = hooked_reads(&mut b);
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    sync_off(&b, Area::Settings, true);
    b.mgr.sync_now();
    b.set_theme("amber");
    b.add_ssh("s1");
    // Settings go back on after the round read the config, before it writes one.
    let (cfg, again) = (Arc::clone(&b.cfg), Arc::clone(&hook));
    *hook.lock().unwrap() = Some(Box::new(move || {
        *again.lock().unwrap() = Some(Box::new(move || {
            let on = report::set_off(&cfg.lock().unwrap().clone(), Area::Settings, false);
            *cfg.lock().unwrap() = on;
        }));
    }));
    b.mgr.sync_now();
    // Merged with settings on: the edit made while they were off goes out.
    assert_eq!(b.theme(), "amber");
    assert_eq!(s.payload(PASS)["settings"]["theme"], "amber");
    assert_eq!(b.ssh_ids(), ["s1"]);
}

#[test]
fn an_area_kept_off_through_a_first_unlock_reads_nothing_as_deleted_when_back_on() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    a.add_ssh("sa");
    setup(&a, PASS);
    let b = device(&s, &c, "ocean");
    b.add_ssh("sb");
    sync_off(&b, Area::SshProfiles, true);
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    assert_eq!(b.ssh_ids(), ["sb"], "kept off");
    sync_off(&b, Area::SshProfiles, false);
    b.mgr.sync_now();
    a.mgr.sync_now();
    for d in [&a, &b] {
        assert_eq!(sorted(d.ssh_ids()), ["sa", "sb"]);
    }
    assert_eq!(payload::list(&s.payload(PASS), "sshProfiles").len(), 2);
}

fn forward_ids(d: &Device) -> Vec<String> {
    let config = Value::Object(d.config());
    let forwards = payload::list(&config["settings"], "portForwards");
    forwards.iter().map(|f| f["id"].as_str().unwrap().into()).collect()
}

#[test]
fn settings_kept_off_through_a_first_unlock_come_back_as_the_vaults_with_every_forward() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    a.edit(|v| v["settings"]["portForwards"] = json!([{"id": "fa", "name": "a"}]));
    setup(&a, PASS);
    let b = device(&s, &c, "graphite");
    b.edit(|v| v["settings"]["portForwards"] = json!([{"id": "fb", "name": "b"}]));
    sync_off(&b, Area::Settings, true);
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    assert_eq!(b.theme(), "graphite", "kept off");
    sync_off(&b, Area::Settings, false);
    b.mgr.sync_now();
    a.mgr.sync_now();
    // No ancestor for these settings: the vault's, `b`'s forwards joined in, not `b`'s over all.
    assert!(b.mgr.state().conflicts.is_empty(), "{:?}", b.mgr.state().conflicts);
    for d in [&a, &b] {
        assert_eq!(d.theme(), "ocean");
        assert_eq!(forward_ids(d), ["fa", "fb"]);
    }
}

#[test]
fn with_claude_logins_off_no_session_goes_out_and_none_is_seeded() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    a.add_login("L1", Some("SESSION-A"));
    sync_off(&a, Area::ClaudeSessions, true);
    setup(&a, PASS);
    assert!(s.payload(PASS).get("claudeSessions").is_none(), "a new vault carried it");
    sync_off(&a, Area::ClaudeSessions, false);
    a.mgr.sync_now();
    assert_eq!(s.payload(PASS)["claudeSessions"], json!({"L1": "SESSION-A"}));
    let b = device(&s, &c, "graphite");
    b.add_login("L2", Some("SESSION-B"));
    sync_off(&b, Area::ClaudeSessions, true);
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    b.mgr.sync_now();
    assert_eq!(b.session("L1"), None, "seeded while off");
    let vault = s.payload(PASS);
    assert_eq!(vault["claudeSessions"], json!({"L1": "SESSION-A"}));
    // The account itself syncs; its login does not.
    assert!(payload::list(&vault, "claudeAccounts").iter().any(|x| x["id"] == "L2"));
}

/// #395: Claude logins sit under Claude accounts, so with those off no login is seeded here, not
/// even one of this device's own accounts; switched back on, they come in.
#[test]
fn with_claude_accounts_off_no_login_is_seeded() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    a.add_login("L1", Some("SESSION-A1"));
    a.add_login("L2", Some("SESSION-A2"));
    setup(&a, PASS);
    let b = device(&s, &c, "graphite");
    b.add_login("L1", None);
    sync_off(&b, Area::ClaudeAccounts, true);
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    assert_eq!(b.session("L1"), None, "its own login, while accounts are off");
    assert_eq!(b.session("L2"), None, "a token for an account this device does not have");
    let areas = b.mgr.state().areas.unwrap();
    assert!(areas[Area::ClaudeSessions as usize].off, "Details says the logins do not sync");
    // Idle: the vault's logins pass as they are, so nothing is written or pushed.
    b.mgr.sync_now();
    let (puts, writes) = (s.puts(), b.writes.load(Ordering::SeqCst));
    b.mgr.sync_now();
    assert_eq!((s.puts(), b.writes.load(Ordering::SeqCst)), (puts, writes), "a round that churns");
    // A login that comes in later, in an idle round: none either.
    b.add_login("L3", None);
    a.add_login("L3", Some("SESSION-A3"));
    a.add_login("L5", Some("SESSION-A5"));
    a.mgr.sync_now();
    b.mgr.sync_now();
    assert_eq!(b.session("L3"), None);
    assert_eq!(b.session("L5"), None);
    assert_eq!(b.config()["claudeAccounts"].as_array().unwrap().len(), 2);
    // Accounts on again: this device's own logins come in.
    sync_off(&b, Area::ClaudeAccounts, false);
    b.mgr.sync_now();
    assert_eq!(b.session("L1").as_deref(), Some("SESSION-A1"));
    assert_eq!(b.session("L3").as_deref(), Some("SESSION-A3"));
}

/// `exists_path` records each path it is asked about; `d.mgr` is rebuilt over it.
fn recorded_probes(d: &mut Device) -> Arc<Mutex<Vec<String>>> {
    let probed: Arc<Mutex<Vec<String>>> = Arc::default();
    let (exists, seen) = (d.deps.exists_path.clone(), Arc::clone(&probed));
    d.deps.exists_path = Arc::new(move |p: &str| {
        seen.lock().unwrap().push(p.into());
        exists(p)
    });
    d.mgr = Arc::new(SyncManager::new(d.deps.clone()));
    d.mgr.set_account(Some(ACCOUNT));
    probed
}

#[test]
fn the_folders_of_an_area_kept_off_are_not_probed() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let mut cfg = base_config("ocean");
    cfg["workspaces"] = json!([{"id": "w1", "name": "W", "rootCwd": "/probe/w"}]);
    cfg["favorites"] = json!([{"label": "f", "path": "/probe/f"}]);
    cfg["sshProfiles"] =
        json!([{"id": "k", "name": "k", "host": "h", "identityFile": "~/probe/key"}]);
    let a = device_with(&s, &c, cfg, "A", Some(ACCOUNT));
    setup(&a, PASS);
    let mut b = device(&s, &c, "graphite");
    let probed = recorded_probes(&mut b);
    let probes = || probed.lock().unwrap().iter().filter(|p| p.contains("probe")).count();
    let areas = [Area::Workspaces, Area::Favorites, Area::SshProfiles];
    for area in areas {
        sync_off(&b, area, true);
    }
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    b.mgr.sync_now();
    assert_eq!(probes(), 0, "{:?}", probed.lock().unwrap());
    // Control: on again, each is looked for.
    for area in areas {
        sync_off(&b, area, false);
    }
    b.mgr.sync_now();
    assert!(probes() >= 3, "{:?}", probed.lock().unwrap());
}

// --- The store's base and the app's save (#421) ---

#[test]
fn a_base_whose_config_was_never_saved_stays_off_the_disk() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let b = device(&s, &c, "ocean");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    b.add_ssh("r");
    b.mgr.sync_now();
    // `a` takes `r` and pushes, and the app quits before it saved the config holding it.
    let before = a.config();
    a.acks.store(false, Ordering::SeqCst);
    a.mgr.sync_now();
    assert_eq!(a.ssh_ids(), ["r"], "written");
    a.mgr.trust_device().unwrap();
    let stored = a.vaults.get(ACCOUNT).unwrap().base.to_string();
    assert!(!stored.contains(r#""id":"r""#), "a store ahead of the config: {stored}");
    *a.cfg.lock().unwrap() = before;
    let restarted = a.reboot(ACCOUNT);
    assert_eq!(restarted.state().status, Status::Synced);
    restarted.sync_now();
    assert_eq!(a.ssh_ids(), ["r"], "read as deleted here");
    assert_eq!(payload::list(&s.payload(PASS), "sshProfiles").len(), 1, "deleted everywhere");
}

#[test]
fn a_first_unlock_whose_config_was_never_saved_stores_no_base() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    setup(&a, PASS);
    let b = device(&s, &c, "graphite");
    b.acks.store(false, Ordering::SeqCst);
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    assert_eq!(b.theme(), "ocean", "written");
    // As before the unlock, so a restart unions again.
    assert_eq!(b.vaults.get(ACCOUNT).unwrap().base.as_str(), "null");
    // Once the app says a config is saved, its base goes to disk.
    b.acks.store(true, Ordering::SeqCst);
    b.add_ssh("x");
    b.mgr.sync_now();
    assert!(b.vaults.get(ACCOUNT).unwrap().base.contains(r#""id":"x""#));
}

#[test]
fn a_trusted_start_with_no_stored_base_unions_like_a_first_unlock() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    a.add_ssh("sa");
    setup(&a, PASS);
    let b = device(&s, &c, "graphite");
    b.add_ssh("sb");
    let before = b.config();
    b.acks.store(false, Ordering::SeqCst);
    assert!(b.mgr.unlock(PASS, Secret::Passphrase));
    b.mgr.trust_device().unwrap();
    // The app quit before it saved the union: a trusted start with no base.
    *b.cfg.lock().unwrap() = before;
    let restarted = b.reboot(ACCOUNT);
    assert_eq!(restarted.state().status, Status::Synced);
    restarted.sync_now();
    // Merged without one, every setting would clash and go to this device.
    assert!(restarted.state().conflicts.is_empty(), "{:?}", restarted.state().conflicts);
    assert_eq!(b.theme(), "ocean");
    assert_eq!(s.payload(PASS)["settings"]["theme"], "ocean");
    assert_eq!(sorted(b.ssh_ids()), ["sa", "sb"]);
}

#[test]
fn an_answer_after_the_wait_still_moves_the_stored_base() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let b = device(&s, &c, "ocean");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    b.add_ssh("r");
    b.mgr.sync_now();
    // `a` takes `r`; the app says it saved it only after the round stopped waiting.
    *a.held.lock().unwrap() = Some(Vec::new());
    a.mgr.sync_now();
    let stored = || a.vaults.get(ACCOUNT).unwrap().base.to_string();
    assert!(!stored().contains(r#""id":"r""#), "{}", stored());
    let late = a.held.lock().unwrap().take().unwrap();
    assert_eq!(late.len(), 1);
    for saved in late {
        let _ = saved.send(Written::Saved);
    }
    // The next round is idle and still stores the base.
    a.mgr.sync_now();
    assert!(stored().contains(r#""id":"r""#), "{}", stored());
}

/// #896: the user changes a synced field after a round read the config and before the app laid
/// its result over it. The app does not lay it over, and says so: the base goes back with the
/// config, the round runs again over the change, and what the round brought in stays (against the
/// round's base it would read as deleted here).
#[test]
fn an_edit_made_before_the_app_applied_a_round_is_kept_and_pushed() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let mut b = device(&s, &c, "ocean");
    // B's app, once armed: the next write meets the user's edit and is not laid over.
    let armed = Arc::new(AtomicBool::new(false));
    let (write, cfg, on) = (b.deps.write_config.clone(), Arc::clone(&b.cfg), Arc::clone(&armed));
    b.deps.write_config = Arc::new(move |before: &Config, applied| {
        if !on.swap(false, Ordering::SeqCst) {
            return write(before, applied);
        }
        cfg.lock().unwrap()["settings"]["theme"] = "amber".into();
        let (saved, said) = std::sync::mpsc::channel();
        let _ = saved.send(Written::Changed);
        said
    });
    b.mgr = Arc::new(SyncManager::new(b.deps.clone()));
    b.mgr.set_account(Some(ACCOUNT));
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    a.add_ssh("r");
    a.mgr.sync_now();
    armed.store(true, Ordering::SeqCst);
    b.mgr.sync_now();
    assert_eq!(b.status(), Status::Synced);
    assert_eq!(b.theme(), "amber", "the edit stays");
    assert_eq!(b.ssh_ids(), ["r"], "what the round brought in");
    let on_server = s.payload(PASS).to_string();
    assert!(on_server.contains("amber"), "the edit was not pushed: {on_server}");
    assert!(on_server.contains(r#""id":"r""#), "`r` read as deleted here: {on_server}");
}

/// #896: the same, the app's answer coming after the round stopped waiting: the next round puts
/// the base back and runs again before it writes anything.
#[test]
fn a_late_answer_that_a_round_was_not_applied_puts_the_base_back() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let b = device(&s, &c, "ocean");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    a.add_ssh("r");
    a.mgr.sync_now();
    let before = b.config();
    *b.held.lock().unwrap() = Some(Vec::new());
    b.mgr.sync_now();
    // The app did not lay it over: the user had changed the theme.
    let late = b.held.lock().unwrap().take().unwrap();
    assert_eq!(late.len(), 1);
    *b.cfg.lock().unwrap() = before;
    b.set_theme("amber");
    for saved in late {
        let _ = saved.send(Written::Changed);
    }
    b.mgr.sync_now();
    assert_eq!((b.theme(), b.ssh_ids()), ("amber".to_string(), vec!["r".to_string()]));
    let on_server = s.payload(PASS).to_string();
    assert!(on_server.contains("amber"), "the edit was not pushed: {on_server}");
    assert!(on_server.contains(r#""id":"r""#), "`r` read as deleted here: {on_server}");
}

/// #896: the app's "changed" to an earlier write comes while a round writes (between its check
/// for one and its write): the base to go back to stays the one before that earlier write, not
/// the one it made, which holds what the config never got.
#[test]
fn a_changed_answer_during_a_rounds_write_keeps_the_older_base() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    let mut b = device(&s, &c, "ocean");
    // Seeding a session runs under the lock, between the round's check and its write: there the
    // app's answer to the earlier write comes in, once armed.
    let armed = Arc::new(AtomicBool::new(false));
    let (seed, held, on) = (b.deps.seed_session.clone(), Arc::clone(&b.held), Arc::clone(&armed));
    b.deps.seed_session = Arc::new(move |id: &str, content: &str| {
        if on.swap(false, Ordering::SeqCst) {
            for saved in held.lock().unwrap().as_mut().unwrap().drain(..) {
                let _ = saved.send(Written::Changed);
            }
        }
        seed(id, content);
    });
    b.mgr = Arc::new(SyncManager::new(b.deps.clone()));
    b.mgr.set_account(Some(ACCOUNT));
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    a.add_ssh("r");
    a.mgr.sync_now();
    let before = b.config();
    // The first write brings `r`, unanswered; then a login comes, and the second round's write
    // meets the app's "changed" to the first.
    *b.held.lock().unwrap() = Some(Vec::new());
    b.mgr.sync_now();
    a.add_login("L1", Some("SESSION-A"));
    a.mgr.sync_now();
    armed.store(true, Ordering::SeqCst);
    b.mgr.sync_now();
    assert!(!armed.load(Ordering::SeqCst), "no session was seeded");
    // The app did not take the second either: the user's config lacks both.
    *b.cfg.lock().unwrap() = before;
    b.set_theme("amber");
    for saved in b.held.lock().unwrap().take().unwrap() {
        let _ = saved.send(Written::Changed);
    }
    b.mgr.sync_now();
    let on_server = s.payload(PASS).to_string();
    assert!(on_server.contains(r#""id":"r""#), "`r` read as deleted here: {on_server}");
    assert!(on_server.contains("amber"), "the edit was not pushed: {on_server}");
    assert_eq!(b.ssh_ids(), ["r"]);
}

// --- Another account's entries (#285) ---

/// One server per account, `a@x.de` signed in.
fn two_account_servers(a: &Arc<Server>) -> Arc<Routed> {
    Arc::new(Routed {
        servers: [("a@x.de", Arc::clone(a)), ("b@x.de", Arc::default())]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        current: Mutex::new("a@x.de".into()),
    })
}

/// A device on `routed`, signed in as `a@x.de`.
fn routed_device(routed: &Arc<Routed>, c: &Arc<AtomicU64>, config: Value) -> Device {
    let mut d = device_with(&Arc::new(Server::default()), c, config, "D", Some("a@x.de"));
    d.deps.api = routed.clone();
    d.mgr = Arc::new(SyncManager::new(d.deps.clone()));
    d.mgr.set_account(Some("a@x.de"));
    d
}

fn switch(routed: &Routed, d: &Device, account: &str) {
    *routed.current.lock().unwrap() = account.into();
    d.mgr.set_account(Some(account));
}

fn ids(p: &Value, list: &str) -> Vec<String> {
    let key = if list == "favorites" { "path" } else { "id" };
    payload::list(p, list).iter().map(|e| e[key].as_str().unwrap().to_string()).collect()
}

#[test]
fn another_accounts_entries_stay_out_of_this_vault_until_kept_secrets_and_all() {
    let (sa, c) = (Arc::new(Server::default()), clock());
    // Account a's vault, made on another device: a workspace, an API key, an SSH password and a
    // port forward over that SSH profile.
    let mut ca = with_secrets("A");
    ca["workspaces"] = json!([{"id": "w-a", "name": "A-ws", "rootCwd": "/a"}]);
    let forward = json!({"id": "pf-a", "name": "db", "kind": "local", "port": 5432,
        "host": "db.internal", "hostPort": 5432, "ssh": {"kind": "profile", "id": "ssh1"}});
    ca["settings"]["portForwards"] = json!([forward.clone()]);
    setup(&device_with(&sa, &c, ca, "A", Some("a@x.de")), PASS);
    let routed = two_account_servers(&sa);
    let mut cd = base_config("graphite");
    cd["workspaces"] = json!([{"id": "w-own", "name": "Own", "rootCwd": "/own"}]);
    let d = routed_device(&routed, &c, cd);
    assert!(d.mgr.unlock(PASS, Secret::Passphrase));
    d.mgr.sync_now();
    assert!(d.mgr.state().foreign.is_empty(), "its own account's entries");
    assert_eq!(ids(&sa.payload(PASS), "workspaces"), ["w-own", "w-a"]);

    // Signed in as b, sync set up: a's entries stay on this device and out of b's vault, while
    // the one made here goes up without a question.
    switch(&routed, &d, "b@x.de");
    let pass_b = "passphrase-b-vault";
    setup(&d, pass_b);
    let sb = Arc::clone(&routed.servers["b@x.de"]);
    let pushed = sb.payload(pass_b);
    assert_eq!(ids(&pushed, "workspaces"), ["w-own"]);
    assert!(ids(&pushed, "claudeAccounts").is_empty() && ids(&pushed, "sshProfiles").is_empty());
    assert_eq!(pushed["settings"]["portForwards"], json!([]));
    assert_eq!(d.mgr.state().foreign.len(), 4);
    let puts = sb.puts();
    d.mgr.sync_now();
    assert_eq!(sb.puts(), puts, "held back, nothing to push");
    // A round that writes the config puts them back where they stood.
    d.set_theme("amber");
    d.mgr.sync_now();
    assert_eq!(sb.puts(), puts + 1);
    let pushed = sb.payload(pass_b);
    assert_eq!(ids(&pushed, "workspaces"), ["w-own"]);
    assert_eq!(pushed["settings"]["portForwards"], json!([]));
    assert_eq!(ids(&Value::Object(d.config()), "workspaces"), ["w-own", "w-a"]);
    assert_eq!(d.config()["sshProfiles"][0]["passwordEnc"], "D:PLAINTEXT-SSHPW");
    assert_eq!(d.config()["settings"]["portForwards"], json!([forward.clone()]));
    let shown = d.mgr.state().foreign;
    assert_eq!(shown.len(), 4);

    // An answer given for another account than the one signed in now changes nothing.
    d.mgr.settle_foreign("a@x.de", &shown, true);
    d.mgr.sync_now();
    assert_eq!(d.mgr.state().foreign, shown);
    assert_eq!(sb.puts(), puts + 1);
    // Only what the question showed counts: one kept, the rest still held.
    d.mgr.settle_foreign("b@x.de", &shown[..1], true);
    assert_eq!(d.mgr.state().foreign, shown[1..]);
    // Kept: b's from now on, and up they go with their secrets.
    d.mgr.settle_foreign("b@x.de", &shown, true);
    let pushed = sb.payload(pass_b);
    assert_eq!(ids(&pushed, "workspaces"), ["w-own", "w-a"]);
    assert_eq!(pushed["sshProfiles"][0]["passwordPlain"], "PLAINTEXT-SSHPW");
    assert_eq!(pushed["claudeAccounts"][0]["apiKeyPlain"], "PLAINTEXT-APIKEY");
    assert_eq!(pushed["settings"]["portForwards"], json!([forward]));
    assert!(d.mgr.state().foreign.is_empty());
    // Signed out, nothing is held or asked.
    d.mgr.set_account(None);
    assert!(d.mgr.state().foreign.is_empty());
}

#[test]
fn unreadable_marks_at_the_start_keep_another_accounts_entries_out_of_this_vault() {
    // A sync of account a brought w-a here, but at this start its mark could not be read (#858).
    let (sb, c) = (Arc::new(Server::default()), clock());
    let mut cd = base_config("graphite");
    cd["workspaces"] = json!([{"id": "w-a", "name": "A-ws", "rootCwd": "/a"}]);
    let mut d = device_with(&sb, &c, cd, "D", Some("b@x.de"));
    let unknown = origin::Origins::load(None, Err(io::Error::other("locked")), false);
    d.deps.origins = Arc::new(unknown);
    d.mgr = Arc::new(SyncManager::new(d.deps.clone()));
    d.mgr.set_account(Some("b@x.de"));
    let pass_b = "passphrase-b-vault";
    setup(&d, pass_b);
    d.mgr.sync_now();
    assert!(ids(&sb.payload(pass_b), "workspaces").is_empty(), "nothing goes up unmarked");
    assert_eq!(ids(&Value::Object(d.config()), "workspaces"), ["w-a"], "it stays here");
    // A round that writes the config keeps it here, and still out of the vault.
    d.set_theme("amber");
    d.mgr.sync_now();
    assert!(ids(&sb.payload(pass_b), "workspaces").is_empty());
    assert_eq!(ids(&Value::Object(d.config()), "workspaces"), ["w-a"]);
    // Not named as another account's: Remove would delete what may be this device's own.
    assert!(d.mgr.state().foreign.is_empty());
    // Settings Sync says one entry is held back (#858).
    assert_eq!(d.mgr.state().held_back, 1);
}

#[test]
fn unknown_marks_merge_what_the_joined_vault_has_as_known_marks_do() {
    // The account's vault has workspace w, which this device renamed before it joined (#858): with
    // the marks unknown the rename is merged as with known ones, not replaced by the vault's.
    let join = |unknown: bool| {
        let (s, c) = (Arc::new(Server::default()), clock());
        let mut ca = base_config("ocean");
        ca["workspaces"] = json!([{"id": "w", "name": "Old", "rootCwd": "/w"}]);
        setup(&device_with(&s, &c, ca, "A", Some(ACCOUNT)), PASS);
        let mut cd = base_config("graphite");
        cd["workspaces"] = json!([{"id": "w", "name": "Renamed here", "rootCwd": "/w"}]);
        let mut d = device_with(&s, &c, cd, "D", Some(ACCOUNT));
        if unknown {
            let marks = origin::Origins::load(None, Err(io::Error::other("locked")), false);
            d.deps.origins = Arc::new(marks);
            d.mgr = d.reboot(ACCOUNT);
        }
        assert!(d.mgr.unlock(PASS, Secret::Passphrase));
        d.mgr.sync_now();
        (d.config()["workspaces"].clone(), s.payload(PASS)["workspaces"].clone())
    };
    let known = join(false);
    assert_eq!(known.0[0]["name"], "Renamed here", "{known:?}");
    assert_eq!(join(true), known);
}

#[test]
fn removed_entries_leave_only_this_device_and_spare_what_this_accounts_vault_has_too() {
    let (sa, c) = (Arc::new(Server::default()), clock());
    let shared = json!({"path": "/shared", "label": "shared"});
    let mut ca = base_config("ocean");
    ca["workspaces"] = json!([{"id": "w-a", "name": "A-ws", "rootCwd": "/a"}]);
    ca["favorites"] = json!([shared.clone()]);
    setup(&device_with(&sa, &c, ca, "A", Some("a@x.de")), PASS);
    let routed = two_account_servers(&sa);
    // Account b's vault, from another of its devices, has the same favorite.
    let sb = Arc::clone(&routed.servers["b@x.de"]);
    let pass_b = "passphrase-b-vault";
    let mut cb = base_config("ocean");
    cb["workspaces"] = json!([{"id": "w-b", "name": "B-ws", "rootCwd": "/b"}]);
    cb["favorites"] = json!([shared]);
    setup(&device_with(&sb, &c, cb, "B", Some("b@x.de")), pass_b);

    let mut cd = base_config("graphite");
    cd["workspaces"] = json!([{"id": "w-own", "name": "Own", "rootCwd": "/own"}]);
    let d = routed_device(&routed, &c, cd);
    assert!(d.mgr.unlock(PASS, Secret::Passphrase));
    switch(&routed, &d, "b@x.de");
    assert!(d.mgr.unlock(pass_b, Secret::Passphrase));
    // The round the app runs after an unlock.
    d.mgr.sync_now();
    let shown = d.mgr.state().foreign;
    assert_eq!(shown, [("workspaces", "w-a".to_string())], "the favorite is b's too");
    // With the marks known, only the question names what is held: no held-back row (#858).
    assert_eq!(d.mgr.state().held_back, 0);
    assert_eq!(ids(&sb.payload(pass_b), "workspaces"), ["w-own", "w-b"]);
    assert_eq!(ids(&Value::Object(d.config()), "workspaces"), ["w-own", "w-a", "w-b"]);

    // A's store here cannot forget it: removing it now would delete it from A's vault later.
    d.vaults.fail.store(true, Ordering::SeqCst);
    assert!(!d.mgr.settle_foreign("b@x.de", &shown, false));
    d.vaults.fail.store(false, Ordering::SeqCst);
    assert_eq!(ids(&Value::Object(d.config()), "workspaces"), ["w-own", "w-a", "w-b"]);
    assert_eq!(d.mgr.state().foreign, shown);
    assert!(d.mgr.settle_foreign("b@x.de", &shown, false));
    assert_eq!(ids(&Value::Object(d.config()), "workspaces"), ["w-own", "w-b"]);
    assert_eq!(ids(&Value::Object(d.config()), "favorites"), ["/shared"]);
    let pushed = sb.payload(pass_b);
    assert_eq!(ids(&pushed, "workspaces"), ["w-own", "w-b"]);
    assert_eq!(ids(&pushed, "favorites"), ["/shared"]);
    assert!(d.mgr.state().foreign.is_empty());
    // Nothing left to settle: no round either.
    let gets = sb.gets.load(Ordering::SeqCst);
    d.mgr.settle_foreign("b@x.de", &shown, true);
    assert_eq!(sb.gets.load(Ordering::SeqCst), gets);

    // Signed in as a again: its vault still has the workspace, and it comes back here instead of
    // going out as deleted. b's workspace is held from a now.
    switch(&routed, &d, "a@x.de");
    assert!(d.mgr.unlock(PASS, Secret::Passphrase));
    d.mgr.sync_now();
    assert_eq!(ids(&sa.payload(PASS), "workspaces"), ["w-own", "w-a"]);
    assert_eq!(ids(&Value::Object(d.config()), "workspaces"), ["w-own", "w-b", "w-a"]);
    assert_eq!(d.mgr.state().foreign, [("workspaces", "w-b".to_string())]);
}

#[test]
fn the_store_files_forget_a_removed_entry_in_every_other_accounts_base() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(SafeStorage::with_random_key());
    let files = FileVaults { data_dir: dir.path().into(), storage };
    let store = |account: &str| VaultStore {
        account: account.into(),
        envelope: json!({}),
        base: Zeroizing::new(r#"{"workspaces":[{"id":"w"}]}"#.into()),
        last_rev: 1,
        wrap_device: None,
        device: None,
    };
    let forget = |files: &FileVaults| files.edit_bases("b@x.de", &|_| json!({"workspaces": []}));
    assert!(forget(&files), "no store at all");
    files.save(&store("a@x.de")).unwrap();
    files.save(&store("b@x.de")).unwrap();
    assert!(forget(&files));
    assert_eq!(&*files.load("a@x.de").unwrap().base, r#"{"workspaces":[]}"#);
    assert_eq!(files.load("b@x.de").unwrap(), store("b@x.de"));
    // Forgotten already: the store is not written again (each seal has a fresh nonce).
    let sealed = || std::fs::read(crate::store::store_path(dir.path(), "a@x.de")).unwrap();
    let before = sealed();
    assert!(forget(&files));
    assert_eq!(sealed(), before);
    // A store this keystore cannot open, or no keystore at all: not every base forgot it.
    let other = FileVaults {
        data_dir: dir.path().into(),
        storage: Arc::new(SafeStorage::with_random_key()),
    };
    other.save(&store("c@x.de")).unwrap();
    assert!(!forget(&files));
    let none =
        FileVaults { data_dir: dir.path().into(), storage: Arc::new(SafeStorage::unavailable()) };
    assert!(!forget(&none));
}

#[test]
fn a_new_vault_holds_another_accounts_port_forwards_with_settings_kept_off() {
    let (sa, c) = (Arc::new(Server::default()), clock());
    let mut ca = base_config("ocean");
    ca["settings"]["portForwards"] = json!([{"id": "pf-a", "name": "db", "kind": "local",
        "port": 5432}]);
    setup(&device_with(&sa, &c, ca, "A", Some("a@x.de")), PASS);
    let routed = two_account_servers(&sa);
    let d = routed_device(&routed, &c, base_config("graphite"));
    assert!(d.mgr.unlock(PASS, Secret::Passphrase));
    // Settings off here: no round sends them, but a new vault takes them all the same.
    sync_off(&d, Area::Settings, true);
    switch(&routed, &d, "b@x.de");
    let pass_b = "passphrase-b-vault";
    setup(&d, pass_b);
    let pushed = routed.servers["b@x.de"].payload(pass_b);
    assert_eq!(pushed["settings"]["portForwards"], json!([]));
    // Not asked about while kept off: the app leaves that area of a written config as it is, so
    // Remove would forget them in a's base and leave them here.
    assert!(d.mgr.state().foreign.is_empty());
    let pf = [("portForwards", "pf-a".to_string())];
    assert!(d.mgr.settle_foreign("b@x.de", &pf, false));
    assert!(d.vaults.get("a@x.de").unwrap().base.contains("pf-a"), "a's base forgot it");
    assert_eq!(d.config()["settings"]["portForwards"][0]["id"], "pf-a");
    sync_off(&d, Area::Settings, false);
    d.mgr.sync_now();
    assert_eq!(d.mgr.state().foreign, pf);
    // Now Remove takes them out, here and in a's base.
    assert!(d.mgr.settle_foreign("b@x.de", &pf, false));
    assert!(!d.vaults.get("a@x.de").unwrap().base.contains("pf-a"));
    assert_eq!(d.config()["settings"]["portForwards"], json!([]));
}

#[test]
fn an_account_signed_in_while_remove_runs_keeps_the_entries_in_its_vault() {
    let (sa, c) = (Arc::new(Server::default()), clock());
    let mut ca = base_config("ocean");
    ca["workspaces"] = json!([{"id": "w-a", "name": "A-ws", "rootCwd": "/a"}]);
    setup(&device_with(&sa, &c, ca, "A", Some("a@x.de")), PASS);
    let routed = two_account_servers(&sa);
    let d = routed_device(&routed, &c, base_config("graphite"));
    assert!(d.mgr.unlock(PASS, Secret::Passphrase));
    switch(&routed, &d, "b@x.de");
    setup(&d, "passphrase-b-vault");
    let shown = d.mgr.state().foreign;
    assert_eq!(shown, [("workspaces", "w-a".to_string())]);
    // a signs in again as Remove starts on the bases: loaded before its base here forgot the
    // workspace, a would read the removal as a deletion and push it.
    let (m, switched): (_, Arc<Mutex<Option<std::thread::JoinHandle<()>>>>) =
        (Arc::clone(&d.mgr), Arc::default());
    let s2 = Arc::clone(&switched);
    *d.vaults.before_edit.lock().unwrap() = Some(Box::new(move || {
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        *s2.lock().unwrap() = Some(std::thread::spawn(move || {
            m.set_account(Some("a@x.de"));
            let _ = done_tx.send(());
        }));
        let _ = done_rx.recv_timeout(RACE_WAIT);
    }));
    assert!(d.mgr.settle_foreign("b@x.de", &shown, false));
    switched.lock().unwrap().take().expect("Remove edited the bases").join().unwrap();
    *routed.current.lock().unwrap() = "a@x.de".into();
    assert!(d.mgr.unlock(PASS, Secret::Passphrase));
    d.mgr.sync_now();
    assert_eq!(ids(&sa.payload(PASS), "workspaces"), ["w-a"]);
    assert_eq!(ids(&Value::Object(d.config()), "workspaces"), ["w-a"]);
}

// --- Theme files (#943) ---

/// `config` with theme files switched on.
fn themes_on(config: Value) -> Value {
    Value::Object(report::set_off(config.as_object().unwrap(), Area::Themes, false))
}

fn files(list: &[(&str, &str)]) -> BTreeMap<String, String> {
    list.iter().map(|(id, text)| (id.to_string(), text.to_string())).collect()
}

/// Two devices with theme files on, A's vault unlocked on B.
fn two_with_themes(s: &Arc<Server>, c: &Arc<AtomicU64>) -> (Device, Device) {
    let a = device_with(s, c, themes_on(base_config("ocean")), "D", Some(ACCOUNT));
    let key = setup(&a, PASS);
    let b = device_with(s, c, themes_on(base_config("graphite")), "D", Some(ACCOUNT));
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    b.mgr.sync_now();
    (a, b)
}

#[test]
fn theme_files_stay_home_until_switched_on() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let a = device(&s, &c, "ocean");
    let key = setup(&a, PASS);
    a.put_theme("forest", "A");
    a.mgr.sync_now();
    assert!(s.payload(PASS).get("themes").is_none(), "off: nothing leaves");
    a.edit(|c| *c = themes_on(c.clone()));
    a.mgr.sync_now();
    let forest = json!([{"id": "forest", "text": "A"}]);
    assert_eq!(s.payload(PASS)["themes"], forest);
    let b = device(&s, &c, "graphite");
    assert!(b.mgr.unlock(&key, Secret::Recovery));
    b.mgr.sync_now();
    b.set_theme("amber");
    b.mgr.sync_now();
    assert!(b.theme_files().is_empty(), "off on B: nothing arrives");
    assert_eq!(s.payload(PASS)["themes"], forest, "B passes them on as they are");
}

#[test]
fn a_theme_added_changed_or_deleted_reaches_the_other_device() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_with_themes(&s, &c);
    b.edit(|c| c["settings"]["themeFile"] = "forest".into());
    a.put_theme("forest", "A");
    a.mgr.sync_now();
    b.mgr.sync_now();
    assert_eq!(b.theme_files(), files(&[("forest", "A")]));
    b.put_theme("forest", "B");
    b.mgr.sync_now();
    a.mgr.sync_now();
    assert_eq!(a.theme_files(), files(&[("forest", "B")]));
    a.themes.files.lock().unwrap().remove("forest");
    a.mgr.sync_now();
    b.mgr.sync_now();
    assert!(b.theme_files().is_empty());
    assert_eq!(a.config()["settings"]["theme"], "ocean", "the theme in use stays");
    assert_eq!(b.config()["settings"]["themeFile"], "forest", "so does the theme file in use");
}

#[test]
fn the_device_that_syncs_last_wins_a_theme_changed_on_both() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_with_themes(&s, &c);
    a.put_theme("forest", "A");
    a.mgr.sync_now();
    b.mgr.sync_now();
    a.put_theme("forest", "A2");
    b.put_theme("forest", "B2");
    a.mgr.sync_now();
    b.mgr.sync_now();
    a.mgr.sync_now();
    for d in [&a, &b] {
        assert_eq!(d.theme_files(), files(&[("forest", "B2")]));
    }
}

#[test]
fn a_theme_that_cannot_be_written_here_stays_in_the_vault_and_the_round_goes_idle() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_with_themes(&s, &c);
    a.put_theme("forest", "A");
    a.mgr.sync_now();
    b.mgr.sync_now();
    a.put_theme("forest", "A2");
    a.mgr.sync_now();
    b.themes.fail.store(true, Ordering::SeqCst);
    b.mgr.sync_now();
    let vault = json!([{"id": "forest", "text": "A2"}]);
    assert_eq!(b.theme_files(), files(&[("forest", "A")]), "not written");
    assert_eq!(s.payload(PASS)["themes"], vault, "B pushed no older text");
    let (puts, writes) = (s.puts(), b.themes.writes.load(Ordering::SeqCst));
    b.mgr.sync_now();
    b.mgr.sync_now();
    assert_eq!(s.puts(), puts, "tried again without a push");
    assert_eq!(b.themes.writes.load(Ordering::SeqCst), writes + 2);
    assert_eq!(s.payload(PASS)["themes"], vault);
    b.themes.fail.store(false, Ordering::SeqCst);
    b.mgr.sync_now();
    assert_eq!(b.theme_files(), files(&[("forest", "A2")]));
    b.mgr.sync_now();
    assert_eq!(s.puts(), puts, "nothing to push");
}

#[test]
fn an_unreadable_themes_folder_deletes_nothing_on_the_other_device() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_with_themes(&s, &c);
    a.put_theme("forest", "A");
    a.mgr.sync_now();
    b.mgr.sync_now();
    b.themes.unreadable.store(true, Ordering::SeqCst);
    a.put_theme("lake", "L");
    a.mgr.sync_now();
    let writes = b.themes.writes.load(Ordering::SeqCst);
    b.mgr.sync_now();
    b.set_theme("amber");
    b.mgr.sync_now();
    assert_eq!(b.themes.writes.load(Ordering::SeqCst), writes, "nothing written");
    assert_eq!(ids(&s.payload(PASS), "themes"), ["forest", "lake"]);
    b.themes.unreadable.store(false, Ordering::SeqCst);
    b.mgr.sync_now();
    a.mgr.sync_now();
    let both = files(&[("forest", "A"), ("lake", "L")]);
    assert_eq!(b.theme_files(), both);
    assert_eq!(a.theme_files(), both, "nothing deleted on A");
}

#[test]
fn the_config_file_never_gets_themes() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_with_themes(&s, &c);
    a.put_theme("forest", "A");
    a.mgr.sync_now();
    b.mgr.sync_now();
    // Every write is checked by the device's `write_config`; here, that there were some.
    assert!(b.writes.load(Ordering::SeqCst) > 0);
    assert!(!b.config().contains_key("themes") && !a.config().contains_key("themes"));
    assert_eq!(b.theme_files(), files(&[("forest", "A")]));
}

/// #285 for theme files: those account a's sync brought in stay out of b's vault and in the
/// folder until the question's Remove deletes them here.
#[test]
fn another_accounts_theme_files_stay_out_of_this_vault_and_in_the_folder() {
    let (sa, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&sa, &c, themes_on(base_config("ocean")), "A", Some("a@x.de"));
    a.put_theme("forest", "A");
    setup(&a, PASS);
    a.mgr.sync_now();
    let routed = two_account_servers(&sa);
    let d = routed_device(&routed, &c, themes_on(base_config("graphite")));
    assert!(d.mgr.unlock(PASS, Secret::Passphrase));
    d.mgr.sync_now();
    assert_eq!(d.theme_files(), files(&[("forest", "A")]));
    switch(&routed, &d, "b@x.de");
    let pass_b = "passphrase-b-vault";
    setup(&d, pass_b);
    d.put_theme("lake", "L");
    d.mgr.sync_now();
    let sb = Arc::clone(&routed.servers["b@x.de"]);
    assert_eq!(ids(&sb.payload(pass_b), "themes"), ["lake"]);
    assert_eq!(d.theme_files(), files(&[("forest", "A"), ("lake", "L")]), "not deleted here");
    let shown = d.mgr.state().foreign;
    assert_eq!(shown, [("themes", "forest".to_string())]);
    assert!(d.mgr.settle_foreign("b@x.de", &shown, false));
    assert_eq!(d.theme_files(), files(&[("lake", "L")]), "Remove deletes it here");
    assert_eq!(ids(&sb.payload(pass_b), "themes"), ["lake"]);
}

/// The vault's theme files, sorted by id.
fn sorted_themes(s: &Server) -> Vec<String> {
    let mut list = ids(&s.payload(PASS), "themes");
    list.sort();
    list
}

/// A name refused here (a case twin of this device's own file) never counts as synced here:
/// once it is no longer refused it arrives, and never reads as deleted here.
#[test]
fn a_case_twin_that_stops_being_one_arrives_and_is_deleted_nowhere() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_with_themes(&s, &c);
    a.put_theme("forest", "A");
    a.mgr.sync_now();
    b.mgr.sync_now();
    // A renames its file by case: as on Windows, the old name stays in the vault.
    a.themes.files.lock().unwrap().remove("forest");
    a.put_theme("Forest", "A");
    a.mgr.sync_now();
    assert_eq!(sorted_themes(&s), ["Forest", "forest"]);
    let puts = s.puts();
    b.mgr.sync_now();
    assert_eq!(s.puts(), puts, "both refused on B: idle");
    assert_eq!(b.mgr.state().areas.unwrap()[Area::Themes as usize].kept_here, 1);
    b.themes.files.lock().unwrap().remove("forest");
    b.mgr.sync_now();
    a.mgr.sync_now();
    assert_eq!(b.theme_files(), files(&[("Forest", "A")]), "it arrives on B");
    assert_eq!(a.theme_files(), files(&[("Forest", "A")]), "and stays on A");
    assert_eq!(sorted_themes(&s), ["Forest", "forest"]);
}

/// A failed write keeps its base entry across a restart: the older file here is no edit.
#[test]
fn after_a_restart_a_theme_that_could_not_be_written_pushes_no_older_text() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_with_themes(&s, &c);
    a.put_theme("forest", "A");
    a.mgr.sync_now();
    b.mgr.sync_now();
    a.put_theme("forest", "A2");
    a.mgr.sync_now();
    b.mgr.trust_device().unwrap();
    b.themes.fail.store(true, Ordering::SeqCst);
    b.mgr.sync_now();
    let restarted = b.reboot(ACCOUNT);
    restarted.sync_now();
    let vault = json!([{"id": "forest", "text": "A2"}]);
    assert_eq!(s.payload(PASS)["themes"], vault, "B pushed no older text");
    b.themes.fail.store(false, Ordering::SeqCst);
    restarted.sync_now();
    assert_eq!(b.theme_files(), files(&[("forest", "A2")]));
    assert_eq!(s.payload(PASS)["themes"], vault);
}

/// The Themes row says how many files stay here.
#[test]
fn the_themes_row_counts_the_files_that_stay_here() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (_a, b) = two_with_themes(&s, &c);
    b.put_theme("huge", &"x".repeat(themes::MAX_ONE + 1));
    b.put_theme("forest", "B");
    b.mgr.sync_now();
    assert_eq!(b.mgr.state().areas.unwrap()[Area::Themes as usize].kept_here, 1);
    assert_eq!(ids(&s.payload(PASS), "themes"), ["forest"]);
}

/// A write the old vault asked for is forgotten with it: a reset deletes nothing here.
#[test]
fn a_vault_reset_forgets_a_theme_write_that_failed() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_with_themes(&s, &c);
    a.put_theme("forest", "A");
    a.mgr.sync_now();
    b.mgr.sync_now();
    a.put_theme("forest", "A2");
    a.mgr.sync_now();
    b.themes.fail.store(true, Ordering::SeqCst);
    b.mgr.sync_now();
    b.themes.fail.store(false, Ordering::SeqCst);
    let pass = "brand-new-passphrase";
    b.mgr.reset_vault("pw", pass).unwrap();
    b.mgr.sync_now();
    assert_eq!(b.theme_files(), files(&[("forest", "A")]), "not deleted here");
    assert_eq!(s.payload(pass)["themes"], json!([{"id": "forest", "text": "A"}]));
}

/// A folder that cannot be listed gets nothing written, even with no theme synced yet.
#[test]
fn a_folder_that_cannot_be_listed_gets_nothing_written() {
    let (s, c) = (Arc::new(Server::default()), clock());
    let (a, b) = two_with_themes(&s, &c);
    b.themes.unreadable.store(true, Ordering::SeqCst);
    a.put_theme("forest", "A");
    a.mgr.sync_now();
    b.mgr.sync_now();
    assert_eq!(b.themes.writes.load(Ordering::SeqCst), 0, "written into an unlisted folder");
    assert_eq!(ids(&s.payload(PASS), "themes"), ["forest"]);
    b.themes.unreadable.store(false, Ordering::SeqCst);
    b.mgr.sync_now();
    assert_eq!(b.theme_files(), files(&[("forest", "A")]));
}

/// #285: a round that could not list the folder keeps the marks of another account's files.
#[test]
fn a_folder_that_cannot_be_listed_keeps_another_accounts_theme_files_out() {
    let (sa, c) = (Arc::new(Server::default()), clock());
    let a = device_with(&sa, &c, themes_on(base_config("ocean")), "A", Some("a@x.de"));
    a.put_theme("forest", "A");
    setup(&a, PASS);
    a.mgr.sync_now();
    let routed = two_account_servers(&sa);
    let d = routed_device(&routed, &c, themes_on(base_config("graphite")));
    assert!(d.mgr.unlock(PASS, Secret::Passphrase));
    d.mgr.sync_now();
    switch(&routed, &d, "b@x.de");
    let pass_b = "passphrase-b-vault";
    setup(&d, pass_b);
    d.put_theme("lake", "L");
    d.mgr.sync_now();
    // B's vault has a theme list now: the unlisted round takes it as it is, without `forest`.
    d.themes.unreadable.store(true, Ordering::SeqCst);
    d.set_theme("amber");
    d.mgr.sync_now();
    d.themes.unreadable.store(false, Ordering::SeqCst);
    d.mgr.sync_now();
    let sb = Arc::clone(&routed.servers["b@x.de"]);
    assert_eq!(ids(&sb.payload(pass_b), "themes"), ["lake"]);
    assert_eq!(d.mgr.state().foreign, [("themes", "forest".to_string())]);
}

mod memory;
mod takeover;
