//! What the window shows of the panes' agents (Pulse): each pane's state
//! ([`Workspace::pane_state`]: Working, Needs you, Done or none), its mark in the pane's header and
//! the frame that breathes while the pane needs the user. A pane that comes to need the user, is
//! done or fails is told ([`Workspace::raise`]): in the bell, as a message here while another pane
//! has the user's eye, as a system notification while the window is in the background, and once more
//! after ten minutes blocked. The rules are `trunkr_pulse::state`'s and `display`'s. A sound goes
//! with a pane that comes to need the user, or finishes where the user does not look (#758).

use std::path::Path;
use std::time::Duration;

use gpui::{AnyElement, App, Context, Window, div, prelude::*, px};
use trunkr_core::agent_programs::Version;
use trunkr_core::chrome::{ChromeTheme, Rgba};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::frame_size::FrameMetrics;
use trunkr_core::layout::{self, PaneId};
use trunkr_core::picker::OpenPane;
use trunkr_core::sound::Sound;
use trunkr_pulse::agent_session::LeftState;
use trunkr_pulse::bell::Kind;
use trunkr_pulse::display;
use trunkr_pulse::later::Put;
use trunkr_pulse::queue;
use trunkr_pulse::state::{self, AgentState, shown_state, state_line};
use trunkr_pulse::wait::{self, DEFAULT_STUCK_AFTER_MS, WaitState};
use trunkr_pulse::{Agent, Channel, Key, PulseInfo, notify_channel};
use trunkr_ui::motion::{self, Curve};
use trunkr_ui::{MarkShape, Tip, mono_ms};

use super::parts::Part;
use super::{Message, Workspace};
use crate::pulse::PulseSettings;

/// How often the waits are checked for the ten-minute reminder.
pub(super) const SWEEP: Duration = Duration::from_secs(30);
/// How long the terminals that ran on while the app was closed get to say what their agents do.
const BACK_IN: Duration = Duration::from_secs(3);
/// One swell of a blinking frame, at the set speed.
const SWELL_MS: u64 = 1400;
/// How many steps the swell moves in. The blink looks at every display frame, but draws the
/// blinking cards only when it moved on a step, for as long as a pane waits, which can be hours: at
/// 20, a swell is 40 frames (29 a second) whatever the display's rate, and even where it is steepest
/// a 60 Hz frame moves it less than a step.
const SWELL_STEPS: f32 = 20.0;
/// What the workspace keeps of a pane's status, beside the status the pane itself holds.
#[derive(Default)]
pub(super) struct PanePulse {
    /// The come-back state it announced last (`lastNotified`).
    last_notice: Option<&'static str>,
    /// When its last notice went out (`mono_ms`), and its kind: at most one a second
    /// ([`display::notice_due`]).
    last_shown: Option<(u64, Kind)>,
    /// How long it has been blocked on the user, for the reminder.
    pub(super) wait: Option<WaitState>,
    /// Its state as if nobody had looked, and when it began (`mono_ms`, below 0 before the app's
    /// start): how long it has held (#753). Another tool or a look at the pane keeps the time.
    pub(super) since: Option<(AgentState, i64)>,
    /// The same moment for the session (ms since the epoch).
    at: u64,
    /// What it did when the app was closed, until its agent speaks again.
    pub(super) left: Option<LeftState>,
    /// Looked at since it finished ([`Workspace::pulse_seen`]): Done no longer shows.
    seen: bool,
    /// Where its agent's session started ([`super::agent_folder`]).
    pub(super) session_folder: trunkr_pulse::SessionFolder,
    /// The folders its agent moved to that the user was asked about: never twice.
    pub(super) asked_folders: std::collections::HashSet<String>,
    /// Such a question is open.
    pub(super) asking: bool,
    /// The status it took last: the same again changes only its own card, if that (#863). Without
    /// one the pane has no state ([`Workspace::drop_states`]).
    pub(super) last: Option<PulseInfo>,
    /// The sweeps since its agent last said anything ([`super::awake`]).
    pub(super) silent: u32,
    /// Put off, or marked as unread, by the user ([`super::later`]).
    pub(super) put: Option<Put>,
    /// The command it waits for, once somebody looked at it ([`super::quiet`]).
    pub(super) command: Option<super::quiet::Command>,
}

impl PanePulse {
    /// A new pane's, whose agent did `left` when the app was closed.
    pub(super) fn after(left: Option<LeftState>) -> Self {
        PanePulse { left, put: left.and_then(|left| left.put), ..PanePulse::default() }
    }

    /// What the session records of it, whose agent runs `version`.
    pub(super) fn leaves(&self, version: Option<Version>) -> Option<LeftState> {
        let (seen, put) = (self.seen, self.put);
        let now = self.since.map(|(state, _)| LeftState {
            state,
            since: self.at,
            seen,
            put,
            version: None,
        });
        // Of one at rest, too, what the user put on it and which version it is.
        let rests = || LeftState {
            state: AgentState::Done,
            since: self.at,
            seen: true,
            put,
            version: None,
        };
        let known = put.is_some() || version.is_some();
        let left = now.or(self.left.map(|left| LeftState { put, ..left }));
        Some(LeftState { version, ..left.or(known.then(rests))? })
    }

    /// Its agent's turn ended `at` (ms since the epoch), says the agent's own record.
    pub(super) fn ended_at(&mut self, at: u64) {
        if let Some((AgentState::Done, since)) = &mut self.since {
            *since = mono_ms() as i64 - epoch_now_ms().saturating_sub(at) as i64;
            self.at = at;
        }
    }
}

/// `settings.pulse` as the app runs with it.
pub(super) fn settings(cx: &App) -> PulseSettings {
    cx.try_global::<PulseSettings>().cloned().unwrap_or_default()
}

/// How far a blinking frame has swollen `ms` into its `cycle`, 0 to 1: up over the first half, down
/// over the second, each eased in and out.
fn swell(ms: u64, cycle: u64) -> f32 {
    let t = (ms % cycle) as f32 / cycle as f32;
    Curve::EASE_IN_OUT.at(1.0 - (2.0 * t - 1.0).abs())
}

/// The shape of a state's mark (#752): the states read apart without their colours.
pub(super) fn mark_shape(state: AgentState) -> MarkShape {
    match state {
        AgentState::NeedsYou => MarkShape::Target,
        AgentState::Working => MarkShape::Arc,
        AgentState::Done => MarkShape::Dot,
    }
}

/// The room a state's mark takes at a header's right end, some of it before the mark so the pointer
/// finds it.
pub(super) fn mark_room(frame: &FrameMetrics) -> f32 {
    frame.status_dot + 10.0
}

/// The mark of `state`, `size` px square, the same in the sidebar, the pane header and Ctrl+K, on
/// the opaque ground `on` it sits on.
pub(crate) fn state_mark(state: AgentState, on: Rgba, size: f32, t: &ChromeTheme) -> AnyElement {
    trunkr_ui::mark(mark_shape(state), on_ground(t.state(state.color()), on, t), on, size)
}

/// A mark's `colour` on the ground `on`: on a colour of its own that a theme gives a row it stands
/// out, filled marks too (#1199); on the window's grounds it stays as it is.
fn on_ground(colour: Rgba, on: Rgba, t: &ChromeTheme) -> Rgba {
    let own = [t.bg, t.bg_active, t.bg_elev, t.ground].contains(&on);
    if own { colour } else { colour.visible_on(on) }
}

/// The swell's cycle at the set speed, in ms.
fn cycle(cx: &App) -> u64 {
    motion::ms(cx, SWELL_MS).max(1)
}

/// The step of the swell `ms` into its `cycle`.
fn step_at(ms: u64, cycle: u64) -> u8 {
    (swell(ms, cycle) * SWELL_STEPS).round() as u8
}

/// The running blink: when it started (`mono_ms`), and the step it was drawn at.
#[derive(Clone, Copy, Debug)]
pub(super) struct Blink {
    since: u64,
    drawn: u8,
}

impl Blink {
    fn start(now: u64) -> Blink {
        Blink { since: now, drawn: 0 }
    }

    /// A display frame at `now`: whether the look moved on a step, and so is drawn again.
    fn frame(&mut self, now: u64, cycle: u64) -> bool {
        let step = step_at(now.saturating_sub(self.since), cycle);
        std::mem::replace(&mut self.drawn, step) != step
    }

    /// How far the frame is swollen as drawn, 0 to 1.
    fn swell(&self) -> f32 {
        f32::from(self.drawn) / SWELL_STEPS
    }
}

impl Workspace {
    #[cfg(debug_assertions)]
    pub(super) fn simulate_pulse(
        &mut self,
        action: &super::SimulatePulse,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let payload = match action.k.as_str() {
            "approval" => r#"{"k":"input","label":"Needs input","needsApproval":true}"#.to_owned(),
            k => {
                let mut label = k.to_owned();
                if let Some(first) = label.get_mut(..1) {
                    first.make_ascii_uppercase();
                }
                format!(
                    r#"{{"k":"{k}","label":"{label}","detail":"main.rs","dur":"1m4s","wk":61,"s5":82,"model":"claude-opus-4-8"}}"#
                )
            }
        };
        let line = format!("{}{payload}", trunkr_pulse::PULSE_PREFIX);
        let Some(info) = trunkr_pulse::parse_pulse_osc(&line) else {
            log::error!("workspace::SimulatePulse: no status {:?}", action.k);
            return;
        };
        if let Some(pane) = self.panes.get(&self.active) {
            pane.view.update(cx, |view, cx| view.set_status(info, cx));
        }
    }

    /// The status of `pane`'s agent, if it has one.
    pub(super) fn pulse_of(&self, pane: PaneId, cx: &App) -> Option<PulseInfo> {
        self.panes.get(&pane)?.view.read(cx).pulse().cloned()
    }

    /// What the user reads of pane `id`'s agent, the one reading for every mark, frame, list and
    /// count: it needs them while a question of its waits for their click, while it waits at its
    /// plan's limit or on its way to another account, else what its status says.
    pub(super) fn pane_state(&self, id: PaneId, cx: &App) -> Option<AgentState> {
        let waits = self.waits_words(id).is_some();
        if waits || self.failover_holds(id, cx) || self.question_of(id).is_some() {
            return Some(AgentState::NeedsYou);
        }
        let pane = self.panes.get(&id)?;
        let info = pane.view.read(cx).pulse().filter(|_| pane.pulse.last.is_some());
        // One that waits at its limit neither works nor is done, whatever it says.
        let state = shown_state(info, pane.pulse.seen);
        state.filter(|state| *state == AgentState::NeedsYou || !pane.limit.is_met())
    }

    /// Whether pane `id`'s agent is at work, also while a question of its tools waits for the user.
    pub(super) fn agent_works(&self, id: PaneId, cx: &App) -> bool {
        self.pane_state(id, cx) == Some(AgentState::Working)
            || self.question_of(id).is_some()
                && shown_state(self.pulse_of(id, cx).as_ref(), true) == Some(AgentState::Working)
    }

    /// The status was switched off: every mark goes, and no wait is left to be reminded of. A pane
    /// has a state again with its agent's next report.
    pub(super) fn drop_states(&mut self, cx: &mut Context<Self>) {
        // Nor does a pane go to another account: nobody would see it arrive. One between two
        // programs starts all the same.
        let on_their_way: Vec<PaneId> = self.failover.keys().copied().collect();
        for pane in on_their_way.into_iter().filter(|&pane| !self.moving(pane)).collect::<Vec<_>>()
        {
            self.leave_switch(pane, cx);
        }
        for pane in self.panes.keys().copied().collect::<Vec<_>>() {
            self.unpromise(pane, cx);
        }
        for pane in self.panes.values_mut() {
            pane.limit.over();
            let PanePulse { last, since, wait, seen, last_notice, put, .. } = &mut pane.pulse;
            (*last, *since, *wait, *put) = (None, None, None, None);
            (*seen, *last_notice) = (false, None);
        }
        cx.notify();
    }

    /// What pane `id`'s `state` says on hover ("Needs you: wants your approval, 4 min").
    pub(super) fn state_tip(&self, id: PaneId, state: AgentState, cx: &App) -> String {
        let doing = self.pane_doing(id, cx);
        state_line(state, doing.as_deref(), self.held_ms(id, mono_ms()).unwrap_or(0))
    }

    /// What stands behind pane `id`'s state ([`state::doing`]): the question it asks, or that its
    /// plan is used up.
    pub(super) fn pane_doing(&self, id: PaneId, cx: &App) -> Option<String> {
        if let Some((asks, _)) = self.question_of(id) {
            return Some(asks);
        }
        if let Some((line, _)) = self.waits_words(id) {
            let name = line.starts_with("Trunkr");
            return Some(if name { line.into() } else { line[..1].to_lowercase() + &line[1..] });
        }
        if let Some((ms, command)) = self.quiet_of(id, cx) {
            return Some(trunkr_pulse::quiet::line(ms, command));
        }
        if let Some(line) = self.limit_line(id, cx) {
            return Some(line[..1].to_lowercase() + &line[1..]);
        }
        self.pulse_of(id, cx).and_then(|info| state::doing(&info))
    }

    /// Asks again every [`SWEEP`] whether a pane has been blocked on the user for too long.
    pub(super) fn start_wait_sweep(window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(SWEEP).await;
                let swept = this.update_in(cx, |ws, window, cx| {
                    ws.sweep_later(window, cx);
                    ws.sweep_waits(window, cx);
                    ws.tick_ages(cx);
                    ws.sweep_quiet(cx);
                    ws.watch_awake(cx);
                    ws.note_presence(cx);
                });
                // A torn-off pane's window that drew the workspace last closed: gpui knows no
                // window for it until the next frame. The next sweep looks again (#417).
                if swept.is_err() && this.upgrade().is_none() {
                    return;
                }
            }
        })
        .detach();
    }

    /// Pane `id`, in which no agent has spoken yet, printed something a while ago: a look for the
    /// start report of an agent that started there, while Pulse is on. A fresh agent then shows
    /// Ready before its first prompt.
    pub(super) fn look_for_start(&self, id: PaneId, cx: &mut Context<Self>) {
        let Some(root) = self.launcher.queue_root().filter(|_| crate::pulse::enabled(cx)) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { read_reports(&root, vec![id]) });
            let reports = read.await;
            let _ = this.update(cx, |ws, cx| ws.take_start_reports(reports, cx));
        })
        .detach();
    }

    /// Whether a Claude Code in a pane has said what it does, so there is a hook that runs. One on a
    /// server has hooks of its own.
    pub(super) fn claude_spoke(&self) -> bool {
        self.panes.values().any(|p| {
            p.launch.ssh.is_none()
                && p.pulse.last.as_ref().is_some_and(|i| i.agent == Agent::Claude)
        })
    }

    fn take_start_reports(&mut self, reports: Vec<(PaneId, u64, String)>, cx: &mut Context<Self>) {
        for (id, at, state) in reports {
            if let Some(pane) = self.panes.get(&id) {
                pane.view.update(cx, |view, cx| view.take_start_report(at, &state, cx));
            }
        }
    }

    /// Pane `id` has the new status `info` (`handlePaneStatus`): its marks follow, the
    /// reminder's clock takes it in, and a move into a come-back state is told where the user will
    /// see it. `info` is the status the event was sent with, not the pane's
    /// latest: several statuses of one batch of output are each judged on their own.
    pub(super) fn on_pane_status(
        &mut self,
        id: PaneId,
        info: &PulseInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let talk = self.panes.get(&id).filter(|pane| pane.pulse.wait.is_some());
        let talk = talk.and_then(|pane| pane.agent.remembered.clone());
        self.session_over(id, info, cx);
        self.limit_status(id, info, window, cx);
        self.agent_status(id, info, cx);
        self.follow_place(id, info, cx);
        self.follow_agent(id, info, window, cx);
        self.watch_end(id, cx);
        let codex =
            info.agent == trunkr_pulse::Agent::Codex && info.status != trunkr_pulse::Status::Exited;
        let info = Some(info);
        let looked_at = self.looked_at(id, cx);
        let gone = !self.quit.under_way && self.says_it_left(id, info, cx);
        let Some(pane) = self.panes.get_mut(&id) else { return };
        let drawn = |p: &PanePulse| (p.wait, p.since, p.seen, p.put);
        let before = drawn(&pane.pulse);
        let again = pane.pulse.last.as_ref() == info;
        // A pane's first status may be a kept terminal's (#1185); a later one begins now.
        let first = pane.pulse.last.is_none();
        let status = |info: Option<&PulseInfo>| info.map(|i| i.status);
        let repeated = status(pane.pulse.last.as_ref()) == status(info);
        pane.pulse.last = info.cloned();
        pane.pulse.silent = 0;
        let kind = wait::wait_kind_of(info);
        let state = shown_state(info, false);
        let told = state.filter(|_| first).and_then(|s| pane.view.read(cx).since(s));
        // It says again what it was when the app was closed: no news, and as seen as it was then.
        let left = pane.pulse.left.take();
        // That its session is over says not that it got done: [`Self::say_kept_running`] does.
        let over = info.is_some_and(|info| info.key == Some(Key::Idle));
        // A chat is Ready until it has read its conversation, and only then says how that stands.
        let reads = state.is_none() && info.is_some_and(|info| info.key == Some(Key::Ready));
        let done = |left: &LeftState| left.state == AgentState::Done;
        pane.pulse.left = left.filter(|left| if done(left) { reads } else { over });
        let still = left.filter(|left| (first || done(left)) && left.is_still(state, told));
        let at = told.or(still.map(|left| left.since));
        let held = at.map_or(0, |at| epoch_now_ms().saturating_sub(at)) as i64;
        let began = mono_ms() as i64 - held;
        let rested = pane.pulse.since.is_some_and(|(s, _)| s == AgentState::Working)
            && state != Some(AgentState::Working);
        let was = pane.pulse.since.map(|(s, _)| s);
        if was != state {
            pane.pulse.since = state.map(|s| (s, began));
            pane.pulse.at = at.unwrap_or_else(epoch_now_ms);
        }
        // A question after an approval is the same state, but a wait of its own.
        pane.pulse.wait = wait::next_wait(pane.pulse.wait, kind, began);
        let same = (before.0.map(|w| w.since), was) == (pane.pulse.wait.map(|w| w.since), state);
        let waited =
            before.0.filter(|was| pane.pulse.wait.is_none_or(|now| now.since != was.since));
        let still_so = same || still.is_some();
        pane.pulse.put = pane.pulse.put.filter(|put| !gone && put.lasts(was, state, still_so));
        // Kept from before the app's start: its notice now, or the one it had then, is the word for
        // it, no reminder right behind that one.
        if held >= DEFAULT_STUCK_AFTER_MS || still.is_some() {
            pane.pulse.wait = pane.pulse.wait.map(wait::mark_escalated);
        }
        // Any other status ends a Done that was seen: the next one shows again. Done once more (a
        // repeated report) leaves it seen, and one the user watches come is seen at once.
        let done = state == Some(AgentState::Done);
        let was_seen = still.is_some_and(|left| left.seen) || repeated && pane.pulse.seen;
        pane.pulse.seen = done && (looked_at || was_seen);
        let notice = display::next_notice(info, &mut pane.pulse.last_notice);
        let notice = notice.filter(|_| still.is_none());
        let news = !again || before != drawn(&pane.pulse) || notice.is_some();
        if let Some((wait, talk)) = waited.zip(talk) {
            self.note_wait(talk, wait.since, cx);
        }
        if !same {
            self.day_goes_on(cx);
        }
        if rested {
            self.agent_rested(id, cx);
            // Never while it works: the offer is Trunkr's, no word on the agent.
            if codex {
                self.offer_codex_tools(id, cx);
            }
        }
        if let Some(notice) = notice {
            let kind = notice.kind;
            let ends = kind != Kind::NeedsYou;
            let held = self.panes.get_mut(&id).filter(|_| ends).map(|pane| &mut pane.limit);
            let notice = match held {
                Some(limit) => limit.hold(notice),
                None => Some(notice),
            };
            if let Some(notice) = notice {
                self.tell_notice(id, notice, window, cx);
            }
            // Agents make worktrees in their turns.
            if kind == Kind::Done {
                self.look_after_pane(id, None, cx);
            }
        }
        self.keep_blinking(window, cx);
        // A working agent reports each of its tool calls: the same status again leaves the other
        // cards and the chrome as they were (#863). What it changed elsewhere notified already.
        if news {
            cx.notify();
        } else {
            self.notify_part(Part::Card(id), cx);
        }
    }

    /// The app was closed while agents worked. Once their terminals had [`BACK_IN`] to say what
    /// they do now, one quiet line says how many went on.
    pub(super) fn tell_kept_running(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let worked =
            |p: &super::Pane| p.pulse.left.is_some_and(|left| left.state == AgentState::Working);
        let worked: Vec<PaneId> =
            self.panes.iter().filter(|(_, p)| worked(p)).map(|(id, _)| *id).collect();
        if worked.is_empty() {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(BACK_IN).await;
            let _ = this.update(cx, |ws, cx| ws.say_kept_running(&worked, cx));
        })
        .detach();
    }

    /// Of the agents that `worked` when the app was closed, one that said nothing since, or only that
    /// its session is over, is at rest: it got done meanwhile, and has its mark for that once. The
    /// others went on.
    fn say_kept_running(&mut self, worked: &[PaneId], cx: &mut Context<Self>) {
        for id in worked {
            let Some(pane) = self.panes.get(id).filter(|p| p.pulse.left.is_some()) else {
                continue;
            };
            let agent = pane.agent.remembered.as_ref().map_or(Agent::Program, |talk| talk.agent);
            let over = pane.pulse.last.is_some();
            pane.view.update(cx, |view, cx| {
                view.set_status(PulseInfo::done(agent), cx);
                if over {
                    view.agent_ended(cx);
                }
            });
        }
        let works = |id: &&PaneId| {
            self.panes
                .get(id)
                .and_then(|p| p.pulse.since)
                .is_some_and(|(s, _)| s == AgentState::Working)
        };
        let line = match worked.iter().filter(works).count() {
            0 => return,
            1 => "1 agent kept running".to_owned(),
            n => format!("{n} agents kept running"),
        };
        self.say(Message::news(line, "").brief(), cx);
    }

    /// Tells the user `notice` about pane `id`, where they will see it, with its sound.
    pub(super) fn tell_notice(
        &mut self,
        id: PaneId,
        notice: display::Notice,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        // One that went on after a restart and broke off did not get done.
        let broke = self.broke_off(id, cx).filter(|_| notice.kind == Kind::Done);
        let notice = match broke {
            Some(why) => display::Notice { kind: Kind::NeedsYou, line: why.line().into() },
            None => notice,
        };
        let (pulse, kind) = (settings(cx), notice.kind);
        let (active, watched) = (window.is_window_active(), self.is_watched(id));
        let asks = kind == Kind::NeedsYou;
        // With the status off a line that says one is forged: it tells nobody anything. What a
        // helper finished goes to the agent that started it, not to the user.
        if !pulse.enabled() || kind == Kind::Done && self.reports_to_agent(id, cx) {
            return;
        }
        let Some(pane) = self.panes.get_mut(&id) else { return };
        let channel = notify_channel(&pulse.0, active, watched);
        let last = &mut pane.pulse.last_shown;
        let channel = channel.filter(|_| display::notice_due(last, kind, mono_ms()));
        // Home says it in its list.
        let channel = channel.filter(|channel| *channel == Channel::Os || !self.home_lists(cx));
        // One line here is about all of those.
        let channel = channel.filter(|channel| broke.is_none() || *channel == Channel::Os);
        // The overview shows it at the pane.
        let channel = channel.filter(|channel| !self.overview_lists() || *channel == Channel::Os);
        self.raise(id, notice, channel, watched && active, cx);
        // A pane that came to need the user rings the bell (#687).
        self.bell_rings += usize::from(asks);
        // A finished pane sounds only where the user does not look (#758).
        if asks || !(watched && active) {
            self.sound(kind, cx);
        }
    }

    /// A command that took long is over in pane `id`: one line, with the sound of what is done, where
    /// the user looks elsewhere.
    pub(super) fn command_ended(
        &mut self,
        id: PaneId,
        ran: &trunkr_core::long_run::Ran,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (active, watched) = (window.is_window_active(), self.is_watched(id));
        if active && watched || self.reports_to_agent(id, cx) {
            return;
        }
        let channel = notify_channel(&settings(cx).0, active, watched);
        let kind = if ran.failed { Kind::Failed } else { Kind::Done };
        let notice = display::Notice { kind, line: ran.line() };
        self.raise_as((ran.command.clone(), false), id, notice, channel, false, cx);
        self.sound(Kind::Done, cx);
    }

    /// Tells the user `m` of the limit of pane `id`'s plan, with all that goes with a pane that came
    /// to need them. It asks nothing that looking there would show, so it is a message in any case.
    pub(super) fn tell_limit(
        &mut self,
        id: PaneId,
        m: Message,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let active = window.is_window_active();
        if notify_channel(&settings(cx).0, active, self.is_watched(id)) == Some(Channel::Os) {
            let (title, line) = m.words();
            self.notify_system(id, title, line, cx);
        }
        self.say(m, cx);
        self.ring_for_user(cx);
    }

    /// The bell and the sound of a pane that came to need the user.
    pub(super) fn ring_for_user(&mut self, cx: &mut Context<Self>) {
        self.bell_rings += 1;
        self.sound(Kind::NeedsYou, cx);
    }

    /// Whether what pane `id` finishes goes to an agent: one started it, is still there, and the
    /// user has not taken the pane over since.
    pub(super) fn reports_to_agent(&self, id: PaneId, cx: &App) -> bool {
        let Some(started) = self.started.get(&id).filter(|s| !s.kept) else { return false };
        // What stands there may be the last word of one that ended.
        let gone = |info: PulseInfo| {
            info.status == trunkr_pulse::Status::Exited || self.agent_of(started.by, cx).is_none()
        };
        self.panes.contains_key(&started.by)
            && !self.pulse_of(started.by, cx).is_some_and(gone)
            && self.sends_freely(started.by, id)
    }

    /// The sound for a notice of `kind` (#758) while the sounds are on: needs you for a question,
    /// done for the rest. One for a storm: at most one a second over all panes, held as
    /// [`display::notice_due`] holds a pane's notices (a question after a Done still sounds).
    fn sound(&mut self, kind: Kind, cx: &mut App) {
        if crate::sound::on(cx) && display::notice_due(&mut self.last_sound, kind, mono_ms()) {
            let asks = kind == Kind::NeedsYou;
            crate::sound::play(if asks { Sound::NeedsYou } else { Sound::Done }, cx);
        }
    }

    /// Whether the user looks at pane `id`: the active pane of the tab on screen, no page, no
    /// document and no Settings over it; or the torn-off pane last clicked into, whose own window says whether it
    /// is in front.
    fn is_watched(&self, id: PaneId) -> bool {
        let bare = self.panes_in_front() && self.open.settings.is_none();
        let in_front = bare && layout::contains(self.tabs.active(), id);
        id == self.active && (self.detached.panes.contains_key(&id) || in_front)
    }

    /// [`Self::is_watched`] with the window that shows the pane in front.
    pub(super) fn looked_at(&self, id: PaneId, cx: &App) -> bool {
        self.is_watched(id) && cx.active_window() == Some(self.window_of(id))
    }

    /// The reminder (`sweepWaits`): a pane blocked longer than ten minutes says so once more, on
    /// the same channel a first notice would take.
    fn sweep_waits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = mono_ms() as i64;
        let order: Vec<PaneId> = self.tabs.iter().flat_map(layout::panes).collect();
        let waits: Vec<(String, WaitState)> = order
            .iter()
            .filter(|id| self.put_off(**id).is_none())
            .filter_map(|id| Some((layout::leaf_id(*id), self.panes.get(id)?.pulse.wait?)))
            .collect();
        let refs = waits.iter().map(|(leaf, w)| (leaf.as_str(), w));
        let pulse = settings(cx);
        for due in wait::due_escalations(refs, now, DEFAULT_STUCK_AFTER_MS) {
            let Some(id) = layout::pane_of(&due.leaf_id) else { continue };
            if let Some(w) = self.panes.get_mut(&id).and_then(|p| p.pulse.wait.as_mut()) {
                *w = wait::mark_escalated(*w);
            }
            // The main window's focus: a torn-off pane is never the one looked at in it.
            let watched = self.is_watched(id) && !self.detached.panes.contains_key(&id);
            let active = window.is_window_active();
            let channel = notify_channel(&pulse.0, active, watched);
            self.raise(id, display::escalation_notice(due.waited_ms), channel, false, cx);
        }
    }

    /// Draws the times the rows and the marks' tooltips say again once a minute while a pane has a
    /// state (#753).
    fn tick_ages(&mut self, cx: &mut Context<Self>) {
        let minute = mono_ms() / 60_000;
        let aging = !self.asks.is_empty() || self.panes.values().any(|p| p.pulse.since.is_some());
        if minute != self.age_minute && aging {
            self.age_minute = minute;
            cx.notify();
        }
    }

    /// How long pane `id`'s state has held at `now` (`mono_ms`), in ms; for one that needs the user,
    /// how long this question has waited.
    pub(super) fn held_ms(&self, id: PaneId, now: u64) -> Option<u64> {
        Some((now as i64).saturating_sub(self.held_since(id)?).max(0) as u64)
    }

    /// When that began (`mono_ms`, below 0 before the app's start).
    pub(super) fn held_since(&self, id: PaneId) -> Option<i64> {
        let pulse = &self.panes.get(&id)?.pulse;
        let since = pulse.wait.map(|w| w.since);
        let asked = self.question_of(id).map(|(_, asked)| asked as i64);
        let waits = self.waits_words(id).map(|(_, since)| since as i64);
        since.or(asked).or(waits).or(pulse.since.map(|(_, since)| since))
    }

    /// The same in short, as a row says it (#753).
    pub(super) fn state_age(&self, id: PaneId, now: u64) -> Option<String> {
        self.held_ms(id, now).map(display::age)
    }

    /// The open pane with leaf id `leaf`.
    pub(super) fn open_pane_of(&self, leaf: &str) -> Option<PaneId> {
        layout::pane_of(leaf).filter(|id| self.panes.contains_key(id) || self.is_browser(*id))
    }

    /// A notification, a message or a row of the bell about the pane with leaf id `leaf` was clicked:
    /// its window comes forward with that pane active, wherever it is. One closed meanwhile is
    /// nowhere to go.
    pub fn show_pane_of(&mut self, leaf: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.open_pane_of(leaf) else { return };
        self.leave_settings(cx);
        if self.focus_detached(id, cx) {
            return;
        }
        window.activate_window();
        self.select_tab_of(id, window, cx);
        if self.maximized_in_tab().is_some_and(|m| m != id) {
            self.restore();
        }
        self.activate(id, window, cx);
    }

    /// Starts the blink ([`Self::start_blink`]) and draws it.
    pub(super) fn keep_blinking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.start_blink(window, cx) {
            cx.notify();
        }
    }

    /// Starts the blink, unless it runs already or nothing blinks; it stops itself once nothing
    /// does. It looks at each frame of the main window, not at a timer, and draws again only when
    /// the look moved on a step ([`SWELL_STEPS`]). While nothing may move (`trunkr_ui::motion`) it
    /// does not run: the frame stays tinted.
    pub(super) fn start_blink(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // A minimized main window takes the frames up again when it comes back; a window of
        // its own could close with the blink still waiting for its next frame.
        let elsewhere = window.window_handle() != self.main_window;
        if self.blink.is_some() || elsewhere || !motion::moving(cx) || !self.blinking(cx) {
            return false;
        }
        self.blink = Some(Blink::start(mono_ms()));
        cx.on_next_frame(window, Self::blink_frame);
        true
    }

    /// A frame of the main window while the blink runs: drawn again if the look moved on a step,
    /// the blink's end once nothing blinks or nothing may move.
    fn blink_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut blink) = self.blink else { return };
        if !self.blinking(cx) || !motion::moving(cx) {
            self.blink = None;
            cx.notify();
            return;
        }
        let moved = blink.frame(mono_ms(), cycle(cx));
        self.blink = Some(blink);
        if moved {
            // Only the blinking frames are drawn again: a notify of the workspace would draw every
            // card.
            for &id in &self.on_screen {
                if self.blink_color_of(id, cx).is_some() {
                    self.notify_part(Part::Card(id), cx);
                }
            }
        }
        cx.on_next_frame(window, Self::blink_frame);
    }

    /// Whether a frame blinks: a pane on screen needs the user.
    fn blinking(&self, cx: &App) -> bool {
        self.on_screen.iter().any(|&id| self.blink_color_of(id, cx).is_some())
    }

    /// The colour pane `id`'s frame blinks in, if it does: it needs the user. Not for all that wait
    /// since a restart, side by side: a line under each says so.
    pub(super) fn blink_color_of(&self, id: PaneId, cx: &App) -> Option<Rgba> {
        if self.waits_since_restart(id).is_some() {
            return None;
        }
        let state = self.state_shown(id, cx).filter(|&s| s == AgentState::NeedsYou)?;
        Some(crate::theme::state(state.color(), cx))
    }

    /// Pane `id` was looked at: a click or a key into it, or it became the active pane while the
    /// window is active. Done, its mark goes until its next state, as one goes that comes while the
    /// user is in the pane. One that needs the user keeps its mark until answered.
    pub(super) fn pulse_seen(&mut self, id: PaneId, cx: &mut Context<Self>) {
        self.pane_seen(id, false, cx);
    }

    /// [`Self::pulse_seen`]; `came`: the user was elsewhere before.
    pub(super) fn pane_seen(&mut self, id: PaneId, came: bool, cx: &mut Context<Self>) {
        self.messages_seen(id, came, cx);
        self.read_who_went(Some(id));
        let Some(pane) = self.panes.get_mut(&id) else { return };
        if came && pane.pulse.put.take_if(|put| *put == Put::Unread).is_some() {
            cx.notify();
        }
        let done = shown_state(pane.pulse.last.as_ref(), false) == Some(AgentState::Done);
        if done && !pane.pulse.seen {
            pane.pulse.seen = true;
            cx.notify();
        }
    }

    /// How far a blinking frame is swollen, 0 to 1, while the blink runs.
    pub(super) fn blink_swell(&self) -> Option<f32> {
        self.blink.map(|b| b.swell())
    }

    /// The mark at the header's right end while pane `id`'s agent has a state: it never gives way,
    /// and says on hover what the state is about.
    pub(super) fn render_mark(
        &self,
        id: PaneId,
        frame: &FrameMetrics,
        t: &ChromeTheme,
        cx: &App,
    ) -> Option<AnyElement> {
        let mark = self.mark_shown(id, t.bg, frame.status_dot, t, cx)?;
        let mark = div()
            .debug_selector(move || format!("pane-mark-{id}"))
            .flex()
            .items_center()
            .justify_end()
            .h_full()
            .w(px(mark_room(frame)))
            .child(mark);
        let tip = Tip::new(("pane-mark", id), self.mark_tip(id, cx), mark);
        Some(tip.flex_none().h_full().into_any_element())
    }

    /// Every shell pane for the Ctrl+K picker, tab by tab (#276), named as the sidebar names it. A
    /// browser pane has no shell and no Pulse, and [`show_pane_of`](Self::show_pane_of) goes to
    /// none.
    pub(super) fn open_panes(&self, cx: &App) -> Vec<OpenPane> {
        let mut open = Vec::new();
        for index in 0..self.tabs.count() {
            for id in self.panes_in_tab(index) {
                if !self.panes.contains_key(&id) {
                    continue;
                }
                let state = self.state_shown(id, cx);
                open.push(OpenPane {
                    id,
                    name: self.pane_label(id, cx).to_string(),
                    agent: self.agent_of(id, cx).map_or("", |agent| agent.name).to_owned(),
                    tab: self.tab_label(index, cx).to_string(),
                    place: match self.spot_of_tab(index) {
                        Some(_) => self.place_label(id, cx),
                        None => self.folder_label(id).unwrap_or_default(),
                    },
                    state: state.map_or("", AgentState::word),
                    needs_you: state == Some(AgentState::NeedsYou),
                });
            }
        }
        open
    }
}

/// The start reports of `panes` (each spawned as `pane-<id>`): when written, and the state.
fn read_reports(root: &Path, panes: Vec<PaneId>) -> Vec<(PaneId, u64, String)> {
    let report = |id: PaneId| {
        let (at, state) = queue::read_session_start(root, &layout::leaf_id(id))?;
        Some((id, trunkr_core::clock::epoch_ms(at), state))
    };
    panes.into_iter().filter_map(report).collect()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::pane::Shell;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use trunkr_core::layout::Tabs;
    use trunkr_core::palette::ThemeId;
    use trunkr_core::shell::PaneLaunch;
    use trunkr_pulse::Status;
    use trunkr_ui::motion::{Mode, Motion};

    impl PanePulse {
        /// As if a second had passed since its last notice.
        pub(in crate::workspace) fn forget_told(&mut self) {
            self.last_shown = None;
        }
    }

    /// A 60 Hz display's frames after `start` for `ms`, in whole ms as `mono_ms` has them.
    fn frames(start: u64, ms: u64) -> impl Iterator<Item = u64> {
        (1..=ms * 60 / 1000).map(move |n| start + n * 1000 / 60)
    }

    #[test]
    fn the_swell_eases_in_and_out_over_each_half_of_its_cycle() {
        assert_eq!(swell(0, 1400), 0.0);
        assert_eq!(swell(700, 1400), 1.0);
        assert_eq!(swell(1400, 1400), 0.0);
        // CSS `ease-in-out` from 0 to 1 over the first half, and back over the second.
        for ms in [100, 175, 350, 525, 650] {
            let up = Curve::EASE_IN_OUT.at(ms as f32 / 700.0);
            assert!((swell(ms, 1400) - up).abs() < 1e-6, "{ms} ms");
            assert!((swell(1400 - ms, 1400) - up).abs() < 1e-5, "{} ms", 1400 - ms);
        }
        // Not the quadratic the ticker drew, which is at 0.125 a quarter of the way up.
        assert!((swell(175, 1400) - 0.129).abs() < 1e-3);
        // At the Fast speed, the same swell in 840 ms.
        assert_eq!(swell(420, 840), 1.0);
        assert_eq!(swell(840 + 210, 840), swell(350, 1400));
    }

    #[test]
    fn the_blink_draws_a_frame_per_step_and_never_skips_one() {
        let mut blink = Blink::start(5_000);
        let mut drawn = vec![blink.drawn];
        for now in frames(5_000, 3 * SWELL_MS) {
            if blink.frame(now, SWELL_MS) {
                drawn.push(blink.drawn);
            }
            // Within half a step of the curve at every frame: the ticker lagged up to 100 ms.
            let exact = swell(now - 5_000, SWELL_MS);
            assert!((blink.swell() - exact).abs() <= 0.5 / SWELL_STEPS + 1e-6, "at {now}");
        }
        // Each step up and each down drawn once: 40 frames a swell of the 84 the display offers.
        assert_eq!(drawn.len(), 1 + 3 * 40);
        // One step at a time, even where the swell is steepest: the ticker jumped up to 0.27.
        assert!(drawn.windows(2).all(|w| w[0].abs_diff(w[1]) == 1), "{drawn:?}");
    }

    /// Panes 1 to `panes` side by side in a window in the background, the first one active.
    pub(in crate::workspace) fn setup(
        cx: &mut TestAppContext,
        panes: u64,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
            // Moving whatever the OS asks: a window that gets the focus reads its wish again.
            motion::set(cx, Motion { mode: Mode::On, ..Motion::default() });
        });
        // The pane's pty has threads of its own, which wake its tasks from outside the test's
        // thread: gpui's check for that stands down.
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let ids: Vec<(PaneId, PaneLaunch)> =
                (1..=panes).map(|id| (id, PaneLaunch::default())).collect();
            let tabs = Tabs::new(&ids);
            // Panes whose shells never started: the blink needs their status, not their output.
            let shells = ids
                .into_iter()
                .map(|(id, launch)| {
                    let none = || "none".to_owned();
                    let shell = Shell::start_pane(
                        Err(none()),
                        Some(none()),
                        trunkr_core::theme_file::Palette::builtin(ThemeId::default()),
                    )
                    .unwrap();
                    (id, launch, shell)
                })
                .collect();
            let mut ws = Workspace::new(tabs, shells, launcher, false, window, cx);
            // No shell here prints, which ends the boot screen over the panes and their clicks.
            ws.boot = super::super::Boot::Gone;
            ws
        });
        super::super::ssh_exit::wait_until_ended(&view, cx);
        (view, cx)
    }

    pub(in crate::workspace) fn set_status(
        view: &Entity<Workspace>,
        id: PaneId,
        status: Status,
        cx: &mut VisualTestContext,
    ) {
        set_info(view, id, PulseInfo { status, label: "x".into(), ..PulseInfo::default() }, cx);
    }

    /// Pane `id` waits for a permission.
    pub(in crate::workspace) fn ask_approval(
        view: &Entity<Workspace>,
        id: PaneId,
        cx: &mut VisualTestContext,
    ) {
        let status = Status::Waiting;
        set_info(view, id, PulseInfo { status, needs_approval: true, ..Default::default() }, cx);
    }

    /// Pane `id` has waited for the user since `since` (`mono_ms`).
    fn waits_since(view: &Entity<Workspace>, id: PaneId, since: i64, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.panes.get_mut(&id).unwrap().pulse.wait.as_mut().unwrap().since = since;
            })
        });
    }

    pub(in crate::workspace) fn set_info(
        view: &Entity<Workspace>,
        id: PaneId,
        info: PulseInfo,
        cx: &mut VisualTestContext,
    ) {
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&id].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(info, cx));
        });
        cx.run_until_parked();
    }

    /// Pane `id` waits on the user since `ms` before now.
    pub(in crate::workspace) fn waited(
        view: &Entity<Workspace>,
        id: PaneId,
        ms: i64,
        cx: &mut VisualTestContext,
    ) {
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let wait = ws.panes.get_mut(&id).unwrap().pulse.wait.as_mut().expect("no wait");
                wait.since -= ms;
                cx.notify();
            })
        });
    }

    /// What pane `id`'s mark says, and nothing for no mark.
    fn state(
        view: &Entity<Workspace>,
        id: PaneId,
        cx: &mut VisualTestContext,
    ) -> Option<AgentState> {
        cx.update(|_, cx| view.read(cx).pane_state(id, cx))
    }

    /// #534: a pane that needs the user says how long beside its mark. Where the sidebar is too narrow
    /// for that and its name, the time goes and the name has its room, and the mark stays inside the
    /// row, with the window's icon too.
    #[gpui::test]
    fn a_waiting_panes_row_keeps_its_name(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        ask_approval(&view, 2, cx);
        waited(&view, 2, 5 * 60_000, cx);
        let look = |width: f32, cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.dragged = Some(width)));
            draw(cx);
            let row = cx.debug_bounds("pane-row-2").expect("the pane's row is drawn");
            let age = cx.debug_bounds("pane-row-age-2").expect("no time in its row");
            let mark = cx.debug_bounds("pane-row-mark-2").expect("no mark in its row");
            assert!(
                mark.left() > row.center().x && mark.right() <= row.right(),
                "{row:?} {mark:?}"
            );
            // One that has no room is on a line of its own below the row, which cuts it off.
            let shows = age.top() < row.bottom();
            assert!(!shows || age.right() < mark.left(), "{age:?} {mark:?}");
            shows
        };
        let narrowest = trunkr_core::sidebar::SIDEBAR_MIN_WIDTH;
        assert_eq!((look(narrowest, cx), look(400.0, cx)), (false, true));
        super::super::tearoff::tests::tear_off(&view, 2, cx);
        assert_eq!((look(narrowest, cx), look(400.0, cx)), (false, true), "in its own window");
    }

    /// The pointer rests where it is for `ms`.
    pub(in crate::workspace) fn rest(ms: u64, cx: &mut VisualTestContext) {
        cx.run_until_parked();
        // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
        let delay = Duration::from_millis(ms + 20);
        std::thread::sleep(delay);
        cx.executor().advance_clock(delay);
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }

    /// What the tooltip says once the pointer has rested at `at`; `None`: there is none.
    pub(in crate::workspace) fn tip_at(
        view: &Entity<Workspace>,
        at: gpui::Point<gpui::Pixels>,
        cx: &mut VisualTestContext,
    ) -> Option<gpui::SharedString> {
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        rest(trunkr_core::timers::TooltipClock::DELAY_MS, cx);
        let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
        cx.update(|_, cx| overlay.read(cx).tip_text().cloned())
    }

    /// #513: a browser pane's feed stops when the last agent in its tab finishes, plays on when
    /// one works again or on a click, and a tab no agent worked in never stops it.
    #[gpui::test]
    fn a_feed_stops_when_the_tabs_last_agent_finishes(cx: &mut TestAppContext) {
        // Where this run can show no page, no browser pane opens.
        if !trunkr_core::flags::Flags::this_build().browser_pane {
            return;
        }
        let (view, cx) = setup(cx, 2);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.split_browser(&super::super::browser::SplitBrowser, window, cx);
                // A feed: a local page is never stopped.
                let feed = serde_json::json!({"url": "https://www.youtube.com/shorts"});
                ws.tabs.set_browser(ws.active, feed);
            })
        });
        cx.run_until_parked();
        let browser = cx.update(|_, cx| view.read(cx).active);
        cx.update(|_, cx| assert!(view.read(cx).is_browser(browser)));
        let paused = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).browser_paused(browser, cx))
        };
        assert!(!paused(cx), "no agent worked yet");
        set_status(&view, 1, Status::Done, cx);
        assert!(!paused(cx), "done without having worked beside the pane");
        set_status(&view, 1, Status::Working, cx);
        set_status(&view, 2, Status::Working, cx);
        assert!(!paused(cx));
        set_status(&view, 1, Status::Done, cx);
        assert!(!paused(cx), "the other agent still works");
        set_status(&view, 2, Status::Waiting, cx);
        assert!(paused(cx), "the last one stopped working");
        set_status(&view, 1, Status::Working, cx);
        assert!(!paused(cx), "one works again");
        set_status(&view, 1, Status::Done, cx);
        assert!(paused(cx));
        // The card's click: it plays on through the frames that follow.
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.play_browser_on(browser, cx);
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(!paused(cx));
    }

    pub(in crate::workspace) fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    /// A click on what the window drew last under `selector`, and the frame after it.
    pub(in crate::workspace) fn click_on(selector: &'static str, cx: &mut VisualTestContext) {
        draw(cx);
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        draw(cx);
    }

    /// Each state is one mark in the pane's row and its header, and an idle agent has none; only one
    /// that needs the user says how long, from its first minute on.
    #[gpui::test]
    fn a_state_is_one_mark_in_the_row_and_the_header(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        let shown = |cx: &mut VisualTestContext| {
            draw(cx);
            let seen =
                |what: &'static str, cx: &mut VisualTestContext| cx.debug_bounds(what).is_some();
            ["pane-row-mark-2", "pane-mark-2", "pane-row-age-2"].map(|what| seen(what, cx))
        };
        assert_eq!(shown(cx), [false; 3], "a plain shell");
        set_status(&view, 2, Status::Idle, cx);
        assert_eq!(shown(cx), [false; 3], "at rest");
        set_status(&view, 2, Status::Working, cx);
        assert_eq!(shown(cx), [true, true, false], "at work");
        set_status(&view, 2, Status::Waiting, cx);
        assert_eq!(shown(cx), [true, true, false], "waiting since now");
        waited(&view, 2, 60_000, cx);
        assert_eq!(shown(cx), [true; 3], "waiting");
        set_status(&view, 2, Status::Done, cx);
        assert_eq!(shown(cx), [true, true, false], "done");
        set_status(&view, 2, Status::Exited, cx);
        assert_eq!(shown(cx), [false; 3], "ended");
    }

    /// The mark that calls the user opens its agent, however often it is clicked: it stays under the
    /// pointer, and the × has a place of its own. That one ends an agent which waits or works only
    /// with the user's yes.
    #[gpui::test]
    fn the_mark_of_a_waiting_agent_is_no_close(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        // Its shell runs, as that of any agent does: one that ended is closed without a question.
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.ssh_panes.clear();
                ws.panes.values_mut().for_each(|p| p.refusal = None);
            })
        });
        ask_approval(&view, 2, cx);
        draw(cx);
        let bounds = |what: &'static str, cx: &mut VisualTestContext| {
            cx.debug_bounds(what).unwrap_or_else(|| panic!("{what} is not drawn"))
        };
        let mark = bounds("pane-row-mark-2", cx);
        cx.simulate_mouse_move(mark.center(), None, gpui::Modifiers::none());
        draw(cx);
        assert_eq!(bounds("pane-row-mark-2", cx), mark, "it moved from under the pointer");
        let close = bounds("pane-row-close-2", cx);
        assert!(close.right() <= mark.left(), "{close:?} {mark:?}");
        let look = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                let asked = ws.overlay.read(cx).top_dialog_title(cx).map(|title| title.to_string());
                (ws.active, ws.panes.contains_key(&2), asked)
            })
        };
        for _ in 0..2 {
            click_on("pane-row-mark-2", cx);
            assert_eq!(look(cx), (2, true, None));
        }
        let asked = Some("Close this pane?".to_owned());
        for status in [Status::Waiting, Status::Working] {
            set_status(&view, 2, status, cx);
            cx.simulate_mouse_move(mark.center(), None, gpui::Modifiers::none());
            click_on("pane-row-close-2", cx);
            assert_eq!(look(cx), (2, true, asked.clone()), "{status:?}");
            cx.simulate_keystrokes("escape");
            draw(cx);
            assert_eq!(look(cx), (2, true, None), "{status:?}");
        }
    }

    /// #753: a state says how long it has held; another word for the same state (another tool)
    /// keeps the time, another state starts it again.
    #[gpui::test]
    fn a_state_keeps_its_start_until_another_begins(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        set_status(&view, 2, Status::Working, cx);
        let since = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).panes[&2].pulse.since).expect("a state's start")
        };
        let (works, at) = since(cx);
        assert_eq!(works, AgentState::Working);
        let age = |now, cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).state_age(2, now)).expect("an age")
        };
        assert_eq!(age(at as u64 + 4 * 60_000, cx), "4m");
        // A start no clock reaches: kept, or replaced by now.
        let far = i64::MAX / 2;
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.panes.get_mut(&2).unwrap().pulse.since = Some((works, far)))
        });
        let label = "y".into();
        set_info(&view, 2, PulseInfo { status: Status::Working, label, ..Default::default() }, cx);
        assert_eq!(since(cx), (works, far), "the same state started again");
        set_status(&view, 2, Status::Done, cx);
        let (done, at) = since(cx);
        assert_eq!(done, AgentState::Done);
        assert!(at < far, "a new state kept the old start");
        assert_eq!(age(at as u64, cx), "now");
        // A look at the pane ends the mark, not the state's time.
        activate_window(cx);
        activate(&view, 2, cx);
        assert_eq!(state(&view, 2, cx), None);
        set_status(&view, 2, Status::Done, cx);
        assert_eq!((state(&view, 2, cx), since(cx)), (None, (done, at)));
    }

    /// An approval that turns into a question is the same state, but the question's wait and its
    /// reminder start anew; the same question again does not.
    #[gpui::test]
    fn a_question_after_an_approval_waits_anew(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        ask_approval(&view, 1, cx);
        // It has waited for long, and was reminded of.
        let long_ago = WaitState { since: -900_000, ..wait_of(&view, cx) };
        let reminded = wait::mark_escalated(long_ago);
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.panes.get_mut(&1).unwrap().pulse.wait = Some(reminded))
        });
        ask_approval(&view, 1, cx);
        assert_eq!(wait_of(&view, cx), reminded, "the same approval began again");
        set_status(&view, 1, Status::Waiting, cx);
        let question = wait_of(&view, cx);
        assert!(question.since >= 0 && question.escalations == 0, "{question:?}");
        assert_eq!(state(&view, 1, cx), Some(AgentState::NeedsYou));
    }

    /// Pane 1's wait on the user.
    fn wait_of(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> WaitState {
        cx.update(|_, cx| view.read(cx).panes[&1].pulse.wait).expect("no wait")
    }

    /// Pane 1 on a terminal that ran on while the app was closed: its agent said `report` as the last
    /// thing, `ago` ms before now, and the session has what it did then in `left`.
    fn kept<'a>(
        report: &str,
        ago: u64,
        left: Option<LeftState>,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.executor().allow_parking();
        cx.update(|_, cx| cx.set_global(PulseSettings(serde_json::json!({"enabled": true}))));
        let said = format!("\x1b]777;{}{report}\x1b\\", trunkr_pulse::PULSE_PREFIX);
        let since = Some(epoch_now_ms() - ago);
        let before = trunkr_term::Before { cwd: None, since, ..Default::default() };
        let (wake, woken) = async_channel::bounded(1);
        let theme = *trunkr_core::palette::ThemeId::default().terminal();
        let terminal = trunkr_term::Terminal::printed_on(before, said.into(), theme, wake).unwrap();
        let shell = Shell::attached_for_test(terminal, woken).left(left);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.new_pane(1, shell, PaneLaunch::default(), window, cx))
        });
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while cx.update(|_, cx| view.read(cx).panes[&1].pulse.since.is_none()) {
            assert!(std::time::Instant::now() < end, "the status never came");
            std::thread::sleep(Duration::from_millis(10));
            cx.executor().advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
        }
        (view, cx)
    }

    const ASKS: &str = r#"{"k":"input","label":"Needs input"}"#;
    const DONE: &str = r#"{"k":"done","label":"Finished"}"#;
    const MIN: u64 = 60_000;

    fn age(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| view.read(cx).state_age(1, mono_ms())).map(|age| age.to_string())
    }

    /// Acceptance (#1185): an agent that waited before the quit goes on from there once the app
    /// attached to its kept terminal, with no reminder right behind its notice; its next state
    /// begins now.
    #[gpui::test]
    fn a_kept_terminals_wait_goes_on_from_where_it_was(cx: &mut TestAppContext) {
        let (view, cx) = kept(ASKS, 12 * MIN, None, cx);
        assert_eq!(age(&view, cx).as_deref(), Some("12m"));
        let wait = cx.update(|_, cx| view.read(cx).panes[&1].pulse.wait).expect("a wait");
        assert_eq!(wait.escalations, 1, "a reminder right behind its notice");
        assert_eq!(cx.update(|_, cx| view.read(cx).bell_rings), 1, "nobody heard of it");
        set_status(&view, 1, Status::Working, cx);
        assert_eq!(age(&view, cx).as_deref(), Some("now"));
    }

    /// WHEN the app starts again THEN an agent that is as it was when it closed is no news, and what
    /// the user had seen stays seen.
    #[gpui::test]
    fn an_agent_that_is_as_it_was_is_no_news_at_the_start(cx: &mut TestAppContext) {
        let since = epoch_now_ms() - 90 * MIN;
        let left =
            LeftState { state: AgentState::Done, since, seen: true, put: None, version: None };
        let (view, cx) = kept(DONE, 90 * MIN, Some(left), cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.messages(), [], "told again");
            assert_eq!(ws.messages.bell.unread(), 0, "in the bell again");
            assert_eq!(ws.pane_state(1, cx), None, "it wears its done mark again");
            // The next start hears the same.
            let next = ws.panes[&1].pulse.leaves(None).expect("nothing to record");
            assert!(next.seen && next.since.abs_diff(since) < 2_000, "{next:?}");
        });
    }

    /// WHEN a chat starts again, Ready until it has read its conversation, THEN it is as it was when
    /// the app closed, with what the user put on it; its next turn is news again.
    #[gpui::test]
    fn a_chat_that_reads_its_conversation_first_is_no_news(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        cx.update(|_, cx| cx.set_global(PulseSettings(serde_json::json!({"enabled": true}))));
        let says = |key: Key, status: Status, cx: &mut VisualTestContext| {
            let info = PulseInfo { key: Some(key), status, ..PulseInfo::default() };
            set_info(&view, 2, info, cx);
        };
        let of = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                (ws.pane_state(2, cx), ws.panes[&2].pulse.put, ws.messages.bell.unread())
            })
        };
        let put = Some(Put::Later(None));
        let since = epoch_now_ms() - 90 * MIN;
        let left = LeftState { state: AgentState::Done, since, seen: true, put, version: None };
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.panes.get_mut(&2).unwrap().pulse = PanePulse::after(Some(left));
            })
        });
        says(Key::Ready, Status::Idle, cx);
        says(Key::Done, Status::Done, cx);
        assert_eq!(of(cx), (None, put, 0), "it is done once more");
        says(Key::Thinking, Status::Working, cx);
        says(Key::Done, Status::Done, cx);
        assert_eq!(of(cx), (Some(AgentState::Done), None, 1), "nobody heard of the next turn");
    }

    /// WHEN an agent got done while the app was closed THEN the start says so, with the time it was
    /// done, and one line that says it had run on.
    #[gpui::test]
    fn an_agent_that_got_done_meanwhile_is_news(cx: &mut TestAppContext) {
        let since = epoch_now_ms() - 90 * MIN;
        let left =
            LeftState { state: AgentState::Working, since, seen: false, put: None, version: None };
        let (view, cx) = kept(DONE, 20 * MIN, Some(left), cx);
        assert_eq!(age(&view, cx).as_deref(), Some("20m"));
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).pane_state(1, cx), Some(AgentState::Done));
            assert_eq!(view.read(cx).messages.bell.unread(), 1, "nobody heard of it");
        });
    }

    /// WHEN the app starts again and its terminals are back THEN one line counts the agents that
    /// work then; one that worked at the quit and says nothing now got done, and is told of as
    /// that.
    #[gpui::test]
    fn agents_that_ran_on_are_one_line(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 3);
        // The titles of the messages, where `worked` did at the quit and `works` do now.
        let said = |worked: &[PaneId], works: &[PaneId], cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    let since = epoch_now_ms();
                    let left = LeftState {
                        state: AgentState::Working,
                        since,
                        seen: false,
                        put: None,
                        version: None,
                    };
                    for (id, pane) in &mut ws.panes {
                        pane.pulse.left = worked.contains(id).then_some(left);
                    }
                    ws.messages = Default::default();
                    ws.tell_kept_running(window, cx);
                    assert_eq!(ws.messages(), [], "before the terminals are back");
                })
            });
            works.iter().for_each(|&id| set_status(&view, id, Status::Working, cx));
            cx.executor().advance_clock(BACK_IN);
            cx.run_until_parked();
            cx.update(|_, cx| {
                let titles = view.read(cx).messages().into_iter().map(|(title, _)| title);
                titles.filter(|title| title.ends_with("kept running")).collect::<Vec<_>>()
            })
        };
        assert_eq!(said(&[], &[], cx), Vec::<String>::new());
        assert_eq!(said(&[1, 2], &[1], cx), ["1 agent kept running"]);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.pane_state(1, cx), Some(AgentState::Working));
            assert_eq!(ws.pane_state(2, cx), Some(AgentState::Done), "it works no more");
            assert_eq!(ws.panes[&2].pulse.left, None, "the next start would tell it again");
        });
        assert_eq!(said(&[1, 2, 3], &[1, 2, 3], cx), ["3 agents kept running"]);
    }

    /// WHEN an agent that worked at the quit got done and ended while the app was closed (`claude -p`)
    /// THEN it has its mark for that once the terminals are back, though all they say is that its
    /// session is over.
    #[gpui::test]
    fn an_agent_that_got_done_and_ended_meanwhile_is_news(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let since = epoch_now_ms();
                let left = LeftState {
                    state: AgentState::Working,
                    since,
                    seen: false,
                    put: None,
                    version: None,
                };
                ws.panes.get_mut(&2).unwrap().pulse.left = Some(left);
                ws.tell_kept_running(window, cx);
            })
        });
        let pane = cx.update(|_, cx| view.read(cx).panes[&2].view.clone());
        let clear = trunkr_pulse::program::cleared();
        cx.update(|_, cx| pane.update(cx, |pane, cx| pane.set_status(clear, cx)));
        cx.executor().advance_clock(BACK_IN);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(
                ws.pane_state(2, cx),
                Some(AgentState::Done),
                "nobody hears that it got done"
            );
            assert_eq!(ws.panes[&2].pulse.left, None, "the next start would tell it again");
            assert!(!ws.ran_agent(2, cx), "the pane is a shell's again");
        });
    }

    /// #753: the jump key gives the keys to the agent that has waited longest, then to the next one
    /// waiting, and back to where it began; while none waits it moves nothing.
    #[gpui::test]
    fn the_jump_key_goes_to_the_longest_wait_then_the_next(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 3);
        let at = |pane: PaneId, cx: &mut VisualTestContext| {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(pane, window, cx)));
        };
        let jump = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.next_waiting(&super::super::NextWaiting, window, cx))
            });
            cx.run_until_parked();
            cx.update(|_, cx| view.read(cx).active)
        };
        at(2, cx);
        assert_eq!(jump(cx), 2, "nothing waits: nothing moves");
        set_status(&view, 1, Status::Waiting, cx);
        set_status(&view, 3, Status::Waiting, cx);
        // Pane 3 has waited longer.
        waits_since(&view, 3, -1_000, cx);
        assert_eq!(jump(cx), 3, "not the longest wait first");
        assert_eq!(jump(cx), 1, "not the next one waiting");
        assert_eq!(jump(cx), 2, "not back where it began");
        // One at its limit needs the user too: the bell lists it, so the key goes there.
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.panes.get_mut(&2).unwrap().limit.wait_at(Some(None)));
        });
        at(1, cx);
        let round = [jump(cx), jump(cx), jump(cx)];
        assert_eq!(round, [3, 2, 1], "it skips the one at its limit");
    }

    /// #752: each state has a mark of its own shape.
    #[test]
    fn every_state_has_a_mark_of_its_own_shape() {
        let states = [AgentState::Working, AgentState::NeedsYou, AgentState::Done];
        let shapes: std::collections::HashSet<_> = states.map(mark_shape).into();
        assert_eq!(shapes.len(), states.len(), "{shapes:?}");
    }

    /// #1199: a state's filled dot does not vanish on a tab of its own colour; on the window's
    /// own colours it stays the state's.
    #[test]
    fn a_state_mark_stands_out_on_a_tab_of_its_colour() {
        for t in [ChromeTheme::GRAPHITE, ChromeTheme::LIGHT] {
            for state in t.states {
                assert_eq!(on_ground(state, t.bg, &t), state);
                assert_eq!(on_ground(state, t.bg_active, &t), state);
                assert_ne!(on_ground(state, state, &t), state, "{state:?} on itself");
            }
        }
    }

    fn next_frame(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
        });
    }

    fn blink(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Blink> {
        cx.update(|_, cx| view.read(cx).blink)
    }

    /// Whether pane `id`'s frame blinks (and is tinted).
    fn blinks(view: &Entity<Workspace>, id: PaneId, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| view.read(cx).blink_color_of(id, cx).is_some())
    }

    pub(in crate::workspace) fn activate(
        view: &Entity<Workspace>,
        id: PaneId,
        cx: &mut VisualTestContext,
    ) {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(id, window, cx)));
        cx.run_until_parked();
    }

    pub(in crate::workspace) fn activate_window(cx: &mut VisualTestContext) {
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert!(cx.update(|window, _| window.is_window_active()));
    }

    /// A click on pane `id`'s header, which the overlay of a shell that ended never covers.
    fn click_header(view: &Entity<Workspace>, id: PaneId, cx: &mut VisualTestContext) {
        let card = cx.update(|_, cx| view.read(cx).drags.pane_bounds[&id].bounds.get());
        let at = card.origin + gpui::point(px(40.0), px(10.0));
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// Only a pane that needs the user moves its frame: one thing in the window at a time.
    #[gpui::test]
    fn a_waiting_pane_blinks_at_the_frames_until_it_works_again(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        set_status(&view, 1, Status::Done, cx);
        assert!(!blinks(&view, 1, cx) && blink(&view, cx).is_none(), "done moves the frame");
        set_status(&view, 1, Status::Waiting, cx);
        assert_eq!(blink(&view, cx).unwrap().swell(), 0.0);
        // The frames move it, by the clock.
        std::thread::sleep(Duration::from_millis(400));
        next_frame(cx);
        assert!(blink(&view, cx).unwrap().swell() > 0.0);
        // Working again: the next frame ends the blink, and the one after finds none.
        set_status(&view, 1, Status::Working, cx);
        next_frame(cx);
        assert!(blink(&view, cx).is_none());
        next_frame(cx);
        assert!(blink(&view, cx).is_none());
    }

    /// An agent that waits in a tab behind another blinks for nobody; it does once its tab
    /// shows, and only as long.
    #[gpui::test]
    fn a_pane_in_a_hidden_tab_blinks_once_it_shows(cx: &mut TestAppContext) {
        let (view, _wakes, cx) = crate::workspace::parts::tests::two_tabs(cx);
        set_status(&view, 2, Status::Waiting, cx);
        assert!(blinks(&view, 2, cx) && blink(&view, cx).is_none(), "nobody sees it");
        crate::workspace::parts::tests::show_tab_of(&view, 2, cx);
        assert!(blink(&view, cx).is_some(), "it stands still");
        crate::workspace::parts::tests::show_tab_of(&view, 1, cx);
        next_frame(cx);
        assert!(blink(&view, cx).is_none(), "it goes on behind another tab");
    }

    /// The folder pane 2's hook leaves its reports in.
    fn queue_of_2(
        view: &Entity<Workspace>,
        home: &Path,
        cx: &mut VisualTestContext,
    ) -> std::path::PathBuf {
        let root = cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.launcher.set_queues(home.to_path_buf(), "test");
                ws.launcher.queue_root().unwrap()
            })
        });
        let dir = queue::pane_dir(&root, &layout::leaf_id(2)).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Pane 2's status after `secs` more seconds.
    fn status_after(
        view: &Entity<Workspace>,
        secs: u64,
        cx: &mut VisualTestContext,
    ) -> Option<Option<trunkr_pulse::Key>> {
        for _ in 0..secs {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
        cx.update(|_, cx| view.read(cx).pulse_of(2, cx).map(|info| info.key))
    }

    /// A fresh agent shows Ready a moment after it came up, by the report its hook left;
    /// nothing is looked for before anything is printed.
    #[gpui::test]
    fn a_start_report_is_taken_after_output(cx: &mut TestAppContext) {
        let (view, wakes, cx) = crate::workspace::parts::tests::two_tabs(cx);
        let home = tempfile::tempdir().unwrap();
        let dir = queue_of_2(&view, home.path(), cx);
        std::fs::write(dir.join("session-started.json"), r#"{"k":"ready","label":"Ready"}"#)
            .unwrap();
        assert_eq!(status_after(&view, 30, cx), None, "looked for though nothing ran");
        crate::workspace::parts::tests::print(&view, &wakes, 2, "welcome", cx);
        assert_eq!(status_after(&view, 1, cx), Some(Some(trunkr_pulse::Key::Ready)));
    }

    /// Claude Code draws its prompt while its start hook still runs, and prints no more: on a busy
    /// computer the report comes seconds later. The agent shows Ready then too, and with it gets
    /// the task a hand-off keeps for it.
    #[gpui::test]
    fn a_start_report_that_comes_long_after_the_last_output_is_taken(cx: &mut TestAppContext) {
        let (view, wakes, cx) = crate::workspace::parts::tests::two_tabs(cx);
        let home = tempfile::tempdir().unwrap();
        let dir = queue_of_2(&view, home.path(), cx);
        crate::workspace::parts::tests::print(&view, &wakes, 2, "welcome", cx);
        assert_eq!(status_after(&view, 10, cx), None);
        std::fs::write(dir.join("session-started.json"), r#"{"k":"ready","label":"Ready"}"#)
            .unwrap();
        assert_eq!(status_after(&view, 8, cx), Some(Some(trunkr_pulse::Key::Ready)));
    }

    /// Claude Code also says "idle" as any program can, right after its hook left the start report.
    /// The report still counts, and with it the pane is Claude's: a hand-off's task goes to no
    /// other. One from before the agent's own last word does not.
    #[gpui::test]
    fn a_start_report_counts_though_the_program_spoke_after_it(cx: &mut TestAppContext) {
        let (view, wakes, cx) = crate::workspace::parts::tests::two_tabs(cx);
        let home = tempfile::tempdir().unwrap();
        let dir = queue_of_2(&view, home.path(), cx);
        let report = dir.join("session-started.json");
        std::fs::write(&report, r#"{"k":"ready","label":"Ready"}"#).unwrap();
        let written = std::fs::metadata(&report).unwrap().modified().unwrap();
        while std::time::SystemTime::now() < written + Duration::from_millis(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let pane = cx.update(|_, cx| view.read(cx).panes[&2].view.clone());
        let says = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                pane.update(cx, |pane, cx| pane.hear("state=idle:app=claude-code", "", cx))
            });
        };
        let agent = |cx: &mut VisualTestContext| {
            crate::workspace::parts::tests::print(&view, &wakes, 2, "welcome", cx);
            status_after(&view, 1, cx);
            cx.update(|_, cx| view.read(cx).pulse_of(2, cx).map(|info| info.agent))
        };
        says(cx);
        assert_eq!(agent(cx), Some(Agent::Claude));

        cx.update(|_, cx| pane.update(cx, |pane, cx| pane.agent_ended(cx)));
        says(cx);
        assert_eq!(agent(cx), Some(Agent::Program), "the session that ended is back");
    }

    /// WHEN Claude Code asks for leave THEN the user hears of it half a second later, and once though
    /// it says so twice; and an answer, a No too, ends that at once.
    #[gpui::test]
    fn a_permission_prompt_is_told_soon_once_and_until_it_is_answered(cx: &mut TestAppContext) {
        let (view, wakes, cx) = crate::workspace::parts::tests::two_tabs(cx);
        let says = |output: &str, cx: &mut VisualTestContext| {
            crate::workspace::parts::tests::print(&view, &wakes, 2, output, cx)
        };
        let line = |state: &str| format!("\x1b]777;trunkr;{state}\x07");
        let own = |state: &str| format!("\x1b]7501;state={state}:app=claude-code\x07");
        let asks = line(r#"{"k":"input","label":"Needs input","needsApproval":true}"#);
        let works = line(r#"{"k":"shell","label":"Shell"}"#);
        let shows = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| (view.read(cx).pane_state(2, cx), view.read(cx).bell_rings))
        };
        let pass = |ms: u64, cx: &mut VisualTestContext| {
            cx.executor().advance_clock(Duration::from_millis(ms));
            cx.run_until_parked();
        };
        let (working, needs) = (Some(AgentState::Working), Some(AgentState::NeedsYou));
        for (round, answer) in ["working", "idle"].into_iter().enumerate() {
            says(&(own("working") + &works), cx);
            says(&(asks.clone() + &own("blocked:kind=permission")), cx);
            assert_eq!(shows(cx), (working, round), "another hook may answer it");
            pass(600, cx);
            assert_eq!(shows(cx), (needs, round + 1));
            pass(6_000, cx);
            says(&asks, cx);
            pass(600, cx);
            assert_eq!(shows(cx), (needs, round + 1), "told twice");
            says(&own(answer), cx);
            assert_eq!(shows(cx).0, working.filter(|_| answer == "working"));
        }
    }

    /// #510: a pane whose output flips done and working as fast as it likes raises one
    /// notification, not one per flip.
    #[gpui::test]
    fn a_storm_of_statuses_raises_one_notification(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        cx.update(|_, cx| {
            cx.set_app_identity(crate::APP_ID, "Trunkr");
            let on = serde_json::json!({"enabled": true, "notifications": true});
            cx.set_global(PulseSettings(on));
        });
        for status in [Status::Done, Status::Working, Status::Done, Status::Working, Status::Done] {
            set_status(&view, 1, status, cx);
        }
        assert_eq!(cx.shown_system_notifications().len(), 1);
    }

    fn pulse_on(on: bool, cx: &mut VisualTestContext) {
        cx.update(|_, cx| cx.set_global(PulseSettings(serde_json::json!({"enabled": on}))));
    }

    /// The sounds played since the last look (#758), which a test build only notes.
    fn take_sounds(cx: &mut VisualTestContext) -> Vec<Sound> {
        cx.update(|_, cx| std::mem::take(&mut cx.default_global::<crate::sound::Played>().0))
    }

    /// As if a second had passed since the last sound: the next is not part of a storm.
    fn later(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| view.update(cx, |ws, _| ws.last_sound = None));
    }

    /// #758: an agent that comes to need the user plays "needs you" once, in the pane looked at
    /// too; the same need reported again plays nothing more.
    #[gpui::test]
    fn an_agent_that_needs_you_plays_its_sound_once(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        pulse_on(true, cx);
        activate_window(cx);
        set_status(&view, 1, Status::Working, cx);
        assert!(take_sounds(cx).is_empty(), "working needs nobody");
        set_status(&view, 1, Status::Waiting, cx);
        later(&view, cx);
        set_status(&view, 1, Status::Waiting, cx);
        assert_eq!(take_sounds(cx), [Sound::NeedsYou]);
        // An approval in a pane not looked at.
        let approval =
            PulseInfo { status: Status::Waiting, needs_approval: true, ..PulseInfo::default() };
        later(&view, cx);
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&2].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(approval, cx));
        });
        cx.run_until_parked();
        assert_eq!(take_sounds(cx), [Sound::NeedsYou]);
    }

    /// #758: an agent that finishes plays "done" where the user does not look: another pane, or
    /// any while the window is in the background; never the pane looked at.
    #[gpui::test]
    fn a_finished_agent_sounds_only_where_nobody_looks(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        pulse_on(true, cx);
        // The window in the background: not even its active pane is looked at.
        set_status(&view, 1, Status::Done, cx);
        assert_eq!(take_sounds(cx), [Sound::Done]);
        activate_window(cx);
        later(&view, cx);
        set_status(&view, 1, Status::Working, cx);
        set_status(&view, 1, Status::Done, cx);
        assert!(take_sounds(cx).is_empty(), "the pane looked at");
        set_status(&view, 2, Status::Done, cx);
        assert_eq!(take_sounds(cx), [Sound::Done], "another pane");
    }

    /// WHEN agents need the user THEN the taskbar's button says how many, and flashes once as the
    /// first of them does while another app is in front.
    #[gpui::test]
    fn the_taskbar_counts_who_needs_you_and_flashes_once(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 3);
        pulse_on(true, cx);
        let notes = serde_json::json!({"enabled": true, "notifications": true});
        cx.update(|_, cx| cx.set_global(PulseSettings(notes)));
        let button = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| (view.read(cx).taskbar.shown(), view.read(cx).taskbar.flashes))
        };
        ask_approval(&view, 1, cx);
        assert_eq!(button(cx), (1, 1));
        ask_approval(&view, 2, cx);
        assert_eq!(button(cx), (2, 1), "the user was called already");
        set_status(&view, 1, Status::Working, cx);
        set_status(&view, 2, Status::Working, cx);
        assert_eq!(button(cx), (0, 1));
        activate_window(cx);
        ask_approval(&view, 3, cx);
        assert_eq!(button(cx), (1, 1), "the app is in front");
    }

    /// WHEN a command that took long is over where the user does not look THEN one message says which
    /// and how long it took, and that it failed, with the done sound; in the pane they look at
    /// nothing.
    #[gpui::test]
    fn a_long_command_that_ends_elsewhere_says_so_once(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        let on = serde_json::json!({"enabled": true, "inAppNotifications": true});
        cx.update(|_, cx| cx.set_global(PulseSettings(on)));
        activate_window(cx);
        let ends = |id: PaneId, failed, cx: &mut VisualTestContext| {
            let command = "npm test".to_owned();
            let ran =
                trunkr_core::long_run::Ran { command, took: Duration::from_secs(125), failed };
            cx.update(|_, cx| {
                let pane = view.read(cx).panes[&id].view.clone();
                pane.update(cx, |_, cx| cx.emit(crate::pane::PaneEvent::Ran(ran)));
            });
            cx.run_until_parked();
        };
        let said = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).messages());
        ends(1, true, cx);
        assert!(take_sounds(cx).is_empty() && said(cx).is_empty(), "the pane looked at");
        ends(2, true, cx);
        assert_eq!(take_sounds(cx), [Sound::Done]);
        assert_eq!(said(cx), [("npm test".into(), "2 min \u{b7} failed".into())]);
    }

    /// #758: a torn-off pane the user looks at in its own window is looked at: its Done plays
    /// nothing there, and plays once the main window is in front again.
    #[gpui::test]
    fn a_torn_off_pane_looked_at_plays_no_done(cx: &mut TestAppContext) {
        use crate::workspace::tearoff::tests::{setup, tear_off};
        let (view, cx) = setup(cx);
        pulse_on(true, cx);
        cx.update(|window, _| window.activate_window());
        tear_off(&view, 2, cx);
        let own = cx.update(|_, cx| view.read(cx).detached.panes[&2].window);
        own.update(cx, |_, window, _| window.activate_window()).unwrap();
        let torn = cx.update(|_, cx| view.read(cx).panes[&2].view.clone());
        torn.update(cx, |_, cx| cx.emit(crate::pane::PaneEvent::Focused));
        cx.run_until_parked();
        set_status(&view, 2, Status::Done, cx);
        assert!(take_sounds(cx).is_empty(), "the torn-off pane looked at");
        activate_window(cx);
        later(&view, cx);
        set_status(&view, 2, Status::Working, cx);
        set_status(&view, 2, Status::Done, cx);
        assert_eq!(take_sounds(cx), [Sound::Done], "its window behind the main one");
    }

    /// #758: many agents that change at once play one sound, not one each, and so does a pane
    /// whose output flips done and working as fast as it likes (#510).
    #[gpui::test]
    fn a_storm_of_agents_plays_one_sound(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 4);
        pulse_on(true, cx);
        for id in 1..=4 {
            set_status(&view, id, Status::Waiting, cx);
        }
        assert_eq!(take_sounds(cx), [Sound::NeedsYou]);
        later(&view, cx);
        for id in 1..=4 {
            set_status(&view, id, Status::Done, cx);
        }
        for status in [Status::Working, Status::Done, Status::Working, Status::Done] {
            set_status(&view, 2, status, cx);
        }
        assert_eq!(take_sounds(cx), [Sound::Done]);
    }

    /// #758: with the sounds off in Settings none plays, nor with Pulse off, where a status can
    /// only be a forged line (#468).
    #[gpui::test]
    fn no_sound_plays_while_the_sounds_are_off(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        pulse_on(true, cx);
        let sounds = |on: bool, cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::config::set_setting(cx, trunkr_core::sound::KEY, on.into()));
        };
        let ask_and_finish = |cx: &mut VisualTestContext| {
            set_status(&view, 1, Status::Working, cx);
            set_status(&view, 2, Status::Working, cx);
            set_status(&view, 2, Status::Waiting, cx);
            set_status(&view, 1, Status::Done, cx);
        };
        sounds(false, cx);
        ask_and_finish(cx);
        assert!(take_sounds(cx).is_empty());
        sounds(true, cx);
        ask_and_finish(cx);
        assert_eq!(take_sounds(cx), [Sound::NeedsYou], "on again");
        pulse_on(false, cx);
        later(&view, cx);
        ask_and_finish(cx);
        assert!(take_sounds(cx).is_empty(), "Pulse off");
    }

    #[gpui::test]
    fn an_agent_that_moved_to_another_repository_is_asked_about_once(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (start, repo) = (tmp.path().join("app"), tmp.path().join("new-repo"));
        std::fs::create_dir_all(start.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let (view, cx) = setup(cx, 1);
        let send = |status, cwd: &Path, cx: &mut VisualTestContext| {
            let cwd = Some(cwd.to_string_lossy().into_owned());
            let info = PulseInfo { status, sid: Some("s".into()), cwd, ..PulseInfo::default() };
            cx.update(|_, cx| {
                let pane = view.read(cx).panes[&1].view.clone();
                pane.update(cx, |pane, cx| pane.set_status(info, cx));
            });
            cx.run_until_parked();
        };
        let asked = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).panes[&1].pulse.asked_folders.clone())
        };
        // A repository the user started it in is no move of the agent's.
        send(Status::Working, start.as_path(), cx);
        send(Status::Done, start.as_path(), cx);
        assert!(asked(cx).is_empty(), "where its session started");
        // #554: a folder switch_workspace_folder's card asked about, as the agent spelled it.
        let other = tmp.path().join("other");
        std::fs::create_dir_all(other.join(".git")).unwrap();
        let spelled = format!("{}/", other.to_string_lossy());
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.panes.get_mut(&1).unwrap().pulse.asked_folders.insert(spelled.clone());
            })
        });
        send(Status::Working, other.as_path(), cx);
        send(Status::Done, other.as_path(), cx);
        let only = std::collections::HashSet::from([spelled.clone()]);
        assert_eq!(asked(cx), only, "not asked again");
        // Moved: asked at the end of the turn, not while it works, and once.
        send(Status::Working, repo.as_path(), cx);
        assert_eq!(asked(cx), only, "while it works");
        send(Status::Done, repo.as_path(), cx);
        let want = std::collections::HashSet::from([spelled, repo.to_string_lossy().into_owned()]);
        assert_eq!(asked(cx), want);
        send(Status::Done, repo.as_path(), cx);
        assert_eq!(asked(cx), want);
    }

    /// How often chrome part `part` was drawn.
    fn draws(view: &Entity<Workspace>, part: Part, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| view.read(cx).parts.views[&part].read(cx).draws)
    }

    #[gpui::test]
    fn a_blink_step_draws_the_blinking_card_alone(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        set_status(&view, 1, Status::Waiting, cx);
        // The window's fades and the bell's swing end first: a fade's frames notify the whole
        // workspace, the swing's the title bar.
        std::thread::sleep(Duration::from_millis(1000));
        next_frame(cx);
        let before = [Part::Card(1), Part::Card(2), Part::TitleBar].map(|p| draws(&view, p, cx));
        std::thread::sleep(Duration::from_millis(400));
        next_frame(cx);
        let after = [Part::Card(1), Part::Card(2), Part::TitleBar].map(|p| draws(&view, p, cx));
        assert!(after[0] > before[0], "{before:?} → {after:?}");
        assert_eq!(after[1..], before[1..], "the other card, or the title bar");
        // A change of the workspace draws every part again.
        activate(&view, 2, cx);
        assert!(draws(&view, Part::Card(2), cx) > after[1]);
        assert!(draws(&view, Part::TitleBar, cx) > after[2]);
    }

    /// #863: WHEN an agent reports "working" again while it is already working THEN no other
    /// pane's card and not the title bar is drawn again.
    #[gpui::test]
    fn the_same_status_again_draws_no_other_part(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        set_status(&view, 1, Status::Working, cx);
        // The window's fades end first: a fade's frames notify the whole workspace.
        std::thread::sleep(Duration::from_millis(400));
        next_frame(cx);
        let rest = [Part::Card(2), Part::TitleBar];
        let before = rest.map(|p| draws(&view, p, cx));
        let own = draws(&view, Part::Card(1), cx);
        set_status(&view, 1, Status::Working, cx);
        next_frame(cx);
        assert_eq!(rest.map(|p| draws(&view, p, cx)), before, "the same status drew them again");
        assert!(draws(&view, Part::Card(1), cx) > own, "its own card was not drawn again");
        // Another status is news: the window draws it.
        set_status(&view, 1, Status::Done, cx);
        next_frame(cx);
        let after = rest.map(|p| draws(&view, p, cx));
        assert!(after[0] > before[0] && after[1] > before[1], "{before:?} → {after:?}");
    }

    #[gpui::test]
    fn a_done_mark_goes_once_the_pane_is_typed_or_clicked_into(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        let done = Some(AgentState::Done);
        // The active pane when its agent finishes, behind another program's window: it says so.
        set_status(&view, 1, Status::Done, cx);
        assert_eq!(state(&view, 1, cx), done);
        // Made active once more (and given the keys): still not seen.
        activate(&view, 1, cx);
        assert_eq!(state(&view, 1, cx), done);
        // A key into it: seen.
        cx.simulate_keystrokes("a");
        cx.run_until_parked();
        assert_eq!(state(&view, 1, cx), None);
        // Working, then Done again: its mark is back, until a click into it.
        set_status(&view, 1, Status::Working, cx);
        set_status(&view, 1, Status::Done, cx);
        assert_eq!(state(&view, 1, cx), done);
        click_header(&view, 1, cx);
        assert_eq!(state(&view, 1, cx), None);
        // The same Done reported once more leaves it seen.
        set_status(&view, 1, Status::Done, cx);
        assert_eq!(state(&view, 1, cx), None);
        // A program that then stops with an error is done anew.
        let (agent, status) = (trunkr_pulse::Agent::Program, Status::Exited);
        set_info(&view, 1, PulseInfo { agent, status, ..PulseInfo::default() }, cx);
        assert_eq!(state(&view, 1, cx), done);
        click_header(&view, 1, cx);
        assert_eq!(state(&view, 1, cx), None);
    }

    /// Agent status switched off in Settings takes every mark and wait away; the next report after
    /// it is on again brings a state back.
    #[gpui::test]
    fn no_state_shows_once_the_status_is_off(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        let switch = |on: bool, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let config = &mut cx.global_mut::<AppConfig>().0.config;
                config.insert("settings".into(), serde_json::json!({"pulse": {"enabled": on}}));
                view.update(cx, |ws, cx| ws.settings_changed(window, cx));
            })
        };
        switch(true, cx);
        ask_approval(&view, 1, cx);
        assert_eq!(state(&view, 1, cx), Some(AgentState::NeedsYou));
        switch(false, cx);
        assert_eq!(state(&view, 1, cx), None);
        assert_eq!(cx.update(|_, cx| view.read(cx).held_ms(1, mono_ms())), None);
        switch(true, cx);
        assert_eq!(state(&view, 1, cx), None, "an old state came back");
        ask_approval(&view, 1, cx);
        assert_eq!(state(&view, 1, cx), Some(AgentState::NeedsYou));
    }

    #[gpui::test]
    fn a_done_pane_is_seen_when_made_active_in_an_active_window(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        let done = Some(AgentState::Done);
        set_status(&view, 2, Status::Done, cx);
        // Made the active pane while the window is in the background: not seen yet.
        activate(&view, 2, cx);
        assert_eq!(state(&view, 2, cx), done);
        activate(&view, 1, cx);
        // In the window the user is in, it is.
        activate_window(cx);
        activate(&view, 2, cx);
        assert_eq!(state(&view, 2, cx), None);
        // Its agent finishes again before the user's eyes: nothing to come back for. The other
        // pane's says so.
        for id in [1, 2] {
            set_status(&view, id, Status::Working, cx);
            set_status(&view, id, Status::Done, cx);
        }
        assert_eq!((state(&view, 1, cx), state(&view, 2, cx)), (done, None));
        // Nobody sees the panes under a page: it goes as they come back.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        cx.run_until_parked();
        set_status(&view, 2, Status::Working, cx);
        set_status(&view, 2, Status::Done, cx);
        assert_eq!(state(&view, 2, cx), done);
        activate(&view, 2, cx);
        assert_eq!(state(&view, 2, cx), None);
    }

    #[gpui::test]
    fn a_pane_blocked_on_the_user_blinks_on_when_looked_at(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        activate_window(cx);
        set_status(&view, 2, Status::Waiting, cx);
        activate(&view, 2, cx);
        cx.simulate_keystrokes("a");
        cx.run_until_parked();
        click_header(&view, 2, cx);
        // Until it is answered.
        assert_eq!(state(&view, 2, cx), Some(AgentState::NeedsYou));
        assert!(blinks(&view, 2, cx));
        next_frame(cx);
        assert!(blink(&view, cx).is_some());
    }

    /// What Ctrl+K gets (#373): each pane's state in a word, and which need the user.
    #[gpui::test]
    fn ctrl_k_hears_each_panes_state(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 4);
        set_status(&view, 1, Status::Waiting, cx);
        set_status(&view, 2, Status::Done, cx);
        ask_approval(&view, 3, cx);
        let panes = cx.update(|_, cx| view.read(cx).open_panes(cx));
        let states: Vec<_> = panes.iter().map(|pane| (pane.state, pane.needs_you)).collect();
        assert_eq!(
            states,
            [("Needs you", true), ("Done", false), ("Needs you", true), ("", false)]
        );
    }

    /// What answers a key is said under the active pane's header, what answers a press at the
    /// press; both from the workspace's own window.
    #[gpui::test]
    fn a_flash_shows_at_the_active_panes_header_or_at_the_press(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        activate(&view, 2, cx);
        draw(cx);
        let said = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| trunkr_ui::flash(window, cx, "Copied"));
            draw(cx);
            cx.debug_bounds("flash").expect("no flash").origin
        };
        cx.simulate_keystrokes("ctrl-shift-f12");
        let card = cx.update(|_, cx| view.read(cx).drags.pane_bounds[&2].bounds.get());
        let header = cx.update(|_, cx| crate::theme::frame(cx).header_h);
        assert_eq!(said(cx), card.origin + gpui::point(px(0.0), px(header + 6.0)));
        let press = gpui::point(px(300.0), px(200.0));
        cx.simulate_click(press, gpui::Modifiers::none());
        let at = said(cx);
        assert!(at.x == press.x && at.y > press.y && at.y < press.y + px(30.0), "{at:?}");
    }

    #[gpui::test]
    fn motion_off_keeps_the_frame_tinted_and_still(cx: &mut TestAppContext) {
        let off = Motion { mode: Mode::Off, ..Motion::default() };
        let (view, cx) = setup(cx, 1);
        cx.update(|_, cx| motion::set(cx, off));
        set_status(&view, 1, Status::Waiting, cx);
        next_frame(cx);
        // No blink: the card draws its still 1 px line.
        assert!(blink(&view, cx).is_none());
        cx.update(|_, cx| assert_eq!(view.read(cx).blink_swell(), None));
        // On again (Settings): it starts; off: it ends at its next frame.
        cx.update(|window, cx| {
            motion::set(cx, Motion { mode: Mode::On, ..off });
            view.update(cx, |ws, cx| ws.keep_blinking(window, cx));
        });
        assert_eq!(blink(&view, cx).unwrap().swell(), 0.0);
        cx.update(|_, cx| motion::set(cx, off));
        next_frame(cx);
        assert!(blink(&view, cx).is_none());
    }
}
