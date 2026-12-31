//! Where a pane's view stands in its scrollback: a thumb at the right edge that comes up while the
//! view scrolls or the pointer is there, with marks for the prompts (red where the command failed)
//! and for what the search found, and the way back down with a dot once new output came. At rest,
//! at the end of the output, none of it shows.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, BoxShadow, Context, DispatchPhase, Hsla, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Task, Window, black, canvas, div, fill, point,
    prelude::*, px, size,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::input::Key;
use trunkr_core::motion::{Curve, Tween};
use trunkr_core::scroll_lane::{Lane, nearest};
use trunkr_core::shell::command_of;
use trunkr_term::{Landmarks, Place};
use trunkr_ui::{Tip, hsla, mono_ms, motion};

use super::TerminalView;
use crate::icons;

/// The lane that takes the pointer: beside the text, for the most part in the pane's padding.
const LANE: f32 = 14.0;
/// The thumb and the marks, at rest and under the pointer, and the edge's distance.
const SLIM: f32 = 4.0;
const WIDE: f32 = 8.0;
const EDGE: f32 = 3.0;
/// How high a mark is.
const MARK: f32 = 2.0;
/// How far from a mark the pointer is still at it.
const REACH: f32 = 4.0;

const FADE_MS: u64 = 140;
const GLIDE_MS: u64 = 160;
/// How long the thumb stays once the view rests at the end.
const STAYS: Duration = Duration::from_millis(900);
/// How soon the text is looked through again while output comes.
const LOOK_AGAIN: Duration = Duration::from_millis(700);
/// The way down shows from so far above the end.
const NEAR: f32 = 48.0;
/// A glide comes from no further than so many screens away.
const SCREENS: usize = 2;
/// How much of a thumb shows that is only there to say where the view stands.
const RESTS: f32 = 0.7;
const DOWN: f32 = 30.0;

/// What a mark says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum What {
    Prompt,
    Failed,
    Hit,
}

impl What {
    /// Which of several in one place shows.
    fn weighs(self) -> u8 {
        self as u8
    }
}

pub(super) struct Thumb {
    /// How much of the thumb shows, how wide it is, and how much of the way down shows.
    shown: Tween,
    wide: Tween,
    down: Tween,
    /// The pointer is over the lane: how far down in it.
    pointer: Option<f32>,
    /// The thumb is held so far below its top.
    held: Option<f32>,
    /// Where the lane was drawn last, in the window.
    at: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    /// The view rests: the thumb goes then.
    until: Option<Instant>,
    rests: Option<Task<()>>,
    /// The view on its way to the end.
    glide: Option<Tween>,
    marks: Landmarks,
    /// What the search looked for when they were found.
    sought: Option<String>,
    looked: Option<Instant>,
    look: Option<Task<()>>,
}

impl Default for Thumb {
    fn default() -> Self {
        let hidden = Tween::at(0.0, Curve::EASE);
        Thumb {
            shown: hidden,
            wide: hidden,
            down: hidden,
            pointer: None,
            held: None,
            at: Default::default(),
            until: None,
            rests: None,
            glide: None,
            marks: Landmarks::default(),
            sought: None,
            looked: None,
            look: None,
        }
    }
}

fn lane(place: &Place, track: f32) -> Lane {
    Lane { track, history: place.history, rows: place.rows }
}

impl TerminalView {
    /// The text the search marks, if it does.
    fn sought(&self) -> Option<String> {
        let text = self.find.as_ref().map(|bar| bar.searched.clone());
        text.filter(|text| !text.is_empty())
    }

    /// The pane was scrolled by hand: the thumb shows, and what was on its way stops.
    pub(super) fn scrolled(&mut self, cx: &mut Context<Self>) {
        self.thumb.glide = None;
        self.thumb_stays(cx);
        cx.notify();
    }

    /// The thumb shows for a while.
    fn thumb_stays(&mut self, cx: &mut Context<Self>) {
        self.thumb.until = Some(cx.background_executor().now() + STAYS);
        if self.thumb.rests.is_some() {
            return;
        }
        self.thumb.rests = Some(cx.spawn(async move |view, cx| {
            loop {
                let left = view.update(cx, |view, cx| {
                    let now = cx.background_executor().now();
                    let left = view.thumb.until.map(|at| at.saturating_duration_since(now));
                    let left = left.filter(|left| !left.is_zero());
                    if left.is_none() {
                        (view.thumb.until, view.thumb.rests) = (None, None);
                        cx.notify();
                    }
                    left
                });
                let Ok(Some(left)) = left else { return };
                cx.background_executor().timer(left).await;
            }
        }));
    }

    /// To the end of the output, or to its beginning.
    pub(super) fn glide(&mut self, end: bool, cx: &mut Context<Self>) {
        let place = self.terminal.place();
        let to = if end { 0 } else { place.history };
        let far = SCREENS * place.rows;
        let ms = motion::ms(cx, GLIDE_MS);
        if ms == 0 {
            self.terminal.scroll_to(to);
        } else {
            let from =
                if end { place.offset.min(far) } else { place.offset.max(to.saturating_sub(far)) };
            self.terminal.scroll_to(from);
            let mut glide = Tween::at(from as f32, Curve::EASE_OUT);
            glide.retarget(to as f32, mono_ms(), ms);
            self.thumb.glide = Some(glide);
        }
        self.thumb_stays(cx);
        cx.notify();
    }

    /// Shift+End and Shift+Home in a view that is scrolled up: to the end, to the beginning. At the
    /// end of the output they are the program's. Whether it took the key.
    pub(super) fn ends_key(&mut self, key: &Key<'_>, cx: &mut Context<Self>) -> bool {
        let alone = key.shift && !key.ctrl && !key.alt && !key.platform;
        let end = match key.name {
            "end" if alone => true,
            "home" if alone => false,
            _ => return false,
        };
        let place = self.terminal.place();
        if place.offset == 0 || place.alt {
            return false;
        }
        self.glide(end, cx);
        true
    }

    /// The marks of the prompts and of what the search found, in the lane.
    fn thumb_marks(&self, lane: &Lane) -> Vec<(f32, usize, What)> {
        let found = &self.thumb.marks;
        let prompts = found
            .prompts
            .iter()
            .map(|&(row, failed)| (row, if failed { What::Failed } else { What::Prompt }));
        let mut marks = lane.marks(prompts, What::weighs);
        if self.sought().is_some() && self.thumb.sought == self.sought() {
            marks.extend(lane.marks(found.hits.iter().map(|&row| (row, What::Hit)), What::weighs));
        }
        marks
    }

    /// Looks through the text for the marks, off the UI thread, again while output comes.
    fn look_for_marks(&mut self, cx: &mut Context<Self>) {
        let sought = self.sought();
        let thumb = &self.thumb;
        let known = thumb.looked.is_some()
            && thumb.marks.changes == self.terminal.changes()
            && thumb.sought == sought;
        if known || thumb.look.is_some() {
            return;
        }
        let new = thumb.sought != sought;
        let now = cx.background_executor().now();
        let since = thumb.looked.filter(|_| !new).map(|at| now.saturating_duration_since(at));
        let wait = since.map(|since| LOOK_AGAIN.saturating_sub(since));
        self.thumb.look = Some(cx.spawn(async move |view, cx| {
            if let Some(wait) = wait.filter(|wait| !wait.is_zero()) {
                cx.background_executor().timer(wait).await;
            }
            let Ok((text, sought)) = view.read_with(cx, |v, _| (v.terminal.text(), v.sought()))
            else {
                return;
            };
            let of = sought.clone();
            let marks = cx.background_spawn(async move { text.landmarks(of.as_deref()) }).await;
            let _ = view.update(cx, |view, cx| {
                let now = cx.background_executor().now();
                let thumb = &mut view.thumb;
                (thumb.marks, thumb.sought) = (marks, sought);
                (thumb.looked, thumb.look) = (Some(now), None);
                cx.notify();
            });
        }));
    }

    /// The lane with the thumb, and the way down, over the terminal; nothing where there is
    /// nothing to scroll. Called before the terminal is drawn: the view on its way moves on.
    pub(super) fn render_thumb(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let now = mono_ms();
        if let Some(glide) = self.thumb.glide {
            self.terminal.scroll_to(glide.value(now).round() as usize);
            if glide.moving(now) {
                window.request_animation_frame();
            } else {
                self.thumb.glide = None;
            }
        }
        let place = self.terminal.place();
        if place.history == 0 || place.alt {
            let at = self.thumb.at.clone();
            self.thumb = Thumb { at, ..Thumb::default() };
            return Vec::new();
        }
        let (busy, at_hand) = (
            self.thumb.until.is_some() || self.find.is_some(),
            self.thumb.pointer.is_some() || self.thumb.held.is_some(),
        );
        let shows = match (busy || at_hand, place.offset > 0) {
            (true, _) => 1.0,
            (_, true) => RESTS,
            _ => 0.0,
        };
        let above = place.offset as f32 * f32::from(self.cell.height) > NEAR;
        let down = above && self.thumb.glide.is_none();
        let ms = motion::ms(cx, FADE_MS);
        let thumb = &mut self.thumb;
        thumb.shown.retarget(shows, now, ms);
        thumb.wide.retarget(f32::from(u8::from(at_hand)), now, ms);
        thumb.down.retarget(f32::from(u8::from(down)), now, ms);
        if [thumb.shown, thumb.wide, thumb.down].iter().any(|tween| tween.moving(now)) {
            window.request_animation_frame();
        }
        let (shown, wide, down) =
            (thumb.shown.value(now), thumb.wide.value(now), thumb.down.value(now));
        if shows > 0.0 {
            self.look_for_marks(cx);
        }
        let mut out = vec![self.thumb_lane(&place, shown, wide, cx)];
        if down > 0.0 {
            out.push(self.way_down(&place, down, cx));
        }
        out
    }

    /// How wide the lane is: at rest only what the cells leave free at their right, so that a press
    /// on the last column is the text's; under the pointer all of it.
    fn lane_width(&self, cx: &App) -> f32 {
        if self.thumb.held.is_some() || self.thumb.pointer.is_some() {
            return LANE;
        }
        let place = self.placement.get();
        let cells = self.cell.width * f32::from(place.grid.0);
        let free = crate::theme::frame(cx).pad + f32::from(place.width - cells);
        free.clamp(SLIM + EDGE, LANE)
    }

    fn thumb_lane(
        &self,
        place: &Place,
        shown: f32,
        wide: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = *trunkr_ui::chrome(cx);
        let theme = self.terminal.theme();
        let ink = move |what: What| -> Hsla {
            match what {
                What::Prompt => super::hsla(theme.foreground).opacity(0.38),
                What::Failed => hsla(t.danger),
                What::Hit => super::hsla(theme.search.match_ruler),
            }
        };
        let colour = hsla(if self.thumb.held.is_some() || self.thumb.pointer.is_some() {
            t.scroll_hover
        } else {
            t.scroll
        });
        let drawn = self.thumb.at.clone();
        let track = f32::from(drawn.get().size.height);
        let lane = lane(place, track);
        let marks = if shown > 0.0 && track > 0.0 { self.thumb_marks(&lane) } else { Vec::new() };
        // Between two rows while it glides.
        let offset = self.thumb.glide.map_or(place.offset as f32, |glide| glide.value(mono_ms()));
        let (top, long) = (lane.top(offset), lane.length());
        let view = cx.entity().downgrade();
        let paint = canvas(
            move |bounds, window, _| {
                if drawn.replace(bounds).size != bounds.size {
                    // The marks lie by the lane's height.
                    let _ = view.upgrade().map(|view| {
                        window.on_next_frame(move |_, cx| view.update(cx, |_, cx| cx.notify()))
                    });
                }
            },
            move |bounds, _, window, _| {
                if shown <= 0.0 || track <= 0.0 {
                    return;
                }
                let broad = SLIM + (WIDE - SLIM) * wide;
                let left = bounds.right() - px(EDGE + broad);
                let at = |y: f32, high: f32| {
                    Bounds::new(point(left, bounds.top() + px(y)), size(px(broad), px(high)))
                };
                let round = trunkr_ui::rpx(broad / 2.0);
                window.paint_quad(fill(at(top, long), colour.opacity(shown)).corner_radii(round));
                for &(y, _, what) in &marks {
                    let mark = at((y - MARK / 2.0).clamp(0.0, track - MARK), MARK);
                    window.paint_quad(fill(mark, ink(what).opacity(shown)));
                }
            },
        )
        .size_full();
        let held = self.thumb.held.is_some().then(|| self.thumb_drag(cx));
        // Under the find bar it could not be reached.
        let over = if self.find.is_some() { tokens::SPACE_SM + 40.0 } else { 4.0 };
        div()
            .id("thumb")
            .debug_selector(|| "thumb".into())
            .absolute()
            .top(px(over))
            .bottom(px(4.0))
            .right_0()
            .w(px(self.lane_width(cx)))
            .occlude()
            .cursor_default()
            .on_hover(cx.listener(|view, inside: &bool, _, cx| {
                if !*inside && view.thumb.held.is_none() {
                    view.thumb.pointer = None;
                    view.thumb_stays(cx);
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|view, e: &MouseMoveEvent, _, cx| {
                let y = f32::from(e.position.y - view.thumb.at.get().top());
                if view.thumb.pointer.replace(y) != Some(y) {
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::thumb_press))
            .on_scroll_wheel(cx.listener(Self::scroll))
            .child(paint)
            .children(held)
            .children(self.mark_said(&lane, &t))
            .into_any_element()
    }

    /// A press in the lane: on the thumb it is taken along, on a mark the view goes there, and
    /// anywhere else the thumb comes to the pointer.
    fn thumb_press(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        window.focus(&self.focus, cx);
        cx.emit(super::PaneEvent::Focused);
        let place = self.terminal.place();
        let bounds = self.thumb.at.get();
        let lane = lane(&place, f32::from(bounds.size.height));
        let y = f32::from(e.position.y - bounds.top());
        let (top, long) = (lane.top(place.offset as f32), lane.length());
        self.thumb.pointer = Some(y);
        let on_thumb = (top..=top + long).contains(&y);
        let mark = nearest(&self.thumb_marks(&lane), y, REACH, What::weighs);
        if let Some((_, row, _)) = mark.filter(|_| !on_thumb) {
            self.terminal.scroll_to(lane.show(row));
            return self.scrolled(cx);
        }
        let grab = if on_thumb { y - top } else { long / 2.0 };
        self.thumb.held = Some(grab);
        if !on_thumb {
            self.terminal.scroll_to(lane.offset(y - grab));
        }
        self.scrolled(cx);
    }

    /// Follows the pointer that holds the thumb, wherever in the window it goes.
    fn thumb_drag(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (moves, ends) = (cx.entity().downgrade(), cx.entity().downgrade());
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        let _ = moves.update(cx, |view, cx| {
                            // The button came up where nobody here heard of it.
                            match e.pressed_button {
                                Some(MouseButton::Left) => view.thumb_to(e.position.y, cx),
                                _ => view.thumb_let_go(cx),
                            }
                        });
                    }
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                        let _ = ends.update(cx, |view, cx| view.thumb_let_go(cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn thumb_to(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let Some(grab) = self.thumb.held else { return };
        let bounds = self.thumb.at.get();
        let lane = lane(&self.terminal.place(), f32::from(bounds.size.height));
        self.terminal.scroll_to(lane.offset(f32::from(y - bounds.top()) - grab));
        self.scrolled(cx);
    }

    fn thumb_let_go(&mut self, cx: &mut Context<Self>) {
        if self.thumb.held.take().is_some() {
            // The lane says again whether the pointer is over it.
            self.thumb.pointer = None;
            self.scrolled(cx);
        }
    }

    /// The line of the prompt whose mark the pointer is at, beside the lane.
    fn mark_said(&self, lane: &Lane, t: &ChromeTheme) -> Option<AnyElement> {
        let y = self.thumb.pointer.filter(|_| self.thumb.held.is_none())?;
        let place = self.terminal.place();
        let top = lane.top(place.offset as f32);
        // On the thumb it would be in the way of where the view stands.
        if (top..=top + lane.length()).contains(&y) {
            return None;
        }
        let (at, row, what) = nearest(&self.thumb_marks(lane), y, REACH, What::weighs)?;
        let line = self.terminal.line_of(row)?;
        let line = if what == What::Hit { line } else { command_of(&line).to_owned() };
        let wide = (f32::from(self.placement.get().width) - 40.0).clamp(0.0, 420.0);
        const HIGH: f32 = 26.0;
        let plate = div()
            .debug_selector(|| "thumb-says".into())
            .absolute()
            .top(px((at - HIGH / 2.0).clamp(0.0, (lane.track - HIGH).max(0.0))))
            .right(px(LANE + 2.0))
            .h(px(HIGH))
            .max_w(px(wide))
            .flex()
            .items_center()
            .px(px(tokens::SPACE_SM))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.border))
            .shadow(shadows(t))
            .font_family(trunkr_ui::term_font())
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(if what == What::Failed {
                t.danger.readable_on(t.bg_elev)
            } else {
                t.text
            }))
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(line);
        Some(plate.into_any_element())
    }

    /// The way back to the end of the output, with a dot once there is more of it than when the
    /// view left.
    fn way_down(&self, place: &Place, there: f32, cx: &mut Context<Self>) -> AnyElement {
        let t = *trunkr_ui::chrome(cx);
        let new = place.below > 0;
        let button = div()
            .id("term-down")
            .debug_selector(|| "term-down".into())
            .occlude()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .size(px(DOWN))
            .rounded_full()
            .bg(hsla(t.bg_elev))
            .shadow(shadows(&t))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.bg_active)))
            .child(icons::icon(icons::DOWN, 15.0).text_color(hsla(t.text)))
            .when(new, |d| {
                d.child(
                    div()
                        .debug_selector(|| "term-down-new".into())
                        .absolute()
                        .top(px(1.0))
                        .right(px(1.0))
                        .size(px(8.0))
                        .rounded_full()
                        .bg(hsla(t.accent.visible_on(t.bg_elev)))
                        .border_1()
                        .border_color(hsla(t.bg_elev)),
                )
            })
            .on_scroll_wheel(cx.listener(Self::scroll))
            .on_click(cx.listener(|view, _, window, cx| {
                window.focus(&view.focus, cx);
                view.glide(true, cx);
            }));
        let tip = match (new, place.below) {
            (false, _) => "Newest (Shift+End)".to_owned(),
            (_, 1) => "1 new line (Shift+End)".to_owned(),
            (_, n) => format!("{n} new lines (Shift+End)"),
        };
        div()
            .absolute()
            .bottom(px(-4.0 + 16.0 * there))
            .right(px(LANE + 8.0))
            .opacity(there)
            .child(Tip::new("term-down-tip", tip, button).above())
            .into_any_element()
    }
}

/// Under what floats over the terminal, as under the chat's own button.
fn shadows(t: &ChromeTheme) -> Vec<BoxShadow> {
    let shade = if t.is_light() { 0.38 } else { 1.0 };
    let falls = |y: f32, blur: f32, dark: f32| {
        BoxShadow::new(px(0.0), px(y), black().opacity(dark * shade)).blur_radius(px(blur))
    };
    vec![falls(6.0, 18.0, 0.30), falls(1.0, 3.0, 0.34)]
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use trunkr_core::motion::Mode;

    use super::super::window_tests::{draw, open_find, pane_window};
    use super::*;

    fn feed(pane: &Entity<TerminalView>, text: &str, cx: &mut VisualTestContext) {
        cx.update(|_, cx| pane.read(cx).terminal.feed_output(text.as_bytes()));
        draw(cx);
    }

    fn offset(pane: &Entity<TerminalView>, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| pane.read(cx).terminal.display_offset())
    }

    /// How much of the thumb shows.
    fn shown(pane: &Entity<TerminalView>, cx: &mut VisualTestContext) -> f32 {
        draw(cx);
        cx.update(|_, cx| pane.read(cx).thumb.shown.value(mono_ms()))
    }

    /// WHEN the view is scrolled up THEN the thumb and the way down show, new output puts a dot on
    /// it, and a click goes to the end, where after a moment nothing of it is left.
    #[gpui::test]
    fn a_scrolled_view_has_a_thumb_and_a_way_down(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        assert_eq!(cx.debug_bounds("thumb"), None, "nothing to scroll");
        feed(&pane, &"line\r\n".repeat(300), cx);
        assert_eq!((shown(&pane, cx), cx.debug_bounds("term-down")), (0.0, None), "at the end");
        cx.update(|_, cx| {
            pane.update(cx, |p, cx| {
                p.terminal.scroll(20);
                p.scrolled(cx);
            })
        });
        assert_eq!(shown(&pane, cx), 1.0);
        cx.executor().advance_clock(STAYS * 2);
        assert_eq!(shown(&pane, cx), RESTS, "it says where the view stands");
        assert!(cx.debug_bounds("term-down").is_some());
        assert_eq!(cx.debug_bounds("term-down-new"), None);
        feed(&pane, "new\r\nnew\r\n", cx);
        assert_eq!(offset(&pane, cx), 22, "the text stays in place");
        assert!(cx.debug_bounds("term-down-new").is_some());
        let button = cx.debug_bounds("term-down").unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        draw(cx);
        assert_eq!((offset(&pane, cx), cx.debug_bounds("term-down")), (0, None));
        cx.executor().advance_clock(STAYS * 2);
        assert_eq!(shown(&pane, cx), 0.0);
        // Shift+End in a view that is scrolled up, and Shift+Home; at the end they are the shell's.
        cx.update(|window, cx| window.focus(&pane.read(cx).focus.clone(), cx));
        cx.simulate_keystrokes("shift-pageup shift-home");
        assert!(offset(&pane, cx) > 250);
        cx.simulate_keystrokes("shift-end");
        assert_eq!(offset(&pane, cx), 0);
        let _ = cx.update(|_, cx| pane.read(cx).take_sent());
        cx.simulate_keystrokes("shift-home");
        assert!(!cx.update(|_, cx| pane.read(cx).take_sent()).is_empty(), "the shell's again");
    }

    /// WHEN the thumb is dragged THEN the view follows it, past the pane's edge too, and lets go
    /// with the button.
    #[gpui::test]
    fn the_thumb_is_dragged(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        feed(&pane, &"line\r\n".repeat(300), cx);
        let lane = cx.debug_bounds("thumb").expect("the lane");
        let cells = cx.update(|_, cx| {
            let pane = pane.read(cx);
            let place = pane.placement.get();
            place.origin.x + pane.cell.width * f32::from(place.grid.0)
        });
        assert!(lane.left() >= cells, "the last column is the text's");
        let history = cx.update(|_, cx| pane.read(cx).terminal.place().history);
        let foot = point(lane.center().x, lane.bottom() - px(5.0));
        cx.simulate_mouse_move(foot, None, Modifiers::default());
        assert_eq!(shown(&pane, cx), 1.0, "it comes under the pointer");
        cx.simulate_mouse_down(foot, MouseButton::Left, Modifiers::default());
        draw(cx);
        let held = Some(MouseButton::Left);
        cx.simulate_mouse_move(lane.center(), held, Modifiers::default());
        draw(cx);
        let half = offset(&pane, cx);
        assert!(half > history / 3 && half < history * 2 / 3, "{half} of {history}");
        cx.simulate_mouse_move(point(px(5.0), px(-50.0)), held, Modifiers::default());
        draw(cx);
        assert_eq!(offset(&pane, cx), history);
        cx.simulate_mouse_up(point(px(5.0), px(-50.0)), MouseButton::Left, Modifiers::default());
        draw(cx);
        cx.simulate_mouse_move(lane.center(), None, Modifiers::default());
        draw(cx);
        assert_eq!(offset(&pane, cx), history, "let go");
        assert!(cx.update(|_, cx| pane.read(cx).terminal.selection_text()).is_none());
    }

    /// WHEN the shell marks its prompts THEN the lane has a mark for each, a failed one red: a
    /// click on it goes there, and the pointer at it reads the command. So for what is found.
    #[gpui::test]
    fn marks_lead_to_the_prompts_and_the_hits(cx: &mut TestAppContext) {
        let (pane, cx) = pane_window(Mode::Off, cx);
        let mut out = String::new();
        for n in 0..10 {
            out += &format!("\x1b]133;A\x07$ cmd {n}\r\n{}", "line\r\n".repeat(29));
            out += &format!("\x1b]133;D;{}\x07", u8::from(n == 4));
        }
        feed(&pane, &out, cx);
        cx.update(|_, cx| pane.update(cx, |p, cx| p.scrolled(cx)));
        draw(cx);
        draw(cx);
        let marks = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let p = pane.read(cx);
                let track = f32::from(p.thumb.at.get().size.height);
                p.thumb_marks(&lane(&p.terminal.place(), track))
            })
        };
        let all = marks(cx);
        let first = all[0].1;
        assert_eq!(
            all.iter().map(|m| m.1 - first).collect::<Vec<_>>(),
            [0, 30, 60, 90, 120, 150, 180, 210, 240, 270]
        );
        let failed: Vec<_> = all.iter().filter(|m| m.2 == What::Failed).collect();
        assert_eq!(failed.len(), 1);
        let lane = cx.debug_bounds("thumb").unwrap();
        let at = point(lane.center().x, lane.top() + px(failed[0].0));
        cx.simulate_mouse_move(at, None, Modifiers::default());
        draw(cx);
        assert!(cx.debug_bounds("thumb-says").is_some(), "the command beside its mark");
        cx.simulate_click(at, Modifiers::default());
        draw(cx);
        let line = cx.update(|_, cx| {
            let t = &pane.read(cx).terminal;
            let place = t.place();
            t.line_of(place.history - place.offset + 2)
        });
        assert_eq!(line.as_deref(), Some("$ cmd 4"));

        open_find(&pane, cx);
        cx.update(|_, cx| pane.update(cx, |p, cx| p.find_step("cmd 7", false, cx)));
        draw(cx);
        draw(cx);
        let hits: Vec<_> = marks(cx).into_iter().filter(|m| m.2 == What::Hit).collect();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1 - first, 210);
    }
}
