//! An agent that waits for a command which has gone quiet ([`trunkr_pulse::quiet`]): its row says for
//! how long, its tooltip which command, and its menu and a button under the pointer have the two ways
//! on: the end of that command alone, or of the turn with a word to go on. Never a message or a sound.
//!
//! Looked at with the sweep of the waits, off the UI thread, and only while an agent here has waited
//! for the same command for a while. Which programs are the command's, and what they used, is the
//! system's word ([`trunkr_askpass::peer::command_of`]).

use std::time::Duration;

use gpui::{App, ClickEvent, Context, Div, Stateful, Window, prelude::*};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::PaneId;
use trunkr_pulse::quiet::{self, Programs, Quiet};
use trunkr_pulse::{Agent, Key, Status};
use trunkr_ui::{Align, MenuFamily, MenuItem, chrome, flash_refused, menu_anchor, open_dropdown};

use super::Workspace;
use super::send::Put;
use super::sidebar::row_button;
use crate::icons;

/// How long an agent has waited for a command before its programs are looked at.
const LOOK_AFTER_MS: u64 = 10_000;
/// How much sooner than the agent's word its command may have begun.
const SLACK_MS: u64 = 2_000;
/// How long the agent may take to be at its prompt again after its turn was stopped, and how often
/// that is looked at.
const AT_REST_WITHIN: Duration = Duration::from_secs(10);
const LOOK_AT_REST: Duration = Duration::from_millis(250);

/// The command an agent waits for, and what the looks at it saw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Command {
    text: String,
    /// When the agent said it runs it (ms since the epoch).
    began: u64,
    quiet: Quiet,
}

impl Workspace {
    /// The command that pane `id`'s agent runs right now, and since when: one here, whose programs
    /// can be known, that does not wait on purpose.
    fn command_in(&self, id: PaneId, cx: &App) -> Option<(String, u64)> {
        let p = self.panes.get(&id).filter(|p| p.launch.ssh.is_none())?;
        let view = p.view.read(cx);
        let info = view.pulse()?;
        let runs = info.status == Status::Working && info.key == Some(Key::Shell);
        let command = info.detail.as_deref().filter(|_| runs && !info.needs_approval)?;
        // Of a long one the status has the beginning: what comes after may wait on purpose.
        let waits = match view.chat().and_then(|chat| chat.read(cx).command()) {
            Some(whole) => quiet::waits_by_itself(whole),
            None => quiet::waits_by_itself(command) || command.ends_with('\u{2026}'),
        };
        let began = view.status_at();
        (began != 0 && !waits).then(|| (command.to_owned(), began))
    }

    /// With the sweep: looks at the commands agents have waited for.
    pub(super) fn sweep_quiet(&mut self, cx: &mut Context<Self>) {
        let now = epoch_now_ms();
        let ids: Vec<PaneId> = self.panes.keys().copied().collect();
        let mut looks = Vec::new();
        for id in ids {
            let command = self.command_in(id, cx);
            let Some(p) = self.panes.get_mut(&id) else { continue };
            let Some((text, began)) = command else {
                p.pulse.command = None;
                continue;
            };
            if !p.pulse.command.as_ref().is_some_and(|c| c.began == began && c.text == text) {
                p.pulse.command = Some(Command { text, began, quiet: Quiet::default() });
            }
            let waited = now.saturating_sub(began);
            let root = p.view.read(cx).program_pid(cx).filter(|_| waited >= LOOK_AFTER_MS);
            looks.extend(root.map(|root| (id, p.started, began, root, waited + SLACK_MS)));
        }
        for (id, started, began, root, ago) in looks {
            let look = cx.background_executor().spawn(async move {
                trunkr_askpass::peer::command_of(root, Duration::from_millis(ago))
            });
            cx.spawn(async move |this, cx| {
                let seen = look.await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.panes.get(&id).is_some_and(|p| p.started == started) {
                        ws.looked_at_command(id, began, epoch_now_ms(), seen.as_ref(), cx);
                    }
                });
            })
            .detach();
        }
    }

    /// A look at pane `id`'s command that began at `began` saw these programs.
    fn looked_at_command(
        &mut self,
        id: PaneId,
        began: u64,
        now: u64,
        seen: Option<&Programs>,
        cx: &mut Context<Self>,
    ) {
        let command = self.panes.get_mut(&id).and_then(|p| p.pulse.command.as_mut());
        let Some(command) = command.filter(|command| command.began == began) else { return };
        let was = command.quiet.since(now).is_some();
        command.quiet.look(now, seen);
        // While it stays quiet its row counts the minutes.
        if was || command.quiet.since(now).is_some() {
            cx.notify();
        }
    }

    /// For how long (ms) the command of pane `id`'s agent has been quiet, and which one that is.
    pub(super) fn quiet_of(&self, id: PaneId, cx: &App) -> Option<(u64, &str)> {
        let command = self.panes.get(&id)?.pulse.command.as_ref()?;
        let now = epoch_now_ms();
        let since = command.quiet.since(now)?;
        // The agent went on since the last look.
        let still = self.command_in(id, cx).is_some_and(|(_, began)| began == command.began);
        still.then(|| (now.saturating_sub(since), command.text.as_str()))
    }

    /// The ways on from a quiet command, for the menu of pane `id`.
    pub(super) fn quiet_items(&self, id: PaneId, cx: &Context<Self>) -> Vec<MenuItem> {
        let Some((ms, command)) = self.quiet_of(id, cx) else { return Vec::new() };
        let end = {
            let this = cx.weak_entity();
            MenuItem::item("End the command", move |window, cx| {
                let _ = this.update(cx, |ws, cx| ws.end_command(id, window, cx));
            })
        };
        let end = end.icon(icons::STOP).right(quiet::short(ms)).tip(format!(
            "{command}\nOnly this command ends. The agent hears that it failed and goes on"
        ));
        // An Esc stops these two at once; another agent has its own way.
        let stops = self
            .pulse_of(id, cx)
            .is_some_and(|info| matches!(info.agent, Agent::Claude | Agent::Codex));
        let go_on = stops.then(|| {
            let this = cx.weak_entity();
            let item = MenuItem::item("Stop and go on", move |window, cx| {
                let _ = this.update(cx, |ws, cx| ws.stop_and_go_on(id, window, cx));
            });
            item.icon(icons::PLAY).tip("Stops its turn and tells it to continue")
        });
        std::iter::once(end).chain(go_on).collect()
    }

    /// The button that a row has under the pointer while pane `id`'s command is quiet: those ways on.
    pub(super) fn quiet_button(&self, id: PaneId, cx: &Context<Self>) -> Option<Stateful<Div>> {
        self.quiet_of(id, cx)?;
        let button = row_button(("pane-row-quiet", id), icons::STOP, chrome(cx));
        let button = button
            .debug_selector(move || format!("pane-row-quiet-{id}"))
            .child(menu_anchor(Align::Left))
            .on_click(cx.listener(move |ws, e: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let items = ws.quiet_items(id, cx);
                if !items.is_empty() {
                    open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
                }
            }));
        Some(button)
    }

    /// Ends the programs of pane `id`'s command as the last look saw them.
    fn end_command(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let quiet = self.quiet_of(id, cx).is_some();
        let command = self.panes.get(&id).and_then(|p| p.pulse.command.as_ref());
        let Some(command) = command.filter(|_| quiet) else {
            return flash_refused(window, cx, "It goes on already");
        };
        let programs = command.quiet.programs();
        let end =
            cx.background_executor().spawn(async move { trunkr_askpass::peer::end(&programs) });
        cx.spawn_in(window, async move |_, cx| {
            if end.await == 0 {
                let _ = cx.update(|window, cx| flash_refused(window, cx, "It has ended already"));
            }
        })
        .detach();
    }

    /// Stops the turn of pane `id`'s agent, and tells it to continue once it is at its prompt. Words
    /// of the user's that wait there are neither sent nor written into.
    fn stop_and_go_on(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if self.quiet_of(id, cx).is_none() {
            return flash_refused(window, cx, "It goes on already");
        }
        let Some(p) = self.panes.get(&id) else { return };
        let started = p.started;
        p.view.clone().update(cx, |view, cx| view.stop_turn(cx));
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..AT_REST_WITHIN.as_millis() / LOOK_AT_REST.as_millis() {
                cx.background_executor().timer(LOOK_AT_REST).await;
                let told = this.update_in(cx, |ws, window, cx| {
                    let Some(p) = ws.panes.get(&id).filter(|p| p.started == started) else {
                        return true;
                    };
                    let view = p.view.read(cx);
                    if view.pulse().is_some_and(|info| info.status == Status::Working) {
                        return false;
                    }
                    if view.has_draft() {
                        flash_refused(window, cx, "Stopped. Your own words wait in its prompt");
                        return true;
                    }
                    ws.deliver(id, "Continue", Put::Send, window, cx).is_ok()
                });
                if told.unwrap_or(true) {
                    return;
                }
            }
            let _ = this.update_in(cx, |_, window, cx| {
                flash_refused(window, cx, "It did not stop. Look at its pane")
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests;
