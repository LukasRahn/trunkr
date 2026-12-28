//! The Library's pictures: a symbol for what an entry does and, where its owner's rules allow it,
//! the logo of what it works with. They ship with the app (`library_pictures.txt`, made by
//! `scripts/library-pictures.mjs`): one that loads would tell a website what the user looks at.

use std::collections::HashMap;
use std::sync::LazyLock;

use gpui::{Div, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, Rgba};
use trunkr_core::contrast::{contrast_ratio, relative_luminance};
use trunkr_core::library_look::Look;
use trunkr_core::palette::Rgb;
use trunkr_ui::hsla;

use crate::icons::icon;

/// A logo's one colour and its shape.
type Logo = (Rgba, &'static [u8]);

#[derive(Default)]
struct Pictures {
    symbols: HashMap<&'static str, &'static [u8]>,
    logos: HashMap<&'static str, Logo>,
}

/// `symbol|name||<svg>` and `logo|name|rrggbb|<svg>`, one on each line.
static PICTURES: LazyLock<Pictures> = LazyLock::new(|| {
    let mut all = Pictures::default();
    for line in include_str!("library_pictures.txt").lines() {
        let mut parts = line.splitn(4, '|');
        let mut next = || parts.next().unwrap_or_default();
        let (what, name, colour, svg) = (next(), next(), next(), next().as_bytes());
        if what == "symbol" {
            all.symbols.insert(name, svg);
        } else if let Ok(colour) = u32::from_str_radix(colour, 16) {
            all.logos.insert(name, (Rgba::hex(colour), svg));
        }
    }
    all
});

/// How much of a picture's square its shape takes.
const SHAPE: f32 = 0.54;
/// How much of its colour the square has.
const GROUND: f32 = 0.17;

/// The picture of an entry that shows as `look`, `side` wide.
pub fn picture(look: &Look, side: f32, t: &ChromeTheme) -> Div {
    // A colourful logo nobody would see here gives way to the symbol.
    let shows = |c: Rgba| grey(c) || seen(c, c.mix(t.bg_elev, GROUND));
    let logo = look.logo.and_then(|name| PICTURES.logos.get(name)).filter(|(c, _)| shows(*c));
    let (colour, shape) = match logo {
        Some((colour, shape)) => (*colour, *shape),
        None => {
            let shape = PICTURES.symbols.get(look.symbol);
            (look.colour, shape.copied().unwrap_or(crate::icons::PIECE))
        }
    };
    let ground = colour.mix(t.bg_elev, GROUND);
    // A symbol's colour moves until it can be seen. A logo keeps its own; a black one that cannot be
    // seen is in the text's colour, on a ground of that.
    let (ground, colour) = match logo {
        None => (ground, colour.visible_on(ground)),
        Some(_) if seen(colour, ground) => (ground, colour),
        Some(_) => (t.text.mix(t.bg_elev, GROUND), t.text),
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(side))
        .rounded(trunkr_ui::rpx(side * 0.22))
        .bg(hsla(ground))
        .child(icon(shape, side * SHAPE).text_color(hsla(colour)))
}

/// Whether `c` is black, white or a grey, which a logo may be in on any ground.
fn grey(c: Rgba) -> bool {
    c.r.max(c.g).max(c.b) - c.r.min(c.g).min(c.b) < 24
}

/// Whether a logo's own colour stands out from `ground`.
fn seen(colour: Rgba, ground: Rgba) -> bool {
    let light = |c: Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
    contrast_ratio(light(colour), light(ground)) >= 2.2
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::library_look::{Topic, all};

    /// Every symbol and every logo an entry names ships, and none ships unused.
    #[test]
    fn every_look_has_its_picture() {
        let mut symbols: Vec<&str> = all().map(|look| look.symbol).collect();
        symbols.extend(Topic::ALL.map(Topic::symbol));
        let logos: Vec<&str> = all().filter_map(|look| look.logo).collect();
        for name in &symbols {
            assert!(PICTURES.symbols.contains_key(name), "no symbol {name}");
        }
        for name in &logos {
            assert!(PICTURES.logos.contains_key(name), "no logo {name}");
        }
        assert!(PICTURES.symbols.keys().all(|name| symbols.contains(name)));
        assert!(PICTURES.logos.keys().all(|name| logos.contains(name)));
        let shapes = PICTURES.logos.values().map(|(_, svg)| svg);
        assert!(shapes.chain(PICTURES.symbols.values()).all(|svg| svg.starts_with(b"<svg ")));
    }
}
