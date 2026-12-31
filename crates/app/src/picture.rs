//! A picture of a file looked at large: in Files, and before and after in a diff. It is decoded once
//! off the UI's thread, fits its room, and comes nearer with the wheel, + and a double-click
//! ([`Zoom`], the chat's viewer's too).
//!
//! What a project brings along is read with care: a decoder works on a stack of its own within
//! limits, and an SVG draws nothing but itself.

use std::io::Cursor;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Corners, DevicePixels, Div, Entity, Hsla,
    Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, RenderImage,
    ScrollWheelEvent, Stateful, SvgRenderer, SvgSize, Window, canvas, div, fill, point, prelude::*,
    px, size,
};
use image::{DynamicImage, Frame, ImageDecoder as _, ImageFormat, ImageReader, RgbaImage};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::contrast::{contrast_ratio, relative_luminance};
use trunkr_core::file_kind::ending;
use trunkr_core::palette::Rgb;
use trunkr_core::pasted_images::MAX_PASTED_IMAGE_PIXELS;
use trunkr_core::project_picture::{Ground, svg_alone};
use trunkr_core::sftp::format_size;
use trunkr_ui::{IconButton, IconKind, Pressed, Tip, hsla};

use crate::doc_head::OnPress;
use crate::icons;

/// A file larger than this is not read.
pub(crate) const MAX_BYTES: u64 = 40_000_000;
/// The longer side of what is drawn: a graphics card takes no larger one everywhere, and nobody
/// sees more.
const DRAWN: u32 = 8192;
/// The same among many files, where a picture gets a few lines of room.
const SMALL: u32 = 1024;
/// The longer side an SVG is drawn with.
const SVG: f32 = 2048.0;
/// The closest look, as a part of the picture's own size.
const CLOSEST: f32 = 8.0;
/// How a small picture may be looked at closer still: an icon's pixels.
const CLOSEST_SIDE: f32 = 2048.0;

/// Whether the file `name` is a picture by its ending; an SVG is one that can be written too.
pub(crate) fn is_picture(name: &str) -> bool {
    matches!(
        ending(name).as_str(),
        "png" | "jpg" | "jpeg" | "jfif" | "gif" | "webp" | "bmp" | "ico" | "tif" | "tiff" | "avif"
    )
}

pub(crate) fn is_svg(name: &str) -> bool {
    ending(name) == "svg"
}

/// `work` on a stack of its own: a broken picture that brings the decoder down is no picture, and
/// the app runs on.
pub(crate) fn apart<T: Send + 'static>(
    work: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    let thread = std::thread::Builder::new().name("picture".into()).stack_size(8 * 1024 * 1024);
    thread.spawn(work).ok()?.join().ok()?
}

/// A picture ready to be drawn.
#[derive(Clone)]
pub(crate) struct Picture {
    drawn: Arc<RenderImage>,
    /// Its own size, and how long its file is.
    pub width: u32,
    pub height: u32,
    bytes: u64,
    /// How light it is where it is seen through: it may need a ground of its own.
    light: Option<f64>,
    /// It has no size of its own.
    vector: bool,
}

impl Picture {
    /// The picture `bytes`; `None`: none this app draws. Takes its time: not on the UI's thread.
    pub(crate) fn of(bytes: Vec<u8>, svg: SvgRenderer) -> Option<Picture> {
        Self::within(DRAWN, bytes, svg)
    }

    /// [`Self::of`], drawn from no more than `side` pixels a side: among others it is never large.
    pub(crate) fn within(side: u32, bytes: Vec<u8>, svg: SvgRenderer) -> Option<Picture> {
        apart(move || match svg_alone(&bytes) {
            Some(text) => Self::vector(&text, bytes.len() as u64, &svg),
            None => Self::pixels(&bytes, side),
        })
    }

    /// [`Self::within`], of one that is no drawing. `small`: it is one of many.
    pub(crate) fn raster(bytes: Vec<u8>, small: bool) -> Option<Picture> {
        apart(move || Self::pixels(&bytes, if small { SMALL } else { DRAWN }))
    }

    fn vector(text: &str, bytes: u64, svg: &SvgRenderer) -> Option<Picture> {
        let parsed = svg.parse_svg(text.as_bytes()).ok()?;
        let draw = |wide: f32| {
            let side = DevicePixels(wide.max(1.0) as i32);
            svg.render_parsed(&parsed, SvgSize::Size(size(side, side))).ok()
        };
        // It is drawn by its width alone: a small one says how much taller it is.
        let tall = draw(256.0).map_or(1.0, |small| small.size(0).height.0 as f32 / 256.0);
        let drawn = draw(SVG / tall.max(1.0))?;
        let drawn = match Arc::try_unwrap(drawn) {
            Ok(drawn) => drawn,
            Err(_) => return None,
        };
        let (own, light) = (drawn.size(0), light(drawn.as_bytes(0)?));
        let (width, height) = (own.width.0.max(1) as u32, own.height.0.max(1) as u32);
        Some(Picture { drawn: Arc::new(drawn), width, height, bytes, light, vector: true })
    }

    fn pixels(bytes: &[u8], side: u32) -> Option<Picture> {
        let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
        let known = [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::Gif,
            ImageFormat::WebP,
            ImageFormat::Bmp,
            ImageFormat::Ico,
            ImageFormat::Tiff,
        ];
        if !known.contains(&reader.format()?) {
            return None;
        }
        let mut decoder = reader.into_decoder().ok()?;
        let (width, height) = decoder.dimensions();
        if width == 0
            || height == 0
            || u64::from(width) * u64::from(height) > MAX_PASTED_IMAGE_PIXELS
        {
            return None;
        }
        let turned = decoder.orientation().ok();
        // Of one that moves this is its first frame.
        let mut picture = DynamicImage::from_decoder(decoder).ok()?;
        if let Some(turned) = turned {
            picture.apply_orientation(turned);
        }
        let (width, height) = (picture.width(), picture.height());
        if width.max(height) > side {
            picture = picture.thumbnail(side, side);
        }
        let mut pixels: RgbaImage = picture.into_rgba8();
        // As gpui wants them.
        pixels.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
        let light = light(pixels.as_raw());
        let drawn = Arc::new(RenderImage::new(vec![Frame::new(pixels)]));
        Some(Picture { drawn, width, height, bytes: bytes.len() as u64, light, vector: false })
    }

    /// "1280 × 800 · 214 KB".
    pub(crate) fn words(&self) -> String {
        let bytes = format_size(self.bytes as f64);
        match self.vector {
            true => bytes,
            false => format!("{} \u{d7} {} \u{b7} {bytes}", self.width, self.height),
        }
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Frees it once no window draws it any more.
    pub(crate) fn let_go(&self, cx: &mut App) {
        let gone = self.drawn.clone();
        cx.defer(move |cx| cx.drop_image(gone, None));
    }

    /// The size it fits into `room` with, as a part of its own: never larger than it is.
    pub(crate) fn fits(&self, room: gpui::Size<Pixels>) -> f32 {
        let (w, h) = (f32::from(room.width), f32::from(room.height));
        (w / self.width as f32).min(h / self.height as f32).clamp(0.01, 1.0)
    }

    /// What 100 % of it is: its own size, and for a drawing, which has none, all of it in `room`.
    pub(crate) fn whole(&self, room: gpui::Size<Pixels>) -> f32 {
        if self.vector { self.fits(room) } else { 1.0 }
    }

    /// What it is drawn on where the paper `on` would swallow it.
    fn ground(&self, on: Rgba) -> Option<Hsla> {
        let light = self.light?;
        let paper = relative_luminance(Rgb { r: on.r, g: on.g, b: on.b });
        if contrast_ratio(light, paper) >= 2.0 {
            return None;
        }
        Some(hsla(if light > 0.475 { Ground::DARK } else { Rgba::hex(0xffffff) }))
    }

    /// Draws it in the middle of `room`, as `zoom` has it.
    pub(crate) fn paint(
        &self,
        room: Bounds<Pixels>,
        zoom: &Zoom,
        t: &ChromeTheme,
        window: &mut Window,
    ) {
        let by = zoom.by.unwrap_or_else(|| self.fits(room.size));
        let (w, h) = (px(self.width as f32 * by), px(self.height as f32 * by));
        let middle = room.center() + zoom.moved;
        let at = Bounds { origin: middle - point(w / 2.0, h / 2.0), size: size(w, h) };
        let none = Corners::default();
        if let Some(ground) = self.ground(t.bg) {
            let edge = px(tokens::SPACE_MD);
            let around = Bounds {
                origin: at.origin - point(edge, edge),
                size: size(w + edge * 2.0, h + edge * 2.0),
            };
            let corner = trunkr_ui::rpx(tokens::RADIUS_SM);
            window.paint_quad(fill(around.intersect(&room), ground).corner_radii(corner));
        }
        let _ = window.paint_image(room, at, none, self.drawn.clone(), 0, false);
    }
}

/// How light a picture is where it does not cover its place: the mean of what is seen, as
/// [`relative_luminance`] has it. `None`: it covers it. From BGRA pixels.
fn light(pixels: &[u8]) -> Option<f64> {
    let (mut covered, mut light, mut all) = (0.0, 0.0, 0.0);
    // Every pixel of an icon, and enough of a photo.
    let step = (pixels.len() / 4 / 250_000).max(1);
    for pixel in pixels.as_chunks::<4>().0.iter().step_by(step) {
        let alpha = f64::from(pixel[3]) / 255.0;
        all += 1.0;
        covered += alpha;
        light += alpha * relative_luminance(Rgb { r: pixel[2], g: pixel[1], b: pixel[0] });
    }
    (covered > 0.0 && covered < 0.98 * all).then(|| light / covered)
}

/// How near a picture is looked at, and what of it.
#[derive(Clone, Default)]
pub(crate) struct Zoom {
    /// A part of its own size; `None`: as it fits.
    pub by: Option<f32>,
    pub moved: Point<Pixels>,
    held: Option<Point<Pixels>>,
}

/// What a picture stands in for the one who looks: the size it fits there with, and the middle of
/// the room.
pub(crate) struct Room {
    pub fit: f32,
    pub middle: Point<Pixels>,
    /// The longer side of the picture.
    pub side: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Step {
    /// By so much, what lies there (from the middle) staying where it is.
    By(f32, Point<Pixels>),
    Fit,
}

impl Step {
    pub(crate) const NEARER: Step = Step::By(1.25, Point { x: Pixels::ZERO, y: Pixels::ZERO });
    pub(crate) const FARTHER: Step = Step::By(0.8, Point { x: Pixels::ZERO, y: Pixels::ZERO });

    /// What a key does with a picture.
    pub(crate) fn of(k: &Keystroke) -> Option<Step> {
        let m = k.modifiers;
        if m.control || m.alt || m.platform || m.function {
            return None;
        }
        match k.key.as_str() {
            "+" | "=" => Some(Step::NEARER),
            "-" => Some(Step::FARTHER),
            "0" => Some(Step::Fit),
            _ => None,
        }
    }
}

impl Zoom {
    pub(crate) fn step(&mut self, step: Step, room: &Room) {
        let Step::By(by, at) = step else { return *self = Zoom::default() };
        let was = self.by.unwrap_or(room.fit);
        let closest = CLOSEST.max(CLOSEST_SIDE / room.side.max(1.0));
        let now = (was * by).clamp(room.fit.min(1.0), closest);
        if (now - room.fit).abs() < 0.001 {
            return *self = Zoom { held: self.held, ..Zoom::default() };
        }
        let keep = |m: Pixels, at: Pixels| at - (at - m) * (now / was);
        self.moved = point(keep(self.moved.x, at.x), keep(self.moved.y, at.y));
        self.by = Some(now);
    }

    /// A double-click: its own size, or back to all of it.
    fn twice(&mut self, room: &Room) {
        match self.by {
            None if room.fit < 1.0 => self.step(Step::By(1.0 / room.fit, Point::default()), room),
            None => self.step(Step::By(2.0, Point::default()), room),
            Some(_) => self.step(Step::Fit, room),
        }
    }

    /// `whole`: what 100 % is.
    fn label(&self, whole: f32) -> String {
        self.by.map_or_else(|| "Fit".to_owned(), |by| format!("{:.0} %", by / whole * 100.0))
    }
}

/// Where a view keeps its picture's zoom: that, and its room.
pub(crate) type ZoomOf<V> = fn(&mut V) -> Option<(&mut Zoom, Room)>;

/// The place a picture is looked at in: the wheel comes nearer, a drag moves it, a double-click
/// shows its own size. What draws the picture goes in as a child.
pub(crate) fn stage<V: 'static>(
    id: &'static str,
    zoom: &Zoom,
    of: ZoomOf<V>,
    cx: &mut Context<V>,
) -> Stateful<Div> {
    let (near, holds) = (zoom.by.is_some(), zoom.held.is_some());
    div()
        .id(id)
        .relative()
        .overflow_hidden()
        .when(near, |d| if holds { d.cursor_grabbing() } else { d.cursor_grab() })
        .on_scroll_wheel(cx.listener(move |this, e: &ScrollWheelEvent, window, cx| {
            cx.stop_propagation();
            let y = f32::from(e.delta.pixel_delta(window.line_height()).y);
            if let Some((zoom, room)) = of(this) {
                zoom.step(Step::By((y / 240.0).exp(), e.position - room.middle), &room);
                cx.notify();
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, e: &MouseDownEvent, _, _| {
                if let Some((zoom, _)) = of(this) {
                    zoom.held = Some(e.position - zoom.moved);
                }
            }),
        )
        .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
            let Some((zoom, _)) = of(this) else { return };
            if e.pressed_button != Some(MouseButton::Left) {
                zoom.held = None;
            }
            if let Some(from) = zoom.held.filter(|_| zoom.by.is_some()) {
                zoom.moved = e.position - from;
                cx.notify();
            }
        }))
        .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
            if e.click_count() == 2
                && let Some((zoom, room)) = of(this)
            {
                zoom.twice(&room);
                cx.notify();
            }
        }))
}

/// Nearer, farther, and how near that is, which a click sets back. `whole`: what 100 % is.
pub(crate) fn steps<V: 'static>(
    id: &'static str,
    zoom: &Zoom,
    whole: f32,
    of: ZoomOf<V>,
    view: &Entity<V>,
    t: &ChromeTheme,
) -> Div {
    let press = |step: Step| {
        let view = view.clone();
        move |_: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| {
                if let Some((zoom, room)) = of(this) {
                    zoom.step(step, &room);
                    cx.notify();
                }
            })
        }
    };
    let (less, fit, more) = (press(Step::FARTHER), press(Step::Fit), press(Step::NEARER));
    let button = |n: u64, tip: &'static str, icon, press: OnPress| {
        let button = IconButton::svg((id, n), IconKind::Nav, icon)
            .on_press(move |_: &Pressed, window, cx| press(window, cx));
        Tip::new((id, n + 10), tip, button).above()
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.0))
        .child(button(0, "Smaller (-)", icons::MINUS, Box::new(less)))
        .child(
            Tip::new(
                (id, 11_u64),
                "Show all of it (0)",
                div()
                    .id((id, 1_u64))
                    .min_w(px(40.0))
                    .text_center()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_dim))
                    .cursor_pointer()
                    .hover(|s| s.text_color(hsla(t.text)))
                    .child(zoom.label(whole))
                    .on_click(move |_, window, cx| fit(window, cx)),
            )
            .above(),
        )
        .child(button(2, "Larger (+)", icons::PLUS, Box::new(more)))
}

/// `picture` drawn over all of its place; `room` hears where that is.
pub(crate) fn drawn(
    picture: &Picture,
    zoom: &Zoom,
    t: &ChromeTheme,
    room: impl FnOnce(Bounds<Pixels>) + 'static,
) -> AnyElement {
    let (picture, zoom, t) = (picture.clone(), zoom.clone(), *t);
    canvas(
        move |bounds, _, _| room(bounds),
        move |bounds, (), window, _| picture.paint(bounds, &zoom, &t, window),
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, pixel: [u8; 4]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let picture = RgbaImage::from_pixel(width, height, image::Rgba(pixel));
        picture.write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn of(bytes: Vec<u8>) -> Option<Picture> {
        Picture::of(bytes, SvgRenderer::new(Arc::new(())))
    }

    #[test]
    fn a_picture_says_how_large_it_is() {
        let picture = of(png(30, 20, [10, 20, 30, 255])).unwrap();
        assert!(picture.words().starts_with("30 \u{d7} 20 \u{b7} "), "{}", picture.words());
        // Its pixels are as the window wants them.
        assert_eq!(&picture.drawn.as_bytes(0).unwrap()[..4], [30, 20, 10, 255]);
        assert!(of(b"no picture".to_vec()).is_none());
        let mut cut = png(30, 20, [10, 20, 30, 255]);
        cut.truncate(60);
        assert!(of(cut).is_none());
        assert!(is_picture("a/b.PNG") && !is_picture("a.png/b") && is_svg("x.svg"));
    }

    #[test]
    fn a_drawing_shows_and_reaches_nothing() {
        let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='10'>\
            <rect width='20' height='10' fill='#fff'/><a href='https://a.example'/></svg>";
        let picture = of(svg.into()).unwrap();
        assert_eq!((picture.width, picture.height), (2048, 1024));
        assert!(!picture.words().contains('\u{d7}'));
    }

    /// WHEN a logo has the colour of the paper, THEN it gets a ground it is seen on.
    #[test]
    fn a_logo_is_seen_on_every_paper() {
        let (dark, light) = (Rgba::hex(0x101214), Rgba::hex(0xffffff));
        let logo = |v: u8| {
            let mut picture = RgbaImage::new(10, 10);
            picture.put_pixel(5, 5, image::Rgba([v, v, v, 255]));
            let mut out = Cursor::new(Vec::new());
            picture.write_to(&mut out, ImageFormat::Png).unwrap();
            of(out.into_inner()).unwrap()
        };
        let (black, white) = (logo(0), logo(255));
        assert!(black.ground(dark).is_some() && black.ground(light).is_none());
        assert!(white.ground(light).is_some() && white.ground(dark).is_none());
        assert!(of(png(4, 4, [0, 0, 0, 255])).unwrap().ground(dark).is_none());
    }

    #[test]
    fn it_comes_nearer_where_the_pointer_is() {
        let room = Room { fit: 0.5, middle: Point::default(), side: 1000.0 };
        let mut zoom = Zoom::default();
        zoom.step(Step::By(2.0, point(px(100.0), px(0.0))), &room);
        assert_eq!((zoom.by, zoom.moved.x), (Some(1.0), px(-100.0)));
        zoom.step(Step::By(100.0, Point::default()), &room);
        assert_eq!(zoom.by, Some(CLOSEST));
        // All the way out it is whole again, and in its place.
        zoom.step(Step::By(0.001, Point::default()), &room);
        assert_eq!((zoom.by, zoom.moved), (None, Point::default()));
        zoom.twice(&room);
        assert_eq!(zoom.by, Some(1.0));
        zoom.twice(&room);
        assert_eq!(zoom.by, None);
    }
}
