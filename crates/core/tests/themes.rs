//! The terminal themes against Electron's own: `fixtures/electron-themes.json` is the `THEMES`
//! array of the Electron app's `src/shared/themes.ts` (at 1d9af70f), dumped by its real code:
//!
//! ```text
//! git -C ../Manifold show 1d9af70f:src/shared/themes.ts > themes.ts
//! ../Manifold/node_modules/.bin/esbuild themes.ts --bundle --platform=node --format=cjs --outfile=themes.cjs
//! node -e "const t=require('./themes.cjs'); process.stdout.write(JSON.stringify({source:'Manifold@1d9af70f src/shared/themes.ts', defaultThemeId:t.DEFAULT_THEME_ID, themes:t.THEMES, fallbackForUnknownId:t.getTheme('no-such-theme').id}, null, 2) + '\n')" > electron-themes.json
//! ```

use manifold_core::chrome::{ChromeTheme, Rgba};
use manifold_core::palette::{Rgb, Theme, ThemeId};
use manifold_core::syntax::Kind;
use serde_json::Value;
use std::collections::BTreeSet;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/electron-themes.json")).unwrap()
}

fn themes() -> Vec<Value> {
    fixture()["themes"].as_array().unwrap().clone()
}

fn rgb(value: &Value) -> Rgb {
    let hex = value.as_str().unwrap().strip_prefix('#').unwrap();
    assert_eq!(hex.len(), 6, "{hex}");
    Rgb::hex(u32::from_str_radix(hex, 16).unwrap())
}

/// The xterm keys Electron's ANSI colours have, in this crate's order (0–7 normal, 8–15 bright).
const ANSI_KEYS: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "brightBlack",
    "brightRed",
    "brightGreen",
    "brightYellow",
    "brightBlue",
    "brightMagenta",
    "brightCyan",
    "brightWhite",
];

/// Every other xterm key, with the field it maps to.
fn named(theme: &Theme) -> [(&'static str, Rgb); 5] {
    [
        ("background", theme.background),
        ("foreground", theme.foreground),
        ("cursor", theme.cursor),
        ("cursorAccent", theme.cursor_accent),
        ("selectionBackground", theme.selection),
    ]
}

fn search(theme: &Theme) -> [(&'static str, Rgb); 3] {
    [
        ("match", theme.search.matched),
        ("matchRuler", theme.search.match_ruler),
        ("activeMatch", theme.search.active_match),
    ]
}

#[test]
fn ids_labels_and_order_match_electron() {
    let electron: Vec<(String, String)> = themes()
        .iter()
        .map(|t| (t["id"].as_str().unwrap().into(), t["label"].as_str().unwrap().into()))
        .collect();
    let native: Vec<(String, String)> =
        ThemeId::ALL.iter().map(|t| (t.id().into(), t.label().into())).collect();
    assert_eq!(native, electron);
    for id in ThemeId::ALL {
        assert_eq!(ThemeId::from_id(id.id()), Some(id));
    }
}

#[test]
fn every_terminal_colour_matches_electron() {
    for (electron, id) in themes().iter().zip(ThemeId::ALL) {
        let theme = id.terminal();
        let xterm = &electron["xterm"];
        for (key, colour) in named(theme) {
            // Graphite's panes are on the lightest of #754's three levels.
            if id == ThemeId::Graphite && matches!(key, "background" | "cursorAccent") {
                assert_eq!(colour, Rgb::hex(0x17191d), "graphite {key}");
                continue;
            }
            assert_eq!(colour, rgb(&xterm[key]), "{} {key}", id.id());
        }
        for (i, key) in ANSI_KEYS.iter().enumerate() {
            assert_eq!(theme.ansi[i], rgb(&xterm[key]), "{} {key}", id.id());
        }
        for (key, colour) in search(theme) {
            assert_eq!(colour, rgb(&electron["search"][key]), "{} search.{key}", id.id());
        }
    }
}

#[test]
fn no_xterm_or_search_key_goes_unmapped() {
    let theme = ThemeId::default().terminal();
    let mapped_xterm: BTreeSet<&str> =
        named(theme).map(|(k, _)| k).into_iter().chain(ANSI_KEYS).collect();
    let mapped_search: BTreeSet<&str> = search(theme).map(|(k, _)| k).into();
    for theme in themes() {
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<BTreeSet<String>>();
        let xterm: BTreeSet<String> = keys(&theme["xterm"]);
        assert_eq!(xterm.iter().map(String::as_str).collect::<BTreeSet<_>>(), mapped_xterm);
        let found: BTreeSet<String> = keys(&theme["search"]);
        assert_eq!(found.iter().map(String::as_str).collect::<BTreeSet<_>>(), mapped_search);
    }
}

#[test]
fn unknown_id_falls_back_like_electron() {
    let f = fixture();
    assert_eq!(ThemeId::default().id(), f["defaultThemeId"]);
    assert_eq!(
        ThemeId::from_id("no-such-theme").unwrap_or_default().id(),
        f["fallbackForUnknownId"]
    );
    assert_eq!(ThemeId::from_id(""), None);
    assert_eq!(ThemeId::from_id("Graphite"), None, "ids are case-sensitive, as in Electron");
}

/// A CSS colour as Electron's themes write them: `#rrggbb` or `rgba(r, g, b, a)`.
fn css(value: &Value) -> Rgba {
    let v = value.as_str().unwrap();
    if let Some(hex) = v.strip_prefix('#') {
        assert_eq!(hex.len(), 6, "{v}");
        return Rgba::hex(u32::from_str_radix(hex, 16).unwrap());
    }
    let inner = v.strip_prefix("rgba(").and_then(|r| r.strip_suffix(')')).expect(v);
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    let [r, g, b, a] = parts[..] else { panic!("{v}") };
    let channel = |c: &str| c.parse::<u8>().unwrap();
    Rgba { r: channel(r), g: channel(g), b: channel(b), a: a.parse().unwrap() }
}

type Field = fn(&ChromeTheme) -> Rgba;

/// Electron's chrome variables and the field each one is.
const CHROME_KEYS: [(&str, Field); 16] = [
    ("--bg", |t| t.bg),
    ("--bg-elev", |t| t.bg_elev),
    ("--bg-active", |t| t.bg_active),
    ("--ground", |t| t.ground),
    ("--border", |t| t.border),
    ("--border-active", |t| t.border_active),
    ("--text", |t| t.text),
    ("--text-dim", |t| t.text_dim),
    ("--text-faint", |t| t.text_faint),
    ("--hover", |t| t.hover),
    ("--scroll", |t| t.scroll),
    ("--scroll-hover", |t| t.scroll_hover),
    ("--accent", |t| t.accent),
    ("--accent-contrast", |t| t.accent_contrast),
    ("--danger", |t| t.danger),
    ("--warning", |t| t.warning),
];

/// Variables the chrome does not hold (yet): the lane task colours (#30), the editor's syntax
/// colours (`syntax::Kind::colour`), and the select's chevron, drawn in `--text-dim` (both
/// checked below).
fn not_chrome(key: &str) -> bool {
    matches!(key, "--task-review" | "--task-smoke" | "--chevron") || key.starts_with("--syn-")
}

/// The colours moved for contrast (#529), checked by `every_text_colour_is_readable` instead,
/// and the three levels (#754 for Graphite, #1039 for the rest), checked in `chrome.rs`: every
/// theme's chrome, ground and border; Graphite's panes; the active row where the chrome got
/// darker than it (Graphite, Light, Solarized Light). Light's dim text moved for its darker
/// chrome too.
fn moved_for_contrast(id: ThemeId, key: &str) -> bool {
    use ThemeId::{Graphite, Gruvbox, Light, Nord, SolarizedLight};
    let dim_moved = matches!(id, SolarizedLight | Nord | Gruvbox | Light);
    let levels = match key {
        "--bg" | "--ground" | "--border" => true,
        "--bg-elev" => id == Graphite,
        "--bg-active" => matches!(id, Graphite | Light | SolarizedLight),
        _ => false,
    };
    key == "--text-faint" || (dim_moved && key == "--text-dim") || levels
}

#[test]
fn every_chrome_colour_matches_electron() {
    for (electron, id) in themes().iter().zip(ThemeId::ALL) {
        let chrome = id.chrome();
        for (key, field) in CHROME_KEYS {
            if moved_for_contrast(id, key) {
                continue;
            }
            assert_eq!(field(chrome), css(&electron["vars"][key]), "{} {key}", id.id());
        }
    }
}

/// Text, dim and faint text reach WCAG AA's 4.5:1 on the window and on a card, and faint text
/// stays a visible step below dim text: a hover from faint to dim must still show.
#[test]
fn every_text_colour_is_readable() {
    use manifold_core::contrast::{contrast_ratio, relative_luminance};
    let lum = |c: Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
    for id in ThemeId::ALL {
        let t = id.chrome();
        for (name, fg) in [("text", t.text), ("text_dim", t.text_dim), ("text_faint", t.text_faint)]
        {
            for (surface, bg) in [("bg", t.bg), ("bg_elev", t.bg_elev)] {
                let ratio = contrast_ratio(lum(fg), lum(bg));
                assert!(ratio >= 4.5, "{} {name} on {surface}: {ratio:.2}", id.id());
            }
        }
        let faint = contrast_ratio(lum(t.text_faint), lum(t.bg));
        let step = contrast_ratio(lum(t.text_dim), lum(t.bg)) / faint;
        assert!(step >= 1.2, "{} dim is only {step:.3}x faint", id.id());
    }
}

#[test]
fn every_syntax_colour_matches_electron() {
    for (electron, id) in themes().iter().zip(ThemeId::ALL) {
        for kind in Kind::ALL {
            let key = format!("--syn-{}", kind.name());
            assert_eq!(kind.colour(id), css(&electron["vars"][&key]), "{} {key}", id.id());
        }
    }
}

#[test]
fn no_chrome_variable_goes_unmapped() {
    let mapped: BTreeSet<&str> = CHROME_KEYS.iter().map(|(k, _)| *k).collect();
    for theme in themes() {
        for key in theme["vars"].as_object().unwrap().keys() {
            assert!(mapped.contains(key.as_str()) || not_chrome(key), "{} {key}", theme["id"]);
        }
    }
}

#[test]
fn the_select_chevron_is_text_dim_as_in_electron() {
    // `--chevron` is an SVG whose stroke is the theme's `--text-dim`, URL-encoded (`%23rrggbb`).
    for (electron, id) in themes().iter().zip(ThemeId::ALL) {
        let svg = electron["vars"]["--chevron"].as_str().unwrap();
        let at = svg.find("stroke='%23").unwrap() + "stroke='%23".len();
        let stroke = Rgba::hex(u32::from_str_radix(&svg[at..at + 6], 16).unwrap());
        if moved_for_contrast(id, "--text-dim") {
            continue;
        }
        assert_eq!(stroke, id.chrome().text_dim, "{}", id.id());
    }
}

#[test]
fn graphite_chrome_is_the_default() {
    assert_eq!(*ThemeId::default().chrome(), ChromeTheme::GRAPHITE);
}
