//! A theme file's `style` (#997): what a theme changes besides its colours, so a look can have
//! other shapes. The UI font, the corners' radius, the width of the lines, a fill (one colour or
//! a gradient) for the title bar, the sidebar, the pane headers and the ground behind the panes,
//! and an image from the themes folder behind the panes. Read as the colours are
//! ([`crate::theme_file`]): what would break the window refuses the file in one short line, a
//! key this version does not know warns. Whether the font is installed and the image is a file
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
    /// The UI's font family.
    pub font: Option<String>,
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
    pub ground: Option<Fill>,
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
pub const KEYS: [(&str, &str); 10] = [
    (
        "font",
        "the UI's font family (`\"Tahoma\"`); one this computer does not have shows the default \
        font, and `PROBLEMS.txt` says so.",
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
    ("ground", "the fill behind the panes and cards."),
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
            "font" => style.font = Some(font(&path, v)?),
            "radius" => style.radius = Some(number(&path, v, 0.0, MAX_RADIUS)?),
            // At least 1: a card's frame is what shows the pane the keys go to (#754).
            "borderWidth" => style.border_width = Some(number(&path, v, 1.0, MAX_BORDER)?),
            "titleBar" => style.title_bar = Some(fill(&path, v, warnings)?),
            "sidebar" => style.sidebar = Some(fill(&path, v, warnings)?),
            "tab" => style.tab = Some(solid(&path, v)?),
            "activeTab" => style.active_tab = Some(solid(&path, v)?),
            "paneHeader" => style.pane_header = Some(fill(&path, v, warnings)?),
            "ground" => style.ground = Some(fill(&path, v, warnings)?),
            "background" => style.background = Some(background(&path, v, warnings)?),
            _ => warnings.push(Problem(format!("{path}: not a key this version knows"))),
        }
    }
    Ok(style)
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
        the file is refused.\n\n\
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
        assert_eq!(s.font.as_deref(), Some("Tahoma"));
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
            (json!([]), "style: not an object"),
        ] {
            assert_eq!(style(v.clone()).0.unwrap_err().0, why, "{v}");
        }
    }

    #[test]
    fn an_unknown_key_warns() {
        let (read, warnings) =
            style(json!({"glow": 1, "ground": {"gradient": ["#000000", "#111111"], "angle": 3}}));
        assert!(read.is_ok());
        let lines: Vec<_> = warnings.into_iter().map(|w| w.0).collect();
        assert_eq!(
            lines,
            [
                "style.glow: not a key this version knows",
                "style.ground.angle: not a key this version knows"
            ]
        );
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
