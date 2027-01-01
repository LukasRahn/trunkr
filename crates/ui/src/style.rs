//! A theme's shapes (#997, `trunkr_core::theme_style`): how much every corner is scaled, the
//! width of the main lines and the UI's font, set by the app when a theme is shown, and the
//! layer that paints a part's fill (a colour or a gradient). Kept per thread: gpui draws on one,
//! and each test's window has its own.

use std::cell::Cell;

use gpui::{
    AnyElement, App, Bounds, Corners, Div, Element, ElementId, GlobalElementId, InspectorElementId,
    LayoutId, Pixels, Window, div, linear_color_stop, linear_gradient, prelude::*, px,
};
use trunkr_core::chrome::{BACKDROP, Rgba};
use trunkr_core::theme_style::{Fill, Style};

use crate::theme::hsla;

thread_local! {
    static RADIUS_SCALE: Cell<f32> = const { Cell::new(1.0) };
    static LINE: Cell<f32> = const { Cell::new(1.0) };
    static FONT: Cell<Option<&'static str>> = const { Cell::new(None) };
    /// The font of a question ([`in_plain_font`]): `None` is the default one.
    static ASKING: Cell<Option<&'static str>> = const { Cell::new(None) };
    static SHADOW: Cell<Rgba> = const { Cell::new(BLACK) };
}

const BLACK: Rgba = Rgba::hex(0);

/// Takes `style`'s shapes and its shadows' colour; `font` is its font as this computer spells it
/// (`installed_font`), `None` when it has none (the default font shows). Questions are in the default
/// font until [`ask_in_own_font`] says otherwise.
pub fn set_style(style: &Style, font: Option<&'static str>) {
    ASKING.set(None);
    RADIUS_SCALE.set(style.radius_scale());
    LINE.set(style.border_width.unwrap_or(1.0));
    FONT.set(font);
    SHADOW.set(style.shadow.unwrap_or(BLACK));
}

/// Whether questions are in the font [`set_style`] took too: under a theme the app ships, whose font
/// is known to read.
pub fn ask_in_own_font(own: bool) {
    ASKING.set(FONT.get().filter(|_| own));
}

/// The colour of every shadow (`style.shadow`, else black), opaque.
pub fn shadow_colour() -> Rgba {
    SHADOW.get()
}

/// What lies over the window behind a dialog, a question or Settings: the shadows' colour, half
/// clear in every theme.
pub fn backdrop() -> Rgba {
    SHADOW.get().with_alpha(BACKDROP.a)
}

/// A corner radius of `r` pixels as the theme scales it (`style.radius`; `0`: square).
pub fn rpx(r: f32) -> Pixels {
    px(r * RADIUS_SCALE.get())
}

/// The radius of a corner just inside a line round a part of radius `r`: the part's own less the
/// line, so a fill or a header never paints over the line's corner.
pub fn inner_rpx(r: f32) -> Pixels {
    (rpx(r) - line()).max(px(0.0))
}

/// The width of the lines around panes, cards and dialogs (`style.borderWidth`, else 1).
pub fn line() -> Pixels {
    px(LINE.get())
}

/// The theme's own font, if it set one this computer has.
pub(crate) fn font_override() -> Option<&'static str> {
    FONT.get()
}

/// Runs `f` with the default UI font, whatever a theme file sets (#997): what builds a question's
/// card, so it cannot make the words of a yes unreadable (as `asking_chrome` keeps its colours). Only
/// a theme the app ships keeps its own ([`ask_in_own_font`]).
/// Building blocks inside the card pick their font later, while it is laid out: wrap
/// the card in [`plain_font`] too.
pub fn in_plain_font<R>(f: impl FnOnce() -> R) -> R {
    let own = FONT.replace(ASKING.get());
    let out = f();
    FONT.set(own);
    out
}

/// `child` laid out, prepainted and painted with the default UI font (see [`in_plain_font`]):
/// a button, a field or a view inside it renders then, not when the card was built.
pub fn plain_font(child: impl IntoElement) -> PlainFont {
    PlainFont(child.into_any_element())
}

/// See [`plain_font`].
pub struct PlainFont(AnyElement);

impl IntoElement for PlainFont {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for PlainFont {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (in_plain_font(|| self.0.request_layout(window, cx)), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        in_plain_font(|| self.0.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        in_plain_font(|| self.0.paint(window, cx));
    }
}

/// A layer under a part's content that paints `fill` over the whole part: put it first among
/// the part's children, the part `relative()`. `corners` are the part's own: gpui clips to a
/// rectangle only, so the layer and its segments round them themselves.
pub fn fill_layer(fill: &Fill, corners: Corners<Pixels>) -> Div {
    let layer = rounded(div().absolute().top_0().left_0().size_full(), corners);
    match fill {
        Fill::Colour(c) => layer.bg(hsla(*c)),
        Fill::Gradient { across, stops } => {
            // gpui draws two stops a quad: a gradient of more is that many segments side by side,
            // the first and the last with the part's corners at their ends.
            let angle = if *across { 90.0 } else { 180.0 };
            let last = stops.len() - 2;
            let zero = px(0.0);
            let parts = stops.windows(2).enumerate().map(|(i, pair)| {
                let (first, end) = (i == 0, i == last);
                let keep = |at_start: bool, c: Pixels| if at_start { c } else { zero };
                let own = if *across {
                    Corners {
                        top_left: keep(first, corners.top_left),
                        bottom_left: keep(first, corners.bottom_left),
                        top_right: keep(end, corners.top_right),
                        bottom_right: keep(end, corners.bottom_right),
                    }
                } else {
                    Corners {
                        top_left: keep(first, corners.top_left),
                        top_right: keep(first, corners.top_right),
                        bottom_left: keep(end, corners.bottom_left),
                        bottom_right: keep(end, corners.bottom_right),
                    }
                };
                let part = rounded(div().flex_1(), own).bg(linear_gradient(
                    angle,
                    linear_color_stop(hsla(pair[0]), 0.0),
                    linear_color_stop(hsla(pair[1]), 1.0),
                ));
                if *across { part.h_full() } else { part.w_full() }
            });
            layer.flex().when(!*across, |d| d.flex_col()).children(parts)
        }
    }
}

fn rounded(d: Div, c: Corners<Pixels>) -> Div {
    d.rounded_tl(c.top_left)
        .rounded_tr(c.top_right)
        .rounded_bl(c.bottom_left)
        .rounded_br(c.bottom_right)
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::theme_style::Style;

    #[test]
    fn corners_and_lines_follow_the_style_and_go_back_without_one() {
        let square = Style { radius: Some(0.0), border_width: Some(3.0), ..Style::default() };
        set_style(&square, Some("Tahoma"));
        assert_eq!((rpx(8.0), line(), font_override()), (px(0.0), px(3.0), Some("Tahoma")));
        let round = Style { radius: Some(20.0), ..Style::default() };
        set_style(&round, None);
        assert_eq!(rpx(8.0), px(16.0));
        set_style(&Style::default(), None);
        assert_eq!((rpx(8.0), line(), font_override()), (px(8.0), px(1.0), None));
        // Its shadows, and the veil behind a dialog as clear as ever.
        assert_eq!(backdrop(), BACKDROP);
        let blue = Style { shadow: Some(Rgba::hex(0x1d2d4c)), ..Style::default() };
        set_style(&blue, None);
        assert_eq!(backdrop(), Rgba::hexa(0x1d2d4c, 0.5));
        let tip = crate::shadow(trunkr_core::chrome::tokens::SHADOW_TIP).color;
        assert_eq!(tip, hsla(Rgba::hexa(0x1d2d4c, tip.a)));
        set_style(&Style::default(), None);
    }

    /// Notes the font a building block picks where it renders: while laid out.
    #[derive(IntoElement)]
    struct Probe(std::rc::Rc<Cell<Option<&'static str>>>);

    impl RenderOnce for Probe {
        fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
            self.0.set(Some(crate::ui_font()));
            div()
        }
    }

    struct Card {
        plain: std::rc::Rc<Cell<Option<&'static str>>>,
        themed: std::rc::Rc<Cell<Option<&'static str>>>,
    }

    impl Render for Card {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().child(plain_font(Probe(self.plain.clone()))).child(Probe(self.themed.clone()))
        }
    }

    /// #997: a question's card picks the default font, built or laid out, whatever the theme
    /// sets; beside it the theme's own shows.
    #[gpui::test]
    fn a_question_keeps_the_default_font(cx: &mut gpui::TestAppContext) {
        let themed = Style { font: vec!["Wingdings".into()], ..Style::default() };
        set_style(&themed, Some("Wingdings"));
        let base = in_plain_font(crate::ui_font);
        assert_ne!(base, "Wingdings");
        assert_eq!(crate::ui_font(), "Wingdings");
        let (plain, themed) = (Default::default(), Default::default());
        let (_, cx) = cx.add_window_view(|_, _| Card {
            plain: Clone::clone(&plain),
            themed: Clone::clone(&themed),
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        // Under a theme the app ships it is in that one's.
        ask_in_own_font(true);
        assert_eq!((in_plain_font(crate::ui_font), crate::ui_font()), ("Wingdings", "Wingdings"));
        set_style(&Style::default(), None);
        assert_eq!(plain.get(), Some(base));
        assert_eq!(themed.get(), Some("Wingdings"));
    }
}
