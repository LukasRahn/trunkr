//! "Before": two versions of a page an agent wrote, one over the other, with a line between them that
//! the user drags. Both are pictures, taken out of sight as those of a chat are ([`shot`]), at the
//! width the page has in the pane; the page itself stays as it is beneath them.

use std::sync::Arc;

use gpui::{
    Animation, AnimationExt, ObjectFit, Point, RenderImage, ScrollDelta, ScrollWheelEvent, img,
};
use trunkr_core::motion::Curve;
use trunkr_ui::{Align, ButtonVariant, FocusNext, FocusPrev, Pressed, menu_anchor, motion};

use super::bar::bar_button;
use super::own::Look;
use super::strips::strip;
use super::*;
use crate::page_store::{FOLDER as PAGES, dress};
use crate::page_tiles;

/// How far a key moves the line, of the page's width.
const STEP: f32 = 0.05;
/// How long the line comes in from the right, in ms.
const COMES: u64 = 420;
/// Once the pane has another width, that is given a moment to be the last one.
const RESTS: Duration = Duration::from_millis(350);
/// Under this the strip has no words beside its buttons.
const ROOMY: f32 = 430.0;
const KNOB: f32 = 30.0;

/// A version's picture.
#[derive(Clone)]
struct Side {
    /// Which version it is.
    number: usize,
    image: Arc<RenderImage>,
    high: f32,
    /// The page goes on below its picture.
    below: bool,
}

/// How two versions were drawn: which, how wide, and in which look.
#[derive(Clone, Copy, PartialEq)]
struct Drawn {
    versions: [usize; 2],
    wide: f32,
    zoom: f32,
    look: Look,
}

impl Drawn {
    /// A picture of the one would do for the other.
    fn alike(&self, other: &Drawn) -> bool {
        Drawn { versions: other.versions, ..*self } == *other
    }
}

/// The window keeps the pictures nobody shows any more for the run else: `now` are those that show.
fn drop_sides(old: Option<[Side; 2]>, now: &[Side], cx: &mut Context<BrowserPane>) {
    for side in old.into_iter().flatten() {
        if !now.iter().any(|its| Arc::ptr_eq(&its.image, &side.image)) {
            cx.defer(move |cx| cx.drop_image(side.image, None));
        }
    }
}

pub(super) struct Compare {
    /// The version on the left of the line and the one on the right, from 1.
    versions: [usize; 2],
    sides: Option<[Side; 2]>,
    /// What the pictures are of, or will be.
    drawn: Option<Drawn>,
    failed: bool,
    /// Where the line is, from 0 to 1.
    at: f32,
    /// How far both are scrolled.
    down: f32,
    drags: bool,
    focus: FocusHandle,
    draws: Option<Task<()>>,
}

impl Compare {
    fn high(&self) -> f32 {
        self.sides.iter().flatten().map(|side| side.high).fold(0.0, f32::max)
    }

    pub fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    #[cfg(test)]
    pub fn versions(&self) -> [usize; 2] {
        self.versions
    }

    /// The pictures it shows, which the window is to forget with it.
    pub fn images(self) -> Vec<Arc<RenderImage>> {
        self.sides.into_iter().flatten().map(|side| side.image).collect()
    }
}

impl BrowserPane {
    /// Whether there are two versions, and pictures of them here.
    pub(super) fn can_compare(&self) -> bool {
        let versions = self.own.as_ref().and_then(|own| own.version());
        shot::TAKES && self.popup.is_none() && versions.is_some_and(|(_, of)| of > 1)
    }

    pub(super) fn compares(&self) -> bool {
        self.own.as_ref().is_some_and(|own| own.compare.is_some())
    }

    pub(super) fn toggle_compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.compares() {
            return self.end_compare(window, cx);
        }
        let Some((at, _)) = self.own.as_ref().and_then(|own| own.version()) else { return };
        if !self.can_compare() || !self.shows_a_page() {
            return;
        }
        self.escape_note(window, cx);
        self.escape_note(window, cx);
        // The first one has none before it: it stands on the left then.
        let right = at.max(2);
        let focus = cx.focus_handle();
        self.keys_to_page.set(false);
        self.release_keys();
        window.focus(&focus, cx);
        if let Some(own) = &mut self.own {
            own.compare = Some(Box::new(Compare {
                versions: [right - 1, right],
                sides: None,
                drawn: None,
                failed: false,
                at: 0.5,
                down: 0.0,
                drags: false,
                focus,
                draws: None,
            }));
        }
        cx.notify();
    }

    pub(super) fn end_compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(compare) = self.own.as_mut().and_then(|own| own.compare.take()) else { return };
        let Compare { sides, focus, .. } = *compare;
        drop_sides(sides, &[], cx);
        if self.focus.contains_focused(window, cx) || focus.is_focused(window) {
            window.focus(&self.focus, cx);
            self.keys_to_page(window, cx);
        }
        cx.notify();
    }

    /// Another version on the left, `by` steps on, and round at the ends.
    fn step_before(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(compare) = self.own.as_mut().and_then(|own| own.compare.as_mut()) else { return };
        let of = compare.versions[1] as isize - 1;
        if of < 2 {
            return;
        }
        let next = (compare.versions[0] as isize - 1 - by).rem_euclid(of);
        compare.versions[0] = next as usize + 1;
        cx.notify();
    }

    fn set_before(&mut self, number: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(compare) = self.own.as_mut().and_then(|own| own.compare.as_mut()) else { return };
        compare.versions[0] = number;
        window.focus(&compare.focus, cx);
        cx.notify();
    }

    /// Draws the two versions anew where what is there is of others, or of another width or look.
    /// Called as the pane draws.
    pub(super) fn draw_versions(&mut self, window: &Window, cx: &mut Context<Self>) {
        let zoom = (self.zoom(cx) * self.own_scale()) as f32;
        let look = Look::now(cx);
        let data = crate::config::data_dir(cx);
        let Some(own) = &mut self.own else { return };
        let seat = own.seat.get();
        let page = own.page.clone();
        let Some(compare) = &mut own.compare else { return };
        let now = Drawn { versions: compare.versions, wide: f32::from(seat.wide), zoom, look };
        if now.wide < 40.0 || compare.drawn == Some(now) {
            return;
        }
        let Some((page, folder)) = page.zip(data.map(|data| data.join(PAGES))) else { return };
        let files = now.versions.map(|number| page.versions().get(number.wrapping_sub(1)));
        let [Some(left), Some(right)] = files else { return };
        let files = [folder.join(&left.file), folder.join(&right.file)];
        // One that is there as it should be is not drawn again.
        let there = compare.drawn.is_some_and(|was| was.alike(&now));
        let there = compare.sides.iter().flatten().filter(|_| there);
        let there: Vec<_> = there.cloned().collect();
        // Only the width changed: it may go on changing.
        let rests =
            compare.drawn.is_some_and(|was| was.wide != now.wide && was.versions == now.versions);
        compare.drawn = Some(now);
        compare.failed = false;
        let css = page_tiles::css(cx);
        compare.draws = Some(cx.spawn_in(window, async move |this, cx| {
            if rests {
                cx.background_executor().timer(RESTS).await;
            }
            let mut sides = Vec::new();
            for (number, file) in now.versions.into_iter().zip(files) {
                if let Some(side) = there.iter().find(|side| side.number == number) {
                    sides.push(side.clone());
                    continue;
                }
                let (path, css) = (file.clone(), css.clone());
                cx.background_spawn(async move { _ = dress(&path, &css) }).await;
                let Some(turn) = shot::turn(cx).await else { break };
                let Ok(shot) = shot::take(turn, file, now.wide, zoom, cx).await else { break };
                let image = cx.background_spawn(async move { decoded(&shot.png) }).await;
                let Some(image) = image else { break };
                sides.push(Side { number, image, high: shot.high, below: shot.around.below });
            }
            let _ = this.update(cx, |this, cx| {
                let compare = this.own.as_mut().and_then(|own| own.compare.as_mut());
                let Some(compare) = compare.filter(|c| c.drawn == Some(now)) else { return };
                let sides: Result<[Side; 2], _> = sides.try_into();
                compare.failed = sides.is_err();
                let old = std::mem::replace(&mut compare.sides, sides.ok());
                let now: Vec<_> = compare.sides.iter().flatten().cloned().collect();
                drop_sides(old, &now, cx);
                cx.notify();
            });
        }));
    }

    fn move_line(&mut self, at: f32, cx: &mut Context<Self>) {
        if let Some(compare) = self.own.as_mut().and_then(|own| own.compare.as_mut()) {
            compare.at = at.clamp(0.0, 1.0);
            cx.notify();
        }
    }

    fn scroll_versions(&mut self, by: f32, cx: &mut Context<Self>) {
        let Some(own) = &mut self.own else { return };
        let room = f32::from(own.seat.get().high);
        let Some(compare) = &mut own.compare else { return };
        compare.down = (compare.down + by).clamp(0.0, (compare.high() - room).max(0.0));
        cx.notify();
    }

    fn compare_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(own) = &self.own else { return };
        let Some(compare) = &own.compare else { return };
        let (at, room) = (compare.at, f32::from(own.seat.get().high));
        let step = if e.keystroke.modifiers.shift { STEP / 5.0 } else { STEP };
        if e.keystroke.modifiers.control
            || e.keystroke.modifiers.alt
            || e.keystroke.modifiers.platform
        {
            return;
        }
        match e.keystroke.key.as_str() {
            "left" => self.move_line(at - step, cx),
            "right" => self.move_line(at + step, cx),
            "up" => self.scroll_versions(-60.0, cx),
            "down" => self.scroll_versions(60.0, cx),
            "pageup" => self.scroll_versions(-room * 0.9, cx),
            "pagedown" | "space" => self.scroll_versions(room * 0.9, cx),
            "home" => self.scroll_versions(f32::MIN, cx),
            "end" => self.scroll_versions(f32::MAX, cx),
            "escape" => self.end_compare(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The two versions over the page. Until both are there the page itself stays in sight.
    pub(super) fn render_compare(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let own = self.own.as_ref()?;
        let compare = own.compare.as_ref()?;
        let seat = own.seat.get();
        let (wide, room) = (f32::from(seat.wide), f32::from(seat.high));
        let over = div()
            .id("own-compare")
            .track_focus(&compare.focus)
            .debug_selector(|| "own-compare".into())
            .occlude()
            .absolute()
            .left(seat.page.x)
            .top(seat.page.y)
            .w(seat.wide)
            .h(seat.high)
            .overflow_hidden()
            .on_key_down(cx.listener(Self::compare_key))
            .on_action(cx.listener(|this, _: &FocusNext, _, cx| this.step_before(1, cx)))
            .on_action(cx.listener(|this, _: &FocusPrev, _, cx| this.step_before(-1, cx)))
            .on_scroll_wheel(cx.listener(|this, e: &ScrollWheelEvent, _, cx| {
                let by = match e.delta {
                    ScrollDelta::Pixels(by) => f32::from(by.y),
                    ScrollDelta::Lines(by) => by.y * 40.0,
                };
                this.scroll_versions(-by, cx);
                cx.stop_propagation();
            }));
        let Some([left, right]) = &compare.sides else {
            if !compare.failed {
                // It takes the mouse, and shows what is beneath.
                return Some(over.into_any_element());
            }
            let words = "These versions have no picture to compare";
            let words =
                div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child(words);
            let over = over.flex().items_center().justify_center().p(px(12.0)).bg(hsla(t.bg));
            return Some(over.child(words).into_any_element());
        };
        let down = compare.down.min((compare.high() - room).max(0.0));
        let versions = [left.number, right.number];
        let pictures = [left, right].map(|side| (side.image.clone(), side.high));
        let picture = move |(image, high): &(Arc<RenderImage>, f32)| {
            let its = img(image.clone()).object_fit(ObjectFit::Fill);
            its.absolute().left_0().top(px(-down)).w(px(wide)).h(px(*high))
        };
        let at = compare.at;
        let (ground, accent, elev) = (hsla(t.bg), hsla(t.accent), hsla(t.bg_elev));
        let (text, line_colour) = (hsla(t.text), hsla(t.border));
        let pill = move |number: usize| {
            div()
                .absolute()
                .bottom(px(10.0))
                .px(px(9.0))
                .py(px(3.0))
                .rounded_full()
                .bg(elev)
                .border_1()
                .border_color(line_colour)
                .font_family(ui_font())
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(text)
                .whitespace_nowrap()
                .child(format!("Version {number}"))
        };
        let layers = move |over: Stateful<Div>, at: f32| {
            let line = at * wide;
            let knob = div()
                .absolute()
                .left(px(-KNOB / 2.0 + 1.0))
                .top(px((room - KNOB) / 2.0))
                .size(px(KNOB))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(elev)
                .border_2()
                .border_color(accent)
                .child(icon(icons::COMPARE, 16.0).text_color(text));
            let (first, second) = (picture(&pictures[0]), picture(&pictures[1]));
            let (from, to) = (pill(versions[0]).left(px(10.0)), pill(versions[1]).right(px(10.0)));
            // The newer one lies beneath over the whole width, the older one up to the line.
            over.bg(ground)
                .child(second)
                .child(to)
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .w(px(line))
                        .h(px(room))
                        .overflow_hidden()
                        .bg(ground)
                        .child(first)
                        .child(from),
                )
                .child(
                    div()
                        .debug_selector(|| "own-compare-line".into())
                        .absolute()
                        .left(px(line - 1.0))
                        .top_0()
                        .w(px(2.0))
                        .h(px(room))
                        .bg(accent)
                        .child(knob),
                )
        };
        let x = move |position: Point<Pixels>, this: &Self| {
            let left = this.page_at.get().left();
            f32::from(position.x - left) / wide.max(1.0)
        };
        let over = over
            .cursor_ew_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    let at = x(e.position, this);
                    if let Some(compare) = this.own.as_mut().and_then(|own| own.compare.as_mut()) {
                        compare.drags = true;
                        window.focus(&compare.focus, cx);
                    }
                    this.move_line(at, cx);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_move(cx.listener(move |this, e: &gpui::MouseMoveEvent, _, cx| {
                let compare = this.own.as_mut().and_then(|own| own.compare.as_mut());
                let Some(compare) = compare.filter(|compare| compare.drags) else { return };
                if e.pressed_button != Some(MouseButton::Left) {
                    compare.drags = false;
                    return;
                }
                let at = x(e.position, this);
                this.move_line(at, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    if let Some(compare) = this.own.as_mut().and_then(|own| own.compare.as_mut()) {
                        compare.drags = false;
                    }
                }),
            );
        if !motion::moving(cx) {
            return Some(layers(over, at).into_any_element());
        }
        let comes: Animation = motion::animation(cx, COMES, Curve::EASE_OUT);
        let over = over.with_animation("own-compare-comes", comes, move |d, t| {
            layers(d, 1.0 + (at - 1.0) * t)
        });
        Some(over.into_any_element())
    }

    /// The strip while two versions are compared: which one is before, and what to do with it.
    pub(super) fn render_compare_strip(
        &self,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let own = self.own.as_ref()?;
        let compare = own.compare.as_ref()?;
        let roomy = width >= ROOMY;
        let [left, right] = compare.versions;
        let several = right > 2;
        let chip = div()
            .id("own-compare-with")
            .debug_selector(|| "own-compare-with".into())
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .h(px(tokens::CTL_H_SM))
            .px(px(tokens::SPACE_XS))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .child(icon(icons::COMPARE, 14.0).flex_none().text_color(hsla(t.accent)))
            .child(format!("Version {left}"));
        let chip = match several {
            false => chip,
            true => chip
                .cursor_pointer()
                .hover(|s| s.bg(hsla(t.hover)))
                .child(icon(icons::CHEVRON, 14.0).flex_none().text_color(hsla(t.text_dim)))
                .child(menu_anchor(Align::Left))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_, e: &MouseDownEvent, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                        let this = cx.entity().downgrade();
                        let item = |number: usize| {
                            let this = this.clone();
                            let set = move |window: &mut Window, cx: &mut App| {
                                let set = |pane: &mut Self, cx: &mut Context<Self>| {
                                    pane.set_before(number, window, cx);
                                };
                                let _ = this.update(cx, set);
                            };
                            MenuItem::item(format!("Version {number}"), set).current(number == left)
                        };
                        let items = (1..right).rev().map(item).collect();
                        open_dropdown(window, cx, MenuFamily::Floating, e.position, items);
                    }),
                ),
        };
        let tip = if several { "Another version (Tab)" } else { "The version before" };
        let words = match (&compare.sides, compare.failed) {
            (None, false) => "Drawing both\u{2026}".to_owned(),
            (Some(sides), _) if roomy && sides.iter().any(|side| side.below) => {
                format!("and version {right}, their upper part")
            }
            _ if roomy => format!("and version {right}"),
            _ => String::new(),
        };
        let words = cut_text("own-compare-words", words).flex_1().text_color(hsla(t.text_dim));
        let known = !matches!(own.home, super::own::Home::Unknown);
        let on = known.then(|| {
            let label =
                if roomy { format!("Go on from version {left}") } else { "Go on from it".into() };
            let on = Button::new("own-compare-on", label).variant(ButtonVariant::Text);
            let tip = "Writes that into the message field";
            let on =
                on.size(Size::Compact).on_press(cx.listener(|this, _: &Pressed, window, cx| {
                    this.go_on_from_before(window, cx);
                }));
            Tip::new("own-compare-on-tip", tip, on).flex_none()
        });
        let close = cx.listener(|this, _: &Pressed, window, cx| this.end_compare(window, cx));
        let close = bar_button(
            "own-compare-close",
            icons::CLOSE,
            "Done (Esc)".into(),
            true,
            t.text_dim,
            t,
            close,
        );
        let chip = Tip::new("own-compare-with-tip", tip, chip).flex_none();
        let row = strip(t).debug_selector(|| "own-compare-strip".into());
        Some(row.child(chip).child(words).children(on).child(close))
    }

    fn go_on_from_before(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let compare = self.own.as_ref().and_then(|own| own.compare.as_ref());
        let Some(number) = compare.map(|compare| compare.versions[0]) else { return };
        self.end_compare(window, cx);
        self.go_on_from_version(number, cx);
    }
}
