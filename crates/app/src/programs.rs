//! The versions of the agents' programs (`trunkr_core::agent_programs`): what is installed here, and
//! the newest there is.
//!
//! A program is asked for its version once, and again only when its file is another one: what it said
//! is kept in the data folder ([`FILE`]), so a start asks nobody. The newest is asked for only while
//! somebody looks at the agents' settings, at most once an hour, with nothing sent but the
//! package's name. Nothing is ever installed from here: the maker's own command does that, in a
//! terminal, on the user's click.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use async_channel::TryRecvError;
use gpui::{App, Global};
use serde_json::{Value, json};
use trunkr_config::atomic::write_atomic;
use trunkr_core::agent_programs::{self as rules, MAX_ANSWER, Version, maker};
use trunkr_process::{Io, Launch, spawn};
use trunkr_ui::mono_ms;
use trunkr_update::updater::{Fetch, HttpFetch};

/// What the programs said, in the data folder. Device-local.
const FILE: &str = "agent-programs.json";
/// How long a program may take to say its version.
const SAYS_WITHIN: Duration = Duration::from_secs(10);
/// How old the word on the newest version may be before it is asked for again.
const NEWEST_MS: u64 = 60 * 60_000;
/// The same after no answer.
const NO_ANSWER_MS: u64 = 5 * 60_000;
/// The registry of a trial run, which asks no real one.
const REGISTRY_VAR: &str = "TRUNKR_NPM_URL";

/// Which file a program is.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    path: PathBuf,
    size: u64,
    /// ms since the epoch.
    changed: u64,
}

impl Stamp {
    fn of(path: PathBuf) -> Option<Stamp> {
        let file = std::fs::metadata(&path).ok()?;
        let changed = file.modified().ok()?.duration_since(UNIX_EPOCH).unwrap_or_default();
        Some(Stamp { size: file.len(), changed: changed.as_millis() as u64, path })
    }
}

type Then = Box<dyn FnOnce(Version, &mut App)>;

/// One agent's program.
#[derive(Default)]
struct Program {
    /// The file that was asked, and what it said.
    here: Option<(Stamp, Version)>,
    newest: Option<Version>,
    /// When the newest was asked for ([`mono_ms`]), and whether that waits for its answer.
    asked: Option<(u64, bool)>,
    /// Who waits for the look under way.
    waits: Vec<Then>,
    looks: bool,
}

/// What is known of them, by the agent's id.
#[derive(Default)]
struct Programs {
    of: HashMap<&'static str, Program>,
    /// Where what they said is kept.
    file: Option<PathBuf>,
}

impl Global for Programs {}

/// The app starts: what the programs said is read back.
pub fn remember(cx: &mut App) {
    let Some(file) = crate::config::data_dir(cx).map(|dir| dir.join(FILE)) else { return };
    let kept: Value = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let mut of = HashMap::new();
    for agent in ["claude", "codex", "opencode"] {
        of.insert(agent, Program { here: read(&kept[agent]), ..Program::default() });
    }
    cx.set_global(Programs { of, file: Some(file) });
}

fn read(kept: &Value) -> Option<(Stamp, Version)> {
    let stamp = Stamp {
        path: PathBuf::from(kept.get("path")?.as_str()?),
        size: kept.get("size")?.as_u64()?,
        changed: kept.get("changed")?.as_u64()?,
    };
    Some((stamp, Version::parse(kept.get("version")?.as_str()?)?))
}

fn written(of: &HashMap<&'static str, Program>) -> Value {
    let one = |(stamp, version): &(Stamp, Version)| {
        json!({
            "path": stamp.path.to_string_lossy(),
            "size": stamp.size,
            "changed": stamp.changed,
            "version": version.to_string(),
        })
    };
    let known =
        of.iter().filter_map(|(agent, p)| Some(((*agent).to_owned(), one(p.here.as_ref()?))));
    Value::Object(known.collect())
}

fn program<'a>(agent: &str, cx: &'a App) -> Option<&'a Program> {
    cx.try_global::<Programs>()?.of.get(agent)
}

/// The version of `agent` that is installed here, as far as it was asked.
pub fn installed(agent: &str, cx: &App) -> Option<Version> {
    program(agent, cx)?.here.as_ref().map(|(_, version)| *version)
}

/// The version of `agent` that is newer than the one here.
pub fn newer(agent: &str, cx: &App) -> Option<Version> {
    let newest = program(agent, cx)?.newest?;
    installed(agent, cx).filter(|here| newest > *here).map(|_| newest)
}

/// The newest of `agent` was found out.
pub fn newest_known(agent: &str, cx: &App) -> bool {
    program(agent, cx).is_some_and(|program| program.newest.is_some())
}

/// Its program is asked right now.
pub fn looks(agent: &str, cx: &App) -> bool {
    program(agent, cx).is_some_and(|program| program.looks)
}

/// Looks at `agent`'s program, off the UI thread, and asks it for its version if its file is
/// another one than last time; `then` gets the version of what is installed now.
pub fn look(agent: &'static str, then: impl FnOnce(Version, &mut App) + 'static, cx: &mut App) {
    if maker(agent).is_none() {
        return;
    }
    let program = cx.default_global::<Programs>().of.entry(agent).or_default();
    program.waits.push(Box::new(then));
    if std::mem::replace(&mut program.looks, true) {
        return;
    }
    let known = program.here.clone();
    let (tx, rx) = async_channel::bounded(1);
    if cfg!(test) {
        // A test says what is installed ([`say`]): the program here is the user's.
        let _ = tx.try_send(known);
    } else {
        // A thread of its own: a program on a drive out of reach would hold the others up.
        let asks = move || drop(tx.send_blocking(look_here(agent, known)));
        if let Err(e) = thread::Builder::new().name("agent-version".into()).spawn(asks) {
            log::warn!("{agent}: its version was not asked: {e}");
        }
    }
    cx.spawn(async move |cx| {
        let here = rx.recv().await.ok().flatten();
        cx.update(|cx| looked(agent, here, cx));
    })
    .detach();
}

/// The look at `agent`'s program found `here`; `None`: it is gone, or says no version.
fn looked(agent: &'static str, here: Option<(Stamp, Version)>, cx: &mut App) {
    let programs = cx.global_mut::<Programs>();
    let program = programs.of.entry(agent).or_default();
    program.looks = false;
    let waits = std::mem::take(&mut program.waits);
    let is_new = program.here != here;
    let version = here.as_ref().map(|(_, version)| *version);
    program.here = here;
    if let (true, Some(file)) = (is_new, programs.file.clone()) {
        let text = written(&programs.of).to_string();
        let write = async move {
            // One that cannot be written costs a question at the next start.
            if let Err(e) = write_atomic(&file, text.as_bytes()) {
                log::info!("agents' versions: not kept: {e}");
            }
        };
        cx.background_executor().spawn(write).detach();
    }
    if let Some(version) = version {
        waits.into_iter().for_each(|then| then(version, cx));
    }
}

/// Asks the program here, unless it is still the file that said `known`. Blocks for up to
/// [`SAYS_WITHIN`].
fn look_here(agent: &str, known: Option<(Stamp, Version)>) -> Option<(Stamp, Version)> {
    let command = trunkr_core::agents::find(agent)?.commands.iter();
    let (program, env) = command.copied().find_map(|c| crate::agents::run_alone(c, Vec::new()))?;
    let stamp = Stamp::of(program.clone())?;
    if let Some(known) = known.filter(|(was, _)| *was == stamp) {
        return Some(known);
    }
    let folder = program.parent()?.to_path_buf();
    let launch = Launch { program, args: vec!["--version".to_owned()] };
    Some((stamp, says(&launch, &folder, &env)?))
}

/// What the program of `launch` says its version is; it has ended by then, with all it started.
fn says(launch: &Launch, folder: &Path, env: &[(String, Option<String>)]) -> Option<Version> {
    let asked = match spawn(launch, folder, env) {
        Ok(asked) => asked,
        Err(e) => {
            log::info!("an agent's version: it did not start: {e}");
            return None;
        }
    };
    let until = Instant::now() + SAYS_WITHIN;
    while Instant::now() < until {
        match asked.events.try_recv() {
            Ok(Io::Line(line)) => {
                if let Some(version) = Version::said(&line) {
                    return Some(version);
                }
            }
            Ok(Io::Exited(_)) | Err(TryRecvError::Closed) => return None,
            Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(20)),
        }
    }
    None
}

/// The registry to ask. None in a test, and in a trial run only the one it names: neither goes to a
/// real server.
fn registry() -> Option<String> {
    if cfg!(test) {
        return None;
    }
    if trunkr_config::paths::replaced_home().is_some() {
        return std::env::var(REGISTRY_VAR).ok();
    }
    Some(rules::REGISTRY.to_owned())
}

/// Asks what the newest version of `agent` is, unless that was asked lately: for a page that shows
/// it and is looked at now.
pub fn ask_newest(agent: &'static str, cx: &mut App) {
    let Some((maker, registry)) = maker(agent).zip(registry()) else { return };
    let now = mono_ms();
    let program = cx.default_global::<Programs>().of.entry(agent).or_default();
    let fresh = if program.newest.is_some() { NEWEST_MS } else { NO_ANSWER_MS };
    if program.asked.is_some_and(|(at, waits)| waits || now.saturating_sub(at) < fresh) {
        return;
    }
    program.asked = Some((now, true));
    let address = maker.address(&registry);
    let (tx, rx) = async_channel::bounded(1);
    let asks = move || {
        let answer = HttpFetch::new().text(&address, MAX_ANSWER);
        let _ = tx.send_blocking(answer.as_deref().and_then(rules::newest));
    };
    if let Err(e) = thread::Builder::new().name("agent-newest".into()).spawn(asks) {
        log::warn!("{agent}: its newest version was not asked: {e}");
    }
    cx.spawn(async move |cx| {
        let newest = rx.recv().await.ok().flatten();
        cx.update_global::<Programs, _>(|programs, _| {
            let program = programs.of.entry(agent).or_default();
            program.asked = Some((mono_ms(), false));
            // No answer leaves what is known.
            program.newest = newest.or(program.newest);
        });
    })
    .detach();
}

/// Calls `on` whenever something of it is known anew.
pub fn observe<T: 'static>(
    cx: &mut gpui::Context<T>,
    on: impl FnMut(&mut T, &mut gpui::Context<T>) + 'static,
) -> gpui::Subscription {
    cx.default_global::<Programs>();
    cx.observe_global::<Programs>(on)
}

/// What a test says is installed, and the newest.
#[cfg(test)]
pub fn say(agent: &'static str, here: &str, newest: Option<&str>, cx: &mut App) {
    let stamp = Stamp { path: agent.into(), size: 1, changed: 1 };
    let program = Program {
        here: Version::parse(here).map(|version| (stamp, version)),
        newest: newest.and_then(Version::parse),
        ..Program::default()
    };
    cx.default_global::<Programs>().of.insert(agent, program);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN a program was asked THEN the next start has its word without asking, and a file that
    /// does not read is none.
    #[test]
    fn what_a_program_said_is_kept() {
        let stamp = Stamp { path: "/usr/bin/claude".into(), size: 12, changed: 34 };
        let here = Some((stamp, Version::parse("2.1.310").unwrap()));
        let of = HashMap::from([
            ("claude", Program { here: here.clone(), ..Program::default() }),
            ("codex", Program::default()),
        ]);
        let kept = written(&of);
        assert_eq!(read(&kept["claude"]), here);
        assert_eq!(read(&kept["codex"]), None);
        assert_eq!(read(&json!({"path": "x", "size": 1, "changed": 2, "version": "x"})), None);
    }

    /// WHEN a program is another file THEN its stamp is another one.
    #[test]
    fn a_new_file_has_another_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("claude");
        std::fs::write(&file, "one").unwrap();
        let one = Stamp::of(file.clone()).unwrap();
        assert_eq!(Stamp::of(file.clone()).unwrap(), one);
        std::fs::write(&file, "another").unwrap();
        assert_ne!(Stamp::of(file.clone()).unwrap(), one);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(Stamp::of(file), None);
    }
}
