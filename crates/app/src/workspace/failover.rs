//! A pane goes on under another account of its agent, with its conversation: the pick in the pane's
//! menu ([`super::accounts`]) and every other switch are [`Workspace::move_pane`].
//!
//! An account is the environment a shell starts with, so the pane's program ends and another one
//! starts in its place. Nothing ends before it is known that the conversation can go along; then the
//! pane is covered while the agent's last rows reach the disk and the files are copied
//! ([`trunkr_pulse::carry`]), and only then the pane belongs to the new account. When the copy
//! fails, it goes on where it was, so there is always an agent in it. A quit in between waits for
//! nothing: the old files are only read, and the pane is saved under the account whose files are
//! whole.

use std::fmt;
use std::path::PathBuf;

use gpui::{App, Context, EntityId, Window};
use trunkr_core::agents;
use trunkr_core::layout::PaneId;
use trunkr_core::shell::PaneLaunch;
use trunkr_pulse::accounts::Prepare;
pub(super) use trunkr_pulse::agent_session::Say;
use trunkr_pulse::agent_session::{Thread, move_lines};
use trunkr_pulse::carry::{Move, Refused, Side};

use super::{Message, Workspace};
use crate::launch::Launch;
use crate::pane::Shell;

/// A pane's way to another account.
pub(super) enum Phase {
    /// To `to`, from the first look whether it can go until its program starts there.
    Moving { to: String, say: Say },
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
}

impl Continue {
    /// `launch` starts the agent with the conversation, and nothing else: a command the pane holds
    /// back waits no longer, and what it starts beside the agent ran already. Not without the
    /// account: the shell says so, and nothing is typed.
    pub(super) fn apply(self, launch: &mut Launch) -> Option<Thread> {
        let def = agents::find(self.thread.agent.name()).filter(|_| launch.account_error.is_none());
        launch.lines = move_lines(def?, &launch.lines, &self.thread.id, self.say)?;
        launch.held = None;
        if let Some(folder) = self.folder {
            launch.spec.cwd = folder;
        }
        Some(self.thread)
    }
}

impl Workspace {
    /// Pane `pane`'s agent starts again under account `to` (`None`: System) and goes on with its
    /// conversation; `say` is what it hears there. The pane keeps its place, name, colour, size and
    /// queued prompts. Where the conversation cannot go along nothing ends, and a message says why.
    /// Without one the pane just restarts under the account. Not a pane that runs on a server, nor
    /// one that is on its way already.
    pub(super) fn move_pane(
        &mut self,
        pane: PaneId,
        to: Option<String>,
        say: Say,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panes.get(&pane).filter(|p| p.launch.ssh.is_none()) else { return };
        if self.failover.contains_key(&pane) || self.quit.under_way {
            return;
        }
        let was = p.view.entity_id();
        let name = self.account_label(to.as_deref());
        let Some(check) = self.check_move(pane, to.as_deref(), cx) else {
            return self.switch_account(pane, to, window, cx);
        };
        let check = match check {
            Ok(check) => check,
            Err(why) => return self.say_stays(pane, &name, &why, cx),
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
                        Ok(it) => Some((ws.cover(pane, &it, window, cx)?, it)),
                        Err(why) => {
                            ws.failover.remove(&pane);
                            cx.notify();
                            // Nobody said a word there: nothing is lost with it.
                            if why == Stays::NoConversation && say == Say::Nothing {
                                ws.switch_account(pane, to.clone(), window, cx);
                            } else {
                                ws.say_stays(pane, &name, &why, cx);
                            }
                            None
                        }
                    }
                })
            });
            let Ok(Ok(Some(((was, launch), it)))) = going else { return };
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
                    let (thread, folder) = (it.thread().clone(), it.folder.clone());
                    match copied {
                        Ok(()) => {
                            ws.edit_leaf(pane, |tabs| tabs.set_account(pane, to.as_deref()));
                            let launch = PaneLaunch { account: to, ..launch };
                            let on = Continue { thread, say, folder };
                            ws.put_in_place(pane, launch, on, window, cx);
                            if say == Say::Nothing {
                                ws.hint(pane, format!("Now on {name}"), false, cx);
                            }
                        }
                        Err(why) => {
                            let on = Continue { thread, say: Say::Nothing, folder };
                            ws.put_in_place(pane, launch, on, window, cx);
                            ws.say_stays(pane, &name, &Stays::Because(why.to_string()), cx);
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
        let thread = p.agent.remembered.clone()?;
        // An account of another agent's: this one's conversation has no place there.
        let theirs =
            to.is_none_or(|id| self.launcher.account_agent(id) == Some(thread.agent.name()));
        if !theirs {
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
        let (Some(from), Some(target)) = (side_of(p), self.launcher.side(thread.agent, to)) else {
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
        id.and_then(|id| self.launcher.account_name(id)).unwrap_or("System").to_owned()
    }

    /// Whether pane `pane` is still on that way: with the view `was`, nothing else started in it.
    fn moves(&self, pane: PaneId, was: EntityId) -> bool {
        let same = self.panes.get(&pane).is_some_and(|p| p.view.entity_id() == was);
        same && self.failover.contains_key(&pane) && !self.quit.under_way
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
        self.start_pane_on(pane, launch, Some(on), window, cx);
        self.keep_keys(pane, typing, window, cx);
        cx.notify();
    }

    /// Whether what the user types in the main window goes to pane `pane`.
    fn has_keys(&self, pane: PaneId, window: &Window, cx: &App) -> bool {
        self.panes.get(&pane).is_some_and(|p| p.view.read(cx).focus_handle().is_focused(window))
    }

    /// The pane's new view gets the keys its last one had. Nobody else's: the user may be somewhere
    /// else by now.
    fn keep_keys(&mut self, pane: PaneId, had: bool, window: &mut Window, cx: &mut Context<Self>) {
        if had {
            self.activate(pane, window, cx);
        }
    }

    /// Pane `pane` stays with its account.
    pub(super) fn say_stays(
        &mut self,
        pane: PaneId,
        to: &str,
        why: &Stays,
        cx: &mut Context<Self>,
    ) {
        let line = format!("Could not switch to {to}: {why}");
        self.say(Message::failed(self.pane_label(pane, cx).to_string(), line).pane(pane), cx);
    }

    /// What lies over pane `pane` while it is on its way.
    pub(super) fn cover_text(&self, pane: PaneId) -> Option<String> {
        let Phase::Moving { to, .. } = self.failover.get(&pane)?;
        Some(format!("Switching to {to}\u{2026}"))
    }

    /// Whether pane `pane` waits at its plan's limit, or a switch the user did not ask for holds it:
    /// it needs them until its agent works again. One they picked themselves asks nothing more of
    /// them.
    pub(super) fn failover_holds(&self, pane: PaneId) -> bool {
        self.panes.get(&pane).is_some_and(|p| p.limit.is_met())
            || matches!(self.failover.get(&pane), Some(Phase::Moving { say: Say::Continue, .. }))
    }
}

#[cfg(test)]
pub(super) mod tests;
