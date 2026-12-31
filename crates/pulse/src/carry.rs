//! A conversation taken along to another account. Each account of Claude Code and Codex has a
//! folder of its own, and the agent finds a conversation only by the files in the one it runs with:
//! so those files are copied from the one account's folder into the other's, where the agent goes on
//! with them. OpenCode has one store for all of its accounts, so nothing is copied.
//!
//! What is copied is a fixed list ([`Move::pieces`]), never "all but": no login, no setting, no
//! memory note, no plugin and no permission rule ever goes from one account to another. The one
//! thing beside the files is the answer the user gave to "Do you trust this folder?", for the
//! conversation's own folder ([`trust_claude`], [`codex::repeat_trust`]).
//!
//! The files belong to the agents. They are read as bytes and moved as they are: a conversation is
//! never merged or edited, and one that lies there already is never lost ([`put_log`]). An id comes
//! off a pty: folders are listed and names compared, no path is built from it.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Map, Value, json};
use trunkr_config::atomic::{copy_atomic, is_transient, write_atomic};
use trunkr_config::format::to_pretty;
use trunkr_core::home;
use trunkr_git::agent_folder::checkout_of;

use crate::accounts::{SystemHomes, agent_of, read_json};
use crate::agent_session::{Thread, profile_root};
use crate::codex;
use crate::hooks::read_object;
use crate::memory::{extract_cwd, mangle_project_dir};
use crate::plugins_copy::same_path;
use crate::{Agent, is_session_id};

pub mod folder;

/// Where Claude Code keeps its conversations, in a folder for each it was started in.
const PROJECTS: &str = "projects";
/// Far above any conversation; what is larger stays where it is.
const MOST_FILES: usize = 20_000;
const MOST_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Subagents' conversations that go along with a Codex one.
const MOST_CHILDREN: usize = 200;
/// How much of a transcript is searched for the folder it began in.
const HEAD: u64 = 256 * 1024;
/// How long files that another program holds are tried again, in all: the agent that ends lets go
/// of them only once it is gone.
const PATIENCE: Duration = Duration::from_secs(2);
/// An agent that ends writes its last rows: its file is whole once it has not grown for [`QUIET`],
/// waited for at most [`QUIET_MOST`].
const QUIET: Duration = Duration::from_millis(300);
const QUIET_MOST: Duration = Duration::from_secs(3);
/// How long Claude Code's lock on its `.claude.json` is waited for.
const LOCK: Duration = Duration::from_secs(1);
/// How old one is that nobody will take off any more: it is held while a small file is written, and an
/// agent that was ended just then leaves it. Claude Code itself waits longer before it says so.
const LEFT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(50);

/// Why a conversation cannot go along, as the user reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    NotFound,
    FolderGone,
    TooLarge,
    /// The system's own words.
    Copy(String),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refused::NotFound => "The conversation was not found",
            Refused::FolderGone => "The conversation's folder is gone",
            Refused::TooLarge => "The conversation is too large to move",
            Refused::Copy(why) => return write!(f, "Copying the conversation failed: {why}"),
        })
    }
}

impl From<io::Error> for Refused {
    fn from(e: io::Error) -> Refused {
        Refused::Copy(e.to_string())
    }
}

/// An account's folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    pub folder: PathBuf,
    /// Claude Code's `.claude.json` for it, where the folders the user trusts are.
    pub claude_config: PathBuf,
}

impl Side {
    /// The one `account` (its entry in the config; `None`, and one of another agent's: System)
    /// keeps `agent`'s conversations in. `None` for an entry whose id is no folder's name.
    pub fn of(
        agent: Agent,
        account: Option<&Value>,
        trunkr_home: &Path,
        system: &SystemHomes,
    ) -> Option<Side> {
        let account = account.filter(|account| agent_of(account) == agent.name());
        let folder = match agent {
            Agent::Claude => profile_root(account, trunkr_home, &system.claude)?,
            Agent::Codex => codex::home_of(account, trunkr_home, &system.codex)?,
            Agent::OpenCode | Agent::Program => system.opencode.clone(),
        };
        let claude_config = match folder == system.claude {
            true => system.claude_config.clone(),
            false => folder.join(".claude.json"),
        };
        Some(Side { folder, claude_config })
    }
}

/// A conversation on its way from one account to another.
#[derive(Clone, Debug)]
pub struct Move {
    thread: Thread,
    from: Side,
    to: Side,
    /// The folder the agent has to start in to go on with it; `None`: any.
    pub folder: Option<PathBuf>,
    /// The folder of Claude Code's projects it goes to, where that is not the one it lies in.
    into: Option<String>,
}

/// A file that goes along.
#[derive(Debug, PartialEq, Eq)]
struct Piece {
    /// Below the account's folder, the same in both.
    at: PathBuf,
    /// The conversation itself, which only ever grows ([`put_log`]).
    log: bool,
}

#[derive(Default)]
struct Pieces {
    all: Vec<Piece>,
    bytes: u64,
}

impl Pieces {
    fn add(&mut self, at: PathBuf, size: u64, log: bool) -> Result<(), Refused> {
        self.bytes = self.bytes.saturating_add(size);
        if self.all.len() == MOST_FILES || self.bytes > MOST_BYTES {
            return Err(Refused::TooLarge);
        }
        self.all.push(Piece { at, log });
        Ok(())
    }

    /// The plain files below `at` of `root`; a link is left out, never followed.
    fn add_tree(&mut self, root: &Path, at: &Path) -> Result<(), Refused> {
        for (name, meta) in entries(&root.join(at)) {
            if meta.is_dir() {
                self.add_tree(root, &at.join(name))?;
            } else if meta.is_file() {
                self.add(at.join(name), meta.len(), false)?;
            }
        }
        Ok(())
    }
}

/// What is in `dir`, each entry as itself and not what a link points at; nothing for a folder that
/// is not there.
fn entries(dir: &Path) -> impl Iterator<Item = (OsString, fs::Metadata)> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries.filter_map(|entry| Some((entry.file_name(), entry.metadata().ok()?)))
}

impl Move {
    /// What it takes to go on with `thread` of the account folder `from` in `to`. Only reads.
    /// `folders` are where the pane's agent may have begun: the folder its shell started in, the
    /// one it says it works in. Touches the disk: never on the UI's thread.
    pub fn plan(
        thread: &Thread,
        from: Side,
        to: Side,
        folders: &[PathBuf],
    ) -> Result<Move, Refused> {
        let mut it = Move { thread: thread.clone(), from, to, folder: None, into: None };
        let pieces = it.pieces()?;
        let mut logs = pieces.iter().filter(|p| p.log).map(|p| it.from.folder.join(&p.at));
        for log in logs.clone() {
            File::open(log)?;
        }
        it.folder = match thread.agent {
            Agent::Claude => {
                let log = logs.next().ok_or(Refused::NotFound)?;
                Some(claude_folder(&log, folders)?)
            }
            Agent::Codex => {
                logs.find_map(|log| codex::folder_of(&log)).filter(|folder| folder.is_dir())
            }
            Agent::OpenCode | Agent::Program => None,
        };
        Ok(it)
    }

    /// What it takes for `thread` of the account folder `side` to go on in `folder`, as the one it was
    /// in is gone: Claude Code finds a conversation by the folder it is asked in, so its files lie for
    /// that one too then. The others find theirs anywhere.
    pub fn into_folder(thread: &Thread, side: Side, folder: &Path) -> Move {
        let into = mangle_project_dir(&folder.to_string_lossy());
        Move {
            thread: thread.clone(),
            from: side.clone(),
            to: side,
            folder: Some(folder.to_path_buf()),
            into: (thread.agent == Agent::Claude).then_some(into),
        }
    }

    /// Where a file that is `at` below the one folder goes below the other.
    fn place_of(&self, at: &Path) -> PathBuf {
        let mut parts = at.components();
        match &self.into {
            Some(into) if parts.next().is_some_and(|part| part.as_os_str() == PROJECTS) => {
                parts.next();
                Path::new(PROJECTS).join(into).join(parts.as_path())
            }
            _ => at.to_path_buf(),
        }
    }

    pub fn thread(&self) -> &Thread {
        &self.thread
    }

    /// Whether both accounts keep it in one place: System and an API key of Claude Code's, all of
    /// OpenCode's.
    fn stays(&self) -> bool {
        self.into.is_none() && same_path(&self.from.folder, &self.to.folder)
    }

    /// The files that go along, the conversation's own first and its newest part before the others.
    fn pieces(&self) -> Result<Vec<Piece>, Refused> {
        let (root, sid) = (&self.from.folder, self.thread.id.as_str());
        if !is_session_id(sid) {
            return Err(Refused::NotFound);
        }
        let mut found = Pieces::default();
        match self.thread.agent {
            Agent::Claude => claude_pieces(root, sid, &mut found)?,
            Agent::Codex => codex_pieces(root, sid, &mut found)?,
            Agent::OpenCode | Agent::Program => return Ok(Vec::new()),
        }
        if found.all.is_empty() {
            return Err(Refused::NotFound);
        }
        Ok(found.all)
    }

    /// Waits until the agent that just ended has written its last rows. Blocks.
    pub fn settle(&self) {
        let logs = self.pieces().unwrap_or_default().into_iter().filter(|p| p.log);
        let logs: Vec<PathBuf> = logs.map(|p| self.from.folder.join(p.at)).collect();
        let size =
            || logs.iter().filter_map(|log| Some(fs::metadata(log).ok()?.len())).sum::<u64>();
        let start = Instant::now();
        let (mut last, mut since) = (size(), start);
        while since.elapsed() < QUIET && start.elapsed() < QUIET_MOST {
            std::thread::sleep(POLL);
            let now = size();
            if now != last {
                (last, since) = (now, Instant::now());
            }
        }
    }

    /// The files are in the other account's folder. The old ones stay as they are. Blocks.
    pub fn copy(&self) -> Result<(), Refused> {
        if self.stays() {
            return Ok(());
        }
        let mut patience = PATIENCE;
        // Listed anew: the agent wrote on until it ended.
        for Piece { at, log } in self.pieces()? {
            let (from, to) = (self.from.folder.join(&at), self.to.folder.join(self.place_of(&at)));
            if from == to {
                continue;
            }
            if log {
                let put = patient(&mut patience, || put_log(&from, &to))?;
                if put && self.thread.agent == Agent::Codex {
                    // Codex takes one of the two, and the other is older now.
                    let twin = twin(&to);
                    if twin.is_file() {
                        patient(&mut patience, || fs::rename(&twin, replaced(&twin)))?;
                    }
                }
            } else {
                patient(&mut patience, || put_newer(&from, &to))?;
            }
        }
        let folder = self.folder.as_deref().filter(|_| self.from != self.to);
        if let Some(folder) = folder.and_then(Path::to_str) {
            let (from, to, asked) = (&self.from, &self.to, asked_for(folder));
            let repeated = match self.thread.agent {
                Agent::Claude => trust_claude(&from.claude_config, &to.claude_config, asked),
                _ => codex::repeat_trust(&from.folder, &to.folder, asked),
            };
            // The agent asks then, and the pane shows it.
            if let Err(e) = repeated {
                log::warn!("a folder's trust was not repeated for another account: {e}");
            }
        }
        Ok(())
    }
}

/// Claude Code's files of conversation `sid`: the transcript, its subagents' and the large results
/// beside it, the file versions it can go back to, and its to-do and task lists.
fn claude_pieces(root: &Path, sid: &str, found: &mut Pieces) -> Result<(), Refused> {
    let (projects, log) = (Path::new(PROJECTS), format!("{sid}.jsonl"));
    // In one project's folder; of several the one written last.
    let mut newest: Option<(SystemTime, OsString, u64)> = None;
    for (project, meta) in entries(&root.join(projects)) {
        if !meta.is_dir() {
            continue;
        }
        let transcript = entries(&root.join(projects).join(&project))
            .find(|(name, meta)| *name == *log && meta.is_file());
        let Some((_, meta)) = transcript else { continue };
        let written = meta.modified()?;
        if newest.as_ref().is_none_or(|(at, ..)| written > *at) {
            newest = Some((written, project, meta.len()));
        }
    }
    let Some((_, project, size)) = newest else { return Ok(()) };
    let project = projects.join(project);
    found.add(project.join(&log), size, true)?;
    for folder in [&project, Path::new("file-history"), Path::new("tasks")] {
        let own = entries(&root.join(folder)).any(|(name, meta)| *name == *sid && meta.is_dir());
        if own {
            found.add_tree(root, &folder.join(sid))?;
        }
    }
    for (name, meta) in entries(&root.join("todos")) {
        let own = name.to_str().is_some_and(|n| n.starts_with(sid) && n.ends_with(".json"));
        if own && meta.is_file() {
            found.add(Path::new("todos").join(name), meta.len(), false)?;
        }
    }
    Ok(())
}

/// The folder conversation `log` began in, which Claude Code names the log's own folder after: the
/// first of `folders` and the one its rows name that is still there and has that name.
fn claude_folder(log: &Path, folders: &[PathBuf]) -> Result<PathBuf, Refused> {
    let mut head = Vec::new();
    File::open(log)?.take(HEAD).read_to_end(&mut head)?;
    let began = extract_cwd(&String::from_utf8_lossy(&head)).map(PathBuf::from);
    let project = log.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy();
    let named = |folder: &&PathBuf| {
        let name = mangle_project_dir(&folder.to_string_lossy());
        let same =
            if cfg!(windows) { name.eq_ignore_ascii_case(&project) } else { name == project };
        same && folder.is_dir()
    };
    folders.iter().chain(&began).find(named).cloned().ok_or(Refused::FolderGone)
}

/// Codex's files of conversation `id`, and of the subagents it and they started. One that Codex has
/// pressed tells no parent and stays.
fn codex_pieces(root: &Path, id: &str, found: &mut Pieces) -> Result<(), Refused> {
    let mut all: Vec<(PathBuf, String)> = Vec::new();
    let _ = codex::rollouts(&root.join(codex::SESSIONS), codex::DATE_FOLDERS, &mut |file, of| {
        all.push((file.to_path_buf(), of.to_owned()));
        // It began here: every subagent of it came later.
        ControlFlow::Continue(())
    });
    let mut add = |file: &Path| {
        let at = file.strip_prefix(root).map_err(|_| Refused::NotFound)?;
        found.add(at.to_path_buf(), fs::metadata(file)?.len(), true)
    };
    let Some(first) = all.iter().rposition(|(_, of)| of == id) else { return Ok(()) };
    for (file, _) in all.iter().filter(|(_, of)| of == id) {
        add(file)?;
    }
    let mut family = HashSet::from([id.to_owned()]);
    // Oldest first: a subagent is always newer than the one that started it.
    for (file, of) in all[..first].iter().rev() {
        if of == id {
            continue;
        }
        if !family.contains(of) {
            let meta = codex::first_row(file).map(|mut row| row["payload"].take());
            let parent = meta.as_ref().and_then(|meta| {
                let spawned = meta.pointer("/source/subagent/thread_spawn/parent_thread_id");
                meta.get("parent_thread_id").or(spawned)?.as_str()
            });
            if !parent.is_some_and(|parent| family.contains(parent)) {
                continue;
            }
            if family.len() > MOST_CHILDREN {
                break;
            }
            family.insert(of.clone());
        }
        add(file)?;
    }
    Ok(())
}

/// The other form of a Codex file: pressed, or plain.
fn twin(file: &Path) -> PathBuf {
    match file.extension().is_some_and(|ext| ext == "zst") {
        true => file.with_extension(""),
        false => with_end(file, ".zst"),
    }
}

/// Where a conversation goes that has to make room: beside it, under a name no agent reads. One,
/// the last.
fn replaced(file: &Path) -> PathBuf {
    with_end(file, ".replaced")
}

fn with_end(file: &Path, end: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(end);
    name.into()
}

/// `run`, again while another program holds a file, as long as there is `patience` left.
fn patient<T>(patience: &mut Duration, run: impl Fn() -> io::Result<T>) -> io::Result<T> {
    loop {
        match run() {
            Err(e) if is_transient(&e) && !patience.is_zero() => {
                std::thread::sleep(POLL);
                *patience = patience.saturating_sub(POLL);
            }
            done => return done,
        }
    }
}

/// The conversation `from` is at `to`, and whether it was written there. One that is there and goes
/// on from it stays, one it goes on from is replaced, and any other one makes room first
/// ([`replaced`]).
fn put_log(from: &Path, to: &Path) -> io::Result<bool> {
    let there = match fs::symlink_metadata(to) {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let mut aside = None;
    if let Some(there) = there {
        if !there.is_file() || !begin_alike(from, to)? {
            aside = Some(replaced(to));
        } else if there.len() >= fs::metadata(from)?.len() {
            return Ok(false);
        }
    }
    make_folder(to)?;
    if let Some(aside) = &aside {
        fs::rename(to, aside)?;
    }
    copy_atomic(from, to, true).inspect_err(|_| {
        if let Some(aside) = &aside {
            let _ = fs::rename(aside, to);
        }
    })?;
    Ok(true)
}

/// The file `from` is at `to`, unless what is there is as new. One that went away since it was
/// listed is no loss.
fn put_newer(from: &Path, to: &Path) -> io::Result<()> {
    let written = match fs::metadata(from).and_then(|meta| meta.modified()) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        written => written?,
    };
    if fs::metadata(to).and_then(|meta| meta.modified()).is_ok_and(|there| there >= written) {
        return Ok(());
    }
    make_folder(to)?;
    copy_atomic(from, to, false)
}

fn make_folder(file: &Path) -> io::Result<()> {
    file.parent().map_or(Ok(()), fs::create_dir_all)
}

/// Whether the shorter one of `a` and `b` is the beginning of the other.
fn begin_alike(a: &Path, b: &Path) -> io::Result<bool> {
    let open = |file| Ok::<_, io::Error>(BufReader::with_capacity(64 * 1024, File::open(file)?));
    let (mut a, mut b) = (open(a)?, open(b)?);
    loop {
        let (x, y) = (a.fill_buf()?, b.fill_buf()?);
        let both = x.len().min(y.len());
        if both == 0 {
            return Ok(true);
        }
        if x[..both] != y[..both] {
            return Ok(false);
        }
        a.consume(both);
        b.consume(both);
    }
}

/// What Claude Code notes for a folder whose trust question got a yes.
const TRUSTED: &str = "hasTrustDialogAccepted";

/// Whether an agent that starts in `folder` goes by the user's answer for a folder: this one, one
/// above it, or the repository it is a worktree of.
fn asked_for(folder: &str) -> impl Fn(&str) -> bool {
    let checkout = checkout_of(folder);
    move |of| {
        let same = |dir: &PathBuf| home::same_path(&dir.to_string_lossy(), of, cfg!(windows));
        home::inside(folder, of, cfg!(windows)) || checkout.as_ref().is_some_and(same)
    }
}

/// The user said under one account (`from`, its `.claude.json`) that Claude Code may work in a
/// folder `asked` names: the same is noted for the other (`to`), so the question does not come again
/// and stop the conversation there. Never a yes the user did not give, and never a `.claude.json`
/// that is not there yet. Under Claude Code's own lock, as a pane of that account may be writing the
/// file; with it taken, Claude Code asks.
fn trust_claude(from: &Path, to: &Path, asked: impl Fn(&str) -> bool) -> io::Result<()> {
    let Some(given) = read_json(from) else { return Ok(()) };
    let projects = given.get("projects").and_then(Value::as_object).into_iter().flatten();
    let trusted = projects.filter(|(key, project)| project[TRUSTED] == true && asked(key));
    let trusted: Vec<&String> = trusted.map(|(key, _)| key).collect();
    // A link (into a dotfiles repo) stays a link: the file it points at is written.
    let Ok(file) = fs::canonicalize(to) else { return Ok(()) };
    if trusted.is_empty() || !with_trust(&mut read_object(&file)?, &trusted) {
        return Ok(());
    }
    note_trust(&file, &trusted)
}

/// Whether the user said that Claude Code may work in `folder`, as its `.claude.json` (`config`)
/// has it. Without a terminal it does not ask, so the app has to.
pub fn claude_trusts(config: &Path, folder: &str) -> bool {
    let asked = asked_for(folder);
    let given = read_json(config).unwrap_or_default();
    let mut projects = given.get("projects").and_then(Value::as_object).into_iter().flatten();
    projects.any(|(key, project)| project[TRUSTED] == true && asked(key))
}

/// The user's yes for `folder`, given in the app, where Claude Code keeps it. Before its first start
/// there is no `.claude.json` yet: then one with only that is made, which Claude Code fills up.
pub fn trust_for_claude(config: &Path, folder: &str) -> io::Result<()> {
    let file = match fs::canonicalize(config) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => config.to_path_buf(),
        file => file?,
    };
    // As Claude Code writes them, on Windows too.
    let folder = if cfg!(windows) { folder.replace('\\', "/") } else { folder.to_owned() };
    note_trust(&file, &[&folder])
}

/// Notes `folders` as trusted in `file`.
fn note_trust(file: &Path, folders: &[&String]) -> io::Result<()> {
    change_config(file, |config| _ = with_trust(config, folders))
}

/// Changes `file`, a `.claude.json`, under Claude Code's own lock.
pub(crate) fn change_config(
    file: &Path,
    change: impl FnOnce(&mut Map<String, Value>),
) -> io::Result<()> {
    change_config_within(LOCK, file, change)
}

/// [`change_config`], where the lock is waited for so `long`.
fn change_config_within(
    long: Duration,
    file: &Path,
    change: impl FnOnce(&mut Map<String, Value>),
) -> io::Result<()> {
    let lock = with_end(file, ".lock");
    let is_left = || {
        let made = fs::metadata(&lock).and_then(|lock| lock.modified()).ok()?;
        Some(made.elapsed().ok()? >= LEFT)
    };
    let since = Instant::now();
    while let Err(e) = fs::create_dir(&lock) {
        if is_left() == Some(true) && fs::remove_dir(&lock).is_ok() {
            continue;
        }
        if since.elapsed() >= long {
            return Err(e);
        }
        std::thread::sleep(POLL);
    }
    let written = read_object(file).and_then(|mut config| {
        change(&mut config);
        write_atomic(file, to_pretty(&config).as_bytes())
    });
    let _ = fs::remove_dir(&lock);
    written
}

/// `config` with each of `folders` trusted; whether that changed it.
fn with_trust(config: &mut Map<String, Value>, folders: &[&String]) -> bool {
    let projects = config.entry("projects").or_insert_with(|| json!({}));
    let Some(projects) = projects.as_object_mut() else { return false };
    let mut changed = false;
    for folder in folders {
        let project = projects.entry(folder.as_str()).or_insert_with(|| json!({}));
        let Some(project) = project.as_object_mut() else { continue };
        changed |= project.insert(TRUSTED.into(), true.into()) != Some(Value::Bool(true));
    }
    changed
}

#[cfg(test)]
mod tests;
