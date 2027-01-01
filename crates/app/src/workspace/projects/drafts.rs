//! "Just start": an agent or a terminal opens at once, without a project, in a folder of its own, a
//! draft ([`trunkr_core::projects::Draft`]). Its tab is one of "Other tabs". Closed with nothing in
//! the folder, that goes without a word; with something in it, it stays, and is listed to be gone on
//! with. What it became is looked at with each round of git, until "Make it a project" was offered.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Local;
use gpui::{Action, App, AppContext as _, Context, Window};
use schemars::JsonSchema;
use serde::Deserialize;
use trunkr_core::agents::{AgentDef, find};
use trunkr_core::home::{inside, same_path};
use trunkr_core::layout::PaneId;
use trunkr_core::projects::{Draft, Left, clear_draft, drafts_folders, is_something, make_draft};
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_pulse::Agent;
use trunkr_pulse::agent_session::Thread;
use trunkr_pulse::carry::{self, Side};
use trunkr_ui::flash_refused;

use super::{WINDOWS, home};
use crate::agents::{default_agent, found, look_if_old, to_start};
use crate::config::AppConfig;
use crate::workspace::{Message, Workspace};

/// "Just start": the agent `id` (`trunkr_core::agents`; the default one without) in a new folder of
/// its own, or a terminal. Under `account` (`""`: the agent's own login), else the one its new panes
/// get.
#[derive(Clone, Default, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct JustStart {
    #[serde(default)]
    pub terminal: bool,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub account: Option<String>,
}

impl JustStart {
    pub(crate) fn terminal() -> JustStart {
        JustStart { terminal: true, ..JustStart::default() }
    }
}

/// How long the folder of a closed draft is tried to be taken away: its shell ends first, and one
/// that still runs in it holds it on Windows.
const TRIES: [u64; 7] = [0, 300, 700, 1500, 3000, 5000, 8000];
/// How long a start waits for the first look at which agents there are.
const AGENTS: Duration = Duration::from_secs(3);
pub(in crate::workspace) const NO_FOLDER: &str = "No folder could be made for it";
const GONE: &str = "Its folder is gone";

/// What this run knows of the drafts.
#[derive(Default)]
pub(in crate::workspace) struct Drafting {
    /// A folder is being made: a second press would start a second one.
    making: bool,
    /// The folders that were a draft's in this run. A closed tab may come back to its own, so no
    /// other draft gets it.
    were: Vec<String>,
    /// The ones no pane is in and that have something in them.
    resting: Vec<String>,
    /// The ones whose folder is being taken away.
    clearing: HashSet<String>,
    /// The ones worth a project.
    ripe: HashSet<String>,
    looking: bool,
}

impl Workspace {
    /// "Just start": the folder is made off the UI's thread, then the tab opens in it.
    pub(in crate::workspace) fn just_start(
        &mut self,
        action: &JustStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = action.id.as_deref().filter(|_| !action.terminal)
            && !found(cx).iter().any(|(def, _)| def.id == id)
        {
            look_if_old(cx);
            let name = find(id).map_or(id, |def| def.name);
            return flash_refused(window, cx, format!("{name} is not installed"));
        }
        if std::mem::replace(&mut self.projects.drafting.making, true) {
            return;
        }
        let config = cx.try_global::<AppConfig>().map(|c| c.0.config.clone());
        let config = config.unwrap_or_default();
        let (built, home) = (self.projects.built.clone(), home());
        let were = self.projects.drafting.were.clone();
        let day = Local::now().format("%Y-%m-%d").to_string();
        let making = cx.background_spawn(async move {
            let parents = drafts_folders(&config, &built, &home, WINDOWS);
            parents.iter().find_map(|parent| match make_draft(parent, &day, &were) {
                Ok(folder) => Some(folder.to_string_lossy().into_owned()),
                Err(e) => {
                    log::warn!("no draft in {}: {e}", parent.display());
                    None
                }
            })
        });
        let action = action.clone();
        cx.spawn_in(window, async move |this, cx| {
            let made = making.await;
            // Right after the app's start it is not known yet which agents there are.
            let mut waited = Duration::ZERO;
            let unknown = |cx: &mut gpui::AsyncWindowContext| {
                cx.update(|_, cx| !action.terminal && to_start(cx).is_none()).unwrap_or(false)
            };
            while made.is_some() && waited < AGENTS && unknown(cx) {
                let step = Duration::from_millis(50);
                cx.background_executor().timer(step).await;
                waited += step;
            }
            // The folder is new, empty and the user's own: Claude Code need not ask whether it may work
            // there.
            let side = this.update(cx, |ws, cx| ws.claude_of(&action, cx)).ok().flatten();
            if let Some((side, folder)) = side.zip(made.clone()) {
                let note = move || carry::trust_for_claude(&side.claude_config, &folder);
                if let Err(e) = cx.background_spawn(async move { note() }).await {
                    log::warn!("a draft's trust was not noted: {e}");
                }
            }
            let folder = made.clone();
            let opened = this.update_in(cx, |ws, window, cx| {
                ws.projects.drafting.making = false;
                match folder {
                    _ if ws.quit.under_way => false,
                    None => {
                        flash_refused(window, cx, NO_FOLDER);
                        true
                    }
                    Some(folder) => {
                        ws.open_draft(folder, &action, window, cx);
                        true
                    }
                }
            });
            // The window went meanwhile: nothing would ever know of the folder.
            if let (Some(folder), false) = (made, opened.unwrap_or(false)) {
                clear_draft(Path::new(&folder));
            }
        })
        .detach();
    }

    fn open_draft(
        &mut self,
        folder: String,
        action: &JustStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let def = agent_to_start(action, cx);
        let account = def.and_then(|def| self.account_to_start(def, action.account.as_deref()));
        self.trusted.insert(PathBuf::from(&folder));
        self.start_in_draft(folder, def, account, None, window, cx);
    }

    /// Where Claude Code keeps its things under the account it starts with, if it is what starts.
    fn claude_of(&self, action: &JustStart, cx: &App) -> Option<Side> {
        let def = agent_to_start(action, cx).filter(|def| def.id == Agent::Claude.name())?;
        let account = self.account_to_start(def, action.account.as_deref());
        self.launcher.side(Agent::Claude, account.as_deref())
    }

    /// A tab of no project in the draft on `folder`, with the agent `def` or a terminal; `talk`: the
    /// conversation it goes on with.
    fn start_in_draft(
        &mut self,
        folder: String,
        def: Option<&'static AgentDef>,
        account: Option<String>,
        talk: Option<Thread>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.projects.kept.drafts.begin(&folder, WINDOWS);
        self.projects.keeps = true;
        self.projects.drafting.woke(&folder);
        let launch = match def {
            Some(def) => self.launcher.agent_launch(def, account.as_deref(), Path::new(&folder)),
            None => self.terminal_on(&folder),
        };
        let id = self.tabs.next_pane_id();
        self.tabs.add_tab(id, &launch);
        self.refresh_projects(cx);
        self.start_pane_on(id, launch, None, talk, window, cx);
        self.activate_in_main(id, window, cx);
    }

    /// A terminal in `folder`, with the picks of a fresh one.
    fn terminal_on(&self, folder: &str) -> PaneLaunch {
        PaneLaunch { cwd: Some(PathBuf::from(folder)), ..self.launcher.fresh() }
    }

    /// The draft the tab in front is in: a new tab opens there too.
    pub(in crate::workspace) fn draft_in_front(&self) -> Option<&Draft> {
        self.in_other_tabs().then(|| self.draft_of_tab(self.tabs.active_index()))?
    }

    /// A terminal beside the draft in front, in its folder; whether there is one.
    pub(in crate::workspace) fn new_tab_in_draft(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(folder) = self.draft_in_front().map(|draft| draft.folder.clone()) else {
            return false;
        };
        let launch = self.terminal_on(&folder);
        self.open_tab_at(launch, None, window, cx);
        true
    }

    /// The draft tab `index` is in, while it is of no project.
    pub(in crate::workspace) fn draft_of_tab(&self, index: usize) -> Option<&Draft> {
        if self.projects.kept.drafts.is_empty() || self.spot_of_tab(index).is_some() {
            return None;
        }
        self.projects.kept.drafts.of(&self.tab_folder(index)?, WINDOWS)
    }

    /// The drafts with something in them that no pane is in, the one used last first.
    pub(in crate::workspace) fn resting_drafts(&self) -> Vec<&Draft> {
        let resting = &self.projects.drafting.resting;
        let rests = |draft: &&Draft| resting.contains(&draft.folder);
        self.projects.kept.drafts.iter().filter(rests).collect()
    }

    /// "Go on with…": the draft on `folder` as it was closed, its agent in the conversation it had.
    pub(in crate::workspace) fn go_on_with(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go_on_in(folder, false, window, cx);
    }

    /// The same, and the name of the project it becomes is asked for.
    pub(in crate::workspace) fn draft_to_project(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go_on_in(folder, true, window, cx);
    }

    fn go_on_in(&mut self, folder: &str, make: bool, window: &mut Window, cx: &mut Context<Self>) {
        let there = |index: &usize| {
            self.draft_of_tab(*index).is_some_and(|d| same_path(&d.folder, folder, WINDOWS))
        };
        if let Some(index) = (0..self.tabs.count()).find(there) {
            self.tabs.select(index);
            return self.activate_in_tab(window, cx);
        }
        let folder = folder.to_owned();
        let at = folder.clone();
        let look = move |_: &trunkr_git::service::Git| Path::new(&at).is_dir();
        self.in_background(window, cx, look, move |ws, there, window, cx| {
            let Some(draft) = ws.projects.kept.drafts.of(&folder, WINDOWS).cloned() else { return };
            if ws.draft_in_use(&draft.folder) {
                return;
            }
            if !there {
                ws.forget_draft(&draft.folder, cx);
                return flash_refused(window, cx, GONE);
            }
            let def = draft
                .agent
                .as_deref()
                .and_then(|id| found(cx).iter().map(|(def, _)| *def).find(|def| def.id == id));
            let account = def.and_then(|def| {
                let had = draft.account.as_deref().filter(|id| ws.has_account(def, id));
                ws.account_to_start(def, had)
            });
            let talk = draft.conversation().filter(|_| def.is_some());
            let talk = talk.and_then(|(agent, id)| Thread::recorded(&agent, &id));
            ws.start_in_draft(draft.folder, def, account, talk, window, cx);
            if make {
                ws.ask_to_make(ws.active, window, cx);
            }
        });
    }

    /// Whether an agent `def` can still be started under account `id` (`""`: its own login).
    fn has_account(&self, def: &AgentDef, id: &str) -> bool {
        id.is_empty() || self.accounts_to_start(def).iter().any(|(own, _)| own == id)
    }

    /// "Remove from list": the draft on `folder` is listed no more, and its files stay where they
    /// are.
    pub(in crate::workspace) fn take_draft_off(&mut self, folder: &str, cx: &mut Context<Self>) {
        let Some(draft) = self.projects.kept.drafts.of(folder, WINDOWS).cloned() else { return };
        self.forget_draft(&draft.folder, cx);
        let name = visible_name(&draft.name());
        let undo = Message::news(name, "Removed from the list").sign(crate::icons::TRASH).action(
            "Undo",
            move |ws, _, cx| {
                ws.projects.kept.drafts.put_back(&draft, WINDOWS);
                ws.projects.keeps = true;
                ws.tend_drafts(cx);
            },
        );
        self.say(undo, cx);
    }

    fn forget_draft(&mut self, folder: &str, cx: &mut Context<Self>) {
        self.projects.kept.drafts.forget(folder, WINDOWS);
        self.projects.keeps = true;
        self.projects.drafting.woke(folder);
        cx.notify();
    }

    /// Whether a pane started in `folder` or works there.
    fn draft_in_use(&self, folder: &str) -> bool {
        let is_in = |at: &Path| inside(&at.to_string_lossy(), folder, WINDOWS);
        let here = self.panes.values().filter(|p| p.launch.ssh.is_none());
        here.into_iter().any(|p| is_in(&p.cwd) || is_in(p.git.works_in(&p.cwd)))
    }

    /// Pane `id` goes: what was worked on in its draft is written down, to go on with it.
    pub(in crate::workspace) fn note_draft(&mut self, id: PaneId, cx: &App) {
        if self.projects.kept.drafts.is_empty() || self.quit.under_way {
            return;
        }
        let Some(p) = self.panes.get(&id).filter(|p| p.launch.ssh.is_none()) else { return };
        let folder = p.cwd.to_string_lossy();
        let Some(folder) = self.projects.kept.drafts.of(&folder, WINDOWS).map(|d| d.folder.clone())
        else {
            return;
        };
        let talk = p.agent.remembered.clone().or_else(|| p.agent.waits.clone());
        let agent = talk.as_ref().map(|talk| talk.agent.name());
        let agent = agent.or_else(|| self.agent_of(id, cx).map(|def| def.id)).map(str::to_owned);
        let account = p.launch.account.clone().unwrap_or_default();
        let topic = self.topic_of_pane(id);
        let changed = self.projects.kept.drafts.change(&folder, WINDOWS, |draft| {
            if agent.is_some() {
                (draft.agent, draft.account) = (agent, Some(account));
                draft.talk = talk.map(|talk| talk.id);
            }
            draft.topic = topic.or(draft.topic.take());
        });
        self.projects.keeps |= changed;
    }

    /// What pane `id` is about, by the user, its agent, or the title of the conversation in it.
    pub(super) fn topic_of_pane(&self, id: PaneId) -> Option<String> {
        self.somebodys_name(id).map(str::to_owned)
    }

    /// The folders of the drafts no pane is in any more go, if nothing is in them: after a pane
    /// closed, and at the start.
    pub(in crate::workspace) fn tend_drafts(&mut self, cx: &mut Context<Self>) {
        if self.projects.kept.drafts.is_empty() || self.quit.under_way {
            return;
        }
        let drafting = &self.projects.drafting;
        let known = |folder: &String| {
            drafting.resting.contains(folder) || drafting.clearing.contains(folder)
        };
        let drafts = self.projects.kept.drafts.iter().map(|draft| draft.folder.clone());
        let left: Vec<String> =
            drafts.filter(|folder| !known(folder) && !self.draft_in_use(folder)).collect();
        for folder in left {
            self.clear(folder, cx);
        }
    }

    fn clear(&mut self, folder: String, cx: &mut Context<Self>) {
        let drafting = &mut self.projects.drafting;
        drafting.clearing.insert(folder.clone());
        drafting.were(&folder);
        cx.spawn(async move |this, cx| {
            let mut left = Left::Held;
            for wait in TRIES {
                cx.background_executor().timer(Duration::from_millis(wait)).await;
                // Gone on with meanwhile, or brought back.
                let over = this.update(cx, |ws, _| {
                    ws.quit.under_way
                        || ws.draft_in_use(&folder)
                        || !ws.projects.drafting.clearing.contains(&folder)
                });
                if over.unwrap_or(true) {
                    break;
                }
                let at = PathBuf::from(&folder);
                left = cx.background_spawn(async move { clear_draft(&at) }).await;
                if left != Left::Held {
                    break;
                }
            }
            let _ = this.update(cx, |ws, cx| ws.cleared(&folder, left, cx));
        })
        .detach();
    }

    fn cleared(&mut self, folder: &str, left: Left, cx: &mut Context<Self>) {
        if !self.projects.drafting.clearing.remove(folder) || self.draft_in_use(folder) {
            return;
        }
        match left {
            Left::Gone => self.forget_draft(folder, cx),
            Left::Stays => {
                self.projects.drafting.resting.push(folder.to_owned());
                cx.notify();
            }
            // The next start tries again.
            Left::Held => {}
        }
    }

    /// A closed tab comes back: the folder of its draft, gone meanwhile, is made again for it.
    pub(in crate::workspace) fn bring_draft_back(&mut self, panes: &[PaneId]) {
        let folders = panes.iter().filter_map(|&id| PaneLaunch::of_leaf(self.leaf(id)?).cwd);
        let folders: Vec<String> = folders.map(|cwd| cwd.to_string_lossy().into_owned()).collect();
        for folder in folders {
            let drafting = &mut self.projects.drafting;
            let was = drafting.were.iter().find(|was| inside(&folder, was, WINDOWS)).cloned();
            let Some(was) = was else { continue };
            // It became a project meanwhile.
            if self.spot_of_folder(&was).is_some() {
                continue;
            }
            self.projects.drafting.woke(&was);
            if self.projects.kept.drafts.of(&was, WINDOWS).is_none() {
                if let Err(e) = std::fs::create_dir(&was)
                    && e.kind() != std::io::ErrorKind::AlreadyExists
                {
                    log::warn!("the draft {was} did not come back: {e}");
                    continue;
                }
                self.projects.kept.drafts.begin(&was, WINDOWS);
                self.projects.keeps = true;
            }
        }
    }

    /// The folder of a draft that went with nothing in it was made again, as a conversation that was
    /// in it goes on: it is a draft as before, new, empty and the user's own.
    pub(in crate::workspace) fn draft_made_again(&mut self, folder: &str) {
        self.trusted.insert(PathBuf::from(folder));
        self.projects.kept.drafts.begin(folder, WINDOWS);
        self.projects.keeps = true;
        self.projects.drafting.woke(folder);
    }

    /// Looks, with git's rounds, at what the drafts in use have become, until that is offered as a
    /// project.
    pub(in crate::workspace) fn look_at_drafts(&mut self, cx: &mut Context<Self>) {
        let drafting = &self.projects.drafting;
        if drafting.looking || self.projects.kept.drafts.is_empty() || self.quit.under_way {
            return;
        }
        let open = |draft: &&Draft| {
            !draft.declined
                && !drafting.ripe.contains(&draft.folder)
                && !drafting.resting.contains(&draft.folder)
                && !drafting.clearing.contains(&draft.folder)
                && self.draft_in_use(&draft.folder)
        };
        let drafts = self.projects.kept.drafts.iter().filter(open);
        let mut look: Vec<String> = drafts.map(|draft| draft.folder.clone()).collect();
        if look.is_empty() {
            return;
        }
        self.projects.drafting.looking = true;
        let look = cx.background_spawn(async move {
            look.retain(|folder| is_something(Path::new(folder)));
            look
        });
        cx.spawn(async move |this, cx| {
            let ripe = look.await;
            let _ = this.update(cx, |ws, cx| {
                ws.projects.drafting.looking = false;
                if !ripe.is_empty() {
                    ws.projects.drafting.ripe.extend(ripe);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Whether the draft of tab `index` offers to become a project: under the first of its tabs, while
    /// no agent's card asks the same.
    pub(in crate::workspace) fn offers_project(&self, index: usize) -> bool {
        let ripe = &self.projects.drafting.ripe;
        let draft = (!ripe.is_empty()).then_some(index).and_then(|at| self.draft_of_tab(at));
        let Some(draft) = draft.filter(|d| !d.declined && ripe.contains(&d.folder)) else {
            return false;
        };
        let mut its = (0..self.tabs.count()).filter(|&at| self.draft_of_tab(at) == Some(draft));
        its.next() == Some(index)
            && !its
                .chain([index])
                .any(|at| self.tabs.tab_key(at).is_some_and(|tab| self.asks_to_make(tab)))
    }

    /// The user closed that offer: it does not come again.
    pub(in crate::workspace) fn decline_project(&mut self, folder: &str, cx: &mut Context<Self>) {
        self.projects.kept.drafts.change(folder, WINDOWS, |draft| draft.declined = true);
        self.projects.keeps = true;
        self.projects.drafting.ripe.remove(folder);
        cx.notify();
    }
}

/// The agent that `action` starts; `None`: a terminal, which is something to start with too where no
/// agent is there.
fn agent_to_start(action: &JustStart, cx: &App) -> Option<&'static AgentDef> {
    match action.id.as_deref() {
        _ if action.terminal => None,
        Some(id) => found(cx).iter().map(|(def, _)| *def).find(|def| def.id == id),
        None => default_agent(cx),
    }
}

/// What "Just start" starts, by name.
pub(in crate::workspace) fn what_starts(cx: &App) -> &'static str {
    match to_start(cx) {
        // The first look for them still runs.
        None => "An agent",
        Some(all) => all.first().map_or("A terminal", |def| def.name),
    }
}

impl Drafting {
    /// The draft on `folder` is in use (again), or none any more.
    fn woke(&mut self, folder: &str) {
        self.were(folder);
        self.resting.retain(|at| at != folder);
        self.clearing.remove(folder);
        self.ripe.remove(folder);
    }

    fn were(&mut self, folder: &str) {
        if !self.were.iter().any(|was| was == folder) {
            self.were.push(folder.to_owned());
        }
    }
}

#[cfg(test)]
mod tests;
