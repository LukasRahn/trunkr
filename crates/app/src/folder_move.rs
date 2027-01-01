//! A project's folder gets another name: all of it that happens on the disk, away from the UI's thread.
//! The journal goes first ([`trunkr_config::folder_move`]), so wherever it stops either everything is as
//! it was, or the next start finishes it ([`finish_cut_off`]). What the window knows of the folder follows
//! in `crate::workspace`.
//!
//! Whatever comes to keep something by a folder's path has to follow too, or a rename loses it: a list in
//! the config in [`trunkr_core::folder_move::follow`], a file of its own in `follow_written`, a map of the
//! window in `Workspace::move_folders`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Global};
use serde_json::Value;
use trunkr_config::atomic::write_atomic;
use trunkr_config::folder_move as journal;
use trunkr_config::paths::{TRUST_FILE, home_dir, trunkr_home};
use trunkr_config::repair::{Config, Platform};
use trunkr_config::store::ConfigFile;
use trunkr_core::folder_move::{Journal, Moves, Past, Plan, Seen, follow};
use trunkr_core::path_links::is_network_path;
use trunkr_core::projects::rename_project;
use trunkr_core::workspace_files::same_file;
use trunkr_git::discard;
use trunkr_git::drafts::Drafts;
use trunkr_git::folder_move::linked_worktrees;
use trunkr_git::github::Renamed;
use trunkr_git::notes::Notes;
use trunkr_git::run::run_git;
use trunkr_git::service::Git;
use trunkr_git::trust::TrustStore;
use trunkr_process::folder_id::FolderId;
use trunkr_process::holds::{Holder, who_holds};
use trunkr_pulse::Agent;
use trunkr_pulse::accounts::{SystemHomes, accounts_of};
use trunkr_pulse::carry::Side;
use trunkr_pulse::carry::folder::{
    Bucket, Carried, Left, copy_project_servers, move_buckets, move_project_entry,
};
use trunkr_pulse::codex::folder::move_trust;
use trunkr_pulse::memory::mangle_project_dir;
use trunkr_sync::manager::{SyncManager, follow_picked_folders};

use crate::config::AppConfig;

const WINDOWS: bool = cfg!(windows);
/// What was written for the checkouts, in the data folder.
pub const DRAFTS_FILE: &str = "git-drafts.json";
pub const NOTES_FILE: &str = "git-notes.json";
/// How long a round of the memory sync that runs gets to end before the notes move.
const ROUND_ENDS: Duration = Duration::from_secs(10);

/// The folders that are getting another name now: nothing reads in them meanwhile, where it would keep them
/// from it or find them gone.
struct UnderWay(Moves);

impl Global for UnderWay {}

/// Whether `path` is in a folder that is getting another name now.
pub fn is_under_way(path: &str, cx: &App) -> bool {
    cx.try_global::<UnderWay>().is_some_and(|it| it.0.to(path).is_some())
}

pub fn is_any_under_way(cx: &App) -> bool {
    cx.try_global::<UnderWay>().is_some_and(|it| it.0.folders().next().is_some())
}

/// Whether Claude Code's folder `project` may be of one of them: its conversations and notes go along.
pub fn is_kept_under_way(project: &str, cx: &App) -> bool {
    let mut folders = cx.try_global::<UnderWay>().into_iter().flat_map(|it| it.0.folders());
    let project = project.to_lowercase();
    // One that only looks alike waits a moment for nothing.
    folders.any(|(old, _)| project.starts_with(&mangle_project_dir(&old).to_lowercase()))
}

pub fn set_under_way(moves: Option<&Moves>, cx: &mut App) {
    cx.set_global(UnderWay(moves.cloned().unwrap_or_default()));
}

/// The renames there were on this device.
pub fn past(cx: &App) -> Past {
    let config = cx.try_global::<AppConfig>().map(|config| &config.0.config);
    config.map(|config| Past::load(config, WINDOWS)).unwrap_or_default()
}

/// `folder` is called `name` since a moment ago, in a config of its own.
#[cfg(test)]
pub fn note_for_test(folder: &Path, name: &str, cx: &mut App) {
    let mut file = ConfigFile::detached(Platform::current());
    let moves = Moves::rename(&folder.to_string_lossy(), name, true, WINDOWS);
    Past::note(&mut file.config, &moves, 1);
    cx.set_global(AppConfig(file));
}

/// Where the agents keep what hangs on a folder's name: in every account of this device.
#[derive(Clone, Default)]
pub struct Kept {
    claude: Vec<Side>,
    codex: Vec<PathBuf>,
}

impl Kept {
    /// [`Self::of`], where a run on this device has them.
    pub fn here(config: &Config) -> Kept {
        let system = crate::agents::system_homes();
        trunkr_home().map(|homes| Kept::of(config, &homes, &system)).unwrap_or_default()
    }

    /// The accounts are those in `config`, their folders in `homes`; `system` has what is no account's.
    pub fn of(config: &Config, homes: &Path, system: &SystemHomes) -> Kept {
        let sides = |agent: Agent| -> Vec<Side> {
            let accounts = accounts_of(config, agent.name());
            let all = std::iter::once(None).chain(accounts.iter().map(Some));
            all.filter_map(|account| Side::of(agent, account, homes, system)).collect()
        };
        let codex = sides(Agent::Codex).into_iter().map(|side| side.folder).collect();
        Kept { claude: sides(Agent::Claude), codex }
    }

    /// The conversations, the memory notes and what the user allowed there go to the new names. Done
    /// again, it finds only what could not go before. `same`: the folders under the new names are the ones
    /// of before for sure. Else what was allowed there is asked anew.
    pub fn follow(
        &self,
        moves: &Moves,
        known: &[String],
        past: &Past,
        undone: &[Bucket],
        same: bool,
    ) -> Carried {
        let folders: Vec<PathBuf> = self.claude.iter().map(|side| side.folder.clone()).collect();
        let carried = move_buckets(&folders, moves, known, past, undone);
        // What does not go is asked again: that is all.
        for side in &self.claude {
            let follow = if same { move_project_entry } else { copy_project_servers };
            if let Err(e) = follow(&side.claude_config, moves) {
                log::warn!("what is allowed in a renamed project stayed behind: {e}");
            }
        }
        for home in self.codex.iter().filter(|_| same) {
            if let Err(e) = move_trust(home, moves) {
                log::warn!("what is allowed in a renamed project stayed behind: {e}");
            }
        }
        carried
    }
}

/// Everything in the config that names one of the folders names it as it is called now.
pub fn follow_in(config: &mut Config, moves: &Moves) {
    follow(config, moves);
    let home = home_dir().unwrap_or_default();
    *config = follow_picked_folders(config, &home.to_string_lossy(), &|folder| moves.to(folder));
}

/// Whether git has something in `folder`: a repository, or one's worktree.
pub fn has_git(folder: &Path) -> bool {
    folder.join(".git").symlink_metadata().is_ok()
}

/// Every folder `value` names, at any depth, that is in one of those in `moves`.
pub fn names_in(value: &Value, moves: &Moves, found: &mut Vec<String>) {
    match value {
        Value::String(text) if moves.to(text).is_some() => found.push(text.clone()),
        Value::Array(all) => all.iter().for_each(|value| names_in(value, moves, found)),
        Value::Object(all) => all.values().for_each(|value| names_in(value, moves, found)),
        _ => {}
    }
}

/// Folders that are to get another name.
pub struct Rename {
    pub git: Arc<Git>,
    /// The data folder; without one a rename that is cut off stays so.
    pub data: Option<PathBuf>,
    pub kept: Kept,
    pub journal: Journal,
    /// The folders in them that the app knows of.
    pub known: Vec<String>,
    pub past: Past,
    /// What went the other way before, for an Undo.
    pub undo: Vec<Bucket>,
    /// It takes no notes on their way for deleted ones.
    pub sync: Option<Arc<SyncManager>>,
    /// The number of the folder of before, which tells it under any name ([`FolderId`]).
    pub number: Option<String>,
    /// When the user picked another folder for it before this one ([`Past::forget`]).
    pub instead: Option<u64>,
}

/// The folders have their new names.
pub struct Done {
    /// Without the folder of the worktrees where that kept its name.
    pub moves: Moves,
    pub carried: Carried,
    /// Why git does not find a worktree any more.
    pub unlinked: Option<String>,
    /// It is the folder of before for sure, and not only one the user picked for it.
    pub same: bool,
}

/// Why nothing has another name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// Something is there under the new name.
    Taken,
    /// Other programs use the folder: these, as far as they can be told.
    Held(Vec<Holder>),
    Said(String),
}

/// `carry`, which moves notes, while no round of the memory sync reads them. Blocks.
pub fn between_rounds<T>(sync: Option<&SyncManager>, carry: impl FnOnce() -> T) -> T {
    match sync {
        Some(sync) => sync.between_rounds(ROUND_ENDS, carry),
        None => carry(),
    }
}

impl Rename {
    fn write(&self, journal: &Journal) -> io::Result<()> {
        self.data.as_deref().map_or(Ok(()), |data| journal::write(data, journal))
    }

    /// Notes it for the next start, if this one does not get to its end.
    pub fn note(&self) -> io::Result<()> {
        self.write(&self.journal)
    }

    /// The user found the folder under another name or elsewhere: what the agents kept for it comes along,
    /// and what was discarded there. `None`: it is not there, or the old one is again. Blocks.
    pub fn come_along(&self) -> Option<Done> {
        let moves = there_now(&self.journal)?;
        let (_, new) = moves.folders().next()?;
        if let Err(e) = discard::move_roots(&Path::new(&new).join(".git"), &moves) {
            log::error!("what was discarded in a project cannot be brought back: {e}");
        }
        // Vouched for already, as a project of its own.
        if self.git.is_trusted(&new) && has_git(Path::new(&new)) {
            mend_worktrees(&self.git, &new, &self.past, &moves);
        }
        let known: Vec<String> = self.known.iter().map(|folder| moves.now(folder)).collect();
        mend_within(&self.git, &known, &self.past, &moves);
        let linked: Vec<String> =
            linked_worktrees(Path::new(&new)).into_iter().map(|it| moves.now(&it.folder)).collect();
        let known = [&self.known[..], &names_before(&linked, &moves)].concat();
        let number = FolderId::of(Path::new(&new)).map(FolderId::to_text);
        let same = self.number.is_some() && self.number == number;
        Some(Done { carried: self.carry(&moves, &known, same), moves, unlinked: None, same })
    }

    /// What the agents keep goes to the new names, and what an Undo takes back before that.
    fn carry(&self, moves: &Moves, known: &[String], same: bool) -> Carried {
        between_rounds(self.sync.as_deref(), || {
            let mut left = Left::default();
            self.undo.iter().rev().for_each(|bucket| left += bucket.undo());
            let mut carried = self.kept.follow(moves, known, &self.past, &self.undo, same);
            carried.left += left;
            carried
        })
    }

    /// Nothing is renamed, or not any more.
    fn take_back(&self) {
        self.git.leave_folders(&self.journal.moves.back());
        self.clear();
    }

    /// The rename is over and everything followed: what lies under an old name later is another's.
    pub fn settle(&self, moves: &Moves) {
        self.leave(moves);
        self.clear();
    }

    /// The rename is over, and not everything that names the folders could be written: the next start
    /// writes it.
    pub fn leave(&self, moves: &Moves) {
        self.git.leave_folders(moves);
    }

    /// There is nothing for the next start to finish.
    pub fn clear(&self) {
        let cleared =
            self.data.as_deref().map_or(Ok(()), |data| journal::clear(data, &self.journal));
        if let Err(e) = cleared {
            log::error!("the note about a rename could not be deleted: {e}");
        }
    }

    /// Renames the folders, and everything on the disk that names them follows. `Err`: nothing is changed.
    /// Whoever works in them has ended, and git is held off ([`Git::hold`]). Blocks.
    pub fn run(&self) -> Result<Done, Why> {
        let moves = &self.journal.moves;
        // Before anything there is trusted.
        if moves.folders().any(|(old, new)| is_in_the_way(Path::new(&old), Path::new(&new))) {
            return Err(Why::Taken);
        }
        let Some((old, new)) = moves.folders().next() else { return Err(Why::Taken) };
        let within = self.git.within(moves, &self.known);
        self.git.can_mend(&within).map_err(Why::Said)?;
        self.write(&self.journal)
            .map_err(|e| Why::Said(format!("Trunkr could not write to its folder: {e}")))?;
        self.git.follow_folders(moves);
        // One that git had lost already keeps nobody from it.
        let linked = linked_worktrees(Path::new(&old)).into_iter().filter(|it| it.whole);
        let linked: Vec<String> = linked.map(|it| it.folder).collect();
        // As `linked` are to the folder's own.
        let mends = |moves: &Moves| {
            within.iter().filter(|it| !it.linked.is_empty()).try_for_each(|it| {
                let linked: Vec<String> = it.linked.iter().map(|path| moves.now(path)).collect();
                self.git.repair_worktrees(&moves.now(&it.main), &linked)
            })
        };
        let (own, others) = moves.apart();
        let mut moves = match journal::rename(moves, journal::PATIENCE) {
            Ok(()) => moves.clone(),
            // The first has its name and would not give it back: the others keep theirs.
            Err(stopped) if stopped.half => {
                self.git.leave_folders(&others.back());
                own.clone()
            }
            Err(stopped) => {
                self.take_back();
                return Err(match stopped {
                    it if it.is_taken() => Why::Taken,
                    it if it.is_held() => Why::Held(who_holds(&[it.folder], &|_| false)),
                    it => Why::Said(it.error.to_string()),
                });
            }
        };
        let journal = Journal { moves: moves.clone(), renamed: true, ..self.journal.clone() };
        if let Err(e) = self.write(&journal) {
            log::warn!("a rename was not noted: {e}");
        }
        let there: Vec<String> = linked.iter().map(|path| moves.now(path)).collect();
        let mut unlinked = None;
        // A plain folder has nothing to link, and no trust that git could go by.
        let repaired = match has_git(Path::new(&new)) {
            true => self.git.repair_worktrees(&new, &there),
            false => Ok(()),
        };
        if let Err(why) = repaired.and_then(|()| mends(&moves)) {
            if journal::rename(&moves.back(), journal::PATIENCE).is_ok() {
                let own = match has_git(Path::new(&old)) {
                    true => self.git.repair_worktrees(&old, &linked),
                    false => Ok(()),
                };
                for e in [own, mends(&Moves::default())].into_iter().filter_map(Result::err) {
                    log::error!("a worktree is not linked: {e}");
                }
                self.take_back();
                return Err(Why::Said(why));
            }
            // It does not go back whole: what there is under the new names is what counts.
            if journal::rename(&moves, journal::PATIENCE).is_err() {
                if !Path::new(&new).is_dir() {
                    // The next start puts right what is not.
                    return Err(Why::Said(why));
                }
                moves = own;
            }
            unlinked = Some(why);
        }
        if let Err(e) = discard::move_roots(&Path::new(&new).join(".git"), &moves) {
            log::error!("what was discarded in a renamed project cannot be brought back: {e}");
        }
        for it in &within {
            move_discards(&moves.now(&it.main), &moves);
        }
        let all = within.iter().flat_map(|it| &it.linked);
        let known: Vec<String> = self.known.iter().chain(&linked).chain(all).cloned().collect();
        Ok(Done { carried: self.carry(&moves, &known, true), moves, unlinked, same: true })
    }
}

/// What of the folders in a journal of ones the user found is under the new names, and not under the old
/// ones: the worktrees may have stayed where they were. `None`: the folder itself is not.
fn there_now(journal: &Journal) -> Option<Moves> {
    let mut seen = journal::seen(&journal.moves).into_iter();
    let (own, others) = journal.moves.apart();
    if seen.next() != Some(Seen::New) {
        return None;
    }
    let along = others.folders().next().is_some() && seen.all(|it| it == Seen::New);
    Some(if along { journal.moves.clone() } else { own })
}

/// How the folders `now` were called before `moves`: what hangs on them is found by that.
fn names_before(now: &[String], moves: &Moves) -> Vec<String> {
    let before = moves.back();
    now.iter().map(|folder| before.now(folder)).collect()
}

/// The worktrees that lost the repository on `main`, or that it lost, as one of them went elsewhere, find
/// each other again, going by the renames of before and `moves`. In a repository the user vouched for.
/// Blocks.
pub fn mend_worktrees(git: &Git, main: &str, past: &Past, moves: &Moves) {
    if !git.is_here() {
        return;
    }
    let lost = linked_worktrees(Path::new(main)).into_iter().filter(|it| !it.whole);
    let there = lost.map(|it| moves.now(&past.now(&it.folder, 0)));
    let there: Vec<String> =
        there.filter(|it| !is_network_path(it) && Path::new(it).is_dir()).collect();
    if there.is_empty() {
        return;
    }
    if let Err(e) = git.repair_worktrees(main, &there) {
        log::warn!("a worktree is not linked: {e}");
    }
}

/// The same for the repositories in the folders `moves` gave their names, those on `known` and those the
/// user vouched for, and what was discarded in them. Blocks.
fn mend_within(git: &Git, known: &[String], past: &Past, moves: &Moves) {
    for it in git.within(&moves.back(), known) {
        if git.is_trusted(&it.main) {
            mend_worktrees(git, &it.main, past, moves);
        }
        move_discards(&it.main, moves);
    }
}

/// What was discarded in the folders of `moves` can be brought back under their new names: for a repository
/// in one of them, now on `main`.
fn move_discards(main: &str, moves: &Moves) {
    if let Err(e) = discard::move_roots(&Path::new(main).join(".git"), moves) {
        log::error!("what was discarded in a renamed folder cannot be brought back: {e}");
    }
}

/// Whether something else is where the folder `old` is to go.
pub fn is_in_the_way(old: &Path, new: &Path) -> bool {
    let is_there = |path: &Path| fs::symlink_metadata(path).is_ok();
    is_there(old) && is_there(new) && !same_file(old, new)
}

/// What a start found of a rename that was cut off.
#[derive(Debug, PartialEq, Eq)]
pub enum CutOff {
    /// It is finished.
    Finished(Moves),
    /// What hangs on a folder the user had found again came along.
    Found(Moves),
    /// Two folders are there, and nobody can tell which is which: nothing was touched.
    Unclear(Moves),
}

/// Finishes the renames in the data folder `data` that the app did not get to the end of: before anything
/// reads a folder of a project. Those whose folders are not there now wait for the next start. `kept`:
/// where the agents of a config keep what is to go along ([`Kept::here`]). Blocks.
pub fn finish_cut_off(
    data: &Path,
    file: &mut ConfigFile,
    kept: &dyn Fn(&Config) -> Kept,
) -> Vec<CutOff> {
    let all = journal::read(data, WINDOWS);
    if all.is_empty() {
        return Vec::new();
    }
    let mut trust = TrustStore::open(Some(data.join(TRUST_FILE)), Platform::current());
    // One that is not there under its old name is not gone: its trust goes along.
    trust.take_read();
    let git = Git::new(Box::new(run_git), trust);
    all.iter().filter_map(|journal| finish(data, file, &git, kept, journal)).collect()
}

fn finish(
    data: &Path,
    file: &mut ConfigFile,
    git: &Git,
    kept: &dyn Fn(&Config) -> Kept,
    journal: &Journal,
) -> Option<CutOff> {
    let clear = || {
        if let Err(e) = journal::clear(data, journal) {
            log::error!("the note about a rename could not be deleted: {e}");
        }
    };
    let moves = match journal.plan(&journal::seen(&journal.moves)) {
        Plan::Finish(moves) => moves,
        Plan::Wait => return None,
        plan => {
            git.leave_folders(&journal.moves.back());
            clear();
            // Nobody asked for another name of one that was only found.
            let unclear = plan == Plan::Leave && !journal.picked;
            return unclear.then(|| CutOff::Unclear(journal.moves.clone()));
        }
    };
    let forward = moves == journal.moves;
    let (own, others) = moves.apart();
    let (moves, all) = if journal.picked {
        // The user did that themselves: nothing is renamed for them.
        (there_now(journal).filter(|_| forward).unwrap_or(own), true)
    } else {
        // The first has its name. The others may still be held, or taken by now.
        let there = forward && journal.renamed;
        let all = there || journal::rename(&others, journal::PATIENCE).is_ok();
        (if all { moves } else { own }, all)
    };
    let (_, new) = moves.folders().next()?;
    // What the user only found is not vouched for.
    if !journal.picked {
        git.follow_folders(&moves);
    }
    let linked: Vec<String> =
        linked_worktrees(Path::new(&new)).iter().map(|it| moves.now(&it.folder)).collect();
    if git.is_trusted(&new)
        && has_git(Path::new(&new))
        && let Err(e) = git.repair_worktrees(&new, &linked)
    {
        log::error!("a worktree of a renamed project is not linked: {e}");
    }
    if let Err(e) = discard::move_roots(&Path::new(&new).join(".git"), &moves) {
        log::error!("what was discarded in a renamed project cannot be brought back: {e}");
    }
    let past = Past::load(&file.config, WINDOWS);
    let mut known = names_before(&linked, &moves);
    file.config.values().for_each(|value| names_in(value, &moves, &mut known));
    let there: Vec<String> = known.iter().map(|folder| moves.now(folder)).collect();
    mend_within(git, &there, &past, &moves);
    let left = kept(&file.config).follow(&moves, &known, &past, &[], !journal.picked).left;
    if !left.is_none() {
        log::warn!("something of a renamed project stayed behind: {left:?}");
    }
    follow_written(data, &moves);
    let mut config = file.config.clone();
    follow_in(&mut config, &moves);
    if let Some((id, name)) = journal.called.as_ref().filter(|_| forward) {
        config = rename_project(&config, id, name);
    }
    // Its own time tells it apart: the way back is a rename of its own.
    Past::note(&mut config, &moves, journal.at_ms + u64::from(!forward));
    let saved = file.save(&config);
    file.config = config;
    if forward {
        follow_addresses(git, &new, &journal.addresses);
    }
    match saved {
        Ok(true) => {
            git.leave_folders(&moves);
            if !all {
                git.leave_folders(&others.back());
            }
            clear();
        }
        // The next start does it all again.
        Ok(false) => log::warn!("a rename is not finished: the config is not ours to write"),
        Err(e) => log::error!("a rename is not finished: {e}"),
    }
    Some(if journal.picked { CutOff::Found(moves) } else { CutOff::Finished(moves) })
}

/// The commit messages and notes that were written for the checkouts are for them under the new names, in
/// their files: before the window reads them.
fn follow_written(data: &Path, moves: &Moves) {
    let drafts = |text: &str| {
        let mut drafts = Drafts::parse(text)?;
        drafts.move_roots(moves);
        Some(drafts.to_json())
    };
    let notes = |text: &str| {
        let mut notes = Notes::parse(text)?;
        notes.move_roots(moves);
        Some(notes.to_json())
    };
    type Follow<'a> = &'a dyn Fn(&str) -> Option<String>;
    let all: [(&str, Follow); 2] = [(DRAFTS_FILE, &drafts), (NOTES_FILE, &notes)];
    for (name, follow) in all {
        let file = data.join(name);
        // What does not read is looked after when it is opened.
        let Some(text) = fs::read_to_string(&file).ok() else { continue };
        let Some(new) = follow(&text).filter(|new| *new != text) else { continue };
        if let Err(e) = write_atomic(&file, new.as_bytes()) {
            log::error!("{name}: a renamed project's texts stayed under its old name: {e}");
        }
    }
}

/// The addresses that were to follow a new name on GitHub do.
fn follow_addresses(git: &Git, folder: &str, kept: &[(String, String, String)]) {
    let renamed: Vec<Renamed> = kept.iter().filter_map(Renamed::from_kept).collect();
    if renamed.is_empty() {
        return;
    }
    let follow = || {
        let at = git.repo_at(folder).map_err(|_| "it is no repository".to_owned())?;
        let old = git.old_addresses(&at, &renamed)?;
        git.set_addresses(&at, &old)
    };
    if let Err(why) = follow() {
        log::warn!("the address of a renamed project is the old one: {why}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use trunkr_config::rename::config_path;
    use trunkr_core::path_links::effective_path;
    use trunkr_core::projects::names;
    use trunkr_git::drafts::Commit;
    use trunkr_pulse::memory::extract_cwd;

    /// git in `folder` as a user's shell runs it.
    fn plain(folder: &str, args: &[&str]) -> String {
        let identity = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"];
        let mut git = std::process::Command::new("git");
        let out = git.args(identity).args(args).current_dir(folder).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?} in {folder}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// "shop" with a worktree, a conversation in each of the two, a message that was begun there, and
    /// an app that knows and trusts it.
    struct Shop {
        tmp: tempfile::TempDir,
        root: PathBuf,
    }

    impl Shop {
        fn new() -> Shop {
            let tmp = tempfile::tempdir().unwrap();
            let shop = Shop { root: trunkr_git::preflight::real(tmp.path()), tmp };
            let main = shop.at("shop");
            fs::create_dir_all(&main).unwrap();
            fs::create_dir_all(shop.data()).unwrap();
            plain(&main, &["-c", "init.defaultBranch=main", "init", "-q"]);
            fs::write(Path::new(&main).join("a.txt"), "a").unwrap();
            plain(&main, &["add", "."]);
            plain(&main, &["commit", "-qm", "first"]);
            plain(&main, &["remote", "add", "origin", "git@github.com:acme/shop.git"]);
            let fix = shop.at("shop.worktrees/fix");
            plain(&main, &["worktree", "add", "-q", "-b", "fix", &fix]);
            for folder in [&main, &fix] {
                let log = shop.log(folder);
                fs::create_dir_all(log.parent().unwrap()).unwrap();
                let row = json!({"type": "user", "cwd": folder});
                fs::write(log, format!("{row}\n")).unwrap();
            }
            let begun =
                Commit { root: fix.replace('\\', "/"), text: "Ask Jane".into(), amend: None };
            let drafts = Drafts { commits: vec![begun], ..Drafts::default() };
            fs::write(shop.data().join(DRAFTS_FILE), drafts.to_json()).unwrap();
            let mut file = shop.start();
            file.config.insert(
                "workspaces".into(),
                json!([{"id": "shop", "name": "Shop", "rootCwd": main, "grid": {"rows": 1, "cols": 1}}]),
            );
            assert!(file.save(&file.config).unwrap());
            TrustStore::open(Some(shop.trust()), Platform::current()).trust(&main);
            shop
        }

        fn at(&self, path: &str) -> String {
            path.split('/')
                .fold(self.root.clone(), |at, part| at.join(part))
                .to_string_lossy()
                .into()
        }

        fn data(&self) -> PathBuf {
            self.tmp.path().join("data")
        }

        fn trust(&self) -> PathBuf {
            self.data().join(TRUST_FILE)
        }

        /// The conversation about `folder`.
        fn log(&self, folder: &str) -> PathBuf {
            let claude = self.tmp.path().join("home").join(".claude");
            claude.join("projects").join(mangle_project_dir(folder)).join("one.jsonl")
        }

        fn start(&self) -> ConfigFile {
            ConfigFile::open(&config_path(&self.data()), Platform::current())
        }

        fn kept(&self, config: &Config) -> Kept {
            let home = self.tmp.path().join("home");
            Kept::of(config, &home.join(".trunkr"), &SystemHomes::of(&home, &[], |_| None))
        }

        fn rename(&self) -> Rename {
            let trust = TrustStore::open(Some(self.trust()), Platform::current());
            let config = self.start().config;
            Rename {
                git: Arc::new(Git::new(Box::new(run_git), trust)),
                data: Some(self.data()),
                kept: self.kept(&config),
                past: Past::load(&config, WINDOWS),
                known: vec![self.at("shop"), self.at("shop.worktrees/fix")],
                journal: Journal {
                    moves: Moves::rename(&self.at("shop"), "store", true, WINDOWS),
                    renamed: false,
                    picked: false,
                    addresses: vec![(
                        "origin".into(),
                        "github.com/acme/shop".into(),
                        "github.com/acme/store".into(),
                    )],
                    called: Some(("shop".into(), "Store".into())),
                    at_ms: 5,
                },
                undo: Vec::new(),
                sync: None,
                number: None,
                instead: None,
            }
        }

        /// Where the repository in the folder `name` is on the net.
        fn address(&self, name: &str) -> String {
            plain(&self.at(name), &["remote", "get-url", "origin"])
        }

        /// What the next start does about it, and the config it goes on with.
        fn finish(&self) -> (Vec<CutOff>, Value) {
            let mut file = self.start();
            let ended = finish_cut_off(&self.data(), &mut file, &|config| self.kept(config));
            assert_eq!(self.start().config, file.config, "it is on the disk");
            let synced = self.at("shop");
            assert_eq!(file.config["workspaces"][0]["rootCwd"], json!(synced), "it syncs");
            let root = effective_path(&file.config, &synced, "workspace:shop");
            (ended, json!(root))
        }

        /// Everything is under `name`, and nothing under `not`.
        fn is_whole(&self, name: &str, not: &str) {
            let (main, fix) = (self.at(name), self.at(&format!("{name}.worktrees/fix")));
            assert_eq!(plain(&fix, &["rev-parse", "--abbrev-ref", "HEAD"]), "fix");
            let listed = plain(&main, &["worktree", "list", "--porcelain"]);
            assert!(!listed.contains("prunable"), "{listed}");
            for folder in [&main, &fix] {
                assert!(self.log(folder).is_file(), "no conversation in {folder}");
            }
            let was = [self.at(not), self.at(&format!("{not}.worktrees"))];
            assert!(was.iter().all(|folder| !Path::new(folder).exists()));
            assert!(!self.log(&self.at(not)).exists());
            let drafts = fs::read_to_string(self.data().join(DRAFTS_FILE)).unwrap();
            let begun = &Drafts::parse(&drafts).unwrap().commits[0];
            assert_eq!((&begun.root, &*begun.text), (&fix.replace('\\', "/"), "Ask Jane"));
            let trust = TrustStore::open(Some(self.trust()), Platform::current());
            assert!(trust.is_trusted(&main) && !trust.is_trusted(&self.at(not)));
            assert_eq!(journal::read(&self.data(), WINDOWS), []);
        }
    }

    /// The app ends in the middle of a rename: the next start has everything under one name, the new one
    /// if any of it had that, whichever step was the last.
    #[test]
    fn the_next_start_finishes_what_was_cut_off() {
        // Nothing had its name yet.
        let shop = Shop::new();
        let rename = shop.rename();
        rename.note().unwrap();
        rename.git.follow_folders(&rename.journal.moves);
        assert_eq!(shop.finish(), (vec![], json!(shop.at("shop"))));
        shop.is_whole("shop", "store");
        assert_eq!(shop.address("shop"), "git@github.com:acme/shop.git");
        assert!(!names(&shop.start().config, None).contains(&"Store".to_owned()));

        // The first had, the folder of the worktrees not.
        let shop = Shop::new();
        let rename = shop.rename();
        rename.note().unwrap();
        fs::rename(shop.at("shop"), shop.at("store")).unwrap();
        let (ended, root) = shop.finish();
        assert_eq!(ended, [CutOff::Finished(rename.journal.moves.clone())]);
        assert_eq!(root, json!(shop.at("store")));
        shop.is_whole("store", "shop");
        assert_eq!(shop.address("store"), "git@github.com:acme/store.git");
        assert_eq!(names(&shop.start().config, None), ["Store"]);

        // All of it but what the window writes, and a second start finds nothing more to do.
        let shop = Shop::new();
        let rename = shop.rename();
        let done = rename.run().ok().unwrap();
        assert_eq!((done.carried.left, done.unlinked), (Left::default(), None));
        assert_eq!(shop.finish().1, json!(shop.at("store")));
        shop.is_whole("store", "shop");
        assert_eq!(shop.finish(), (vec![], json!(shop.at("store"))));
        // What still names the old folder is found.
        let past = Past::load(&shop.start().config, WINDOWS);
        assert_eq!(past.now(&shop.at("shop/src"), 1), shop.at("store/src"));
        let log = fs::read_to_string(shop.log(&shop.at("store"))).unwrap();
        assert_eq!(extract_cwd(&log), Some(shop.at("shop")), "nobody writes in a conversation");
    }

    /// WHEN a plain folder gets another name that has a repository with worktrees in it THEN git finds
    /// them there, and what was discarded in it can be brought back; as after a next start that finishes
    /// it. Where git may not link them again nothing gets another name.
    #[test]
    fn the_repositories_in_a_plain_folder_go_along() {
        use trunkr_git::run::Watch;

        let shop = Shop::new();
        let name = |folder: &str, path: &str| shop.at(&format!("{folder}/{path}"));
        let site = name("clients", "site");
        fs::create_dir_all(&site).unwrap();
        plain(&site, &["-c", "init.defaultBranch=main", "init", "-q"]);
        fs::write(Path::new(&site).join("a.txt"), "a").unwrap();
        plain(&site, &["add", "."]);
        plain(&site, &["commit", "-qm", "first"]);
        let fix = name("clients", "site.worktrees/fix");
        plain(&site, &["worktree", "add", "-q", "-b", "fix", &fix]);
        let git = || {
            let trust = TrustStore::open(Some(shop.trust()), Platform::current());
            Git::new(Box::new(run_git), trust)
        };
        let rename = |from: &str, to: &str| {
            let moves = Moves::rename(&shop.at(from), to, false, WINDOWS);
            let (git, known) = (Arc::new(git()), vec![shop.at(from)]);
            let addresses = Vec::new();
            let journal = Journal { moves, addresses, called: None, ..shop.rename().journal };
            Rename { git, known, journal, ..shop.rename() }
        };
        TrustStore::open(Some(shop.trust()), Platform::current()).trust(&site);
        let discard = |site: &str| {
            fs::write(Path::new(site).join("a.txt"), "a day of work").unwrap();
            let git = git();
            let at = git.repo_at(site).unwrap();
            let changes = git.changes(&at, &Watch::default()).unwrap();
            git.discard(&at, &changes.entries).unwrap().id
        };
        let is_whole = |folder: &str, id: &str| {
            let [site, fix] = ["site", "site.worktrees/fix"].map(|path| name(folder, path));
            assert_eq!(plain(&fix, &["rev-parse", "--abbrev-ref", "HEAD"]), "fix");
            let listed = plain(&site, &["worktree", "list", "--porcelain"]);
            assert!(!listed.contains("prunable"), "{listed}");
            let git = git();
            let at = git.repo_at(&site).unwrap();
            git.undo_discard(&at, id).unwrap();
            let text = fs::read_to_string(Path::new(&site).join("a.txt")).unwrap();
            assert_eq!(text, "a day of work");
        };
        let id = discard(&site);
        rename("clients", "kunden").run().ok().unwrap();
        is_whole("kunden", &id);

        // Cut off once the folder had its name.
        shop.finish();
        plain(&name("kunden", "site"), &["checkout", "-q", "a.txt"]);
        let id = discard(&name("kunden", "site"));
        rename("kunden", "clients").note().unwrap();
        fs::rename(shop.at("kunden"), shop.at("clients")).unwrap();
        shop.finish();
        is_whole("clients", &id);

        // A worktree there whose repository lies elsewhere.
        plain(&site, &["worktree", "add", "-q", "-b", "two", &shop.at("desk/two")]);
        rename("desk", "table").run().ok().unwrap();
        shop.finish();
        let branch = plain(&shop.at("table/two"), &["rev-parse", "--abbrev-ref", "HEAD"]);
        assert_eq!(branch, "two");
        let listed = plain(&site, &["worktree", "list", "--porcelain"]);
        assert!(!listed.contains("prunable"), "{listed}");

        fs::remove_file(shop.trust()).unwrap();
        let Err(Why::Said(why)) = rename("clients", "kunden").run() else { panic!("it went") };
        assert_eq!(why, "site in it has worktrees and is not trusted");
        assert!(Path::new(&fix).is_dir());
        assert_eq!(journal::read(&shop.data(), WINDOWS), []);

        // Nothing links the worktrees of a bare one again.
        let [bare, main] = ["shops/shop.git", "shops/main"].map(|path| shop.at(path));
        plain(&site, &["clone", "-q", "--bare", ".", &bare]);
        plain(Path::new(&bare).to_str().unwrap(), &["worktree", "add", "-q", &main, "fix"]);
        let Err(Why::Said(why)) = rename("shops", "stores").run() else { panic!("it went") };
        assert_eq!(why, "main in it belongs to a bare repository");
        assert!(Path::new(&main).is_dir());
    }

    /// Somebody made both folders, or gave the first its old name again: nothing is guessed.
    #[test]
    fn two_folders_are_left_alone_and_one_put_back_is_followed() {
        let shop = Shop::new();
        let rename = shop.rename();
        rename.note().unwrap();
        fs::create_dir_all(shop.at("store/.git")).unwrap();
        let (ended, root) = shop.finish();
        assert_eq!(ended, [CutOff::Unclear(rename.journal.moves.clone())]);
        assert_eq!(root, json!(shop.at("shop")));
        fs::remove_dir_all(shop.at("store")).unwrap();
        shop.is_whole("shop", "store");

        let shop = Shop::new();
        let rename = shop.rename();
        rename.run().ok().unwrap();
        let [old, new] = ["shop", "store"].map(|name| shop.at(name));
        fs::rename(&new, &old).unwrap();
        fs::rename(format!("{new}.worktrees"), format!("{old}.worktrees")).unwrap();
        let (ended, root) = shop.finish();
        assert_eq!((ended.len(), root), (1, json!(old)));
        shop.is_whole("shop", "store");
    }

    /// Its drive is away: the start after that one is as good.
    #[test]
    fn a_folder_that_is_away_waits() {
        let shop = Shop::new();
        shop.rename().run().ok().unwrap();
        let away = shop.at("away");
        fs::rename(shop.at("store"), &away).unwrap();
        assert_eq!(shop.finish(), (vec![], json!(shop.at("shop"))));
        fs::rename(&away, shop.at("store")).unwrap();
        assert_eq!(shop.finish().1, json!(shop.at("store")));
        shop.is_whole("store", "shop");
    }

    /// The user found it elsewhere and the app ended before all came along: what is there is not trusted
    /// for that, and nothing on the disk gets another name.
    #[test]
    fn a_folder_that_was_found_is_not_trusted_for_it() {
        let shop = Shop::new();
        let mut rename = shop.rename();
        let (old, new) = (shop.at("shop"), shop.at("elsewhere"));
        rename.journal.moves = Moves::elsewhere(&old, &new, true, WINDOWS);
        (rename.journal.renamed, rename.journal.picked) = (true, true);
        fs::rename(&old, &new).unwrap();
        rename.note().unwrap();
        let (ended, root) = shop.finish();
        assert_eq!((ended.len(), root), (1, json!(new)));
        assert!(Path::new(&shop.at("shop.worktrees/fix")).is_dir(), "it stayed");
        assert!(shop.log(&new).is_file() && !shop.log(&old).exists());
        let trust = TrustStore::open(Some(shop.trust()), Platform::current());
        assert!(!trust.is_trusted(&new));
    }
}
