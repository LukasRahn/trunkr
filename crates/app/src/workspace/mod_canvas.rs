//! A mod's canvas (#1056, `manifold_mods::canvas`): its shapes at their places, scaled with the
//! canvas, which keeps its proportions at any width. Lines and polygons are painted, the rest are
//! the theme's parts. A shape with motion moves as a view's part does (`mod_motion`); the wheel
//! zooms and a drag pans a canvas that allows it, without the mod's script.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, ElementId, FontWeight, Image, ImageFormat, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, ScrollWheelEvent, canvas, div, img,
    point, prelude::*, px, relative,
};
use manifold_core::chrome::ChromeTheme;
use manifold_mods::canvas::{Canvas, Kind as Shape, Shape as Part};
use manifold_mods::motion::Property;
use manifold_mods::view::{Node, Tone};
use manifold_ui::hsla;
use serde_json::json;

use super::mod_motion::{Kind, moving};
use crate::mods;

/// The most a canvas zooms in.
const MAX_ZOOM: f32 = 8.0;
/// A press that moves less than this is a click, not a pan.
const CLICK_SLACK: f32 = 3.0;
/// How far from a line a click still hits it, in px.
const HIT_SLACK: f32 = 4.0;

/// A canvas's zoom and pan, by its key: kept across draws, as the user left them.
#[derive(Clone, Copy)]
struct View {
    zoom: f32,
    pan: (f32, f32),
    /// The press a drag started at, and whether it moved enough to pan.
    press: Option<((f32, f32), bool)>,
}

impl Default for View {
    fn default() -> Self {
        View { zoom: 1.0, pan: (0.0, 0.0), press: None }
    }
}

/// A mod's picture by mod and path: the text it was made of, and the image.
type Made = HashMap<(String, String), (String, Arc<Image>)>;

thread_local! {
    /// On the UI thread, where every canvas is drawn and handled.
    static VIEWS: RefCell<HashMap<String, View>> = RefCell::default();
    static MADE: RefCell<Made> = RefCell::default();
}

fn view_of(key: &str) -> View {
    VIEWS.with_borrow(|views| views.get(key).copied().unwrap_or_default())
}

fn set_view(key: &str, view: View) {
    VIEWS.with_borrow_mut(|views| views.insert(key.to_owned(), view));
}

/// A tone's colour.
pub(super) fn tone(tone: Tone, t: &ChromeTheme) -> manifold_core::chrome::Rgba {
    match tone {
        Tone::Normal => t.text,
        Tone::Dim => t.text_dim,
        Tone::Faint => t.text_faint,
        Tone::Accent => t.accent,
        Tone::Danger => t.danger,
        Tone::Warning => t.warning,
    }
}

/// The SVG pictures of a mod's files, by path, as last turned into images.
pub(super) type Pictures = Rc<HashMap<String, Arc<Image>>>;

/// The pictures `view` draws, from the mod's own files: one not among them draws nothing.
pub(super) fn pictures(
    mod_id: &str,
    view: &Node,
    files: Option<&manifold_mods::folder::ModFiles>,
) -> Pictures {
    let mut wanted = HashSet::new();
    paths(view, &mut wanted);
    let mut out = HashMap::new();
    let Some(files) = files else { return Rc::new(out) };
    // One image per mod and path, made again only when its text changed: a saved file does not
    // pile up versions here.
    MADE.with_borrow_mut(|made| {
        for path in wanted {
            let Some(text) = files.files.get(&path) else { continue };
            if !manifold_mods::canvas::self_contained(text) {
                continue;
            }
            let entry = made.entry((mod_id.to_owned(), path.clone())).or_insert_with(|| {
                (String::new(), Arc::new(Image::from_bytes(ImageFormat::Svg, Vec::new())))
            });
            if entry.0 != *text {
                let image = Image::from_bytes(ImageFormat::Svg, text.as_bytes().to_vec());
                *entry = (text.clone(), Arc::new(image));
            }
            out.insert(path, entry.1.clone());
        }
    });
    Rc::new(out)
}

fn paths(node: &Node, out: &mut HashSet<String>) {
    match node {
        Node::Column(parts) | Node::Row(parts) => parts.iter().for_each(|p| paths(p, out)),
        Node::Frames { frames, .. } => frames.iter().for_each(|p| paths(p, out)),
        Node::Moving(part, _) | Node::Styled(part, _) => paths(part, out),
        Node::Canvas(c) => {
            for s in &c.shapes {
                if let Shape::Image { path, .. } = &s.kind {
                    out.insert(path.clone());
                }
            }
        }
        _ => {}
    }
}

/// Mod `mod_id`'s canvas `c`, keyed `key`.
pub(super) fn draw(
    c: &Canvas,
    key: String,
    mod_id: Rc<str>,
    copy: Option<mods::CopyAt>,
    pictures: &Pictures,
    t: &ChromeTheme,
) -> AnyElement {
    // A canvas that does not zoom never shows an old zoom of one that did in its place.
    let view = if c.zoom { view_of(&key) } else { View::default() };
    // The inner canvas's bounds as last painted: where a press lands on it.
    let at: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
    let (w, h) = (c.width, c.height);
    let shapes: Vec<AnyElement> = c
        .shapes
        .iter()
        .enumerate()
        .map(|(n, s)| shape(s, (w, h), format!("{key}-s{n}"), pictures, t))
        .collect();
    let mark = {
        let at = at.clone();
        canvas(|_, _, _| (), move |bounds, _, _, _| at.set(Some(bounds))).absolute().size_full()
    };
    let inner = div()
        .absolute()
        .left(px(view.pan.0))
        .top(px(view.pan.1))
        .w(relative(view.zoom))
        .h(relative(view.zoom))
        .child(mark)
        .children(shapes);
    let mut outer = div()
        .id(ElementId::Name(key.clone().into()))
        .debug_selector({
            let key = key.clone();
            move || key.clone()
        })
        .relative()
        .w_full()
        .aspect_ratio(w / h)
        .overflow_hidden()
        .child(inner);
    // Where in the canvas's units a window position is.
    let local = {
        let at = at.clone();
        move |p: Point<Pixels>| -> Option<(f32, f32, f32)> {
            let b = at.get()?;
            let scale = f32::from(b.size.width) / w;
            if scale <= 0.0 {
                return None;
            }
            let x = f32::from(p.x - b.origin.x) / scale;
            let y = f32::from(p.y - b.origin.y) / scale;
            Some((x, y, scale))
        }
    };
    let (shapes_of, click) = (Rc::new(c.clone()), c.click);
    {
        let key = key.clone();
        outer = outer.on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, _, _| {
            let mut v = view_of(&key);
            v.press = Some(((e.position.x.into(), e.position.y.into()), false));
            set_view(&key, v);
        });
    }
    {
        // A press released elsewhere is no click a later release could finish.
        let key = key.clone();
        outer = outer.on_mouse_up_out(MouseButton::Left, move |_: &MouseUpEvent, _, _| {
            let mut v = view_of(&key);
            v.press = None;
            set_view(&key, v);
        });
    }
    if c.zoom {
        let (key_m, at_m) = (key.clone(), at.clone());
        outer = outer.on_mouse_move(move |e: &MouseMoveEvent, window, _| {
            let (key, at) = (&key_m, &at_m);
            let mut v = view_of(key);
            let Some(((x0, y0), _)) =
                v.press.filter(|_| e.pressed_button == Some(MouseButton::Left))
            else {
                return;
            };
            let (x, y) = (f32::from(e.position.x), f32::from(e.position.y));
            let (dx, dy) = (x - x0, y - y0);
            if dx.hypot(dy) < CLICK_SLACK && !v.press.is_some_and(|(_, moved)| moved) {
                return;
            }
            v.pan = clamp_pan((v.pan.0 + dx, v.pan.1 + dy), v.zoom, outer_size(at.get(), v.zoom));
            v.press = Some(((x, y), true));
            set_view(key, v);
            window.refresh();
        });
        let (key, at) = (key.clone(), at.clone());
        outer = outer.on_scroll_wheel(move |e: &ScrollWheelEvent, window, cx| {
            let dy = f32::from(e.delta.pixel_delta(px(16.0)).y);
            let Some(b) = at.get().filter(|_| dy != 0.0) else { return };
            // The wheel zooms the canvas, not the tab under it too.
            cx.stop_propagation();
            let mut v = view_of(&key);
            // By the step's size: a touchpad's many small steps zoom as smoothly as a wheel's.
            let zoom = (v.zoom * (dy / 90.0).exp()).clamp(1.0, MAX_ZOOM);
            // The point under the pointer stays where it is.
            let origin = (f32::from(b.origin.x) - v.pan.0, f32::from(b.origin.y) - v.pan.1);
            let p = (f32::from(e.position.x) - origin.0, f32::from(e.position.y) - origin.1);
            let k = zoom / v.zoom;
            let pan = (p.0 - (p.0 - v.pan.0) * k, p.1 - (p.1 - v.pan.1) * k);
            v.pan = clamp_pan(pan, zoom, outer_size(Some(b), v.zoom));
            v.zoom = zoom;
            set_view(&key, v);
            window.refresh();
        });
    }
    outer
        .on_mouse_up(MouseButton::Left, move |e: &MouseUpEvent, _, cx| {
            let mut v = view_of(&key);
            // A click is a press on this canvas that did not pan.
            let pressed_here = matches!(v.press.take(), Some((_, false)));
            set_view(&key, v);
            let (Some(click), true) = (click, pressed_here) else { return };
            let Some((x, y, scale)) = local(e.position) else { return };
            if let Some(id) = shapes_of.hit(x, y, HIT_SLACK / scale).and_then(|s| s.id.clone()) {
                mods::click_at(
                    cx,
                    &mod_id,
                    copy.as_ref(),
                    click,
                    json!({ "id": id, "x": x, "y": y }),
                );
            }
        })
        .into_any_element()
}

/// The outer canvas's size, from the inner one's bounds at `zoom`.
fn outer_size(inner: Option<Bounds<Pixels>>, zoom: f32) -> (f32, f32) {
    inner.map_or((0.0, 0.0), |b| (f32::from(b.size.width) / zoom, f32::from(b.size.height) / zoom))
}

/// A pan that keeps the zoomed canvas over all of its box.
fn clamp_pan((x, y): (f32, f32), zoom: f32, (w, h): (f32, f32)) -> (f32, f32) {
    let (min_x, min_y) = (w - w * zoom, h - h * zoom);
    (x.clamp(min_x.min(0.0), 0.0), y.clamp(min_y.min(0.0), 0.0))
}

/// One shape, placed in fractions of the canvas; with its motion when it has some.
fn shape(
    s: &Part,
    size: (f32, f32),
    key: String,
    pictures: &Pictures,
    t: &ChromeTheme,
) -> AnyElement {
    if s.motion == Default::default() {
        return body(s, size, pictures, t, 1.0, (0.0, 0.0), &key);
    }
    let (motion, part, t, pictures) = (s.motion, s.clone(), *t, pictures.clone());
    // The shape alone, for the check whether it changed since its last draw.
    let alone =
        Canvas { width: size.0, height: size.1, shapes: vec![s.clone()], click: None, zoom: false };
    let kind = Kind::Moving { motion, part: Node::Canvas(Box::new(alone)) };
    let (selector, at) = (key.clone(), key.clone());
    let drawn = moving(key.clone(), kind, move |m| {
        let mut opacity = m.change;
        let mut shift = (0.0, 0.0);
        match motion.looping.zip(m.looped) {
            Some((l, v)) if l.property == Property::Opacity => opacity *= v,
            Some((l, v)) if l.property == Property::X => shift.0 = v,
            Some((l, v)) if l.property == Property::Y => shift.1 = v,
            _ => {}
        }
        body(&part, size, &pictures, &t, opacity, shift, &at)
    });
    div()
        .id(ElementId::Name(key.into()))
        .debug_selector(move || selector.clone())
        .absolute()
        .size_full()
        .child(drawn)
        .into_any_element()
}

/// A shape's own element over the whole canvas, `shift` px off its place.
fn body(
    s: &Part,
    (w, h): (f32, f32),
    pictures: &Pictures,
    t: &ChromeTheme,
    opacity: f32,
    shift: (f32, f32),
    key: &str,
) -> AnyElement {
    let selector = format!("{key}-at");
    let place = |x: f32, y: f32| {
        let selector = selector.clone();
        div()
            .debug_selector(move || selector)
            .absolute()
            .left(relative(x / w))
            .top(relative(y / h))
            .ml(px(shift.0))
            .mt(px(shift.1))
    };
    let fill = s.fill.map(|f| hsla(tone(f, t)));
    let stroke = s.stroke.map(|f| hsla(tone(f, t)));
    let el = match &s.kind {
        Shape::Rect { x, y, w: rw, h: rh, round } => {
            let mut d = place(*x, *y).w(relative(rw / w)).h(relative(rh / h));
            if let Some(fill) = fill {
                d = d.bg(fill);
            }
            if let Some(stroke) = stroke {
                d = d.border_1().border_color(stroke);
            }
            // The corner in canvas units, at the canvas's scale when it was laid out: px of
            // the unscaled size, a small difference for a round corner.
            d.rounded(px(*round)).into_any_element()
        }
        Shape::Circle { x, y, r } => {
            let mut d = place(x - r, y - r)
                .w(relative(2.0 * r / w))
                .h(relative(2.0 * r / h))
                .rounded_full();
            if let Some(fill) = fill {
                d = d.bg(fill);
            }
            if let Some(stroke) = stroke {
                d = d.border_1().border_color(stroke);
            }
            d.into_any_element()
        }
        Shape::Text { x, y, text, tone: tn, bold } => {
            let d = place(*x, *y).whitespace_nowrap().text_color(hsla(tone(*tn, t)));
            let d = if *bold { d.font_weight(FontWeight::SEMIBOLD) } else { d };
            d.child(text.clone()).into_any_element()
        }
        Shape::Image { x, y, w: iw, h: ih, path } => match pictures.get(path) {
            Some(image) => place(*x, *y)
                .w(relative(iw / w))
                .h(relative(ih / h))
                .child(img(image.clone()).size_full())
                .into_any_element(),
            None => div().into_any_element(),
        },
        Shape::Line(points) | Shape::Polygon(points) => {
            let closed = matches!(s.kind, Shape::Polygon(_));
            let (points, fill, stroke) = (points.clone(), fill.filter(|_| closed), stroke);
            canvas(
                |_, _, _| (),
                move |b, _, window, _| {
                    let scale = f32::from(b.size.width) / w;
                    let at = |(x, y): (f32, f32)| {
                        point(
                            b.origin.x + px(x * scale + shift.0),
                            b.origin.y + px(y * scale + shift.1),
                        )
                    };
                    let outline: Vec<Point<Pixels>> = points.iter().copied().map(at).collect();
                    if let Some(fill) = fill {
                        let mut p = PathBuilder::fill();
                        p.add_polygon(&outline, true);
                        if let Ok(path) = p.build() {
                            window.paint_path(path, fill);
                        }
                    }
                    if let Some(stroke) = stroke {
                        let mut p = PathBuilder::stroke(px(1.5));
                        p.add_polygon(&outline, closed);
                        if let Ok(path) = p.build() {
                            window.paint_path(path, stroke);
                        }
                    }
                },
            )
            .absolute()
            .size_full()
            .into_any_element()
        }
    };
    div().absolute().size_full().opacity(opacity).child(el).into_any_element()
}
