//! A layout's look drawn (#1022, `manifold_core::layout_look`): a node's background, border,
//! corners, shadow and padding round what it draws, the panes' frames, and the window's blur.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    BoxShadow, Corners, Div, Image, ImageFormat, ObjectFit, WindowBackgroundAppearance, div, img,
    linear_color_stop, linear_gradient, point, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, Rgba};
use manifold_core::layout;
use manifold_core::layout_look::{
    Frame, Look, PANE_GAP, Paint, Shadow, THEME_IS_PICKED, frame_of, frame_with_theme, right_angle,
};
use manifold_core::theme_style::{Background, Fill, Fit};
use manifold_ui::{fill_layer, hsla};

/// A layer under a part that paints `paint` over all of it, its corners `radius`.
pub(super) fn paint_layer(paint: &Paint, radius: f32) -> Div {
    let corners = Corners::all(px(radius));
    match paint {
        Paint::Image(bg) => {
            let layer = div().absolute().top_0().left_0().size_full().overflow_hidden();
            let layer = layer.rounded(px(radius));
            let Some(image) = picture(bg) else { return layer };
            let fit = if bg.fit == Fit::Contain { ObjectFit::Contain } else { ObjectFit::Cover };
            crate::theme::mark_drawn(&image);
            layer.child(img(image).size_full().object_fit(fit))
        }
        Paint::Colour(c) => fill_layer(&Fill::Colour(*c), corners),
        Paint::Gradient { angle, stops } => match right_angle(*angle) {
            // gpui draws two stops a quad: more are segments along a side, as a theme's fill.
            Some(quarter) => {
                let (across, back) = match quarter {
                    0 => (false, true),
                    1 => (true, false),
                    2 => (false, false),
                    _ => (true, true),
                };
                let mut stops = stops.clone();
                if back {
                    stops.reverse();
                }
                fill_layer(&Fill::Gradient { across, stops }, corners)
            }
            // Only two colours read at another angle.
            None => div().absolute().top_0().left_0().size_full().rounded(px(radius)).bg(
                linear_gradient(
                    *angle,
                    linear_color_stop(hsla(stops[0]), 0.0),
                    linear_color_stop(hsla(stops[stops.len() - 1]), 1.0),
                ),
            ),
        },
    }
}

/// A picture by file name, with the bytes it was made of.
type Made = HashMap<String, (Arc<[u8]>, Arc<Image>)>;

thread_local! {
    /// A layout's pictures as gpui draws them, by file name, with the bytes each was made of: made
    /// again only when the layout read new bytes.
    static PICTURES: RefCell<Made> = RefCell::default();
}

/// The picture `bg` names, from the bytes the layout's read checked; `None` before that.
// shortcut: a replaced picture's decoded image stays in gpui's cache for the run; free it as
// `theme::free_images` does if layouts change pictures often.
fn picture(bg: &Background) -> Option<Arc<Image>> {
    let bytes = bg.bytes.as_ref()?.0.clone();
    PICTURES.with_borrow_mut(|pictures| {
        if let Some((made_of, image)) = pictures.get(&bg.file)
            && Arc::ptr_eq(made_of, &bytes)
        {
            return Some(image.clone());
        }
        let format = if image::guess_format(&bytes).ok()? == image::ImageFormat::Jpeg {
            ImageFormat::Jpeg
        } else {
            ImageFormat::Png
        };
        let image = Arc::new(Image::from_bytes(format, bytes.to_vec()));
        pictures.insert(bg.file.clone(), (bytes, image.clone()));
        Some(image)
    })
}

/// Whether `look` draws anything round a part.
pub(super) fn dresses(look: &Look) -> bool {
    look.background.is_some()
        || look.border.is_some_and(|b| b.width > 0.0)
        || look.radius.is_some()
        || look.shadow.is_some_and(|s| s.shows())
        || look.padding.is_some()
}

/// The room `look` takes inside a part's edge, on each side: its padding and its border.
pub(super) fn inset(look: &Look) -> f32 {
    look.padding.unwrap_or(0.0) + look.border.map_or(0.0, |b| b.width)
}

/// `area` inside what `look` draws round it: the background under it, the border, the corners,
/// the shadow and the padding. `name` names the background's layer for the tests
/// (`look-bg-<name>`). Nothing of it: `area` as it is.
pub(super) fn dress(area: Div, look: &Look, t: &ChromeTheme, name: Option<String>) -> Div {
    if !dresses(look) {
        return area;
    }
    let mut outer = div().relative().flex().flex_col();
    if let Some(r) = look.radius {
        outer = outer.rounded(px(r));
    }
    let border = look.border.filter(|b| b.width > 0.0);
    if let Some(b) = border {
        outer = outer.border(px(b.width)).border_color(hsla(b.colour.unwrap_or(t.border)));
    }
    if let Some(s) = look.shadow.filter(Shadow::shows) {
        outer = outer.shadow(vec![shadow(s)]);
    }
    if let Some(p) = look.padding {
        outer = outer.p(px(p));
    }
    if let Some(paint) = &look.background {
        let inner = (look.radius.unwrap_or(0.0) - border.map_or(0.0, |b| b.width)).max(0.0);
        let layer = paint_layer(paint, inner);
        outer = outer.child(match name.clone() {
            Some(name) => layer.debug_selector(move || format!("look-bg-{name}")),
            None => layer,
        });
    }
    let area = area.flex_1().min_w(px(0.0)).min_h(px(0.0));
    outer.child(match name {
        Some(name) => area.debug_selector(move || format!("look-in-{name}")),
        None => area,
    })
}

fn shadow(s: Shadow) -> BoxShadow {
    BoxShadow {
        color: hsla(s.colour),
        offset: point(px(0.0), px(s.y)),
        blur_radius: px(s.blur),
        spread_radius: px(0.0),
        inset: false,
    }
}

/// The line in the middle of a gap `gap` wide (`row`: a vertical one), in `colour`.
pub(super) fn divider_line(colour: Rgba, row: bool, gap: f32) -> Div {
    let at = px((gap - 1.0).max(0.0) / 2.0);
    let line = div().absolute().bg(hsla(colour)).debug_selector(|| "look-divider".into());
    if row {
        line.top_0().bottom_0().left(at).w(px(1.0))
    } else {
        line.left_0().right_0().top(at).h(px(1.0))
    }
}

/// How the window's ground lets the desktop through: a page's holes need it transparent, a
/// layout's `windowBlur` blurred, else opaque.
pub(super) fn appearance(see_through: bool, blur: bool) -> WindowBackgroundAppearance {
    if see_through {
        WindowBackgroundAppearance::Transparent
    } else if blur {
        WindowBackgroundAppearance::Blurred
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

impl super::Workspace {
    /// How the active tab's panes are framed now (#1022): the layout's `frame` as the theme
    /// leaves it, and a lone pane (one maximized too) without one where the layout says so.
    pub(super) fn pane_frame(&self, cx: &gpui::App) -> Frame {
        let style = crate::theme::style(cx);
        let frame = frame_with_theme(self.layout.frame.clone(), style, THEME_IS_PICKED);
        let panes = match self.maximized_in_tab() {
            Some(_) => 1,
            None if self.tabs.count() == 0 => 0,
            None => layout::panes(self.tabs.active()).len(),
        };
        frame_of(&frame, panes)
    }

    /// The room between two panes: the layout's frame's `gap`, else today's.
    pub(super) fn pane_gap(&self) -> f32 {
        self.layout.frame.gap.unwrap_or(PANE_GAP)
    }

    /// The layer pane `id`'s frame paints under its card (#1022), if its `background` is set.
    /// None under a browser pane: its page lies under what the window paints.
    pub(super) fn frame_paint(&self, id: layout::PaneId, cx: &gpui::App) -> Option<Div> {
        if self.is_browser(id) {
            return None;
        }
        let frame = self.pane_frame(cx);
        let paint = frame.background.as_ref()?;
        let radius = f32::from(manifold_ui::inner_rpx(super::CARD_RADIUS));
        Some(paint_layer(paint, radius).debug_selector(move || format!("pane-frame-bg-{id}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1022: a layout's `windowBlur` asks for the blurred window, a page's holes still win.
    #[test]
    fn window_blur_asks_for_a_blurred_window() {
        assert_eq!(appearance(false, true), WindowBackgroundAppearance::Blurred);
        assert_eq!(appearance(false, false), WindowBackgroundAppearance::Opaque);
        assert_eq!(appearance(true, true), WindowBackgroundAppearance::Transparent);
    }
}
