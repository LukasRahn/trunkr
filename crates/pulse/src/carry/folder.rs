//! What the agents keep under a project folder's name, once that has another one ([`Moves`]).
//!
//! Claude Code keeps a project's conversations and memory notes in a folder named after the project's
//! path, every sign of it a `-`: `shop.app` and `shop-app` have one, and `shop` looks like the beginning of
//! `shop-old`. So a folder of theirs goes along by its whole name or by what the conversations in it say
//! of theirs, never by how its name begins, and a conversation of a project that only looks alike stays.
//! Nothing is deleted and nothing written over: where the new name has something already, both are kept,
//! and [`Bucket`] knows what was whose, for the way back.
//!
//! In `.claude.json` and in Codex' `config.toml` the project's entry goes along, with what the user
//! allowed there. Codex' conversations name their folder inside, and are found by their id.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};
use trunkr_config::atomic::write_atomic;
use trunkr_core::folder_move::{Moves, Past};
use trunkr_core::workspace_files::same_file;

use super::{
    HEAD, LEFT, LOCK, PATIENCE, TRUSTED, begin_alike, change_config_within, entries, patient,
    with_end,
};
use crate::accounts::read_json;
use crate::memory::{MEMORY_INDEX, extract_cwd, mangle_project_dir, remove_index_entry};

const MEMORY: &str = "memory";
/// The servers the user added for a folder, in its entry.
const SERVERS: &str = "mcpServers";

/// A project folder of Claude Code's in one account that went over into another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bucket {
    from: PathBuf,
    to: PathBuf,
    /// What was in `to` before, by its place below: it stays there on the way back.
    was: BTreeSet<PathBuf>,
    /// What of that made room, and the name it has since.
    aside: Vec<(PathBuf, PathBuf)>,
    /// The notes that are in both.
    copied: BTreeSet<PathBuf>,
}

/// What [`move_buckets`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Carried {
    pub buckets: Vec<Bucket>,
    pub left: Left,
}

/// What could not go along, or not whole. It is where it was.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Left {
    pub conversations: usize,
    pub notes: usize,
}

impl Left {
    /// `names`: the files that stayed, by their place in a project folder. A conversation is one, whatever
    /// of it that is; the index of the notes is none.
    fn of(names: &[PathBuf]) -> Left {
        let first = |at: &Path| at.components().next().map(|it| PathBuf::from(it.as_os_str()));
        let (notes, rest): (Vec<_>, Vec<_>) = names.iter().partition(|at| at.starts_with(MEMORY));
        let talks: BTreeSet<PathBuf> = rest
            .into_iter()
            .filter(|at| is_conversation(at) || at.components().count() > 1)
            .filter_map(|at| Some(first(at)?.with_extension("")))
            .collect();
        let notes = notes.into_iter().filter(|at| !at.ends_with(MEMORY_INDEX)).count();
        Left { conversations: talks.len(), notes }
    }

    pub fn is_none(self) -> bool {
        self == Left::default()
    }
}

impl std::ops::AddAssign for Left {
    fn add_assign(&mut self, more: Left) {
        self.conversations += more.conversations;
        self.notes += more.notes;
    }
}

/// The folder a conversation began in, as its first rows name it.
fn its_folder(log: &Path) -> Option<String> {
    let mut head = Vec::new();
    File::open(log).ok()?.take(HEAD).read_to_end(&mut head).ok()?;
    extract_cwd(&String::from_utf8_lossy(&head))
}

fn is_log(name: &Path) -> bool {
    name.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
}

/// Whether `at`, in a project folder, is a conversation of its own and not a subagent's.
fn is_conversation(at: &Path) -> bool {
    is_log(at) && at.components().count() == 1
}

fn same_name(a: &str, b: &str) -> bool {
    if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b }
}

/// Claude Code's conversations and memory notes of the folders in `moves` go to where it looks for them
/// under the new names, in each of `accounts` (their folders). `known` are the folders in them the app
/// knows of, which may have notes and no conversation: the checkouts and where panes started. A
/// conversation from before an earlier rename names the folder as it was then, which `past` knows. Where
/// one of `undone` went ([`Bucket::undo`]) there is only what was there before it: that stays. Done
/// again, it finds nothing left. Blocks.
pub fn move_buckets(
    accounts: &[PathBuf],
    moves: &Moves,
    known: &[String],
    past: &Past,
    undone: &[Bucket],
) -> Carried {
    let mut done = Carried::default();
    let own = moves.folders().map(|(folder, _)| folder);
    let names = |folder: String| {
        Some((mangle_project_dir(&folder), mangle_project_dir(&moves.to(&folder)?)))
    };
    let known: Vec<_> = known.iter().cloned().chain(own).filter_map(names).collect();
    let mut patience = PATIENCE;
    let mut seen = BTreeSet::new();
    for account in accounts {
        let projects = account.join("projects");
        // Two accounts may keep them in one place.
        if !seen.insert(fs::canonicalize(&projects).unwrap_or_else(|_| projects.clone())) {
            continue;
        }
        let all: Vec<_> = entries(&projects).filter(|(_, meta)| meta.is_dir()).collect();
        for (name, _) in all {
            let Some(name) = name.to_str() else { continue };
            let from = projects.join(name);
            if undone.iter().any(|bucket| bucket.to == from) {
                continue;
            }
            let Some(goes) = Goes::of(&from, name, moves, &known, past) else { continue };
            // `shop.app` and `shop-app` have one name.
            if goes.to == name {
                continue;
            }
            let to = projects.join(&goes.to);
            let bucket = goes.over(&from, &to, &mut patience, &mut done.left);
            done.buckets.extend(bucket);
        }
    }
    done
}

/// What of a project folder goes along.
struct Goes {
    /// The name of the folder it goes to.
    to: String,
    /// Conversations of a folder that only looks alike: they stay, and so do its notes, of which the
    /// other one gets a copy.
    stay: Vec<PathBuf>,
}

impl Goes {
    /// `None`: nothing in `from`, called `name`, is of one of the folders.
    fn of(
        from: &Path,
        name: &str,
        moves: &Moves,
        known: &[(String, String)],
        past: &Past,
    ) -> Option<Goes> {
        let mut to = None;
        let mut stay = Vec::new();
        let logs = entries(from).filter(|(log, meta)| meta.is_file() && is_log(Path::new(log)));
        for (log, _) in logs {
            let Some(folder) = its_folder(&from.join(&log)) else { continue };
            // One that names neither is where Claude Code looks for it all the same.
            let now = past.now(&folder, 0);
            let its = [folder, now].into_iter().find(|it| same_name(&mangle_project_dir(it), name));
            let Some(its) = its else { continue };
            match moves.to(&its) {
                Some(new) => to = Some(mangle_project_dir(&new)),
                None => stay.push(PathBuf::from(log)),
            }
        }
        let known = known.iter().find(|(old, _)| same_name(old, name)).map(|(_, new)| new.clone());
        let to = to.or_else(|| known.filter(|_| stay.is_empty()))?;
        Some(Goes { to, stay })
    }

    /// It goes from `from` to `to`; `left` counts what could not.
    fn over(
        &self,
        from: &Path,
        to: &Path,
        patience: &mut Duration,
        left: &mut Left,
    ) -> Option<Bucket> {
        let mut bucket = Bucket::new(from, to);
        let there = fs::symlink_metadata(to).is_ok() && !same_file(from, to);
        if self.stay.is_empty() && !there && patient(patience, || fs::rename(from, to)).is_ok() {
            return Some(bucket);
        }
        // One by one: another folder's are in either of them, or something holds one of the files.
        bucket.was = listed(to);
        let mut went = false;
        let mut behind = Vec::new();
        let stays = |at: &Path| {
            let session =
                at.components().next().map(|part| Path::new(&part).with_extension("jsonl"));
            session.is_some_and(|session| self.stay.contains(&session))
        };
        for at in listed(from).into_iter().filter(|at| !stays(at)) {
            // Both have the notes then: nobody can tell whose they are.
            let copied = at.starts_with(MEMORY) && !self.stay.is_empty();
            match bucket.put(&at, copied, patience) {
                Ok(put) => went |= put,
                Err(e) => {
                    log::warn!("something of a renamed project stayed where it was: {e}");
                    behind.push(at);
                }
            }
        }
        *left += Left::of(&behind);
        remove_empty(from);
        went.then_some(bucket)
    }
}

/// The files below `folder`, by their place in it. A link is a file, never followed.
fn listed(folder: &Path) -> BTreeSet<PathBuf> {
    fn add(root: &Path, at: &Path, all: &mut BTreeSet<PathBuf>) {
        for (name, meta) in entries(&root.join(at)) {
            let at = at.join(name);
            if meta.is_dir() {
                add(root, &at, all);
            } else {
                all.insert(at);
            }
        }
    }
    let mut all = BTreeSet::new();
    add(folder, Path::new(""), &mut all);
    all
}

/// Deletes `folder` and those in it, as far as nothing is in them.
fn remove_empty(folder: &Path) {
    for (name, _) in entries(folder).filter(|(_, meta)| meta.is_dir()) {
        remove_empty(&folder.join(name));
    }
    let _ = fs::remove_dir(folder);
}

/// A name beside `file` nobody has, which no agent reads.
fn free_beside(file: &Path) -> PathBuf {
    let ends =
        std::iter::once(".replaced".to_owned()).chain((2..).map(|n| format!(".replaced-{n}")));
    let mut names = ends.map(|end| with_end(file, &end));
    names.find(|name| fs::symlink_metadata(name).is_err()).unwrap_or_default()
}

impl Bucket {
    /// What it was called and what it is called now, for what the app kept under that name.
    pub fn names(&self) -> Option<(&str, &str)> {
        Some((self.from.file_name()?.to_str()?, self.to.file_name()?.to_str()?))
    }

    fn new(from: &Path, to: &Path) -> Bucket {
        let (was, copied) = (BTreeSet::new(), BTreeSet::new());
        Bucket { from: from.into(), to: to.into(), was, aside: Vec::new(), copied }
    }

    /// The file `at` of the one is in the other: moved, or `copied`. What is there under its name makes
    /// room, unless it holds all of it already: then nothing is done, and the answer is no.
    fn put(&mut self, at: &Path, copied: bool, patience: &mut Duration) -> io::Result<bool> {
        let (from, to) = (self.from.join(at), self.to.join(at));
        if fs::symlink_metadata(&to).is_ok() {
            if holds(&to, &from, is_log(at)) {
                return Ok(false);
            }
            let aside = free_beside(&to);
            let theirs = fs::read_to_string(&to).ok();
            patient(patience, || fs::rename(&to, &aside))?;
            let name = aside.strip_prefix(&self.to).unwrap_or(&aside).to_path_buf();
            if let Err(e) = bring(&from, &to, copied, patience) {
                let _ = fs::rename(&aside, &to);
                return Err(e);
            }
            self.was.remove(at);
            self.was.insert(name.clone());
            self.aside.push((at.to_path_buf(), name));
            // The notes that were there stay in the index Claude Code reads.
            if at == Path::new(MEMORY).join(MEMORY_INDEX)
                && let Some(theirs) = theirs
            {
                join_index(&to, &theirs);
            }
        } else {
            to.parent().map_or(Ok(()), fs::create_dir_all)?;
            bring(&from, &to, copied, patience)?;
        }
        if copied {
            self.copied.insert(at.to_path_buf());
        }
        Ok(true)
    }

    /// Everything goes back to where it came from, with what was added since; what was there before stays.
    /// What could not. Blocks.
    pub fn undo(&self) -> Left {
        let mut patience = PATIENCE;
        let there = fs::symlink_metadata(&self.from).is_ok() && !same_file(&self.from, &self.to);
        let whole = self.was.is_empty() && !there;
        if whole && patient(&mut patience, || fs::rename(&self.to, &self.from)).is_ok() {
            return Left::default();
        }
        let mut back = Bucket::new(&self.to, &self.from);
        let mut behind = Vec::new();
        for at in listed(&self.to).into_iter().filter(|at| !self.was.contains(at)) {
            match back.put(&at, false, &mut patience) {
                // The one it is a copy of is there.
                Ok(false) if self.copied.contains(&at) => _ = fs::remove_file(self.to.join(&at)),
                Ok(_) => {}
                Err(e) => {
                    log::warn!("something of a renamed project did not go back: {e}");
                    behind.push(at);
                }
            }
        }
        // The index told of the notes that stay here.
        let index = self.from.join(MEMORY).join(MEMORY_INDEX);
        if let Ok(text) = fs::read_to_string(&index) {
            let names = self.was.iter().filter(|at| at.starts_with(MEMORY));
            let names = names.filter_map(|at| at.file_name()?.to_str());
            let gone = names.filter(|name| !self.from.join(MEMORY).join(name).exists());
            let own = gone.fold(text.clone(), |text, name| remove_index_entry(&text, name));
            if own != text {
                let _ = write_atomic(&index, own.as_bytes());
            }
        }
        for (was, now) in &self.aside {
            let (was, now) = (self.to.join(was), self.to.join(now));
            if fs::symlink_metadata(&was).is_err() {
                let _ = fs::rename(now, was);
            }
        }
        remove_empty(&self.to);
        Left::of(&behind)
    }
}

fn bring(from: &Path, to: &Path, copied: bool, patience: &mut Duration) -> io::Result<()> {
    patient(patience, || match copied {
        true => fs::copy(from, to).map(|_| ()),
        false => fs::rename(from, to),
    })
}

/// Whether the file `there` holds all that `file` does: the same, or for a conversation (`log`) one that
/// goes on from it.
fn holds(there: &Path, file: &Path, log: bool) -> bool {
    let size = |file: &Path| fs::metadata(file).map(|meta| meta.len()).ok();
    let (Some(its), Some(own)) = (size(there), size(file)) else { return false };
    (its == own || (log && its > own)) && begin_alike(there, file).unwrap_or(false)
}

/// The rows of `theirs` that the index `file` has not, behind its own.
fn join_index(file: &Path, theirs: &str) {
    let Ok(own) = fs::read_to_string(file) else { return };
    let row = |line: &&str| line.trim_start().starts_with(['-', '*']) && line.contains("](");
    let more: Vec<&str> =
        theirs.lines().filter(row).filter(|line| !own.lines().any(|own| own == *line)).collect();
    if !more.is_empty() {
        let text = format!("{}\n{}\n", own.trim_end(), more.join("\n"));
        if let Err(e) = write_atomic(file, text.as_bytes()) {
            log::warn!("the index of the memory notes was not joined: {e}");
        }
    }
}

/// The entries of the folders in `moves` in `file`, a `.claude.json`, are under the new names: what the
/// user allowed there, the servers they added, and that they trust it. What an entry of that name had
/// already, of a folder before, fills only what this one has not, and never its trust. Under Claude Code's
/// own lock, and nothing is written where nothing changes.
pub fn move_project_entry(file: &Path, moves: &Moves) -> io::Result<()> {
    change_projects(file, moves, moved_entries)
}

/// [`move_project_entry`] where nobody can tell whether the new names are the same folders: the servers the
/// user added are there too, and what they allowed is asked anew. The entries of before stay.
pub fn copy_project_servers(file: &Path, moves: &Moves) -> io::Result<()> {
    change_projects(file, moves, |mut all, moves| {
        let own = all.iter().filter_map(|(key, entry)| {
            let servers = entry.get(SERVERS)?.as_object().filter(|it| !it.is_empty())?;
            Some((moves.to(key).filter(|new| new != key)?, servers.clone()))
        });
        for (key, servers) in own.collect::<Vec<_>>() {
            let same = |other: &&String| trunkr_core::home::same_path(other, &key, cfg!(windows));
            let key = all.keys().find(same).cloned().unwrap_or(key);
            let Some(entry) = all.entry(key).or_insert_with(|| json!({})).as_object_mut() else {
                continue;
            };
            let there = entry.entry(SERVERS).or_insert_with(|| json!({})).as_object_mut();
            let Some(there) = there else { continue };
            for (name, server) in servers {
                there.entry(name).or_insert(server);
            }
        }
        all
    })
}

fn change_projects(
    file: &Path,
    moves: &Moves,
    change: impl FnOnce(Map<String, Value>, &Moves) -> Map<String, Value>,
) -> io::Result<()> {
    let goes = |config: &Value| {
        let projects = config.get("projects").and_then(Value::as_object);
        projects.is_some_and(|all| all.keys().any(|key| is_new(moves, key)))
    };
    if !read_json(file).is_some_and(|config| goes(&config)) {
        return Ok(());
    }
    // A link (into a dotfiles repo) stays a link: the file it points at is written.
    // The agents that were ended for the move may have left their lock.
    change_config_within(LEFT + LOCK, &fs::canonicalize(file)?, |config| {
        if let Some(Value::Object(projects)) = config.get_mut("projects") {
            *projects = change(std::mem::take(projects), moves);
        }
    })
}

/// Whether `key` has another name after `moves`.
fn is_new(moves: &Moves, key: &str) -> bool {
    moves.to(key).is_some_and(|new| new != key)
}

fn moved_entries(all: Map<String, Value>, moves: &Moves) -> Map<String, Value> {
    let (mut went, mut rest) = (Vec::new(), Map::new());
    for (key, entry) in all {
        match moves.to(&key).filter(|new| *new != key) {
            Some(new) => went.push((new, entry)),
            None => _ = rest.insert(key, entry),
        }
    }
    for (key, mut entry) in went {
        let same = |other: &&String| trunkr_core::home::same_path(other, &key, cfg!(windows));
        let there = rest.keys().find(same).cloned();
        let there = there.and_then(|there| rest.shift_remove(&there));
        if let (Value::Object(entry), Some(Value::Object(there))) = (&mut entry, there) {
            let more = there.into_iter().filter(|(field, _)| field != TRUSTED);
            for (field, value) in more {
                entry.entry(field).or_insert(value);
            }
        }
        rest.insert(key, entry);
    }
    rest
}

#[cfg(test)]
mod tests;
