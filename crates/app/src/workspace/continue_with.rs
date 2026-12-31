//! "Continue with…": what the agent of a pane does goes on with another one, in a new pane beside
//! it: any agent that is installed here, under any of its accounts, or the same one with a fresh
//! mind. The old pane stays as it is.
//!
//! The new agent has to hear how far the old one came. Claude Code at its prompt writes a summary
//! for it first ([`super::handoff`]). Everywhere else, and where no summary came, it reads the end
//! of the conversation: out of the chat, out of the record Claude Code or Codex keeps of it, or off
//! the terminal. That goes to it as something to read and not to obey, and it waits for the user.
//!
//! It opens as a chat where the conversation is one or new agents open so, in the permission mode
//! the settings name for it.

use std::path::PathBuf;

use gpui::{App, AppContext as _, ClipboardItem, Context, Window};
use trunkr_chat::offer::Choice;
use trunkr_chat::{history, trail};
use trunkr_core::agents::{AgentDef, find};
use trunkr_core::layout::{self, PaneId};
use trunkr_core::own_login::OWN_LOGIN;
use trunkr_core::shell::PaneLaunch;
use trunkr_pulse::agent_session::Thread;
use trunkr_pulse::handoff::{END_FILE, pane_name, take_over_line, with_first_words};
use trunkr_pulse::send::{Route, agent_line};
use trunkr_pulse::{Agent, codex, context};
use trunkr_ui::{MenuItem, flash_refused};

use super::agent_place::Opened;
use super::chat_ways::CONTINUE;
use super::{Message, Workspace};
use crate::icons::{self, agent_lead};

/// Rows of a terminal that another agent reads.
const ROWS_OUT: usize = 400;
pub(super) const NOT_IN_TAB: &str = "the pane is not in a tab";
pub(super) const NO_TALK: &str = "the conversation is gone";

/// Who goes on.
#[derive(Clone)]
pub(super) struct Goes {
    pub(super) def: &'static AgentDef,
    /// `None`: its own login.
    pub(super) account: Option<String>,
    /// The model it takes in a chat.
    pub(super) choice: Option<Choice>,
    /// It opens as a chat if it can, whatever new agents do: the conversation is one.
    pub(super) chat: bool,
}

/// What the new agent hears first.
pub(super) struct Told {
    /// One line, for an agent in a terminal: it names the file with the rest. `None`: there is none.
    pub(super) line: Option<String>,
    /// All of it, for a chat.
    pub(super) text: String,
}

impl Workspace {
    /// "Continue with…" in the menu of pane `pane`, which has an agent on this computer and is in a
    /// tab: out in its own window it has nothing to open beside it.
    pub(super) fn continue_item(&self, pane: PaneId, cx: &mut Context<Self>) -> Option<MenuItem> {
        self.tabs.tab_of(pane)?;
        self.can_continue(pane, cx).then_some(())?;
        let rows = move |ws: &Self, cx: &mut Context<Self>| ws.continue_rows(pane, cx);
        let item = self.plans_submenu(CONTINUE, self.with_accounts(cx), rows, cx);
        Some(item.icon(icons::HAND_OVER))
    }

    /// The agents here that have accounts to pick.
    fn with_accounts(&self, cx: &mut Context<Self>) -> Vec<Agent> {
        let agents = self.agents_here(cx).unwrap_or_default();
        let several = agents.iter().filter(|def| !self.accounts_to_start(def).is_empty());
        several.filter_map(|def| Agent::from_name(def.id)).collect()
    }

    /// "Continue with…" of Ctrl+K: who can go on, off the header of the pane with the keyboard.
    pub(super) fn pick_who_goes_on(
        &mut self,
        _: &super::ContinueWith,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active;
        if self.panes_in_front()
            && self.can_continue(pane, cx)
            && self.list_off_header(window, cx, |ws, _, cx| ws.continue_rows(pane, cx))
        {
            let agents = self.with_accounts(cx);
            let rows = move |ws: &Self, cx: &mut Context<Self>| ws.continue_rows(pane, cx);
            self.show_with_plans(agents, rows, trunkr_ui::refill_menu(window, cx), window, cx);
        }
    }

    /// "Switch account…" of Ctrl+K, there too.
    pub(super) fn pick_account(
        &mut self,
        _: &super::SwitchAccount,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active;
        if self.panes_in_front()
            && self.can_switch(pane, cx)
            && self.list_off_header(window, cx, |ws, _, cx| ws.account_list(pane, cx))
        {
            self.show_accounts(pane, trunkr_ui::refill_menu(window, cx), window, cx);
        }
    }

    /// Whether the agent of pane `pane` has other accounts here.
    pub(super) fn can_switch(&self, pane: PaneId, cx: &App) -> bool {
        self.agent_of(pane, cx).is_some() && self.account_value(pane, cx).is_some()
    }

    /// Whether the agent of pane `pane` did something here that another one can go on with.
    pub(super) fn can_continue(&self, pane: PaneId, cx: &App) -> bool {
        let here = self.panes.get(&pane).is_some_and(|p| p.launch.ssh.is_none());
        here && !self.in_wsl(pane, cx) && self.agent_of(pane, cx).is_some()
    }

    /// Everybody who can go on: the pane's own agent under its own account, then under the others,
    /// then the other agents.
    pub(super) fn continue_rows(&self, pane: PaneId, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let mut agents = match self.agents_here(cx) {
            Ok(agents) => agents,
            Err(none) => return none,
        };
        let (own, account) = match self.agent_of(pane, cx).zip(self.panes.get(&pane)) {
            Some((def, p)) => (def.id, self.running_account(p, def.id).unwrap_or_default()),
            None => ("", ""),
        };
        agents.sort_by_key(|def| def.id != own);
        let this = cx.weak_entity();
        let mut rows = Vec::new();
        for def in agents {
            let mut accounts = self.accounts_to_start(def);
            let one = accounts.is_empty();
            if one {
                accounts.push(Default::default());
            }
            if def.id == own {
                accounts.sort_by_key(|(id, _)| id != account);
            }
            for (id, name) in accounts {
                let id = Some(id).filter(|id| !id.is_empty());
                let says = (!one).then_some(name.as_str());
                let goes = Goes { def, account: id.clone(), choice: None, chat: false };
                let this = this.clone();
                let act = move |window: &mut Window, cx: &mut App| {
                    let goes = goes.clone();
                    let _ = this.update(cx, |ws, cx| ws.continue_with(pane, goes, window, cx));
                };
                let row = MenuItem::item(def.name, act).lead(agent_lead(def.id));
                // A name too long for the menu is whole in the tip.
                let row = if one || name == OWN_LOGIN { row } else { row.tip(name.clone()) };
                rows.push(super::sidebar::menus::with_room(row, def, id.as_deref(), says, cx));
            }
        }
        let how = match self.writes_summary(pane, cx) {
            true => "The agent writes a summary first",
            false => "It reads the end of this conversation",
        };
        rows.extend([MenuItem::Separator, MenuItem::Note(how.into())]);
        rows
    }

    /// Whether the agent of pane `pane` writes a summary when it is asked: Claude Code in a
    /// terminal, at work or at a prompt with none of the user's own words in it, that has not used
    /// up its plan.
    fn writes_summary(&self, pane: PaneId, cx: &App) -> bool {
        let Some(p) = self.panes.get(&pane) else { return false };
        let route = self.send_route(pane, cx).filter(|_| crate::pulse::enabled(cx));
        let draft = || route == Some(Route::Type) && p.view.read(cx).has_draft();
        route.is_some() && self.chat_in(pane, cx).is_none() && !p.limit.is_met() && !draft()
    }

    /// `goes` goes on where the agent of pane `pane` is.
    pub(super) fn continue_with(
        &mut self,
        pane: PaneId,
        goes: Goes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.goes_on_elsewhere(pane) {
            return flash_refused(window, cx, "It is on its way already");
        }
        self.drop_offers(pane, cx);
        match self.writes_summary(pane, cx) {
            true => self.start_handoff(pane, goes, window, cx),
            false => self.continue_from_record(pane, None, goes, None, window, cx),
        }
    }

    /// The same without a summary: `goes` reads the end of the conversation `of`, else of the one the
    /// pane is in: by now that may be another one. `done`: what a message says then, in place of its
    /// pane in front.
    pub(super) fn continue_from_record(
        &mut self,
        pane: PaneId,
        of: Option<Thread>,
        goes: Goes,
        done: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let own = self.thread_in(pane).cloned();
        let still = of.is_none() || own.is_none() || of == own;
        let its = of.as_ref().and_then(|thread| find(thread.agent.name()));
        let name = its.or_else(|| self.agent_of(pane, cx)).map_or("another agent", |def| def.name);
        if let Some(chat) = self.chat_in(pane, cx).filter(|_| still) {
            let goes = Goes { chat: true, ..goes };
            let said = trunkr_chat::rows::tail(chat.read(cx).chat(), history::LINES_OUT);
            return self.goes_on_after(pane, goes, name, said, done, window, cx);
        }
        let Some(p) = self.panes.get(&pane) else { return };
        let screen = still.then(|| p.view.read(cx).tail_text(ROWS_OUT));
        let thread = of.or(own);
        let folder = thread.as_ref().and_then(|thread| {
            let account = self.running_account(p, thread.agent.name());
            Some(self.launcher.side(thread.agent, account)?.folder)
        });
        let read = cx.background_spawn(async move {
            let said = thread.zip(folder).map(|(thread, folder)| read_out(&thread, folder));
            said.filter(|said| !said.trim().is_empty()).or(screen)
        });
        cx.spawn_in(window, async move |this, cx| {
            let said = read.await;
            let _ = this.update_in(cx, |ws, window, cx| match said {
                Some(said) => ws.goes_on_after(pane, goes, name, said, done, window, cx),
                None => ws.not_continued(pane, NO_TALK, goes, cx),
            });
        })
        .detach();
    }

    /// `goes` opens beside pane `pane` and hears what was `said` there by `name`: in front, or a
    /// message says that it is `done`.
    #[allow(clippy::too_many_arguments)]
    fn goes_on_after(
        &mut self,
        pane: PaneId,
        goes: Goes,
        name: &str,
        said: String,
        done: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chat = self.successor(pane, &goes, None).is_some_and(|launch| launch.chat);
        let told = trail::told(&said, name).map(|text| {
            let file = (!chat).then(|| self.brief_file(END_FILE, cx)).flatten().filter(|path| {
                let text = trail::told_in_file(&said, name).unwrap_or_default();
                std::fs::write(path, text).is_ok()
            });
            Told { line: file.map(|path| take_over_line(name, &path)), text }
        });
        let in_front = done.is_none();
        match self.open_successor(pane, &goes, None, None, told, done, window, cx) {
            Ok((id, _)) if in_front => self.show_pane_of(&layout::leaf_id(id), window, cx),
            Ok(_) => {}
            // The user is at something else by now.
            Err(why) if !in_front => self.not_continued(pane, why, goes, cx),
            Err(why) => flash_refused(window, cx, format!("Not continued: {why}")),
        }
    }

    /// What a pane for `goes` beside `pane` starts as: in `cwd`, or else in the folder the agent of
    /// `pane` works in, with the shell of `pane`.
    pub(super) fn successor(
        &self,
        pane: PaneId,
        goes: &Goes,
        cwd: Option<PathBuf>,
    ) -> Option<PaneLaunch> {
        let source = self.panes.get(&pane)?;
        let folder = cwd.unwrap_or_else(|| source.git.works_in(&source.cwd).to_path_buf());
        let launch = self.launcher.agent_launch(goes.def, goes.account.as_deref(), &folder);
        let chat = goes.chat && trunkr_chat::command::protocol(goes.def).is_some();
        Some(PaneLaunch {
            start_command: launch.start_command,
            cwd: launch.cwd,
            account: launch.account,
            chat: launch.chat || chat,
            ..source.launch.split()
        })
    }

    /// The new pane beside `pane`, wherever that is now, or in a tab of its own
    /// ([`Workspace::open_for`]), for `goes`, which hears what it is `told` once it is ready. It is
    /// called after its `task`, or as what goes on from `pane`. `done`: what a message says then, as
    /// it takes neither the tab on screen nor the keyboard. Why it did not open, for the caller to
    /// say.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_successor(
        &mut self,
        pane: PaneId,
        goes: &Goes,
        cwd: Option<PathBuf>,
        task: Option<&str>,
        told: Option<Told>,
        done: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(PaneId, Opened), &'static str> {
        let launch = self.successor(pane, goes, cwd).filter(|_| self.tabs.tab_of(pane).is_some());
        let Some(launch) = launch else { return Err(NOT_IN_TAB) };
        let name = task.map_or_else(|| pane_name(&self.pane_label(pane, cx)), str::to_owned);
        let id = self.tabs.next_pane_id();
        let opened = self.open_for(pane, id, &launch, cx);
        self.start_with_words(id, launch, goes, name.clone(), told, done, window, cx);
        // Trunkr's name for it, which its own session's title may replace (#553). A start takes one
        // that is about no conversation away.
        self.tabs.rename_by(id, &name, "title", None);
        cx.notify();
        Ok((id, opened))
    }

    /// Pane `id` starts as `launch` says, and its agent hears what it is `told`: a chat as its first
    /// message, Claude Code in its prompt once that is there, any other on its start line. One that
    /// takes none there, or whose line waits for the user's yes, leaves it on the clipboard.
    #[allow(clippy::too_many_arguments)]
    fn start_with_words(
        &mut self,
        id: PaneId,
        launch: PaneLaunch,
        goes: &Goes,
        name: String,
        told: Option<Told>,
        done: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let line = told.as_ref().and_then(|told| agent_line(told.line.as_deref()?));
        let own = launch.start_command.clone().unwrap_or_default();
        let on_its_line = !launch.chat && !goes.def.prompt_ready && self.launcher.may_run(&own);
        let full = line.as_deref().filter(|_| on_its_line);
        let full = full.and_then(|line| with_first_words(goes.def, &own, line));
        let says = |ws: &mut Self, done: Option<String>, cx: &mut Context<Self>| {
            if let Some(done) = done {
                ws.say(Message::news(name.clone(), done).pane(id), cx);
            }
        };
        if let Some(full) = full {
            let start = PaneLaunch { start_command: Some(full.clone()), ..launch };
            self.start_once(&[full], window, cx, |ws, window, cx| {
                ws.start_pane(id, start, window, cx)
            });
            // The words were this start's: a later one is the agent alone.
            if let Some(p) = self.panes.get_mut(&id) {
                p.agent.place.runs_once = p.launch.start_command.replace(own);
            }
            return says(self, done, cx);
        }
        self.start_pane(id, launch, window, cx);
        // What it is told is about this folder: it starts in no other.
        if let Some(p) = self.panes.get_mut(&id) {
            p.agent.place.runs_once = p.launch.start_command.clone();
        }
        let chat = self.chat_in(id, cx);
        if let Some(choice) = goes.choice.clone() {
            self.picked_before(id, choice, cx);
        }
        let Some(told) = told else { return says(self, done, cx) };
        match (chat, line) {
            (Some(chat), _) => {
                chat.update(cx, |chat, _| chat.hears_first(told.text));
                says(self, done, cx);
            }
            (None, Some(line)) if goes.def.prompt_ready => {
                self.arm_brief(id, name.clone(), line, done, cx)
            }
            _ => {
                cx.write_to_clipboard(ClipboardItem::new_string(told.text));
                self.hint(id, "The summary is on the clipboard", false, cx);
            }
        }
    }

    /// Who gets what the agent of pane `pane` hands off: the one it `named`, by its name or its id,
    /// else one of its own kind. Only one that can be told something as it starts: nobody is there
    /// to paste it. An error is the answer to the agent.
    pub(super) fn hand_off_to(
        &self,
        pane: PaneId,
        named: Option<&str>,
        cx: &App,
    ) -> Result<Goes, String> {
        let found = crate::agents::found(cx).iter().map(|(def, _)| *def);
        let def = match named {
            Some(name) => {
                let is = |def: &&AgentDef| {
                    [def.id, def.name].iter().any(|own| own.eq_ignore_ascii_case(name))
                };
                found.clone().find(is).ok_or_else(|| {
                    let all = found.map(|def| def.name).collect::<Vec<_>>().join(", ");
                    let all = if all.is_empty() { "none".to_owned() } else { all };
                    format!("No agent of that name is installed here. Installed: {all}.")
                })?
            }
            None => {
                let own = self.agent_of(pane, cx).or_else(|| find(Agent::Claude.name()));
                own.ok_or("There is no agent to hand off to.")?
            }
        };
        let account = self.account_beside(pane, def.commands[0], cx);
        let chat = self.chat_in(pane, cx).is_some();
        let goes = Goes { def, account, choice: None, chat };
        let launch = self.successor(pane, &goes, None).unwrap_or_default();
        let own = launch.start_command.as_deref().unwrap_or_default();
        let line = || with_first_words(def, own, "Read on").is_some();
        match def.prompt_ready || self.launcher.may_run(own) && (launch.chat || line()) {
            true => Ok(goes),
            false => Err(format!("{} cannot be given a brief as it starts.", def.name)),
        }
    }
}

/// The end of conversation `thread`, whose agent keeps it in `folder`. Reads the disk.
fn read_out(thread: &Thread, folder: PathBuf) -> String {
    match thread.agent {
        Agent::Claude => {
            let file = context::find_transcript(&[folder], &thread.id);
            file.map(|file| history::read_out(&file)).unwrap_or_default()
        }
        Agent::Codex => codex::read_out(&folder, &thread.id),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests;
