//! The projects in the window, worked out from the config's saved workspaces
//! ([`trunkr_core::projects`]), and which of their checkouts each open tab belongs to.
//!
//! A tab that shows a saved entry belongs where that entry is. Every other one keeps its place in
//! the session, so a `cd` or an agent working elsewhere does not move it.

use std::collections::HashMap;

use gpui::{App, Context, Window};
use serde_json::Value;
use trunkr_config::repair::Config;
use trunkr_core::layout::{PaneId, Tabs};
use trunkr_core::projects::{
    self, Look, Place, Project, TabFacts, build, is_local, place_at, place_of, saved_order,
};
use trunkr_core::session::Tab;
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_core::workspaces;

use super::Workspace;
use crate::config::AppConfig;

const WINDOWS: bool = cfg!(windows);

/// What the window knows of the projects.
#[derive(Default)]
pub(super) struct Projects {
    pub(super) built: Vec<Project>,
    /// The user's home folder, which is no project of its own.
    home: String,
    /// What the open tabs were placed by when `built` was made, in their order.
    seen: Vec<Seen>,
}

/// A tab's [`TabFacts`], kept.
struct Seen {
    entry: Option<String>,
    place: Option<Place>,
    folder: Option<String>,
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
fn built(config: &Config, tabs: &Tabs, home: &str) -> Vec<Project> {
    let open = (0..tabs.count()).filter_map(|i| tabs.tab(i));
    let used: Vec<Place> =
        open.filter(|tab| !is_linked(tab, config)).filter_map(|tab| tab.place.clone()).collect();
    let order = saved_order(config);
    build(&Look {
        config,
        listings: &HashMap::new(),
        used: &used,
        order: &order,
        home,
        windows: WINDOWS,
    })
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
    let built = built(config, tabs, &home);
    let launch = |tab: &Tab| {
        let leaves = trunkr_core::tree::all_leaves(&tab.tree);
        let first = leaves.into_iter().find(|leaf| is_local(leaf));
        let folder = first.and_then(|leaf| leaf.get("cwd")?.as_str());
        let level = level(&facts(tab, folder), &built, &home);
        projects::launch_of(config, level.own.as_deref(), &level.ids)
    };
    (0..tabs.count()).map(|i| tabs.tab(i).map(launch).unwrap_or_default()).collect()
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
        self.projects.home = home();
        self.projects.built = built(config, &self.tabs, &self.projects.home);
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
            })
        };
        self.projects.seen = (0..self.tabs.count()).filter_map(seen).collect();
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
    fn spot_of_tab(&self, index: usize) -> Option<(usize, usize)> {
        let folder = self.tab_folder(index);
        let tab = facts(self.tabs.tab(index)?, folder.as_deref());
        place_of(&tab, &self.projects.built, &self.projects.home, WINDOWS)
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
        let agent =
            |pane: &PaneId| trunkr_pulse::display::is_agent(self.pulse_of(*pane, cx).as_ref());
        let tabs = (0..self.tabs.count()).filter(here);
        tabs.flat_map(|index| self.panes_in_tab(index)).filter(agent).collect()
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
