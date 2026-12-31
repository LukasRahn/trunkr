//! A pane goes on under another account of its agent, with its conversation: the pick in the pane's
//! menu ([`super::accounts`]) and the switch at a limit ([`at_limit`]) are [`Workspace::move_pane`].
//!
//! An account is the environment a shell starts with, so the pane's program ends and another one
//! starts in its place. Nothing ends before it is known that the conversation can go along; then the
//! pane is covered while the agent's last rows reach the disk and the files are copied
//! ([`trunkr_pulse::carry`]), and only then the pane belongs to the new account. When the copy
//! fails, it goes on where it was, so there is always an agent in it. A quit in between waits for
//! nothing: the old files are only read, and the pane is saved under the account whose files are
//! whole.
//!
//! A move to the account the pane has is a restart of its agent: the same way, so it loads what the
//! Library has by now and goes on with its conversation.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui::{App, Context, EntityId, Window};
use trunkr_core::agents::{self, AgentDef};
use trunkr_core::layout::PaneId;
use trunkr_core::own_login::{OWN_LOGIN, inside};
use trunkr_core::shell::PaneLaunch;
use trunkr_pulse::Agent;
use trunkr_pulse::accounts::Prepare;
pub(super) use trunkr_pulse::agent_session::Say;
use trunkr_pulse::agent_session::{Thread, move_lines, starts_agent};
use trunkr_pulse::carry::{Move, Refused, Side};
use trunkr_pulse::codex::folder::resume_here;
use trunkr_pulse::come_back::Entry;
use trunkr_pulse::program;

use super::{Message, Workspace};
use crate::agents::settle_switch;
use crate::launch::Launch;
use crate::pane::Shell;

mod at_limit;
pub(super) mod rest;

pub(super) use at_limit::{ALWAYS, GoesOn, bar};
use at_limit::{Count, Stop};

/// A pane's way to another account.
pub(super) enum Phase {
    /// Its agent met the limit: which account has room is looked up.
    Checking(Stop),
    /// The line under it counts down to the switch.
    Counting(Count),
    /// To the account `to` (`None`: its own, it only starts again), from the first look whether it
    /// can go until its program starts there.
    Moving { to: Option<String>, say: Say },
    /// Its program started under `to`, and `agent` is to go on there: nothing was heard of it yet.
    /// `told`: the user knows, as that took too long.
    Arriving { to: String, agent: Agent, since: Instant, told: bool },
    /// Its program ended until its folder has another name ([`rest`]).
    Resting {
        /// Where its shell was, if that is not where it started.
        folder: Option<PathBuf>,
        /// What its agent was at, for the next start if the app ends before it goes on.
        work: Option<Entry>,
    },
}

/// Why a pane stays with its account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Stays {
    /// Its conversation has no files: nothing was said in it yet.
    NoConversation,
    /// As the user reads it.
    Because(String),
}

impl fmt::Display for Stays {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stays::NoConversation => Refused::NotFound.fmt(f),
            Stays::Because(why) => f.write_str(why),
        }
    }
}

/// What it takes to find out whether a pane's conversation can go to an account.
pub(super) struct Check {
    thread: Thread,
    from: Side,
    to: Side,
    folders: Vec<PathBuf>,
    /// What the account needs on the disk.
    prepare: Option<Prepare>,
}

impl Check {
    /// Touches the disk: never on the UI's thread.
    pub(super) fn run(self) -> Result<Move, Stays> {
        self.prepare.map_or(Ok(()), |prepare| prepare.run()).map_err(Stays::Because)?;
        Move::plan(&self.thread, self.from, self.to, &self.folders).map_err(|e| match e {
            Refused::NotFound => Stays::NoConversation,
            e => Stays::Because(e.to_string()),
        })
    }
}

/// The conversation a pane's next program goes on with.
pub(super) struct Continue {
    thread: Thread,
    say: Say,
    /// The folder the agent finds it from.
    folder: Option<PathBuf>,
    /// The conversation names no folder that is still there: Codex stays in this one, unasked.
    here: bool,
    /// To the agents nothing ended here: nobody picked the switch, or it only started again.
    pub(super) by_itself: bool,
    /// Nothing was said in it yet, so there is none to go on with: the agent starts as it began.
    fresh: bool,
}

impl Continue {
    /// `thread`, which its agent finds from `folder`, as the user picked it: it hears nothing.
    pub(super) fn picked(thread: Thread, folder: PathBuf) -> Continue {
        let folder = Some(folder);
        Continue { thread, say: Say::Nothing, folder, here: false, by_itself: false, fresh: false }
    }

    /// The conversation that waits in the pane where its program does not start.
    pub(super) fn waits(&self) -> Option<Thread> {
        (!self.fresh).then(|| self.thread.clone())
    }

    /// The folder it starts in, where that is not the pane's own.
    pub(super) fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    /// `launch` starts the agent with the conversation, and nothing else: a command the pane holds
    /// back waits no longer, and what it starts beside the agent ran already. Not without the
    /// account: the shell says so, and nothing is typed. The agent, and the conversation it is in.
    pub(super) fn apply(self, launch: &mut Launch) -> Option<(&'static AgentDef, Option<Thread>)> {
        let def = agents::find(self.thread.agent.name()).filter(|_| launch.account_error.is_none());
        let def = def?;
        match self.fresh {
            // The pane's own line, or the agent alone in a pane it was started in by hand.
            true if starts_agent(def, &launch.lines) => return Some((def, None)),
            true => launch.lines = vec![def.commands[0].to_owned()],
            false => {
                launch.lines = move_lines(def, &launch.lines, &self.thread.id, self.say)?;
                if self.here && self.thread.agent == Agent::Codex {
                    resume_here(&self.thread.id, &mut launch.lines);
                }
            }
        }
        launch.held = None;
        if let Some(folder) = self.folder {
            launch.spec.cwd = folder;
        }
        Some((def, (!self.fresh).then_some(self.thread)))
    }
}

/// What did not work: the way to account `to`, or the restart under its own (`None`).
fn could_not(to: Option<&str>, why: &Stays) -> String {
    match to {
        Some(to) => format!("Could not switch to {}: {why}", inside(to)),
        None => format!("Could not restart: {why}"),
    }
}

impl Workspace {
    /// Pane `pane`'s agent starts again under account `to` (`None`: System) and goes on with its
    /// conversation; `say` is what it hears there. The pane keeps its place, name, colour, size and
    /// queued prompts. Where the conversation cannot go along nothing ends, and a message says why.
    /// Without one the pane just restarts under an account that was picked, and the agent as it
    /// began under the one it has. Not a pane that runs on a server, nor one that is on its way
    /// already.
    pub(super) fn move_pane(
        &mut self,
        pane: PaneId,
        to: Option<String>,
        say: Say,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panes.get(&pane).filter(|p| p.launch.ssh.is_none()) else { return };
        if self.moving(pane) || self.quit.under_way {
            return;
        }
        let was = p.view.entity_id();
        // Under the account it has it starts again, no more.
        let again = p.launch.account == to;
        let name = (!again).then(|| self.account_label(to.as_deref()));
        // Whoever picks an account has taken over. What they promised the agent holds where it only
        // starts again ([`Workspace::waits_again`]).
        if say == Say::Nothing {
            let promise = self.panes.get_mut(&pane).filter(|_| again);
            let promise = promise.and_then(|p| p.limit.goes_on.take());
            self.leave_switch(pane, cx);
            if let Some(p) = self.panes.get_mut(&pane).filter(|_| promise.is_some()) {
                p.limit.goes_on = promise;
            }
        }
        let check = match self.check_move(pane, to.as_deref(), cx) {
            Some(Ok(check)) => check,
            Some(Err(why)) => return self.stays(pane, name.as_deref(), &why, say, window, cx),
            // Nothing to go on with, and no other account to have.
            None if again => return,
            None if say == Say::Nothing => return self.switch_account(pane, to, window, cx),
            None => {
                let why = Stays::NoConversation;
                return self.stays(pane, name.as_deref(), &why, say, window, cx);
            }
        };
        self.failover.insert(pane, Phase::Moving { to: name.clone(), say });
        cx.notify();
        let main = self.main_window;
        cx.spawn(async move |this, cx| {
            let checked = cx.background_executor().spawn(async move { check.run() }).await;
            let going = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| {
                    if !ws.moves(pane, was) {
                        return None;
                    }
                    match checked {
                        Ok(it) => {
                            let met = ws.panes.get(&pane)?.limit.met();
                            Some((ws.cover(pane, &it, window, cx)?, met, it))
                        }
                        // Nobody said a word there: nothing is lost with it.
                        Err(Stays::NoConversation) if say == Say::Nothing => {
                            ws.failover.remove(&pane);
                            match again {
                                true => ws.start_over(pane, window, cx),
                                false => ws.switch_account(pane, to.clone(), window, cx),
                            }
                            None
                        }
                        Err(why) => {
                            ws.stays(pane, name.as_deref(), &why, say, window, cx);
                            None
                        }
                    }
                })
            });
            let Ok(Ok(Some(((was, launch), met, it)))) = going else { return };
            let copied = async move {
                it.settle();
                (it.copy(), it)
            };
            let (copied, it) = cx.background_executor().spawn(copied).await;
            let _ = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| {
                    if !ws.moves(pane, was) {
                        return;
                    }
                    let thread = it.thread().clone();
                    // Where it does not say, the one the pane was in.
                    let (folder, here) = (it.folder.clone(), it.folder.is_none());
                    let folder = folder.or_else(|| Some(ws.panes.get(&pane)?.cwd.clone()));
                    let by_itself = say == Say::Continue || again;
                    match copied {
                        Ok(()) => {
                            ws.edit_leaf(pane, |tabs| tabs.set_account(pane, to.as_deref()));
                            let launch = PaneLaunch { account: to, ..launch };
                            let on = thread.clone();
                            let on =
                                Continue { thread: on, say, folder, here, by_itself, fresh: false };
                            ws.put_in_place(pane, launch, on, window, cx);
                            match name {
                                None => ws.hint(pane, "Restarted".to_owned(), false, cx),
                                Some(name) if by_itself => {
                                    ws.await_word(pane, name, thread.agent, cx)
                                }
                                Some(name) => {
                                    ws.hint(pane, format!("Now on {}", inside(&name)), false, cx)
                                }
                            }
                            // Until the session has the new account, a start finds the old one, and
                            // announces the switch again.
                            ws.save_session(move |_, cx| settle_switch(&thread, cx), cx);
                        }
                        Err(why) => {
                            settle_switch(&thread, cx);
                            let say_on = Say::Nothing;
                            let on = Continue {
                                thread,
                                say: say_on,
                                folder,
                                here,
                                by_itself,
                                fresh: false,
                            };
                            ws.put_in_place(pane, launch, on, window, cx);
                            // It is where it was, at its limit too.
                            if let Some(p) = ws.panes.get_mut(&pane) {
                                p.limit.wait_at(met);
                            }
                            let why = Stays::Because(why.to_string());
                            ws.stays(pane, name.as_deref(), &why, say, window, cx);
                        }
                    }
                })
            });
        })
        .detach();
    }

    /// Whether pane `pane`'s conversation can go to account `to`: what is still to be looked up on
    /// the disk, or why not. `None` where it is in none, as far as anyone can tell.
    pub(super) fn check_move(
        &self,
        pane: PaneId,
        to: Option<&str>,
        cx: &App,
    ) -> Option<Result<Check, Stays>> {
        let p = self.panes.get(&pane).filter(|p| p.launch.ssh.is_none())?;
        let (thread, waits) = match (&p.agent.remembered, &p.agent.waits) {
            (Some(thread), _) => (thread.clone(), false),
            (None, waits) => (waits.clone()?, true),
        };
        // An account of another agent's: this one's conversation has no place there. The one the
        // pane has changes nothing for it.
        let theirs =
            to.is_none_or(|id| self.launcher.account_agent(id) == Some(thread.agent.name()));
        if !theirs && to != p.launch.account.as_deref() {
            return None;
        }
        // Without its account a pane runs as System.
        let side_of = |p: &super::Pane| {
            let account = p.launch.account.as_deref().filter(|_| p.account_error.is_none());
            self.launcher.side(thread.agent, account)
        };
        let because = |why: &str| Some(Err(Stays::Because(why.to_owned())));
        let prepare = match self.launcher.prepare_account(to) {
            Ok(prepare) => prepare,
            Err(why) => return because(&why),
        };
        // One that waits stays where the pane's own account keeps it, whether that works or not.
        let from = match waits {
            true => self.launcher.side(thread.agent, p.launch.account.as_deref()),
            false => side_of(p),
        };
        let (Some(from), Some(target)) = (from, self.launcher.side(thread.agent, to)) else {
            return Some(Err(Stays::NoConversation));
        };
        let there = self.panes.iter().any(|(id, p)| {
            *id != pane
                && p.agent.remembered.as_ref() == Some(&thread)
                && side_of(p).as_ref() == Some(&target)
        });
        if there {
            return because("The conversation is open in another pane");
        }
        let works_in = p.view.read(cx).pulse().and_then(|info| info.cwd.as_ref());
        let folders = [Some(&p.cwd).cloned(), works_in.map(PathBuf::from)];
        let folders = folders.into_iter().flatten().collect();
        Some(Ok(Check { thread, from, to: target, folders, prepare }))
    }

    /// How the user knows account `id`; `None` is System.
    pub(super) fn account_label(&self, id: Option<&str>) -> String {
        id.and_then(|id| self.launcher.account_name(id)).unwrap_or(OWN_LOGIN).to_owned()
    }

    /// Whether pane `pane` is still on that way: with the view `was`, nothing else started in it.
    fn moves(&self, pane: PaneId, was: EntityId) -> bool {
        let same = self.panes.get(&pane).is_some_and(|p| p.view.entity_id() == was);
        same && self.moving(pane) && !self.quit.under_way
    }

    /// Whether pane `pane` is between two programs, on its way to another account or at rest.
    pub(super) fn moving(&self, pane: PaneId) -> bool {
        matches!(self.failover.get(&pane), Some(Phase::Moving { .. } | Phase::Resting { .. }))
    }

    /// The agent pane `pane` is on its way with: its place looks no other meanwhile.
    pub(super) fn moving_agent(&self, pane: PaneId) -> Option<&'static AgentDef> {
        let thread = self.panes.get(&pane).filter(|_| self.moving(pane))?.agent.remembered.as_ref();
        agents::find(thread?.agent.name())
    }

    /// Pane `pane`'s program ends; an empty terminal holds its place, which remembers the
    /// conversation of `it`, so a quit now still finds it. The new view, and the pane's picks.
    fn cover(
        &mut self,
        pane: PaneId,
        it: &Move,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(EntityId, PaneLaunch)> {
        let typing = self.has_keys(pane, window, cx);
        self.rest_chat(pane, cx);
        // Its subscription goes with it, so the old shell's end closes nothing.
        let old = self.panes.remove(&pane)?;
        let (launch, cwd) = (old.launch.clone(), old.cwd.clone());
        drop(old);
        self.launcher.ssh_ended(pane);
        self.ssh_panes.remove(&pane);
        let palette = crate::theme::palette(cx);
        let shell = Shell::waiting(cwd, it.thread().clone(), palette);
        self.new_pane(pane, shell, launch.clone(), window, cx);
        self.keep_keys(pane, typing, window, cx);
        cx.notify();
        Some((self.panes.get(&pane)?.view.entity_id(), launch))
    }

    /// Pane `pane`'s agent starts again as it began, in its place and folder: nothing was said in
    /// its conversation yet. Who has the keys keeps them.
    fn start_over(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let typing = self.has_keys(pane, window, cx);
        let agent = self.panes.get(&pane).map(|p| &p.agent);
        let thread = agent.and_then(|a| a.remembered.clone().or_else(|| a.waits.clone()));
        let Some(thread) = thread else { return };
        self.rest_chat(pane, cx);
        // Its subscription goes with it, so the old shell's end closes nothing.
        let Some(old) = self.panes.remove(&pane) else { return };
        let (launch, folder) = (old.launch.clone(), Some(old.cwd.clone()));
        drop(old);
        self.launcher.ssh_ended(pane);
        self.ssh_panes.remove(&pane);
        let on = Continue {
            thread,
            say: Say::Nothing,
            folder,
            here: false,
            by_itself: true,
            fresh: true,
        };
        self.start_pane_on(pane, launch, Some(on), None, window, cx);
        self.keep_keys(pane, typing, window, cx);
        self.hint(pane, "Restarted".to_owned(), false, cx);
        cx.notify();
    }

    /// The way ends: pane `pane` starts with `launch` and goes on with `on`.
    fn put_in_place(
        &mut self,
        pane: PaneId,
        launch: PaneLaunch,
        on: Continue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typing = self.has_keys(pane, window, cx);
        self.start_pane_on(pane, launch, Some(on), None, window, cx);
        self.keep_keys(pane, typing, window, cx);
        cx.notify();
    }

    /// Whether what the user types in the main window goes to pane `pane`.
    pub(super) fn has_keys(&self, pane: PaneId, window: &Window, cx: &App) -> bool {
        let page = self.browser_view_of(pane);
        page.is_some_and(|page| page.read(cx).has_keys(window, cx))
            || (self.panes.get(&pane))
                .is_some_and(|p| p.view.read(cx).focus_handle().is_focused(window))
    }

    /// The pane's new view gets the keys its last one had. Nobody else's: the user may be somewhere
    /// else by now.
    fn keep_keys(&mut self, pane: PaneId, had: bool, window: &mut Window, cx: &mut Context<Self>) {
        if had {
            self.activate(pane, window, cx);
        }
    }

    /// The way of pane `pane` to `to` ends before it began, or back where it was. A switch nobody
    /// picked comes while the user may be elsewhere: that is told as the limit is.
    fn stays(
        &mut self,
        pane: PaneId,
        to: Option<&str>,
        why: &Stays,
        say: Say,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_switch(pane, cx);
        match say {
            Say::Nothing => self.say_stays(pane, to, why, cx),
            Say::Continue => {
                self.promise_queue(pane, cx);
                let title = self.pane_label(pane, cx).to_string();
                let failed = Message::failed(title, could_not(to, why)).pane(pane);
                self.tell_limit(pane, failed, window, cx);
            }
        }
    }

    /// Pane `pane` stays with its account; `to` as [`Phase::Moving`] has it.
    pub(super) fn say_stays(
        &mut self,
        pane: PaneId,
        to: Option<&str>,
        why: &Stays,
        cx: &mut Context<Self>,
    ) {
        let title = self.pane_label(pane, cx).to_string();
        self.say(Message::failed(title, could_not(to, why)).pane(pane), cx);
    }

    /// What lies over pane `pane` while it is on its way.
    pub(super) fn cover_text(&self, pane: PaneId) -> Option<String> {
        match self.failover.get(&pane)? {
            Phase::Moving { to: Some(to), .. } => Some(format!("Switching to {to}\u{2026}")),
            Phase::Moving { to: None, .. } | Phase::Resting { .. } => {
                Some("Restarting\u{2026}".to_owned())
            }
            _ => None,
        }
    }

    /// Whether pane `pane` waits at its plan's limit, or a switch the user did not ask for holds it:
    /// it needs them until its agent works again. One they picked themselves asks nothing more of
    /// them, nor one that goes on once the limit is over.
    pub(super) fn failover_holds(&self, pane: PaneId, cx: &App) -> bool {
        let held = match self.failover.get(&pane) {
            Some(Phase::Moving { say, .. }) => *say == Say::Continue,
            Some(Phase::Counting(_) | Phase::Arriving { .. }) => true,
            Some(Phase::Checking(_) | Phase::Resting { .. }) | None => false,
        };
        let waits = self.panes.get(&pane).is_some_and(|p| p.limit.is_met());
        held || waits && !self.needs_nobody(pane, cx)
    }

    /// Pane `pane`'s agent is gone: a switch nobody picked ends with it, the countdown to one too.
    pub(super) fn switch_over(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        if !self.moving(pane) {
            self.unpromise(pane, cx);
        }
        match self.failover.get(&pane) {
            None | Some(Phase::Moving { say: Say::Nothing, .. } | Phase::Resting { .. }) => {}
            // The account it was to go on under says nothing any more: that is told, if it was not.
            Some(Phase::Arriving { .. }) => {
                let (this, main) = (cx.weak_entity(), self.main_window);
                cx.defer(move |cx| {
                    let _ = main.update(cx, |_, window, cx| {
                        this.update(cx, |ws, cx| {
                            ws.heard_after_switch(pane, &program::gone(), true, window, cx)
                        })
                    });
                });
            }
            Some(_) => self.leave_switch(pane, cx),
        }
    }

    /// Pane `pane` goes to no other account any more: its agent works again or is gone, or the user
    /// has taken over. A switch that was announced is not kept, nor a promise to go on.
    pub(super) fn leave_switch(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        self.unpromise(pane, cx);
        let Some(phase) = self.failover.remove(&pane) else { return };
        let thread = match phase {
            Phase::Checking(stop) | Phase::Counting(Count { stop, .. }) => stop.thread(),
            Phase::Moving { .. } | Phase::Arriving { .. } => {
                self.panes.get(&pane).and_then(|p| p.agent.remembered.clone())
            }
            Phase::Resting { .. } => None,
        };
        if let Some(thread) = thread {
            settle_switch(&thread, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
pub(super) mod tests;
