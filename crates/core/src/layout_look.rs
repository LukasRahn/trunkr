//! A layout's look (#1022): what any node of a layout file sets about how it looks (`look`), and
//! how the panes' block frames each pane (`frame`). UI-free: the app draws what [`resolve`] and
//! [`frame_of`] give it (`workspace/areas.rs`, the pane cards).
//!
//! The nearest node up the tree that sets a key wins, so the file's own `look` (the root) sets
//! the layout's look and a block can differ. A background is the exception: it is painted where
//! it is set, and a node without one shows what lies under it. A theme file's `style` fills what
//! a layout leaves unset; a theme file the user picked wins over both for what it sets
//! ([`with_theme`], on every node's resolved look).
//!
//! Read as the rest of a layout file is (`window_layout`): a value of the wrong kind refuses the
//! file with one short line naming where, a key this version does not know warns.

use serde_json::{Map, Value};

use crate::chrome::Rgba;
use crate::theme_file::{Problem, shown};
use crate::theme_style::{self, Background, Fit, MAX_STOPS, Style};

/// The largest corner radius a look sets, in pixels.
pub const MAX_RADIUS: f32 = 24.0;
/// The widest border a look sets, in pixels.
pub const MAX_BORDER: f32 = 8.0;
/// The most padding and gap a look sets, in pixels.
pub const MAX_SPACE: f32 = 48.0;
/// The largest blur of a shadow, in pixels.
pub const MAX_BLUR: f32 = 48.0;
/// Decided (#1022): a theme file's `style` wins over a layout's look for what it sets. Every
/// theme is the user's pick (a layout names none), and a built-in theme sets nothing.
pub const THEME_IS_PICKED: bool = true;
/// The gap between panes today, which a frame without `gap` keeps.
pub const PANE_GAP: f32 = 8.0;

/// What a node's `look` sets; `None`: as the node above it, or the window without a look.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    /// Painted where it is set only: a node without one shows what lies under it.
    pub background: Option<Paint>,
    pub border: Option<Border>,
    pub radius: Option<f32>,
    pub shadow: Option<Shadow>,
    /// The room between a node's edge and what it holds.
    pub padding: Option<f32>,
    /// The room between the children of a row or a column.
    pub gap: Option<f32>,
    /// A line in the middle of that gap; `Some(None)`: none, as today.
    pub divider: Option<Option<Rgba>>,
    /// At the root only: the desktop shows through translucent colours, blurred, where the
    /// system can.
    pub window_blur: bool,
}

/// A background: one colour, or a gradient at an angle.
#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
    Colour(Rgba),
    /// `angle` in degrees as CSS has it: 180 runs from top to bottom, 90 from left to right.
    Gradient {
        angle: f32,
        stops: Vec<Rgba>,
    },
    /// A picture of the themes folder (#1090), as a theme's `style` takes one: the app reads
    /// and checks the file (`bytes`); one it refuses is no background.
    Image(Background),
}

/// A line round a node; `width` 0: none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Border {
    pub width: f32,
    /// `None`: the theme's line colour.
    pub colour: Option<Rgba>,
}

/// A shadow under a node.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub colour: Rgba,
    pub blur: f32,
    /// How far down it falls.
    pub y: f32,
}

/// How the panes' block frames each pane, per layout; `None`: as today.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    /// The room between two panes.
    pub gap: Option<f32>,
    pub radius: Option<f32>,
    pub background: Option<Paint>,
    pub border: Option<Border>,
    /// The border of the pane the keys go to.
    pub focus_border: Option<Border>,
    /// Whether a tab of one pane frames it; `None`: framed, as today.
    pub lone: Option<bool>,
    pub header: Option<Header>,
}

/// A mod drawn on each pane, a copy per pane that knows its pane (`manifold.props().pane`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// The mod's id.
    pub id: String,
    pub at: HeaderAt,
    pub show: HeaderShow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderAt {
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderShow {
    /// Always, in a row of its own: the terminal is that much shorter.
    Always,
    /// While the pointer is on the pane, drawn over the terminal, which keeps its size.
    Hover,
}

/// The keys of a `look`, with what each does: the guide's list.
pub const KEYS: [(&str, &str); 8] = [
    (
        "background",
        "a colour (`\"#1e3a8a\"`, `\"#1e3a8a80\"` translucent), a gradient \
        (`{\"gradient\": [\"#0f172a\", \"#1e3a8a\"], \"angle\": 135}`: 2 to 4 colours, `angle` in \
        degrees, 180 top to bottom, the default; more than 2 colours only at 0, 90, 180 or 270), \
        or a picture of the themes folder (`{\"image\": \"sky.jpg\", \"fit\": \"cover\"}`: a PNG or \
        JPEG put there first, no link, 4 MB at most; `fit` is `cover`, the default, or \
        `contain`; a picture changed later shows once the layout is saved again). Painted where it is set: a node without one shows the one under it.",
    ),
    (
        "border",
        "a line round the node: a colour (1 pixel), `{\"width\": 2, \"colour\": \"#38bdf8\"}` \
        (0 to 8; without `colour` the theme's line), or `\"none\"`.",
    ),
    ("radius", "the corner radius in pixels, 0 to 24."),
    (
        "shadow",
        "`{\"colour\": \"#00000080\", \"blur\": 16, \"y\": 4}` (`blur` 0 to 48, `y` -48 to 48), \
        or `\"none\"`.",
    ),
    ("padding", "the room inside the node's edge, 0 to 48 pixels."),
    ("gap", "the room between a row's or a column's children, 0 to 48 pixels (today 8)."),
    ("divider", "a 1-pixel line of this colour in the middle of that gap, or `\"none\"`."),
    (
        "windowBlur",
        "the file's own `look` only: `true` lets the desktop show through translucent colours, \
        blurred, where the system can (Windows 11, macOS).",
    ),
];

/// The keys of the panes' `frame`, with what each does: the guide's list.
pub const FRAME_KEYS: [(&str, &str); 7] = [
    ("gap", "the room between two panes, 0 to 48 pixels (today 8)."),
    ("radius", "each pane's corner radius, 0 to 24."),
    ("background", "each pane's background, as a look's (seen where the terminal is translucent)."),
    ("border", "each pane's line, as a look's."),
    (
        "focusBorder",
        "the line of the pane the keys go to. Without it: the accent, as wide as `border` and \
        never less than the theme's line.",
    ),
    ("lone", "`false`: a tab of one pane shows it without a frame. Default `true`."),
    (
        "header",
        "a mod drawn on each pane: `{\"mod\": \"<id>\", \"at\": \"top\", \"show\": \"always\"}`. \
        Each pane runs a copy of it, which reads its pane from `manifold.props().pane`. `at`: \
        `top` (default) or `bottom`; `show`: `always` (default, the terminal is that much \
        shorter) or `hover` (only while the pointer is on the pane, over the terminal, which \
        keeps its size). No bar while the mod is missing, off or failed.",
    ),
];

/// Reads a node's `look` at `path`; `root` allows `windowBlur`.
pub fn read(
    v: &Value,
    path: &str,
    root: bool,
    warnings: &mut Vec<Problem>,
) -> Result<Look, Problem> {
    let map = object(v, path)?;
    let mut look = Look::default();
    for (key, v) in map {
        let at = format!("{path}.{key}");
        match key.as_str() {
            "background" => look.background = paint(v, &at, warnings)?,
            "border" => look.border = Some(border(v, &at, warnings)?),
            "radius" => look.radius = Some(number(v, &at, 0.0, MAX_RADIUS)?),
            "shadow" => look.shadow = Some(shadow(v, &at, warnings)?),
            "padding" => look.padding = Some(number(v, &at, 0.0, MAX_SPACE)?),
            "gap" => look.gap = Some(number(v, &at, 0.0, MAX_SPACE)?),
            "divider" => look.divider = Some(none_or(v, &at, |v| theme_style::colour(&at, v))?),
            "windowBlur" if root => {
                look.window_blur =
                    v.as_bool().ok_or_else(|| Problem(format!("{at}: not true or false")))?;
            }
            "windowBlur" => warnings.push(Problem(format!("{at}: only the file's own look"))),
            _ => warnings.push(unknown(&at)),
        }
    }
    Ok(look)
}

/// Reads the panes' `frame` at `path`.
pub fn read_frame(v: &Value, path: &str, warnings: &mut Vec<Problem>) -> Result<Frame, Problem> {
    let map = object(v, path)?;
    let mut frame = Frame::default();
    for (key, v) in map {
        let at = format!("{path}.{key}");
        match key.as_str() {
            "gap" => frame.gap = Some(number(v, &at, 0.0, MAX_SPACE)?),
            "radius" => frame.radius = Some(number(v, &at, 0.0, MAX_RADIUS)?),
            "background" => frame.background = paint(v, &at, warnings)?,
            "border" => frame.border = Some(border(v, &at, warnings)?),
            "focusBorder" => frame.focus_border = Some(border(v, &at, warnings)?),
            "lone" => {
                frame.lone =
                    Some(v.as_bool().ok_or_else(|| Problem(format!("{at}: not true or false")))?);
            }
            "header" => frame.header = Some(header(v, &at, warnings)?),
            _ => warnings.push(unknown(&at)),
        }
    }
    Ok(frame)
}

fn header(v: &Value, path: &str, warnings: &mut Vec<Problem>) -> Result<Header, Problem> {
    let map = object(v, path)?;
    let mut id = None;
    let mut at = HeaderAt::Top;
    let mut show = HeaderShow::Always;
    for (key, v) in map {
        let here = format!("{path}.{key}");
        match key.as_str() {
            "mod" => {
                let name = v.as_str().filter(|n| mod_id(n));
                let name = name.ok_or_else(|| Problem(format!("{here}: not a mod's id")))?;
                id = Some(name.to_owned());
            }
            "at" => {
                at = match v.as_str() {
                    Some("top") => HeaderAt::Top,
                    Some("bottom") => HeaderAt::Bottom,
                    _ => return Err(Problem(format!("{here}: not \"top\" nor \"bottom\""))),
                }
            }
            "show" => {
                show = match v.as_str() {
                    Some("always") => HeaderShow::Always,
                    Some("hover") => HeaderShow::Hover,
                    _ => return Err(Problem(format!("{here}: not \"always\" nor \"hover\""))),
                }
            }
            _ => warnings.push(unknown(&here)),
        }
    }
    let id = id.ok_or_else(|| Problem(format!("{path}: no \"mod\"")))?;
    Ok(Header { id, at, show })
}

/// A mod's id as a layout's `mod:<id>` names one.
fn mod_id(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn object<'a>(v: &'a Value, path: &str) -> Result<&'a Map<String, Value>, Problem> {
    v.as_object().ok_or_else(|| Problem(format!("{path}: {} is not an object", shown(v))))
}

fn unknown(path: &str) -> Problem {
    crate::theme_file::unknown(path)
}

fn number(v: &Value, path: &str, min: f32, max: f32) -> Result<f32, Problem> {
    match v.as_f64() {
        Some(n) if (f64::from(min)..=f64::from(max)).contains(&n) => Ok(n as f32),
        _ => Err(Problem(format!("{path}: not a number from {min} to {max}"))),
    }
}

/// `"none"` as `None`, else what `read` makes of it.
fn none_or<T>(
    v: &Value,
    _path: &str,
    read: impl FnOnce(&Value) -> Result<T, Problem>,
) -> Result<Option<T>, Problem> {
    if v.as_str() == Some("none") { Ok(None) } else { read(v).map(Some) }
}

/// A background; `None`: one this version does not draw, with a warning.
fn paint(v: &Value, path: &str, warnings: &mut Vec<Problem>) -> Result<Option<Paint>, Problem> {
    if v.is_string() {
        return theme_style::colour(path, v).map(|c| Some(Paint::Colour(c)));
    }
    let map =
        v.as_object().ok_or_else(|| Problem(format!("{path}: not a colour nor a gradient")))?;
    if let Some(file) = map.get("image") {
        let file = theme_style::image_name(&format!("{path}.image"), file)?;
        let mut fit = Fit::Cover;
        for (key, v) in map {
            let at = format!("{path}.{key}");
            match key.as_str() {
                "image" => {}
                "fit" => {
                    fit = match v.as_str() {
                        Some("cover") => Fit::Cover,
                        Some("contain") => Fit::Contain,
                        _ => return Err(Problem(format!("{at}: not cover or contain"))),
                    }
                }
                _ => warnings.push(unknown(&at)),
            }
        }
        let image = Background { file, fit, opacity: 1.0, size: None, bytes: None };
        return Ok(Some(Paint::Image(image)));
    }
    let mut angle = 180.0;
    let mut stops = None;
    for (key, v) in map {
        let at = format!("{path}.{key}");
        match key.as_str() {
            "gradient" => {
                let list = v.as_array().filter(|l| (2..=MAX_STOPS).contains(&l.len()));
                let list = list.ok_or_else(|| {
                    Problem(format!("{at}: not a list of 2 to {MAX_STOPS} colours"))
                })?;
                let read: Result<Vec<Rgba>, Problem> = list
                    .iter()
                    .enumerate()
                    .map(|(i, c)| theme_style::colour(&format!("{at}[{i}]"), c))
                    .collect();
                stops = Some(read?);
            }
            "angle" => angle = number(v, &at, -360.0, 360.0)?.rem_euclid(360.0),
            _ => warnings.push(unknown(&at)),
        }
    }
    let stops = stops.ok_or_else(|| Problem(format!("{path}: no \"gradient\"")))?;
    if stops.len() > 2 && right_angle(angle).is_none() {
        let what = "more than 2 colours only at 0, 90, 180 or 270";
        return Err(Problem(format!("{path}.angle: {what}")));
    }
    Ok(Some(Paint::Gradient { angle, stops }))
}

/// `angle` as a quarter turn (0, 1, 2 or 3 for 0, 90, 180, 270 degrees); `None` between.
pub fn right_angle(angle: f32) -> Option<u8> {
    let quarter = angle.rem_euclid(360.0) / 90.0;
    (quarter.fract() == 0.0).then_some(quarter as u8)
}

fn border(v: &Value, path: &str, warnings: &mut Vec<Problem>) -> Result<Border, Problem> {
    if v.as_str() == Some("none") {
        return Ok(Border { width: 0.0, colour: None });
    }
    if v.is_string() {
        return Ok(Border { width: 1.0, colour: Some(theme_style::colour(path, v)?) });
    }
    let map = v.as_object().ok_or_else(|| {
        Problem(format!("{path}: not a colour, {{\"width\", \"colour\"}} nor \"none\""))
    })?;
    let mut out = Border { width: 1.0, colour: None };
    for (key, v) in map {
        let at = format!("{path}.{key}");
        match key.as_str() {
            "width" => out.width = number(v, &at, 0.0, MAX_BORDER)?,
            "colour" | "color" => out.colour = Some(theme_style::colour(&at, v)?),
            _ => warnings.push(unknown(&at)),
        }
    }
    Ok(out)
}

fn shadow(v: &Value, path: &str, warnings: &mut Vec<Problem>) -> Result<Shadow, Problem> {
    if v.as_str() == Some("none") {
        return Ok(Shadow { colour: Rgba::hexa(0, 0.0), blur: 0.0, y: 0.0 });
    }
    let map = object(v, path)?;
    let mut out = Shadow { colour: Rgba::hexa(0, 0.35), blur: 16.0, y: 4.0 };
    for (key, v) in map {
        let at = format!("{path}.{key}");
        match key.as_str() {
            "colour" | "color" => out.colour = theme_style::colour(&at, v)?,
            "blur" => out.blur = number(v, &at, 0.0, MAX_BLUR)?,
            "y" => out.y = number(v, &at, -MAX_BLUR, MAX_BLUR)?,
            _ => warnings.push(unknown(&at)),
        }
    }
    Ok(out)
}

impl Shadow {
    /// Whether it draws anything.
    pub fn shows(&self) -> bool {
        self.colour.a > 0.0 && (self.blur > 0.0 || self.y != 0.0)
    }
}

/// `child` over `parent`: each key `child` sets wins; the background and `windowBlur` are the
/// child's own only.
pub fn over(parent: &Look, child: &Look) -> Look {
    Look {
        background: child.background.clone(),
        border: child.border.or(parent.border),
        radius: child.radius.or(parent.radius),
        shadow: child.shadow.or(parent.shadow),
        padding: child.padding.or(parent.padding),
        gap: child.gap.or(parent.gap),
        divider: child.divider.or(parent.divider),
        window_blur: child.window_blur,
    }
}

/// The look a node shows: its own over each of `way`'s, from the root (`way[0]`, the file's
/// own `look`) down to the node (`way`'s last).
pub fn resolve(way: &[&Look]) -> Look {
    let mut out = Look::default();
    for look in way {
        out = over(&out, look);
    }
    out
}

/// What a node draws of `resolved` (its look over the nodes' above it, [`over`], as the theme
/// leaves that, [`with_theme`]): a block, tabs
/// or a stack (`leaf`) its card's keys as resolved, so every block of a layout is such a card; a
/// row or a column only what it sets itself, so a card is never framed twice. A background is
/// the node's own; the gap and the divider are its line's.
pub fn drawn(resolved: &Look, own: &Look, leaf: bool) -> Look {
    if leaf {
        return Look { background: own.background.clone(), window_blur: false, ..resolved.clone() };
    }
    Look {
        background: own.background.clone(),
        // As the theme left them, where the node sets them.
        border: own.border.and(resolved.border),
        radius: own.radius.and(resolved.radius),
        shadow: own.shadow,
        padding: own.padding,
        gap: resolved.gap,
        divider: resolved.divider,
        window_blur: false,
    }
}

/// What a theme's `style` makes of a resolved look: the theme fills what the layout leaves unset
/// (the radius, a border's width, the root's background from `ground`); a theme file the user
/// picked (`picked`) wins over the layout for what it sets. `root`: the look is the body's,
/// which `ground` is the background of.
pub fn with_theme(mut look: Look, style: &Style, picked: bool, root: bool) -> Look {
    let take = |mine: &mut Option<f32>, theirs: Option<f32>| {
        if theirs.is_some() && (picked || mine.is_none()) {
            *mine = theirs;
        }
    };
    take(&mut look.radius, style.radius);
    if let (Some(border), Some(width)) = (look.border.as_mut(), style.border_width)
        && picked
        && border.width > 0.0
    {
        border.width = width;
    }
    if root && let Some(ground) = &style.ground {
        let theirs = match ground {
            theme_style::Fill::Colour(c) => Paint::Colour(*c),
            theme_style::Fill::Gradient { across, stops } => {
                Paint::Gradient { angle: if *across { 90.0 } else { 180.0 }, stops: stops.clone() }
            }
        };
        if picked || look.background.is_none() {
            look.background = Some(theirs);
        }
    }
    look
}

/// A frame as a theme's `style` leaves it: as [`with_theme`], for the radius and the borders'
/// width.
pub fn frame_with_theme(mut frame: Frame, style: &Style, picked: bool) -> Frame {
    if let Some(r) = style.radius
        && (picked || frame.radius.is_none())
    {
        frame.radius = Some(r);
    }
    if let Some(width) = style.border_width.filter(|_| picked) {
        for border in [frame.border.as_mut(), frame.focus_border.as_mut()].into_iter().flatten() {
            if border.width > 0.0 {
                border.width = width;
            }
        }
    }
    frame
}

/// How the panes of a tab are framed: `frame` for `panes` of them. A lone pane without its frame
/// (`lone: false`) has no border, radius nor gap.
pub fn frame_of(frame: &Frame, panes: usize) -> Frame {
    if panes == 1 && frame.lone == Some(false) {
        let none = Some(Border { width: 0.0, colour: None });
        return Frame {
            radius: Some(0.0),
            border: none,
            focus_border: none,
            background: None,
            ..frame.clone()
        };
    }
    frame.clone()
}

/// The guide's section on looks and frames, with an example.
pub fn guide() -> String {
    let keys: String = KEYS.iter().map(|(k, what)| format!("- `{k}`: {what}\n")).collect();
    let frame: String = FRAME_KEYS.iter().map(|(k, what)| format!("- `{k}`: {what}\n")).collect();
    format!(
        "## `look`: how a node looks\n\n\
        The file's own `look` and any node's (a row, a column, tabs, a stack, or a block written \
        as `{{\"block\": \"files\", \"look\": {{…}}}}`) can set these; every key is optional. \
        The nearest node up the tree that sets a key wins, so the file's `look` sets the \
        layout's look and a node can differ. A theme file's `style` gives what a layout leaves \
        unset, and wins for what it sets, on any node.\n\n{keys}\n\
        ## `frame`: how each pane is framed\n\n\
        On the panes' block only: `{{\"block\": \"panes\", \"frame\": {{…}}}}`.\n\n{frame}\n\
        ### Example: cards on a gradient\n\n```json\n{LOOK_EXAMPLE}\n```\n"
    )
}

const LOOK_EXAMPLE: &str = r##"{
  "name": "Cards",
  "look": {
    "background": {"gradient": ["#0f172a", "#1e3a8a"], "angle": 135},
    "radius": 14,
    "gap": 12,
    "shadow": {"colour": "#00000066", "blur": 18, "y": 6}
  },
  "body": {"row": [
    {"id": "left", "stack": ["tabs", "workspaces", "account"], "size": 220,
     "look": {"background": "#0b1220cc", "border": "none"}},
    {"block": "panes", "frame": {
      "gap": 10, "radius": 12, "border": "#334155",
      "focusBorder": {"width": 2, "colour": "#38bdf8"}, "lone": false
    }}
  ]}
}"##;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn look(v: Value) -> Look {
        let mut warnings = Vec::new();
        let look = read(&v, "look", true, &mut warnings).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        look
    }

    fn refused(v: Value) -> String {
        read(&v, "look", true, &mut Vec::new()).unwrap_err().0
    }

    #[test]
    fn every_key_reads() {
        let l = look(json!({
            "background": {"gradient": ["#000000", "#ffffff"], "angle": 135},
            "border": {"width": 2, "colour": "#ff0000"},
            "radius": 12, "shadow": {"blur": 8}, "padding": 4, "gap": 10,
            "divider": "#00ff00", "windowBlur": true
        }));
        let stops = vec![Rgba::hex(0), Rgba::hex(0xffffff)];
        assert_eq!(l.background, Some(Paint::Gradient { angle: 135.0, stops }));
        assert_eq!(l.border, Some(Border { width: 2.0, colour: Some(Rgba::hex(0xff0000)) }));
        assert_eq!((l.radius, l.padding, l.gap), (Some(12.0), Some(4.0), Some(10.0)));
        assert_eq!(l.shadow.map(|s| s.blur), Some(8.0));
        assert_eq!(l.divider, Some(Some(Rgba::hex(0x00ff00))));
        assert!(l.window_blur);
        let none = look(json!({"border": "none", "divider": "none", "shadow": "none"}));
        assert_eq!(none.border.map(|b| b.width), Some(0.0));
        assert_eq!(none.divider, Some(None));
        assert!(!none.shadow.unwrap().shows());
        let mut warnings = Vec::new();
        let image = json!({"background": {"image": "sky.jpg", "fit": "contain"}});
        let Some(Paint::Image(bg)) = read(&image, "look", true, &mut warnings).unwrap().background
        else {
            panic!("no picture")
        };
        assert_eq!((bg.file.as_str(), bg.fit), ("sky.jpg", Fit::Contain));
        assert!(warnings.is_empty(), "{warnings:?}");
        let refused = |v| read(&json!({"background": v}), "look", true, &mut Vec::new());
        let out = refused(json!({"image": "../sky.jpg"})).unwrap_err();
        assert!(out.0.contains("not a file name in the themes folder"), "{out:?}");
        assert!(refused(json!({"image": "sky.gif"})).unwrap_err().0.contains("PNG or JPEG"));
        assert!(refused(json!({"image": "a.png", "fit": "tile"})).unwrap_err().0.contains("cover"));
    }

    #[test]
    fn wrong_values_refuse_with_where() {
        assert_eq!(refused(json!({"radius": 99})), "look.radius: not a number from 0 to 24");
        assert_eq!(
            refused(json!({"background": {"gradient": ["#000000", "#111111", "#222222"],
                "angle": 45}})),
            "look.background.angle: more than 2 colours only at 0, 90, 180 or 270"
        );
        assert!(refused(json!({"border": 3})).starts_with("look.border:"));
        assert_eq!(refused(json!({"windowBlur": "yes"})), "look.windowBlur: not true or false");
    }

    #[test]
    fn window_blur_is_the_roots_only() {
        let mut warnings = Vec::new();
        let l = read(&json!({"windowBlur": true}), "body.look", false, &mut warnings).unwrap();
        assert!(!l.window_blur);
        assert_eq!(warnings, [Problem("body.look.windowBlur: only the file's own look".into())]);
    }

    /// #1022: the nearest node up the tree wins, and a background is a node's own.
    #[test]
    fn the_nearest_node_wins_and_a_background_stays_where_it_is_set() {
        let root = look(json!({"background": "#101010", "radius": 4, "border": "#202020"}));
        let block = look(json!({"border": "#ff0000"}));
        let shown = resolve(&[&root, &Look::default(), &block]);
        assert_eq!(shown.border.and_then(|b| b.colour), Some(Rgba::hex(0xff0000)));
        assert_eq!(shown.radius, Some(4.0));
        assert_eq!(shown.background, None, "painted by the root, under it");
        let neighbour = resolve(&[&root, &Look::default()]);
        assert_eq!(neighbour.border.and_then(|b| b.colour), Some(Rgba::hex(0x202020)));
        assert_eq!(resolve(&[&root]).background, Some(Paint::Colour(Rgba::hex(0x101010))));
    }

    #[test]
    fn the_theme_fills_what_is_unset_and_a_picked_theme_wins() {
        let style = Style { radius: Some(0.0), border_width: Some(3.0), ..Style::default() };
        let layout = look(json!({"radius": 12, "border": "#ffffff"}));
        let kept = with_theme(layout.clone(), &style, false, true);
        assert_eq!((kept.radius, kept.border.map(|b| b.width)), (Some(12.0), Some(1.0)));
        let picked = with_theme(layout, &style, true, true);
        assert_eq!((picked.radius, picked.border.map(|b| b.width)), (Some(0.0), Some(3.0)));
        let unset = with_theme(Look::default(), &style, false, true);
        assert_eq!(unset.radius, Some(0.0));
        let ground = Style {
            ground: Some(theme_style::Fill::Colour(Rgba::hex(0x123456))),
            ..Style::default()
        };
        let bg = look(json!({"background": "#abcdef"}));
        let layout_wins = with_theme(bg.clone(), &ground, false, true).background;
        assert_eq!(layout_wins, Some(Paint::Colour(Rgba::hex(0xabcdef))));
        let theme_wins = with_theme(bg.clone(), &ground, true, true).background;
        assert_eq!(theme_wins, Some(Paint::Colour(Rgba::hex(0x123456))));
        assert_eq!(with_theme(Look::default(), &ground, true, false).background, None);
    }

    #[test]
    fn a_frame_reads_and_a_lone_pane_can_go_unframed() {
        let mut warnings = Vec::new();
        let v = json!({"gap": 12, "radius": 14, "border": "#334155",
            "focusBorder": {"width": 2, "colour": "#38bdf8"}, "lone": false,
            "header": {"mod": "pane-bar", "at": "bottom", "show": "hover"}});
        let frame = read_frame(&v, "frame", &mut warnings).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!((frame.gap, frame.radius), (Some(12.0), Some(14.0)));
        assert_eq!(frame.focus_border.map(|b| b.width), Some(2.0));
        let header =
            Header { id: "pane-bar".into(), at: HeaderAt::Bottom, show: HeaderShow::Hover };
        assert_eq!(frame.header, Some(header));
        let lone = frame_of(&frame, 1);
        assert_eq!(lone.border.map(|b| b.width), Some(0.0));
        assert_eq!(lone.radius, Some(0.0));
        assert_eq!(frame_of(&frame, 2), frame);
        let bad = read_frame(&json!({"header": {"at": "top"}}), "frame", &mut warnings);
        assert_eq!(bad.unwrap_err().0, "frame.header: no \"mod\"");
    }

    #[test]
    fn a_row_draws_only_its_own_card_keys_and_a_block_the_resolved() {
        let root = look(json!({"border": "#202020", "radius": 6, "gap": 12}));
        let own = Look::default();
        let resolved = over(&root, &own);
        let row = drawn(&resolved, &own, false);
        assert_eq!((row.border, row.radius, row.gap), (None, None, Some(12.0)));
        let block = drawn(&resolved, &own, true);
        assert_eq!((block.radius, block.gap), (Some(6.0), Some(12.0)));
        assert!(block.border.is_some());
    }

    /// Review (#1022), decided: a picked theme wins for what it sets on a node below the root
    /// too, and gives a row nothing that the row does not set itself.
    #[test]
    fn a_picked_theme_wins_over_a_nodes_own_look() {
        let style = Style { radius: Some(0.0), border_width: Some(3.0), ..Style::default() };
        let own = look(json!({"radius": 12, "border": "#ffffff"}));
        let themed = |own: &Look| with_theme(over(&Look::default(), own), &style, true, false);
        for leaf in [true, false] {
            let l = drawn(&themed(&own), &own, leaf);
            assert_eq!((l.radius, l.border.map(|b| b.width)), (Some(0.0), Some(3.0)), "{leaf}");
        }
        let plain = Look::default();
        assert_eq!(drawn(&themed(&plain), &plain, false), plain);
    }

    #[test]
    fn quarter_turns() {
        assert_eq!(right_angle(180.0), Some(2));
        assert_eq!(right_angle(-90.0), Some(3));
        assert_eq!(right_angle(45.0), None);
    }
}
