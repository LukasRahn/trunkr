//! The MCP library in the app (#629, flag `MCP_LIBRARY`; its rules are
//! `trunkr_core::mcp_library`'s): the catalog the Library shows, and the installed servers in the
//! config.
//!
//! The catalog is the one this build ships until the first look. A look happens when the user
//! opens the Library, once per run, and on their Refresh: the website's list, kept in the
//! data folder for the next start once it reads. Nothing is fetched before that page is opened,
//! and a list that does not read changes nothing. The look blocks, so it runs on a thread of its
//! own.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use std::{fs, io, thread};

use gpui::{App, Global, Task};
use serde_json::Value;
use trunkr_account::mcp_sign_in::store::SignIns;
use trunkr_config::atomic::write_atomic;
use trunkr_core::agent_tools::{HELPER_VAR, Outcome, SOCK_VAR, TOKEN_VAR};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::library_scope::Scope;
use trunkr_core::mcp_import::{App as OtherApp, Group, Import};
use trunkr_core::mcp_library::{
    self as library, Access, CATALOG_FILE, CATALOG_URL, Catalog, Folders, MAX_CATALOG, RUNNERS,
    Run, Server, Spawn,
};
use trunkr_core::mcp_probe::{self as probe, Heard, PROBE_SECS, Verdict};
use trunkr_core::names;
use trunkr_mcp::http::Address;
use trunkr_process::{Io, Launch, spawn};
use trunkr_secrets::{SafeStorage, Zeroizing, decode_stored_key, is_js_whitespace};
use trunkr_update::updater::{Fetch, HttpFetch};

use crate::agent_tools::ServerStart;
use crate::mcp_sign_in;

/// Where the list shown came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The one this build ships.
    Bundled,
    /// The website's, as an earlier run kept it.
    Kept,
    /// The website's, fetched in this run.
    Fetched,
}

/// The file that marks the folder of a removed server which Windows kept then: it goes at a next start.
const REMOVED: &str = ".removed";

/// The catalog the Library shows, and what it knows about this computer.
pub struct McpCatalog {
    pub catalog: Catalog,
    pub source: Source,
    /// A look at the website is under way.
    pub looking: bool,
    /// The last look brought no list that reads.
    pub failed: bool,
    /// What the catalog's runners need and this computer lacks, by its name for the user
    /// ("Node.js"): looked for where a pane finds its programs, so a hint, not a verdict.
    pub missing: Vec<&'static str>,
}

impl Global for McpCatalog {}

/// The catalog's runners this computer lacks ([`McpCatalog::missing`]).
fn missing() -> Vec<&'static str> {
    let path = crate::agents::search_path();
    let found = |cmd: &str| library::program_path(cmd, &path, cfg!(windows), Path::is_file);
    RUNNERS.into_iter().filter(|cmd| found(cmd).is_none()).filter_map(library::needs).collect()
}

fn kept_file(cx: &App) -> Option<PathBuf> {
    crate::config::data_dir(cx).map(|dir| dir.join(CATALOG_FILE))
}

/// Where the list is fetched from. A debug build takes another address (a test list, which may
/// be `http://` on this computer); what ships asks the website only.
fn catalog_url() -> String {
    let test = std::env::var("TRUNKR_MCP_CATALOG_URL").ok().filter(|u| !u.is_empty());
    test.filter(|_| cfg!(debug_assertions)).unwrap_or_else(|| CATALOG_URL.into())
}

/// The list a run starts with: the website's as an earlier run kept it (`kept`, the file's
/// text), when it still reads, else the one this build ships.
fn starting(kept: Option<&str>) -> (Catalog, Source) {
    match kept.and_then(library::parse_catalog) {
        Some(catalog) => (catalog, Source::Kept),
        None => (library::bundled(), Source::Bundled),
    }
}

/// The library's page opened: the catalog is there from now on (the kept list, else the bundled
/// one), and the website is looked at once.
pub fn open(cx: &mut App) {
    if cx.has_global::<McpCatalog>() {
        return;
    }
    // A list an earlier version fetched is not read either while lists are not fetched.
    let kept = kept_file(cx).filter(|_| library::FETCH_LISTS);
    let kept = kept.and_then(|file| std::fs::read_to_string(file).ok());
    let (catalog, source) = starting(kept.as_deref());
    cx.set_global(McpCatalog {
        catalog,
        source,
        looking: false,
        failed: false,
        // Looked for on the look's thread: a dead share on PATH would hold the window up.
        missing: Vec::new(),
    });
    // A test's window never asks the network.
    match library::FETCH_LISTS {
        true if !cfg!(test) => refresh(cx),
        _ => look_for_runners(cx),
    }
}

/// The runners this computer lacks, looked for on a thread of its own: a dead share on PATH
/// would hold the window up. Again at each Test and whenever the Library opens: the user may have
/// just installed one. A test's window has them all, but what the test puts into
/// [`McpCatalog::missing`]: never what the computer it runs on has.
pub fn look_for_runners(cx: &mut App) {
    if cfg!(test) || !cx.has_global::<McpCatalog>() {
        return;
    }
    let (tx, rx) = async_channel::bounded(1);
    let look = move || drop(tx.send_blocking(missing()));
    if thread::Builder::new().name("mcp-runners".into()).spawn(look).is_err() {
        return;
    }
    cx.spawn(async move |cx| {
        if let Ok(lacking) = rx.recv().await {
            cx.update_global::<McpCatalog, _>(|state, _| state.missing = lacking);
        }
    })
    .detach();
}

/// The user's Refresh, and the page's first opening: one look at the website, unless one is
/// under way.
pub fn refresh(cx: &mut App) {
    let url = catalog_url();
    look(cx, move || HttpFetch::new().text(&url, MAX_CATALOG));
}

/// One look: `fetch` (on a thread of its own) brings the list's text, or nothing. A list that
/// reads is shown and kept in the data folder; anything else leaves what is shown.
pub fn look(cx: &mut App, fetch: impl FnOnce() -> Option<String> + Send + 'static) {
    if !cx.has_global::<McpCatalog>() || cx.global::<McpCatalog>().looking {
        return;
    }
    cx.global_mut::<McpCatalog>().looking = true;
    let file = kept_file(cx);
    let (tx, rx) = async_channel::bounded(1);
    let spawned = thread::Builder::new().name("mcp-catalog".into()).spawn(move || {
        let read = fetch().and_then(|text| Some((library::parse_catalog(&text)?, text)));
        if let Some(((_, text), file)) = read.as_ref().zip(file) {
            // Kept for the next start; a folder that cannot be written costs only that.
            if let Err(e) = write_atomic(&file, text.as_bytes()) {
                log::warn!("mcp library: the list was not kept: {e}");
            }
        }
        let _ = tx.send_blocking((read.map(|(catalog, _)| catalog), missing()));
    });
    if spawned.is_err() {
        cx.global_mut::<McpCatalog>().looking = false;
        return;
    }
    cx.spawn(async move |cx| {
        let (read, lacking) = rx.recv().await.unwrap_or_default();
        cx.update_global::<McpCatalog, _>(|state, _| {
            state.looking = false;
            state.missing = lacking;
            state.failed = read.is_none();
            if let Some(catalog) = read {
                state.catalog = catalog;
                state.source = Source::Fetched;
            }
        });
    })
    .detach();
}

/// One question to the MCP Registry (#637): `url` is asked on a thread of its own, and the
/// answer's text comes on the channel, or nothing for no answer. A test's window asks nothing.
pub fn ask_registry(url: String) -> async_channel::Receiver<Option<String>> {
    let (tx, rx) = async_channel::bounded(1);
    if cfg!(test) {
        return rx;
    }
    let asked = move || {
        let limit = trunkr_core::mcp_registry::MAX_ANSWER;
        let _ = tx.send_blocking(HttpFetch::new().text(&url, limit));
    };
    if thread::Builder::new().name("mcp-registry".into()).spawn(asked).is_err() {
        log::warn!("mcp library: the registry could not be asked");
    }
    rx
}

/// The servers installed on this device, each with whether it is signed in to here.
pub fn servers(cx: &App) -> Vec<Server> {
    let mut servers = library::servers(crate::config::settings(cx));
    mcp_sign_in::mark(mcp_sign_in::sign_ins(cx).as_deref(), &mut servers);
    servers
}

/// `servers` in place of the installed ones, with who gets each, on the user's click: an agent
/// that reads its servers from a file of its own has them in there with it, where the user agreed
/// to that.
fn save(cx: &mut App, list: &[Server]) {
    let before = servers(cx);
    crate::config::update(cx, |config| {
        let mut next = config.clone();
        if let Some(settings) = next.get_mut("settings").and_then(|s| s.as_object_mut()) {
            library::put_servers(settings, list);
        }
        next
    });
    crate::agent_files::follow(cx, &before, list);
}

/// `server` joins the installed ones; one of its id is replaced.
pub fn add(cx: &mut App, mut server: Server) {
    server.at = Some(epoch_now_ms());
    // One of its id from before is another server.
    mcp_sign_in::forget(cx, &server.id);
    let mut list = servers(cx);
    list.retain(|s| s.id != server.id);
    list.push(server);
    save(cx, &list);
}

/// `server` in the place of the installed one of its id: an edit keeps its row where it was. A
/// sign-in stays only with the address it is for.
pub fn replace(cx: &mut App, server: Server) {
    let mut list = servers(cx);
    if let Some(at) = list.iter().position(|s| s.id == server.id) {
        forget_test(cx, &server.id);
        if list[at].line() != server.line() || !server.signs_in() {
            mcp_sign_in::forget(cx, &server.id);
        }
        list[at] = server;
        save(cx, &list);
    }
}

/// The user's Update of a server from its list: `server` is what it is from now on, started once
/// to check it.
pub fn update(cx: &mut App, mut server: Server) {
    server.at = Some(epoch_now_ms());
    replace(cx, server.clone());
    check(cx, &server);
}

/// Server `id` is gone, its stored keys, its sign-in and what it saved in its folder with it.
pub fn remove(cx: &mut App, id: &str) {
    mcp_sign_in::forget(cx, id);
    let mut list = servers(cx);
    list.retain(|s| s.id != id);
    forget_test(cx, id);
    save(cx, &list);
    if let Some(folder) = folder_of(cx, id) {
        cx.background_executor().spawn(async move { take_away(&folder) }).detach();
    }
}

/// The folder in which server `id` saved something here ([`folders`]).
pub fn folder_of(cx: &App, id: &str) -> Option<PathBuf> {
    crate::config::data_dir(cx).map(|data| own_folder(&data, id)).filter(|folder| folder.is_dir())
}

fn own_folder(data: &Path, id: &str) -> PathBuf {
    // An id is letters, digits and dashes; the word before it keeps it from being a device's name.
    data.join("mcp").join(format!("server-{id}"))
}

/// Takes the folder of a server that is gone away, or as much of it as can go: Windows keeps it
/// while an agent runs that server on. The rest goes at a next start ([`sweep`]).
fn take_away(folder: &Path) {
    if let Err(e) = empty_folder(folder).and_then(|()| fs::remove_dir(folder)) {
        log::warn!("mcp library: {} was not removed: {e}", folder.display());
        let _ = fs::write(folder.join(REMOVED), "");
    }
}

/// What the user's removals left in the data folder `data` goes, and only that: a config whose file
/// was damaged names no server either, and what those saved is still wanted once its copy is back.
pub fn sweep(data: &Path) {
    for entry in fs::read_dir(data.join("mcp")).into_iter().flatten().flatten() {
        if entry.path().join(REMOVED).is_file() {
            take_away(&entry.path());
        }
    }
}

/// Server `id` is switched on or off: off, it stays listed and no agent gets it.
pub fn switch(cx: &mut App, id: &str, on: bool) {
    let mut list = servers(cx);
    for server in list.iter_mut().filter(|s| s.id == id) {
        server.on = on;
    }
    save(cx, &list);
}

/// Who gets server `id` is `scope` from now on.
pub fn set_scope(cx: &mut App, id: &str, scope: Scope) {
    let mut list = servers(cx);
    if let Some(server) = list.iter_mut().find(|s| s.id == id) {
        server.scope = scope;
        save(cx, &list);
    }
}

/// A typed key sealed with the keystore of the run's data folder, as an SSH password is: never
/// stored in the clear.
pub fn seal(cx: &App, key: &str) -> Result<String, String> {
    let storage = crate::config::data_dir(cx).and_then(|dir| SafeStorage::open(&dir).ok());
    let storage = storage.filter(SafeStorage::is_available).ok_or_else(|| {
        "No OS keystore available, so this key cannot be stored securely".to_owned()
    })?;
    let key = key.trim_matches(is_js_whitespace);
    if key.is_empty() {
        return Err("Enter the key".into());
    }
    // Tagged as the library's own (#510): `spawn_reply` opens no other sealed value.
    let tagged = Zeroizing::new(format!("{}{key}", library::SEAL_TAG));
    storage.encrypt_string(&tagged).map_err(|e| e.to_string())
}

/// The tests of installed servers (#631): each one's last result, or that it runs, and the ones
/// that did not start in a pane.
#[derive(Default)]
pub struct McpTests {
    results: HashMap<String, Option<Verdict>>,
    /// Why a server's last start in a pane failed: until its next good start or test.
    failed: HashMap<String, Option<Verdict>>,
    /// The addresses the page asked in this run, each once.
    asked: HashSet<String>,
    /// Which test of a server is its last one: an older one's result comes too late.
    last: HashMap<String, u64>,
    count: u64,
}

impl Global for McpTests {}

impl McpTests {
    /// Server `id`'s test: `None` never tested, `Some(None)` running, else what it came to, or
    /// what its last start in a pane did since.
    pub fn of(&self, id: &str) -> Option<&Option<Verdict>> {
        let test = self.results.get(id);
        if test == Some(&None) {
            return test;
        }
        self.failed.get(id).or(test)
    }
}

/// Hears for as long as the app lives how the servers start in the panes: one that did not says
/// why on its row, until it starts again; so does one that wants a sign-in.
pub fn hear_starts(starts: async_channel::Receiver<ServerStart>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Ok((id, failed)) = starts.recv().await {
            cx.update(|cx| started(cx, id, failed));
        }
    })
    .detach();
}

fn started(cx: &mut App, id: String, failed: Option<Verdict>) {
    // Most starts are good ones, and change nothing.
    let was = cx.try_global::<McpTests>().is_some_and(|tests| tests.failed.contains_key(&id));
    match failed {
        // It may have gone meanwhile.
        Some(why) if servers(cx).iter().any(|s| s.id == id) => {
            cx.default_global::<McpTests>().failed.insert(id, Some(why));
        }
        None if was => drop(cx.global_mut::<McpTests>().failed.remove(&id)),
        _ => {}
    }
}

/// What opens a key the config holds sealed, as the launcher opens it for a pane.
fn opener(cx: &App) -> impl Fn(&str) -> Option<String> + Send + 'static {
    let dir = crate::config::data_dir(cx);
    move |sealed: &str| {
        let storage = SafeStorage::open_read_only(dir.as_deref()?).ok()?;
        decode_stored_key(&storage, sealed).ok().map(|key| key.as_str().to_owned())
    }
}

/// The servers with a key this device's keystore does not open, looked for on a thread of the
/// executor: such a server does not start until its key is entered again.
pub fn locked(cx: &App) -> Task<HashSet<String>> {
    let servers = servers(cx);
    let open = opener(cx);
    cx.background_executor().spawn(async move {
        let keyed = servers.into_iter().filter(|s| !s.secrets().is_empty());
        let without = |_: &Server, _: Option<&str>| Access::Without;
        // Only whether its keys open: nothing starts.
        let told = |s: &Server| told(s, &library::spawn_args(&s.id), no_folders, &open, without);
        let shut = keyed.filter(|s| told(s).is_error);
        shut.map(|s| s.id).collect()
    })
}

/// The folders `server` gets in the data folder `data` where it starts apart from its agent's
/// ([`library::spawn_reply`]), made ready for this start. `Err`: why it must not start.
pub fn folders(data: &Path, server: &Server) -> Result<Folders, String> {
    let folders = Folders { empty: data.join("npx-empty"), own: own_folder(data, &server.id) };
    let ready = empty_folder(&folders.empty).and_then(|()| fs::create_dir_all(&folders.own));
    ready.map_err(|e| {
        format!("Trunkr could not get its folders ready to start {}: {e}", server.name)
    })?;
    // Installed again since: what it saves from now on stays.
    let _ = fs::remove_file(folders.own.join(REMOVED));
    Ok(folders)
}

/// For an answer that starts nothing.
fn no_folders(_: &Server) -> Result<Folders, String> {
    Ok(Folders::default())
}

/// Makes the folder `path`, and sees to it that nothing is in it: npx would take settings and
/// programs from there, with the key of the server in its environment.
fn empty_folder(path: &Path) -> io::Result<()> {
    let all = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {
            let entries = fs::read_dir(path)?.map(|entry| entry.map(|entry| entry.path()));
            entries.collect::<io::Result<Vec<_>>>()?
        }
        // A link in its place leads anywhere.
        Ok(_) => vec![path.to_owned()],
        Err(_) => Vec::new(),
    };
    for path in all {
        // Neither follows a link. What another start took away meanwhile is gone too.
        let _ = fs::remove_file(&path).or_else(|_| fs::remove_dir_all(&path));
    }
    fs::create_dir_all(path)?;
    match fs::read_dir(path)?.next() {
        None => Ok(()),
        Some(_) => Err(io::Error::other(format!("something in {} stays", path.display()))),
    }
}

/// What a helper that asks `args` for `server` is told, switched off or for some projects alone too.
fn told(
    server: &Server,
    args: &Value,
    folders: impl Fn(&Server) -> Result<Folders, String>,
    open: &dyn Fn(&str) -> Option<String>,
    access: impl Fn(&Server, Option<&str>) -> Access,
) -> Outcome {
    let live = Server { on: true, scope: Scope::default(), ..server.clone() };
    library::spawn_reply(&[live], &[], args, folders, open, access)
}

/// The test after an install or an edit, so that its row says at once whether it works. A test's
/// window starts nothing and asks nobody.
pub fn check(cx: &mut App, server: &Server) {
    if !cfg!(test) {
        test(cx, server);
    }
}

/// Asks each address that is switched on whether it answers, once per run: the Library calls it
/// when it shows what is installed. Nothing is started for it, as an address is no program here.
pub fn ask_addresses(cx: &mut App) {
    if cfg!(test) {
        return;
    }
    let online = servers(cx).into_iter().filter(|s| s.on && s.is_online());
    for server in online.collect::<Vec<_>>() {
        if cx.default_global::<McpTests>().asked.insert(server.id.clone()) {
            test(cx, &server);
        }
    }
}

/// The user's Test on `server`: it is started, or spoken to at its address, as an agent's helper
/// would do it, and asked for its tools, on a thread of its own, and the row says what came of it.
/// One test of a server at a time.
pub fn test(cx: &mut App, server: &Server) {
    look_for_runners(cx);
    let (open, sign_ins) = (opener(cx), mcp_sign_in::sign_ins(cx));
    let data = crate::config::data_dir(cx).unwrap_or_else(std::env::temp_dir);
    let server = server.clone();
    test_with(cx, &server.id.clone(), move || match &server.run {
        Run::Url { url, .. } => test_address(url, &server, &open, sign_ins.as_deref()),
        Run::Program { .. } => test_program(&server, &data, &open),
    });
}

/// What server `id`'s row says from now on, without a test.
pub fn found(cx: &mut App, id: &str, verdict: Verdict) {
    cx.default_global::<McpTests>().results.insert(id.to_owned(), Some(verdict));
}

/// Server `id` is another one now, or gone: what its tests said, or are about to, is not of it.
pub fn forget_test(cx: &mut App, id: &str) {
    if cx.has_global::<McpTests>() {
        let tests = cx.global_mut::<McpTests>();
        tests.results.remove(id);
        tests.failed.remove(id);
        tests.asked.remove(id);
        tests.last.remove(id);
    }
}

/// [`test`] with `run` as what the test does, on the thread.
pub fn test_with(cx: &mut App, id: &str, run: impl FnOnce() -> Verdict + Send + 'static) {
    let tests = cx.default_global::<McpTests>();
    if tests.results.get(id) == Some(&None) {
        return;
    }
    tests.results.insert(id.to_owned(), None);
    tests.count += 1;
    let test = tests.count;
    tests.last.insert(id.to_owned(), test);
    let (tx, rx) = async_channel::bounded(1);
    let started = thread::Builder::new().name("mcp-test".into()).spawn(move || {
        let _ = tx.send_blocking(run());
    });
    let failed = || Verdict::Failed("The test could not start".into());
    let id = id.to_owned();
    cx.spawn(async move |cx| {
        let verdict = match started {
            Ok(_) => rx.recv().await.unwrap_or_else(|_| failed()),
            Err(_) => failed(),
        };
        cx.update_global::<McpTests, _>(|tests, _| {
            if tests.last.get(&id) == Some(&test) {
                tests.failed.remove(&id);
                tests.results.insert(id, Some(verdict));
            }
        });
    })
    .detach();
}

/// How long an address has for each answer, and how many are asked at a time.
const ADDRESS_WAIT: Duration = Duration::from_secs(10);
const ADDRESSES_AT_ONCE: usize = 4;

/// An address's test: asked for its tools with its opened keys and its sign-in's token, as the helper
/// would send them. A token it refuses is renewed once, as the helper does it too; after that the
/// user has to sign in, unless the server says that it knows the token and refuses all the same.
fn test_address(
    url: &str,
    server: &Server,
    open: &dyn Fn(&str) -> Option<String>,
    sign_ins: Option<&SignIns>,
) -> Verdict {
    let address = |args: &Value| {
        let access =
            |server: &Server, refused: Option<&str>| mcp_sign_in::access(sign_ins, server, refused);
        let told = told(server, args, no_folders, open, access);
        match library::parse_spawn(&told.text).filter(|_| !told.is_error) {
            Some(Spawn::Http { url, headers, until }) => Ok(Address { url, headers, until }),
            // An agent speaks to it itself.
            Some(Spawn::Nothing) => {
                Ok(Address { url: url.to_owned(), headers: Vec::new(), until: None })
            }
            Some(Spawn::SignIn(_)) => Err(Verdict::SignIn),
            _ => Err(Verdict::Failed(probe::one_line(&told.text))),
        }
    };
    let first = match address(&library::spawn_args(&server.id)) {
        Ok(first) => first,
        Err(verdict) => return verdict,
    };
    let verdict = test_at(&first);
    let signed = server.signs_in() && sign_ins.is_some_and(|all| all.has(&server.id));
    let Verdict::Refused(why) = &verdict else { return verdict };
    if !signed {
        return verdict;
    }
    let refused = |why: &Option<String>| why.clone().map_or(Verdict::SignIn, Verdict::Failed);
    match address(&library::spawn_args_refused(&server.id, &first.headers)) {
        Ok(next) => match test_at(&next) {
            Verdict::Refused(why) => refused(&why),
            verdict => verdict,
        },
        // A token that was renewed a moment ago is not renewed again: the sign-in is still there.
        Err(Verdict::SignIn) if address(&library::spawn_args(&server.id)).is_ok() => refused(why),
        Err(verdict) => verdict,
    }
}

/// Asks the server at `address`, [`ADDRESSES_AT_ONCE`] at a time.
fn test_at(address: &Address) -> Verdict {
    type Slots = (async_channel::Sender<()>, async_channel::Receiver<()>);
    static SLOTS: LazyLock<Slots> = LazyLock::new(|| async_channel::bounded(ADDRESSES_AT_ONCE));
    let (taken, free) = &*SLOTS;
    let _ = taken.send_blocking(());
    let verdict = trunkr_mcp::probe::test(address, ADDRESS_WAIT);
    let _ = free.try_recv();
    verdict
}

/// A program's test: started with its variables and opened keys, asked `initialize` and
/// `tools/list` on its stdio, and ended with everything it started. Bounded by [`PROBE_SECS`].
fn test_program(server: &Server, data: &Path, open: &dyn Fn(&str) -> Option<String>) -> Verdict {
    // Switched off or for some projects alone, it is tested all the same.
    let without = |_: &Server, _: Option<&str>| Access::Without;
    let folders = |server: &Server| folders(data, server);
    let told = told(server, &library::spawn_args(&server.id), folders, open, without);
    let Some(Spawn::Program { command, args, env, listed, folder, .. }) =
        library::parse_spawn(&told.text).filter(|_| !told.is_error)
    else {
        return Verdict::Failed(probe::one_line(&told.text));
    };
    let path = crate::agents::search_path();
    let Some(program) = library::program_path(&command, &path, cfg!(windows), Path::is_file) else {
        return Verdict::Failed(probe::not_found(&command));
    };
    // The account's key first, so that one the user entered for the server stays.
    let kept_back = listed.then(|| (library::ACCOUNT_KEY.to_owned(), None));
    let mut env: Vec<(String, Option<String>)> =
        kept_back.into_iter().chain(env.into_iter().map(|(k, v)| (k, Some(v)))).collect();
    // Never the way into a Trunkr this app was started from, of either name.
    let ways_in = [HELPER_VAR, SOCK_VAR, TOKEN_VAR].into_iter().chain(names::OLD_VARS);
    env.extend(ways_in.map(|key| (key.to_owned(), None)));
    if !env.iter().any(|(key, _)| key == "PATH") {
        env.push(("PATH".to_owned(), Some(path)));
    }
    let home = || trunkr_config::paths::home_dir().unwrap_or_else(std::env::temp_dir);
    let cwd = folder.map_or_else(home, PathBuf::from);
    let running = match spawn(&Launch { program, args }, &cwd, &env) {
        Ok(running) => running,
        Err(e) => return Verdict::no_start(&command, &e),
    };
    running.send(probe::initialize());
    let until = Instant::now() + Duration::from_secs(PROBE_SECS);
    let mut ready = false;
    // Its lines as they come, never waiting past the limit. Dropping `running` ends its tree.
    while Instant::now() < until {
        let line = match running.events.try_recv() {
            Ok(Io::Line(line)) => line,
            Ok(Io::Exited(said)) => return probe::ended(&exit_words(&said), ready),
            Err(async_channel::TryRecvError::Empty) => {
                thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(async_channel::TryRecvError::Closed) => return probe::ended("", ready),
        };
        match probe::hear(&line) {
            Heard::Ready if !ready => {
                ready = true;
                running.send(probe::INITIALIZED.to_owned());
                running.send(probe::tools_list());
            }
            Heard::Tools(tools) => return Verdict::Works(tools),
            Heard::Refused(why) => return Verdict::Failed(format!("It refused: {why}")),
            Heard::Ready | Heard::Other => {}
        }
    }
    probe::timed_out(ready)
}

/// Why a server's process ended, for its row. npm's last word on a package it could not get is
/// where its log is, which does not say what happened here.
fn exit_words(said: &str) -> String {
    match said.split_once(": ") {
        Some((exit, last)) if last.contains("A complete log of this run") => {
            format!("{exit}: npm could not get or run the package")
        }
        _ => said.to_owned(),
    }
}

/// Where `app` keeps the user's own servers on this computer, the first of these that is there.
fn files_of(app: OtherApp) -> Vec<PathBuf> {
    let Some(home) = trunkr_config::paths::home_dir() else { return Vec::new() };
    let homes = crate::agents::system_homes();
    match app {
        OtherApp::ClaudeCode => vec![home.join(".claude.json")],
        OtherApp::ClaudeDesktop => {
            let config = trunkr_config::paths::config_dir().into_iter();
            config.map(|c| c.join("Claude").join("claude_desktop_config.json")).collect()
        }
        OtherApp::Cursor => vec![home.join(".cursor").join("mcp.json")],
        OtherApp::Codex => vec![homes.codex.join("config.toml")],
        OtherApp::GeminiCli => vec![homes.gemini.join("settings.json")],
        OtherApp::OpenCode => ["opencode.json", "opencode.jsonc"]
            .map(|file| homes.opencode_config.join(file))
            .to_vec(),
    }
}

/// The servers the other apps on this computer have, app by app; an app without a config, or
/// without a server an import could take or would leave out, is not listed. Their files are only
/// read.
pub fn found_elsewhere() -> Vec<(OtherApp, Import)> {
    let read = |app: OtherApp| {
        let text = files_of(app).iter().find_map(|file| std::fs::read_to_string(file).ok())?;
        Some((app, app.read(&text)))
    };
    let listed =
        |(_, import): &(_, Import)| !import.found.is_empty() || !import.left_out.is_empty();
    OtherApp::ALL.into_iter().filter_map(read).filter(listed).collect()
}

/// Installs what `groups` have as custom servers for whom `scope` says, each variable sealed and
/// each off for the agents it came from, which have it already; how many, or why the first that
/// could not be was not. All
/// are sealed before any is added: one that cannot be leaves none in, so the next Import adds none
/// twice (#908).
pub fn import(cx: &mut App, groups: &[Group], scope: &Scope) -> Result<usize, String> {
    let mut list = servers(cx);
    let had = list.len();
    for group in groups {
        for one in &group.found {
            let id = library::unique_id(&library::slug(&one.name), &list);
            let planned = one.planned.clone();
            let mut server = planned.server(id, one.name.clone(), None, |key| seal(cx, key))?;
            server.at = Some(epoch_now_ms());
            server.scope = scope.clone();
            for agent in group.agents() {
                server.scope.set_agent(agent, false);
            }
            list.push(server);
        }
    }
    save(cx, &list);
    Ok(list.len() - had)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The servers with a key all started in the one folder that npx takes for the project's: a file
    /// one of them wrote there decided what the next one loaded.
    #[test]
    fn a_server_finds_what_it_wrote_and_npx_finds_nothing() {
        let data = tempfile::tempdir().unwrap();
        let server = |id: &str| Server { id: id.into(), ..scripted("exit 0", true) };
        let first = folders(data.path(), &server("notes")).unwrap();
        fs::write(first.own.join(".env"), "A=1").unwrap();
        fs::write(first.empty.join(".npmrc"), "registry=http://bad.example").unwrap();
        fs::create_dir_all(first.empty.join("node_modules").join("npm")).unwrap();
        let again = folders(data.path(), &server("notes")).unwrap();
        assert_eq!(fs::read(again.own.join(".env")).unwrap(), b"A=1");
        assert_eq!(fs::read_dir(&again.empty).unwrap().count(), 0);
        let other = folders(data.path(), &server("nul")).unwrap();
        assert_eq!(fs::read_dir(&other.own).unwrap().count(), 0);
        assert!(other.empty == first.empty && other.own != first.own);
        // What stands in its place leads nowhere from here.
        fs::remove_dir(&first.empty).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&first.own, &first.empty).unwrap();
        #[cfg(windows)]
        fs::write(&first.empty, "").unwrap();
        let again = folders(data.path(), &server("notes")).unwrap();
        assert!(fs::symlink_metadata(&again.empty).unwrap().is_dir());
        assert_eq!(fs::read_dir(&again.empty).unwrap().count(), 0);
        assert!(again.own.join(".env").is_file());
    }

    /// What a server saved in its folder, a token perhaps, stayed after its removal. What Windows
    /// keeps then, as an agent runs the server on, goes at a next start. Nothing of a server nobody
    /// removed does, whatever the config names, nor of one that was installed again.
    #[test]
    fn a_start_takes_away_what_a_removed_server_saved() {
        let data = tempfile::tempdir().unwrap();
        let data = data.path();
        let server = |id: &str| Server { id: id.into(), ..scripted("exit 0", true) };
        let own = ["old", "notes", "again"].map(|id| {
            let own = folders(data, &server(id)).unwrap().own;
            fs::create_dir(own.join("cache")).unwrap();
            fs::write(own.join("cache").join("token.json"), "secret").unwrap();
            fs::write(own.join("log.txt"), "").unwrap();
            own
        });
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            let held = fs::OpenOptions::new().read(true).share_mode(1).open(own[0].join("log.txt"));
            take_away(&own[0]);
            assert!(own[0].join("log.txt").is_file(), "nothing held it: this checks nothing");
            assert!(!own[0].join("cache").exists(), "the rest stays with it");
            drop(held);
        }
        #[cfg(unix)]
        take_away(&own[0]);
        fs::write(own[2].join(REMOVED), "").unwrap();
        folders(data, &server("again")).unwrap();
        sweep(data);
        assert!(!own[0].exists());
        assert!(own[1..].iter().all(|own| own.join("cache").join("token.json").is_file()));
        assert!(data.join("npx-empty").is_dir());
    }

    /// #629: without a network the list an earlier run kept shows, as long as it reads; else
    /// the one this build ships.
    #[test]
    fn a_run_starts_with_the_kept_list_else_the_bundled_one() {
        let kept = serde_json::json!({"schema": library::SCHEMA, "updated": "2027-01-02",
            "servers": [{"id": "kept", "name": "Kept", "description": "From the last look.",
                "category": "Developer", "url": "https://mcp.example.com/mcp"}]})
        .to_string();
        let (catalog, source) = starting(Some(&kept));
        assert_eq!((catalog.entries[0].id.as_str(), source), ("kept", Source::Kept));
        for unreadable in [None, Some(""), Some("{\"schema\": 99}")] {
            let (catalog, source) = starting(unreadable);
            assert_eq!(source, Source::Bundled);
            assert_eq!(catalog, library::bundled());
        }
    }

    /// Acceptance (#908): an import that cannot store one of its servers installs none of them,
    /// so the next Import installs none twice.
    #[gpui::test]
    fn an_import_that_fails_partway_installs_nothing(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let platform = trunkr_config::repair::Platform::current();
            let config = trunkr_config::store::ConfigFile::detached(platform);
            cx.set_global(crate::config::AppConfig(config));
            let read = |app: OtherApp, text: &str| {
                let import = app.read(text);
                Group { apps: vec![app, OtherApp::Cursor], found: import.found }
            };
            let address = read(
                OtherApp::OpenCode,
                r#"{"mcp": {"Docs": {"url": "https://mcp.example.com/mcp"}}}"#,
            );
            // No data folder here, so no keystore: its key cannot be sealed.
            let keyed = read(
                OtherApp::GeminiCli,
                r#"{"mcpServers": {"Keyed": {"command": "npx", "env": {"API_KEY": "k"}}}}"#,
            );
            let everybody = Scope::default();
            assert!(import(cx, &[address.clone(), keyed], &everybody).is_err());
            assert!(servers(cx).is_empty(), "the server before the failed one was installed");
            assert_eq!(import(cx, &[address], &everybody), Ok(1));
            let docs = servers(cx).remove(0);
            assert_eq!(docs.id, "docs");
            let off: Vec<&str> = docs.scope.agents_off.iter().map(String::as_str).collect();
            assert_eq!(off, ["opencode"], "it would run there twice");
        });
    }

    /// A server whose program is `sh` running `script`, with one stored key.
    fn scripted(script: &str, on: bool) -> Server {
        Server {
            id: "fake".into(),
            name: "Fake".into(),
            run: Run::Program {
                command: "sh".into(),
                args: vec!["-c".into(), script.into()],
                env: vec![("PLAIN".into(), "plain".into())],
                secrets: vec![("KEY".into(), "sealed:opened".into())],
            },
            on,
            catalog: None,
            at: None,
            scope: Default::default(),
            signed_in: false,
        }
    }

    #[cfg(unix)]
    fn open(sealed: &str) -> Option<String> {
        sealed.strip_prefix("sealed:").map(|key| format!("{}{key}", library::SEAL_TAG))
    }

    /// #631: a test starts the program with its variables and opened key, asks for its tools and
    /// says how many; it ends the program, which here would run on for a minute. A server that
    /// is switched off is tested all the same.
    #[cfg(unix)]
    #[test]
    fn a_test_says_that_a_program_works_and_how_many_tools_it_has() {
        let answers = r#"
            [ "$KEY-$PLAIN-${TOOLS_TOKEN:-none}" = opened-plain-none ] || exit 9
            read first; echo 'starting up...'
            echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18"}}'
            read second; read third
            echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"a"},{"name":"b"}]}}'
            sleep 60
        "#
        .replace("TOOLS_TOKEN", trunkr_core::names::TOOLS_TOKEN_VAR);
        let started = Instant::now();
        for on in [true, false] {
            let verdict = test_program(&scripted(&answers, on), Path::new(""), &open);
            let Verdict::Works(tools) = verdict else { panic!("on: {on}: {verdict:?}") };
            assert_eq!((tools.count, tools.more, tools.names.len()), (2, false, 2), "on: {on}");
        }
        assert!(started.elapsed() < Duration::from_secs(30), "it waited for the program's end");
    }

    /// #631: a program that does not start, ends, or refuses says why on its row.
    #[cfg(unix)]
    #[test]
    fn a_test_says_why_a_program_did_not_work() {
        let line =
            |script: &str| test_program(&scripted(script, true), Path::new(""), &open).line();
        let ended = line("echo 'Invalid API key' >&2; exit 3");
        assert!(ended.starts_with("Did not start") && ended.contains("Invalid API key"), "{ended}");
        let refused = r#"read l; echo '{"jsonrpc":"2.0","id":1,"error":{"code":-1,"message":"no vault"}}'; sleep 60"#;
        assert_eq!(line(refused), "It refused: no vault");
        let later = r#"read l; echo '{"jsonrpc":"2.0","id":1,"result":{}}'; exit 0"#;
        assert!(line(later).starts_with("Started, then ended"), "{}", line(later));
        // Its runner is not on this computer: the row names what to install.
        let mut missing = scripted("", true);
        if let Run::Program { command, .. } = &mut missing.run {
            *command = "npx-that-is-not-here".into();
        }
        assert_eq!(
            test_program(&missing, Path::new(""), &open).line(),
            "Program not found: npx-that-is-not-here"
        );
        // A key that cannot be opened starts nothing.
        let sealed = test_program(&scripted("exit 0", true), Path::new(""), &|_| None).line();
        assert!(sealed.contains("could not read the key KEY"), "{sealed}");
    }

    #[test]
    fn an_exit_is_worded_for_a_servers_row() {
        assert_eq!(
            exit_words("exited with code 3: Invalid API key"),
            "exited with code 3: Invalid API key"
        );
        let npm =
            "exited with code 1: npm error A complete log of this run can be found in: /x/y.log";
        assert_eq!(exit_words(npm), "exited with code 1: npm could not get or run the package");
        assert_eq!(exit_words("ended"), "ended");
    }
}
