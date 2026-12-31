//! Codex accounts. Codex keeps its login, its settings and its conversations in one folder
//! (`CODEX_HOME`, else `~/.codex`). An account's folder owns only the login and the conversations:
//! its settings come from System's folder again before each start ([`prepare_home`]), so every
//! account works with the same model, servers and rules, and the user keeps one `config.toml`.
//!
//! Which conversation the Codex in a pane is in ([`thread_in`]): Codex tells the pane no id, but
//! writes each conversation into a file of its own, `sessions/YYYY/MM/DD/rollout-<time>-<id>.jsonl`,
//! a row as it happens. So the pane's is the one a turn began in when the pane's turn did. How a
//! turn ended stands there too ([`turn_end`]), and with a usage limit, when that resets. What an
//! account has used before that, Codex is asked ([`plan`]).
//!
//! All of these are files others write: read up to a size, parsed, never run.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::ops::{ControlFlow, RangeInclusive};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use serde_json::Value;
use toml_edit::{DocumentMut, Item, Table, TableLike, value};
use trunkr_config::atomic::write_atomic;
use trunkr_config::paths::create_private_dir;
use trunkr_core::home;

use crate::accounts::{account_dir, agent_of};
use crate::handoff::takes_over;
use crate::limits::{self, Hit};
use crate::plugins_copy::same_path;
use crate::usage::date_parse;
use crate::{Agent, is_session_id};

pub mod folder;
pub mod plan;

/// The variable that names Codex's folder.
pub const HOME_VAR: &str = "CODEX_HOME";
/// The login's file in it.
pub const AUTH_FILE: &str = "auth.json";
const CONFIG_FILE: &str = "config.toml";
/// No `config.toml` a user writes comes near it.
const CONFIG_MAX: u64 = 1024 * 1024;

/// The login of an account of its own is one at OpenAI: with another provider nobody asks for it.
pub const OWN_PROVIDER: &str =
    "Codex uses its own provider in config.toml, so a login would not be used";
const UNREADABLE: &str = "Codex's config.toml cannot be read";

/// The instructions beside `config.toml`, as System has them: one that is gone there goes here.
const FILES: [&str; 2] = ["AGENTS.md", "AGENTS.override.md"];
/// The folders beside it: what is there comes along, what only the account has stays. `hooks.json`
/// is left out on purpose: Codex ties a hook's approval to its path and would ask again.
const FOLDERS: [&str; 3] = ["prompts", "skills", "rules"];
/// Codex puts its own skills there itself, in every folder it starts in.
const OWN_SKILLS: &str = ".system";
const COPY_FILES: usize = 500;
const COPY_BYTES: u64 = 5 * 1024 * 1024;
/// Messages of a conversation that another agent reads.
const MESSAGES_OUT: usize = 40;

/// Whether `auth` (an `auth.json`) holds a login: a ChatGPT one that can renew itself, or a key.
pub fn signed_in(auth: &Value) -> bool {
    let text = |v: Option<&Value>| v.and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty());
    text(auth.pointer("/tokens/refresh_token")) || text(auth.get("OPENAI_API_KEY"))
}

/// Who signed in with `auth`: the subject its identity token names, read and not verified, as it
/// only tells two logins apart. `None` for a key.
pub(crate) fn person(auth: &Value) -> Option<String> {
    let token = auth.pointer("/tokens/id_token")?.as_str()?;
    let claims = BASE64_URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?;
    let claims: Value = serde_json::from_slice(&claims).ok()?;
    claims["sub"].as_str().filter(|sub| !sub.is_empty()).map(str::to_owned)
}

/// Whether an account beside System would be used at all: `Err` says why not, as
/// [`prepare_home`] would.
pub fn check(system: &Path) -> Result<(), String> {
    let text = config_text(system).map_err(|e| format!("{UNREADABLE}: {e}"))?;
    account_config(&text, None).map(|_| ())
}

/// One write of an account's `config.toml` at a time: the panes of a restored session start side
/// by side, several on one account.
static ONE: Mutex<()> = Mutex::new(());

/// The account's folder made ready for a start: System's settings with the login kept in this
/// folder, and System's instructions, prompts, skills and rules. Writes only what differs. `Err`
/// says why Codex could not run as this account. Touches the disk: never on the UI's thread.
pub fn prepare_home(system: &Path, account: &Path) -> Result<(), String> {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    create_private_dir(account)
        .map_err(|e| format!("Could not create the account's folder: {e}"))?;
    let theirs = config_text(system).map_err(|e| format!("{UNREADABLE}: {e}"))?;
    // The account's own file counts for the folders trusted under it, and for nothing else.
    let ours = config_text(account).ok();
    let next = account_config(&theirs, ours.as_deref())?;
    let file = account.join(CONFIG_FILE);
    if !fs::read(&file).is_ok_and(|text| text == next.as_bytes()) {
        write_atomic(&file, next.as_bytes())
            .map_err(|e| format!("Could not write the account's config.toml: {e}"))?;
    }
    if let Err(e) = copy_instructions(system, account) {
        log::warn!("codex: an account goes without some of the instructions: {e}");
    }
    Ok(())
}

/// The folder's `config.toml`; empty without one.
fn config_text(folder: &Path) -> io::Result<String> {
    let file = folder.join(CONFIG_FILE);
    match fs::metadata(&file) {
        Ok(meta) if meta.len() > CONFIG_MAX => Err(io::Error::other("it is too large")),
        Ok(_) => fs::read_to_string(&file),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

/// `system`'s config for an account: the login in a file of the account's folder (a keystore holds
/// one login for all), no daemon that would outlive the pane under this login, and the folders the
/// user trusted under the account (`account`, its config before) where System says nothing.
fn account_config(system: &str, account: Option<&str>) -> Result<String, String> {
    let mut doc: DocumentMut = system.parse().map_err(|_| UNREADABLE.to_owned())?;
    if provider(&doc).is_some_and(|name| name != "openai") {
        return Err(OWN_PROVIDER.to_owned());
    }
    doc["cli_auth_credentials_store"] = value("file");
    table(&mut doc, "features")?.insert("daemon_auto_start", value(false));
    let before = account.and_then(|text| text.parse::<DocumentMut>().ok());
    let trusted = before.as_ref().and_then(|doc| doc.get("projects")?.as_table_like());
    for (folder, item) in trusted.into_iter().flat_map(|t| t.iter()) {
        let Some(own) = item.as_table_like() else { continue };
        let projects = table(&mut doc, "projects")?;
        if !projects.contains_key(folder) {
            projects.insert(folder, Item::Table(plain(own)));
        }
    }
    Ok(doc.to_string())
}

/// The folders the user trusted under `from` that `asked` names go into `to`'s config, so Codex does
/// not ask again there. Never into a config that is not there, and nothing over what `to` says of
/// such a folder itself. Touches the disk.
pub(crate) fn repeat_trust(from: &Path, to: &Path, asked: impl Fn(&str) -> bool) -> io::Result<()> {
    let bad = |_| io::Error::other(UNREADABLE);
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let theirs: DocumentMut = config_text(from)?.parse().map_err(bad)?;
    let file = to.join(CONFIG_FILE);
    if !file.is_file() {
        return Ok(());
    }
    let mut doc: DocumentMut = config_text(to)?.parse().map_err(bad)?;
    let trusted = theirs.get("projects").and_then(Item::as_table_like);
    let mut added = false;
    for (at, item) in trusted.into_iter().flat_map(|t| t.iter()) {
        let yes = item.get("trust_level").and_then(Item::as_str) == Some("trusted");
        if !yes || !asked(at) {
            continue;
        }
        let projects = table(&mut doc, "projects").map_err(io::Error::other)?;
        if !projects.iter().any(|(there, _)| home::same_path(there, at, cfg!(windows))) {
            let mut own = Table::new();
            own.insert("trust_level", value("trusted"));
            projects.insert(at, Item::Table(own));
            added = true;
        }
    }
    if !added {
        return Ok(());
    }
    // A link (into a dotfiles repo) stays a link: the file it points at is written.
    write_atomic(&fs::canonicalize(&file)?, doc.to_string().as_bytes())
}

/// The provider a start uses: the chosen profile's, else the file's.
fn provider(doc: &DocumentMut) -> Option<&str> {
    let profile = doc.get("profile").and_then(Item::as_str);
    let own = profile.and_then(|name| doc.get("profiles")?.get(name)?.get("model_provider"));
    own.or_else(|| doc.get("model_provider")).and_then(Item::as_str)
}

/// The table `key` of `doc`, made when it is not there.
fn table<'a>(doc: &'a mut DocumentMut, key: &str) -> Result<&'a mut dyn TableLike, String> {
    let made = || {
        let mut table = Table::new();
        // No `[projects]` of its own over `[projects."…"]`.
        table.set_implicit(key == "projects");
        Item::Table(table)
    };
    let item = doc.entry(key).or_insert_with(made);
    item.as_table_like_mut().ok_or_else(|| UNREADABLE.to_owned())
}

/// `from`'s plain values in a table without its place in the file it came from: the same trusted
/// folders give the same text at every start.
fn plain(from: &dyn TableLike) -> Table {
    let mut to = Table::new();
    for (key, item) in from.iter() {
        if let Some(v) = item.as_value() {
            let mut v = v.clone();
            v.decor_mut().clear();
            to.insert(key, Item::Value(v));
        }
    }
    to
}

/// A file to copy: where it lies below the folder, its size.
type Found = (PathBuf, u64);

/// [`FILES`] and [`FOLDERS`] of `system` in `account`, each only where it differs.
fn copy_instructions(system: &Path, account: &Path) -> io::Result<()> {
    let mut found = Vec::new();
    for name in FILES {
        match fs::symlink_metadata(system.join(name)) {
            Ok(meta) if meta.is_file() => found.push((PathBuf::from(name), meta.len())),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let _ = fs::remove_file(account.join(name));
            }
            Err(e) => return Err(e),
        }
    }
    for name in FOLDERS {
        list(system, Path::new(name), &mut found)?;
    }
    if found.iter().map(|(_, size)| size).sum::<u64>() > COPY_BYTES {
        return Err(io::Error::other("they are larger than 5 MB"));
    }
    for (name, _) in found {
        copy(&system.join(&name), &account.join(&name))?;
    }
    Ok(())
}

/// The plain files below `folder` of `root`; a link is left out, never followed.
fn list(root: &Path, folder: &Path, found: &mut Vec<Found>) -> io::Result<()> {
    let path = root.join(folder);
    if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = folder.join(entry.file_name());
        let meta = entry.metadata()?;
        if meta.is_dir() {
            if entry.file_name() != OWN_SKILLS {
                list(root, &name, found)?;
            }
        } else if meta.is_file() {
            if found.len() == COPY_FILES {
                return Err(io::Error::other(format!("they are more than {COPY_FILES} files")));
            }
            found.push((name, meta.len()));
        }
    }
    Ok(())
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let text = fs::read(from)?;
    if fs::read(to).is_ok_and(|there| there == text) {
        return Ok(());
    }
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder)?;
    }
    write_atomic(to, &text)?;
    // A skill's script stays one that runs.
    #[cfg(unix)]
    fs::set_permissions(to, fs::metadata(from)?.permissions())?;
    Ok(())
}

/// The folder the Codex of a pane on `account` keeps its conversations in: the account's, or
/// `system`, Codex's own, for a pane on no account of Codex's.
pub fn home_of(account: Option<&Value>, trunkr_home: &Path, system: &Path) -> Option<PathBuf> {
    match account.filter(|account| agent_of(account) == "codex") {
        Some(account) => account_dir(trunkr_home, "codex", account.get("id")?.as_str()?),
        None => Some(system.to_path_buf()),
    }
}

/// The conversations' folder in Codex's, and how deep their files lie: a folder per year, month and
/// day.
pub(crate) const SESSIONS: &str = "sessions";
pub(crate) const DATE_FOLDERS: u8 = 3;

/// The conversation a file of [`SESSIONS`] is of, by its name: `rollout-2026-12-25T07-16-00-<id>`,
/// a later part of it `…-<id>_<part>`, with `.jsonl`, or `.jsonl.zst` once Codex has pressed it.
fn thread_of(name: &str) -> Option<&str> {
    let name = name.strip_suffix(".zst").unwrap_or(name);
    let name = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let (_time, id) = name.split_at_checked("2026-12-25T07-16-00-".len())?;
    let id = id.split('_').next()?;
    is_session_id(id).then_some(id)
}

/// Shows `visit` each conversation's file below `dir` with its conversation, the newest first,
/// until it breaks off. A link is not followed.
pub(crate) fn rollouts(
    dir: &Path,
    folders: u8,
    visit: &mut dyn FnMut(&Path, &str) -> ControlFlow<()>,
) -> ControlFlow<()> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let named = |e: fs::DirEntry| Some((e.file_name().into_string().ok()?, e.file_type().ok()?));
    let mut entries: Vec<_> = entries.filter_map(named).collect();
    entries.sort_by(|(a, _), (b, _)| b.cmp(a));
    for (name, kind) in entries {
        if kind.is_dir() && folders > 0 {
            rollouts(&dir.join(name), folders - 1, visit)?;
        } else if let Some(id) = thread_of(&name).filter(|_| kind.is_file()) {
            visit(&dir.join(&name), id)?;
        }
    }
    ControlFlow::Continue(())
}

/// Whether Codex, with its folder at `home`, still has conversation `id`. Touches the disk.
pub fn has_thread(home: &Path, id: &str) -> bool {
    let mut it = |_: &Path, of: &str| match of == id {
        true => ControlFlow::Break(()),
        false => ControlFlow::Continue(()),
    };
    rollouts(&home.join(SESSIONS), DATE_FOLDERS, &mut it).is_break()
}

/// A turn of the Codex in a pane.
#[derive(Clone, Debug)]
pub struct Turn {
    /// When the pane showed that it began.
    pub began: SystemTime,
    /// The folders Codex may run in there: the one the pane's shell started in, the one it is in.
    pub folders: Vec<PathBuf>,
    /// The conversation the pane was in before.
    pub known: Option<String>,
    /// The other panes' conversations: never this one's.
    pub taken: Vec<String>,
}

/// What the files say of a [`Turn`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Which {
    /// No turn began in a conversation then: it was no turn (Codex shows the same while it starts
    /// its servers), or its rows are not on the disk yet.
    Nothing,
    One(String),
    /// Turns began in several of the folder's conversations then, and nothing tells which is the
    /// pane's: no guess, which would go on with another pane's.
    Several,
}

/// How far apart a turn's first rows and the pane's word of it may be.
const APART: Duration = Duration::from_secs(3);
/// How much later than its first rows that word may come on a busy computer. Another turn may have
/// begun in that time as well: see [`begun_in`].
const LATE: Duration = Duration::from_secs(10);

/// Which conversation of the Codex folder `home` the pane's `turn` is in. Touches the disk, all of
/// the conversations' folders the first time: never on the UI's thread.
pub fn thread_in(home: &Path, turn: &Turn) -> Which {
    let mut found = begun_in(home, turn);
    match found.len() {
        0 => Which::Nothing,
        1 => Which::One(found.remove(0)),
        _ => Which::Several,
    }
}

/// The conversations the pane's `turn` may have begun in. Where none began within [`APART`] of the
/// pane's word, that word came late ([`LATE`]): then only the one the pane was in before or, for a
/// pane that was in none, the only one of the folder that began at all.
fn begun_in(home: &Path, turn: &Turn) -> Vec<String> {
    let dir = home.join(SESSIONS);
    let (mut found, mut late): (Vec<String>, Vec<String>) = Default::default();
    let mut look = |only: Option<&str>| {
        rollouts(&dir, DATE_FOLDERS, &mut |file, id| {
            let asked = only.is_none_or(|only| only == id);
            let open =
                asked && !turn.taken.iter().any(|t| t == id) && !found.iter().any(|f| f == id);
            match open.then(|| began_in(file, id, turn)).flatten() {
                Some(true) => {
                    found.push(id.to_owned());
                    if only.is_some() {
                        return ControlFlow::Break(());
                    }
                }
                Some(false) if !late.iter().any(|l| l == id) => late.push(id.to_owned()),
                _ => {}
            }
            ControlFlow::Continue(())
        })
    };
    // Mostly it is the one from before, which spares the look into every other file.
    if let Some(known) = &turn.known
        && look(Some(known)).is_break()
    {
        return vec![known.clone()];
    }
    let _ = look(None);
    if found.is_empty() {
        late.retain(|id| turn.known.as_ref().is_none_or(|known| known == id));
        if late.len() == 1 {
            return late;
        }
    }
    found
}

/// How a turn ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnEnd {
    /// The files say nothing of an end yet.
    Open,
    Fine,
    /// The user stopped it, or an error did.
    Broken,
    /// The account's plan is used up.
    Limit(Hit),
    /// The same in one of several conversations that this may be: nothing tells whose.
    LimitNearby(Hit),
}

/// The rows a turn begins and ends with, under both of their names.
pub(crate) const BEGINS: [&str; 2] = ["task_started", "turn_started"];
pub(crate) const ENDS: [&str; 3] = ["task_complete", "turn_complete", "turn_aborted"];
/// The error of a turn that met the plan's limit.
const LIMIT: &str = "usage_limit_exceeded";

/// How the pane's `turn` ended, by the rows Codex wrote about it in its folder `home`. As
/// [`thread_in`] never on the UI's thread.
pub fn turn_end(home: &Path, turn: &Turn) -> TurnEnd {
    let end = |id: &str| ended(home, id, turn.began).map_or(TurnEnd::Open, |(end, _)| end);
    // The pane's own, which may have begun before the pane was looked at.
    let own = turn.known.as_deref().map_or(TurnEnd::Open, end);
    if own != TurnEnd::Open {
        return own;
    }
    let mut ends: Vec<TurnEnd> = begun_in(home, turn).iter().map(|id| end(id)).collect();
    if ends.len() < 2 {
        return ends.pop().unwrap_or(TurnEnd::Open);
    }
    let hit = ends.iter().find_map(|end| match end {
        TurnEnd::Limit(hit) => Some(hit.clone()),
        _ => None,
    });
    if let Some(hit) = hit {
        return TurnEnd::LimitNearby(hit);
    }
    let some = |one: TurnEnd| ends.contains(&one).then_some(one);
    some(TurnEnd::Open).or_else(|| some(TurnEnd::Broken)).unwrap_or(TurnEnd::Fine)
}

/// How the last turn of conversation `id` ended and when (ms since the epoch); `None` while it runs
/// or for one that ended before `since`. For a conversation whose turn nobody saw end. As
/// [`thread_in`] never on the UI's thread.
pub fn ended(home: &Path, id: &str, since: SystemTime) -> Option<(TurnEnd, u64)> {
    let text = end_of_thread(home, id)?;
    let mut events = limits::rows(&text, "\"event_msg\"").filter(|row| row["type"] == "event_msg");
    let kind_of = |row: &Value| row["payload"]["type"].as_str().unwrap_or_default().to_owned();
    let last = events.find(|row| {
        let kind = kind_of(row);
        BEGINS.contains(&kind.as_str()) || ENDS.contains(&kind.as_str())
    })?;
    let at = limits::time_of(&last)?;
    let began = since.checked_sub(APART)?.duration_since(UNIX_EPOCH).ok()?;
    if BEGINS.contains(&kind_of(&last).as_str()) || at < began.as_millis() as f64 {
        return None;
    }
    let error = &last["payload"]["error"];
    let why = &error["codex_error_info"];
    if why != LIMIT && why.get(LIMIT).is_none() {
        let fine = error.is_null() && kind_of(&last) != "turn_aborted";
        return Some((if fine { TurnEnd::Fine } else { TurnEnd::Broken }, at as u64));
    }
    let spent = events
        .filter(|row| kind_of(row) == "token_count")
        .map(|row| row["payload"]["rate_limits"].clone())
        .find(|limits| limits.is_object());
    let (meter, until) = spent.and_then(|limits| spent_window(&limits, at)).unzip();
    let hit = Hit {
        agent: Agent::Codex,
        sid: id.to_owned(),
        event: format!("codex:{id}:{at}"),
        meter,
        provider: None,
        until: until.flatten(),
    };
    Some((TurnEnd::Limit(hit), at as u64))
}

/// What the pane's `turn`, which is over, says that its account has used of its plan: Codex writes
/// into the conversation what its server told it with that turn. `None` where it says nothing, or
/// nobody can tell which conversation that is. As [`thread_in`] never on the UI's thread.
pub fn used_after(home: &Path, turn: &Turn) -> Option<plan::Used> {
    let id = match thread_in(home, turn) {
        Which::One(id) => id,
        // It may have begun before the pane was looked at.
        Which::Nothing => turn.known.clone()?,
        Which::Several => return None,
    };
    let text = end_of_thread(home, &id)?;
    let began = turn.began.checked_sub(APART)?.duration_since(UNIX_EPOCH).ok()?.as_millis() as f64;
    let mut counts = limits::rows(&text, "\"token_count\"")
        .filter(|row| row["type"] == "event_msg" && row["payload"]["type"] == "token_count");
    // The rows before the turn may be from another account.
    let own = |row: &Value| limits::time_of(row).filter(|at| *at >= began);
    counts.find_map(|row| plan::told(&row["payload"]["rate_limits"], own(&row)?))
}

/// The end of conversation `id` as plain text, the user's messages behind `>`, for another agent to
/// read. Empty where nothing can be read. Reads the disk.
pub fn read_out(home: &Path, id: &str) -> String {
    let text = end_of_thread(home, id).unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for row in limits::rows(&text, "\"event_msg\"").filter(|row| row["type"] == "event_msg") {
        let said =
            row["payload"]["message"].as_str().map(str::trim).filter(|said| !said.is_empty());
        match (row["payload"]["type"].as_str(), said) {
            (Some("user_message"), Some(said)) => {
                out.push(format!("> {}", said.replace('\n', "\n> ")))
            }
            (Some("agent_message"), Some(said)) => out.push(said.to_owned()),
            _ => {}
        }
        if out.len() >= MESSAGES_OUT {
            break;
        }
    }
    out.reverse();
    out.join("\n\n")
}

/// The last rows of conversation `id`.
fn end_of_thread(home: &Path, id: &str) -> Option<Vec<u8>> {
    limits::end_of(&file_of(home, id)?)
}

/// The file conversation `id` goes on in. Touches the disk.
pub(crate) fn file_of(home: &Path, id: &str) -> Option<PathBuf> {
    let mut newest = None;
    let _ = rollouts(&home.join(SESSIONS), DATE_FOLDERS, &mut |file, of| {
        if of != id || file.extension().is_none_or(|ext| ext != "jsonl") {
            return ControlFlow::Continue(());
        }
        newest = Some(file.to_path_buf());
        ControlFlow::Break(())
    });
    newest
}

/// Of the two windows in `limits` the one that is used up, or nearly; of two such the one that
/// lasts longer. Its meter, and when it resets if that lies after `at`.
fn spent_window(limits: &Value, at: f64) -> Option<(String, Option<u64>)> {
    let window = |key: &str| {
        let window = &limits[key];
        let used = window["used_percent"].as_f64().filter(|used| *used >= 90.0)?.min(100.0);
        let resets = window["resets_at"].as_f64().map_or(0.0, |secs| secs * 1000.0);
        Some((used, resets, plan::window_key(window["window_minutes"].as_f64()?)))
    };
    let windows = [window("primary"), window("secondary")].into_iter().flatten();
    let (_, resets, key) = windows.max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)))?;
    Some((key, (resets > at).then_some(resets as u64)))
}

/// Whether `turn` began in `file`, a part of conversation `id`, within [`APART`] of the pane's word;
/// `false`: longer before that, within [`LATE`]. `None`: neither, or it cannot be read.
fn began_in(file: &Path, id: &str, turn: &Turn) -> Option<bool> {
    // Codex keeps the file open, and Windows' folder listing then says when it was opened: only
    // the file itself knows when it was written last.
    let written = fs::metadata(file).ok()?.modified().ok()?;
    if file.extension().is_none_or(|ext| ext != "jsonl") || written < turn.began - LATE {
        return None;
    }
    let first = first_row(file)?;
    let meta = &first["payload"];
    if !in_a_pane(meta) || meta["id"].as_str().is_some_and(|other| other != id) {
        return None;
    }
    let ms = |at: SystemTime| at.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as f64);
    let window = ms(turn.began - LATE)?..=ms(turn.began + APART)?;
    let began = turn_in(file, &window).ok()??;
    // A resumed conversation can go on in another folder than it began in.
    let folder = began.folder.or_else(|| Some(meta["cwd"].as_str()?.to_owned()))?;
    let folder = folder.strip_prefix(r"\\?\").unwrap_or(&folder);
    let same = |own: &PathBuf| {
        home::same_path(&own.to_string_lossy(), folder, cfg!(windows))
            || same_path(own, Path::new(folder))
    };
    let near = began.at >= ms(turn.began - APART)?;
    turn.folders.iter().any(same).then_some(near)
}

/// Whether the conversation whose first row has `meta` may be a pane's: a subagent's names what it
/// belongs to, `codex exec` and `codex mcp-server` are in none.
pub(crate) fn in_a_pane(meta: &Value) -> bool {
    let source = &meta["source"];
    source.is_null() || source.as_str().is_some_and(|s| !matches!(s, "exec" | "mcp"))
}

/// A first row holds Codex's own instructions, some 20 KB.
const FIRST_ROW_MAX: u64 = 4 * 1024 * 1024;

pub(crate) fn first_row(file: &Path) -> Option<Value> {
    let mut row = Vec::new();
    let file = File::open(file).ok()?;
    BufReader::new(file).take(FIRST_ROW_MAX).read_until(b'\n', &mut row).ok()?;
    serde_json::from_slice(&row).ok()
}

/// Where Codex keeps the names its conversations were given, a row for each time.
const TITLES: &str = "session_index.jsonl";
/// How much of the end of that file is read, and how much of a conversation's start.
const TITLES_MOST: u64 = 1024 * 1024;

/// What conversation `id` is called in the Codex folder `home`: the name it was given there, else
/// what the user asked first. Text from outside, which its reader cleans. Touches the disk.
pub fn title_of(home: &Path, id: &str) -> Option<String> {
    given_title(&home.join(TITLES), id).or_else(|| {
        let mut asked = None;
        let _ = rollouts(&home.join(SESSIONS), DATE_FOLDERS, &mut |file, of| {
            if of != id || file.extension().is_none_or(|ext| ext != "jsonl") {
                return ControlFlow::Continue(());
            }
            asked = first_asked(file);
            ControlFlow::Break(())
        });
        asked
    })
}

fn given_title(file: &Path, id: &str) -> Option<String> {
    let mut own = title_rows(file).into_iter().filter(|row| row["id"] == id);
    own.find_map(|row| title_line(row["thread_name"].as_str()?))
}

/// The names that were given in `home`, by the conversation.
pub(crate) fn given_titles(home: &Path) -> HashMap<String, String> {
    let mut names = HashMap::new();
    for row in title_rows(&home.join(TITLES)) {
        let name = row["thread_name"].as_str().and_then(title_line);
        if let Some((id, name)) = row["id"].as_str().zip(name) {
            names.entry(id.to_owned()).or_insert(name);
        }
    }
    names
}

/// The rows of the file of names, the last one first.
fn title_rows(file: &Path) -> Vec<Value> {
    let read = || {
        let mut file = File::open(file).ok()?;
        let from = file.metadata().ok()?.len().saturating_sub(TITLES_MOST);
        let mut text = Vec::new();
        file.seek(SeekFrom::Start(from)).ok()?;
        file.take(TITLES_MOST).read_to_end(&mut text).ok()?;
        Some(text)
    };
    let text = read().unwrap_or_default();
    text.rsplit(|&b| b == b'\n').filter_map(|r| serde_json::from_slice(r).ok()).collect()
}

/// The first line of `text` that says anything.
fn title_line(text: &str) -> Option<String> {
    text.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_owned)
}

/// What the user asked first in the conversation in `file`. A single word ("hi", "continue") names
/// no work, nor does what Trunkr says to one that takes over: the next message is looked at then.
pub(crate) fn first_asked(file: &Path) -> Option<String> {
    let rows = BufReader::new(File::open(file).ok()?).take(FIRST_ROW_MAX).split(b'\n');
    let rows = rows.map_while(Result::ok).filter(|row| {
        let word = b"\"user_message\"";
        row.windows(word.len()).any(|part| part == word)
    });
    let rows = rows.filter_map(|row| serde_json::from_slice::<Value>(&row).ok());
    rows.filter(|row| row["type"] == "event_msg" && row["payload"]["type"] == "user_message")
        .filter_map(|row| title_line(row["payload"]["message"].as_str()?))
        .find(|line| line.split_whitespace().nth(1).is_some() && !takes_over(line))
}

/// The folder the conversation in `file` went on in last, or began in: Codex asks which one to use
/// when it goes on from another. `None` for one that cannot be read, or that Codex has pressed.
pub(crate) fn folder_of(file: &Path) -> Option<PathBuf> {
    let last = || {
        let mut file = File::open(file).ok()?;
        let size = file.metadata().ok()?.len();
        let mut text = Vec::new();
        file.seek(SeekFrom::Start(size.saturating_sub(TAIL_MOST))).ok()?;
        file.take(TAIL_MOST).read_to_end(&mut text).ok()?;
        let has = |row: &&[u8]| {
            let word = b"\"turn_context\"";
            row.windows(word.len()).any(|part| part == word)
        };
        let rows = text.rsplit(|&b| b == b'\n').filter(has);
        let mut rows = rows.filter_map(|row| serde_json::from_slice::<Value>(row).ok());
        let row = rows.find(|row| row["type"] == "turn_context")?;
        Some(row["payload"]["cwd"].as_str()?.to_owned())
    };
    let folder =
        last().or_else(|| Some(first_row(file)?["payload"]["cwd"].as_str()?.to_owned()))?;
    Some(folder.strip_prefix(r"\\?\").unwrap_or(&folder).into())
}

/// A turn as its first rows tell it.
struct Began {
    /// When the last of them was written (ms).
    at: f64,
    folder: Option<String>,
}

/// How much of a file's end is read at first, and at most: a turn that ran for hours has its first
/// rows far from the end, and a picture in the message is one long row.
const TAIL: u64 = 256 * 1024;
const TAIL_MOST: u64 = 64 * TAIL;

/// The turn that began in `file` within `window` (ms since the epoch), if one did.
fn turn_in(file: &Path, window: &RangeInclusive<f64>) -> io::Result<Option<Began>> {
    let mut file = File::open(file)?;
    let size = file.metadata()?.len();
    let mut span = TAIL;
    loop {
        let from = size.saturating_sub(span);
        let mut text = Vec::new();
        file.seek(SeekFrom::Start(from))?;
        file.by_ref().take(size - from).read_to_end(&mut text)?;
        // The first row there is cut off, unless the file starts with it.
        let rows = text.split(|&b| b == b'\n').skip(usize::from(from > 0));
        let mut reached = from == 0;
        let mut began = None;
        for row in rows {
            let Ok(row) = serde_json::from_slice::<Value>(row) else { continue };
            let at = row["timestamp"].as_str().and_then(|at| date_parse(at, &chrono::Utc));
            let Some(at) = at else { continue };
            if at > *window.end() {
                break;
            }
            if at < *window.start() {
                reached = true;
                continue;
            }
            let payload = &row["payload"];
            let context = row["type"] == "turn_context";
            let event = row["type"] == "event_msg"
                && matches!(
                    payload["type"].as_str(),
                    Some("task_started" | "turn_started" | "user_message")
                );
            if context || event {
                let began = began.get_or_insert(Began { at, folder: None });
                began.at = at;
                if let Some(folder) = payload["cwd"].as_str().filter(|_| context) {
                    began.folder = Some(folder.to_owned());
                }
            }
        }
        if began.is_some() || reached || span >= TAIL_MOST {
            return Ok(began);
        }
        span *= 4;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_conversation_is_called_as_it_was_named_else_as_the_user_asked() {
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join(SESSIONS).join("2026").join("12").join("25");
        fs::create_dir_all(&day).unwrap();
        let id = "019b5a00-1111-7222-8333-94445555aaaa";
        let row = |kind: &str, payload: Value| {
            json!({"timestamp": "2026-12-25T01:00:00.000Z", "type": kind, "payload": payload})
                .to_string()
        };
        let says = |text: &str| row("event_msg", json!({"type": "user_message", "message": text}));
        let rows = [
            row("session_meta", json!({"id": id})),
            says("hi"),
            row("event_msg", json!({"type": "agent_message", "message": "a \"user_message\""})),
            says("\n  Fix the login redirect\nIt goes to the wrong page"),
            says("and then the tests"),
        ];
        let file = day.join(format!("rollout-2026-12-25T01-00-00-{id}.jsonl"));
        let ours = says(&crate::handoff::take_over_line("Claude Code", Path::new("a.md")));
        fs::write(&file, [&rows[..2], &[ours]].concat().join("\n")).unwrap();
        assert_eq!(title_of(home.path(), id), None, "one word is no work, nor are Trunkr's own");
        fs::write(&file, rows.join("\n")).unwrap();
        assert_eq!(title_of(home.path(), id).as_deref(), Some("Fix the login redirect"));
        // Another agent reads who said what, in order.
        let out = read_out(home.path(), id);
        assert!(out.starts_with("> hi\n\na \"user_message\"\n\n> Fix the login"), "{out}");
        assert!(out.ends_with("> and then the tests"));
        assert_eq!(read_out(home.path(), "019b5a00-1111-7222-8333-94445555bbbb"), "");
        let names = [("other", "Not this"), (id, "Old"), (id, "Login"), (id, " ")];
        let names = names.map(|(id, name)| json!({"id": id, "thread_name": name}).to_string());
        fs::write(home.path().join(TITLES), names.join("\n")).unwrap();
        assert_eq!(title_of(home.path(), id).as_deref(), Some("Login"));
        assert_eq!(title_of(home.path(), "019b5a00-2222-7222-8333-94445555aaaa"), None);
    }

    const SYSTEM: &str = "\
# mine
model = \"gpt-5\"
cli_auth_credentials_store = \"keyring\"

[features]
web_search = true

[mcp_servers.docs]
command = \"docs\"

[projects.'C:\\repo']
trust_level = \"trusted\"
";

    fn folders() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let (system, account) = (root.path().join("system"), root.path().join("account"));
        fs::create_dir(&system).unwrap();
        (root, system, account)
    }

    #[test]
    fn an_account_runs_with_systems_settings_and_its_own_login_and_trust() {
        let (_root, system, account) = folders();
        fs::write(system.join(CONFIG_FILE), SYSTEM).unwrap();
        prepare_home(&system, &account).unwrap();
        let file = account.join(CONFIG_FILE);
        let read = || fs::read_to_string(&file).unwrap().parse::<DocumentMut>().unwrap();
        let doc = read();
        assert_eq!(doc["model"].as_str(), Some("gpt-5"));
        assert_eq!(doc["mcp_servers"]["docs"]["command"].as_str(), Some("docs"));
        assert_eq!(doc["cli_auth_credentials_store"].as_str(), Some("file"));
        assert_eq!(doc["features"]["daemon_auto_start"].as_bool(), Some(false));
        assert_eq!(doc["features"]["web_search"].as_bool(), Some(true));

        // Codex under the account trusts two more folders and changes a setting.
        let mut text = fs::read_to_string(&file).unwrap().replace("gpt-5", "other");
        text.push_str("\n[projects.\"/b\"]\ntrust_level = \"trusted\" # yes\n");
        text.push_str("\n[projects.\"/a\"]\ntrust_level = \"untrusted\"\n");
        fs::write(&file, text).unwrap();
        prepare_home(&system, &account).unwrap();
        let doc = read();
        assert_eq!(doc["model"].as_str(), Some("gpt-5"), "System's");
        assert_eq!(doc["projects"]["/a"]["trust_level"].as_str(), Some("untrusted"));
        assert_eq!(doc["projects"]["/b"]["trust_level"].as_str(), Some("trusted"));
        assert_eq!(doc["projects"][r"C:\repo"]["trust_level"].as_str(), Some("trusted"));

        // Nothing changed: nothing is written.
        let written = fs::read(&file).unwrap();
        let before = fs::metadata(&file).unwrap().modified().unwrap();
        prepare_home(&system, &account).unwrap();
        assert_eq!(fs::read(&file).unwrap(), written);
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), before);
        assert_eq!(fs::read_to_string(system.join(CONFIG_FILE)).unwrap(), SYSTEM);
    }

    #[test]
    fn without_a_config_the_account_still_keeps_its_login_in_its_folder() {
        let (_root, system, account) = folders();
        prepare_home(&system, &account).unwrap();
        let text = fs::read_to_string(account.join(CONFIG_FILE)).unwrap();
        let doc: DocumentMut = text.parse().unwrap();
        assert_eq!(doc["cli_auth_credentials_store"].as_str(), Some("file"));
        assert_eq!(doc["features"]["daemon_auto_start"].as_bool(), Some(false));
    }

    #[test]
    fn a_config_an_account_cannot_run_with_is_an_error() {
        let (_root, system, account) = folders();
        let refused = |text: &str| {
            fs::write(system.join(CONFIG_FILE), text).unwrap();
            assert_eq!(check(&system), prepare_home(&system, &account), "{text}");
            check(&system).unwrap_err()
        };
        assert_eq!(refused("model = "), UNREADABLE);
        assert_eq!(refused("features = 1"), UNREADABLE);
        assert_eq!(refused("model_provider = \"azure\""), OWN_PROVIDER);
        let profile = "profile = \"p\"\n[profiles.p]\nmodel_provider = \"azure\"";
        assert_eq!(refused(profile), OWN_PROVIDER);
        for fine in ["model_provider = \"openai\"", "[profiles.p]\nmodel_provider = \"azure\""] {
            fs::write(system.join(CONFIG_FILE), fine).unwrap();
            assert_eq!(prepare_home(&system, &account), Ok(()), "{fine}");
        }
    }

    #[test]
    fn systems_instructions_come_along_and_its_login_does_not() {
        let (_root, system, account) = folders();
        let put = |name: &str, text: &str| {
            let file = system.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        };
        for name in ["AGENTS.md", "AGENTS.override.md", "prompts/a.md", "skills/x/SKILL.md"] {
            put(name, name);
        }
        for name in ["skills/.system/own.md", AUTH_FILE, "hooks.json", "sessions/s.jsonl"] {
            put(name, name);
        }
        fs::create_dir_all(account.join("skills").join("mine")).unwrap();
        fs::write(account.join("skills").join("mine").join("SKILL.md"), "mine").unwrap();
        prepare_home(&system, &account).unwrap();
        let read = |name: &str| fs::read_to_string(account.join(name)).ok();
        assert_eq!(read("prompts/a.md").as_deref(), Some("prompts/a.md"));
        assert_eq!(read("skills/x/SKILL.md").as_deref(), Some("skills/x/SKILL.md"));
        assert_eq!(
            read("skills/mine/SKILL.md").as_deref(),
            Some("mine"),
            "the account's own stays"
        );
        assert!(read("AGENTS.override.md").is_some());
        for name in ["skills/.system/own.md", AUTH_FILE, "hooks.json", "sessions/s.jsonl"] {
            assert_eq!(read(name), None, "{name}");
        }
        // One the user took away again no longer speaks to the account's Codex either.
        fs::remove_file(system.join("AGENTS.override.md")).unwrap();
        prepare_home(&system, &account).unwrap();
        assert_eq!(read("AGENTS.override.md"), None);

        // Too much to copy: nothing comes, and the account runs all the same.
        put("AGENTS.md", "new");
        put("skills/big.bin", &"x".repeat(COPY_BYTES as usize));
        assert_eq!(prepare_home(&system, &account), Ok(()));
        assert_eq!(read("skills/big.bin"), None);
        assert_eq!(read("AGENTS.md").as_deref(), Some("AGENTS.md"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_not_followed() {
        let (root, system, account) = folders();
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret"), "s").unwrap();
        fs::create_dir(system.join("skills")).unwrap();
        std::os::unix::fs::symlink(&outside, system.join("skills").join("linked")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), system.join("AGENTS.md")).unwrap();
        prepare_home(&system, &account).unwrap();
        assert!(!account.join("skills").exists() && !account.join("AGENTS.md").exists());
    }

    #[test]
    fn signed_in_is_a_login_that_renews_itself_or_a_key() {
        assert!(signed_in(&json!({"tokens": {"refresh_token": "r"}, "OPENAI_API_KEY": null})));
        assert!(signed_in(&json!({"OPENAI_API_KEY": "sk"})));
        for no in [json!({"tokens": {"refresh_token": ""}}), json!({}), json!("x"), Value::Null] {
            assert!(!signed_in(&no), "{no}");
        }
    }

    #[test]
    fn a_pane_on_no_codex_account_has_systems_conversations() {
        let (root, system) = (Path::new("/t"), Path::new("/u/.codex"));
        let of = |account: Value| home_of(Some(&account), root, system);
        assert_eq!(home_of(None, root, system).as_deref(), Some(system));
        assert_eq!(of(json!({"id": "c-1", "kind": "login"})).as_deref(), Some(system), "Claude's");
        let own = root.join("codex-accounts").join("a-1");
        assert_eq!(of(json!({"id": "a-1", "agent": "codex", "kind": "login"})), Some(own));
        assert_eq!(of(json!({"id": "../x", "agent": "codex", "kind": "login"})), None);
    }

    const A: &str = "019b5a00-1111-7222-8333-944455556666";
    const B: &str = "019b5a00-aaaa-7222-8333-944455556666";

    /// Codex's folder with made-up conversations, all in the folder `web`.
    struct Conversations {
        _root: tempfile::TempDir,
        home: PathBuf,
        web: PathBuf,
        now: SystemTime,
    }

    impl Conversations {
        fn new() -> Conversations {
            let root = tempfile::tempdir().unwrap();
            let (home, web) = (root.path().join("codex"), root.path().join("web"));
            fs::create_dir(&web).unwrap();
            Conversations { _root: root, home, web, now: SystemTime::now() }
        }

        /// Conversation `id`, begun an hour ago; the file stays open, as Codex keeps it.
        fn begin(&self, id: &str, source: Value) -> File {
            let day = self.home.join(SESSIONS).join("2026").join("12").join("24");
            fs::create_dir_all(&day).unwrap();
            let file = day.join(format!("rollout-2026-12-24T23-59-00-{id}.jsonl"));
            let mut file = File::create(file).unwrap();
            let meta = json!({"id": id, "cwd": self.web, "source": source});
            self.row(&mut file, -3600, json!({"type": "session_meta", "payload": meta}));
            file
        }

        fn row(&self, file: &mut File, secs: i64, mut row: Value) {
            let at = chrono::DateTime::<chrono::Utc>::from(self.now);
            let at = at + chrono::Duration::seconds(secs);
            row["timestamp"] = at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string().into();
            io::Write::write_all(file, format!("{row}\n").as_bytes()).unwrap();
        }

        /// A turn's first rows, `secs` from now.
        fn turn(&self, file: &mut File, secs: i64, folder: &Path) {
            let message = json!({"type": "user_message", "message": "go"});
            self.row(file, secs, json!({"type": "event_msg", "payload": message}));
            self.row(file, secs, json!({"type": "turn_context", "payload": {"cwd": folder}}));
        }

        /// The row a turn begins or ends with, as Codex 0.166 writes it.
        fn event(&self, file: &mut File, secs: i64, payload: Value) {
            self.row(file, secs, json!({"type": "event_msg", "payload": payload}));
        }

        fn pane(&self, known: Option<&str>, taken: &[&str]) -> Turn {
            Turn {
                began: self.now,
                folders: vec![self.web.clone()],
                known: known.map(str::to_owned),
                taken: taken.iter().map(|id| (*id).to_owned()).collect(),
            }
        }

        fn seen(&self, known: Option<&str>, taken: &[&str]) -> Which {
            thread_in(&self.home, &self.pane(known, taken))
        }

        fn ends(&self, known: Option<&str>) -> TurnEnd {
            turn_end(&self.home, &self.pane(known, &[]))
        }

        fn at(&self, secs: i64) -> u64 {
            let now = self.now.duration_since(UNIX_EPOCH).unwrap().as_secs();
            now.checked_add_signed(secs).unwrap() * 1000
        }

        /// How much of the two windows is used up: percent, and seconds from now to the reset.
        fn used(&self, first: (f64, i64), second: (f64, i64)) -> Value {
            let window = |(used, secs): (f64, i64), minutes: u64| {
                json!({"used_percent": used, "window_minutes": minutes,
                    "resets_at": self.at(secs) / 1000})
            };
            let limits =
                json!({"primary": window(first, 300), "secondary": window(second, 10_080)});
            json!({"type": "token_count", "info": null, "rate_limits": limits})
        }
    }

    fn started() -> Value {
        json!({"type": "task_started", "turn_id": "t"})
    }

    /// The end of a turn, with what Codex names its error.
    fn complete(error: Value) -> Value {
        let error =
            json!({"message": "You\u{2019}ve hit your usage limit.", "codex_error_info": error});
        json!({"type": "task_complete", "turn_id": "t", "error": error})
    }

    fn one(id: &str) -> Which {
        Which::One(id.to_owned())
    }

    #[test]
    fn the_panes_conversation_is_the_one_a_turn_began_in_as_the_panes_did() {
        let c = Conversations::new();
        assert_eq!(c.seen(None, &[]), Which::Nothing, "Codex never ran here");
        let (mut a, mut b) = (c.begin(A, json!("cli")), c.begin(B, json!("cli")));
        // Another pane's Codex works since before: the spinner here was no turn of it.
        c.turn(&mut a, -30, &c.web);
        assert_eq!(c.seen(None, &[]), Which::Nothing);
        c.turn(&mut b, 1, &c.web);
        assert_eq!(c.seen(None, &[]), one(B));
        assert_eq!(c.seen(Some(A), &[]), one(B), "the user began a new one in the pane");
        assert_eq!(c.seen(None, &[B]), Which::Nothing, "another pane's");
        // Both at once: only the pane that knew its own goes on with it.
        c.turn(&mut a, 0, &c.web);
        assert_eq!(c.seen(None, &[]), Which::Several);
        assert_eq!(c.seen(Some(A), &[]), one(A));
        assert_eq!(c.seen(None, &[A]), one(B));
    }

    /// WHEN Codex's rows start 6 s before a busy computer notes the turn THEN the pane knows its
    /// conversation as long as no other began in that time.
    #[test]
    fn a_turn_that_is_noted_late_is_the_only_one_that_began_then() {
        let c = Conversations::new();
        let (mut a, mut b) = (c.begin(A, json!("cli")), c.begin(B, json!("cli")));
        c.turn(&mut a, -12, &c.web);
        assert_eq!(c.seen(None, &[]), Which::Nothing, "too long before");
        c.turn(&mut a, -6, &c.web);
        assert_eq!(c.seen(None, &[]), one(A));
        assert_eq!(c.seen(Some(A), &[]), one(A));
        assert_eq!(c.seen(None, &[A]), Which::Nothing, "another pane's");
        assert_eq!(c.seen(Some(B), &[]), Which::Nothing, "the pane stays in its own");
        c.event(&mut a, 3, json!({"type": "task_complete"}));
        assert_eq!(c.ends(None), TurnEnd::Fine);
        c.turn(&mut b, -8, &c.web);
        assert_eq!(c.seen(None, &[]), Which::Nothing, "one of two");
        assert_eq!(c.seen(Some(B), &[]), one(B));
        // One that began as the pane did is it, whatever began before.
        c.turn(&mut b, -1, &c.web);
        assert_eq!(c.seen(None, &[]), one(B));
    }

    #[test]
    fn a_turn_that_met_the_limit_says_so_and_when_it_resets() {
        let c = Conversations::new();
        assert_eq!(c.ends(None), TurnEnd::Open);
        let mut a = c.begin(A, json!("cli"));
        // The turn before met it too.
        c.event(&mut a, -60, complete(json!(LIMIT)));
        c.event(&mut a, 0, started());
        c.turn(&mut a, 0, &c.web);
        assert_eq!(c.ends(None), TurnEnd::Open);
        assert_eq!(c.ends(Some(A)), TurnEnd::Open);
        c.event(&mut a, 2, c.used((100.0, 7200), (62.0, 90_000)));
        c.event(&mut a, 2, json!({"type": "token_count", "info": {}, "rate_limits": null}));
        c.event(&mut a, 3, complete(json!(LIMIT)));
        let TurnEnd::Limit(hit) = c.ends(None) else { panic!("{:?}", c.ends(None)) };
        assert_eq!((hit.agent, hit.sid.as_str()), (Agent::Codex, A));
        assert_eq!((hit.meter.as_deref(), hit.until), (Some("five_hour"), Some(c.at(7200))));
        assert!(hit.event.starts_with(&format!("codex:{A}:")), "{}", hit.event);
        assert_eq!(c.ends(Some(A)), TurnEnd::Limit(hit), "the same hit");

        // The other shape of the error, the week's window; and one that says nothing of a reset.
        let mut ends = |first, second| {
            c.event(&mut a, 4, c.used(first, second));
            c.event(&mut a, 4, complete(json!({"usage_limit_exceeded": {"plan": "plus"}})));
            let TurnEnd::Limit(hit) = c.ends(Some(A)) else { panic!("{:?}", c.ends(Some(A))) };
            (hit.meter.unwrap_or_default(), hit.until)
        };
        assert_eq!(ends((40.0, 60), (97.0, 9000)), ("seven_day".into(), Some(c.at(9000))));
        assert_eq!(ends((100.0, 60), (100.0, 9000)), ("seven_day".into(), Some(c.at(9000))));
        assert_eq!(ends((100.0, -60), (12.0, 9000)), ("five_hour".into(), None), "it has passed");
        assert_eq!(ends((40.0, 60), (12.0, 9000)), (String::new(), None));
    }

    /// What a turn's rows say of the plan is the account's own: never what the conversation brought
    /// along from another one, nor what one model has a limit of its own for.
    #[test]
    fn a_turn_tells_what_its_account_has_used() {
        let c = Conversations::new();
        let used = |known: Option<&str>| {
            let used = used_after(&c.home, &c.pane(known, &[]))?;
            let limits = used.usage.unwrap().limits;
            let limits = limits.into_iter().map(|limit| (limit.key, limit.pct, limit.resets_at));
            Some((used.plan, limits.collect::<Vec<_>>()))
        };
        let mut a = c.begin(A, json!("cli"));
        c.event(&mut a, -60, c.used((100.0, 7200), (62.0, 90_000)));
        c.turn(&mut a, 0, &c.web);
        assert_eq!(used(None), None, "another account's");
        let mut counts = c.used((41.0, 7200), (12.0, 90_000));
        counts["rate_limits"]["plan_type"] = json!("plus");
        c.event(&mut a, 2, counts);
        let mut other = c.used((3.0, 7200), (3.0, 90_000));
        other["rate_limits"]["limit_id"] = json!("one_model");
        c.event(&mut a, 3, other);
        c.event(&mut a, 3, json!({"type": "token_count", "info": {}, "rate_limits": null}));
        c.event(&mut a, 4, json!({"type": "task_complete"}));
        let resets = |secs: i64| {
            let at = chrono::DateTime::from_timestamp(c.at(secs) as i64 / 1000, 0).unwrap();
            Some(at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        };
        let (day, week) = ("five_hour".to_owned(), "seven_day".to_owned());
        let limits = vec![(day, 41, resets(7200)), (week, 12, resets(90_000))];
        assert_eq!(used(None), Some((Some("Plus".into()), limits.clone())));
        assert_eq!(used(Some(A)).unwrap().1, limits);
        // Two conversations: nobody can tell.
        c.turn(&mut c.begin(B, json!("cli")), 0, &c.web);
        assert_eq!(used(None), None);
    }

    #[test]
    fn a_turn_that_ended_otherwise_is_no_hit() {
        let c = Conversations::new();
        let mut a = c.begin(A, json!("cli"));
        c.turn(&mut a, 0, &c.web);
        let mut ends = |payload: Value| {
            c.event(&mut a, 1, started());
            c.event(&mut a, 2, payload);
            c.ends(Some(A))
        };
        assert_eq!(
            ends(json!({"type": "task_complete", "last_agent_message": LIMIT})),
            TurnEnd::Fine
        );
        let refused = json!({"response_too_many_failed_attempts": {"http_status_code": 429}});
        assert_eq!(ends(complete(refused)), TurnEnd::Broken, "a refusal that passes");
        assert_eq!(ends(json!({"type": "turn_aborted"})), TurnEnd::Broken);
        // The next one runs already.
        c.event(&mut a, 3, started());
        assert_eq!(c.ends(Some(A)), TurnEnd::Open);
    }

    #[test]
    fn a_limit_in_one_of_several_conversations_is_nobodys() {
        let c = Conversations::new();
        let (mut a, mut b) = (c.begin(A, json!("cli")), c.begin(B, json!("cli")));
        c.turn(&mut a, 0, &c.web);
        c.turn(&mut b, 0, &c.web);
        c.event(&mut a, 1, json!({"type": "task_complete"}));
        assert_eq!(c.ends(None), TurnEnd::Open, "one still runs");
        c.event(&mut b, 1, complete(json!(LIMIT)));
        let TurnEnd::LimitNearby(hit) = c.ends(None) else { panic!("{:?}", c.ends(None)) };
        assert_eq!((hit.sid.as_str(), hit.until), (B, None));
        assert_eq!(c.ends(Some(A)), TurnEnd::Fine, "the pane knows its own");
    }

    #[test]
    fn what_runs_in_no_pane_or_another_folder_is_not_the_panes() {
        for source in [json!("exec"), json!("mcp"), json!({"subagent": {"other": "x"}})] {
            let c = Conversations::new();
            c.turn(&mut c.begin(A, source.clone()), 0, &c.web);
            assert_eq!(c.seen(None, &[]), Which::Nothing, "{source}");
        }
        let c = Conversations::new();
        let mut a = c.begin(A, json!("cli"));
        // It began in this folder and was resumed in another one.
        c.turn(&mut a, 0, &c.home);
        assert_eq!(c.seen(None, &[]), Which::Nothing);
        let turn = Turn {
            began: c.now,
            folders: vec!["/elsewhere".into(), c.home.clone()],
            known: None,
            taken: Vec::new(),
        };
        assert_eq!(thread_in(&c.home, &turn), one(A));
    }

    /// At the end of a turn that ran for long, its first rows are far from the file's end.
    #[test]
    fn a_long_turns_beginning_is_still_found() {
        let c = Conversations::new();
        let mut a = c.begin(A, json!("cli"));
        c.turn(&mut a, 0, &c.web);
        let output = json!({"type": "response_item", "payload": {"output": "x".repeat(100_000)}});
        for secs in 10..40 {
            c.row(&mut a, secs, output.clone());
        }
        assert_eq!(c.seen(None, &[]), one(A));
        // The row being written is not whole yet.
        io::Write::write_all(&mut a, b"{\"timestamp\":\"2026-").unwrap();
        assert_eq!(c.seen(None, &[]), one(A));
    }

    #[test]
    fn a_conversation_is_there_whole_in_parts_or_pressed() {
        let c = Conversations::new();
        assert!(!has_thread(&c.home, A));
        let day = c.home.join(SESSIONS).join("2025").join("01").join("02");
        fs::create_dir_all(&day).unwrap();
        for name in [format!("{A}.jsonl"), format!("{A}_2.jsonl"), format!("{A}.jsonl.zst")] {
            let file = day.join(format!("rollout-2025-01-02T03-04-05-{name}"));
            fs::write(&file, "").unwrap();
            assert!(has_thread(&c.home, A), "{name}");
            assert!(!has_thread(&c.home, B) && !has_thread(&c.home, "019b5a00"));
            fs::remove_file(file).unwrap();
        }
        for name in ["rollout-2025-01-02T03-04-05-a b.jsonl", "rollout-\u{e4}.jsonl", "x.jsonl"] {
            assert_eq!(thread_of(name), None, "{name}");
        }
    }
}
