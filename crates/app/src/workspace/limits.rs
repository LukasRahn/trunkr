//! A pane's agent met its plan's limit. What the agent reports, or that its turn ended, is only a
//! hint: any program in the pane can print the same. The proof is in the agent's own record
//! (`trunkr_pulse::limits`, `codex::turn_end`), which is looked at a few times, as its last rows
//! may come after the hint. OpenCode has none to look at; its report counts.
//!
//! A proven hit marks the account as full (`crate::agents`), is told once, and the pane needs the
//! user until its agent works again. While a look runs the end of the turn is not told: what the
//! look finds says whether it was one.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{App, Context, Task, Window};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::PaneId;
use trunkr_pulse::accounts::account_key;
use trunkr_pulse::codex::{TurnEnd, turn_end, used_after};
use trunkr_pulse::display::Notice;
use trunkr_pulse::failover::reset_line;
use trunkr_pulse::limits::{Hit, claude_hit, opencode_hit};
use trunkr_pulse::state::AgentState;
use trunkr_pulse::{Agent, Key, PulseInfo, Status};
use trunkr_ui::mono_ms;

use super::failover::GoesOn;
use super::{Message, Workspace};
use crate::agents;
use crate::pane::runs_agent;

/// When the agent's record is looked at, after the hint.
const LOOKS: [Duration; 4] = [
    Duration::ZERO,
    Duration::from_millis(300),
    Duration::from_millis(1000),
    Duration::from_millis(3000),
];
/// How much older than the start of its turn the row that proves a hit may look: the word of that
/// start takes its time.
const SLACK_MS: u64 = 2_000;
/// The same for a hint whose turn nobody saw.
const UNSEEN_MS: u64 = 60_000;

/// What the workspace keeps of a pane and its plan's limit.
#[derive(Default)]
pub(super) struct PaneLimit {
    /// The looks started so far: only the latest one's answer is taken.
    looks: u64,
    /// It is still under way.
    looking: bool,
    /// What is told of the turn's end if no limit ended it.
    kept: Option<Notice>,
    /// The agent stopped at the limit and has not worked since; when that resets, if anybody knows.
    met: Option<Option<u64>>,
    /// When (ms) it last went on after a limit, which can be in the middle of a turn.
    went_on: Option<u64>,
    /// Which one it was ([`Hit::event`]).
    pub(super) event: Option<String>,
    /// The user said that it goes on once that is over ([`super::failover`]).
    pub(super) goes_on: Option<GoesOn>,
    /// What looks at the clock meanwhile.
    pub(super) clock: Option<Task<()>>,
}

impl PaneLimit {
    /// The agent works again, or is gone: whether there was a limit until now.
    pub(super) fn over(&mut self) -> bool {
        self.looks += 1;
        (self.looking, self.kept, self.clock) = (false, None, None);
        self.met.take().is_some()
    }

    /// While a look runs, `notice` of the turn's end waits for what it finds; one that a limit ended
    /// is told as that.
    pub(super) fn hold(&mut self, notice: Notice) -> Option<Notice> {
        if self.met.is_some() {
            return None;
        }
        if !self.looking {
            return Some(notice);
        }
        self.kept = Some(notice);
        None
    }

    /// A look starts: its number, for [`Self::looked`].
    pub(super) fn look(&mut self) -> u64 {
        self.looks += 1;
        self.looking = true;
        self.looks
    }

    /// Look `number` is through: what is told of the turn's end if no limit ended it. `None`: another
    /// began since, or the agent went on.
    pub(super) fn looked(&mut self, number: u64) -> Option<Option<Notice>> {
        if self.looks != number {
            return None;
        }
        self.looking = false;
        Some(self.kept.take())
    }

    pub(super) fn is_met(&self) -> bool {
        self.met.is_some()
    }

    /// The limit it waits at, if it does: when that resets, if anybody knows.
    pub(super) fn met(&self) -> Option<Option<u64>> {
        self.met
    }

    /// It waits at `met` from now on, as it did before its program started again.
    pub(super) fn wait_at(&mut self, met: Option<Option<u64>>) {
        self.met = met;
    }
}

impl Workspace {
    /// Pane `pane`'s agent has the new status `info`: whether it speaks of a limit, and whether the
    /// agent is past one. Codex's turns end in [`Self::codex_turn_over`]. Before the pane's marks
    /// follow: until then they say when the turn began.
    pub(super) fn limit_status(
        &mut self,
        pane: PaneId,
        info: &PulseInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.moving(pane) || self.quit.under_way || !crate::pulse::enabled(cx) {
            return;
        }
        let gone = info.key == Some(Key::Idle)
            || info.status == Status::Exited && info.agent != Agent::Program;
        let works = info.status == Status::Working && !info.limit;
        self.heard_after_switch(pane, info, gone, window, cx);
        if works {
            self.went_on(pane, cx);
        }
        if gone || works {
            self.leave_switch(pane, cx);
        }
        let Some(p) = self.panes.get_mut(&pane).filter(|p| p.launch.ssh.is_none()) else { return };
        let now = epoch_now_ms();
        if (gone || works) && p.limit.over() {
            p.limit.went_on = Some(now);
            cx.notify();
        }
        // When the turn that is over by now began, or went on.
        let began = p.pulse.since.filter(|(state, _)| *state == AgentState::Working);
        let began = began.map(|(_, since)| {
            now.saturating_sub((mono_ms() as i64).saturating_sub(since).max(0) as u64)
        });
        let began = began.map(|began| began.max(p.limit.went_on.unwrap_or(0)));
        match info.agent {
            Agent::Claude if info.limit => self.look_at_claude(pane, info, began, cx),
            Agent::OpenCode if info.limit => {
                if let Some(hit) = opencode_hit(info, now) {
                    self.opencode_waits(pane, hit, cx);
                }
            }
            Agent::Claude | Agent::OpenCode if info.status == Status::Done && !info.failed => {
                self.plans_after_turn(info.agent, cx);
                if let Some(began) = began {
                    self.turn_was_fine(pane, info.agent, began, cx);
                }
            }
            _ => {}
        }
    }

    /// Claude Code says that the turn of `began` ended on too many requests: its plan's limit, or a
    /// rush that passes. A kept terminal says so again at an attach, long after.
    fn look_at_claude(
        &mut self,
        pane: PaneId,
        info: &PulseInfo,
        began: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        // One look finds the newest word, however often the hint comes.
        let Some(p) = self.panes.get(&pane).filter(|p| !p.limit.looking) else { return };
        let account = self.running_account(p, Agent::Claude.name());
        let account = account.filter(|_| p.account_error.is_none());
        let side = self.launcher.side(Agent::Claude, account);
        let Some((root, sid)) = side.map(|side| side.folder).zip(info.sid.clone()) else { return };
        let since = match began {
            Some(began) => began.saturating_sub(SLACK_MS),
            None => {
                let held = p.view.read(cx).held(AgentState::Done);
                epoch_now_ms().saturating_sub(held + UNSEEN_MS)
            }
        };
        let look =
            move || claude_hit(&root, &sid, since as f64).map_or(TurnEnd::Open, TurnEnd::Limit);
        self.look_for_end(pane, SystemTime::now(), look, cx);
    }

    /// A line in pane `pane` says that OpenCode waits at `hit`. What a pane shows can say that of an
    /// OpenCode that is not there, and at a limit a pane's program is ended to go on elsewhere: so it
    /// counts only while the pane's shell runs one, looked for off the UI thread, whatever the pane
    /// was started with. Anywhere else the pane only shows it.
    fn opencode_waits(&mut self, pane: PaneId, hit: Hit, cx: &mut Context<Self>) {
        let id = Agent::OpenCode.name();
        let Some(p) = self.panes.get_mut(&pane) else { return };
        let (started, number) = (p.started, p.limit.look());
        let (pid, main) = (p.view.read(cx).pid(), self.main_window);
        let runs = cx.background_executor();
        let runs = runs.spawn(async move { pid.is_some_and(|pid| runs_agent(pid, id)) });
        cx.spawn(async move |this, cx| {
            let runs = runs.await;
            let _ = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| {
                    let p = ws.panes.get_mut(&pane).filter(|p| p.started == started);
                    let Some(p) = p.filter(|_| !ws.quit.under_way) else { return };
                    if p.limit.looked(number).is_none() {
                        return;
                    }
                    if runs {
                        return ws.limit_met(pane, &hit, window, cx);
                    }
                    let waits = p.limit.met.replace(hit.until).is_some();
                    cx.notify();
                    if !waits {
                        ws.tell_waits(pane, window, cx);
                    }
                    ws.keep_blinking(window, cx);
                })
            });
        })
        .detach();
    }

    /// The turn that began at `began` in pane `pane`'s Codex is over, says its status.
    pub(super) fn codex_turn_over(
        &mut self,
        pane: PaneId,
        began: SystemTime,
        cx: &mut Context<Self>,
    ) {
        let staying = self.panes.get(&pane).filter(|_| !self.moving(pane));
        let Some(started) = staying.map(|p| p.started) else { return };
        if let Some((home, turn)) = self.codex_look(pane, started, began) {
            self.look_for_end(pane, began, move || turn_end(&home, &turn), cx);
        }
    }

    /// Looks off the UI thread how the turn of `began` ended, until `look` can tell or the last of
    /// [`LOOKS`] is over.
    fn look_for_end(
        &mut self,
        pane: PaneId,
        began: SystemTime,
        look: impl Fn() -> TurnEnd + Send + Sync + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        let (started, number) = (p.started, p.limit.look());
        let (look, main) = (Arc::new(look), self.main_window);
        cx.spawn(async move |this, cx| {
            let mut end = TurnEnd::Open;
            let mut waited = Duration::ZERO;
            for at in LOOKS {
                if at > waited {
                    cx.background_executor().timer(at - waited).await;
                    waited = at;
                    // The agent may have gone on meanwhile.
                    let still = this.read_with(cx, |ws, _| {
                        let p = ws.panes.get(&pane).filter(|p| p.started == started);
                        p.is_some_and(|p| p.limit.looks == number)
                    });
                    if !still.unwrap_or(false) {
                        return;
                    }
                }
                let look = look.clone();
                end = cx.background_executor().spawn(async move { look() }).await;
                if end != TurnEnd::Open {
                    break;
                }
            }
            let _ = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| {
                    let p = ws.panes.get_mut(&pane).filter(|p| p.started == started);
                    let Some(kept) = p.and_then(|p| p.limit.looked(number)) else { return };
                    if !ws.quit.under_way {
                        ws.turn_ended(pane, began, end, kept, window, cx);
                    }
                })
            });
        })
        .detach();
    }

    /// The turn of `began` in pane `pane`'s Codex is over: what it says of its account's plan.
    fn learn_used(&self, pane: PaneId, began: SystemTime, cx: &mut Context<Self>) {
        let look = self.panes.get(&pane).and_then(|p| self.codex_look(pane, p.started, began));
        let Some(((home, turn), key)) = look.zip(self.plan_of(pane, Agent::Codex)) else { return };
        let read = cx.background_executor().spawn(async move { used_after(&home, &turn) });
        cx.spawn(async move |_, cx| {
            if let Some(used) = read.await {
                cx.update(|cx| agents::codex_told(&key, used, cx));
            }
        })
        .detach();
    }

    /// The look at the turn of `began` found `end`; `kept` was not told until now.
    fn turn_ended(
        &mut self,
        pane: PaneId,
        began: SystemTime,
        end: TurnEnd,
        kept: Option<Notice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only Codex's turns end so here.
        if matches!(end, TurnEnd::Fine | TurnEnd::Broken) {
            self.learn_used(pane, began, cx);
        }
        match end {
            TurnEnd::Limit(hit) => return self.limit_met(pane, &hit, window, cx),
            // Whose it is nobody can tell, only that the account they share is full.
            TurnEnd::LimitNearby(hit) if !agents::knows_hit(&hit, cx) => {
                self.account_full(pane, &hit, cx);
                let line = reset_line(hit.until, epoch_now_ms());
                // It leads nowhere: which pane it was is not known.
                let nearby = Message::failed("Codex limit reached", line);
                self.tell_limit(pane, nearby, window, cx);
            }
            TurnEnd::Fine => {
                let began = began.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
                self.turn_was_fine(pane, Agent::Codex, began as u64, cx);
            }
            TurnEnd::LimitNearby(_) | TurnEnd::Broken | TurnEnd::Open => {}
        }
        if let Some(notice) = kept {
            self.tell_notice(pane, notice, window, cx);
        }
    }

    /// Pane `pane`'s agent met `hit`: it waits there from now on, or goes on under another account
    /// ([`super::failover`]). One that is known, as a kept terminal says it again, is no news;
    /// OpenCode tries on and names another time.
    pub(super) fn limit_met(
        &mut self,
        pane: PaneId,
        hit: &Hit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        let waits = p.limit.met.replace(hit.until).is_some();
        p.limit.event = Some(hit.event.clone());
        self.broke_at_limit(pane, cx);
        cx.notify();
        if !agents::knows_hit(hit, cx) {
            self.account_full(pane, hit, cx);
            if !waits {
                self.go_on_elsewhere(pane, hit.clone(), window, cx);
            }
        } else if !waits {
            self.watch_limit(pane, cx);
            self.learn_room(pane, hit, cx);
        }
        self.keep_blinking(window, cx);
    }

    fn account_full(&self, pane: PaneId, hit: &Hit, cx: &mut Context<Self>) {
        if let Some(key) = self.plan_of(pane, hit.agent) {
            agents::met_limit(&key, hit, cx);
        }
    }

    fn turn_was_fine(&self, pane: PaneId, agent: Agent, began: u64, cx: &mut Context<Self>) {
        if let Some(key) = self.plan_of(pane, agent) {
            agents::finished_turn(&key, began, cx);
        }
    }

    /// The account whose plan `agent` uses in pane `pane`.
    pub(super) fn plan_of(&self, pane: PaneId, agent: Agent) -> Option<String> {
        let p = self.panes.get(&pane)?;
        // Without its account a pane runs as System.
        let account = self.running_account(p, agent.name()).filter(|_| p.account_error.is_none());
        Some(account_key(agent.name(), account))
    }

    /// Why pane `pane` needs the user while its agent waits at its limit, or goes on elsewhere.
    pub(super) fn limit_line(&self, pane: PaneId, cx: &App) -> Option<String> {
        if let Some(line) = self.switch_line(pane) {
            return Some(line);
        }
        let met = self.panes.get(&pane)?.limit.met?;
        if let Some(line) = self.promise_line(pane, cx) {
            let line = line.replacen('C', "c", 1);
            return Some(format!("Limit reached \u{b7} {line}"));
        }
        let now = epoch_now_ms();
        let until = met.filter(|&until| until > now);
        let resets = until.map(|_| reset_line(until, now).replacen('R', " \u{b7} r", 1));
        Some(format!("Limit reached{}", resets.unwrap_or_default()))
    }
}

#[cfg(test)]
pub(super) mod tests;
