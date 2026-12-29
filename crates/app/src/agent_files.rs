//! The Library's servers in the files some agents read theirs from ([`trunkr_core::mcp_targets`]:
//! Codex's `config.toml`, Gemini CLI's `settings.json`): where those are, what they hold beside
//! what they should, and their writing.
//!
//! A file is the user's. It is written once the user said yes to it for that agent
//! ([`ALLOWED_KEY`], on this device alone), and from then on in the very click that changes what the
//! agent is to have; never at a start, after a sync or in the background. Only the user's own home
//! is written into: an account's folder gets Codex's file from there at each start.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use gpui::App;
use serde_json::{Value, json};
use trunkr_askpass::service::app_helper;
use trunkr_config::atomic::write_atomic;
use trunkr_config::paths::home_dir;
use trunkr_core::home::short_path;
use trunkr_core::library_scope::Scope;
use trunkr_core::mcp_library::Server;
use trunkr_core::mcp_targets::{
    ALLOWED_KEY, AgentFile, FILES, file_of, named, without_ours, written,
};

use crate::helpers::Program;

/// Where the files are, and the helper they name.
#[derive(Clone)]
struct Places {
    /// The user's home.
    home: PathBuf,
    codex: PathBuf,
    gemini: PathBuf,
    helper: Option<PathBuf>,
}

#[cfg(test)]
impl gpui::Global for Places {}

#[cfg(test)]
pub fn use_places(cx: &mut App, home: &Path) {
    let helper = Some(home.join("trunkr-askpass"));
    let (codex, gemini) = (home.join(".codex"), home.join(".gemini"));
    cx.set_global(Places { home: home.into(), codex, gemini, helper });
}

fn places(_cx: &App) -> Option<Places> {
    #[cfg(test)]
    if let Some(places) = _cx.try_global::<Places>() {
        return Some(places.clone());
    }
    users_places()
}

fn users_places() -> Option<Places> {
    let (home, homes) = (home_dir()?, crate::agents::system_homes());
    Some(Places { home, codex: homes.codex, gemini: homes.gemini, helper: app_helper() })
}

/// The user's home folder; in a test the one of its own.
pub fn home(cx: &App) -> Option<PathBuf> {
    places(cx).map(|places| places.home)
}

impl Places {
    fn of(&self, file: &AgentFile) -> PathBuf {
        let folder = if file.agent == "gemini" { &self.gemini } else { &self.codex };
        folder.join(file.file)
    }

    /// `file` as a line names it: `~/.codex/config.toml`.
    fn shown(&self, file: &AgentFile) -> String {
        short_path(&self.of(file).to_string_lossy(), &self.home.to_string_lossy(), cfg!(windows))
    }

    fn helper(&self) -> Result<&str, String> {
        let helper = self.helper.as_deref().and_then(Path::to_str);
        helper.ok_or_else(|| crate::helpers::missing(Program::Tools.file()))
    }
}

/// The file `agent` reads its servers from, as a line names it.
pub fn shown(cx: &App, agent: &str) -> Option<String> {
    Some(places(cx)?.shown(trunkr_core::mcp_targets::file_of(agent)?))
}

/// The user's yes for `agent`'s file.
pub fn allowed(cx: &App, agent: &str) -> bool {
    let list = crate::config::settings(cx).and_then(|s| s.get(ALLOWED_KEY)?.as_array());
    list.is_some_and(|list| list.iter().any(|a| a.as_str() == Some(agent)))
}

fn put_allowed(cx: &mut App, change: impl Fn(&mut Vec<Value>)) {
    crate::config::update(cx, |config| {
        let mut next = config.clone();
        if let Some(settings) = next.get_mut("settings").and_then(Value::as_object_mut) {
            let list = settings.get(ALLOWED_KEY).and_then(Value::as_array);
            let mut list = list.cloned().unwrap_or_default();
            change(&mut list);
            settings.insert(ALLOWED_KEY.into(), json!(list));
        }
        next
    });
}

/// The Library is looked at for the first time: an agent whose file has entries of Trunkr's was
/// said yes to before there was a question.
pub fn first_look(cx: &mut App) {
    let settings = crate::config::settings(cx);
    if settings.is_none_or(|s| s.get(ALLOWED_KEY).is_some()) {
        return;
    }
    let Some(places) = places(cx) else { return };
    let had = |file: &&AgentFile| {
        let text = text_at(&places.of(file)).unwrap_or_default();
        file.has_ours(&text)
            || file.agent == "codex"
                && places
                    .helper()
                    .is_ok_and(|h| trunkr_core::agent_tools::codex_config_has(&text, h))
    };
    let had: Vec<Value> = FILES.iter().filter(had).map(|file| json!(file.agent)).collect();
    put_allowed(cx, |list| *list = had.clone());
}

/// An agent's file as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub agent: &'static str,
    /// The agent's name.
    pub name: &'static str,
    /// The file as a line names it: `~/.codex/config.toml`.
    pub shown: String,
    pub allowed: bool,
    /// The Library has a server for it.
    pub wanted: bool,
    pub holds: Holds,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Holds {
    /// What it should.
    All { taken: Vec<String> },
    /// Something else.
    Old { taken: Vec<String> },
    /// It could not be read, or there is no helper to name in it: why.
    Unread(String),
}

impl Seen {
    /// The agent has what the Library says it should.
    pub fn current(&self) -> bool {
        self.allowed && matches!(self.holds, Holds::All { .. })
    }

    /// The agent has another server of its own named `id`, which stays.
    pub fn has_another(&self, id: &str) -> bool {
        match &self.holds {
            Holds::All { taken } | Holds::Old { taken } => taken.iter().any(|t| t == id),
            Holds::Unread(_) => false,
        }
    }
}

/// The files as they are, against what `servers` say they should hold.
pub fn look(cx: &App, servers: &[Server]) -> Vec<Seen> {
    let Some(places) = places(cx) else { return Vec::new() };
    let seen = |file: &AgentFile| {
        let (path, ids) = (places.of(file), named(servers, file.agent));
        let change =
            places.helper().and_then(|helper| written(file, &text_at(&path)?, helper, &ids));
        Seen {
            agent: file.agent,
            name: file.name,
            shown: places.shown(file),
            allowed: allowed(cx, file.agent),
            wanted: !ids.is_empty(),
            holds: match change {
                Ok(change) if change.text.is_none() => Holds::All { taken: change.taken },
                Ok(change) => Holds::Old { taken: change.taken },
                Err(why) => Holds::Unread(why),
            },
        }
    };
    FILES.iter().map(seen).collect()
}

/// The agents here that get `scope`'s server only through a file of their own the user has not said
/// yes to yet: each with its name and that file, as a line names it.
pub fn unasked(cx: &App, scope: &Scope) -> Vec<(&'static AgentFile, String)> {
    let Some(places) = places(cx) else { return Vec::new() };
    let here =
        |file: &&AgentFile| crate::agents::found(cx).iter().any(|(def, _)| def.id == file.agent);
    let new = |file: &&AgentFile| scope.for_agent(file.agent) && !allowed(cx, file.agent);
    let files = FILES.iter().filter(here).filter(new);
    files.map(|file| (file, places.shown(file))).collect()
}

/// The user's yes: `agent`'s file may be written from now on, and is at once.
pub fn allow(cx: &mut App, agent: &str) {
    put_allowed(cx, |list| {
        if !list.iter().any(|a| a.as_str() == Some(agent)) {
            list.push(json!(agent));
        }
    });
    write_again(cx, agent);
}

/// `agent`'s file is made what it should be, on the user's click. Why it could not be is what a
/// look at it says next.
pub fn write_again(cx: &App, agent: &str) {
    let servers = crate::mcp_library::servers(cx);
    if let Some(file) = file_of(agent).filter(|file| allowed(cx, file.agent)) {
        put(cx, file, &named(&servers, agent)).unwrap_or_else(|why| log::warn!("library: {why}"));
    }
}

/// The user's click made `after` of the servers that were `before`: written where that changes
/// what an agent is to have.
pub fn follow(cx: &App, before: &[Server], after: &[Server]) {
    for file in &FILES {
        if named(before, file.agent) != named(after, file.agent) {
            write_again(cx, file.agent);
        }
    }
}

/// The user takes the yes back: Trunkr's entries go, then the yes. `Err`: they could not, and
/// nothing changed.
pub fn withdraw(cx: &mut App, agent: &str) -> Result<(), String> {
    if let Some(file) = file_of(agent) {
        put(cx, file, &[])?;
    }
    put_allowed(cx, |list| list.retain(|a| a.as_str() != Some(agent)));
    Ok(())
}

fn put(cx: &App, file: &AgentFile, ids: &[String]) -> Result<(), String> {
    let places = places(cx).ok_or("No home folder")?;
    let helper = places.helper()?;
    let change = |now: &str| Ok(written(file, now, helper, ids)?.text);
    rewrite(&places.of(file), &file.called(), change).map(|_| ())
}

/// The app leaves this computer: its entries go out of the user's files, those of its tools too,
/// where they start this app's helper or a program that is not there any more. A file that is not
/// what it should be stays as it is, and nothing that goes wrong here holds the uninstall up.
pub fn leave() {
    if let Some(places) = users_places() {
        leave_in(&places);
    }
}

fn leave_in(places: &Places) {
    let own = places.helper.as_ref().and_then(|helper| fs::canonicalize(helper).ok());
    let goes = |program: &str| {
        let program = Path::new(program);
        let there = program.try_exists().unwrap_or(true);
        let is_own = || own.is_some() && fs::canonicalize(program).ok() == own;
        program.is_absolute() && (!there || is_own())
    };
    for file in &FILES {
        let change = |now: &str| Ok(without_ours(file, now, goes));
        if let Err(why) = rewrite(&places.of(file), &file.called(), change) {
            eprintln!("{why}");
        }
    }
}

/// What the file at `path` holds; nothing where there is none.
fn text_at(path: &Path) -> Result<String, String> {
    if fs::symlink_metadata(path).is_ok() && !path.exists() {
        return Err(format!("{} is a link to nothing: left as it is", name_of(path)));
    }
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => {
            log::warn!("{}: {e}", path.display());
            Err(format!("{} could not be read: left as it is", name_of(path)))
        }
    }
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Makes of the text of an agent's file at `path` (`called` in a message) what `change` makes of
/// it, whole or not at all; whether it did anything. A link (dotfiles) stays one: its target is
/// written, and one that leads nowhere is not touched. The agent writes the file too: what was
/// changed is what is there right before the write, or the change is made anew, once. No copy of
/// the former text is kept, as it can hold the user's keys.
pub fn rewrite(
    path: &Path,
    called: &str,
    change: impl Fn(&str) -> Result<Option<String>, String>,
) -> Result<bool, String> {
    let mut now = text_at(path)?;
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    // The message is one short sentence; the OS's error goes to the log.
    let failed = |e: io::Error| {
        log::warn!("{}: {e}", target.display());
        format!("{called} could not be written")
    };
    for _ in 0..2 {
        let Some(next) = change(&now)? else { return Ok(false) };
        if let Some(dir) = target.parent() {
            fs::create_dir_all(dir).map_err(failed)?;
        }
        let there = text_at(path)?;
        if there == now {
            return write_atomic(&target, next.as_bytes()).map(|()| true).map_err(failed);
        }
        now = there;
    }
    Err(format!("{called} is being changed by something else: try again"))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn a_file_that_changes_meanwhile_is_changed_as_it_is_then() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("made").join("settings.json");
        let add = |now: &str| Ok((!now.contains('x')).then(|| format!("{now}x")));
        assert_eq!(rewrite(&file, "It", add), Ok(true), "its folder is made with it");
        assert_eq!(rewrite(&file, "It", add), Ok(false));
        assert_eq!(fs::read_to_string(&file).unwrap(), "x");
        // The agent writes its file between the read and the write.
        let turn = Cell::new(0);
        let raced = |now: &str| {
            turn.set(turn.get() + 1);
            if turn.get() == 1 {
                fs::write(&file, "theirs ").unwrap();
            }
            Ok(Some(format!("{now}ours")))
        };
        assert_eq!(rewrite(&file, "It", raced), Ok(true));
        assert_eq!(fs::read_to_string(&file).unwrap(), "theirs ours");
        // Again and again: it is left to the other.
        let always = |now: &str| {
            turn.set(turn.get() + 1);
            fs::write(&file, format!("{}", turn.get())).unwrap();
            Ok(Some(format!("{now}ours")))
        };
        assert!(rewrite(&file, "It", always).unwrap_err().contains("try again"));
        assert!(!fs::read_to_string(&file).unwrap().contains("ours"));
        let left: Vec<_> = fs::read_dir(file.parent().unwrap()).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "a file was left beside it");
    }

    /// The app leaves: the files are the user's own again, but for what another Trunkr that is
    /// still there has in them, and one that does not read stays as it is.
    #[test]
    fn an_app_that_leaves_takes_its_entries_along() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let (helper, other) = (at("trunkr-askpass"), at("other-askpass"));
        fs::write(&helper, "").unwrap();
        fs::write(&other, "").unwrap();
        let (home, codex, gemini) = (at("home"), at("codex"), at("gemini"));
        let places = Places { home, codex, gemini, helper: Some(helper.clone()) };
        let mine = "model = \"m\"\n\n[mcp_servers.mine]\ncommand = \"x\"\n\n# the end\n";
        let with = |text: &str, helper: &Path, id: &str| {
            let helper = helper.to_str().unwrap();
            written(&FILES[0], text, helper, &[id.to_owned()]).unwrap().text.unwrap()
        };
        let entry = |program: &Path, id: &str| {
            let program = program.to_str().unwrap().replace('\\', "\\\\");
            let args = format!("args = [\"--mcp-run\", \"{id}\"]");
            format!("[mcp_servers.{id}]\ncommand = \"{program}\"\n{args}\n")
        };
        leave_in(&places);
        assert!(!places.codex.exists(), "nothing is made");
        fs::create_dir_all(&places.codex).unwrap();
        let file = places.of(&FILES[0]);
        let gone = entry(&at("gone-askpass"), "gone");
        fs::write(&file, with(mine, &helper, "git") + &gone).unwrap();
        leave_in(&places);
        assert_eq!(fs::read_to_string(&file).unwrap(), mine);
        for stays in [format!("{mine}{}", entry(&other, "git")), "[mcp_servers".to_owned()] {
            fs::write(&file, &stays).unwrap();
            leave_in(&places);
            assert_eq!(fs::read_to_string(&file).unwrap(), stays);
        }
    }

    /// A link stays one: its target is written; one that leads nowhere is not touched.
    #[cfg(unix)]
    #[test]
    fn a_link_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        let (file, link) = (dir.path().join("mine"), dir.path().join("config.toml"));
        fs::write(&file, "a").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert_eq!(rewrite(&link, "It", |now| Ok(Some(format!("{now}b")))), Ok(true));
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&file).unwrap(), "ab");
        fs::remove_file(&file).unwrap();
        let why = rewrite(&link, "It", |_| Ok(Some("b".into()))).unwrap_err();
        assert_eq!(why, "config.toml is a link to nothing: left as it is");
        assert!(!file.exists());
    }
}
