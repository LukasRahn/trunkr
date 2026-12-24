//! The projects in the window, worked out from the config's saved workspaces
//! ([`trunkr_core::projects`]) and what git lists for their folders ([`watch`]), which of their
//! checkouts each open tab belongs to, and which one the user is in.
//!
//! A tab that shows a saved entry belongs where that entry is. Every other one keeps its place in
//! the session, so a `cd` or an agent working elsewhere does not move it.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gpui::{App, Context, Window};
use serde_json::Value;
use trunkr_config::repair::Config;
use trunkr_core::home::same_path;
use trunkr_core::layout::{PaneId, Tabs};
use trunkr_core::path_links::ws_link_key;
use trunkr_core::projects::{
    self, Kept, Listing, Look, Place, Project, TabFacts, Trouble, build, is_local, listing_key,
    place_at, place_of,
};
use trunkr_core::session::Tab;
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_core::workspaces;
use trunkr_ui::flash_refused;

use super::Workspace;
use crate::config::AppConfig;

mod empty;
mod manage;
mod watch;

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
    /// until a pane becomes the active one. Not saved.
    pub(super) chosen: Option<Place>,
    /// The order, the folds and the names, of this device.
    pub(super) kept: Kept,
    /// The config has `kept`, or gets it with the next save. Without it a start writes nothing.
    keeps: bool,
    /// The projects that list all of their checkouts, by id. Not saved.
    pub(super) all_shown: HashSet<String>,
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

fn home() -> String {
    trunkr_config::paths::home_dir().unwrap_or_default().to_string_lossy().into_owned()
}

fn facts<'a>(tab: &'a Tab, folder: Option<&'a str>) -> TabFacts<'a> {
    TabFacts { entry: tab.workspace_id.as_deref(), place: tab.place.as_ref(), folder }
}

/// Whether `tab` shows a saved entry the config still has.
fn is_linked(tab: &Tab, config: &Config) -> bool {
    tab.workspace_id.as_deref().is_some_and(|id| workspaces::find(config, id).is_some())
}

/// The projects of `config` while `tabs` are open.
fn built(
    config: &Config,
    tabs: &Tabs,
    listings: &HashMap<String, Listing>,
    kept: &Kept,
    home: &str,
) -> Vec<Project> {
    let open = (0..tabs.count()).filter_map(|i| tabs.tab(i));
    let used: Vec<Place> =
        open.filter(|tab| !is_linked(tab, config)).filter_map(|tab| tab.place.clone()).collect();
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
    let built = built(config, tabs, &HashMap::new(), &Kept::load(config), &home);
    let launch = |tab: &Tab| {
        let leaves = trunkr_core::tree::all_leaves(&tab.tree);
        let first = leaves.into_iter().find(|leaf| is_local(leaf));
        let folder = first.and_then(|leaf| leaf.get("cwd")?.as_str());
        let level = level(&facts(tab, folder), &built, &home);
        projects::launch_of(config, level.own.as_deref(), &level.ids)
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
        Projects { kept: Kept::load(config), keeps, ..Projects::default() }
    }

    /// `ui.projects` as the session saves it; `None` while there is nothing to save.
    pub(super) fn to_save(&self) -> Option<Value> {
        self.keeps.then(|| self.kept.to_json())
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
        projects.built =
            built(config, &self.tabs, &projects.listings, &projects.kept, &projects.home);
        projects.seen.clear();
        let answered = watch::all_answered(&projects.built, &projects.listings);
        projects.kept.prune(&projects.built, answered, WINDOWS);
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
        let named = |p: &Project| {
            p.id == chosen.project || same_path(&p.folder, &chosen.project, WINDOWS)
        };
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

    /// The folder tab `index`'s first local pane started in.
    fn tab_folder(&self, index: usize) -> Option<String> {
        let leaf = |pane: PaneId| self.tabs.leaf(pane).or_else(|| self.detached_leaf(pane));
        let first =
            self.panes_in_tab(index).into_iter().find(|&p| leaf(p).is_some_and(is_local))?;
        let saved = leaf(first)?.get("cwd").and_then(Value::as_str).filter(|cwd| !cwd.is_empty());
        let started = || Some(self.panes.get(&first)?.cwd.to_string_lossy().into_owned());
        saved.map(str::to_owned).or_else(started)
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
        let missing = self.saved.missing.contains(&ws_link_key(&project.id));
        Trouble::of(project, spot.1, missing)
    }

    /// Why git's last look at project `project` failed.
    pub(super) fn listing_error(&self, project: &Project) -> Option<&str> {
        let listing = self.projects.listings.get(&listing_key(&project.folder, WINDOWS))?;
        listing.error.as_deref()
    }

    /// Whether something new can start in `place`; says why where it cannot.
    pub(super) fn can_start_in(&self, place: &Place, window: &Window, cx: &mut App) -> bool {
        let why = match self.spot_of_place(place).and_then(|spot| self.trouble(spot)) {
            Some(Trouble::Gone) => "The folder is gone",
            Some(Trouble::Missing) => "The folder is not on this PC",
            None | Some(Trouble::Untrusted | Trouble::Unsafe) => return true,
        };
        flash_refused(window, cx, why);
        false
    }

    /// A click on a checkout: the tab of it that was active last. Without one its only saved tab
    /// opens, as long as that is more than a plain terminal; else its empty view. Nothing else is
    /// started by it.
    pub(super) fn choose(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_tab_in(&place, window, cx) {
            return;
        }
        match self.only_saved(&place) {
            Some(id) => self.open_or_focus(&id, window, cx),
            None => self.show_empty(place, window, cx),
        }
    }

    /// `place` without opening anything: its tab that was active last, else its empty view.
    pub(super) fn go_to_place(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_tab_in(&place, window, cx) {
            self.show_empty(place, window, cx);
        }
    }

    /// The tab of `place` that was active last, one whose panes are not all out in windows of
    /// their own before the others. `false`: it has none.
    fn show_tab_in(
        &mut self,
        place: &Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let here =
            |index: &usize| self.place_of_tab(*index).is_some_and(|at| at.same(place, WINDOWS));
        let tabs = (0..self.tabs.count()).filter(here);
        let panes: Vec<PaneId> = tabs.flat_map(|index| self.panes_in_tab(index)).collect();
        let last = |pane: &&PaneId| {
            (!self.detached.panes.contains_key(pane), self.activated.when(**pane))
        };
        // Of panes never active, the first.
        let Some(&pane) = panes.iter().rev().max_by_key(last) else { return false };
        self.select_tab_of(pane, window, cx);
        true
    }

    /// The one saved tab of `place` a click opens at once.
    fn only_saved(&self, place: &Place) -> Option<String> {
        let spot = self.spot_of_place(place)?;
        if matches!(self.trouble(spot), Some(Trouble::Missing | Trouble::Gone)) {
            return None;
        }
        let checkout = &self.projects.built[spot.0].checkouts[spot.1];
        let mut full = checkout.saved.iter().filter(|saved| !saved.bare);
        let first = full.next()?;
        full.next().is_none().then(|| first.id.clone())
    }

    fn show_empty(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_page();
        self.side.send_back();
        self.browser_keys_back(None, cx);
        self.projects.chosen = Some(place);
        window.focus(&self.focus, cx);
        cx.notify();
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
    #[cfg_attr(not(test), expect(dead_code, reason = "the git panel and the agents' list ask it"))]
    pub(super) fn place_of_pane(&self, pane: PaneId) -> Option<Place> {
        self.place_of_tab(self.tab_index_of_pane(pane)?)
    }

    /// Where pane `pane` is, in words: "shop · fix/header"; the title of a loose tab. Whole: who
    /// shows it cuts it.
    pub(super) fn place_label(&self, pane: PaneId) -> String {
        let Some(index) = self.tab_index_of_pane(pane) else { return String::new() };
        match self.spot_of_tab(index) {
            Some(spot) => projects::label(&self.projects.built, spot),
            None => self.tabs.shown_title(index).to_owned(),
        }
    }

    /// The name of the project pane `pane`'s tab belongs to; `None`: a loose tab.
    pub(super) fn project_of_pane(&self, pane: PaneId) -> Option<String> {
        let (project, _) = self.spot_of_tab(self.tab_index_of_pane(pane)?)?;
        Some(visible_name(&self.projects.built.get(project)?.name))
    }

    /// The panes with a running agent in the tabs of `place`, in the tabs' order.
    #[cfg_attr(not(test), expect(dead_code, reason = "a worktree's removal asks it"))]
    pub(super) fn agents_in(&self, place: &Place, cx: &App) -> Vec<PaneId> {
        let here =
            |&index: &usize| self.place_of_tab(index).is_some_and(|at| at.same(place, WINDOWS));
        let tabs = (0..self.tabs.count()).filter(here);
        tabs.flat_map(|index| self.panes_in_tab(index))
            .filter(|pane| self.runs_agent(*pane, cx))
            .collect()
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
        let folder = place.as_ref().map(|at| at.folder.as_str()).filter(|folder| !folder.is_empty());
        let launch = PaneLaunch { cwd: folder.map(PathBuf::from), ..self.launcher.fresh() };
        self.open_tab_at(launch, place, window, cx);
    }

    /// The tab in front runs in the new worktree `folder` of the repository on `root`, which no
    /// listing has yet: it belongs to that repository's project at once.
    pub(super) fn place_new_worktree(&mut self, root: &str, folder: &str, cx: &mut Context<Self>) {
        let on_root = |p: &&Project| {
            p.checkouts.iter().any(|checkout| same_path(&checkout.folder, root, WINDOWS))
        };
        let Some(project) = self.projects.built.iter().find(on_root) else { return };
        let own = project.folder.clone();
        self.tabs.set_place(self.tabs.active_index(), Some(Place::here(&own, folder)));
        self.refresh_projects(cx);
        self.look_at_project(&own, true, cx);
        cx.notify();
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
        let id = self.tabs.next_pane_id();
        self.tabs.open_tab(id, &launch);
        self.tabs.set_place(self.tabs.active_index(), place);
        self.refresh_projects(cx);
        self.start_pane(id, launch, window, cx);
        self.activate(id, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::Shell;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_core::home::same_path;
    use trunkr_core::palette::ThemeId;
    use trunkr_core::theme_file::Palette;
    use trunkr_pulse::Status;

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
    fn tab(pane: PaneId, title: &str, cwd: &str, entry: Option<&str>) -> Tab {
        Tab {
            title: title.into(),
            tree: json!({"type": "leaf", "id": format!("pane-{pane}"), "cwd": cwd}),
            workspace_id: entry.map(str::to_owned),
            open_root: entry.map(|_| cwd.to_owned()),
            place: None,
        }
    }

    /// A window on that session, no shell of which started.
    fn setup(
        cx: &mut TestAppContext,
        tabs: Vec<Tab>,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let mut file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        file.config.insert("workspaces".into(), entries());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        // A new pane's shell has threads of its own.
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let tabs = Tabs::from_session(tabs, 0, 1).unwrap();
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

    fn change<R>(
        view: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        change: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let out = cx.update(|window, cx| view.update(cx, |ws, cx| change(ws, window, cx)));
        cx.run_until_parked();
        out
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
            let labels = [1, 2, 3, 9].map(|pane| ws.place_label(pane));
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

    /// A new tab belongs where the user is, whatever folder it opens in, and takes the project's
    /// shell but never its command; a folder opened from Home goes by the folder.
    #[gpui::test]
    fn a_new_tab_belongs_to_the_place_the_user_is_in(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, vec![tab(1, "API", "/shop", Some("shop"))]);
        change(&view, cx, |ws, window, cx| ws.new_tab(&super::super::NewTab, window, cx));
        let docs = super::super::OpenFolder { path: "/docs/api".into() };
        change(&view, cx, |ws, window, cx| ws.open_folder(&docs, window, cx));
        assert_eq!(places(&view, cx), [at("/shop"), at("/shop"), at("/docs")]);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let launches = [0, 1].map(|tab| ws.workspace_launch(ws.panes_in_tab(tab)[0], cx));
            assert_eq!(launches[0].start_command.as_deref(), Some("echo shop"));
            assert!(launches[1].shell.is_some());
            assert_eq!(launches[1].shell, launches[0].shell);
            assert_eq!(launches[1].start_command, None);
        });
        // Closed and opened again, it is back in its place.
        change(&view, cx, |ws, window, cx| ws.close_tab_at(1, window, cx));
        assert_eq!(places(&view, cx), [at("/shop"), at("/docs")]);
        change(&view, cx, |ws, window, cx| ws.reopen_tab(&super::super::ReopenTab, window, cx));
        assert_eq!(places(&view, cx), [at("/shop"), at("/docs"), at("/shop")]);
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
        config.insert("workspaces".into(), entries());
        let tabs = vec![
            tab(1, "API", "/shop", Some("api")),
            tab(2, "2", "/shop/src", None),
            tab(3, "3", "/elsewhere", None),
        ];
        let tabs = Tabs::from_session(tabs, 0, 1).unwrap();
        let launches = launches(&config, &tabs);
        let of = |i: usize| (launches[i].shell.is_some(), launches[i].start_command.as_deref());
        assert_eq!([of(0), of(1), of(2)], [(false, Some("echo api")), (true, None), (false, None)]);
    }
}
