//! An agent that waits at its plan's limit goes on once that is over, where the user said so: with
//! one click on the line under its pane ("Continue at 18:00"), or with "Always" on that line for
//! every agent from then on. It hears "Continue" in its own conversation, at its prompt or in its
//! chat; one whose prompt nobody can tell on the screen starts again with the conversation and that
//! word. While every account is full and another one has room first, it goes on there, the way a
//! switch goes ([`super`]).
//!
//! A promise outlives the app. One whose time came while the app was closed or the computer slept
//! counts a few seconds more, so that the user can still stop it. It is off once the agent works
//! again or ends, and when the user picks another account or begins another conversation. The user's
//! own words in the prompt are never sent along: then a message says that it did not go on.
//!
//! Some go on by themselves: OpenCode tries again, a chat sends what waits in it, and Claude Code
//! can say on its screen that it will. Nothing is offered there. That a chat does is kept as a
//! promise too: what waits in it is the user's to send after a restart, and this lets it go.

use std::time::Duration;

use gpui::{AnyElement, App, Context, Div, Entity, Window, div, prelude::*, px};
use serde_json::json;
use trunkr_core::agents::find;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::PaneId;
use trunkr_pulse::Agent;
use trunkr_pulse::account_card::time_label;
use trunkr_pulse::agent_session::{Say, Thread};
use trunkr_pulse::come_back::GoOn;
use trunkr_pulse::failover::{Pending, Promise};
use trunkr_pulse::limits::Hit;
use trunkr_pulse::usage::days::agent_time;
use trunkr_ui::{
    Align, Button, ButtonVariant, Checkbox, MenuFamily, Size, Tip, menu_anchor, open_dropdown,
};

use super::super::super::parts::Part;
use super::super::super::send::{Sent, send_line};
use super::super::super::{Message, Workspace};
use super::{BAR, LINE, Phase, Stop, agent_name, bar};
use crate::agents;
use crate::chat_pane::ChatView;
use crate::config::{set_setting, setting};

/// The setting: every agent that stops at a limit goes on by itself.
pub(in crate::workspace) const ALWAYS: &str = "continueAtReset";

const SECOND: u64 = 1_000;
const MINUTE: u64 = 60 * SECOND;
/// It is told a little after the reset: clocks differ, and one that goes on by itself does first.
const MARGIN: u64 = trunkr_chat::talk::MARGIN;
/// From here on a promise is late, and counts [`LATE_COUNT`] more before it is kept.
const LATE: u64 = 2 * MINUTE;
const LATE_COUNT: u64 = 10 * SECOND;
/// How long its prompt may take to come up, as after a start of the app.
const TRIES: u64 = MINUTE;
const TRY: Duration = Duration::from_secs(3);
/// How long it may take until it works.
const WORD: u64 = 30 * SECOND;
/// The last minute counts in seconds; before it the clock is looked at this often.
const COARSE: u64 = 30 * SECOND;

/// What the agent hears.
const WORDS: &str = "Continue";

/// What the user promised the agent of a pane.
#[derive(Clone, Debug)]
pub(in crate::workspace) struct GoesOn {
    waits: Pending,
    /// When there is room again (ms).
    at: u64,
    /// When it is told.
    due: u64,
    /// It hears what waits in its chat.
    queue: bool,
    /// It hears the word where nothing waits there: the user said that it goes on, not only that this
    /// goes out.
    word: bool,
    step: Step,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Waits,
    /// Its time has come; since when it is tried.
    Tries(u64),
    /// It was told, and has not worked yet.
    Told(u64),
}

/// What the line under a pane says of its agent's limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Line {
    /// It waits; `offer`: when it could go on. `None`: nobody knows, or it goes on by itself.
    /// `queue`: what waits in its chat goes out then.
    Waits { text: String, offer: Option<String>, queue: bool },
    /// The user said that it goes on then.
    Promised { text: String },
    /// It is being told.
    Now,
    /// The limit is over, and nobody told the agent.
    Over,
}

/// The wall clock (ms), which a test moves with its executor.
fn now_ms(cx: &App) -> u64 {
    let ahead = cx.background_executor().now().saturating_duration_since(std::time::Instant::now());
    #[cfg(test)]
    let ahead = ahead + tests::SKIPPED.get();
    epoch_now_ms() + ahead.as_millis() as u64
}

/// "18:00", "Fri 18:00".
fn time(at: u64, now: u64) -> String {
    time_label(at as f64, now as f64).unwrap_or_default()
}

/// "in 2 h 14 min", in the last minute "in 42 s".
fn time_left(ms: u64) -> String {
    if ms <= MINUTE {
        return format!("in {} s", ms.div_ceil(SECOND));
    }
    // Rounded up: the time it names is not over before it is.
    format!("in {}", agent_time((ms.div_ceil(MINUTE) * MINUTE) as f64))
}

impl Workspace {
    /// Whether every agent goes on by itself after a limit.
    fn always(cx: &App) -> bool {
        setting(cx, ALWAYS, false)
    }

    /// When the agent of pane `pane`, which waits at its limit, has room again as far as anybody
    /// knows: on its own account, or while all are full on the first of them.
    fn room_at(&self, pane: PaneId, cx: &App) -> Option<u64> {
        let own = self.panes.get(&pane)?.limit.met()?;
        let agent = self.accounts_agent(pane, cx).and_then(find).map(|def| def.id);
        let switches =
            agent.filter(|id| Agent::from_name(id).is_some_and(|agent| self.switches(agent, cx)));
        let first = switches.and_then(|id| agents::first_room(id, cx)).flatten();
        own.into_iter().chain(first).min()
    }

    /// Whether the agent of pane `pane` goes on after its limit without a word of ours.
    fn goes_on_itself(&self, pane: PaneId, cx: &App) -> bool {
        if let Some(chat) = self.chat_in(pane, cx) {
            return chat.read(cx).queue_goes_on();
        }
        let id = self.agent_of(pane, cx).map(|def| def.id);
        let view = || self.panes.get(&pane).map(|p| p.view.read(cx));
        id == Some(Agent::OpenCode.name())
            || id == Some(Agent::Claude.name())
                && view().is_some_and(|view| view.claude_goes_on_itself())
    }

    /// Whether something waits to be sent in the chat of pane `pane`.
    fn waits_in_chat(&self, pane: PaneId, cx: &App) -> bool {
        self.chat_in(pane, cx).is_some_and(|chat| chat.read(cx).has_queue())
    }

    /// What pane `pane`'s agent goes on by. That what waits in its chat goes out is nothing once the
    /// user took it back, unless every agent goes on.
    fn promise_of(&self, pane: PaneId, cx: &App) -> Option<&GoesOn> {
        let goes = self.panes.get(&pane)?.limit.goes_on.as_ref()?;
        (goes.word || self.waits_in_chat(pane, cx) || Self::always(cx)).then_some(goes)
    }

    /// Whether pane `pane`'s agent, which waits at its limit, waits for nobody: the user said that it
    /// goes on, or it does by itself.
    pub(in crate::workspace) fn needs_nobody(&self, pane: PaneId, cx: &App) -> bool {
        let Some(p) = self.panes.get(&pane) else { return false };
        self.promise_of(pane, cx).is_some()
            || p.limit.met().flatten().is_some() && self.goes_on_itself(pane, cx)
    }

    /// Whether an agent goes on by the user's word within `ms`.
    pub(in crate::workspace) fn goes_on_within(&self, ms: u64, cx: &App) -> bool {
        let until = now_ms(cx) + ms;
        self.panes.values().any(|p| p.limit.goes_on.as_ref().is_some_and(|goes| goes.due < until))
    }

    /// The agent of pane `pane` goes on once there is room again, or now if there is. `false`: it
    /// waits at no limit, or nobody knows until when.
    pub(in crate::workspace) fn promise_to_go_on(
        &mut self,
        pane: PaneId,
        cx: &mut Context<Self>,
    ) -> bool {
        let promised = self.room_at(pane, cx).is_some_and(|at| self.promise(pane, at, false, cx));
        // What waits in its chat goes first.
        self.promise_queue(pane, cx);
        promised
    }

    /// The agent of pane `pane` goes on `at`: with the word, or if only the `queue` is promised with what
    /// waits in its chat.
    fn promise(&mut self, pane: PaneId, at: u64, queue: bool, cx: &mut Context<Self>) -> bool {
        let now = now_ms(cx);
        let agent = self.accounts_agent(pane, cx).and_then(Agent::from_name);
        let from = agent.and_then(|agent| self.plan_of(pane, agent));
        let Some(p) = self.panes.get_mut(&pane) else { return false };
        let thread = p.agent.remembered.clone().or_else(|| p.agent.waits.clone());
        let Some((thread, from)) = thread.zip(from) else { return false };
        let event = p.limit.event.clone().unwrap_or_default();
        let waits = Pending { thread, from, event, provider: None };
        let due = if at > now { at + MARGIN } else { now };
        let word = !queue;
        agents::promise(Promise { waits: waits.clone(), at, queue, word }, cx);
        p.limit.goes_on = Some(GoesOn { waits, at, due, queue, word, step: Step::Waits });
        self.watch_limit(pane, cx);
        cx.notify();
        true
    }

    /// The promise to pane `pane`'s agent is kept, or off.
    pub(in crate::workspace) fn unpromise(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let goes = self.panes.get_mut(&pane).and_then(|p| p.limit.goes_on.take());
        if let Some(goes) = goes {
            agents::unpromise(&goes.waits.thread, cx);
            cx.notify();
        }
    }

    /// The promise to pane `pane`'s agent, for when the pane comes back that closes now.
    pub(in crate::workspace) fn promised_to(&self, pane: PaneId) -> Option<Promise> {
        let goes = self.panes.get(&pane)?.limit.goes_on.clone()?;
        let GoesOn { waits, at, queue, word, .. } = goes;
        Some(Promise { waits, at, queue, word })
    }

    /// The pane `promise` was made to comes back, and it holds as before. Not once its time went by:
    /// nobody expects an agent to set to work then.
    pub(in crate::workspace) fn promise_again(promise: Promise, cx: &mut App) {
        if promise.at > now_ms(cx) {
            agents::promise(promise, cx);
        }
    }

    /// Pane `pane` is in the conversation `thread` now: what was promised to another one is off.
    pub(in crate::workspace) fn promise_is_for(
        &mut self,
        pane: PaneId,
        thread: &Thread,
        cx: &mut Context<Self>,
    ) {
        let goes = self.panes.get(&pane).and_then(|p| p.limit.goes_on.as_ref());
        if goes.is_some_and(|goes| goes.waits.thread != *thread) {
            self.unpromise(pane, cx);
        }
    }

    /// Pane `pane` waits at its limit from here on: it goes on by itself if it always does. Whether
    /// it does.
    pub(super) fn promise_always(&mut self, pane: PaneId, cx: &mut Context<Self>) -> bool {
        self.watch_limit(pane, cx);
        let ahead = self.room_at(pane, cx).is_some_and(|at| at > now_ms(cx));
        let itself = ahead && self.goes_on_itself(pane, cx) && self.chat_in(pane, cx).is_some();
        if itself {
            // It says so itself, on its own account.
            let own = self.panes.get(&pane).and_then(|p| p.limit.met()).flatten();
            if let Some(own) = own {
                self.promise(pane, own, true, cx);
            }
            return false;
        }
        ahead && Self::always(cx) && self.promise_to_go_on(pane, cx)
    }

    /// What waits in the chat of pane `pane` changed. Where that goes out by itself once the limit is
    /// over it is promised from then on, as what waited there when the limit was met. So it is where
    /// the user said before that the agent goes on.
    pub(in crate::workspace) fn promise_queue(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let own = self.panes.get(&pane).and_then(|p| p.limit.met()).flatten();
        let Some(own) = own.filter(|&at| at > now_ms(cx)) else { return };
        // One that is on its way to another account takes it along.
        let goes = !self.failover.contains_key(&pane) && self.goes_on_itself(pane, cx);
        if !goes || self.chat_in(pane, cx).is_none() {
            return;
        }
        match self.panes.get_mut(&pane).and_then(|p| p.limit.goes_on.as_mut()) {
            None => _ = self.promise(pane, own, true, cx),
            Some(goes) if !goes.queue => {
                goes.queue = true;
                if let Some(promise) = self.promised_to(pane) {
                    agents::promise(promise, cx);
                }
            }
            Some(_) => {}
        }
    }

    /// The Cancel of what the user promised pane `pane`'s agent. What waits in its chat still goes out
    /// where that does so by itself: the line says so then.
    fn cancel_promise(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        self.unpromise(pane, cx);
        self.promise_queue(pane, cx);
    }

    /// "Continues at 18:00", of a pane whose agent goes on without the user.
    pub(in crate::workspace) fn promise_line(&self, pane: PaneId, cx: &App) -> Option<String> {
        let limit = &self.panes.get(&pane)?.limit;
        let own = || limit.met().flatten().filter(|_| self.goes_on_itself(pane, cx));
        let at = self.promise_of(pane, cx).map(|goes| goes.at).or_else(own)?;
        let now = now_ms(cx);
        Some(match at > now {
            true => format!("Continues at {}", time(at, now)),
            false => "Continues now".to_owned(),
        })
    }

    /// The promises of the last run, for the panes that have those conversations. The others are off.
    /// `only`: the one of that pane, which began anew.
    pub(super) fn resume_promises(&mut self, only: Option<PaneId>, cx: &mut Context<Self>) {
        let on = crate::pulse::enabled(cx);
        let now = now_ms(cx);
        // What waits in a chat goes out after a restart only where agents go on by themselves.
        let restarts = only.is_none() && GoOn::of(crate::config::settings(cx)) != GoOn::Itself;
        let rests = restarts && !Self::always(cx);
        for Promise { waits, at, queue, word } in agents::promises(cx).to_vec() {
            let its =
                |p: &super::super::super::Pane| p.agent.remembered.as_ref() == Some(&waits.thread);
            let pane = self.panes.iter().find(|(_, p)| its(p)).map(|(id, _)| *id);
            if only.is_some() && only != pane {
                continue;
            }
            let agent = waits.thread.agent;
            let queue = queue && !rests;
            let on = on && (queue || word);
            let pane =
                pane.filter(|&id| on && self.plan_of(id, agent).as_ref() == Some(&waits.from));
            let Some((pane, p)) = pane.and_then(|id| Some((id, self.panes.get_mut(&id)?))) else {
                agents::unpromise(&waits.thread, cx);
                continue;
            };
            let mark = agents::full(&waits.from, cx).filter(|mark| !mark.guess);
            p.limit.wait_at(Some(Some(mark.map_or(at, |mark| mark.until))));
            let due = if at + MARGIN < now { now + LATE_COUNT } else { at + MARGIN };
            p.limit.goes_on = Some(GoesOn { waits, at, due, queue, word, step: Step::Waits });
            self.watch_limit(pane, cx);
        }
        cx.notify();
    }

    /// Follows the clock while pane `pane` waits at its limit: what its line says, and what the user
    /// promised.
    pub(in crate::workspace) fn watch_limit(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let main = self.main_window;
        let clock = cx.spawn(async move |this, cx| {
            loop {
                let beat = main.update(cx, |_, window, cx| {
                    this.update(cx, |ws, cx| ws.limit_beat(pane, window, cx))
                });
                let Ok(Ok(Some(wait))) = beat else { return };
                cx.background_executor().timer(wait).await;
            }
        });
        if let Some(p) = self.panes.get_mut(&pane) {
            p.limit.clock = Some(clock);
        }
    }

    /// One look at the clock for pane `pane`: how long until the next, if one is due.
    fn limit_beat(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Duration> {
        let now = now_ms(cx);
        let room = self.room_at(pane, cx);
        match self.detached.panes.contains_key(&pane) {
            true => cx.notify(),
            false => self.notify_part(Part::Card(pane), cx),
        }
        let p = self.panes.get_mut(&pane).filter(|p| p.limit.is_met())?;
        let Some(goes) = &mut p.limit.goes_on else {
            // The line changes once more when the limit is over.
            let left = room?.checked_sub(now).filter(|left| *left > 0)?;
            return Some(Duration::from_millis(left.min(COARSE)));
        };
        if self.quit.under_way {
            return None;
        }
        match goes.step {
            Step::Waits if goes.due > now => {
                let left = goes.due - now;
                let wait = match left {
                    left if left > MINUTE => (left - MINUTE).min(COARSE),
                    left => (left - 1) % SECOND + 1,
                };
                Some(Duration::from_millis(wait))
            }
            // Nobody was awake as it came.
            Step::Waits if now - goes.due > LATE => {
                goes.due = now + LATE_COUNT;
                Some(Duration::from_millis(SECOND))
            }
            Step::Waits => {
                goes.step = Step::Tries(now);
                self.try_to_go_on(pane, window, cx)
            }
            Step::Tries(_) => self.try_to_go_on(pane, window, cx),
            Step::Told(at) if now.saturating_sub(at) < WORD => Some(TRY),
            Step::Told(_) => {
                self.did_not_go_on(pane, "it was told, and does not work", window, cx);
                None
            }
        }
    }

    /// The time has come for pane `pane`: its agent hears its word, or it is tried again after what
    /// comes back.
    fn try_to_go_on(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Duration> {
        let now = now_ms(cx);
        let p = self.panes.get(&pane)?;
        let GoesOn { waits, step, queue, word, .. } = p.limit.goes_on.clone()?;
        let Step::Tries(since) = step else { return None };
        let long = now.saturating_sub(since) >= TRIES;
        if queue && self.unsent.reads() && !long {
            return Some(TRY);
        }
        if queue && !word {
            let holds = self.promise_of(pane, cx).is_some();
            let Some(chat) = self.chat_in(pane, cx).filter(|_| holds) else {
                self.unpromise(pane, cx);
                return None;
            };
            return self.tell_chat(pane, &chat, long, window, cx);
        }
        let own = p.limit.met().flatten();
        // They stay where they are in a chat; elsewhere they would be sent along or go with the
        // program.
        let agent = self.agent_of(pane, cx);
        let words = agent.is_some_and(|agent| p.view.read(cx).holds_words(agent));
        if words && self.chat_in(pane, cx).is_none() {
            self.did_not_go_on(pane, "your own text is in its prompt", window, cx);
            return None;
        }
        if own.is_some_and(|until| until > now) {
            self.go_on_where_room_is(pane, waits, own, cx);
            return None;
        }
        if let Some(chat) = self.chat_in(pane, cx) {
            return self.tell_chat(pane, &chat, long, window, cx);
        }
        if !agent.is_some_and(|agent| agent.prompt_ready) {
            self.go_on_anew(pane, window, cx);
            return None;
        }
        let view = self.panes.get(&pane)?.view.read(cx);
        let itself = view.claude_goes_on_itself() && !long;
        if itself || !view.shows_claude_composer() {
            if long {
                self.go_on_anew(pane, window, cx);
                return None;
            }
            return Some(TRY);
        }
        self.type_word(pane, long, window, cx);
        None
    }

    /// Types the word at Claude Code's prompt in pane `pane`; its clock goes on after that.
    fn type_word(&mut self, pane: PaneId, long: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(main) = self.main_window.downcast::<Workspace>() else { return };
        let started = self.panes.get(&pane).map(|p| p.started);
        cx.spawn_in(window, async move |this, cx| {
            let sent = send_line(main, pane, WORDS, true, cx).await;
            let _ = this.update_in(cx, |ws, window, cx| {
                let now = now_ms(cx);
                let p = ws.panes.get_mut(&pane).filter(|p| Some(p.started) == started);
                let Some(goes) = p.and_then(|p| p.limit.goes_on.as_mut()) else { return };
                match sent {
                    Sent::Typed | Sent::Queued(_) => goes.step = Step::Told(now),
                    Sent::NotSubmitted => {
                        let why = "the word is still in its prompt";
                        return ws.did_not_go_on(pane, why, window, cx);
                    }
                    _ if long => return ws.go_on_anew(pane, window, cx),
                    _ => {}
                }
                ws.watch_limit(pane, cx);
            });
        })
        .detach();
    }

    /// The word for the chat of pane `pane`, once it takes one.
    fn tell_chat(
        &mut self,
        pane: PaneId,
        chat: &Entity<ChatView>,
        long: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Duration> {
        if chat.read(cx).queue_goes_on() {
            // What waits there goes out by itself.
            self.unpromise(pane, cx);
            return None;
        }
        if self.chat_takes(pane, cx) == Some(true) {
            let queue = self.waits_in_chat(pane, cx);
            let now = now_ms(cx);
            let goes = self.panes.get_mut(&pane)?.limit.goes_on.as_mut()?;
            goes.step = Step::Told(now);
            let queue = queue && goes.queue;
            chat.update(cx, |chat, cx| match queue {
                true => chat.goes_out(cx),
                false => _ = chat.tell(WORDS, cx),
            });
            return Some(TRY);
        }
        if long {
            self.did_not_go_on(pane, "it does not take text now", window, cx);
            return None;
        }
        Some(TRY)
    }

    /// Pane `pane`'s agent starts again on its account, with its conversation and the word.
    fn go_on_anew(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.unpromise(pane, cx);
        let Some(account) = self.panes.get(&pane).map(|p| p.launch.account.clone()) else { return };
        self.move_pane(pane, account, Say::Continue, window, cx);
    }

    /// Another account has room before pane `pane`'s own does: it goes on there, once that is sure.
    fn go_on_where_room_is(
        &mut self,
        pane: PaneId,
        waits: Pending,
        until: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.unpromise(pane, cx);
        let Pending { thread: Thread { agent, id }, from, event, provider } = waits;
        let meter = agents::full(&from, cx).and_then(|mark| mark.meter);
        let hit = Hit { agent, sid: id, event, meter, provider, until };
        let stop = Stop { hit, from, promised: true };
        self.failover.insert(pane, Phase::Checking(stop.clone()));
        self.look_for_room(pane, stop, cx);
    }

    /// What the user promised pane `pane`'s agent did not happen: they hear why.
    fn did_not_go_on(&mut self, pane: PaneId, why: &str, window: &Window, cx: &mut Context<Self>) {
        self.unpromise(pane, cx);
        let title = self.pane_label(pane, cx).to_string();
        let line = format!("Did not continue: {why}");
        self.tell_limit(pane, Message::failed(title, line).pane(pane), window, cx);
        cx.notify();
    }

    /// Pane `pane`'s agent works again. If that is what it was told, whoever is elsewhere hears it.
    pub(in crate::workspace) fn went_on(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let goes = self.panes.get(&pane).and_then(|p| p.limit.goes_on.as_ref());
        let by_us = goes.is_some_and(|goes| goes.step != Step::Waits);
        self.unpromise(pane, cx);
        if by_us && !self.looked_at(pane, cx) {
            let title = self.pane_label(pane, cx).to_string();
            let said = Message::news(title, "Limit over. It goes on");
            self.say(said.pane(pane).brief(), cx);
        }
    }

    /// What the line under pane `pane` says while its agent stands at its limit.
    pub(super) fn limit_says(&self, pane: PaneId, cx: &App) -> Option<Line> {
        let p = self.panes.get(&pane).filter(|_| !self.failover.contains_key(&pane))?;
        let own = p.limit.met()?;
        let now = now_ms(cx);
        let itself = self.goes_on_itself(pane, cx);
        // That what waits goes out by itself has a line of its own.
        let promise = self.promise_of(pane, cx).filter(|goes| goes.word || !itself);
        if let Some(goes) = promise {
            let left = goes.due.saturating_sub(now);
            // Where another account has room before, the agent goes on there.
            let here = !goes.word || own.is_none_or(|own| own <= goes.at);
            let queue = here && goes.queue && self.waits_in_chat(pane, cx);
            let what = if queue { "What waits goes out" } else { "Continues" };
            return Some(match goes.step {
                Step::Waits if goes.at > now && left > MINUTE => {
                    let text = format!(
                        "{what} at {} \u{b7} {}",
                        time(goes.at, now),
                        time_left(goes.at - now)
                    );
                    Line::Promised { text }
                }
                Step::Waits if left > 0 => {
                    Line::Promised { text: format!("{what} {}", time_left(left)) }
                }
                _ => Line::Now,
            });
        }
        let at = self.room_at(pane, cx);
        if at.is_some_and(|at| at <= now) || own.is_some_and(|own| own <= now) {
            // What waits in a chat goes out a moment later.
            let soon = own.is_some_and(|own| (own..own + MARGIN).contains(&now));
            if itself && soon && self.chat_in(pane, cx).is_some() {
                return Some(Line::Now);
            }
            // One that waits since a restart has a line of its own for that, which looks first at what
            // is done.
            let rests = self.waits_since_restart(pane).is_some();
            return (!itself && !rests).then_some(Line::Over);
        }
        let agent = self.accounts_agent(pane, cx).and_then(find);
        let full = agent.filter(|agent| agents::first_room(agent.id, cx).is_some());
        let what = match (full, itself.then_some(own).flatten()) {
            (Some(agent), None) => format!("All {} accounts are full", agent.name),
            _ => "Limit reached".to_owned(),
        };
        let Some(at) = at else {
            let text = format!("{what}. Reset time unknown");
            let queue = itself && self.chat_in(pane, cx).is_some();
            return Some(Line::Waits { text, offer: None, queue });
        };
        if itself {
            let at = time(own.unwrap_or(at), now);
            let chat = self.chat_in(pane, cx);
            let queue = chat.is_some();
            let goes = match chat {
                Some(_) => format!("What waits goes out at {at}"),
                None => {
                    let agent = self.agent_of(pane, cx).and_then(|def| Agent::from_name(def.id));
                    let agent = agent.map_or_else(|| "The agent".to_owned(), agent_name);
                    format!("{agent} goes on by itself at {at}")
                }
            };
            return Some(Line::Waits { text: format!("{what}. {goes}"), offer: None, queue });
        }
        let text = match full {
            Some(_) => format!("{what}. The first has room {}", time_left(at - now)),
            None => format!("{what}. Resets {}", time_left(at - now)),
        };
        Some(Line::Waits { text, offer: Some(time(at, now)), queue: false })
    }

    /// The button on that line, or its Cancel, was pressed in `window`: it is gone, so the pane gets
    /// the keys it had, and what came up under the pointer is not what was meant ([`second_click`]).
    fn pressed_on_line(&self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        trunkr_ui::rest_pointer(window, cx);
        if let Some(p) = self.panes.get(&pane) {
            window.focus(&p.view.read(cx).focus_handle().clone(), cx);
        }
    }

    /// `line` under pane `pane`.
    pub(super) fn render_limit(
        &self,
        line: Line,
        pane: PaneId,
        t: &ChromeTheme,
        cx: &Context<Self>,
    ) -> AnyElement {
        type Act = fn(&mut Workspace, PaneId, &mut Context<Workspace>);
        let button = |id: &'static str, label: String, act: Act| {
            Button::new((id, pane), label).size(Size::Compact).on_press(cx.listener(
                move |ws, _, window, cx| {
                    if second_click(window, cx) {
                        return;
                    }
                    act(ws, pane, cx);
                    ws.pressed_on_line(pane, window, cx);
                },
            ))
        };
        let go_on: Act = |ws, pane, cx| {
            ws.promise_to_go_on(pane, cx);
        };
        let (text, parts): (String, Vec<Div>) = match line {
            Line::Waits { text, offer, queue } => {
                let offer = offer.map(|at| {
                    let tip = format!("Tells the agent \"{WORDS}\" then, also after a restart");
                    let go = button("continue-at", format!("Continue at {at}"), go_on);
                    part("continue-at", pane).child(Tip::new(("continue-at-tip", pane), tip, go))
                });
                let queue = queue.then(|| {
                    let go = button("waits-try", "Try now".into(), |ws, pane, cx| {
                        if let Some(chat) = ws.chat_in(pane, cx) {
                            chat.update(cx, |chat, cx| chat.let_go(cx));
                        }
                    });
                    part("waits-try", pane).child(go)
                });
                let first = offer.into_iter().chain(queue);
                (text, first.chain([self.accounts_button(pane, cx)]).collect())
            }
            Line::Promised { text } => {
                let stop = button("continue-cancel", "Cancel".into(), Self::cancel_promise);
                let tip = "Every agent that stops at a limit goes on by itself once that is over";
                let always = Checkbox::new(("continue-always", pane), Self::always(cx))
                    .title("Always")
                    .dense()
                    .on_toggle(|on, window, cx| {
                        if !second_click(window, cx) {
                            set_setting(cx, ALWAYS, json!(*on));
                        }
                    });
                let always = Tip::new(("continue-always-tip", pane), tip, always);
                let always = part("continue-always", pane).px(px(6.0)).child(always);
                (text, vec![part("continue-cancel", pane).child(stop), always])
            }
            Line::Now => ("Continues now".to_owned(), Vec::new()),
            Line::Over => {
                let go = button("continue-now", WORDS.into(), go_on);
                ("The limit is over".to_owned(), vec![part("continue-now", pane).child(go)])
            }
        };
        // In a pane too narrow for all of them, the last ones go onto a line of their own, out of
        // sight; in one too narrow for the first as well, the words make room.
        let parts = div()
            .flex()
            .flex_row_reverse()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap_x(px(tokens::SPACE_XS))
            .max_h(px(PARTS))
            .overflow_hidden()
            .children(parts);
        let mut parts = div().child(parts);
        parts.style().flex_shrink = Some(SHRINKS_FIRST);
        bar(t)
            .debug_selector(move || format!("waits-{pane}"))
            .child(words(pane, text).flex_1().flex_basis(px(LINE_LEAST)).min_w(px(0.0)))
            .child(parts)
            .into_any_element()
    }

    /// The accounts, on the line of an agent that waits.
    fn accounts_button(&self, pane: PaneId, cx: &Context<Self>) -> Div {
        let agent = self.accounts_agent(pane, cx);
        let one = agent.is_none_or(|agent| self.launcher.accounts(agent).is_empty());
        let label = if one { "Add account" } else { "Switch account" };
        let accounts = Button::new(("waits-accounts", pane), label)
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .on_press(cx.listener(move |ws, _, window, cx| {
                let list = ws.account_list(pane, cx);
                if list.is_empty() {
                    // There is only the system's own: Settings adds one.
                    let page = ws.accounts_page(cx);
                    return window.defer(cx, move |window, cx| page(window, cx));
                }
                let at = window.mouse_position();
                open_dropdown(window, cx, MenuFamily::Floating, at, list);
                ws.show_accounts(pane, trunkr_ui::refill_menu(window, cx), window, cx);
            }));
        part("waits-accounts", pane).relative().child(accounts).child(menu_anchor(Align::Right))
    }
}

/// The height of what stands at the right of the line, and the width its words keep while something
/// there can go.
const PARTS: f32 = BAR - 12.0;
const LINE_LEAST: f32 = 88.0;
const SHRINKS_FIRST: f32 = 1000.0;

/// Whether a press on the line is the second click of the one that changed it: Cancel stands where
/// "Continue at" did.
fn second_click(window: &Window, cx: &App) -> bool {
    !window.last_input_was_keyboard() && trunkr_ui::press_rests(window, cx)
}

/// What the line says: whole, or in a pane too narrow for that its first part alone, and the whole
/// on hover.
fn words(pane: PaneId, text: String) -> Tip {
    let first = text.find(['.', '\u{b7}']).map_or(text.len(), |at| text[..at].trim_end().len());
    let (first, rest) = text.split_at(first);
    // As the countdown's: what finds no room goes onto a line of its own, out of sight.
    let one = || div().max_w_full().whitespace_nowrap().overflow_hidden().text_ellipsis();
    let line = div()
        .h(px(LINE))
        .line_height(px(LINE))
        .flex()
        .flex_wrap()
        .overflow_hidden()
        .child(one().child(first.to_owned()))
        .child(one().child(rest.to_owned()));
    Tip::new(("waits-line", pane), text, line).when_cut()
}

/// One thing at the right of the line.
fn part(name: &'static str, pane: PaneId) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(PARTS))
        .debug_selector(move || format!("{name}-{pane}"))
}

#[cfg(test)]
mod tests;
