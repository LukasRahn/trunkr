//! The projects in the window, worked out from the config's saved workspaces
//! ([`trunkr_core::projects`]) and what git lists for their folders ([`watch`]), which of their
//! checkouts each open tab belongs to, and which one the user is in.
//!
//! One on a server is there like any other ([`there`]): its folders are
//! [`ServerPlace::text`](trunkr_core::server_place::ServerPlace::text)s, which nothing here finds.
//!
//! A tab that shows a saved entry belongs where that entry is. Every other one keeps its place in
//! the session, so a `cd` or an agent working elsewhere does not move it.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gpui::{App, Context, Window};
use serde_json::{Value, json};
use trunkr_config::repair::Config;
use trunkr_core::folder_move::Moves;
use trunkr_core::home::{same_path, short_path};
use trunkr_core::layout::{PaneId, Tabs};
use trunkr_core::path_links::ws_link_key;
use trunkr_core::projects::{
    self, Kept, Listing, Look, Place, Project, TabFacts, Trouble, build, entry_server, folder_of,
    has_folder, is_local, listing_key, place_at, place_of,
};
use trunkr_core::session::Tab;
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_core::tree::{all_leaves, normalize_tree};
use trunkr_core::workspaces;
use trunkr_git::service::Disk;
use trunkr_ui::flash_refused;

use super::Workspace;
use super::about::note_there;
use crate::config::AppConfig;
use crate::folder_move::is_under_way;
use crate::launch::NOT_HERE;

mod add;
mod bring_back;
mod by_agent;
mod change_server;
mod clash;
mod clean_up;
mod clone;
mod commands;
mod drafts;
mod empty;
mod finish;
mod follow;
mod found_folder;
mod make;
mod manage;
mod moved;
mod new_worktree;
mod pending;
mod picture;
mod pull_news;
mod remove;
mod rename_folder;
mod renamed;
mod setup;
mod setup_form;
mod setup_output;
mod there;
mod topics;
mod watch;
mod went_to;
mod work;

pub(crate) use add::{bindings, subfolders};
pub(super) use by_agent::{Asked, NewProject, Of};
pub(super) use clean_up::CLEAN_UP;
pub(crate) use clean_up::CleanUpWorktrees;
pub(crate) use commands::{ShowProject, ShowWorktree};
pub(crate) use drafts::JustStart;
pub(super) use drafts::{NO_FOLDER, what_starts};
pub(super) use follow::UPDATE_ALL;
pub(crate) use follow::UpdateWorktrees;
pub(crate) use make::MakeProject;
pub(super) use new_worktree::{AskedWorktree, Plan, PlannedFor};
pub(super) use pending::Pending;
pub(crate) use picture::{Picture, tile};
pub(super) use setup::{FAILED as SETUP_FAILED, WORKTREE_SETUP};
pub(crate) use setup_form::SetUpWorktrees;
pub(super) use there::{There, agents_there, from_disk, on_disk};
pub(super) use work::Work;

const WINDOWS: bool = cfg!(windows);

/// What the window knows of the projects.
#[derive(Default)]
pub(super) struct Projects {
    pub(super) built: Vec<Project>,
    /// The user's home folder, which is no project of its own.
    home: String,
    /// What the open tabs were placed by when `built` was made, in their order.
    seen: Vec<Seen>,
    /// What git said, by [`listing_key`] of the project's folder.
    listings: HashMap<String, Listing>,
    watch: watch::Watch,
    /// The checkout the user chose that has no tab open: its empty view stands where the panes do,
    /// until a pane becomes the active one. The next start shows it again.
    pub(super) chosen: Option<Place>,
    /// The order, the folds and the names, of this device.
    pub(super) kept: Kept,
    /// The config has `kept`, or gets it with the next save. Without it a start writes nothing.
    keeps: bool,
    /// The projects that list all of their checkouts, by id. Not saved.
    pub(super) all_shown: HashSet<String>,
    /// What git is making, and what it could not, and the key of the last of them.
    pub(super) pending: Vec<Pending>,
    last_pending: u64,
    /// The worktrees that are being removed, or looked at for that.
    removing: Vec<remove::Removing>,
    /// What was ticked to be cleaned up, while it goes.
    cleaning: Option<clean_up::Cleaning>,
    /// The card open for that, and the folder of its project.
    clean_up_card: Option<(String, gpui::WeakEntity<clean_up::CleanUpCard>)>,
    /// The worktrees that go along with what is new in the main branch, by project, and those whose
    /// row says that they just did.
    following: Vec<follow::Following>,
    updated: Vec<String>,
    /// The message about new commits there, by project.
    told_of_trunk: HashMap<String, u64>,
    /// The clashes somebody looked at.
    clash_seen: HashSet<String>,
    /// The worktrees whose branch is to be called as their topic, by folder ([`topics`]).
    naming: HashMap<String, Naming>,
    /// The servers of the projects, by the id of their SSH profile.
    servers: HashMap<String, There>,
    /// The connected ones whose projects git was asked about since they are.
    asked: HashSet<String>,
    /// The one a folder is being chosen on.
    choosing: Option<String>,
    /// The config has the worktrees of projects on servers from the last run.
    keeps_worktrees: bool,
    pictures: picture::Pictures,
    works: work::Works,
    /// What runs, or ran last, as the setup of a worktree.
    setups: Vec<setup::Run>,
    /// What this run knows of the folders "Just start" made.
    drafting: drafts::Drafting,
    /// The repositories that go by another name at GitHub now.
    names: renamed::Names,
    /// The folder that gets another name, or is looked at for that.
    renaming: Option<rename_folder::Renaming>,
    /// Where folders went in this run, one after the other, for what only a message has to undo
    /// ([`Projects::since`]).
    went: Vec<Moves>,
    /// The folder a project had, by its id, where the one the user picked was not it, or nobody can tell
    /// ([`found_folder`]).
    left_behind: HashMap<String, found_folder::LeftBehind>,
    /// How many are on their way to a folder that was found.
    coming: usize,
    /// Where the folders are that went elsewhere without the app.
    whereabouts: went_to::Whereabouts,
}

/// How often it was tried to rename a worktree's branch in this run, and whether git is at it.
#[derive(Default)]
struct Naming {
    done: u8,
    running: bool,
}

/// A tab's [`TabFacts`], kept, and the checkout they led to.
struct Seen {
    entry: Option<String>,
    place: Option<Place>,
    folder: Option<String>,
    spot: Option<(usize, usize)>,
}

impl Seen {
    /// Whether a tab still says the same.
    fn is(&self, tab: &TabFacts) -> bool {
        let place = |p: &Place| (p.project.clone(), p.folder.clone());
        self.entry.as_deref() == tab.entry
            && self.folder.as_deref() == tab.folder
            && self.place.as_ref().map(place) == tab.place.map(place)
    }
}

/// Whose settings a tab's panes take: its own saved entry, and all entry ids of its project.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Level {
    pub own: Option<String>,
    /// The lead first; empty for a loose tab.
    pub ids: Vec<String>,
}

pub(super) fn home() -> String {
    trunkr_config::paths::home_dir().unwrap_or_default().to_string_lossy().into_owned()
}

/// `folder` as the window says it, one spelling everywhere: the home folder as `~`, and nothing in
/// it that would draw lines of its own. A server's folder as the path it has there.
pub(crate) fn shown_folder(folder: &str) -> String {
    visible_name(&short_path(folder, &home(), cfg!(windows)))
}

/// [`shown_folder`] of `folder` as git on `disk` names it.
pub(crate) fn shown_folder_on(disk: &Disk, folder: &str) -> String {
    from_disk(disk, folder).map_or_else(|| visible_name(folder), |folder| shown_folder(&folder))
}

fn facts<'a>(tab: &'a Tab, folder: Option<&'a str>) -> TabFacts<'a> {
    TabFacts { entry: tab.workspace_id.as_deref(), place: tab.place.as_ref(), folder }
}

/// `config` with `value` as what this device keeps in `ui.<key>`.
fn with_ui(config: &Config, key: &str, value: &str) -> Config {
    let mut next = config.clone();
    if let Value::Object(ui) = next.entry("ui").or_insert_with(|| json!({})) {
        ui.insert(key.into(), value.into());
    }
    next
}

/// Whether `tab` shows a saved entry the config still has.
pub(super) fn is_linked(tab: &Tab, config: &Config) -> bool {
    tab.workspace_id.as_deref().is_some_and(|id| workspaces::find(config, id).is_some())
}

/// The projects of `config` while `tabs` are open and `chosen` is shown without one.
fn built(
    config: &Config,
    tabs: &Tabs,
    chosen: Option<&Place>,
    listings: &HashMap<String, Listing>,
    kept: &Kept,
    home: &str,
) -> Vec<Project> {
    let open = (0..tabs.count()).filter_map(|i| tabs.tab(i));
    let used = open.filter(|tab| !is_linked(tab, config)).filter_map(|tab| tab.place.as_ref());
    // Git's word on a worktree counts once it is there.
    let unasked = |at: &&Place| !listings.contains_key(&listing_key(&at.project, WINDOWS));
    let used: Vec<Place> = used.chain(chosen.filter(unasked)).cloned().collect();
    build(&Look { config, listings, used: &used, kept, home, windows: WINDOWS })
}

fn level(tab: &TabFacts, built: &[Project], home: &str) -> Level {
    let Some((project, _)) = place_of(tab, built, home, WINDOWS) else { return Level::default() };
    let ids = built[project].entries.clone();
    let own = tab.entry.filter(|own| ids.iter().any(|id| id == own)).map(str::to_owned);
    Level { own, ids }
}

/// What the panes of each tab of a restored session take from their tab's project, before there is
/// a window ([`Workspace::workspace_launch`] once there is one).
pub(crate) fn launches(config: &Config, tabs: &Tabs) -> Vec<PaneLaunch> {
    let home = home();
    let built = built(config, tabs, None, &HashMap::new(), &Kept::load(config), &home);
    let launch = |tab: &Tab| {
        let leaves = trunkr_core::tree::all_leaves(&tab.tree);
        let folder = leaves.into_iter().find(|leaf| has_folder(leaf)).and_then(folder_of);
        let level = level(&facts(tab, folder.as_deref()), &built, &home);
        let mut launch = projects::launch_of(config, level.own.as_deref(), &level.ids);
        launch.note = note_there(config, &level, None);
        launch
    };
    (0..tabs.count()).map(|i| tabs.tab(i).map(launch).unwrap_or_default()).collect()
}

impl Projects {
    /// What the config of this device keeps of them; the projects themselves come with
    /// [`Workspace::refresh_projects`].
    pub(super) fn load(cx: &App) -> Projects {
        let Some(config) = cx.try_global::<AppConfig>().map(|c| &c.0.config) else {
            return Projects::default();
        };
        let keeps = config.get("ui").is_some_and(|ui| ui.get("projects").is_some());
        let listings = projects::last_listings(config);
        Projects {
            kept: Kept::load(config),
            keeps,
            keeps_worktrees: !listings.is_empty(),
            listings,
            whereabouts: went_to::Whereabouts::load(cx),
            ..Projects::default()
        }
    }

    /// Whether the worktree in `folder` is looked at, to give it its repository's trust.
    pub(super) fn is_adopting(&self, folder: &str) -> bool {
        self.watch.is_adopting(folder)
    }

    /// `ui.projects` as the session saves it, and what stands beside it ([`Kept::MORE`]); `None` while
    /// there is nothing to save.
    pub(super) fn to_save(&self) -> Option<(Value, Value)> {
        let (mut kept, more) = Kept::apart(self.keeps.then(|| self.kept.to_json())?);
        if let Some(chosen) = &self.chosen {
            kept["chosen"] = chosen.to_json();
        }
        Some((kept, more))
    }

    /// What this device keeps of the projects on servers, and where; `None` while there is none.
    pub(super) fn worktrees_to_save(&self) -> Option<(&'static str, Value)> {
        let listing = |folder: &str| self.listings.get(&listing_key(folder, WINDOWS));
        let kept = projects::to_keep(&self.built, listing);
        kept.or_else(|| self.keeps_worktrees.then(|| (projects::KEPT_WORKTREES, json!({}))))
    }
}

impl Workspace {
    /// The projects worked out again, and the place of every open tab that found one written down.
    pub(super) fn refresh_projects(&mut self, cx: &App) {
        let none = Config::new();
        let config = cx.try_global::<AppConfig>().map_or(&none, |c| &c.0.config);
        // A tab whose entry went stays where that entry was.
        for index in 0..self.tabs.count() {
            let orphan = |tab: &Tab| tab.workspace_id.is_some() && !is_linked(tab, config);
            if self.tabs.tab(index).is_some_and(orphan)
                && let Some(place) = self.place_of_tab(index)
            {
                self.tabs.set_place(index, Some(place));
            }
        }
        let projects = &mut self.projects;
        projects.home = home();
        let (chosen, listings) = (projects.chosen.as_ref(), &projects.listings);
        projects.built =
            built(config, &self.tabs, chosen, listings, &projects.kept, &projects.home);
        projects.seen.clear();
        self.refresh_servers(cx);
        let projects = &mut self.projects;
        let answered = watch::all_answered(&projects.built, &projects.listings);
        projects.kept.prune(&projects.built, answered, &projects.home, WINDOWS);
        projects.keeps |= projects.kept.note_hosts(&projects.built, WINDOWS);
        self.keep_chosen();
        for index in 0..self.tabs.count() {
            if self.tabs.tab(index).is_none_or(|tab| is_linked(tab, config)) {
                continue;
            }
            if let Some(place) = self.place_of_tab(index)
                && !self.tabs.place(index).is_some_and(|was| was.same(&place, WINDOWS))
            {
                self.tabs.set_place(index, Some(place));
            }
        }
        let seen = |index: usize| {
            let tab = self.tabs.tab(index)?;
            Some(Seen {
                entry: tab.workspace_id.clone(),
                place: tab.place.clone(),
                folder: self.tab_folder(index),
                spot: self.spot_of_tab(index),
            })
        };
        self.projects.seen = (0..self.tabs.count()).filter_map(seen).collect();
    }

    /// A chosen checkout that is no more gives way to its project's own folder, and one of a
    /// removed project to the tab in front.
    fn keep_chosen(&mut self) {
        let Some(chosen) = &self.projects.chosen else { return };
        if self.spot_of_place(chosen).is_some() {
            return;
        }
        let named =
            |p: &Project| p.id == chosen.project || same_path(&p.folder, &chosen.project, WINDOWS);
        let project = self.projects.built.iter().position(named);
        self.projects.chosen =
            project.and_then(|p| place_at(&self.projects.built, (p, 0), WINDOWS));
    }

    /// Changes what this device keeps of the projects, and shows it.
    fn keep(&mut self, change: impl FnOnce(&mut Kept, &[Project]), cx: &mut Context<Self>) {
        let projects = &mut self.projects;
        change(&mut projects.kept, &projects.built);
        projects.keeps = true;
        self.refresh_projects(cx);
        cx.notify();
    }

    /// The projects follow the tabs: one opened, closed, moved, saved, or its first pane gone.
    pub(super) fn follow_tabs(cx: &mut Context<Self>) {
        cx.observe_self(|this, cx| {
            let as_seen = |(index, seen): (usize, &Seen)| {
                let folder = this.tab_folder(index);
                this.tabs.tab(index).is_some_and(|tab| seen.is(&facts(tab, folder.as_deref())))
            };
            let seen = &this.projects.seen;
            if seen.len() != this.tabs.count() || !seen.iter().enumerate().all(as_seen) {
                this.refresh_projects(cx);
            }
        })
        .detach();
    }

    /// The folder tab `index`'s first pane in one started in, on this device or on a server.
    fn tab_folder(&self, index: usize) -> Option<String> {
        let leaf = |pane: PaneId| self.tabs.leaf(pane).or_else(|| self.detached_leaf(pane));
        let first =
            self.panes_in_tab(index).into_iter().find(|&p| leaf(p).is_some_and(has_folder))?;
        let saved = folder_of(leaf(first)?).filter(|folder| !folder.is_empty());
        let started = || Some(self.panes.get(&first)?.cwd.to_string_lossy().into_owned());
        saved.or_else(started)
    }

    /// Tab `index`'s project and checkout in `built`; `None`: a loose tab.
    pub(super) fn spot_of_tab(&self, index: usize) -> Option<(usize, usize)> {
        let folder = self.tab_folder(index);
        let tab = facts(self.tabs.tab(index)?, folder.as_deref());
        // Every row asks as it is drawn, and the places compare by their folders.
        if let Some(seen) = self.projects.seen.get(index).filter(|seen| seen.is(&tab)) {
            return seen.spot;
        }
        place_of(&tab, &self.projects.built, &self.projects.home, WINDOWS)
    }

    /// The checkout around `folder` in `built`: the deepest one.
    pub(super) fn spot_of_folder(&self, folder: &str) -> Option<(usize, usize)> {
        let at = TabFacts { entry: None, place: None, folder: Some(folder) };
        place_of(&at, &self.projects.built, &self.projects.home, WINDOWS)
    }

    /// `place` in `built`; `None`: its checkout is no more.
    pub(super) fn spot_of_place(&self, place: &Place) -> Option<(usize, usize)> {
        let named = TabFacts { entry: None, place: Some(place), folder: None };
        place_of(&named, &self.projects.built, &self.projects.home, WINDOWS)
    }

    pub(super) fn place_at(&self, spot: (usize, usize)) -> Option<Place> {
        place_at(&self.projects.built, spot, WINDOWS)
    }

    /// Whether the empty view of a chosen checkout stands where the panes do, or would under a
    /// page.
    pub(super) fn on_empty_place(&self) -> bool {
        self.projects.chosen.is_some()
    }

    /// The checkout the user is in: the one chosen without a tab, else the tab's in front. `None`:
    /// a loose tab, or no tab at all.
    pub(super) fn chosen_spot(&self) -> Option<(usize, usize)> {
        match &self.projects.chosen {
            Some(chosen) => self.spot_of_place(chosen),
            None => self.spot_of_tab(self.tabs.active_index()),
        }
    }

    pub(super) fn chosen_place(&self) -> Option<Place> {
        self.place_at(self.chosen_spot()?)
    }

    /// What keeps checkout `spot`'s row from showing its branch.
    pub(super) fn trouble(&self, spot: (usize, usize)) -> Option<Trouble> {
        let project = self.projects.built.get(spot.0)?;
        let there = self.projects.there(project);
        let missing = match there {
            Some(there) => there.name.is_none(),
            None => self.saved.missing.contains(&ws_link_key(&project.id)),
        };
        let mut trouble = Trouble::of(project, spot.1, missing)?;
        if trouble == Trouble::Missing && self.projects.whereabouts.knows(project) {
            trouble = Trouble::Moved;
        }
        // What git found on a server has to wait until that is connected.
        let waits = there.is_some_and(|there| !there.is_on()) && trouble != Trouble::NoServer;
        (!waits).then_some(trouble)
    }

    /// Why git's last look at project `project` failed. Of one on a server only while that is
    /// connected: else that is why.
    pub(super) fn listing_error(&self, project: &Project) -> Option<&str> {
        if self.projects.there(project).is_some_and(|there| !there.is_on()) {
            return None;
        }
        let listing = self.projects.listings.get(&listing_key(&project.folder, WINDOWS))?;
        listing.error.as_deref()
    }

    /// Whether something new can start in `place`; says why where it cannot.
    pub(super) fn can_start_in(&self, place: &Place, window: &Window, cx: &mut App) -> bool {
        let why = match self.spot_of_place(place).and_then(|spot| self.trouble(spot)) {
            _ if self.is_ending(&place.folder) => "It is being removed",
            _ if is_under_way(&place.folder, cx) => rename_folder::RENAMING,
            Some(Trouble::Gone) => "The folder is gone",
            Some(Trouble::Missing) => NOT_HERE,
            Some(Trouble::Moved) => "Its folder went elsewhere. Follow it first",
            Some(Trouble::NoServer) => trunkr_core::projects::NO_SERVER,
            Some(Trouble::NotThere) => "The folder is not on the server",
            None | Some(Trouble::Untrusted | Trouble::Unsafe) => return true,
        };
        flash_refused(window, cx, why);
        false
    }

    /// A click on a checkout: the tab of it that was active last. Without one its only saved tab
    /// opens, as long as that is more than a plain terminal; else its empty view. Nothing else is
    /// started by it, but the connection to the server it is on.
    pub(super) fn choose(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        self.reach(&place, cx);
        if self.show_tab_in(&place, window, cx) {
            return;
        }
        match self.only_saved(&place) {
            Some(id) => self.open_or_focus(&id, window, cx),
            None => self.show_empty(place, window, cx),
        }
    }

    /// `place` without opening anything: its tab that was active last, else its empty view.
    pub(super) fn go_to_place(
        &mut self,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.show_tab_in(&place, window, cx) {
            self.show_empty(place, window, cx);
        }
    }

    /// The tab of `place` that was active last. `false`: it has none.
    fn show_tab_in(&mut self, place: &Place, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(pane) = self.last_pane_in(Some(place)) else { return false };
        self.select_tab_of(pane, window, cx);
        true
    }

    /// The pane that was active last in the tabs of `place` (`None`: in those of no project).
    pub(super) fn last_pane_in(&self, place: Option<&Place>) -> Option<PaneId> {
        self.last_pane_of(|index| match (self.place_of_tab(index), place) {
            (Some(at), Some(place)) => at.same(place, WINDOWS),
            (None, None) => true,
            _ => false,
        })
    }

    /// The pane that was active last in the tabs `among` takes, one that is out in a window of its
    /// own after the others.
    pub(super) fn last_pane_of(&self, among: impl Fn(usize) -> bool) -> Option<PaneId> {
        let tabs = (0..self.tabs.count()).filter(|&index| among(index));
        let panes: Vec<PaneId> = tabs.flat_map(|index| self.panes_in_tab(index)).collect();
        let last =
            |pane: &&PaneId| (!self.detached.panes.contains_key(pane), self.activated.when(**pane));
        // Of panes never active, the first.
        panes.iter().rev().max_by_key(last).copied()
    }

    /// The one saved tab of `place` a click opens at once.
    fn only_saved(&self, place: &Place) -> Option<String> {
        let spot = self.spot_of_place(place)?;
        if self.trouble(spot).is_some_and(Trouble::has_no_folder) {
            return None;
        }
        let checkout = &self.projects.built[spot.0].checkouts[spot.1];
        let mut full = checkout.saved.iter().filter(|saved| !saved.bare);
        let first = full.next()?;
        full.next().is_none().then(|| first.id.clone())
    }

    /// Where saved tab `id` belongs, if its folder is not there: its local panes could not start.
    /// `None` too for a tab that has others, on a server say, which run without the folder. As the
    /// last look found it: the disk is not asked here, on the UI's thread.
    pub(super) fn folder_missing(&self, id: &str, cx: &App) -> Option<Place> {
        let config = &cx.try_global::<AppConfig>()?.0.config;
        let entry = workspaces::find(config, id)?;
        let tree = entry.get("tree").and_then(normalize_tree);
        let others = |tree| all_leaves(&tree).into_iter().any(|leaf| !is_local(leaf));
        if entry_server(entry).is_none() && tree.is_some_and(others) {
            return None;
        }
        let at = TabFacts { entry: Some(id), place: None, folder: None };
        let spot = place_of(&at, &self.projects.built, &self.projects.home, WINDOWS)?;
        let gone = self.trouble(spot).is_some_and(Trouble::has_no_folder);
        let missing = gone || self.saved.missing.contains(&ws_link_key(id));
        self.place_at(spot).filter(|_| missing)
    }

    /// The empty view of `place`, in front.
    pub(super) fn show_empty(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_page();
        self.side.send_back();
        self.projects.chosen = Some(place);
        self.projects.keeps = true;
        window.focus(&self.empty_focus, cx);
        cx.notify();
    }

    /// At the start: the checkout that was in front without a tab as the app ended, in front again.
    pub(super) fn show_last_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        let kept = config.and_then(|config| config.get("ui")?.get("projects")?.get("chosen"));
        let Some(place) = kept.and_then(Place::from_json) else { return };
        self.projects.chosen = Some(place);
        self.refresh_projects(cx);
        // Removed or hidden on another device meanwhile: the tab in front stays.
        let there = self.chosen_spot().filter(|spot| !self.projects.built[spot.0].hidden);
        match self.projects.chosen.take().filter(|_| there.is_some()) {
            Some(place) => self.show_empty(place, window, cx),
            None => self.refresh_projects(cx),
        }
    }

    /// The checkout tab `index` belongs to; `None`: a loose tab.
    pub(super) fn place_of_tab(&self, index: usize) -> Option<Place> {
        place_at(&self.projects.built, self.spot_of_tab(index)?, WINDOWS)
    }

    pub(super) fn level_of_tab(&self, index: usize) -> Level {
        let Some(tab) = self.tabs.tab(index) else { return Level::default() };
        let folder = self.tab_folder(index);
        level(&facts(tab, folder.as_deref()), &self.projects.built, &self.projects.home)
    }

    /// The checkout pane `pane`'s tab belongs to, also while the pane is out in a window.
    pub(super) fn place_of_pane(&self, pane: PaneId) -> Option<Place> {
        self.place_of_tab(self.tab_index_of_pane(pane)?)
    }

    /// Where pane `pane` is, in words: "shop · fix/header"; the title of a loose tab. Whole: who
    /// shows it cuts it.
    pub(super) fn place_label(&self, pane: PaneId, cx: &App) -> String {
        let Some(index) = self.tab_index_of_pane(pane) else { return String::new() };
        match self.spot_of_tab(index) {
            Some(spot) => projects::label(&self.projects.built, spot),
            None => self.tab_label(index, cx).to_string(),
        }
    }

    /// Where a message about pane `pane` says it is: the project of its tab, a loose tab's own
    /// name.
    /// `None` where that is what the pane itself is called.
    pub(super) fn home_of_pane(&self, pane: PaneId, cx: &App) -> Option<String> {
        let index = self.tab_index_of_pane(pane)?;
        let home = match self.spot_of_tab(index) {
            Some((project, _)) => visible_name(&self.projects.built.get(project)?.name),
            None => visible_name(&self.tab_label(index, cx)),
        };
        Some(home).filter(|home| !home.is_empty() && **home != *self.pane_label(pane, cx))
    }

    /// [`shown_folder`] for a row: without asking the system for the home folder each time.
    pub(super) fn shown_folder(&self, folder: &str) -> String {
        visible_name(&short_path(folder, &self.projects.home, WINDOWS))
    }

    /// The panes with a running agent in the tabs of `place`, in the tabs' order.
    pub(super) fn agents_in(&self, place: &Place, cx: &App) -> Vec<PaneId> {
        self.panes_of(place).filter(|pane| self.runs_agent(*pane, cx)).collect()
    }

    /// The panes in the tabs of `place`, in the tabs' order.
    pub(super) fn panes_of(&self, place: &Place) -> impl Iterator<Item = PaneId> {
        let here =
            |&index: &usize| self.place_of_tab(index).is_some_and(|at| at.same(place, WINDOWS));
        (0..self.tabs.count()).filter(here).flat_map(|index| self.panes_in_tab(index))
    }

    /// What a terminal in the folder of `place` starts as, on the server that is on.
    pub(super) fn terminal_in(&self, place: Option<&Place>) -> PaneLaunch {
        if let Some(there) = place.and_then(Place::server) {
            return PaneLaunch::on_server(&there);
        }
        let folder = place.map(|at| at.folder.as_str()).filter(|folder| !folder.is_empty());
        PaneLaunch { cwd: folder.map(PathBuf::from), ..self.launcher.fresh() }
    }

    /// A terminal in a tab of its own, in the folder of `place`; without one in the home folder.
    pub(super) fn new_tab_in(
        &mut self,
        place: Option<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if place.as_ref().is_some_and(|place| !self.can_start_in(place, window, cx)) {
            return;
        }
        place.iter().for_each(|place| self.reach(place, cx));
        let launch = self.terminal_in(place.as_ref());
        self.open_tab_at(launch, place, window, cx);
    }

    /// A new tab with one pane, in front. It belongs to `place`, or without one to the checkout its
    /// folder is in. The tab is there before its shell starts, which takes its project's picks.
    pub(super) fn open_tab_at(
        &mut self,
        launch: PaneLaunch,
        place: Option<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.open_tab_behind(launch, place, window, cx);
        self.activate_in_main(id, window, cx);
    }

    /// [`Self::open_tab_at`], behind the tab in front, or behind the page where there was no tab.
    pub(super) fn open_tab_behind(
        &mut self,
        launch: PaneLaunch,
        place: Option<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneId {
        let id = self.tabs.next_pane_id();
        let index = self.tabs.add_tab(id, &launch);
        self.tabs.set_place(index, place);
        self.refresh_projects(cx);
        self.start_pane(id, launch, window, cx);
        self.mend_active();
        id
    }
}

#[cfg(test)]
pub(super) use rename_folder::Wish;

#[cfg(test)]
pub(super) mod tests {
    use super::add::HOME;
    use super::*;
    use crate::pane::Shell;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_config::repair::Platform;
    use trunkr_core::palette::ThemeId;
    use trunkr_core::theme_file::Palette;
    use trunkr_git::run::{Call, Failed, Output};
    use trunkr_git::service::Git;
    use trunkr_git::trust::TrustStore;
    use trunkr_pulse::Status;

    pub(in crate::workspace) use super::clone::tests::until;

    /// A git that knows one repository: `folders`, its main checkout first, the others its
    /// worktrees on the branches "fix-1", "fix-2" and so on.
    pub(in crate::workspace) fn repository(
        folders: &[String],
        trusted: bool,
        cx: &mut TestAppContext,
    ) {
        let branch = |i: usize| if i == 0 { "main".to_owned() } else { format!("fix-{i}") };
        let row = |(i, folder): (usize, &String)| {
            format!("worktree {folder}\0HEAD abc1234\0branch refs/heads/{}\0\0", branch(i))
        };
        let listed: String = folders.iter().enumerate().map(row).collect();
        let main = folders[0].clone();
        let mut store = TrustStore::open(None, Platform::current());
        if trusted {
            store.trust(&main);
        }
        let run = move |call: &Call| {
            let here = same_path(call.cwd, &main, WINDOWS);
            let (code, stdout) = match call.args[2] {
                "rev-parse" if here => (0, format!("{}\ntrue\n", call.cwd)),
                "rev-parse" => (128, String::new()),
                "worktree" => (0, listed.clone()),
                _ => (0, String::new()),
            };
            Ok::<_, Failed>(Output { code, stdout, ..Output::default() })
        };
        let git = Git::new(Box::new(run), store);
        cx.update(|cx| crate::workspace::git::use_git(git, cx));
    }

    /// git in `folder` as a user's shell runs it, without the app's guard.
    pub(in crate::workspace) fn plain(folder: &str, args: &[&str]) -> String {
        let identity = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"];
        let mut git = std::process::Command::new("git");
        let out = git.args(identity).args(args).current_dir(folder).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// A repository in `folder` with one commit on `main`, or none. The app runs the real git, and
    /// trusts it.
    pub(in crate::workspace) fn real_repository(
        folder: &str,
        commit: bool,
        cx: &mut TestAppContext,
    ) {
        plain(folder, &["-c", "init.defaultBranch=main", "init", "-q"]);
        plain(folder, &["config", "core.autocrlf", "false"]);
        if commit {
            std::fs::write(PathBuf::from(folder).join("a.txt"), "a\n").unwrap();
            plain(folder, &["add", "."]);
            plain(folder, &["commit", "-qm", "first"]);
        }
        let mut store = TrustStore::open(None, Platform::current());
        store.trust(folder);
        let git = Git::new(Box::new(trunkr_git::run::run_git), store);
        cx.update(|cx| crate::workspace::git::use_git(git, cx));
    }

    /// What git told of the projects is not known any more, as right after a start.
    pub(in crate::workspace) fn forget_listings(ws: &mut Workspace, cx: &mut Context<Workspace>) {
        ws.projects.listings.clear();
        ws.projects.watch = Default::default();
        ws.refresh_projects(cx);
    }

    /// The lines the window shows.
    pub(in crate::workspace) fn shown(cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|window, _| window.record_painted_text(true));
        super::clone::tests::draw(cx);
        cx.update(|window, _| {
            window.painted_text().iter().map(|line| line.text.to_string()).collect()
        })
    }

    /// `names` as folders in `root`, as paths.
    pub(in crate::workspace) fn folders<const N: usize>(
        root: &tempfile::TempDir,
        names: [&str; N],
    ) -> [String; N] {
        let root = trunkr_git::preflight::real(root.path());
        names.map(|name| {
            let folder = root.join(name);
            std::fs::create_dir(&folder).unwrap();
            folder.to_string_lossy().into_owned()
        })
    }

    /// A project "Shop" with a second entry "API" in the same folder, and one "Docs".
    fn entries() -> Value {
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        json!([
            {"id": "shop", "name": "Shop", "rootCwd": "/shop", "shell": shell,
                "startCommand": "echo shop", "grid": {"rows": 1, "cols": 1}},
            {"id": "api", "name": "API", "rootCwd": "/shop", "startCommand": "echo api",
                "grid": {"rows": 1, "cols": 1}},
            {"id": "docs", "name": "Docs", "rootCwd": "/docs", "grid": {"rows": 1, "cols": 1}},
        ])
    }

    /// One tab of one pane in `cwd`, as a session from before there were places has it.
    pub(in crate::workspace) fn tab(
        pane: PaneId,
        title: &str,
        cwd: &str,
        entry: Option<&str>,
    ) -> Tab {
        Tab {
            title: title.into(),
            tree: json!({"type": "leaf", "id": format!("pane-{pane}"), "cwd": cwd}),
            workspace_id: entry.map(str::to_owned),
            open_root: entry.map(|_| cwd.to_owned()),
            place: None,
        }
    }

    fn setup(
        cx: &mut TestAppContext,
        tabs: Vec<Tab>,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        window(entries(), tabs, cx)
    }

    /// A window on `entries` and that session, no shell of which started.
    pub(in crate::workspace) fn window(
        entries: Value,
        tabs: Vec<Tab>,
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        window_kept(entries, tabs, json!({}), cx)
    }

    /// [`window`], started with `ui` kept from the last run.
    fn window_kept(
        entries: Value,
        tabs: Vec<Tab>,
        ui: Value,
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        window_on(file, entries, tabs, ui, cx)
    }

    /// [`window`] of an app whose data folder is `data`.
    pub(in crate::workspace) fn window_in<'a>(
        data: &std::path::Path,
        entries: Value,
        tabs: Vec<Tab>,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        window_on(crate::config::load_isolated(data), entries, tabs, json!({}), cx)
    }

    fn window_on(
        mut file: trunkr_config::store::ConfigFile,
        entries: Value,
        tabs: Vec<Tab>,
        ui: Value,
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        file.config.insert("workspaces".into(), entries);
        file.config.insert("ui".into(), ui);
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            cx.set_global(AppConfig(file));
            crate::bind_all_keys(cx);
        });
        // A new pane's shell has threads of its own.
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let tabs = Tabs::from_session(tabs, 0).unwrap_or_else(Tabs::empty);
            let none = || "none".to_owned();
            let shells = tabs.iter().flat_map(trunkr_core::layout::panes).map(|id| {
                let theme = Palette::builtin(ThemeId::default());
                let shell = Shell::start_pane(Err(none()), Some(none()), theme).unwrap();
                (id, tabs.leaf(id).map(PaneLaunch::of_leaf).unwrap_or_default(), shell)
            });
            let shells = shells.collect();
            let mut ws = Workspace::new(tabs, shells, launcher, false, window, cx);
            ws.boot = super::super::Boot::Gone;
            ws
        });
        cx.run_until_parked();
        (view, cx)
    }

    pub(in crate::workspace) fn change<R>(
        view: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        change: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let out = cx.update(|window, cx| view.update(cx, |ws, cx| change(ws, window, cx)));
        cx.run_until_parked();
        out
    }

    /// None of the panes counts as one whose shell ended, as those of [`window`] do, which have none.
    pub(in crate::workspace) fn forget_ends(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        let heard = |ws: &Workspace| ws.panes.keys().all(|pane| ws.ssh_panes.contains_key(pane));
        clone::tests::until(view, cx, heard);
        change(view, cx, |ws, _, _| ws.ssh_panes.clear());
    }

    /// The project folder each tab belongs to.
    fn places(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<Option<String>> {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            (0..ws.tabs.count()).map(|i| ws.place_of_tab(i).map(|p| p.project)).collect()
        })
    }

    fn at(folder: &str) -> Option<String> {
        Some(folder.to_owned())
    }

    /// A session from before places: each tab finds its project by its entry or its folder, and
    /// what it found by the folder is written down, so a later `cd` changes nothing. A tab in the
    /// home folder is in no project.
    #[gpui::test]
    fn the_tabs_of_an_old_session_find_their_projects(cx: &mut TestAppContext) {
        let home = home();
        let tabs = vec![
            tab(1, "API", "/shop", Some("api")),
            tab(2, "2", "/shop/src", None),
            tab(3, "Notes", &home, None),
            tab(4, "4", "/elsewhere", None),
        ];
        let (view, cx) = setup(cx, tabs);
        assert_eq!(places(&view, cx), [at("/shop"), at("/shop"), None, None]);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let saved = ws.session_state().0;
            assert_eq!(saved["tabs"][1]["place"], json!({"project": "/shop", "folder": "/shop"}));
            for loose in [0, 2, 3] {
                assert!(saved["tabs"][loose].get("place").is_none_or(Value::is_null), "{saved}");
            }
            let labels = [1, 2, 3, 9].map(|pane| ws.place_label(pane, cx));
            assert_eq!(labels, ["Shop", "Shop", "Notes", ""]);
            let ids = || vec!["shop".to_owned(), "api".to_owned()];
            assert_eq!(ws.level_of_tab(0), Level { own: Some("api".into()), ids: ids() });
            assert_eq!(ws.level_of_tab(1), Level { own: None, ids: ids() });
            assert_eq!(ws.level_of_tab(2), Level::default());
        });
        // A project added on the folder of a loose tab takes it in.
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                let new = json!({"id": "new", "name": "New", "rootCwd": "/elsewhere"});
                c["workspaces"].as_array_mut().unwrap().push(new);
                c
            });
        });
        cx.run_until_parked();
        assert_eq!(places(&view, cx)[3], at("/elsewhere"));
    }

    /// A new tab opens in the folder of the checkout the user is in and belongs there; it takes the
    /// project's shell but never its command. A folder opened from Home goes by the folder.
    #[gpui::test]
    fn a_new_tab_belongs_to_the_place_the_user_is_in(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop, docs] = &folders(&root, ["shop", "docs"]);
        let mut entries = entries();
        for (entry, folder) in [(0, shop), (1, shop), (2, docs)] {
            entries[entry]["rootCwd"] = folder.as_str().into();
        }
        let (view, cx) = window(entries, vec![tab(1, "API", shop, Some("shop"))], cx);
        change(&view, cx, |ws, window, cx| ws.new_tab(&super::super::NewTab, window, cx));
        let api = super::super::OpenFolder { path: format!("{docs}/api") };
        change(&view, cx, |ws, window, cx| ws.open_folder(&api, window, cx));
        assert_eq!(places(&view, cx), [at(shop), at(shop), at(docs)]);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let opened = &ws.panes[&ws.panes_in_tab(1)[0]];
            assert_eq!(opened.launch.cwd, Some(PathBuf::from(shop)));
            let launches = [0, 1].map(|tab| ws.workspace_launch(ws.panes_in_tab(tab)[0], cx));
            assert_eq!(launches[0].start_command.as_deref(), Some("echo shop"));
            assert!(launches[1].shell.is_some());
            assert_eq!(launches[1].shell, launches[0].shell);
            assert_eq!(launches[1].start_command, None);
        });
        // Closed and opened again, it is back in its place.
        change(&view, cx, |ws, window, cx| ws.close_tab_at(1, window, cx));
        assert_eq!(places(&view, cx), [at(shop), at(docs)]);
        change(&view, cx, |ws, window, cx| ws.reopen_tab(&super::super::ReopenTab, window, cx));
        assert_eq!(places(&view, cx), [at(shop), at(docs), at(shop)]);
    }

    /// A project shown without a tab is in front again after a restart, a worktree of it too, which
    /// git has not named yet. One that was hidden or removed meanwhile leaves the tab in front.
    #[gpui::test]
    fn a_project_shown_without_a_tab_is_in_front_after_a_restart(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop, docs, fix] = &folders(&root, ["shop", "docs", "fix"]);
        repository(&[docs.clone(), fix.clone()], true, cx);
        let mut entries = entries();
        for (entry, folder) in [(0, shop), (1, shop), (2, docs)] {
            entries[entry]["rootCwd"] = folder.as_str().into();
        }
        let tabs = || vec![tab(1, "1", shop, None)];
        let (view, cx) = window(entries.clone(), tabs(), cx);
        let place = Place::here(docs, docs);
        change(&view, cx, |ws, window, cx| ws.show_empty(place.clone(), window, cx));
        let ui = cx.update(|_, cx| view.read(cx).session_state().1);
        assert_eq!(ui["projects"]["chosen"], place.to_json());
        change(&view, cx, |ws, window, cx| ws.activate(1, window, cx));
        let left = cx.update(|_, cx| view.read(cx).session_state().1);
        assert!(left["projects"].get("chosen").is_none(), "{left}");

        let mut start = |entries: &Value, project: &str, folder: &str| {
            let mut ui = ui.clone();
            ui["projects"]["chosen"] = Place::here(project, folder).to_json();
            let entries = entries.clone();
            let (view, cx) = window_kept(entries, tabs(), ui, &mut cx.cx);
            cx.update(|_, cx| {
                let ws = view.read(cx);
                (ws.on_empty_place(), ws.chosen_place().map(|at| at.folder))
            })
        };
        assert_eq!(start(&entries, docs, docs), (true, at(docs)));
        assert_eq!(start(&entries, docs, fix), (true, at(fix)));
        assert_eq!(start(&entries, "/gone", "/gone"), (false, at(shop)));
        entries[2]["hidden"] = json!(true);
        assert_eq!(start(&entries, docs, docs), (false, at(shop)));
    }

    /// Nothing starts in a folder that is not on this device.
    #[gpui::test]
    fn no_tab_opens_in_a_folder_that_is_not_there(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, vec![tab(1, "API", "/shop", Some("shop"))]);
        change(&view, cx, |ws, window, cx| ws.new_tab(&super::super::NewTab, window, cx));
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.count(), 1));
    }

    /// Order, folds and names are kept once the user changed one of them, and a start on what was
    /// saved has them again. Until then a session saves nothing about the projects.
    #[gpui::test]
    fn what_the_user_arranged_is_kept(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, vec![tab(1, "API", "/shop", Some("shop"))]);
        let ids = |ws: &Workspace| -> Vec<String> {
            ws.projects.built.iter().map(|p| p.id.clone()).collect()
        };
        change(&view, cx, |ws, _, cx| {
            assert_eq!(ids(ws), ["shop", "docs"]);
            assert!(ws.session_state().1.get("projects").is_none());
            ws.move_project("docs", "shop", cx);
            ws.fold_project("shop", cx);
            assert_eq!(ids(ws), ["docs", "shop"]);
        });
        let saved = cx.update(|_, cx| view.read(cx).session_state().1["projects"].clone());
        cx.update(|_, cx| {
            let mut config = cx.global::<AppConfig>().0.config.clone();
            config.insert("ui".into(), json!({"projects": saved}));
            let kept = Kept::load(&config);
            let ws = view.read(cx);
            assert_eq!(kept.to_json(), saved);
            let lists = |at: usize| {
                let folder = &ws.projects.built[at].folder;
                kept.lists_panes(folder, true, WINDOWS)
            };
            assert!(lists(0) && !lists(1), "the folded one lists its panes");
        });
    }

    /// Hidden, a project is so with all its entries. Removed, it is gone with them, and its tabs
    /// run on without one.
    #[gpui::test]
    fn a_project_hides_and_goes_whole(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, vec![tab(1, "API", "/shop", Some("api"))]);
        let hidden = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let entries = &cx.global::<AppConfig>().0.config["workspaces"];
                let of = |e: &Value| e["hidden"].as_bool().unwrap_or_default();
                entries.as_array().unwrap().iter().map(of).collect::<Vec<_>>()
            })
        };
        change(&view, cx, |ws, window, cx| ws.hide_project("shop", true, window, cx));
        assert_eq!(hidden(cx), [true, true, false]);
        change(&view, cx, |ws, window, cx| ws.hide_project("shop", false, window, cx));
        assert_eq!(hidden(cx), [false; 3]);
        change(&view, cx, |ws, window, cx| ws.ask_remove_project("shop", window, cx));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(hidden(cx), [false]);
        assert_eq!(places(&view, cx), [None]);
    }

    /// A project the user is in without a tab leaves them in the one beside it, the last one on the
    /// start page. Undo brings it back as it was, and them to it.
    #[gpui::test]
    fn a_removed_project_can_come_back(cx: &mut TestAppContext) {
        let tabs = vec![tab(1, "API", "/shop", Some("api")), tab(2, "2", "/elsewhere", None)];
        let (view, cx) = setup(cx, tabs);
        let list = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                let project = |p: &Project| (p.name.clone(), p.entries.clone());
                let place = ws.chosen_place().map(|place| place.folder);
                (ws.projects.built.iter().map(project).collect::<Vec<_>>(), place)
            })
        };
        let go = |folder: &'static str, cx: &mut VisualTestContext| {
            let place = Place::here(folder, folder);
            change(&view, cx, |ws, window, cx| ws.go_to_place(place, window, cx));
        };
        let remove = |entries: &[&str], cx: &mut VisualTestContext| {
            let entries: Vec<String> = entries.iter().map(|id| id.to_string()).collect();
            change(&view, cx, |ws, window, cx| ws.remove_project(&entries, window, cx));
        };
        let undo = |cx: &mut VisualTestContext| {
            crate::workspace::messages::tests::a_moment(cx);
            let id = cx.update(|_, cx| view.read(cx).last_message()).expect("no word of it");
            clone::tests::click(&format!("button:message-action-{id}"), cx);
        };
        change(&view, cx, |ws, window, cx| ws.rename_project("shop", "Store", window, cx));
        change(&view, cx, |ws, window, cx| ws.select_tab_of(2, window, cx));
        go("/docs", cx);
        let was = list(cx);
        assert_eq!(was.1.as_deref(), Some("/docs"));

        remove(&["docs"], cx);
        let (built, place) = list(cx);
        assert_eq!((built.len(), place.as_deref()), (1, Some("/shop")), "the one beside it");
        undo(cx);
        assert_eq!(list(cx), was);

        // Its open saved tab runs on, and is its again.
        change(&view, cx, |ws, window, cx| ws.select_tab_of(2, window, cx));
        let api = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).tabs.tab(0).unwrap().workspace_id.clone())
        };
        remove(&["shop", "api"], cx);
        assert_eq!((api(cx), places(&view, cx)[0].clone()), (None, None));
        assert_eq!(cx.update(|_, cx| view.read(cx).active), 2, "it took the user away");
        undo(cx);
        assert_eq!((api(cx).as_deref(), list(cx).0), (Some("api"), was.0));

        remove(&["shop", "api"], cx);
        go("/docs", cx);
        remove(&["docs"], cx);
        assert!(cx.update(|_, cx| view.read(cx).page.is_some()), "no start page");
    }

    /// An Undo is no "Keep": a project another account's sync brought in is still that account's when
    /// it is back, before a sync round has looked at it and after one.
    #[gpui::test]
    fn a_project_of_another_account_comes_back_as_that_accounts(cx: &mut TestAppContext) {
        use crate::sync::{SettingsSync, held_back, tests as sync};
        let (_vault, _dir, signed_in) = sync::signed_in_with_sync(cx);
        signed_in.update(|_, cx| sync::brought_in(cx, "workspaces", "docs", "other@x.de"));
        let (view, cx) = setup(&mut signed_in.cx, Vec::new());
        let held = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| ["docs", "shop"].map(|id| held_back(cx, "workspaces", id)))
        };
        for round in [false, true] {
            if round {
                cx.cx.update(|cx| {
                    let state = &mut cx.global_mut::<SettingsSync>().state;
                    state.areas = Some(Default::default());
                    state.foreign = vec![("workspaces", "docs".into())];
                });
            }
            assert_eq!(held(cx), [true, false]);
            // To the project and back: a pointer that rests presses no second Undo.
            cx.simulate_mouse_move(gpui::Point::default(), None, gpui::Modifiers::none());
            change(&view, cx, |ws, window, cx| ws.remove_project(&["docs".into()], window, cx));
            cx.cx.update(|cx| cx.global_mut::<SettingsSync>().state.foreign.clear());
            assert_eq!(held(cx), [false; 2], "it is gone");
            crate::workspace::messages::tests::a_moment(cx);
            let id = cx.update(|_, cx| view.read(cx).last_message()).expect("no word of it");
            clone::tests::click(&format!("button:message-action-{id}"), cx);
            assert_eq!(held(cx), [true, false]);
            // Any later change of the config.
            cx.update(|_, cx| crate::config::set_setting(cx, "theme", json!("nord")));
            cx.run_until_parked();
            assert_eq!(held(cx), [true, false]);
        }
    }

    /// The projects lead a moved repository's tabs along, and find their folder for every entry.
    /// Only an open saved tab is asked about, as its panes run in the old folder.
    #[gpui::test]
    fn a_projects_tabs_go_with_its_folder(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [new, other] = &folders(&root, ["new", "other"]);
        let tabs = vec![tab(1, "1", "/shop/src", None), tab(2, "Docs", "/docs", Some("docs"))];
        let (view, cx) = setup(cx, tabs);
        cx.update(|_, cx| assert_eq!(view.read(cx).trouble((0, 0)), Some(Trouble::Missing)));
        let topic = |cx: &mut VisualTestContext| {
            change(&view, cx, |ws, _, _| ws.projects.kept.topics[0].0.clone())
        };
        change(&view, cx, |ws, window, cx| {
            ws.projects.kept.topic_mut("/shop/fix", WINDOWS).name = Some("Login".into());
            ws.move_project_folder("shop", new, window, cx);
        });
        assert_eq!(places(&view, cx), [at(new), at("/docs")]);
        let now = trunkr_core::path_links::remap_path("/shop/fix", "/shop", new);
        assert_eq!(topic(cx), now, "a worktree's name");
        let asked = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
        };
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.projects.built[0].entries, ["shop", "api"]);
            assert_eq!(ws.trouble((0, 0)), None);
        });
        assert_eq!(asked(cx), 0, "none of its saved tabs is open");
        // A pane of the other's still runs.
        forget_ends(&view, cx);
        change(&view, cx, |ws, window, cx| {
            ws.panes.get_mut(&2).unwrap().refusal = None;
            ws.move_project_folder("docs", other, window, cx);
        });
        assert_eq!(asked(cx), 1);
    }

    /// Two projects in one folder are one, which nothing parts again: a folder that is another
    /// project's is refused, and so is the home folder.
    #[gpui::test]
    fn a_projects_folder_is_no_other_projects(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop, docs, home] = &folders(&root, ["shop", "docs", "home"]);
        let entries = json!([
            {"id": "shop", "name": "Shop", "rootCwd": shop, "grid": {"rows": 1, "cols": 1}},
            {"id": "docs", "name": "Docs", "rootCwd": docs, "grid": {"rows": 1, "cols": 1}},
        ]);
        let (view, cx) = window(entries, vec![tab(1, "1", shop, None)], cx);
        change(&view, cx, |ws, _, _| ws.projects.home.clone_from(home));
        for (folder, line) in
            [(shop, "That folder is in \u{201c}Shop\u{201d} already"), (home, HOME)]
        {
            change(&view, cx, |ws, window, cx| ws.move_project_folder("docs", folder, window, cx));
            let lines = shown(cx);
            assert!(lines.iter().any(|l| l == line), "{lines:?}");
            cx.update(|_, cx| {
                let ws = view.read(cx);
                assert_eq!(ws.overlay.read(cx).dialog_count(), 0);
                let folders: Vec<&str> =
                    ws.projects.built.iter().map(|project| project.folder.as_str()).collect();
                assert_eq!(folders, [shop, docs]);
            });
        }
    }

    /// One that is not found here may be another device's name for a project that is here already:
    /// it joins that one, once the user said so.
    #[gpui::test]
    fn a_project_found_again_joins_the_one_there_once_agreed(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        let gone = root.path().join("gone").to_string_lossy().into_owned();
        let entries = json!([
            {"id": "shop", "name": "Shop", "rootCwd": shop, "grid": {"rows": 1, "cols": 1}},
            {"id": "docs", "name": "Docs", "rootCwd": gone, "grid": {"rows": 1, "cols": 1}},
        ]);
        let (view, cx) = window(entries, vec![tab(1, "1", shop, None)], cx);
        for (keys, projects) in [("escape", 2), ("tab enter", 1)] {
            change(&view, cx, |ws, window, cx| ws.move_project_folder("docs", shop, window, cx));
            let asked = cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_title(cx));
            let title = "Join \u{201c}Docs\u{201d} with \u{201c}Shop\u{201d}?";
            assert_eq!(asked.as_deref(), Some(title));
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            cx.update(|_, cx| {
                assert_eq!(view.read(cx).projects.built.len(), projects, "{keys}");
            });
        }
        cx.update(|_, cx| {
            let entries = &view.read(cx).projects.built[0].entries;
            assert_eq!(entries, &["shop", "docs"]);
        });
    }

    /// The entry a tab shows goes (removed here, or by a sync): the tab stays in the project
    /// while another entry has the folder, and is loose once none has.
    #[gpui::test]
    fn a_tab_whose_entry_goes_stays_in_its_project(cx: &mut TestAppContext) {
        let tabs =
            vec![tab(1, "Shop", "/shop", Some("shop")), tab(2, "Docs", "/docs", Some("docs"))];
        let (view, cx) = setup(cx, tabs);
        let remove = |id: &'static str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::config::update(cx, |c| workspaces::remove(c, id)));
            cx.run_until_parked();
        };
        remove("shop", cx);
        remove("docs", cx);
        assert_eq!(places(&view, cx), [at("/shop"), None]);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!((0..2).all(|i| ws.tabs.tab(i).unwrap().workspace_id.is_none()));
            assert_eq!(ws.level_of_tab(0), Level { own: None, ids: vec!["api".into()] });
        });
        remove("api", cx);
        assert_eq!(places(&view, cx), [None, None]);
        // Added again: the tab is back in it.
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c["workspaces"] = entries();
                c
            });
        });
        cx.run_until_parked();
        assert_eq!(places(&view, cx), [at("/shop"), at("/docs")]);
    }

    #[gpui::test]
    fn the_running_agents_of_a_place_are_those_of_its_tabs(cx: &mut TestAppContext) {
        let tabs = vec![
            tab(1, "1", "/shop", None),
            tab(2, "2", "/docs", None),
            tab(3, "3", "/shop", None),
            tab(4, "4", "/shop", None),
        ];
        let (view, cx) = setup(cx, tabs);
        super::super::ssh_exit::wait_until_ended(&view, cx);
        for (pane, status) in
            [(1, Status::Working), (2, Status::Idle), (3, Status::Done), (4, Status::Exited)]
        {
            super::super::pulse::tests::set_status(&view, pane, status, cx);
        }
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let shop = ws.place_of_pane(3).unwrap();
            assert!(same_path(&shop.folder, "/shop", WINDOWS));
            assert_eq!(ws.agents_in(&shop, cx), [1, 3]);
        });
    }

    /// The panes of a restored session take what they took while the window was open.
    #[test]
    fn a_restored_sessions_panes_take_their_projects_picks() {
        let mut config =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current())
                .config;
        let mut entries = entries();
        let fix = json!({"id": "fix", "name": "Fix", "rootCwd": "/shop.fix"});
        entries.as_array_mut().unwrap().push(fix);
        config.insert("workspaces".into(), entries);
        // Git listed it as the shop's worktree while the window was open, and has not answered yet.
        config.insert("ui".into(), json!({"projects": {"hosts": {"/shop.fix": "/shop"}}}));
        let tabs = vec![
            tab(1, "API", "/shop", Some("api")),
            tab(2, "2", "/shop/src", None),
            tab(3, "3", "/elsewhere", None),
            tab(4, "Fix", "/shop.fix", Some("fix")),
        ];
        let tabs = Tabs::from_session(tabs, 0).unwrap();
        let launches = launches(&config, &tabs);
        let of = |i: usize| (launches[i].shell.is_some(), launches[i].start_command.as_deref());
        assert_eq!([of(0), of(1), of(2)], [(false, Some("echo api")), (true, None), (false, None)]);
        // What the Library gives a project, or not, goes by these.
        assert_eq!(launches[3].project, launches[0].project);
        assert!(launches[3].project.len() > 1 && launches[3].project.contains(&"fix".into()));
    }
}
