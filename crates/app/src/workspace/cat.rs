//! The title-bar cat (#748, `trunkr_core::cat`, flag `TITLE_BAR_CAT`): her own view over the
//! window's content, under the menus, dialogs and cards, so a frame of hers draws no card again.
//! She lives in the title bar's free middle (a probe in its spacer) and now and then strolls down
//! the gap between two side-by-side panes, through the tab strip where no chip lies. A loop steps
//! her: every 33 ms while something of her moves, else at her next blink or change and at least
//! once a second, which draws only once she looks different. Her box takes her clicks: a left one
//! pets her (held: longer), a right one opens Mute, Nap for an hour and Hide the cat; the window's
//! focus stays where it was.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, Context, Entity, FillOptions, MouseButton, MouseDownEvent,
    MouseUpEvent, PathBuilder, PathStyle, Pixels, Point, Render, Task, WeakEntity, Window, canvas,
    div, point, prelude::*, px,
};
use serde_json::json;
use trunkr_core::cat::{self, Agent, AgentState, Cat, Gap, Inputs, Mark, Paint, Picture, Rng};
use trunkr_core::chrome::Rgba;
use trunkr_core::flags::Flags;
use trunkr_core::layout;
use trunkr_core::sound::Sound;
use trunkr_pulse::Status;
use trunkr_ui::{MenuFamily, MenuItem, Tip, hsla, motion};

use super::{GUTTER, Workspace};
use crate::config::set_setting;
use crate::icons;
use crate::window_chrome::TITLE_BAR_HEIGHT;

/// A frame while something of her moves: about 30 a second.
const FRAME: Duration = Duration::from_millis(33);
/// The longest she goes unstepped while nothing of her moves (seconds): what the agents do
/// reaches her so.
const LOOK: f32 = 1.0;
/// Her base line in the title bar, from the window's top.
const BASE: f32 = TITLE_BAR_HEIGHT - 2.0;
/// The last pet is saved at most this often (ms).
const SAVE_PET_MS: u64 = 60_000;

/// The cat's place in the workspace: her view while she is wanted, where the title bar's free
/// middle was drawn last, and how wide the window was then.
#[derive(Default)]
pub(super) struct CatHome {
    view: Option<Entity<CatView>>,
    room: Rc<Cell<Bounds<Pixels>>>,
    wide: Pixels,
}

/// Whether she is wanted: this build has her and her switch is on.
fn wanted(cx: &App) -> bool {
    Flags::this_build().title_bar_cat && crate::config::setting(cx, cat::KEY, true)
}

/// Whether she may make a sound: hers and the agents' sounds are on.
fn sound_on(cx: &App) -> bool {
    crate::config::setting(cx, cat::SOUND_KEY, true) && crate::sound::on(cx)
}

/// Her as she sits, on the foot of a box as wide as she needs, while she is wanted: for a picture of
/// the window.
pub(super) fn sitting(cx: &App) -> Option<AnyElement> {
    wanted(cx).then(|| {
        let (width, height) = (2.0 * cat::HALF, 28.0);
        let mut her = Cat::new(0.0);
        let room = Some((0.0, cat::ROOM_MIN));
        her.step(&Inputs { room, still: true, ..Inputs::default() }, 0.0, &mut Rng::new(1));
        let marks = her.picture(0.0).marks;
        let paint = move |at: Bounds<Pixels>, _: (), window: &mut Window, _: &mut App| {
            let (x, y) = (f32::from(at.center().x) - her.x(), f32::from(at.bottom()));
            let mut marks = marks.clone();
            for point in marks.iter_mut().flat_map(|mark| &mut mark.points) {
                *point = [point[0] + x, point[1] + y];
            }
            self::paint(&marks, window);
        };
        canvas(|_, _, _| (), paint).w(px(width)).h(px(height)).into_any_element()
    })
}

impl Workspace {
    /// Her view, made when she is first wanted and dropped (her loop with it) when she is not.
    pub(super) fn render_cat(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !wanted(cx) || self.cat_on_first_steps(window) {
            self.cat.view = None;
            return None;
        }
        self.cat.wide = window.viewport_size().width;
        let (room, workspace) = (self.cat.room.clone(), cx.weak_entity());
        let view = match &self.cat.view {
            Some(view) => view.clone(),
            None => cx.new(|cx| CatView::new(workspace, room, cx)),
        };
        self.cat.view = Some(view.clone());
        Some(view.into_any_element())
    }

    /// Where the title bar's free middle is drawn: its spacer reports it here.
    pub(super) fn cat_room(&self) -> &Rc<Cell<Bounds<Pixels>>> {
        &self.cat.room
    }

    /// Her switch changed (Settings, her menu, a sync): the window draws her, or no more.
    pub(super) fn cat_follows_settings(&self, cx: &mut Context<Self>) {
        if wanted(cx) != self.cat.view.is_some() {
            cx.notify();
        }
    }

    /// The window moved or has another size. In another width she finds the title bar's free middle at
    /// once: at rest she would lie over its buttons until her next look, and take their clicks.
    pub(super) fn cat_finds_room(&self, window: &Window, cx: &mut App) {
        if let Some(view) = &self.cat.view
            && self.cat.wide != window.viewport_size().width
        {
            view.update(cx, |view, cx| view.restart(cx));
        }
    }

    /// A key press the window took: counted for her, never read.
    pub(super) fn cat_key(&self, cx: &mut App) {
        if let Some(view) = &self.cat.view {
            view.update(cx, |view, _| view.keys += 1);
        }
    }

    /// What she sees of the window: the gaps between the active tab's side-by-side panes, its
    /// agents, and whether a menu or dialog is open.
    fn cat_world(&self, cx: &App) -> (Vec<Gap>, Vec<Agent>, bool) {
        let agents = self.panes.iter().map(|(&id, pane)| {
            let state = match pane.view.read(cx).pulse() {
                Some(i) if i.needs_approval || i.status == Status::Waiting => AgentState::Waiting,
                Some(i) if i.status == Status::Working => AgentState::Working,
                Some(i) if i.status == Status::Done => AgentState::Done,
                _ => AgentState::Idle,
            };
            let spot = self.drags.pane_bounds.get(&id);
            let x = spot.map(|spot| f32::from(spot.bounds.get().center().x));
            Agent { id, state, x }
        });
        let overlay = self.overlay.read(cx);
        let covered = overlay.menu_open() || overlay.dialog_count() > 0;
        (self.cat_gaps(cx), agents.collect(), covered)
    }

    /// The gaps between the side-by-side cards of the active tab that she can climb down to, as
    /// they were drawn last: under the free part of the tab strip, never over a chip. None while
    /// something covers the panes or one is maximized.
    fn cat_gaps(&self, cx: &App) -> Vec<Gap> {
        if !self.panes_in_front() || self.maximized_in_tab().is_some() {
            return Vec::new();
        }
        let cards: Vec<Bounds<Pixels>> = layout::panes(self.tabs.active())
            .iter()
            .filter_map(|id| self.drags.pane_bounds.get(id))
            .map(|spot| spot.bounds.get())
            .filter(|b| b.size.width > px(0.0))
            .collect();
        let free = self.strip_free.get();
        let (left, right) = (f32::from(free.left()), f32::from(free.right()));
        let mut gaps = gaps_between(&cards, crate::theme::frame(cx).pad);
        gaps.retain(|gap| gap.x - gap.reach >= left && gap.x + gap.reach <= right);
        gaps
    }
}

/// The gaps between side-by-side `cards` (inside their borders) that both reach the top of the
/// panes: a gap's middle, how far it runs below her base line, and how far to either side of it
/// she may cover: half the gap and the cards' padding `pad`, never their text.
fn gaps_between(cards: &[Bounds<Pixels>], pad: f32) -> Vec<Gap> {
    let top = cards.iter().map(|b| f32::from(b.top())).fold(f32::INFINITY, f32::min);
    let at_top = |b: &Bounds<Pixels>| (f32::from(b.top()) - top).abs() < 1.0;
    let mut gaps = Vec::new();
    for a in cards {
        for b in cards {
            let (right, left) = (f32::from(a.right()), f32::from(b.left()));
            // The gutter and both cards' borders.
            if !at_top(a) || !at_top(b) || left < right || left - right > GUTTER + 4.0 {
                continue;
            }
            let bottom = f32::from(a.bottom()).min(f32::from(b.bottom()));
            // A header pads its buttons 8 px whatever the frame size (`card.rs`), an at-pane card
            // sits 10 px in: a Large frame's padding would reach into them.
            let reach = (left - right) / 2.0 + pad.min(8.0);
            gaps.push(Gap { x: (right + left) / 2.0, depth: bottom - BASE, reach });
        }
    }
    gaps
}

/// When she was petted, on this device: at most once a minute.
fn save_pet(cx: &mut App) {
    let now = trunkr_core::clock::epoch_now_ms();
    let saved = crate::config::setting_value(cx, cat::PETTED_KEY).and_then(|v| v.as_u64());
    if saved.is_none_or(|at| now.saturating_sub(at) >= SAVE_PET_MS) {
        set_setting(cx, cat::PETTED_KEY, json!(now));
    }
}

/// The cat's view: her state, her picture, the loop that steps her.
pub(super) struct CatView {
    workspace: WeakEntity<Workspace>,
    room: Rc<Cell<Bounds<Pixels>>>,
    cat: Cat,
    rng: Rng,
    picture: Picture,
    /// Key presses since her last step.
    keys: u32,
    /// The pointer is held down on her.
    held: bool,
    last: Option<Instant>,
    task: Option<Task<()>>,
}

impl CatView {
    fn new(
        workspace: WeakEntity<Workspace>,
        room: Rc<Cell<Bounds<Pixels>>>,
        cx: &mut Context<Self>,
    ) -> CatView {
        let now = trunkr_core::clock::epoch_now_ms();
        let petted = crate::config::setting_value(cx, cat::PETTED_KEY).and_then(|v| v.as_u64());
        // Seconds since her last pet here; never petted: a fresh start.
        let unpetted = petted.map_or(0.0, |at| now.saturating_sub(at) as f64 / 1000.0);
        let seed = if cfg!(test) { 748 } else { now };
        CatView {
            workspace,
            room,
            cat: Cat::new(unpetted),
            rng: Rng::new(seed),
            picture: Picture::default(),
            keys: 0,
            held: false,
            last: None,
            task: None,
        }
    }

    /// Starts her loop, which steps her until her view goes or it is started again.
    fn run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(wait) = this.update_in(cx, |view, window, cx| view.tick(window, cx)) else {
                    return;
                };
                cx.background_executor().timer(wait).await;
            }
        }));
    }

    /// One step: what the window sees, her step, a draw if she looks different. How long until
    /// the next.
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Duration {
        let now = cx.background_executor().now();
        let dt = self.last.replace(now).map_or(0.0, |last| (now - last).as_secs_f32());
        let Some(workspace) = self.workspace.upgrade() else { return Duration::from_secs(1) };
        let (gaps, agents, covered) = workspace.read(cx).cat_world(cx);
        let at = self.room.get();
        let (left, right) = (f32::from(at.left()), f32::from(at.right()));
        // A message in the title bar has its place there first.
        let line = workspace.read(cx).messages.line_at().get();
        let right = if line.is_empty() { right } else { right.min(f32::from(line.left()) - 8.0) };
        let room = (right > left).then_some((left, right));
        let still = covered || !window.is_window_active() || !motion::moving(cx);
        let keys = std::mem::take(&mut self.keys);
        let held = self.held;
        let inputs = Inputs { room, gaps, agents, keys, held, still, muted: !sound_on(cx) };
        if self.cat.step(&inputs, dt, &mut self.rng).meow {
            crate::sound::play(Sound::Meow, cx);
        }
        self.redraw(cx);
        if self.cat.animating() {
            FRAME
        } else {
            Duration::from_secs_f32(self.cat.wake_in().clamp(0.05, LOOK))
        }
    }

    /// Her picture now: drawn again only if it changed.
    fn redraw(&mut self, cx: &mut Context<Self>) {
        let picture = self.cat.picture(BASE);
        if picture != self.picture {
            self.picture = picture;
            cx.notify();
        }
    }

    /// Something changed her now: drawn, and her loop starts again at once, not after its wait.
    fn restart(&mut self, cx: &mut Context<Self>) {
        self.task = None;
        self.redraw(cx);
        cx.notify();
    }

    fn pet(&mut self, cx: &mut Context<Self>) {
        self.held = true;
        if self.cat.pet(!sound_on(cx), &mut self.rng) {
            crate::sound::play(Sound::Meow, cx);
        }
        // Grumpy, the first of two pets does not count yet.
        if self.cat.unpetted() <= 0.0 {
            save_pet(cx);
        }
        self.restart(cx);
    }

    /// Her menu, at the right-click.
    fn menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let muted = !crate::config::setting(cx, cat::SOUND_KEY, true);
        let mute = if muted { "Unmute" } else { "Mute" };
        let this = cx.weak_entity();
        let items = vec![
            MenuItem::item(mute, move |_, cx| set_setting(cx, cat::SOUND_KEY, json!(muted)))
                .icon(if muted { icons::SOUND } else { icons::SOUND_OFF }),
            MenuItem::item("Nap for an hour", move |_, cx| {
                let _ = this.update(cx, |view, cx| {
                    view.cat.nap(&mut view.rng);
                    view.restart(cx);
                });
            })
            .icon(icons::MOON),
            MenuItem::Separator,
            MenuItem::item("Hide the cat", |_, cx| set_setting(cx, cat::KEY, json!(false)))
                .icon(icons::HIDE),
        ];
        trunkr_ui::open_dropdown(window, cx, MenuFamily::Context, at, items);
    }

    /// The box around her own shape, which takes her clicks and stops them: the window's drag
    /// area and whatever lies under her get none.
    fn hit_box(&self, [x, y, w, h]: [f32; 4], cx: &mut Context<Self>) -> Tip {
        let her = div()
            .id("title-bar-cat")
            .debug_selector(|| "title-bar-cat".into())
            .size_full()
            .occlude()
            .cursor_pointer()
            // A press never takes the keyboard from where the user types.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.pet(cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.held = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.held = false),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.menu(e.position, window, cx);
                }),
            );
        Tip::new("title-bar-cat-tip", "Your cat. Click to pet it.", her)
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .h(px(h))
    }
}

impl Render for CatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.task.is_none() {
            self.run(window, cx);
        }
        let marks = self.picture.marks.clone();
        let picture = canvas(|_, _, _| (), move |_, _, window, _| paint(&marks, window))
            .absolute()
            .top_0()
            .left_0()
            .size_full();
        let hit = self.picture.hit.map(|at| self.hit_box(at, cx));
        div().absolute().top_0().left_0().size_full().child(picture).children(hit)
    }
}

/// Paints her marks, in window coordinates as `trunkr_core::cat::poses` drew them.
fn paint(marks: &[Mark], window: &mut Window) {
    let at = |[x, y]: [f32; 2]| point(px(x), px(y));
    for mark in marks {
        let Some((first, rest)) = mark.points.split_first() else { continue };
        let mut path = match mark.paint {
            Paint::Fill => PathBuilder::fill().with_style(PathStyle::Fill(FillOptions::non_zero())),
            Paint::Line(width) => PathBuilder::stroke(px(width)),
        };
        path.move_to(at(*first));
        for p in rest {
            path.line_to(at(*p));
        }
        if mark.closed {
            path.close();
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, hsla(Rgba::hexa(mark.color, mark.alpha)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::pulse::tests::{set_status, setup};
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use trunkr_core::cat::Mode;
    use trunkr_ui::motion::{Mode as MotionMode, Motion};

    /// Two side-by-side panes in a wide window in front, her room drawn and her first step done.
    fn window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let (view, cx) = setup(cx, 2);
        cx.simulate_resize(gpui::size(px(1200.0), px(700.0)));
        cx.update(|window, cx| {
            window.activate_window();
            view.update(cx, |ws, cx| window.focus(&ws.focus, cx));
        });
        draw(cx);
        // Her loop's next step finds her room drawn.
        later(1.0, cx);
        (view, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    /// `seconds` on the clock: her loop's next step comes, and the window draws what it drew.
    fn later(seconds: f32, cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_secs_f32(seconds));
        cx.run_until_parked();
        draw(cx);
    }

    fn view_of(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<CatView> {
        cx.update(|_, cx| ws.read(cx).cat.view.clone().expect("the cat is made"))
    }

    fn the_cat(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Cat {
        let view = view_of(ws, cx);
        cx.update(|_, cx| view.read(cx).cat.clone())
    }

    /// A new cat petted last `unpetted` seconds ago, stepped once and drawn.
    fn fresh(ws: &Entity<Workspace>, unpetted: f64, cx: &mut VisualTestContext) {
        let view = view_of(ws, cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.cat = Cat::new(unpetted);
                view.restart(cx);
            })
        });
        draw(cx);
        cx.run_until_parked();
        draw(cx);
    }

    fn click_her(cx: &mut VisualTestContext) {
        let at = cx.debug_bounds("title-bar-cat").expect("she is drawn");
        cx.simulate_click(at.center(), Modifiers::none());
        cx.run_until_parked();
        draw(cx);
    }

    fn played(cx: &mut VisualTestContext) -> Vec<Sound> {
        cx.update(|_, cx| std::mem::take(&mut cx.default_global::<crate::sound::Played>().0))
    }

    #[gpui::test]
    fn a_click_pets_her_and_keeps_the_focus(cx: &mut TestAppContext) {
        let (ws, cx) = window(cx);
        let focused = cx.update(|window, cx| window.focused(cx));
        assert!(focused.is_some());
        click_her(cx);
        assert_eq!(the_cat(&ws, cx).mode(), Mode::Petted);
        assert!(cx.update(|window, cx| window.focused(cx)) == focused, "she took the focus");
        for _ in 0..90 {
            later(0.034, cx);
        }
        assert_ne!(the_cat(&ws, cx).mode(), Mode::Petted, "a pet lasts its moment");
    }

    #[gpui::test]
    fn two_hours_alone_make_her_grumpy_until_two_pets(cx: &mut TestAppContext) {
        let (ws, cx) = window(cx);
        // A second short of two hours unpetted: a jump of the clock that long would wake every
        // timer of the window.
        fresh(&ws, cat::GRUMPY_AFTER - 1.0, cx);
        assert_ne!(the_cat(&ws, cx).mood(), cat::Mood::Grumpy);
        later(1.5, cx);
        assert_eq!(the_cat(&ws, cx).mood(), cat::Mood::Grumpy);
        click_her(cx);
        assert_eq!(the_cat(&ws, cx).mood(), cat::Mood::Grumpy, "one pet is not enough");
        click_her(cx);
        assert_eq!(the_cat(&ws, cx).mode(), Mode::Petted);
        later(0.1, cx);
        assert_eq!(the_cat(&ws, cx).mood(), cat::Mood::Content);
        // Kept on this device, for the next start.
        let saved = cx.update(|_, cx| crate::config::setting_value(cx, cat::PETTED_KEY).cloned());
        assert!(saved.is_some_and(|v| v.as_u64().is_some()));
    }

    #[gpui::test]
    fn an_agent_at_work_for_ten_minutes_makes_her_play(cx: &mut TestAppContext) {
        let (ws, cx) = window(cx);
        set_status(&ws, 1, Status::Working, cx);
        later(1.0, cx);
        later(590.0, cx);
        assert_ne!(the_cat(&ws, cx).mood(), cat::Mood::Playful);
        later(15.0, cx);
        assert_eq!(the_cat(&ws, cx).mood(), cat::Mood::Playful);
        // At the ball, or already pouncing on it.
        let mode = the_cat(&ws, cx).mode();
        assert!(matches!(mode, Mode::Play | Mode::Pounce), "{mode:?}");
    }

    #[gpui::test]
    fn five_minutes_of_typing_make_her_nap(cx: &mut TestAppContext) {
        let (ws, cx) = window(cx);
        let keys = ["a"; 30].join(" ");
        for _ in 0..40 {
            cx.simulate_keystrokes(&keys);
            later(10.0, cx);
        }
        assert_eq!(the_cat(&ws, cx).mood(), cat::Mood::Sleepy);
        for _ in 0..90 {
            later(0.034, cx);
        }
        assert_eq!(the_cat(&ws, cx).mode(), Mode::Sleep);
        // The typing calms: she wakes.
        later(70.0, cx);
        assert_eq!(the_cat(&ws, cx).mood(), cat::Mood::Content);
        assert_ne!(the_cat(&ws, cx).mode(), Mode::Sleep);
    }

    #[gpui::test]
    fn an_agent_that_waits_makes_her_sit_and_look(cx: &mut TestAppContext) {
        let (ws, cx) = window(cx);
        set_status(&ws, 2, Status::Waiting, cx);
        later(1.0, cx);
        let x = the_cat(&ws, cx).x();
        for _ in 0..10 {
            later(1.0, cx);
            assert_eq!(the_cat(&ws, cx).mode(), Mode::Attend);
            assert_eq!(the_cat(&ws, cx).x(), x, "she walked off");
        }
    }

    #[gpui::test]
    fn she_stays_in_the_free_middle_and_takes_no_other_click(cx: &mut TestAppContext) {
        let (ws, cx) = window(cx);
        let room = cx.update(|_, cx| ws.read(cx).cat_room().get());
        let search = cx.debug_bounds("search-pill").expect("drawn");
        let bell = cx.debug_bounds("tool-bell").expect("drawn");
        assert!(room.left() >= search.right() && room.right() <= bell.left(), "{room:?}");
        let view = view_of(&ws, cx);
        for _ in 0..600 {
            later(0.034, cx);
            let marks = cx.update(|_, cx| view.read(cx).picture.marks.clone());
            for [x, y] in marks.iter().flat_map(|m| m.points.clone()) {
                let (x, y) = (px(x), px(y));
                assert!((room.left()..=room.right()).contains(&x), "{x:?} outside {room:?}");
                assert!(y <= room.bottom(), "{y:?} below the title bar");
            }
        }
        // The two panes leave her one gap, at their middle, unless a tab's chip lies over it.
        let gaps = cx.update(|_, cx| ws.read(cx).cat_world(cx).0);
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        cx.update(|_, cx| {
            let free = ws.read(cx).strip_free.clone();
            let was = free.get();
            free.set(Bounds::from_corners(point(px(gaps[0].x), was.top()), was.bottom_right()));
            assert!(ws.read(cx).cat_world(cx).0.is_empty(), "she climbs over a chip");
            free.set(was);
        });
        // A click beside her moves no cat; on her, it takes no focus.
        let her = cx.debug_bounds("title-bar-cat").expect("she is drawn");
        let beside = if her.left() - room.left() > px(40.0) {
            point(her.left() - px(20.0), her.center().y)
        } else {
            point(her.right() + px(20.0), her.center().y)
        };
        let before = the_cat(&ws, cx).mode();
        cx.simulate_click(beside, Modifiers::none());
        cx.run_until_parked();
        let after = the_cat(&ws, cx).mode();
        assert!(after != Mode::Petted || before == Mode::Petted, "petted from beside her");
    }

    /// WHEN the window gets narrower THEN she is in its free middle at once, and the button that
    /// comes to lie where she sat takes its click.
    #[gpui::test]
    fn a_narrower_window_has_her_off_its_buttons(cx: &mut TestAppContext) {
        let (ws, cx) = window(cx);
        cx.simulate_resize(gpui::size(px(2000.0), px(700.0)));
        draw(cx);
        later(1.0, cx);
        let at = |id: &'static str, cx: &mut VisualTestContext| cx.debug_bounds(id).expect("drawn");
        let moves = at("side-panel-btn", cx).center().x - at("title-bar-cat", cx).center().x;
        assert!(moves > px(100.0), "she sits at the button");
        cx.simulate_resize(gpui::size(px(2000.0) - moves, px(700.0)));
        cx.run_until_parked();
        draw(cx);
        let (button, her) = (at("side-panel-btn", cx), at("title-bar-cat", cx));
        assert!(!her.intersects(&button), "{her:?} {button:?}");
        let shown = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| ws.read(cx).side.shown_width().is_some())
        };
        let was = shown(cx);
        cx.simulate_click(button.center(), Modifiers::none());
        cx.run_until_parked();
        assert_ne!(shown(cx), was, "the click was hers");
    }

    #[gpui::test]
    fn a_narrow_title_bar_hides_her(cx: &mut TestAppContext) {
        let (ws, cx) = window(cx);
        assert!(cx.debug_bounds("title-bar-cat").is_some());
        // Narrow beside the system's buttons, which not every system has in the bar.
        let (left, right) = cx.update(|window, _| crate::window_chrome::insets(10.0, window));
        cx.simulate_resize(gpui::size(px(272.0 + left + right), px(700.0)));
        draw(cx);
        later(1.0, cx);
        assert!(cx.debug_bounds("title-bar-cat").is_none(), "no room, yet she is drawn");
        assert!(!the_cat(&ws, cx).shown());
        cx.simulate_resize(gpui::size(px(1200.0), px(700.0)));
        draw(cx);
        later(1.0, cx);
        assert!(cx.debug_bounds("title-bar-cat").is_some(), "room again, yet she is gone");
    }

    #[gpui::test]
    fn motion_off_or_a_window_behind_keeps_her_still(cx: &mut TestAppContext) {
        let (ws, cx) = window(cx);
        let still = |cx: &mut VisualTestContext| {
            later(1.1, cx);
            let cat = the_cat(&ws, cx);
            assert_eq!(cat.mode(), Mode::Sit);
            for _ in 0..20 {
                later(0.5, cx);
                assert_eq!(the_cat(&ws, cx).x(), cat.x(), "she moved");
                assert!(!the_cat(&ws, cx).animating(), "she asks for frames");
            }
        };
        cx.update(|_, cx| motion::set(cx, Motion { mode: MotionMode::Off, ..Motion::default() }));
        still(cx);
        cx.update(|_, cx| motion::set(cx, Motion { mode: MotionMode::On, ..Motion::default() }));
        later(10.0, cx);
        cx.deactivate_window();
        still(cx);
    }

    #[gpui::test]
    fn muted_she_makes_no_sound(cx: &mut TestAppContext) {
        let (ws, cx) = window(cx);
        // Petted last long ago: grumpy, and her second pet would meow.
        let long_ago = |cx: &mut VisualTestContext| {
            fresh(&ws, 3.0 * 3600.0, cx);
            played(cx);
        };
        cx.update(|_, cx| set_setting(cx, cat::SOUND_KEY, json!(false)));
        long_ago(cx);
        click_her(cx);
        click_her(cx);
        assert!(!played(cx).contains(&Sound::Meow), "muted, yet she meowed");
        // The agents' sounds off silence her too.
        cx.update(|_, cx| set_setting(cx, cat::SOUND_KEY, json!(true)));
        cx.update(|_, cx| set_setting(cx, trunkr_core::sound::KEY, json!(false)));
        long_ago(cx);
        click_her(cx);
        click_her(cx);
        assert!(!played(cx).contains(&Sound::Meow), "the sounds are off, yet she meowed");
        cx.update(|_, cx| set_setting(cx, trunkr_core::sound::KEY, json!(true)));
        long_ago(cx);
        click_her(cx);
        click_her(cx);
        assert!(played(cx).contains(&Sound::Meow), "her meow never came");
    }

    #[gpui::test]
    fn switched_off_she_is_gone(cx: &mut TestAppContext) {
        let (ws, cx) = window(cx);
        // Her menu opens at a right-click on her.
        let at = cx.debug_bounds("title-bar-cat").expect("she is drawn");
        cx.simulate_mouse_down(at.center(), MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| ws.read(cx).overlay.read(cx).menu_open()));
        cx.update(|_, cx| set_setting(cx, cat::KEY, json!(false)));
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("title-bar-cat").is_none(), "switched off, yet drawn");
        assert!(cx.update(|_, cx| ws.read(cx).cat.view.is_none()));
        cx.update(|_, cx| set_setting(cx, cat::KEY, json!(true)));
        cx.run_until_parked();
        draw(cx);
        later(0.1, cx);
        assert!(cx.debug_bounds("title-bar-cat").is_some(), "switched on, yet gone");
    }

    fn card(x: f32, y: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), gpui::size(px(200.0), px(300.0)))
    }

    #[test]
    fn a_gap_lies_between_side_by_side_cards_at_the_top() {
        // Inside their borders: the 8 px gutter and two 1 px borders apart.
        let gaps = gaps_between(&[card(10.0, 40.0), card(220.0, 40.0)], 8.0);
        assert_eq!(gaps, [Gap { x: 215.0, depth: 340.0 - BASE, reach: 13.0 }]);
        // One under the other, one lower down, or too far apart: none.
        assert!(gaps_between(&[card(10.0, 40.0), card(10.0, 348.0)], 8.0).is_empty());
        assert!(gaps_between(&[card(10.0, 40.0), card(220.0, 200.0)], 8.0).is_empty());
        assert!(gaps_between(&[card(10.0, 40.0), card(240.0, 40.0)], 8.0).is_empty());
        // A Large frame pads more, but a header's buttons sit 8 px in.
        let large = gaps_between(&[card(10.0, 40.0), card(220.0, 40.0)], 11.0);
        assert_eq!(large[0].reach, 13.0);
    }
}
