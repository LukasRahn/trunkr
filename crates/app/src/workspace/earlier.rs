//! "Earlier conversations…": what Claude Code and Codex still have of theirs on this computer, over
//! all accounts, of one project or of all of them ([`list::EarlierList`]). A pick goes on with it in
//! a new tab of the checkout it was in, as a chat or in a terminal as new agents are set to. One that
//! is open here already is gone to: a conversation has one program.
//!
//! A conversation whose folder is gone goes on in its project's own. Claude Code looks for one by the
//! folder it is asked in, so its files are laid there first ([`Move::into_folder`]); the old ones stay.
//! A draft's folder went with nothing in it: that is made again.

pub(super) mod list;

use std::path::{Path, PathBuf};

use gpui::{Action, App, AppContext as _, Context, Entity, Window};
use schemars::JsonSchema;
use serde::Deserialize;
use trunkr_core::agents::{AgentDef, find};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::git_names::worktrees_folder;
use trunkr_core::home::{age, same_path};
use trunkr_core::layout::{PaneId, leaf_id};
use trunkr_core::path_links::is_under;
use trunkr_core::picker::{Entry, Target};
use trunkr_core::projects::{Place, Project, checkout_name, clear_draft, make_again, was_draft};
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_pulse::Agent;
use trunkr_pulse::agent_session::{Say, Thread};
use trunkr_pulse::carry::Move;
use trunkr_pulse::earlier::{Home, Talk};
use trunkr_ui::{MenuItem, flash_refused};

pub(super) use list::EarlierList;
use list::ListEvent;
pub(crate) use list::read_all;

use super::Workspace;
use super::failover::Continue;
use super::projects::NO_FOLDER;
use super::sidebar::menus::item;
use crate::icons;

/// The agents whose conversations can be read here.
pub(super) const READABLE: [Agent; 2] = [Agent::Claude, Agent::Codex];
pub(super) const NAME: &str = "Earlier conversations\u{2026}";

/// The list of earlier conversations: of the project saved entry `project` leads, else of the one the
/// user is in, and of all where that is none.
#[derive(Clone, Default, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct EarlierConversations {
    #[serde(default)]
    pub project: Option<String>,
    /// An empty chat, which goes on with what is picked, where it can.
    #[serde(default)]
    pub pane: Option<PaneId>,
}

/// The list with `text` typed: what was said in any of them.
#[derive(Clone, Default, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct SearchConversations {
    pub text: String,
}

/// The project whose conversations are listed.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Of {
    id: String,
    name: String,
    /// Where they may have been: its checkouts, and where its worktrees go.
    folders: Vec<String>,
}

/// Where a conversation was, as far as the projects tell.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Where {
    /// The project's id and name.
    pub(super) project: Option<(String, String)>,
    /// The checkout, where that is not the project's own folder.
    checkout: Option<String>,
    /// Its folder is gone.
    gone: bool,
    /// Where it goes on; `None`: nowhere.
    folder: Option<String>,
}

/// The project among `projects` whose worktree `folder` was, or lay in: it is gone since.
pub(super) fn made_for<'a>(folder: &str, projects: &'a [Project]) -> Option<&'a Project> {
    projects.iter().find(|project| {
        let here = project.server().is_none() && !project.folder.is_empty();
        let made = worktrees_folder(project.folder.as_ref());
        here && is_under(folder, &made.to_string_lossy())
    })
}

impl Workspace {
    /// Opens the list, or closes it again.
    pub(super) fn open_earlier(
        &mut self,
        action: &EarlierConversations,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((list, _)) = &self.open.earlier {
            let list = list.clone();
            return self.earlier_closed(&list, &ListEvent::Closed(None), None, window, cx);
        }
        // One card over the window at a time: the keys go back where the last one took them from.
        let picker = self.open.picker.take().map(|(card, _)| card.read(cx).focus_before());
        let prompts = self.open.prompts.take().map(|(card, _)| card.read(cx).focus_before());
        if let Some(back) = picker.or(prompts).flatten() {
            window.focus(&back, cx);
        }
        self.leave_pages(window, cx);
        let of_pane = action.pane.and_then(|pane| {
            let place = self.tabs.place(self.tab_index_of_pane(pane)?)?;
            self.project_of_place(place).map(str::to_owned)
        });
        let project = action.project.clone().or(of_pane);
        self.list_earlier(project, action.pane, "", window, cx);
    }

    /// The list on `text`, looked for in all of them.
    pub(super) fn search_conversations(
        &mut self,
        action: &SearchConversations,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open.earlier = None;
        self.list_earlier(None, None, &action.text, window, cx);
    }

    fn list_earlier(
        &mut self,
        project: Option<String>,
        pane: Option<PaneId>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = project.or_else(|| self.chosen_project());
        let of = project.and_then(|id| self.conversations_of(&id));
        let (this, homes) = (cx.weak_entity(), self.conversation_homes());
        let list = cx.new(|cx| EarlierList::new(this, homes, of, text, window, cx));
        let closed = move |ws: &mut Self,
                           list: &Entity<EarlierList>,
                           event: &ListEvent,
                           window: &mut Window,
                           cx: &mut Context<Self>| {
            ws.earlier_closed(list, event, pane, window, cx)
        };
        let events = cx.subscribe_in(&list, window, closed);
        self.open.earlier = Some((list, events));
        cx.notify();
    }

    /// `None`: a project on a server keeps its conversations there.
    fn conversations_of(&self, id: &str) -> Option<Of> {
        let project = self.projects.built.iter().find(|p| p.entries.iter().any(|e| e == id))?;
        if project.server().is_some() || project.folder.is_empty() {
            return None;
        }
        let made_here = worktrees_folder(project.folder.as_ref()).to_string_lossy().into_owned();
        let folders = project.checkouts.iter().map(|c| c.folder.clone());
        Some(Of {
            id: project.id.clone(),
            name: visible_name(&project.name),
            folders: folders.chain([made_here]).collect(),
        })
    }

    /// Every folder on this computer an account of an agent's keeps its conversations in.
    pub(super) fn conversation_homes(&self) -> Vec<Home> {
        let of = |agent: Agent| {
            let own = std::iter::once(None);
            let accounts = self.launcher.accounts(agent.name()).into_iter().map(|(id, _)| Some(id));
            own.chain(accounts).filter_map(move |account| {
                let folder = self.launcher.side(agent, account.as_deref())?.folder;
                Some(Home { agent, account, folder })
            })
        };
        READABLE.into_iter().flat_map(of).collect()
    }

    /// Where a conversation that was in `folder` belongs. `there`: that folder is on the disk.
    pub(super) fn where_is(&self, folder: &str, there: bool) -> Where {
        if let Some(spot) = self.spot_of_folder(folder) {
            let project = &self.projects.built[spot.0];
            let checkout = &project.checkouts[spot.1];
            let name = checkout_name(checkout, spot.1 == 0).filter(|_| spot.1 != 0);
            // Below a checkout that is there, only the folder itself went.
            return Where {
                project: Some((project.id.clone(), visible_name(&project.name))),
                checkout: name.map(|name| visible_name(&name)),
                gone: !there,
                folder: Some(if there { folder.to_owned() } else { project.folder.clone() }),
            };
        }
        let last = folder.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next();
        match made_for(folder, &self.projects.built) {
            Some(project) => Where {
                project: Some((project.id.clone(), visible_name(&project.name))),
                checkout: last.map(visible_name),
                gone: !there,
                folder: Some(if there { folder.to_owned() } else { project.folder.clone() }),
            },
            None => {
                // A draft's folder went with nothing in it: it is made again.
                let there = there || was_draft(folder);
                let folder = there.then(|| folder.to_owned());
                Where { project: None, checkout: None, gone: !there, folder }
            }
        }
    }

    /// The pane that is in conversation `thread`, or in which it waits.
    pub(super) fn pane_in_talk(&self, thread: &Thread) -> Option<PaneId> {
        let holds = |running: bool| {
            let mut panes = self.panes.iter();
            panes.find_map(|(id, p)| {
                let has = if running { &p.agent.remembered } else { &p.agent.waits };
                (p.launch.ssh.is_none() && has.as_ref() == Some(thread)).then_some(*id)
            })
        };
        holds(true).or_else(|| holds(false))
    }

    /// The list is done; with a pick that one goes on.
    fn earlier_closed(
        &mut self,
        list: &Entity<EarlierList>,
        event: &ListEvent,
        pane: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ListEvent::Closed(pick) = event;
        let (list, root) = (list.clone(), self.focus.clone());
        let back = move |window: &Window, cx: &App| {
            let list = list.read(cx);
            list.has_focus(window, cx).then(|| list.focus_before().unwrap_or(root))
        };
        self.open.earlier = None;
        self.card_closed(back, None, window, cx);
        if let Some((talk, at)) = pick {
            self.goes_on_with(talk, at, pane, None, window, cx);
        }
    }

    /// Conversation `talk` was picked elsewhere than in the list. `there`: its folder is on the disk.
    pub(super) fn picked_talk(
        &mut self,
        talk: &Talk,
        there: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self.where_is(&talk.folder, there);
        self.goes_on_with(talk, &at, None, None, window, cx);
    }

    /// Conversation `talk`, which was `at` that place, goes on: in `pane`, if that is an empty chat of
    /// the same agent's in the same folder, else in a new tab; beside `page`, a page from it, where that
    /// leaves room.
    pub(super) fn goes_on_with(
        &mut self,
        talk: &Talk,
        at: &Where,
        pane: Option<PaneId>,
        page: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let thread = &talk.log.thread;
        if let Some(pane) = self.pane_in_talk(thread) {
            return self.go_to_talk(pane, window, cx);
        }
        let Some(def) = find(thread.agent.name()) else { return };
        if !crate::agents::found(cx).iter().any(|(here, _)| here.id == def.id) {
            // It may have been installed since the last look.
            crate::agents::look_if_old(cx);
            return flash_refused(window, cx, format!("{} is not installed", def.name));
        }
        let Some(folder) = at.folder.clone() else {
            return flash_refused(window, cx, "Its folder is gone");
        };
        let place = self.spot_of_folder(&folder).and_then(|spot| self.place_at(spot));
        if place.as_ref().is_some_and(|place| !self.can_start_in(place, window, cx)) {
            return;
        }
        let account = talk.log.account.clone();
        let Some(side) = self.launcher.side(thread.agent, account.as_deref()) else { return };
        let (go, thread) = (Move::into_folder(thread, side, folder.as_ref()), thread.clone());
        let draft = (at.project.is_none() && was_draft(&folder)).then(|| PathBuf::from(&folder));
        // Whether its folder was made again for it.
        let ready = cx.background_spawn(async move {
            let made = match &draft {
                Some(folder) => make_again(folder).map_err(|e| {
                    log::warn!("the draft {} did not come back: {e}", folder.display());
                    NO_FOLDER.to_owned()
                })?,
                None => false,
            };
            go.copy().map(|()| made).map_err(|why| {
                if let Some(folder) = draft.filter(|_| made) {
                    clear_draft(&folder);
                }
                why.to_string()
            })
        });
        let main = self.main_window;
        cx.spawn(async move |this, cx| {
            let ready = ready.await;
            let _ = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| match ready {
                    // Another click was faster.
                    Ok(_) if ws.pane_in_talk(&thread).is_some() => {}
                    Ok(made) => {
                        if made {
                            ws.draft_made_again(&folder);
                        }
                        let folder = PathBuf::from(folder);
                        let pane = pane.filter(|&pane| ws.is_empty_chat(pane, def, &folder, cx));
                        ws.closes_no_more(&thread);
                        let on = Continue::picked(thread, folder.clone());
                        if let Some(pane) = pane {
                            return ws.goes_on_here(pane, account, on, window, cx);
                        }
                        let launch = ws.launcher.agent_launch(def, account.as_deref(), &folder);
                        ws.open_tab_on(launch, place, on, page, window, cx);
                    }
                    Err(why) => flash_refused(window, cx, why),
                })
            });
        })
        .detach();
    }

    /// Undo of a closed tab does not start a second program on `thread`.
    fn closes_no_more(&mut self, thread: &Thread) {
        for kept in self.closed_kept.values_mut().flat_map(|panes| panes.values_mut()) {
            kept.talk.take_if(|talk| talk == thread);
        }
    }

    /// Pane `pane` has the conversation that was picked. One in which it only waits starts its agent
    /// again, unless something else runs there by now.
    pub(super) fn go_to_talk(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.show_pane_of(&leaf_id(pane), window, cx);
        let Some(p) = self.panes.get(&pane).filter(|p| p.agent.remembered.is_none()) else {
            return;
        };
        let account = p.launch.account.clone();
        if self.ends_in(&[pane], cx).said().is_none() {
            self.move_pane(pane, account, Say::Nothing, window, cx);
        }
    }

    /// Whether pane `pane` is a chat of `def`'s in `folder` in which nobody said anything yet.
    fn is_empty_chat(&self, pane: PaneId, def: &AgentDef, folder: &Path, cx: &App) -> bool {
        let Some((p, chat)) = self.panes.get(&pane).zip(self.chat_in(pane, cx)) else {
            return false;
        };
        let same = same_path(&p.cwd.to_string_lossy(), &folder.to_string_lossy(), cfg!(windows));
        let chat = chat.read(cx);
        same && !self.moving(pane)
            && chat.agent().id == def.id
            && chat.chat().thread.entries().is_empty()
    }

    /// The empty chat in pane `pane` goes on under `account` with the conversation of `on`.
    fn goes_on_here(
        &mut self,
        pane: PaneId,
        account: Option<String>,
        on: Continue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(launch) = self.panes.get(&pane).map(|p| p.launch.clone()) else { return };
        self.edit_leaf(pane, |tabs| tabs.set_account(pane, account.as_deref()));
        let launch = PaneLaunch { account, ..launch };
        if let Some(chat) = self.chat_in(pane, cx) {
            chat.update(cx, |chat, _| chat.forgets_first());
        }
        self.start_pane_on(pane, launch, Some(on), None, window, cx);
        self.activate_unless_detached(pane, window, cx);
        cx.notify();
    }

    /// A new tab in `place`, or a pane beside `page`, whose agent goes on with the conversation of `on`.
    fn open_tab_on(
        &mut self,
        launch: PaneLaunch,
        place: Option<Place>,
        on: Continue,
        page: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.tabs.next_pane_id();
        if !page.is_some_and(|page| self.opens_beside_page(page, id, &launch)) {
            let index = self.tabs.add_tab(id, &launch);
            self.tabs.set_place(index, place);
        }
        self.refresh_projects(cx);
        self.start_pane_on(id, launch, Some(on), None, window, cx);
        self.mend_active();
        self.activate_in_main(id, window, cx);
    }

    /// The saved entry that leads the project `place` is in.
    pub(super) fn project_of_place(&self, place: &Place) -> Option<&str> {
        Some(&self.projects.built.get(self.spot_of_place(place)?.0)?.id)
    }

    /// The menu's row that opens the list of the project saved entry `project` leads (`None`: of all).
    /// Not for one on a server, which keeps its conversations there.
    pub(super) fn earlier_item(
        &self,
        project: Option<&str>,
        cx: &Context<Self>,
    ) -> Option<MenuItem> {
        if project.is_some_and(|id| self.conversations_of(id).is_none()) {
            return None;
        }
        let open = EarlierConversations { project: project.map(str::to_owned), pane: None };
        let act = Box::new(move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.open_earlier(&open, window, cx)
        });
        Some(item(NAME, act, cx).icon(icons::CHAT))
    }
}

/// Conversation `talk` in Ctrl+K; `None` for one that is open, which is there as its pane, and one
/// that cannot go on. `there`: its folder is on the disk.
pub(crate) fn talk_entry(talk: &Talk, there: bool, ws: &Workspace) -> Option<Entry> {
    let thread = &talk.log.thread;
    let at = ws.where_is(&talk.folder, there);
    if at.folder.is_none() || ws.pane_in_talk(thread).is_some() {
        return None;
    }
    let agent = thread.agent.name().to_owned();
    let names = list::names(talk, &at, true, ws);
    let when = age(talk.at, epoch_now_ms());
    let detail = [Some(names).filter(|names| !names.is_empty()), when];
    let name = find(&agent).map_or("", |def| def.name);
    Some(Entry {
        key: format!("talk:{agent}:{}", thread.id),
        label: talk.title.clone(),
        detail: detail.into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} "),
        target: Target::Talk { beside: format!("{} {name}", talk.asked), agent },
    })
}

#[cfg(test)]
pub(super) mod tests;
