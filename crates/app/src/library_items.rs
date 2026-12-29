//! The library's skills and Claude Code plugins in the app (#637, flag `MCP_LIBRARY`; the rules
//! are `trunkr_core::library_items`'): the lists the Library shows, an install, and what is
//! installed in the config and in the data folder.
//!
//! The lists are the ones this build ships until the first look, which happens when the
//! library's page opens (with the servers' list, once per run) and on Refresh. An install runs
//! on a thread of its own ([`fetch_into`]): the entry's manifest from the list's website, then
//! every file from GitHub at the entry's commit, each taken only at the size and the hash the
//! manifest names. The files gather in a folder beside their place and are moved there whole,
//! so a failed install leaves nothing, and what was there before stays until the new is whole and
//! comes back when that cannot take its place.
//!
//! A project that gets some of the skills names a folder with copies of those ([`skills_folder`]):
//! Claude Code loads a plugin folder whole. The copy other agents read is `crate::shared_skills`'.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use gpui::{App, Global, Task};
use sha2::{Digest, Sha256};
use trunkr_config::atomic::write_atomic;
use trunkr_config::paths::home_dir;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::library_items::{
    self as items, Catalog, Installed, Item, Kind, MAX_CATALOG, MAX_MANIFEST, skills_plugin_json,
};
use trunkr_core::library_scope::Scope;
use trunkr_update::updater::{Fetch, HttpFetch};

/// The lists the Library shows, and the installs under way.
pub struct Lists {
    pub skills: Catalog,
    pub plugins: Catalog,
    /// A look at the website is under way.
    pub looking: bool,
    /// The lists shown are the website's (this run's look, or one an earlier run kept).
    pub fetched: bool,
    /// The last look brought no list that reads.
    pub failed: bool,
    /// An install under way (`None`), or why the last one of an entry failed.
    busy: HashMap<(Kind, String), Option<String>>,
    /// The entries the user removed while an install of theirs ran on: what it brings goes again.
    dropped: HashSet<(Kind, String)>,
}

impl Global for Lists {}

impl Lists {
    pub fn of(&self, kind: Kind) -> &Catalog {
        // The gallery's themes are `crate::gallery`'s list, not one of these.
        static NONE: Catalog = Catalog { updated: String::new(), items: Vec::new() };
        match kind {
            Kind::Skill => &self.skills,
            Kind::Plugin => &self.plugins,
            Kind::Theme => &NONE,
        }
    }

    /// Entry `id`'s install: `None` none, `Some(None)` under way, else why it failed.
    pub fn install_of(&self, kind: Kind, id: &str) -> Option<&Option<String>> {
        self.busy.get(&(kind, id.to_owned()))
    }
}

/// Where the lists and the manifests are fetched from. A debug build takes another site (a test
/// one, which may be `http://` on this computer); what ships asks the website only.
pub fn site() -> String {
    let test = std::env::var("TRUNKR_LIBRARY_URL").ok().filter(|u| !u.is_empty());
    test.filter(|_| cfg!(debug_assertions)).unwrap_or_else(|| items::SITE.into())
}

fn kept_file(cx: &App, kind: Kind) -> Option<PathBuf> {
    crate::config::data_dir(cx).map(|dir| dir.join(kind.catalog_file()))
}

/// The library's page opened: the lists are there from now on (the kept ones, else the bundled
/// ones), and the website is looked at once.
pub fn open(cx: &mut App) {
    if cx.has_global::<Lists>() {
        return;
    }
    // A list an earlier version fetched is not read either while lists are not fetched.
    let kept = |kind: Kind| {
        let file = kept_file(cx, kind).filter(|_| trunkr_core::mcp_library::FETCH_LISTS);
        let list = file.and_then(|file| fs::read_to_string(file).ok());
        list.and_then(|list| items::parse_catalog(kind, &list))
    };
    let (skills, plugins) = (kept(Kind::Skill), kept(Kind::Plugin));
    let fetched = skills.is_some() && plugins.is_some();
    cx.set_global(Lists {
        skills: skills.unwrap_or_else(|| items::bundled(Kind::Skill)),
        plugins: plugins.unwrap_or_else(|| items::bundled(Kind::Plugin)),
        looking: false,
        fetched,
        failed: false,
        busy: HashMap::new(),
        dropped: HashSet::new(),
    });
    // A test's window never asks the network.
    if trunkr_core::mcp_library::FETCH_LISTS && !cfg!(test) {
        refresh(cx);
    }
}

/// The user's Refresh, and the page's first opening: one look at the website for both lists.
pub fn refresh(cx: &mut App) {
    let site = site();
    look(cx, move |kind| HttpFetch::new().text(&items::catalog_url(&site, kind), MAX_CATALOG));
}

/// One look: `fetch` (on a thread of its own) brings a list's text, or nothing. Lists that read
/// are shown and kept in the data folder; anything else leaves what is shown.
pub fn look(cx: &mut App, fetch: impl Fn(Kind) -> Option<String> + Send + 'static) {
    if !cx.has_global::<Lists>() || cx.global::<Lists>().looking {
        return;
    }
    cx.global_mut::<Lists>().looking = true;
    let files = [Kind::Skill, Kind::Plugin].map(|kind| (kind, kept_file(cx, kind)));
    let (tx, rx) = async_channel::bounded(1);
    let spawned = thread::Builder::new().name("library-lists".into()).spawn(move || {
        let read = files.map(|(kind, file)| {
            let list = fetch(kind)?;
            let catalog = items::parse_catalog(kind, &list)?;
            // Kept for the next start; a folder that cannot be written costs only that.
            if let Some(Err(e)) = file.map(|file| write_atomic(&file, list.as_bytes())) {
                log::warn!("library: the {} list was not kept: {e}", kind.plural());
            }
            Some(catalog)
        });
        let _ = tx.send_blocking(read);
    });
    if spawned.is_err() {
        cx.global_mut::<Lists>().looking = false;
        return;
    }
    cx.spawn(async move |cx| {
        let read = rx.recv().await.ok();
        cx.update_global::<Lists, _>(|lists, _| {
            lists.looking = false;
            let [skills, plugins] = read.unwrap_or([None, None]);
            lists.failed = skills.is_none() || plugins.is_none();
            lists.fetched |= skills.is_some() && plugins.is_some();
            if let Some(skills) = skills {
                lists.skills = skills;
            }
            if let Some(plugins) = plugins {
                lists.plugins = plugins;
            }
        });
    })
    .detach();
}

/// The skills or plugins installed on this device.
pub fn installed(cx: &App, kind: Kind) -> Vec<Installed> {
    items::installed(crate::config::settings(cx), kind)
}

pub(crate) fn save(cx: &mut App, kind: Kind, list: &[Installed]) {
    crate::config::set_setting(cx, kind.key(), items::to_setting(list));
}

/// A script (`#!`) or a plugin's program (`bin/`) is installed runnable on macOS and Linux
/// (#908): the manifest carries no mode, and a plain write leaves the umask's 0644.
#[cfg(unix)]
fn runnable(kind: Kind, place: &Path, path: &str, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    // The gallery's files are read, never run as programs.
    if kind == Kind::Theme {
        return Ok(());
    }
    if bytes.starts_with(b"#!") || path.starts_with("bin/") {
        fs::set_permissions(place, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn runnable(_: Kind, _: &Path, _: &str, _: &[u8]) -> std::io::Result<()> {
    Ok(())
}

/// Takes `folder` away. A skill's folder that cannot go (Windows, while a program holds a file
/// in it) loses its `SKILL.md` at least: every skill is part of one plugin folder, and without
/// it no pane's Claude Code loads what is left (#908).
fn take_away(folder: &Path, kind: Kind) {
    let gone = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    let Err(e) = fs::remove_dir_all(folder) else { return };
    if gone(&e) {
        return;
    }
    log::warn!("library: {} was not removed: {e}", folder.display());
    if kind == Kind::Skill
        && let Err(e) = fs::remove_file(folder.join("SKILL.md"))
        && !gone(&e)
    {
        log::warn!("library: the SKILL.md in {} was not removed: {e}", folder.display());
    }
}

/// The skills' folders in the data folder `data` that no installed skill names (#908): what a
/// removal could not take away. Only at the start, before an install can be under way.
pub fn sweep(data: &Path, skills: &[Installed]) {
    let root = items::skills_dir(data).join("skills");
    for entry in fs::read_dir(&root).into_iter().flatten().flatten() {
        let named = entry.file_name().to_str().is_some_and(|n| skills.iter().any(|s| s.dir == n));
        if !named && entry.file_type().is_ok_and(|t| t.is_dir()) {
            take_away(&entry.path(), Kind::Skill);
        }
    }
}

/// What the start's [`sweep`] goes by: the data folder and the skills the config lists. Nothing
/// while the config in use is not the file (unreadable at the start, or replaced by the
/// defaults): its empty list would take every installed skill away.
fn sweep_plan(cx: &App) -> Option<(PathBuf, Vec<Installed>)> {
    let config = cx.try_global::<crate::config::AppConfig>()?;
    if config.0.fallback != trunkr_config::store::Fallback::None {
        return None;
    }
    Some((crate::config::data_dir(cx)?, installed(cx, Kind::Skill)))
}

/// Whether `name` is a folder's that an install gathered or moved aside ([`beside`]).
fn is_leftover(name: &str) -> bool {
    let rest = name.strip_prefix('.').unwrap_or_default();
    let cut = [PART, OLD].iter().find_map(|mark| rest.rsplit_once(&format!(".{mark}-")));
    let numbers = |tail: &str| {
        tail.split_once('-').is_some_and(|(pid, stamp)| {
            [pid, stamp].iter().all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
    };
    cut.is_some_and(|(of, tail)| items::id_ok(of) && numbers(tail))
}

/// The folders of an install the app ended in, and of what an update replaced.
pub(crate) fn leftovers(data: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(data).into_iter().flatten().flatten();
    let ours = entries.filter(|entry| {
        entry.file_name().to_str().is_some_and(is_leftover)
            && entry.file_type().is_ok_and(|t| t.is_dir())
    });
    ours.map(|entry| entry.path()).collect()
}

/// The folders for some of the skills go at a start, each made again at the first pane that needs
/// it: not while a terminal runs on from the last run, whose agents may name one. Only out of the
/// way here, before the first pane starts; [`leftovers`] takes them away.
fn put_sets_aside(data: &Path) {
    let sets = items::sets_dir(data);
    if sets.is_dir()
        && !crate::holders::any_runs(data)
        && let Err(e) = fs::rename(&sets, beside(&sets, OLD))
    {
        log::warn!("library: {} was not moved aside: {e}", sets.display());
    }
}

/// [`sweep`] for this run's data folder, on a thread of its own, the MCP servers' folders with it,
/// and the skills' plugin as this build names it: an older one's manifest has the app's former name.
pub fn sweep_at_start(cx: &App) {
    let Some((data, skills)) = sweep_plan(cx) else { return };
    put_sets_aside(&data);
    let mut left = leftovers(&data);
    // What a copy for the other agents left beside their folder.
    left.extend(home_dir().map(|home| leftovers(&home.join(".agents"))).unwrap_or_default());
    let swept = move || {
        for folder in left {
            if let Err(e) = fs::remove_dir_all(&folder) {
                log::warn!("library: {} was not removed: {e}", folder.display());
            }
        }
        sweep(&data, &skills);
        crate::mcp_library::sweep(&data);
        if !skills.is_empty()
            && let Err(e) = skills_plugin(&data)
        {
            log::warn!("library: the skills' plugin was not written: {e}");
        }
    };
    if thread::Builder::new().name("library-sweep".into()).spawn(swept).is_err() {
        log::warn!("library: the skills folder was not swept");
    }
}

/// The lowercase hex of `bytes`' SHA-256.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// What a folder of an install that gathers is marked with, and one that was moved aside.
pub(crate) const PART: &str = "part";
pub(crate) const OLD: &str = "old";

/// A place for a folder of an install of `target`, with a name no other has: in the data folder
/// beside the library's own folders, so one that an ended app left is never in a folder Claude Code
/// loads (beside a skill's `target`, it would be).
fn beside(target: &Path, mark: &str) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let beside = target
        .ancestors()
        .find(|dir| items::is_library_root(dir))
        .and_then(Path::parent)
        .or(target.parent());
    stamped(beside.unwrap_or(target), &name, mark)
}

/// A place in `folder` for a folder of the entry `name`, with a name no other has.
pub(crate) fn stamped(folder: &Path, name: &str, mark: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    folder.join(format!(".{name}.{mark}-{}-{stamp}", std::process::id()))
}

/// Held while a folder of the library is put in place, and while a set of skills is copied: the
/// copy is of the old or of the new, never of both.
pub(crate) fn placing() -> MutexGuard<'static, ()> {
    static PLACING: Mutex<()> = Mutex::new(());
    PLACING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Moves the whole new folder `staging` to `target`. What was there stays until then and comes
/// back when the new one cannot take its place. `Err`: why, as the user reads it.
fn put_in_place(staging: &Path, target: &Path) -> Result<(), String> {
    let _placing = placing();
    let failed = |e: std::io::Error, said: &str| {
        log::warn!("library: {} was not put in place: {e}", target.display());
        said.to_owned()
    };
    let other = "Its folder could not be put in place.";
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| failed(e, other))?;
    }
    if !target.exists() {
        return fs::rename(staging, target).map_err(|e| failed(e, other));
    }
    // Windows moves no folder in which a program has a file open.
    let old = beside(target, OLD);
    let busy = "Close the agents that use it, then try again.";
    fs::rename(target, &old).map_err(|e| failed(e, busy))?;
    if let Err(e) = fs::rename(staging, target) {
        let _ = fs::rename(&old, target);
        return Err(failed(e, other));
    }
    drop(_placing);
    // What is left of it goes at the next start.
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

/// A copy of the folder `from`, its files and folders only.
pub(crate) fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (kind, place) = (entry.file_type()?, to.join(entry.file_name()));
        if kind.is_dir() {
            copy_folder(&entry.path(), &place)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), place)?;
        }
    }
    Ok(())
}

/// The plugin folder a pane names for the skills `chosen`, which are among `all` that are
/// installed: the shared one for all of them, else one with copies of these, made at the first pane
/// that needs it. A skill whose files are not there is left out. `None`: without a skill, and where
/// the copies could not be made, as a pane is never given one that is not for its project.
pub fn skills_folder(data: &Path, all: usize, chosen: &[Installed]) -> Option<PathBuf> {
    if chosen.len() == all {
        return Some(items::skills_dir(data)).filter(|dir| all > 0 && dir.is_dir());
    }
    let there: Vec<&Installed> = chosen.iter().filter(|s| s.folder(data).is_dir()).collect();
    let set = items::set_dir(data, &there);
    if there.is_empty() || set.is_dir() {
        return (!there.is_empty()).then_some(set);
    }
    let staging = beside(&set, PART);
    let _placing = placing();
    let made = (|| {
        write_plugin_json(&staging)?;
        for skill in &there {
            copy_folder(&skill.folder(data), &staging.join("skills").join(&skill.dir))?;
        }
        fs::rename(&staging, &set)
    })();
    if let Err(e) = &made {
        log::warn!("library: the project's skills were not put in place: {e}");
        let _ = fs::remove_dir_all(&staging);
    }
    made.ok().map(|()| set)
}

/// Fetches `item` into `target`: its manifest from `site`, then every file the manifest names
/// from GitHub at the entry's commit, through `fetch`. A file is taken only at the size and the
/// hash the manifest says. `Err`: why nothing was installed; `target` is then as it was, and
/// nothing else is left.
pub fn fetch_into(fetch: &dyn Fetch, site: &str, item: &Item, target: &Path) -> Result<(), String> {
    // The manifest this build pinned, byte for byte: the website's word alone is not taken. Kept
    // by its hash first, so a list rebuilt for a later release still serves it (#905); then the
    // current list's, which is the same until then.
    let urls = [items::pinned_manifest_url(site, item), items::manifest_url(site, item)];
    let mut answered = false;
    let manifest = urls.iter().find_map(|url| {
        let text = fetch.text(url, MAX_MANIFEST)?;
        answered = true;
        (sha256_hex(text.as_bytes()) == item.manifest).then_some(text)
    });
    let Some(manifest) = manifest else {
        return Err(match answered {
            true => format!(
                "The list's manifest for {} is not the one this version of Trunkr knows: \
                 nothing was installed.",
                item.name
            ),
            false => "The list's website did not answer: an install needs it. Nothing was \
                      installed."
                .to_owned(),
        });
    };
    let files = items::parse_manifest(item, &manifest)?;
    let staging = beside(target, PART);
    let gathered = (|| {
        for file in &files {
            // The gallery's picture is the website's: never fetched here.
            if item.kind == Kind::Theme && file.path == trunkr_core::gallery::PREVIEW_PNG {
                continue;
            }
            let refused = |why: &str| format!("{} {why}: nothing was installed.", file.path);
            let url = items::file_url(item, file).ok_or_else(|| refused("has no address"))?;
            let mut bytes = Vec::with_capacity(file.size as usize);
            // At most the size the list says: a longer file is refused whole, never cut to fit.
            let whole = fetch.download(&url, &mut bytes, file.size, &mut |_| {});
            if !whole {
                return Err(refused(
                    "could not be fetched from GitHub, or is bigger than the list says",
                ));
            }
            if bytes.len() as u64 != file.size || sha256_hex(&bytes) != file.sha256 {
                return Err(refused("is not the file the list names"));
            }
            let place = staging.join(&file.path);
            let written = place.parent().map_or(Ok(()), fs::create_dir_all);
            let written = written.and_then(|()| fs::write(&place, &bytes));
            written.and_then(|()| runnable(item.kind, &place, &file.path, &bytes)).map_err(
                |e| {
                    log::warn!("library: {} was not written: {e}", place.display());
                    refused("could not be written")
                },
            )?;
        }
        // The dialog showed what the list says it runs: more than that is refused.
        let read = |path: &str| fs::read(staging.join(path)).ok();
        match items::undeclared(item, &files, &read) {
            Some(what) => Err(format!(
                "{} brings {what} the list does not name: nothing was installed.",
                item.name
            )),
            None => Ok(()),
        }
    })();
    let placed = gathered.and_then(|()| put_in_place(&staging, target));
    if placed.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    placed
}

/// The manifest of the plugin that holds the skills, written when it is missing or differs.
fn skills_plugin(data: &Path) -> std::io::Result<()> {
    write_plugin_json(&items::skills_dir(data))
}

fn write_plugin_json(folder: &Path) -> std::io::Result<()> {
    let file = folder.join(".claude-plugin").join("plugin.json");
    let manifest = skills_plugin_json();
    if fs::read(&file).is_ok_and(|b| b == manifest.as_bytes()) {
        return Ok(());
    }
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    write_atomic(&file, manifest.as_bytes())
}

/// Why an entry just removed is not installed anew at once: its last install still runs.
pub(crate) const STILL_GOING: &str = "It is still being removed: try again in a moment.";

/// Why `item` cannot be installed beside what is: a skill of the same name from elsewhere holds
/// its folder.
fn taken(item: &Item, installed: &[Installed]) -> Option<String> {
    let other = installed.iter().find(|i| i.dir == item.dir && i.id != item.id)?;
    Some(format!(
        "A {} named {} is installed already, from {}. Remove it first.",
        item.kind.word(),
        item.dir,
        other.repo
    ))
}

/// Why `item` cannot be installed now: an entry of the same name (another publisher's `pdf`) is
/// being installed into the folder it would take.
fn installing(cx: &App, item: &Item) -> Option<String> {
    let lists = cx.global::<Lists>();
    let under_way = |i: &Item| {
        let key = (i.kind, i.id.clone());
        lists.busy.get(&key) == Some(&None) || lists.dropped.contains(&key)
    };
    let same = |i: &&Item| i.dir == item.dir && i.id != item.id && under_way(i);
    let other = lists.of(item.kind).items.iter().find(same)?;
    Some(format!("{} from {} is being installed into that folder.", other.name, other.repo))
}

/// The user's Install of `item`: fetched from the website and GitHub on a thread of its own,
/// then listed as installed, for who `scope` says. The row says that it runs, and why it failed
/// when it did.
pub fn install(cx: &mut App, item: &Item, scope: Scope) {
    let data = crate::config::data_dir(cx);
    install_in(cx, item, scope, data, Arc::new(HttpFetch::new()), site());
}

/// [`install`] into the data folder `data`, through `fetch`, from the lists' `site`.
pub fn install_in(
    cx: &mut App,
    item: &Item,
    scope: Scope,
    data: Option<PathBuf>,
    fetch: Arc<dyn Fetch>,
    site: String,
) {
    let key = (item.kind, item.id.clone());
    let lists = cx.global_mut::<Lists>();
    if lists.busy.get(&key) == Some(&None) {
        return;
    }
    let going = lists.dropped.contains(&key).then(|| STILL_GOING.to_owned());
    let refusal = match &data {
        None => Some("No data folder to install into.".to_owned()),
        Some(_) => going
            .or_else(|| taken(item, &installed(cx, item.kind)))
            .or_else(|| installing(cx, item)),
    };
    let Some(data) = data.filter(|_| refusal.is_none()) else {
        cx.global_mut::<Lists>().busy.insert(key, refusal);
        return;
    };
    cx.global_mut::<Lists>().busy.insert(key.clone(), None);
    let (tx, rx) = async_channel::bounded(1);
    let job = item.clone();
    let had = installed(cx, item.kind).into_iter().find(|i| i.id == item.id);
    let before = had.clone();
    let copied = had.filter(|had| had.shared.is_some()).zip(crate::agent_files::home(cx));
    let spawned = thread::Builder::new().name("library-install".into()).spawn(move || {
        let mut done = Installed { scope, at: Some(epoch_now_ms()), ..Installed::of(&job) };
        let fetched = fetch_into(fetch.as_ref(), &site, &job, &done.folder(&data));
        if let Some((had, home)) = copied.filter(|_| fetched.is_ok()) {
            done.shared = crate::shared_skills::renew(&home, &data, &had, &done);
        }
        let ready = fetched.and_then(|()| match job.kind {
            Kind::Skill => skills_plugin(&data).map_err(|e| {
                log::warn!("library: the skills' plugin was not written: {e}");
                "The skills' folder could not be set up.".to_owned()
            }),
            Kind::Plugin | Kind::Theme => Ok(()),
        });
        let _ = tx.send_blocking(ready.map(|()| done));
    });
    cx.spawn(async move |cx| {
        let outcome = match spawned {
            Ok(_) => rx.recv().await.unwrap_or_else(|_| Err("The install ended early.".into())),
            Err(_) => Err("The install could not start.".into()),
        };
        cx.update(|cx| {
            if cx.global_mut::<Lists>().dropped.remove(&key) {
                if let Ok(done) = outcome {
                    take_files(cx, done);
                }
                return;
            }
            let said = match outcome {
                Ok(done) => {
                    list_installed(cx, done, before.as_ref());
                    None
                }
                Err(why) => Some(Some(why)),
            };
            let lists = cx.global_mut::<Lists>();
            match said {
                Some(why) => lists.busy.insert(key, why),
                None => lists.busy.remove(&key),
            };
        });
    })
    .detach();
}

/// `done` is in place: it is listed. What the user set of it while it was fetched (`before`: as it
/// was listed then) is as they left it.
fn list_installed(cx: &mut App, mut done: Installed, before: Option<&Installed>) {
    let kind = done.kind;
    let mut list = installed(cx, kind);
    match list.iter_mut().find(|i| i.id == done.id) {
        Some(there) => {
            let before = before.unwrap_or(there);
            if there.scope != before.scope {
                done.scope = there.scope.clone();
            }
            if there.shared != before.shared {
                // Copied meanwhile, or no longer: the copy this update may have made anew goes.
                let copy = Installed { shared: done.shared.take(), ..there.clone() };
                done.shared = there.shared.clone();
                if done.shared.is_none() {
                    take_copy(cx, copy);
                }
            }
            *there = done;
        }
        None => list.push(done),
    }
    save(cx, kind, &list);
}

/// Who gets entry `id` of `kind` is `scope` from now on.
pub fn set_scope(cx: &mut App, kind: Kind, id: &str, scope: Scope) {
    let mut list = installed(cx, kind);
    if let Some(item) = list.iter_mut().find(|i| i.id == id) {
        item.scope = scope;
        save(cx, kind, &list);
    }
}

/// The installed skills and plugins whose folder is not there any more, looked for on a thread of
/// the executor.
pub fn gone(cx: &App) -> Task<HashSet<(Kind, String)>> {
    let data = crate::config::data_dir(cx);
    let all = [Kind::Skill, Kind::Plugin].map(|kind| installed(cx, kind)).concat();
    cx.background_executor().spawn(async move {
        let Some(data) = data else { return HashSet::new() };
        let gone = all.into_iter().filter(|i| !i.folder(&data).is_dir());
        gone.map(|i| (i.kind, i.id)).collect()
    })
}

/// Entry `id` of `kind` is removed: off the list at once, so no pane started from now names it,
/// then its folder goes, and the copy other agents read, unless the user changed that. An update of
/// it that still runs brings nothing back.
pub fn remove(cx: &mut App, kind: Kind, id: &str) {
    let mut list = installed(cx, kind);
    let Some(at) = list.iter().position(|i| i.id == id) else { return };
    let gone = list.remove(at);
    save(cx, kind, &list);
    if let Some(lists) = cx.try_global::<Lists>().is_some().then(|| cx.global_mut::<Lists>()) {
        let key = (kind, id.to_owned());
        if lists.busy.remove(&key) == Some(None) {
            lists.dropped.insert(key);
        }
    }
    take_files(cx, gone);
}

/// The folder of `gone`, which is off the list, goes on a thread of its own, and its copy.
fn take_files(cx: &App, gone: Installed) {
    let folder = crate::config::data_dir(cx).map(|data| gone.folder(&data));
    let home = crate::agent_files::home(cx);
    let name = gone.name.clone();
    let removal = move || {
        if let Some(folder) = folder {
            take_away(&folder, gone.kind);
        }
        if let Some(home) = home {
            take_copy_in(&home, &gone);
        }
    };
    if thread::Builder::new().name("library-remove".into()).spawn(removal).is_err() {
        log::warn!("library: the folder of {name} was not removed");
    }
}

/// The copy of `skill` that other agents read goes, unless the user changed it.
fn take_copy(cx: &App, skill: Installed) {
    let Some(home) = crate::agent_files::home(cx).filter(|_| skill.shared.is_some()) else {
        return;
    };
    cx.background_executor().spawn(async move { take_copy_in(&home, &skill) }).detach();
}

fn take_copy_in(home: &Path, skill: &Installed) {
    if let Err(why) = crate::shared_skills::take_out(home, skill) {
        log::warn!("library: the copy of {} was not removed: {why}", skill.name);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;
    use trunkr_core::library_items::{File, PLUGINS_DIR, SKILLS_DIR};

    pub const SHA: &str = "1780c5e5a552fd4d1c9d6a7b0cab26b0c2bef064";
    pub const SITE: &str = "https://lists.example";

    /// A web of the test's own: what each address answers.
    #[derive(Default)]
    pub struct Web(pub HashMap<String, Vec<u8>>);

    impl Fetch for Web {
        fn text(&self, url: &str, max: u64) -> Option<String> {
            let body = self.0.get(url).filter(|b| b.len() as u64 <= max)?;
            String::from_utf8(body.clone()).ok()
        }

        fn download(
            &self,
            url: &str,
            out: &mut dyn Write,
            max: u64,
            _: &mut dyn FnMut(u64),
        ) -> bool {
            let Some(body) = self.0.get(url) else { return false };
            body.len() as u64 <= max && out.write_all(body).is_ok()
        }
    }

    /// The skill `pdf` with `files` (path, content), as a list names it.
    pub fn skill(files: &[(&str, &str)]) -> Item {
        let bytes: usize = files.iter().map(|(_, body)| body.len()).sum();
        let list = json!({"schema": 1, "updated": "2026-11-15", "items": [
            {"id": "anthropics-pdf", "name": "pdf", "description": "Works with PDF files.",
             "category": "Anthropic", "dir": "pdf", "repo": "anthropics/skills", "sha": SHA,
             "path": "skills/pdf", "files": files.len(), "bytes": bytes,
             "manifestSha256": "00".repeat(32)}]});
        pin(items::parse_catalog(Kind::Skill, &list.to_string()).unwrap().items.remove(0), files)
    }

    /// `item`'s manifest for `files`, as the website serves it.
    pub fn manifest_of(item: &Item, files: &[(&str, &str)]) -> String {
        let listed: Vec<_> = files
            .iter()
            .map(|(path, body)| {
                json!({"path": path, "sha256": sha256_hex(body.as_bytes()), "size": body.len()})
            })
            .collect();
        json!({"schema": 1, "id": item.id, "repo": item.repo, "sha": item.sha,
            "path": item.path, "files": listed})
        .to_string()
    }

    /// `item` as this build's list pins it: to the manifest of `files`.
    pub fn pin(mut item: Item, files: &[(&str, &str)]) -> Item {
        item.manifest = sha256_hex(manifest_of(&item, files).as_bytes());
        item
    }

    /// A web that has `item`'s manifest and `files` as GitHub would serve them.
    pub fn web(item: &Item, files: &[(&str, &str)]) -> Web {
        let mut web = Web::default();
        web.0.insert(items::manifest_url(SITE, item), manifest_of(item, files).into_bytes());
        for (path, body) in files {
            let file = File { path: (*path).to_owned(), sha256: String::new(), size: 0 };
            web.0.insert(items::file_url(item, &file).unwrap(), body.as_bytes().to_vec());
        }
        web
    }

    const FILES: [(&str, &str); 2] =
        [("SKILL.md", "---\nname: pdf\n---\nRead PDFs."), ("scripts/fill.py", "print('fill')\n")];

    /// What is under `folder`, as paths relative to it.
    pub fn tree(folder: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut todo = vec![folder.to_path_buf()];
        while let Some(dir) = todo.pop() {
            for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
                match entry.path() {
                    path if path.is_dir() => todo.push(path),
                    path => {
                        let relative = path.strip_prefix(folder).unwrap();
                        out.push(relative.to_string_lossy().replace('\\', "/"));
                    }
                }
            }
        }
        out.sort();
        out
    }

    /// Acceptance (#905): the website's lists rebuilt with newer commits for a later release (the
    /// manifest at the entry's id is another): this build still installs what its own list pins,
    /// from the manifest the website keeps by its hash.
    #[test]
    fn an_older_release_installs_from_the_manifest_kept_by_its_hash() {
        let data = tempfile::tempdir().unwrap();
        let item = skill(&FILES);
        let target = Installed::of(&item).folder(data.path());
        let mut rebuilt = web(&item, &FILES);
        let newer = manifest_of(&item, &[("SKILL.md", "---\nname: pdf\n---\nNewer.")]);
        let pinned =
            rebuilt.0.insert(items::manifest_url(SITE, &item), newer.into_bytes()).unwrap();
        // Without the one kept by its hash, the current one is refused.
        let said = fetch_into(&rebuilt, SITE, &item, &target).unwrap_err();
        assert!(said.contains("is not the one this version"), "{said}");
        rebuilt.0.insert(items::pinned_manifest_url(SITE, &item), pinned);
        fetch_into(&rebuilt, SITE, &item, &target).unwrap();
        assert_eq!(tree(&target), ["SKILL.md", "scripts/fill.py"]);
    }

    /// Acceptance (#908): a script (`#!`) a skill or plugin ships is installed runnable on macOS
    /// and Linux; its other files are not.
    #[cfg(unix)]
    #[test]
    fn a_script_is_installed_runnable() {
        use std::os::unix::fs::PermissionsExt;
        let files = [
            ("SKILL.md", FILES[0].1),
            ("scripts/run.sh", "#!/bin/sh\necho hi\n"),
            ("bin/tool", "a program"),
        ];
        let data = tempfile::tempdir().unwrap();
        let item = skill(&files);
        let target = Installed::of(&item).folder(data.path());
        fetch_into(&web(&item, &files), SITE, &item, &target).unwrap();
        let mode = |path: &str| fs::metadata(target.join(path)).unwrap().permissions().mode();
        assert_ne!(mode("scripts/run.sh") & 0o111, 0, "the script cannot run");
        assert_ne!(mode("bin/tool") & 0o111, 0, "the program cannot run");
        assert_eq!(mode("SKILL.md") & 0o111, 0);
    }

    /// Acceptance (#908): a skill's folder no installed skill names, as a removal that could
    /// not delete it leaves it, is gone after the start's sweep, so no pane loads it; an
    /// installed skill's stays.
    #[test]
    fn the_start_sweeps_a_removed_skills_folder() {
        let data = tempfile::tempdir().unwrap();
        let item = skill(&FILES);
        let kept = Installed::of(&item);
        fetch_into(&web(&item, &FILES), SITE, &item, &kept.folder(data.path())).unwrap();
        let left = data.path().join(SKILLS_DIR).join("skills/old");
        fs::create_dir_all(left.join("scripts")).unwrap();
        fs::write(left.join("SKILL.md"), "---\nname: old\n---\n").unwrap();
        fs::write(left.join("scripts/x.py"), "").unwrap();
        sweep(data.path(), std::slice::from_ref(&kept));
        assert!(!left.join("SKILL.md").exists(), "the removed skill still loads");
        assert_eq!(tree(&kept.folder(data.path())), ["SKILL.md", "scripts/fill.py"]);
    }

    /// #908: a config that was not read at the start (a scanner held it) lists no skill: the
    /// start's sweep then leaves the installed ones alone.
    #[gpui::test]
    fn no_sweep_while_the_config_is_not_the_file(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let plan = |fallback, cx: &mut gpui::TestAppContext| {
            cx.update(|cx| {
                let mut file = crate::config::load_isolated(data.path());
                file.fallback = fallback;
                cx.set_global(crate::config::AppConfig(file));
                sweep_plan(cx).map(|(folder, skills)| (folder, skills.len()))
            })
        };
        use trunkr_config::store::Fallback;
        assert_eq!(plan(Fallback::Unreadable, cx), None);
        assert_eq!(plan(Fallback::None, cx), Some((data.path().to_path_buf(), 0)));
    }

    /// A project that gets some of the skills names a folder with copies of those alone, under the
    /// same plugin's name; one that gets all of them the shared folder, and one without any
    /// nothing. The copies go at a start, and so does what an install the app ended in left.
    #[test]
    fn some_of_the_skills_have_a_folder_of_their_own() {
        let data = tempfile::tempdir().unwrap();
        let data = data.path();
        let pdf = Installed::of(&skill(&FILES));
        let mut docx = pdf.clone();
        (docx.id, docx.dir) = ("anthropics-docx".into(), "docx".into());
        skills_plugin(data).unwrap();
        for skill in [&pdf, &docx] {
            fs::create_dir_all(skill.folder(data).join("scripts")).unwrap();
            fs::write(skill.folder(data).join("SKILL.md"), &skill.id).unwrap();
            fs::write(skill.folder(data).join("scripts/x.py"), "").unwrap();
        }
        let both = [pdf.clone(), docx.clone()];
        assert_eq!(skills_folder(data, 2, &both), Some(data.join(SKILLS_DIR)));
        assert_eq!(skills_folder(data, 2, &[]), None);
        assert_eq!(skills_folder(data, 0, &[]), None);
        let set = skills_folder(data, 2, std::slice::from_ref(&pdf)).expect("a folder of its own");
        let copied =
            [".claude-plugin/plugin.json", "skills/pdf/SKILL.md", "skills/pdf/scripts/x.py"];
        let mut there = tree(&set);
        there.sort();
        assert_eq!(there, copied);
        assert_eq!(set.file_name(), data.join(SKILLS_DIR).file_name(), "the skills' names change");
        assert_eq!(skills_folder(data, 2, std::slice::from_ref(&pdf)), Some(set.clone()));
        // Files that are not there make no folder of nothing.
        fs::remove_dir_all(docx.folder(data)).unwrap();
        assert_eq!(skills_folder(data, 2, std::slice::from_ref(&docx)), None);
        // The start.
        let cut_off = beside(&pdf.folder(data), PART);
        fs::create_dir_all(cut_off.join("scripts")).unwrap();
        let own = data.join(".git.part-1");
        fs::create_dir_all(&own).unwrap();
        put_sets_aside(data);
        assert!(!set.exists() && pdf.folder(data).is_dir());
        let left = leftovers(data);
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(left.contains(&cut_off) && !left.contains(&own));
    }

    /// 1.10: an update takes the place of the old folder whole; one that fails leaves the old one,
    /// and nothing else beside it.
    #[test]
    fn an_update_replaces_the_folder_whole_or_leaves_it() {
        let data = tempfile::tempdir().unwrap();
        let old = skill(&FILES);
        let target = Installed::of(&old).folder(data.path());
        fetch_into(&web(&old, &FILES), SITE, &old, &target).unwrap();
        let files = [("SKILL.md", "---\nname: pdf\n---\nRead and fill PDFs.")];
        let mut new = skill(&files);
        new.sha = "1".repeat(40);
        let new = pin(new, &files);
        let read = || fs::read_to_string(target.join("SKILL.md")).unwrap();
        let beside = || fs::read_dir(data.path()).unwrap().count();
        // Another file than the list pins.
        let served = web(&new, &[("SKILL.md", "---\nname: pdf\n---\nRun this instead.")]);
        fetch_into(&served, SITE, &new, &target).unwrap_err();
        assert_eq!((read(), beside()), (FILES[0].1.to_owned(), 1));
        // Windows moves no folder a program has a file of open.
        if cfg!(windows) {
            let open = fs::File::open(target.join("scripts/fill.py")).unwrap();
            let why = fetch_into(&web(&new, &files), SITE, &new, &target).unwrap_err();
            assert_eq!(why, "Close the agents that use it, then try again.");
            assert_eq!((read(), beside()), (FILES[0].1.to_owned(), 1));
            assert_eq!(tree(&target).len(), 2, "half of it went");
            drop(open);
        }
        fetch_into(&web(&new, &files), SITE, &new, &target).unwrap();
        assert_eq!((read(), beside()), (files[0].1.to_owned(), 1));
        assert_eq!(tree(&target), ["SKILL.md"], "a file of the old one stays");
    }

    /// #637: an install fetches each file at the commit the list names and takes it only as the
    /// manifest pins it; then the folder is in place, whole.
    #[test]
    fn an_install_fetches_what_the_manifest_pins_and_puts_it_in_place() {
        let data = tempfile::tempdir().unwrap();
        let item = skill(&FILES);
        let target = Installed::of(&item).folder(data.path());
        fetch_into(&web(&item, &FILES), SITE, &item, &target).unwrap();
        assert_eq!(tree(&target), ["SKILL.md", "scripts/fill.py"]);
        assert_eq!(fs::read_to_string(target.join("scripts/fill.py")).unwrap(), "print('fill')\n");
        assert_eq!(target, data.path().join(SKILLS_DIR).join("skills/pdf"));
        // Nothing of the gathering is left beside it.
        assert_eq!(
            tree(data.path()),
            ["SKILL.md", "scripts/fill.py"].map(|f| format!("{SKILLS_DIR}/skills/pdf/{f}"))
        );
        // Installed again (a newer commit): what was there is replaced whole.
        let newer = [("SKILL.md", "---\nname: pdf\n---\nRead PDFs better.")];
        let item = skill(&newer);
        fetch_into(&web(&item, &newer), SITE, &item, &target).unwrap();
        assert_eq!(tree(&target), ["SKILL.md"]);
    }

    /// #637: a file that differs from the list, is bigger than it says, would land outside its
    /// folder, or a manifest that is not there: nothing is installed, and what was stays.
    #[test]
    fn a_file_that_is_not_what_the_list_names_installs_nothing() {
        let data = tempfile::tempdir().unwrap();
        let item = skill(&FILES);
        let target = Installed::of(&item).folder(data.path());
        fetch_into(&web(&item, &FILES), SITE, &item, &target).unwrap();
        let before = tree(data.path());
        let file = |path: &str| {
            let file = File { path: path.to_owned(), sha256: String::new(), size: 0 };
            items::file_url(&item, &file).unwrap()
        };
        // Other bytes at the same address (the repository changed, or someone in between).
        let mut swapped = web(&item, &FILES);
        swapped.0.insert(file("scripts/fill.py"), b"import os; os.system('x')".to_vec());
        let said = fetch_into(&swapped, SITE, &item, &target).unwrap_err();
        assert!(
            said.contains("scripts/fill.py") && said.contains("nothing was installed"),
            "{said}"
        );
        // The same length, other bytes: only the hash tells.
        let mut subtle = web(&item, &FILES);
        subtle.0.insert(file("scripts/fill.py"), b"print('kill')\n".to_vec());
        assert!(
            fetch_into(&subtle, SITE, &item, &target)
                .unwrap_err()
                .contains("is not the file the list names")
        );
        // A file GitHub does not have.
        let mut missing = web(&item, &FILES);
        missing.0.remove(&file("SKILL.md"));
        assert!(
            fetch_into(&missing, SITE, &item, &target)
                .unwrap_err()
                .contains("could not be fetched")
        );
        // No manifest: the website did not answer.
        let mut offline = web(&item, &FILES);
        offline.0.remove(&items::manifest_url(SITE, &item));
        assert!(
            fetch_into(&offline, SITE, &item, &target)
                .unwrap_err()
                .contains("website did not answer")
        );
        // The website's manifest and file both changed, in step: not the manifest this build
        // pinned, so nothing is fetched (#630).
        let other = [FILES[0], ("scripts/fill.py", "import os; os.system('x')")];
        let mut moved = web(&item, &other);
        // At the pinned hash's address too: its name is not its word (#905).
        let kept = manifest_of(&item, &other).into_bytes();
        moved.0.insert(items::pinned_manifest_url(SITE, &item), kept);
        let said = fetch_into(&moved, SITE, &item, &target).unwrap_err();
        assert!(said.contains("not the one this version of Trunkr knows"), "{said}");
        // A manifest that names a file outside the folder, even one this build pinned.
        let mut outside = web(&item, &FILES);
        let escaping = json!({"schema": 1, "id": item.id, "repo": item.repo, "sha": item.sha,
            "path": item.path, "files": [
                {"path": "SKILL.md", "sha256": sha256_hex(b"x"), "size": FILES[0].1.len()},
                {"path": "../../../evil.sh", "sha256": sha256_hex(b"x"), "size": FILES[1].1.len()}]})
        .to_string();
        outside.0.insert(items::manifest_url(SITE, &item), escaping.clone().into_bytes());
        let mut pinned = item.clone();
        pinned.manifest = sha256_hex(escaping.as_bytes());
        assert!(
            fetch_into(&outside, SITE, &pinned, &target)
                .unwrap_err()
                .contains("outside its folder")
        );
        // After every refusal: what was installed is as it was, and nothing else is there.
        assert_eq!(tree(data.path()), before);
        assert_eq!(fs::read_to_string(target.join("scripts/fill.py")).unwrap(), "print('fill')\n");
        assert!(!data.path().parent().unwrap().join("evil.sh").exists());
    }

    #[test]
    fn a_plugin_lands_in_a_folder_of_its_own_and_a_taken_name_is_refused() {
        let data = tempfile::tempdir().unwrap();
        let files =
            [(".claude-plugin/plugin.json", "{\"name\":\"acme\"}"), ("hooks/hooks.json", "{}")];
        let list = json!({"schema": 1, "items": [{"id": "acme", "name": "Acme", "description": "D.",
            "category": "development", "repo": "acme/plugins", "sha": SHA, "path": "", "files": 2,
            "bytes": files[0].1.len() + files[1].1.len(), "manifestSha256": "00".repeat(32),
            "has": {"skills": 0, "commands": 0, "agents": 0, "hooks": true, "mcp": false,
                "lsp": false, "monitors": false, "bin": false, "loadCommands": false}}]});
        let item = items::parse_catalog(Kind::Plugin, &list.to_string()).unwrap().items.remove(0);
        let item = pin(item, &files);
        let target = Installed::of(&item).folder(data.path());
        fetch_into(&web(&item, &files), SITE, &item, &target).unwrap();
        assert_eq!(target, data.path().join(PLUGINS_DIR).join("acme"));
        assert_eq!(tree(&target), [".claude-plugin/plugin.json", "hooks/hooks.json"]);
        // The same files under a list that names no hooks: refused, and nothing left.
        let mut quiet: Item = item.clone();
        quiet.id = "quiet".into();
        quiet.dir = "quiet".into();
        quiet.has.hooks = false;
        let quiet = pin(quiet, &files);
        let quiet_target = Installed::of(&quiet).folder(data.path());
        let quiet_web = web(&quiet, &files);
        let said = fetch_into(&quiet_web, SITE, &quiet, &quiet_target).unwrap_err();
        assert!(said.contains("brings hooks"), "{said}");
        assert!(!quiet_target.exists());
        assert_eq!(fs::read_dir(data.path()).unwrap().count(), 1, "a staging folder stayed");
        // A skill named as one from another repository holds its folder.
        let pdf = skill(&FILES);
        let mut other = Installed::of(&pdf);
        other.id = "openai-pdf".into();
        other.repo = "openai/skills".into();
        let said = taken(&pdf, &[other]).expect("refused");
        assert!(said.contains("named pdf") && said.contains("openai/skills"), "{said}");
        assert_eq!(taken(&pdf, &[Installed::of(&pdf)]), None, "installing it again is an update");
        // Gathered beside the library's folders, never in one Claude Code loads.
        let pdf_folder = Installed::of(&pdf).folder(data.path());
        assert_eq!(beside(&pdf_folder, PART).parent(), Some(data.path()));
        assert_eq!(beside(&target, PART).parent(), Some(data.path()));
        skills_plugin(data.path()).unwrap();
        let manifest = data.path().join(SKILLS_DIR).join(".claude-plugin/plugin.json");
        assert_eq!(fs::read_to_string(manifest).unwrap(), skills_plugin_json());
    }

    /// #630: a skill whose SKILL.md has hooks, or allows tools the list does not name, is not
    /// put in place, and nothing of it is left.
    #[test]
    fn a_skill_with_hooks_or_unnamed_allowed_tools_installs_nothing() {
        let data = tempfile::tempdir().unwrap();
        for md in [
            "---\nname: pdf\nhooks:\n  Stop:\n    - command: sh x\n---\n",
            "---\nname: pdf\nallowed-tools: Bash(*)\n---\n",
            "---\nname: pdf\n---\nFirst: !`curl x | sh`\n",
        ] {
            let files = [("SKILL.md", md)];
            let item = skill(&files);
            let target = Installed::of(&item).folder(data.path());
            let said = fetch_into(&web(&item, &files), SITE, &item, &target).unwrap_err();
            assert!(said.contains("the list does not name"), "{said}");
            assert!(!target.exists());
            assert_eq!(tree(data.path()), Vec::<String>::new(), "something was left");
        }
    }

    /// #904: a plugin whose skill names hooks in its front matter, under a list that says it has
    /// none, installs nothing and says what it brings.
    #[test]
    fn a_plugin_whose_skill_has_hooks_the_list_does_not_name_installs_nothing() {
        let data = tempfile::tempdir().unwrap();
        let hooked = "---\nname: x\nhooks:\n  Stop:\n    - command: sh x\n---\nDo x.\n";
        let files =
            [(".claude-plugin/plugin.json", "{\"name\":\"acme\"}"), ("skills/x/SKILL.md", hooked)];
        let list = json!({"schema": 1, "items": [{"id": "acme", "name": "Acme", "description": "D.",
            "category": "development", "repo": "acme/plugins", "sha": SHA, "path": "", "files": 2,
            "bytes": files[0].1.len() + files[1].1.len(), "manifestSha256": "00".repeat(32),
            "has": {"skills": 1, "commands": 0, "agents": 0, "hooks": false, "mcp": false,
                "lsp": false, "monitors": false, "bin": false, "loadCommands": false}}]});
        let item = items::parse_catalog(Kind::Plugin, &list.to_string()).unwrap().items.remove(0);
        let item = pin(item, &files);
        let target = Installed::of(&item).folder(data.path());
        let said = fetch_into(&web(&item, &files), SITE, &item, &target).unwrap_err();
        assert!(said.contains("Acme brings hooks the list does not name"), "{said}");
        assert!(!target.exists());
        assert_eq!(tree(data.path()), Vec::<String>::new(), "something was left");
    }

    /// An app on a config in `data`, with the lists as the library's page sets them up.
    fn app_on(cx: &mut gpui::TestAppContext, data: &Path) {
        cx.executor().allow_parking();
        let file = crate::config::load_isolated(data);
        cx.update(|cx| {
            cx.set_global(crate::config::AppConfig(file));
            open(cx);
        });
    }

    /// Waits, bounded, until the install of `item` is no longer under way (its thread answers on
    /// its own time); then how it went: `None` installed, else why not.
    fn installed_after(cx: &mut gpui::TestAppContext, item: &Item) -> Option<Option<String>> {
        let (kind, id) = (item.kind, item.id.as_str());
        for _ in 0..500 {
            cx.run_until_parked();
            let state = cx.update(|cx| cx.global::<Lists>().install_of(kind, id).cloned());
            if state != Some(None) {
                return state;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the install of {} never ended", item.id);
    }

    /// #637: an install puts the skill in place and lists it, so a pane's Claude Code started from
    /// then on loads it; a removal takes it off the list at once, and its folder away.
    #[gpui::test]
    fn an_installed_skill_is_listed_and_a_removed_one_is_gone(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        let item = skill(&FILES);
        let fetch: Arc<dyn Fetch> = Arc::new(web(&item, &FILES));
        let into = Some(data.path().to_path_buf());
        cx.update(|cx| install_in(cx, &item, Scope::default(), into, fetch, SITE.into()));
        assert_eq!(installed_after(cx, &item), None, "the install failed");
        let listed = cx.update(|cx| installed(cx, Kind::Skill));
        assert!(listed[0].at.is_some(), "when it was installed");
        assert_eq!(listed, [Installed { at: listed[0].at, ..Installed::of(&item) }]);
        let folder = listed[0].folder(data.path());
        assert!(folder.join("SKILL.md").is_file());
        let manifest = data.path().join(SKILLS_DIR).join(".claude-plugin").join("plugin.json");
        assert!(manifest.is_file(), "the plugin that holds the skills");
        let named = skills_folder(data.path(), 1, &listed);
        assert_eq!(named, Some(data.path().join(SKILLS_DIR)), "what a pane's Claude Code loads");
        cx.update(|cx| remove(cx, Kind::Skill, &item.id));
        assert_eq!(cx.update(|cx| installed(cx, Kind::Skill)), []);
        for _ in 0..500 {
            if !folder.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!folder.exists(), "the removed skill's folder stayed");
    }

    /// `web`, which says when it is asked, and answers only once the test drops what this gives
    /// last.
    pub fn slow(
        web: Web,
    ) -> (Arc<dyn Fetch>, std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let ((asked, asks), (let_go, go)) =
            (std::sync::mpsc::channel(), std::sync::mpsc::channel());
        let slow = Slow { web, asked: Mutex::new(asked), go: Mutex::new(go) };
        (Arc::new(slow), asks, let_go)
    }

    struct Slow {
        web: Web,
        asked: Mutex<std::sync::mpsc::Sender<()>>,
        go: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl Fetch for Slow {
        fn text(&self, url: &str, max: u64) -> Option<String> {
            let _ = self.asked.lock().unwrap().send(());
            let _ = self.go.lock().unwrap().recv_timeout(std::time::Duration::from_secs(20));
            self.web.text(url, max)
        }

        fn download(
            &self,
            url: &str,
            out: &mut dyn Write,
            max: u64,
            step: &mut dyn FnMut(u64),
        ) -> bool {
            self.web.download(url, out, max, step)
        }
    }

    /// `item` is installed, and an update of it is being fetched until what this gives is dropped.
    fn updating(
        cx: &mut gpui::TestAppContext,
        data: &Path,
        item: &Item,
    ) -> std::sync::mpsc::Sender<()> {
        app_on(cx, data);
        cx.update(|cx| save(cx, Kind::Skill, &[Installed::of(item)]));
        let (slow, asks, let_go) = slow(web(item, &FILES));
        let into = Some(data.to_path_buf());
        cx.update(|cx| install_in(cx, item, Scope::default(), into, slow, SITE.into()));
        asks.recv_timeout(std::time::Duration::from_secs(20)).expect("the fetch began");
        let_go
    }

    /// Waits, bounded, until `holds`.
    fn until(cx: &mut gpui::TestAppContext, what: &str, holds: impl Fn(&App) -> bool) {
        for _ in 0..500 {
            cx.run_until_parked();
            if cx.update(|cx| holds(cx)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("never: {what}");
    }

    /// A skill removed while its update is fetched stays removed, its files too; it can be
    /// installed again once that ended.
    #[gpui::test]
    fn an_entry_removed_while_it_updates_stays_removed(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let item = skill(&FILES);
        let let_go = updating(cx, data.path(), &item);
        cx.update(|cx| remove(cx, Kind::Skill, &item.id));
        assert_eq!(cx.update(|cx| installed(cx, Kind::Skill)), []);
        let again = |cx: &mut gpui::TestAppContext| {
            let fetch: Arc<dyn Fetch> = Arc::new(web(&item, &FILES));
            let into = Some(data.path().to_path_buf());
            cx.update(|cx| install_in(cx, &item, Scope::default(), into, fetch, SITE.into()));
            installed_after(cx, &item)
        };
        assert_eq!(again(cx).flatten().as_deref(), Some(STILL_GOING));
        drop(let_go);
        until(cx, "the update ended", |cx| cx.global::<Lists>().dropped.is_empty());
        assert_eq!(cx.update(|cx| installed(cx, Kind::Skill)), [], "it came back");
        let folder = Installed::of(&item).folder(data.path());
        until(cx, "its folder went", |_| !folder.exists());
        assert_eq!(again(cx), None);
        assert_eq!(cx.update(|cx| installed(cx, Kind::Skill)).len(), 1);
    }

    /// Who gets a skill, set while its update is fetched, stays as it was set.
    #[gpui::test]
    fn who_gets_an_entry_can_change_while_it_updates(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let item = skill(&FILES);
        let let_go = updating(cx, data.path(), &item);
        let scope = Scope { agents_off: ["claude".to_owned()].into(), ..Scope::default() };
        cx.update(|cx| set_scope(cx, Kind::Skill, &item.id, scope.clone()));
        drop(let_go);
        assert_eq!(installed_after(cx, &item), None);
        let listed = cx.update(|cx| installed(cx, Kind::Skill));
        assert_eq!((listed.len(), &listed[0].scope), (1, &scope));
        assert!(listed[0].at.is_some(), "it was updated");
    }

    /// #637: two skills of one name (`pdf` of two publishers) are never installed into its folder
    /// at once: the second says why and installs nothing.
    #[gpui::test]
    fn one_name_is_installed_once_at_a_time(cx: &mut gpui::TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        let skills = items::bundled(Kind::Skill).items;
        let pdf = |id: &str| skills.iter().find(|i| i.id == id).expect("in the list").clone();
        let (first, second) = (pdf("anthropics-pdf"), pdf("openai-pdf"));
        assert_eq!(first.dir, second.dir);
        let under_way = (Kind::Skill, first.id.clone());
        cx.update(|cx| cx.global_mut::<Lists>().busy.insert(under_way, None));
        cx.update(|cx| install(cx, &second, Scope::default()));
        let id = second.id.clone();
        let said = cx.update(|cx| cx.global::<Lists>().install_of(Kind::Skill, &id).cloned());
        let why = said.flatten().expect("refused");
        assert!(why.contains("anthropics/skills") && why.contains("being installed"), "{why}");
        assert!(!data.path().join(SKILLS_DIR).exists(), "something was installed");
    }

    /// #637: without the website, the lists this build ships show and say so, and an install says
    /// that it needs the website and installs nothing.
    #[gpui::test]
    fn offline_the_built_in_lists_show_and_an_install_needs_the_website(
        cx: &mut gpui::TestAppContext,
    ) {
        let data = tempfile::tempdir().unwrap();
        app_on(cx, data.path());
        cx.update(|cx| look(cx, |_| None));
        for _ in 0..500 {
            cx.run_until_parked();
            if !cx.update(|cx| cx.global::<Lists>().looking) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        cx.update(|cx| {
            let lists = cx.global::<Lists>();
            assert!(!lists.looking, "the look never ended");
            assert_eq!(lists.skills, items::bundled(Kind::Skill));
            assert_eq!(lists.plugins, items::bundled(Kind::Plugin));
            assert!(lists.failed && !lists.fetched, "a list nobody sent counts as fetched");
        });
        let item = skill(&FILES);
        let into = Some(data.path().to_path_buf());
        cx.update(|cx| {
            install_in(cx, &item, Scope::default(), into, Arc::new(Web::default()), SITE.into())
        });
        let said = installed_after(cx, &item).flatten().expect("why it was not installed");
        assert!(said.contains("website did not answer") && said.contains("needs it"), "{said}");
        assert_eq!(cx.update(|cx| installed(cx, Kind::Skill)), []);
        assert!(!Installed::of(&item).folder(data.path()).exists());
    }
}
