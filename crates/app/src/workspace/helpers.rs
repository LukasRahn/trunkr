//! More work for a pane an agent started, and its end (#761): `send_to_pane` types a message into
//! its agent's prompt (`send::send_line`: typed at its own prompt
//! and sent, queued while it works), `wait_for_pane` answers once it is done, needs the user or
//! has ended. Pull only: nothing is pushed into the asking agent's own prompt, it asks when it
//! wants to know. A pane it did not start gets a card first; one that waits for the user is not
//! sent to, its question being theirs; and nothing is typed while the user may be typing there.

use std::time::{Duration, Instant};

use gpui::{Context, Window};
use trunkr_core::agent_tools::Outcome;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::{PaneId, starter_of};
use trunkr_pulse::wait::{WaitKind, wait_kind_of};
use trunkr_pulse::{Key, PulseInfo, Status};

use super::Workspace;
use super::send::{Sent, send_line};
use crate::agent_tools::Reply;

/// How often a send or a wait looks again.
const TICK: Duration = Duration::from_millis(250);
/// The user typed into the pane this recently: they may still be at it.
const TYPING_MS: u64 = 3000;

pub(super) const NEEDS_YOU: &str = "Not sent: the pane waits for the user (a question or a permission \
    prompt). That is theirs to answer.";
const NO_BRIEF_YET: &str = "Not sent: the pane's agent has not got its brief yet. wait_for_pane \
    waits for it.";
const USER_TYPING: &str = "Not sent: the user is typing in that pane, or text waits unsent in its \
    prompt. The user sends or clears it first.";
const NOT_YOURS: &str =
    "is not one you started with hand_off or run_in_pane, or it is the user's by now";
pub(super) const NO_AGENT: &str = "Not sent: no Claude Code agent of this computer runs in that \
    pane (an SSH pane, a shell or another agent is not typed into).";
const AGAIN: &str = "Not sent: a pane started again meanwhile, or is no longer yours.";
const USERS_TASK: &str = "Not sent: the user gave that pane a task of their own meanwhile. \
    Sending again asks them first.";

/// Where a helper is, as a wait answers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    Done,
    NeedsYou(WaitKind),
    AtLimit,
    Gone,
}

/// What a wait answers for a pane whose status is `info`, which came at `status_at` (ms since the
/// epoch), its agent last sent to at `sent`: `None` while it works, or while the only Done or
/// question there is from before that message. An end counts whenever it came.
fn helper_state(info: Option<&PulseInfo>, status_at: u64, sent: u64) -> Option<Ended> {
    let info = info?;
    if info.status == Status::Exited || info.key == Some(Key::Idle) {
        return Some(Ended::Gone);
    }
    if status_at < sent {
        return None;
    }
    if let Some(kind) = wait_kind_of(Some(info)) {
        return Some(Ended::NeedsYou(kind));
    }
    (info.status == Status::Done).then_some(Ended::Done)
}

/// The wait's answer about pane `name`; `reads`: `read_output` shows the asking agent that pane.
fn state_text(name: &str, state: Ended, reads: bool) -> String {
    match state {
        Ended::Done if reads => {
            format!("Pane \"{name}\" is done. read_output shows what it wrote.")
        }
        Ended::Done => format!("Pane \"{name}\" is done."),
        Ended::NeedsYou(WaitKind::Approval) => {
            format!("Pane \"{name}\" waits for the user to allow something. That is theirs.")
        }
        Ended::NeedsYou(WaitKind::Input) => {
            format!("Pane \"{name}\" waits for the user's answer. That is theirs to give.")
        }
        Ended::AtLimit => {
            format!("Pane \"{name}\" stopped at its plan's limit, not done. The user sees it.")
        }
        Ended::Gone => format!("Pane \"{name}\" has ended."),
    }
}

/// Whether the user may be at a pane's prompt: text of theirs waits there (`draft`, no Enter took
/// it), or they pressed a key there at `typed` (ms since the epoch, 0: never) within
/// [`TYPING_MS`] of `now`.
fn user_drafting(draft: bool, typed: u64, now: u64) -> bool {
    draft || typed != 0 && now.saturating_sub(typed) < TYPING_MS
}

/// What the asking agent hears of a send to pane `name`.
fn sent_outcome(name: &str, sent: &Sent) -> Outcome {
    match sent {
        Sent::Typed => Outcome::ok(format!("Sent to pane \"{name}\".")),
        Sent::Queued(_) => Outcome::ok(format!(
            "Queued for pane \"{name}\": its agent is at work and gets it once its turn ends. \
             If the user gives that pane a task of their own first, it is taken back; sending \
             again asks them."
        )),
        Sent::NoAgent => Outcome::error(NO_AGENT),
        Sent::NoPrompt => Outcome::error("Not sent: Claude's prompt is not on screen there."),
        Sent::NotQueued => Outcome::error("Not sent: its prompt queue refused it."),
        Sent::NotSubmitted => Outcome::error(
            "Not sent: the agent moved on, the user typed, or its prompt did not show the text, \
            before the Enter; the text waits there.",
        ),
    }
}

impl Workspace {
    /// Types `line` into pane `target`'s agent for pane `pane`, once the user is not typing
    /// there, until `until`; the call hears what came of it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn send_to_helper(
        &mut self,
        pane: PaneId,
        target: PaneId,
        name: String,
        line: String,
        until: Instant,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(main) = self.main_window.downcast::<Workspace>() else {
            let _ = reply.try_send(Outcome::error(trunkr_core::agent_tools::UNREACHABLE));
            return;
        };
        // Both panes as they are now: a session started in either since gets nothing of this one.
        let born = (self.born(pane), self.born(target));
        let own = self.started_by_pane(pane, target);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = loop {
                let step = this.update(cx, |ws, cx| {
                    let same = (ws.born(pane), ws.born(target)) == born;
                    if !same || own && !ws.started_by_pane(pane, target) {
                        Err(AGAIN)
                    } else if own && !ws.sends_freely(pane, target) {
                        // Their own prompt went in while this waited for their typing (#778).
                        Err(USERS_TASK)
                    } else {
                        ws.send_step(target, cx)
                    }
                });
                let Ok(step) = step else { return };
                match step {
                    Err(why) => break Outcome::error(why),
                    Ok(true) if Instant::now() < until => {
                        cx.background_executor().timer(TICK).await;
                    }
                    Ok(true) => break Outcome::error(USER_TYPING),
                    Ok(false) => {
                        // An agent's words: the Enter goes only once Claude's prompt shows them.
                        let sent = send_line(main, target, &line, true, cx).await;
                        if matches!(sent, Sent::Typed | Sent::Queued(_)) {
                            let _ = this.update(cx, |ws, cx| {
                                ws.mark_sent(pane, target, &sent);
                                // Its menu and its tooltip count the waiting line at once.
                                ws.refresh_queue(target, cx);
                            });
                        }
                        break sent_outcome(&name, &sent);
                    }
                }
            };
            let _ = reply.try_send(outcome);
        })
        .detach();
    }

    /// Whether a line may go to pane `target` now (`Ok(false)`), waits while the user may be
    /// typing there (`Ok(true)`), or goes not at all, and why.
    fn send_step(&self, target: PaneId, cx: &gpui::App) -> Result<bool, &'static str> {
        let view = self.panes.get(&target).ok_or("Not sent: the pane is gone.")?.view.read(cx);
        if wait_kind_of(view.pulse()).is_some() {
            return Err(NEEDS_YOU);
        }
        if self.brief_pending(target) {
            return Err(NO_BRIEF_YET);
        }
        let typed = self.typed_at.get(&target).copied().unwrap_or(0);
        Ok(user_drafting(view.has_draft(), typed, epoch_now_ms()))
    }

    /// When pane `id`'s shell (its session) started; `None` for a pane that is no terminal.
    fn born(&self, id: PaneId) -> Option<Instant> {
        self.panes.get(&id).map(|p| p.started)
    }

    /// `wait_for_pane`: the answer once pane `wanted`, which pane `pane` started, is done, needs
    /// the user or has ended, or at `until`. Never a card.
    pub(super) fn wait_for_pane(
        &mut self,
        pane: PaneId,
        wanted: &str,
        until: Instant,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (target, name) = match self.tab_pane_named(pane, wanted, cx) {
            Ok(found) => found,
            Err(why) => return self.refuse(pane, &reply, why),
        };
        if !self.waits_for(pane, target) {
            let why = format!("Pane \"{name}\" {NOT_YOURS}: it is not waited for.");
            return self.refuse(pane, &reply, why);
        }
        self.launcher.tool_answered(pane);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = loop {
                let Ok((state, heard, reads)) = this.update(cx, |ws, cx| {
                    let heard =
                        ws.panes.get(&target).is_some_and(|p| p.view.read(cx).pulse().is_some());
                    let reads = ws.started_by_pane(pane, target);
                    (ws.helper_state_of(pane, target, cx), heard, reads)
                }) else {
                    return;
                };
                match state {
                    Some(state) => break Outcome::ok(state_text(&name, state, reads)),
                    // A plain command reports nothing: no wait can tell its end.
                    None if Instant::now() >= until && !heard => {
                        let read = "read_output shows where it is.";
                        break Outcome::ok(format!(
                            "No agent reports from pane \"{name}\": {read}"
                        ));
                    }
                    None if Instant::now() >= until => {
                        let more = "wait_for_pane again waits longer.";
                        break Outcome::ok(format!("Pane \"{name}\" is still at work. {more}"));
                    }
                    None => cx.background_executor().timer(TICK).await,
                }
            };
            let _ = reply.try_send(outcome);
        })
        .detach();
    }

    /// Where pane `target`, which pane `pane` started, is now: gone once it closed, or is no
    /// longer its (either pane started again, the user took it over).
    fn helper_state_of(&self, pane: PaneId, target: PaneId, cx: &gpui::App) -> Option<Ended> {
        let Some(p) = self.panes.get(&target).filter(|_| self.waits_for(pane, target)) else {
            return Some(Ended::Gone);
        };
        if p.limit.is_met() && !self.failover.contains_key(&target) {
            return Some(Ended::AtLimit);
        }
        let sent = self.started.get(&target).filter(|s| s.by == pane).map_or(0, |s| s.sent);
        let view = p.view.read(cx);
        helper_state(view.pulse(), view.status_at(), sent)
    }

    /// Whether pane `pane`'s agent started pane `target` and it is still its.
    pub(super) fn started_by_pane(&self, pane: PaneId, target: PaneId) -> bool {
        self.started.get(&target).is_some_and(|s| s.by == pane)
    }

    /// Whether pane `pane`'s agent may wait for pane `target`: it started it, in this run of the app or
    /// in one before, which the saved tab says ([`Self::in_reach`]), and the user did not take it over.
    /// The saved tab is a line of the config, which any program can write: no more than a wait comes of
    /// it. A message asks on a card, and what the pane wrote is not read.
    pub(super) fn waits_for(&self, pane: PaneId, target: PaneId) -> bool {
        let taken = self.started.contains_key(&target) || self.typed_at.contains_key(&target);
        let before = || !taken && self.leaf(target).and_then(starter_of) == Some(pane);
        self.started_by_pane(pane, target) || before()
    }

    /// Pane `pane`'s agent just sent pane `target` a message: a wait counts what came after it,
    /// and one that waits in its queue is taken back if the user gives it a task of their own.
    fn mark_sent(&mut self, pane: PaneId, target: PaneId, sent: &Sent) {
        if let Some(s) = self.started.get_mut(&target).filter(|s| s.by == pane) {
            s.sent = epoch_now_ms();
            if let Sent::Queued(entry) = sent {
                s.queued.push(entry.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(status: Status, key: Key) -> PulseInfo {
        PulseInfo { status, key: Some(key), ..PulseInfo::default() }
    }

    /// Acceptance: a wait answers done, needs you or ended, and only for what came after the
    /// agent's message; an end whenever it came.
    #[test]
    fn a_wait_answers_done_needs_you_or_ended_after_the_message() {
        let done = info(Status::Done, Key::Done);
        assert_eq!(helper_state(Some(&done), 200, 100), Some(Ended::Done));
        assert_eq!(helper_state(Some(&done), 50, 100), None, "the turn before the message");
        assert_eq!(helper_state(Some(&info(Status::Working, Key::Editing)), 200, 0), None);
        let input = info(Status::Waiting, Key::Input);
        assert_eq!(helper_state(Some(&input), 200, 100), Some(Ended::NeedsYou(WaitKind::Input)));
        let approval = PulseInfo { needs_approval: true, ..info(Status::Working, Key::Shell) };
        assert_eq!(helper_state(Some(&approval), 1, 0), Some(Ended::NeedsYou(WaitKind::Approval)));
        let exited = PulseInfo { status: Status::Exited, ..PulseInfo::default() };
        assert_eq!(helper_state(Some(&exited), 1, 100), Some(Ended::Gone));
        assert_eq!(helper_state(Some(&info(Status::Idle, Key::Idle)), 1, 100), Some(Ended::Gone));
        // Started, not yet heard from, or at its prompt with no turn done: it is not done.
        assert_eq!(helper_state(None, 0, 0), None);
        assert_eq!(helper_state(Some(&info(Status::Idle, Key::Ready)), 200, 100), None);
        for state in [Ended::Done, Ended::NeedsYou(WaitKind::Input), Ended::AtLimit, Ended::Gone] {
            assert!(state_text("Review", state, true).contains("\"Review\""));
        }
    }

    /// Acceptance: a message waits while the user types in the pane, and while text of theirs
    /// waits in its prompt, however long ago they typed it.
    #[test]
    fn a_message_waits_while_the_user_may_be_typing() {
        assert!(!user_drafting(false, 0, 10_000), "never typed there");
        assert!(user_drafting(false, 9_000, 10_000), "a key a second ago");
        assert!(user_drafting(true, 5_000, 600_000), "their words wait unsent");
        assert!(
            !user_drafting(false, 5_000, 60_000),
            "sent, or a key that typed nothing, long ago"
        );
    }

    #[test]
    fn every_way_a_send_goes_is_said() {
        let ok = [Sent::Typed, Sent::Queued("q".into())];
        for sent in ok {
            assert!(!sent_outcome("Review", &sent).is_error, "{sent:?}");
        }
        for sent in [Sent::NoAgent, Sent::NoPrompt, Sent::NotQueued, Sent::NotSubmitted] {
            assert!(sent_outcome("Review", &sent).is_error, "{sent:?}");
        }
    }
}
