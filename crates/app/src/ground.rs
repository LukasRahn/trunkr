//! Draws the active theme's ground where it is more than one colour (`trunkr_core::theme_ground`):
//! its colours, the lights in them and what is printed on it, under the whole window, around the
//! holes a page of the browser shows through, and in Settings. The pictures are made once, when
//! the theme is taken, and go when it goes; nothing here moves.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Bounds, ContentMask, Corners, Div, Hsla, Pixels, Point, RenderImage, Window,
    canvas, div, fill, linear_color_stop, linear_gradient, point, prelude::*, px, size,
};
use trunkr_core::browser_pane::around;
use trunkr_core::chrome::{ChromeTheme, Rgba};
use trunkr_core::layout::Rect;
use trunkr_core::oklab;
use trunkr_core::theme_ground::{self, PATTERN_UNDER_WORDS, PICTURE};
use trunkr_core::theme_style::{Fill, Light, Pattern, Print, Style};
use trunkr_ui::hsla;

/// A theme's ground, ready to draw.
pub struct Ground {
    colour: Rgba,
    fill: Option<Fill>,
    lights: Vec<Light>,
    /// The lights over the colours, with a rim of one texel.
    lit: Option<Arc<RenderImage>>,
    /// How wide and high that is without its rim.
    detail: (u32, u32),
    pattern: Option<Pattern>,
    /// The pattern as it is on each kind of screen a window was on: at how many pixels to one.
    printed: RefCell<Vec<(f32, Printed)>>,
}

struct Printed {
    wide: u32,
    head: Option<(u32, Arc<RenderImage>)>,
    tile: (u32, Arc<RenderImage>),
}

/// The lights' picture in a theme's tile.
const SMALL: (u32, u32) = (72, 45);

impl Ground {
    /// `style`'s ground over `chrome`'s; `None` when it is one colour. `before` is taken again when
    /// it is the same.
    pub fn of(
        chrome: &ChromeTheme,
        style: &Style,
        before: Option<Rc<Ground>>,
    ) -> Option<Rc<Ground>> {
        let same = |b: &Rc<Ground>| {
            (b.colour, &b.fill, &b.lights) == (chrome.ground, &style.ground, &style.light)
                && b.pattern == style.pattern
        };
        before.filter(same).or_else(|| Ground::made(chrome, style, PICTURE, style.pattern))
    }

    /// The same for a small picture of a window: less of the lights' detail, and the pattern as a
    /// window that far away shows it.
    pub fn small(chrome: &ChromeTheme, style: &Style) -> Option<Rc<Ground>> {
        let pattern = style.pattern.map(|pattern| {
            let pitch = (pattern.pitch * 0.4).max(3.0);
            let kind = match pattern.kind {
                Print::Dots { fade } => Print::Dots { fade: fade * 0.14 },
                lines => lines,
            };
            Pattern { kind, pitch, width: pitch * pattern.width / pattern.pitch, ..pattern }
        });
        Ground::made(chrome, style, SMALL, pattern)
    }

    fn made(
        chrome: &ChromeTheme,
        style: &Style,
        detail: (u32, u32),
        pattern: Option<Pattern>,
    ) -> Option<Rc<Ground>> {
        if style.ground.is_none() && style.light.is_empty() && pattern.is_none() {
            return None;
        }
        let lit = (!style.light.is_empty()).then(|| {
            let bytes = theme_ground::Ground::of(chrome, style).picture(detail);
            picture(detail.0 + 2, detail.1 + 2, bytes)
        });
        Some(Rc::new(Ground {
            colour: chrome.ground,
            fill: style.ground.clone(),
            lights: style.light.clone(),
            lit: lit.flatten(),
            detail,
            pattern,
            printed: RefCell::default(),
        }))
    }

    /// All of it over `area`.
    pub fn paint_all(&self, area: Bounds<Pixels>, corners: Corners<Pixels>, window: &mut Window) {
        let whole = [rect_of(area)];
        self.paint(area, corners, &whole, window);
        self.print(area, corners, &whole, window);
    }

    /// Its pictures go once no window draws them any more.
    pub fn let_go(&self, cx: &mut App) {
        let gone = self.pictures();
        cx.defer(move |cx| gone.into_iter().for_each(|picture| cx.drop_image(picture, None)));
    }

    fn pictures(&self) -> Vec<Arc<RenderImage>> {
        let printed = self.printed.borrow();
        let of = |p: &Printed| {
            p.head.iter().map(|(_, i)| i.clone()).chain([p.tile.1.clone()]).collect::<Vec<_>>()
        };
        self.lit.iter().cloned().chain(printed.iter().flat_map(|(_, p)| of(p))).collect()
    }

    /// Its colours and lights over `area`, whose corners are `corners`, in `parts` of it.
    fn paint(
        &self,
        area: Bounds<Pixels>,
        corners: Corners<Pixels>,
        parts: &[Rect],
        window: &mut Window,
    ) {
        for part in parts {
            inside(bounds_of(*part), window, |window| {
                if let Some(lit) = &self.lit {
                    // The rim lies outside `area`, so what lies beside the picture in its texture
                    // never shines in.
                    let (wide, high) = (self.detail.0 as f32, self.detail.1 as f32);
                    let rim = point(area.size.width / wide, area.size.height / high);
                    let whole = Bounds {
                        origin: area.origin - rim,
                        size: size(area.size.width + rim.x * 2.0, area.size.height + rim.y * 2.0),
                    };
                    let _ = window.paint_image(area, whole, corners, lit.clone(), 0, false);
                } else {
                    window.paint_quad(fill(area, hsla(self.colour)).corner_radii(corners));
                    if let Some(own) = &self.fill {
                        paint_fill(own, area, corners, window);
                    }
                }
            });
        }
    }

    /// The pattern over `area` from its top left corner on, a pixel of it to a pixel of the screen.
    fn print(
        &self,
        area: Bounds<Pixels>,
        corners: Corners<Pixels>,
        parts: &[Rect],
        window: &mut Window,
    ) {
        let Some(pattern) = &self.pattern else { return };
        let scale = window.scale_factor();
        let mut printed = self.printed.borrow_mut();
        let at = printed.iter().position(|(s, _)| *s == scale).unwrap_or_else(|| {
            printed.extend(Printed::new(pattern, scale).map(|p| (scale, p)));
            printed.len().saturating_sub(1)
        });
        let Some((_, printed)) = printed.get(at) else { return };
        // In the screen's pixels, whole ones.
        let (left, top) = (snap(area.left(), scale), snap(area.top(), scale));
        let (right, bottom) = (snap(area.right(), scale), snap(area.bottom(), scale));
        let logical = |v: f32| px(v / scale);
        let area = Bounds::from_corners(
            point(logical(left), logical(top)),
            point(logical(right), logical(bottom)),
        );
        for part in parts {
            inside(bounds_of(*part), window, |window| {
                let mut y = top;
                let mut head = printed.head.as_ref();
                while y < bottom {
                    let (high, image) = head.take().unwrap_or(&printed.tile);
                    let mut x = left;
                    while x < right {
                        let whole = Bounds {
                            origin: point(logical(x), logical(y)),
                            size: size(logical(printed.wide as f32), logical(*high as f32)),
                        };
                        let shown = whole.intersect(&area);
                        let round =
                            |here: bool, corner: Pixels| if here { corner } else { px(0.0) };
                        let (first, end) = (x == left, whole.right() >= area.right());
                        let (above, below) = (y == top, whole.bottom() >= area.bottom());
                        let corners = Corners {
                            top_left: round(first && above, corners.top_left),
                            top_right: round(end && above, corners.top_right),
                            bottom_left: round(first && below, corners.bottom_left),
                            bottom_right: round(end && below, corners.bottom_right),
                        };
                        let _ = window.paint_image(shown, whole, corners, image.clone(), 0, false);
                        x += printed.wide as f32;
                    }
                    y += *high as f32;
                }
            });
        }
    }
}

/// What `paint` paints shows in `area` alone, and nothing is painted where none of that shows: on
/// whole pixels a clip of no height is a line.
pub fn inside(area: Bounds<Pixels>, window: &mut Window, paint: impl FnOnce(&mut Window)) {
    if !window.content_mask().bounds.intersect(&area).is_empty() {
        window.with_content_mask(Some(ContentMask { bounds: area }), paint);
    }
}

/// `own` over `area` with its `corners`, as `trunkr_ui::fill_layer` lays it as an element.
pub fn paint_fill(own: &Fill, area: Bounds<Pixels>, corners: Corners<Pixels>, window: &mut Window) {
    paint_fill_of(own, area, (area, corners), window);
}

/// `own` over `area`, which is a part of `whole` with those corners: a bar at the top of a small
/// window is too low for the window's round corners.
pub fn paint_fill_of(
    own: &Fill,
    area: Bounds<Pixels>,
    (whole, corners): (Bounds<Pixels>, Corners<Pixels>),
    window: &mut Window,
) {
    let (across, stops) = match own {
        Fill::Colour(c) => {
            return inside(area, window, |window| {
                window.paint_quad(fill(whole, hsla(*c)).corner_radii(corners));
            });
        }
        Fill::Gradient { across, stops } => (*across, stops),
    };
    // Two colours a quad: each is all of `whole`, shown where its two are.
    let pieces = (stops.len() - 1) as f32;
    let angle = if across { 90.0 } else { 180.0 };
    let along = |x: Pixels, y: Pixels| {
        let (at, from, long) = match across {
            true => (x, whole.left(), whole.size.width),
            false => (y, whole.top(), whole.size.height),
        };
        (at - from) / long
    };
    for (i, pair) in stops.windows(2).enumerate() {
        let (from, to) = (i as f32 / pieces, (i + 1) as f32 / pieces);
        let at = |x: f32, y: f32| area.origin + point(area.size.width * x, area.size.height * y);
        let (a, b) =
            if across { (at(from, 0.0), at(to, 1.0)) } else { (at(0.0, from), at(1.0, to)) };
        let gradient = linear_gradient(
            angle,
            linear_color_stop(hsla(pair[0]), along(a.x, a.y)),
            linear_color_stop(hsla(pair[1]), along(b.x, b.y)),
        );
        inside(Bounds::from_corners(a, b), window, |window| {
            window.paint_quad(fill(whole, gradient).corner_radii(corners));
        });
    }
}

impl Printed {
    fn new(pattern: &Pattern, scale: f32) -> Option<Printed> {
        let made = theme_ground::printed(pattern, scale);
        let of = |(high, bytes)| Some((high, picture(made.wide, high, bytes)?));
        Some(Printed { wide: made.wide, head: made.head.and_then(of), tile: of(made.tile)? })
    }
}

/// Rows of blue, green, red and alpha as gpui draws them.
fn picture(wide: u32, high: u32, bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    let picture = image::RgbaImage::from_raw(wide, high, bytes)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
}

fn snap(v: Pixels, scale: f32) -> f32 {
    (f32::from(v) * scale).round()
}

fn rect_of(b: Bounds<Pixels>) -> Rect {
    let [x, y, w, h] = [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from);
    Rect { x, y, w, h }
}

fn bounds_of(r: Rect) -> Bounds<Pixels> {
    Bounds { origin: point(px(r.x), px(r.y)), size: size(px(r.w), px(r.h)) }
}

/// The active theme's ground as a layer under a part's content, with the part's own `corners`;
/// `None` when the part's one colour is all of it. `words`: it is read on, so the pattern steps
/// back. `holes`: where a page shows through the window.
pub fn layer(
    words: bool,
    corners: Corners<Pixels>,
    holes: Option<crate::browser_pane::Holes>,
    cx: &App,
) -> Option<Div> {
    let ground = cx.try_global::<crate::theme::ActiveTheme>()?.ground.clone()?;
    let parts = move |area: Bounds<Pixels>| -> Vec<Rect> {
        let holes = holes.as_ref().map(|holes| holes.borrow());
        let holes: Vec<Rect> = holes.iter().flat_map(|h| h.iter()).map(|h| rect_of(*h)).collect();
        around(rect_of(area), &holes)
    };
    let whole = || div().absolute().top_0().left_0().size_full();
    let (under, colours) = (parts.clone(), ground.clone());
    let colours = canvas(
        |_, _, _| {},
        move |area, _, window, _| colours.paint(area, corners, &under(area), window),
    );
    let print = ground.pattern.is_some().then(|| {
        let print = canvas(
            |_, _, _| {},
            move |area, _, window, _| ground.print(area, corners, &parts(area), window),
        );
        let share = if words { PATTERN_UNDER_WORDS } else { 1.0 };
        whole().opacity(share).debug_selector(|| "ground-print".into()).child(print.size_full())
    });
    let layer = whole().debug_selector(|| "ground-layer".into()).child(colours.size_full());
    Some(layer.children(print))
}

/// The active theme has a ground of its own ([`layer`]).
fn is_drawn(cx: &App) -> bool {
    cx.try_global::<crate::theme::ActiveTheme>().is_some_and(|theme| theme.ground.is_some())
}

/// A row on the ground under the pointer: a colour of its own would be a patch where the ground is
/// more than one.
pub fn hover(t: &ChromeTheme, cx: &App) -> Rgba {
    if is_drawn(cx) { t.hover_step() } else { t.hover_on(t.ground) }
}

/// The window's ground once more over a part of the window that lies on it, with all of its light and
/// its pattern where they are: for what fades from it. `None` as [`layer`].
pub fn cover(cx: &App) -> Option<impl IntoElement> {
    let ground = cx.try_global::<crate::theme::ActiveTheme>()?.ground.clone()?;
    let cover = canvas(
        |_, _, _| {},
        move |here, _, window, _| {
            let all = Bounds { origin: Default::default(), size: window.viewport_size() };
            let (square, parts) = (Corners::all(px(0.0)), [rect_of(here)]);
            ground.paint(all, square, &parts, window);
            ground.print(all, square, &parts, window);
        },
    );
    Some(cover.absolute().top_0().left_0().size_full())
}

/// The ground's colour at `at` in the window, its pattern aside: for the few pixels at a page's
/// round corner, where nothing of the ground is drawn. `None` over an image.
pub fn colour_at(at: Point<Pixels>, window: &Window, cx: &App) -> Option<Rgba> {
    let theme = cx.try_global::<crate::theme::ActiveTheme>()?;
    if theme.image.is_some() {
        return None;
    }
    let (whole, chrome) = (window.viewport_size(), &theme.palette.chrome);
    let own = theme_ground::Ground::of(chrome, &theme.style);
    Some(oklab::to_rgba(own.at(at.x / whole.width, at.y / whole.height)))
}

/// How far the pane in use shines: the room between two cards, so never onto the next one.
const SHINE: f32 = trunkr_core::window_layout::GAP;
/// How soft its light is: gone within that room, where it would else end in a hard edge. Twice this
/// far from a card a fiftieth of it is left.
const SHINE_BLUR: f32 = SHINE / 2.0;

/// `card`, of the pane in use with corners of `radius`, with the light the theme gives it on the
/// ground around it (`style.glow`). `open`: it may show a page through itself, so nothing is painted
/// under it.
pub fn shine(
    card: AnyElement,
    radius: Pixels,
    open: bool,
    t: &ChromeTheme,
    cx: &App,
) -> AnyElement {
    let Some(glow) = crate::theme::style(cx).glow.filter(|glow| *glow > 0.0) else { return card };
    let light = gpui::BoxShadow {
        color: hsla(t.border_active.with_alpha(glow * t.border_active.a)),
        offset: Default::default(),
        blur_radius: px(SHINE_BLUR),
        spread_radius: px(0.0),
        inset: false,
    };
    let light = canvas(
        |_, _, _| {},
        move |area, _, window, _| {
            let room = rect_of(area.dilate(px(SHINE)));
            let holes = if open { vec![rect_of(area)] } else { Vec::new() };
            for part in around(room, &holes) {
                inside(bounds_of(part), window, |window| {
                    window.paint_drop_shadows(
                        area,
                        Corners::all(radius),
                        std::slice::from_ref(&light),
                    );
                });
            }
        },
    );
    let light = light.absolute().top_0().left_0().size_full();
    let light = div().absolute().inset_0().debug_selector(|| "pane-shine".into()).child(light);
    div().relative().size_full().child(light).child(card).into_any_element()
}

/// What a page in the window (Home, the Library …) paints under itself: nothing, so the window's
/// ground goes on beneath it, but its one colour where a theme has an image there, which nobody
/// measured words on.
pub fn of_page(t: &ChromeTheme, cx: &App) -> Hsla {
    let image = crate::theme::background(cx).is_some();
    hsla(if image { t.ground } else { Rgba::hexa(0, 0.0) })
}

/// For a test: how round each thing painted in the lower corners of `at` is there.
#[cfg(test)]
pub fn lower_corners(at: Bounds<Pixels>, window: &Window) -> Vec<f32> {
    let scale = window.scale_factor();
    let near = |a: gpui::ScaledPixels, b: Pixels| (a.as_f32() / scale - b.as_f32()).abs() < 1.6;
    let quads = window.drawn_scene().quads.iter().filter(|q| !q.background.is_transparent());
    let low = quads.filter(|q| near(q.bounds.bottom(), at.bottom()));
    low.flat_map(|q| {
        let left = near(q.bounds.left(), at.left()).then_some(q.corner_radii.bottom_left);
        let right = near(q.bounds.right(), at.right()).then_some(q.corner_radii.bottom_right);
        [left, right].into_iter().flatten().map(|r| r.as_f32() / scale)
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, TestAppContext, relative};

    /// A fill of three colours, twice as high as the room it shows in.
    struct Cut;

    impl Render for Cut {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let stops = [0xff0000, 0x00ff00, 0x0000ff].map(Rgba::hex).to_vec();
            let own = Fill::Gradient { across: false, stops };
            let paint = move |area: Bounds<Pixels>, _: (), window: &mut Window, _: &mut App| {
                paint_fill(&own, area, Corners::default(), window);
            };
            let high = canvas(|_, _, _| (), paint).absolute().w_full().h(relative(2.4));
            div().size_full().child(div().h(px(50.3)).relative().overflow_hidden().child(high))
        }
    }

    /// WHEN a part of a fill is scrolled out of its room THEN no line of it shows outside.
    #[gpui::test]
    fn what_is_out_of_sight_leaves_no_line(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Cut);
        cx.run_until_parked();
        cx.update(|window, _| {
            let scale = window.scale_factor();
            let ends = |q: &gpui::Quad| {
                let clip = q.content_mask.bounds;
                (clip.origin.y + clip.size.height).0 / scale
            };
            let ends: Vec<f32> = window.drawn_scene().quads.iter().map(ends).collect();
            assert!(!ends.is_empty() && ends.iter().all(|end| *end <= 51.0), "{ends:?}");
        });
    }
}
