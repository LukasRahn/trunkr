//! Theme files (#815): a theme the user or an agent writes as JSON in the data folder's `themes/`,
//! over one of the ten built-in themes. UI-free: the app's `theme_files` watches the folder, and
//! the [`Palette`] here is what the window, the terminals, the code colours and the agents'
//! states are drawn in, for a built-in theme too.

use std::fmt;
use std::sync::LazyLock;

use serde_json::{Map, Value};

use crate::chrome::{ChromeTheme, Rgba};
use crate::contrast::{contrast_ratio, relative_luminance};
use crate::palette::{Rgb, Theme, ThemeId};
use crate::syntax::Kind;

/// The largest theme file read; a larger one is refused from its size alone.
pub const MAX_BYTES: u64 = 262_144;

/// The warnings a file gives at most, then one line for the rest: the app keeps them, and
/// `PROBLEMS.txt` lists them (#907).
pub const MAX_WARNINGS: usize = 20;

/// The least contrast a theme file's words keep to what they are drawn on (#907): far under what the
/// built-in themes have, and text at 2:1 is still plainly there.
pub const MIN_CONTRAST: f64 = 2.0;

/// The agents' state colours of every built-in theme, in [`STATE_KEYS`]' order, which a theme file
/// can change. The first three are drawn (`trunkr_pulse::state::AgentState::color`).
pub const STATE_DEFAULTS: [u32; 6] = [0x5fa3a3, 0xd9b06c, 0x6c9ed9, 0x6e6e6e, 0xc96e6e, 0xe0863a];

/// The chrome's colours a file can set, in `ChromeTheme`'s order, with where each shows.
pub const CHROME_KEYS: [(&str, &str); 17] = [
    ("bg", "the window's background: title bar, tabs, sidebar, pane headers"),
    ("bgElev", "what is raised over it: cards, menus, dialogs, tooltips, text fields"),
    (
        "bgActive",
        "the chosen row, a button's fill (one step lighter), and the current tab without `style.activeTab`",
    ),
    ("ground", "behind the panes, between bg and bgElev"),
    ("border", "the lines around panes, cards, menus, messages and dialogs"),
    ("borderActive", "the active pane's frame and the line around the field in use"),
    (
        "text",
        "the main text, and what is neutral: links, a switch that is on, a check mark, the focus ring",
    ),
    ("textDim", "secondary text: details, hints"),
    ("textFaint", "the faintest text: counts, captions"),
    ("hover", "a row or a button under the mouse; left out, it is mixed from bg and bgActive"),
    ("scroll", "a scroll bar's thumb"),
    ("scrollHover", "a scroll bar's thumb under the mouse"),
    ("accent", "the primary button and the chosen worktree's dot in the sidebar, nothing else"),
    ("accentContrast", "text on the accent"),
    ("danger", "errors, Delete and End buttons, removed diff lines"),
    ("warning", "warnings"),
    ("added", "added lines in a diff"),
];

/// The terminal's colours a file can set, with where each shows.
pub const TERMINAL_KEYS: [(&str, &str); 24] = [
    ("foreground", "the terminal's text"),
    ("background", "the terminal's background"),
    ("cursor", "the cursor"),
    ("cursorAccent", "the character under a block cursor"),
    ("selection", "selected text"),
    ("black", "ANSI colour 0"),
    ("red", "ANSI colour 1"),
    ("green", "ANSI colour 2"),
    ("yellow", "ANSI colour 3"),
    ("blue", "ANSI colour 4"),
    ("magenta", "ANSI colour 5"),
    ("cyan", "ANSI colour 6"),
    ("white", "ANSI colour 7"),
    ("brightBlack", "ANSI colour 8"),
    ("brightRed", "ANSI colour 9"),
    ("brightGreen", "ANSI colour 10"),
    ("brightYellow", "ANSI colour 11"),
    ("brightBlue", "ANSI colour 12"),
    ("brightMagenta", "ANSI colour 13"),
    ("brightCyan", "ANSI colour 14"),
    ("brightWhite", "ANSI colour 15"),
    ("match", "every hit of the terminal's search"),
    ("matchRuler", "a hit's mark beside the scroll bar"),
    ("activeMatch", "the hit the search stands on"),
];

/// The code colours of Files and the SFTP editor, in `Kind::ALL`'s order.
pub const SYNTAX_KEYS: [(&str, &str); 11] = [
    ("comment", "comments"),
    ("string", "strings"),
    ("number", "numbers"),
    ("keyword", "keywords"),
    ("literal", "true, false, null and the like"),
    ("function", "function names"),
    ("variable", "variables"),
    ("tag", "HTML and XML tags"),
    ("attr", "attributes"),
    ("heading", "Markdown headings"),
    ("meta", "meta and preprocessor lines"),
];

/// The agents' state colours (sidebar, tabs, pane headers), in [`STATE_DEFAULTS`]' order.
/// The last three colour nothing any more: a file that sets them stays good.
pub const STATE_KEYS: [(&str, &str); 6] = [
    ("working", "an agent at work"),
    ("needsYou", "an agent that needs the user: an answer or an approval"),
    ("done", "an agent that finished"),
    ("idle", "no longer shown"),
    ("exited", "no longer shown"),
    ("approval", "no longer shown"),
];

/// Every colour a theme draws in: the chrome (with the agents' states), the terminal and the
/// code, resolved over the built-in theme `base`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Palette {
    pub base: ThemeId,
    pub chrome: ChromeTheme,
    pub terminal: Theme,
    /// In `Kind::ALL`'s order.
    pub syntax: [Rgba; 11],
}

impl Palette {
    /// A built-in theme's colours.
    pub fn builtin(base: ThemeId) -> Palette {
        Palette {
            base,
            chrome: *base.chrome(),
            terminal: *base.terminal(),
            syntax: Kind::ALL.map(|kind| kind.colour(base)),
        }
    }

    /// The colour to draw a state colour of Pulse's in, as [`ChromeTheme::state`].
    pub fn state(&self, colour: u32) -> Rgba {
        self.chrome.state(colour)
    }

    /// The colour of a token of `kind` in the code.
    pub fn syntax_colour(&self, kind: Kind) -> Rgba {
        self.syntax[kind as usize]
    }

    /// These colours for what is read and written in the middle of the window (a file, a diff, a
    /// note): it stands on the terminals' ground, as the panes it lies over do, unless a theme file
    /// pairs a window with terminals its words cannot be read on. Words and code move only as far
    /// as they need to be read there.
    pub fn paper(&self) -> Palette {
        let (c, terminals) = (self.chrome, Rgba::hex(self.terminal.background.to_hex()));
        let bg = if c.text.readable_on(terminals) == c.text { terminals } else { c.bg };
        let text = c.text.readable_on(bg);
        let chrome = ChromeTheme {
            bg,
            // Of a card or a line of code in it: a light window's own is as white as the ground.
            bg_elev: text.with_alpha(0.06).over(bg),
            hover: c.hover_step(),
            text,
            text_dim: c.text_dim.readable_on(bg),
            text_faint: c.text_faint.readable_on(bg),
            danger: c.danger.readable_on(bg),
            warning: c.warning.readable_on(bg),
            added: c.added.readable_on(bg),
            ..c
        };
        Palette { chrome, syntax: self.syntax.map(|code| code.readable_on(bg)), ..*self }
    }
}

/// A theme file read good.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeFile {
    /// What Settings shows: the file's `name`, else its id.
    pub name: String,
    pub palette: Palette,
    /// Its shapes, font and fills (#997).
    pub style: crate::theme_style::Style,
    /// The theme that is its other side, the day to a night: an id, whether it is there or not.
    pub pair: Option<String>,
}

/// What is wrong with a theme file, in one short line naming the key (`chrome.accent: …`) or the
/// line of a JSON error.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem(pub String);

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Problem {
    /// It as Settings says it, in a sentence, the key as the file has it in brackets after it.
    /// `PROBLEMS.txt` and an agent get the line itself, which says by how much.
    pub fn in_words(&self) -> String {
        let line = self.0.as_str();
        if let Some(place) = line.strip_prefix("not JSON at ") {
            return format!("There is a typing mistake at {place}");
        }
        let Some((path, why)) = line.split_once(": ") else { return upper_first(line) };
        // A pair of colours: in the window's own, or on a part's fill.
        let pair =
            path.split_once(" on ").or_else(|| Some((why.split_once(" on it is ")?.0, path)));
        if let Some((word, place)) = pair {
            let (says, on) = (word_name(word), place_name(place));
            return format!("{says} is hardly readable on {on} ({word} on {place})");
        }
        if why.ends_with("takes no transparency") {
            return format!("This colour cannot be see-through ({path})");
        }
        format!("{} ({path})", upper_first(why))
    }
}

fn upper_first(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// What a colour for words is of, at the start of a sentence.
fn word_name(key: &str) -> &'static str {
    match key.strip_prefix("chrome.").unwrap_or(key) {
        "textDim" => "The quieter text",
        "textFaint" => "The faintest text",
        "warning" => "The colour of warnings",
        "danger" => "The colour of errors",
        "accentContrast" => "A button's text",
        _ => "The text",
    }
}

/// Where the words of a colour stand.
fn place_name(key: &str) -> &'static str {
    let key = key.split_once('[').map_or(key, |(key, _)| key);
    match key.strip_suffix(".gradient").unwrap_or(key) {
        "chrome.bgElev" => "cards and dialogs",
        "chrome.bgActive" => "a chosen row",
        "chrome.ground" | "style.ground" => "the ground behind the panes",
        "chrome.accent" => "the accent colour",
        "chrome.danger" => "the colour of errors",
        "style.titleBar" => "the title bar",
        "style.sidebar" => "the sidebar",
        "style.tab" => "the tabs",
        "style.activeTab" => "the open tab",
        "style.paneHeader" => "the pane headers",
        "style.sidePanel" => "the side panel",
        "style.pattern" => "the pattern",
        _ => "the background",
    }
}

/// A theme file as read: refused with the first problem, or good; a key the app does not know
/// warns but refuses nothing, so a theme for a newer version still loads.
#[derive(Debug)]
pub struct Parsed {
    pub theme: Result<ThemeFile, Problem>,
    pub warnings: Vec<Problem>,
}

/// The themes the app ships beside the ten (#757), as theme files over one of them
/// (`theme_ours`): from no folder, so never synced and without a history. Their ids start with `:`,
/// which no other theme's id does (the app skips a file of that name), so `settings.theme` stays one
/// of the ten, which the other devices read. Read once: they never change while the app runs.
pub fn bundled() -> &'static [(String, ThemeFile)] {
    static READ: LazyLock<Vec<(String, ThemeFile)>> = LazyLock::new(|| {
        let ours = crate::theme_ours::files();
        ours.filter_map(|(id, text)| {
            let mut theme = parse(id, text).theme.ok()?;
            theme.pair = theme.pair.map(|pair| format!(":{pair}"));
            Some((id.to_owned(), theme))
        })
        .collect()
    });
    &READ
}

/// Whether `id` names a bundled theme (#757), never a file's.
pub fn is_bundled(id: &str) -> bool {
    id.starts_with(':')
}

/// Whether the theme `id`, drawn with `palette` and `style`, is one the app ships, as it ships it.
/// The id alone proves nothing: what says so is that not one colour differs.
pub fn is_shipped(id: &str, palette: &Palette, style: &crate::theme_style::Style) -> bool {
    let same = |(have, theme): &(String, ThemeFile)| {
        have == id && theme.palette == *palette && theme.style == *style
    };
    bundled().iter().any(same)
}

/// Reads the text of the theme file `<id>.json`.
pub fn parse(id: &str, text: &str) -> Parsed {
    let mut warnings = Vec::new();
    let theme = read(id, text.strip_prefix('\u{feff}').unwrap_or(text), &mut warnings);
    if warnings.len() > MAX_WARNINGS {
        let more = warnings.len() - MAX_WARNINGS;
        warnings.truncate(MAX_WARNINGS);
        warnings.push(Problem(format!("and {more} more")));
    }
    Parsed { theme, warnings }
}

fn read(id: &str, text: &str, warnings: &mut Vec<Problem>) -> Result<ThemeFile, Problem> {
    // Where, not serde's sentence: the problem is a message's line too (#938).
    let not_json =
        |e: serde_json::Error| format!("not JSON at line {}, column {}", e.line(), e.column());
    let value: Value = serde_json::from_str(text).map_err(|e| Problem(not_json(e)))?;
    let Value::Object(top) = value else {
        return Err(Problem("a theme file is one JSON object".into()));
    };
    let name = match top.get("name") {
        None => id.to_owned(),
        Some(Value::String(name)) if name.trim().is_empty() => id.to_owned(),
        // The select, a card and a message show it: one short line, whatever the file holds.
        Some(Value::String(name)) => cut(crate::sftp::visible_name(name.trim())),
        Some(other) => return Err(Problem(format!("name: {} is not a text", shown(other)))),
    };
    let base = match top.get("base") {
        None => ThemeId::Graphite,
        Some(v) => v.as_str().and_then(ThemeId::from_id).ok_or_else(|| {
            // The ten ids are in the guide: the line stays short.
            Problem(format!("base: {} is not one of the ten themes", shown(v)))
        })?,
    };
    let pair = match top.get("pair") {
        None => None,
        // An id is a file's name without `.json`; one that is not there says nothing.
        Some(Value::String(id)) if id.chars().count() <= 128 => Some(id.trim().to_owned()),
        Some(other) => return Err(Problem(format!("pair: {} is not a theme's id", shown(other)))),
    };
    let mut palette = Palette::builtin(base);
    let mut style = crate::theme_style::Style::default();
    for (group, value) in &top {
        match group.as_str() {
            "name" | "base" | "pair" => {}
            "style" => style = crate::theme_style::read(value, warnings)?,
            "chrome" => {
                for (key, v) in entries(group, value)? {
                    let path = format!("chrome.{key}");
                    match chrome_slot(&mut palette.chrome, key) {
                        None => warnings.push(unknown(&path)),
                        Some(slot) => {
                            let (rgb, alpha) = colour(&path, v, true)?;
                            *slot = Rgba::hexa(rgb, alpha.map_or(1.0, |a| f32::from(a) / 255.0));
                        }
                    }
                }
            }
            "terminal" => {
                for (key, v) in entries(group, value)? {
                    let path = format!("terminal.{key}");
                    match terminal_slot(&mut palette.terminal, key) {
                        None => warnings.push(unknown(&path)),
                        Some(slot) => *slot = Rgb::hex(colour(&path, v, false)?.0),
                    }
                }
            }
            "syntax" => {
                for (key, v) in entries(group, value)? {
                    let path = format!("syntax.{key}");
                    match SYNTAX_KEYS.iter().position(|(k, _)| *k == key.as_str()) {
                        None => warnings.push(unknown(&path)),
                        Some(i) => palette.syntax[i] = Rgba::hex(colour(&path, v, false)?.0),
                    }
                }
            }
            "states" => {
                for (key, v) in entries(group, value)? {
                    let path = format!("states.{key}");
                    match STATE_KEYS.iter().position(|(k, _)| *k == key.as_str()) {
                        None => warnings.push(unknown(&path)),
                        Some(i) => palette.chrome.states[i] = Rgba::hex(colour(&path, v, false)?.0),
                    }
                }
            }
            _ => warnings.push(unknown(group)),
        }
    }
    if top.get("chrome").is_none_or(|chrome| chrome.get("hover").is_none()) {
        let c = &mut palette.chrome;
        c.hover = ChromeTheme::hover_of(c.bg, c.bg_active);
    }
    legible(&palette.chrome)?;
    legible_fills(&palette.chrome, &style)?;
    let kept = crate::theme_ground::light_kept(&palette.chrome, &style);
    if kept < 1.0 {
        style.light.iter_mut().for_each(|light| light.strength *= kept);
        let percent = (kept * 100.0).round();
        warnings.push(Problem(format!("style.light: dimmed to {percent} %, or words fade in it")));
    }
    let pair = pair.filter(|pair| !pair.is_empty() && pair != id);
    Ok(ThemeFile { name, palette, style, pair })
}

/// Refuses a `style` fill (#997) the window's text could not be read on, as [`legible`] does
/// for the colours: the title bar, the sidebar, the tabs, the pane headers, the side panel, the
/// ground and what is printed on it, each colour of a gradient on its own, a see-through one over
/// the colour it lies on.
fn legible_fills(c: &ChromeTheme, style: &crate::theme_style::Style) -> Result<(), Problem> {
    use crate::theme_style::Fill;
    let (tab, active_tab) = (style.tab.map(Fill::Colour), style.active_tab.map(Fill::Colour));
    let pattern = style.pattern.map(|pattern| Fill::Colour(pattern.colour));
    let parts = [
        ("titleBar", &style.title_bar, c.ground),
        ("sidebar", &style.sidebar, c.bg),
        ("tab", &tab, c.bg),
        ("activeTab", &active_tab, c.bg),
        ("paneHeader", &style.pane_header, c.bg),
        ("sidePanel", &style.side_panel, c.bg),
        ("ground", &style.ground, c.ground),
        ("pattern", &pattern, c.ground),
    ];
    // The words a part shows; a faint hint is held only on the window's own colours and the tabs.
    let words = [("text", c.text), ("textDim", c.text_dim), ("textFaint", c.text_faint)];
    let luminance =
        |colour: Rgba| relative_luminance(Rgb { r: colour.r, g: colour.g, b: colour.b });
    for (part, fill, under) in parts {
        let stops: Vec<(String, Rgba)> = match fill {
            None => continue,
            Some(Fill::Colour(colour)) => vec![(format!("style.{part}"), *colour)],
            Some(Fill::Gradient { stops, .. }) => stops
                .iter()
                .enumerate()
                .map(|(i, colour)| (format!("style.{part}.gradient[{i}]"), *colour))
                .collect(),
        };
        for (path, stop) in stops {
            let seen = over(stop, under);
            let shown = if matches!(part, "tab" | "activeTab") { 3 } else { 2 };
            for (word, fg) in words.into_iter().take(shown) {
                let ratio = contrast_ratio(luminance(fg), luminance(seen));
                if ratio < MIN_CONTRAST {
                    let shown = (ratio * 10.0).floor() / 10.0;
                    return Err(Problem(format!(
                        "{path}: chrome.{word} on it is {shown:.1}:1, at least {MIN_CONTRAST}:1"
                    )));
                }
            }
        }
    }
    Ok(())
}

/// `top` laid over the opaque `under`, as the eye sees it.
fn over(top: Rgba, under: Rgba) -> Rgba {
    let a = top.a.clamp(0.0, 1.0);
    let mix = |t: u8, u: u8| (f32::from(t) * a + f32::from(u) * (1.0 - a)).round() as u8;
    Rgba { r: mix(top.r, under.r), g: mix(top.g, under.g), b: mix(top.b, under.b), a: 1.0 }
}

/// Refuses a palette whose words a dialog or a card could not show (#907): text, warnings and
/// errors on the window, on what is raised over it, on a button's or a field's fill and on the
/// ground behind the panes (the title bar, Settings' pages, Home), a coloured button's label on
/// its fill. Each of
/// them opaque: a transparent word is as good as gone, and a dialog's backdrop is under them.
fn legible(c: &ChromeTheme) -> Result<(), Problem> {
    let words = [
        ("text", c.text),
        ("textDim", c.text_dim),
        ("textFaint", c.text_faint),
        ("warning", c.warning),
        ("danger", c.danger),
    ];
    let under =
        [("bg", c.bg), ("bgElev", c.bg_elev), ("bgActive", c.bg_active), ("ground", c.ground)];
    let mut pairs: Vec<_> = words.iter().flat_map(|w| under.map(|u| (*w, u))).collect();
    pairs.extend(
        [("accent", c.accent), ("danger", c.danger)]
            .map(|fill| (("accentContrast", c.accent_contrast), fill)),
    );
    let luminance =
        |colour: Rgba| relative_luminance(Rgb { r: colour.r, g: colour.g, b: colour.b });
    for ((word, fg), (place, bg)) in pairs {
        let mut both = [(word, fg), (place, bg)].into_iter();
        if let Some((key, _)) = both.find(|(_, colour)| colour.a < 1.0) {
            return Err(Problem(format!("chrome.{key}: takes no transparency")));
        }
        let ratio = contrast_ratio(luminance(fg), luminance(bg));
        if ratio < MIN_CONTRAST {
            let shown = (ratio * 10.0).floor() / 10.0;
            return Err(Problem(format!(
                "chrome.{word} on chrome.{place}: {shown:.1}:1, at least {MIN_CONTRAST}:1"
            )));
        }
    }
    Ok(())
}

/// The value a problem quotes, as JSON, cut after 40 characters: the line stays short (a message
/// says it), whatever a file holds.
pub(crate) fn shown(value: &Value) -> String {
    cut(value.to_string())
}

/// `text` cut after 40 characters.
pub(crate) fn cut(text: String) -> String {
    const MAX: usize = 40;
    match text.char_indices().nth(MAX) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

/// A key the file has that no theme has: it goes into `PROBLEMS.txt` as one visible line.
pub(crate) fn unknown(path: &str) -> Problem {
    Problem(format!("{} is not a key", cut(crate::sftp::visible_name(path))))
}

fn entries<'a>(group: &str, value: &'a Value) -> Result<&'a Map<String, Value>, Problem> {
    value.as_object().ok_or_else(|| Problem(format!("{group}: {} is not an object", shown(value))))
}

/// `value` as `#rrggbb`, or with `alpha` also `#rrggbbaa`, in any case: the colour and its alpha.
fn colour(path: &str, value: &Value, alpha: bool) -> Result<(u32, Option<u8>), Problem> {
    let text = value.as_str();
    text.and_then(|text| hex(text, alpha)).ok_or_else(|| {
        // A colour with an alpha where none is taken says so (#1181).
        let see_through = !alpha && text.is_some_and(|text| hex(text, true).is_some());
        let why = if see_through { "takes no transparency" } else { "is not a colour" };
        Problem(format!("{path}: {} {why}", shown(value)))
    })
}

pub(crate) fn hex(text: &str, alpha: bool) -> Option<(u32, Option<u8>)> {
    let digits = text.strip_prefix('#')?;
    // `from_str_radix` takes a leading `+` too.
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        6 => Some((v, None)),
        8 if alpha => Some((v >> 8, Some(v as u8))),
        _ => None,
    }
}

fn chrome_slot<'a>(c: &'a mut ChromeTheme, key: &str) -> Option<&'a mut Rgba> {
    Some(match key {
        "bg" => &mut c.bg,
        "bgElev" => &mut c.bg_elev,
        "bgActive" => &mut c.bg_active,
        "ground" => &mut c.ground,
        "border" => &mut c.border,
        "borderActive" => &mut c.border_active,
        "text" => &mut c.text,
        "textDim" => &mut c.text_dim,
        "textFaint" => &mut c.text_faint,
        "hover" => &mut c.hover,
        "scroll" => &mut c.scroll,
        "scrollHover" => &mut c.scroll_hover,
        "accent" => &mut c.accent,
        "accentContrast" => &mut c.accent_contrast,
        "danger" => &mut c.danger,
        "warning" => &mut c.warning,
        "added" => &mut c.added,
        _ => return None,
    })
}

fn terminal_slot<'a>(t: &'a mut Theme, key: &str) -> Option<&'a mut Rgb> {
    // The 16 ANSI colours sit in TERMINAL_KEYS right after its first five.
    if let Some(i) = TERMINAL_KEYS[5..21].iter().position(|(k, _)| *k == key) {
        return Some(&mut t.ansi[i]);
    }
    Some(match key {
        "foreground" => &mut t.foreground,
        "background" => &mut t.background,
        "cursor" => &mut t.cursor,
        "cursorAccent" => &mut t.cursor_accent,
        "selection" => &mut t.selection,
        "match" => &mut t.search.matched,
        "matchRuler" => &mut t.search.match_ruler,
        "activeMatch" => &mut t.search.active_match,
        _ => return None,
    })
}

fn rgba_text(c: Rgba) -> String {
    let rgb = format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
    if c.a >= 1.0 { rgb } else { format!("{rgb}{:02x}", (c.a * 255.0).round() as u8) }
}

fn rgb_text(c: Rgb) -> String {
    format!("#{:06x}", c.to_hex())
}

/// A built-in theme written out as a file with every key: the guide's example.
fn example(base: ThemeId) -> String {
    let mut file = Map::new();
    file.insert("name".into(), base.label().into());
    file.insert("base".into(), base.id().into());
    file.extend(colours(&Palette::builtin(base)));
    serde_json::to_string_pretty(&Value::Object(file)).expect("a JSON value prints")
}

/// Every colour of a palette by the file's groups and keys (`chrome`, `terminal`, `syntax`,
/// `states`): the example's, and `theme_bases.json`'s for the gallery (#1097).
fn colours(p: &Palette) -> Map<String, Value> {
    let mut chrome = Map::new();
    for (key, _) in CHROME_KEYS {
        let mut c = p.chrome;
        let slot = chrome_slot(&mut c, key).expect("every chrome key has a colour");
        chrome.insert(key.into(), rgba_text(*slot).into());
    }
    let mut terminal = Map::new();
    for (key, _) in TERMINAL_KEYS {
        let mut t = p.terminal;
        let slot = terminal_slot(&mut t, key).expect("every terminal key has a colour");
        terminal.insert(key.into(), rgb_text(*slot).into());
    }
    let group = |keys: &[(&str, &str)], colours: &[Rgba]| -> Map<String, Value> {
        let rgb = |c: Rgba| Rgb { r: c.r, g: c.g, b: c.b };
        keys.iter()
            .zip(colours)
            .map(|((k, _), c)| ((*k).into(), rgb_text(rgb(*c)).into()))
            .collect()
    };
    let mut groups = Map::new();
    groups.insert("chrome".into(), chrome.into());
    groups.insert("terminal".into(), terminal.into());
    groups.insert("syntax".into(), group(&SYNTAX_KEYS, &p.syntax).into());
    groups.insert("states".into(), group(&STATE_KEYS, &p.chrome.states).into());
    groups
}

/// The themes folder's `AGENTS.md`: how to write a theme, every key and where it shows. The app
/// writes it again whenever it differs, so it always matches this version's keys.
pub fn guide() -> String {
    guide_with(crate::flags::Flags::this_build().gallery)
}

/// [`guide`] with the part on sharing with the gallery only when `gallery` (#942's flag).
fn guide_with(gallery: bool) -> String {
    let list = |keys: &[(&str, &str)]| -> String {
        keys.iter().map(|(k, place)| format!("- `{k}`: {place}\n")).collect()
    };
    let ids: Vec<String> = ThemeId::ALL.iter().map(|t| format!("`{}`", t.id())).collect();
    format!(
        "# Trunkr themes\n\n\
        This folder holds the user's themes for Trunkr. Every `*.json` file in it is one theme; \
        its id is the file name without `.json` (`forest.json` is `forest`). Trunkr writes this \
        guide again whenever it changes, so edits to it do not stay.\n\n\
        ## A theme file\n\n\
        One JSON object:\n\n\
        - `name`: what Settings shows. Left out: the id.\n\
        - `base`: the built-in theme every colour the file does not set comes from, one of {ids}. \
        Left out: `graphite`.\n\
        - `chrome`, `terminal`, `syntax`, `states`: objects of colours, each key optional.\n\
        - `style`: the font, the corners, the lines, fills, the light and the pattern of the ground, \
        and an image behind the panes (below).\n\
        - `pair`: the id of the theme that is its other side, light to a dark one. Each names the \
        other. Settings shows the two as one, and a window that follows the system changes between \
        them.\n\n\
        A colour is `\"#rrggbb\"`; in `chrome` also `\"#rrggbbaa\"`, with transparency. Case does \
        not matter. A file over 256 KB is not read.\n\n\
        Text stays readable: `text`, `textDim`, `textFaint`, `warning` and `danger` on `bg`, \
        `bgElev`, `bgActive` and `ground`, and `accentContrast` on `accent` and `danger`, take no transparency and keep a \
        contrast of at least 2:1. A file that does not is refused.\n\n\
        ## The colours\n\n\
        ### `chrome`: the window\n\n{chrome}\n\
        ### `terminal`: every terminal pane\n\n{terminal}\n\
        ### `syntax`: code in Files and the SFTP editor\n\n{syntax}\n\
        ### `states`: the agents' states (their marks, and the frame of a pane that needs the user)\n\n{states}\n\
        Keeps its colours in every theme: the logo, the title bar cat's pixel art, Windows' close \
        button and the browser start page's tiles.\n\n\
        {style}\n\
        ## Checking your work\n\n\
        After a save, wait about two seconds, then read `PROBLEMS.txt` in this folder. Its first \
        line is the time Trunkr last read the folder, then one line per file: `ok`, or what is \
        wrong. A file with a problem does not apply, and its last good version stays; a key \
        Trunkr does not know is listed, and the rest applies.\n\n\
        ## Using a theme\n\n\
        Call the `set_theme` tool with the file's id (Trunkr asks the user on a card), or ask \
        the user to pick it in Settings, Appearance, Theme. `set_theme` with an empty `theme` goes \
        back to the user's built-in theme. An id that starts with `:` is a theme Trunkr brings \
        itself: it has no file here. Under a theme of this folder, cards that ask the user \
        something keep the colours of its base.\n\n\
        ## Earlier versions\n\n\
        Trunkr keeps every earlier version of each theme in `../history/themes/<id>/`, and \
        the user goes back to one with a click in Settings, so make no backup copies here.\n\n\
        ## The way back\n\n\
        Ctrl+Shift+R (Shift+Cmd+R on macOS) always shows Graphite, whatever theme is in \
        use.\n\n\
        ## Example: Graphite with every key\n\n\
        ```json\n{example}\n```\n\n\
        {sharing}",
        ids = ids.join(", "),
        chrome = list(&CHROME_KEYS),
        terminal = list(&TERMINAL_KEYS),
        syntax = list(&SYNTAX_KEYS),
        states = list(&STATE_KEYS),
        example = example(ThemeId::Graphite),
        style = crate::theme_style::guide(),
        sharing = crate::gallery::sharing_part(gallery),
    )
}

/// The themes folder's `PROBLEMS.txt`: the time of the look (`checked`), then a line per file,
/// `<id>.json: ok` or its problem, or its warnings in place of the `ok` (#1181: a file that
/// applies with a warning is not said to be fine first).
pub fn problems_text(
    checked: &str,
    files: &[(String, Result<(), Problem>, Vec<Problem>)],
) -> String {
    let mut text = format!("Checked {checked}\n");
    for (id, result, warnings) in files {
        match result {
            Ok(()) if warnings.is_empty() => text.push_str(&format!("{id}.json: ok\n")),
            Ok(()) => {}
            Err(problem) => text.push_str(&format!("{id}.json: {problem}\n")),
        }
        for warning in warnings {
            text.push_str(&format!("{id}.json: {warning}\n"));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1097: `theme_bases.json` is every colour of the ten built-in themes, as a theme file
    /// names them; the gallery's build keeps a copy to resolve a theme's picture over its base.
    /// After a built-in colour changed, write it again with
    /// `TRUNKR_WRITE_THEME_BASES=1 cargo test -p trunkr_core theme_bases` and copy it over.
    #[test]
    fn theme_bases_json_is_the_built_in_themes() {
        let mut all = Map::new();
        for base in ThemeId::ALL {
            all.insert(base.id().into(), colours(&Palette::builtin(base)).into());
        }
        let want = Value::Object(all);
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/theme_bases.json");
        if std::env::var_os("TRUNKR_WRITE_THEME_BASES").is_some() {
            let text = serde_json::to_string_pretty(&want).expect("a JSON value prints") + "\n";
            std::fs::write(path, text).expect("theme_bases.json is written");
        }
        let text = std::fs::read_to_string(path).expect("theme_bases.json is there");
        let have: Value = serde_json::from_str(&text).expect("theme_bases.json is JSON");
        assert!(
            have == want,
            "theme_bases.json differs from the built-in themes: write it again with \
             TRUNKR_WRITE_THEME_BASES=1 cargo test -p trunkr_core theme_bases"
        );
        // Each base reads as a theme file over Graphite with no warning, and gives its colours
        // back exactly (a transparency as the file holds it, in 1/255 steps).
        for base in ThemeId::ALL {
            let colours_of = &have[base.id()];
            let text = serde_json::to_string(colours_of).expect("a JSON value prints");
            let parsed = parse("base", &text);
            assert!(parsed.warnings.is_empty(), "{}: {:?}", base.id(), parsed.warnings);
            let palette = parsed.theme.expect("a base reads").palette;
            assert_eq!(&Value::Object(colours(&palette)), colours_of, "{}", base.id());
        }
    }

    /// What is read and written over the panes stands on the terminals' ground in every theme: words
    /// and code must read there, and on a diff's green and red.
    #[test]
    fn a_document_reads_on_the_terminals_ground_in_every_theme() {
        let ratio = |a: Rgba, b: Rgba| {
            let light = |c: Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
            contrast_ratio(light(a), light(b))
        };
        for id in ThemeId::ALL {
            let (name, theme) = (id.id(), Palette::builtin(id));
            let paper = theme.paper();
            let t = paper.chrome;
            assert_eq!(t.bg, Rgba::hex(theme.terminal.background.to_hex()), "{name}");
            let words = [t.text, t.text_dim, t.text_faint, t.danger, t.warning, t.added];
            for (n, colour) in words.into_iter().chain(paper.syntax).enumerate() {
                let plain = ratio(colour, t.bg);
                assert!(plain >= 4.5, "{name}: colour {n} at {plain:.2}");
                for tint in [t.added, t.danger] {
                    let on = ratio(colour, tint.with_alpha(0.12).over(t.bg));
                    assert!(on >= 3.5, "{name}: colour {n} on a changed line at {on:.2}");
                }
            }
        }
        // A light window over dark terminals: its dark words stay on its own ground.
        let mut mixed = Palette::builtin(ThemeId::Light);
        mixed.terminal = Palette::builtin(ThemeId::default()).terminal;
        assert_eq!(mixed.paper().chrome.bg, mixed.chrome.bg);
    }

    /// #757: the soft theme reads good, with no warning, over Graphite.
    #[test]
    fn the_bundled_soft_theme_reads_good() {
        let text = crate::theme_ours::files().find(|(id, _)| *id == ":soft").expect("it ships").1;
        let parsed = parse(":soft", text);
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        let soft = parsed.theme.unwrap();
        assert_eq!((soft.name.as_str(), soft.palette.base), ("Soft (dark)", ThemeId::Graphite));
        assert!(bundled().iter().all(|(id, _)| is_bundled(id)));
        assert!(!is_bundled("soft") && !is_bundled("forest"));
    }

    /// #757: under the soft theme each of the terminal's colours is less saturated than
    /// Graphite's, while the agents' states stay Graphite's and readable on its background.
    #[test]
    fn the_soft_theme_softens_the_terminal_and_keeps_the_states_strong() {
        let soft = bundled().iter().find(|(id, _)| id == ":soft").expect("it ships").1.palette;
        let graphite = Palette::builtin(ThemeId::Graphite);
        let chroma = |c: Rgb| c.r.max(c.g).max(c.b) - c.r.min(c.g).min(c.b);
        for i in (1..=6).chain(9..=14) {
            let (s, g) = (soft.terminal.ansi[i], graphite.terminal.ansi[i]);
            assert!(chroma(s) < chroma(g), "ANSI {i}: {s:?} is not softer than {g:?}");
        }
        assert_eq!(soft.chrome.states, graphite.chrome.states);
        let background = relative_luminance(soft.terminal.background);
        for state in soft.chrome.states {
            let state = relative_luminance(Rgb { r: state.r, g: state.g, b: state.b });
            assert!(contrast_ratio(state, background) >= 3.0, "a state fades into the terminal");
        }
    }

    /// #997: a fill the window's text cannot be read on refuses the file, each colour of a
    /// gradient on its own, a see-through one as it shows over the part.
    #[test]
    fn a_fill_the_text_cannot_be_read_on_is_refused() {
        let with = |style: &str| parse("x", &format!(r#"{{"style": {style}}}"#)).theme;
        let why = |style: &str| with(style).err().map(|p| p.0);
        assert_eq!(
            why(r##"{"paneHeader": "#e6e6e6"}"##).as_deref(),
            Some("style.paneHeader: chrome.text on it is 1.0:1, at least 2:1")
        );
        let gradient = r##"{"titleBar": {"gradient": ["#20242c", "#f0f0f0"]}}"##;
        assert_eq!(
            why(gradient).as_deref(),
            Some("style.titleBar.gradient[1]: chrome.text on it is 1.0:1, at least 2:1")
        );
        assert!(why(r##"{"ground": "#e6e6e6"}"##).is_some());
        assert!(why(r##"{"sidebar": "#e6e6e6"}"##).is_some());
        // Acceptance (#1199): the tabs' colours too.
        assert_eq!(
            why(r##"{"activeTab": "#e6e6e6"}"##).as_deref(),
            Some("style.activeTab: chrome.text on it is 1.0:1, at least 2:1")
        );
        assert!(why(r##"{"tab": "#e6e6e6"}"##).is_some());
        let faint = why(r##"{"tab": "#2a6b2e"}"##).expect("its faint text is not readable");
        assert!(faint.starts_with("style.tab: chrome.textFaint"), "{faint}");
        assert!(with(r##"{"tab": "#12301f", "activeTab": "#1f5c38"}"##).is_ok());
        // Over Graphite's dark, a faint light tint and a dark fill keep the words readable.
        assert!(with(r##"{"paneHeader": "#e6e6e610", "titleBar": "#1b1f27"}"##).is_ok());
    }

    /// A light the words would fade in is dimmed, and the file says so; the rest of it applies.
    #[test]
    fn a_light_too_bright_for_the_words_is_dimmed() {
        let with = |strength: &str| {
            let light = format!(r##"{{"at":[0.5,0.5],"colour":"#f0f0f0","strength":{strength}}}"##);
            parse("x", &format!(r#"{{"style":{{"radius":3,"light":[{light}]}}}}"#))
        };
        let parsed = with("1");
        let style = parsed.theme.expect("it applies").style;
        assert!(style.light[0].strength < 0.6 && style.radius == Some(3.0));
        let [Problem(said)] = &parsed.warnings[..] else { panic!("{:?}", parsed.warnings) };
        assert!(said.starts_with("style.light: dimmed to "), "{said}");
        assert!(with("0.05").warnings.is_empty());
    }

    #[test]
    fn a_theme_names_its_other_side() {
        let pair = |text: &str| parse("dusk", text).theme.map(|t| t.pair);
        assert_eq!(pair(r#"{"pair":"dawn"}"#).unwrap().as_deref(), Some("dawn"));
        assert_eq!(pair(r#"{"pair":"dusk"}"#).unwrap(), None, "itself");
        assert_eq!(pair("{}").unwrap(), None);
        assert_eq!(pair(r#"{"pair":3}"#).unwrap_err().0, "pair: 3 is not a theme's id");
        assert!(guide().contains("`pair`"));
    }

    #[test]
    fn the_guide_points_agents_at_the_history() {
        assert!(guide().contains("../history/themes/<id>/"), "#943");
    }

    #[test]
    fn every_builtin_palette_is_the_tables_of_its_theme() {
        for id in ThemeId::ALL {
            let p = Palette::builtin(id);
            assert_eq!((p.base, p.chrome, p.terminal), (id, *id.chrome(), *id.terminal()));
            assert_eq!(p.syntax, Kind::ALL.map(|k| k.colour(id)));
            assert_eq!(p.chrome.states, STATE_DEFAULTS.map(Rgba::hex));
        }
    }

    #[test]
    fn a_file_sets_only_what_it_names() {
        let t = r##"{"name":"Forest","base":"nord","chrome":{"accent":"#4caf7a"},
            "terminal":{"green":"#5fbf7f","match":"#112233"},"syntax":{"keyword":"#7fbf9f"},
            "states":{"needsYou":"#aabbcc"}}"##;
        let p = parse("forest", t).theme.unwrap();
        let nord = Palette::builtin(ThemeId::Nord);
        assert_eq!(p.name, "Forest");
        assert_eq!(p.palette.base, ThemeId::Nord);
        assert_eq!(p.palette.chrome.accent, Rgba::hex(0x4caf7a));
        assert_eq!(p.palette.chrome.bg, nord.chrome.bg);
        assert_eq!(p.palette.terminal.ansi[2], Rgb::hex(0x5fbf7f));
        assert_eq!(p.palette.terminal.ansi[3], nord.terminal.ansi[3]);
        assert_eq!(p.palette.terminal.search.matched, Rgb::hex(0x112233));
        assert_eq!(p.palette.syntax_colour(Kind::Keyword), Rgba::hex(0x7fbf9f));
        assert_eq!(p.palette.syntax_colour(Kind::Comment), nord.syntax_colour(Kind::Comment));
        assert_eq!(p.palette.state(0xd9b06c), Rgba::hex(0xaabbcc));
        assert_eq!(p.palette.state(0x5fa3a3), Rgba::hex(0x5fa3a3));
        assert_eq!(p.palette.state(0x123456), Rgba::hex(0x123456));
    }

    #[test]
    fn every_key_sets_its_own_colour() {
        let groups = [
            ("chrome", &CHROME_KEYS[..]),
            ("terminal", &TERMINAL_KEYS[..]),
            ("syntax", &SYNTAX_KEYS[..]),
            ("states", &STATE_KEYS[..]),
        ];
        let graphite = Palette::builtin(ThemeId::Graphite);
        for (group, keys) in groups {
            for (key, _) in keys {
                // A word dark on Graphite's dark ground is refused (#907): it goes light.
                let parsed = ["#010203", "#fcfdfe"]
                    .map(|c| parse("x", &format!(r##"{{"{group}":{{"{key}":"{c}"}}}}"##)))
                    .into_iter()
                    .find(|p| p.theme.is_ok())
                    .unwrap_or_else(|| panic!("{group}.{key} refused"));
                assert!(parsed.warnings.is_empty(), "{group}.{key}: {:?}", parsed.warnings);
                assert_ne!(parsed.theme.unwrap().palette, graphite, "{group}.{key} set nothing");
            }
        }
    }

    #[test]
    fn no_name_is_the_id_and_no_base_is_graphite() {
        let p = parse("plain", "{}").theme.unwrap();
        assert_eq!((p.name.as_str(), p.palette), ("plain", Palette::builtin(ThemeId::Graphite)));
    }

    #[test]
    fn a_broken_file_is_refused_and_says_why() {
        let refused = |t: &str| parse("x", t).theme.unwrap_err().0;
        assert!(refused("{\n\"base\": \n").contains("line"));
        assert!(refused(r#"{"base":"neon"}"#).contains("base"));
        assert!(refused(r##"{"chrome":{"accent":"#12"}}"##).contains("chrome.accent"));
        assert!(
            refused(r##"{"terminal":{"background":"#11223344"}}"##).contains("terminal.background")
        );
        assert!(refused(r##"{"chrome":{"accent":"#+12345"}}"##).contains("chrome.accent"));
        assert!(refused(r#"{"chrome":"red"}"#).contains("chrome"));
        assert!(refused("[]").contains("object"));
    }

    /// Acceptance (#907): a file that makes words transparent, or no lighter than what they sit
    /// on, is refused, and its last good version stays: no dialog's text is gone. Every
    /// built-in theme passes.
    #[test]
    fn a_file_cannot_hide_the_words() {
        let refused = |t: &str| parse("x", t).theme.unwrap_err().0;
        assert_eq!(
            refused(r##"{"chrome":{"textDim":"#00000000"}}"##),
            "chrome.textDim: takes no transparency"
        );
        assert_eq!(
            refused(r##"{"chrome":{"bgElev":"#1a1a1a80"}}"##),
            "chrome.bgElev: takes no transparency"
        );
        assert_eq!(
            refused(r##"{"chrome":{"warning":"#232323"}}"##),
            "chrome.warning on chrome.bg: 1.2:1, at least 2:1"
        );
        assert_eq!(
            refused(r##"{"chrome":{"bgElev":"#e6e6e6"}}"##),
            "chrome.text on chrome.bgElev: 1.0:1, at least 2:1"
        );
        // A button's and a field's fill: Cancel, typed text, the paste's preview.
        assert_eq!(
            refused(r##"{"chrome":{"bgActive":"#9a9a9a"}}"##),
            "chrome.textDim on chrome.bgActive: 1.0:1, at least 2:1"
        );
        assert_eq!(
            refused(r##"{"chrome":{"accent":"#0f1717"}}"##),
            "chrome.accentContrast on chrome.accent: 1.0:1, at least 2:1"
        );
        // #934: the title bar and Settings' pages draw on the ground. Light panes and black
        // words over Nord would leave black headings on its dark ground.
        assert_eq!(
            refused(r##"{"chrome":{"ground":"#e6e6e6"}}"##),
            "chrome.text on chrome.ground: 1.0:1, at least 2:1"
        );
        let light_panes = r##"{"base":"nord","chrome":{"bg":"#ff00ff","bgElev":"#ff00ff",
            "bgActive":"#ee00ee","text":"#000000","textDim":"#000000","textFaint":"#000000",
            "warning":"#000000","danger":"#550000","accent":"#006600"}}"##;
        assert!(refused(light_panes).starts_with("chrome.text on chrome.ground: 1."));
        // Light words on a light window are fine; the hover still takes transparency.
        let light = r##"{"base":"light","chrome":{"bg":"#ffffff","hover":"#00000010"}}"##;
        assert!(parse("x", light).theme.is_ok());
        for theme in ThemeId::ALL {
            let parsed = parse("x", &format!(r#"{{"base":"{}"}}"#, theme.id()));
            assert!(parsed.theme.is_ok(), "{theme:?}: {:?}", parsed.theme);
        }
    }

    /// Acceptance (#907): thousands of unknown keys give a few warnings, so what the app keeps
    /// and copies each second does not grow with them.
    #[test]
    fn unknown_keys_give_a_few_warnings() {
        let keys: Vec<String> = (0..5000).map(|i| format!(r##""k{i}":"#000000""##)).collect();
        let parsed = parse("x", &format!(r#"{{"chrome":{{{}}}}}"#, keys.join(",")));
        assert!(parsed.theme.is_ok());
        assert_eq!(parsed.warnings.len(), MAX_WARNINGS + 1);
        let rest = Problem(format!("and {} more", 5000 - MAX_WARNINGS));
        assert_eq!(parsed.warnings[MAX_WARNINGS], rest);
    }

    #[test]
    fn a_problem_quotes_a_long_value_cut() {
        let long = "x".repeat(200_000);
        let problem = parse("x", &format!(r#"{{"base":"{long}"}}"#)).theme.unwrap_err().0;
        assert!(problem.chars().count() < 200, "{} chars", problem.chars().count());
        assert!(problem.starts_with("base: \"xxx") && problem.contains("…"), "{problem}");
        let short = parse("x", r##"{"chrome":{"bg":"#12"}}"##).theme.unwrap_err().0;
        assert_eq!(short, r##"chrome.bg: "#12" is not a colour"##);
    }

    /// Settings says a file's mistake in a sentence, with the key as it stands in the file.
    #[test]
    fn a_mistake_is_said_in_words() {
        let words = |t: &str| parse("x", t).theme.unwrap_err().in_words();
        assert_eq!(words("{\n\"base\": \n"), "There is a typing mistake at line 3, column 0");
        assert_eq!(words("[]"), "A theme file is one JSON object");
        assert_eq!(
            words(r##"{"chrome":{"text":"#1e1e1e","bg":"#202020"}}"##),
            "The text is hardly readable on the background (chrome.text on chrome.bg)"
        );
        assert_eq!(
            words(r##"{"style":{"titleBar":"#f0f0f0"}}"##),
            "The text is hardly readable on the title bar (chrome.text on style.titleBar)"
        );
        assert_eq!(
            words(r##"{"style":{"sidebar":{"gradient":["#101010","#f0f0f0"]}}}"##),
            "The text is hardly readable on the sidebar (chrome.text on style.sidebar.gradient[1])"
        );
        assert_eq!(
            words(r##"{"chrome":{"accent":"red"}}"##),
            "\"red\" is not a colour (chrome.accent)"
        );
        assert_eq!(
            words(r##"{"chrome":{"bgElev":"#1a1a1a80"}}"##),
            "This colour cannot be see-through (chrome.bgElev)"
        );
        assert_eq!(words(r#"{"base":"neon"}"#), "\"neon\" is not one of the ten themes (base)");
    }

    /// #1181: WHEN a colour is refused for its transparency THEN the line says so.
    #[test]
    fn a_colour_refused_for_its_transparency_says_so() {
        let parsed = parse("x", r##"{"terminal":{"foreground":"#ffffff80"}}"##);
        let said = parsed.theme.unwrap_err().0;
        assert_eq!(said, r##"terminal.foreground: "#ffffff80" takes no transparency"##);
    }

    #[test]
    fn an_odd_name_or_key_stays_one_short_line() {
        let long = "y".repeat(5_000);
        let parsed = parse("x", &format!(r#"{{"name":"a\nb{long}","chrome":{{"k\n{long}":1}}}}"#));
        let name = parsed.theme.unwrap().name;
        assert!(name.starts_with("a\u{240a}b") && name.ends_with('…'), "{name}");
        assert_eq!(name.chars().count(), 41);
        let [Problem(warning)] = &parsed.warnings[..] else { panic!("{:?}", parsed.warnings) };
        assert!(!warning.contains('\n') && warning.chars().count() < 60, "{warning}");
    }

    #[test]
    fn an_unknown_key_warns_and_the_rest_applies() {
        let parsed = parse("x", r##"{"chrome":{"accnt":"#000000","accent":"#ffffff"}}"##);
        assert_eq!(parsed.theme.unwrap().palette.chrome.accent, Rgba::hex(0xffffff));
        assert_eq!(parsed.warnings, [Problem("chrome.accnt is not a key".into())]);
    }

    #[test]
    fn colours_take_any_case_and_chrome_takes_alpha() {
        let p = parse("x", r##"{"chrome":{"hover":"#FFFFFF10","bg":"#0A0b0C"}}"##).theme.unwrap();
        assert_eq!(p.palette.chrome.hover, Rgba::hexa(0xffffff, 16.0 / 255.0));
        assert_eq!(p.palette.chrome.bg, Rgba::hex(0x0a0b0c));
    }

    /// A file that names no `hover` gets one of its own colours, not its base's.
    #[test]
    fn a_hover_left_out_is_of_the_files_own_colours() {
        let text = r##"{"chrome":{"bg":"#200a0a","bgActive":"#4a1c1c"}}"##;
        let c = parse("x", text).theme.unwrap().palette.chrome;
        assert_eq!(c.hover, ChromeTheme::hover_of(Rgba::hex(0x200a0a), Rgba::hex(0x4a1c1c)));
        let style = parse("x", r##"{"style":{"font":"Inter"}}"##).theme.unwrap().palette.chrome;
        assert_eq!(style.hover, ChromeTheme::GRAPHITE.hover);
    }

    #[test]
    fn a_bom_and_crlf_parse() {
        let t = "\u{feff}{\r\n\"base\": \"light\"\r\n}\r\n";
        assert_eq!(parse("x", t).theme.unwrap().palette.base, ThemeId::Light);
    }

    #[test]
    fn the_guide_names_every_key_and_its_example_is_graphite() {
        let g = guide();
        let keys = CHROME_KEYS.iter().chain(&TERMINAL_KEYS).chain(&SYNTAX_KEYS).chain(&STATE_KEYS);
        for (key, _) in keys {
            assert!(g.contains(&format!("`{key}`")), "{key}");
        }
        let example = g.rsplit("```json").next().and_then(|s| s.split("```").next()).unwrap();
        let parsed = parse("graphite", example);
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        assert_eq!(parsed.theme.unwrap().palette, Palette::builtin(ThemeId::Graphite));
    }

    #[test]
    fn problems_text_has_the_time_then_a_line_per_file() {
        let files: [(String, Result<(), Problem>, Vec<Problem>); 2] = [
            ("a".into(), Ok(()), vec![Problem("x is not a key".into())]),
            ("b".into(), Err(Problem("chrome.bg: bad".into())), vec![]),
        ];
        assert_eq!(
            problems_text("14:03:12", &files),
            "Checked 14:03:12\na.json: x is not a key\nb.json: chrome.bg: bad\n"
        );
    }

    /// #1026: an agent that shares one writes its recipe and picture as the guide says.
    #[test]
    fn the_guide_says_how_to_share_with_a_recipe_and_a_picture() {
        let guide = guide_with(true);
        assert!(guide.contains(&crate::gallery::sharing_part(true)), "{guide}");
        assert!(!guide_with(false).contains("Sharing it with the gallery"));
    }
}
