//! Skills of the Library in `~/.agents/skills`, the folder Codex, OpenCode and Gemini CLI read
//! skills from in every project: a copy of the installed one, made on the user's click.
//!
//! The folder is the user's. What is there already is never written over, and a copy is taken away
//! or renewed only while it is, file for file, what was copied: the skill keeps a digest of that in
//! the config (`shared`). A copy gathers beside the folder and is moved in whole.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use gpui::{App, Task};
use trunkr_config::format::parse;
use trunkr_core::library_items::{self as items, Installed, Kind};
use trunkr_core::names;

use crate::agent_files::home;
use crate::library_items::{
    OLD, PART, copy_folder, installed, leftovers, placing, save, sha256_hex, stamped,
};

/// The agents that read it, by their ids.
pub const READERS: [&str; 3] = ["codex", "opencode", "gemini"];

/// How the copy of a skill is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Copied {
    /// As it was made.
    Whole,
    /// Someone changed a file, or put one in or took one out.
    Changed,
    Gone,
}

fn folder(home: &Path) -> PathBuf {
    home.join(".agents").join("skills")
}

/// One digest of all files under `folder`, their names and what they hold. `None`: it cannot be
/// read, or has something else in it than files and folders.
fn digest(folder: &Path) -> Option<String> {
    let mut files = Vec::new();
    let mut todo = vec![(folder.to_path_buf(), String::new())];
    while let Some((dir, under)) = todo.pop() {
        for entry in fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let (kind, name) = (entry.file_type().ok()?, entry.file_name().into_string().ok()?);
            if kind.is_dir() {
                todo.push((entry.path(), format!("{under}{name}/")));
            } else if kind.is_file() {
                files.push((format!("{under}{name}"), sha256_hex(&fs::read(entry.path()).ok()?)));
            } else {
                return None;
            }
        }
    }
    files.sort();
    let mut list = String::new();
    for (name, sha) in files {
        let _ = writeln!(list, "{sha}  {name}");
    }
    Some(sha256_hex(list.as_bytes()))
}

/// How the copy of `skill` in `home` is; `None`: it has none.
fn copy_of(home: &Path, skill: &Installed) -> Option<Copied> {
    let sha = skill.shared.as_ref()?;
    let copy = folder(home).join(&skill.dir);
    Some(match fs::symlink_metadata(&copy) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Copied::Gone,
        // A link the user put there.
        Ok(there) if there.is_symlink() => Copied::Changed,
        _ if digest(&copy).as_ref() == Some(sha) => Copied::Whole,
        _ => Copied::Changed,
    })
}

/// Says in the log why the copy of a skill could not be made or taken away, and gives what the
/// user reads.
fn failed(said: &str) -> impl Fn(std::io::Error) -> String {
    move |e| {
        log::warn!("library: ~/.agents/skills: {e}");
        said.to_owned()
    }
}

const NOT_COPIED: &str = "It could not be copied";
const BUSY: &str = "Close the agents that use it, then try again";

/// The installed files of `skill` gathered beside the shared folder of `home`, and their digest.
fn gather(home: &Path, data: &Path, skill: &Installed) -> Result<(PathBuf, String), String> {
    let from = skill.folder(data);
    if !from.is_dir() {
        return Err("Its files are missing: install it again".into());
    }
    let shared = folder(home);
    fs::create_dir_all(&shared).map_err(failed(NOT_COPIED))?;
    // Where the folder really is, so that the move is one within a disk; not in it, where an agent
    // would find half a skill.
    let shared = fs::canonicalize(&shared).unwrap_or(shared);
    let staging = stamped(shared.parent().unwrap_or(&shared), &skill.dir, PART);
    let gathered = copy_folder(&from, &staging).map_err(failed(NOT_COPIED));
    let gathered = gathered.and_then(|()| digest(&staging).ok_or_else(|| NOT_COPIED.to_owned()));
    match gathered {
        Ok(sha) => Ok((staging, sha)),
        Err(why) => {
            let _ = fs::remove_dir_all(&staging);
            Err(why)
        }
    }
}

/// Copies the installed `skill` into the shared folder of `home`: the copy's digest. `Err`: why
/// not, and nothing changed.
fn put(home: &Path, data: &Path, skill: &Installed) -> Result<String, String> {
    let copy = folder(home).join(&skill.dir);
    let there = || fs::symlink_metadata(&copy).is_ok();
    let taken = || format!("~/.agents/skills/{} is already there", skill.dir);
    if there() {
        return Err(taken());
    }
    let _placing = placing();
    let (staging, sha) = gather(home, data, skill)?;
    let moved = if there() {
        Err(taken())
    } else {
        fs::rename(&staging, &copy).map_err(failed(NOT_COPIED))
    };
    if moved.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    moved.map(|()| sha)
}

/// Moves the copy of `skill`, which is whole, out of the shared folder.
fn move_out(home: &Path, skill: &Installed) -> Result<PathBuf, String> {
    let copy = folder(home).join(&skill.dir);
    let real = fs::canonicalize(folder(home)).unwrap_or_else(|_| folder(home));
    let old = stamped(real.parent().unwrap_or(&real), &skill.dir, OLD);
    // Windows moves no folder in which a program has a file open.
    fs::rename(&copy, &old).map_err(failed(BUSY))?;
    Ok(old)
}

/// Takes the copy of `skill` out of the shared folder of `home`, all of it or nothing. `Ok(false)`:
/// it is not what was copied any more, so it stays.
pub fn take_out(home: &Path, skill: &Installed) -> Result<bool, String> {
    match copy_of(home, skill) {
        None | Some(Copied::Gone) => Ok(true),
        Some(Copied::Changed) => Ok(false),
        Some(Copied::Whole) => {
            let old = move_out(home, skill)?;
            // What is left of it goes at the next start.
            let _ = fs::remove_dir_all(old);
            Ok(true)
        }
    }
}

/// The data folder `data` is about to be deleted, and with it what is known of the copies made of
/// its skills into `home`: each goes with it while it is what was copied, and so does what a copy
/// left beside the shared folder. One the user changed is theirs and stays.
pub fn leave(data: &Path, home: &Path) {
    for name in [names::CONFIG_FILE, names::OLD_CONFIG_FILE] {
        let config = fs::read_to_string(data.join(name)).ok().and_then(|text| parse(&text).ok());
        let settings = config.as_ref().and_then(|config| config.get("settings"));
        for skill in items::installed(settings, Kind::Skill) {
            if let Err(why) = take_out(home, &skill) {
                eprintln!("the copy of {} in ~/.agents/skills stays: {why}", skill.name);
            }
        }
    }
    for folder in leftovers(&home.join(".agents")) {
        let _ = fs::remove_dir_all(folder);
    }
}

/// The copy of `had` after an update of the skill to `now`, whose files are in place: the new files
/// where it was whole, else what it was. What to keep of it in the config.
pub fn renew(home: &Path, data: &Path, had: &Installed, now: &Installed) -> Option<String> {
    let sha = had.shared.clone();
    match copy_of(home, had)? {
        Copied::Gone => return None,
        Copied::Changed => return sha,
        Copied::Whole => {}
    }
    let _placing = placing();
    let renewed = gather(home, data, now).and_then(|(staging, new)| {
        let moved = move_out(home, had).and_then(|old| {
            let place = folder(home).join(&now.dir);
            if let Err(e) = fs::rename(&staging, place) {
                let _ = fs::rename(&old, folder(home).join(&had.dir));
                return Err(failed(NOT_COPIED)(e));
            }
            let _ = fs::remove_dir_all(old);
            Ok(new)
        });
        if moved.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        moved
    });
    renewed.ok().or(sha)
}

/// How the copies of the installed skills are, by the skills' ids; read on a thread of the executor.
pub fn look(cx: &App) -> Task<HashMap<String, Copied>> {
    let skills = installed(cx, Kind::Skill);
    let Some(home) = home(cx) else { return Task::ready(HashMap::new()) };
    cx.background_executor().spawn(async move {
        let copies = skills.into_iter().filter_map(|s| Some((copy_of(&home, &s)?, s.id)));
        copies.map(|(copied, id)| (id, copied)).collect()
    })
}

fn keep(cx: &mut App, id: &str, sha: Option<String>) {
    let mut skills = installed(cx, Kind::Skill);
    if let Some(skill) = skills.iter_mut().find(|s| s.id == id) {
        skill.shared = sha;
        save(cx, Kind::Skill, &skills);
    }
}

/// The user's Copy, or that they take the copy of skill `id` away again (`on` false): done off the
/// window's thread, then `said` hears what the row has to say of it, if anything.
pub fn share(
    cx: &mut App,
    id: &str,
    on: bool,
    said: impl FnOnce(Option<String>, &mut App) + 'static,
) {
    let skill = installed(cx, Kind::Skill).into_iter().find(|s| s.id == id);
    let folders = home(cx).zip(crate::config::data_dir(cx));
    let Some((skill, (home, data))) = skill.zip(folders) else { return };
    let id = skill.id.clone();
    let done = cx.background_executor().spawn(async move {
        match on {
            true => put(&home, &data, &skill).map(|sha| (Some(sha), None)),
            false => take_out(&home, &skill)
                .map(|gone| (None, (!gone).then(|| "You changed it: left in place".to_owned()))),
        }
    });
    cx.spawn(async move |cx| {
        let done = done.await;
        cx.update(|cx| match done {
            Ok((sha, words)) => {
                keep(cx, &id, sha);
                said(words, cx);
            }
            Err(why) => said(Some(why), cx),
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use trunkr_core::library_items::Item;

    use super::*;
    use crate::library_items::tests::{skill, tree};

    const FILES: [(&str, &str); 2] = [("SKILL.md", "---\nname: pdf\n---\nRead."), ("a/b.py", "1")];

    /// The skill `pdf` as it is installed in a data folder, with `files`.
    fn install(data: &Path, files: &[(&str, &str)]) -> Installed {
        let item: Item = skill(files);
        let installed = Installed::of(&item);
        let folder = installed.folder(data);
        let _ = fs::remove_dir_all(&folder);
        for (path, body) in files {
            let file = folder.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, body).unwrap();
        }
        installed
    }

    /// What is in `~/.agents` of `home`, beside the shared folder too.
    fn shared(home: &Path) -> Vec<String> {
        let mut all = tree(&home.join(".agents"));
        all.sort();
        all
    }

    const COPY: [&str; 2] = ["skills/pdf/SKILL.md", "skills/pdf/a/b.py"];

    #[test]
    fn a_copy_goes_again_only_while_it_is_what_was_copied() {
        let (home, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (home, data) = (home.path(), data.path());
        let mut pdf = install(data, &FILES);
        assert_eq!(copy_of(home, &pdf), None);
        pdf.shared = Some(put(home, data, &pdf).unwrap());
        assert_eq!(shared(home), COPY);
        assert_eq!(copy_of(home, &pdf), Some(Copied::Whole));
        assert_eq!(take_out(home, &pdf), Ok(true));
        assert_eq!(shared(home), [""; 0]);
        assert_eq!(copy_of(home, &pdf), Some(Copied::Gone));
        // A changed file, one more, one less: it is the user's now.
        let folder = folder(home).join("pdf");
        let changes: [fn(&Path); 3] = [
            |pdf| fs::write(pdf.join("SKILL.md"), "mine").unwrap(),
            |pdf| fs::write(pdf.join("a").join("mine.txt"), "").unwrap(),
            |pdf| fs::remove_file(pdf.join("a").join("b.py")).unwrap(),
        ];
        for change in changes {
            pdf.shared = Some(put(home, data, &pdf).unwrap());
            change(&folder);
            let there = shared(home);
            assert_eq!(copy_of(home, &pdf), Some(Copied::Changed));
            assert_eq!(take_out(home, &pdf), Ok(false));
            assert_eq!(shared(home), there);
            fs::remove_dir_all(&folder).unwrap();
        }
    }

    /// The data folder goes: its skills' copies go with it, but for one the user changed.
    #[test]
    fn the_copies_go_with_the_data_folder() {
        let (home, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (home, data) = (home.path(), data.path());
        let mut pdf = install(data, &FILES);
        for (name, changed) in [(names::CONFIG_FILE, false), (names::OLD_CONFIG_FILE, true)] {
            pdf.shared = Some(put(home, data, &pdf).unwrap());
            let skills = items::to_setting(std::slice::from_ref(&pdf));
            let mut settings = serde_json::Map::new();
            settings.insert(Kind::Skill.key().into(), skills);
            let config = serde_json::json!({"version": 4, "settings": settings}).to_string();
            fs::write(data.join(name), &config).unwrap();
            let theirs = folder(home).join("mine").join("SKILL.md");
            fs::create_dir_all(theirs.parent().unwrap()).unwrap();
            fs::write(&theirs, "mine").unwrap();
            if changed {
                fs::write(folder(home).join("pdf").join("SKILL.md"), "mine").unwrap();
            }
            leave(data, home);
            let left = if changed { COPY.len() } else { 0 };
            assert_eq!(shared(home).len(), left + 1, "{name}");
            assert!(theirs.is_file());
            assert_eq!(fs::read_to_string(data.join(name)).unwrap(), config);
            fs::remove_file(data.join(name)).unwrap();
        }
        // A data folder without a config, or without a skill.
        leave(&data.join("none"), home);
    }

    #[test]
    fn what_is_there_already_is_never_written_over() {
        let (home, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (home, data) = (home.path(), data.path());
        let pdf = install(data, &FILES);
        let theirs = folder(home).join("pdf");
        fs::create_dir_all(&theirs).unwrap();
        let why = "~/.agents/skills/pdf is already there";
        assert_eq!(put(home, data, &pdf).unwrap_err(), why, "an empty folder counts too");
        fs::write(theirs.join("SKILL.md"), "mine").unwrap();
        assert_eq!(put(home, data, &pdf).unwrap_err(), why);
        assert_eq!(shared(home), ["skills/pdf/SKILL.md"]);
        assert_eq!(fs::read_to_string(theirs.join("SKILL.md")).unwrap(), "mine");
        fs::remove_dir_all(&theirs).unwrap();
        fs::remove_dir_all(pdf.folder(data)).unwrap();
        assert!(put(home, data, &pdf).unwrap_err().contains("missing"));
        assert_eq!(shared(home), [""; 0]);
    }

    #[test]
    fn an_update_renews_a_copy_that_is_whole() {
        let (home, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (home, data) = (home.path(), data.path());
        let mut had = install(data, &FILES);
        had.shared = Some(put(home, data, &had).unwrap());
        let mut now = install(data, &[("SKILL.md", "new")]);
        now.shared = renew(home, data, &had, &now);
        assert_eq!(copy_of(home, &now), Some(Copied::Whole));
        assert_eq!(shared(home), ["skills/pdf/SKILL.md"]);
        // A changed one stays, and stays known as changed.
        fs::write(folder(home).join("pdf").join("SKILL.md"), "mine").unwrap();
        let newer = install(data, &FILES);
        let kept = renew(home, data, &now, &newer);
        assert_eq!(kept, now.shared);
        assert_eq!(fs::read_to_string(folder(home).join("pdf").join("SKILL.md")).unwrap(), "mine");
        // One the user deleted does not come back.
        fs::remove_dir_all(folder(home).join("pdf")).unwrap();
        assert_eq!(renew(home, data, &now, &newer), None);
        assert_eq!(shared(home), [""; 0]);
    }
}
