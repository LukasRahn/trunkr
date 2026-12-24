//! A checkbox row as in Electron's settings (`.chk`): the box, a title, an optional sub-line and
//! an optional ⓘ. Electron leaves the box to Chromium; it is drawn here to match that look.

use std::rc::Rc;

use gpui::{
    AnyElement, App, ElementId, PathBuilder, SharedString, Window, canvas, div, point, prelude::*,
    px,
};
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};

use crate::button::{is_press_key, own_focus};
use crate::{ForcedState, chrome, focus_ring, focus_visible, hsla, ui_font};

type Toggle = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// Chromium's unchecked box on a page without `color-scheme`: white with a grey border.
const BOX_FILL: Rgba = Rgba::hex(0xffffff);
const BOX_BORDER: Rgba = Rgba::hex(0x767676);
const BOX_BORDER_HOVER: Rgba = Rgba::hex(0x4f4f4f);
const BOX_SIDE: f32 = 15.0;

/// An unchecked box's fill, border and border under the pointer. Chromium's white box in a light
/// theme; in a dark one it was the brightest thing on its row, louder than a checked box (#531),
/// so there it is see-through with a border in `text_dim` (3:1 or more on `bg` and `bg_elev`).
fn unchecked_look(t: &ChromeTheme) -> (Rgba, Rgba, Rgba) {
    let sum = |c: Rgba| u32::from(c.r) + u32::from(c.g) + u32::from(c.b);
    if sum(t.bg) < sum(t.text) {
        (Rgba::hexa(0, 0.0), t.text_dim, t.text)
    } else {
        (BOX_FILL, BOX_BORDER, BOX_BORDER_HOVER)
    }
}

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

    /// No row padding: the checkbox inside a dialog card (`.confirm-card .chk`).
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
        let (fill, edge, edge_hover) = unchecked_look(&t);
        let tick = t.accent_contrast;
        let ringed = self.force == ForcedState::Focus || focus_visible(&focus, window);
        let click = self.on_toggle.clone();
        let key = self.on_toggle.clone();
        let own = focus.clone();
        let square = div()
            .flex_none()
            .mt(px(2.0))
            .size(px(BOX_SIDE))
            .rounded(crate::rpx(2.0))
            .border_1()
            .when(checked, |d| d.bg(hsla(t.accent)).border_color(hsla(t.accent)))
            .when(!checked, |d| {
                d.bg(hsla(fill)).border_color(hsla(if hovered { edge_hover } else { edge }))
            })
            .relative()
            .when(ringed, |d| d.child(focus_ring(2.0, 1.0, &t)))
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
            .gap(px(10.0))
            .when(!self.dense, |d| d.py(px(10.0)).px(px(14.0)))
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

#[cfg(test)]
mod tests {
    use manifold_core::contrast::{contrast_ratio, relative_luminance};
    use manifold_core::palette::{Rgb, ThemeId};

    use super::{BOX_FILL, unchecked_look};

    #[test]
    fn an_unchecked_box_is_quiet_in_dark_themes_and_white_in_light_ones() {
        let lum =
            |c: manifold_core::chrome::Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
        for id in ThemeId::ALL {
            let t = id.chrome();
            let (fill, edge, _) = unchecked_look(t);
            let light = matches!(id, ThemeId::Light | ThemeId::SolarizedLight);
            assert_eq!(fill == BOX_FILL, light, "{}", id.id());
            if !light {
                assert_eq!(fill.a, 0.0, "{}", id.id());
                for bg in [t.bg, t.bg_elev] {
                    let ratio = contrast_ratio(lum(edge), lum(bg));
                    assert!(ratio >= 3.0, "{} border {ratio:.2}", id.id());
                }
            }
        }
    }
}
