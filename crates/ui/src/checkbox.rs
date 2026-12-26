//! A checkbox row: the box, a title, an optional sub-line and an optional ⓘ.

use std::rc::Rc;

use gpui::{
    AnyElement, App, ElementId, PathBuilder, SharedString, Window, canvas, div, point, prelude::*,
    px,
};
use trunkr_core::chrome::tokens;

use crate::button::{is_press_key, own_focus};
use crate::{ForcedState, chrome, focus_ring, focus_visible, hsla, ui_font};

type Toggle = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

const BOX_SIDE: f32 = 15.0;
const BOX_RADIUS: f32 = 4.0;

#[derive(IntoElement)]
pub struct Checkbox {
    id: ElementId,
    checked: bool,
    title: Option<SharedString>,
    sub: Option<SharedString>,
    info: Option<AnyElement>,
    dense: bool,
    force: ForcedState,
    on_toggle: Option<Toggle>,
}

impl Checkbox {
    pub fn new(id: impl Into<ElementId>, checked: bool) -> Self {
        Checkbox {
            id: id.into(),
            checked,
            title: None,
            sub: None,
            info: None,
            dense: false,
            force: ForcedState::None,
            on_toggle: None,
        }
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// The faint second line under the title.
    pub fn subline(mut self, sub: impl Into<SharedString>) -> Self {
        self.sub = Some(sub.into());
        self
    }

    /// An element after the title, usually the ⓘ. Clicking it does not toggle the box.
    pub fn info(mut self, info: impl IntoElement) -> Self {
        self.info = Some(info.into_any_element());
        self
    }

    /// No row padding: the checkbox inside a dialog card.
    pub fn dense(mut self) -> Self {
        self.dense = true;
        self
    }

    pub fn force(mut self, force: ForcedState) -> Self {
        self.force = force;
        self
    }

    /// Called with the new state.
    pub fn on_toggle(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Checkbox {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = *chrome(cx);
        let focus = own_focus(&self.id, window, cx);
        let checked = self.checked;
        let hovered = self.force == ForcedState::Hover;
        // Unchecked it is an outline, quieter than a checked one (#531); checked it is filled as a
        // switch that is on.
        let (edge, edge_hover) = (t.text_faint, t.text);
        let (fill, tick, _) = t.switch_colors(true);
        let ringed = self.force == ForcedState::Focus || focus_visible(&focus, window);
        let click = self.on_toggle.clone();
        let key = self.on_toggle.clone();
        let own = focus.clone();
        let square = div()
            .flex_none()
            .mt(px(2.0))
            .size(px(BOX_SIDE))
            .rounded(crate::rpx(BOX_RADIUS))
            .border_1()
            .when(checked, |d| d.bg(hsla(fill)).border_color(hsla(fill)))
            .when(!checked, |d| d.border_color(hsla(if hovered { edge_hover } else { edge })))
            .relative()
            .when(ringed, |d| d.child(focus_ring(BOX_RADIUS, 1.0, &t)))
            .when(checked, |d| {
                d.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let o = bounds.origin;
                            let mut path = PathBuilder::stroke(px(2.0));
                            path.move_to(o + point(px(2.5), px(6.5)));
                            path.line_to(o + point(px(5.5), px(9.5)));
                            path.line_to(o + point(px(10.5), px(3.5)));
                            if let Ok(path) = path.build() {
                                window.paint_path(path, hsla(tick));
                            }
                        },
                    )
                    .size_full(),
                )
            });
        let text = div()
            .flex()
            .flex_col()
            .min_w(px(0.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text))
                    .children(self.title)
                    .children(self.info.map(|info| {
                        div().id("info").on_click(|_, _, cx| cx.stop_propagation()).child(info)
                    })),
            )
            .children(self.sub.map(|sub| {
                div()
                    .mt(px(1.0))
                    .text_size(px(tokens::UI_FONT_XS))
                    .line_height(gpui::relative(1.5))
                    .text_color(hsla(t.text_faint))
                    .child(sub)
            }));
        div()
            .id(self.id)
            .track_focus(&focus)
            .flex()
            .items_start()
            .gap(px(tokens::SPACE_SM))
            .when(!self.dense, |d| d.py(px(tokens::SPACE_SM)).px(px(tokens::SPACE_MD)))
            .font_family(ui_font())
            .line_height(gpui::relative(tokens::LINE_HEIGHT))
            .cursor_pointer()
            .group("chk")
            .on_click(move |_, window, cx| {
                if let Some(toggle) = &click {
                    toggle(&!checked, window, cx);
                }
            })
            // Only on the row itself: Space on the ⓘ inside bubbles up to here.
            .on_key_down(move |event, window, cx| {
                if is_press_key(event) && event.keystroke.key == "space" && own.is_focused(window) {
                    cx.stop_propagation();
                    if let Some(toggle) = &key {
                        toggle(&!checked, window, cx);
                    }
                }
            })
            .child(square.group_hover("chk", move |s| {
                if checked { s } else { s.border_color(hsla(edge_hover)) }
            }))
            .child(text)
    }
}
