//! A moving part of a mod's view (#1021): the app steps it on its own frame clock, the mod's
//! script never runs for it. Each part keeps its time ([`Clock`]) per window, so it stands still
//! while its tab is not shown, it is scrolled out of view or the window is not in front, and goes on
//! from there. While nothing may move (Settings' motion Off, or the OS asks for less) `frames` show
//! their first frame and any other part is at rest, as if it had no motion.
//!
//! gpui draws a window as a whole: a frame of a moving part builds the workspace's elements
//! again, while the panes and the other cached views are drawn as they were, and only the part's
//! own pixels change.

#[cfg(test)]
use std::cell::Cell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, SharedString, Task, Window, WindowId, px,
};
use manifold_mods::motion::{self, Clock, Motion, Property};
use manifold_mods::view::Node;

/// What a moving part looks like at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Moment {
    /// The frame `frames` shows.
    pub frame: usize,
    /// The loop's value now; none at rest.
    pub looped: Option<f32>,
    /// A spin's turn, in radians.
    pub turn: f32,
    /// How far the last change has come, 0 to 1 (1 without a transition).
    pub change: f32,
    /// A progress's value before that change.
    pub from_progress: Option<f32>,
}

/// How a part moves.
#[derive(Clone)]
pub(super) enum Kind {
    Frames {
        count: usize,
        ms: u32,
    },
    /// Motion on `part`, as the view had it.
    Moving {
        motion: Motion,
        part: Node,
    },
}

/// A frame drawn every this often while something moves smoothly; what `Clock::step` takes as
/// due then.
const SMOOTH_MS: f64 = 16.0;
/// The longest wait for a slow frame: under `motion::MAX_GAP_MS` less `LATE_MS`. A slow `frames`
/// so draws the window again every 750 ms while it shows: cheap, the panes are cached.
const WAKE_MS: f64 = 750.0;
/// A part not drawn this long is forgotten: shown again, it starts over.
const FORGET: Duration = Duration::from_secs(600);

/// What a part keeps between draws.
#[derive(Default)]
struct Kept {
    clock: Clock,
    /// How long after its last draw the next one was asked for.
    due_ms: f64,
    /// The timer for a next frame that is not due at once, and when it fires.
    wake: Option<(f64, Task<()>)>,
    /// It was last drawn scrolled out of view: it stands still.
    out_of_view: bool,
    /// The part as last drawn, and its last change: when, and the progress it came from.
    last: Option<Node>,
    changed: Option<(f64, Option<f32>)>,
    drawn: Option<Instant>,
    /// What it was last drawn at: its played time and moment.
    #[cfg(test)]
    shown: Option<(f64, Moment)>,
}

/// The next frame a part needs once it is drawn at `now_ms`, if it may move.
#[derive(Clone, Copy)]
pub(super) struct Ask {
    now_ms: f64,
    next: Option<f64>,
}

/// Every window's moving parts.
#[derive(Default)]
struct Parts {
    epoch: Option<Instant>,
    kept: HashMap<(WindowId, SharedString), Kept>,
}

#[cfg(test)]
thread_local! {
    /// How many wakes the parts asked for on this thread: a frame or a timer.
    static ASKED: Cell<usize> = const { Cell::new(0) };
    /// How many of the frames' timers fired.
    static WOKE: Cell<usize> = const { Cell::new(0) };
}

impl gpui::Global for Parts {}

/// A moving part: `build` draws it at a moment.
pub(super) struct MovingPart {
    key: SharedString,
    kind: Kind,
    build: Option<Box<dyn FnOnce(Moment) -> AnyElement>>,
}

pub(super) fn moving(
    key: impl Into<SharedString>,
    kind: Kind,
    build: impl FnOnce(Moment) -> AnyElement + 'static,
) -> MovingPart {
    MovingPart { key: key.into(), kind, build: Some(Box::new(build)) }
}

impl IntoElement for MovingPart {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

/// The progress `part` shows, if it is one.
fn progress_of(part: &Node) -> Option<f32> {
    match part {
        Node::Progress(p) => Some(*p),
        _ => None,
    }
}

impl MovingPart {
    fn kept_key(&self, window: &Window) -> (WindowId, SharedString) {
        (window.window_handle().window_id(), self.key.clone())
    }

    /// Steps the part's clock to now: the moment to draw, and the frame it needs after it.
    fn moment(&self, window: &Window, cx: &mut App) -> (Moment, Ask) {
        let now = cx.background_executor().now();
        let moves = manifold_ui::motion::moving(cx);
        let may_move = moves && window.is_window_active();
        let parts = cx.default_global::<Parts>();
        let epoch = *parts.epoch.get_or_insert(now);
        let now_ms = now.saturating_duration_since(epoch).as_secs_f64() * 1000.0;
        let key = self.kept_key(window);
        if !parts.kept.contains_key(&key) {
            let fresh =
                |k: &Kept| k.drawn.is_none_or(|d| now.saturating_duration_since(d) < FORGET);
            parts.kept.retain(|_, k| fresh(k));
        }
        let kept = parts.kept.entry(key).or_default();
        kept.drawn = Some(now);
        let running = may_move && !kept.out_of_view;
        let played = kept.clock.step(now_ms, running, kept.due_ms);
        let played = if moves { played } else { 0.0 };
        let mut moment =
            Moment { frame: 0, looped: None, turn: 0.0, change: 1.0, from_progress: None };
        // How long until the next frame is needed, if one is.
        let mut next: Option<f64> = None;
        match &self.kind {
            Kind::Frames { count, ms } => {
                moment.frame = motion::frame_at(*count, *ms, played);
                // At least every WAKE_MS, so the clock tells a slow frame from a hidden part.
                next = (*count > 1).then(|| motion::next_frame_in(*ms, played).min(WAKE_MS));
            }
            Kind::Moving { motion, part } => {
                moment.looped = motion.looping.filter(|_| moves).map(|l| l.at(played));
                moment.turn = motion.spin_ms.map_or(0.0, |ms| motion::spin_at(ms, played));
                if motion.runs() {
                    next = Some(SMOOTH_MS);
                }
                if let Some(ms) = motion.transition_ms {
                    let same = kept.last.as_ref().map(|last| last.same_look(part));
                    if same == Some(false) {
                        // From what showed just now: a change midway starts from where it was.
                        let shown = kept.last.as_ref().and_then(progress_of).map(|to| {
                            let Some((at, Some(from))) = kept.changed else { return to };
                            let d = motion::transition_at(ms, now_ms - at);
                            from + (to - from) * d
                        });
                        kept.changed = Some((now_ms, shown));
                    }
                    if same != Some(true) {
                        kept.last = Some(part.clone());
                    }
                    if let Some((at, from)) = kept.changed {
                        // Not running (in the background, out of view, motion off): the change
                        // lands at once, as nothing would draw its next frame.
                        let d = if running { motion::transition_at(ms, now_ms - at) } else { 1.0 };
                        moment.change = d;
                        moment.from_progress = from;
                        if d < 1.0 {
                            next = Some(SMOOTH_MS);
                        } else {
                            kept.changed = None;
                        }
                    }
                }
            }
        }
        kept.due_ms = next.unwrap_or(0.0);
        #[cfg(test)]
        {
            kept.shown = Some((played, moment));
        }
        (moment, Ask { now_ms, next: next.filter(|_| may_move) })
    }

    /// Whether the part, drawn at `bounds`, shows within what its place is clipped to: anywhere
    /// its loop takes it, so one that moves itself out of view comes back.
    fn in_view(&self, bounds: Bounds<Pixels>, moment: &Moment, window: &Window) -> bool {
        let mut area = bounds;
        // A frame with nothing in it still has its turn.
        area.size.width = area.size.width.max(px(1.0));
        area.size.height = area.size.height.max(px(1.0));
        if let Kind::Moving { motion: Motion { looping: Some(l), .. }, .. } = &self.kind
            && let Some(now) = moment.looped
        {
            let (low, high) = (l.from.min(l.to), l.from.max(l.to));
            match l.property {
                Property::X => {
                    area.origin.x += px(low - now);
                    area.size.width += px(high - low);
                }
                Property::Y => {
                    area.origin.y += px(low - now);
                    area.size.height += px(high - low);
                }
                Property::Opacity | Property::Size => {}
            }
        }
        window.content_mask().bounds.intersects(&area)
    }

    /// Asks for the part's next frame, if it shows: gpui lays out what is scrolled out of view too.
    fn ask(&self, ask: Ask, in_view: bool, window: &mut Window, cx: &mut App) {
        let key = self.kept_key(window);
        let Some(kept) = cx.default_global::<Parts>().kept.get_mut(&key) else { return };
        kept.out_of_view = !in_view;
        let Some(ms) = ask.next.filter(|_| in_view) else { return };
        #[cfg(test)]
        ASKED.with(|a| a.set(a.get() + 1));
        if ms <= SMOOTH_MS {
            window.request_animation_frame();
            return;
        }
        // A timer on its way serves if it fires by then; a later one is replaced (dropped, it
        // never fires).
        let fires = ask.now_ms + ms;
        if kept.wake.as_ref().is_some_and(|(at, _)| *at > ask.now_ms && *at <= fires + 1.0) {
            return;
        }
        let view = window.current_view();
        let wait = Duration::from_secs_f64(ms / 1000.0);
        let timer = window.spawn(cx, async move |cx| {
            cx.background_executor().timer(wait).await;
            #[cfg(test)]
            WOKE.with(|w| w.set(w.get() + 1));
            cx.update(move |_, cx| cx.notify(view)).ok();
        });
        if let Some(kept) = cx.default_global::<Parts>().kept.get_mut(&key) {
            kept.wake = Some((fires, timer));
        }
    }
}

impl Element for MovingPart {
    type RequestLayoutState = (AnyElement, Moment, Ask);
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let (moment, ask) = self.moment(window, cx);
        let build = self.build.take().expect("a part is laid out once");
        let mut element = build(moment);
        (element.request_layout(window, cx), (element, moment, ask))
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (element, moment, ask): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let in_view = self.in_view(bounds, moment, window);
        self.ask(*ask, in_view, window, cx);
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (element, ..): &mut Self::RequestLayoutState,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// What part `key` was last drawn at, in any window: its played time and moment.
#[cfg(test)]
pub(super) fn shown(cx: &App, key: &str) -> Option<(f64, Moment)> {
    let parts = cx.try_global::<Parts>()?;
    parts.kept.iter().find(|((_, k), _)| k.as_ref() == key).and_then(|(_, kept)| kept.shown)
}

/// How many wakes the moving parts asked for so far.
#[cfg(test)]
pub(super) fn asked() -> usize {
    ASKED.with(Cell::get)
}

/// How many of the frames' timers fired so far.
#[cfg(test)]
pub(super) fn woke() -> usize {
    WOKE.with(Cell::get)
}
