//! Which checkout an agent and its tab are in. A pane that an agent starts in another checkout than
//! its own tab's gets a tab of its own there, behind the one in front. A tab with one agent goes
//! along when that one's session moves into a worktree, and back with it. Neither takes the screen
//! or the keyboard, and nothing is asked or said.
//!
//! A worktree an agent made a second ago has no row yet. Its own files say what it is, and git lists
//! it before anything is placed there: a tab in a checkout nobody knows would stand under the
//! project's own folder, or as one whose folder is gone.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{App, AppContext as _, Context, FocusHandle, Window};
use trunkr_config::repair::Config;
use trunkr_core::agent_tools::path_problem;
use trunkr_core::folder_move::Moves;
use trunkr_core::home::{inside, same_path};
use trunkr_core::layout::{Dir, PaneId, starter_of};
use trunkr_core::path_links::is_under;
use trunkr_core::projects::{Checkout, GitState, Place, Project, checkout_name, label};
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_git::agent_folder::{spelled_in, worktree_of};
use trunkr_pulse::{Key, PulseInfo, Status};

use super::agent_asks::Line;
use super::messages::Message;
use super::projects::{is_linked, on_disk};
use super::{Pane, Workspace};
use crate::config::AppConfig;

const WINDOWS: bool = cfg!(windows);

/// How long a new worktree is waited for.
// shortcut: where git takes longer the pane goes by the rows there are, so beside the one that asked;
// give the worktree a row from its own files once a repository is that slow.
const LISTED_IN: Duration = Duration::from_secs(10);
/// How many folders a refusal lists.
const FOLDERS: usize = 20;
/// The line of a message about what an agent opened without a click of the user's.
pub(super) const BY_AGENT: &str = "An agent opened this";

/// Where a pane's agent works, as its status says it.
#[derive(Default)]
pub(super) struct AgentPlace {
    /// The folder it named last.
    says: Option<String>,
    /// It is in a turn.
    works: bool,
    /// Its session goes to another folder in this turn by itself, or did ([`PulseInfo::moves`]). A
    /// `cd` for one command is none: that counts once the turn is over.
    moves: bool,
    /// Its tab went along in this turn: what follows waits for the turn's end.
    moved: bool,
    /// Where its pane was started, while the pane would start in the worktree instead.
    home: Option<PathBuf>,
    /// The worktree its tab went back from as that was gone: the conversation that waits in the pane
    /// may still be kept for it.
    pub(super) left: Option<String>,
    /// The command that its start runs for this once ([`Workspace::ran_once`]).
    pub(super) runs_once: Option<String>,
}

/// Where a new pane is that an agent started.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Opened {
    /// Beside the pane that asked.
    Beside,
    /// In a tab of its own: in words, what for.
    Own(String),
}

impl AgentPlace {
    /// The folders have the names `moves` gives them.
    pub(super) fn move_folders(&mut self, moves: &Moves) {
        for folder in self.says.iter_mut().chain(&mut self.left) {
            *folder = moves.now(folder);
        }
        self.home = self.home.take().map(|home| moves.path(&home));
    }
}

impl Opened {
    /// Where the new pane `handle` is, for the agent that started it; `beside` for one beside it.
    pub(super) fn tells(&self, beside: &str, handle: &str) -> String {
        match self {
            Opened::Beside => beside.to_owned(),
            Opened::Own(place) => format!("in pane \"{handle}\", in a tab of its own {place}"),
        }
    }
}

fn same(a: &str, b: &str) -> bool {
    same_path(a, b, WINDOWS)
}

/// Whether git listed the checkout on `folder` for `project`.
fn lists(project: &Project, folder: &str) -> bool {
    project.checkouts.iter().any(|checkout| same(&checkout.folder, folder))
}

impl Workspace {
    /// `then` with `folder`, once the window knows the checkout that is in, as seen from pane `pane`:
    /// at once where it is one itself, else after a look at the disk. A worktree of that pane's
    /// repository which git has not listed yet is listed first, and right after the start all of them
    /// are. Only for a trusted repository: git runs in no other. `then` gets the folder as the
    /// checkouts are spelled ([`spelled_in`]).
    pub(super) fn once_known(
        &mut self,
        pane: PaneId,
        folder: &Path,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + 'static,
    ) {
        let project = self.tab_index_of_pane(pane).and_then(|index| self.spot_of_tab(index));
        let project = project.map(|(project, _)| &self.projects.built[project]);
        let text = folder.to_string_lossy().into_owned();
        let unsure = |project: &&Project| {
            matches!(project.git, GitState::Repo | GitState::Unknown) && !lists(project, &text)
        };
        let folder = folder.to_path_buf();
        let Some(project) = project.filter(unsure) else { return then(self, folder, cx) };
        let (root, unasked) = (project.folder.clone(), project.git == GitState::Unknown);
        let checkouts = |project: &Project| -> Vec<String> {
            project.checkouts.iter().map(|checkout| checkout.folder.clone()).collect()
        };
        let known = checkouts(project);
        let look = {
            let (text, root) = (text.clone(), root.clone());
            move || {
                let top = worktree_of(&text, &root);
                let top = top.map(|top| spelled_in(&top.to_string_lossy(), &known));
                let is_one = |top: PathBuf| known.iter().any(|c| same(c, &top.to_string_lossy()));
                let listed = top.is_none_or(|top| top.is_some_and(is_one));
                (listed && !unasked).then(|| spelled_in(&text, &known))
            }
        };
        let looked = cx.background_spawn(async move { look() });
        cx.spawn(async move |this, cx| {
            let spelled = match looked.await {
                Some(spelled) => spelled,
                None => {
                    let listed = this.update(cx, |ws, cx| ws.list_now(&root, LISTED_IN, cx));
                    if let Ok(listed) = listed {
                        let _ = listed.recv().await;
                    }
                    let known = this.update(cx, |ws, _| {
                        let project = ws.projects.built.iter().find(|p| same(&p.folder, &root));
                        project.map(checkouts).unwrap_or_default()
                    });
                    let known = known.unwrap_or_default();
                    cx.background_spawn(async move { spelled_in(&text, &known) }).await
                }
            };
            let folder = spelled.unwrap_or(folder);
            let _ = this.update(cx, |ws, cx| then(ws, folder, cx));
        })
        .detach();
    }

    /// The checkout `folder` is in, where that is another one than pane `pane`'s tab belongs to.
    pub(super) fn elsewhere(&self, pane: PaneId, folder: &Path) -> Option<(usize, usize)> {
        let own = self.spot_of_tab(self.tab_index_of_pane(pane)?);
        self.spot_of_folder(&folder.to_string_lossy()).filter(|spot| own != Some(*spot))
    }

    /// Checkout `spot` as pane `pane`'s user and agent read it: "worktree Fix login".
    pub(super) fn spot_words(&self, pane: PaneId, spot: (usize, usize)) -> String {
        let own = self.tab_index_of_pane(pane).and_then(|index| self.spot_of_tab(index));
        let project = &self.projects.built[spot.0];
        let name = || checkout_name(&project.checkouts[spot.1], false).unwrap_or_default();
        match own.is_some_and(|own| own.0 == spot.0) {
            true if spot.1 > 0 => format!("worktree {}", visible_name(&name())),
            true => "the project's own folder".to_owned(),
            false => format!("project {}", label(&self.projects.built, spot)),
        }
    }

    /// Where pane `target` is, for a card of pane `pane`'s agent about it: `None` in the same
    /// checkout. The pane in front may read the same as that one.
    pub(super) fn place_on_card(&self, pane: PaneId, target: PaneId) -> Option<Line> {
        let spot = |pane: PaneId| self.spot_of_tab(self.tab_index_of_pane(pane)?);
        let there = spot(target).filter(|there| spot(pane) != Some(*there))?;
        let folder = on_disk(&self.projects.built[there.0].checkouts[there.1].folder).1;
        Some(Line::at(&self.spot_words(pane, there), Some(folder)))
    }

    /// Makes room for the new pane `id` with `leaf`, which has to be started then: beside pane
    /// `pane`, or in a tab of its own behind the one in front, where its folder is in another
    /// checkout than that one's tab, or where one beside it would be too small to use (#1187).
    pub(super) fn open_for(
        &mut self,
        pane: PaneId,
        id: PaneId,
        leaf: &PaneLaunch,
        cx: &mut Context<Self>,
    ) -> Opened {
        let folder = leaf.cwd.as_ref().filter(|_| leaf.ssh.is_none());
        let other = folder.and_then(|folder| self.elsewhere(pane, folder));
        if other.is_none() && self.tabs.split_beside(pane, Dir::Row, id, leaf) {
            self.unmaximize_tab_of(pane);
            return Opened::Beside;
        }
        let words = match other {
            Some(spot) => format!("in {}", self.spot_words(pane, spot)),
            None => "(there is no room beside yours)".to_owned(),
        };
        let own = || self.spot_of_tab(self.tab_index_of_pane(pane)?);
        let place = other.or_else(own).and_then(|spot| self.place_at(spot));
        let index = self.tabs.add_tab(id, leaf);
        self.tabs.set_place(index, place);
        self.refresh_projects(cx);
        Opened::Own(words)
    }

    /// The agent in pane `by` started pane `id`: its tools reach it wherever it is, after a restart
    /// too. Saved at once: the app may end before the next autosave.
    pub(super) fn opened_by(
        &mut self,
        id: PaneId,
        by: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_leaf(id, |tabs| tabs.set_starter(id, Some(by)));
        self.fill_empty_view(id, window, cx);
        self.save_session(|_, _| {}, cx);
    }

    /// The user looks at the empty view of the very checkout pane `id` opened in, which is empty no
    /// more: it shows the pane. Not while they are in a page or type somewhere, a commit message
    /// perhaps. Whether it did.
    fn fill_empty_view(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let keys = self.focus.is_focused(window) || self.empty_focus.contains_focused(window, cx);
        let looks = self.page.is_none() && keys && self.on_empty_place();
        let index = self.tab_index_of_pane(id).filter(|_| looks);
        let fills = index.is_some_and(|index| self.spot_of_tab(index) == self.chosen_spot());
        if fills {
            self.select_tab_of(id, window, cx);
        }
        fills
    }

    /// An agent opened tab `index` for the user, and no click of theirs let it: they may be typing
    /// elsewhere. So it is behind, and a message leads there.
    pub(super) fn tell_opened(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(&id) = self.panes_in_tab(index).first() else { return };
        let in_front = index == self.tabs.active_index() && self.panes_in_front();
        if in_front || self.fill_empty_view(id, window, cx) {
            return;
        }
        let name = self.tab_label(index, cx).to_string();
        self.say(Message::news(name, BY_AGENT).pane(id), cx);
    }

    /// What has the keyboard, unless that is nothing or a pane of tab `index`.
    pub(super) fn keys_outside(
        &self,
        index: usize,
        window: &Window,
        cx: &App,
    ) -> Option<FocusHandle> {
        let had = window.focused(cx).filter(|had| *had != self.focus)?;
        let within = self.panes_in_tab(index).iter().any(|&id| self.has_keys(id, window, cx));
        (!within).then_some(had)
    }

    /// The panes the tools of pane `pane`'s agent reach: those of its tab first, then the ones it
    /// started elsewhere and the one whose agent started it.
    pub(super) fn in_reach(&self, pane: PaneId) -> Vec<PaneId> {
        let index = self.tab_index_of_pane(pane);
        let mut panes = index.map(|index| self.panes_in_tab(index)).unwrap_or_default();
        let by = self.leaf(pane).and_then(starter_of);
        let related = self.leaves_but(pane);
        let related =
            related.filter(|(id, leaf)| by == Some(*id) || starter_of(leaf) == Some(pane));
        let far: Vec<PaneId> = related.map(|(id, _)| id).filter(|id| !panes.contains(id)).collect();
        panes.extend(far);
        panes
    }

    /// `hand_off`'s `folder` for pane `pane`, as [`Workspace::once_known`] gave it: the checkout of its
    /// project that it is. Else why not, with the ones there are.
    pub(super) fn hand_off_folder(&self, pane: PaneId, folder: &Path) -> Result<PathBuf, String> {
        let spot = self.tab_index_of_pane(pane).and_then(|index| self.spot_of_tab(index));
        let Some(project) = spot.map(|(project, _)| &self.projects.built[project]) else {
            return Err(
                "This pane's tab is in no project: without `folder` the new agent works in \
                your own folder."
                    .into(),
            );
        };
        // The new agent runs on this device.
        if project.server().is_some() {
            return Err(
                "This pane's project is on a server: without `folder` the new agent works in \
                your own folder."
                    .into(),
            );
        }
        let there = || project.checkouts.iter().enumerate().filter(|(_, c)| !c.gone);
        let is = |checkout: &Checkout| same(&checkout.folder, &folder.to_string_lossy());
        if let Some((_, checkout)) = there().find(|(_, checkout)| is(checkout)) {
            return Ok(PathBuf::from(&checkout.folder));
        }
        let unlisted = match project.git {
            GitState::Untrusted => Some("the user has not trusted the repository"),
            GitState::Unsafe => Some("the repository's git files point outside of it"),
            _ => None,
        };
        if let Some(why) = unlisted {
            return Err(format!(
                "This project's worktrees are not known: {why}. `folder` can only be \"{}\".",
                project.folder
            ));
        }
        let mut listed: Vec<String> = there()
            .take(FOLDERS)
            .map(|(at, c)| match checkout_name(c, at == 0).filter(|_| at > 0) {
                Some(name) => format!("\"{}\" ({})", c.folder, visible_name(&name)),
                None => format!("\"{}\"", c.folder),
            })
            .collect();
        let more = there().count().saturating_sub(FOLDERS);
        listed.extend((more > 0).then(|| format!("{more} more")));
        let listed = listed.join(", ");
        Err(format!(
            "\"{}\" is neither this project's own folder nor one of its worktrees. There are: \
             {listed}.",
            folder.display()
        ))
    }

    /// Pane `pane`'s agent has the new status `info`: once its session is in another checkout, its
    /// tab goes there. At a turn's start and end and as a session begins; within a turn only where
    /// the session itself moved, and once.
    pub(super) fn follow_place(&mut self, pane: PaneId, info: &PulseInfo, cx: &mut Context<Self>) {
        if self.quit.under_way {
            return;
        }
        if info.status == Status::Exited {
            return self.agent_left(pane, cx);
        }
        // Over for good, or `/clear` begins the next one: the pane's shell tells which. And who asks
        // may be a subagent in a folder of its own.
        if info.key == Some(Key::Idle) || info.status == Status::Waiting {
            return;
        }
        let Some(p) = self.panes.get_mut(&pane).filter(|p| p.launch.ssh.is_none()) else { return };
        let place = &mut p.agent.place;
        let works = info.status == Status::Working;
        let turns = !works || !std::mem::replace(&mut place.works, works);
        place.works = works;
        if turns {
            (place.moves, place.moved) = (false, false);
        }
        place.moves |= info.moves;
        if let Some(cwd) = info.cwd.as_ref().filter(|cwd| path_problem(cwd).is_none()) {
            place.says = Some(cwd.clone());
        }
        // An Esc that ends a turn says no folder: the last one holds.
        let goes = place.moves && !place.moved;
        let Some(cwd) = place.says.clone().filter(|_| turns || goes) else { return };
        self.once_known(pane, &PathBuf::from(&cwd), cx, move |ws, folder, cx| {
            // It went on while git was asked.
            if ws.panes.get(&pane).is_some_and(|p| p.agent.place.says.as_ref() == Some(&cwd)) {
                ws.settle(pane, &folder.to_string_lossy(), turns, cx);
            }
        });
    }

    /// Pane `pane`'s agent is in `folder`; `turns`: between two turns, not within one.
    fn settle(&mut self, pane: PaneId, folder: &str, turns: bool, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get(&pane).filter(|_| !self.quit.under_way) else { return };
        let shell = p.git.reported().unwrap_or(&p.cwd).to_string_lossy().into_owned();
        let Some(index) = self.tab_index_of_pane(pane) else { return };
        let (Some(here), Some(there)) = (self.spot_of_tab(index), self.spot_of_folder(folder))
        else {
            return;
        };
        if here.0 != there.0 {
            return;
        }
        let project = &self.projects.built[here.0];
        let to = project.checkouts[there.1].folder.clone();
        let own = project.checkouts[here.1].folder.clone();
        let far = (self.spot_of_folder(&shell) != Some(there)).then(|| PathBuf::from(&to));
        self.agent_went(pane, far, cx);
        if there.1 > 0 {
            self.works_on(pane, &to, cx);
        }
        if here == there || !self.goes_along(index, cx) {
            return;
        }
        let from = self.tabs.place(index).and_then(|place| place.from.clone());
        match from {
            Some(from) if there.1 == 0 || same(&from, &to) => self.take_back(pane, index, cx),
            // It works in the project's own folder: its tab stays where the user opened it.
            None if there.1 == 0 => return,
            from => {
                let Some(place) = self.place_at(there) else { return };
                let from = Some(from.unwrap_or(own));
                self.tabs.set_place(index, Some(Place { from, ..place }));
                self.starts_in(pane, PathBuf::from(to), true);
            }
        }
        if let Some(p) = self.panes.get_mut(&pane).filter(|_| !turns) {
            p.agent.place.moved = true;
        }
        self.tab_went(cx);
    }

    /// Whether tab `index` goes where its agent does: nobody else is in it, and it is no saved one.
    fn goes_along(&self, index: usize, cx: &App) -> bool {
        let none = Config::new();
        let config = cx.try_global::<AppConfig>().map_or(&none, |c| &c.0.config);
        let saved = self.tabs.tab(index).is_none_or(|tab| is_linked(tab, config));
        !saved && self.panes_in_tab(index).len() == 1
    }

    /// The conversation in pane `pane` works in the worktree on `folder`, which may take its name from
    /// it.
    fn works_on(&mut self, pane: PaneId, folder: &str, cx: &mut Context<Self>) {
        let there = self.spot_of_folder(folder);
        let began = self.panes.get(&pane).and_then(|p| p.agent.began.as_ref());
        let Some((_, began)) = began.map(|(at, began)| (*at, began.to_string_lossy())) else {
            return;
        };
        if self.spot_of_folder(&began) == there {
            return;
        }
        if let Some((_, began)) = self.panes.get_mut(&pane).and_then(|p| p.agent.began.as_mut()) {
            *began = PathBuf::from(folder);
        }
        self.follow_topics(cx);
    }

    /// Whether pane `pane` has yet to run the command it was started for: that was agreed to for its
    /// own folder, so the pane starts in no other.
    fn has_to_run(&self, pane: PaneId) -> bool {
        self.panes.get(&pane).is_some_and(|p| {
            let starts = self.starts.under_way.contains_key(&pane) || p.refusal.is_some();
            starts && p.agent.place.runs_once.is_some()
        })
    }

    /// Pane `pane` starts in `folder` when it starts again, and what is opened from it does, unless
    /// it [has yet to run](Self::has_to_run) a command. `away`: its agent took it there.
    fn starts_in(&mut self, pane: PaneId, folder: PathBuf, away: bool) {
        if self.has_to_run(pane) {
            return;
        }
        self.edit_leaf(pane, |tabs| tabs.set_folder(pane, &folder.to_string_lossy()));
        let Some(p) = self.panes.get_mut(&pane) else { return };
        let was = p.launch.cwd.replace(folder);
        if away {
            p.agent.place.home = p.agent.place.home.take().or(was);
            p.agent.place.left = None;
        }
    }

    /// Tab `index`, which pane `pane`'s agent took along, belongs where it came from again.
    fn take_back(&mut self, pane: PaneId, index: usize, cx: &App) {
        let Some(place) = self.tabs.place(index).cloned() else { return };
        let Some(from) = &place.from else { return };
        let there = self.spot_of_place(&Place::here(&place.project, from));
        // That one may be gone by now: the project's own folder.
        let there = there.filter(|spot| !self.projects.built[spot.0].checkouts[spot.1].gone);
        let own = || Some((self.spot_of_tab(index)?.0, 0));
        let Some(place) = there.or_else(own).and_then(|spot| self.place_at(spot)) else { return };
        let home = self.panes.get_mut(&pane).and_then(|p| p.agent.place.home.take());
        let home = home.filter(|home| inside(&home.to_string_lossy(), &place.folder, WINDOWS));
        let folder = home.unwrap_or_else(|| PathBuf::from(&place.folder));
        self.tabs.set_place(index, Some(place));
        self.starts_in(pane, folder, false);
        self.refresh_projects(cx);
    }

    /// A tab belongs somewhere else now.
    pub(super) fn tab_went(&mut self, cx: &mut Context<Self>) {
        self.refresh_projects(cx);
        self.tell_git_panel(cx);
        self.save_session(|_, _| {}, cx);
        cx.notify();
    }

    /// The session of pane `pane`'s agent is over: the tab it took along goes back, unless the shell
    /// it leaves is in that worktree too.
    pub(super) fn agent_left(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        self.agent_went(pane, None, cx);
        // No agent was in one that did not start: its tab keeps its way back.
        let started = |p: &&mut Pane| p.refusal.is_none();
        let Some(p) = self.panes.get_mut(&pane).filter(started) else { return };
        let AgentPlace { home, left, .. } = std::mem::take(&mut p.agent.place);
        p.agent.place = AgentPlace { home, left, ..AgentPlace::default() };
        let shell = p.git.reported().unwrap_or(&p.cwd).to_string_lossy().into_owned();
        let Some(index) = self.tab_index_of_pane(pane) else { return };
        let Some(place) = self.tabs.place(index).filter(|place| place.from.is_some()).cloned()
        else {
            return;
        };
        if self.spot_of_folder(&shell) == self.spot_of_tab(index) {
            self.tabs.set_place(index, Some(Place { from: None, ..place }));
        } else if self.goes_along(index, cx) {
            self.take_back(pane, index, cx);
        } else {
            return;
        }
        self.tab_went(cx);
    }

    /// The tabs that an agent took along into a worktree that is gone by now go back.
    pub(super) fn leave_gone(&mut self, cx: &mut Context<Self>) {
        let mut went = false;
        for index in 0..self.tabs.count() {
            let gone = |spot: (usize, usize)| self.projects.built[spot.0].checkouts[spot.1].gone;
            let taken = self.tabs.place(index).filter(|place| place.from.is_some());
            let Some(worktree) = taken.map(|place| place.folder.clone()) else { continue };
            if !self.spot_of_tab(index).is_some_and(gone) || !self.goes_along(index, cx) {
                continue;
            }
            if let Some(&pane) = self.panes_in_tab(index).first() {
                self.take_back(pane, index, cx);
                if let Some(p) = self.panes.get_mut(&pane) {
                    p.agent.place.left = Some(worktree);
                }
                went = true;
            }
        }
        if went {
            self.tab_went(cx);
        }
    }

    /// The command that pane `pane` just started with was for this once: started again, it is a plain
    /// shell.
    pub(super) fn ran_once(&mut self, pane: PaneId) {
        if let Some(p) = self.panes.get_mut(&pane) {
            p.agent.place.runs_once = p.launch.start_command.take();
        }
    }

    /// Pane `pane` did not start: the worktree on a server that it was in is gone, and where its tab
    /// came from is there ([`crate::launch::Gone::goes_back`]). The tab goes back with all its panes,
    /// as one on this computer does at the app's start, and this one starts there and goes on with
    /// its conversation. Not one that was to run a command for this once: that would be lost without a
    /// word, so it goes on saying that its folder is not there.
    pub(super) fn start_back(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.get(&pane).is_some_and(|p| p.agent.place.runs_once.is_some()) {
            return;
        }
        let Some(index) = self.tab_index_of_pane(pane) else { return };
        // It may be back by now: another of its panes was here first, or git listed the worktrees.
        let place = self.tabs.place(index).cloned();
        if let Some(Place { project, folder, from: Some(from) }) = place {
            let mut was_there = self.panes_in_tab(index);
            was_there.retain(|id| {
                let cwd = self.panes.get(id).and_then(|p| p.launch.cwd.as_ref());
                let there = cwd.is_some_and(|cwd| is_under(&cwd.to_string_lossy(), &folder));
                there && !self.has_to_run(*id)
            });
            // Moved into another tab meanwhile, the pane says nothing of that one's worktree.
            if was_there.contains(&pane) {
                for id in was_there {
                    self.starts_in(id, PathBuf::from(&from), false);
                    if let Some(p) = self.panes.get_mut(&id) {
                        (p.agent.place.home, p.agent.place.left) = (None, Some(folder.clone()));
                    }
                }
                self.tabs.set_place(index, Some(Place::here(&project, &from)));
                self.tab_went(cx);
            }
        }
        self.restart_ended(pane, true, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_tools::ToolRequest;
    use crate::workspace::projects::tests::{
        change, folders, forget_listings, plain, real_repository, repository, tab, window,
    };
    use crate::workspace::ssh_exit::wait_until_ended;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;

    const SID: &str = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";

    fn shop(folder: &str) -> serde_json::Value {
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        json!([{"id": "shop", "name": "Shop", "rootCwd": folder, "shell": shell,
            "grid": {"rows": 1, "cols": 1}}])
    }

    /// What the agent in pane 1 hears of its `run_in_pane` in `cwd`, which the user allows.
    fn runs(view: &Entity<Workspace>, cwd: &str, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| {
            let config = &mut cx.global_mut::<AppConfig>().0.config;
            config.insert("settings".into(), json!({"agentToolsAllowAll": true}));
        });
        let (reply, heard) = std::sync::mpsc::sync_channel(1);
        let (command, cwd) = ("echo hi".to_owned(), PathBuf::from(cwd));
        let request = ToolRequest::RunInPane { pane: 1, command, cwd, reply: reply.into() };
        change(view, cx, |ws, window, cx| ws.agent_asks(request, window, cx));
        heard.try_recv().expect("an answer").text
    }

    /// Claude Code in pane 1 says that it works in `cwd`.
    fn says(
        view: &Entity<Workspace>,
        (status, key): (Status, Key),
        cwd: &str,
        moves: bool,
        cx: &mut VisualTestContext,
    ) {
        let info = PulseInfo {
            status,
            key: Some(key),
            sid: Some(SID.into()),
            cwd: Some(cwd.into()),
            moves,
            ..PulseInfo::default()
        };
        change(view, cx, |ws, window, cx| {
            // No shell of these tests runs, but an agent speaks only where one does.
            ws.panes.get_mut(&1).unwrap().refusal = None;
            ws.on_pane_status(1, &info, window, cx);
        });
    }

    /// Which checkout tab 0 belongs to, where it goes back to, and where its pane starts again.
    fn stands(
        view: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> (Option<usize>, Option<String>, String) {
        change(view, cx, |ws, _, _| {
            let leaf = ws.leaf(1).unwrap()["cwd"].as_str().unwrap().to_owned();
            let from = ws.tabs.place(0).and_then(|place| place.from.clone());
            (ws.spot_of_tab(0).map(|spot| spot.1), from, leaf)
        })
    }

    /// An agent makes a worktree and starts a helper in it a moment later: the helper has a tab of
    /// its own there, never one under the project's own folder, and nobody's screen changes. In its
    /// own checkout it stands beside, as ever.
    #[gpui::test]
    fn a_helper_in_a_worktree_nobody_listed_gets_a_tab_there(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop_folder] = &folders(&root, ["shop"]);
        real_repository(shop_folder, true, cx);
        let (view, cx) = window(shop(shop_folder), vec![tab(1, "1", shop_folder, None)], cx);
        let fix = trunkr_git::preflight::real(root.path()).join("fix");
        let fix = fix.to_string_lossy().into_owned();
        let known = change(&view, cx, |ws, _, _| ws.projects.built[0].checkouts.len());
        assert_eq!(known, 1);
        plain(shop_folder, &["worktree", "add", "-q", "-b", "fix-login", &fix]);

        let heard = runs(&view, &fix, cx);
        assert!(heard.contains("in a tab of its own in worktree fix-login"), "{heard}");
        let helper = change(&view, cx, |ws, _, cx| {
            assert_eq!((ws.tabs.count(), ws.tabs.active_index(), ws.active), (2, 0, 1));
            assert_eq!(ws.spot_of_tab(1), Some((0, 1)));
            assert!(!ws.projects.built[0].checkouts[1].gone);
            let helper = ws.panes_in_tab(1)[0];
            let handle = ws.pane_handle(helper, cx);
            assert!(heard.contains(&handle), "{heard}");
            // Its tools reach it there, and it the pane that started it, after a restart too.
            assert_eq!(ws.tab_pane_named(1, &handle, cx), Ok((helper, handle)));
            // A card about it says where it is: a pane in front may read the same.
            let place = ws.place_on_card(1, helper).map(|line| line.to_string());
            assert_eq!(place.as_deref(), Some("In worktree fix-login"));
            assert!(ws.place_on_card(helper, helper).is_none());
            ws.started.clear();
            assert_eq!((ws.in_reach(1), ws.in_reach(helper)), (vec![1, helper], vec![helper, 1]));
            assert!(ws.waits_for(1, helper) && !ws.waits_for(helper, 1));
            assert!(!ws.sends_freely(1, helper), "the config alone lets no message through");
            let saved = ws.session_state().0;
            assert!(same(saved["tabs"][1]["place"]["folder"].as_str().unwrap(), &fix), "{saved}");
            assert_eq!(saved["tabs"][1]["tree"]["startedBy"], "pane-1");
            helper
        });

        let heard = runs(&view, shop_folder, cx);
        assert!(heard.contains("in a new pane beside yours"), "{heard}");
        change(&view, cx, |ws, window, cx| {
            assert_eq!((ws.tabs.count(), ws.panes_in_tab(0).len()), (2, 2));
            // `hand_off`'s folder: the worktrees git lists and the project's own, nothing else.
            assert_eq!(ws.hand_off_folder(1, Path::new(&fix)), Ok(PathBuf::from(&fix)));
            let why = ws.hand_off_folder(1, root.path()).unwrap_err();
            assert!(why.contains(shop_folder) && why.contains("(fix-login)"), "{why}");
            // Beside it as long as there is room (#1187), then in a tab of the same checkout.
            let leaf = PaneLaunch { cwd: Some(shop_folder.into()), ..PaneLaunch::default() };
            let mut opens = |_| {
                let id = ws.tabs.next_pane_id();
                ws.open_for(1, id, &leaf, cx)
            };
            let full = (0..20).map(&mut opens).find(|at| *at != Opened::Beside);
            assert!(full.unwrap().tells("", "Terminal 9").contains("no room beside yours"));
            assert_eq!((ws.tabs.count(), ws.spot_of_tab(2)), (3, Some((0, 0))));
            ws.close_pane(1, window, cx);
            assert_eq!(ws.in_reach(helper), [helper]);
        });
    }

    /// The user looks at a worktree with nothing open when an agent starts a helper there: its tab
    /// shows at once. Another checkout's empty view stays, and so does one while they type.
    #[gpui::test]
    fn a_helper_shows_where_the_user_looks_at_nothing(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = &folders(&root, ["shop", "fix", "docs"]);
        let [shop_folder, fix, docs] = all;
        repository(all, true, cx);
        let (view, cx) = window(shop(shop_folder), vec![tab(1, "1", shop_folder, None)], cx);
        let place = |folder: &str| Place::here(shop_folder, folder);
        change(&view, cx, |ws, window, cx| {
            ws.show_empty(place(fix), window, cx);
            ws.open_picker(&Default::default(), window, cx);
        });
        runs(&view, fix, cx);
        change(&view, cx, |ws, window, cx| {
            assert!(ws.on_empty_place() && ws.active == 1, "taken from under the typing user");
            ws.show_empty(place(docs), window, cx);
        });
        runs(&view, fix, cx);
        change(&view, cx, |ws, _, _| assert!(ws.on_empty_place() && ws.active == 1));
        runs(&view, docs, cx);
        change(&view, cx, |ws, _, _| {
            assert!(!ws.on_empty_place());
            assert_eq!((ws.tabs.active_index(), ws.active), (3, ws.panes_in_tab(3)[0]));
        });
    }

    /// WHEN a pane from another tab says that its worktree is gone THEN the tab it is in by now stays
    /// in its own.
    #[gpui::test]
    fn a_tab_stays_when_another_worktree_is_gone(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = &folders(&root, ["shop", "fix", "docs"]);
        let [own, fix, docs] = all;
        repository(all, true, cx);
        let (view, cx) = window(shop(own), vec![tab(1, "1", fix, None)], cx);
        let place = Place { from: Some(own.clone()), ..Place::here(own, fix) };
        change(&view, cx, |ws, window, cx| {
            ws.tabs.set_place(0, Some(place));
            ws.starts_in(1, PathBuf::from(docs), false);
            ws.start_back(1, window, cx);
            assert_eq!(ws.tabs.place(0).map(|at| &at.folder), Some(fix));
            ws.starts_in(1, PathBuf::from(fix), false);
            ws.start_back(1, window, cx);
        });
        assert_eq!(stands(&view, cx), (Some(0), None, own.clone()));
    }

    /// `link`, another way to the folder `target`.
    fn link_dir(link: &str, target: &str) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let made = ["/C", "mklink", "/J", link, target];
            let made = std::process::Command::new("cmd").args(made).output().unwrap();
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        }
    }

    /// Whichever way leads into a worktree, it is that worktree: a helper named through a link has
    /// its tab there, and so has a session that says the link. Right after the start, too, when git
    /// has not told of any yet.
    #[gpui::test]
    fn a_link_into_a_worktree_is_that_worktree(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [own] = &folders(&root, ["shop"]);
        real_repository(own, true, cx);
        let (view, cx) = window(shop(own), vec![tab(1, "1", own, None)], cx);
        wait_until_ended(&view, cx);
        let base = trunkr_git::preflight::real(root.path());
        let [fix, link] =
            ["fix", "link"].map(|name| base.join(name).to_string_lossy().into_owned());
        plain(own, &["worktree", "add", "-q", "-b", "fix-login", &fix]);
        link_dir(&link, &fix);
        std::fs::create_dir(Path::new(&fix).join("src")).unwrap();

        let within = Path::new(&link).join("src");
        let heard = runs(&view, &within.to_string_lossy(), cx);
        assert!(heard.contains("in a tab of its own in worktree fix-login"), "{heard}");
        change(&view, cx, |ws, _, _| {
            assert_eq!(ws.spot_of_tab(1), Some((0, 1)));
            let helper = ws.panes_in_tab(1)[0];
            let cwd = ws.panes[&helper].launch.cwd.clone().unwrap();
            assert!(same(&cwd.to_string_lossy(), &format!("{fix}/src")), "{cwd:?}");
        });
        // As right after the start: nothing is known of the project's folder but its path.
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                forget_listings(ws, cx);
                assert_eq!(ws.projects.built[0].git, GitState::Unknown);
            })
        });
        says(&view, (Status::Working, Key::Thinking), &link, true, cx);
        let (spot, from, starts) = stands(&view, cx);
        assert_eq!((spot, from), (Some(1), Some(own.clone())));
        assert!(same(&starts, &fix), "{starts}");
        // `hand_off`'s folder: the worktree as git spells it, never a folder within it.
        let hand_off = |folder: PathBuf, cx: &mut VisualTestContext| {
            let heard = std::rc::Rc::new(std::cell::RefCell::new(None));
            let hears = heard.clone();
            change(&view, cx, |ws, _, cx| {
                ws.once_known(1, &folder, cx, move |ws, folder, _| {
                    *hears.borrow_mut() = Some(ws.hand_off_folder(1, &folder));
                });
            });
            heard.take().expect("an answer")
        };
        let goes = hand_off(PathBuf::from(&link), cx).unwrap();
        assert!(same(&goes.to_string_lossy(), &fix), "{goes:?}");
        assert!(hand_off(within, cx).is_err());
    }

    /// A session that goes into a worktree takes its tab along and brings it back, once in a turn;
    /// a `cd` for one command counts only once the turn is over.
    #[gpui::test]
    fn a_tab_goes_where_the_session_in_it_goes(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [own, fix] = &folders(&root, ["shop", "fix"]);
        repository(&[own.clone(), fix.clone()], true, cx);
        let tabs = vec![tab(1, "1", own, None), tab(2, "2", own, None)];
        let (view, cx) = window(shop(own), tabs, cx);
        wait_until_ended(&view, cx);
        let (ready, works, done) = (
            (Status::Idle, Key::Ready),
            (Status::Working, Key::Thinking),
            (Status::Done, Key::Done),
        );
        let at_home = || (Some(0), None, own.clone());
        let away = || (Some(1), Some(own.clone()), fix.clone());
        says(&view, ready, own, false, cx);
        says(&view, works, own, false, cx);
        says(&view, works, fix, false, cx);
        assert_eq!(stands(&view, cx), at_home(), "a cd in a turn");
        says(&view, works, fix, true, cx);
        assert_eq!(stands(&view, cx), away());
        change(&view, cx, |ws, _, _| {
            assert_eq!((ws.active, ws.chosen_spot()), (1, Some((0, 1))), "still in front");
            let topic = ws.projects.kept.topics.iter().find(|(folder, _)| same(folder, fix));
            assert_eq!(topic.unwrap().1.owner.as_ref().map(|of| of.1.as_str()), Some(SID));
            assert_eq!(ws.pane_folder(1), Some(PathBuf::from(fix)));
        });
        says(&view, works, own, true, cx);
        assert_eq!(stands(&view, cx), away(), "once in a turn");
        says(&view, done, own, false, cx);
        assert_eq!(stands(&view, cx), at_home());
        // Its session is over: back, but not from under a shell that is in the worktree itself.
        says(&view, works, fix, false, cx);
        assert_eq!(stands(&view, cx), away(), "at the start of a turn");
        change(&view, cx, |ws, _, cx| ws.agent_left(1, cx));
        assert_eq!(stands(&view, cx), at_home());
        says(&view, ready, fix, false, cx);
        change(&view, cx, |ws, _, cx| {
            ws.pane_reported_cwd(1, Path::new(fix), cx);
            ws.agent_left(1, cx);
        });
        assert_eq!(stands(&view, cx), (Some(1), None, fix.clone()));
        // The tab's own checkout is the worktree now: work in the project's folder leaves it there.
        says(&view, done, own, false, cx);
        assert_eq!(stands(&view, cx).0, Some(1));
    }

    /// A pane that did not start had no agent that could leave: the tab still knows where it came from.
    #[gpui::test]
    fn a_pane_that_did_not_start_leaves_its_tab_the_way_back(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [own, fix] = &folders(&root, ["shop", "fix"]);
        repository(&[own.clone(), fix.clone()], true, cx);
        let (view, cx) = window(shop(own), vec![tab(1, "1", own, None)], cx);
        wait_until_ended(&view, cx);
        says(&view, (Status::Idle, Key::Ready), own, false, cx);
        says(&view, (Status::Working, Key::Thinking), fix, true, cx);
        let ended = |refusal: Option<&str>, cx: &mut VisualTestContext| {
            change(&view, cx, |ws, _, cx| {
                ws.pane_reported_cwd(1, Path::new(fix), cx);
                ws.panes.get_mut(&1).unwrap().refusal = refusal.map(str::to_owned);
                ws.shell_exited(1, cx);
            });
            stands(&view, cx)
        };
        let away = (Some(1), Some(own.clone()), fix.clone());
        assert_eq!(ended(Some(crate::launch::NOT_HERE), cx), away);
        assert_eq!(ended(None, cx), (Some(1), None, fix.clone()), "a shell that was there");
    }

    /// The tab's worktree is gone, so the tab goes back. Its pane starts there too, but not one that
    /// has yet to run a command: the user agreed to that for the worktree.
    #[gpui::test]
    fn a_command_runs_in_no_other_folder_when_its_worktree_is_gone(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [own, fix] = &folders(&root, ["shop", "fix"]);
        repository(&[own.clone(), fix.clone()], true, cx);
        let (view, cx) = window(shop(own), vec![tab(1, "1", fix, None)], cx);
        wait_until_ended(&view, cx);
        for (command, starts) in [(Some("echo hi"), fix), (None, own)] {
            change(&view, cx, |ws, _, cx| {
                let place = Place { from: Some(own.clone()), ..Place::here(own, fix) };
                ws.tabs.set_place(0, Some(place));
                let pane = ws.panes.get_mut(&1).unwrap();
                pane.refusal = Some(crate::launch::NOT_HERE.into());
                pane.agent.place.runs_once = command.map(str::to_owned);
                ws.projects.built[0].checkouts[1].gone = true;
                ws.leave_gone(cx);
                assert_eq!(ws.panes[&1].launch.cwd.as_deref(), Some(Path::new(starts)));
            });
            assert_eq!(stands(&view, cx), (Some(0), None, starts.clone()));
        }
    }

    /// A tab with somebody else in it, and a saved one, stay where the user has them.
    #[gpui::test]
    fn a_shared_tab_and_a_saved_one_stay(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [own, fix] = &folders(&root, ["shop", "fix"]);
        repository(&[own.clone(), fix.clone()], true, cx);
        let mut shared = tab(1, "1", own, None);
        let leaf = |id: &str| json!({"type": "leaf", "id": id, "cwd": own});
        shared.tree = json!({"type": "split", "id": "split-9", "direction": "row",
            "sizes": [0.5, 0.5], "children": [leaf("pane-1"), leaf("pane-3")]});
        let (view, cx) = window(shop(own), vec![shared], cx);
        wait_until_ended(&view, cx);
        says(&view, (Status::Idle, Key::Ready), fix, false, cx);
        assert_eq!(stands(&view, cx), (Some(0), None, own.clone()));
        // Its worktree takes its name from it all the same.
        change(&view, cx, |ws, window, cx| {
            assert_eq!(ws.projects.kept.topics.len(), 1);
            ws.close_pane(3, window, cx);
        });
        says(&view, (Status::Done, Key::Done), fix, false, cx);
        assert_eq!(stands(&view, cx).0, Some(1), "alone in it");
        change(&view, cx, |ws, _, cx| {
            ws.agent_left(1, cx);
            ws.tabs.set_workspace(0, Some(("shop".to_owned(), own.clone())));
            ws.refresh_projects(cx);
        });
        says(&view, (Status::Done, Key::Done), fix, false, cx);
        assert_eq!(stands(&view, cx), (Some(0), None, own.clone()));
    }

    /// In a worktree named after what its agent does the agent goes by that name in its row too, as
    /// in its header, and another pane there by what it is.
    #[gpui::test]
    fn an_agent_goes_by_one_name_also_in_a_worktree_of_that_name(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [own, fix] = &folders(&root, ["shop", "fix"]);
        repository(&[own.clone(), fix.clone()], true, cx);
        let tabs = [(1, "Tab 1", fix), (2, "Tab 2", fix), (3, "Tab 3", own)];
        let tabs = tabs.map(|(pane, title, folder)| tab(pane, title, folder, None)).to_vec();
        let (view, cx) = window(shop(own), tabs, cx);
        wait_until_ended(&view, cx);
        change(&view, cx, |ws, _, cx| {
            ws.projects.kept.topic_mut(fix, WINDOWS).name = Some("Fix login".into());
            ws.refresh_projects(cx);
            ws.name_pane_by(1, "Fix login", "title", Some(SID));
            ws.name_pane_by(3, "Fix login", "user", None);
            assert_eq!([1, 3].map(|pane| ws.pane_label(pane, cx)), ["Fix login"; 2]);
            assert_eq!(ws.tab_label(0, cx), "Fix login");
            // Nothing else there reads as it does: no number.
            let shell = ws.pane_label(2, cx);
            assert!(shell != "Fix login" && !shell.contains('('), "{shell}");
        });
    }
}
