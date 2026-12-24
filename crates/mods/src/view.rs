//! What a mod draws (#941): a tree of Manifold's own building blocks, each part with a look of its
//! own on top (#1047: a tip, sizes, spacing, colours by the theme's roles or its own).
//! `manifold.show` hands it over as JSON; anything else in it refuses the view, and the last good
//! one stays.

use std::sync::Arc;

use serde_json::{Map, Value};

use crate::canvas::{self, Canvas};
use crate::motion::{self, Loop, Motion, Property};

/// More parts drawn at once than this refuses a view.
pub const MAX_NODES: usize = 2000;
/// More parts in all than this refuses a view: room for a long list in a `scroll` column (#1048),
/// whose parts count only here, as only its rows on screen are drawn.
pub const MAX_LISTED: usize = 50_000;
/// More parts in one row of a `scroll` column than this refuses a view: a list's rows on screen
/// are drawn whole, and a screen of rows stays within about `MAX_NODES`.
pub const MAX_ROW: usize = 100;

/// A view's parts counted as it is read.
#[derive(Default)]
struct Counts {
    all: usize,
    drawn: usize,
    /// Within a `scroll` column.
    listed: bool,
}
/// Deeper than this refuses a view.
pub const MAX_DEPTH: usize = 16;
/// The most characters of a text or a label that are kept: one line in a panel shows far less.
pub const MAX_TEXT: usize = 2000;
/// The states a mark takes, as `manifold.agents()` names them.
pub const STATES: [&str; 5] = ["working", "needsYou", "done", "idle", "exited"];

/// Manifold's icons a mod may name (#1047): the app draws each as its own of that name.
pub const ICONS: [&str; 32] = [
    "activity",
    "agent",
    "back",
    "bolt",
    "branch",
    "checklist",
    "chevron",
    "close",
    "copy",
    "file",
    "folder",
    "forward",
    "globe",
    "home",
    "layout",
    "link",
    "lock",
    "maximize",
    "more",
    "note",
    "office",
    "panel-left",
    "panel-right",
    "plus",
    "prompt",
    "queue",
    "reload",
    "search",
    "server",
    "shell",
    "window",
    "wrench",
];
/// The most bytes of an image: an icon-sized SVG is far less.
pub const MAX_IMAGE: usize = 256 * 1024;
/// The most bytes of all a view's images.
pub const MAX_IMAGES: usize = 1024 * 1024;

/// A colour: one of the theme's roles, which follows a switch of theme, or one of the mod's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colour {
    Role(Role),
    /// `#rrggbb`.
    Rgb(u32),
}

/// The theme's colours a mod may name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Text,
    Dim,
    Faint,
    Accent,
    Danger,
    Warning,
    Surface,
    Raised,
    Line,
    Working,
    NeedsYou,
    Done,
    Idle,
    Exited,
}

/// The roles by the names a view gives them.
pub const ROLES: [(&str, Role); 14] = [
    ("text", Role::Text),
    ("dim", Role::Dim),
    ("faint", Role::Faint),
    ("accent", Role::Accent),
    ("danger", Role::Danger),
    ("warning", Role::Warning),
    ("surface", Role::Surface),
    ("raised", Role::Raised),
    ("line", Role::Line),
    ("working", Role::Working),
    ("needsYou", Role::NeedsYou),
    ("done", Role::Done),
    ("idle", Role::Idle),
    ("exited", Role::Exited),
];

/// Where the parts of a row or a column sit across it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
}

/// A part's look beyond its kind (#1047). Sizes are in px.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    /// Manifold's tooltip on hover.
    pub tip: Option<String>,
    pub width: Option<f32>,
    pub height: Option<f32>,
    /// Takes the room left in its row or column.
    pub grow: bool,
    pub padding: Option<f32>,
    /// Between the parts of a row or a column.
    pub gap: Option<f32>,
    pub align: Option<Align>,
    /// Its text's and its icon's colour.
    pub color: Option<Colour>,
    pub background: Option<Colour>,
    pub font_size: Option<f32>,
    /// 400 to 700.
    pub weight: Option<u16>,
    /// Its colours under the pointer (#1048), changed by Manifold alone.
    pub hover: Option<Paint>,
    /// The selected look: the active tab's, a list's chosen row.
    pub selected: bool,
    /// Shows only while the row it is in is under the pointer, keeping its room meanwhile.
    pub hover_only: bool,
    /// A column whose rows scroll; only those on screen are drawn.
    pub scroll: bool,
    pub clicks: Clicks,
}

/// Colours a part takes in a state: `hover: { background: "raised" }`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Paint {
    pub color: Option<Colour>,
    pub background: Option<Colour>,
}

/// The mod's functions for the clicks on a part (#1048), by the ids its prelude gave them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clicks {
    pub left: Option<u32>,
    pub right: Option<u32>,
    pub double: Option<u32>,
    pub middle: Option<u32>,
}

/// The keys of a part's look, as a view gives them.
pub const LOOK_KEYS: [&str; 19] = [
    "hover",
    "selected",
    "hoverOnly",
    "scroll",
    "onClick",
    "onRightClick",
    "onDoubleClick",
    "onMiddleClick",
    "tip",
    "width",
    "height",
    "grow",
    "padding",
    "gap",
    "align",
    "color",
    "background",
    "fontSize",
    "weight",
];

/// A text's colour, from the theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Dim,
    Faint,
    Accent,
    Danger,
    Warning,
}

impl Tone {
    /// A tone by its name in a view.
    pub fn of(name: &str) -> Option<Tone> {
        Some(match name {
            "normal" => Tone::Normal,
            "dim" => Tone::Dim,
            "faint" => Tone::Faint,
            "accent" => Tone::Accent,
            "danger" => Tone::Danger,
            "warning" => Tone::Warning,
            _ => return None,
        })
    }
}

/// One building block of a view.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Column(Vec<Node>),
    Row(Vec<Node>),
    Text {
        text: String,
        tone: Tone,
        bold: bool,
    },
    /// A state's mark (#752), one of [`STATES`].
    Mark(String),
    /// A button; `click` is the id the mod's prelude gave its function.
    Button {
        label: String,
        click: u32,
    },
    /// A bar, 0 to 1.
    Progress(f32),
    Divider,
    /// Its parts in turn, each for `ms` (#1021).
    Frames {
        frames: Vec<Node>,
        ms: u32,
    },
    /// A part with motion on it (#1021): `loop`, `spin`, `transition`.
    Moving(Box<Node>, Motion),
    /// Shapes at positions (#1056).
    Canvas(Box<Canvas>),
    /// One of [`ICONS`] (#1047), `size` px square.
    Icon {
        name: String,
        size: f32,
    },
    /// An SVG of the mod's folder (#1047), by its path there; its text once the runner found it.
    Image {
        path: String,
        svg: Option<Arc<str>>,
    },
    /// A small count (#1047), as the sidebar's.
    Badge(u32),
    /// A part with a look of its own (#1047), around its motion.
    Styled(Box<Node>, Box<Look>),
}

impl Node {
    /// The name a view gives a part of this kind; a moving part's is that of what moves.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Column(_) => "column",
            Self::Row(_) => "row",
            Self::Text { .. } => "text",
            Self::Mark(_) => "mark",
            Self::Button { .. } => "button",
            Self::Progress(_) => "progress",
            Self::Divider => "divider",
            Self::Frames { .. } => "frames",
            Self::Moving(part, _) => part.kind(),
            Self::Canvas(_) => "canvas",
            Self::Icon { .. } => "icon",
            Self::Image { .. } => "image",
            Self::Badge(_) => "badge",
            Self::Styled(part, _) => part.kind(),
        }
    }

    /// Whether it shows the same as `other`. A button's `click` does not count: the prelude gives
    /// every function a new id on each `show`.
    pub fn same_look(&self, other: &Self) -> bool {
        let same = |a: &[Self], b: &[Self]| {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same_look(b))
        };
        match (self, other) {
            (Self::Column(a), Self::Column(b)) | (Self::Row(a), Self::Row(b)) => same(a, b),
            (Self::Button { label: a, .. }, Self::Button { label: b, .. }) => a == b,
            (Self::Frames { frames: a, ms }, Self::Frames { frames: b, ms: other_ms }) => {
                ms == other_ms && same(a, b)
            }
            (Self::Moving(a, motion), Self::Moving(b, other_motion)) => {
                motion == other_motion && a.same_look(b)
            }
            (Self::Canvas(a), Self::Canvas(b)) => {
                let (a, b) = (&**a, &**b);
                (a.width, a.height, &a.shapes, a.zoom, a.click.is_some())
                    == (b.width, b.height, &b.shapes, b.zoom, b.click.is_some())
            }
            // A click's id does not count, as a button's does not.
            (Self::Styled(a, look), Self::Styled(b, other_look)) => {
                let plain = |l: &Look| Look { clicks: Clicks::default(), ..l.clone() };
                plain(look) == plain(other_look) && a.same_look(b)
            }
            _ => self == other,
        }
    }
}

/// The node names a view may use, for the guide.
pub const NODES: [&str; 12] = [
    "column", "row", "text", "mark", "button", "progress", "divider", "frames", "canvas", "icon",
    "image", "badge",
];
/// The keys any part but a plain string may carry besides its own: its motion.
pub const MOTION_KEYS: [&str; 3] = ["loop", "spin", "transition"];

/// Reads a view.
pub fn parse_view(value: &Value) -> Result<Node, String> {
    let view = node(value, 1, &mut Counts::default())?;
    if points(&view) > canvas::MAX_ALL_POINTS {
        return Err("the view's lines and polygons have more than 20000 points".into());
    }
    Ok(view)
}

/// The points of all canvases' lines and polygons in `node`.
fn points(node: &Node) -> usize {
    match node {
        Node::Column(parts) | Node::Row(parts) | Node::Frames { frames: parts, .. } => {
            parts.iter().map(points).sum()
        }
        Node::Moving(part, _) | Node::Styled(part, _) => points(part),
        Node::Canvas(canvas) => canvas.points(),
        _ => 0,
    }
}

fn node(value: &Value, depth: usize, count: &mut Counts) -> Result<Node, String> {
    count.all += 1;
    count.drawn += usize::from(!count.listed);
    if count.drawn > MAX_NODES {
        return Err("the view has more than 2000 parts outside a scroll column".into());
    }
    if count.all > MAX_LISTED {
        return Err("the view has more than 50000 parts".into());
    }
    if depth > MAX_DEPTH {
        return Err("the view is nested deeper than 16".into());
    }
    let object = match value {
        Value::String(text) => {
            return Ok(Node::Text { text: cut(text), tone: Tone::Normal, bold: false });
        }
        Value::Object(object) => object,
        _ => return Err("a part of the view is neither text nor an object".into()),
    };
    let kind = NODES.iter().find(|k| object.contains_key(**k)).copied();
    let kind = kind.ok_or_else(|| "a part of the view has none of the known kinds".to_string())?;
    let allowed: &[&str] = match kind {
        "text" => &["text", "tone", "bold"],
        "button" => &["button", "onClick"],
        "frames" => &["frames", "ms"],
        "canvas" => &["canvas", "width", "height", "onClick", "zoom"],
        "icon" => &["icon", "size"],
        other => &[other],
    };
    let unknown = |k: &&String| {
        let k = k.as_str();
        !allowed.contains(&k) && !MOTION_KEYS.contains(&k) && !LOOK_KEYS.contains(&k)
    };
    if let Some(key) = object.keys().find(unknown) {
        return Err(format!("a {kind} of the view has the unknown key \"{key}\""));
    }
    let part = part(kind, object, depth, count)?;
    let moving = moves(kind, object)?;
    let part =
        if moving == Motion::default() { part } else { Node::Moving(Box::new(part), moving) };
    let look = look(kind, object)?;
    Ok(if look == Look::default() { part } else { Node::Styled(Box::new(part), Box::new(look)) })
}

/// A number from `min` to `max`.
fn number(
    object: &Map<String, Value>,
    key: &str,
    min: f32,
    max: f32,
) -> Result<Option<f32>, String> {
    let Some(value) = object.get(key) else { return Ok(None) };
    let n = value.as_f64().filter(|n| n.is_finite()).map(|n| n as f32);
    let n = n.filter(|n| (min..=max).contains(n));
    n.map(Some).ok_or_else(|| format!("{key} is not a number from {min} to {max}"))
}

/// A colour: a role's name or `#rrggbb`.
fn colour(object: &Map<String, Value>, key: &str) -> Result<Option<Colour>, String> {
    let Some(value) = object.get(key) else { return Ok(None) };
    let text = value.as_str().unwrap_or_default();
    if let Some((_, role)) = ROLES.iter().find(|(name, _)| *name == text) {
        return Ok(Some(Colour::Role(*role)));
    }
    let hex =
        text.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    let rgb = hex.and_then(|h| u32::from_str_radix(h, 16).ok());
    rgb.map(|rgb| Some(Colour::Rgb(rgb)))
        .ok_or_else(|| format!("{key} is neither a theme role nor #rrggbb"))
}

/// `true`, `false` or left out.
fn flag(object: &Map<String, Value>, key: &str) -> Result<bool, String> {
    match object.get(key) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("{key} is not true or false")),
    }
}

/// The id the prelude gave a click's function.
fn click_id(object: &Map<String, Value>, key: &str) -> Result<Option<u32>, String> {
    let Some(value) = object.get(key) else { return Ok(None) };
    let id = value.as_u64().and_then(|c| u32::try_from(c).ok());
    id.map(Some).ok_or_else(|| format!("{key} is not a function"))
}

/// The look keys of a part of `kind`.
fn look(kind: &str, object: &Map<String, Value>) -> Result<Look, String> {
    let hover = match object.get("hover") {
        None => None,
        Some(Value::Object(paint)) => {
            if let Some(key) = paint.keys().find(|k| !["color", "background"].contains(&k.as_str()))
            {
                return Err(format!("a hover look has the unknown key \"{key}\""));
            }
            Some(Paint { color: colour(paint, "color")?, background: colour(paint, "background")? })
        }
        Some(_) => return Err("hover is `{ color, background }`".into()),
    };
    // A key a part of this kind would not show refuses the view, as an unknown one does.
    let lined = ["row", "column"].contains(&kind);
    for (key, takes) in [
        ("gap", lined),
        ("align", lined),
        ("color", ["text", "icon", "badge"].contains(&kind)),
        ("fontSize", ["text", "button", "badge", "row", "column"].contains(&kind)),
        ("weight", ["text", "button", "badge", "row", "column"].contains(&kind)),
    ] {
        if !takes && object.contains_key(key) {
            return Err(format!("a {kind} does not take {key}"));
        }
    }
    if kind != "text" && hover.is_some_and(|h| h.color.is_some()) {
        return Err(format!("a {kind}'s hover look takes no color: only a text's does"));
    }
    let scroll = flag(object, "scroll")?;
    if scroll && kind != "column" {
        return Err("scroll takes only a column".into());
    }
    // A button's onClick is its own; a canvas's width, height and onClick are too (#1056).
    let own = kind == "canvas";
    let clicks = Clicks {
        left: if own || kind == "button" { None } else { click_id(object, "onClick")? },
        right: click_id(object, "onRightClick")?,
        double: click_id(object, "onDoubleClick")?,
        middle: click_id(object, "onMiddleClick")?,
    };
    let tip = match object.get("tip") {
        None => None,
        Some(Value::String(tip)) => Some(cut(tip)),
        Some(_) => return Err("a tip is not text".into()),
    };
    let align = match object.get("align").map(|a| a.as_str()) {
        None => None,
        Some(Some("start")) => Some(Align::Start),
        Some(Some("center")) => Some(Align::Center),
        Some(Some("end")) => Some(Align::End),
        Some(_) => return Err("align is one of start, center, end".into()),
    };
    let weight = number(object, "weight", 400.0, 700.0)?.map(|w| (w / 100.0).round() as u16 * 100);
    Ok(Look {
        tip,
        width: if own { None } else { number(object, "width", 0.0, 4000.0)? },
        height: if own { None } else { number(object, "height", 0.0, 4000.0)? },
        grow: flag(object, "grow")?,
        padding: number(object, "padding", 0.0, 200.0)?,
        gap: number(object, "gap", 0.0, 200.0)?,
        align,
        color: colour(object, "color")?,
        background: colour(object, "background")?,
        font_size: number(object, "fontSize", 8.0, 48.0)?,
        weight,
        hover,
        selected: flag(object, "selected")?,
        hover_only: flag(object, "hoverOnly")?,
        scroll,
        clicks,
    })
}

/// Finds each image's SVG among the mod's files (`files`: path and text); an image that is not
/// an `.svg` of its folder, is too large, or reaches outside itself refuses the view, and so do
/// images of more than [`MAX_IMAGES`] in all.
pub fn find_images(
    node: &mut Node,
    files: &dyn Fn(&str) -> Option<Arc<str>>,
) -> Result<(), String> {
    find_within(node, files, &mut 0)
}

fn find_within(
    node: &mut Node,
    files: &dyn Fn(&str) -> Option<Arc<str>>,
    total: &mut usize,
) -> Result<(), String> {
    match node {
        Node::Image { path, svg } => {
            let text = path.to_ascii_lowercase().ends_with(".svg").then(|| files(path)).flatten();
            let text = text.filter(|t| t.len() <= MAX_IMAGE && t.contains("<svg"));
            let text =
                text.ok_or_else(|| format!("image {path} is not an SVG of the mod's folder"))?;
            if !canvas::self_contained(&text) {
                return Err(format!("image {path} links to something outside itself"));
            }
            *total += text.len();
            if *total > MAX_IMAGES {
                return Err("the view's images are larger than 1 MB in all".into());
            }
            *svg = Some(text);
        }
        Node::Column(parts) | Node::Row(parts) | Node::Frames { frames: parts, .. } => {
            for part in parts {
                find_within(part, files, total)?;
            }
        }
        Node::Moving(part, _) | Node::Styled(part, _) => find_within(part, files, total)?,
        _ => {}
    }
    Ok(())
}

fn part(
    kind: &str,
    object: &Map<String, Value>,
    depth: usize,
    count: &mut Counts,
) -> Result<Node, String> {
    let children = |list: &Value, count: &mut Counts| -> Result<Vec<Node>, String> {
        let Value::Array(items) = list else { return Err(format!("a {kind} is not a list")) };
        items.iter().map(|item| node(item, depth + 1, count)).collect()
    };
    Ok(match kind {
        "column" if object.get("scroll") == Some(&Value::Bool(true)) => {
            let Value::Array(items) = &object["column"] else {
                return Err("a column is not a list".into());
            };
            let listed = count.listed;
            count.listed = true;
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                // A row on screen is drawn whole: each counts as drawn parts on its own.
                let before = count.all;
                let part = node(item, depth + 1, count);
                if count.all - before > MAX_ROW {
                    count.listed = listed;
                    return Err("a row of a scroll column has more than 100 parts".into());
                }
                parts.push(part.inspect_err(|_| count.listed = listed)?);
            }
            count.listed = listed;
            Node::Column(parts)
        }
        "column" => Node::Column(children(&object["column"], count)?),
        "row" => Node::Row(children(&object["row"], count)?),
        "text" => text(object)?,
        "mark" => {
            let state = object["mark"].as_str().filter(|s| STATES.contains(s));
            Node::Mark(state.ok_or("a mark takes a state's name")?.to_owned())
        }
        "button" => {
            let label = object["button"].as_str().ok_or("a button's label is not text")?;
            let click = object.get("onClick").and_then(Value::as_u64);
            let click =
                click.and_then(|c| u32::try_from(c).ok()).ok_or("a button has no onClick")?;
            Node::Button { label: cut(label), click }
        }
        "progress" => {
            let p = object["progress"].as_f64().filter(|p| p.is_finite());
            Node::Progress(p.ok_or("a progress is not a number")?.clamp(0.0, 1.0) as f32)
        }
        "frames" => {
            let frames = children(&object["frames"], count)?;
            if frames.is_empty() || frames.len() > motion::MAX_FRAMES {
                return Err("frames take 1 to 100 parts".into());
            }
            let ms = object.get("ms").ok_or("frames have no ms")?;
            Node::Frames { frames, ms: ms_of(ms, "frames' ms", motion::MIN_MS, motion::MAX_MS)? }
        }
        "canvas" => {
            // Each shape is a part drawn: it counts as the view's parts do.
            let before = count.drawn;
            let canvas = canvas::parse(object, &mut count.drawn, MAX_NODES, |o| moves("shape", o))?;
            count.all += count.drawn - before;
            Node::Canvas(Box::new(canvas))
        }
        "icon" => {
            let name = object["icon"].as_str().filter(|n| ICONS.contains(n));
            let name = name.ok_or("an icon takes one of Manifold's icon names")?.to_owned();
            Node::Icon { name, size: number(object, "size", 8.0, 48.0)?.unwrap_or(14.0) }
        }
        "image" => {
            let path = object["image"].as_str().ok_or("an image's path is not text")?;
            let path = path.trim_start_matches("./");
            if path.is_empty() || path.split('/').any(|p| p.is_empty() || p == "..") {
                return Err(format!("image {path} is not a path inside the mod's folder"));
            }
            Node::Image { path: path.to_owned(), svg: None }
        }
        "badge" => {
            let n = object["badge"].as_u64().and_then(|n| u32::try_from(n).ok());
            Node::Badge(n.ok_or("a badge is a whole number")?)
        }
        _ => match object["divider"] {
            Value::Bool(true) => Node::Divider,
            _ => return Err("a divider is `{ divider: true }`".into()),
        },
    })
}

/// Milliseconds from `min` to `max`, a whole number.
fn ms_of(value: &Value, what: &str, min: u32, max: u32) -> Result<u32, String> {
    value
        .as_u64()
        .and_then(|ms| u32::try_from(ms).ok())
        .filter(|ms| (min..=max).contains(ms))
        .ok_or_else(|| format!("{what} is not a whole number of ms from {min} to {max}"))
}

/// The motion keys of a part of `kind`.
fn moves(kind: &str, object: &Map<String, Value>) -> Result<Motion, String> {
    let mut moving = Motion::default();
    if let Some(value) = object.get("loop") {
        moving.looping = Some(looping(kind, value)?);
    }
    if let Some(value) = object.get("spin") {
        if kind != "mark" {
            return Err("spin turns only a mark".into());
        }
        moving.spin_ms = Some(ms_of(value, "a spin", motion::MIN_MS, motion::MAX_MS)?);
    }
    if let Some(value) = object.get("transition") {
        let max = motion::MAX_TRANSITION_MS;
        moving.transition_ms = Some(ms_of(value, "a transition", 0, max)?);
    }
    Ok(moving)
}

fn looping(kind: &str, value: &Value) -> Result<Loop, String> {
    let Value::Object(object) = value else {
        return Err("a loop is `{ property, from, to, period }`".into());
    };
    if let Some(key) =
        object.keys().find(|k| !["property", "from", "to", "period"].contains(&k.as_str()))
    {
        return Err(format!("a loop has the unknown key \"{key}\""));
    }
    let property = object.get("property").and_then(Value::as_str).and_then(Property::of);
    let property = property.ok_or("a loop's property is one of opacity, x, y, size")?;
    if property == Property::Size && kind != "mark" {
        return Err("a loop of size takes only a mark".into());
    }
    let (low, high) = property.range();
    let end = |key: &str| -> Result<f32, String> {
        let v = object.get(key).and_then(Value::as_f64).filter(|v| v.is_finite());
        let v = v.ok_or_else(|| format!("a loop's {key} is not a number"))? as f32;
        Ok(v.clamp(low, high))
    };
    let period = object.get("period").ok_or("a loop has no period")?;
    let period_ms = ms_of(period, "a loop's period", motion::MIN_MS, motion::MAX_MS)?;
    Ok(Loop { property, from: end("from")?, to: end("to")?, period_ms })
}

fn cut(text: &str) -> String {
    text.chars().take(MAX_TEXT).collect()
}

fn text(object: &Map<String, Value>) -> Result<Node, String> {
    let text = cut(object["text"].as_str().ok_or("a text is not text")?);
    let tone = match object.get("tone") {
        None => Tone::Normal,
        Some(t) => t.as_str().and_then(Tone::of).ok_or("a text's tone is not one of the six")?,
    };
    let bold = match object.get("bold") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("a text's bold is not true or false".into()),
    };
    Ok(Node::Text { text, tone, bold })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_view_of_the_six_kinds_reads() {
        let view = json!({ "column": [
            "Agents",
            { "row": [{ "mark": "working" }, { "text": "build", "tone": "dim", "bold": true }] },
            { "button": "Open", "onClick": 3 },
            { "progress": 1.5 },
            { "divider": true },
        ]});
        let Node::Column(parts) = parse_view(&view).unwrap() else { panic!("not a column") };
        assert_eq!(parts[0], Node::Text { text: "Agents".into(), tone: Tone::Normal, bold: false });
        assert_eq!(parts[2], Node::Button { label: "Open".into(), click: 3 });
        assert_eq!(parts[3], Node::Progress(1.0));
        assert_eq!(parts[4], Node::Divider);
    }

    #[test]
    fn a_look_icons_images_and_badges_read() {
        let view = json!({ "row": [
            { "icon": "branch", "size": 16, "color": "accent", "tip": "Branch" },
            { "text": "x", "width": 120, "padding": 4, "background": "#102030", "weight": 600 },
            { "image": "./img/logo.svg", "width": 24, "height": 24 },
            { "badge": 3, "grow": true },
        ], "gap": 4, "align": "center" });
        let Node::Styled(row, look) = parse_view(&view).unwrap() else { panic!("no look") };
        assert_eq!((look.gap, look.align), (Some(4.0), Some(Align::Center)));
        let Node::Row(parts) = *row else { panic!("not a row") };
        let Node::Styled(icon, look) = &parts[0] else { panic!("{:?}", parts[0]) };
        assert_eq!(**icon, Node::Icon { name: "branch".into(), size: 16.0 });
        assert_eq!(look.color, Some(Colour::Role(Role::Accent)));
        assert_eq!(look.tip.as_deref(), Some("Branch"));
        let Node::Styled(_, look) = &parts[1] else { panic!("{:?}", parts[1]) };
        assert_eq!((look.width, look.padding, look.weight), (Some(120.0), Some(4.0), Some(600)));
        assert_eq!(look.background, Some(Colour::Rgb(0x102030)));
        let Node::Styled(image, _) = &parts[2] else { panic!("{:?}", parts[2]) };
        assert_eq!(**image, Node::Image { path: "img/logo.svg".into(), svg: None });
        let Node::Styled(badge, look) = &parts[3] else { panic!("{:?}", parts[3]) };
        assert_eq!((&**badge, look.grow), (&Node::Badge(3), true));
    }

    #[test]
    fn a_look_out_of_its_rules_is_refused() {
        for (bad, says) in [
            (json!({ "icon": "rocket" }), "icon names"),
            (json!({ "text": "a", "color": "red" }), "theme role"),
            (json!({ "text": "a", "color": "#f00" }), "theme role"),
            (json!({ "text": "a", "width": -1 }), "width"),
            (json!({ "text": "a", "fontSize": 100 }), "fontSize"),
            (json!({ "text": "a", "align": "middle" }), "align"),
            (json!({ "text": "a", "tip": 3 }), "tip"),
            (json!({ "image": "../x.svg" }), "inside"),
            (json!({ "badge": -1 }), "whole number"),
        ] {
            let err = parse_view(&bad).unwrap_err();
            assert!(err.contains(says), "{bad}: {err}");
        }
    }

    #[test]
    fn an_image_is_an_svg_of_the_mods_folder() {
        let files = |path: &str| (path == "logo.svg").then(|| Arc::from("<svg/>"));
        let mut found = parse_view(&json!({ "image": "logo.svg" })).unwrap();
        find_images(&mut found, &files).unwrap();
        assert_eq!(found, Node::Image { path: "logo.svg".into(), svg: Some(Arc::from("<svg/>")) });
        let outside = |_: &str| Some(Arc::from(r#"<svg><image href="file:///C:/x.png"/></svg>"#));
        let mut node = parse_view(&json!({ "image": "a.svg" })).unwrap();
        assert!(find_images(&mut node, &outside).unwrap_err().contains("outside"));
        let share = |_: &str| Some(Arc::from(r"<svg><use xlink:HREF = '\\host\s#a'/></svg>"));
        assert!(find_images(&mut node, &share).unwrap_err().contains("outside"));
        let styled = |_: &str| Some(Arc::from("<svg><style>a{fill:url(http://x)}</style></svg>"));
        assert!(find_images(&mut node, &styled).unwrap_err().contains("outside"));
        let declared = |_: &str| {
            let svg = r##"<!DOCTYPE s [<!ENTITY x "file:///C:/x">]><svg><image href="#a"/></svg>"##;
            Some(Arc::from(svg))
        };
        assert!(find_images(&mut node, &declared).unwrap_err().contains("outside"));
        let escaped =
            |_: &str| Some(Arc::from(r"<svg><style>a{fill:\75rl(http://x)}</style></svg>"));
        assert!(find_images(&mut node, &escaped).unwrap_err().contains("outside"));
        let tool = |_: &str| {
            let svg = r#"<?xml version="1.0"?><!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd"><svg/>"#;
            Some(Arc::from(svg))
        };
        assert!(find_images(&mut node, &tool).is_ok(), "a design tool's DOCTYPE declares nothing");
        let inside =
            |_: &str| Some(Arc::from(r##"<svg><use href="#a"/><g fill="url(#g)"/></svg>"##));
        assert!(find_images(&mut node, &inside).is_ok());
        let big = |_: &str| Some(Arc::from(format!("<svg>{}</svg>", "x".repeat(MAX_IMAGE - 20))));
        let mut many = parse_view(&json!({ "row": vec![json!({ "image": "a.svg" }); 5] })).unwrap();
        assert!(find_images(&mut many, &big).unwrap_err().contains("1 MB"));
        for missing in ["gone.svg", "logo.png"] {
            let mut node = parse_view(&json!({ "column": [{ "image": missing }] })).unwrap();
            assert!(find_images(&mut node, &files).is_err(), "{missing}");
        }
    }

    /// #1048: WHEN a mod marks a part selected THEN it shows the selected look
    /// (its colour: `smoke`).
    #[test]
    fn hover_selected_clicks_and_scroll_read() {
        let view = json!({ "column": [
            { "text": "a", "hover": { "background": "raised", "color": "accent" }, "selected": true,
              "onClick": 1, "onRightClick": 2, "onDoubleClick": 3, "onMiddleClick": 4 },
            { "button": "x", "onClick": 5, "hoverOnly": true },
        ], "scroll": true });
        let Node::Styled(column, look) = parse_view(&view).unwrap() else { panic!("no look") };
        assert!(look.scroll);
        let Node::Column(parts) = *column else { panic!("not a column") };
        let Node::Styled(_, look) = &parts[0] else { panic!("{:?}", parts[0]) };
        let hover = Paint {
            color: Some(Colour::Role(Role::Accent)),
            background: Some(Colour::Role(Role::Raised)),
        };
        assert_eq!((look.hover, look.selected), (Some(hover), true));
        let clicks = Clicks { left: Some(1), right: Some(2), double: Some(3), middle: Some(4) };
        assert_eq!(look.clicks, clicks);
        // A button's onClick stays its own press.
        let Node::Styled(button, look) = &parts[1] else { panic!("{:?}", parts[1]) };
        assert_eq!(**button, Node::Button { label: "x".into(), click: 5 });
        assert_eq!((look.clicks, look.hover_only), (Clicks::default(), true));
        for (bad, says) in [
            (json!({ "row": [], "scroll": true }), "only a column"),
            (json!({ "text": "a", "hover": { "opacity": 1 } }), "unknown key"),
            (json!({ "text": "a", "onRightClick": "x" }), "not a function"),
            (json!({ "text": "a", "selected": 1 }), "true or false"),
            (json!({ "row": ["a"], "color": "danger" }), "does not take color"),
            (json!({ "text": "a", "gap": 4 }), "does not take gap"),
            (json!({ "icon": "lock", "fontSize": 12 }), "does not take fontSize"),
            (json!({ "row": ["a"], "hover": { "color": "accent" } }), "takes no color"),
        ] {
            let err = parse_view(&bad).unwrap_err();
            assert!(err.contains(says), "{bad}: {err}");
        }
    }

    #[test]
    fn a_plain_string_is_normal_text() {
        assert_eq!(
            parse_view(&json!("hi")).unwrap(),
            Node::Text { text: "hi".into(), tone: Tone::Normal, bold: false }
        );
    }

    #[test]
    fn a_view_of_2001_nodes_or_depth_17_is_refused() {
        let wide = json!({ "column": vec![json!("x"); MAX_NODES] });
        assert!(parse_view(&wide).unwrap_err().contains("more than 2000"));
        // A scroll column's parts are drawn only while on screen: they count apart.
        let list = json!({ "column": vec![json!("x"); MAX_LISTED - 1], "scroll": true });
        assert!(parse_view(&list).is_ok());
        let long = json!({ "column": vec![json!("x"); MAX_LISTED], "scroll": true });
        assert!(parse_view(&long).unwrap_err().contains("more than 50000"));
        // A row of a list is drawn whole once on screen: it counts as drawn parts on its own.
        let big = json!({ "column": [{ "row": vec![json!("x"); MAX_NODES] }], "scroll": true });
        assert!(parse_view(&big).unwrap_err().contains("a row of a scroll column"));
        let fits = json!({ "column": vec![json!("x"); MAX_NODES - 1] });
        assert!(parse_view(&fits).is_ok());
        let mut deep = json!("x");
        for _ in 0..MAX_DEPTH {
            deep = json!({ "row": [deep] });
        }
        assert!(parse_view(&deep).unwrap_err().contains("deeper than 16"));
    }

    #[test]
    fn an_unknown_node_or_tone_is_refused() {
        assert!(parse_view(&json!({ "text": "x", "tone": "red" })).is_err());
        assert!(parse_view(&json!({ "text": "x", "color": "#f00" })).is_err());
        assert!(parse_view(&json!({ "button": "x" })).is_err());
        assert!(parse_view(&json!(3)).is_err());
    }

    #[test]
    fn a_mark_takes_only_a_state_word() {
        for state in STATES {
            assert_eq!(parse_view(&json!({ "mark": state })).unwrap(), Node::Mark(state.into()));
        }
        assert!(parse_view(&json!({ "mark": "approval" })).is_err());
    }

    #[test]
    fn a_long_text_or_label_is_cut() {
        let long = "x".repeat(MAX_TEXT + 10);
        let view = json!({ "column": [long, { "text": long }, { "button": long, "onClick": 1 }] });
        let Node::Column(parts) = parse_view(&view).unwrap() else { panic!("not a column") };
        for part in parts {
            let (Node::Text { text, .. } | Node::Button { label: text, .. }) = part else {
                panic!("not a text or a button")
            };
            assert_eq!(text.chars().count(), MAX_TEXT);
        }
    }

    #[test]
    fn frames_and_motion_read() {
        let view = json!({ "column": [
            { "frames": ["◐", "◓", { "mark": "working" }], "ms": 120 },
            { "mark": "working", "spin": 800 },
            { "text": "hi", "loop": { "property": "opacity", "from": 0.3, "to": 1, "period": 1200 } },
            { "progress": 0.5, "transition": 300 },
            { "mark": "idle", "loop": { "property": "size", "from": 6, "to": 900, "period": 500 } },
        ]});
        let Node::Column(parts) = parse_view(&view).unwrap() else { panic!("not a column") };
        let Node::Frames { frames, ms: 120 } = &parts[0] else { panic!("{:?}", parts[0]) };
        assert_eq!(frames.len(), 3);
        let Node::Moving(mark, m) = &parts[1] else { panic!("{:?}", parts[1]) };
        assert_eq!((**mark).clone(), Node::Mark("working".into()));
        assert_eq!(m.spin_ms, Some(800));
        let Node::Moving(_, m) = &parts[2] else { panic!("{:?}", parts[2]) };
        let l = m.looping.unwrap();
        assert_eq!((l.property, l.from, l.to, l.period_ms), (Property::Opacity, 0.3, 1.0, 1200));
        let Node::Moving(_, m) = &parts[3] else { panic!("{:?}", parts[3]) };
        assert_eq!(m.transition_ms, Some(300));
        let Node::Moving(_, m) = &parts[4] else { panic!("{:?}", parts[4]) };
        assert_eq!(m.looping.unwrap().to, motion::SIZE_RANGE.1, "clamped to its range");
    }

    #[test]
    fn a_look_is_the_same_whatever_the_click_ids() {
        let view = |label: &str, click: u32, ms: u32| {
            let button = json!({ "button": label, "onClick": click });
            let view = json!({ "column": [
                { "row": ["Build", button], "transition": 300 },
                { "frames": [button, "x"], "ms": ms },
            ]});
            parse_view(&view).unwrap()
        };
        let first = view("Retry", 1, 100);
        assert_ne!(first, view("Retry", 2, 100));
        assert!(first.same_look(&view("Retry", 2, 100)));
        assert!(!first.same_look(&view("Stop", 1, 100)));
        assert!(!first.same_look(&view("Retry", 1, 200)));
        assert!(!first.same_look(&parse_view(&json!({ "column": [] })).unwrap()));

        let canvas = |click: u32, r: u32| {
            let shapes = json!([{ "circle": [5, 5, r], "id": "a" }]);
            parse_view(&json!({ "canvas": shapes, "width": 10, "height": 10, "onClick": click }))
                .unwrap()
        };
        assert!(canvas(1, 2).same_look(&canvas(2, 2)));
        assert!(!canvas(1, 2).same_look(&canvas(1, 3)));
    }

    #[test]
    fn motion_out_of_its_rules_is_refused() {
        for (bad, says) in [
            (json!({ "frames": [], "ms": 100 }), "1 to 100"),
            (json!({ "frames": ["a"] }), "no ms"),
            (json!({ "frames": ["a"], "ms": 10 }), "from 50"),
            (json!({ "text": "a", "spin": 500 }), "only a mark"),
            (
                json!({ "text": "a", "loop": { "property": "size", "from": 1, "to": 2, "period": 500 } }),
                "only a mark",
            ),
            (
                json!({ "text": "a", "loop": { "property": "colour", "from": 1, "to": 2, "period": 500 } }),
                "one of",
            ),
            (json!({ "text": "a", "loop": { "property": "x", "from": 1, "to": 2 } }), "no period"),
            (
                json!({ "text": "a", "loop": { "property": "x", "from": 1, "to": 2, "period": 500, "ease": 1 } }),
                "unknown key",
            ),
            (json!({ "text": "a", "transition": 6000 }), "0 to 5000"),
            (json!({ "text": "a", "every": 100 }), "unknown key"),
        ] {
            let err = parse_view(&bad).unwrap_err();
            assert!(err.contains(says), "{bad}: {err}");
        }
    }
}
