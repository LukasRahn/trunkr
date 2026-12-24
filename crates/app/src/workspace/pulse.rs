//! What the window shows of the panes' agents (Pulse): each pane's state
//! ([`Workspace::pane_state`]: Working, Needs you, Done or none), its mark in the pane's header and
//! the frame that breathes while the pane needs the user, the Activity button in the title bar
//! (#687), and the notices when a pane wants the user: an OS notification while the window is in the
//! background, a card where Settings puts them (#688) while another pane has the user's eye, and a
//! second word for a pane blocked for ten minutes. The rules are `trunkr_pulse::state`'s and
//! `display`'s. A sound goes with a pane that comes to need the user, or finishes where the user
//! does not look (#758).

use std::path::Path;
use std::time::Duration;

use gpui::{
    AnimationExt, AnyElement, App, Bounds, ClickEvent, Context, Div, FontWeight, Pixels, Point,
    SharedString, SystemNotification, Transformation, Window, div, prelude::*, px, radians,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::frame_size::FrameMetrics;
use trunkr_core::layout::{self, PaneId};
use trunkr_core::notice_place::{Across, NoticePlace};
use trunkr_core::picker::OpenPane;
use trunkr_core::sound::Sound;
use trunkr_pulse::display::{self, Notice, NoticeKind};
use trunkr_pulse::inbox::{Inbox, InboxPane, build_inbox};
use trunkr_pulse::queue;
use trunkr_pulse::state::{self, AgentState, shown_state, state_line};
use trunkr_pulse::wait::{self, DEFAULT_STUCK_AFTER_MS, WaitState};
use trunkr_pulse::{Channel, PulseInfo, Status, notify_channel};
use trunkr_ui::motion::{self, Curve, Side};
use trunkr_ui::{
    HoverLook, MarkShape, MenuFamily, MenuItem, Tip, hovering, hsla, mono_ms, open_dropdown,
    shadow, toast_refused, ui_font,
};

use super::Workspace;
use super::parts::Part;
use crate::icons;
use crate::pulse::PulseSettings;
use crate::window_chrome::TITLE_BAR_HEIGHT;

/// How often the waits are checked for the ten-minute reminder.
const SWEEP: Duration = Duration::from_secs(30);
/// How often a pane that has heard from no agent looks for its agent's start report.
const START_POLL: Duration = Duration::from_secs(1);
/// One swell of a blinking frame and one ping of the Activity button's ring, once the inbox dot's,
/// at the set speed.
const SWELL_MS: u64 = 1400;
const PING_MS: u64 = 1800;
/// How many steps the swell and the ring each move in. The blink looks at every display frame,
/// but draws the window (all of it) only when one of them moved on a step, for as long as a pane
/// waits, which can be hours: at 20, a swell is 40 frames (29 a second) whatever the display's
/// rate, and even where it is steepest a 60 Hz frame moves it less than a step. The ring is a few
/// pixels across.
const SWELL_STEPS: f32 = 20.0;
const RING_STEPS: f32 = 12.0;
/// A notice card's way in.
pub(super) const NOTICE_IN_MS: u64 = 180;
/// The Activity button's bell (#687): a swing when a pane comes to need the user.
const BELL_MS: u64 = 900;
/// The notices' room from the window's sides and bottom, and from the title bar above them (#688),
/// as the agents' questions there have.
const NOTICE_EDGE: f32 = 18.0;
const NOTICE_UNDER_BAR: f32 = 8.0;
/// A notice card's widest.
const NOTICE_MAX_W: f32 = 320.0;
/// What the workspace keeps of a pane's status, beside the status the pane itself holds.
#[derive(Default)]
pub(super) struct PanePulse {
    /// The come-back state it announced last (`lastNotified`).
    last_notice: Option<&'static str>,
    /// When its last notice went out (`mono_ms`), and its kind: at most one a second
    /// ([`display::notice_due`]).
    last_shown: Option<(u64, display::NoticeKind)>,
    /// How long it has been blocked on the user, for the reminder.
    wait: Option<WaitState>,
    /// Its state as if nobody had looked, and when it began (`mono_ms`, below 0 before the app's
    /// start): how long it has held (#753). Another tool or a look at the pane keeps the time.
    pub(super) since: Option<(AgentState, i64)>,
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
    last: Option<PulseInfo>,
}

/// `settings.pulse` as the app runs with it.
fn settings(cx: &App) -> PulseSettings {
    cx.try_global::<PulseSettings>().cloned().unwrap_or_default()
}

/// How far a blinking frame has swollen `ms` into its `cycle`, 0 to 1: up over the first half, down
/// over the second, each eased in and out.
fn swell(ms: u64, cycle: u64) -> f32 {
    let t = (ms % cycle) as f32 / cycle as f32;
    Curve::EASE_IN_OUT.at(1.0 - (2.0 * t - 1.0).abs())
}

/// How far the Activity button's ring has grown `ms` into its `cycle`, 0 to 1, eased out over the
/// first 70 %; then it rests, gone (`None`).
fn ring(ms: u64, cycle: u64) -> Option<f32> {
    let t = (ms % cycle) as f32 / cycle as f32;
    (t < 0.7).then(|| Curve::EASE_OUT.at(t / 0.7))
}

/// The bell's angle `d` through its swing, in radians: three swings out to 16°, dying down to
/// rest where it began.
fn bell(d: f32) -> f32 {
    16f32.to_radians() * (1.0 - d) * (d * 3.0 * std::f32::consts::TAU).sin()
}

/// The shape of a state's mark (#752): the states read apart without their colours.
fn mark_shape(state: AgentState) -> MarkShape {
    match state {
        AgentState::NeedsYou => MarkShape::Target,
        AgentState::Working => MarkShape::Arc,
        AgentState::Done => MarkShape::Dot,
    }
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

/// The swell's cycle and the ping's at the set speed, in ms.
fn cycles(cx: &App) -> (u64, u64) {
    (motion::ms(cx, SWELL_MS).max(1), motion::ms(cx, PING_MS).max(1))
}

/// Where the blink's look is, in steps: the frame's swell, and the Activity button's ring while it
/// is out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Step {
    swell: u8,
    ring: Option<u8>,
}

impl Step {
    fn at(ms: u64, (swell_ms, ping_ms): (u64, u64)) -> Step {
        let ring = ring(ms, ping_ms).map(|g| (g * RING_STEPS).round() as u8);
        Step { swell: (swell(ms, swell_ms) * SWELL_STEPS).round() as u8, ring }
    }
}

/// The running blink: when it started (`mono_ms`), and the step its look was drawn at.
#[derive(Clone, Copy, Debug)]
pub(super) struct Blink {
    since: u64,
    drawn: Step,
}

impl Blink {
    fn start(now: u64, cycles: (u64, u64)) -> Blink {
        Blink { since: now, drawn: Step::at(0, cycles) }
    }

    /// A display frame at `now`: whether the look moved on a step, and so is drawn again.
    fn frame(&mut self, now: u64, cycles: (u64, u64)) -> bool {
        let step = Step::at(now.saturating_sub(self.since), cycles);
        std::mem::replace(&mut self.drawn, step) != step
    }

    /// How far the frame is swollen as drawn, 0 to 1.
    fn swell(&self) -> f32 {
        f32::from(self.drawn.swell) / SWELL_STEPS
    }

    /// How far the Activity button's ring has grown as drawn, while it is out.
    fn ring(&self) -> Option<f32> {
        self.drawn.ring.map(|r| f32::from(r) / RING_STEPS)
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

    #[cfg(debug_assertions)]
    pub(super) fn open_inbox_here(
        &mut self,
        _: &super::OpenInbox,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_activity_list(gpui::point(px(200.0), px(36.0)), window, cx);
    }

    /// The status of `pane`'s agent, if it has one.
    pub(super) fn pulse_of(&self, pane: PaneId, cx: &App) -> Option<PulseInfo> {
        self.panes.get(&pane)?.view.read(cx).pulse().cloned()
    }

    /// What the user reads of pane `id`'s agent, the one reading for every mark, frame, list and
    /// count: it needs them while a move to another account or agent waits there, else what its
    /// status says.
    pub(super) fn pane_state(&self, id: PaneId, cx: &App) -> Option<AgentState> {
        if self.failover_holds(id) {
            return Some(AgentState::NeedsYou);
        }
        let pane = self.panes.get(&id)?;
        let info = pane.view.read(cx).pulse().filter(|_| pane.pulse.last.is_some());
        shown_state(info, pane.pulse.seen)
    }

    /// Whether such a move holds the pane: none is made yet.
    pub(super) fn failover_holds(&self, _: PaneId) -> bool {
        false
    }

    /// The status was switched off: every mark goes, and no wait is left to be reminded of. A pane
    /// has a state again with its agent's next report.
    pub(super) fn drop_states(&mut self, cx: &mut Context<Self>) {
        for PanePulse { last, since, wait, seen, last_notice, .. } in
            self.panes.values_mut().map(|pane| &mut pane.pulse)
        {
            (*last, *since, *wait) = (None, None, None);
            (*seen, *last_notice) = (false, None);
        }
        cx.notify();
    }

    /// What pane `id`'s `state` says on hover ("Needs you: wants your approval, 4 min").
    pub(super) fn state_tip(&self, id: PaneId, state: AgentState, cx: &App) -> String {
        let doing = self.pulse_of(id, cx).and_then(|info| state::doing(&info));
        state_line(state, doing.as_deref(), self.held_ms(id, mono_ms()).unwrap_or(0))
    }

    /// Asks again every [`SWEEP`] whether a pane has been blocked on the user for too long, and
    /// whether a plan readout went stale since the last round.
    pub(super) fn start_wait_sweep(window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let mut since = epoch_now_ms();
            loop {
                cx.background_executor().timer(SWEEP).await;
                let now = epoch_now_ms();
                let swept = this.update_in(cx, |ws, window, cx| {
                    ws.sweep_waits(window, cx);
                    ws.expire_plans(since, now, cx);
                    ws.tick_ages(cx);
                });
                // A torn-off pane's window that drew the workspace last closed: gpui knows no
                // window for it until the next frame. The next sweep looks again (#417).
                if swept.is_err() && this.upgrade().is_none() {
                    return;
                }
                // A round that did not run leaves its time to the next one.
                if swept.is_ok() {
                    since = now;
                }
            }
        })
        .detach();
    }

    /// Looks every [`START_POLL`] for the start reports of the panes no agent has spoken in yet (a
    /// poll of those panes), while Pulse is on: a fresh agent then shows Ready before its first
    /// prompt.
    pub(super) fn start_report_poll(&self, cx: &mut Context<Self>) {
        let Some(root) = self.launcher.queue_root() else { return };
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(START_POLL).await;
                let Ok(silent) = this.update(cx, |ws, cx| ws.silent_panes(cx)) else { return };
                if silent.is_empty() {
                    continue;
                }
                let root = root.clone();
                let read =
                    cx.background_executor().spawn(async move { read_reports(&root, silent) });
                let reports = read.await;
                if this.update(cx, |ws, cx| ws.take_start_reports(reports, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn silent_panes(&self, cx: &App) -> Vec<PaneId> {
        // Read each round, not once: Pulse can be turned on after the window opened.
        if !crate::pulse::enabled(cx) {
            return Vec::new();
        }
        let silent = self.panes.iter().filter(|(_, p)| p.view.read(cx).wants_start_report());
        silent.map(|(&id, _)| id).collect()
    }

    fn take_start_reports(&mut self, reports: Vec<(PaneId, u64, String)>, cx: &mut Context<Self>) {
        for (id, at, state) in reports {
            if let Some(pane) = self.panes.get(&id) {
                pane.view.update(cx, |view, cx| view.take_start_report(at, &state, cx));
            }
        }
    }

    /// Pane `id` has the new status `info` (`handlePaneStatus`): its dot, header and Activity
    /// follow, the reminder's clock takes it in, and a move into a come-back state is announced
    /// where the user will see it. `info` is the status the event was sent with, not the pane's
    /// latest: several statuses of one batch of output are each judged on their own.
    pub(super) fn on_pane_status(
        &mut self,
        id: PaneId,
        info: &PulseInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.agent_status(id, info, cx);
        self.follow_agent(id, info, window, cx);
        if info.agent == trunkr_pulse::Agent::Codex {
            self.offer_codex_tools(id, cx);
        }
        let info = Some(info);
        let watched = self.is_watched(id);
        let Some(pane) = self.panes.get_mut(&id) else { return };
        let drawn = |p: &PanePulse| (p.wait, p.since, p.seen);
        let before = drawn(&pane.pulse);
        let again = pane.pulse.last.as_ref() == info;
        // A pane's first status may be a kept terminal's (#1185); a later one begins now.
        let first = pane.pulse.last.is_none();
        let status = |info: Option<&PulseInfo>| info.map(|i| i.status);
        let repeated = status(pane.pulse.last.as_ref()) == status(info);
        pane.pulse.last = info.cloned();
        let kind = wait::wait_kind_of(info);
        let state = shown_state(info, false);
        let held = state.filter(|_| first).map_or(0, |s| pane.view.read(cx).held(s)) as i64;
        let began = mono_ms() as i64 - held;
        if pane.pulse.since.map(|(s, _)| s) != state {
            pane.pulse.since = state.map(|s| (s, began));
        }
        // A question after an approval is the same state, but a wait of its own.
        pane.pulse.wait = wait::next_wait(pane.pulse.wait, kind, began);
        // Kept from before the app's start: its notice now is the word for it, no reminder
        // right behind that one.
        if held >= DEFAULT_STUCK_AFTER_MS {
            pane.pulse.wait = pane.pulse.wait.map(wait::mark_escalated);
        }
        // Any other status ends a Done that was seen: the next one shows again. Done once more (a
        // repeated report) leaves it seen.
        pane.pulse.seen &= repeated && state == Some(AgentState::Done);
        let notice = display::next_notice(info, &mut pane.pulse.last_notice);
        let news = !again || before != drawn(&pane.pulse) || notice.is_some();
        if let Some(notice) = notice {
            // A pane that came to need the user rings Activity's bell (#687).
            let asks = matches!(notice.kind, NoticeKind::Input | NoticeKind::Approval);
            if asks {
                self.bell_rings += 1;
            }
            let status = info.map_or(Status::Idle, |i| i.status);
            let pulse = settings(cx);
            let active = window.is_window_active();
            let channel = notify_channel(&pulse.0, status, active, watched);
            let (last, kind) = (&mut pane.pulse.last_shown, notice.kind);
            let channel = channel.filter(|_| display::notice_due(last, kind, mono_ms()));
            self.announce(id, notice, channel, cx);
            // A finished pane sounds only where the user does not look (#758).
            if asks || !(watched && active) {
                self.sound(kind, &pulse, cx);
            }
            // Its tab, put away, comes back to the open tabs (#763).
            if asks {
                self.bring_back_tab_of(id);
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

    /// The sound for a notice of `kind` (#758) while Pulse and the sounds are on: needs you for a
    /// question, done for a Done. One for a storm: at most one a second over all panes, held as
    /// [`display::notice_due`] holds a pane's notices (a question after a Done still sounds).
    fn sound(&mut self, kind: NoticeKind, pulse: &PulseSettings, cx: &mut App) {
        if pulse.0["enabled"] != true || !crate::sound::on(cx) {
            return;
        }
        if display::notice_due(&mut self.last_sound, kind, mono_ms()) {
            let done = kind == NoticeKind::Done;
            crate::sound::play(if done { Sound::Done } else { Sound::NeedsYou }, cx);
        }
    }

    /// Whether the user looks at pane `id`: the active pane of the tab on screen, no page and no
    /// document over it; or the torn-off pane last clicked into, whose own window says whether it
    /// is in front.
    fn is_watched(&self, id: PaneId) -> bool {
        let in_front = self.panes_in_front() && layout::contains(self.tabs.active(), id);
        id == self.active && (self.detached.panes.contains_key(&id) || in_front)
    }

    /// The reminder (`sweepWaits`): a pane blocked longer than ten minutes says so once more, on
    /// the same channel a first notice would take.
    fn sweep_waits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = mono_ms() as i64;
        let order: Vec<PaneId> = self.tabs.iter().flat_map(layout::panes).collect();
        let waits: Vec<(String, WaitState)> = order
            .iter()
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
            let channel = notify_channel(&pulse.0, Status::Waiting, active, watched);
            self.announce(id, display::escalation_notice(due.kind, due.waited_ms), channel, cx);
        }
    }

    /// Draws the times the rows and the marks' tooltips say again once a minute while a pane has a
    /// state (#753).
    fn tick_ages(&mut self, cx: &mut Context<Self>) {
        let minute = mono_ms() / 60_000;
        let aging = self.panes.values().any(|p| p.pulse.since.is_some());
        if minute != self.age_minute && aging {
            self.age_minute = minute;
            cx.notify();
        }
    }

    /// How long pane `id`'s state has held at `now` (`mono_ms`), in ms; for one that needs the user,
    /// how long this question has waited.
    fn held_ms(&self, id: PaneId, now: u64) -> Option<u64> {
        let pulse = &self.panes.get(&id)?.pulse;
        let since = pulse.wait.map(|w| w.since).or(pulse.since.map(|(_, since)| since))?;
        Some((now as i64).saturating_sub(since).max(0) as u64)
    }

    /// The same in short, as a row says it (#753).
    pub(super) fn state_age(&self, id: PaneId, now: u64) -> Option<String> {
        self.held_ms(id, now).map(display::age)
    }

    /// How long the agent that has waited on the user longest has waited at `now`, in ms.
    fn longest_wait(&self, now: u64) -> Option<u64> {
        let waits = self.panes.values().filter_map(|p| p.pulse.wait);
        waits.map(|w| (now as i64).saturating_sub(w.since).max(0) as u64).max()
    }

    /// The jump key (#753): the agent that has waited on the user longest gets the keys; pressed
    /// on one that waits, the next. While none waits, nothing moves.
    pub(super) fn next_waiting(
        &mut self,
        _: &super::NextWaiting,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut waits: Vec<(i64, PaneId)> =
            self.panes.iter().filter_map(|(&id, p)| Some((p.pulse.wait?.since, id))).collect();
        waits.sort_unstable();
        let at = |pane: PaneId| waits.iter().position(|&(_, id)| id == pane);
        let next = match at(self.active).or_else(|| self.jumped.and_then(at)) {
            Some(at) => waits[(at + 1) % waits.len()].1,
            None => match waits.first() {
                Some(&(_, id)) => id,
                None => return,
            },
        };
        self.jumped = Some(next);
        self.show_pane_of(&layout::leaf_id(next), window, cx);
    }

    /// Says `notice` about pane `id` on `channel`: the OS's notification centre, or a card here.
    fn announce(
        &mut self,
        id: PaneId,
        notice: Notice,
        channel: Option<Channel>,
        cx: &mut Context<Self>,
    ) {
        let title = self.pane_label(id);
        let leaf = layout::leaf_id(id);
        match channel {
            Some(Channel::Os) => cx.show_system_notification(SystemNotification {
                // A newer notice about the same pane replaces the older one.
                tag: leaf.into(),
                title,
                body: notice.body.into(),
                actions: Vec::new(),
            }),
            Some(Channel::InApp) => {
                let now = mono_ms();
                self.notices.show(&leaf, &title, notice, now);
                // Expired by its own deadline, not by the clock when the timer fires: a timer
                // that fires a little early would otherwise leave the card for good.
                let deadline = now + display::NOTICE_MS;
                cx.spawn(async move |this, cx| {
                    let wait = Duration::from_millis(display::NOTICE_MS);
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |ws, cx| {
                        if ws.notices.expire(deadline) {
                            ws.notice_gone();
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            None => {}
        }
    }

    /// The open pane with leaf id `leaf`.
    fn open_pane_of(&self, leaf: &str) -> Option<PaneId> {
        layout::pane_of(leaf).filter(|id| self.panes.contains_key(id))
    }

    /// To the pane with leaf id `leaf`, from Activity's list. One closed meanwhile says so.
    fn go_to_leaf(&mut self, leaf: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_pane_of(leaf).is_none() {
            return toast_refused(window, cx, "Pane closed");
        }
        self.show_pane_of(leaf, window, cx);
    }

    /// A notification or a card about the pane with leaf id `leaf` was clicked: its window comes
    /// forward with that pane active, wherever it is (`focusPaneById`).
    pub fn show_pane_of(&mut self, leaf: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.open_pane_of(leaf) else { return };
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

    /// Starts the blink, unless it runs already or nothing blinks; it stops itself once nothing
    /// does. It looks at each frame of the main window, not at a timer, and draws again only when
    /// the look moved on a step ([`SWELL_STEPS`]). While nothing may move (`trunkr_ui::motion`) it
    /// does not run: the frame stays tinted and the Activity button does not ping.
    pub(super) fn keep_blinking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A minimized main window takes the frames up again when it comes back; a window of
        // its own could close with the blink still waiting for its next frame.
        let elsewhere = window.window_handle() != self.main_window;
        if self.blink.is_some() || elsewhere || !motion::moving(cx) {
            return;
        }
        if !self.blinking(cx) {
            return;
        }
        self.blink = Some(Blink::start(mono_ms(), cycles(cx)));
        cx.notify();
        cx.on_next_frame(window, Self::blink_frame);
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
        let moved = blink.frame(mono_ms(), cycles(cx));
        self.blink = Some(blink);
        if moved {
            // Only what the step moves is drawn again: the blinking frames, and the Activity button
            // in the title bar. A notify of the workspace would draw every card.
            for &id in self.panes.keys() {
                if self.blink_color_of(id, cx).is_some() {
                    self.notify_part(Part::Card(id), cx);
                }
            }
            self.notify_part(Part::TitleBar, cx);
        }
        cx.on_next_frame(window, Self::blink_frame);
    }

    /// Whether a frame blinks: a pane needs the user.
    fn blinking(&self, cx: &App) -> bool {
        self.panes.keys().any(|&id| self.pane_state(id, cx) == Some(AgentState::NeedsYou))
    }

    /// The colour pane `id`'s frame blinks in, if it does: it needs the user.
    pub(super) fn blink_color_of(&self, id: PaneId, cx: &App) -> Option<Rgba> {
        let state = self.pane_state(id, cx).filter(|&s| s == AgentState::NeedsYou)?;
        Some(crate::theme::state(state.color(), cx))
    }

    /// Pane `id` was looked at: a click or a key into it, or it became the active pane while the
    /// window is active. Done, its mark goes until its next state. One that needs the user keeps
    /// its mark until answered.
    pub(super) fn pulse_seen(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some(pane) = self.panes.get_mut(&id) else { return };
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

    /// The mark at the header's right while pane `id`'s agent has a state: it never gives way, and
    /// says on hover what the state is about.
    pub(super) fn render_mark(
        &self,
        id: PaneId,
        frame: &FrameMetrics,
        t: &ChromeTheme,
        cx: &App,
    ) -> Option<AnyElement> {
        let state = self.pane_state(id, cx)?;
        // Room around it, so the pointer finds it.
        let mark = div()
            .debug_selector(move || format!("pane-mark-{id}"))
            .flex()
            .items_center()
            .h_full()
            .px(px(4.0))
            .child(state_mark(state, t.bg, frame.status_dot, t));
        let tip = Tip::new(("pane-mark", id), self.state_tip(id, state, cx), mark);
        Some(tip.flex_none().ml(px(2.0)).into_any_element())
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
                let state = self.pane_state(id, cx);
                let name = self.pane_label(id);
                open.push(OpenPane {
                    id,
                    name: if name.is_empty() { "Terminal".into() } else { name.to_string() },
                    tab: self.tabs.shown_title(index).to_owned(),
                    folder: self.folder_label(id).unwrap_or_default(),
                    state: state.map_or("", AgentState::word),
                    needs_you: state == Some(AgentState::NeedsYou),
                });
            }
        }
        open
    }

    /// The inbox behind Activity (#687), if a pane works, waits or is done.
    fn inbox(&self, cx: &App) -> Option<Inbox> {
        self.with_inbox_panes(cx, build_inbox)
    }

    /// Every pane, tab by tab, as the inbox reads them.
    pub(super) fn with_inbox_panes<R>(&self, cx: &App, read: impl FnOnce(&[InboxPane]) -> R) -> R {
        let mut leaves = Vec::new();
        for index in 0..self.tabs.count() {
            for id in self.panes_in_tab(index) {
                let name = self.tabs.name_of(id).or_else(|| {
                    self.detached_leaf(id)?.get("name").and_then(serde_json::Value::as_str)
                });
                // Borrowed: the title bar asks on every frame.
                let pulse = self.panes.get(&id).and_then(|p| p.view.read(cx).pulse());
                leaves.push((layout::leaf_id(id), name, index, pulse, self.pane_state(id, cx)));
            }
        }
        let panes: Vec<InboxPane> = leaves
            .iter()
            .map(|(leaf, name, index, pulse, state)| InboxPane {
                leaf_id: leaf,
                pane_name: *name,
                // As the sidebar names it (#976).
                tab_title: self.tabs.shown_title(*index),
                pulse: *pulse,
                state: *state,
            })
            .collect();
        read(&panes)
    }

    /// The title bar's Activity (#624), which took the inbox pill in (#687). While a pane works,
    /// waits or is done: the count in the worst state's colour. A pane that comes to need the
    /// user swings it once like a bell; while one does, it glows, breathing with the blink and
    /// its ring pinging (still, with motion off). A click opens the compact list under it.
    pub(super) fn activity_button(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let id = "tool-activity";
        let inbox = self.inbox(cx);
        let needs = inbox.as_ref().filter(|i| i.urgent).map(|i| t.state(i.state.color()));
        let tip = trunkr_pulse::inbox::tip(inbox.as_ref(), self.longest_wait(mono_ms()));
        // The state's colour as the bar can show it: a light theme darkens it.
        let readable = needs.map(|c| c.readable_on(t.ground));
        let glyph = icons::icon(icons::ACTIVITY, 16.0)
            .text_color(hsla(readable.unwrap_or(t.text_dim)))
            .group_hover(id, |s| s.text_color(hsla(readable.unwrap_or(t.text))));
        // The bell: a swing per pane that came to need the user, not again for the same one.
        // With motion off the animation is over at once, and its end is the glyph at rest.
        let glyph = match needs {
            Some(_) => glyph
                .with_animation(
                    ("activity-bell", self.bell_rings),
                    motion::animation(cx, BELL_MS, Curve::LINEAR),
                    |glyph, d| glyph.with_transformation(Transformation::rotate(radians(bell(d)))),
                )
                .into_any_element(),
            None => glyph.into_any_element(),
        };
        let glow = needs.map(|c| {
            // Breathing with the blink; with motion off it stays half lit.
            let swell = self.blink.map_or(0.5, |b| b.swell());
            let ping = self.blink.and_then(|b| b.ring()).map(|grown| {
                // The ring grows 6 px out of the button and fades by 70 % of the cycle.
                let out = 6.0 * grown;
                div()
                    .absolute()
                    .top(px(-out))
                    .left(px(-out))
                    .size(px(28.0 + 2.0 * out))
                    .rounded(trunkr_ui::rpx(7.0 + out))
                    .border_1()
                    .border_color(hsla(c.with_alpha(0.6 * (1.0 - grown))))
            });
            div()
                .debug_selector(|| "activity-glow".into())
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .rounded(trunkr_ui::rpx(7.0))
                .bg(hsla(c.with_alpha(0.12 + 0.16 * swell)))
                .children(ping)
        });
        let badge = inbox.as_ref().map(|inbox| {
            let c = t.state(inbox.state.color());
            super::titlebar::count_badge(id, inbox.count, c, t.bg.readable_on(c))
        });
        let button = div()
            .id(id)
            .group(id)
            .debug_selector(move || id.into())
            // A button in the drag area must not move the window.
            .occlude()
            .relative()
            // Its list hangs below the bar, right edges in line.
            .child(trunkr_ui::menu_anchor(trunkr_ui::Align::Right))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(28.0))
            .rounded(trunkr_ui::rpx(7.0))
            .cursor_pointer()
            .on_click(cx.listener(move |ws, event: &ClickEvent, window, cx| {
                ws.open_activity_list(event.position(), window, cx)
            }))
            .children(glow)
            .child(glyph)
            .children(badge);
        let button = hovering(id, button, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover));
        Tip::new("tool-activity-tip", tip, button).flex_none().into_any_element()
    }

    /// Activity's compact list under its button (#687): the panes that want the user, most
    /// urgent first, under Needs you, Done and Working (#583), a working one with what its pane
    /// header says it does.
    /// As narrow as the pane menus: a long row ends in "…" and shows whole on hover. A click on a
    /// row goes to its pane.
    pub(super) fn open_activity_list(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        let go = |leaf: String| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |ws, cx| ws.go_to_leaf(&leaf, window, cx));
            }
        };
        let now = mono_ms();
        let mut items = Vec::new();
        let mut group = "";
        for row in self.inbox(cx).map(|inbox| inbox.rows).unwrap_or_default() {
            if row.group != group {
                group = row.group;
                items.push(MenuItem::Caption(group.into()));
            }
            let leaf = row.leaf_id.clone();
            let colour = crate::theme::state(row.state.color(), cx);
            let item = MenuItem::item(row.label, go(leaf)).mark(mark_shape(row.state), colour);
            // What it does now while no word at the end says more, and how long its state has held
            // (#753). The age first: the menu cuts a row's meta at its end.
            let id = layout::pane_of(&row.leaf_id);
            let pulse = id.filter(|_| row.says.is_none()).and_then(|id| self.pulse_of(id, cx));
            let age = id.and_then(|id| self.state_age(id, now));
            let doing = pulse.and_then(|info| state::doing(&info));
            let meta: Vec<String> = age.into_iter().chain(doing).collect();
            let item = if meta.is_empty() { item } else { item.meta(meta.join(" \u{b7} ")) };
            items.push(match row.says {
                Some(says) => item.right(says),
                None => item,
            });
        }
        if items.is_empty() {
            items.push(MenuItem::Note("No agent activity yet".into()));
        }
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    /// Says `body` under `title` as a card among the agents' notices that stays until the user
    /// closes it (#394): for what happened without a click right before it. What answers a click
    /// is a toast.
    pub fn notice(&mut self, title: &str, body: impl Into<String>, cx: &mut Context<Self>) {
        self.notices.message(title, &body.into(), true);
        cx.notify();
    }

    /// [`Self::notice`] for good news: without the warning dot.
    pub fn good_notice(&mut self, title: &str, body: impl Into<String>, cx: &mut Context<Self>) {
        self.notices.message(title, &body.into(), false);
        cx.notify();
    }

    /// Takes the notice under `title` saying `body` away: what it said is over.
    pub(super) fn drop_notice(&mut self, title: &str, body: &str, cx: &mut Context<Self>) {
        if self.notices.drop_message(title, body) {
            // As a click or an expiry does: a question card under the stack waits again.
            self.notice_gone();
            cx.notify();
        }
    }

    /// The in-app cards where Settings puts them (#688, top right unless set): the newest three,
    /// nearest the window's edge, and a `+N` line for the rest past them. A click goes to the pane
    /// and takes the card away; the app's own messages carry a ×, a failure the warning dot, and a
    /// click only closes them. Hovering an agent's card points at its pane
    /// ([`Self::pointed_pane`]).
    pub(super) fn render_notices(
        &self,
        t: &ChromeTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let visible = self.notices.visible();
        if visible.is_empty() {
            // The next stack covers every browser page until it is drawn (`notices_over`).
            self.notices_at.set(Default::default());
            return None;
        }
        // With the agents' cards Off, the app's own messages still come: at the default place.
        let place = crate::config::settings(cx).and_then(NoticePlace::of).unwrap_or_default();
        let side = if place.top() { Side::Above } else { Side::Below };
        let waiting = self.notices.waiting();
        let pages = self.pages_under(|page| self.notices_over(page), cx);
        // A small card of its own around the count.
        let more = (waiting > 0).then(|| {
            div()
                .px(px(10.0))
                .py(px(3.0))
                .bg(hsla(t.bg_elev))
                .border_1()
                .border_color(hsla(t.border_active))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
                .text_color(hsla(t.text_dim))
                .debug_selector(|| "notices-more".into())
                .child(format!("+{waiting}"))
        });
        // As wide as its text from 200 to 320 px, which wraps beyond that.
        let accent = t.accent;
        let cards = visible.iter().enumerate().map(|(index, card)| {
            let (leaf, kind) = (card.pane.clone(), card.notice.kind);
            let message = kind.is_message();
            let over = leaf.clone();
            let dot = match kind {
                NoticeKind::Message => Some(t.warning),
                NoticeKind::News => None,
                _ => Some(t.state(card.notice.color)),
            };
            // Each card rises in once; a repeat is a new card.
            let entrance = SharedString::from(format!("notice-in-{}-{}", card.pane, card.until));
            let el = div()
                .id(("notice", index))
                // The selector lets the window tests click it as the user does.
                .debug_selector(move || format!("notice-{index}"))
                .occlude()
                .flex()
                .items_center()
                .gap(px(10.0))
                .min_w(px(200.0))
                .max_w(px(NOTICE_MAX_W))
                .px(px(14.0))
                .py(px(10.0))
                .bg(hsla(t.bg_elev))
                .border_1()
                .border_color(hsla(t.border_active))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
                .cursor_pointer()
                .hover(move |s| s.border_color(hsla(accent)))
                // An agent's card points at its pane while the pointer is on it.
                .when(!message, |d| {
                    d.on_hover(
                        cx.listener(move |ws, on: &bool, _, cx| ws.hover_notice(&over, *on, cx)),
                    )
                })
                .on_click(cx.listener(move |ws, _: &ClickEvent, window, cx| {
                    ws.notices.take(&leaf, kind);
                    ws.notice_gone();
                    ws.show_pane_of(&leaf, window, cx);
                    cx.notify();
                }))
                .children(dot.map(|c| div().flex_none().size(px(10.0)).rounded_full().bg(hsla(c))))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .min_w(px(0.0))
                        .child(
                            div()
                                .text_size(px(tokens::UI_FONT_MD))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(t.text))
                                .child(card.title.clone()),
                        )
                        .child(div().text_color(hsla(t.text_dim)).child(card.notice.body.clone())),
                )
                .when(message, |d| {
                    d.child(div().ml_auto().flex_none().text_color(hsla(t.text_faint)).child("×"))
                });
            motion::card_in(el, entrance, NOTICE_IN_MS, side, Curve::EASE, cx).into_any_element()
        });
        // Oldest first; the newest nearest the edge they sit at, the `+N` past them.
        let mut cards: Vec<AnyElement> = cards.collect();
        if place.top() {
            cards.reverse();
        }
        if let Some(more) = more {
            let at = if place.top() { cards.len() } else { 0 };
            cards.insert(at, more.into_any_element());
        }
        // It takes no mouse of its own: beside the cards the panes keep their clicks.
        let notices_at = div().absolute().flex().map(|d| match place.across() {
            Across::Left => d.left(px(NOTICE_EDGE)),
            Across::Center => d.left_0().right_0().justify_center(),
            Across::Right => d.right(px(NOTICE_EDGE)),
        });
        let notices_at = if place.top() {
            let width = f32::from(window.viewport_size().width);
            notices_at.top(px(self.notices_top(place, width, cx)))
        } else {
            notices_at.bottom(px(NOTICE_EDGE))
        };
        let at = self.notices_at.clone();
        let stack = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .map(|d| match place.across() {
                Across::Left => d.items_start(),
                Across::Center => d.items_center(),
                Across::Right => d.items_end(),
            })
            .font_family(ui_font())
            .text_size(px(tokens::UI_FONT_SM))
            // Where they lie, for the agents' cards under them (`notice_gone`) and the browser
            // pages they cover (`notices_over`).
            .child(
                gpui::canvas(
                    move |area, window, _| {
                        at.set(area);
                        let reaches = |page: Bounds<Pixels>| super::browser::reaches(area, page);
                        if pages.iter().any(|(page, over)| reaches(page.get()) != *over) {
                            window.on_next_frame(|window, _| window.refresh());
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .children(cards);
        Some(notices_at.child(stack))
    }

    /// How far down the window the notices start at its top (#688): under the title bar, and
    /// under what lies in their column and would lie over them or under them otherwise: the
    /// agents' questions at their panes (#557), the update card (#685), and at the top right the
    /// questions' stack. Each place is the last frame's; one that moves draws the window once
    /// more.
    /// shortcut: a stack of questions as tall as the window pushes them out of it; they come back
    /// as the questions are answered.
    fn notices_top(&self, place: NoticePlace, width: f32, cx: &App) -> f32 {
        let mut top = TITLE_BAR_HEIGHT + NOTICE_UNDER_BAR;
        let asks = self.asks_at.get();
        if place == NoticePlace::TopRight && self.asks_stacked() && !asks.is_empty() {
            // The stack's own bounds end in the room its cards' shadows have.
            let bottom = f32::from(asks.bottom()) - super::agent_asks::SHADOW_ROOM;
            top = top.max(bottom + NOTICE_UNDER_BAR);
        }
        // Their column across the window, as wide as a card gets.
        let (from, to) = match place.across() {
            Across::Left => (NOTICE_EDGE, NOTICE_EDGE + NOTICE_MAX_W),
            Across::Center => ((width - NOTICE_MAX_W) / 2.0, (width + NOTICE_MAX_W) / 2.0),
            Across::Right => (width - NOTICE_EDGE - NOTICE_MAX_W, width - NOTICE_EDGE),
        };
        // Each card in that column, top down: they go under the ones they would reach.
        let update = self.update_notice_at(cx).filter(|c| !c.is_empty());
        let mut cards: Vec<(f32, f32)> = self
            .asks_at_panes()
            .chain(update)
            .chain(self.pane_headers_at(cx))
            .filter(|c| f32::from(c.left()) < to && f32::from(c.right()) > from)
            .map(|c| (f32::from(c.top()), f32::from(c.bottom())))
            .collect();
        cards.sort_by(|a, b| a.0.total_cmp(&b.0));
        // As high as they were drawn last, or about one card.
        let high = f32::from(self.notices_at.get().size.height).max(60.0);
        for (card_top, card_bottom) in cards {
            if card_top < top + high {
                top = top.max(card_bottom + NOTICE_UNDER_BAR);
            }
        }
        top
    }

    /// Where the shown tab's pane headers were drawn last: a notice goes under them, not over
    /// their buttons (#1182).
    fn pane_headers_at(&self, cx: &App) -> Vec<Bounds<Pixels>> {
        if self.page.is_some() {
            return Vec::new();
        }
        let high = px(crate::theme::frame(cx).header_h);
        // A maximized pane hides the others' headers.
        let panes = match self.maximized_in_tab() {
            Some(one) => vec![one],
            None => layout::panes(self.tabs.active()),
        };
        let cards = panes.iter().filter_map(|id| self.drags.pane_bounds.get(id));
        let cards = cards.map(|spot| spot.bounds.get()).filter(|b| !b.is_empty());
        cards.map(|b| Bounds::new(b.origin, gpui::size(b.size.width, high))).collect()
    }

    /// The pointer went over the notice about pane `leaf`, or left it (#688).
    fn hover_notice(&mut self, leaf: &str, over: bool, cx: &mut Context<Self>) {
        if over {
            self.notice_hover = Some(leaf.to_owned());
        } else if self.notice_hover.as_deref() == Some(leaf) {
            self.notice_hover = None;
        }
        cx.notify();
    }

    /// The pane a card points at while the pointer is on it: an agent's question's (#557), or a
    /// notice's while that is still up (#688). The other panes dim, its row in the sidebar lights.
    pub(super) fn pointed_pane(&self) -> Option<PaneId> {
        let asking = self.ask_hover.filter(|&p| self.asking_pane(p));
        asking.or_else(|| {
            let leaf = self.notice_hover.as_deref()?;
            let up = self.notices.visible().iter().any(|c| c.pane == leaf);
            self.open_pane_of(leaf).filter(|_| up)
        })
    }
}

/// [`Workspace::notice`] from a view that is not the workspace: in the main window, after the
/// update that says it (it may run inside the workspace's own). Without a workspace (the gallery)
/// it is a refusal's toast in `window`.
pub fn notice(window: &Window, cx: &mut App, title: impl Into<String>, body: impl Into<String>) {
    let (title, body) = (title.into(), body.into());
    let Some(main) = cx.windows().into_iter().find_map(|w| w.downcast::<Workspace>()) else {
        return trunkr_ui::toast_refused(window, cx, body);
    };
    cx.defer(move |cx| {
        let _ = main.update(cx, |ws, _, cx| ws.notice(&title, body, cx));
    });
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
    use trunkr_ui::motion::{Mode, Motion};

    const CYCLES: (u64, u64) = (SWELL_MS, PING_MS);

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
    fn the_ring_grows_eased_out_then_rests() {
        assert_eq!(ring(0, 1800), Some(0.0));
        // Eased out: well past half its size at half its time.
        let half = ring(630, 1800).unwrap();
        assert!((half - Curve::EASE_OUT.at(0.5)).abs() < 1e-6 && half > 0.68);
        assert!(ring(1250, 1800).unwrap() > 0.99);
        assert_eq!(ring(1260, 1800), None);
        assert_eq!(ring(1799, 1800), None);
        assert_eq!(ring(1800, 1800), Some(0.0));
    }

    #[test]
    fn the_blink_draws_a_frame_per_step_and_never_skips_one() {
        let mut blink = Blink::start(5_000, CYCLES);
        let mut drawn = vec![blink.drawn.swell];
        for now in frames(5_000, 3 * SWELL_MS) {
            // A step of the ring alone is a frame of its own.
            if blink.frame(now, CYCLES) && drawn.last() != Some(&blink.drawn.swell) {
                drawn.push(blink.drawn.swell);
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

    #[test]
    fn the_ring_follows_the_same_blink() {
        let mut blink = Blink::start(0, CYCLES);
        let mut rings = vec![blink.drawn.ring];
        for now in frames(0, PING_MS) {
            blink.frame(now, CYCLES);
            if rings.last() != Some(&blink.drawn.ring) {
                rings.push(blink.drawn.ring);
            }
        }
        // Out in twelve steps, one at a time, then at rest until the next ping.
        let want: Vec<Option<u8>> = (0..=12).map(Some).chain([None, Some(0)]).collect();
        assert_eq!(rings, want);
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
            let tabs = Tabs::new(&ids, 1);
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
    fn ask_approval(view: &Entity<Workspace>, id: PaneId, cx: &mut VisualTestContext) {
        let status = Status::Waiting;
        set_info(view, id, PulseInfo { status, needs_approval: true, ..Default::default() }, cx);
    }

    fn set_info(view: &Entity<Workspace>, id: PaneId, info: PulseInfo, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&id].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(info, cx));
        });
        cx.run_until_parked();
    }

    /// What pane `id`'s mark says, and nothing for no mark.
    fn state(
        view: &Entity<Workspace>,
        id: PaneId,
        cx: &mut VisualTestContext,
    ) -> Option<AgentState> {
        cx.update(|_, cx| view.read(cx).pane_state(id, cx))
    }

    /// #534: in the narrowest sidebar a pane that needs the user keeps the start of its name beside
    /// its wait and its mark, with its window's icon too, and the row ends inside the sidebar.
    #[gpui::test]
    fn a_waiting_panes_row_keeps_its_name(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        ask_approval(&view, 2, cx);
        let narrowest = trunkr_core::sidebar::SIDEBAR_MIN_WIDTH;
        cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.width = narrowest));
        let look = |icon: f32, least: f32, cx: &mut VisualTestContext| {
            draw(cx);
            let row = cx.debug_bounds("pane-row-2").expect("the pane's row is drawn");
            let age = cx.debug_bounds("pane-row-age-2").expect("no time in its row");
            let mark = cx.debug_bounds("pane-row-mark-2").expect("no mark in its row");
            // Before the name: the 6 px pad, the 14 px icon and a 6 px gap; after it another gap.
            let name = age.left() - row.left() - px(32.0 + icon);
            assert!(name >= px(least), "the name got {name:?}: {row:?} {age:?}");
            assert!(age.right() < mark.left() && mark.right() <= row.right(), "{row:?} {mark:?}");
        };
        look(0.0, 40.0, cx);
        super::super::tearoff::tests::tear_off(&view, 2, cx);
        look(18.0, 30.0, cx);
    }

    /// The mark hides while the mouse is on its row, so the name's tooltip says the state.
    #[gpui::test]
    fn a_rows_name_says_its_state_on_hover(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        ask_approval(&view, 2, cx);
        draw(cx);
        let row = cx.debug_bounds("pane-row-2").expect("its row");
        let on_name = gpui::point(row.left() + px(40.0), row.center().y);
        cx.simulate_mouse_move(on_name, None, gpui::Modifiers::none());
        cx.run_until_parked();
        // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
        let delay = Duration::from_millis(trunkr_core::timers::TooltipClock::DELAY_MS + 20);
        std::thread::sleep(delay);
        cx.executor().advance_clock(delay);
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
        let tip = cx.update(|_, cx| overlay.read(cx).tip_text().cloned()).expect("no tooltip");
        assert!(tip.ends_with(" \u{b7} Needs you: wants your approval"), "it says {tip}");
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

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    fn bodies(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| {
            let shown = view.read(cx).notices.visible();
            shown.iter().map(|c| c.notice.body.clone()).collect()
        })
    }

    /// An agent's notice about pane `leaf`, alone, drawn: where its card is.
    fn notice_at(
        view: &Entity<Workspace>,
        leaf: &str,
        cx: &mut VisualTestContext,
    ) -> Bounds<Pixels> {
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.notices = Default::default();
                let notice = Notice { kind: NoticeKind::Done, body: "Done".into(), color: 0 };
                ws.notices.show(leaf, "Two", notice, mono_ms());
                cx.notify();
            })
        });
        draw(cx);
        cx.debug_bounds("notice-0").expect("the notice is drawn")
    }

    /// #688: the notices show at the top right unless Settings says otherwise, then where it says;
    /// Off is `notifications` off, which raises no agent's notice.
    #[gpui::test]
    fn the_notices_show_where_settings_puts_them(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        // Where a card lies, not where it slides in from: 8 px above it, for the first frame.
        cx.update(|_, cx| motion::set(cx, Motion { mode: Mode::Off, ..Motion::default() }));
        let size = cx.update(|window, _| window.viewport_size());
        let (mid_x, mid_y) = (size.width / 2.0, size.height / 2.0);
        let card = notice_at(&view, "pane-2", cx);
        assert!(card.left() > mid_x && card.top() < mid_y, "not at the top right: {card:?}");
        assert!(card.top() > px(TITLE_BAR_HEIGHT), "over the title bar: {card:?}");
        // #1182: WHEN a notice stays until closed THEN it does not cover a pane's
        // controls: it lies under the header of the pane at the top right.
        let header = cx.update(|_, cx| {
            let ws = view.read(cx);
            let card = ws.drags.pane_bounds[&2].bounds.get();
            card.top() + px(crate::theme::frame(cx).header_h)
        });
        assert!(card.top() >= header, "over pane 2's header ({header:?}): {card:?}");
        let set = |place: &str, cx: &mut VisualTestContext| {
            let place = serde_json::Value::from(place);
            cx.update(|_, cx| crate::config::set_setting(cx, "noticePlace", place));
        };
        for (place, right, low) in [
            ("bottomRight", true, true),
            ("bottomLeft", false, true),
            ("topLeft", false, false),
            ("topRight", true, false),
        ] {
            set(place, cx);
            let card = notice_at(&view, "pane-2", cx);
            let at = (card.left() > mid_x, card.top() > mid_y);
            assert_eq!(at, (right, low), "{place}: {card:?}");
        }
        for (place, low) in [("topCenter", false), ("bottomCenter", true)] {
            set(place, cx);
            let card = notice_at(&view, "pane-2", cx);
            let off = (f32::from(card.center().x) - f32::from(mid_x)).abs();
            assert!(off < 1.0 && (card.top() > mid_y) == low, "{place}: {card:?}");
        }
        // Off: the switch is off, so no channel takes an agent's notice.
        let pulse = serde_json::json!({"enabled": true, "inAppNotifications": false});
        assert_eq!(notify_channel(&pulse, Status::Done, true, false), None);
    }

    /// A click on what the window drew last under `selector`, and the frame after it.
    fn click_on(selector: &'static str, cx: &mut VisualTestContext) {
        draw(cx);
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        draw(cx);
    }

    fn menu_open(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| view.read(cx).overlay.read(cx).menu_open())
    }

    /// #687: Activity counts the agents, as the inbox pill did, and a click opens a list under
    /// it, not a dialog: the panes that want the user; a click on one shows it.
    #[gpui::test]
    fn activity_counts_the_agents_and_lists_them_under_its_button(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        draw(cx);
        assert!(cx.debug_bounds("tool-activity-count").is_none(), "a count with no agent");
        set_status(&view, 2, Status::Waiting, cx);
        draw(cx);
        assert!(cx.debug_bounds("tool-activity-count").is_some(), "no count for the agent");
        let button = cx.debug_bounds("tool-activity").expect("Activity is drawn");
        click_on("tool-activity", cx);
        assert!(menu_open(&view, cx), "no list");
        cx.update(|_, cx| assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 0));
        // Row 0 is Needs you, row 1 the waiting pane.
        let row = cx.debug_bounds("menu-row-1").expect("the pane's row is drawn");
        assert!(row.top() > button.bottom(), "not under the button: {row:?} {button:?}");
        click_on("menu-row-1", cx);
        assert!(!menu_open(&view, cx), "the list stayed open");
        cx.update(|_, cx| assert_eq!(view.read(cx).active, 2, "the pane is not shown"));
    }

    /// Each state is one mark in the pane's row and its header, and an idle agent has none; only one
    /// that needs the user says how long.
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
        assert_eq!(shown(cx), [true; 3], "waiting");
        set_status(&view, 2, Status::Done, cx);
        assert_eq!(shown(cx), [true, true, false], "done");
        set_status(&view, 2, Status::Exited, cx);
        assert_eq!(shown(cx), [false; 3], "ended");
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
        assert_eq!(age(at as u64, cx), "<1m");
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

    /// Acceptance (#1185): an agent that waited before the quit goes on from there once the app
    /// attached to its kept terminal, with no reminder right behind its notice; its next state
    /// begins now.
    #[gpui::test]
    fn a_kept_terminals_wait_goes_on_from_where_it_was(cx: &mut TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.executor().allow_parking();
        cx.update(|_, cx| cx.set_global(PulseSettings(serde_json::json!({"enabled": true}))));
        let state = r#"{"k":"input","label":"Needs input"}"#;
        let asks = format!("\x1b]777;{}{state}\x1b\\", trunkr_pulse::PULSE_PREFIX);
        let before = trunkr_term::Before { cwd: None, since: Some(epoch_now_ms() - 12 * 60_000) };
        let (wake, woken) = async_channel::bounded(1);
        let theme = *trunkr_core::palette::ThemeId::default().terminal();
        let terminal = trunkr_term::Terminal::printed_on(before, asks.into(), theme, wake).unwrap();
        let shell = crate::pane::Shell::attached_for_test(terminal, woken);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let launch = trunkr_core::shell::PaneLaunch::default();
                ws.new_pane(1, shell, launch, window, cx);
            })
        });
        let pulse = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let pulse = &view.read(cx).panes[&1].pulse;
                (pulse.since, pulse.wait)
            })
        };
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while pulse(cx).0.is_none() {
            assert!(std::time::Instant::now() < end, "the status never came");
            std::thread::sleep(Duration::from_millis(10));
            cx.executor().advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
        }
        let age = cx.update(|_, cx| view.read(cx).state_age(1, mono_ms()));
        assert_eq!(age.as_deref(), Some("12m"));
        let wait = pulse(cx).1.expect("a wait");
        assert_eq!(wait.escalations, 1, "a reminder right behind its notice");
        let longest = cx.update(|_, cx| view.read(cx).longest_wait(mono_ms())).unwrap();
        assert!(longest >= 12 * 60_000, "{longest}");
        set_status(&view, 1, Status::Working, cx);
        let age = cx.update(|_, cx| view.read(cx).state_age(1, mono_ms()));
        assert_eq!(age.as_deref(), Some("<1m"));
    }

    /// #753: Activity's tooltip names the longest of several waits.
    #[gpui::test]
    fn activity_names_the_longest_of_several_waits(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        set_status(&view, 1, Status::Waiting, cx);
        set_status(&view, 2, Status::Waiting, cx);
        let longest = cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.panes.get_mut(&1).unwrap().pulse.wait.as_mut().unwrap().since = 0;
                ws.panes.get_mut(&2).unwrap().pulse.wait.as_mut().unwrap().since = 120_000;
                ws.longest_wait(240_000)
            })
        });
        assert_eq!(longest, Some(240_000));
        let inbox = cx.update(|_, cx| view.read(cx).inbox(cx));
        let tip = trunkr_pulse::inbox::tip(inbox.as_ref(), longest);
        assert!(tip.ends_with(" · longest wait 4m"), "{tip}");
    }

    /// #753: the jump key gives the keys to the agent that has waited longest, then to the next
    /// one waiting, and round; while none waits it moves nothing.
    #[gpui::test]
    fn the_jump_key_goes_to_the_longest_wait_then_the_next(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 3);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(2, window, cx)));
        let jump = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.next_waiting(&super::super::NextWaiting, window, cx))
            });
            cx.run_until_parked();
            cx.update(|_, cx| view.read(cx).active)
        };
        assert_eq!(jump(cx), 2, "nothing waits: nothing moves");
        set_status(&view, 1, Status::Waiting, cx);
        set_status(&view, 3, Status::Waiting, cx);
        // Pane 3 has waited longer.
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.panes.get_mut(&3).unwrap().pulse.wait.as_mut().unwrap().since = -1_000;
            })
        });
        assert_eq!(jump(cx), 3, "not the longest wait first");
        assert_eq!(jump(cx), 1, "not the next one waiting");
        assert_eq!(jump(cx), 3, "not round again");
        // A torn-off pane takes the keys in its own window and leaves the active pane as it was:
        // the next press goes on from the pane it went to.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(2, window, cx)));
        assert_eq!(jump(cx), 1, "the same pane again after a torn-off one");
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

    /// #687: a click beside the list closes it, Escape too, and the keys stay where they were.
    #[gpui::test]
    fn activitys_list_closes_on_a_click_beside_it_and_on_escape(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        click_on("tool-activity", cx);
        assert!(menu_open(&view, cx), "no list");
        cx.simulate_click(gpui::point(px(600.0), px(400.0)), gpui::Modifiers::none());
        draw(cx);
        assert!(!menu_open(&view, cx), "a click beside it left it open");
        let focused = |cx: &mut VisualTestContext| cx.update(|window, cx| window.focused(cx));
        let before = focused(cx);
        click_on("tool-activity", cx);
        assert!(menu_open(&view, cx), "no list");
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(!menu_open(&view, cx), "Escape left it open");
        assert_eq!(focused(cx), before, "the keys moved");
    }

    /// #687: a pane that comes to need the user swings the bell once and the button glows until
    /// none does; with motion off it glows all the same, the blink still.
    #[gpui::test]
    fn a_pane_that_needs_the_user_rings_the_bell_and_lights_activity(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        let rings = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).bell_rings);
        let glows = |cx: &mut VisualTestContext| {
            draw(cx);
            cx.debug_bounds("activity-glow").is_some()
        };
        set_status(&view, 2, Status::Working, cx);
        assert_eq!((rings(cx), glows(cx)), (0, false), "working needs nobody");
        set_status(&view, 2, Status::Waiting, cx);
        assert_eq!((rings(cx), glows(cx)), (1, true));
        // The same need reported again rings nothing more.
        set_status(&view, 2, Status::Waiting, cx);
        assert_eq!(rings(cx), 1);
        set_status(&view, 2, Status::Working, cx);
        assert!(!glows(cx), "it glows on with nobody waiting");
        cx.update(|_, cx| motion::set(cx, Motion { mode: Mode::Off, ..Motion::default() }));
        set_status(&view, 2, Status::Waiting, cx);
        // The blink that ran ends at its next frame.
        next_frame(cx);
        assert_eq!((rings(cx), glows(cx)), (2, true), "motion off: no glow");
        assert!(blink(&view, cx).is_none(), "motion off, yet it moves");
    }

    #[test]
    fn the_bell_swings_out_and_back_to_rest() {
        assert_eq!(bell(0.0), 0.0);
        assert!(bell(1.0).abs() < 1e-6);
        let widest = (0..=100).map(|n| bell(n as f32 / 100.0).abs()).fold(0.0, f32::max);
        assert!(widest > 0.2 && widest <= 16f32.to_radians(), "{widest}");
    }

    /// #688: at the top left the notices go under the update card there (#685), not over it.
    #[gpui::test]
    fn notices_at_the_top_left_go_under_the_update_card(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        cx.update(|_, cx| {
            // Where the card lies when its way in is over.
            motion::set(cx, Motion { mode: Mode::Off, ..Motion::default() });
            crate::config::set_setting(cx, "noticePlace", "topLeft".into());
            crate::updates::staged_for_test(cx, "0.63.0");
        });
        // The pill's place, then the card's, then the notices under it: a frame each.
        draw(cx);
        draw(cx);
        notice_at(&view, "pane-2", cx);
        draw(cx);
        let update = cx.debug_bounds("update-notice").expect("the update card is drawn");
        let card = cx.debug_bounds("notice-0").expect("the notice is drawn");
        assert!(card.top() > update.bottom(), "under the update card: {card:?} {update:?}");
    }

    /// #688: the pointer over an agent's notice dims every pane but its own and lights its row in
    /// the sidebar, until it leaves or the notice goes.
    #[gpui::test]
    fn a_notice_points_at_its_pane_while_hovered(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        let card = notice_at(&view, "pane-2", cx);
        let hover = |at: Point<Pixels>, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            draw(cx);
            draw(cx);
        };
        let marks = |cx: &mut VisualTestContext| {
            let mut seen = |what: &str| cx.debug_bounds(what.to_owned().leak()).is_some();
            (seen("ask-dim-1"), seen("ask-dim-2"), seen("pane-row-lit-2"))
        };
        assert_eq!(marks(cx), (false, false, false));
        hover(card.center(), cx);
        assert_eq!(marks(cx), (true, false, true), "over the notice: pane 1 dims, 2's row lights");
        // A tab that lists no pane rows (folded here) lights its own row instead.
        let fold = |folded: bool, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    let key = ws.tabs.tab_key(0).unwrap();
                    match folded {
                        true => ws.sidebar.folded.insert(key),
                        false => ws.sidebar.folded.remove(&key),
                    };
                    cx.notify();
                })
            });
            draw(cx);
        };
        fold(true, cx);
        assert!(cx.debug_bounds("tab-row-lit-0").is_some(), "the folded tab's row is not lit");
        fold(false, cx);
        assert!(cx.debug_bounds("tab-row-lit-0").is_none(), "a listing tab's row lit");
        hover(gpui::point(px(4.0), card.center().y), cx);
        assert_eq!(marks(cx), (false, false, false), "the pointer left");
        hover(card.center(), cx);
        // It goes by its time with the pointer on it: no hover-out comes, nothing stays dimmed,
        // not even when the pane's next notice comes up with the pointer elsewhere.
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.notices.take("pane-2", NoticeKind::Done);
                ws.notice_gone();
                cx.notify();
            })
        });
        draw(cx);
        assert_eq!(marks(cx), (false, false, false), "the notice went, the marks stayed");
        // A move that is not over a notice: nothing sends a hover-out for the one that went.
        hover(gpui::point(px(4.0), card.center().y), cx);
        notice_at(&view, "pane-2", cx);
        assert_eq!(marks(cx), (false, false, false), "the next notice dimmed without a hover");
    }

    /// #394: what comes with no click before it (here settings that could not be saved) is a
    /// card where the notices are (#688: the top right unless set), among the agents' notices,
    /// that stays until the user closes it.
    #[gpui::test]
    fn a_message_nobody_clicked_for_stays_until_closed(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        // Off (#688) is for the agents' cards: the app's own still come, at the top right.
        cx.update(|_, cx| {
            let mut pulse = crate::config::setting_value(cx, "pulse").cloned().unwrap_or_default();
            pulse["inAppNotifications"] = false.into();
            crate::config::set_setting(cx, "pulse", pulse);
        });
        let said = super::super::SAVE_FAILED;
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.session_not_saved(cx)));
        draw(cx);
        assert_eq!(bodies(&view, cx), [said]);
        cx.update(|_, cx| assert!(!view.read(cx).overlay.read(cx).toast_showing(), "a toast"));
        // Long past the time an agent's card has.
        cx.executor().advance_clock(Duration::from_millis(10 * display::NOTICE_MS));
        draw(cx);
        assert_eq!(bodies(&view, cx), [said], "it went by itself");
        let card = cx.debug_bounds("notice-0").expect("the notice is drawn");
        let size = cx.update(|window, _| window.viewport_size());
        assert!(card.left() > size.width / 2.0 && card.top() < size.height / 2.0, "{card:?}");
        cx.simulate_click(card.center(), gpui::Modifiers::none());
        draw(cx);
        assert!(bodies(&view, cx).is_empty(), "a click closes it");
    }

    /// #394: "Retrying" is over once a save works: its card goes with it, and a save that fails
    /// again says so again.
    #[gpui::test]
    fn the_unsaved_settings_card_goes_once_a_save_works(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        let said = super::super::SAVE_FAILED;
        let failed = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.session_not_saved(cx)));
            draw(cx);
        };
        failed(cx);
        failed(cx);
        assert_eq!(bodies(&view, cx), [said], "said once");
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.session_saved("saved".into(), cx)));
        draw(cx);
        assert!(bodies(&view, cx).is_empty(), "it outlived the save that worked");
        failed(cx);
        assert_eq!(bodies(&view, cx), [said]);
    }

    /// #394: a sign-out by the server comes on its own and stays; the user's own Log out is
    /// answered by a toast.
    #[gpui::test]
    fn a_sign_out_by_the_server_stays_and_ones_own_is_a_toast(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        let sign_in = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::account::testing::signed_in_without_server(cx));
            draw(cx);
        };
        let sign_out = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                cx.update_global::<crate::account::Account, _>(|a, _| {
                    a.state = trunkr_account::AuthState::logged_out();
                });
            });
            draw(cx);
        };
        let said = super::super::SIGNED_OUT;
        sign_in(cx);
        sign_out(cx);
        assert_eq!(bodies(&view, cx), [said]);
        // Log out clicked once the server had signed this device out: its mark goes with it.
        cx.update(|_, cx| crate::account::mark_logout_by_hand(cx));
        sign_out(cx);
        sign_in(cx);
        assert!(bodies(&view, cx).is_empty(), "the card outlived the sign-out");
        sign_out(cx);
        assert_eq!(bodies(&view, cx), [said], "the old Log out made the server's a toast");
        sign_in(cx);
        cx.update(|_, cx| crate::account::mark_logout_by_hand(cx));
        sign_out(cx);
        assert!(bodies(&view, cx).is_empty(), "the user's own Log out stays");
        cx.update(|_, cx| assert!(view.read(cx).overlay.read(cx).toast_showing(), "nothing said"));
    }

    /// #1087: a deletion's sign-out leaves "Account deleted" standing, whether the server's answer
    /// (its toast) or the sign-out comes first; a Log out still says it signed out, and after a
    /// failed deletion the server's sign-out is a notice.
    #[gpui::test]
    fn a_deleted_account_is_said_whichever_comes_first(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        let sign_in = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::account::testing::signed_in_without_server(cx));
            draw(cx);
        };
        let sign_out = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                cx.update_global::<crate::account::Account, _>(|a, _| {
                    a.state = trunkr_account::AuthState::logged_out();
                });
            });
            draw(cx);
        };
        let answered = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| trunkr_ui::toast(window, cx, "Account deleted"));
            draw(cx);
        };
        let last = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).overlay.read(cx).last_toast().map(|t| t.to_string()))
        };
        let deleted = Some("Account deleted".to_owned());
        // The answer, then the sign-out.
        sign_in(cx);
        cx.update(|_, cx| crate::account::mark_delete(cx));
        answered(cx);
        sign_out(cx);
        assert_eq!(last(cx), deleted, "the sign-out's toast replaced it");
        // The sign-out, then the answer.
        sign_in(cx);
        cx.update(|_, cx| crate::account::mark_delete(cx));
        sign_out(cx);
        answered(cx);
        assert_eq!(last(cx), deleted);
        assert!(bodies(&view, cx).is_empty(), "no notice for one's own deletion");
        // A Log out by hand is still said.
        sign_in(cx);
        cx.update(|_, cx| crate::account::mark_logout_by_hand(cx));
        sign_out(cx);
        assert_eq!(last(cx).as_deref(), Some(super::super::SIGNED_OUT));
        // A failed deletion takes its mark: the server's next sign-out is a notice.
        sign_in(cx);
        cx.update(|_, cx| {
            crate::account::mark_delete(cx);
            crate::account::take_logout_by_hand(cx);
        });
        sign_out(cx);
        assert_eq!(bodies(&view, cx), [super::super::SIGNED_OUT]);
    }

    /// #394: several pile up as the agents' notices do: the newest three, a `+N` over them.
    #[gpui::test]
    fn messages_pile_up_behind_a_count(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        for n in 1..=4 {
            // From a view other than the workspace (the Files panel's): after its update.
            cx.update(|window, cx| notice(window, cx, "Files", format!("Message {n}")));
        }
        draw(cx);
        assert_eq!(bodies(&view, cx), ["Message 2", "Message 3", "Message 4"]);
        assert!(cx.debug_bounds("notices-more").is_some(), "no +N for the fourth");
        assert!(cx.debug_bounds("notice-2").is_some());
        let card = cx.debug_bounds("notice-2").unwrap();
        cx.simulate_click(card.center(), gpui::Modifiers::none());
        draw(cx);
        assert_eq!(bodies(&view, cx), ["Message 1", "Message 2", "Message 3"]);
        assert!(cx.debug_bounds("notices-more").is_none(), "the +N stayed");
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

    fn activate(view: &Entity<Workspace>, id: PaneId, cx: &mut VisualTestContext) {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(id, window, cx)));
        cx.run_until_parked();
    }

    fn activate_window(cx: &mut VisualTestContext) {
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
        let started = blink(&view, cx).unwrap();
        assert_eq!((started.swell(), started.ring()), (0.0, Some(0.0)));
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
        cx.update(|_, cx| view.read(cx).parts.0[&part].read(cx).draws)
    }

    #[gpui::test]
    fn a_blink_step_draws_the_blinking_card_and_activity_alone(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        set_status(&view, 1, Status::Waiting, cx);
        // The window's fades end first: a fade's frames notify the whole workspace.
        std::thread::sleep(Duration::from_millis(400));
        next_frame(cx);
        let before = [Part::Card(1), Part::Card(2), Part::TitleBar].map(|p| draws(&view, p, cx));
        std::thread::sleep(Duration::from_millis(400));
        next_frame(cx);
        let after = [Part::Card(1), Part::Card(2), Part::TitleBar].map(|p| draws(&view, p, cx));
        // Activity's ring goes with it.
        assert!(after[0] > before[0] && after[2] > before[2], "{before:?} → {after:?}");
        assert_eq!(after[1], before[1], "the other card");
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
        // The active pane when its agent finishes: it says so, the pane looked at too.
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
        assert_eq!(cx.update(|_, cx| view.read(cx).longest_wait(mono_ms())), None);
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
        // The active pane's agent finishing again: made active once more, it still says so.
        set_status(&view, 2, Status::Working, cx);
        set_status(&view, 2, Status::Done, cx);
        activate(&view, 2, cx);
        assert_eq!(state(&view, 2, cx), done);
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
    fn motion_off_keeps_the_frame_tinted_and_activity_still(cx: &mut TestAppContext) {
        let off = Motion { mode: Mode::Off, ..Motion::default() };
        let (view, cx) = setup(cx, 1);
        cx.update(|_, cx| motion::set(cx, off));
        set_status(&view, 1, Status::Waiting, cx);
        next_frame(cx);
        // No blink: the card draws its still 1 px line, Activity no ring.
        assert!(blink(&view, cx).is_none());
        cx.update(|_, cx| assert_eq!(view.read(cx).blink_swell(), None));
        // On again (Settings): it starts, Activity pinging with it; off: it ends at its next frame.
        cx.update(|window, cx| {
            motion::set(cx, Motion { mode: Mode::On, ..off });
            view.update(cx, |ws, cx| ws.keep_blinking(window, cx));
        });
        assert_eq!(blink(&view, cx).unwrap().ring(), Some(0.0));
        cx.update(|_, cx| motion::set(cx, off));
        next_frame(cx);
        assert!(blink(&view, cx).is_none());
    }
}
