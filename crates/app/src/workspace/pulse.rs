//! What the window shows of the panes' agent status (Pulse): the status at a pane header's right
//! and its blinking frame, the Activity button in the title bar (#687), and the notices when a
//! pane wants the user: an OS notification while the window is in the background, a card where
//! Settings puts them (#688) while another pane has the user's eye, and a second word for a pane
//! blocked for ten minutes (Electron's `renderStatus` in `terminal-pane.ts`, `handlePaneStatus`,
//! `sweepWaits` and the inbox in `app-shell.ts`, `notify-toast.ts`). The rules are
//! `manifold_pulse::display`'s; the sidebar's dots and words are in `sidebar`. A sound goes with a
//! pane that comes to need the user, or finishes where the user does not look (#758).

use std::path::Path;
use std::time::Duration;

use gpui::{
    AnimationExt, AnyElement, App, Bounds, ClickEvent, Context, Div, FontWeight, Pixels, Point,
    SharedString, SystemNotification, Transformation, Window, div, prelude::*, px, radians,
};
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};
use manifold_core::clock::epoch_now_ms;
use manifold_core::frame_size::FrameMetrics;
use manifold_core::layout::{self, PaneId};
use manifold_core::notice_place::{Across, NoticePlace};
use manifold_core::picker::OpenPane;
use manifold_core::sound::Sound;
use manifold_pulse::display::{self, Notice, NoticeKind, RowStatus};
use manifold_pulse::inbox::{Inbox, InboxPane, build_inbox};
use manifold_pulse::queue;
use manifold_pulse::wait::{self, DEFAULT_STUCK_AFTER_MS, WaitState};
use manifold_pulse::{Channel, PulseInfo, Status, notify_channel};
use manifold_ui::motion::{self, Curve, Side};
use manifold_ui::{
    HoverLook, MarkShape, MenuFamily, MenuItem, Tip, hovering, hsla, mono_ms, open_dropdown,
    shadow, ui_font,
};

use super::Workspace;
use super::card::{header_group, header_part};
use super::parts::Part;
use crate::icons;
use crate::pulse::PulseSettings;
use crate::window_chrome::TITLE_BAR_HEIGHT;

/// How often the waits are checked for the ten-minute reminder (Electron's sweep).
const SWEEP: Duration = Duration::from_secs(30);
/// How often a pane that has heard from no agent looks for its agent's start report.
const START_POLL: Duration = Duration::from_secs(1);
/// One swell of a blinking frame and one ping of the Activity button's ring, once the inbox dot's
/// (Electron's `pane-needs-you`, 1.4 s ease-in-out, and `inbox-ping`, 1.8 s ease-out), at the set
/// speed.
const SWELL_MS: u64 = 1400;
const PING_MS: u64 = 1800;
/// How many steps the swell and the ring each move in. The blink looks at every display frame,
/// but draws the window (all of it) only when one of them moved on a step, for as long as a pane
/// waits, which can be hours: at 20, a swell is 40 frames (29 a second) whatever the display's
/// rate, and even where it is steepest a 60 Hz frame moves it less than a step. The ring is a few
/// pixels across.
const SWELL_STEPS: f32 = 20.0;
const RING_STEPS: f32 = 12.0;
/// A notice card's way in (`.notify-card`'s transition).
pub(super) const NOTICE_IN_MS: u64 = 180;
/// The Activity button's bell (#687): a swing when a pane comes to need the user.
const BELL_MS: u64 = 900;
/// How many of what the agents did last Activity's list shows (#687).
const RECENT: usize = 5;
/// The notices' room from the window's sides and bottom (`.notify-host`), and from the title
/// bar above them (#688), as the agents' questions there have.
const NOTICE_EDGE: f32 = 18.0;
const NOTICE_UNDER_BAR: f32 = 8.0;
/// A notice card's widest (`.notify-card`).
const NOTICE_MAX_W: f32 = 320.0;
/// How readily the status's state gives way: after the hints, before the branch tag.
const STATUS_GIVES_WAY: f32 = 1e12;
/// The status's detail and telemetry, cut with an ellipsis beyond this. Below it they take only
/// the room the header has left (#803).
// shortcut: Electron caps it at 40 % of the header (`40cqw`); a fixed width until gpui has
// container units.
const STATUS_REST_MAX: f32 = 240.0;
/// What the status's detail keeps while the header can take room from the folder, the buttons or
/// the agent's box ("· Dele…", whole on hover): so it is cut, not left out, while they go (#803).
pub(super) const STATUS_REST_MIN: f32 = 64.0;
/// How readily the status's detail gives way below [`STATUS_REST_MIN`]: after the agent's box,
/// before the hints and the state, so that the state outlasts it. Far enough from both that
/// neither takes a fraction of a pixel of its shrink (which would wrap their part away).
const REST_GIVES_WAY: f32 = 1e21;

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
    /// Its state, and when it began (`mono_ms`, below 0 before the app's start): its rows say how
    /// long it has held (#753). A new word for the same state (another tool) keeps the time.
    pub(super) since: Option<(RowStatus, i64)>,
    /// Done, and looked at since ([`Workspace::pulse_seen`]): its frame no longer blinks.
    seen: bool,
    /// The state the activity log said of it last ([`super::activity_log`]).
    pub(super) logged: Option<&'static str>,
    /// Where its agent's session started ([`super::agent_folder`]).
    pub(super) session_folder: manifold_pulse::SessionFolder,
    /// The folders its agent moved to that the user was asked about: never twice.
    pub(super) asked_folders: std::collections::HashSet<String>,
    /// Such a question is open.
    pub(super) asking: bool,
    /// The status it took last: the same again changes only its own card, if that (#863).
    last: Option<PulseInfo>,
}

/// `settings.pulse` as the app runs with it.
fn settings(cx: &App) -> PulseSettings {
    cx.try_global::<PulseSettings>().cloned().unwrap_or_default()
}

/// How far a blinking frame has swollen `ms` into its `cycle`, 0 to 1: up over the first half,
/// down over the second, each eased in and out (Electron's keyframes at 0, 50 and 100 %).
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

/// The shape of a state's mark (#752), the same in the sidebar, the pane header and Activity, so
/// the states read apart without their colours. A pane no agent reported in is at rest.
pub(super) fn mark_shape(status: Option<RowStatus>) -> MarkShape {
    match status {
        Some(RowStatus::Approval | RowStatus::Pulse(Status::Waiting)) => MarkShape::Target,
        Some(RowStatus::Pulse(Status::Working)) => MarkShape::Arc,
        Some(RowStatus::Pulse(Status::Done)) => MarkShape::Dot,
        Some(RowStatus::Pulse(Status::Exited)) => MarkShape::Square,
        Some(RowStatus::Pulse(Status::Idle)) | None => MarkShape::Ring,
    }
}

/// The swell's cycle and the ping's at the set speed, in ms.
fn cycles(cx: &App) -> (u64, u64) {
    (motion::ms(cx, SWELL_MS).max(1), motion::ms(cx, PING_MS).max(1))
}

/// Where the blink's look is, in steps: the frame's swell, and the Activity button's ring while it
/// is out and something pings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Step {
    swell: u8,
    ring: Option<u8>,
}

impl Step {
    fn at(ms: u64, (swell_ms, ping_ms): (u64, u64), pings: bool) -> Step {
        let ring = ring(ms, ping_ms).filter(|_| pings).map(|g| (g * RING_STEPS).round() as u8);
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
    fn start(now: u64, cycles: (u64, u64), pings: bool) -> Blink {
        Blink { since: now, drawn: Step::at(0, cycles, pings) }
    }

    /// A display frame at `now`: whether the look moved on a step, and so is drawn again.
    fn frame(&mut self, now: u64, cycles: (u64, u64), pings: bool) -> bool {
        let step = Step::at(now.saturating_sub(self.since), cycles, pings);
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
        let line = format!("{}{payload}", manifold_pulse::PULSE_PREFIX);
        let Some(info) = manifold_pulse::parse_pulse_osc(&line) else {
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

    /// Looks every [`START_POLL`] for the start reports of the panes no agent has spoken in yet
    /// (`agent-start-watch.ts` watches the folder; here a poll of those panes does), while Pulse
    /// is on: a fresh agent then shows Ready before its first prompt.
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
        self.log_status(id, info, cx);
        self.follow_agent(id, info, window, cx);
        if info.agent == manifold_pulse::Agent::Codex {
            self.offer_codex_tools(id, cx);
        }
        let info = Some(info);
        let watched = self.is_watched(id);
        let Some(pane) = self.panes.get_mut(&id) else { return };
        let drawn = |p: &PanePulse| (p.wait, p.since, p.seen);
        let before = drawn(&pane.pulse);
        let again = pane.pulse.last.as_ref() == info;
        pane.pulse.last = info.cloned();
        let kind = wait::wait_kind_of(info);
        let state = info.map(RowStatus::of);
        if pane.pulse.since.map(|(s, _)| s) != state {
            // A pane's first state may be a kept terminal's (#1185); a later one begins now.
            let first = state.filter(|_| pane.pulse.since.is_none());
            let held = first.map_or(0, |s| pane.view.read(cx).held(s)) as i64;
            let began = mono_ms() as i64 - held;
            pane.pulse.since = state.map(|s| (s, began));
            pane.pulse.wait = wait::next_wait(None, kind, began);
            // Kept from before the app's start: its notice now is the word for it, no reminder
            // right behind that one.
            if held >= DEFAULT_STUCK_AFTER_MS {
                pane.pulse.wait = pane.pulse.wait.map(wait::mark_escalated);
            }
        }
        // Any other state ends a Done that was seen: the next Done blinks again. Done once more
        // (a repeated report) leaves it seen.
        pane.pulse.seen &= info.is_some_and(|i| i.status == Status::Done);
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

    /// Draws the rows' times again once a minute while a pane has a state (#753).
    fn tick_ages(&mut self, cx: &mut Context<Self>) {
        let minute = mono_ms() / 60_000;
        // Only an agent's row shows an age (an ended shell's does not, a program's error does).
        let aging = self
            .panes
            .values()
            .any(|p| p.pulse.since.is_some() && display::is_agent(p.view.read(cx).pulse()));
        if minute != self.age_minute && aging {
            self.age_minute = minute;
            cx.notify();
        }
    }

    /// How long pane `id`'s state has held at `now` (`mono_ms`), as its rows say it (#753).
    pub(super) fn state_age(&self, id: PaneId, now: u64) -> Option<String> {
        self.state_held(id, now).map(display::age)
    }

    /// The same in ms.
    pub(super) fn state_held(&self, id: PaneId, now: u64) -> Option<u64> {
        let (_, since) = self.panes.get(&id)?.pulse.since?;
        Some((now as i64).saturating_sub(since).max(0) as u64)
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

    /// The open pane with leaf id `leaf`: a shell's, or an agent pane (it has no shell, and its
    /// agent's calls are in the activity log too).
    pub(super) fn open_pane_of(&self, leaf: &str) -> Option<PaneId> {
        layout::pane_of(leaf).filter(|id| self.panes.contains_key(id) || self.agents.has(*id))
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
    /// the look moved on a step ([`SWELL_STEPS`]). While nothing may move (`manifold_ui::motion`)
    /// it does not run: the frame stays tinted and the Activity button does not ping, as Electron's
    /// reduced motion has it.
    pub(super) fn keep_blinking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A minimized main window takes the frames up again when it comes back; a window of
        // its own could close with the blink still waiting for its next frame.
        let elsewhere = window.window_handle() != self.main_window;
        if self.blink.is_some() || elsewhere || !motion::moving(cx) {
            return;
        }
        let Some(pings) = self.blinking(cx) else { return };
        self.blink = Some(Blink::start(mono_ms(), cycles(cx), pings));
        cx.notify();
        cx.on_next_frame(window, Self::blink_frame);
    }

    /// A frame of the main window while the blink runs: drawn again if the look moved on a step,
    /// the blink's end once nothing blinks or nothing may move.
    fn blink_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut blink) = self.blink else { return };
        let Some(pings) = self.blinking(cx).filter(|_| motion::moving(cx)) else {
            self.blink = None;
            cx.notify();
            return;
        };
        let moved = blink.frame(mono_ms(), cycles(cx), pings);
        self.blink = Some(blink);
        if moved {
            // Only what the step moves is drawn again: the blinking frames, and the Activity button
            // in the title bar while it pings. A notify of the workspace would draw every card.
            for &id in self.panes.keys() {
                if self.blink_color_of(id, cx).is_some() {
                    self.notify_part(Part::Card(id), cx);
                }
            }
            if pings {
                self.notify_part(Part::TitleBar, cx);
            }
        }
        cx.on_next_frame(window, Self::blink_frame);
    }

    /// Whether a frame blinks (something waits, or is done and not seen yet), and if so whether
    /// the Activity button pings too: something is blocked on the user.
    fn blinking(&self, cx: &App) -> Option<bool> {
        let (mut blinks, mut pings) = (false, false);
        for pane in self.panes.values() {
            let info = pane.view.read(cx).pulse();
            blinks |= display::blink_color(info).is_some() && !pane.pulse.seen;
            pings |= wait::wait_kind_of(info).is_some();
        }
        blinks.then_some(pings)
    }

    /// The colour pane `id`'s frame blinks in, if it does: blocked on the user, or done and not
    /// seen yet.
    pub(super) fn blink_color_of(&self, id: PaneId, cx: &App) -> Option<Rgba> {
        let pane = self.panes.get(&id).filter(|p| !p.pulse.seen)?;
        display::blink_color(pane.view.read(cx).pulse()).map(|c| crate::theme::state(c, cx))
    }

    /// Pane `id` was looked at: a click or a key into it, or it became the active pane while the
    /// window is active. Done, its frame stops blinking until its next state. On purpose unlike
    /// Electron, whose Done frame blinks until the agent works again (Electron #652): a finished
    /// agent the user has seen no longer redraws the window for hours. Blocked on the user, it
    /// blinks on until answered, as there.
    pub(super) fn pulse_seen(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some(pane) = self.panes.get_mut(&id) else { return };
        let done = pane.view.read(cx).pulse().is_some_and(|i| i.status == Status::Done);
        if done && !pane.pulse.seen {
            pane.pulse.seen = true;
            cx.notify();
        }
    }

    /// Pane `id` is done and was looked at since ([`Self::pulse_seen`]): the office takes the ✓
    /// off its figure (#756).
    pub(super) fn done_seen(&self, id: PaneId) -> bool {
        self.panes.get(&id).is_some_and(|p| p.pulse.seen)
    }

    /// How far a blinking frame is swollen, 0 to 1, while the blink runs.
    pub(super) fn blink_swell(&self) -> Option<f32> {
        self.blink.map(|b| b.swell())
    }

    /// The status at the header's right (`.pane-status`): its state in a box that gives way after
    /// the hints, then what it is doing, which takes the room left over and so is cut before
    /// anything else gives way, down to its start ([`STATUS_REST_MIN`]), which gives way after the
    /// agent's box, before the state (#803); both in the Pulse colour while it wants the user;
    /// then its dot, which never goes.
    pub(super) fn render_status(
        &self,
        pane: PaneId,
        info: Option<&PulseInfo>,
        frame: &FrameMetrics,
        t: &ChromeTheme,
        cx: &App,
    ) -> Vec<AnyElement> {
        let Some(info) = info else { return Vec::new() };
        let colour = t.state(info.color());
        let status = RowStatus::of(info);
        let telemetry = cx.try_global::<PulseSettings>().is_some_and(PulseSettings::telemetry);
        let parts = display::status_parts(info, telemetry);
        // What an agent does names its files and commands: only its state in screenshot mode.
        let rest =
            if super::screenshot::on(cx) { String::new() } else { parts[1..].join(" \u{b7} ") };
        let words = if display::loud(info) { colour.readable_on(t.bg) } else { t.text_dim };
        // Waiting on the user: the badge the sidebar and Activity show too (#752).
        let label = match status.badge() {
            // Inside the header's line, which the Compact frame keeps 12 px tall.
            Some((badge, c)) => header_part(frame).child(
                manifold_ui::badge(t.state(c), t.bg)
                    .debug_selector(move || format!("pane-status-badge-{pane}"))
                    .h(px((frame.status_font + 5.0).min(frame.header_h - 12.0)))
                    .text_size(px(frame.status_font))
                    .child(badge),
            ),
            None => header_part(frame).child(parts[0].clone()),
        };
        let text = header_group(STATUS_GIVES_WAY, frame)
            .text_size(px(frame.status_font))
            .text_color(hsla(words))
            .child(label);
        let mut out = vec![text.into_any_element()];
        if !rest.is_empty() {
            // An en space for the gap: the text is all there is of it, so a cut takes the gap too.
            let line = format!("\u{2002}\u{b7} {rest}");
            let shown = div()
                .debug_selector(move || format!("pane-status-rest-{pane}"))
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(frame.status_font))
                .text_color(hsla(words))
                .child(manifold_ui::cut_text(("pane-status-rest", pane), line.clone()).flex_1());
            let size = px(frame.status_font);
            let rest = manifold_ui::leftover(line, size, px(STATUS_REST_MAX), shown)
                .floor(px(STATUS_REST_MIN), REST_GIVES_WAY);
            out.push(rest.into_any_element());
        }
        let mark = manifold_ui::mark(mark_shape(Some(status)), colour, t.bg, frame.status_dot);
        out.push(div().flex_none().ml(px(6.0)).child(mark).into_any_element());
        out
    }

    /// Every shell pane for the Ctrl+K picker, tab by tab (#276), named as the sidebar names it
    /// (screenshot mode, #944). A browser pane has no shell and no Pulse, and
    /// [`show_pane_of`](Self::show_pane_of) goes to none.
    pub(super) fn open_panes(&self, cx: &App) -> Vec<OpenPane> {
        let mut open = Vec::new();
        for index in 0..self.tabs.count() {
            for id in self.panes_in_tab(index) {
                let Some(pane) = self.panes.get(&id) else { continue };
                let pulse = pane.view.read(cx).pulse();
                let name = self.shown_pane_label(id, cx);
                open.push(OpenPane {
                    id,
                    name: if name.is_empty() { "Terminal".into() } else { name.to_string() },
                    tab: self.shown_tab_title(index, cx).to_string(),
                    // A private workspace's folder shows nowhere in screenshot mode.
                    folder: self
                        .shown_place(id, cx)
                        .filter(|_| !self.tab_left_out(index, cx))
                        .unwrap_or_default(),
                    status: display::status_word(pulse).unwrap_or_default(),
                    needs_you: wait::wait_kind_of(pulse).and(display::blink_color(pulse)),
                });
            }
        }
        open
    }

    /// The inbox behind Activity (#687), if a pane works, waits or is done.
    fn inbox(&self, cx: &App) -> Option<Inbox> {
        self.with_inbox_panes(cx, build_inbox)
    }

    /// Every pane, tab by tab, as the inbox and the Activity panel read them.
    pub(super) fn with_inbox_panes<R>(&self, cx: &App, read: impl FnOnce(&[InboxPane]) -> R) -> R {
        // Named as the sidebar names them: screenshot mode (#762), a pane's name (#976).
        let masked = super::screenshot::on(cx);
        let titles: Vec<SharedString> =
            (0..self.tabs.count()).map(|i| self.shown_tab_title(i, cx)).collect();
        let mut leaves = Vec::new();
        for index in 0..self.tabs.count() {
            for id in self.panes_in_tab(index) {
                let name = self
                    .tabs
                    .name_of(id)
                    .or_else(|| {
                        self.detached_leaf(id)?.get("name").and_then(serde_json::Value::as_str)
                    })
                    .map(
                        |n| if masked { super::screenshot::pane_name(n, id) } else { n.to_owned() },
                    );
                // Borrowed: the title bar asks on every frame.
                let pulse = self.panes.get(&id).and_then(|p| p.view.read(cx).pulse());
                leaves.push((layout::leaf_id(id), name, index, pulse));
            }
        }
        let panes: Vec<InboxPane> = leaves
            .iter()
            .map(|(leaf, name, index, pulse)| InboxPane {
                leaf_id: leaf,
                pane_name: name.as_deref(),
                tab_title: titles.get(*index).map_or(self.tabs.title(*index), |t| &**t),
                pulse: *pulse,
            })
            .collect();
        read(&panes)
    }

    /// The title bar's Activity (#624), which took the inbox pill in (#687). While a pane works,
    /// waits or is done: the count in the worst state's colour. A pane that comes to need the
    /// user swings it once like a bell; while one does, it glows, breathing with the blink and
    /// its ring pinging (still, with motion off). A click opens the compact list under it.
    /// `own`: its click is today's list under it; else the header item's `open` (#940).
    pub(super) fn activity_button(
        &self,
        own: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = "tool-activity";
        let inbox = self.inbox(cx);
        let needs = inbox.as_ref().filter(|i| i.urgent).map(|i| t.state(i.color));
        let tip = manifold_pulse::inbox::tip(inbox.as_ref(), self.longest_wait(mono_ms()));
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
                    .rounded(manifold_ui::rpx(7.0 + out))
                    .border_1()
                    .border_color(hsla(c.with_alpha(0.6 * (1.0 - grown))))
            });
            div()
                .debug_selector(|| "activity-glow".into())
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .rounded(manifold_ui::rpx(7.0))
                .bg(hsla(c.with_alpha(0.12 + 0.16 * swell)))
                .children(ping)
        });
        let badge = inbox.as_ref().map(|inbox| {
            let c = t.state(inbox.color);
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
            .child(manifold_ui::menu_anchor(manifold_ui::Align::Right))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(28.0))
            .rounded(manifold_ui::rpx(7.0))
            .cursor_pointer()
            .on_click(cx.listener(move |ws, event: &ClickEvent, window, cx| {
                if own {
                    return ws.open_activity_list(event.position(), window, cx);
                }
                let block = manifold_core::window_layout::Block::Activity.id();
                ws.show_block_action(&super::ShowBlock { block }, window, cx);
            }))
            .children(glow)
            .child(glyph)
            .children(badge);
        let button = hovering(id, button, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover));
        Tip::new("tool-activity-tip", tip, button).flex_none().into_any_element()
    }

    /// Activity's compact list under its button (#687): the panes that want the user, most
    /// urgent first, under Needs you, Done and Working (#583), a working one with what its pane
    /// header says it does, then what the agents did last, and More… for the whole of it (#624).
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
        let agents = self.activity_agents(cx);
        let now = mono_ms();
        let doing = |leaf: &str| agents.iter().find(|a| a.leaf_id == leaf).map(|a| a.state.clone());
        let mut items = Vec::new();
        let mut group = "";
        for row in self.inbox(cx).map(|inbox| inbox.rows).unwrap_or_default() {
            if row.group != group {
                group = row.group;
                items.push(MenuItem::Caption(group.into()));
            }
            let leaf = row.leaf_id.clone();
            let shape = mark_shape(Some(row.status));
            let item =
                MenuItem::item(row.label, go(leaf)).mark(shape, crate::theme::state(row.color, cx));
            // What it does now while no state says more, and how long its state has held (#753).
            let busy = doing(&row.leaf_id).filter(|_| row.state.is_none());
            let age = layout::pane_of(&row.leaf_id).and_then(|id| self.state_age(id, now));
            // The age first: the menu cuts a row's meta at its end.
            let meta: Vec<String> = age.into_iter().chain(busy).collect();
            let item = if meta.is_empty() { item } else { item.meta(meta.join(" \u{b7} ")) };
            items.push(match row.state {
                Some(state) => match row.status.badge() {
                    Some((_, c)) => item.right(state).badge(crate::theme::state(c, cx)),
                    None => item.right(state),
                },
                None => item,
            });
        }
        let recent = self.shown_log(RECENT, cx);
        let any_recent = !recent.is_empty();
        if any_recent {
            items.push(MenuItem::Caption("Recent".into()));
        }
        let today = chrono::Local::now().date_naive();
        let t = *manifold_ui::chrome(cx);
        for entry in recent {
            let when = super::activity_log::clock(entry.at, today);
            // A tool call has no state's colour: the accent, as the panel has it.
            let dot = entry.color.map_or(t.accent, |c| t.state(c));
            let item = MenuItem::item(entry.text, go(entry.leaf_id)).meta(entry.label);
            items.push(item.right(when).dot(dot));
        }
        if items.is_empty() {
            items.push(MenuItem::Note("No agent activity yet".into()));
        }
        items.push(MenuItem::Separator);
        let more = this.clone();
        items.push(MenuItem::item("More\u{2026}", move |window, cx| {
            let _ = more.update(cx, |ws, cx| ws.open_activity(&super::OpenActivity, window, cx));
        }));
        if any_recent {
            // As the panel's Clear (#702): the log only, the agents' rows stay.
            items.push(MenuItem::item("Clear recent", move |_, cx| {
                let _ = this.update(cx, |ws, cx| {
                    ws.activity_log.clear();
                    cx.notify();
                });
            }));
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

    /// The in-app cards (`.notify-host`) where Settings puts them (#688, top right unless set):
    /// the newest three, nearest the window's edge, and a `+N` line for the rest past them. A
    /// click goes to the pane and takes the card away; the app's own messages carry a ×, a
    /// failure the warning dot, and a click only closes them. Hovering an agent's card points at
    /// its pane ([`Self::pointed_pane`]).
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
        // `.notify-more`: a small card of its own around the count.
        let more = (waiting > 0).then(|| {
            div()
                .px(px(10.0))
                .py(px(3.0))
                .bg(hsla(t.bg_elev))
                .border_1()
                .border_color(hsla(t.border_active))
                .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
                .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
                .text_color(hsla(t.text_dim))
                .debug_selector(|| "notices-more".into())
                .child(format!("+{waiting}"))
        });
        // `.notify-card`: as wide as its text from 200 to 320 px, which wraps beyond that.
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
            // Each card rises in once (`.notify-card.show`); a repeat is a new card.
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
                .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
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
        Some(self.notices_place(place, window, cx).child(stack))
    }

    /// Where the notices lie in the window, for `place`: Manifold's own cards and a layout's
    /// notification mod (#1057). It takes no mouse of its own: beside the cards the panes keep
    /// their clicks.
    pub(super) fn notices_place(&self, place: NoticePlace, window: &Window, cx: &App) -> Div {
        // Beside the open Customise drawer, not under it (#1182).
        let drawer = self.drawer_room();
        let place_at = div().absolute().flex().map(|d| match place.across() {
            Across::Left => d.left(px(NOTICE_EDGE)),
            Across::Center => d.left_0().right_0().pr(px(drawer)).justify_center(),
            Across::Right => d.right(px(NOTICE_EDGE + drawer)),
        });
        if place.top() {
            let width = f32::from(window.viewport_size().width) - drawer;
            place_at.top(px(self.notices_top(place, width, cx)))
        } else {
            place_at.bottom(px(NOTICE_EDGE))
        }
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
        return manifold_ui::toast_refused(window, cx, body);
    };
    cx.defer(move |cx| {
        let _ = main.update(cx, |ws, _, cx| ws.notice(&title, body, cx));
    });
}

/// The start reports of `panes` (each spawned as `pane-<id>`): when written, and the state.
fn read_reports(root: &Path, panes: Vec<PaneId>) -> Vec<(PaneId, u64, String)> {
    let report = |id: PaneId| {
        let (at, state) = queue::read_session_start(root, &layout::leaf_id(id))?;
        Some((id, manifold_core::clock::epoch_ms(at), state))
    };
    panes.into_iter().filter_map(report).collect()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::pane::Shell;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use manifold_core::layout::Tabs;
    use manifold_core::palette::ThemeId;
    use manifold_core::shell::PaneLaunch;
    use manifold_ui::motion::{Mode, Motion};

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
        let mut blink = Blink::start(5_000, CYCLES, false);
        let mut drawn = vec![blink.drawn.swell];
        for now in frames(5_000, 3 * SWELL_MS) {
            if blink.frame(now, CYCLES, false) {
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
    fn the_ring_follows_the_same_blink_only_while_something_pings() {
        let mut quiet = Blink::start(0, CYCLES, false);
        let mut pinging = Blink::start(0, CYCLES, true);
        let mut rings = vec![pinging.drawn.ring];
        for now in frames(0, PING_MS) {
            quiet.frame(now, CYCLES, false);
            pinging.frame(now, CYCLES, true);
            if rings.last() != Some(&pinging.drawn.ring) {
                rings.push(pinging.drawn.ring);
            }
            assert_eq!(quiet.ring(), None);
            assert_eq!(quiet.drawn.swell, pinging.drawn.swell);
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
        let file = manifold_config::store::ConfigFile::detached(
            manifold_config::repair::Platform::current(),
        );
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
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
                        manifold_core::theme_file::Palette::builtin(ThemeId::default()),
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
        let info = PulseInfo { status, label: "x".into(), ..PulseInfo::default() };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&id].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(info, cx));
        });
        cx.run_until_parked();
    }

    /// #534: in the narrowest sidebar a pane that needs approval keeps 40 px of its name; its
    /// word is cut instead, and the row ends inside the sidebar.
    #[gpui::test]
    fn a_long_status_word_leaves_the_pane_row_its_name(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        let info =
            PulseInfo { status: Status::Waiting, needs_approval: true, ..PulseInfo::default() };
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.sidebar.width = manifold_core::sidebar::SIDEBAR_MIN_WIDTH);
            let pane = view.read(cx).panes[&2].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(info, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let row = cx.debug_bounds("pane-row-2").expect("the pane's row is drawn");
        let tail = cx.debug_bounds("pane-row-tail-2").expect("its word and dot are drawn");
        // Before the name: the 6 px pad, the 14 px icon and a 6 px gap; after it another gap.
        let name = tail.left() - row.left() - px(32.0);
        assert!(name >= px(39.5), "the name got {name:?}: {row:?} {tail:?}");
        assert!(tail.right() <= row.right(), "{row:?} {tail:?}");
    }

    /// #838: a pane row's time shows whole or not at all. Where it has no room beside the
    /// name's first 40 px and its badge or mark, it is out of sight, never a sliver; with room it
    /// shows whole, as before, 6 px from its mark or word. A torn-off pane's window icon stays at
    /// every width.
    #[gpui::test]
    fn a_rows_time_shows_whole_or_not_at_all(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        // Pane 1 is idle: a time and only its mark. Pane 2 needs approval: its badge.
        set_status(&view, 1, Status::Idle, cx);
        let info =
            PulseInfo { status: Status::Waiting, needs_approval: true, ..PulseInfo::default() };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&2].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(info, cx));
        });
        // gpui's selectors are 'static; a few leaked bytes per call.
        let bounds = |part: &str, id: PaneId, cx: &mut VisualTestContext| {
            cx.debug_bounds(format!("pane-row-{part}{id}").leak())
        };
        let at = |width: f32, cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.width = width));
            draw(cx);
        };
        let sweep = |cx: &mut VisualTestContext| {
            at(400.0, cx);
            let whole: Vec<_> = [1, 2].map(|id| bounds("age-", id, cx).expect("no time")).into();
            let (mut gone, mut shown) = ([false; 2], [false; 2]);
            for width in manifold_core::sidebar::SIDEBAR_MIN_WIDTH as u32..=320 {
                at(width as f32, cx);
                for (n, id) in [1, 2].into_iter().enumerate() {
                    let row = bounds("", id, cx).expect("the pane's row is drawn");
                    let age = bounds("age-", id, cx).expect("an agent's row has its time");
                    if let Some(own) = bounds("window-", id, cx) {
                        assert!(own.bottom() <= row.bottom(), "{id}: no window icon at {width} px");
                    }
                    if age.top() >= row.bottom() {
                        gone[n] = true;
                        continue;
                    }
                    shown[n] = true;
                    let say = format!("pane {id} at {width} px: {row:?} {age:?}");
                    assert_eq!(age.size.width, whole[n].size.width, "a sliver, {say}");
                    assert!(age.bottom() <= row.bottom(), "cut, {say}");
                    let tail = bounds("tail-", id, cx).expect("its tail is drawn");
                    let apart = f32::from(tail.left() - age.right());
                    assert!((apart - 6.0).abs() < 0.6, "{apart} px from its mark or word, {say}");
                }
            }
            // An idle row's mark leaves its time room at every width; the badge does not.
            assert_eq!((gone, shown), ([false, true], [true; 2]), "where each time went");
        };
        sweep(cx);
        super::super::tearoff::tests::tear_off(&view, 2, cx);
        draw(cx);
        assert!(bounds("window-", 2, cx).is_some(), "no window icon in its row");
        sweep(cx);
    }

    /// #838: a torn-off pane's row with no room for its time still says how long, in its name's
    /// tooltip.
    #[gpui::test]
    fn a_torn_off_rows_name_says_its_time(cx: &mut TestAppContext) {
        use gpui::{Modifiers, point, px};
        let (view, cx) = setup(cx, 2);
        let info =
            PulseInfo { status: Status::Waiting, needs_approval: true, ..PulseInfo::default() };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&2].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(info, cx));
        });
        super::super::tearoff::tests::tear_off(&view, 2, cx);
        let narrowest = manifold_core::sidebar::SIDEBAR_MIN_WIDTH;
        cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.width = narrowest));
        draw(cx);
        let row = cx.debug_bounds("pane-row-2").expect("its row");
        let age = cx.debug_bounds("pane-row-age-2").expect("its time");
        assert!(age.top() >= row.bottom(), "its time has room in the narrowest sidebar");
        let lead = cx.debug_bounds("pane-row-lead-2").expect("its name");
        let on_name = point(lead.left() + px(10.0), lead.center().y);
        cx.simulate_mouse_move(on_name, None, Modifiers::none());
        cx.run_until_parked();
        // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
        let delay =
            std::time::Duration::from_millis(manifold_core::timers::TooltipClock::DELAY_MS + 20);
        std::thread::sleep(delay);
        cx.executor().advance_clock(delay);
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        let age = cx.update(|_, cx| view.read(cx).state_age(2, manifold_ui::mono_ms()));
        let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
        let tip = cx.update(|_, cx| overlay.read(cx).tip_text().cloned()).expect("no tooltip");
        assert!(tip.ends_with(&format!(" · {}", age.expect("a time"))), "it says {tip}");
    }

    /// #513: a browser pane's feed stops when the last agent in its tab finishes, plays on when
    /// one works again or on a click, and a tab no agent worked in never stops it.
    #[gpui::test]
    fn a_feed_stops_when_the_tabs_last_agent_finishes(cx: &mut TestAppContext) {
        // Where this run can show no page, no browser pane opens.
        if !manifold_core::flags::Flags::this_build().browser_pane {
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

    /// #688: the notices show at the top right unless Settings says otherwise, then where it
    /// says; Off is Electron's switch off, which raises no agent's notice.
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
        // Off: the switch Electron reads is off, so no channel takes an agent's notice.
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
        // Row 0 is Needs you, row 1 the waiting pane; then Recent, and what it did last.
        let row = cx.debug_bounds("menu-row-1").expect("the pane's row is drawn");
        assert!(row.top() > button.bottom(), "not under the button: {row:?} {button:?}");
        // Its time: More… has none, and would be row 3 with no Recent.
        assert!(cx.debug_bounds("menu-right-3").is_some(), "no latest activity under Recent");
        click_on("menu-row-1", cx);
        assert!(!menu_open(&view, cx), "the list stayed open");
        cx.update(|_, cx| assert_eq!(view.read(cx).active, 2, "the pane is not shown"));
    }

    /// #752: an agent that waits on the user shows the same badge in its sidebar row, its pane
    /// header, Activity's list and Activity's panel.
    #[gpui::test]
    fn a_waiting_agent_shows_one_badge_in_its_row_header_and_activity(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        set_status(&view, 2, Status::Waiting, cx);
        draw(cx);
        assert!(cx.debug_bounds("pane-row-badge-2").is_some(), "no badge in its sidebar row");
        assert!(cx.debug_bounds("pane-status-badge-2").is_some(), "no badge in its header");
        assert!(cx.debug_bounds("pane-row-badge-1").is_none(), "a badge for a quiet pane");
        click_on("tool-activity", cx);
        // Row 0 is Needs you, row 1 the waiting pane.
        assert!(cx.debug_bounds("menu-badge-1").is_some(), "no badge in Activity's list");
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_activity(&super::super::OpenActivity, window, cx))
        });
        draw(cx);
        assert!(cx.debug_bounds("activity-agent-badge-pane-2").is_some(), "none in the panel");
        // Working: no badge anywhere.
        set_status(&view, 2, Status::Working, cx);
        draw(cx);
        assert!(cx.debug_bounds("pane-row-badge-2").is_none(), "a working pane's row");
        assert!(cx.debug_bounds("pane-status-badge-2").is_none(), "a working pane's header");
    }

    /// #753: an agent's sidebar row says how long its state has held; another word for the same
    /// state (another tool) keeps the time, another state starts it again.
    #[gpui::test]
    fn a_row_says_how_long_its_state_has_held(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        set_status(&view, 2, Status::Waiting, cx);
        // Room for the time beside the "Needs input" badge (#838: else it goes whole).
        cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.width = 400.0));
        draw(cx);
        let row = cx.debug_bounds("pane-row-2").expect("its row");
        let shown = cx.debug_bounds("pane-row-age-2").expect("no time in its row");
        assert!(shown.top() < row.bottom(), "its time is on the row's hidden line");
        assert!(cx.debug_bounds("pane-row-age-1").is_none(), "a time for a pane with no agent");
        let since = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).panes[&2].pulse.since).expect("a state's start")
        };
        let (state, at) = since(cx);
        assert_eq!(state, RowStatus::Pulse(Status::Waiting));
        let age = |now, cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).state_age(2, now)).expect("an age")
        };
        assert_eq!(age(at as u64 + 4 * 60_000, cx), "4m");
        // A start no clock reaches: kept, or replaced by now.
        let far = i64::MAX / 2;
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.panes.get_mut(&2).unwrap().pulse.since = Some((state, far)))
        });
        let again =
            PulseInfo { status: Status::Waiting, label: "y".into(), ..PulseInfo::default() };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&2].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(again, cx));
        });
        cx.run_until_parked();
        assert_eq!(since(cx), (state, far), "the same state started again");
        set_status(&view, 2, Status::Working, cx);
        let (state, at) = since(cx);
        assert_eq!(state, RowStatus::Pulse(Status::Working));
        assert!(at < far, "a new state kept the old start");
        assert_eq!(age(at as u64, cx), "<1m");
    }

    /// Acceptance (#1185): an agent that waited before the quit goes on from there once the app
    /// attached to its kept terminal, with no reminder right behind its notice; its next state
    /// begins now.
    #[gpui::test]
    fn a_kept_terminals_wait_goes_on_from_where_it_was(cx: &mut TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.executor().allow_parking();
        cx.update(|_, cx| cx.set_global(PulseSettings(serde_json::json!({"enabled": true}))));
        let asks = "\x1b]777;manifold;{\"k\":\"input\",\"label\":\"Needs input\"}\x1b\\";
        let before = manifold_term::Before { cwd: None, since: Some(epoch_now_ms() - 12 * 60_000) };
        let (wake, woken) = async_channel::bounded(1);
        let theme = *manifold_core::palette::ThemeId::default().terminal();
        let terminal =
            manifold_term::Terminal::printed_on(before, asks.into(), theme, wake).unwrap();
        let shell = crate::pane::Shell::attached_for_test(terminal, woken);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let launch = manifold_core::shell::PaneLaunch::default();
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
        let tip = manifold_pulse::inbox::tip(inbox.as_ref(), longest);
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

    /// #752: working, needs you, done, idle and ended each have a mark of their own shape; a
    /// permission prompt is a wait like any other, and a pane no agent reported in is at rest.
    #[test]
    fn every_state_has_a_mark_of_its_own_shape() {
        use RowStatus::Pulse;
        let states = [Status::Working, Status::Waiting, Status::Done, Status::Idle, Status::Exited];
        let shapes: std::collections::HashSet<_> =
            states.iter().map(|&s| mark_shape(Some(Pulse(s)))).collect();
        assert_eq!(shapes.len(), states.len(), "{shapes:?}");
        assert_eq!(mark_shape(Some(RowStatus::Approval)), mark_shape(Some(Pulse(Status::Waiting))));
        assert_eq!(mark_shape(None), mark_shape(Some(Pulse(Status::Idle))));
    }

    /// #752: a badge's words read on its own fill, on every theme and every ground it sits on.
    #[test]
    fn a_badge_reads_on_every_theme() {
        use manifold_core::contrast::{contrast_ratio, relative_luminance};
        use manifold_core::palette::Rgb;
        let lum = |c: Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
        let badges = [RowStatus::Approval, RowStatus::Pulse(Status::Waiting)].map(|s| {
            let (_, colour) = s.badge().expect("a wait has a badge");
            Rgba::hex(colour)
        });
        for theme in ThemeId::ALL {
            let t = theme.chrome();
            for ground in [t.bg, t.bg_active, t.bg_elev] {
                for colour in badges {
                    let (fill, words) = manifold_ui::badge_colours(colour, ground);
                    let ratio = contrast_ratio(lum(words), lum(fill));
                    assert!(ratio >= 4.4, "{theme:?}: {ratio:.2} for {colour:?} on {ground:?}");
                }
            }
        }
    }

    /// #687: a Recent entry outlives its pane: a click on it says the pane is closed.
    #[gpui::test]
    fn a_recent_entry_of_a_closed_pane_says_so(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.activity_log.add(manifold_pulse::activity_log::Entry {
                    at: 0,
                    leaf_id: layout::leaf_id(99),
                    label: "Gone".into(),
                    text: "Done".into(),
                    color: None,
                })
            })
        });
        // Row 0 is Recent, row 1 the entry.
        click_on("tool-activity", cx);
        click_on("menu-row-1", cx);
        assert!(!menu_open(&view, cx), "the list stayed open");
        cx.update(|_, cx| assert!(view.read(cx).overlay.read(cx).toast_showing(), "no word"));
    }

    /// #702: with entries under Recent the list ends in "Clear recent": a click empties the log
    /// and closes the list, the agents' rows stay, and with nothing under Recent there is none.
    #[gpui::test]
    fn clear_recent_in_the_list_empties_the_log_and_keeps_the_agents(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        set_status(&view, 2, Status::Waiting, cx);
        let logged = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).activity_log.newest_first().len())
        };
        assert_eq!(logged(cx), 1, "the need is not logged");
        // Needs you, the pane, Recent, its entry, the line, More…, then Clear recent.
        click_on("tool-activity", cx);
        click_on("menu-row-6", cx);
        assert!(!menu_open(&view, cx), "the list stayed open");
        assert_eq!(logged(cx), 0, "the log is not empty");
        // The pane still needs the user: its row stays; Recent and Clear recent are gone.
        click_on("tool-activity", cx);
        assert!(cx.debug_bounds("menu-row-1").is_some(), "the pane's row went");
        assert!(cx.debug_bounds("menu-row-3").is_some(), "no More…");
        assert!(cx.debug_bounds("menu-row-4").is_none(), "a Clear with nothing to clear");
    }

    /// #687: the list ends in More…, which opens the side panel on Activity (#760); with no
    /// agent yet it says so. A click beside it closes it, Escape too, and the keys stay where they were.
    #[gpui::test]
    fn activity_lists_more_and_closes_on_a_click_beside_it(cx: &mut TestAppContext) {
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
        // No agent yet: its note, the line, More….
        click_on("tool-activity", cx);
        click_on("menu-row-2", cx);
        assert!(!menu_open(&view, cx));
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.overlay.read(cx).dialog_count(), 0, "a card");
            assert!(ws.side.shows(super::super::side_panel::SideTab::Activity), "no panel");
        });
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
                    a.state = manifold_account::AuthState::logged_out();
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
                    a.state = manifold_account::AuthState::logged_out();
                });
            });
            draw(cx);
        };
        let answered = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| manifold_ui::toast(window, cx, "Account deleted"));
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

    #[gpui::test]
    fn a_done_pane_blinks_at_the_frames_until_it_works_again(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        set_status(&view, 1, Status::Done, cx);
        let started = blink(&view, cx).unwrap();
        // Done blocks nothing: the Activity button does not ping.
        assert_eq!((started.swell(), started.ring()), (0.0, None));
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
            cx.set_app_identity("com.manifold.native", "Manifold");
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
            cx.update(|_, cx| crate::config::set_setting(cx, manifold_core::sound::KEY, on.into()));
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
    fn a_blink_step_draws_the_blinking_card_alone(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        set_status(&view, 1, Status::Done, cx);
        // The window's fades end first: a fade's frames notify the whole workspace.
        std::thread::sleep(Duration::from_millis(400));
        next_frame(cx);
        let before = [Part::Card(1), Part::Card(2), Part::TitleBar].map(|p| draws(&view, p, cx));
        std::thread::sleep(Duration::from_millis(400));
        next_frame(cx);
        let after = [Part::Card(1), Part::Card(2), Part::TitleBar].map(|p| draws(&view, p, cx));
        // Done does not ping, so the title bar stays as it was too.
        assert!(after[0] > before[0], "the blinking card: {before:?} → {after:?}");
        assert_eq!((after[1], after[2]), (before[1], before[2]), "the rest");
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
    fn a_done_pane_stops_blinking_once_typed_or_clicked_into(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 1);
        // The active pane when its agent finishes: it blinks, the pane looked at too
        // (Electron #652).
        set_status(&view, 1, Status::Done, cx);
        assert!(blinks(&view, 1, cx));
        // Made active once more (and given the keys): still not seen.
        activate(&view, 1, cx);
        assert!(blinks(&view, 1, cx));
        // A key into it: seen. No blink, no tint, and the blink ends at the next frame.
        cx.simulate_keystrokes("a");
        cx.run_until_parked();
        assert!(!blinks(&view, 1, cx));
        next_frame(cx);
        assert!(blink(&view, cx).is_none());
        // Working, then Done again: it blinks again, until a click into it.
        set_status(&view, 1, Status::Working, cx);
        set_status(&view, 1, Status::Done, cx);
        assert!(blinks(&view, 1, cx) && blink(&view, cx).is_some());
        click_header(&view, 1, cx);
        assert!(!blinks(&view, 1, cx));
        next_frame(cx);
        assert!(blink(&view, cx).is_none());
        // The same Done reported once more leaves it seen.
        set_status(&view, 1, Status::Done, cx);
        assert!(!blinks(&view, 1, cx) && blink(&view, cx).is_none());
    }

    #[gpui::test]
    fn a_done_pane_is_seen_when_made_active_in_an_active_window(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        set_status(&view, 2, Status::Done, cx);
        // Made the active pane while the window is in the background: not seen yet.
        activate(&view, 2, cx);
        assert!(blinks(&view, 2, cx));
        activate(&view, 1, cx);
        // In the window the user is in, it is.
        activate_window(cx);
        activate(&view, 2, cx);
        assert!(!blinks(&view, 2, cx));
        next_frame(cx);
        assert!(blink(&view, cx).is_none());
        // The active pane's agent finishing again: made active once more, it still blinks.
        set_status(&view, 2, Status::Working, cx);
        set_status(&view, 2, Status::Done, cx);
        activate(&view, 2, cx);
        assert!(blinks(&view, 2, cx));
        next_frame(cx);
        assert!(blink(&view, cx).is_some());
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
        assert!(blinks(&view, 2, cx));
        next_frame(cx);
        assert!(blink(&view, cx).is_some());
    }

    /// What Ctrl+K gets (#373): a blocked pane's colour, and none for a finished one, whose frame
    /// blinks too.
    #[gpui::test]
    fn only_a_blocked_pane_comes_with_a_colour_for_ctrl_k(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 3);
        set_status(&view, 1, Status::Waiting, cx);
        set_status(&view, 2, Status::Done, cx);
        let approval = PulseInfo {
            status: Status::Waiting,
            needs_approval: true,
            label: "x".into(),
            ..PulseInfo::default()
        };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&3].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(approval, cx));
            let colours: Vec<_> =
                view.read(cx).open_panes(cx).iter().map(|pane| pane.needs_you).collect();
            let want = [Some(Status::Waiting.color()), None, Some(manifold_pulse::APPROVAL_COLOR)];
            assert_eq!(colours, want);
        });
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
