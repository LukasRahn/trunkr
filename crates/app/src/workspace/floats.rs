//! Floating blocks (#1023): the blocks a layout node's `float` holds, drawn over its area at an
//! edge and a third of it, each a card that takes its own clicks. A drag moves one anywhere; let
//! go, it springs to the nearest edge and third ([`floating::snap`]) and the layout file keeps
//! that (`Change::Float`). A `peek` drawer shows only its edge until the pointer is on it.

use std::time::Duration;

use gpui::{
    AnyElement, Context, MouseButton, MouseDownEvent, MouseMoveEvent, Window, div, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::floating::{self, Peek, Side, Third};
use manifold_core::layout_edit::{Change, change};
use manifold_core::window_layout::{Block, Float, Layout, Node};
use manifold_ui::{hsla, shadow};

use super::Workspace;

/// The height of a float's grip, in pixels.
pub(super) const GRIP: f32 = 10.0;

/// A float under the pointer's press: a drag once the pointer moved [`floating::DRAG_START`].
#[derive(Clone, Debug, PartialEq)]
pub(super) struct FloatDrag {
    layout: String,
    key: String,
    /// Where the press was, in the window.
    from: (f32, f32),
    /// Where the float sat in its area then.
    spot: (f32, f32),
    /// The float's size and its area's.
    size: (f32, f32),
    area: (f32, f32),
    /// How far the pointer has moved since; `None` until it is a drag.
    moved: Option<(f32, f32)>,
}

/// What a float is this run, besides what the file says (`NodeRun`).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FloatRun {
    /// Where the last drop put it, until the file that took it shows.
    pub(super) at: Option<(Side, Third)>,
    pub(super) peek: Peek,
}

/// The key of the float with `peek` that holds `block` in `layout`.
fn drawer_of(layout: &Layout, block: &Block) -> Option<String> {
    let mut floats = layout.nodes().into_iter().flat_map(|node| &node.floats);
    let float = floats.find(|f| f.place().block == *block && f.peek.is_some())?;
    Some(float.node.key.clone())
}

impl Workspace {
    /// The floats of `node`, drawn over its area of `area` (width, height).
    pub(super) fn render_floats(
        &mut self,
        node: &Node,
        area: (f32, f32),
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // Arrange moves the blocks of the body's tree, not its floats: they step aside meanwhile.
        if self.arranging() || node.floats.is_empty() {
            return Vec::new();
        }
        let floats = node.floats.clone();
        let floats: Vec<AnyElement> = floats
            .iter()
            // Its block's button hid it.
            .filter_map(|float| {
                self.node_shown(&float.node).then(|| self.render_float(float, area, t, cx))?
            })
            .collect();
        // Clipped to the node: a drawer's hidden part shows nowhere. Not while one is dragged,
        // which may go anywhere in the window.
        let dragged = self.drags.float.as_ref().is_some_and(|d| d.moved.is_some());
        let layer = div().absolute().inset_0().when(!dragged, |d| d.overflow_hidden());
        vec![layer.children(floats).into_any_element()]
    }

    /// Where `float` sits in an area of `area` now: dragged, dropped this run, or as the file
    /// has it; in, while it is a drawer the pointer is not on.
    pub(super) fn float_spot(&self, float: &Float, area: (f32, f32)) -> (f32, f32) {
        let size = (float.width, float.height);
        let key = &float.node.key;
        if let Some(drag) = self.drags.float.as_ref().filter(|d| d.key == *key)
            && let Some((dx, dy)) = drag.moved
        {
            return (drag.spot.0 + dx, drag.spot.1 + dy);
        }
        let run = self.float_run(key);
        let (side, third) = run.at.unwrap_or((float.side, float.third));
        let peeked = float.peek.is_some() && !run.peek.out(manifold_ui::mono_ms());
        floating::spot(side, third, size, area, float.peek, peeked)
    }

    fn float_run(&self, key: &str) -> FloatRun {
        let layout = self.layout_id.as_deref().unwrap_or_default();
        self.floats.get(&(layout.to_owned(), key.to_owned())).copied().unwrap_or_default()
    }

    fn float_run_mut(&mut self, key: &str) -> &mut FloatRun {
        let layout = self.layout_id.clone().unwrap_or_default();
        self.floats.entry((layout, key.to_owned())).or_default()
    }

    /// `block`'s drawer in `layout` (a float with `peek`) slid out, or back in at once. `false`:
    /// `block` is in none.
    pub(super) fn slide_drawer(&mut self, layout: &Layout, block: &Block, out: bool) -> bool {
        let Some(key) = drawer_of(layout, block) else { return false };
        self.float_run_mut(&key).peek.slide(out);
        true
    }

    /// Whether `block`'s drawer in `layout` is out; `None`: it is in none.
    pub(super) fn drawer_out(&self, layout: &Layout, block: &Block) -> Option<bool> {
        let key = drawer_of(layout, block)?;
        Some(self.float_run(&key).peek.out(manifold_ui::mono_ms()))
    }

    fn render_float(
        &mut self,
        float: &Float,
        area: (f32, f32),
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let size = (float.width.min(area.0), float.height.min(area.1));
        let (x, y) = self.float_spot(float, area);
        // What it holds, drawn as that block is drawn in a node of its own.
        let body = match &float.place().block {
            // A mod's view as its tab draws it.
            Block::Mod(id) => div().flex().flex_col().child(super::mods::render_mod_tab(id, t, cx)),
            _ => {
                let mut draw = super::areas::Draw::plain(*t);
                self.render_area_in(&float.node, size, &mut draw, cx)?
            }
        };
        let key = float.node.key.clone();
        let name = super::areas::area_name(&float.node).unwrap_or_default();
        let (hover_key, press_key) = (key.clone(), key.clone());
        let layout = self.layout_id.clone();
        let grip_name = name.clone();
        // Its grip: a strip along its top that moves it. Only there: a press on what it holds
        // (a button, a file to drag out) stays that one's.
        let grip = div()
            .debug_selector(move || format!("float-grip-{grip_name}"))
            .flex_none()
            .h(px(GRIP))
            .w_full()
            .cursor_grab()
            .flex()
            .justify_center()
            .items_center()
            .child(div().w(px(24.0)).h(px(2.0)).rounded_full().bg(hsla(t.border_active)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |ws, e: &MouseDownEvent, _, cx| {
                    let Some(layout) = layout.clone() else { return };
                    let from = (f32::from(e.position.x), f32::from(e.position.y));
                    let key = press_key.clone();
                    ws.drags.float = Some(FloatDrag {
                        layout,
                        key,
                        from,
                        spot: (x, y),
                        size,
                        area,
                        moved: None,
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        let el = div()
            .id(gpui::ElementId::Name(format!("float-{key}").into()))
            .debug_selector(move || format!("float-{name}"))
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(size.0))
            .h(px(size.1))
            .flex()
            .flex_col()
            .overflow_hidden()
            .occlude()
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.border_active))
            .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
            .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
            .when(float.peek.is_some(), |d| {
                d.on_hover(cx.listener(move |ws, on: &bool, _, cx| {
                    ws.hover_float(&hover_key, *on, cx);
                }))
            })
            // While it is dragged, the pointer over it moves it and its release drops it.
            .on_mouse_move(cx.listener(|ws, e: &MouseMoveEvent, window, cx| {
                if ws.drags.float.is_none() {
                    return;
                }
                if e.pressed_button == Some(MouseButton::Left) {
                    ws.drag_float(e, cx);
                } else {
                    ws.drop_float(window, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|ws, _: &gpui::MouseUpEvent, window, cx| {
                    ws.drop_float(window, cx);
                }),
            )
            .child(grip)
            .child(body.flex_1().min_h(px(0.0)));
        Some(el.into_any_element())
    }

    /// The pointer came onto a drawer or left it: it slides out, or back a moment later.
    pub(super) fn hover_float(&mut self, key: &str, on: bool, cx: &mut Context<Self>) {
        let now = manifold_ui::mono_ms();
        let run = self.float_run_mut(key);
        run.peek.hover(on, now);
        if let Some(back) = run.peek.back_at() {
            let wait = Duration::from_millis(back.saturating_sub(now) + 10);
            cx.spawn(async move |ws, cx| {
                cx.background_executor().timer(wait).await;
                let _ = ws.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        cx.notify();
    }

    /// The pointer moved while a float is pressed: past a few pixels it is a drag. `false`: no
    /// float is pressed.
    pub(super) fn drag_float(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        let Some(drag) = &mut self.drags.float else { return false };
        let (dx, dy) =
            (f32::from(e.position.x) - drag.from.0, f32::from(e.position.y) - drag.from.1);
        if drag.moved.is_some() || dx.hypot(dy) >= floating::DRAG_START {
            drag.moved = Some((dx, dy));
            cx.notify();
        }
        true
    }

    /// A float is let go: a drag springs to the nearest edge and third, which the file keeps.
    /// `false`: no float was pressed.
    pub(super) fn drop_float(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.drags.float.take() else { return false };
        cx.notify();
        let Some((dx, dy)) = drag.moved else { return true };
        if self.layout_id.as_deref() != Some(drag.layout.as_str()) {
            return true;
        }
        let centre = (drag.spot.0 + dx + drag.size.0 / 2.0, drag.spot.1 + dy + drag.size.1 / 2.0);
        let (side, third) = floating::snap(centre, drag.area);
        self.float_run_mut(&drag.key).at = Some((side, third));
        let key = drag.key.clone();
        self.edit_layout(|id, text| change(id, text, &key, Change::Float(side, third)), window, cx);
        true
    }

    /// While a float is dragged: a cover over the whole window that follows the pointer and
    /// takes the release, whatever lies under it (a pane takes its own). Not while it is only
    /// pressed: the release of a click on one of its buttons is the button's.
    pub(super) fn render_float_cover(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.drags.float.as_ref()?.moved?;
        let cover = div()
            .absolute()
            .inset_0()
            .occlude()
            .cursor_grabbing()
            .on_mouse_move(cx.listener(|ws, e: &MouseMoveEvent, window, cx| {
                if e.pressed_button == Some(MouseButton::Left) {
                    ws.drag_float(e, cx);
                } else {
                    ws.drop_float(window, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|ws, _: &gpui::MouseUpEvent, window, cx| {
                    ws.drop_float(window, cx);
                }),
            );
        Some(cover.into_any_element())
    }

    /// The layout file shows in a new version: its floats sit where it says again.
    pub(super) fn forget_dropped_floats(&mut self, layout: &str) {
        for ((l, _), run) in self.floats.iter_mut() {
            if l == layout {
                run.at = None;
            }
        }
    }
}
