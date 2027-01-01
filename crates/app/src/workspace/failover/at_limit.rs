//! A pane's agent met its plan's limit ([`super::super::limits`]): it goes on by itself under the
//! account with the most room (`trunkr_pulse::failover::next`). A line under the pane's terminal
//! counts down to that. Cancel, or a key typed into the pane, takes it away for good, and so does
//! the agent when it works again or ends. Where no account can take over, a message says when the limit
//! resets, and the agent is left as it is: some go on by themselves then.
//!
//! The line counts whether or not anyone sees it: the switch is one the user agreed to in Settings,
//! and it is there for the time nobody is at the screen. As it ends, the accounts are looked at once
//! more. That the agent went on is said once it was seen to: it may stop at a question of its own.
//!
//! A switch that is announced outlives the app: at the next start its line counts again, in full.
//!
//! Where it waits, the line offers to go on once the limit is over ([`goes_on`]).

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, AnyWindowHandle, App, Context, Div, WeakEntity, Window, div, prelude::*, px,
};
use trunkr_core::agents::find;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::PaneId;
use trunkr_core::own_login::inside;
use trunkr_pulse::accounts::account_key;
use trunkr_pulse::agent_session::{Say, Thread};
use trunkr_pulse::codex::{TurnEnd, ended};
use trunkr_pulse::failover::{Candidate, Next, Pending, all_full_line, next, reset_line};
use trunkr_pulse::limits::{Hit, claude_rests_at};
use trunkr_pulse::{Agent, PulseInfo, Status};
use trunkr_ui::{Button, Size, Tip, hsla};

use super::super::conversation::in_codex;
use super::super::settings::FAILOVER;
use super::super::{Message, Workspace};
use super::Phase;
use crate::agents;
use crate::config::{AppConfig, setting};

mod goes_on;

pub(in crate::workspace) use goes_on::{ALWAYS, GoesOn};

/// How long the line counts.
const COUNT: Duration = Duration::from_secs(10);
/// How often it looks at the clock.
const TICK: Duration = Duration::from_millis(250);
/// How often it is looked whether Codex has answered. It takes 8 s at most.
const ANSWER: Duration = Duration::from_millis(100);
const ANSWERS: usize = 90;
/// The height of the line under a terminal, and of the words in it.
const BAR: f32 = 40.0;
const LINE: f32 = 20.0;
/// How long the agent may take under the new account until it works.
const WORD: Duration = Duration::from_secs(30);
/// No limit lasts longer: a turn that ended before met none that still holds.
const LONGEST: Duration = Duration::from_secs(8 * 24 * 60 * 60);

/// An agent stopped at a limit.
#[derive(Clone)]
pub(in crate::workspace) struct Stop {
    hit: Hit,
    /// The key of the account that is full.
    from: String,
    /// The user said that it goes on once there is room.
    promised: bool,
}

impl Stop {
    /// The conversation that goes on.
    pub(super) fn thread(&self) -> Option<Thread> {
        Thread::new(self.hit.agent, &self.hit.sid)
    }
}

/// The countdown.
pub(in crate::workspace) struct Count {
    pub(super) stop: Stop,
    /// The account it goes to; `None`: System.
    to: Option<String>,
    name: String,
    due: Instant,
    /// The seconds it shows.
    left: u64,
}

impl Workspace {
    /// Pane `pane`'s agent met `hit`, and that is news: it goes on under another account, or a
    /// message says why not.
    pub(in crate::workspace) fn go_on_elsewhere(
        &mut self,
        pane: PaneId,
        hit: Hit,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(from) = self.plan_of(pane, hit.agent) else { return };
        let stop = Stop { hit, from, promised: false };
        if !self.switches(stop.hit.agent, cx) {
            // One that was announced before the switch in Settings went off is not announced again.
            if let Some(thread) = stop.thread() {
                agents::settle_switch(&thread, cx);
            }
            return self.tell_waits(pane, window, cx);
        }
        self.failover.insert(pane, Phase::Checking(stop.clone()));
        self.look_for_room(pane, stop, cx);
    }

    /// Whether an agent of `agent` goes on by itself at all.
    fn switches(&self, agent: Agent, cx: &App) -> bool {
        setting(cx, FAILOVER, true) && !self.launcher.accounts(agent.name()).is_empty()
    }

    /// Finds out off the UI's thread what the accounts have left, for pane `pane` that stopped at
    /// `stop`.
    fn look_for_room(&self, pane: PaneId, stop: Stop, cx: &mut Context<Self>) {
        let (agent, provider) = (stop.hit.agent, stop.hit.provider.clone());
        let asks = follows(stop.from.clone());
        let then = move |ws: &mut Self, all, window: &mut Window, cx: &mut Context<Self>| {
            ws.room_found(pane, &stop, all, window, cx)
        };
        self.read_plans(agent, provider, self.main_window, asks, then, cx);
    }

    /// Pane `pane` waits at `hit` since before the app started: whether another account has room is
    /// worked out anew, for the line under its terminal. That was told already.
    pub(in crate::workspace) fn learn_room(&self, pane: PaneId, hit: &Hit, cx: &mut Context<Self>) {
        let (agent, meter) = (hit.agent, hit.meter.clone());
        if !self.switches(agent, cx) || agents::first_room(agent.name(), cx).is_some() {
            return;
        }
        let Some(from) = self.plan_of(pane, agent) else { return };
        let asks = follows(from.clone());
        let then = move |_: &mut Self, all: Vec<_>, _: &mut Window, cx: &mut Context<Self>| {
            let goes = next(&all, &from, &agents::marks(cx), meter.as_deref(), epoch_now_ms());
            if let Next::Full { first, until } = goes {
                agents::all_full(agent.name(), first, until, cx);
                cx.notify();
            }
        };
        self.read_plans(agent, hit.provider.clone(), self.main_window, asks, then, cx);
    }

    /// Finds out off the UI's thread what `agent`'s accounts have left, and calls `then` with all of
    /// them in `window`. Codex is asked for that, about those that `asks` picks out of all: it takes
    /// its time.
    pub(in crate::workspace) fn read_plans(
        &self,
        agent: Agent,
        provider: Option<String>,
        window: AnyWindowHandle,
        asks: impl Fn(&Candidate, &[Candidate]) -> bool + 'static,
        then: impl FnOnce(&mut Self, Vec<Candidate>, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let config = cx.try_global::<AppConfig>().map(|config| config.0.config.clone());
        let read = self.launcher.candidates(config.unwrap_or_default(), agent, provider);
        cx.spawn(async move |this, cx| {
            let mut all = cx.background_executor().spawn(async move { read() }).await;
            if agent == Agent::Codex {
                let asked = all.iter().filter(|account| asks(account, &all));
                let asked = asked.map(|account| account.key.clone()).collect();
                let asked = this.update(cx, |ws, cx| ws.ask_codex_of(asked, cx));
                let Ok(asked) = asked else { return };
                for _ in 0..ANSWERS {
                    let waits = this.read_with(cx, |_, cx| agents::codex_answers(&asked, cx));
                    if !waits.unwrap_or(false) {
                        break;
                    }
                    cx.background_executor().timer(ANSWER).await;
                }
            }
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| {
                    if agent == Agent::Codex {
                        for account in &mut all {
                            let used = agents::codex_used(&account.key, cx).0;
                            account.usage = used.and_then(|used| used.usage.clone());
                        }
                    }
                    agents::plans_read(agent, &all, cx);
                    then(ws, all, window, cx);
                })
            });
        })
        .detach();
    }

    /// Asks Codex about its accounts `keys`: the ones there is a folder of.
    fn ask_codex_of(&self, keys: Vec<String>, cx: &mut App) -> Vec<String> {
        let system = account_key(Agent::Codex.name(), None);
        let asked = keys.into_iter().filter_map(|key| {
            let folder = self.launcher.codex_home(Some(key.as_str()).filter(|id| *id != system))?;
            Some((key, folder))
        });
        let asked: Vec<_> = asked.collect();
        let keys = asked.iter().map(|(key, _)| key.clone()).collect();
        agents::ask_codex(asked, cx);
        keys
    }

    /// What there is to know of the accounts, `all`, is there: pane `pane`'s countdown begins, or
    /// what it announced happens, or a message says that there is nowhere to go.
    fn room_found(
        &mut self,
        pane: PaneId,
        stop: &Stop,
        all: Vec<Candidate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // It may have gone on, closed or been taken over meanwhile.
        let announced = match self.failover.get(&pane) {
            Some(Phase::Checking(now)) if now.hit.event == stop.hit.event => None,
            Some(Phase::Counting(count)) if count.stop.hit.event == stop.hit.event => {
                Some(count.to.clone())
            }
            _ => return,
        };
        if self.quit.under_way {
            return;
        }
        let now = epoch_now_ms();
        let agent = stop.hit.agent.name();
        // Its conversation goes along, so it has to be the one that stopped.
        let its_own = self.panes.get_mut(&pane).is_some_and(|p| {
            p.agent.remembered = p.agent.remembered.take().or_else(|| stop.thread());
            p.agent.remembered == stop.thread()
        });
        let goes = if its_own && self.switches(stop.hit.agent, cx) {
            next(&all, &stop.from, &agents::marks(cx), stop.hit.meter.as_deref(), now)
        } else {
            Next::Alone
        };
        let id = |i: usize| Some(all[i].key.clone()).filter(|key| *key != account_key(agent, None));
        match goes {
            // Nobody goes there: it ended since the last look.
            Next::Switch(_) if announced.is_some() && self.just_ended(pane, cx) => {
                self.agent_over(pane, cx)
            }
            Next::Switch(i) if announced == Some(id(i)) => {
                self.move_pane(pane, id(i), Say::Continue, window, cx);
            }
            Next::Switch(i) => self.count_down(pane, stop.clone(), id(i), cx),
            Next::Full { first, until } => {
                self.leave_switch(pane, cx);
                let news = agents::all_full(agent, first, until, cx);
                if stop.promised && self.promise_to_go_on(pane, cx) {
                    // It only takes longer than they said.
                } else if news {
                    self.tell_waits(pane, window, cx);
                } else {
                    self.promise_always(pane, cx);
                }
            }
            Next::Alone => {
                self.leave_switch(pane, cx);
                if !(stop.promised && self.promise_to_go_on(pane, cx)) {
                    self.tell_waits(pane, window, cx);
                }
            }
        }
    }

    /// Pane `pane` waits at its limit: a message says what stands under its terminal from now on. One
    /// that goes on by itself does not need the user. Who looks there sees it: they only hear it.
    pub(in crate::workspace) fn tell_waits(
        &mut self,
        pane: PaneId,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let promised = self.promise_always(pane, cx);
        let Some(line) = self.waits_line(pane, cx) else { return };
        if self.looked_at(pane, cx) {
            if !promised {
                self.ring_for_user(cx);
            }
            return;
        }
        let title = self.pane_label(pane, cx).to_string();
        if promised {
            let line = self.promise_line(pane, cx).unwrap_or_default();
            let said = Message::news(title, format!("Limit reached. {line}"));
            return self.say(said.sign(crate::icons::GAUGE).pane(pane), cx);
        }
        self.tell_limit(pane, Message::waits(pane, title, line), window, cx);
    }

    /// The line under pane `pane` announces the switch to `to` and counts from the start.
    fn count_down(&mut self, pane: PaneId, stop: Stop, to: Option<String>, cx: &mut Context<Self>) {
        let Some(thread) = stop.thread() else { return };
        let Stop { hit, from, .. } = &stop;
        let (event, provider) = (hit.event.clone(), hit.provider.clone());
        agents::announce_switch(Pending { thread, from: from.clone(), event, provider }, cx);
        let name = self.account_label(to.as_deref());
        let due = cx.background_executor().now() + COUNT;
        let count = Count { stop, to, name, due, left: COUNT.as_secs() };
        self.failover.insert(pane, Phase::Counting(count));
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if !this.update(cx, |ws, cx| ws.tick_count(pane, due, cx)).unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// The clock of pane `pane`'s countdown that is over at `due`: whether it goes on.
    fn tick_count(&mut self, pane: PaneId, due: Instant, cx: &mut Context<Self>) -> bool {
        let left = due.saturating_duration_since(cx.background_executor().now());
        let left = left.as_millis().div_ceil(1000) as u64;
        let Some(Phase::Counting(count)) = self.failover.get_mut(&pane) else { return false };
        if count.due != due || self.quit.under_way {
            return false;
        }
        if std::mem::replace(&mut count.left, left) != left {
            cx.notify();
        }
        if left == 0 {
            // Another pane may have filled the account up meanwhile.
            let stop = count.stop.clone();
            self.look_for_room(pane, stop, cx);
        }
        left > 0
    }

    /// The countdown's Cancel.
    fn cancel_switch(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_switch(pane, cx);
        self.promise_queue(pane, cx);
        // The button had the keys, and is gone.
        if let Some(p) = self.panes.get(&pane) {
            window.focus(&p.view.read(cx).focus_handle().clone(), cx);
        }
    }

    /// The user typed into pane `pane`, or picked another model there: it is theirs. Before the
    /// countdown nothing was said of the limit yet.
    pub(in crate::workspace) fn typed_at_limit(
        &mut self,
        pane: PaneId,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        match self.failover.get(&pane) {
            Some(Phase::Checking(_)) => {
                self.leave_switch(pane, cx);
                self.tell_waits(pane, window, cx);
            }
            Some(Phase::Counting(_) | Phase::Arriving { told: true, .. }) => {
                self.leave_switch(pane, cx);
                self.promise_queue(pane, cx);
            }
            // What they answer there may be what the agent asked before it goes on.
            Some(Phase::Arriving { .. } | Phase::Moving { .. } | Phase::Resting { .. }) | None => {}
        }
    }

    /// Pane `pane`'s program starts under `to` now, and `agent` is to go on there.
    pub(super) fn await_word(
        &mut self,
        pane: PaneId,
        to: String,
        agent: Agent,
        cx: &mut Context<Self>,
    ) {
        let since = cx.background_executor().now();
        self.failover.insert(pane, Phase::Arriving { to, agent, since, told: false });
        let main = self.main_window;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WORD).await;
            let _ = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| {
                    let at = ws.failover.get(&pane);
                    if matches!(at, Some(Phase::Arriving { since: at, .. }) if *at == since) {
                        ws.no_word(pane, window, cx);
                    }
                })
            });
        })
        .detach();
    }

    /// Pane `pane`'s agent has not gone on under its new account. The pane needs the user until it
    /// does: it may stand at a question.
    fn no_word(&mut self, pane: PaneId, window: &Window, cx: &mut Context<Self>) {
        let Some(Phase::Arriving { to, agent, told, .. }) = self.failover.get_mut(&pane) else {
            return;
        };
        if std::mem::replace(told, true) || self.quit.under_way {
            return;
        }
        let (to, agent) = (to.clone(), *agent);
        let Some(p) = self.panes.get(&pane) else { return };
        let why = match &p.account_error {
            Some(e) => format!("{to} cannot start: {e}"),
            None => format!("{} did not go on", agent_name(agent)),
        };
        let line = format!("Could not switch to {}: {why}", inside(&to));
        let title = self.pane_label(pane, cx).to_string();
        self.tell_limit(pane, Message::failed(title, line).pane(pane), window, cx);
        cx.notify();
    }

    /// Pane `pane`'s agent says `info`, or is `gone`: if that is its first word after a switch, the
    /// switch is through.
    pub(in crate::workspace) fn heard_after_switch(
        &mut self,
        pane: PaneId,
        info: &PulseInfo,
        gone: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Phase::Arriving { to, agent, told, .. }) = self.failover.get(&pane) else {
            return;
        };
        let (to, told, its_own) = (to.clone(), *told, *agent == info.agent);
        // That it is there, at its prompt, is not that it goes on. Working is, whoever reports it:
        // Claude Code also does as any program (OSC 7501), and that can come before its hook's word.
        let works = info.status == Status::Working
            || matches!(info.status, Status::Waiting | Status::Done)
                && (its_own || self.codex_speaks(pane, info, cx));
        if gone {
            self.no_word(pane, window, cx);
        } else if !works {
            return;
        }
        self.failover.remove(&pane);
        // The user who looks at the pane saw it.
        if works && !told && !self.looked_at(pane, cx) {
            let line = format!("Limit reached. Now on {}", inside(&to));
            let said = Message::news(self.pane_label(pane, cx).to_string(), line);
            self.say(said.pane(pane).brief(), cx);
        }
        cx.notify();
    }

    /// What pane `pane` waits for on its way to another account, if it is on one.
    pub(in crate::workspace) fn switch_line(&self, pane: PaneId) -> Option<String> {
        match self.failover.get(&pane)? {
            Phase::Counting(Count { name: to, .. }) => {
                Some(format!("Limit reached \u{b7} switching to {}", inside(to)))
            }
            Phase::Moving { to: None, .. } | Phase::Resting { .. } => Some("Restarting".to_owned()),
            Phase::Moving { to: Some(to), .. } | Phase::Arriving { to, told: false, .. } => {
                Some(format!("Switching to {to}"))
            }
            Phase::Arriving { to, told: true, .. } => Some(format!("Did not go on under {to}")),
            Phase::Checking(_) => None,
        }
    }

    /// The panes of the last run are back: the switches it announced are announced anew, in full,
    /// as the user must be able to stop them. Not where the conversation is in no pane any more, or
    /// under another account, nor once the limit is over. And a Codex that met its limit while
    /// nobody was there to see it stands at it now.
    pub(in crate::workspace) fn resume_switches(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = crate::pulse::enabled(cx);
        for Pending { thread, from, event, provider } in agents::announced_switches(cx).to_vec() {
            let its = |p: &super::super::Pane| p.agent.remembered.as_ref() == Some(&thread);
            let pane = self.panes.iter().find(|(_, p)| its(p)).map(|(id, _)| *id);
            let pane =
                pane.filter(|&id| on && self.plan_of(id, thread.agent).as_ref() == Some(&from));
            let mark = agents::full(&from, cx);
            let (Some(pane), Some(mark)) = (pane, mark) else {
                agents::settle_switch(&thread, cx);
                continue;
            };
            let until = (!mark.guess).then_some(mark.until);
            let hit = Hit {
                agent: thread.agent,
                sid: thread.id.clone(),
                event,
                meter: mark.meter,
                provider,
                until,
            };
            if let Some(p) = self.panes.get_mut(&pane) {
                p.limit.wait_at(Some(until));
            }
            self.go_on_elsewhere(pane, hit, window, cx);
        }
        self.resume_promises(None, cx);
        self.keep_blinking(window, cx);
        if on {
            self.look_at_resting_codex(None, cx);
            self.look_at_resting_claude(None, cx);
        }
    }

    /// Pane `pane` began anew, as a chat or in a terminal, maybe with the conversation it had: that
    /// stands at its limit as before, and what the user promised it holds.
    pub(in crate::workspace) fn waits_again(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        if crate::pulse::enabled(cx) && self.panes.contains_key(&pane) {
            self.resume_promises(Some(pane), cx);
            self.look_at_resting_codex(Some(pane), cx);
            self.look_at_resting_claude(Some(pane), cx);
        }
    }

    /// A Claude Code that stood at its limit and began anew, with the app or in its pane alone
    /// (`only` that one), as a chat or in a terminal, stands at it still: its record says so. Only
    /// while its account is full, and with no message: that was told.
    fn look_at_resting_claude(&mut self, only: Option<PaneId>, cx: &mut Context<Self>) {
        let since = SystemTime::now() - LONGEST;
        let since = since.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as f64;
        let rest = self.panes.iter().filter(|(id, _)| only.is_none_or(|only| only == **id));
        let rest = rest.filter(|(_, p)| p.launch.ssh.is_none() && !p.limit.is_met());
        let rest = rest.filter_map(|(&pane, p)| {
            let thread = p.agent.remembered.clone().filter(|t| t.agent == Agent::Claude)?;
            agents::full(&self.plan_of(pane, Agent::Claude)?, cx)?;
            let account = self.running_account(p, Agent::Claude.name());
            let folder = self.launcher.side(Agent::Claude, account)?.folder;
            Some((pane, p.started, thread, folder))
        });
        for (pane, started, thread, folder) in rest.collect::<Vec<_>>() {
            let (main, id) = (self.main_window, thread.id.clone());
            let read = cx.background_spawn(async move { claude_rests_at(&folder, &id, since) });
            cx.spawn(async move |this, cx| {
                let hit = read.await.filter(|hit| hit.until.is_none_or(|at| at > epoch_now_ms()));
                let Some(hit) = hit else { return };
                let _ = main.update(cx, |_, window, cx| {
                    this.update(cx, |ws, cx| {
                        let its = |p: &super::super::Pane| {
                            p.started == started && p.agent.remembered.as_ref() == Some(&thread)
                        };
                        let rests = |p: &super::super::Pane, cx: &App| {
                            p.view.read(cx).pulse().is_none_or(|info| {
                                !matches!(info.status, Status::Working | Status::Waiting)
                            })
                        };
                        let still = ws.panes.get(&pane).is_some_and(|p| its(p) && rests(p, cx));
                        if still && !ws.moving(pane) && agents::knows_hit(&hit, cx) {
                            ws.limit_met(pane, &hit, window, cx);
                        }
                    })
                });
            })
            .detach();
        }
    }

    /// A Codex runs on while the app is closed, and tells it neither of a limit it met then or
    /// before nor when it was done: both are in its files. `only`: in that pane, which began anew.
    fn look_at_resting_codex(&mut self, only: Option<PaneId>, cx: &mut Context<Self>) {
        let since = SystemTime::now() - LONGEST;
        let rest = self.panes.iter_mut().filter(|(id, _)| only.is_none_or(|only| only == **id));
        for (&pane, p) in rest.filter(|(_, p)| in_codex(p) && p.launch.ssh.is_none()) {
            let account = p.launch.account.as_deref().filter(|_| p.account_error.is_none());
            let home = self.launcher.codex_home(account);
            let Some((home, thread)) = home.zip(p.agent.remembered.clone()) else { continue };
            let (was, main, look) = (p.view.entity_id(), self.main_window, p.limit.look());
            cx.spawn(async move |this, cx| {
                let id = thread.id.clone();
                let read = async move { ended(&home, &id, since) };
                let end = cx.background_executor().spawn(read).await;
                let _ = main.update(cx, |_, window, cx| {
                    this.update(cx, |ws, cx| {
                        let p = ws.panes.get_mut(&pane).filter(|p| p.view.entity_id() == was);
                        let Some((p, kept)) = p.and_then(|p| {
                            let kept = p.limit.looked(look)?;
                            Some((p, kept))
                        }) else {
                            return;
                        };
                        let rests = p.view.read(cx).pulse().is_none_or(|info| {
                            !matches!(info.status, Status::Working | Status::Waiting)
                        });
                        let its = rests && p.agent.remembered.as_ref() == Some(&thread);
                        if let Some((_, at)) = end.as_ref().filter(|_| its && only.is_none()) {
                            p.pulse.ended_at(*at);
                        }
                        let holds = |hit: &Hit| hit.until.is_some_and(|at| at > epoch_now_ms());
                        match end {
                            Some((TurnEnd::Limit(hit), _)) if its && holds(&hit) => {
                                ws.limit_met(pane, &hit, window, cx)
                            }
                            _ => kept
                                .into_iter()
                                .for_each(|notice| ws.tell_notice(pane, notice, window, cx)),
                        }
                    })
                });
            })
            .detach();
        }
    }

    /// The line under pane `pane`'s terminal, in its card and in a window of its own: the countdown
    /// to the switch, or what its agent waits for. Not over it, so what the agent shows there stays
    /// in sight; and the one takes the place of the other.
    pub(in crate::workspace) fn limit_bar(
        &self,
        pane: PaneId,
        t: &ChromeTheme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let bar = match self.failover.get(&pane) {
            Some(Phase::Counting(count)) => {
                Some(render_count(count, pane, cx.weak_entity(), t, cx))
            }
            _ => self.limit_says(pane, cx).map(|line| self.render_limit(line, pane, t, cx)),
        };
        if let Some(chat) = self.chat_in(pane, cx) {
            let said = chat.read(cx).face().limit.replace(bar.is_some());
            if said != bar.is_some() {
                // It may be drawn already, with a line of its own for the same.
                let chat = chat.downgrade();
                cx.spawn(async move |_, cx| chat.update(cx, |_, cx| cx.notify())).detach();
            }
        }
        bar
    }

    /// What is told while the agent waits for its plan: until when, and whether another account has
    /// room.
    pub(in crate::workspace) fn waits_line(&self, pane: PaneId, cx: &App) -> Option<String> {
        let (p, now) = (self.panes.get(&pane)?, epoch_now_ms());
        let until = p.limit.met().filter(|_| !self.failover.contains_key(&pane))?;
        // It is over, and the agent only has to be told to go on.
        if until.is_some_and(|until| until <= now) {
            return None;
        }
        let agent = self.accounts_agent(pane, cx).and_then(find);
        let full = agent.and_then(|agent| Some((agent.name, agents::first_room(agent.id, cx)?)));
        Some(match full {
            Some((agent, first)) => all_full_line(agent, first, now),
            None => format!("Limit reached. {}", reset_line(until, now)),
        })
    }
}

/// Picks the accounts that could take over from account `from`.
fn follows(from: String) -> impl Fn(&Candidate, &[Candidate]) -> bool {
    move |account, all| {
        let from = all.iter().find(|account| account.key == from);
        from.is_some_and(|from| account.may_follow(from))
    }
}

/// What the user calls `agent`.
fn agent_name(agent: Agent) -> String {
    find(agent.name()).map_or(agent.label(), |def| def.name).to_owned()
}

/// The line under a terminal, without what it says.
pub(in crate::workspace) fn bar(t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.0))
        .h(px(BAR))
        .pl(px(12.0))
        .pr(px(6.0))
        .border_t_1()
        .border_color(hsla(t.border))
        .text_size(px(tokens::UI_FONT_MD))
        .text_color(hsla(t.text_dim))
}

/// The countdown under pane `id`; its button acts on `workspace`. It fades in once when it comes,
/// not with each second.
fn render_count(
    count: &Count,
    id: PaneId,
    workspace: WeakEntity<Workspace>,
    t: &ChromeTheme,
    cx: &App,
) -> AnyElement {
    let Count { name: to, left, .. } = count;
    // A name that is cut on the line is whole here.
    let tip =
        format!("The same conversation goes on under {to}. Commands running in this pane end.");
    // Two parts in a row one line high: in a pane with no room for both, the second goes onto a
    // line of its own and pushes the first out of sight, so a narrow pane still names the account.
    let line = div()
        .h(px(LINE))
        .line_height(px(LINE))
        .flex()
        .flex_wrap()
        .content_end()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_color(hsla(t.text))
        .child(div().flex_none().pr(px(4.0)).child("Limit reached."))
        .child(
            div()
                .max_w_full()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .child(format!("Switching to {to}")),
        );
    let cancel = Button::new(("switch-cancel", id), "Cancel").size(Size::Compact).on_press(
        move |_, window, cx| {
            let _ = workspace.update(cx, |ws, cx| ws.cancel_switch(id, window, cx));
        },
    );
    let bar = bar(t)
        .debug_selector(move || format!("switch-{id}"))
        .child(Tip::new(("switch-tip", id), tip, line).flex_1().min_w(px(0.0)))
        .child(div().flex_none().child(format!("{left} s")))
        .child(
            div().flex_none().debug_selector(move || format!("switch-cancel-{id}")).child(cancel),
        );
    trunkr_ui::motion::fade_in(bar, ("switch-in", id as usize), cx).into_any_element()
}

#[cfg(test)]
mod tests;
