//! Where the work in each checkout stands, for the end of its row: what is not committed, how far its
//! branch is from the one it follows, and its pull request.
//!
//! Only the rows that can be seen are asked about, while the window is in front, one after the other:
//! each about once a minute, sooner after something happened there, and later where git is slow. The
//! pull requests of a repository are one question to GitHub for all of its worktrees, no more often
//! than the tab Git asks for one ([`Pace`]). What was found stays until the next answer.
//!
//! Of a repository with several checkouts also which of them change the same lines ([`super::clash`]),
//! after something moved there, and which are behind the main branch, once that did ([`super::follow`]).
//!
//! Only of repositories on this computer: on a server each of these calls would be a trip there.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{Context, Window};
use trunkr_core::folder_move;
use trunkr_core::home::{inside, same_path};
use trunkr_core::path_links::is_network_path;
use trunkr_core::projects::{Checkout, GitState, Project, listing_key};
use trunkr_git::clash::Clash;
use trunkr_git::follow::Trunk;
use trunkr_git::github::{Moves, Pace, Spot, Trouble};
use trunkr_git::pulls::{Mark, News, RowPull, Watched, moves};
use trunkr_git::remote::Apart;
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git, RepoAt};
use trunkr_git::work::{Stands, Uncommitted};
use trunkr_ui::{flash_refused, mono_ms, motion};

use super::follow::{Behind, News as TrunkNews};
use super::{Projects, WINDOWS, from_disk, on_disk};
use crate::git_panel::gh_on;
use crate::workspace::git::service_on;
use crate::workspace::parts::Part;
use crate::workspace::{GitPullRequest, Pane, Workspace};

/// How old an answer gets where nothing happens.
const EVERY: Duration = Duration::from_secs(60);
/// The least after something did: more of the same may come.
const SOON: Duration = Duration::from_secs(2);
/// The least between two looks at who changes the same lines: that is several calls for each checkout.
const BESIDE: Duration = Duration::from_secs(10);
/// As many checkouts are compared at most.
const COMPARED: usize = 40;
/// An answer this old is asked for anew once the window is in front again.
const BACK: Duration = Duration::from_secs(10);
/// What a look took, this many times, is the least until the next one of its own accord.
const SHARE: u32 = 50;

/// The ring of checks that run turns in steps, not with every frame: they may run for long, and
/// each step draws the sidebar.
const STEP: Duration = Duration::from_millis(90);
const STEPS: u64 = 12;

/// When something is asked again.
#[derive(Default)]
struct Due {
    asked: Option<Instant>,
    took: Duration,
    /// Something happened there since.
    moved: bool,
}

impl Due {
    fn is_due(&self) -> bool {
        let Some(asked) = self.asked else { return true };
        let old = asked.elapsed();
        old >= EVERY.max(self.took * SHARE) || self.moved && old >= SOON.max(self.took * 5)
    }

    /// The same for what changes only when something happens.
    fn is_due_after_a_move(&self) -> bool {
        let Some(asked) = self.asked else { return true };
        self.moved && asked.elapsed() >= BESIDE.max(self.took * SHARE)
    }

    fn answered(&mut self, began: Instant) {
        (self.asked, self.took) = (Some(began), began.elapsed());
    }

    fn back(&mut self) {
        self.moved |= self.asked.is_some_and(|asked| asked.elapsed() >= BACK);
    }
}

#[derive(Default)]
struct Files {
    due: Due,
    /// Where git found it. It stays there as long as it is listed.
    at: Option<RepoAt>,
    now: Uncommitted,
}

/// What is known of the branches of one repository.
#[derive(Default)]
struct Branches {
    due: Due,
    /// Those asked about last, with the commit each was at.
    asked: Vec<(String, String)>,
    stands: HashMap<String, Stands>,
    pace: Pace,
    /// The branches GitHub was asked about last, and what it said.
    wanted: Vec<String>,
    said: Vec<Option<RowPull>>,
    pulls: HashMap<String, RowPull>,
    /// What is told of them.
    watched: Watched,
    /// Something was pushed since checks were seen running: they begin a moment after that.
    pushed: bool,
    /// The branch everybody's work goes to, and what the user knows of it.
    trunk: Option<Trunk>,
    news: TrunkNews,
    /// The checkouts that change the same lines.
    beside: Due,
    clashes: Vec<Clash>,
}

#[derive(Default)]
pub(super) struct Works {
    /// By [`listing_key`] of the checkout's folder.
    files: HashMap<String, Files>,
    /// By [`listing_key`] of the project's folder.
    branches: HashMap<String, Branches>,
    /// One look at a time.
    running: bool,
    turning: bool,
}

impl Works {
    /// The checkouts have the names `moves` gives them. Git finds them anew.
    pub(super) fn move_folders(&mut self, moves: &folder_move::Moves) {
        let by_now = |key: String| listing_key(&moves.now(&key), WINDOWS);
        let files = std::mem::take(&mut self.files).into_iter();
        self.files = files
            .map(|(key, known)| match moves.to(&key) {
                Some(_) => (by_now(key), Files { now: known.now, ..Files::default() }),
                None => (key, known),
            })
            .collect();
        let branches = std::mem::take(&mut self.branches).into_iter();
        self.branches = branches.map(|(key, known)| (by_now(key), known)).collect();
        for Clash { sides: (one, other), .. } in
            self.branches.values_mut().flat_map(|known| &mut known.clashes)
        {
            (*one, *other) = (moves.now(one), moves.now(other));
        }
    }

    /// What the user knows of the main branch of the project kept under `key`.
    pub(super) fn trunk_news(&mut self, key: &str) -> Option<&mut TrunkNews> {
        self.branches.get_mut(key).map(|known| &mut known.news)
    }

    pub(super) fn trunk_of(&self, key: &str) -> Option<&Trunk> {
        self.branches.get(key)?.trunk.as_ref()
    }

    pub(super) fn clashes(&self, key: &str) -> &[Clash] {
        self.branches.get(key).map(|known| known.clashes.as_slice()).unwrap_or_default()
    }
}

/// What a checkout's row says of the work in it.
#[derive(Clone, Copy, Default)]
pub(in crate::workspace) struct Work<'a> {
    pub(in crate::workspace) files: Uncommitted,
    pub(in crate::workspace) apart: Apart,
    pub(in crate::workspace) pull: Option<&'a RowPull>,
}

/// One look, as it leaves the UI thread.
enum Look {
    Files { key: String, folder: String, at: Option<RepoAt> },
    Branches { key: String, root: String, branches: Vec<(String, String)> },
    Beside(Beside),
}

/// The checkouts of a project held against each other, and against the main branch where that moved
/// on from the commit `since`.
struct Beside {
    key: String,
    root: String,
    trunk: Trunk,
    folders: Vec<String>,
    since: Option<String>,
}

enum Answer {
    Files(String, Option<RepoAt>, Option<Uncommitted>),
    Branches(String, Vec<(String, String)>, Option<Vec<Stands>>, Option<Trunk>),
    Beside(String, Option<Vec<Clash>>, Option<Behind>),
}

impl Look {
    fn run(self, git: &Git) -> Answer {
        match self {
            Look::Files { key, folder, at } => {
                let at = at.or_else(|| git.repo_at(&folder).ok());
                let now = at.as_ref().and_then(|at| git.uncommitted(at, &Watch::default()).ok());
                Answer::Files(key, at.filter(|_| now.is_some()), now)
            }
            Look::Branches { key, root, branches } => {
                let stands = git.branches_stand(&root, &branches).ok();
                Answer::Branches(key, branches, stands, git.trunk(&root).ok().flatten())
            }
            Look::Beside(Beside { key, root, trunk, folders, since }) => {
                let watch = Watch::default();
                let clashes = git.clashes(&root, &trunk, &folders, &watch).ok();
                let behind = since.and_then(|since| {
                    let new = git.new_in(&root, &trunk, &since).ok()?;
                    let all = git.who_is_behind(&root, &trunk, &folders, &watch).ok()?;
                    Some(Behind { trunk, new, all })
                });
                Answer::Beside(key, clashes, behind)
            }
        }
    }
}

impl Workspace {
    /// The checkouts whose rows show and are asked about, the chosen one first.
    fn seen_checkouts(&self) -> Vec<(usize, usize)> {
        let chosen = self.chosen_spot();
        let looked_at = |&(at, c): &(usize, usize)| {
            let project = &self.projects.built[at];
            let row = &project.checkouts[c];
            // A folded one shows its name alone.
            let folded = project.checkouts.len() > 1 && self.projects.kept.is_folded(project);
            project.server().is_none()
                && project.git == GitState::Repo
                && !(folded || row.gone || is_network_path(&row.folder))
        };
        let mut seen: Vec<_> = self.checkout_rows_listed().into_iter().filter(looked_at).collect();
        seen.sort_by_key(|spot| Some(*spot) != chosen);
        seen
    }

    /// Those of the projects in which checks ran when somebody looked last: how they end is told also
    /// where no row shows it.
    fn watched_checkouts(&self) -> Vec<(usize, usize)> {
        let Projects { built, works, .. } = &self.projects;
        let waits = |project: &Project| {
            let known = works.branches.get(&listing_key(&project.folder, WINDOWS));
            known.is_some_and(|known| known.watched.waits())
        };
        let waiting = built.iter().enumerate().filter(|(_, project)| waits(project));
        waiting.flat_map(|(at, p)| (0..p.checkouts.len()).map(move |row| (at, row))).collect()
    }

    /// All of the project whose worktrees are cleaned up: that goes by how each stands.
    fn cleaned_checkouts(&self) -> Vec<(usize, usize)> {
        let of = self.clean_up_of().map(|(folder, _)| folder);
        let is = |project: &Project| of.is_some_and(|of| same_path(&project.folder, of, WINDOWS));
        let Some(at) = self.projects.built.iter().position(is) else { return Vec::new() };
        let rows = self.projects.built[at].checkouts.iter().enumerate();
        let rows = rows.filter(|(_, row)| !row.gone && !is_network_path(&row.folder));
        rows.map(|(row, _)| (at, row)).collect()
    }

    /// Asks what is due of the rows that show, and goes on until nothing is.
    pub(in crate::workspace) fn look_at_work(&mut self, cx: &mut Context<Self>) {
        self.follow_on(cx);
        // The card that cleans up shows them too, whatever the sidebar does.
        let cleaned = self.cleaned_checkouts();
        if cx.active_window().is_none() || !(self.sidebar.visible || !cleaned.is_empty()) {
            return self.ask_pulls(&self.watched_checkouts(), cx);
        }
        let mut seen = if self.sidebar.visible { self.seen_checkouts() } else { Vec::new() };
        for spot in cleaned {
            if !seen.contains(&spot) {
                seen.push(spot);
            }
        }
        let mut asked = seen.clone();
        for spot in self.watched_checkouts() {
            if !asked.contains(&spot) {
                asked.push(spot);
            }
        }
        self.ask_pulls(&asked, cx);
        self.turn_rings(cx);
        if self.projects.works.running {
            return;
        }
        let Some(look) = self.next_look(&seen, &asked) else { return };
        self.projects.works.running = true;
        let git = service_on(&Disk::Here, cx);
        let task = cx.background_executor().spawn(async move {
            let began = Instant::now();
            (began, look.run(&git))
        });
        cx.spawn(async move |this, cx| {
            let (began, answer) = task.await;
            let _ = this.update(cx, |ws, cx| {
                ws.projects.works.running = false;
                ws.take_work(began, answer, cx);
                ws.look_at_work(cx);
            });
        })
        .detach();
    }

    /// `asked`: with the rows whose branch alone is of interest.
    fn next_look(&mut self, seen: &[(usize, usize)], asked: &[(usize, usize)]) -> Option<Look> {
        let Projects { built, works, watch, .. } = &mut self.projects;
        let mut projects = HashSet::new();
        for &(at, _) in seen.iter().filter(|(at, _)| projects.insert(*at)) {
            let project = &built[at];
            let key = listing_key(&project.folder, WINDOWS);
            let Some(root) = watch.root(&key) else { continue };
            let its = asked.iter().filter(|spot| spot.0 == at);
            let on = |spot: &(usize, usize)| {
                let row = &project.checkouts[spot.1];
                Some((row.branch.clone()?, row.head.clone()?))
            };
            let mut branches: Vec<(String, String)> = its.filter_map(on).collect();
            branches.sort();
            let known = works.branches.entry(key.clone()).or_default();
            known.due.moved |= known.asked != branches;
            if known.due.is_due() {
                known.due.moved = false;
                return Some(Look::Branches { key, root, branches });
            }
        }
        for &(at, c) in seen {
            let folder = &built[at].checkouts[c].folder;
            let key = listing_key(folder, WINDOWS);
            let files = works.files.entry(key.clone()).or_default();
            if files.due.is_due() {
                files.due.moved = false;
                return Some(Look::Files { key, folder: folder.clone(), at: files.at.clone() });
            }
        }
        projects.into_iter().find_map(|at| {
            let project = &built[at];
            let key = listing_key(&project.folder, WINDOWS);
            let (root, known) = (watch.root(&key)?, works.branches.get_mut(&key)?);
            let since = known.news.due().map(str::to_owned);
            let due = since.is_some() || known.beside.is_due_after_a_move();
            let rows = project.checkouts.iter();
            let rows = rows.filter(|row| !row.gone && !is_network_path(&row.folder));
            let folders: Vec<String> =
                rows.take(COMPARED).map(|row| on_disk(&row.folder).1).collect();
            let trunk = known.trunk.clone().filter(|_| due && folders.len() > 1)?;
            known.beside.moved = false;
            known.news.looked();
            Some(Look::Beside(Beside { key, root, trunk, folders, since }))
        })
    }

    fn take_work(&mut self, began: Instant, answer: Answer, cx: &mut Context<Self>) {
        let works = &mut self.projects.works;
        let changed = match answer {
            Answer::Files(key, at, now) => {
                let Some(files) = works.files.get_mut(&key) else { return };
                files.due.answered(began);
                files.at = at;
                let now = now.unwrap_or_default();
                let changed = std::mem::replace(&mut files.now, now) != now;
                if changed {
                    self.beside_moved(&key);
                }
                changed
            }
            Answer::Beside(key, clashes, behind) => {
                let Some(known) = works.branches.get_mut(&key) else { return };
                known.beside.answered(began);
                let clashes = clashes.unwrap_or_else(|| std::mem::take(&mut known.clashes));
                let changed = known.clashes != clashes;
                known.clashes = clashes;
                if let Some(behind) = behind {
                    self.trunk_moved(&key, behind, cx);
                }
                changed
            }
            Answer::Branches(key, asked, stands, trunk) => {
                let Some(known) = works.branches.get_mut(&key) else { return };
                known.due.answered(began);
                known.beside.moved |= known.asked != asked || known.trunk != trunk;
                known.asked = asked;
                if let Some(trunk) = &trunk {
                    known.news.is_at(&trunk.tip);
                }
                known.trunk = trunk;
                let Some(stands) = stands else { return };
                let of = |stands: Stands| (stands.branch.clone(), stands);
                let stands: HashMap<_, _> = stands.into_iter().map(of).collect();
                let pushed = |(branch, now): (&String, &Stands)| {
                    known.stands.get(branch).is_some_and(|before| before.is_elsewhere(now))
                };
                if stands.iter().any(pushed) {
                    known.pushed = true;
                    known.pace.hint();
                }
                let changed = known.stands != stands;
                known.stands = stands;
                changed
            }
        };
        if changed {
            self.notify_part(Part::Sidebar, cx);
        }
    }

    /// Something else is in the checkout kept under `key` now: it may clash with another one, or not
    /// any more.
    fn beside_moved(&mut self, key: &str) {
        let Projects { built, works, .. } = &mut self.projects;
        let is = |row: &Checkout| listing_key(&row.folder, WINDOWS) == key;
        let Some(project) = built.iter().find(|project| project.checkouts.iter().any(is)) else {
            return;
        };
        if let Some(known) = works.branches.get_mut(&listing_key(&project.folder, WINDOWS)) {
            known.beside.moved = true;
        }
    }

    /// Asks GitHub about the pull requests of the branches that show, a repository at a time.
    fn ask_pulls(&mut self, seen: &[(usize, usize)], cx: &mut Context<Self>) {
        let mut asks: Vec<(String, Vec<String>, Vec<Spot>)> = Vec::new();
        let Projects { built, works, .. } = &mut self.projects;
        let mut projects = HashSet::new();
        for &(at, _) in seen.iter().filter(|(at, _)| projects.insert(*at)) {
            let project = &built[at];
            let key = listing_key(&project.folder, WINDOWS);
            let Some(known) = works.branches.get_mut(&key) else { continue };
            let (mut names, mut spots) = (Vec::new(), Vec::new());
            for row in
                seen.iter().filter(|spot| spot.0 == at).map(|spot| &project.checkouts[spot.1])
            {
                let Some(name) = &row.branch else { continue };
                let Some(spot) = known.stands.get(name).and_then(|it| it.spot.clone()) else {
                    continue;
                };
                // What was merged stays so.
                let over = known.pulls.get(name).and_then(RowPull::merged_at);
                if over.is_none() || over != row.head.as_deref() {
                    names.push(name.clone());
                    spots.push(spot);
                }
            }
            if names.is_empty() {
                continue;
            }
            if names.iter().any(|name| !known.wanted.contains(name)) {
                known.pace.hint();
            }
            if known.pace.due(mono_ms()) {
                known.wanted = names.clone();
                asks.push((key, names, spots));
            }
        }
        for (key, names, spots) in asks {
            let gh = gh_on(&Disk::Here, cx);
            let git = service_on(&Disk::Here, cx);
            let task = cx.background_executor().spawn(async move {
                let found = gh.pulls(&spots, &Watch::default());
                let merged = found.iter().flatten().flatten().filter_map(RowPull::merged_at);
                merged.for_each(|tip| git.merged_at_github(tip));
                found
            });
            cx.spawn(async move |this, cx| {
                let found = task.await;
                let _ = this.update(cx, |ws, cx| ws.take_pulls(&key, names, found, cx));
            })
            .detach();
        }
    }

    fn take_pulls(
        &mut self,
        key: &str,
        names: Vec<String>,
        found: Result<Vec<Option<RowPull>>, Trouble>,
        cx: &mut Context<Self>,
    ) {
        let Some(known) = self.projects.works.branches.get_mut(key) else { return };
        // The tab Git says why there is no answer, where somebody asks for one.
        let Ok(found) = found else {
            let runs = known.watched.waits();
            return known.pace.answered(mono_ms(), Moves { runs, ..Moves::default() });
        };
        let mut changed = false;
        let mut happened = Vec::new();
        for (name, pull) in names.into_iter().zip(&found) {
            let last = known.pulls.get(&name);
            changed |= last != pull.as_ref();
            if let Some(pull) = pull {
                let news = known.watched.news(last, pull);
                happened.extend(news.map(|news| (name.clone(), pull.clone(), news)));
            }
            match pull {
                Some(pull) => known.pulls.insert(name, pull.clone()),
                None => known.pulls.remove(&name),
            };
        }
        known.watched.keep(&found);
        let mut next = moves(&known.said, &found);
        next.runs |= known.watched.waits();
        known.pushed &= !next.runs;
        next.unsettled = known.pushed;
        known.pace.answered(mono_ms(), next);
        known.said = found;
        if changed {
            self.notify_part(Part::Sidebar, cx);
        }
        self.turn_rings(cx);
        self.tell_clean_up(cx);
        self.pulls_moved(key, happened, cx);
    }

    /// What `happened` to the pull requests of the branches of the project kept under `key`.
    fn pulls_moved(
        &mut self,
        key: &str,
        happened: Vec<(String, RowPull, News)>,
        cx: &mut Context<Self>,
    ) {
        if happened.is_empty() {
            return;
        }
        let is = |project: &&Project| listing_key(&project.folder, WINDOWS) == *key;
        let Some(project) = self.projects.built.iter().find(is) else { return };
        let of = |(branch, pull, news): (String, RowPull, News)| {
            let on = |row: &&Checkout| row.branch.as_ref() == Some(&branch);
            let row = project.checkouts.iter().find(on)?;
            // With commits since, it is not what was merged.
            let holds = pull.merged_at().is_none_or(|tip| row.head.as_deref() == Some(tip));
            let tells = holds && !self.shows_pull(&row.folder, cx);
            tells.then(|| (row.folder.clone(), pull, news))
        };
        let happened: Vec<_> = happened.into_iter().filter_map(of).collect();
        let id = project.id.clone();
        self.tell_pulls(&id, happened, cx);
    }

    /// The checks of `pull` did not all end yet: how they do is told then.
    pub(super) fn watch_pull(&mut self, project: &str, pull: &RowPull) {
        let folder = self.project_of_entry(project).map(|project| project.folder.clone());
        let key = folder.map(|folder| listing_key(&folder, WINDOWS)).unwrap_or_default();
        if let Some(known) = self.projects.works.branches.get_mut(&key) {
            known.watched.go_on(pull);
        }
    }

    /// Whether what happens to the pull request of `branch` in the checkout at `root` is told by its
    /// row's look.
    pub(crate) fn tells_of_pull(&self, root: &str, branch: &str) -> bool {
        let Some(spot) = self.spot_in(root) else { return false };
        let key = listing_key(&self.projects.built[spot.0].folder, WINDOWS);
        let known = self.projects.works.branches.get(&key);
        known.is_some_and(|known| known.pulls.contains_key(branch))
    }

    /// The tab Git read the pull request of `branch` in the checkout at `root`: its row says the
    /// same from then on. `shown`: it is on screen there.
    pub(crate) fn pull_was_read(
        &mut self,
        root: &str,
        branch: &str,
        pull: RowPull,
        shown: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(tip) = pull.merged_at() {
            service_on(&Disk::Here, cx).merged_at_github(tip);
        }
        let Some(folder) = from_disk(&Disk::Here, root) else { return };
        let of = |p: &&Project| p.checkouts.iter().any(|c| same_path(&c.folder, &folder, WINDOWS));
        let Some(project) = self.projects.built.iter().find(of) else { return };
        let (key, project_id) = (listing_key(&project.folder, WINDOWS), project.id.clone());
        let Some(known) = self.projects.works.branches.get_mut(&key) else { return };
        let news = known.watched.news(known.pulls.get(branch), &pull);
        if known.pulls.get(branch) != Some(&pull) {
            known.pulls.insert(branch.to_owned(), pull.clone());
            self.notify_part(Part::Sidebar, cx);
            self.turn_rings(cx);
        }
        if let Some(news) = news.filter(|_| !shown) {
            self.tell_pulls(&project_id, vec![(folder, pull, news)], cx);
        }
    }

    /// Something happened in `folder` or below it, or anywhere (`None`): its row is asked about soon.
    pub(crate) fn work_moved(&mut self, folder: Option<&str>) {
        let works = &mut self.projects.works;
        let Some(folder) = folder else {
            works.files.values_mut().for_each(|files| files.due.moved = true);
            works.branches.values_mut().for_each(|known| known.due.moved = true);
            return;
        };
        let within = |row: &str| inside(folder, row, WINDOWS);
        for project in &self.projects.built {
            // The innermost: a worktree may be in the folder of another.
            let its = project.checkouts.iter().filter(|row| within(&row.folder));
            let Some(row) = its.max_by_key(|row| row.folder.len()) else { continue };
            if let Some(files) = works.files.get_mut(&listing_key(&row.folder, WINDOWS)) {
                files.due.moved = true;
            }
            if let Some(known) = works.branches.get_mut(&listing_key(&project.folder, WINDOWS)) {
                (known.due.moved, known.beside.moved) = (true, true);
            }
        }
    }

    /// The window is in front again: what was asked a while ago may not hold any more.
    pub(in crate::workspace) fn work_is_seen_again(&mut self) {
        let works = &mut self.projects.works;
        works.files.values_mut().for_each(|files| files.due.back());
        for known in works.branches.values_mut() {
            known.due.back();
            // They may come from the page where they merged it.
            known.pace.show(mono_ms());
        }
    }

    /// All of it is asked about anew, whenever that was last.
    #[cfg(test)]
    pub(in crate::workspace) fn look_at_work_anew(&mut self, cx: &mut Context<Self>) {
        let works = &mut self.projects.works;
        works.files.values_mut().for_each(|files| files.due.asked = None);
        for known in works.branches.values_mut() {
            (known.due.asked, known.beside.asked) = (None, None);
            known.pace.hint();
        }
        self.look_at_work(cx);
    }

    /// Forgets the rows that are gone.
    pub(super) fn prune_work(&mut self) {
        let Projects { built, works, .. } = &mut self.projects;
        let key = |folder: &String| listing_key(folder, WINDOWS);
        let projects: HashSet<String> = built.iter().map(|p| key(&p.folder)).collect();
        let rows = built.iter().flat_map(|p| &p.checkouts);
        let rows: HashSet<String> = rows.map(|row| key(&row.folder)).collect();
        works.files.retain(|key, _| rows.contains(key));
        works.branches.retain(|key, _| projects.contains(key));
    }

    /// What the row of the checkout at `spot` says of the work in it.
    pub(in crate::workspace) fn work_at(&self, spot: (usize, usize)) -> Work<'_> {
        let project = &self.projects.built[spot.0];
        let row = &project.checkouts[spot.1];
        let works = &self.projects.works;
        let files = works.files.get(&listing_key(&row.folder, WINDOWS));
        let known = works.branches.get(&listing_key(&project.folder, WINDOWS));
        let branch = row.branch.as_deref();
        let stands = known.zip(branch).and_then(|(known, branch)| known.stands.get(branch));
        let pull = known.zip(branch).and_then(|(known, branch)| known.pulls.get(branch));
        // Merged was what the branch was at then. With commits since, another one may come.
        let holds =
            |pull: &&RowPull| pull.merged_at().is_none_or(|tip| row.head.as_deref() == Some(tip));
        Work {
            files: files.map(|files| files.now).unwrap_or_default(),
            // A pane's own look is newer.
            apart: self.pane_apart(&row.folder).or(stands.map(|it| it.apart)).unwrap_or_default(),
            pull: pull.filter(holds),
        }
    }

    /// How far the checkout in `folder` is from its upstream, while a pane is open there.
    fn pane_apart(&self, folder: &str) -> Option<Apart> {
        let here = |p: &&Pane| p.git.root().is_some_and(|root| same_path(root, folder, WINDOWS));
        let (ahead, behind) = self.panes.values().find(here)?.git.ahead_behind();
        let count = |n: i64| u32::try_from(n).unwrap_or(0);
        Some(Apart { ahead: count(ahead), behind: count(behind) })
    }

    /// The pull request of the checkout at `spot`, in the tab Git.
    pub(in crate::workspace) fn show_pull(
        &mut self,
        spot: (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(place) = self.place_at(spot) else { return };
        if self.chosen_spot() != Some(spot) || self.page.is_some() {
            self.choose(place, window, cx);
        }
        self.git_pull_request(&GitPullRequest, window, cx);
    }

    /// The same of the checkout in `folder`, while it is listed.
    pub(in crate::workspace) fn show_pull_in(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.spot_in(folder) {
            Some(spot) => self.show_pull(spot, window, cx),
            None => flash_refused(window, cx, "Its worktree is gone"),
        }
    }

    /// What is not committed in the checkout in `folder`, and its conflicts, in the tab Git.
    pub(super) fn show_changes_in(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(spot) = self.spot_in(folder) else { return };
        let Some(place) = self.place_at(spot) else { return };
        if self.chosen_spot() != Some(spot) || self.page.is_some() {
            self.choose(place, window, cx);
        }
        self.git_changes(window, cx);
    }

    /// How far a turning ring is, in turns: the same for every one.
    pub(in crate::workspace) fn ring_at() -> f32 {
        let step = mono_ms() / STEP.as_millis() as u64 % STEPS;
        step as f32 / STEPS as f32
    }

    /// Turns the rings of the checks that run, as long as one shows and the window is in front.
    fn turn_rings(&mut self, cx: &mut Context<Self>) {
        if self.projects.works.turning || !self.rings_turn(cx) {
            return;
        }
        self.projects.works.turning = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(STEP).await;
                let turns = this.update(cx, |ws, cx| {
                    let turns = ws.rings_turn(cx);
                    ws.projects.works.turning = turns;
                    ws.notify_part(Part::Sidebar, cx);
                    turns
                });
                if !turns.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn rings_turn(&self, cx: &Context<Self>) -> bool {
        let runs = |spot: &(usize, usize)| {
            self.work_at(*spot).pull.is_some_and(|pull| pull.mark() == Mark::Runs)
        };
        motion::moving(cx)
            && self.sidebar.visible
            && cx.active_window().is_some()
            && self.seen_checkouts().iter().any(runs)
    }
}
