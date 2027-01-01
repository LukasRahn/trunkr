//! The worktrees go along with the branch everybody's work goes to. When that got new commits, one
//! message says how many of them can follow, and "Bring them along" merges it into one after the other;
//! in a worktree's menu "Update from main" does the same for that one. Where an agent is amid its turn
//! that waits until it rests: no file changes under it. One that would clash stays as it is, and its
//! agent can be asked to merge it. Nothing is pushed, and one Undo takes all of it back.

use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::take;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{Context, Window};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::folder_move::Moves;
use trunkr_core::home::same_path;
use trunkr_core::projects::{Checkout, GitState, checkout_name, listing_key};
use trunkr_core::sftp::visible_name;
use trunkr_git::follow::{Fit, Follows, Moved, Took, Trunk};
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git};
use trunkr_ui::flash_refused;

use super::commands::NO_PROJECT;
use super::new_worktree::NO_GIT;
use super::remove::some_names;
use super::there::NOT_CONNECTED;
use super::{WINDOWS, on_disk, shown_folder};
use crate::workspace::git::service_on;
use crate::workspace::send::Put;
use crate::workspace::{Message, Workspace};

// Ctrl+K's "Update worktrees", of the project the user is in.
gpui::actions!(workspace, [UpdateWorktrees]);

pub(in crate::workspace) const UPDATE_ALL: &str = "Update worktrees";
/// How long after a message that nobody took up there may be another one.
const AGAIN: Duration = Duration::from_secs(30 * 60);
/// A worktree nobody touched for so long, and in which nothing is open, waits for nothing.
pub(super) const RESTED_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// How long a row says that it was updated.
const SAID_FOR: Duration = Duration::from_millis(2500);
const CHECKING: &str = "Checking\u{2026}";
const UPDATING: &str = "Updating\u{2026}";
const GOING_BACK: &str = "Going back\u{2026}";
const UPDATED: &str = "Updated";
/// How many files a line names, and how many its tooltip and an agent's text.
const NAMED: usize = 2;
const NAMED_WHOLE: usize = 10;

/// What the user knows of the branch everybody's work goes to.
#[derive(Default)]
pub(super) struct News {
    /// The commit it was at when the worktrees went along last, or when it was first seen.
    since: Option<String>,
    /// The one it is at now.
    now: Option<String>,
    /// It got there after the user was told last, or never was looked at since.
    moved: bool,
    told: Option<Instant>,
}

impl News {
    /// It is at the commit `tip`.
    pub(super) fn is_at(&mut self, tip: &str) {
        self.since.get_or_insert_with(|| tip.to_owned());
        let before = self.now.replace(tip.to_owned());
        self.moved |= before.is_some_and(|before| before != tip);
    }

    /// From which commit on there may be something to tell.
    pub(super) fn due(&self) -> Option<&str> {
        let again = self.told.is_none_or(|told| told.elapsed() >= AGAIN);
        self.since.as_deref().filter(|_| self.moved && again && self.since != self.now)
    }

    pub(super) fn looked(&mut self) {
        self.moved = false;
    }

    /// What was told is gone, and is to be told once more.
    fn tell_again(&mut self) {
        (self.told, self.moved) = (None, true);
    }

    fn follows(&mut self, tip: &str) {
        let tip = Some(tip.to_owned());
        *self = News { since: tip.clone(), now: tip, ..News::default() };
    }
}

/// Who can go along with the new commits.
pub(super) struct Behind {
    pub(super) trunk: Trunk,
    pub(super) new: u32,
    pub(super) all: Vec<Follows>,
}

#[derive(Clone)]
struct Goes {
    folder: String,
    name: String,
}

/// Those that did, for the Undo, and how often folders had gone elsewhere then ([`Projects::since`]).
type Went = Rc<RefCell<Vec<(Goes, Moved, usize)>>>;

/// Some worktrees of a project while they go along, one after the other.
pub(super) struct Following {
    /// The project's folder, and git's root of it.
    project: String,
    root: String,
    trunk: Trunk,
    /// How many there were.
    many: usize,
    left: Vec<Goes>,
    /// One of them is updated now.
    runs: bool,
    went: Went,
    clash: Vec<(Goes, Vec<String>)>,
    stays: Vec<(Goes, String)>,
    /// The message that said how it went, for those whose agent was at rest. Those that come later have
    /// one of their own.
    said: Option<u64>,
}

impl Following {
    pub(super) fn move_folders(&mut self, moves: &Moves) {
        self.project = moves.now(&self.project);
        self.root = moves.now(&self.root);
        let clash = self.clash.iter_mut().map(|(goes, _)| goes);
        let stays = self.stays.iter_mut().map(|(goes, _)| goes);
        for goes in self.left.iter_mut().chain(clash).chain(stays) {
            goes.folder = moves.now(&goes.folder);
        }
    }
}

/// `cart.rs and 2 more`: the files without their folders.
fn files_short(paths: &[String]) -> String {
    let name = |path: &String| visible_name(path.rsplit('/').next().unwrap_or(path));
    let names: Vec<String> = paths.iter().map(name).collect();
    some_names(&names, NAMED, ", ")
}

fn files_whole(paths: &[String]) -> String {
    let names: Vec<String> = paths.iter().map(|path| visible_name(path)).collect();
    some_names(&names, NAMED_WHOLE, ", ")
}

/// What came of it, as a message says it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Report {
    title: String,
    line: String,
    why: Vec<String>,
}

/// `went`, `waits`: the names of those that follow `main` by now, and of those whose agent is amid its
/// turn. `clash`, `stays`: the others, with the files or the reason.
fn report(
    main: &str,
    many: usize,
    went: &[String],
    waits: &[String],
    clash: &[(String, Vec<String>)],
    stays: &[(String, String)],
) -> Report {
    let waiting = match waits.len() {
        0 => None,
        1 => Some("1 waits for its agent".to_owned()),
        n => Some(format!("{n} wait for their agents")),
    };
    if many == 1 {
        let (name, line) = match (clash, stays, waits) {
            ([(name, files), ..], _, _) => {
                (name, format!("Would clash with {main} in {}", files_short(files)))
            }
            (_, [(name, why), ..], _) => (name, format!("Not updated. {why}")),
            (_, _, [name, ..]) => (name, format!("Gets {main} once its agent rests")),
            _ => {
                return Report {
                    title: went.first().cloned().unwrap_or_default(),
                    line: format!("Up to date with {main}"),
                    why: Vec::new(),
                };
            }
        };
        let why = clash.iter().filter(|(_, files)| files.len() > NAMED);
        let why = why.map(|(_, files)| files_whole(files)).collect();
        return Report { title: name.clone(), line, why };
    }
    let title = match went.len() {
        0 if waits.is_empty() => format!("None could follow {main}"),
        0 => format!("Waiting to follow {main}"),
        n if n == many => format!("{n} worktrees follow {main}"),
        n => format!("{n} of {many} follow {main}"),
    };
    let first = match (clash, stays) {
        ([], []) => None,
        ([(name, files)], []) => {
            Some(format!("\u{201c}{name}\u{201d} would clash in {}", files_short(files)))
        }
        ([], [(name, why)]) => Some(format!("{name}: {why}")),
        (clash, []) => Some(format!("{} would clash", clash.len())),
        (clash, stays) => Some(format!("{} stay as they are", clash.len() + stays.len())),
    };
    let line = match (first, waiting) {
        (Some(first), Some(waiting)) => format!("{first} \u{b7} {waiting}"),
        (Some(one), None) | (None, Some(one)) => one,
        (None, None) => some_names(went, 3, ", "),
    };
    if let ([(_, files)], [], []) = (clash, stays, waits)
        && files.len() <= NAMED
    {
        // The line says it all.
        return Report { title, line, why: Vec::new() };
    }
    let mut why: Vec<String> = clash
        .iter()
        .map(|(name, files)| format!("{name}: clash in {}", files_whole(files)))
        .collect();
    why.extend(stays.iter().map(|(name, why)| format!("{name}: {why}")));
    why.extend(waits.iter().map(|name| format!("{name}: once its agent rests")));
    Report { title, line, why }
}

/// `origin/main` for the ref `trunk` is.
fn short(trunk: &Trunk) -> &str {
    let full = trunk.full.as_str();
    let short = full.strip_prefix("refs/remotes/").or_else(|| full.strip_prefix("refs/heads/"));
    short.unwrap_or(full)
}

/// What an agent is asked where the new commits and its own clash.
fn ask_text(trunk: &Trunk, files: &[String]) -> String {
    let from = visible_name(short(trunk));
    format!(
        "{from} has new commits that clash with this branch in: {}. Merge {from} into this branch and \
         resolve the conflicts so that both sides' changes hold. Do not push.",
        files_whole(files)
    )
}

impl Workspace {
    /// What the checkout in `folder` is called in its row.
    pub(super) fn row_name(&self, folder: &str) -> Option<String> {
        let (at, row) = self.spot_in(folder)?;
        let checkout = &self.projects.built[at].checkouts[row];
        let name = checkout_name(checkout, false).unwrap_or_else(|| shown_folder(folder));
        Some(visible_name(&name))
    }

    /// Those of `follows` that wait for something new: they are listed, nothing takes them away, and
    /// somebody works there or did lately.
    fn alive(&self, follows: Vec<Follows>) -> Vec<Follows> {
        let now = epoch_now_ms();
        let alive = |it: &Follows| {
            let Some(spot) = self.spot_in(&it.folder) else { return false };
            let open =
                self.place_at(spot).is_some_and(|place| self.panes_of(&place).next().is_some());
            (open || now.saturating_sub(it.used) < RESTED_MS) && !self.is_removing(&it.folder)
        };
        follows.into_iter().filter(alive).collect()
    }

    /// The branch everybody's work goes to has `behind.new` commits more than the worktrees of the
    /// project kept under `key` went along with.
    pub(super) fn trunk_moved(&mut self, key: &str, behind: Behind, cx: &mut Context<Self>) {
        let on = |p: &trunkr_core::projects::Project| listing_key(&p.folder, WINDOWS) == key;
        let Some(project) = self.projects.built.iter().find(|p| on(p)) else { return };
        let (folder, called) = (project.folder.clone(), visible_name(&project.name));
        let several = self.projects.built.len() > 1;
        if behind.new == 0 || self.is_following(&folder) {
            return;
        }
        let Behind { trunk, new, all } = behind;
        let all = self.alive(all);
        let (fits, others): (Vec<_>, Vec<_>) = all.into_iter().partition(|it| it.fit == Fit::Fits);
        if fits.is_empty() {
            return;
        }
        let main = visible_name(&trunk.name);
        let title = format!("{main} moved on");
        let names: Vec<String> = fits.iter().filter_map(|it| self.row_name(&it.folder)).collect();
        let (line, press) = match names.as_slice() {
            [one] => (format!("\u{201c}{one}\u{201d} can follow"), "Bring it along"),
            all => {
                let of = if several { format!("in {called}") } else { "worktrees".into() };
                (format!("{} {of} can follow", all.len()), "Bring them along")
            }
        };
        let commits = if new == 1 { "1 new commit".into() } else { format!("{new} new commits") };
        let mut why = vec![commits];
        why.extend(names.into_iter().filter(|_| fits.len() > 1));
        why.extend(others.iter().filter_map(|it| {
            let name = self.row_name(&it.folder)?;
            Some(match &it.fit {
                Fit::Clash(files) => format!("{name} would clash in {}", files_short(files)),
                Fit::Open(files) => format!("{name} has {} uncommitted", files_short(files)),
                Fit::InTheWay(files) => format!("{name} has {} in the way", files_short(files)),
                Fit::Fits => name,
            })
        }));
        let said = Message::news(title, line).why(why.join("\n"));
        // One that would clash is told of, so that its agent can be asked. What is not committed has to
        // be before anything comes in.
        let clash = others.into_iter().filter(|it| matches!(it.fit, Fit::Clash(_)));
        let those: Vec<String> = fits.into_iter().chain(clash).map(|it| it.folder).collect();
        let go = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.bring_along(&folder, &those, false, window, cx)
        };
        let id = self.put(said.action(press, go), cx);
        if let Some(known) = self.projects.works.trunk_news(key) {
            known.told = Some(Instant::now());
        }
        // The one before said less.
        let before = self.projects.told_of_trunk.insert(key.to_owned(), id).filter(|&it| it != id);
        before.into_iter().for_each(|id| drop(self.take_message(id, cx)));
    }

    /// The message about new commits in a folder of `moves` would bring worktrees along that are called
    /// otherwise now: it goes, and comes again.
    pub(super) fn tell_trunk_anew(&mut self, moves: &Moves, cx: &mut Context<Self>) {
        let told = take(&mut self.projects.told_of_trunk).into_iter();
        let (old, stay): (HashMap<_, _>, _) = told.partition(|(key, _)| moves.to(key).is_some());
        self.projects.told_of_trunk = stay;
        for (key, id) in old {
            let there = self.take_message(id, cx).is_some();
            let key = listing_key(&moves.now(&key), WINDOWS);
            if let Some(news) = self.projects.works.trunk_news(&key).filter(|_| there) {
                news.tell_again();
            }
        }
    }

    fn is_following(&self, project: &str) -> bool {
        self.projects.following.iter().any(|it| same_path(&it.project, project, WINDOWS))
    }

    /// "Update worktrees" for the project the user is in.
    pub(in crate::workspace) fn update_worktrees_here(
        &mut self,
        _: &UpdateWorktrees,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.chosen_project() {
            Some(id) => self.update_worktrees(&id, window, cx),
            None => flash_refused(window, cx, NO_PROJECT),
        }
    }

    /// "Update worktrees" of project `id`.
    pub(in crate::workspace) fn update_worktrees(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self.project_of_entry(id).map(|project| project.folder.clone());
        if let Some(folder) = folder {
            self.bring_along(&folder, &[], true, window, cx);
        }
    }

    /// "Update from main" in the menu of the checkout in `folder`.
    pub(in crate::workspace) fn update_checkout(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((at, _)) = self.spot_in(folder) else { return };
        let project = self.projects.built[at].folder.clone();
        self.bring_along(&project, &[folder.to_owned()], true, window, cx);
    }

    /// The branch everybody's work goes to, where the checkout at `spot` is another one that could be
    /// behind it: what its menu calls "Update from main".
    pub(in crate::workspace) fn updates_from(&self, spot: (usize, usize)) -> Option<String> {
        let project = &self.projects.built[spot.0];
        let trunk = self.projects.works.trunk_of(&listing_key(&project.folder, WINDOWS))?;
        let row = &project.checkouts[spot.1];
        let own = row.branch.as_ref().is_some_and(|branch| *branch != trunk.name);
        let merged = self.work_at(spot).pull.is_some_and(|pull| pull.merged().is_some());
        (own && !merged && !row.gone).then(|| visible_name(&trunk.name))
    }

    /// Takes what is new into the checkouts of the project on `project`, or just into those in the
    /// folders `only`. With `asks` the remote is asked first what there is.
    fn bring_along(
        &mut self,
        project: &str,
        only: &[String],
        asks: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.project_on(project) else { return };
        let own = on_disk(&at.folder).0 == Disk::Here && at.git == GitState::Repo;
        let Some(root) = self.trusted_root(&at.id).filter(|_| own) else {
            return flash_refused(window, cx, NO_GIT);
        };
        if !self.is_reachable(project) {
            return flash_refused(window, cx, NOT_CONNECTED);
        }
        if self.is_following(project) {
            return flash_refused(window, cx, "Still updating");
        }
        let key = listing_key(project, WINDOWS);
        let trunk = self.projects.works.trunk_of(&key).map(|trunk| trunk.name.clone());
        let can = |row: &&Checkout| {
            let named = only.iter().any(|only| same_path(&row.folder, only, WINDOWS));
            (only.is_empty() || named)
                && !(row.gone || row.branch.is_none() || row.branch == trunk)
                && !self.is_removing(&row.folder)
        };
        let folders: Vec<String> =
            at.checkouts.iter().filter(can).map(|row| row.folder.clone()).collect();
        if folders.is_empty() {
            return flash_refused(window, cx, "There is no other branch here");
        }
        let project = project.to_owned();
        for folder in &folders {
            self.mark_removing(folder, Some(CHECKING), false, cx);
        }
        let look = {
            let (root, folders) = (root.clone(), folders.clone());
            move |git: &Git| {
                let watch = Watch::default();
                let asked = if asks { git.renew_trunk(&root, &watch) } else { git.trunk(&root) };
                // Away from the network it goes by what is known here.
                let trunk = asked.clone().or_else(|_| git.trunk(&root))?;
                let Some(trunk) = trunk else { return Err("git names no main branch here".into()) };
                let behind = git.who_is_behind(&root, &trunk, &folders, &watch)?;
                Ok::<_, String>((trunk, behind, asked.err()))
            }
        };
        self.in_background_on(&Disk::Here, window, cx, look, move |ws, found, window, cx| {
            folders.iter().for_each(|folder| ws.unmark_removing(folder, cx));
            match found {
                Ok((trunk, behind, offline)) if behind.is_empty() => {
                    ws.nothing_new(&project, &trunk, offline, window, cx)
                }
                Ok((trunk, behind, _)) => ws.follow(project, root, trunk, behind, cx),
                Err(why) => ws.say(Message::failed("Not updated", why), cx),
            }
        });
    }

    fn nothing_new(
        &mut self,
        project: &str,
        trunk: &Trunk,
        offline: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = offline {
            return self.say(Message::failed("Not updated", why), cx);
        }
        if let Some(news) = self.projects.works.trunk_news(&listing_key(project, WINDOWS)) {
            news.follows(&trunk.tip);
        }
        trunkr_ui::flash(window, cx, format!("Up to date with {}", visible_name(&trunk.name)));
    }

    fn follow(
        &mut self,
        project: String,
        root: String,
        trunk: Trunk,
        behind: Vec<Follows>,
        cx: &mut Context<Self>,
    ) {
        let key = listing_key(&project, WINDOWS);
        if let Some(news) = self.projects.works.trunk_news(&key) {
            news.follows(&trunk.tip);
        }
        let mut it = Following {
            project,
            root,
            trunk,
            many: behind.len(),
            left: Vec::new(),
            runs: false,
            went: Went::default(),
            clash: Vec::new(),
            stays: Vec::new(),
            said: None,
        };
        for Follows { folder, fit, .. } in behind {
            let Some(name) = self.row_name(&folder) else { continue };
            let goes = Goes { folder, name };
            match fit {
                Fit::Fits => it.left.push(goes),
                Fit::Clash(files) => it.clash.push((goes, files)),
                Fit::Open(files) => {
                    let has = if files.len() == 1 { "is" } else { "are" };
                    it.stays.push((goes, format!("{} {has} not committed", files_short(&files))));
                }
                Fit::InTheWay(files) => {
                    let has = if files.len() == 1 { "is" } else { "are" };
                    it.stays.push((goes, format!("{} {has} in the way", files_short(&files))));
                }
            }
        }
        self.projects.following.push(it);
        self.follow_on(cx);
    }

    /// The next one of each project whose agent rests.
    pub(super) fn follow_on(&mut self, cx: &mut Context<Self>) {
        for mut it in take(&mut self.projects.following) {
            if !it.runs {
                it.left.retain(|goes| self.spot_in(&goes.folder).is_some());
                let free = |goes: &Goes| {
                    let spot = self.spot_in(&goes.folder);
                    spot.is_some_and(|spot| !self.works_at(spot, cx))
                        && !self.is_removing(&goes.folder)
                        && !self.is_setting_up(&goes.folder)
                };
                match it.left.iter().position(free) {
                    Some(next) => {
                        let goes = it.left.remove(next);
                        it.runs = true;
                        self.update_one(&it, goes, cx);
                    }
                    None if it.said.is_none() => self.say_followed(&mut it, cx),
                    None => {}
                }
            }
            if it.runs || !it.left.is_empty() {
                self.projects.following.push(it);
            }
        }
    }

    fn update_one(&mut self, it: &Following, goes: Goes, cx: &mut Context<Self>) {
        self.mark_removing(&goes.folder, Some(UPDATING), false, cx);
        let (root, trunk) = (it.root.clone(), it.trunk.clone());
        let (git, path) = (service_on(&Disk::Here, cx), on_disk(&goes.folder).1);
        let went = it.went.clone();
        let work = cx
            .background_executor()
            .spawn(async move { git.bring_in(&root, &path, &trunk, false) });
        cx.spawn(async move |this, cx| {
            let took = work.await;
            let _ = this.update(cx, |ws, cx| ws.updated_one(&went, goes, took, cx));
        })
        .detach();
    }

    fn updated_one(
        &mut self,
        went: &Went,
        goes: Goes,
        took: Result<Took, String>,
        cx: &mut Context<Self>,
    ) {
        self.unmark_removing(&goes.folder, cx);
        let on = |it: &&mut Following| Rc::ptr_eq(&it.went, went);
        let renames = self.projects.went.len();
        let Some(it) = self.projects.following.iter_mut().find(on) else { return };
        it.runs = false;
        let (project, late, main) = (it.project.clone(), it.said, visible_name(&it.trunk.name));
        // The first message offers more than its Undo then.
        let offers = !it.clash.is_empty();
        let (folder, name) = (goes.folder.clone(), goes.name.clone());
        let mut done = false;
        let said = match took {
            Ok(Took::Done(moved)) => {
                done = true;
                it.went.borrow_mut().extend(moved.map(|moved| (goes, moved, renames)));
                Message::news(name, format!("Up to date with {main}"))
            }
            Ok(Took::Clash(files)) => {
                it.clash.push((goes, files));
                Message::news(name, format!("Would clash with {main} by now"))
            }
            Err(why) => {
                let said = Message::failed(name, format!("Not updated. {why}"));
                it.stays.push((goes, why));
                said
            }
        };
        if done {
            self.say_updated(&folder, cx);
        }
        self.checkout_moved(&project, &folder, cx);
        if let Some(late) = late {
            if !offers {
                self.take_message(late, cx);
            }
            let said = if went.borrow().is_empty() { said } else { Self::undo_all(said, went) };
            let id = self.put(said, cx);
            let on = |it: &&mut Following| Rc::ptr_eq(&it.went, went);
            if let Some(it) = self.projects.following.iter_mut().find(on) {
                it.said = Some(id);
            }
        }
        self.follow_on(cx);
    }

    fn say_followed(&mut self, it: &mut Following, cx: &mut Context<Self>) {
        let main = visible_name(&it.trunk.name);
        let names = |all: &[Goes]| all.iter().map(|goes| goes.name.clone()).collect::<Vec<_>>();
        let went: Vec<Goes> = it.went.borrow().iter().map(|(goes, ..)| goes.clone()).collect();
        let clash: Vec<(String, Vec<String>)> =
            it.clash.iter().map(|(goes, files)| (goes.name.clone(), files.clone())).collect();
        let stays: Vec<(String, String)> =
            it.stays.iter().map(|(goes, why)| (goes.name.clone(), why.clone())).collect();
        let said = report(&main, it.many, &names(&went), &names(&it.left), &clash, &stays);
        let failed = went.is_empty() && it.left.is_empty() && clash.is_empty();
        let message = if failed { Message::failed } else { Message::news };
        let message = message(said.title, said.line);
        let message = match said.why.is_empty() {
            true => message,
            false => message.why(said.why.join("\n")),
        };
        let undoes = !(went.is_empty() && it.left.is_empty());
        let message = if undoes { Self::undo_all(message, &it.went) } else { message };
        let asked = it.clash.iter().filter(|(goes, _)| self.agent_for(&goes.folder, cx).is_some());
        let asked: Vec<(Goes, Vec<String>)> = asked.cloned().collect();
        let (project, root, trunk) = (it.project.clone(), it.root.clone(), it.trunk.clone());
        let message = match (asked.len(), it.clash.as_slice()) {
            (0, [(goes, _)]) => {
                let goes = goes.clone();
                let here = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    let (project, root, trunk) = (project.clone(), root.clone(), trunk.clone());
                    ws.resolve_here(project, root, trunk, goes.clone(), window, cx)
                };
                and(message, undoes, "Merge and resolve", here)
            }
            (0, _) => message,
            (n, _) => {
                let label = if n == 1 { "Ask its agent" } else { "Ask their agents" };
                let ask = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    ws.ask_to_merge(&trunk, &asked, window, cx)
                };
                and(message, undoes, label, ask)
            }
        };
        it.said = Some(self.put(message, cx));
    }

    /// The agents of `clash` merge it themselves, and resolve what clashes.
    fn ask_to_merge(
        &mut self,
        trunk: &Trunk,
        clash: &[(Goes, Vec<String>)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (goes, files) in clash {
            let Some(pane) = self.agent_for(&goes.folder, cx) else {
                self.say(Message::failed(goes.name.clone(), "Its agent is gone"), cx);
                continue;
            };
            let sent = self.deliver(pane, &ask_text(trunk, files), Put::Send, window, cx);
            let line = format!("Asked to merge {}", visible_name(&trunk.name));
            self.say_sent(pane, &goes.name, &line, sent.map(|_| ()).map_err(str::to_owned), cx);
        }
    }

    /// Merges it into the one that clashes, for the user to resolve: the tab Git shows what.
    fn resolve_here(
        &mut self,
        project: String,
        root: String,
        trunk: Trunk,
        goes: Goes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(spot) = self.spot_in(&goes.folder) else { return };
        if self.is_removing(&goes.folder) || self.works_at(spot, cx) {
            return flash_refused(window, cx, "An agent works in it");
        }
        self.mark_removing(&goes.folder, Some(UPDATING), false, cx);
        let path = on_disk(&goes.folder).1;
        let work = move |git: &Git| git.bring_in(&root, &path, &trunk, true);
        self.in_background_on(&Disk::Here, window, cx, work, move |ws, took, window, cx| {
            ws.unmark_removing(&goes.folder, cx);
            ws.checkout_moved(&project, &goes.folder, cx);
            match took {
                Ok(_) => ws.show_changes_in(&goes.folder, window, cx),
                Err(why) => ws.say(Message::failed(goes.name, format!("Not updated. {why}")), cx),
            }
        });
    }

    fn undo_all(said: Message, went: &Went) -> Message {
        let went = went.clone();
        let said = said.sign(crate::icons::GIT_PULL);
        said.action("Undo", move |ws, _, cx| ws.go_back(&went, cx))
    }

    /// Takes back what came into those that `went` along. Those that still waited stay as they are.
    fn go_back(&mut self, went: &Went, cx: &mut Context<Self>) {
        let on = |it: &&mut Following| Rc::ptr_eq(&it.went, went);
        if let Some(it) = self.projects.following.iter_mut().find(on) {
            it.left.clear();
        }
        let mut stays = Vec::new();
        for (mut goes, moved, renames) in went.take().into_iter().rev() {
            goes.folder = self.projects.called_now(&goes.folder, renames);
            let Some(spot) = self.spot_in(&goes.folder) else {
                stays.push(format!("{}: Its folder is not there any more", goes.name));
                continue;
            };
            if self.works_at(spot, cx) || self.is_removing(&goes.folder) {
                stays.push(format!("{}: An agent works in it", goes.name));
                continue;
            }
            let project = self.projects.built[spot.0].folder.clone();
            let Some(root) = self.root_of(&project) else { continue };
            self.mark_removing(&goes.folder, Some(GOING_BACK), false, cx);
            let (git, path) = (service_on(&Disk::Here, cx), on_disk(&goes.folder).1);
            let work =
                cx.background_executor().spawn(async move { git.back(&root, &path, &moved) });
            cx.spawn(async move |this, cx| {
                let back = work.await;
                let _ = this.update(cx, |ws, cx| {
                    ws.unmark_removing(&goes.folder, cx);
                    ws.checkout_moved(&project, &goes.folder, cx);
                    if let Err(why) = back {
                        ws.say(Message::failed(goes.name, format!("Not undone. {why}")), cx);
                    }
                });
            })
            .detach();
        }
        if !stays.is_empty() {
            self.say(Message::failed("Not undone", stays.join(", ")), cx);
        }
    }

    /// The row of the checkout in `folder` says for a moment that it is done.
    fn say_updated(&mut self, folder: &str, cx: &mut Context<Self>) {
        let folder = folder.to_owned();
        self.projects.updated.push(folder.clone());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAID_FOR).await;
            let _ = this.update(cx, |ws, cx| {
                if let Some(at) = ws.projects.updated.iter().position(|it| *it == folder) {
                    ws.projects.updated.remove(at);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::workspace) fn updated_says(&self, folder: &str) -> Option<&'static str> {
        self.projects.updated.iter().any(|it| it == folder).then_some(UPDATED)
    }

    /// What the checkout in `folder` still gets, for its row's tooltip.
    pub(in crate::workspace) fn follows_later(&self, folder: &str) -> Option<String> {
        let waits = |it: &&Following| it.left.iter().any(|goes| goes.folder == folder);
        let it = self.projects.following.iter().find(waits)?;
        Some(format!("Gets {} once its agent rests", visible_name(&it.trunk.name)))
    }
}

/// `said` with one button more: the first, or a quieter one beside "Undo".
fn and(
    said: Message,
    beside: bool,
    label: &'static str,
    run: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Message {
    if beside { said.or(label, run) } else { said.action(label, run) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn the_message_says_who_follows_and_who_does_not() {
        let says = |many, went: &[&str], waits: &[&str], clash: &[&str], stays: &[&str]| {
            let clash: Vec<_> =
                clash.iter().map(|it| ((*it).into(), all(&["src/cart.rs"]))).collect();
            let stays: Vec<_> = stays.iter().map(|it| ((*it).into(), "why".into())).collect();
            let said = report("main", many, &all(went), &all(waits), &clash, &stays);
            (said.title, said.line)
        };
        let both = |title: &str, line: &str| (title.to_owned(), line.to_owned());
        assert_eq!(says(1, &["a"], &[], &[], &[]), both("a", "Up to date with main"));
        assert_eq!(says(1, &[], &["a"], &[], &[]), both("a", "Gets main once its agent rests"));
        assert_eq!(says(1, &[], &[], &["a"], &[]), both("a", "Would clash with main in cart.rs"));
        assert_eq!(says(1, &[], &[], &[], &["a"]), both("a", "Not updated. why"));
        assert_eq!(says(2, &["a", "b"], &[], &[], &[]), both("2 worktrees follow main", "a, b"));
        assert_eq!(
            says(3, &["a", "b"], &[], &["c"], &[]),
            both("2 of 3 follow main", "\u{201c}c\u{201d} would clash in cart.rs")
        );
        assert_eq!(
            says(3, &["a"], &["b"], &["c"], &[]),
            both(
                "1 of 3 follow main",
                "\u{201c}c\u{201d} would clash in cart.rs \u{b7} 1 waits for its agent"
            )
        );
        assert_eq!(
            says(2, &[], &["a", "b"], &[], &[]),
            both("Waiting to follow main", "2 wait for their agents")
        );
        assert_eq!(
            says(2, &[], &[], &["a"], &["b"]),
            both("None could follow main", "2 stay as they are")
        );
        let many = all(&["a/1.rs", "b/2.rs", "3.rs"]);
        assert_eq!(files_short(&many), "1.rs, 2.rs, 1 more");
    }

    #[test]
    fn what_is_new_is_told_once_and_counted_from_the_last_time() {
        let mut news = News::default();
        news.is_at("1");
        assert_eq!(news.due(), None, "what was there at the first look is no news");
        news.is_at("2");
        assert_eq!(news.due(), Some("1"));
        news.told = Some(Instant::now());
        news.looked();
        news.is_at("2");
        news.told = None;
        assert_eq!(news.due(), None, "that was told");
        news.told = Some(Instant::now());
        news.is_at("3");
        assert_eq!(news.due(), None, "the last message is not long ago");
        news.told = None;
        assert_eq!(news.due(), Some("1"), "nobody went along yet");
        news.follows("3");
        news.is_at("3");
        assert_eq!(news.due(), None);
    }
}
