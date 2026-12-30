//! A theme file's `style` (#997): what a theme changes besides its colours, so a look can have
//! other shapes. The UI font, the corners' radius, the width of the lines, a fill (one colour or
//! a gradient) for the title bar, the sidebar, the side panel, the pane headers and the ground
//! behind the panes, the lights in that ground and the pattern printed on it (drawn by
//! [`crate::theme_ground`]), the glow of the pane in use, the shadows' colour, the calendar's
//! colour, and an image from the themes folder behind the panes. Read as the colours are
//! ([`crate::theme_file`]): what would break the window refuses the file in one short line, a
//! key this version does not know warns. Whether a font is installed and the image is a file
//! of the folder only the app can tell: it says so in `PROBLEMS.txt` and draws without them.

use serde_json::Value;

use crate::chrome::Rgba;
use crate::theme_file::Problem;

/// The largest corner radius a theme sets, in pixels.
pub const MAX_RADIUS: f32 = 24.0;
/// The widest line a theme sets, in pixels.
pub const MAX_BORDER: f32 = 4.0;
/// The most colours of a gradient.
pub const MAX_STOPS: usize = 4;
/// The most lights in a ground, and the most fonts a theme names.
pub const MAX_LIGHTS: usize = 4;
pub const MAX_FONTS: usize = 4;
/// The lightest a shadow's colour gets (OKLab): a lighter one would be a halo, and a dialog's
/// backdrop would no longer set the window back.
pub const MAX_SHADOW: f32 = 0.35;
/// The largest image a theme shows, in bytes.
pub const MAX_IMAGE_BYTES: u64 = 4 * 1024 * 1024;
/// The longest side of an image a theme shows, in pixels: a wider one would not fit the GPU's
/// largest texture.
pub const MAX_IMAGE_SIDE: u32 = 8192;
/// The image files a theme names, by extension.
pub const IMAGE_TYPES: [&str; 3] = ["png", "jpg", "jpeg"];
/// The radius the window's cards have today: a theme's `radius` scales every corner by itself
/// over this, so a button keeps its smaller corners beside a card.
pub const CARD_RADIUS: f32 = 10.0;

/// What a theme's `style` sets; `None` and empty: as the window is without it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    /// The UI's font families: the first one this computer has shows. None: the default font.
    pub font: Vec<String>,
    /// The radius of a card's corners; the others scale with it (`0`: square everywhere).
    pub radius: Option<f32>,
    /// The width of the lines between parts and around cards.
    pub border_width: Option<f32>,
    pub title_bar: Option<Fill>,
    pub sidebar: Option<Fill>,
    /// A tab's row at rest and the current tab's (#1199): one opaque colour each, as the row's
    /// marks and words are made readable on it.
    pub tab: Option<Rgba>,
    pub active_tab: Option<Rgba>,
    pub pane_header: Option<Fill>,
    /// The panel on the right.
    pub side_panel: Option<Fill>,
    pub ground: Option<Fill>,
    /// The lights laid over the ground, one after the other.
    pub light: Vec<Light>,
    pub pattern: Option<Pattern>,
    /// How strongly the pane in use shines on the ground around it, 0 to 1.
    pub glow: Option<f32>,
    /// The colour of the shadows and of a dialog's backdrop; `None`: black.
    pub shadow: Option<Rgba>,
    /// The colour of a day with work in it in Home's calendar.
    pub calendar: Option<Rgba>,
    pub background: Option<Background>,
}

impl Style {
    /// How much every corner is scaled: `radius` over today's card radius.
    pub fn radius_scale(&self) -> f32 {
        self.radius.map_or(1.0, |r| r / CARD_RADIUS)
    }
}

/// A part's fill: one colour, or a gradient of two to four.
#[derive(Clone, Debug, PartialEq)]
pub enum Fill {
    Colour(Rgba),
    Gradient { across: bool, stops: Vec<Rgba> },
}

/// A light in the ground: strongest at its middle, out of sight at twice its size.
#[derive(Clone, Debug, PartialEq)]
pub struct Light {
    /// Its middle, as shares of the window's width and height; it may lie outside.
    pub at: [f32; 2],
    /// How far it reaches to each side, as shares too: there a little over a third is left.
    pub size: [f32; 2],
    pub colour: Rgba,
    /// 0 to 1.
    pub strength: f32,
}

/// What is printed on the ground, over and over, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pattern {
    pub kind: Print,
    pub colour: Rgba,
    /// From one line or dot to the next.
    pub pitch: f32,
    /// Of a line, or of a dot where it is largest.
    pub width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Print {
    /// `turn`: 0 across the window, 45 aslant, 90 from top to bottom.
    Lines { turn: u32 },
    /// A raster whose dots get smaller from the top over `fade` pixels; 0: all of one size.
    Dots { fade: f32 },
}

/// An image behind the panes.
#[derive(Clone, Debug, PartialEq)]
pub struct Background {
    /// Its file name in the themes folder.
    pub file: String,
    pub fit: Fit,
    pub opacity: f32,
    /// Its size in pixels, as the app's check of the file read it; `None` before that. A tile
    /// is this size.
    pub size: Option<(u32, u32)>,
    /// The file as that check read it: what is drawn, so a file changed or swapped after the
    /// check is never drawn unchecked.
    pub bytes: Option<Bytes>,
}

/// An image's bytes, shared; its `Debug` names only their count.
#[derive(Clone, PartialEq)]
pub struct Bytes(pub std::sync::Arc<[u8]>);

impl std::fmt::Debug for Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes", self.0.len())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// Covers all the room, cut where it does not fit.
    Cover,
    /// Shown whole, in the middle.
    Contain,
    /// Repeated at its own size.
    Tile,
}

/// The keys of `style`, with what each does: the guide's list.
pub const KEYS: [(&str, &str); 16] = [
    (
        "font",
        "the UI's font family (`\"Tahoma\"`); one this computer does not have shows the default \
        font, and `PROBLEMS.txt` says so. Or a list of up to 4 (`[\"Palatino\", \"Georgia\"]`): \
        the first one it has shows.",
    ),
    (
        "radius",
        "the corner radius of cards in pixels, 0 to 24 (today 10); buttons, menus and dialogs \
        scale with it, so `0` makes every corner square.",
    ),
    ("borderWidth", "the width of the lines around panes, cards and dialogs in pixels, 1 to 4."),
    ("titleBar", "the title bar's fill."),
    ("sidebar", "the sidebar's fill."),
    (
        "tab",
        "the colour of every tab's row, in the sidebar and in the title bar: one colour, no \
        gradient and no transparency. Only the tabs have it.",
    ),
    ("activeTab", "the current tab's colour, as `tab`. Left out: `bgActive`."),
    ("paneHeader", "every pane header's fill."),
    ("sidePanel", "the fill of the panel on the right, where notes, Git and the files are."),
    ("ground", "the fill behind the panes and cards, and of Home and Settings."),
    (
        "light",
        "up to 4 soft lights in the ground: `[{\"at\": [0.7, -0.1], \"size\": [0.5, 0.4], \
        \"colour\": \"#0e3856\", \"strength\": 0.8}]`. `at` is the middle as shares of the \
        window's width and height, -0.25 to 1.25 (`[0, 1]`: at the bottom left); `size` is how far \
        it reaches to each side, 0.1 to 1.5 (default 0.5); `strength` is 0 to 1 (default 0.8). A \
        light words could not be read on is dimmed, and `PROBLEMS.txt` says so.",
    ),
    (
        "pattern",
        "what is printed on the ground: `{\"kind\": \"lines\", \"colour\": \"#272a2f\", \
        \"pitch\": 16, \"width\": 4, \"angle\": 45}`. `kind` is `lines` or `dots`; `pitch` is from \
        one to the next in pixels, 2 to 24; `width` is a line's or the largest dot's, 1 to 8. \
        Lines take an `angle` of 0, 45 or 90 (default 0), dots a `fade` of 0 to 600: the pixels \
        from the top over which they get smaller (default 0: all of one size). Keep it close to \
        the ground: words stand on it in Home and Settings, where it is fainter.",
    ),
    (
        "glow",
        "how strongly the pane in use shines on the ground around it in `borderActive`, 0 to 1 \
        (default 0).",
    ),
    (
        "shadow",
        "the colour of the shadows and of the veil behind a dialog, a dark one without \
        transparency (default black).",
    ),
    ("calendar", "the colour of the days with work in Home's calendar (default: `text`)."),
    (
        "background",
        "an image behind the panes: `{\"file\": \"snow.png\", \"fit\": \"cover\", \"opacity\": \
        0.4}`. `file` is a PNG or JPEG in this folder, at most 4 MB and 8192 pixels a side, \
        put there before the theme names it; `fit` is `cover` \
        (default), `contain` or `tile`; `opacity` is 0 to 1 (default 1).",
    ),
];

/// Reads `style`; `warnings` gets what this version does not know.
pub fn read(value: &Value, warnings: &mut Vec<Problem>) -> Result<Style, Problem> {
    let Value::Object(map) = value else {
        return Err(Problem("style: not an object".into()));
    };
    let mut style = Style::default();
    for (key, v) in map {
        let path = format!("style.{key}");
        match key.as_str() {
            "font" => style.font = fonts(&path, v)?,
            "radius" => style.radius = Some(number(&path, v, 0.0, MAX_RADIUS)?),
            // At least 1: a card's frame is what shows the pane the keys go to (#754).
            "borderWidth" => style.border_width = Some(number(&path, v, 1.0, MAX_BORDER)?),
            "titleBar" => style.title_bar = Some(fill(&path, v, warnings)?),
            "sidebar" => style.sidebar = Some(fill(&path, v, warnings)?),
            "tab" => style.tab = Some(solid(&path, v)?),
            "activeTab" => style.active_tab = Some(solid(&path, v)?),
            "paneHeader" => style.pane_header = Some(fill(&path, v, warnings)?),
            "sidePanel" => style.side_panel = Some(fill(&path, v, warnings)?),
            "ground" => style.ground = Some(fill(&path, v, warnings)?),
            "light" => style.light = lights(&path, v, warnings)?,
            "pattern" => style.pattern = Some(pattern(&path, v, warnings)?),
            "glow" => style.glow = Some(number(&path, v, 0.0, 1.0)?),
            "shadow" => style.shadow = Some(shadow(&path, v)?),
            "calendar" => style.calendar = Some(solid(&path, v)?),
            "background" => style.background = Some(background(&path, v, warnings)?),
            _ => warnings.push(Problem(format!("{path}: not a key this version knows"))),
        }
    }
    Ok(style)
}

/// A font's name, or a list of them.
fn fonts(path: &str, v: &Value) -> Result<Vec<String>, Problem> {
    let Some(list) = v.as_array() else { return Ok(vec![font(path, v)?]) };
    if !(1..=MAX_FONTS).contains(&list.len()) {
        return Err(Problem(format!("{path}: not a font's name nor a list of 1 to {MAX_FONTS}")));
    }
    list.iter().enumerate().map(|(i, v)| font(&format!("{path}[{i}]"), v)).collect()
}

fn font(path: &str, v: &Value) -> Result<String, Problem> {
    let name = v.as_str().map(str::trim).unwrap_or_default();
    // A family's name: one line, no path, nothing a font lookup would read as more.
    let plain = !name.is_empty() && name.len() <= 64 && !name.chars().any(|c| c.is_control());
    if plain && !name.contains(['/', '\\']) {
        Ok(name.to_owned())
    } else {
        Err(Problem(format!("{path}: not a font's name")))
    }
}

fn number(path: &str, v: &Value, min: f32, max: f32) -> Result<f32, Problem> {
    match v.as_f64() {
        Some(n) if (f64::from(min)..=f64::from(max)).contains(&n) => Ok(n as f32),
        _ => Err(Problem(format!("{path}: not a number from {min} to {max}"))),
    }
}

/// A colour (`"#rrggbb"`, `"#rrggbbaa"`), or `{"gradient": [colours], "direction":
/// "vertical" | "horizontal"}`.
fn fill(path: &str, v: &Value, warnings: &mut Vec<Problem>) -> Result<Fill, Problem> {
    if v.is_string() {
        return Ok(Fill::Colour(colour(path, v)?));
    }
    let Value::Object(map) = v else {
        return Err(Problem(format!("{path}: not a colour nor a gradient")));
    };
    let mut across = false;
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
                    .map(|(i, c)| colour(&format!("{at}[{i}]"), c))
                    .collect();
                stops = Some(read?);
            }
            "direction" => {
                across = match v.as_str() {
                    Some("vertical") => false,
                    Some("horizontal") => true,
                    _ => {
                        return Err(Problem(format!("{at}: not \"vertical\" nor \"horizontal\"")));
                    }
                }
            }
            _ => warnings.push(Problem(format!("{at}: not a key this version knows"))),
        }
    }
    let stops = stops.ok_or_else(|| Problem(format!("{path}: no gradient")))?;
    Ok(Fill::Gradient { across, stops })
}

pub(crate) fn colour(path: &str, v: &Value) -> Result<Rgba, Problem> {
    let text = v.as_str().unwrap_or_default();
    let hex = text.strip_prefix('#').filter(|h| h.chars().all(|c| c.is_ascii_hexdigit()));
    let bad = || Problem(format!("{path}: not a colour like \"#1e3a8a\""));
    let hex = hex.ok_or_else(bad)?;
    let n = u32::from_str_radix(hex, 16).map_err(|_| bad())?;
    match hex.len() {
        6 => Ok(Rgba::hex(n)),
        8 => Ok(Rgba::hexa(n >> 8, (n & 0xff) as f32 / 255.0)),
        _ => Err(bad()),
    }
}

/// [`colour`] without transparency.
fn solid(path: &str, v: &Value) -> Result<Rgba, Problem> {
    let c = colour(path, v)?;
    if c.a < 1.0 { Err(Problem(format!("{path}: takes no transparency"))) } else { Ok(c) }
}

fn lights(path: &str, v: &Value, warnings: &mut Vec<Problem>) -> Result<Vec<Light>, Problem> {
    let list = v.as_array().filter(|l| l.len() <= MAX_LIGHTS);
    let list =
        list.ok_or_else(|| Problem(format!("{path}: not a list of up to {MAX_LIGHTS} lights")))?;
    let one = |(i, v)| light(&format!("{path}[{i}]"), v, warnings);
    list.iter().enumerate().map(one).collect()
}

fn light(path: &str, v: &Value, warnings: &mut Vec<Problem>) -> Result<Light, Problem> {
    let Value::Object(map) = v else {
        return Err(Problem(format!("{path}: not an object with \"at\" and \"colour\"")));
    };
    let (mut at, mut of) = (None, None);
    let (mut size, mut strength) = ([0.5; 2], 0.8);
    for (key, v) in map {
        let here = format!("{path}.{key}");
        match key.as_str() {
            "at" => at = Some(two(&here, v, -0.25, 1.25)?),
            "size" => size = two(&here, v, 0.1, 1.5)?,
            "colour" => of = Some(solid(&here, v)?),
            "strength" => strength = number(&here, v, 0.0, 1.0)?,
            _ => warnings.push(Problem(format!("{here}: not a key this version knows"))),
        }
    }
    let at = at.ok_or_else(|| Problem(format!("{path}: no \"at\"")))?;
    let colour = of.ok_or_else(|| Problem(format!("{path}: no \"colour\"")))?;
    Ok(Light { at, size, colour, strength })
}

/// Two numbers: across and down.
fn two(path: &str, v: &Value, min: f32, max: f32) -> Result<[f32; 2], Problem> {
    let Some([x, y]) = v.as_array().map(Vec::as_slice) else {
        return Err(Problem(format!("{path}: not two numbers from {min} to {max}")));
    };
    Ok([number(&format!("{path}[0]"), x, min, max)?, number(&format!("{path}[1]"), y, min, max)?])
}

fn pattern(path: &str, v: &Value, warnings: &mut Vec<Problem>) -> Result<Pattern, Problem> {
    let Value::Object(map) = v else {
        return Err(Problem(format!("{path}: not an object with a \"kind\"")));
    };
    let kind = match map.get("kind").and_then(Value::as_str) {
        Some(kind @ ("lines" | "dots")) => kind,
        _ => return Err(Problem(format!("{path}.kind: not \"lines\" nor \"dots\""))),
    };
    let (mut of, mut pitch, mut width) = (None, 8.0, 1.0);
    let (mut turn, mut fade) = (0, 0.0);
    for (key, v) in map {
        let at = format!("{path}.{key}");
        match (key.as_str(), kind) {
            ("kind", _) => {}
            ("colour", _) => of = Some(solid(&at, v)?),
            ("pitch", _) => pitch = number(&at, v, 2.0, 24.0)?,
            ("width", _) => width = number(&at, v, 1.0, 8.0)?,
            ("angle", "lines") => {
                turn = match v.as_u64() {
                    Some(turn @ (0 | 45 | 90)) => turn as u32,
                    _ => return Err(Problem(format!("{at}: not 0, 45 nor 90"))),
                }
            }
            ("fade", "dots") => fade = number(&at, v, 0.0, 600.0)?,
            _ => warnings.push(Problem(format!("{at}: not a key this version knows"))),
        }
    }
    let colour = of.ok_or_else(|| Problem(format!("{path}: no \"colour\"")))?;
    let kind = if kind == "lines" { Print::Lines { turn } } else { Print::Dots { fade } };
    Ok(Pattern { kind, colour, pitch, width })
}

fn shadow(path: &str, v: &Value) -> Result<Rgba, Problem> {
    let c = solid(path, v)?;
    if crate::oklab::of(c)[0] > MAX_SHADOW {
        return Err(Problem(format!("{path}: too light for a shadow")));
    }
    Ok(c)
}

fn background(path: &str, v: &Value, warnings: &mut Vec<Problem>) -> Result<Background, Problem> {
    let Value::Object(map) = v else {
        return Err(Problem(format!("{path}: not an object with a \"file\"")));
    };
    let mut file = None;
    let mut fit = Fit::Cover;
    let mut opacity = 1.0;
    for (key, v) in map {
        let at = format!("{path}.{key}");
        match key.as_str() {
            "file" => file = Some(image_name(&at, v)?),
            "fit" => {
                fit = match v.as_str() {
                    Some("cover") => Fit::Cover,
                    Some("contain") => Fit::Contain,
                    Some("tile") => Fit::Tile,
                    _ => return Err(Problem(format!("{at}: not cover, contain nor tile"))),
                }
            }
            "opacity" => opacity = number(&at, v, 0.0, 1.0)?,
            _ => warnings.push(Problem(format!("{at}: not a key this version knows"))),
        }
    }
    let file = file.ok_or_else(|| Problem(format!("{path}: no \"file\"")))?;
    Ok(Background { file, fit, opacity, size: None, bytes: None })
}

/// An image's name in the themes folder: a plain file name, no folder, no link out, and one of
/// [`IMAGE_TYPES`].
pub fn image_name(path: &str, v: &Value) -> Result<String, Problem> {
    let name = v.as_str().unwrap_or_default();
    let plain = !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(|c| c.is_control());
    if !plain {
        return Err(Problem(format!("{path}: not a file name in the themes folder")));
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if !IMAGE_TYPES.contains(&ext.as_str()) {
        return Err(Problem(format!("{path}: not a PNG or JPEG")));
    }
    Ok(name.to_owned())
}

/// The guide's section on `style`, with an example of a look with other shapes.
pub fn guide() -> String {
    let keys: String = KEYS.iter().map(|(k, what)| format!("- `{k}`: {what}\n")).collect();
    format!(
        "## `style`: shapes, font and fills\n\n\
        Optional, beside the colours. Every key is optional; left out, the window looks as \
        without it.\n\n{keys}\n\
        A fill is a colour (`\"#245edb\"`) or a gradient of 2 to 4 colours: \
        `{{\"gradient\": [\"#3a80f3\", \"#245edb\", \"#1941a5\"], \"direction\": \"vertical\"}}` \
        (`vertical`, the default, runs from top to bottom; `horizontal` from left to right). \
        The theme's `text` and `textDim` must stay readable on each colour of a fill (2:1), or \
        the file is refused; a `pattern`'s colour is held to the same.\n\n\
        ### Example: a retro look, square and blue\n\n\
        ```json\n{EXAMPLE}\n```\n"
    )
}

const EXAMPLE: &str = r##"{
  "name": "Retro blue",
  "base": "light",
  "style": {
    "font": "Tahoma",
    "radius": 0,
    "borderWidth": 2,
    "titleBar": {"gradient": ["#dbe8fc", "#b4cdf6", "#97b8ee"], "direction": "vertical"},
    "sidebar": {"gradient": ["#eef3fc", "#d5e2f7"], "direction": "horizontal"},
    "paneHeader": "#dfe8f7",
    "ground": "#c4d6f0"
  }
}"##;

/// The example, for its test.
#[cfg(test)]
pub(crate) fn example() -> &'static str {
    EXAMPLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn style(v: Value) -> (Result<Style, Problem>, Vec<Problem>) {
        let mut warnings = Vec::new();
        (read(&v, &mut warnings), warnings)
    }

    #[test]
    fn every_key_reads() {
        let (read, warnings) = style(json!({
            "font": "Tahoma", "radius": 0, "borderWidth": 2,
            "titleBar": {"gradient": ["#3a80f3", "#245edb", "#1941a5"]},
            "sidebar": {"gradient": ["#000000", "#ffffff80"], "direction": "horizontal"},
            "paneHeader": "#dfe8f7", "ground": "#3a6ea5",
            "tab": "#123456", "activeTab": "#1f5c38",
            "background": {"file": "Snow.PNG", "fit": "tile", "opacity": 0.5}
        }));
        assert!(warnings.is_empty(), "{warnings:?}");
        let s = read.unwrap();
        assert_eq!(s.font, ["Tahoma"]);
        assert_eq!((s.radius, s.border_width, s.radius_scale()), (Some(0.0), Some(2.0), 0.0));
        let Some(Fill::Gradient { across: false, stops }) = &s.title_bar else { panic!() };
        assert_eq!(stops.len(), 3);
        assert!(matches!(&s.sidebar, Some(Fill::Gradient { across: true, .. })));
        assert_eq!(s.pane_header, Some(Fill::Colour(Rgba::hex(0xdfe8f7))));
        assert_eq!((s.tab, s.active_tab), (Some(Rgba::hex(0x123456)), Some(Rgba::hex(0x1f5c38))));
        let bg = s.background.unwrap();
        assert_eq!((bg.file.as_str(), bg.fit, bg.opacity), ("Snow.PNG", Fit::Tile, 0.5));
    }

    #[test]
    fn the_ground_and_what_lies_round_it_reads() {
        let (read, warnings) = style(json!({
            "font": ["No Such", "Georgia"],
            "light": [
                {"at": [0.7, -0.1], "size": [0.5, 0.4], "colour": "#0e3856", "strength": 0.6},
                {"at": [0, 1], "colour": "#522644"}
            ],
            "pattern": {"kind": "dots", "colour": "#14237c", "pitch": 8, "width": 7, "fade": 420},
            "sidePanel": {"gradient": ["#092135", "#231933"]},
            "glow": 0.5, "shadow": "#000105", "calendar": "#e4a26c"
        }));
        assert!(warnings.is_empty(), "{warnings:?}");
        let s = read.unwrap();
        assert_eq!(s.font, ["No Such", "Georgia"]);
        let first =
            Light { at: [0.7, -0.1], size: [0.5, 0.4], colour: Rgba::hex(0x0e3856), strength: 0.6 };
        assert_eq!(s.light[0], first);
        assert_eq!((s.light[1].size, s.light[1].strength), ([0.5; 2], 0.8));
        let dots = Pattern {
            kind: Print::Dots { fade: 420.0 },
            colour: Rgba::hex(0x14237c),
            pitch: 8.0,
            width: 7.0,
        };
        assert_eq!(s.pattern, Some(dots));
        assert!(matches!(&s.side_panel, Some(Fill::Gradient { across: false, .. })));
        assert_eq!((s.glow, s.shadow), (Some(0.5), Some(Rgba::hex(0x000105))));
        assert_eq!(s.calendar, Some(Rgba::hex(0xe4a26c)));
        let lines = json!({"pattern": {"kind": "lines", "colour": "#272a2f", "angle": 45}});
        assert_eq!(style(lines).0.unwrap().pattern.unwrap().kind, Print::Lines { turn: 45 });
    }

    #[test]
    fn what_would_break_the_window_is_refused_in_one_line() {
        for (v, why) in [
            (json!({"radius": 99}), "style.radius: not a number from 0 to 24"),
            (json!({"radius": -1}), "style.radius: not a number from 0 to 24"),
            (json!({"borderWidth": 9}), "style.borderWidth: not a number from 1 to 4"),
            (json!({"borderWidth": 0}), "style.borderWidth: not a number from 1 to 4"),
            (json!({"font": ""}), "style.font: not a font's name"),
            (json!({"font": "../x"}), "style.font: not a font's name"),
            (json!({"titleBar": "blue"}), "style.titleBar: not a colour like \"#1e3a8a\""),
            (
                json!({"titleBar": {"gradient": ["#000000"]}}),
                "style.titleBar.gradient: not a list of 2 to 4 colours",
            ),
            (json!({"tab": "#12345680"}), "style.tab: takes no transparency"),
            (
                json!({"activeTab": {"gradient": ["#000000", "#111111"]}}),
                "style.activeTab: not a colour like \"#1e3a8a\"",
            ),
            (json!({"titleBar": {"direction": "vertical"}}), "style.titleBar: no gradient"),
            (
                json!({"background": {"file": "../x.png"}}),
                "style.background.file: not a file name in the themes folder",
            ),
            (
                json!({"background": {"file": "C:x.png"}}),
                "style.background.file: not a file name in the themes folder",
            ),
            (json!({"background": {"file": "x.svg"}}), "style.background.file: not a PNG or JPEG"),
            (json!({"background": {"fit": "cover"}}), "style.background: no \"file\""),
            (json!({"font": []}), "style.font: not a font's name nor a list of 1 to 4"),
            (json!({"font": ["Georgia", 3]}), "style.font[1]: not a font's name"),
            (json!({"light": {}}), "style.light: not a list of up to 4 lights"),
            (json!({"light": [{}, {}, {}, {}, {}]}), "style.light: not a list of up to 4 lights"),
            (json!({"light": [{"colour": "#0e3856"}]}), "style.light[0]: no \"at\""),
            (json!({"light": [{"at": [0, 0]}]}), "style.light[0]: no \"colour\""),
            (
                json!({"light": [{"at": [0, 3], "colour": "#0e3856"}]}),
                "style.light[0].at[1]: not a number from -0.25 to 1.25",
            ),
            (
                json!({"light": [{"at": 1, "colour": "#0e3856"}]}),
                "style.light[0].at: not two numbers from -0.25 to 1.25",
            ),
            (
                json!({"light": [{"at": [0, 0], "size": [0, 1], "colour": "#0e3856"}]}),
                "style.light[0].size[0]: not a number from 0.1 to 1.5",
            ),
            (
                json!({"light": [{"at": [0, 0], "colour": "#0e385680"}]}),
                "style.light[0].colour: takes no transparency",
            ),
            (
                json!({"pattern": {"colour": "#0e3856"}}),
                "style.pattern.kind: not \"lines\" nor \"dots\"",
            ),
            (json!({"pattern": {"kind": "lines"}}), "style.pattern: no \"colour\""),
            (
                json!({"pattern": {"kind": "lines", "colour": "#0e3856", "pitch": 1}}),
                "style.pattern.pitch: not a number from 2 to 24",
            ),
            (
                json!({"pattern": {"kind": "lines", "colour": "#0e3856", "angle": 30}}),
                "style.pattern.angle: not 0, 45 nor 90",
            ),
            (
                json!({"pattern": {"kind": "dots", "colour": "#0e3856", "fade": 9000}}),
                "style.pattern.fade: not a number from 0 to 600",
            ),
            (json!({"glow": 2}), "style.glow: not a number from 0 to 1"),
            (json!({"shadow": "#ffffff"}), "style.shadow: too light for a shadow"),
            (json!({"shadow": "#00000080"}), "style.shadow: takes no transparency"),
            (json!({"calendar": "#00000080"}), "style.calendar: takes no transparency"),
            (json!([]), "style: not an object"),
        ] {
            assert_eq!(style(v.clone()).0.unwrap_err().0, why, "{v}");
        }
    }

    #[test]
    fn an_unknown_key_warns() {
        let (read, warnings) =
            style(json!({"halo": 1, "ground": {"gradient": ["#000000", "#111111"], "angle": 3}}));
        assert!(read.is_ok());
        let lines: Vec<_> = warnings.into_iter().map(|w| w.0).collect();
        assert_eq!(
            lines,
            [
                "style.halo: not a key this version knows",
                "style.ground.angle: not a key this version knows"
            ]
        );
        // A key of the other kind of pattern says nothing here.
        let lines = json!({"kind": "lines", "colour": "#111111", "fade": 3});
        let (read, warnings) = style(json!({ "pattern": lines }));
        assert!(read.is_ok());
        assert_eq!(warnings[0].0, "style.pattern.fade: not a key this version knows");
    }

    #[test]
    fn the_guides_example_reads() {
        let v: Value = serde_json::from_str(example()).unwrap();
        let (read, warnings) = style(v["style"].clone());
        assert!(warnings.is_empty() && read.unwrap().radius == Some(0.0));
        for (key, _) in KEYS {
            assert!(guide().contains(&format!("`{key}`")), "{key}");
        }
        // The themes folder's guide has it, and the example is a good theme file whole.
        assert!(crate::theme_file::guide().contains(&guide()));
        let parsed = crate::theme_file::parse("retro", example());
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        assert!(parsed.theme.is_ok(), "{:?}", parsed.theme.err());
    }
}
