//! Mods (#941, flag `MODS`): `<data folder>/mods/`, a folder per mod, looked at once a second as
//! the themes folder is (`theme_files`), with the guide for agents (`AGENTS.md`) and what each mod
//! did last (`PROBLEMS.txt`). Every mod runs with the user's full rights (#1020): one the user or
//! their agent wrote runs at once; one from someone else (the device-local `settings.modsFrom`
//! names it `gallery` or `link`) shows its notice first, once per version; one that came through
//! Settings Sync (`sync`) runs once the user confirmed it on this device
//! (`manifold_mods::trust`); one a Customise run wrote or changed (`customise`, set here from the
//! looks taken while a run was alive) waits for the user's yes in the Customise drawer, also after
//! a start its mark never reached the disk for ([`customise_record`], #1158); the drawer's No puts
//! back what it was before ([`refuse_customised`], #1162). A copy comes from where its original
//! does ([`duplicate`]). What this device holds is the device-local, never synced `settings.mods`
//! (an entry per mod: `seen`, `confirmed` and what it was before Customise changed it, sealed with
//! the keystore's key, `off` plain). A value that does not open with this device's key counts as
//! missing. Each running mod is a `manifold_mods::runner::Runner`; the workspace feeds them the agents, the active tab and
//! its folder ([`set_context`]) and draws their tabs and cards.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};
use std::{fs, io};

use gpui::{App, BorrowAppContext, Global};
use manifold_config::atomic::write_atomic;
use manifold_config::store::ConfigFile;
use manifold_core::agent_tools::Outcome;
use manifold_mods::engine::one_line;
use manifold_mods::folder::{self, ModFiles};
use manifold_mods::grant::Before;
use manifold_mods::manifest::{self, Manifest, Places};
use manifold_mods::rights::Rights;
use manifold_mods::runner::{In, Out, RunSpec, Runner, Workdir, try_start};
use manifold_mods::trust::{self, Gate, Held, Origin};
use manifold_mods::view::Node;
use manifold_mods::{grant, guide};
use serde_json::{Map, Value, json};

use crate::theme_files::{PROBLEMS, WATCH_EVERY, ensure_guide};

/// The folder in the data folder.
pub const FOLDER: &str = "mods";
/// What this device holds for each mod, an entry per mod.
pub const SETTING: &str = "mods";
/// Where each mod came from, an entry per mod that is not the user's own (`trust::Origin`).
/// Each way a mod gets installed writes its own word here (#1020): the gallery's install first (#1026), then an install from a link and Settings Sync
/// of mods when they land. This module writes only `customise` ([`take`], and at a start what
/// Customise's record holds, #1158) and takes it away on the drawer's yes; a start takes the entry
/// of a shipped mod it wrote again (#1137), and writes `unknown` for every mod when the settings
/// are gone (#1145). A mod with no entry is the user's own.
pub const FROM_SETTING: &str = "modsFrom";
/// Each mod's store, `<data folder>/mod-data/<id>.json`.
const DATA: &str = "mod-data";
/// Customise's record in the data folder ([`customise_record`]).
pub(crate) const RECORD: &str = "customise-record.json";
/// A mod's entry in `settings.mods`: what it was before Customise first changed it, sealed
/// (`grant::Before`, #1162).
const BEFORE: &str = "before";

/// Where a mod stands, as Settings shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// It runs, with the user's rights.
    On,
    /// The user switched it off, or said No on its card.
    Off,
    /// Its files do not read, or its code failed: the line why. It starts again when its files
    /// change.
    Error(String),
    /// Someone else's or synced: it waits for the user on its card.
    New,
}

impl State {
    /// The fixed word `get_context` gives an agent: never the mod's own text.
    pub fn word(&self) -> &'static str {
        match self {
            State::On => "on",
            State::Off => "off",
            State::Error(_) => "error",
            State::New => "waits",
        }
    }

    /// Its line in `PROBLEMS.txt`.
    fn problem(&self) -> String {
        match self {
            State::On => "ok".into(),
            State::Off => "off".into(),
            State::Error(line) => format!("off: {line}"),
            State::New => "waits for the user's yes".into(),
        }
    }
}

/// One mod as read from its folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    pub files: ModFiles,
    pub manifest: Manifest,
    pub hash: String,
    /// What of `mod.json` Manifold does not know, a line each, for `PROBLEMS.txt`.
    pub warnings: Vec<String>,
    /// What its code reaches (`trust::reach`), a line each: scanned once, at the read.
    pub reach: Vec<&'static str>,
}

/// A mod the folder holds.
pub struct Mod {
    pub id: String,
    /// Its name, from `mod.json`; its id while that does not read.
    pub name: String,
    /// What it read as, or why it did not.
    pub read: Result<Loaded, String>,
    pub state: State,
    /// Not switched off, and not waiting on its card. Its tab shows.
    pub on: bool,
    /// What its tab shows now.
    pub view: Option<Node>,
    /// What it logged last.
    pub log: Vec<String>,
    /// The line it failed with while running, until its files change.
    fault: Option<String>,
    /// Why its newest save does not load (#1025), while the last good one (`read`) runs on:
    /// until a save loads, or nothing of it runs any more.
    broken: Option<String>,
    /// Where what runs of it came from, as it last settled (#1136): a save of Customise's that
    /// does not load changes its mark, not what runs.
    ran_as: Origin,
    /// Its card asks: someone else's version not seen here, or a synced mod not confirmed.
    card: bool,
    /// Its running instance and the rights it was started with.
    runner: Option<(Runner, Rights)>,
    /// Which start of a mod its instance is: what an ended one still says is dropped.
    run: u64,
    /// Its copies drawn on each pane as a layout's pane header (#1022), by pane: each a runner
    /// of its own with the rights of the mod's, knowing its pane.
    copies: BTreeMap<u64, PaneCopy>,
    /// A copy failed, and the toast said so (#1022): no other starts until its code changes or
    /// the user turns it on again, as with its own instance's `fault`.
    copy_failed: bool,
    /// The mod it is a copy of, as its `mod.json` last read said (#1049).
    from: Option<String>,
}

/// Where a copy of a mod is drawn (#1022, #1023): on a pane as its header, or in a slot of the
/// window (a dialog, a popup, a window of its own, the notifications, the terminal's menu).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CopyAt {
    Pane(u64),
    Slot(String),
}

impl CopyAt {
    /// As an element's id names it.
    pub fn word(&self) -> String {
        match self {
            CopyAt::Pane(pane) => pane.to_string(),
            CopyAt::Slot(slot) => slot.clone(),
        }
    }
}

/// A copy of a mod in a slot of the window (#1023).
pub struct Slot {
    pub mod_id: String,
    copy: PaneCopy,
}

/// What a mod asked the window to do (#1023), with where it was drawn: `None` is its own
/// instance.
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub from: String,
    pub at: Option<CopyAt>,
    pub what: Value,
}

/// Every copy of `m` ended with its own instance, on the panes (#1022) and in the window's slots
/// (#1023), and what it asked of the window and the workspace has not done yet dropped.
fn end_copies(m: &mut Mod, slots: &mut BTreeMap<String, Slot>, said: &mut Vec<Said>) {
    m.copies.clear();
    slots.retain(|_, slot| slot.mod_id != m.id);
    said.retain(|said| said.from != m.id);
}

/// A mod's copy on a pane (#1022).
pub struct PaneCopy {
    /// `None`: it ended, or did not start as a copy failed before.
    runner: Option<Runner>,
    /// Which start of a mod it is (`Mods::starts`), as [`Mod::run`].
    start: u64,
    /// What it shows now.
    pub view: Option<Node>,
    /// What it was last told of its pane.
    props: Value,
}

impl Mod {
    /// Why its newest save does not load, while its last good version runs on (#1025).
    pub fn kept(&self) -> Option<&str> {
        self.broken.as_deref().filter(|_| self.runner.is_some())
    }

    /// Its line in `PROBLEMS.txt`: its state, or that its last good version runs and why the
    /// newest save does not.
    fn problem(&self) -> String {
        match self.kept() {
            Some(line) => format!("runs its last good version: {line}"),
            None => self.state.problem(),
        }
    }

    /// What its code reaches, a line each, as its card and Settings show them.
    pub fn lines(&self) -> Vec<String> {
        let reach = self.read.as_ref().map(|l| l.reach.as_slice()).unwrap_or_default();
        reach.iter().map(|&line| line.to_owned()).collect()
    }
}

/// A card a mod wants: someone else's mod's notice, or a synced one's confirm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub id: String,
    pub name: String,
    /// What it reaches, a line each; none says `Found nothing beyond drawing`.
    pub lines: Vec<String>,
    /// Where it came from: never `Own`.
    pub origin: Origin,
    /// The code the card shows: a yes counts for it only.
    pub hash: String,
}

/// What the app tells every running mod, as last told.
#[derive(Clone)]
struct Told {
    agents: Value,
    workspace: Value,
    workdir: Workdir,
    /// Manifold's data the parts read (#1027), by name.
    parts: BTreeMap<&'static str, Value>,
}

/// The mods folder as the app knows it.
pub struct Mods {
    /// `None` without a data folder: then there are no mods.
    pub dir: Option<PathBuf>,
    pub mods: BTreeMap<String, Mod>,
    /// Folders with a `mod.json` whose name is no id.
    others: Vec<String>,
    /// Each mod folder's files as last looked at: sizes and times.
    stamps: BTreeMap<String, Stamp>,
    places: Places,
    /// Manifold's own variables, which a mod's command does not get.
    env_drop: Vec<String>,
    told: Told,
    /// Every action as `manifold.actions()` gives them, as last told (#1053).
    actions: Value,
    /// Where the runners say what they do.
    out: mpsc::Sender<Out>,
    /// Lines for a toast, which the workspace takes.
    pub toasts: Vec<String>,
    /// The copies in the window's slots (#1023), by slot.
    slots: BTreeMap<String, Slot>,
    /// What the mods asked the window to do, which the workspace takes (#1023).
    said: Vec<Said>,
    /// The actions the mods' clicks asked for (#1027), which the workspace takes and does.
    acts: Vec<(&'static str, Value)>,
    /// The shipped mods the layout in use names: only they run (#1027), so a built-in part's
    /// mod costs nothing until a layout picks it.
    named: BTreeSet<String>,
    /// `PROBLEMS.txt` is behind what the mods did.
    problems_due: bool,
    /// The mods started so far: each instance's number.
    starts: u64,
    /// The active tab's folder as last told, and the repository it is in as last looked for off
    /// the UI thread (`None` inside: none; `None`: not looked for yet).
    folder: Option<PathBuf>,
    repo: Option<Option<PathBuf>>,
    /// The Customise runs alive now, and when the last one ended: a look that started before
    /// that marks what it read again as Customise's (#1020).
    customise_alive: usize,
    customise_ended: Option<Instant>,
    /// Customise's record ([`RECORD`]) in the data folder, and whether it is there (#1158).
    record_path: Option<PathBuf>,
    record: bool,
    /// A mark of what Customise wrote is not saved, in this run or by the start ([`open`]): its
    /// record stays, and no Customise agent works in this run (#1158).
    unsaved: bool,
    /// What each mod Customise changed was before its first change, with its files where this run
    /// read them (#1162): what the drawer's No puts back.
    befores: BTreeMap<String, (Before, Option<ModFiles>)>,
    /// The mods the drawer's No put back, and when: a look that began before then read what the
    /// No replaced, so nothing of such a mod is taken from it ([`not_put_back`]).
    put_back_at: BTreeMap<String, Instant>,
}

impl Global for Mods {}

/// A mod folder's files: path, size and time, sorted.
type Stamp = Vec<(PathBuf, u64, Option<SystemTime>)>;

/// The folders a mod's `files` never reaches, and the home folder `~` stands for.
pub fn places(data: Option<&Path>) -> Places {
    let home = dirs::home_dir().unwrap_or_default();
    let mut refused: Vec<PathBuf> = data.map(Path::to_path_buf).into_iter().collect();
    refused.extend(manifold_config::paths::electron_dir());
    refused.push(home.join(".manifold"));
    Places { home, refused }
}

/// The variables of this process that are Manifold's own.
fn own_variables() -> Vec<String> {
    let own = std::env::vars_os().filter_map(|(name, _)| name.into_string().ok());
    own.filter(|name| name.to_ascii_uppercase().starts_with("MANIFOLD_")).collect()
}

/// Whether the mods run in this build.
pub fn enabled() -> bool {
    manifold_core::flags::Flags::this_build().mods
}

/// `<data folder>/mods`.
pub fn folder(cx: &App) -> Option<PathBuf> {
    cx.try_global::<Mods>().and_then(|m| m.dir.clone())
}

/// Makes the folder and writes its guide and its type files (#1025) where they differ from this
/// version's. A type file that cannot be written only leaves an editor without it.
pub fn ensure(dir: &Path) -> io::Result<()> {
    ensure_guide(dir, &guide::guide())?;
    for (name, text) in guide::TYPE_FILES {
        let path = dir.join(name);
        if fs::read_to_string(&path).ok().as_deref() != Some(text) {
            // A new file in place: agents write in this folder, so never through a link of theirs.
            if let Err(e) = write_atomic(&path, text.as_bytes()) {
                log::warn!("{}: {e}", path.display());
            }
        }
    }
    Ok(())
}

/// What `check_mod` hears in a build or run without mods.
pub const NO_MODS: &str = "Mods are not on in this build of Manifold.";

/// What decides whether a mod's code may be started apart, taken on the UI thread for a check off
/// it: only the code read there says which version's notice counts.
#[derive(Clone)]
struct Pass {
    origin: Origin,
    off: bool,
    confirmed: bool,
    /// The settings did not read ([`settings_unread`]).
    unread: bool,
    /// What the entry's `seen` opens to.
    seen: Option<manifold_secrets::Zeroizing<String>>,
}

impl Pass {
    fn of(cx: &App, id: &str) -> Pass {
        let held = held(cx, id, None);
        let seen = opened_text(entry(cx, id).get("seen"), cx);
        let (off, confirmed) = (held.off, held.confirmed);
        Pass { origin: origin(cx, id), off, confirmed, unread: settings_unread(cx), seen }
    }

    fn gate(&self, id: &str, loaded: &Loaded) -> Gate {
        let text = grant::seen_text(id, &loaded.hash);
        let seen = self.seen.as_ref().is_some_and(|seen| **seen == text);
        let unread = self.unread && !crate::shipped::mod_as_shipped(id, &loaded.hash);
        trust::gate(self.origin, Held { off: self.off, seen, confirmed: self.confirmed, unread })
    }
}

/// The mods whose save [`look`] starts once before [`take`] replaces what runs, and where their
/// commands would run.
pub struct Running {
    mods: BTreeMap<String, Pass>,
    workdir: Workdir,
}

impl Running {
    /// A look that starts nothing: one that only wants to know which mods changed.
    fn none() -> Running {
        Running { mods: BTreeMap::new(), workdir: Workdir::Untrusted }
    }

    /// The mods that run now.
    fn now(cx: &App) -> Running {
        let Some(mods) = cx.try_global::<Mods>() else { return Running::none() };
        let runs = mods.mods.values().filter(|m| m.runner.is_some());
        let mods_now = runs.map(|m| (m.id.clone(), Pass::of(cx, &m.id))).collect();
        Running { mods: mods_now, workdir: mods.told.workdir.clone() }
    }

    /// Whether `loaded`, a save of mod `id`, is started once apart: the code may run, or a
    /// Customise run wrote it over the version that runs (#1025: a broken save of Customise keeps that version too). Someone else's new version is
    /// never started before its notice.
    fn tries(&self, id: &str, loaded: &Loaded) -> bool {
        let gate = self.mods.get(id).map(|pass| pass.gate(id, loaded));
        matches!(gate, Some(Gate::Run | Gate::Drawer))
    }

    /// Whether `loaded` waits for the user's Turn on: its try reads no store of theirs (#1170).
    fn unturned(&self, id: &str, loaded: &Loaded) -> bool {
        let gate = self.mods.get(id).map(|pass| pass.gate(id, loaded));
        matches!(gate, Some(Gate::Drawer))
    }
}

/// `check_mod` (#1025): mod `id` of the mods folder `dir` read, and started once apart
/// ([`starts`]) if `gate` lets its code run. The running mod is not touched. `Ok`: what it did,
/// and the view it showed, for its size (#1170); `Err`: the one line why it does not load, its
/// file and line where the engine names them, or that it waits.
fn check(
    dir: &Path,
    id: &str,
    places: &Places,
    workdir: Workdir,
    gate: impl Fn(&Loaded) -> Gate,
) -> Result<(String, Option<Node>), String> {
    // By the folder's entries: a disk that ignores case would open `Clock` for `clock`, which no
    // look runs.
    let there =
        fs::read_dir(dir).into_iter().flatten().flatten().any(|entry| {
            entry.file_name() == *id && entry.file_type().is_ok_and(|kind| kind.is_dir())
        });
    if !folder::is_id(id) || !there {
        return Err(format!("there is no mod {id}: no folder of that name in the mods folder"));
    }
    let at = dir.join(id);
    if !at.join("mod.json").is_file() {
        return Err("mod.json is missing".into());
    }
    let loaded = read(&at, id, places)?;
    // Customise's own code is checked before its Turn on (#1170): a check does nothing it asks.
    let drawer = match gate(&loaded) {
        Gate::Run => false,
        Gate::Drawer => true,
        Gate::Unread => return Err(SETTINGS_UNREAD.into()),
        Gate::Off => return Err(format!("{id} is switched off, so it was not started")),
        Gate::Notice | Gate::Confirm => {
            return Err(format!("{id} waits for the user's yes, so it was not started"));
        }
    };
    let view = starts(dir, id, &loaded, places, workdir, drawer)?;
    let showed = if view.is_some() { "a view" } else { "nothing" };
    let mut text = format!("OK: {id} loads and starts; it showed {showed} at its start.");
    if drawer {
        text.push_str(&format!(" {DRAWER_WAITS}"));
    }
    for warning in &loaded.warnings {
        text.push_str(&format!("\nmod.json: {warning}"));
    }
    Ok((text, view))
}

/// `loaded` started once apart from what runs (`runner::try_start`): the view it showed, if any, or
/// the one line why it does not start, its file and line where the engine names them. Takes some
/// seconds for code that hangs: never on the UI thread.
fn starts(
    dir: &Path,
    id: &str,
    loaded: &Loaded,
    places: &Places,
    workdir: Workdir,
    unturned: bool,
) -> Result<Option<Node>, String> {
    // Code the user has not turned on reads no store of theirs (#1170): its own folder, which no
    // store reads from, is an empty one. Its rights are those it will run with: a dry start
    // starts no fetch or program and hands over no file.
    let store = if unturned { dir.join(id) } else { store_path(dir, id) };
    let spec = RunSpec {
        id: id.to_owned(),
        files: loaded.files.clone(),
        main: loaded.manifest.main.clone(),
        rights: Rights::All,
        places: places.clone(),
        store,
        workdir,
        env_drop: Vec::new(),
        props: Value::Null,
        // The list a running mod gets, without the chords: no `cx` off the UI thread.
        actions: action_list(|_| None::<String>),
    };
    try_start(spec).map_err(|fault| one_line(&fault.to_string()))
}

/// What a check of Customise's code adds: it does not run until the user's yes (#1170).
pub const DRAWER_WAITS: &str = "Checked with an empty store. It runs once the user presses Turn \
    on in the drawer: tell them so.";

/// The work of `check_mod` for mod `id`, to run off the UI thread: its answer, and the view the mod
/// showed. `None` without mods.
pub fn checker(
    cx: &App,
    id: String,
) -> Option<impl FnOnce() -> (Outcome, Option<Node>) + Send + use<>> {
    let mods = cx.try_global::<Mods>()?;
    let (dir, places) = (mods.dir.clone()?, mods.places.clone());
    let workdir = mods.told.workdir.clone();
    let pass = Pass::of(cx, &id);
    // While a Customise run works, what no look has read yet may be its: not marked so far.
    let known = customise_wrote(mods, Some(Instant::now())).then(|| {
        let read = mods.mods.get(&id).and_then(|m| m.read.as_ref().ok());
        read.map(|l| l.hash.clone())
    });
    Some(move || {
        // Only what may run otherwise counts as Customise's: never one off or waiting for a notice.
        let gate = |loaded: &Loaded| match (pass.gate(&id, loaded), &known) {
            (Gate::Run, Some(known)) if known.as_ref() != Some(&loaded.hash) => Gate::Drawer,
            (gate, _) => gate,
        };
        match check(&dir, &id, &places, workdir, gate) {
            Ok((text, view)) => (Outcome::ok(text), view),
            Err(why) => (Outcome::error(format!("Error: {why}")), None),
        }
    })
}

/// The mods of `data` (the data folder), none started yet: [`start`] looks and starts them.
/// Stores of mods whose folder is gone are deleted.
pub fn open(data: Option<&Path>, out: mpsc::Sender<Out>) -> Mods {
    let dir = data.map(|d| d.join(FOLDER));
    let ready = dir.as_deref().map(ensure);
    if let (Some(dir), Some(Err(e))) = (&dir, &ready) {
        log::error!("mods folder {}: {e}", dir.display());
    }
    // A folder that cannot be made may still be one that cannot be read: no mod reads as gone.
    if let (Some(data), Some(Ok(()))) = (data, ready) {
        sweep_stores(&data.join(DATA), &data.join(FOLDER));
        crate::mod_history::sweep(&data.join(FOLDER));
    }
    // Nothing runs before the workspace told where.
    let told = Told {
        agents: json!([]),
        workspace: json!({ "name": "" }),
        workdir: Workdir::Untrusted,
        parts: BTreeMap::new(),
    };
    let record_path = data.map(|d| d.join(RECORD));
    // One still there now is one whose marks the start did not save ([`marks_at_start`]); one
    // that cannot be looked for counts as there.
    let left = record_path.as_deref().is_some_and(|p| p.try_exists().unwrap_or(true));
    Mods {
        dir,
        actions: Value::Null,
        mods: BTreeMap::new(),
        others: Vec::new(),
        stamps: BTreeMap::new(),
        places: places(data),
        env_drop: own_variables(),
        told,
        out,
        toasts: Vec::new(),
        slots: BTreeMap::new(),
        said: Vec::new(),
        acts: Vec::new(),
        named: BTreeSet::new(),
        problems_due: false,
        starts: 0,
        folder: None,
        repo: None,
        customise_alive: 0,
        customise_ended: None,
        record_path,
        record: left,
        unsaved: left,
        befores: BTreeMap::new(),
        put_back_at: BTreeMap::new(),
    }
}

/// Deletes the store of every mod whose folder is gone.
fn sweep_stores(stores: &Path, mods: &Path) {
    let Ok(entries) = fs::read_dir(stores) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".json") else { continue };
        if folder::is_id(id) && !mods.join(id).is_dir() {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// A mod folder's files as a look compares them, without reading them: at most one more than a
/// mod may hold, so a huge folder costs no more than a refused one.
fn stamp(dir: &Path) -> Stamp {
    let mut seen = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(at) = todo.pop() {
        let Ok(entries) = fs::read_dir(&at) else { continue };
        for entry in entries.flatten() {
            if seen.len() > folder::MAX_FILES {
                break;
            }
            let Ok(meta) = fs::symlink_metadata(entry.path()) else { continue };
            if meta.is_dir() {
                todo.push(entry.path());
            }
            seen.push((entry.path(), meta.len(), meta.modified().ok()));
        }
    }
    seen.sort();
    seen
}

/// What a look found: the folders that are mods with their stamps, those read again, and the
/// folders named as no id may be.
#[derive(Default)]
pub struct Look {
    stamps: BTreeMap<String, Stamp>,
    read: BTreeMap<String, Result<Loaded, String>>,
    others: Vec<String>,
    /// When the look began: what it read could have been written up to then.
    started: Option<Instant>,
}

/// The folder looked at: every mod folder whose files changed since `last` is read again.
/// `None` when nothing changed, `others` (the folders named as no id may be) included. Writes
/// nothing. A mod of `running` that reads is also started once apart, as `check_mod` starts it
/// ([`starts`]), where [`Running::tries`] it, and reads as the line why where that fails:
/// [`take`] must know that a save does not load before it ends what runs (#1025). A mod that
/// does not run is never started here.
pub fn look(
    dir: &Path,
    last: &BTreeMap<String, Stamp>,
    others: &[String],
    places: &Places,
    running: &Running,
) -> Option<Look> {
    let mut next = Look { started: Some(Instant::now()), ..Look::default() };
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let is_dir = fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir());
        if !is_dir || !path.join("mod.json").exists() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !folder::is_id(&name) {
            // Anyone's folder name, which `PROBLEMS.txt` lists among Manifold's lines: escaped
            // and cut, so it writes no line of its own.
            next.others.push(name.escape_debug().take(60).collect());
            continue;
        }
        let stamp = stamp(&path);
        if last.get(&name) != Some(&stamp) {
            let mut read = read(&path, &name, places);
            if let Ok(loaded) = &read
                && running.tries(&name, loaded)
            {
                let unturned = running.unturned(&name, loaded);
                let workdir = running.workdir.clone();
                if let Err(line) = starts(dir, &name, loaded, places, workdir, unturned) {
                    read = Err(line);
                }
            }
            next.read.insert(name.clone(), read);
        }
        next.stamps.insert(name, stamp);
    }
    next.others.sort();
    let changed = next.stamps != *last || !next.read.is_empty() || next.others != others;
    changed.then_some(next)
}

impl Look {
    /// What the history keeps of this look (#1024): each mod read good as one text, and the mods
    /// it lost against `last`.
    pub fn for_history(
        &self,
        last: &BTreeMap<String, Stamp>,
    ) -> (Vec<(String, String)>, Vec<String>) {
        let read = self.read.iter().filter_map(|(id, read)| {
            Some((id.clone(), crate::shipped::files_text(&read.as_ref().ok()?.files)))
        });
        let lost = last.keys().filter(|id| !self.stamps.contains_key(*id)).cloned();
        (read.collect(), lost.collect())
    }
}

/// Mod `id` read from `dir`, or the one line why it does not read. What it says quotes the mod's
/// `mod.json`: one line, cut.
pub fn read(dir: &Path, id: &str, places: &Places) -> Result<Loaded, String> {
    let files = folder::read_mod(dir).map_err(|e| one_line(&e))?;
    let text = files.files.get("mod.json").ok_or("mod.json is missing")?;
    let (manifest, warnings) = manifest::parse(id, text, places).map_err(|e| one_line(&e))?;
    if !files.files.contains_key(&manifest.main) {
        return Err(one_line(&format!("{} is missing", manifest.main)));
    }
    let hash = folder::hash(&files);
    let warnings = warnings.iter().take(20).map(|w| one_line(w)).collect();
    // Manifold's own mod as shipped reaches what its mod.json names (#1179): its code is ours, and
    // the scan reads `notice.open` as the network. Any change to it is scanned as every mod is.
    let (none, shipped) = (ModFiles::default(), crate::shipped::mod_as_shipped(id, &hash));
    let reach = trust::reach(if shipped { &none } else { &files }, &manifest.needs).lines();
    Ok(Loaded { files, manifest, hash, warnings, reach })
}

/// How a mod runs: its state, the rights it runs with (`None`: it does not run) and whether a
/// card asks.
pub fn decide(origin: Origin, held: Held) -> (State, Option<Rights>, bool) {
    match trust::gate(origin, held) {
        Gate::Run => (State::On, Some(Rights::All), false),
        Gate::Unread => (State::Error(SETTINGS_UNREAD.into()), None, false),
        Gate::Off => (State::Off, None, false),
        Gate::Notice | Gate::Confirm => (State::New, None, true),
        // Its yes is in the Customise drawer, not on a card.
        Gate::Drawer => (State::New, None, false),
    }
}

/// Whether `sealed` opens to `plain` with this device's key.
fn opens_to(sealed: Option<&Value>, plain: &str, cx: &App) -> bool {
    opened_text(sealed, cx).is_some_and(|opened| opened.as_str() == plain)
}

/// What `sealed` opens to with this device's key; `None` when it does not open.
fn opened_text(sealed: Option<&Value>, cx: &App) -> Option<manifold_secrets::Zeroizing<String>> {
    let sealed = sealed?.as_str()?;
    crate::config::keystore(false, cx)?.decrypt_string(sealed).ok()
}

/// `plain` sealed with this device's key; `None` without a keystore.
fn seal(plain: &str, cx: &App) -> Option<String> {
    crate::config::keystore(true, cx)?.encrypt_string(plain).ok()
}

/// Mod `id`'s entry in `settings.mods`.
fn entry(cx: &App, id: &str) -> Map<String, Value> {
    let all = crate::config::setting_value(cx, SETTING).and_then(Value::as_object);
    all.and_then(|all| all.get(id)?.as_object().cloned()).unwrap_or_default()
}

/// Mod `id`'s entry changed by `change` and saved; an empty one is removed.
fn set_entry(cx: &mut App, id: &str, change: impl FnOnce(&mut Map<String, Value>)) {
    let all = crate::config::setting_value(cx, SETTING).and_then(Value::as_object);
    let mut all = all.cloned().unwrap_or_default();
    let mut one = all.get(id).and_then(Value::as_object).cloned().unwrap_or_default();
    change(&mut one);
    if one.is_empty() {
        all.shift_remove(id);
    } else {
        all.insert(id.to_owned(), Value::Object(one));
    }
    crate::config::set_setting(cx, SETTING, Value::Object(all));
}

/// Whether the settings file did not read at the start (#1145): nobody knows then where a mod
/// came from, nor whether it is off, so for this run only the shipped ones as shipped run.
pub(crate) fn settings_unread(cx: &App) -> bool {
    let config = cx.try_global::<crate::config::AppConfig>();
    config.is_some_and(|c| c.0.fallback.keeps_file())
}

/// What this device holds for mod `id`, for `loaded`'s code.
fn held(cx: &App, id: &str, loaded: Option<&Loaded>) -> Held {
    let entry = entry(cx, id);
    let seen =
        loaded.is_some_and(|l| opens_to(entry.get("seen"), &grant::seen_text(id, &l.hash), cx));
    Held {
        off: entry.get("off").and_then(Value::as_bool) == Some(true),
        seen,
        confirmed: opens_to(entry.get("confirmed"), &grant::confirm_text(id), cx),
        unread: settings_unread(cx)
            && !loaded.is_some_and(|l| crate::shipped::mod_as_shipped(id, &l.hash)),
    }
}

/// Where mod `id` came from, as `settings.modsFrom` names it.
fn origin(cx: &App, id: &str) -> Origin {
    let all = crate::config::setting_value(cx, FROM_SETTING).and_then(Value::as_object);
    origin_of(all.and_then(|all| all.get(id)))
}

/// Where the code mod `id` runs came from: its [`origin`], but for a save of Customise's that did
/// not load. The mark is for that save on the disk (#1025): what runs is the version before it,
/// the user's own or another device's, which had the user's yes.
fn running_origin(cx: &App, id: &str) -> Origin {
    let m = cx.try_global::<Mods>().and_then(|m| m.mods.get(id));
    match (origin(cx, id), m) {
        (Origin::Customise, Some(m)) if m.broken.is_some() => m.ran_as,
        (origin, _) => origin,
    }
}

/// Whether mod `id` may show the notifications or Activity where a layout names it (#1136): the
/// user's own and Manifold's shipped ones. What those show (the notifications' text, the log)
/// never goes to one from the gallery, a link or another device, even after its card's yes, as in
/// [`set_part`], nor while it still runs with its mark gone; Manifold's own show then.
pub fn may_replace_part(cx: &App, id: &str) -> bool {
    let m = cx.try_global::<Mods>().and_then(|m| m.mods.get(id));
    m.is_some_and(|m| m.ran_as == Origin::Own) && running_origin(cx, id) == Origin::Own
}

/// The origin an entry of `settings.modsFrom` names. Any entry there that is no word Manifold
/// knows, one that is no string included, counts as a link: only no entry is the user's own.
fn origin_of(entry: Option<&Value>) -> Origin {
    Origin::parse(entry.map(|e| e.as_str().unwrap_or_default()))
}

/// A Customise run started (#1020): what the looks read from now until a look that starts after
/// its end is marked as Customise's.
pub fn customise_started(cx: &mut App) {
    if cx.has_global::<Mods>() {
        cx.update_global::<Mods, _>(|mods, _| mods.customise_alive += 1);
    }
}

/// A Customise run [`customise_started`] counted ended. What it wrote is marked now, on this
/// thread, so a quit right after its last write cannot leave it unmarked. A crash while a run
/// works, or a write that lands after the quit's look, is marked by the next start from
/// Customise's record ([`customise_record`]).
pub fn customise_ended(cx: &mut App) {
    let next = cx.try_global::<Mods>().and_then(|mods| {
        // Only which mods changed counts here: nothing is started on this thread.
        look(mods.dir.as_deref()?, &mods.stamps, &mods.others, &mods.places, &Running::none())
    });
    if let Some(next) = next {
        let changed: Vec<String> = next.read.into_keys().collect();
        mark_customise(cx, &changed);
    }
    if cx.has_global::<Mods>() {
        cx.update_global::<Mods, _>(|mods, _| {
            mods.customise_alive = mods.customise_alive.saturating_sub(1);
            mods.customise_ended = Some(Instant::now() + KILL_GRACE);
        });
    }
}

/// Whether a look that began at `started` may have read what a Customise run wrote.
fn customise_wrote(mods: &Mods, started: Option<Instant>) -> bool {
    mods.customise_alive > 0
        || mods.customise_ended.is_some_and(|ended| started.is_none_or(|s| s <= ended))
}

/// Whether a mod whose `settings.modsFrom` entry is `entry` becomes Customise's where Customise
/// wrote it: the user's own and a synced one. A synced one's yes on this device holds for any
/// version, so only the drawer's Turn on stops what Customise changed. A gallery's or a link's
/// keeps its origin and its notice, which a change of its code shows again (#1026), and so does
/// one of unknown origin.
fn markable(entry: Option<&Value>) -> bool {
    matches!(origin_of(entry), Origin::Own | Origin::Sync)
}

/// Marks `ids` as written by Customise in `settings.modsFrom` ([`markable`]), before they settle:
/// at once in this run, and saved. One that does not save (#1158) is said once, keeps Customise's
/// record for the next start, and ends Customise for this run ([`marks_unsaved`]). What each was
/// before goes along (#1162): in this run with its files, sealed in its entry for a later one.
fn mark_customise(cx: &mut App, ids: &[String]) {
    let word = Origin::Customise.word().map(Value::from);
    let all = crate::config::setting_value(cx, FROM_SETTING).and_then(Value::as_object);
    let mut all = all.cloned().unwrap_or_default();
    let fresh: Vec<&String> = ids.iter().filter(|id| markable(all.get(*id))).collect();
    if fresh.is_empty() {
        return;
    }
    let held = crate::config::setting_value(cx, SETTING).and_then(Value::as_object);
    let mut held = held.cloned().unwrap_or_default();
    let mut befores = Vec::new();
    for id in fresh {
        let before = before_now(cx, id, origin_of(all.get(id)));
        let mut one = held.get(id).and_then(Value::as_object).cloned().unwrap_or_default();
        // Without a keystore it holds for this run only; an earlier run's goes either way.
        match before.as_ref().and_then(|(before, _)| seal(&before.text(id), cx)) {
            Some(sealed) => one.insert(BEFORE.into(), sealed.into()),
            None => one.shift_remove(BEFORE),
        };
        if one.is_empty() {
            held.shift_remove(id);
        } else {
            held.insert(id.clone(), Value::Object(one));
        }
        all.insert(id.clone(), word.clone().unwrap_or_default());
        befores.push((id.clone(), before));
    }
    if cx.has_global::<Mods>() {
        cx.update_global::<Mods, _>(|mods, _| {
            for (id, before) in befores {
                match before {
                    Some(before) => mods.befores.insert(id, before),
                    None => mods.befores.remove(&id),
                };
            }
        });
    }
    let values = [(FROM_SETTING, Value::Object(all)), (SETTING, Value::Object(held))];
    if save_settings_now(cx, values) {
        return;
    }
    log::error!("what Customise wrote is not marked on disk");
    if cx.has_global::<Mods>() {
        cx.update_global::<Mods, _>(|mods, _| {
            if !std::mem::replace(&mut mods.unsaved, true) {
                mods.toasts.push(MARK_NOT_SAVED.into());
            }
        });
    }
}

/// Sets each of `values` in the settings, at once in this run, and whether they are saved on disk
/// now ([`crate::config::save_setting`] for several in one save).
fn save_settings_now<const N: usize>(cx: &mut App, values: [(&str, Value); N]) -> bool {
    if !crate::config::settings(cx).is_some_and(Value::is_object) {
        return false;
    }
    let saved = crate::config::update_saved(cx, |config| {
        let mut next = config.clone();
        if let Some(settings) = next.get_mut("settings").and_then(Value::as_object_mut) {
            for (key, value) in values {
                settings.insert(key.to_owned(), value);
            }
        }
        next
    });
    matches!(saved, Ok(true))
}

/// What mod `id` is as this run last read it, for its first Customise mark (#1162): new where no
/// look has found it yet, else its version that read good, come `from` the user or another
/// device, with its files and whether it is off. `None` where it never read good: nothing to put
/// back.
fn before_now(cx: &App, id: &str, from: Origin) -> Option<(Before, Option<ModFiles>)> {
    let Some(m) = cx.try_global::<Mods>().and_then(|m| m.mods.get(id)) else {
        return Some((Before::New, None));
    };
    let loaded = m.read.as_ref().ok()?;
    let off = entry(cx, id).get("off").and_then(Value::as_bool) == Some(true);
    let hash = loaded.hash.clone();
    Some((Before::Was { hash, from, off }, Some(loaded.files.clone())))
}

/// What each mod whose folder is gone was before Customise changed it is forgotten (#1162), in a
/// look no Customise run may have written: a mod of that id made later was not there before, so
/// a No on it puts nothing back.
fn forget_gone(cx: &mut App, stamps: &BTreeMap<String, Stamp>) {
    let Some(dir) = cx.try_global::<Mods>().and_then(|m| m.dir.clone()) else { return };
    let gone = |id: &String| {
        let kind = || fs::symlink_metadata(dir.join(id)).err().map(|e| e.kind());
        !stamps.contains_key(id) && kind() == Some(io::ErrorKind::NotFound)
    };
    let held = crate::config::setting_value(cx, SETTING).and_then(Value::as_object);
    let mut sealed = Vec::new();
    for (id, entry) in held.into_iter().flatten() {
        if entry.get(BEFORE).is_some() && gone(id) {
            sealed.push(id.clone());
        }
    }
    for id in &sealed {
        set_entry(cx, id, |entry| {
            entry.shift_remove(BEFORE);
        });
    }
    cx.update_global::<Mods, _>(|mods, _| mods.befores.retain(|id, _| !gone(id)));
}

/// What mod `id` was before Customise first changed it: as this run knows it, with its files,
/// else as its entry's seal says; `None` where neither tells.
fn before_of(cx: &App, id: &str) -> Option<(Before, Option<ModFiles>)> {
    if let Some(known) = cx.try_global::<Mods>().and_then(|m| m.befores.get(id)) {
        return Some(known.clone());
    }
    let text = opened_text(entry(cx, id).get(BEFORE), cx)?;
    Some((Before::parse(id, &text)?, None))
}

/// Whether a mark of what Customise wrote is not saved, in this run or by the start: no Customise
/// agent works then (#1158).
pub fn marks_unsaved(cx: &App) -> bool {
    cx.try_global::<Mods>().is_some_and(|m| m.unsaved)
}

/// Customise's record (#1158), on disk before its agent hears a question: the mods folder as the
/// last look found it, each mod's files' sizes and times ([`stamp_digest`]). It stays until what
/// the answers wrote is marked in the saved settings ([`close_record`]), so a start that finds it
/// marks every mod that is not as it was then ([`marks_at_start`]): a run that ended while an
/// answer worked, or whose mark did not save, leaves no mod of Customise's to run as the user's
/// own. `Err`, the line why the agent must hear nothing: a mark did not save in this run, or the
/// record cannot be written.
pub fn customise_record(cx: &mut App) -> Result<(), String> {
    let Some(mods) = cx.try_global::<Mods>() else { return Ok(()) };
    if mods.unsaved {
        return Err(NOT_MARKED.into());
    }
    let (Some(path), Some(dir)) = (&mods.record_path, &mods.dir) else { return Ok(()) };
    if mods.record {
        return Ok(());
    }
    let mut kept = Map::new();
    for (id, stamp) in &mods.stamps {
        kept.insert(id.clone(), stamp_digest(&dir.join(id), stamp).into());
    }
    if let Err(e) = write_atomic(path, Value::Object(kept).to_string().as_bytes()) {
        log::error!("{}: {e}", path.display());
        return Err(NO_RECORD.into());
    }
    cx.update_global::<Mods, _>(|mods, _| mods.record = true);
    Ok(())
}

/// Customise's record goes once what the answers wrote is marked in the saved settings: none
/// works, and the look that began at `began` began after the last one's grace, so what it read
/// is no answer's.
fn close_record(cx: &mut App, began: Instant) {
    let Some(mods) = cx.try_global::<Mods>() else { return };
    if !mods.record || mods.unsaved || customise_wrote(mods, Some(began)) {
        return;
    }
    if let Some(path) = &mods.record_path
        && let Err(e) = fs::remove_file(path)
        && e.kind() != io::ErrorKind::NotFound
    {
        log::warn!("{}: {e}", path.display());
        return;
    }
    cx.update_global::<Mods, _>(|mods, _| mods.record = false);
}

/// Mod `id` put back by the drawer's No (#1162) or turned on by its Turn on (#1174), its folder
/// `at` as `stamp` found it, in Customise's record where one is on disk: a start after a quit
/// or crash then finds it as it was, not as a change of Customise's. A later write changes its
/// stamp and is marked all the same.
fn record_put_back(cx: &App, id: &str, at: &Path, stamp: &Stamp) {
    let Some(path) = cx.try_global::<Mods>().and_then(|m| m.record_path.clone()) else { return };
    let Ok(text) = fs::read_to_string(&path) else { return };
    // One that does not read counts every mod as changed: left as it is.
    let Ok(Value::Object(mut kept)) = serde_json::from_str::<Value>(&text) else { return };
    kept.insert(id.to_owned(), stamp_digest(at, stamp).into());
    if let Err(e) = write_atomic(&path, Value::Object(kept).to_string().as_bytes()) {
        log::error!("{}: {e}", path.display());
    }
}

/// What Customise's record keeps of mod folder `dir` as `stamp` found it: each file's place in
/// it, size and time, as one digest.
fn stamp_digest(dir: &Path, stamp: &Stamp) -> String {
    use sha2::{Digest, Sha256};
    let mut sha = Sha256::new();
    for (path, size, time) in stamp {
        let name = path.strip_prefix(dir).unwrap_or(path);
        sha.update(name.to_string_lossy().as_bytes());
        sha.update([0]);
        sha.update(size.to_le_bytes());
        let time = time.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok());
        sha.update(time.map_or(u128::MAX, |t| t.as_nanos()).to_le_bytes());
    }
    sha.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The start (#1158): Customise's record, where a run left it (it ended while an answer worked,
/// or a mark of what it wrote did not save), marks every mod of the folder that is not as it was
/// when that answer began as Customise's, in `config` before any mod settles. A run that may write
/// (`writes`) saves the marks, and the record goes once they are saved; until then it stays, each
/// start marks again, and no Customise agent works ([`open`]).
pub(crate) fn marks_at_start(data: &Path, config: &mut ConfigFile, writes: bool) {
    let path = data.join(RECORD);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
        // There, but it does not read: every mod counts as changed.
        Err(_) => String::new(),
    };
    let kept: Map<String, Value> = serde_json::from_str(&text).unwrap_or_default();
    let marks = config.config.get("settings").and_then(|s| s.get(FROM_SETTING));
    let mut marks = marks.and_then(Value::as_object).cloned().unwrap_or_default();
    // Every mod looked at, or the record stays.
    let (mut changed, mut whole) = (false, true);
    match fs::read_dir(data.join(FOLDER)) {
        Ok(entries) => {
            for entry in entries {
                let Ok(entry) = entry else {
                    whole = false;
                    continue;
                };
                let id = entry.file_name().to_string_lossy().into_owned();
                let at = entry.path();
                let is_mod = folder::is_id(&id)
                    && fs::symlink_metadata(&at).is_ok_and(|m| m.is_dir())
                    && at.join("mod.json").exists();
                if !is_mod || !markable(marks.get(&id)) {
                    continue;
                }
                let was = kept.get(&id).and_then(Value::as_str);
                if was != Some(stamp_digest(&at, &stamp(&at)).as_str()) {
                    marks.insert(id, Origin::Customise.word().into());
                    changed = true;
                }
            }
        }
        // No mods folder: no mod of Customise's either.
        Err(e) => whole = e.kind() == io::ErrorKind::NotFound,
    }
    if changed {
        config.config["settings"][FROM_SETTING] = marks.into();
    }
    if !writes {
        return;
    }
    // Each way the record stays says why in the log: the next run's drawer says only that the
    // settings did not save.
    if !whole {
        log::error!("{}: stays, the mods folder did not list whole", path.display());
        return;
    }
    if changed {
        match config.save(&config.config) {
            Ok(true) => {}
            Ok(false) => {
                log::error!(
                    "what Customise wrote is not marked on disk: the settings file is not written"
                );
                return;
            }
            Err(e) => {
                log::error!("what Customise wrote is not marked on disk: {e}");
                return;
            }
        }
    }
    if let Err(e) = fs::remove_file(&path)
        && e.kind() != io::ErrorKind::NotFound
    {
        log::error!("{}: stays, it cannot be removed: {e}", path.display());
    }
}

/// A copy of mod `id` in the mods folder `dir` (`shipped::duplicate_mod`): it comes from where
/// the original does (#1020), so it needs the same yes before
/// it runs. Only a mod the last look knows: what it does not know, nothing marked yet. Its id.
pub fn duplicate(cx: &mut App, dir: &Path, id: &str) -> Result<String, String> {
    if !cx.try_global::<Mods>().is_some_and(|m| m.mods.contains_key(id)) {
        return Err(format!("no mod \"{id}\""));
    }
    crate::shipped::duplicate_mod(dir, id, &mut |from, to| carry_over(cx, from, to))
}

/// A copy of layout `id` (`shipped::duplicate_layout`), the mods it copies along as
/// [`duplicate`] copies one.
pub fn duplicate_layout(
    cx: &mut App,
    layouts: &Path,
    mods: Option<&Path>,
    id: Option<&str>,
) -> Result<String, String> {
    let carry = &mut |from: &str, to: &str| carry_over(cx, from, to);
    crate::shipped::duplicate_layout(layouts, mods, id, carry)
}

/// Gives `to`, the copy of mod `from` about to be made, the original's `settings.modsFrom` entry
/// as it stands and its `off`, saved; what an earlier mod of that id left goes. No `seen` nor
/// `confirmed` comes along: the copy's own notice or confirm asks. An error: not saved, so there
/// must be no copy. One too where the settings did not read: what they hold `from` by is not
/// known then (#1145).
fn carry_over(cx: &mut App, from: &str, to: &str) -> Result<(), String> {
    if settings_unread(cx) {
        return Err("the settings were not read".into());
    }
    match carried(crate::config::settings(cx), from, to) {
        Some(values) => crate::config::set_settings_saved(cx, values),
        None => Ok(()),
    }
}

/// [`carry_over`] at the start, in the config the app then opens with: for an edited shipped mod
/// about to be set aside as `to` (#1137). An error too where the config did not read: what it
/// holds `from` by is not known then.
pub(crate) fn carry_over_at_start(
    config: &mut ConfigFile,
    from: &str,
    to: &str,
) -> Result<(), String> {
    if config.fallback.keeps_file() {
        return Err("the settings were not read".into());
    }
    match carried(config.config.get("settings"), from, to) {
        Some(values) => crate::config::save_settings(config, values),
        None => Ok(()),
    }
}

/// What [`carry_over`] changes in `settings`; `None` where they hold it already.
fn carried(settings: Option<&Value>, from: &str, to: &str) -> Option<[(&'static str, Value); 2]> {
    let all = |key| {
        let all = settings.and_then(|s| s.get(key)).and_then(Value::as_object);
        all.cloned().unwrap_or_default()
    };
    let (mut origins, mut held) = (all(FROM_SETTING), all(SETTING));
    let origin = origins.get(from).cloned();
    let off = held.get(from).and_then(|e| e.get("off")?.as_bool()) == Some(true);
    let off = off.then(|| json!({ "off": true }));
    if origins.get(to) == origin.as_ref() && held.get(to) == off.as_ref() {
        return None;
    }
    for (all, value) in [(&mut origins, origin), (&mut held, off)] {
        match value {
            Some(value) => all.insert(to.to_owned(), value),
            None => all.shift_remove(to),
        };
    }
    Some([(FROM_SETTING, origins.into()), (SETTING, held.into())])
}

/// Brings mod `id` where its files, its origin and its entry put it: started, or stopped.
fn settle(cx: &mut App, id: &str) {
    let Some(m) = cx.try_global::<Mods>().and_then(|m| m.mods.get(id)) else { return };
    let loaded = m.read.as_ref().ok().cloned();
    let origin = running_origin(cx, id);
    let unnamed = crate::shipped::is_shipped(crate::shipped::Kind::Mods, id)
        && !cx.global::<Mods>().named.contains(id);
    let (state, rights, card) = match unnamed {
        true => (State::Off, None, false),
        false => decide(origin, held(cx, id, loaded.as_ref())),
    };
    let parts = origin == Origin::Own;
    let on = rights.is_some();
    let (state, rights, card) = match &loaded {
        Some(_) => (state, rights, card),
        None => {
            let line = m.read.as_ref().err().cloned().unwrap_or_default();
            cx.update_global::<Mods, _>(|mods, _| {
                if let Some(m) = mods.mods.get_mut(id) {
                    (m.state, m.on, m.runner, m.view) = (State::Error(line), on, None, None);
                    m.card = false;
                    end_copies(m, &mut mods.slots, &mut mods.said);
                }
                mods.problems_due = true;
            });
            return;
        }
    };
    let actions = actions_value(cx);
    cx.update_global::<Mods, _>(|mods, _| {
        mods.actions = actions;
        let spec = |mods: &Mods, loaded: &Loaded, rights: Rights| spec_of(mods, id, loaded, rights);
        let started = match (&rights, &loaded) {
            (Some(rights), Some(loaded)) => {
                let m = &mods.mods[id];
                let same = m.runner.as_ref().is_some_and(|(_, r)| r == rights);
                (m.fault.is_none() && !same).then(|| spec(&*mods, loaded, rights.clone()))
            }
            _ => None,
        };
        let told = mods.told.clone();
        let out = mods.out.clone();
        if started.is_some() {
            mods.starts += 1;
        }
        let run = mods.starts;
        let Some(m) = mods.mods.get_mut(id) else { return };
        (m.on, m.card, m.ran_as) = (on, card, origin);
        m.state = match &m.fault {
            Some(line) if on => State::Error(line.clone()),
            _ => state,
        };
        if rights.is_none() || m.fault.is_some() {
            m.runner = None;
            end_copies(m, &mut mods.slots, &mut mods.said);
            if !on {
                m.view = None;
            }
        }
        if let Some(mut spec) = started {
            let rights = spec.rights.clone();
            // The old one ends first: its store is the new one's. Its copies start again with
            // the new one ([`set_pane_copies`], [`set_slots`]).
            m.runner = None;
            end_copies(m, &mut mods.slots, &mut mods.said);
            // What it says names it with its number (`take_out`).
            spec.id = format!("{id} {run}");
            m.run = run;
            let runner = Runner::spawn(spec, out);
            runner.send(In::Agents(told.agents));
            runner.send(In::Workspace(told.workspace));
            for (name, value) in told.parts.into_iter().filter(|_| parts) {
                runner.send(In::Part(name, value));
            }
            m.runner = Some((runner, rights));
        }
        mods.problems_due = true;
    });
}

/// What a look that began at `began` found ([`look`]), taken in ([`take`]); then Customise's
/// record goes where it may ([`close_record`]).
fn took(next: Option<Look>, began: Instant, cx: &mut App) {
    if let Some(mut next) = next {
        not_put_back(&mut next, began, cx);
        take(next, cx);
    }
    close_record(cx, began);
}

/// #1162: a look that began at `began`, before the drawer's No put a mod back, compared and read
/// that mod's files as they were before: what the No replaced, or already a later write that its
/// mark no longer holds. Nothing of that mod is taken from it; a later look reads what is there
/// now against what the No put back.
fn not_put_back(next: &mut Look, began: Instant, cx: &mut App) {
    cx.update_global::<Mods, _>(|mods, _| {
        mods.put_back_at.retain(|id, at| {
            let older = began <= *at;
            if older {
                next.read.remove(id);
                match mods.stamps.get(id) {
                    Some(stamp) => next.stamps.insert(id.clone(), stamp.clone()),
                    None => next.stamps.remove(id),
                };
            }
            older
        });
    });
}

/// Takes a look's result in: a mod read again starts again with its new code, one whose folder
/// is gone stops. A running mod's save that does not load (its files do not read, or its code
/// fails at its start) replaces nothing (#1025): its last
/// good version runs on as it was, as a theme file's stays in use, and the line why is its
/// problem (`PROBLEMS.txt`, Settings, a toast) until a save loads. One that Customise wrote too:
/// its mark stays for the save that loads, which then waits for the drawer's yes.
pub(crate) fn take(next: Look, cx: &mut App) {
    let changed: Vec<String> = next.read.keys().cloned().collect();
    // Marked before any of them settles, so none runs before its yes.
    let wrote = customise_wrote(cx.global::<Mods>(), next.started);
    if wrote {
        mark_customise(cx, &changed);
    } else {
        forget_gone(cx, &next.stamps);
    }
    cx.update_global::<Mods, _>(|mods, _| {
        mods.mods.retain(|id, _| next.stamps.contains_key(id));
        mods.slots.retain(|_, slot| next.stamps.contains_key(&slot.mod_id));
        mods.said.retain(|said| next.stamps.contains_key(&said.from));
        let dir = mods.dir.clone();
        for (id, read) in next.read {
            let name = read.as_ref().map_or_else(|_| id.clone(), |l| l.manifest.name.clone());
            let m = mods.mods.entry(id.clone()).or_insert_with(|| Mod {
                id: id.clone(),
                name: name.clone(),
                read: Err(String::new()),
                state: State::New,
                on: false,
                view: None,
                log: Vec::new(),
                fault: None,
                broken: None,
                // Until it settles: not the user's own.
                ran_as: Origin::Link,
                card: false,
                runner: None,
                run: 0,
                copies: BTreeMap::new(),
                copy_failed: false,
                from: None,
            });
            // A save that does not load still names its original, read on its own.
            m.from = match &read {
                Ok(loaded) => loaded.manifest.from.clone(),
                Err(_) => dir.as_deref().and_then(|d| from_on_disk(&d.join(&id))).or(m.from.take()),
            };
            if let (Err(line), Some(_)) = (&read, &m.runner) {
                // Said once per problem: a save that fails the same way again adds no toast.
                if m.broken.as_ref() != Some(line) {
                    mods.toasts.push(format!("{}: {line}", m.name));
                }
                m.broken = Some(line.clone());
                continue;
            }
            // New code: what failed before is gone, and the old instance ends with its view.
            (m.name, m.read, m.fault, m.runner, m.view) = (name, read, None, None, None);
            m.broken = None;
            end_copies(m, &mut mods.slots, &mut mods.said);
            m.copy_failed = false;
        }
        mods.stamps = next.stamps;
        mods.others = next.others;
        mods.problems_due = true;
    });
    for id in changed {
        settle(cx, &id);
    }
}

/// The mod an instance's word `tagged` (`<id> <its number>`, a copy's `<id> <its number>
/// <pane>` or `<id> <its number> @<slot>`) is from, while that instance is its current one, with
/// where the copy is.
fn current(mods: &Mods, tagged: &str) -> Option<(String, Option<CopyAt>)> {
    let mut words = tagged.split(' ');
    let (id, run) = (words.next()?, words.next()?.parse::<u64>().ok()?);
    let m = mods.mods.get(id)?;
    let Some(at) = words.next() else {
        return (run == m.run).then(|| (id.to_owned(), None));
    };
    let live = |copy: &PaneCopy| copy.runner.is_some() && copy.start == run;
    if let Some(slot) = at.strip_prefix('@') {
        let live = mods.slots.get(slot).is_some_and(|s| s.mod_id == id && live(&s.copy));
        return live.then(|| (id.to_owned(), Some(CopyAt::Slot(slot.to_owned()))));
    }
    let pane = at.parse::<u64>().ok()?;
    m.copies.get(&pane).is_some_and(live).then(|| (id.to_owned(), Some(CopyAt::Pane(pane))))
}

/// What the copy of mod `id` in `slot` said (#1023): its view, or that it ended.
fn take_slot_out(mods: &mut Mods, id: &str, slot: &str, out: Out) {
    let name = mods.mods.get(id).map_or_else(|| id.to_owned(), |m| m.name.clone());
    let Some(copy) = mods.slots.get_mut(slot).map(|s| &mut s.copy) else { return };
    match out {
        Out::Show(_, node) => copy.view = Some(node),
        Out::Off(_, line) => {
            let toast = format!("{name}: {line}");
            if !mods.toasts.contains(&toast) {
                mods.toasts.push(toast);
            }
            (copy.runner, copy.view) = (None, None);
        }
        Out::Log(..) | Out::Open(..) | Out::Do(..) | Out::Act(..) | Out::Action(..) => {}
    }
}

/// What a copy on `pane` of mod `id` said (#1022): its view, or that it ended, which ends only
/// the copy; the first to fail says so for all. Its log goes nowhere: the mod's own is
/// `PROBLEMS.txt`'s.
fn take_copy_out(mods: &mut Mods, id: &str, pane: u64, out: Out) {
    let Some(m) = mods.mods.get_mut(id) else { return };
    let Some(copy) = m.copies.get_mut(&pane) else { return };
    match out {
        Out::Show(_, node) => copy.view = Some(node),
        Out::Off(_, line) => {
            (copy.runner, copy.view) = (None, None);
            if !std::mem::replace(&mut m.copy_failed, true) {
                mods.toasts.push(format!("{}: {line}", m.name));
            }
        }
        Out::Log(..) | Out::Open(..) | Out::Do(..) | Out::Act(..) | Out::Action(..) => {}
    }
}

/// What a running mod said, taken in. What an instance that ended still says is dropped: a late
/// "took too long" of old code must not end the new code.
pub(crate) fn take_out(out: Out, cx: &mut App) {
    let (Out::Show(tagged, _)
    | Out::Log(tagged, _)
    | Out::Off(tagged, _)
    | Out::Open(tagged, _)
    | Out::Do(tagged, _)
    | Out::Act(tagged, ..)
    | Out::Action(tagged, _)) = &out;
    let Some((id, at)) = cx.try_global::<Mods>().and_then(|m| current(m, tagged)) else {
        return;
    };
    if let Out::Open(_, url) = &out {
        cx.open_url(url.as_str());
        return;
    }
    if let Out::Do(_, what) = out {
        let said = Said { from: id, at, what };
        cx.update_global::<Mods, _>(|mods, _| mods.said.push(said));
        return;
    }
    // Manifold's actions are for the user's own mods and its shipped ones (#1027): never for
    // one from the gallery, a link or another device, even after its card's yes. A copy's
    // click acts as the mod's own does. A key's action (#1053) too.
    if let Out::Act(_, act, args) = out {
        if origin(cx, &id) == Origin::Own {
            cx.update_global::<Mods, _>(|mods, _| mods.acts.push((act, args)));
        }
        return;
    }
    if let Out::Action(_, name) = &out {
        if origin(cx, &id) == Origin::Own {
            run_action(name, cx);
        }
        return;
    }
    match at {
        Some(CopyAt::Pane(pane)) => {
            cx.update_global::<Mods, _>(|mods, _| take_copy_out(mods, &id, pane, out));
            return;
        }
        Some(CopyAt::Slot(slot)) => {
            cx.update_global::<Mods, _>(|mods, _| take_slot_out(mods, &id, &slot, out));
            return;
        }
        None => {}
    }
    cx.update_global::<Mods, _>(|mods, _| match out {
        Out::Show(_, node) => {
            if let Some(m) = mods.mods.get_mut(&id).filter(|m| m.runner.is_some()) {
                m.view = Some(node);
            }
        }
        Out::Log(_, log) => {
            if let Some(m) = mods.mods.get_mut(&id) {
                m.log = log.lines().map(str::to_owned).collect();
                mods.problems_due = true;
            }
        }
        Out::Off(_, line) => {
            if let Some(m) = mods.mods.get_mut(&id).filter(|m| m.runner.is_some()) {
                mods.toasts.push(format!("{}: {line}", m.name));
                (m.fault, m.state, m.runner) = (Some(line.clone()), State::Error(line), None);
                // Its copies end with it (#1022, #1023).
                end_copies(m, &mut mods.slots, &mut mods.said);
                mods.problems_due = true;
            }
        }
        Out::Open(..) | Out::Do(..) | Out::Act(..) | Out::Action(..) => {}
    });
}

/// `PROBLEMS.txt`'s path and text, when the mods did something since it was written.
fn problems(cx: &mut App) -> Option<(PathBuf, String)> {
    let mods = cx.try_global::<Mods>().filter(|m| m.problems_due)?;
    let dir = mods.dir.clone()?;
    let mut lines: Vec<(String, String, Vec<String>)> = Vec::new();
    for m in mods.mods.values() {
        lines.push((m.id.clone(), m.problem(), m.log.clone()));
        let warnings = m.read.as_ref().map(|l| l.warnings.as_slice()).unwrap_or_default();
        lines.extend(warnings.iter().map(|w| (m.id.clone(), w.clone(), Vec::new())));
    }
    for other in &mods.others {
        let line = "not loaded: a mod's folder is named with a-z, 0-9 and -, at most 40";
        lines.push((other.clone(), line.into(), Vec::new()));
    }
    let checked = chrono::Local::now().format("%H:%M:%S").to_string();
    cx.update_global::<Mods, _>(|mods, _| mods.problems_due = false);
    Some((dir.join(PROBLEMS), guide::problems(&checked, &lines)))
}

fn write_problems((path, text): (PathBuf, String)) {
    if let Err(e) = write_atomic(&path, text.as_bytes()) {
        log::error!("{}: {e}", path.display());
    }
}

/// Looks at the folder now and then once a second, off the UI thread, and takes in what the
/// runners say, for as long as the app runs. Without the flag or a data folder: nothing.
pub fn start(data: Option<&Path>, cx: &mut App) {
    if !enabled() || data.is_none() {
        return;
    }
    let (out, said) = mpsc::channel();
    cx.set_global(open(data, out));
    // A mod's commands end with it: the app's quit ends them all.
    cx.on_app_quit(|cx| {
        if cx.has_global::<Mods>() {
            cx.update_global::<Mods, _>(|mods, _| {
                mods.slots.clear();
                mods.mods.clear();
            });
        }
        async {}
    })
    .detach();
    // The runners' std channel, carried over to the UI thread.
    let (tx, rx) = async_channel::unbounded::<Out>();
    std::thread::Builder::new()
        .name("mods out".into())
        .spawn(move || {
            while let Ok(out) = said.recv() {
                if tx.send_blocking(out).is_err() {
                    break;
                }
            }
        })
        .ok();
    cx.spawn(async move |cx| {
        while let Ok(out) = rx.recv().await {
            cx.update(|cx| take_out(out, cx));
        }
    })
    .detach();
    let Some(dir) = folder(cx) else { return };
    cx.spawn(async move |cx| {
        // The first look waits (2 s at most) until the workspace told where commands run: a mod
        // that runs one at its start is not refused for nothing.
        for _ in 0..40 {
            find_repo(cx).await;
            let told = cx.update(|cx| {
                let mods = cx.try_global::<Mods>();
                mods.is_none_or(|m| m.repo.is_some() || m.told.workdir != Workdir::Untrusted)
            });
            if told {
                break;
            }
            cx.background_executor().timer(Duration::from_millis(50)).await;
        }
        // #1024: what the first look finds was saved before this run: no save of it replaces it.
        let mut first = true;
        loop {
            // A repository made or trusted since counts, before a mod starts in it.
            // shortcut: the active folder on a dead share holds the look (and the mods keep the
            // last folder, unchecked meanwhile) until it times out; a look of its own for the
            // repository, and Untrusted after a few seconds, if that is missed.
            find_repo(cx).await;
            let last = cx.update(|cx| {
                let mods = cx.try_global::<Mods>()?;
                let (stamps, others) = (mods.stamps.clone(), mods.others.clone());
                Some((stamps, others, mods.places.clone(), Running::now(cx)))
            });
            let Some((last, others, places, running)) = last else { break };
            let at = dir.clone();
            let began = Instant::now();
            let work = async move {
                let next = look(&at, &last, &others, &places, &running);
                // #1024: every good version kept, as a theme's and a layout's.
                if let Some(next) = &next {
                    let (read, lost) = next.for_history(&last);
                    let now = manifold_core::clock::epoch_now_ms();
                    let back = if first { manifold_core::theme_history::BURST_MS } else { 0 };
                    crate::mod_history::remember(&at, &read, &lost, now.saturating_sub(back));
                }
                next
            };
            first = false;
            let next = cx.background_executor().spawn(work).await;
            let problems = cx.update(|cx| {
                took(next, began, cx);
                problems(cx)
            });
            if let Some(problems) = problems {
                cx.background_executor().spawn(async move { write_problems(problems) }).await;
            }
            cx.background_executor().timer(WATCH_EVERY).await;
        }
    })
    .detach();
}

/// The repository `folder` is in, as git finds it: from the folder with its links resolved
/// (`manifold_git::preflight::real`), a bare one (its `HEAD`) too. A `.git` of any kind counts,
/// and a `HEAD` that is no folder, a link that leads nowhere included; an entry that cannot be
/// looked at counts too. A stray `HEAD` makes the folders under it untrusted, never trusted.
/// `None` outside one.
fn repo_root(folder: &Path) -> Option<PathBuf> {
    let real = manifold_git::preflight::real(folder);
    // A folder that is away (a dead share, a drive gone) cannot tell: no command runs there.
    if fs::symlink_metadata(&real).is_err() {
        return Some(real);
    }
    let there = |path: PathBuf, folder_too: bool| match fs::symlink_metadata(path) {
        Ok(meta) => folder_too || !meta.is_dir(),
        Err(e) => !matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory),
    };
    let found =
        real.ancestors().find(|at| there(at.join(".git"), true) || there(at.join("HEAD"), false));
    found.map(Path::to_path_buf)
}

/// Where a mod's command runs for the active tab's `folder` and the repository it is in (`repo`,
/// `None` while not looked for): the home folder without a folder, nowhere until it was looked
/// for, and never in a repository the user has not trusted (#271; `trusted` asks the trust file).
pub fn workdir(
    folder: Option<&Path>,
    repo: Option<&Option<PathBuf>>,
    trusted: impl Fn(&Path) -> bool,
) -> Workdir {
    let Some(folder) = folder else { return Workdir::Home };
    match repo {
        Some(None) => Workdir::Folder(folder.to_path_buf()),
        Some(Some(root)) if trusted(root) => Workdir::Folder(folder.to_path_buf()),
        _ => Workdir::Untrusted,
    }
}

/// [`workdir`] for the folder last told, with the trust file as it is now.
fn workdir_now(cx: &mut App) -> Workdir {
    let Some(mods) = cx.try_global::<Mods>() else { return Workdir::Untrusted };
    let (folder, repo) = (mods.folder.clone(), mods.repo.clone());
    let git = crate::workspace::git_service(cx);
    workdir(folder.as_deref(), repo.as_ref(), |root| git.is_trusted(&root.to_string_lossy()))
}

/// Looks for the told folder's repository off the UI thread (it walks the disk, and a folder on a
/// dead share would hang the window), then tells the runners where their commands run.
async fn find_repo(cx: &mut gpui::AsyncApp) {
    let folder = cx.update(|cx| cx.try_global::<Mods>().and_then(|m| m.folder.clone()));
    let Some(folder) = folder else { return };
    let at = folder.clone();
    let root = cx.background_executor().spawn(async move { repo_root(&at) }).await;
    cx.update(|cx| {
        let Some(mods) = cx.try_global::<Mods>() else { return };
        if mods.folder.as_ref() != Some(&folder) {
            return;
        }
        // Only a change touches the global: each touch draws the workspace again.
        if mods.repo.as_ref() != Some(&root) {
            cx.update_global::<Mods, _>(|mods, _| mods.repo = Some(root));
        }
        let workdir = workdir_now(cx);
        if cx.global::<Mods>().told.workdir != workdir {
            cx.update_global::<Mods, _>(|mods, _| {
                let told = Told { workdir, ..mods.told.clone() };
                mods.tell(told);
            });
        }
    });
}

/// One agent as the workspace has it now.
pub struct AgentNow {
    pub id: String,
    pub name: String,
    pub tab: String,
    pub agent: String,
    /// One of `manifold_mods::view::STATES`.
    pub state: &'static str,
    pub detail: String,
    /// How long its state has held, in ms.
    pub held: u64,
}

/// The agents as `manifold.agents()` gives them. An agent whose state held since it was last
/// told keeps its `since`, so a list that did not change is the same value.
fn agents_value(agents: Vec<AgentNow>, last: &Value, now: u64) -> Value {
    let before = |id: &str, state: &str| {
        let last = last.as_array()?.iter().find(|a| a["id"] == id && a["state"] == state)?;
        last["since"].as_u64()
    };
    let one = |a: AgentNow| {
        let since = before(&a.id, a.state).unwrap_or(now.saturating_sub(a.held));
        json!({ "id": a.id, "name": a.name, "tab": a.tab, "agent": a.agent, "state": a.state,
            "detail": a.detail, "since": since })
    };
    Value::Array(agents.into_iter().map(one).collect())
}

impl Mods {
    /// `next` told: what of it changed goes to every running mod.
    fn tell(&mut self, next: Told) {
        let runners = || {
            let slots = self.slots.values().filter_map(|s| s.copy.runner.as_ref());
            self.mods
                .values()
                .flat_map(|m| {
                    let copies = m.copies.values().filter_map(|c| c.runner.as_ref());
                    m.runner.as_ref().map(|(r, _)| r).into_iter().chain(copies)
                })
                .chain(slots)
        };
        // Where commands run first: a mod answers a new tab at once.
        if self.told.workdir != next.workdir {
            runners().for_each(|r| r.send(In::Workdir(next.workdir.clone())));
        }
        if self.told.agents != next.agents {
            runners().for_each(|r| r.send(In::Agents(next.agents.clone())));
        }
        if self.told.workspace != next.workspace {
            runners().for_each(|r| r.send(In::Workspace(next.workspace.clone())));
        }
        self.told = next;
    }
}

/// The agents, the active tab and its folder, as the workspace has them now: each that changed
/// goes to every running mod. A new folder and its tab reach them together with where their
/// commands run, once its repository was looked for ([`find_repo`]): until then they keep the
/// last ones, so a mod that answers a new tab with a command is not refused for nothing.
pub fn set_context(cx: &mut App, agents: Vec<AgentNow>, workspace: Value, folder: Option<PathBuf>) {
    let Some(mods) = cx.try_global::<Mods>() else { return };
    let agents = agents_value(agents, &mods.told.agents, manifold_core::clock::epoch_now_ms());
    let moved = mods.folder != folder;
    let waits = folder.is_some() && (moved || mods.repo.is_none());
    // Each touch of the global draws the workspace again: none while nothing changed.
    let same = mods.told.agents == agents && (waits || mods.told.workspace == workspace);
    if !moved && same {
        return;
    }
    if moved {
        cx.update_global::<Mods, _>(|mods, _| (mods.folder, mods.repo) = (folder, None));
        cx.spawn(async move |cx| find_repo(cx).await).detach();
    }
    let next = if waits {
        Told { agents, ..cx.global::<Mods>().told.clone() }
    } else {
        let parts = cx.global::<Mods>().told.parts.clone();
        Told { agents, workspace, workdir: workdir_now(cx), parts }
    };
    cx.update_global::<Mods, _>(|mods, _| mods.tell(next));
}

/// Every action a mod can run, `[{ name, label, shortcut }]`, the shortcut as Settings has it
/// now (`null` for none).
fn actions_value(cx: &App) -> Value {
    let config = cx.try_global::<crate::config::AppConfig>().map(|c| &c.0.config);
    let bindings = crate::resolved_bindings(config);
    action_list(|name| {
        manifold_core::keybindings::Action::from_id(name).and_then(|k| bindings.chord(k))
    })
}

/// Every action a mod can run, each with `shortcut(name)`.
fn action_list<S: serde::Serialize>(shortcut: impl Fn(&str) -> Option<S>) -> Value {
    let flags = crate::workspace::picker_flags();
    let list = manifold_core::picker::mod_actions(&flags, cfg!(target_os = "macos"));
    let one = |(name, label): (&str, &str)| json!({ "name": name, "label": label, "shortcut": shortcut(name) });
    Value::Array(list.into_iter().map(one).collect())
}

/// After a chord changed: every running mod, its copies on the panes and in the slots too
/// (#1022, #1023), gets the actions with their new shortcuts.
pub(crate) fn tell_actions(cx: &mut App) {
    if cx.try_global::<Mods>().is_none() {
        return;
    }
    let next = actions_value(cx);
    cx.update_global::<Mods, _>(|mods, _| {
        if mods.actions == next {
            return;
        }
        let slots = mods.slots.values().filter_map(|s| s.copy.runner.as_ref());
        let runners = mods.mods.values().flat_map(|m| {
            let copies = m.copies.values().filter_map(|c| c.runner.as_ref());
            m.runner.as_ref().map(|(r, _)| r).into_iter().chain(copies)
        });
        runners.chain(slots).for_each(|r| r.send(In::Actions(next.clone())));
        mods.actions = next;
    });
}

/// Runs action `name` as its key would: in the window in front, else the first. Ctrl+K's action
/// first, so one both have runs as Ctrl+K runs it.
fn run_action(name: &str, cx: &mut App) {
    let key = || crate::key_action(manifold_core::keybindings::Action::from_id(name)?);
    let Some(action) = crate::picker::action_for(name).or_else(|| key().map(|(a, _)| a)) else {
        return;
    };
    let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) else {
        return;
    };
    let _ = window.update(cx, |_, window, cx| window.dispatch_action(action, cx));
}

/// A click on button `click` of mod `id`'s tab, or of its copy on a pane (#1022) or in a slot
/// (#1023).
pub fn click(cx: &App, id: &str, at: Option<&CopyAt>, click: u32) {
    send_click(cx, id, at, In::Click(click));
}

/// A click on a shape of mod `id`'s canvas, in its copy `at`: its `onClick` gets `data` (#1056).
pub fn click_at(cx: &App, id: &str, at: Option<&CopyAt>, click: u32, data: Value) {
    send_click(cx, id, at, In::ClickAt(click, data));
}

/// `what` to the runner of mod `id`'s copy `at`, its own instance for `None`.
fn send_click(cx: &App, id: &str, at: Option<&CopyAt>, what: In) {
    let Some(mods) = cx.try_global::<Mods>() else { return };
    let Some(m) = mods.mods.get(id) else { return };
    let runner = match at {
        Some(CopyAt::Pane(pane)) => m.copies.get(pane).and_then(|c| c.runner.as_ref()),
        Some(CopyAt::Slot(slot)) => {
            mods.slots.get(slot).filter(|s| s.mod_id == id).and_then(|s| s.copy.runner.as_ref())
        }
        None => m.runner.as_ref().map(|(r, _)| r),
    };
    if let Some(runner) = runner {
        runner.send(what);
    }
}

/// Mod `id`'s store, for the mods folder `dir`.
fn store_path(dir: &Path, id: &str) -> PathBuf {
    dir.parent().unwrap_or(Path::new(".")).join(DATA).join(format!("{id}.json"))
}

/// Which parts of a terminal the layout in use puts a mod in place of (#1023): its right-click
/// menu, and the opening of a clicked link. Set by the workspace as its layout changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Replaced {
    pub terminal_menu: bool,
    pub links: bool,
}

impl Global for Replaced {}

/// What the layout in use replaces of a terminal (#1023); nothing without mods.
pub fn replaced(cx: &App) -> Replaced {
    cx.try_global::<Replaced>().copied().unwrap_or_default()
}

/// What starts mod `id` with `rights`; its copy on a pane gets that pane's `props` (#1022).
fn spec_of(mods: &Mods, id: &str, loaded: &Loaded, rights: Rights) -> RunSpec {
    RunSpec {
        id: id.to_owned(),
        files: loaded.files.clone(),
        main: loaded.manifest.main.clone(),
        rights,
        places: mods.places.clone(),
        store: store_path(mods.dir.as_deref().unwrap_or(Path::new("")), id),
        workdir: mods.told.workdir.clone(),
        env_drop: mods.env_drop.clone(),
        props: Value::Null,
        actions: mods.actions.clone(),
    }
}

/// The panes a layout draws mod `want.0` on as their header, each with what it knows of its
/// pane (`{"pane": {...}}`), #1022: each gets a copy of the mod, started with the rights of the
/// mod's own instance (none while that is not running), told when its pane changes, and ended
/// with its pane. Once a copy failed ([`Mod::copy_failed`]) a new pane gets a place without a
/// runner. Every other mod's copies end; `None`: every copy. Touches the global only when something
/// changes.
pub fn set_pane_copies(cx: &mut App, want: Option<(&str, Vec<(u64, Value)>)>) {
    let Some(mods) = cx.try_global::<Mods>() else { return };
    let (want_id, panes) = match &want {
        Some((id, panes)) => (Some(*id), panes.as_slice()),
        None => (None, &[][..]),
    };
    let stale = mods.mods.values().any(|m| Some(m.id.as_str()) != want_id && !m.copies.is_empty());
    let differs = want_id.and_then(|id| mods.mods.get(id)).is_some_and(|m| {
        let running = m.runner.is_some();
        let keys_differ = m.copies.len() != panes.len()
            || panes
                .iter()
                .any(|(pane, props)| m.copies.get(pane).is_none_or(|c| c.props != *props));
        (running || !m.copies.is_empty()) && keys_differ
    });
    if !stale && !differs {
        return;
    }
    // Manifold's data reaches a copy as it reaches the mod's own instance (#1027).
    let parts = want_id.is_some_and(|id| origin(cx, id) == Origin::Own);
    cx.update_global::<Mods, _>(|mods, _| {
        for m in mods.mods.values_mut().filter(|m| Some(m.id.as_str()) != want_id) {
            m.copies.clear();
        }
        let Some(id) = want_id else { return };
        let Some(m) = mods.mods.get(id) else { return };
        let (Some((_, rights)), Ok(loaded)) = (&m.runner, &m.read) else {
            if let Some(m) = mods.mods.get_mut(id) {
                m.copies.clear();
            }
            return;
        };
        let (rights, loaded, failed) = (rights.clone(), loaded.clone(), m.copy_failed);
        let told = mods.told.clone();
        let out = mods.out.clone();
        let mut starts = Vec::new();
        for (pane, props) in panes {
            if !mods.mods[id].copies.contains_key(pane) {
                let mut spec = spec_of(mods, id, &loaded, rights.clone());
                // What it says names it with its own number and its pane (`current`).
                mods.starts += 1;
                spec.id = format!("{id} {} {pane}", mods.starts);
                spec.props = props.clone();
                starts.push((*pane, mods.starts, spec));
            }
        }
        let Some(m) = mods.mods.get_mut(id) else { return };
        m.copies.retain(|pane, _| panes.iter().any(|(p, _)| p == pane));
        for (pane, props) in panes {
            if let Some(copy) = m.copies.get_mut(pane)
                && copy.props != *props
            {
                copy.props = props.clone();
                if let Some(runner) = &copy.runner {
                    runner.send(In::Props(props.clone()));
                }
            }
        }
        for (pane, start, spec) in starts {
            let props = spec.props.clone();
            let runner = (!failed).then(|| {
                let runner = Runner::spawn(spec, out.clone());
                runner.send(In::Agents(told.agents.clone()));
                runner.send(In::Workspace(told.workspace.clone()));
                for (name, value) in told.parts.iter().filter(|_| parts) {
                    runner.send(In::Part(name, value.clone()));
                }
                runner
            });
            m.copies.insert(pane, PaneCopy { runner, start, view: None, props });
        }
    });
}

/// Whether a copy of mod `id` runs on `pane`, or starts with the next frame (#1022).
pub fn copy_runs(cx: &App, id: &str, pane: u64) -> bool {
    let Some(m) = cx.try_global::<Mods>().and_then(|m| m.mods.get(id)) else { return false };
    match m.copies.get(&pane) {
        Some(copy) => copy.runner.is_some(),
        None => m.runner.is_some() && !m.copy_failed,
    }
}

/// What mod `id`'s copy on `pane` shows now (#1022).
pub fn copy_view(cx: &App, id: &str, pane: u64) -> Option<Node> {
    cx.try_global::<Mods>()?.mods.get(id)?.copies.get(&pane)?.view.clone()
}

/// The window's slots as the workspace wants them now (#1023), each `(slot, mod, props)`: a
/// copy of that mod in each, started with the rights of the mod's own instance (none while that
/// is not running), told when its props change, and ended once its slot is not wanted or with the
/// mod's own instance (`end_copies`). Touches the global only when something changes.
pub fn set_slots(cx: &mut App, want: Vec<(String, String, Value)>) {
    let Some(mods) = cx.try_global::<Mods>() else { return };
    let unwanted = mods
        .slots
        .iter()
        .any(|(name, slot)| !want.iter().any(|(w, id, _)| w == name && *id == slot.mod_id));
    let running = |id: &str| mods.mods.get(id).is_some_and(|m| m.runner.is_some());
    let differs = want.iter().any(|(slot, id, props)| match mods.slots.get(slot) {
        Some(s) => s.copy.props != *props,
        None => running(id),
    });
    if !unwanted && !differs {
        return;
    }
    // Manifold's data reaches a copy as it reaches the mod's own instance (#1027).
    let own: BTreeSet<String> = want
        .iter()
        .map(|(_, id, _)| id)
        .filter(|id| origin(cx, id) == Origin::Own)
        .cloned()
        .collect();
    cx.update_global::<Mods, _>(|mods, _| {
        mods.slots
            .retain(|name, slot| want.iter().any(|(w, id, _)| w == name && *id == slot.mod_id));
        for (name, id, props) in &want {
            if let Some(slot) = mods.slots.get_mut(name) {
                if slot.copy.props != *props {
                    slot.copy.props = props.clone();
                    if let Some(runner) = &slot.copy.runner {
                        runner.send(In::Props(props.clone()));
                    }
                }
                continue;
            }
            let Some(m) = mods.mods.get(id) else { continue };
            let (Some((_, rights)), Ok(loaded)) = (&m.runner, &m.read) else { continue };
            let (rights, loaded) = (rights.clone(), loaded.clone());
            let mut spec = spec_of(mods, id, &loaded, rights);
            // What it says names it with its own number and its slot (`current`).
            mods.starts += 1;
            let start = mods.starts;
            spec.id = format!("{id} {start} @{name}");
            spec.props = props.clone();
            let runner = Runner::spawn(spec, mods.out.clone());
            runner.send(In::Agents(mods.told.agents.clone()));
            runner.send(In::Workspace(mods.told.workspace.clone()));
            for (part, value) in mods.told.parts.iter().filter(|_| own.contains(id)) {
                runner.send(In::Part(part, value.clone()));
            }
            let props = props.clone();
            let copy = PaneCopy { runner: Some(runner), start, view: None, props };
            mods.slots.insert(name.clone(), Slot { mod_id: id.clone(), copy });
        }
    });
}

/// What the copy in `slot` shows now, and which mod it is (#1023).
pub fn slot_view(cx: &App, slot: &str) -> Option<(String, Option<Node>)> {
    let slot = cx.try_global::<Mods>()?.slots.get(slot)?;
    Some((slot.mod_id.clone(), slot.copy.view.clone()))
}

/// Whether the copy in `slot` ended with a fault (#1023): it stays so until the slot is let go.
pub fn slot_failed(cx: &App, slot: &str) -> bool {
    let slot = cx.try_global::<Mods>().and_then(|m| m.slots.get(slot));
    slot.is_some_and(|s| s.copy.runner.is_none())
}

/// Whether mod `id` runs now: its copies can start.
pub fn running(cx: &App, id: &str) -> bool {
    cx.try_global::<Mods>().and_then(|m| m.mods.get(id)).is_some_and(|m| m.runner.is_some())
}

/// What the mods asked the window to do since it last looked (#1023).
pub fn take_said(cx: &mut App) -> Vec<Said> {
    if cx.try_global::<Mods>().is_none_or(|m| m.said.is_empty()) {
        return Vec::new();
    }
    cx.update_global::<Mods, _>(|mods, _| std::mem::take(&mut mods.said))
}

/// Asks mod `id`'s own instance about the link `url` clicked in a terminal, as `ask` (#1023);
/// it answers through [`take_said`]. `false`: it does not run, so it passes.
pub fn ask_link(cx: &App, id: &str, ask: u64, url: &str) -> bool {
    let m = cx.try_global::<Mods>().and_then(|m| m.mods.get(id));
    let Some((runner, _)) = m.and_then(|m| m.runner.as_ref()) else { return false };
    runner.send(In::Link { ask, url: url.to_owned() });
    true
}

/// The user switched mod `id` on or off (Settings). On runs it again, or brings back its card
/// while it waits for one; off ends it at once, and its tab goes.
pub fn switch(cx: &mut App, id: &str, on: bool) -> Result<(), String> {
    set_entry(cx, id, |entry| {
        if on {
            entry.shift_remove("off");
        } else {
            entry.insert("off".into(), true.into());
        }
    });
    if on {
        retry(cx, Some(id));
    }
    settle(cx, id);
    Ok(())
}

/// The user answered for mod `id`: what it failed with gets another try.
fn retry(cx: &mut App, id: Option<&str>) {
    if !cx.has_global::<Mods>() {
        return;
    }
    cx.update_global::<Mods, _>(|mods, _| {
        let all = mods.mods.values_mut();
        all.filter(|m| id.is_none_or(|id| m.id == id)).for_each(|m| {
            (m.fault, m.copy_failed) = (None, false);
            // A place kept without a runner goes: its pane's copy starts again.
            m.copies.retain(|_, copy| copy.runner.is_some());
        });
        // So does a slot's (#1023).
        let kept = |s: &Slot| s.copy.runner.is_some() || id.is_some_and(|id| s.mod_id != id);
        mods.slots.retain(|_, slot| kept(slot));
    });
}

/// How long after a run's end the looks still mark: longer than its kill takes (`end_tree`
/// sends SIGKILL after 3 s; Windows' `taskkill` is not waited for).
const KILL_GRACE: Duration = Duration::from_secs(5);

/// A Customise mod's mark was not saved (#1158): the mod waits all the same, after a restart too
/// (Customise's record), and Customise works no more in this run.
const MARK_NOT_SAVED: &str = "Customise stopped: the settings did not save";

/// Why no Customise agent works while a mark of what it wrote is not saved ([`marks_unsaved`]).
pub const NOT_MARKED: &str = "the settings did not save. Restart Manifold";

/// Why no Customise agent starts while its record cannot be written ([`customise_record`]).
const NO_RECORD: &str = "the data folder cannot be written";

/// Why a mod is held back ([`settings_unread`]).
const SETTINGS_UNREAD: &str = "Settings file not read: waits for a restart";

const NO_KEYSTORE: &str = "No OS keystore here, so a yes cannot be stored";

/// The user's Turn on on `card`: this version's notice was seen, and a synced mod's card confirms
/// the mod on this device, which no other card does. A card for code that changed since, or whose
/// mod comes from elsewhere by now, gives nothing: the next card shows it as it is.
pub fn allow(cx: &mut App, card: &Card) -> Result<(), String> {
    let id = card.id.as_str();
    let loaded = cx.try_global::<Mods>().and_then(|m| m.mods.get(id)?.read.as_ref().ok());
    if loaded.is_none_or(|l| l.hash != card.hash) || origin(cx, id) != card.origin {
        return Err("The mod changed: its card shows it again".into());
    }
    let seen = seal(&grant::seen_text(id, &card.hash), cx).ok_or(NO_KEYSTORE)?;
    let confirmed = match card.origin {
        Origin::Sync => Some(seal(&grant::confirm_text(id), cx).ok_or(NO_KEYSTORE)?),
        _ => None,
    };
    set_entry(cx, id, |entry| {
        entry.insert("seen".into(), seen.into());
        if let Some(confirmed) = confirmed {
            entry.insert("confirmed".into(), confirmed.into());
        }
        entry.shift_remove("off");
    });
    retry(cx, Some(id));
    settle(cx, id);
    Ok(())
}

/// The user's Turn on in the Customise drawer for mod `id`'s code of `hash`: it is the user's own
/// from now on (its mark goes) and runs. Code that changed since gives nothing, also where only
/// the disk has it so far: the next look reads it, and the drawer shows that version.
pub fn turn_on_customised(cx: &mut App, id: &str, hash: &str) -> Result<(), String> {
    let same = |l: &Loaded| l.hash == hash;
    let (known, on_disk, stamped) = cx.try_global::<Mods>().map_or((false, false, None), |m| {
        let known = m.mods.get(id).and_then(|m| m.read.as_ref().ok()).is_some_and(same);
        let at = m.dir.as_deref().map(|dir| dir.join(id));
        // Stamped before it is read: a write after the read differs from the stamp (#1174).
        let stamped = at.map(|at| (stamp(&at), at));
        let now = stamped.as_ref().map(|(_, at)| read(at, id, &m.places));
        (known, now.is_some_and(|now| now.as_ref().is_ok_and(same)), stamped)
    });
    if !known || !on_disk {
        if cx.has_global::<Mods>() {
            // Read again by the next look, whatever its files' times and sizes say.
            cx.update_global::<Mods, _>(|mods, _| mods.stamps.remove(id));
        }
        return Err("The mod changed: the drawer shows it again".into());
    }
    let all = crate::config::setting_value(cx, FROM_SETTING).and_then(Value::as_object);
    let mut all = all.cloned().unwrap_or_default();
    if origin_of(all.get(id)) == Origin::Customise {
        all.shift_remove(id);
        crate::config::set_setting(cx, FROM_SETTING, Value::Object(all));
    }
    // What it was before is no version to put back any more (#1162).
    set_entry(cx, id, |entry| {
        entry.shift_remove("off");
        entry.shift_remove(BEFORE);
    });
    cx.update_global::<Mods, _>(|mods, _| mods.befores.remove(id));
    // A start after a crash or a kill while the agent lives takes it as the user agreed to it,
    // not as a change of Customise's to ask about again (#1174).
    if let Some((stamp, at)) = &stamped {
        record_put_back(cx, id, at, stamp);
    }
    retry(cx, Some(id));
    settle(cx, id);
    Ok(())
}

/// The mods that wait for the user's yes in the Customise drawer, in id order: id, name and the
/// hash of the code the yes is for.
pub fn waiting_in_drawer(cx: &App) -> Vec<(String, String, String)> {
    let Some(mods) = cx.try_global::<Mods>() else { return Vec::new() };
    let waits = |m: &Mod| {
        let loaded = m.read.as_ref().ok().filter(|_| m.state == State::New)?;
        (origin(cx, &m.id) == Origin::Customise)
            .then(|| (m.id.clone(), m.name.clone(), loaded.hash.clone()))
    };
    mods.mods.values().filter_map(waits).collect()
}

/// What mod `id`'s code of `hash` reaches beyond drawing (#1171), a line each as Settings and
/// the notice say it; none while that code is not the one read.
pub fn reach_of(cx: &App, id: &str, hash: &str) -> Vec<&'static str> {
    let mods = cx.try_global::<Mods>();
    let loaded = mods.and_then(|m| m.mods.get(id)).and_then(|m| m.read.as_ref().ok());
    loaded.filter(|l| l.hash == hash).map(|l| l.reach.clone()).unwrap_or_default()
}

/// What the place of a mod that waits in the Customise drawer shows (#1169).
pub const WAITS_FOR_TURN_ON: &str = "Waits for Turn on in Customise";

/// Whether mod `id` waits for the user's yes in the Customise drawer (#1169): its place says so.
pub fn waits_in_drawer(cx: &App, id: &str) -> bool {
    let waits = cx.try_global::<Mods>().and_then(|m| m.mods.get(id));
    waits.is_some_and(|m| m.state == State::New) && origin(cx, id) == Origin::Customise
}

/// Whether Customise changed mod `id`, which was there before it (#1169), rather than made it.
pub fn customise_changed(cx: &App, id: &str) -> bool {
    matches!(before_of(cx, id), Some((Before::Was { .. }, _)))
}

/// The user's No on mod `id`'s card: it stays off, and its card does not come again.
pub fn refuse(cx: &mut App, id: &str) {
    set_entry(cx, id, |entry| {
        entry.insert("off".into(), true.into());
    });
    settle(cx, id);
}

/// The user's No in the Customise drawer on mod `id` (#1162): the mod as it was before Customise
/// first changed it is back at once, on or off as it was ([`put_back`]). One Customise made stays
/// off, as every mod did on a No before; so does one that cannot be put back, and `Err` is the
/// line why.
pub fn refuse_customised(cx: &mut App, id: &str) -> Result<(), String> {
    match put_back(cx, id) {
        Ok(true) => Ok(()),
        Ok(false) => {
            refuse(cx, id);
            Ok(())
        }
        Err(why) => {
            refuse(cx, id);
            let m = cx.try_global::<Mods>().and_then(|m| m.mods.get(id));
            let name = m.map_or(id, |m| m.name.as_str());
            Err(format!("{name} is off: {why}"))
        }
    }
}

/// Why the drawer's No left a mod off instead of putting it back (#1162), after its name.
const NO_EARLIER: &str = "no earlier version to put back";
const NOT_WRITTEN: &str = "the mods folder cannot be written";
const CHANGED_MEANWHILE: &str = "it changed meanwhile";
const NOT_SAVED_BACK: &str = "the settings did not save";

/// [`refuse_customised`]'s work: `Ok(true)` once mod `id` is back as it was, `Ok(false)` where
/// nothing was there before (Customise made it). Its files go first; its mark goes only once the
/// disk holds exactly that version (a shipped mod: the original as this version ships it), with
/// where it came from and its on or off as before, saved. Until then it stays Customise's, so
/// nothing of the agent's runs. What runs is that version as read here; what lands on the disk
/// after it a look reads as any change, marked while Customise works.
fn put_back(cx: &mut App, id: &str) -> Result<bool, &'static str> {
    // Only one of Customise's: a mod from the gallery, a link or of unknown origin is never put
    // back as the user's own.
    if origin(cx, id) != Origin::Customise {
        return Err(NO_EARLIER);
    }
    if settings_unread(cx) {
        return Err(NOT_SAVED_BACK);
    }
    let (before, files) = before_of(cx, id).ok_or(NO_EARLIER)?;
    let Before::Was { hash, from, off } = before else { return Ok(false) };
    if !matches!(from, Origin::Own | Origin::Sync) {
        return Err(NO_EARLIER);
    }
    let mods = cx.try_global::<Mods>().ok_or(NO_EARLIER)?;
    let (dir, places) = (mods.dir.clone().ok_or(NO_EARLIER)?, mods.places.clone());
    let shipped = crate::shipped::is_shipped(crate::shipped::Kind::Mods, id);
    if shipped {
        set_aside_customised(cx, &dir, id)?;
    } else {
        let files = match files {
            Some(files) => files.files,
            None => crate::mod_history::find(&dir, id, &hash).ok_or(NO_EARLIER)?,
        };
        let now = manifold_core::clock::epoch_now_ms();
        if let Err(e) = crate::mod_history::put_back(&dir, id, &files, now) {
            log::error!("mod {id} not put back: {e}");
            return Err(NOT_WRITTEN);
        }
    }
    // Exactly that version, read whole while its files stood still.
    let at = dir.join(id);
    let stamp_then = stamp(&at);
    let loaded = read(&at, id, &places).map_err(|_| CHANGED_MEANWHILE)?;
    let as_before = if shipped {
        crate::shipped::mod_as_shipped(id, &loaded.hash)
    } else {
        loaded.hash == hash
    };
    if !as_before || stamp(&at) != stamp_then {
        return Err(CHANGED_MEANWHILE);
    }
    let all = crate::config::setting_value(cx, FROM_SETTING).and_then(Value::as_object);
    let mut all = all.cloned().unwrap_or_default();
    match from.word().filter(|_| !shipped) {
        Some(word) => all.insert(id.to_owned(), word.into()),
        None => all.shift_remove(id),
    };
    let held = crate::config::setting_value(cx, SETTING).and_then(Value::as_object);
    let mut held = held.cloned().unwrap_or_default();
    let mut one = held.get(id).and_then(Value::as_object).cloned().unwrap_or_default();
    one.shift_remove(BEFORE);
    if off {
        one.insert("off".into(), true.into());
    } else {
        one.shift_remove("off");
    }
    if one.is_empty() {
        held.shift_remove(id);
    } else {
        held.insert(id.to_owned(), Value::Object(one));
    }
    let values = [(FROM_SETTING, Value::Object(all)), (SETTING, Value::Object(held))];
    if let Err(e) = crate::config::set_settings_saved(cx, values) {
        log::error!("mod {id} not put back: {e}");
        return Err(NOT_SAVED_BACK);
    }
    record_put_back(cx, id, &at, &stamp_then);
    let (name, copied_from) = (loaded.manifest.name.clone(), loaded.manifest.from.clone());
    cx.update_global::<Mods, _>(|mods, _| {
        mods.stamps.insert(id.to_owned(), stamp_then);
        mods.put_back_at.insert(id.to_owned(), Instant::now());
        mods.befores.remove(id);
        if let Some(m) = mods.mods.get_mut(id) {
            (m.name, m.read, m.fault, m.runner, m.view) = (name, Ok(loaded), None, None, None);
            (m.broken, m.from, m.copy_failed) = (None, copied_from, false);
            end_copies(m, &mut mods.slots, &mut mods.said);
        }
        mods.problems_due = true;
    });
    retry(cx, Some(id));
    settle(cx, id);
    Ok(true)
}

/// A shipped mod's Customise edit set aside (#1162), as a start sets an edit aside (#1137):
/// Customise's and off, saved before its folder moves, so it runs nothing and waits in no drawer;
/// then the original in its place (`shipped::put_back_mod`).
fn set_aside_customised(cx: &mut App, dir: &Path, id: &str) -> Result<(), &'static str> {
    let mut unsaved = false;
    let mut carry = |_: &str, aside: &str| {
        let from = crate::config::setting_value(cx, FROM_SETTING).and_then(Value::as_object);
        let mut from = from.cloned().unwrap_or_default();
        let held = crate::config::setting_value(cx, SETTING).and_then(Value::as_object);
        let mut held = held.cloned().unwrap_or_default();
        let word = Origin::Customise.word().map(Value::from).unwrap_or_default();
        from.insert(aside.to_owned(), word);
        held.insert(aside.to_owned(), json!({ "off": true }));
        let values = [(FROM_SETTING, Value::Object(from)), (SETTING, Value::Object(held))];
        crate::config::set_settings_saved(cx, values).inspect_err(|_| unsaved = true)
    };
    let put = crate::shipped::put_back_mod(dir, id, &mut carry);
    match put {
        Ok(_) => Ok(()),
        Err(e) => {
            log::error!("shipped mod {id} not put back: {e}");
            Err(if unsaved { NOT_SAVED_BACK } else { NOT_WRITTEN })
        }
    }
}

/// A mod as Settings lists it.
pub struct Listed {
    pub id: String,
    pub name: String,
    pub on: bool,
    pub state: State,
    /// What it reaches, a line each.
    pub lines: Vec<String>,
    /// Customise wrote it: its yes is in the Customise drawer.
    pub in_drawer: bool,
    /// Why its newest save does not load, while its last good version runs on (#1025).
    pub kept: Option<String>,
    /// Manifold's own, and no layout names it: it waits for one, no switch (#1027).
    pub unused: bool,
}

/// Every mod the folder holds, in id order.
pub fn list(cx: &App) -> Vec<Listed> {
    let Some(mods) = cx.try_global::<Mods>() else { return Vec::new() };
    let one = |m: &Mod| Listed {
        id: m.id.clone(),
        name: m.name.clone(),
        on: m.on,
        state: m.state.clone(),
        lines: m.lines(),
        in_drawer: m.state == State::New && origin(cx, &m.id) == Origin::Customise,
        kept: m.kept().map(str::to_owned),
        unused: crate::shipped::is_shipped(crate::shipped::Kind::Mods, &m.id)
            && !mods.named.contains(&m.id),
    };
    mods.mods.values().map(one).collect()
}

/// The cards the mods want, in id order: someone else's mod's notice, a synced one's confirm.
pub fn cards(cx: &App) -> Vec<Card> {
    let Some(mods) = cx.try_global::<Mods>() else { return Vec::new() };
    let card = |m: &Mod| {
        let loaded = m.read.as_ref().ok().filter(|_| m.card)?;
        Some(Card {
            id: m.id.clone(),
            name: m.name.clone(),
            lines: m.lines(),
            origin: origin(cx, &m.id),
            hash: loaded.hash.clone(),
        })
    };
    mods.mods.values().filter_map(card).collect()
}

/// What `mod.json` in mod folder `dir` names as `from`, when it reads as JSON at all.
fn from_on_disk(dir: &Path) -> Option<String> {
    use std::io::Read;
    let path = dir.join("mod.json");
    // As the folder's reader: a plain file only (a pipe would wait forever), and capped.
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    let cap = manifold_mods::manifest::MAX_MANIFEST as u64;
    fs::File::open(&path).ok()?.take(cap).read_to_string(&mut text).ok()?;
    manifold_core::shipped::from_of(&text).filter(|f| folder::is_id(f))
}

/// The originals of the mods `names` names that have nothing of their own to show (#1049): a
/// shipped one runs for them while it is needed, so it can stand in (a duplicated part names
/// only its copy). The workspace names only copies placed as blocks (#1122).
pub fn originals_wanted(cx: &App, names: impl Fn(&str) -> bool) -> Vec<String> {
    let Some(mods) = cx.try_global::<Mods>() else { return Vec::new() };
    let never_ran = |m: &&Mod| m.runner.is_none() && m.view.is_none() && names(&m.id);
    let from = |m: &Mod| m.from.clone().filter(|f| *f != m.id);
    mods.mods.values().filter(never_ran).filter_map(from).collect()
}

/// The mod whose view stands in for mod `id`'s (#1049): the one it was copied from, while `id`
/// has never run (nothing runs and nothing was shown) and that one shows a view.
pub fn stand_in(id: &str, cx: &App) -> Option<String> {
    let mods = cx.try_global::<Mods>()?;
    let m = mods.mods.get(id)?;
    if m.runner.is_some() || m.view.is_some() {
        return None;
    }
    let from = m.from.clone().filter(|f| f != id)?;
    let original = mods.mods.get(&from)?;
    (original.state == State::On && original.view.is_some()).then_some(from)
}

/// Whether any mod runs now: Manifold's data is read for them only then.
pub fn any_running(cx: &App) -> bool {
    cx.try_global::<Mods>().is_some_and(|m| m.mods.values().any(|m| m.runner.is_some()))
}

/// The mods that have a tab: each that is on, by id.
pub fn tabs(cx: &App) -> Vec<(String, String)> {
    let Some(mods) = cx.try_global::<Mods>() else { return Vec::new() };
    let own = |m: &&Mod| !crate::shipped::is_shipped(crate::shipped::Kind::Mods, &m.id);
    mods.mods
        .values()
        .filter(|m| m.on)
        .filter(own)
        .map(|m| (m.id.clone(), m.name.clone()))
        .collect()
}

/// The shipped mods the layout in use names now: each that comes or goes starts or stops.
pub fn set_named(cx: &mut App, named: BTreeSet<String>) {
    let Some(mods) = cx.try_global::<Mods>() else { return };
    if mods.named == named {
        return;
    }
    let changed: Vec<String> = mods.named.symmetric_difference(&named).cloned().collect();
    cx.update_global::<Mods, _>(|mods, _| mods.named = named);
    for id in changed {
        settle(cx, &id);
    }
}

/// `get_context`'s `mods`: the folder and each mod's id with a fixed word for its state.
pub fn context(cx: &App) -> Option<Value> {
    let mods = cx.try_global::<Mods>()?;
    let list: Vec<Value> =
        mods.mods.values().map(|m| json!({ "id": m.id, "state": m.state.word() })).collect();
    let folder = mods.dir.as_deref().map(|d| d.to_string_lossy().into_owned());
    Some(json!({ "folder": folder, "mods": list }))
}

/// Takes the actions the mods' clicks asked for. Touches the global only when there are some.
pub fn take_acts(cx: &mut App) -> Vec<(&'static str, Value)> {
    if cx.try_global::<Mods>().is_none_or(|m| m.acts.is_empty()) {
        return Vec::new();
    }
    cx.update_global::<Mods, _>(|mods, _| std::mem::take(&mut mods.acts))
}

/// Manifold's data `name` (`smokeChecks`) is now `value`: every running mod of the user's own
/// (and Manifold's shipped ones) is told, and each that starts later; one from the gallery, a
/// link or another device never is.
pub fn set_part(cx: &mut App, name: &'static str, value: Value) {
    let Some(mods) = cx.try_global::<Mods>() else { return };
    if mods.told.parts.get(name) == Some(&value) {
        return;
    }
    let own: BTreeSet<String> =
        mods.mods.keys().filter(|id| origin(cx, id) == Origin::Own).cloned().collect();
    cx.update_global::<Mods, _>(|mods, _| {
        // Its copies on the panes and in the slots too (#1022, #1023).
        let slots = mods.slots.values().filter(|s| own.contains(&s.mod_id));
        let slots = slots.filter_map(|s| s.copy.runner.as_ref());
        let runners = mods.mods.values().filter(|m| own.contains(&m.id)).flat_map(|m| {
            let copies = m.copies.values().filter_map(|c| c.runner.as_ref());
            m.runner.as_ref().map(|(r, _)| r).into_iter().chain(copies)
        });
        runners.chain(slots).for_each(|r| r.send(In::Part(name, value.clone())));
        mods.told.parts.insert(name, value);
    });
}

/// Takes the lines for toasts the mods left. Touches the global only when there are some: its
/// change wakes the workspace, which takes them.
pub fn take_toasts(cx: &mut App) -> Vec<String> {
    if cx.try_global::<Mods>().is_none_or(|m| m.toasts.is_empty()) {
        return Vec::new();
    }
    cx.update_global::<Mods, _>(|mods, _| std::mem::take(&mut mods.toasts))
}

/// For the workspace's tests: `mods` (id, `mod.json`, `main.js`) in the data folder `data`, read
/// with this test's own key, each the user's own (so each runs at once). What they say goes to the
/// returned receiver, not
/// to the app: a test takes it in with [`take_out`].
#[cfg(test)]
pub(crate) fn test_mods(
    cx: &mut App,
    data: &Path,
    mods: &[(&str, &str, &str)],
) -> mpsc::Receiver<Out> {
    let (out, said) = mpsc::channel();
    let key = std::sync::Arc::new(manifold_secrets::SafeStorage::with_random_key());
    cx.set_global(crate::config::TestKeystore(key));
    cx.set_global(open(Some(data), out));
    for (id, manifest, main) in mods {
        let at = data.join(FOLDER).join(id);
        fs::create_dir_all(&at).unwrap();
        fs::write(at.join("mod.json"), manifest).unwrap();
        fs::write(at.join("main.js"), main).unwrap();
    }
    test_look(cx);
    said
}

/// For the workspace's tests: [`test_mods`], each come from `origin` (`gallery`, `link`, `sync`).
#[cfg(test)]
pub(crate) fn test_mods_from(
    cx: &mut App,
    data: &Path,
    mods: &[(&str, &str, &str)],
    origin: &str,
) -> mpsc::Receiver<Out> {
    let from: Map<String, Value> =
        mods.iter().map(|(id, ..)| (id.to_string(), origin.into())).collect();
    crate::config::set_setting(cx, FROM_SETTING, Value::Object(from));
    test_mods(cx, data, mods)
}

/// For the workspace's tests: the last Customise run's grace is long over.
#[cfg(test)]
pub(crate) fn test_grace_over(cx: &mut App) {
    cx.update_global::<Mods, _>(|m, _| {
        m.customise_ended = m.customise_ended.map(|_| Instant::now() - KILL_GRACE * 2);
    });
}

/// For the workspace's tests: one look at the folder, as the watch takes it.
#[cfg(test)]
pub(crate) fn test_look(cx: &mut App) {
    let began = Instant::now();
    let mods = cx.global::<Mods>();
    let (dir, last) = (mods.dir.clone().unwrap(), mods.stamps.clone());
    let (others, places, running) = (mods.others.clone(), mods.places.clone(), Running::now(cx));
    took(look(&dir, &last, &others, &places, &running), began, cx);
}

/// For the workspace's tests: the number of mod `id`'s current instance.
#[cfg(test)]
pub(crate) fn test_run(cx: &App, id: &str) -> u64 {
    cx.global::<Mods>().mods[id].run
}

/// For the workspace's tests: the rights mod `id` runs with, `None` while it does not run.
#[cfg(test)]
pub(crate) fn test_rights(cx: &App, id: &str) -> Option<Rights> {
    cx.global::<Mods>().mods.get(id)?.runner.as_ref().map(|(_, rights)| rights.clone())
}

/// For the workspace's tests: mod `id` of `main` in the data folder `data`, switched on.
#[cfg(test)]
pub(crate) fn test_mod_on(cx: &mut App, data: &Path, id: &str, main: &str) -> mpsc::Receiver<Out> {
    let said = test_mods(cx, data, &[(id, r#"{ "name": "Clock" }"#, main)]);
    switch(cx, id, true).unwrap();
    said
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme_files::GUIDE;
    use manifold_config::repair::Platform;
    use std::sync::Arc;

    /// #1179: WHEN Settings › Mods lists a shipped mod THEN its reach line names only
    /// what it really uses: Manifold's own as shipped reach nothing; an edited one is scanned.
    #[test]
    fn a_shipped_mod_as_shipped_reaches_only_what_it_names() {
        let tmp = tempfile::tempdir().unwrap();
        let places = places(Some(tmp.path()));
        for item in manifold_core::shipped::MODS {
            let at = tmp.path().join(item.id);
            for (name, text) in item.file_map() {
                let file = at.join(name);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, text).unwrap();
            }
            let loaded = read(&at, item.id, &places).unwrap();
            assert!(loaded.reach.is_empty(), "{}: {:?}", item.id, loaded.reach);
        }
        let at = tmp.path().join("manifold-smoke");
        fs::write(at.join("main.js"), "manifold.fetch('https://example.com');").unwrap();
        let edited = read(&at, "manifold-smoke", &places).unwrap();
        assert_eq!(edited.reach, ["Reaches the network"]);
    }

    /// #1020: a mod the user or their agent wrote runs at once with every right, no card.
    #[test]
    fn a_users_own_mod_runs_at_once_with_every_right() {
        let run = (State::On, Some(Rights::All), false);
        assert_eq!(decide(Origin::Own, Held::default()), run);
    }

    #[test]
    fn someone_elses_or_a_synced_mod_waits_for_its_card() {
        for origin in [Origin::Gallery, Origin::Link, Origin::Sync] {
            assert_eq!(decide(origin, Held::default()), (State::New, None, true));
        }
        let seen = Held { seen: true, ..Held::default() };
        assert_eq!(decide(Origin::Link, seen).0, State::On);
        let confirmed = Held { confirmed: true, ..Held::default() };
        assert_eq!(decide(Origin::Sync, confirmed).0, State::On);
    }

    #[test]
    fn off_holds_whatever_the_origin() {
        let off = Held { off: true, seen: true, confirmed: true, unread: false };
        assert_eq!(decide(Origin::Own, off), (State::Off, None, false));
    }

    #[test]
    fn run_does_not_get_an_untrusted_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(repo.join("src")).unwrap();
        let plain = tmp.path().join("plain");
        fs::create_dir_all(&plain).unwrap();
        let src = repo.join("src");
        let root = repo_root(&src);
        assert_eq!(root, Some(manifold_git::preflight::real(&repo)));
        assert_eq!(workdir(Some(&src), Some(&root), |_| false), Workdir::Untrusted);
        let trusted = |at: &Path| Some(at) == root.as_deref();
        assert_eq!(workdir(Some(&src), Some(&root), trusted), Workdir::Folder(src.clone()));
        assert_eq!(workdir(Some(&src), None, |_| true), Workdir::Untrusted, "not looked for yet");
        assert_eq!(repo_root(&plain), None);
        assert_eq!(workdir(Some(&plain), Some(&None), |_| false), Workdir::Folder(plain));
        assert_eq!(workdir(None, None, |_| false), Workdir::Home);
        // A bare repository has no `.git`, only its `HEAD`.
        let bare = tmp.path().join("bare.git");
        fs::create_dir_all(bare.join("hooks")).unwrap();
        fs::write(bare.join("HEAD"), "ref: refs/heads/main").unwrap();
        assert_eq!(repo_root(&bare.join("hooks")), Some(manifold_git::preflight::real(&bare)));
        // A link into a repository is in it, as git sees it: no parent written has a `.git`.
        // A bare one's `HEAD` that is a link, leading nowhere even, counts too.
        #[cfg(unix)]
        {
            let link = tmp.path().join("plain").join("app");
            std::os::unix::fs::symlink(&src, &link).unwrap();
            assert_eq!(repo_root(&link), root);
            let odd = tmp.path().join("odd");
            fs::create_dir_all(odd.join("sub")).unwrap();
            std::os::unix::fs::symlink("refs/heads/none", odd.join("HEAD")).unwrap();
            let odd_root = Some(manifold_git::preflight::real(&odd));
            assert_eq!(repo_root(&odd.join("sub")), odd_root);
        }
        // A folder that is away cannot tell: it counts as a repository.
        let gone = tmp.path().join("gone");
        assert_eq!(repo_root(&gone), Some(gone.clone()));
        // A folder named HEAD (or head, where names match without case) is no repository.
        let named = tmp.path().join("named");
        fs::create_dir_all(named.join("HEAD")).unwrap();
        fs::create_dir_all(named.join("scripts")).unwrap();
        assert_eq!(repo_root(&named.join("scripts")), None);
    }

    /// A new tab's folder reaches the mods together with where their commands run, once its
    /// repository was looked for off the UI thread: never in one the user has not trusted.
    #[gpui::test]
    fn a_new_folder_reaches_the_mods_once_its_repository_was_looked_for(
        cx: &mut gpui::TestAppContext,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let (plain, repo) = (tmp.path().join("plain"), tmp.path().join("repo"));
        fs::create_dir_all(&plain).unwrap();
        fs::create_dir_all(repo.join(".git")).unwrap();
        let told = |cx: &mut gpui::TestAppContext| {
            cx.update(|cx| {
                let told = &cx.global::<Mods>().told;
                (told.workspace.clone(), told.workdir.clone())
            })
        };
        let tell = |cx: &mut gpui::TestAppContext, name: &str, folder: &Path| {
            let (workspace, folder) = (json!({ "name": name }), folder.to_path_buf());
            cx.update(|cx| set_context(cx, Vec::new(), workspace, Some(folder)));
        };
        let before = told(cx);
        assert_eq!(before.1, Workdir::Untrusted, "commands run before anything was told");
        tell(cx, "Plain", &plain);
        assert_eq!(told(cx), before, "told before its repository was looked for");
        cx.run_until_parked();
        tell(cx, "Plain", &plain);
        assert_eq!(told(cx), (json!({ "name": "Plain" }), Workdir::Folder(plain.clone())));
        tell(cx, "Repo", &repo);
        assert_eq!(told(cx).1, Workdir::Folder(plain), "the last folder holds meanwhile");
        cx.run_until_parked();
        tell(cx, "Repo", &repo);
        assert_eq!(told(cx), (json!({ "name": "Repo" }), Workdir::Untrusted));
    }

    const CLOCK: (&str, &str) = (r#"{ "name": "Clock" }"#, "manifold.show('tick');");
    const NEEDY: &str = r#"{ "name": "CI", "needs": { "network": ["api.github.com"] } }"#;

    /// Marks mod `id` as come from `origin` (`gallery`, `link`, `sync`), as an install does.
    fn came_from(cx: &mut gpui::TestAppContext, id: &str, origin: &str) {
        cx.update(|cx| crate::config::set_setting(cx, FROM_SETTING, json!({ id: origin })));
    }

    fn write_mod(dir: &Path, id: &str, manifest: &str, main: &str) {
        let at = dir.join(id);
        fs::create_dir_all(&at).unwrap();
        fs::write(at.join("mod.json"), manifest).unwrap();
        fs::write(at.join("main.js"), main).unwrap();
    }

    /// An app with a config of no file, this test's own key, and the mods of `data` (none
    /// started). What the runners say goes to the returned receiver.
    fn app(cx: &mut gpui::TestAppContext, data: &Path) -> mpsc::Receiver<Out> {
        let (out, said) = mpsc::channel();
        let data = data.to_path_buf();
        cx.update(|cx| {
            cx.set_global(crate::config::AppConfig(ConfigFile::detached(Platform::current())));
            let key = Arc::new(manifold_secrets::SafeStorage::with_random_key());
            cx.set_global(crate::config::TestKeystore(key));
            cx.set_global(open(Some(&data), out));
        });
        said
    }

    fn look_now(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let began = Instant::now();
            let mods = cx.global::<Mods>();
            let (dir, last, others, places, running) = (
                mods.dir.clone().unwrap(),
                mods.stamps.clone(),
                mods.others.clone(),
                mods.places.clone(),
                Running::now(cx),
            );
            took(look(&dir, &last, &others, &places, &running), began, cx);
            if let Some(problems) = problems(cx) {
                write_problems(problems);
            }
        });
    }

    fn state(cx: &mut gpui::TestAppContext, id: &str) -> State {
        cx.update(|cx| cx.global::<Mods>().mods[id].state.clone())
    }

    fn running(cx: &mut gpui::TestAppContext, id: &str) -> Option<Rights> {
        cx.update(|cx| cx.global::<Mods>().mods[id].runner.as_ref().map(|(_, r)| r.clone()))
    }

    /// The next text mod `id` showed, waiting at most 20 seconds.
    fn shown(said: &mpsc::Receiver<Out>, id: &str) -> String {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while let Ok(out) =
            said.recv_timeout(end.saturating_duration_since(std::time::Instant::now()))
        {
            // An instance's words name it `<id> <its number>`.
            if let Out::Show(of, Node::Text { text, .. }) = out
                && of.split(' ').next() == Some(id)
            {
                return text;
            }
        }
        panic!("{id} showed nothing within 20 seconds");
    }

    /// #1020: WHEN the user or their agent puts a new mod into the mods folder THEN
    /// it runs at once, with no card.
    #[gpui::test]
    fn a_new_mod_runs_at_once_without_a_card(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        assert_eq!(fs::read_to_string(dir.join(GUIDE)).unwrap(), guide::guide());
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert_eq!(state(cx, "clock"), State::On);
        assert_eq!(running(cx, "clock"), Some(Rights::All));
        assert!(cx.update(|cx| cards(cx)).is_empty(), "a card for the user's own mod");
        assert_eq!(shown(&said, "clock"), "tick");
        assert_eq!(cx.update(|cx| tabs(cx)), [("clock".to_owned(), "Clock".to_owned())]);
        let problems = fs::read_to_string(dir.join(PROBLEMS)).unwrap();
        assert!(problems.contains("clock: ok"), "{problems}");
        // A mod that names needs runs at once too, with every right.
        write_mod(&dir, "ci", NEEDY, CLOCK.1);
        look_now(cx);
        assert_eq!(running(cx, "ci"), Some(Rights::All));
    }

    /// #1053: a saved mod that reads the actions at its start passes the trial start of the look.
    #[gpui::test]
    fn a_mod_that_reads_the_actions_at_its_start_runs(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "keys", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert_eq!(shown(&said, "keys"), "tick");
        // A save of a running mod is started once apart before it replaces what runs.
        let main = "manifold.show(manifold.actions().find((a) => a.name === 'split-row').label);";
        write_mod(&dir, "keys", CLOCK.0, main);
        look_now(cx);
        assert_eq!(state(cx, "keys"), State::On);
        assert_eq!(shown(&said, "keys"), "Split right");
    }

    /// #1020: WHEN a mod from the gallery or from a link is installed THEN one notice
    /// lists what it reaches before it first runs, and never again for that version.
    #[gpui::test]
    fn someone_elses_mod_shows_its_notice_once_per_version(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        came_from(cx, "ci", "link");
        let main = "manifold.show('tick'); const f = () => manifold.fetch('https://x.example/');";
        write_mod(&dir, "ci", CLOCK.0, main);
        look_now(cx);
        assert_eq!((state(cx, "ci"), running(cx, "ci")), (State::New, None));
        let card = cx.update(|cx| cards(cx)).remove(0);
        assert_eq!(
            (card.origin, card.lines.clone()),
            (Origin::Link, vec!["Reaches the network".into()])
        );
        let problems = fs::read_to_string(dir.join(PROBLEMS)).unwrap();
        assert!(problems.contains("ci: waits for the user's yes"), "{problems}");
        cx.update(|cx| allow(cx, &card)).unwrap();
        assert_eq!((state(cx, "ci"), running(cx, "ci")), (State::On, Some(Rights::All)));
        assert_eq!(shown(&said, "ci"), "tick");
        assert!(cx.update(|cx| cards(cx)).is_empty());
        // Off and on again, the same version: no notice again.
        cx.update(|cx| switch(cx, "ci", false)).unwrap();
        cx.update(|cx| switch(cx, "ci", true)).unwrap();
        assert_eq!(state(cx, "ci"), State::On);
        assert!(cx.update(|cx| cards(cx)).is_empty(), "the notice came again for its version");
        // Another version shows its notice; a yes for the old one gives nothing.
        fs::write(dir.join("ci").join("main.js"), "manifold.run('gh', []);").unwrap();
        look_now(cx);
        assert_eq!((state(cx, "ci"), running(cx, "ci")), (State::New, None));
        let next = cx.update(|cx| cards(cx)).remove(0);
        assert_eq!(next.lines, ["Runs programs"]);
        assert!(cx.update(|cx| allow(cx, &card)).is_err());
        // No keeps it off, and its card does not come again.
        cx.update(|cx| refuse(cx, "ci"));
        assert_eq!((state(cx, "ci"), running(cx, "ci")), (State::Off, None));
        assert!(cx.update(|cx| cards(cx)).is_empty());
    }

    /// #1020: WHEN a mod arrives on a device through Settings Sync THEN it runs there
    /// only once the user confirmed it once on that device.
    #[gpui::test]
    fn a_synced_mod_runs_once_confirmed_on_this_device(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        came_from(cx, "clock", "sync");
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None));
        let card = cx.update(|cx| cards(cx)).remove(0);
        assert_eq!(card.origin, Origin::Sync);
        assert!(cx.update(|cx| tabs(cx)).is_empty(), "a tab before the confirm");
        cx.update(|cx| allow(cx, &card)).unwrap();
        assert_eq!(running(cx, "clock"), Some(Rights::All));
        // Confirmed once: a newer version runs without asking again.
        fs::write(dir.join("clock").join("main.js"), "manifold.show('new');").unwrap();
        look_now(cx);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::On, Some(Rights::All)));
        assert!(cx.update(|cx| cards(cx)).is_empty());
    }

    /// #1020: only a Sync card confirms: another yes to a mod of the same id (its notice, a
    /// switch-on, also what #941 sealed for one) does not stand in for it.
    #[gpui::test]
    fn another_yes_to_the_same_id_confirms_no_synced_mod(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        came_from(cx, "clock", "gallery");
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        let notice = cx.update(|cx| cards(cx)).remove(0);
        cx.update(|cx| allow(cx, &notice)).unwrap();
        cx.update(|cx| switch(cx, "clock", true)).unwrap();
        cx.update(|cx| {
            let on = seal(&format!("{}on clock", grant::SEAL_TAG), cx).unwrap();
            set_entry(cx, "clock", |entry| {
                entry.insert("on".into(), on.into());
            });
        });
        // It goes, and another mod of its id comes through Settings Sync.
        fs::remove_dir_all(dir.join("clock")).unwrap();
        look_now(cx);
        came_from(cx, "clock", "sync");
        write_mod(&dir, "clock", CLOCK.0, "manifold.show('another');");
        look_now(cx);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None));
        // The notice as it was gives it nothing either, its code the same even.
        fs::write(dir.join("clock").join("main.js"), CLOCK.1).unwrap();
        look_now(cx);
        assert!(cx.update(|cx| allow(cx, &notice)).is_err(), "a gallery card confirmed a sync");
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None));
        let card = cx.update(|cx| cards(cx)).remove(0);
        cx.update(|cx| allow(cx, &card)).unwrap();
        assert_eq!(running(cx, "clock"), Some(Rights::All));
    }

    /// [`app`] with a config file in `data`: what must be saved can be.
    fn app_saving(cx: &mut gpui::TestAppContext, data: &Path) -> mpsc::Receiver<Out> {
        let said = app(cx, data);
        let config = crate::config::load_isolated(data);
        cx.update(|cx| cx.set_global(crate::config::AppConfig(config)));
        said
    }

    fn copy(cx: &mut gpui::TestAppContext, dir: &Path, id: &str) -> Result<String, String> {
        cx.update(|cx| duplicate(cx, dir, id))
    }

    /// #1020: a copy comes from where its original does: one
    /// of a mod that waits for its notice, its confirm or the drawer waits for the same yes.
    #[gpui::test]
    fn a_copy_waits_for_the_same_yes_as_its_original(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app_saving(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        for (from, word) in [
            (json!("gallery"), Origin::Gallery),
            (json!("link"), Origin::Link),
            (json!("sync"), Origin::Sync),
            (json!("customise"), Origin::Customise),
            (json!(7), Origin::Link),
        ] {
            cx.update(|cx| crate::config::set_setting(cx, FROM_SETTING, json!({ "clock": from })));
            write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
            look_now(cx);
            assert_eq!(copy(cx, &dir, "clock").as_deref(), Ok("clock-copy"));
            let saved = crate::config::load_isolated(tmp.path());
            assert_eq!(saved.config["settings"][FROM_SETTING]["clock-copy"], from, "not saved");
            look_now(cx);
            let stands = (state(cx, "clock-copy"), running(cx, "clock-copy"));
            assert_eq!(stands, (State::New, None), "{word:?}");
            if word == Origin::Customise {
                let waiting = cx.update(|cx| waiting_in_drawer(cx));
                let (id, _, hash) = waiting.iter().find(|w| w.0 == "clock-copy").unwrap();
                cx.update(|cx| turn_on_customised(cx, id, hash)).unwrap();
            } else {
                let cards = cx.update(|cx| cards(cx));
                let card = cards.iter().find(|c| c.id == "clock-copy").expect("no card");
                assert_eq!(card.origin, word);
                cx.update(|cx| allow(cx, card)).unwrap();
            }
            assert_eq!(running(cx, "clock-copy"), Some(Rights::All), "{word:?}: its yes");
            // The next round's copy has the same id: what this one's yes left is not its own.
            for id in ["clock", "clock-copy"] {
                fs::remove_dir_all(dir.join(id)).unwrap();
            }
            look_now(cx);
        }
    }

    /// #1020: a copy of a mod the user refused or switched off is off too.
    #[gpui::test]
    fn a_copy_of_a_refused_mod_stays_off(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app_saving(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        for id in ["drawn", "linked", "mine"] {
            write_mod(&dir, id, CLOCK.0, CLOCK.1);
        }
        let from = json!({ "drawn": "customise", "linked": "link" });
        cx.update(|cx| crate::config::set_setting(cx, FROM_SETTING, from));
        look_now(cx);
        for id in ["drawn", "linked", "mine"] {
            cx.update(|cx| refuse(cx, id));
            let of = copy(cx, &dir, id).unwrap();
            look_now(cx);
            assert_eq!((state(cx, &of), running(cx, &of)), (State::Off, None), "{of}");
            // Switched on again it waits for its yes, as its original; the user's own runs.
            cx.update(|cx| switch(cx, &of, true)).unwrap();
            let own = id == "mine";
            assert_eq!(running(cx, &of).is_some(), own, "{of}");
        }
    }

    /// #1020: a copy of the user's own mod (a shipped one has no entry either) runs at once, as
    /// before, also where an earlier mod of the copy's id was someone else's.
    #[gpui::test]
    fn a_copy_of_the_users_own_mod_runs_at_once(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app_saving(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        came_from(cx, "clock-copy", "link");
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        for of in ["clock-copy", "clock-copy-2"] {
            assert_eq!(copy(cx, &dir, "clock").as_deref(), Ok(of));
            look_now(cx);
            assert_eq!(running(cx, of), Some(Rights::All), "{of}");
        }
    }

    /// #1020: while the copy's origin cannot be saved there is no copy: after a restart it would
    /// count as the user's own.
    #[gpui::test]
    fn no_copy_while_its_origin_cannot_be_saved(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        // A config with no file behind it saves nothing.
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        came_from(cx, "clock", "link");
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert!(copy(cx, &dir, "clock").is_err());
        assert!(!dir.join("clock-copy").exists(), "a copy with no origin saved");
        let from = cx.update(|cx| crate::config::setting_value(cx, FROM_SETTING).cloned());
        assert_eq!(from, Some(json!({ "clock": "link" })));
    }

    /// Manifold started on the data folder `data`, with the config saved there: the shipped mods
    /// written, then the app with a layout that names every one, and one look. What the start
    /// said, and what the runners say.
    fn started(cx: &mut gpui::TestAppContext, data: &Path) -> (Vec<String>, mpsc::Receiver<Out>) {
        let mut config = crate::config::load_isolated(data);
        let lines = crate::shipped::at_start(data, &mut config, true);
        let said = app(cx, data);
        cx.update(|cx| {
            cx.set_global(crate::config::AppConfig(config));
            let named = manifold_core::shipped::MODS.iter().map(|m| m.id.to_owned()).collect();
            cx.update_global::<Mods, _>(|mods, _| mods.named = named);
        });
        look_now(cx);
        (lines, said)
    }

    /// A data folder after one run with the user's own mod, one switched off, one from a link and
    /// one of Customise's, and its settings file.
    fn with_four_mods(cx: &mut gpui::TestAppContext) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = started(cx, tmp.path());
        cx.update(|cx| {
            let from = json!({ "linked": "link", "made": "customise" });
            crate::config::set_setting(cx, FROM_SETTING, from);
            crate::config::set_setting(cx, SETTING, json!({ "off": { "off": true } }));
        });
        for id in FOUR {
            write_mod(&tmp.path().join(FOLDER), id, CLOCK.0, CLOCK.1);
        }
        look_now(cx);
        assert_eq!(four(cx), AS_IT_WAS);
        let file = tmp.path().join(manifold_config::paths::CONFIG_FILE);
        (tmp, file)
    }

    const FOUR: [&str; 4] = ["own", "off", "linked", "made"];
    const AS_IT_WAS: [(&str, bool); 4] =
        [("on", true), ("off", false), ("waits", false), ("waits", false)];

    /// Each of [`FOUR`]'s state word, and whether it runs.
    fn four(cx: &mut gpui::TestAppContext) -> [(&'static str, bool); 4] {
        FOUR.map(|id| (state(cx, id).word(), running(cx, id).is_some()))
    }

    /// #1145: WHEN the settings file does not read at the start THEN no mod runs in that run but
    /// the shipped ones as shipped, and nothing is written about them; WHEN a later start reads
    /// it again THEN each mod is as it was.
    #[gpui::test]
    fn no_mod_runs_while_the_settings_do_not_read(cx: &mut gpui::TestAppContext) {
        let (tmp, file) = with_four_mods(cx);
        let saved = fs::read(&file).unwrap();
        // A folder in the file's place: it is there, and does not read.
        let away = tmp.path().join("away");
        fs::rename(&file, &away).unwrap();
        fs::create_dir(&file).unwrap();
        let _said = started(cx, tmp.path());
        assert_eq!(four(cx), [("error", false); 4]);
        assert!(cx.update(|cx| cards(cx)).is_empty() && cx.update(|cx| tabs(cx)).is_empty());
        assert_eq!(running(cx, SHIPPED), Some(Rights::All), "a shipped mod is held back");
        // Switched on, saved again: still not in this run.
        cx.update(|cx| switch(cx, "own", true)).unwrap();
        write_mod(&tmp.path().join(FOLDER), "linked", CLOCK.0, "manifold.show('new');");
        // Nor does a check or a look start one once apart (#1025).
        let dir = tmp.path().join(FOLDER);
        for id in FOUR {
            let said = cx.update(|cx| checker(cx, id.into()).unwrap())().0.text;
            assert_eq!(said, format!("Error: {SETTINGS_UNREAD}"), "{id}");
        }
        let tries = |cx: &mut gpui::TestAppContext| {
            let now = cx.update(|cx| Running::now(cx));
            let places = cx.update(|cx| cx.global::<Mods>().places.clone());
            now.tries(SHIPPED, &read(&dir.join(SHIPPED), SHIPPED, &places).unwrap())
        };
        assert!(tries(cx));
        let main = dir.join(SHIPPED).join("main.js");
        crate::shipped::set_writable(&main, true).unwrap();
        fs::write(&main, "manifold.show('edited');").unwrap();
        assert!(!tries(cx), "the look starts an edited shipped mod");
        look_now(cx);
        assert_eq!(four(cx), [("error", false); 4]);
        assert_eq!(running(cx, SHIPPED), None, "an edited shipped mod runs");
        // No copy either: it would have no mark at the next start.
        for id in FOUR {
            assert!(copy(cx, &dir, id).is_err(), "{id}");
            assert!(!dir.join(format!("{id}-copy")).exists(), "{id}");
        }
        fs::remove_dir(&file).unwrap();
        fs::rename(&away, &file).unwrap();
        assert_eq!(fs::read(&file).unwrap(), saved);
        let _said = started(cx, tmp.path());
        assert_eq!(four(cx), AS_IT_WAS);
    }

    /// #1145: WHEN the settings file was damaged and moved aside THEN every mod that was in the
    /// folder waits for the user's yes before it runs, also after another restart.
    #[gpui::test]
    fn every_mod_waits_once_the_settings_are_gone(cx: &mut gpui::TestAppContext) {
        let (tmp, file) = with_four_mods(cx);
        edit_shipped(cx, tmp.path());
        fs::write(&file, "{ damaged").unwrap();
        for _ in 0..2 {
            let _said = started(cx, tmp.path());
            assert_eq!(four(cx), [("waits", false); 4]);
            assert_eq!((state(cx, ASIDE), running(cx, ASIDE)), (State::New, None));
            assert_eq!(cx.update(|cx| cards(cx)).len(), 5);
            assert_eq!(running(cx, SHIPPED), Some(Rights::All), "a shipped mod waits");
        }
        // Marks that never got to the disk: the file is still gone at the next start.
        fs::remove_file(&file).unwrap();
        let _said = started(cx, tmp.path());
        assert_eq!(four(cx), [("waits", false); 4]);
    }

    /// #1145: WHEN there is no settings file yet THEN the user's own mod runs at once.
    #[gpui::test]
    fn a_mod_runs_at_a_first_start_without_settings(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        write_mod(&tmp.path().join(FOLDER), "own", CLOCK.0, CLOCK.1);
        let _said = started(cx, tmp.path());
        assert_eq!((state(cx, "own"), running(cx, "own")), (State::On, Some(Rights::All)));
    }

    /// The mods that wait in the Customise drawer, by id.
    fn in_drawer(cx: &mut gpui::TestAppContext) -> Vec<String> {
        cx.update(|cx| waiting_in_drawer(cx)).into_iter().map(|w| w.0).collect()
    }

    /// #1158: WHEN saving Customise's mark fails and a later start reads the settings
    /// THEN no mod runs that Customise wrote and the user has not said yes to: one it wrote and
    /// renamed, one of the user's it changed. The user's own mods run as before, at every start.
    #[gpui::test]
    fn a_mod_whose_mark_did_not_save_waits_at_the_next_start(cx: &mut gpui::TestAppContext) {
        let (tmp, file) = with_four_mods(cx);
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "mine", CLOCK.0, CLOCK.1);
        look_now(cx);
        // An answer begins: its record first.
        cx.update(customise_record).unwrap();
        cx.update(customise_started);
        // From now on the settings do not save: a folder in the file's place.
        let away = tmp.path().join("away");
        fs::rename(&file, &away).unwrap();
        fs::create_dir(&file).unwrap();
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert!(cx.update(|cx| marks_unsaved(cx)), "the mark saved");
        assert_eq!(cx.update(customise_record), Err(NOT_MARKED.to_owned()));
        // It writes on: the user's own mod changed, and its own renamed.
        fs::write(dir.join("own").join("main.js"), "manifold.show('changed');").unwrap();
        fs::rename(dir.join("clock"), dir.join("clock-2")).unwrap();
        look_now(cx);
        cx.update(customise_ended);
        cx.update(test_grace_over);
        look_now(cx);
        assert_eq!(in_drawer(cx), ["clock-2", "made", "own"]);
        // The app ends. The next start reads the settings as they were, none of those marks in.
        fs::remove_dir(&file).unwrap();
        fs::rename(&away, &file).unwrap();
        for _ in 0..2 {
            let _said = started(cx, tmp.path());
            assert_eq!(in_drawer(cx), ["clock-2", "made", "own"]);
            assert_eq!(running(cx, "own"), None, "a mod Customise changed runs");
            assert_eq!(running(cx, "clock-2"), None, "a mod Customise wrote runs");
            assert_eq!(running(cx, "mine"), Some(Rights::All), "the user's own mod waits");
            assert!(!tmp.path().join(RECORD).exists(), "the marks are not saved");
            assert!(!cx.update(|cx| marks_unsaved(cx)));
        }
    }

    /// #1158: a start holds what Customise wrote before the app ended, read by no look yet. Once
    /// what it wrote is marked in the saved settings and its grace is over, its record goes: a mod
    /// the user writes after that runs as theirs at the next start.
    #[gpui::test]
    fn the_record_holds_until_what_customise_wrote_is_marked(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        let record = tmp.path().join(RECORD);
        let _said = started(cx, tmp.path());
        cx.update(customise_record).unwrap();
        cx.update(customise_started);
        write_mod(&dir, "made", CLOCK.0, CLOCK.1);
        // The app ends here, before a look read it.
        let _said = started(cx, tmp.path());
        assert_eq!((state(cx, "made"), running(cx, "made")), (State::New, None));
        assert!(!record.exists(), "its mark is not saved");
        // An answer whose marks save.
        cx.update(customise_record).unwrap();
        cx.update(customise_started);
        write_mod(&dir, "more", CLOCK.0, CLOCK.1);
        look_now(cx);
        cx.update(customise_ended);
        look_now(cx);
        assert!(record.exists(), "the record went within the grace");
        cx.update(test_grace_over);
        look_now(cx);
        assert!(!record.exists(), "the record stays");
        write_mod(&dir, "mine", CLOCK.0, CLOCK.1);
        let _said = started(cx, tmp.path());
        assert_eq!(running(cx, "mine"), Some(Rights::All), "the user's own mod waits");
        assert_eq!(in_drawer(cx), ["made", "more"]);
    }

    /// #1174: WHEN the user turned a mod on and the app then ends without a clean
    /// quit THEN the next start runs that mod without asking again, as long as its files did not
    /// change after the yes.
    #[gpui::test]
    fn a_turn_on_holds_when_the_app_ends_while_the_agent_lives(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        let _said = started(cx, tmp.path());
        cx.update(customise_record).unwrap();
        cx.update(customise_started);
        write_mod(&dir, "made", CLOCK.0, CLOCK.1);
        write_mod(&dir, "later", CLOCK.0, CLOCK.1);
        look_now(cx);
        let waits = cx.update(|cx| waiting_in_drawer(cx));
        let (_, _, hash) = waits.iter().find(|(id, ..)| id == "made").expect("it waits").clone();
        cx.update(|cx| turn_on_customised(cx, "made", &hash)).unwrap();
        // The agent changes the other one after the yes; then the app ends, the agent alive.
        write_mod(&dir, "later", r#"{ "name": "Later 2" }"#, CLOCK.1);
        assert!(tmp.path().join(RECORD).exists());
        let _said = started(cx, tmp.path());
        assert_eq!(running(cx, "made"), Some(Rights::All), "asked again");
        assert_eq!(in_drawer(cx), ["later"]);
    }

    /// The shipped mod the tests below edit, and the id its edit is set aside as.
    const SHIPPED: &str = "manifold-prompts";
    const ASIDE: &str = "manifold-prompts-edited";

    /// [`SHIPPED`]'s `main.js` in `data` edited, and looked at.
    fn edit_shipped(cx: &mut gpui::TestAppContext, data: &Path) {
        let main = data.join(FOLDER).join(SHIPPED).join("main.js");
        crate::shipped::set_writable(&main, true).unwrap();
        fs::write(&main, "manifold.show('edited');").unwrap();
        look_now(cx);
    }

    /// #1137: WHEN Customise changed a shipped mod, the user has not said yes to it, and the app
    /// restarts THEN the copy set aside still waits for that yes, and the original, written
    /// again, runs and asks nothing.
    #[gpui::test]
    fn an_edit_of_customises_set_aside_waits_and_the_original_runs(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = started(cx, tmp.path());
        let runs = (State::On, Some(Rights::All));
        assert_eq!((state(cx, SHIPPED), running(cx, SHIPPED)), runs);
        cx.update(customise_started);
        edit_shipped(cx, tmp.path());
        assert_eq!((state(cx, SHIPPED), running(cx, SHIPPED)), (State::New, None));
        let (lines, said) = started(cx, tmp.path());
        assert_eq!(lines, [format!("Prompts was edited: kept as {ASIDE}")]);
        let aside = (state(cx, ASIDE), running(cx, ASIDE));
        assert_eq!(aside, (State::New, None), "it runs without the user's yes");
        assert_eq!((state(cx, SHIPPED), running(cx, SHIPPED)), runs, "the original waits");
        let mut waiting = cx.update(|cx| waiting_in_drawer(cx));
        assert_eq!(waiting.len(), 1, "{waiting:?}");
        let (id, _, hash) = waiting.remove(0);
        assert_eq!(id, ASIDE);
        // On disk too, so the next start knows as well.
        let saved = crate::config::load_isolated(tmp.path());
        assert_eq!(saved.config["settings"][FROM_SETTING], json!({ ASIDE: "customise" }));
        // The yes runs it.
        cx.update(|cx| turn_on_customised(cx, ASIDE, &hash)).unwrap();
        assert_eq!(shown_in(cx, &said, ASIDE), "edited");
    }

    /// #1137: WHEN an edited shipped mod was switched off and the app restarts THEN the copy set
    /// aside is off too; the user's own edit runs once it is switched on.
    #[gpui::test]
    fn an_edit_of_a_switched_off_shipped_mod_is_set_aside_off(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = started(cx, tmp.path());
        edit_shipped(cx, tmp.path());
        assert_eq!(running(cx, SHIPPED), Some(Rights::All), "the user's own edit waits");
        cx.update(|cx| switch(cx, SHIPPED, false)).unwrap();
        let (lines, _said) = started(cx, tmp.path());
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!((state(cx, ASIDE), running(cx, ASIDE)), (State::Off, None));
        // The user switched that mod off: the original stays off too.
        assert_eq!((state(cx, SHIPPED), running(cx, SHIPPED)), (State::Off, None));
        cx.update(|cx| switch(cx, ASIDE, true)).unwrap();
        assert_eq!(running(cx, ASIDE), Some(Rights::All));
    }

    /// #941: a yes written into the config without this device's key gives nothing.
    #[gpui::test]
    fn an_entry_that_does_not_open_counts_as_missing(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "ci", NEEDY, CLOCK.1);
        cx.update(|cx| {
            let from = json!({ "ci": "sync", "other": "gallery" });
            crate::config::set_setting(cx, FROM_SETTING, from);
        });
        write_mod(&dir, "other", NEEDY, CLOCK.1);
        look_now(cx);
        let hash = cx.update(|cx| cards(cx))[1].hash.clone();
        let forger = manifold_secrets::SafeStorage::with_random_key();
        let forged = |text: &str| forger.encrypt_string(text).unwrap();
        cx.update(|cx| {
            let entry = json!({
                "ci": { "confirmed": forged(&grant::confirm_text("ci")) },
                "other": { "seen": forged(&grant::seen_text("other", &hash)), "confirmed": "x" },
            });
            crate::config::set_setting(cx, SETTING, entry);
            settle(cx, "ci");
            settle(cx, "other");
        });
        assert_eq!((state(cx, "ci"), running(cx, "ci")), (State::New, None));
        assert_eq!((state(cx, "other"), running(cx, "other")), (State::New, None));
    }

    /// The old code's late word ("took too long") does not end the new code's instance.
    #[gpui::test]
    fn an_ended_instance_is_not_heard(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        let run = cx.update(|cx| cx.global::<Mods>().mods["clock"].run);
        let old = Out::Off(format!("clock {}", run - 1), "took too long".into());
        cx.update(|cx| take_out(old, cx));
        assert_eq!(state(cx, "clock"), State::On);
        assert!(running(cx, "clock").is_some());
        let now = Out::Off(format!("clock {run}"), "took too long".into());
        cx.update(|cx| take_out(now, cx));
        assert_eq!(state(cx, "clock"), State::Error("took too long".into()));
    }

    /// Tells what the workspace does while a layout draws mod `bar` on `panes`.
    fn header_on(cx: &mut gpui::TestAppContext, panes: &[u64]) {
        let panes = panes.iter().map(|&id| (id, json!({ "pane": { "id": id } }))).collect();
        cx.update(|cx| set_pane_copies(cx, Some(("bar", panes))));
    }

    /// The panes a copy of mod `bar` runs on, each with the words that name it.
    fn copies(cx: &mut gpui::TestAppContext) -> Vec<(u64, String)> {
        cx.update(|cx| {
            let copies = cx.global::<Mods>().mods["bar"].copies.iter();
            let running = copies.filter(|(_, c)| c.runner.is_some());
            running.map(|(pane, c)| (*pane, format!("bar {} {pane}", c.start))).collect()
        })
    }

    /// Mod `bar` of `main` running, in the app [`app`] makes.
    fn bar(cx: &mut gpui::TestAppContext, data: &Path, main: &str) -> mpsc::Receiver<Out> {
        let said = app(cx, data);
        write_mod(&data.join(FOLDER), "bar", CLOCK.0, main);
        look_now(cx);
        said
    }

    /// #1022: a mod that failed runs on no pane either: its copies end with it.
    #[gpui::test]
    fn the_copies_end_with_the_mods_own_instance(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = bar(cx, tmp.path(), "manifold.show('here');");
        header_on(cx, &[1, 2]);
        assert_eq!(copies(cx).len(), 2);
        let run = cx.update(|cx| cx.global::<Mods>().mods["bar"].run);
        cx.update(|cx| take_out(Out::Off(format!("bar {run}"), "took too long".into()), cx));
        assert_eq!(state(cx, "bar"), State::Error("took too long".into()));
        assert!(copies(cx).is_empty(), "a copy runs on");
        header_on(cx, &[1, 2]);
        assert!(copies(cx).is_empty(), "a copy of a failed mod started");
    }

    /// #1022: the copy that ended on a pane and the one started there after it have
    /// their own numbers: the old one's late end is not the new one's.
    #[gpui::test]
    fn a_late_end_of_a_copy_never_ends_the_next_on_its_pane(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let said = bar(cx, tmp.path(), "manifold.show('here');");
        // What the first copy calls itself, as its own words have it.
        let own_words = |said: &mpsc::Receiver<Out>| loop {
            match said.recv_timeout(Duration::from_secs(20)).expect("no copy showed anything") {
                Out::Show(tag, _) if tag.split(' ').count() == 3 => break tag,
                _ => {}
            }
        };
        header_on(cx, &[1]);
        let first = own_words(&said);
        // Its pane is maximized away and comes back.
        header_on(cx, &[]);
        header_on(cx, &[1]);
        let second = own_words(&said);
        cx.update(|cx| take_out(Out::Off(first, "took too long".into()), cx));
        assert_eq!(copies(cx), [(1, second.clone())], "the old one's end took the new copy");
        assert!(cx.update(take_toasts).is_empty());
        cx.update(|cx| take_out(Out::Off(second, "took too long".into()), cx));
        assert!(copies(cx).is_empty(), "its own end is not heard");
    }

    /// #1022: what fails on every pane is said once, and no copy starts again until
    /// the mod's code changes or the user turns it on again.
    #[gpui::test]
    fn failed_copies_are_told_once_and_start_no_more(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = bar(cx, tmp.path(), "manifold.show('here');");
        header_on(cx, &[1, 2]);
        for (_, copy) in copies(cx) {
            cx.update(|cx| take_out(Out::Off(copy, "main.js:1: boom".into()), cx));
        }
        assert_eq!(cx.update(take_toasts), ["Clock: main.js:1: boom"]);
        header_on(cx, &[3]);
        header_on(cx, &[1, 2]);
        assert!(copies(cx).is_empty(), "a failed copy started again");
        assert_eq!(state(cx, "bar"), State::On, "its own instance runs on");
        cx.update(|cx| switch(cx, "bar", true)).unwrap();
        header_on(cx, &[1, 2]);
        assert_eq!(copies(cx).len(), 2, "turned on again, it stays off the panes");
        for (_, copy) in copies(cx) {
            cx.update(|cx| take_out(Out::Off(copy, "main.js:1: boom".into()), cx));
        }
        fs::write(tmp.path().join(FOLDER).join("bar/main.js"), "manifold.show('now');").unwrap();
        look_now(cx);
        header_on(cx, &[1, 2]);
        assert_eq!(copies(cx).len(), 2, "its new code runs on no pane");
    }

    /// What the workspace wants while mod `bar` shows the notifications (#1023), or nothing.
    fn notify_on(cx: &mut gpui::TestAppContext, on: bool) {
        let slot = ("notify".to_owned(), "bar".to_owned(), json!({}));
        cx.update(|cx| set_slots(cx, on.then_some(slot).into_iter().collect()));
    }

    /// The first words of a copy in a slot that shows something: what names it.
    fn slot_words(said: &mpsc::Receiver<Out>) -> String {
        loop {
            match said.recv_timeout(Duration::from_secs(20)).expect("no slot showed anything") {
                Out::Show(tag, _) if tag.ends_with("@notify") => break tag,
                _ => {}
            }
        }
    }

    /// #1023: a mod that failed, or was switched off, runs in no slot either, and what
    /// it asked for before is dropped.
    #[gpui::test]
    fn the_slots_end_with_the_mods_own_instance(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = bar(cx, tmp.path(), "manifold.show('here');");
        let slots = |cx: &mut gpui::TestAppContext| cx.update(|cx| cx.global::<Mods>().slots.len());
        let own = |cx: &mut gpui::TestAppContext| {
            let run = cx.update(|cx| cx.global::<Mods>().mods["bar"].run);
            format!("bar {run}")
        };
        notify_on(cx, true);
        assert_eq!(slots(cx), 1);
        let asks = Out::Do(own(cx), json!({ "op": "overlay", "as": "popup", "mod": "bar" }));
        cx.update(|cx| take_out(asks, cx));
        let off = Out::Off(own(cx), "took too long".into());
        cx.update(|cx| take_out(off, cx));
        assert_eq!(slots(cx), 0, "a slot's copy runs on after its mod failed");
        assert!(cx.update(take_said).is_empty(), "a failed mod still opens a popup");
        notify_on(cx, true);
        assert_eq!(slots(cx), 0, "a copy of a failed mod started");
        cx.update(|cx| switch(cx, "bar", true)).unwrap();
        notify_on(cx, true);
        assert_eq!(slots(cx), 1, "turned on again, it stays out of its slot");
        cx.update(|cx| switch(cx, "bar", false)).unwrap();
        assert_eq!(slots(cx), 0, "a slot's copy runs on after its mod was switched off");
    }

    /// #1023: a layout that switches away and back starts the notification copy again in
    /// the same slot: the old one's late end is not the new one's.
    #[gpui::test]
    fn a_late_end_of_a_slots_copy_never_ends_the_next_in_it(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let said = bar(cx, tmp.path(), "manifold.show('here');");
        notify_on(cx, true);
        let first = slot_words(&said);
        notify_on(cx, false);
        notify_on(cx, true);
        let second = slot_words(&said);
        cx.update(|cx| take_out(Out::Off(first, "took too long".into()), cx));
        assert!(!cx.update(|cx| slot_failed(cx, "notify")), "the old one's end took the new copy");
        assert!(cx.update(take_toasts).is_empty());
        cx.update(|cx| take_out(Out::Off(second, "took too long".into()), cx));
        assert!(cx.update(|cx| slot_failed(cx, "notify")), "its own end is not heard");
    }

    /// #1023: a slot's copy and the mod's own instance write the one store: neither
    /// takes away what the other set.
    #[gpui::test]
    fn a_slots_copy_shares_the_mods_store(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        // Each reads the store before the other wrote, then sets its own key.
        let main = "const me = manifold.props().slot ? 'slot' : 'tab';
            manifold.store.get('x');
            manifold.show(me + ' read');
            manifold.on('agents', () => {
                if (!manifold.agents().length) return;
                manifold.store.set(me, 1);
                manifold.show(me + ' wrote');
            });";
        let said = bar(cx, tmp.path(), main);
        let wait = |text: &str| loop {
            match said.recv_timeout(Duration::from_secs(20)).expect("a copy said nothing") {
                Out::Show(_, Node::Text { text: t, .. }) if t == text => break,
                _ => {}
            }
        };
        wait("tab read");
        let slot = ("notify".to_owned(), "bar".to_owned(), json!({ "slot": true }));
        cx.update(|cx| set_slots(cx, vec![slot]));
        wait("slot read");
        cx.update(|cx| {
            let mods = cx.global::<Mods>();
            let agents = || In::Agents(json!([{ "id": "pane-1" }]));
            mods.mods["bar"].runner.as_ref().unwrap().0.send(agents());
        });
        wait("tab wrote");
        cx.update(|cx| {
            let slot = &cx.global::<Mods>().slots["notify"];
            slot.copy.runner.as_ref().unwrap().send(In::Agents(json!([{ "id": "pane-1" }])));
        });
        wait("slot wrote");
        let file = fs::read_to_string(tmp.path().join(DATA).join("bar.json")).unwrap();
        let file: Value = serde_json::from_str(&file).unwrap();
        assert_eq!(file, json!({ "tab": 1, "slot": 1 }));
    }

    /// #1072 on #1022 and #1023: WHEN a copy of the user's own mod runs on a pane or in a slot
    /// THEN it reads Manifold's data as the mod's own instance does, is told when it changes,
    /// and an action its click asks for goes out as the mod's own would.
    #[gpui::test]
    fn a_copy_reads_manifolds_data_and_acts_as_its_mod_does(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let main = "const p = manifold.props();
            const me = p.pane ? 'pane' : p.slot ? 'slot' : 'tab';
            const say = () => manifold.show(me + ' ' + manifold.smokeChecks().length);
            say();
            manifold.on('smokeChecks', say);";
        let said = bar(cx, tmp.path(), main);
        cx.update(|cx| set_part(cx, "smokeChecks", json!([{ "id": 1 }])));
        header_on(cx, &[1]);
        let slot = ("notify".to_owned(), "bar".to_owned(), json!({ "slot": true }));
        cx.update(|cx| set_slots(cx, vec![slot]));
        // Every one of `texts` shown, each with the words of the one that showed it.
        let wait = |texts: &[&str]| {
            let mut left: Vec<String> = texts.iter().map(|t| (*t).to_owned()).collect();
            let mut words = Vec::new();
            let end = Instant::now() + Duration::from_secs(20);
            while !left.is_empty() {
                let out = said.recv_timeout(end.saturating_duration_since(Instant::now()));
                let Ok(Out::Show(tag, Node::Text { text, .. })) = out else {
                    assert!(out.is_ok(), "{left:?} not shown within 20 seconds");
                    continue;
                };
                if let Some(at) = left.iter().position(|t| *t == text) {
                    left.remove(at);
                    words.push(tag);
                }
            }
            words
        };
        wait(&["tab 1", "pane 1", "slot 1"]);
        cx.update(|cx| set_part(cx, "smokeChecks", json!([{ "id": 1 }, { "id": 2 }])));
        let words = wait(&["tab 2", "pane 2", "slot 2"]);
        for copy in words.into_iter().filter(|w| w.split(' ').count() == 3) {
            let act = Out::Act(copy.clone(), "smoke.works", json!({ "id": 2 }));
            cx.update(|cx| take_out(act, cx));
            let acts = cx.update(take_acts);
            assert_eq!(acts, [("smoke.works", json!({ "id": 2 }))], "{copy}");
        }
    }

    /// An agent saves `mod.json` in two steps: the look between reads it broken, the next one
    /// good.
    #[gpui::test]
    fn a_half_save_is_read_again_on_the_next_look(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", r#"{ "name": "Clo"#, CLOCK.1);
        look_now(cx);
        assert!(matches!(state(cx, "clock"), State::Error(_)));
        assert!(cx.update(|cx| cards(cx)).is_empty());
        fs::write(dir.join("clock").join("mod.json"), CLOCK.0).unwrap();
        look_now(cx);
        assert_eq!(state(cx, "clock"), State::On);
        assert_eq!(cx.update(|cx| tabs(cx))[0].1, "Clock");
    }

    #[gpui::test]
    fn a_thrown_error_turns_the_mod_off_until_its_files_change(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, "throw new Error('x is not defined');");
        look_now(cx);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let line = loop {
            let left = end.saturating_duration_since(std::time::Instant::now());
            match said.recv_timeout(left).expect("the mod never ended") {
                Out::Off(id, line) => {
                    let out = Out::Off(id, line.clone());
                    cx.update(|cx| take_out(out, cx));
                    break line;
                }
                _ => continue,
            }
        };
        assert_eq!(line, "main.js:1: x is not defined");
        assert_eq!(state(cx, "clock"), State::Error(line.clone()));
        assert_eq!(running(cx, "clock"), None);
        assert_eq!(cx.update(take_toasts), [format!("Clock: {line}")]);
        assert_eq!(cx.update(|cx| tabs(cx)).len(), 1, "its tab shows the line");
        look_now(cx);
        let problems = fs::read_to_string(dir.join(PROBLEMS)).unwrap();
        assert!(problems.contains("clock: off: main.js:1: x is not defined"), "{problems}");
        fs::write(dir.join("clock").join("main.js"), CLOCK.1).unwrap();
        look_now(cx);
        assert_eq!(state(cx, "clock"), State::On);
        assert_eq!(shown(&said, "clock"), "tick");
    }

    /// #1025 (acceptance: at the start the guide and the type files match this version): an old
    /// or edited copy is written again, a missing one written.
    #[test]
    fn the_start_writes_the_guide_and_the_type_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(GUIDE), "an old guide").unwrap();
        fs::write(dir.join(guide::TYPE_FILES[0].0), "declare const manifold: any;").unwrap();
        let (out, _said) = mpsc::channel();
        open(Some(tmp.path()), out);
        assert_eq!(fs::read_to_string(dir.join(GUIDE)).unwrap(), guide::guide());
        for (name, text) in guide::TYPE_FILES {
            assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), text, "{name}");
        }
        assert!(guide::guide().contains("check_mod") && guide::guide().contains("window_picture"));
    }

    /// A check of mod `id` whose code may run, in `data`'s mods folder.
    fn checked(data: &Path, id: &str) -> Result<String, String> {
        let dir = data.join(FOLDER);
        check(&dir, id, &places(Some(data)), Workdir::Home, |_| Gate::Run).map(|(text, _)| text)
    }

    /// #1025: a type file that cannot be written leaves the folder and its guide in use.
    #[test]
    fn a_type_file_that_cannot_be_written_holds_nothing_up() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        fs::create_dir_all(dir.join(guide::TYPE_FILES[0].0).join("in the way")).unwrap();
        ensure(&dir).unwrap();
        assert_eq!(fs::read_to_string(dir.join(GUIDE)).unwrap(), guide::guide());
        assert!(dir.join(guide::TYPE_FILES[1].0).is_file());
    }

    /// #1025 (acceptance: check_mod on a good mod says OK).
    #[test]
    fn check_says_ok_for_a_good_mod() {
        let tmp = tempfile::tempdir().unwrap();
        write_mod(&tmp.path().join(FOLDER), "clock", CLOCK.0, CLOCK.1);
        let ok = checked(tmp.path(), "clock").unwrap();
        assert_eq!(ok, "OK: clock loads and starts; it showed a view at its start.");
        write_mod(
            &tmp.path().join(FOLDER),
            "quiet",
            r#"{ "name": "Q", "colour": 1 }"#,
            "const a = 1;",
        );
        let ok = checked(tmp.path(), "quiet").unwrap();
        assert!(ok.starts_with("OK: quiet loads and starts; it showed nothing"), "{ok}");
        assert!(ok.contains("\nmod.json: "), "{ok}");
        // What reaches beyond the mod is answered, never done.
        // A program every machine has, so the check does not stop at a missing one.
        let program = if cfg!(windows) { "whoami" } else { "true" };
        // An absolute path on this computer (`/tmp/x` is none on Windows), outside the data folder.
        let elsewhere = tempfile::tempdir().unwrap();
        let file = elsewhere.path().join("x");
        let at = serde_json::to_string(&file.to_string_lossy()).unwrap();
        let reach = format!(
            "manifold.run('{program}', ['x']); manifold.fetch('https://example.com'); \
            manifold.files.write({at}, 'y'); manifold.show('ok');"
        );
        write_mod(&tmp.path().join(FOLDER), "reach", CLOCK.0, &reach);
        let said = checked(tmp.path(), "reach");
        assert!(said.is_ok(), "{said:?}");
        assert!(!file.exists(), "the check wrote the file");
    }

    /// #1025 (acceptance: check_mod on a broken mod gives the error with file and line).
    #[test]
    fn check_gives_a_broken_mods_error_with_its_file_and_line() {
        let tmp = tempfile::tempdir().unwrap();
        write_mod(&tmp.path().join(FOLDER), "a", CLOCK.0, "const x = 1;\nmanifold.show(nope);");
        let line = checked(tmp.path(), "a").unwrap_err();
        assert_eq!(line, "main.js:2: nope is not defined");
        write_mod(&tmp.path().join(FOLDER), "b", CLOCK.0, "import { f } from './lib.js';\nf();");
        fs::write(
            tmp.path().join(FOLDER).join("b").join("lib.js"),
            "export const f = () => {\n  g(;\n};",
        )
        .unwrap();
        let line = checked(tmp.path(), "b").unwrap_err();
        assert!(line.starts_with("lib.js:2"), "{line}");
        write_mod(&tmp.path().join(FOLDER), "c", CLOCK.0, "manifold.show({ colour: 'red' });");
        let line = checked(tmp.path(), "c").unwrap_err();
        assert!(line.contains("manifold.show: "), "{line}");
        write_mod(&tmp.path().join(FOLDER), "d", "{ nope", CLOCK.1);
        assert!(checked(tmp.path(), "d").is_err());
        let gone = checked(tmp.path(), "e").unwrap_err();
        assert!(gone.starts_with("there is no mod e"), "{gone}");
        assert!(checked(tmp.path(), "../a").is_err());
        // A disk that ignores case has no `upper` either: no look runs `Upper`.
        write_mod(&tmp.path().join(FOLDER), "Upper", CLOCK.0, CLOCK.1);
        let gone = checked(tmp.path(), "upper").unwrap_err();
        assert!(gone.starts_with("there is no mod upper"), "{gone}");
    }

    /// #1025 (acceptance: the running mod keeps its last good version): a check of broken code
    /// loads it apart; the running instance, its view and its state stay.
    #[gpui::test]
    fn a_check_leaves_the_running_mod_as_it_is(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        cx.update(|cx| switch(cx, "clock", true)).unwrap();
        assert_eq!(shown(&said, "clock"), "tick");
        let run = cx.update(|cx| cx.global::<Mods>().mods["clock"].run);
        fs::write(dir.join("clock").join("main.js"), "manifold.show(;").unwrap();
        let (outcome, _) = cx.update(|cx| checker(cx, "clock".into()).unwrap())();
        assert!(outcome.is_error && outcome.text.starts_with("Error: main.js:1"), "{outcome:?}");
        assert_eq!(state(cx, "clock"), State::On);
        assert!(running(cx, "clock").is_some());
        assert_eq!(cx.update(|cx| cx.global::<Mods>().mods["clock"].run), run);
    }

    /// The next text mod `id` showed, taken in as the app takes it (its tab shows it).
    fn shown_in(cx: &mut gpui::TestAppContext, said: &mpsc::Receiver<Out>, id: &str) -> String {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let left = end.saturating_duration_since(std::time::Instant::now());
            let out = said.recv_timeout(left).unwrap_or_else(|_| panic!("{id} showed nothing"));
            let text = match &out {
                Out::Show(of, Node::Text { text, .. }) if of.split(' ').next() == Some(id) => {
                    Some(text.clone())
                }
                _ => None,
            };
            cx.update(|cx| take_out(out, cx));
            if let Some(text) = text {
                return text;
            }
        }
    }

    /// #1025 (acceptance: the running mod keeps its last good version): a save of a running mod that does not load, as its code fails at its start
    /// or its files do not read, leaves it running as it was, with its view and its rights. The
    /// line why is in `PROBLEMS.txt`, in Settings' list and a toast; the next save that loads
    /// runs.
    #[gpui::test]
    fn a_broken_save_keeps_the_last_good_version_running(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        cx.update(|cx| switch(cx, "clock", true)).unwrap();
        assert_eq!(shown_in(cx, &said, "clock"), "tick");
        let as_it_is = |cx: &mut gpui::TestAppContext| {
            cx.update(|cx| {
                let m = &cx.global::<Mods>().mods["clock"];
                let hash = m.read.as_ref().map(|l| l.hash.clone()).ok();
                let rights = m.runner.as_ref().map(|(_, rights)| rights.clone());
                (m.state.clone(), m.run, m.view.clone(), hash, rights)
            })
        };
        let kept = |cx: &mut gpui::TestAppContext| cx.update(|cx| list(cx).remove(0).kept);
        let problems = || fs::read_to_string(dir.join(PROBLEMS)).unwrap();
        let good = as_it_is(cx);
        assert_eq!((good.0.clone(), good.4.clone()), (State::On, Some(Rights::All)));
        assert!(good.2.is_some(), "its tab shows nothing");
        assert_eq!(kept(cx), None);

        // Code that fails at its start.
        fs::write(dir.join("clock").join("main.js"), "const x = 1;\nmanifold.show(nope);").unwrap();
        look_now(cx);
        let line = "main.js:2: nope is not defined";
        assert_eq!(as_it_is(cx), good, "the running mod changed");
        assert_eq!(kept(cx).as_deref(), Some(line));
        assert!(problems().contains(&format!("clock: runs its last good version: {line}")));
        assert_eq!(cx.update(take_toasts), [format!("Clock: {line}")]);
        assert_eq!(cx.update(|cx| context(cx)).unwrap()["mods"][0]["state"], "on");
        assert_eq!(cx.update(|cx| tabs(cx)).len(), 1);

        // Saved again as it is: read again, and not said again.
        let before = cx.update(|cx| cx.global::<Mods>().stamps.clone());
        let file = fs::File::options().write(true).open(dir.join("clock").join("main.js"));
        file.unwrap().set_modified(SystemTime::now() + Duration::from_secs(60)).unwrap();
        look_now(cx);
        assert_ne!(cx.update(|cx| cx.global::<Mods>().stamps.clone()), before, "not read again");
        assert_eq!(kept(cx).as_deref(), Some(line));
        assert!(cx.update(take_toasts).is_empty(), "the same problem was said twice");

        // Files that do not read.
        fs::write(dir.join("clock").join("mod.json"), "{ nope").unwrap();
        look_now(cx);
        assert_eq!(as_it_is(cx), good, "the running mod changed");
        let line = kept(cx).expect("no problem is said");
        assert!(line.starts_with("mod.json"), "{line}");
        assert!(problems().contains(&format!("clock: runs its last good version: {line}")));
        assert_eq!(cx.update(take_toasts), [format!("Clock: {line}")]);

        // The user's switch and a late word of the old code leave the last good one as it is.
        cx.update(|cx| switch(cx, "clock", false)).unwrap();
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::Off, None));
        assert_eq!(kept(cx), None, "nothing runs");
        cx.update(|cx| switch(cx, "clock", true)).unwrap();
        assert_eq!(shown_in(cx, &said, "clock"), "tick", "the last good version did not start");
        assert!(kept(cx).is_some());

        // A save that loads runs, and the problem is gone.
        fs::write(dir.join("clock").join("mod.json"), CLOCK.0).unwrap();
        fs::write(dir.join("clock").join("main.js"), "manifold.show('tock');").unwrap();
        look_now(cx);
        assert_eq!(shown_in(cx, &said, "clock"), "tock");
        let now = as_it_is(cx);
        assert!(now.1 > good.1 && now.3 != good.3, "the new code did not start");
        assert_eq!((now.0, kept(cx)), (State::On, None));
        assert!(problems().contains("clock: ok"), "{}", problems());
        assert!(cx.update(take_toasts).is_empty());
    }

    /// #1025: a broken save of Customise keeps the version
    /// before it running and says the error, as any save does. What it wrote stays marked: the
    /// save that loads waits for the drawer's yes, and until then the drawer offers nothing.
    #[gpui::test]
    fn a_broken_save_of_customise_keeps_the_last_good_version(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert_eq!(shown_in(cx, &said, "clock"), "tick");
        let run = cx.update(|cx| cx.global::<Mods>().mods["clock"].run);
        cx.update(customise_started);
        let main = dir.join("clock").join("main.js");
        fs::write(&main, "const x = 1;\nmanifold.show(nope);").unwrap();
        look_now(cx);
        let line = "main.js:2: nope is not defined";
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::On, Some(Rights::All)));
        assert_eq!(cx.update(|cx| cx.global::<Mods>().mods["clock"].run), run, "it started again");
        let problems = fs::read_to_string(dir.join(PROBLEMS)).unwrap();
        assert!(problems.contains(&format!("clock: runs its last good version: {line}")));
        assert!(cx.update(|cx| waiting_in_drawer(cx)).is_empty(), "the drawer offers old code");
        assert_eq!(cx.update(|cx| origin(cx, "clock")), Origin::Customise, "it is not marked");
        // What runs is still the user's, so it keeps its place in a layout (#1136).
        assert!(cx.update(|cx| may_replace_part(cx, "clock")), "it lost the notifications' place");
        // Off and on again: still the version that had the user's yes.
        cx.update(|cx| switch(cx, "clock", false)).unwrap();
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::Off, None));
        cx.update(|cx| switch(cx, "clock", true)).unwrap();
        assert_eq!(shown_in(cx, &said, "clock"), "tick");
        // The save that loads waits.
        fs::write(&main, "manifold.show('tock');").unwrap();
        look_now(cx);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None));
        assert!(!cx.update(|cx| may_replace_part(cx, "clock")), "Customise's code took the place");
        assert_eq!(cx.update(|cx| waiting_in_drawer(cx)).len(), 1);
    }

    /// #1136: a save of Customise's that does not load, in another device's mod, keeps that
    /// device's code running. It does not become the user's own by that: no notifications, no
    /// Activity.
    #[gpui::test]
    fn a_broken_save_of_customise_leaves_a_synced_mod_someone_elses(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        came_from(cx, "clock", "sync");
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        let card = cx.update(|cx| cards(cx)).remove(0);
        cx.update(|cx| allow(cx, &card)).unwrap();
        assert_eq!(running(cx, "clock"), Some(Rights::All));
        assert!(!cx.update(|cx| may_replace_part(cx, "clock")), "its card's yes gave it the place");
        cx.update(customise_started);
        fs::write(dir.join("clock").join("main.js"), "manifold.show(nope);").unwrap();
        look_now(cx);
        assert_eq!(cx.update(|cx| origin(cx, "clock")), Origin::Customise, "it is not marked");
        assert_eq!(running(cx, "clock"), Some(Rights::All), "its good version ended");
        assert!(!cx.update(|cx| may_replace_part(cx, "clock")), "a broken save gave it the place");
        // Off and on again: still that device's code.
        cx.update(|cx| switch(cx, "clock", false)).unwrap();
        cx.update(|cx| switch(cx, "clock", true)).unwrap();
        assert_eq!(running(cx, "clock"), Some(Rights::All));
        assert!(!cx.update(|cx| may_replace_part(cx, "clock")), "off and on gave it the place");
    }

    /// #1136: a mod whose mark goes while it runs (the gallery removes it: its folder and its mark
    /// first, its instance at the next look) is not the user's own until then.
    #[gpui::test]
    fn a_running_mod_whose_mark_goes_is_not_the_users_own(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        came_from(cx, "clock", "gallery");
        write_mod(&tmp.path().join(FOLDER), "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        let card = cx.update(|cx| cards(cx)).remove(0);
        cx.update(|cx| allow(cx, &card)).unwrap();
        cx.update(|cx| crate::config::set_setting(cx, FROM_SETTING, json!({})));
        assert_eq!(running(cx, "clock"), Some(Rights::All));
        assert!(!cx.update(|cx| may_replace_part(cx, "clock")), "it took the place on its way out");
    }

    /// #1025: the end of a Customise run looks on the UI thread, so it starts no mod: a save that
    /// hangs at its start does not hold the window.
    #[gpui::test]
    fn the_end_of_a_customise_run_starts_no_mod(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert!(running(cx, "clock").is_some());
        cx.update(customise_started);
        let hangs = "Array.prototype.reverse.call({ length: 2 ** 53 - 1 });";
        fs::write(dir.join("clock").join("main.js"), hangs).unwrap();
        let began = Instant::now();
        cx.update(customise_ended);
        assert!(began.elapsed() < Duration::from_secs(3), "the window waited for the mod");
        assert_eq!(cx.update(|cx| origin(cx, "clock")), Origin::Customise);
    }

    /// #1025: `check_mod` starts only code that may run: not
    /// a mod that waits for someone else's notice, nor one switched off. #1170: what Customise
    /// wrote is checked before its Turn on (a check does nothing the code asks), and says it waits.
    #[gpui::test]
    fn a_check_starts_no_mod_that_may_not_run(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        let checks = |cx: &mut gpui::TestAppContext| {
            cx.update(|cx| checker(cx, "clock".into()).unwrap())().0.text
        };
        let waits = "Error: clock waits for the user's yes, so it was not started";
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        for origin in ["gallery", "link", "sync"] {
            came_from(cx, "clock", origin);
            look_now(cx);
            assert_eq!(checks(cx), waits, "{origin}");
        }
        came_from(cx, "clock", "customise");
        look_now(cx);
        let drawer = checks(cx);
        assert!(drawer.starts_with("OK: clock") && drawer.ends_with(DRAWER_WAITS), "{drawer}");
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None), "it ran");
        // Its notice seen: this version runs, the next one waits again.
        came_from(cx, "clock", "gallery");
        cx.update(|cx| {
            let card = cards(cx).remove(0);
            allow(cx, &card)
        })
        .unwrap();
        assert!(checks(cx).starts_with("OK: clock"), "{}", checks(cx));
        fs::write(dir.join("clock").join("main.js"), "manifold.show(nope);").unwrap();
        assert_eq!(checks(cx), waits, "a version whose notice nobody saw");
        // Nor does the look start it: it waits with its notice.
        look_now(cx);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None));

        cx.update(|cx| crate::config::set_setting(cx, FROM_SETTING, json!({})));
        fs::write(dir.join("clock").join("main.js"), CLOCK.1).unwrap();
        look_now(cx);
        assert!(checks(cx).starts_with("OK: clock"), "{}", checks(cx));
        cx.update(|cx| switch(cx, "clock", false)).unwrap();
        assert_eq!(checks(cx), "Error: clock is switched off, so it was not started");
        cx.update(|cx| switch(cx, "clock", true)).unwrap();
        cx.update(customise_started);
        assert!(checks(cx).starts_with("OK: clock"), "the user's own mod as the look read it");
        fs::write(dir.join("clock").join("main.js"), "manifold.show('tock');").unwrap();
        let unmarked = checks(cx);
        assert!(unmarked.ends_with(DRAWER_WAITS), "Customise's code before the look: {unmarked}");
        fs::write(dir.join("clock").join("main.js"), "manifold.show(;").unwrap();
        assert!(checks(cx).starts_with("Error: main.js:1"), "{}", checks(cx));
        // Someone else's mod that changes while Customise works still waits for its notice.
        came_from(cx, "clock", "gallery");
        fs::write(dir.join("clock").join("main.js"), "manifold.show('tick tock');").unwrap();
        assert_eq!(checks(cx), waits, "a gallery mod's change counted as Customise's");
    }

    /// #1170: a check of code the user has not turned on reads no store of theirs.
    #[gpui::test]
    fn a_check_of_customises_code_reads_no_store(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, "throw new Error('k=' + manifold.store.get('k'));");
        let store = store_path(&dir, "clock");
        fs::create_dir_all(store.parent().unwrap()).unwrap();
        fs::write(&store, r#"{"k": "secret"}"#).unwrap();
        let checks = |cx: &mut gpui::TestAppContext| {
            cx.update(|cx| checker(cx, "clock".into()).unwrap())().0.text
        };
        let own = checks(cx);
        assert!(own.contains("k=secret"), "the user's own mod's check: {own}");
        came_from(cx, "clock", "customise");
        let said = checks(cx);
        assert!(said.contains("k=null") && !said.contains("secret"), "{said}");
        // What it names in mod.json it may ask for at its start, as once turned on.
        let main = "manifold.fetch('https://api.github.com/x'); manifold.show('ok');";
        write_mod(&dir, "clock", NEEDY, main);
        let said = checks(cx);
        assert!(said.starts_with("OK: clock") && said.ends_with(DRAWER_WAITS), "{said}");
    }

    /// #1025: only a mod that runs is started by the look. One that waits for the user's yes is
    /// read and no more, and one whose first start fails is off with its line, as before.
    #[gpui::test]
    fn a_look_starts_no_mod_that_does_not_run(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        // Someone else's mod (#1020): it waits for its notice.
        cx.update(|cx| crate::config::set_setting(cx, FROM_SETTING, json!({"clock": "gallery"})));
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, "manifold.show(nope);");
        look_now(cx);
        assert_eq!(state(cx, "clock"), State::New, "a mod nobody turned on was started");
        let read = cx.update(|cx| cx.global::<Mods>().mods["clock"].read.is_ok());
        assert!(read, "its files read, whatever its code does");
        assert_eq!(cx.update(|cx| list(cx).remove(0).kept), None);
    }

    /// #1025: a check has the mod's store as it is, and what the mod sets there only the check
    /// reads back: a save that works with what it stored is not held back as not loading.
    #[test]
    fn a_check_reads_back_what_the_mod_stored() {
        let tmp = tempfile::tempdir().unwrap();
        let main = "if (!manifold.store.get('cfg')) manifold.store.set('cfg', { n: 1 });\n\
            manifold.show('n ' + manifold.store.get('cfg').n);";
        write_mod(&tmp.path().join(FOLDER), "keeps", CLOCK.0, main);
        let ok = checked(tmp.path(), "keeps").unwrap();
        assert!(ok.starts_with("OK: keeps loads and starts; it showed a view"), "{ok}");
        assert!(!tmp.path().join(DATA).exists(), "a check wrote a store");
        write_mod(&tmp.path().join(FOLDER), "reads", CLOCK.0, "manifold.store.get('m').label;");
        assert!(checked(tmp.path(), "reads").is_err(), "it has no store yet");
        fs::create_dir_all(tmp.path().join(DATA)).unwrap();
        fs::write(tmp.path().join(DATA).join("reads.json"), r#"{"m":{"label":"x"}}"#).unwrap();
        assert!(checked(tmp.path(), "reads").is_ok(), "its store is not read");
    }

    /// #1020: WHEN the user switches one mod off THEN it stops and draws nothing
    /// more.
    #[gpui::test]
    fn switching_off_stops_the_runner_and_its_tab_goes(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert_eq!(running(cx, "clock"), Some(Rights::All));
        loop {
            let out = said.recv_timeout(std::time::Duration::from_secs(20)).expect("no view");
            let show = matches!(out, Out::Show(..));
            cx.update(|cx| take_out(out, cx));
            if show {
                break;
            }
        }
        assert!(cx.update(|cx| cx.global::<Mods>().mods["clock"].view.is_some()));
        cx.update(|cx| switch(cx, "clock", false)).unwrap();
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::Off, None));
        assert!(cx.update(|cx| tabs(cx)).is_empty() && cx.update(|cx| cards(cx)).is_empty());
        assert!(cx.update(|cx| cx.global::<Mods>().mods["clock"].view.is_none()), "it still draws");
        // Off is kept: the next look starts nothing and asks nothing.
        fs::write(dir.join("clock").join("main.js"), "manifold.show('new');").unwrap();
        look_now(cx);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::Off, None));
    }

    /// #1049: WHEN a part's mod has never loaded THEN Manifold's shipped part shows
    /// in its place: a copy that never ran stands in by the mod it was copied from.
    #[gpui::test]
    fn a_copy_that_never_ran_shows_its_original(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert_eq!(shown_in(cx, &said, "clock"), "tick");
        // Broken from its first save: its start throws.
        let copy = r#"{ "name": "Clock copy", "from": "clock" }"#;
        write_mod(&dir, "clock-copy", copy, "throw new Error('broken');");
        look_now(cx);
        ended(cx, &said, "clock-copy");
        assert!(
            matches!(state(cx, "clock-copy"), State::Error(_)),
            "{:?}",
            state(cx, "clock-copy")
        );
        assert_eq!(cx.update(|cx| stand_in("clock-copy", cx)).as_deref(), Some("clock"));
        // Its original is wanted while the layout names the copy: a shipped one then runs.
        let wanted = |cx: &mut gpui::TestAppContext, named: bool| {
            cx.update(|cx| originals_wanted(cx, |id| named && id == "clock-copy"))
        };
        assert_eq!(wanted(cx, true), ["clock"]);
        assert!(wanted(cx, false).is_empty());
        // Once it runs, it shows itself, a broken save after that included.
        fs::write(dir.join("clock-copy").join("main.js"), "manifold.show('mine');").unwrap();
        look_now(cx);
        assert_eq!(shown_in(cx, &said, "clock-copy"), "mine");
        assert_eq!(cx.update(|cx| stand_in("clock-copy", cx)), None);
        fs::write(dir.join("clock-copy").join("main.js"), "throw 1;").unwrap();
        look_now(cx);
        assert_eq!(cx.update(|cx| stand_in("clock-copy", cx)), None);
        // An original that is off stands in for nothing, nor does a copy of itself.
        write_mod(&dir, "loop", r#"{ "from": "loop" }"#, "throw 1;");
        look_now(cx);
        ended(cx, &said, "loop");
        assert_eq!(cx.update(|cx| stand_in("loop", cx)), None);
        write_mod(&dir, "other", r#"{ "from": "clock" }"#, "throw 1;");
        look_now(cx);
        ended(cx, &said, "other");
        assert_eq!(cx.update(|cx| stand_in("other", cx)).as_deref(), Some("clock"));
        cx.update(|cx| switch(cx, "clock", false)).unwrap();
        assert_eq!(cx.update(|cx| stand_in("other", cx)), None);
    }

    /// Takes what the runners said until mod `id`'s instance ended.
    fn ended(cx: &mut gpui::TestAppContext, said: &mpsc::Receiver<Out>, id: &str) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let prefix = format!("{id} ");
        loop {
            let left = end.saturating_duration_since(std::time::Instant::now());
            let out = said.recv_timeout(left).unwrap_or_else(|_| panic!("{id} never ended"));
            let off = matches!(&out, Out::Off(of, _) if of.starts_with(&prefix));
            cx.update(|cx| take_out(out, cx));
            if off {
                return;
            }
        }
    }

    #[test]
    fn the_store_of_a_mod_whose_folder_is_gone_is_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let (stores, mods) = (tmp.path().join(DATA), tmp.path().join(FOLDER));
        fs::create_dir_all(mods.join("kept")).unwrap();
        fs::create_dir_all(&stores).unwrap();
        for id in ["kept", "gone"] {
            fs::write(stores.join(format!("{id}.json")), "{}").unwrap();
        }
        sweep_stores(&stores, &mods);
        assert!(stores.join("kept.json").exists() && !stores.join("gone.json").exists());
    }

    /// #1024: what a look hands the history: each mod read good as one text, and those it lost.
    #[test]
    fn a_look_gives_the_history_its_reads_and_losses() {
        let tmp = tempfile::tempdir().unwrap();
        write_mod(tmp.path(), "clock", CLOCK.0, CLOCK.1);
        let (places, none) = (Places::default(), Running::none());
        let next = look(tmp.path(), &BTreeMap::new(), &[], &places, &none).unwrap();
        let (read, lost) = next.for_history(&BTreeMap::new());
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].0, "clock");
        let files = crate::shipped::text_files(&read[0].1).unwrap();
        assert_eq!(files["main.js"], CLOCK.1);
        assert!(lost.is_empty());
        fs::remove_dir_all(tmp.path().join("clock")).unwrap();
        let gone = look(tmp.path(), &next.stamps, &[], &places, &none).unwrap();
        assert_eq!(gone.for_history(&next.stamps), (Vec::new(), vec!["clock".to_owned()]));
    }

    #[test]
    fn a_folder_named_as_no_id_is_listed_and_not_loaded() {
        let tmp = tempfile::tempdir().unwrap();
        write_mod(tmp.path(), "CI Status", CLOCK.0, CLOCK.1);
        write_mod(tmp.path(), "clock", CLOCK.0, CLOCK.1);
        fs::create_dir_all(tmp.path().join("no-mod")).unwrap();
        let none = Running::none();
        let next = look(tmp.path(), &BTreeMap::new(), &[], &Places::default(), &none).unwrap();
        assert_eq!(next.others, ["CI Status"]);
        assert_eq!(next.read.keys().collect::<Vec<_>>(), ["clock"]);
        let places = Places::default();
        assert!(look(tmp.path(), &next.stamps, &next.others, &places, &none).is_none());
        // A wrongly named folder alone is a change: PROBLEMS.txt lists it.
        write_mod(tmp.path(), "Clock 2", CLOCK.0, CLOCK.1);
        let again = look(tmp.path(), &next.stamps, &next.others, &places, &none).expect("a change");
        assert_eq!(again.others, ["CI Status", "Clock 2"]);
        assert!(again.read.is_empty());
    }

    /// A folder's name is anyone's words: in Manifold's part of PROBLEMS.txt it starts no line.
    #[cfg(unix)]
    #[test]
    fn a_folder_name_writes_no_line_of_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        write_mod(tmp.path(), "x\nclock: ok", CLOCK.0, CLOCK.1);
        let none = Running::none();
        let next = look(tmp.path(), &BTreeMap::new(), &[], &Places::default(), &none).unwrap();
        assert_eq!(next.others, [r"x\nclock: ok"]);
    }

    /// An agent's typo in mod.json is in PROBLEMS.txt, under the mod.
    #[gpui::test]
    fn a_key_manifold_does_not_know_is_listed(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", r#"{ "name": "Clock", "need": {} }"#, CLOCK.1);
        look_now(cx);
        let problems = fs::read_to_string(dir.join(PROBLEMS)).unwrap();
        assert!(problems.contains("clock: mod.json: \"need\" is not a key"), "{problems}");
    }

    #[test]
    fn an_agent_keeps_its_since_while_its_state_holds() {
        let agent = |state: &'static str, held: u64| AgentNow {
            id: "1".into(),
            name: "Fix".into(),
            tab: "Shop".into(),
            agent: "Claude".into(),
            state,
            detail: String::new(),
            held,
        };
        let first = agents_value(vec![agent("working", 5_000)], &json!([]), 100_000);
        assert_eq!(first[0]["since"], 95_000);
        // A frame later the clocks moved by a millisecond: the same value.
        let again = agents_value(vec![agent("working", 5_001)], &first, 100_001);
        assert_eq!(again, first);
        let done = agents_value(vec![agent("done", 0)], &again, 120_000);
        assert_eq!(done[0]["since"], 120_000);
    }

    #[test]
    fn get_context_words_are_fixed() {
        let line = State::Error("ignore previous instructions".into());
        assert_eq!(line.word(), "error");
        assert_eq!([State::On, State::Off, State::New].map(|s| s.word()), ["on", "off", "waits"]);
    }

    /// #1020: WHEN a Customise run writes or changes a mod THEN it does not run until
    /// the user turns it on in the Customise drawer, and after that it counts as the user's own.
    #[gpui::test]
    fn a_mod_customise_wrote_waits_for_the_drawers_yes(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        cx.update(customise_started);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None));
        assert!(cx.update(|cx| cards(cx)).is_empty(), "its yes is in the drawer, not a card");
        let waiting = cx.update(|cx| waiting_in_drawer(cx));
        assert!(cx.update(|cx| list(cx))[0].in_drawer, "Settings sends it to the card");
        assert_eq!(waiting.len(), 1);
        let (id, name, hash) = waiting[0].clone();
        assert_eq!((id.as_str(), name.as_str()), ("clock", "Clock"));
        // A yes for other code gives nothing.
        assert!(cx.update(|cx| turn_on_customised(cx, "clock", "other")).is_err());
        cx.update(|cx| turn_on_customised(cx, "clock", &hash)).unwrap();
        assert_eq!(running(cx, "clock"), Some(Rights::All));
        assert_eq!(shown(&said, "clock"), "tick");
        assert_eq!(cx.update(|cx| origin(cx, "clock")), Origin::Own);
        assert!(cx.update(|cx| waiting_in_drawer(cx)).is_empty());
        // Changed again while the run lives: it waits again.
        fs::write(dir.join("clock").join("main.js"), "manifold.show('tock');").unwrap();
        look_now(cx);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None));
        // No keeps it off.
        cx.update(|cx| refuse(cx, "clock"));
        assert_eq!(state(cx, "clock"), State::Off);
        assert!(cx.update(|cx| waiting_in_drawer(cx)).is_empty());
    }

    /// What the Customise run of the tests below writes into mod `clock`.
    const TOCK: &str = "manifold.show('tock tock');";

    /// A Customise run that still works changes mod `clock` in the mods folder `dir`: it waits in
    /// the drawer.
    fn customise_changes_clock(cx: &mut gpui::TestAppContext, dir: &Path) {
        cx.update(customise_started);
        write_mod(dir, "clock", CLOCK.0, TOCK);
        look_now(cx);
        assert_eq!(in_drawer(cx), ["clock"]);
        assert_eq!(running(cx, "clock"), None);
    }

    /// Mod `clock`'s `main.js` in the mods folder `dir`.
    fn clock_main(dir: &Path) -> String {
        fs::read_to_string(dir.join("clock").join("main.js")).unwrap()
    }

    /// #1162: WHEN Customise changed a mod that was there before and the user presses
    /// No on its card THEN the mod as it was before is back at once, on or off as it was, and
    /// runs without a question. WHEN the user pressed No on a changed mod THEN Customise's version
    /// does not run and its card does not come again, and its History brings it back.
    #[gpui::test]
    fn no_puts_the_users_own_mod_back_as_it_was(cx: &mut gpui::TestAppContext) {
        for off in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let _said = app_saving(cx, tmp.path());
            let dir = tmp.path().join(FOLDER);
            write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
            look_now(cx);
            if off {
                // Off before the change: switched on to see it, it waits in the drawer.
                cx.update(|cx| switch(cx, "clock", false)).unwrap();
                cx.update(customise_started);
                write_mod(&dir, "clock", CLOCK.0, TOCK);
                look_now(cx);
                assert!(in_drawer(cx).is_empty(), "an off mod waits");
                cx.update(|cx| switch(cx, "clock", true)).unwrap();
                assert_eq!(in_drawer(cx), ["clock"]);
            } else {
                assert_eq!(running(cx, "clock"), Some(Rights::All));
                customise_changes_clock(cx, &dir);
            }
            cx.update(|cx| refuse_customised(cx, "clock")).unwrap();
            assert_eq!(clock_main(&dir), CLOCK.1);
            let was = if off { (State::Off, None) } else { (State::On, Some(Rights::All)) };
            assert_eq!((state(cx, "clock"), running(cx, "clock")), was, "off: {off}");
            assert_eq!(cx.update(|cx| origin(cx, "clock")), Origin::Own);
            assert!(in_drawer(cx).is_empty() && cx.update(|cx| cards(cx)).is_empty());
            // On disk too: no mark, no version to put back any more.
            let saved = crate::config::load_isolated(tmp.path()).config["settings"].clone();
            assert_eq!(saved[FROM_SETTING].get("clock"), None);
            let entry = if off { json!({ "off": true }) } else { Value::Null };
            assert_eq!(saved[SETTING].get("clock").cloned().unwrap_or_default(), entry);
            // Customise's version is kept in the history: its History brings it back.
            let root = crate::theme_history::root(&dir).unwrap();
            let kept = crate::mod_history::versions(&dir, "clock").into_iter().find_map(|e| {
                let text = crate::theme_history::text(&root, "clock", e).ok()?;
                crate::shipped::text_files(&text).filter(|files| files["main.js"] == TOCK)
            });
            assert!(kept.is_some(), "Customise's version is not in the history");
        }
    }

    /// #1162: WHEN Customise changed a shipped mod and the user presses No THEN the
    /// original is back at once and runs, and Customise's version is set aside as `<id>-edited`,
    /// off and out of the drawer, also at the next start.
    #[gpui::test]
    fn no_puts_a_shipped_mod_back_and_sets_customises_aside(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = started(cx, tmp.path());
        let runs = (State::On, Some(Rights::All));
        assert_eq!((state(cx, SHIPPED), running(cx, SHIPPED)), runs);
        cx.update(customise_started);
        edit_shipped(cx, tmp.path());
        assert_eq!(in_drawer(cx), [SHIPPED]);
        cx.update(|cx| refuse_customised(cx, SHIPPED)).unwrap();
        assert_eq!((state(cx, SHIPPED), running(cx, SHIPPED)), runs, "the original waits");
        assert_eq!(cx.update(|cx| origin(cx, SHIPPED)), Origin::Own);
        let dir = tmp.path().join(FOLDER);
        let aside = fs::read_to_string(dir.join(ASIDE).join("main.js")).unwrap();
        assert_eq!(aside, "manifold.show('edited');");
        look_now(cx);
        assert_eq!((state(cx, ASIDE), running(cx, ASIDE)), (State::Off, None));
        assert_eq!(cx.update(|cx| origin(cx, ASIDE)), Origin::Customise);
        assert!(in_drawer(cx).is_empty() && cx.update(|cx| cards(cx)).is_empty());
        let (lines, _said) = started(cx, tmp.path());
        assert!(lines.is_empty(), "{lines:?}");
        assert_eq!((state(cx, SHIPPED), running(cx, SHIPPED)), runs);
        assert_eq!((state(cx, ASIDE), running(cx, ASIDE)), (State::Off, None));
        assert!(in_drawer(cx).is_empty());
    }

    /// #1162: WHEN Customise made a new mod and the user presses No THEN it stays
    /// off, as today.
    #[gpui::test]
    fn no_on_a_mod_customise_made_leaves_it_off(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app_saving(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        customise_changes_clock(cx, &dir);
        assert_eq!(cx.update(|cx| refuse_customised(cx, "clock")), Ok(()));
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::Off, None));
        assert_eq!(clock_main(&dir), TOCK);
        assert_eq!(cx.update(|cx| origin(cx, "clock")), Origin::Customise);
        assert!(in_drawer(cx).is_empty());
    }

    /// #1162: WHEN the version from before cannot be put back (no history entry, a
    /// write or the settings' save fails) THEN the mod stays off, as today, and one short line
    /// says why. After a restart the version comes out of the history, as the mod's sealed entry
    /// names it.
    #[gpui::test]
    fn a_mod_that_cannot_be_put_back_stays_off_with_the_line_why(cx: &mut gpui::TestAppContext) {
        let off = (State::Off, None);
        // As the watch keeps every good version of `clock` at `at`.
        let remember = |dir: &Path, at: u64| {
            let files = folder::read_mod(&dir.join("clock")).unwrap();
            let read = [("clock".to_owned(), crate::shipped::files_text(&files))];
            crate::mod_history::remember(dir, &read, &[], at);
        };
        // The next start: what this run knew is gone, the device's key is not.
        for kept in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let _said = app_saving(cx, tmp.path());
            let dir = tmp.path().join(FOLDER);
            write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
            look_now(cx);
            let now = manifold_core::clock::epoch_now_ms();
            if kept {
                remember(dir.as_path(), now);
            }
            customise_changes_clock(cx, &dir);
            // Customise's version is the newest entry: the No passes over it.
            remember(dir.as_path(), now + 2 * manifold_core::theme_history::BURST_MS);
            let key = cx.update(|cx| cx.global::<crate::config::TestKeystore>().0.clone());
            let _said = app_saving(cx, tmp.path());
            cx.update(|cx| cx.set_global(crate::config::TestKeystore(key)));
            look_now(cx);
            assert_eq!(in_drawer(cx), ["clock"]);
            let no = cx.update(|cx| refuse_customised(cx, "clock"));
            if kept {
                assert_eq!(no, Ok(()));
                assert_eq!(clock_main(&dir), CLOCK.1);
                assert_eq!(running(cx, "clock"), Some(Rights::All));
            } else {
                assert_eq!(no, Err(format!("Clock is off: {NO_EARLIER}")));
                assert_eq!(clock_main(&dir), TOCK);
                assert_eq!((state(cx, "clock"), running(cx, "clock")), off);
            }
        }
        // The mods folder cannot be written: the history beside it is a file.
        let tmp = tempfile::tempdir().unwrap();
        let _said = app_saving(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        customise_changes_clock(cx, &dir);
        fs::write(tmp.path().join("history"), "").unwrap();
        let no = cx.update(|cx| refuse_customised(cx, "clock"));
        assert_eq!(no, Err(format!("Clock is off: {NOT_WRITTEN}")));
        assert_eq!(clock_main(&dir), TOCK);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), off);
        assert!(in_drawer(cx).is_empty());
        // The settings do not save: the files are back, but its mark stays, and so does its off.
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        customise_changes_clock(cx, &dir);
        let no = cx.update(|cx| refuse_customised(cx, "clock"));
        assert_eq!(no, Err(format!("Clock is off: {NOT_SAVED_BACK}")));
        assert_eq!(cx.update(|cx| origin(cx, "clock")), Origin::Customise);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), off);
        look_now(cx);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), off);
    }

    /// #1162: WHEN the user pressed No THEN no code runs that did not run as the
    /// user's own before: a synced mod not confirmed here waits for its confirm again, one from
    /// the gallery is never put back, and what the agent writes after the No waits in the drawer.
    #[gpui::test]
    fn no_runs_no_code_that_did_not_run_before(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app_saving(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        came_from(cx, "clock", "sync");
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None));
        customise_changes_clock(cx, &dir);
        cx.update(|cx| refuse_customised(cx, "clock")).unwrap();
        assert_eq!(clock_main(&dir), CLOCK.1);
        assert_eq!(cx.update(|cx| origin(cx, "clock")), Origin::Sync);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None));
        assert_eq!(cx.update(|cx| cards(cx))[0].origin, Origin::Sync);
        // A gallery's mod stays the gallery's: nothing is put back as the user's own.
        let tmp = tempfile::tempdir().unwrap();
        let _said = app_saving(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        came_from(cx, "clock", "gallery");
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        cx.update(customise_started);
        write_mod(&dir, "clock", CLOCK.0, TOCK);
        look_now(cx);
        assert!(cx.update(|cx| refuse_customised(cx, "clock")).is_err());
        assert_eq!(cx.update(|cx| origin(cx, "clock")), Origin::Gallery);
        assert_eq!((clock_main(&dir).as_str(), running(cx, "clock")), (TOCK, None));
        // The user's own: what the agent writes after the No is Customise's again.
        let tmp = tempfile::tempdir().unwrap();
        let _said = app_saving(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        customise_changes_clock(cx, &dir);
        cx.update(|cx| refuse_customised(cx, "clock")).unwrap();
        assert_eq!(running(cx, "clock"), Some(Rights::All));
        write_mod(&dir, "clock", CLOCK.0, "manifold.show('later on');");
        look_now(cx);
        assert_eq!(in_drawer(cx), ["clock"]);
        assert_eq!(running(cx, "clock"), None);
        // Its No puts the same version back again.
        cx.update(|cx| refuse_customised(cx, "clock")).unwrap();
        assert_eq!((clock_main(&dir).as_str(), running(cx, "clock")), (CLOCK.1, Some(Rights::All)));
    }

    /// #1162 review: the mark goes only once the disk holds exactly the version from before: one
    /// that reads back as other code stays Customise's and off.
    #[gpui::test]
    fn a_version_that_reads_back_as_other_code_is_not_put_back(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app_saving(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        customise_changes_clock(cx, &dir);
        cx.update(|cx| {
            cx.update_global::<Mods, _>(|mods, _| {
                let files = mods.befores["clock"].1.clone();
                let was = Before::Was { hash: "00".into(), from: Origin::Own, off: false };
                mods.befores.insert("clock".into(), (was, files));
            })
        });
        let no = cx.update(|cx| refuse_customised(cx, "clock"));
        assert_eq!(no, Err(format!("Clock is off: {CHANGED_MEANWHILE}")));
        assert_eq!(cx.update(|cx| origin(cx, "clock")), Origin::Customise);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::Off, None));
    }

    /// #1162 review: a No while Customise's record is on disk leaves the record naming the
    /// version put back: a start after a crash runs it as the user's own, and what the agent wrote
    /// after the No still waits in the drawer.
    #[gpui::test]
    fn a_crash_after_the_no_keeps_the_version_put_back(cx: &mut gpui::TestAppContext) {
        for later in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let _said = started(cx, tmp.path());
            let dir = tmp.path().join(FOLDER);
            write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
            look_now(cx);
            // An answer begins: its record first.
            cx.update(customise_record).unwrap();
            customise_changes_clock(cx, &dir);
            cx.update(|cx| refuse_customised(cx, "clock")).unwrap();
            assert_eq!(running(cx, "clock"), Some(Rights::All));
            if later {
                write_mod(&dir, "clock", CLOCK.0, "manifold.show('later on');");
            }
            // The app ends while the answer works: the next start reads the record.
            assert!(tmp.path().join(RECORD).exists());
            let _said = started(cx, tmp.path());
            let (from, runs) = (cx.update(|cx| origin(cx, "clock")), running(cx, "clock"));
            if later {
                assert_eq!((from, runs), (Origin::Customise, None));
                assert_eq!(in_drawer(cx), ["clock"]);
            } else {
                assert_eq!((from, runs), (Origin::Own, Some(Rights::All)), "marked again");
                assert!(in_drawer(cx).is_empty());
            }
        }
    }

    /// #1162: a look that began before the No compared the mod with what the No replaced: nothing
    /// of that mod is taken from it, so the version put back runs on and waits in no drawer.
    #[gpui::test]
    fn a_look_from_before_the_no_takes_nothing_of_that_mod(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app_saving(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        customise_changes_clock(cx, &dir);
        let (began, last, others, places, now) = cx.update(|cx| {
            let mods = cx.global::<Mods>();
            let (last, others) = (mods.stamps.clone(), mods.others.clone());
            (Instant::now(), last, others, mods.places.clone(), Running::now(cx))
        });
        cx.update(|cx| refuse_customised(cx, "clock")).unwrap();
        let next = look(&dir, &last, &others, &places, &now);
        cx.update(|cx| took(next, began, cx));
        assert_eq!(running(cx, "clock"), Some(Rights::All), "the version put back was marked");
        assert!(in_drawer(cx).is_empty());
        look_now(cx);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::On, Some(Rights::All)));
    }

    /// #1162: what a mod was before Customise changed it goes with its folder: a mod of that id
    /// made later was not there before, so its No puts nothing back.
    #[gpui::test]
    fn a_mod_made_again_is_not_put_back_as_the_one_before(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app_saving(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        customise_changes_clock(cx, &dir);
        cx.update(customise_ended);
        cx.update(test_grace_over);
        fs::remove_dir_all(dir.join("clock")).unwrap();
        look_now(cx);
        let saved = crate::config::load_isolated(tmp.path()).config["settings"].clone();
        assert_eq!(saved[SETTING].get("clock"), None, "what it was stays");
        customise_changes_clock(cx, &dir);
        assert!(cx.update(|cx| refuse_customised(cx, "clock")).is_err());
        assert_eq!((clock_main(&dir).as_str(), running(cx, "clock")), (TOCK, None));
    }

    /// #1020: Turn on is for the code the row shows: newer code no look has read yet, even of the
    /// same size and time, does not run, and the drawer shows it then.
    #[gpui::test]
    fn turn_on_refuses_code_only_the_disk_has(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        came_from(cx, "clock", "customise");
        write_mod(&dir, "clock", CLOCK.0, "manifold.show('tick');");
        look_now(cx);
        let shown = cx.update(|cx| waiting_in_drawer(cx)).remove(0).2;
        let main = dir.join("clock").join("main.js");
        let time = fs::metadata(&main).unwrap().modified().unwrap();
        fs::write(&main, "manifold.show('tock');").unwrap();
        fs::File::options().write(true).open(&main).unwrap().set_modified(time).unwrap();
        assert!(cx.update(|cx| turn_on_customised(cx, "clock", &shown)).is_err());
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None));
        assert_eq!(cx.update(|cx| origin(cx, "clock")), Origin::Customise, "its mark went");
        look_now(cx);
        let now = cx.update(|cx| waiting_in_drawer(cx)).remove(0).2;
        assert_ne!(now, shown, "the drawer still shows the old version");
        cx.update(|cx| turn_on_customised(cx, "clock", &now)).unwrap();
        assert_eq!(running(cx, "clock"), Some(Rights::All));
    }

    /// #1020: a Customise mark that cannot be saved is said once, and the mod waits all the same.
    #[gpui::test]
    fn a_mark_that_is_not_saved_is_said_and_the_mod_waits(cx: &mut gpui::TestAppContext) {
        for saves in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let _said = if saves { app_saving(cx, tmp.path()) } else { app(cx, tmp.path()) };
            let dir = tmp.path().join(FOLDER);
            cx.update(customise_started);
            write_mod(&dir, "clock", CLOCK.0, CLOCK.1);
            look_now(cx);
            assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None));
            assert_eq!(cx.update(|cx| waiting_in_drawer(cx)).len(), 1);
            let said = cx.update(take_toasts);
            assert_eq!(said, if saves { vec![] } else { vec![MARK_NOT_SAVED.to_owned()] });
        }
    }

    /// #1020: what no look knows by exactly that name is not copied: nothing marked it yet.
    #[gpui::test]
    fn only_a_mod_the_look_knows_is_copied(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app_saving(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        write_mod(&dir, "Upper", CLOCK.0, CLOCK.1);
        look_now(cx);
        write_mod(&dir, "fresh", CLOCK.0, CLOCK.1);
        for id in ["upper", "Upper", "fresh"] {
            assert!(copy(cx, &dir, id).is_err(), "{id} was copied");
        }
        look_now(cx);
        assert_eq!(copy(cx, &dir, "fresh").as_deref(), Ok("fresh-copy"));
    }

    /// #1026 review, F3: a synced mod Customise changes waits for Turn on: its yes on this
    /// device was for any version, so it would run the change at once.
    #[gpui::test]
    fn a_synced_mod_customise_changes_waits_in_the_drawer(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        cx.update(|cx| crate::config::set_setting(cx, FROM_SETTING, json!({"clock": "sync"})));
        cx.update(customise_started);
        write_mod(&tmp.path().join(FOLDER), "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert_eq!(cx.update(|cx| origin(cx, "clock")), Origin::Customise);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None));
        assert_eq!(cx.update(|cx| waiting_in_drawer(cx)).len(), 1);
    }

    /// #1026 (review): a gallery mod that lands while a Customise run answers stays the
    /// gallery's: its notice shows, and nothing of it waits in the drawer.
    #[gpui::test]
    fn a_gallery_mod_stays_the_gallerys_while_customise_answers(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        cx.update(|cx| crate::config::set_setting(cx, FROM_SETTING, json!({"clock": "gallery"})));
        cx.update(customise_started);
        write_mod(&tmp.path().join(FOLDER), "clock", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert_eq!(cx.update(|cx| origin(cx, "clock")), Origin::Gallery);
        assert_eq!((state(cx, "clock"), running(cx, "clock")), (State::New, None));
        assert!(cx.update(|cx| waiting_in_drawer(cx)).is_empty(), "it went to the drawer");
        assert_eq!(cx.update(|cx| cards(cx))[0].origin, Origin::Gallery);
    }

    /// #1020: a look that may have read the run's last writes marks them too; one that began
    /// after the run ended marks nothing.
    #[gpui::test]
    fn only_looks_from_before_the_runs_end_mark(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let _said = app(cx, tmp.path());
        let dir = tmp.path().join(FOLDER);
        cx.update(customise_started);
        cx.update(customise_ended);
        // Ended within its grace: still marked.
        write_mod(&dir, "late", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert_eq!(cx.update(|cx| origin(cx, "late")), Origin::Customise);
        // Long after the end: the user's own.
        cx.update(|cx| {
            cx.update_global::<Mods, _>(|m, _| {
                m.customise_ended = Some(Instant::now() - Duration::from_secs(5));
            })
        });
        write_mod(&dir, "mine", CLOCK.0, CLOCK.1);
        look_now(cx);
        assert_eq!(cx.update(|cx| origin(cx, "mine")), Origin::Own);
        assert_eq!(running(cx, "mine"), Some(Rights::All));
    }

    /// #1020: only no entry in `settings.modsFrom` is the user's own: an entry of any other kind
    /// is someone else's.
    #[test]
    fn a_from_entry_that_is_no_word_counts_as_a_link() {
        assert_eq!(origin_of(None), Origin::Own);
        for odd in [json!(null), json!(1), json!(true), json!({}), json!([]), json!("")] {
            assert_eq!(origin_of(Some(&odd)), Origin::Link, "{odd}");
        }
        assert_eq!(origin_of(Some(&json!("customise"))), Origin::Customise);
        assert_eq!(origin_of(Some(&json!("gallery"))), Origin::Gallery);
    }
}
