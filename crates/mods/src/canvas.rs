//! A mod's canvas (#1056): a part with a size of its own that holds shapes at positions
//! (rectangles, circles, lines, polygons, text and the mod's own SVG pictures), each with an id.
//! Positions are the canvas's own units: Manifold scales the canvas to the room it has, so a
//! shape keeps its place at any width. Colours are the theme's, by a text's tone.

use serde_json::{Map, Value};

use crate::motion::Motion;
use crate::view::Tone;

/// A canvas's width or height, in its own units.
pub const MAX_SIDE: f32 = 10_000.0;
/// A coordinate at most this far out of the canvas.
const MAX_COORD: f32 = 100_000.0;
/// The points of one line or polygon.
pub const MAX_POINTS: usize = 500;
/// The points of all lines and polygons of one view, all its canvases: painted again at every
/// frame.
pub const MAX_ALL_POINTS: usize = 20_000;
/// The longest id a shape has.
const MAX_ID: usize = 80;

#[derive(Clone, Debug, PartialEq)]
pub struct Canvas {
    pub width: f32,
    pub height: f32,
    pub shapes: Vec<Shape>,
    /// The id the prelude gave `onClick`'s function; a click on a shape with an id calls it.
    pub click: Option<u32>,
    /// The wheel zooms and a drag pans, done by Manifold.
    pub zoom: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub id: Option<String>,
    pub kind: Kind,
    pub fill: Option<Tone>,
    pub stroke: Option<Tone>,
    pub motion: Motion,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        round: f32,
    },
    Circle {
        x: f32,
        y: f32,
        r: f32,
    },
    Line(Vec<(f32, f32)>),
    Polygon(Vec<(f32, f32)>),
    /// One line of text, its top left at `(x, y)`; its size is the theme's.
    Text {
        x: f32,
        y: f32,
        text: String,
        tone: Tone,
        bold: bool,
    },
    /// An SVG file of the mod's folder.
    Image {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        path: String,
    },
}

/// The shape kinds, for the guide and the parser.
pub const SHAPES: [&str; 6] = ["rect", "circle", "line", "polygon", "text", "image"];

/// Reads `{ canvas: [shapes], width, height, onClick, zoom }`; `shape_motion` reads a shape's
/// motion keys as the view's parts have them. Each shape counts as one part of the view.
pub fn parse(
    object: &Map<String, Value>,
    count: &mut usize,
    max: usize,
    shape_motion: impl Fn(&Map<String, Value>) -> Result<Motion, String>,
) -> Result<Canvas, String> {
    let side = |key: &str| -> Result<f32, String> {
        let v = object.get(key).and_then(Value::as_f64).map(|v| v as f32);
        v.filter(|v| v.is_finite() && *v >= 1.0 && *v <= MAX_SIDE)
            .ok_or_else(|| format!("a canvas's {key} is not a number from 1 to 10000"))
    };
    let (width, height) = (side("width")?, side("height")?);
    let click = match object.get("onClick") {
        None => None,
        Some(v) => Some(
            v.as_u64()
                .and_then(|c| u32::try_from(c).ok())
                .ok_or("a canvas's onClick is not a function")?,
        ),
    };
    let zoom = match object.get("zoom") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("a canvas's zoom is not true or false".into()),
    };
    let Value::Array(items) = &object["canvas"] else {
        return Err("a canvas is not a list".into());
    };
    let mut shapes = Vec::with_capacity(items.len());
    for item in items {
        *count += 1;
        if *count > max {
            return Err(format!("the view has more than {max} parts"));
        }
        shapes.push(shape(item, &shape_motion)?);
    }
    Ok(Canvas { width, height, shapes, click, zoom })
}

fn shape(
    value: &Value,
    shape_motion: &impl Fn(&Map<String, Value>) -> Result<Motion, String>,
) -> Result<Shape, String> {
    let Value::Object(o) = value else { return Err("a shape is not an object".into()) };
    let kind = SHAPES.iter().find(|k| o.contains_key(**k)).copied();
    let kind = kind.ok_or("a shape has none of the known kinds")?;
    let own: &[&str] = match kind {
        "rect" => &["rect", "round", "fill", "stroke"],
        "circle" => &["circle", "fill", "stroke"],
        "line" => &["line", "stroke"],
        "polygon" => &["polygon", "fill", "stroke"],
        "text" => &["text", "at", "tone", "bold"],
        _ => &["image", "at"],
    };
    let known = |k: &str| own.contains(&k) || k == "id" || crate::view::MOTION_KEYS.contains(&k);
    if let Some(key) = o.keys().find(|k| !known(k)) {
        return Err(format!("a {kind} shape has the unknown key \"{key}\""));
    }
    let numbers = |key: &str, n: usize| -> Result<Vec<f32>, String> {
        let list = o.get(key).and_then(Value::as_array).filter(|l| l.len() == n);
        let list = list.ok_or_else(|| format!("a {kind}'s {key} is a list of {n} numbers"))?;
        list.iter()
            .map(|v| {
                coord(v).ok_or_else(|| format!("a {kind}'s {key} holds a number out of range"))
            })
            .collect()
    };
    let tone = |key: &str| -> Result<Option<Tone>, String> {
        match o.get(key) {
            None => Ok(None),
            Some(v) => v
                .as_str()
                .and_then(Tone::of)
                .map(Some)
                .ok_or_else(|| format!("a {kind}'s {key} is not one of the six tones")),
        }
    };
    let kind_of = match kind {
        "rect" => {
            let r = numbers("rect", 4)?;
            let round = match o.get("round") {
                None => 0.0,
                Some(v) => {
                    coord(v).filter(|r| *r >= 0.0).ok_or("a rect's round is not a number")?
                }
            };
            Kind::Rect { x: r[0], y: r[1], w: r[2].max(0.0), h: r[3].max(0.0), round }
        }
        "circle" => {
            let c = numbers("circle", 3)?;
            Kind::Circle { x: c[0], y: c[1], r: c[2].max(0.0) }
        }
        "line" => Kind::Line(points(o, "line", 2)?),
        "polygon" => Kind::Polygon(points(o, "polygon", 3)?),
        "text" => {
            let at = numbers("at", 2)?;
            let text = o["text"].as_str().ok_or("a text shape's text is not text")?;
            let text = text.chars().take(crate::view::MAX_TEXT).collect();
            let bold = match o.get("bold") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err("a text's bold is not true or false".into()),
            };
            Kind::Text {
                x: at[0],
                y: at[1],
                text,
                tone: tone("tone")?.unwrap_or(Tone::Normal),
                bold,
            }
        }
        _ => {
            let at = numbers("at", 4)?;
            let path = o["image"].as_str().ok_or("an image's path is not text")?;
            let plain = path.split('/').all(|p| !p.is_empty() && p != "." && p != "..");
            if !plain || !path.to_ascii_lowercase().ends_with(".svg") || path.contains('\\') {
                return Err(
                    "an image is an .svg file of the mod's folder, by its path in it".into()
                );
            }
            Kind::Image {
                x: at[0],
                y: at[1],
                w: at[2].max(0.0),
                h: at[3].max(0.0),
                path: path.into(),
            }
        }
    };
    let id = match o.get("id") {
        None => None,
        Some(Value::String(id)) if !id.is_empty() && id.chars().count() <= MAX_ID => {
            Some(id.clone())
        }
        Some(_) => return Err("a shape's id is text of 1 to 80 characters".into()),
    };
    let motion = shape_motion(o)?;
    let (fill, stroke) = match kind {
        "text" | "image" => (None, None),
        // A shape with neither shows in the text's colour.
        "line" => (None, Some(tone("stroke")?.unwrap_or(Tone::Normal))),
        _ => {
            let (fill, stroke) = (tone("fill")?, tone("stroke")?);
            (fill.or(stroke.is_none().then_some(Tone::Normal)), stroke)
        }
    };
    Ok(Shape { id, kind: kind_of, fill, stroke, motion })
}

/// Whether an SVG draws only from itself: no picture, style sheet or entity from elsewhere,
/// and every link and `url()` within the file (`#…`). One that reaches out is not drawn: a path
/// in it could be a share on the network the renderer would open. A mod view's `image` uses it
/// too (#1047).
pub fn self_contained(svg: &str) -> bool {
    let low = svg.to_ascii_lowercase();
    // A DOCTYPE that only names its DTD (as design tools write it) declares nothing; escapes
    // could read differently to another parser than to this scan.
    let declares = low
        .split("<!doctype")
        .skip(1)
        .any(|d| d.split('>').next().is_some_and(|d| d.contains('[')));
    if declares
        || ["<image", "@import", "<!entity", "<?xml-stylesheet", "\\"]
            .iter()
            .any(|w| low.contains(w))
    {
        return false;
    }
    let local = |after: &str| {
        let after = after.trim_start().trim_start_matches(['"', '\'']).trim_start();
        after.starts_with('#')
    };
    let links = low.match_indices("href").all(|(i, _)| {
        let rest = low[i + 4..].trim_start();
        rest.strip_prefix('=').is_none_or(local)
    });
    links && low.match_indices("url(").all(|(i, _)| local(&low[i + 4..]))
}

fn coord(v: &Value) -> Option<f32> {
    v.as_f64().map(|v| v as f32).filter(|v| v.is_finite() && v.abs() <= MAX_COORD)
}

fn points(o: &Map<String, Value>, key: &str, least: usize) -> Result<Vec<(f32, f32)>, String> {
    let bad = || format!("a {key} is a list of {least} to {MAX_POINTS} points [x, y]");
    let list =
        o[key].as_array().filter(|l| (least..=MAX_POINTS).contains(&l.len())).ok_or_else(bad)?;
    list.iter()
        .map(|p| match p.as_array().map(Vec::as_slice) {
            Some([x, y]) => Some((coord(x)?, coord(y)?)),
            _ => None,
        })
        .collect::<Option<_>>()
        .ok_or_else(bad)
}

impl Shape {
    /// Whether `(x, y)` in the canvas's units is on this shape; `slack` widens a line and a
    /// text's box, in the same units.
    pub fn contains(&self, x: f32, y: f32, slack: f32) -> bool {
        match &self.kind {
            Kind::Rect { x: l, y: t, w, h, .. } | Kind::Image { x: l, y: t, w, h, .. } => {
                x >= *l && x <= l + w && y >= *t && y <= t + h
            }
            Kind::Circle { x: cx, y: cy, r } => (x - cx).hypot(y - cy) <= *r,
            Kind::Line(points) => {
                points.windows(2).any(|s| to_segment((x, y), s[0], s[1]) <= slack)
            }
            Kind::Polygon(points) => inside(points, (x, y)),
            // shortcut: a text's box is guessed (8 units a character, 16 high) in the canvas's
            // units, while the text is drawn at the theme's px size; measure it to be exact.
            Kind::Text { x: l, y: t, text, .. } => {
                let w = text.chars().count() as f32 * 8.0;
                x >= l - slack && x <= l + w + slack && y >= t - slack && y <= t + 16.0 + slack
            }
        }
    }
}

impl Canvas {
    /// The points of its lines and polygons.
    pub fn points(&self) -> usize {
        let one = |s: &Shape| match &s.kind {
            Kind::Line(p) | Kind::Polygon(p) => p.len(),
            _ => 0,
        };
        self.shapes.iter().map(one).sum()
    }

    /// The topmost shape with an id under `(x, y)`: drawn last, hit first.
    pub fn hit(&self, x: f32, y: f32, slack: f32) -> Option<&Shape> {
        self.shapes.iter().rev().filter(|s| s.id.is_some()).find(|s| s.contains(x, y, slack))
    }
}

fn to_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx * dx + dy * dy;
    let t = if len == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len).clamp(0.0, 1.0)
    };
    (p.0 - (a.0 + t * dx)).hypot(p.1 - (a.1 + t * dy))
}

/// Even-odd: a point inside crosses the outline an odd number of times going right.
fn inside(points: &[(f32, f32)], (x, y): (f32, f32)) -> bool {
    let mut odd = false;
    let mut j = points.len() - 1;
    for i in 0..points.len() {
        let ((xi, yi), (xj, yj)) = (points[i], points[j]);
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            odd = !odd;
        }
        j = i;
    }
    odd
}

#[cfg(test)]
mod tests {
    use crate::view::{Node, Tone, parse_view};
    use serde_json::json;

    fn canvas(shapes: serde_json::Value) -> Result<super::Canvas, String> {
        let view = json!({ "canvas": shapes, "width": 100, "height": 50, "onClick": 7 });
        match parse_view(&view)? {
            Node::Canvas(c) => Ok(*c),
            other => panic!("{other:?}"),
        }
    }

    /// #1056: WHEN a mod draws shapes and images at positions on a canvas THEN they read with
    /// their places, ids and tones; a shape with neither colour is filled in the text's.
    #[test]
    fn shapes_read_with_their_places() {
        let c = canvas(json!([
            { "rect": [0, 0, 100, 50], "fill": "faint", "id": "floor" },
            { "circle": [20, 20, 5], "id": "lamp", "loop": { "property": "opacity", "from": 0.2, "to": 1, "period": 900 } },
            { "line": [[0, 0], [100, 50]] },
            { "polygon": [[10, 10], [30, 10], [20, 30]], "stroke": "accent" },
            { "text": "Office", "at": [4, 4], "tone": "dim" },
            { "image": "pics/desk.svg", "at": [60, 10, 30, 30], "id": "desk" },
        ]))
        .unwrap();
        assert_eq!((c.width, c.height, c.click, c.zoom), (100.0, 50.0, Some(7), false));
        assert_eq!(c.shapes.len(), 6);
        assert_eq!(c.shapes[0].fill, Some(Tone::Faint));
        assert!(c.shapes[1].motion.looping.is_some(), "a shape's motion reads");
        assert_eq!(c.shapes[2].stroke, Some(Tone::Normal));
        assert_eq!((c.shapes[3].fill, c.shapes[3].stroke), (None, Some(Tone::Accent)));
        assert_eq!(c.shapes[5].id.as_deref(), Some("desk"));
    }

    #[test]
    fn a_canvas_out_of_its_rules_is_refused() {
        for (bad, says) in [
            (json!([{ "rect": [0, 0, 1] }]), "list of 4"),
            (json!([{ "rect": [0, 0, 1, 1], "fill": "#f00" }]), "six tones"),
            (json!([{ "rect": [0, 0, 1, 1], "colour": 1 }]), "unknown key"),
            (json!([{ "circle": [0, 0, 1], "spin": 500 }]), "only a mark"),
            (json!([{ "line": [[0, 0]] }]), "2 to 500"),
            (json!([{ "image": "../x.svg", "at": [0, 0, 1, 1] }]), ".svg file"),
            (json!([{ "image": "x.png", "at": [0, 0, 1, 1] }]), ".svg file"),
            (json!([{ "rect": [0, 0, 1, 1], "id": "" }]), "1 to 80"),
            (json!([{ "rect": [0, 0, 1e9, 1] }]), "out of range"),
        ] {
            let err = canvas(bad.clone()).unwrap_err();
            assert!(err.contains(says), "{bad}: {err}");
        }
        let no_size = parse_view(&json!({ "canvas": [] })).unwrap_err();
        assert!(no_size.contains("width"), "{no_size}");
        let many = json!({ "canvas": vec![json!({ "circle": [0, 0, 1] }); 2000], "width": 1, "height": 1 });
        assert!(parse_view(&many).unwrap_err().contains("more than 2000"), "each shape counts");
        let line: Vec<_> = (0..500).map(|i| json!([i, 0])).collect();
        let heavy = json!({ "canvas": vec![json!({ "line": line }); 41], "width": 1, "height": 1 });
        assert!(parse_view(&heavy).unwrap_err().contains("20000 points"));
        // Spread over canvases, the same points are as many.
        let one = json!({ "canvas": vec![json!({ "line": line }); 20], "width": 1, "height": 1 });
        let fits = json!({ "row": [one.clone(), one.clone()] });
        assert!(parse_view(&fits).is_ok());
        let spread = json!({ "row": [one.clone(), one.clone(), one] });
        assert!(parse_view(&spread).unwrap_err().contains("20000 points"));
    }

    #[test]
    fn only_a_self_contained_svg_is_drawn() {
        use super::self_contained;
        let fine = r##"<svg><defs><linearGradient id="g"/></defs><rect fill="url(#g)"/><use href="#g"/></svg>"##;
        assert!(self_contained(fine));
        for out in [
            r#"<svg><image href="file:///etc/passwd"/></svg>"#,
            r#"<svg><use xlink:href="\\host\share\a.svg#x"/></svg>"#,
            r#"<svg><rect style="fill: url('http://x/y')"/></svg>"#,
            r#"<svg><style>@import "x.css";</style></svg>"#,
            r#"<!DOCTYPE svg [<!ENTITY e SYSTEM "file:///x">]><svg>&e;</svg>"#,
        ] {
            assert!(!self_contained(out), "{out}");
        }
    }

    /// #1056: WHEN the user clicks a shape THEN the topmost shape with an id under it is hit.
    #[test]
    fn a_click_hits_the_topmost_shape_with_an_id() {
        let c = canvas(json!([
            { "rect": [0, 0, 100, 50], "id": "floor" },
            { "circle": [20, 20, 5], "id": "lamp" },
            { "polygon": [[50, 10], [70, 10], [60, 30]], "id": "roof" },
            { "line": [[0, 45], [100, 45]], "id": "wire" },
            { "rect": [80, 0, 20, 20] },
        ]))
        .unwrap();
        let hit = |x, y| c.hit(x, y, 1.0).and_then(|s| s.id.as_deref());
        assert_eq!(hit(21.0, 19.0), Some("lamp"));
        assert_eq!(hit(60.0, 15.0), Some("roof"));
        assert_eq!(hit(50.0, 31.0), Some("floor"), "outside the roof's triangle");
        assert_eq!(hit(30.0, 45.5), Some("wire"));
        assert_eq!(hit(90.0, 10.0), Some("floor"), "a shape without an id is never hit");
        assert_eq!(hit(150.0, 10.0), None);
    }
}
