//! A pane that shows its agent as a chat: what decides it, the agent's start without a terminal,
//! and the way between the two views. The conversation, its account and its folder are the pane's
//! as ever: only what draws them is another one ([`crate::chat_pane`]).

use std::path::PathBuf;

use gpui::{App, AppContext as _, Context, Entity, EntityId, Focusable as _, Window};
use trunkr_chat::claude::has_own_rules;
use trunkr_chat::command::{self, Protocol, Start};
use trunkr_chat::history::Past;
use trunkr_chat::record::Begin;
use trunkr_core::agents::{AgentDef, of_line};
use trunkr_core::layout::{self, PaneId};
use trunkr_core::shell::{PaneLaunch, ShellKind};
use trunkr_core::workspace_files::terminal_path_resolver;
use trunkr_pulse::agent_session::Say;
use trunkr_pulse::carry::{self, Side};
use trunkr_pulse::come_back::Why;
use trunkr_pulse::{Agent, context, queue};
use trunkr_ui::{MenuItem, flash_result};

use super::Workspace;
use super::continue_with::Goes;
use crate::agent_sign_in::{self, AgentSignIn, Who};
use crate::chat_pane::{ChatView, Program, Started, Turn};
use crate::holders::chat::{ChatSpec, KeptChat};
use crate::icons;
use crate::launch::{Gone, Launch, NOT_HERE};
use crate::pane::ChatAsks;

/// An agent to talk to over its pipes, as its pane's start line has it.
pub(crate) struct ChatStart {
    def: &'static AgentDef,
    start: Start,
}

/// The chat a pane with the picks `pane` starts. `None`: it starts none, as it is a terminal's or
/// cannot start its agent now. An error says why its agent shows in a terminal all the same.
pub(crate) fn chat_start(
    pane: &PaneLaunch,
    shell: ShellKind,
    launched: &Result<Launch, String>,
) -> Option<Result<ChatStart, &'static str>> {
    let launch = launched.as_ref().ok().filter(|_| pane.chat && pane.ssh.is_none())?;
    if launch.account_error.is_some() || launch.held.is_some() {
        return None;
    }
    let def = launch.lines.last().and_then(|line| of_line(line))?;
    if shell == ShellKind::Wsl {
        return Some(Err("An agent in WSL only works in a terminal"));
    }
    Some(match command::read(def, &launch.lines) {
        Ok(start) => Ok(ChatStart { def, start }),
        Err(why) => Err(why),
    })
}

/// How a start came out.
enum Up {
    Runs(Started),
    /// The user has not said yet that the agent may work in this folder.
    Untrusted,
    /// Another start took its place before it began.
    Late,
    /// The pane's account cannot be used: nothing runs under another one.
    NoAccount(String),
    /// Its folder is not there.
    Gone(Gone),
    Not(String),
}

/// All that a start needs away from the window.
struct Go {
    launch: Launch,
    chat: ChatStart,
    /// Where the agent keeps its conversations under the pane's account.
    side: Option<Side>,
    trusted: bool,
    /// Whether the agent hears that it can write pages.
    pages: bool,
    turn: Turn,
}

impl Go {
    /// Starts the agent. It may wait for the disk and for the account: never on the UI's thread.
    fn run(mut self) -> Up {
        if let Err(gone) = self.launch.make_ready() {
            return Up::Gone(gone);
        }
        if let Some(why) = self.launch.account_error {
            return Up::NoAccount(why);
        }
        let ChatStart { def, start } = self.chat;
        // The conversation it goes on with may have been found only now.
        let start = command::read(def, &self.launch.lines).unwrap_or(start);
        let cwd = self.launch.spec.cwd;
        let config = self.side.as_ref().map(|side| side.claude_config.as_path());
        if start.protocol == Protocol::Claude
            && !self.trusted
            && !config.is_some_and(|c| carry::claude_trusts(c, &cwd.to_string_lossy()))
        {
            return Up::Untrusted;
        }
        let Some((program, env)) = crate::agents::for_chat(&start, self.launch.spec.env) else {
            return Up::Not(format!("{} is not installed here", def.name));
        };
        let claude = start.protocol == Protocol::Claude;
        // The user's own rules on the line are worth more than the note.
        let pages = self.pages && !(claude && has_own_rules(&start.args));
        let mut begin = Begin {
            protocol: start.protocol,
            mode: start.mode,
            model: start.model,
            resume: start.resume.clone(),
            folder: cwd.to_string_lossy().into_owned(),
            pages,
            past: None,
        };
        // Claude Code does not say again what was said before: that is in its own file.
        let roots: Vec<PathBuf> = self.side.into_iter().map(|side| side.folder).collect();
        let file = begin.resume.as_ref().filter(|_| claude);
        let file = file.and_then(|sid| context::find_transcript(&roots, sid));
        let (engine, past) = begin.first(file.as_deref());
        if let Err(e) = past {
            log::warn!("chat: what was said before cannot be read: {e}");
        }
        let launch = trunkr_process::Launch { program, args: start.args };
        if !self.turn.is_mine() {
            return Up::Late;
        }
        let held = self.launch.keep.and_then(|keep| {
            let chat = ChatSpec {
                leaf: &keep.leaf,
                account: keep.account.as_deref(),
                begins: begin.text(def.id),
                launch: &launch,
                cwd: &cwd,
                env: &env,
            };
            let held = keep.holders.spawn_chat(chat);
            held.inspect_err(|e| log::error!("{}: no holder, it ends with the app: {e}", keep.leaf))
                .ok()
        });
        let running = match held {
            Some(held) => Ok(Program::Held(Box::new(held))),
            None => trunkr_process::spawn(&launch, &cwd, &env).map(Program::Own),
        };
        match running {
            Ok(running) => Up::Runs(Started { engine, running, talk: start.resume }),
            Err(e) => {
                log::error!("chat: {} did not start: {e}", def.id);
                Up::Not("It could not be started".into())
            }
        }
    }
}

impl Workspace {
    /// The chat pane `pane` shows.
    pub(super) fn chat_in(&self, pane: PaneId, cx: &App) -> Option<Entity<ChatView>> {
        self.panes.get(&pane)?.view.read(cx).chat().cloned()
    }

    /// The program of pane `pane`'s chat ends: another one is about to have its conversation.
    pub(super) fn rest_chat(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        if let Some(chat) = self.chats.get(&pane) {
            chat.update(cx, |chat, cx| {
                chat.rest(cx);
                // A start still on its way is none any more.
                chat.next_start();
            });
        }
    }

    /// The program that had pane `pane`'s conversation last: the next one starts after it.
    pub(super) fn leaves_chat(
        &mut self,
        pane: PaneId,
        cx: &mut Context<Self>,
    ) -> Option<trunkr_process::Gone> {
        self.chats.get(&pane)?.update(cx, |chat, _| chat.leaves())
    }

    /// The app ends: an agent in a chat runs on while it is at something, and ends with the app if
    /// not.
    pub(super) fn end_chats(&mut self, cx: &mut Context<Self>) {
        for chat in self.chats.values() {
            chat.update(cx, |chat, cx| chat.quits(cx));
        }
    }

    /// The chats whose agents ran on while the app was closed.
    pub(crate) fn rejoin_chats(
        &mut self,
        chats: Vec<(PaneId, KeptChat)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (id, kept) in chats {
            let Some(def) = trunkr_core::agents::find(&kept.agent) else { continue };
            let Some(pane) = self.panes.get(&id) else { continue };
            let keys = self.has_keys(id, window, cx);
            let (terminal, size) = (pane.view.clone(), pane.view.read(cx).font_size());
            let KeptChat { engine, talk, at, program, cwd, .. } = kept;
            let view = cx.new(|cx| ChatView::new(def, cwd, None, size, cx));
            self.heeds_unsent(&view, cx);
            self.heeds_picks(&view, cx);
            self.chats.insert(id, view.clone());
            self.tell_ground(id, cx);
            self.tell_accounts(id, cx);
            terminal.update(cx, |pane, cx| {
                pane.show_chat(view.clone(), cx);
                pane.has_run_on();
            });
            let running = Program::Held(Box::new(program));
            view.update(cx, |view, cx| {
                view.ran_on(Box::new(engine), running, talk.clone(), at, cx)
            });
            self.runs_as_picked(id, &view, cx);
            self.give_back(id, talk.as_deref(), cx);
            if keys {
                window.focus(&view.focus_handle(cx), cx);
            }
        }
        self.end_boot(cx);
    }

    /// The panes the app starts with that show a chat.
    pub(crate) fn begin_chats(
        &mut self,
        chats: Vec<(PaneId, Launch, ChatStart)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (id, launch, chat) in chats {
            // They were on its terminal: the first word typed goes into the field.
            let keys = self.has_keys(id, window, cx);
            self.begin_chat(id, launch, chat, cx);
            if let Some(chat) = self.chat_in(id, cx).filter(|_| keys) {
                window.focus(&chat.focus_handle(cx), cx);
            }
        }
        // No shell of theirs says that the first pane is up.
        self.end_boot(cx);
    }

    /// Pane `id` shows its agent as a chat, which starts as `launch` says: with the draft and the
    /// queue of the chat it showed before, if that was the same agent's.
    pub(super) fn begin_chat(
        &mut self,
        id: PaneId,
        launch: Launch,
        chat: ChatStart,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.panes.get(&id) else { return };
        let (cwd, size) = (launch.spec.cwd.clone(), pane.view.read(cx).font_size());
        let account = pane.launch.account.clone();
        let (first, talk) = (chat.start.first.clone(), chat.start.resume.clone());
        let was = self.chats.get(&id).filter(|was| was.read(cx).agent().id == chat.def.id).cloned();
        let view = match was {
            Some(was) => {
                was.update(cx, |was, cx| {
                    was.rest(cx);
                    was.starts(cwd.clone(), first, cx);
                });
                was
            }
            None => {
                let new = cx.new(|cx| ChatView::new(chat.def, cwd.clone(), first, size, cx));
                self.heeds_unsent(&new, cx);
                self.heeds_picks(&new, cx);
                new
            }
        };
        self.chats.insert(id, view.clone());
        self.give_back(id, talk.as_deref(), cx);
        self.begin_as_picked(id, &view, talk.as_deref(), cx);
        self.tell_ground(id, cx);
        self.tell_accounts(id, cx);
        let Some(pane) = self.panes.get(&id) else { return };
        let terminal = pane.view.clone();
        if terminal.read(cx).chat() != Some(&view) {
            terminal.update(cx, |pane, cx| pane.show_chat(view.clone(), cx));
        }
        let agent = Agent::from_name(chat.def.id).unwrap_or(Agent::Program);
        let side = self.launcher.side(agent, account.as_deref());
        let trusted = self.trusted.contains(&cwd);
        let turn = view.read(cx).next_start();
        let pages = crate::page_store::are_on(cx);
        let go = Go { launch, chat, side, trusted, pages, turn };
        let waits = self.waits_its_turn(id);
        let up = cx.background_spawn(async move {
            match waits {
                // Its pane closed, or started again.
                Some(turn) if turn.recv().await.is_err() => Up::Late,
                _ => go.run(),
            }
        });
        let shown = terminal.entity_id();
        let main = self.main_window;
        cx.spawn(async move |this, cx| {
            let up = up.await;
            let _ = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| ws.chat_up(id, shown, &view, up, window, cx))
            });
        })
        .detach();
    }

    /// The start of `chat` in pane `id`, which showed `shown` then, came back. In a pane that
    /// started again meanwhile, or closed, what it started ends here.
    fn chat_up(
        &mut self,
        id: PaneId,
        shown: EntityId,
        chat: &Entity<ChatView>,
        up: Up,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quit.under_way {
            return;
        }
        let Some(pane) = self.panes.get_mut(&id).filter(|p| p.view.entity_id() == shown) else {
            return;
        };
        let goes_back = matches!(up, Up::Gone(Gone { goes_back: true }));
        let in_the_way = match up {
            Up::NoAccount(_) => Why::Account,
            Up::Gone(_) => Why::Folder,
            Up::Not(_) | Up::Runs(_) | Up::Late | Up::Untrusted => Why::Start,
        };
        let why = match up {
            Up::Runs(started) => {
                self.launcher.bind_pane(id, started.running.pid());
                chat.update(cx, |chat, cx| chat.started(started, cx));
                return cx.notify();
            }
            Up::Late => return,
            Up::Untrusted => return chat.update(cx, |chat, cx| chat.ask_trust(cx)),
            Up::NoAccount(why) => {
                pane.account_error = Some(why.clone());
                why
            }
            Up::Gone(_) => NOT_HERE.into(),
            Up::Not(why) => why,
        };
        pane.agent.not_started();
        self.launcher.ssh_ended(id);
        chat.update(cx, |chat, cx| chat.failed(&why, cx));
        self.cannot_go_on(id, in_the_way, window, cx);
        cx.notify();
        if goes_back {
            self.start_back(id, window, cx);
        }
    }

    /// What the chat in pane `id` asks for.
    pub(super) fn chat_asks(
        &mut self,
        id: PaneId,
        asks: &ChatAsks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match asks {
            ChatAsks::Open { path, line } => self.open_from_chat(id, path.clone(), *line, cx),
            ChatAsks::File(path, way) => self.open_file_way(id, path.clone(), *way, cx),
            ChatAsks::Web(url, way) => self.open_web_way(id, url, *way, window, cx),
            ChatAsks::Page(file, way) => self.open_page_way(id, file, *way, window, cx),
            ChatAsks::Terminal(text) => self.terminal_beside(id, text.clone(), window, cx),
            ChatAsks::Git => self.open_git_panel(id, window, cx),
            ChatAsks::Split(dir) => {
                self.activate(id, window, cx);
                self.split(*dir, window, cx);
            }
            ChatAsks::HandTo(def, choice) => {
                let account = self.account_to_start(def, None);
                let goes = Goes { def, account, choice: choice.clone(), chat: true };
                self.continue_with(id, goes, window, cx);
            }
            ChatAsks::Step { flow, id: step } => self.read_step(id, flow, step, window, cx),
            ChatAsks::Prompts => self.show_prompts(id, window, cx),
            ChatAsks::Prompt(prompt) => self.prompt_for(id, prompt, window, cx),
            ChatAsks::SavePrompt(text) => {
                let saved = |id: Option<&str>, window: &mut Window, cx: &mut App| {
                    if id.is_some() {
                        flash_result(window, cx, Ok::<_, &str>("Saved as prompt"));
                    }
                };
                crate::prompt_form::new_prompt(None, text, saved, window, cx);
            }
            ChatAsks::Earlier => {
                let open = super::EarlierConversations { project: None, pane: Some(id) };
                self.in_main(window, cx, move |ws, window, cx| ws.open_earlier(&open, window, cx))
            }
            ChatAsks::Restart => self.restart_chat(id, window, cx),
            ChatAsks::Rest => self.stays_put(id, window, cx),
            ChatAsks::FullAccess => self.ask_full_access(id, window, cx),
            ChatAsks::AsTerminal => self.ask_view(id, false, window, cx),
            ChatAsks::SignIn => self.chat_signs_in(id, window, cx),
            ChatAsks::Trusted => {
                let Some(pane) = self.panes.get(&id) else { return };
                let cwd = pane.cwd.clone();
                self.trusted.insert(cwd.clone());
                let side = self.launcher.side(Agent::Claude, pane.launch.account.as_deref());
                if let Some(side) = side {
                    cx.background_spawn(async move {
                        let folder = cwd.to_string_lossy();
                        if let Err(e) = carry::trust_for_claude(&side.claude_config, &folder) {
                            log::warn!("chat: the folder's trust was not noted: {e}");
                        }
                    })
                    .detach();
                }
                self.restart_chat(id, window, cx);
            }
        }
    }

    /// Reads what agent `step` of the workflow `flow` wrote, for the chat in pane `id`.
    fn read_step(
        &mut self,
        id: PaneId,
        flow: &str,
        step: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((pane, chat)) = self.panes.get(&id).zip(self.chat_in(id, cx)) else { return };
        let side = self.launcher.side(Agent::Claude, pane.launch.account.as_deref());
        let Some(session) = chat.read(cx).chat().session.clone() else { return };
        let (flow, step, name) = (flow.to_owned(), step.to_owned(), step.to_owned());
        let read = cx.background_spawn(async move {
            let file = context::find_transcript(&[side?.folder], &session)?;
            Past::read_step(&file, &name).ok().filter(|past| !past.is_empty())
        });
        let chat = chat.downgrade();
        cx.spawn_in(window, async move |_, cx| {
            let past = read.await;
            let _ = chat
                .update_in(cx, |chat, window, cx| chat.shows_step(&flow, &step, past, window, cx));
        })
        .detach();
    }

    /// The agent of the chat in pane `id` signs in on the pane's account; one that only its terminal
    /// can sign in goes there.
    fn chat_signs_in(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some((pane, chat)) = self.panes.get(&id).zip(self.chat_in(id, cx)) else { return };
        let account = pane.launch.account.clone();
        let def = chat.read(cx).agent();
        if !trunkr_pulse::sign_in::has(def.id) {
            return self.ask_view(id, false, window, cx);
        }
        match self.sign_in_to(def, account, cx) {
            Ok(Some(sign_in)) => chat.update(cx, |chat, cx| chat.signs_in(sign_in, cx)),
            Ok(None) => {}
            Err(why) => self.hint(id, &why, true, cx),
        }
    }

    /// Signs in to `def` on `account` (`None`: its own login), with no terminal.
    pub(super) fn sign_in_to(
        &self,
        def: &'static AgentDef,
        account: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<Option<Entity<AgentSignIn>>, String> {
        let (vars, prepare) = self.launcher.login_vars(account.as_deref())?;
        let command = crate::agents::found(cx).iter().find(|(d, _)| d.id == def.id);
        let command = command.map_or(def.commands[0], |(_, command)| command).to_owned();
        Ok(agent_sign_in::begin(Who { def, command, account, vars, prepare }, cx))
    }

    /// The agent of the chat in pane `id` starts again and goes on with its conversation.
    pub(super) fn restart_chat(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.panes.get(&id).filter(|_| !self.moving(id)) else { return };
        let keys = self.has_keys(id, window, cx);
        let waits = pane.agent.waits.clone().or_else(|| pane.agent.remembered.clone());
        self.start_pane_on(id, pane.launch.clone(), None, waits, window, cx);
        if keys {
            self.activate_unless_detached(id, window, cx);
        }
    }

    /// A file the agent in pane `id` named, in the Files tab.
    fn open_from_chat(
        &mut self,
        id: PaneId,
        path: String,
        line: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        let Some(context) = self.path_context(id, cx) else { return };
        let workspace = context.workspace.clone();
        let found = cx.background_spawn(async move {
            let home = trunkr_config::paths::home_dir().unwrap_or_default();
            terminal_path_resolver(&context.root, Some(&context.base), &home)(&path)
        });
        let main = self.main_window;
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| match found {
                    Some(rel) => ws.open_path(id, &workspace, rel, line, None, window, cx),
                    None => ws.hint(id, "Not a file of this project", true, cx),
                })
            });
        })
        .detach();
    }

    /// What an older queue or another agent left for pane `id`: its chat has no hook to hand it on,
    /// so the next text goes in here once the agent is free.
    pub(super) fn feed_chat(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some(chat) = self.chat_in(id, cx).filter(|_| !self.rests_for_now(id)) else { return };
        let Some(root) = self.launcher.queue_root().filter(|_| chat.read(cx).is_free()) else {
            return;
        };
        let leaf = layout::leaf_id(id);
        let Some(next) = queue::list(&root, &leaf).into_iter().next() else { return };
        if let Err(e) = queue::remove(&root, &leaf, &next.name) {
            return log::warn!("chat: a queued text stays: {e}");
        }
        // Not from here: this runs while the chat tells its state.
        cx.defer(move |cx| {
            chat.update(cx, |chat, cx| chat.tell(&next.text, cx));
        });
        self.refresh_queue(id, cx);
    }

    /// "Show as chat" or "Show as terminal" for the agent in pane `pane`.
    pub(super) fn view_item(&self, pane: PaneId, cx: &mut Context<Self>) -> Option<MenuItem> {
        let p = self.panes.get(&pane).filter(|p| p.launch.ssh.is_none())?;
        let chat = p.view.read(cx).chat().is_some();
        if !chat {
            let def = self.agent_of(pane, cx)?;
            command::protocol(def)?;
            let talk = p.agent.remembered.is_some() || p.agent.waits.is_some();
            if self.in_wsl(pane, cx) || !talk && self.agent_by_line(pane, &p.launch, cx).is_none() {
                return None;
            }
        }
        let this = cx.weak_entity();
        let go = move |window: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |ws, cx| ws.ask_view(pane, !chat, window, cx));
        };
        Some(match chat {
            true => MenuItem::item("Show as terminal", go).icon(icons::NAV_TERMINAL),
            false => MenuItem::item("Show as chat", go).icon(icons::CHAT),
        })
    }

    /// The other view starts the agent again: where that ends something, it asks first.
    fn ask_view(&mut self, pane: PaneId, chat: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ends) = self.ends_by_restart(pane, cx).said() else {
            return self.show_as(pane, chat, window, cx);
        };
        let title = if chat { "Show as chat?" } else { "Show as terminal?" };
        let body = format!("The agent restarts with its conversation. {ends}");
        let asked = (title.to_owned(), body, "Restart".to_owned());
        self.ask_anew(pane, asked, window, cx, move |ws, window, cx| {
            ws.show_as(pane, chat, window, cx);
        });
    }

    /// Pane `pane` shows its agent as a chat from now on, or in a terminal: that one starts there
    /// again and goes on with its conversation.
    fn show_as(&mut self, pane: PaneId, chat: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.moving(pane) {
            return;
        }
        let Some(p) = self.panes.get_mut(&pane) else { return };
        p.launch.chat = chat;
        let launch = p.launch.clone();
        self.edit_leaf(pane, |tabs| tabs.set_chat(pane, chat));
        match self.check_move(pane, launch.account.as_deref(), cx).is_some() {
            true => {
                let account = launch.account;
                self.move_pane(pane, account, Say::Nothing, window, cx);
            }
            false => self.start_pane(pane, launch, window, cx),
        }
        self.activate_unless_detached(pane, window, cx);
        cx.notify();
    }

    /// How many subagents and commands run beside the conversation in pane `pane`.
    pub(super) fn chat_leaves(&self, pane: PaneId, cx: &App) -> usize {
        self.chat_in(pane, cx).map_or(0, |chat| {
            let (agents, commands) = chat.read(cx).chat().running();
            agents + commands
        })
    }

    /// How a line to the chat in pane `pane` goes; `None`: it shows none, or nobody is there.
    pub(super) fn chat_takes(&self, pane: PaneId, cx: &App) -> Option<bool> {
        let chat = self.chat_in(pane, cx)?;
        let chat = chat.read(cx);
        chat.runs().then(|| chat.is_free())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::holders::Holders;
    use crate::holders::chat::Found;
    use crate::holders::chat::tests::{agent, holders_in};
    use crate::pane::Shell;
    use gpui::{TestAppContext, VisualTestContext};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use trunkr_chat::engine::{Engine as _, Message};
    use trunkr_chat::model::{Answer, AskKind, Phase};
    use trunkr_chat::unsent::Unsent;
    use trunkr_core::dialog::Running;
    use trunkr_core::layout::Tabs;
    use trunkr_core::projects::Place;

    fn chat(line: &str, folder: &std::path::Path) -> PaneLaunch {
        PaneLaunch {
            start_command: Some(line.into()),
            cwd: Some(folder.to_path_buf()),
            chat: true,
            ..PaneLaunch::default()
        }
    }

    /// One pane whose shell never started.
    fn window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let ids = vec![(1, PaneLaunch::default())];
            let (shell, runs) = Shell::silent("");
            std::mem::forget(runs);
            let shells = vec![(1, PaneLaunch::default(), shell)];
            let mut ws = Workspace::new(Tabs::new(&ids), shells, launcher, false, window, cx);
            ws.boot = super::super::Boot::Gone;
            ws
        });
        cx.run_until_parked();
        (view, cx)
    }

    /// WHEN the app starts with a chat in front THEN what is typed goes into its field.
    #[gpui::test]
    fn the_first_word_after_a_start_goes_into_the_field(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.activate(1, window, cx);
                let (launch, workspace) =
                    (chat("claude", folder.path()), ws.workspace_launch(1, cx));
                let launched = ws.launcher.launch_pane(1, &launch, &workspace, &[]);
                let start = chat_start(&launch, ShellKind::Cmd, &launched);
                let Some(Ok(start)) = start else { panic!("no chat") };
                ws.begin_chats(vec![(1, launched.unwrap(), start)], window, cx);
            });
        });
        cx.run_until_parked();
        cx.simulate_input("go on");
        cx.update(|_, cx| {
            let chat = view.read(cx).chat_in(1, cx).expect("no chat").read(cx);
            assert_eq!(chat.unsent(cx).draft.text, "go on");
        });
    }

    /// WHEN a pane opens as a chat in a folder nobody said yes to THEN nothing starts before the
    /// user answers there, and a no leaves it at that.
    #[gpui::test]
    fn a_chat_asks_about_the_folder_before_anything_runs(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.start_pane(1, chat("claude", folder.path()), window, cx));
        });
        cx.run_until_parked();
        let shown = cx.update(|_, cx| view.read(cx).chat_in(1, cx)).expect("no chat");
        cx.update(|_, cx| {
            let shown = shown.read(cx);
            assert!(!shown.runs(), "it runs already");
            let AskKind::Permission { what, .. } = &shown.chat().asks[0].kind else { panic!() };
            assert_eq!(what, &folder.path().to_string_lossy());
        });
        cx.update(|window, cx| {
            shown.update(cx, |shown, cx| {
                let number = shown.chat().asks[0].number;
                let no = Answer::Choice { id: "no".into(), words: String::new() };
                shown.answer(number, no, window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(matches!(shown.read(cx).chat().phase, Phase::Ended(_)));
            assert!(view.read(cx).trusted.is_empty());
        });
    }

    /// WHEN the worktree a chat's tab went into is gone on a server THEN the chat starts where the tab
    /// came from, and asks about that folder.
    #[gpui::test]
    fn a_chat_leaves_a_worktree_that_is_gone_on_a_server(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let from = folder.path().to_string_lossy().into_owned();
        // A name of this computer's folder that reads as a server's.
        let mark = if cfg!(windows) { r"\\?\" } else { "/" };
        let gone = format!("{mark}{}", folder.path().join("gone").display());
        let (view, cx) = window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let place = Place { from: Some(from.clone()), ..Place::here(&from, &gone) };
                ws.tabs.set_place(0, Some(place));
                ws.start_pane(1, chat("claude", gone.as_ref()), window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.tabs.place(0).map(|place| &place.folder), Some(&from));
            let shown = ws.chat_in(1, cx).expect("no chat").read(cx);
            let ask = shown.chat().asks.first().expect("it did not start there");
            let AskKind::Permission { what, .. } = &ask.kind else { panic!() };
            assert_eq!(what, &from);
        });
    }

    /// WHEN its agent has another account here THEN the chat can hand the whole conversation to it.
    #[gpui::test]
    fn a_conversation_can_go_to_another_account(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.start_pane(1, chat("claude", folder.path()), window, cx));
        });
        cx.run_until_parked();
        let shown = cx.update(|_, cx| view.read(cx).chat_in(1, cx)).expect("no chat");
        cx.update(|_, cx| assert!(shown.read(cx).accounts().is_none(), "there is only one"));
        let accounts = serde_json::json!({
            "claudeAccounts": [{"id": "second", "name": "Second", "kind": "login"}]
        });
        let accounts = accounts.as_object().expect("settings").clone();
        let none = cx.update(|_, cx| cx.global::<AppConfig>().0.config.clone());
        cx.update(|_, cx| crate::config::update(cx, |_| accounts));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let rows = view.update(cx, |ws, cx| ws.account_list(1, cx));
            let own = shown.read(cx).accounts().expect("no word of the other").own;
            let choices = rows.iter().filter_map(|row| match row {
                trunkr_ui::MenuItem::Item { label, current: Some(on), .. } => {
                    Some((label.to_string(), *on))
                }
                _ => None,
            });
            let own = (own.to_string(), true);
            assert_eq!(choices.collect::<Vec<_>>(), [own, ("Second".to_owned(), false)]);
        });
        cx.update(|_, cx| crate::config::update(cx, |_| none));
        cx.run_until_parked();
        cx.update(|_, cx| assert!(shown.read(cx).accounts().is_none(), "it is the only one again"));
    }

    /// WHEN a pane shows as a terminal again THEN its chat is gone and its layout says so.
    #[gpui::test]
    fn the_other_view_takes_the_place_of_the_chat(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        let leaf = |ws: &Workspace| ws.leaf(1).and_then(|l| l.get("chat").cloned());
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.start_pane(1, chat("codex", folder.path()), window, cx);
                assert!(ws.chat_in(1, cx).is_some());
                ws.show_as(1, true, window, cx);
                assert_eq!(leaf(ws), Some(true.into()));
                assert!(ws.view_item(1, cx).is_some(), "no way back");
                ws.end_chats(cx);
            });
        });
        cx.run_until_parked();
    }

    /// WHEN the start line is no plain agent THEN the pane says why it is a terminal; one that is
    /// no chat's says nothing.
    #[test]
    fn what_cannot_be_a_chat_stays_a_terminal() {
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        let here = std::env::temp_dir();
        let start = |pane: &PaneLaunch, shell| {
            let launched = launcher.launch_pane(1, pane, &PaneLaunch::default(), &[]);
            let start = chat_start(pane, shell, &launched);
            start.map(|s| s.map(|s| s.def.id))
        };
        assert_eq!(start(&chat("claude", &here), ShellKind::System), Some(Ok("claude")));
        assert_eq!(start(&chat("codex", &here), ShellKind::System), Some(Ok("codex")));
        let wsl = start(&chat("claude", &here), ShellKind::Wsl);
        assert!(matches!(wsl, Some(Err(_))));
        let plain = PaneLaunch { chat: false, ..chat("claude", &here) };
        assert_eq!(start(&plain, ShellKind::System), None);
        assert_eq!(start(&chat("npm test", &here), ShellKind::System), None);
    }

    /// A window whose pane 1 shows the chat of an agent that ran on, in the holders it has.
    fn rejoined(
        beat: u32,
        cx: &mut TestAppContext,
    ) -> (
        Entity<Workspace>,
        Entity<ChatView>,
        Arc<Holders>,
        tempfile::TempDir,
        &mut VisualTestContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let holders = holders_in(dir.path());
        agent(&holders, "pane-1", beat, None).0.let_go();
        let Some(Found::Chat(kept)) = holders.find(&["pane-1".into()]).remove("pane-1") else {
            panic!("it does not run")
        };
        let (view, cx) = window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.launcher.keep_terminals(Some(holders.clone()));
                ws.rejoin_chats(vec![(1, *kept)], window, cx);
            });
        });
        let shown = cx.update(|_, cx| view.read(cx).chat_in(1, cx)).expect("no chat");
        until(&shown, cx, |chat| chat.phase == Phase::Ready);
        (view, shown, holders, dir, cx)
    }

    /// The agent's words come from a process of its own.
    fn until(
        shown: &Entity<ChatView>,
        cx: &mut VisualTestContext,
        is: impl Fn(&trunkr_chat::model::Chat) -> bool,
    ) {
        let end = Instant::now() + Duration::from_secs(20);
        while !cx.update(|_, cx| is(shown.read(cx).chat())) {
            assert!(Instant::now() < end, "{:?}", cx.update(|_, cx| shown.read(cx).tail(9)));
            std::thread::sleep(Duration::from_millis(10));
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
        }
    }

    /// WHEN Trunkr is closed while the agent of a chat works THEN nothing is asked and the agent
    /// works on; the next start shows all that it did, and its pane's close ends it.
    #[gpui::test]
    fn a_chat_at_work_runs_on_at_the_quit(cx: &mut TestAppContext) {
        let (view, shown, holders, _dir, cx) = rejoined(300, cx);
        cx.update(|_, cx| shown.update(cx, |chat, cx| assert!(chat.tell("hello", cx))));
        until(&shown, cx, |chat| chat.phase == Phase::Working);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let one = Running { agents: 1, terminals: 0 };
                assert_eq!(ws.quit_counts(&[1], cx), (one, one));
                assert_eq!(ws.live_outside_holders(cx).count(), 0);
                assert!(ws.should_close(window, cx), "it asked");
            });
        });
        std::thread::sleep(Duration::from_millis(1_200));
        let Some(Found::Chat(kept)) = holders.find(&["pane-1".into()]).remove("pane-1") else {
            panic!("it ended")
        };
        assert_eq!(kept.engine.chat().thread.turns().len(), 1);
        assert_eq!(kept.engine.chat().phase, Phase::Ready, "it got done alone");
        let gone = kept.program.gone();
        drop(kept);
        assert!(gone.wait(Duration::from_secs(10)));
    }

    /// WHEN Trunkr is closed while a chat rests THEN nothing is asked either, and its agent ends with
    /// Trunkr: the next start brings the conversation back.
    #[gpui::test]
    fn a_chat_at_rest_ends_with_the_app(cx: &mut TestAppContext) {
        let (view, shown, holders, _dir, cx) = rejoined(1, cx);
        let pid = cx.update(|_, cx| shown.read(cx).process()).expect("it runs");
        let start = trunkr_askpass::peer::root(pid).unwrap().1;
        cx.update(|window, cx| {
            crate::config::set_setting(cx, "resumeSessions", serde_json::json!(true));
            view.update(cx, |ws, cx| {
                assert_eq!(ws.live_outside_holders(cx).count(), 0);
                assert!(ws.should_close(window, cx), "it asked");
            });
        });
        let end = Instant::now() + Duration::from_secs(10);
        while trunkr_askpass::peer::root(pid).is_some_and(|(_, at)| at == start) {
            assert!(Instant::now() < end, "it runs on");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(holders.find(&["pane-1".into()]).is_empty());
    }

    /// WHEN a chat whose agent ran on comes back THEN what waited in its field and in its queue is
    /// there, and the queue goes out as the agent gets done, without a click.
    #[gpui::test]
    fn a_queue_goes_on_with_an_agent_that_ran_on(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let holders = holders_in(dir.path());
        let (held, mut engine) = agent(&holders, "pane-1", 300, None);
        engine.send(Message::says("hello"));
        held.does(engine.take_done().unwrap());
        held.let_go();
        let Some(Found::Chat(kept)) = holders.find(&["pane-1".into()]).remove("pane-1") else {
            panic!("it does not run")
        };
        let (view, cx) = window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.launcher.keep_terminals(Some(holders.clone()));
                ws.rejoin_chats(vec![(1, *kept)], window, cx);
                let chat = ws.chat_in(1, cx).unwrap();
                let queue = vec![Message::says("and then")].into_iter().collect();
                let left =
                    Unsent { draft: Message::says("maybe"), queue, flows: 1, ..Unsent::default() };
                chat.update(cx, |chat, cx| chat.takes_back(left, 0, cx));
            });
        });
        let shown = cx.update(|_, cx| view.read(cx).chat_in(1, cx)).expect("no chat");
        let done = |chat: &trunkr_chat::model::Chat| {
            chat.thread.turns().len() == 2 && chat.phase == Phase::Ready
        };
        until(&shown, cx, done);
        cx.update(|_, cx| assert_eq!(shown.read(cx).unsent(cx).draft.text, "maybe"));
    }
}
