//! How what a search found shows, the same in a file, a diff, a log, a chat and a list as in a
//! terminal: each match on the theme's ground for it, the one that is stepped to on its strongest. The
//! words on it keep their colour as far as they can be read there.

use std::ops::Range;

use gpui::{App, HighlightStyle, Hsla, Rgba as Shade};
use trunkr_core::chrome::Rgba;
use trunkr_core::contrast::ensure_contrast_ratio;
use trunkr_core::palette::Rgb;
use trunkr_core::theme_file::Palette;
use trunkr_ui::hsla;

/// Parts of a text with how they are drawn: in order, and none over another.
pub(crate) type Styles = Vec<(Range<usize>, HighlightStyle)>;

/// The two grounds of the theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FoundLook {
    every: Rgba,
    here: Rgba,
}

impl FoundLook {
    pub(crate) fn of(cx: &App) -> FoundLook {
        Self::from(&crate::theme::palette(cx))
    }

    fn from(palette: &Palette) -> FoundLook {
        let search = palette.terminal.search;
        let opaque = |c: Rgb| Rgba::hex(c.to_hex());
        FoundLook { every: opaque(search.matched), here: opaque(search.active_match) }
    }

    /// The ground of a match, and the colour of what is written in `ink` on it. `here`: it is the one
    /// stepped to.
    pub(crate) fn on(&self, here: bool, ink: Hsla) -> (Hsla, Hsla) {
        let ground = if here { self.here } else { self.every };
        let shade = Shade::from(ink);
        let part = |of: f32| (of * 255.0).round() as u8;
        let ink = Rgb { r: part(shade.r), g: part(shade.g), b: part(shade.b) };
        let under = Rgb { r: ground.r, g: ground.g, b: ground.b };
        // The one stepped to is to be read at a glance.
        let ratio = if here { 7.0 } else { 4.5 };
        let ink = ensure_contrast_ratio(under, ink, ratio).unwrap_or(ink);
        (hsla(ground), hsla(Rgba::hex(ink.to_hex())))
    }

    /// `styles` with the look of `hits` in their places, in a text of colour `ink`. The hits are in
    /// order, and whether each is the one stepped to stands with it.
    pub(crate) fn over(
        &self,
        styles: Styles,
        hits: impl IntoIterator<Item = (Range<usize>, bool)>,
        ink: Hsla,
    ) -> Styles {
        restyle(styles, hits, |style, here| {
            let (ground, ink) = self.on(here, style.color.unwrap_or(ink));
            HighlightStyle { color: Some(ink), background_color: Some(ground), ..style }
        })
    }
}

/// `styles` with the ground of a selection over `part`. What was found shows through it.
pub(crate) fn selected(styles: Styles, part: Range<usize>, ground: Hsla) -> Styles {
    restyle(styles, [(part, ())], |style, ()| {
        let ground = style.background_color.map_or(ground, |under| layered(under, ground));
        HighlightStyle { background_color: Some(ground), ..style }
    })
}

/// `styles` with `ground` under each of `parts`, which are in order.
pub(crate) fn grounded(styles: Styles, parts: &[Range<usize>], ground: Hsla) -> Styles {
    if parts.is_empty() {
        return styles;
    }
    let parts = parts.iter().map(|part| (part.clone(), ()));
    restyle(styles, parts, |style, ()| HighlightStyle { background_color: Some(ground), ..style })
}

/// `styles` with each of `parts` drawn as `look` makes of what is there. Both are in order.
fn restyle<T: Copy>(
    styles: Styles,
    parts: impl IntoIterator<Item = (Range<usize>, T)>,
    look: impl Fn(HighlightStyle, T) -> HighlightStyle,
) -> Styles {
    let mut out = Vec::with_capacity(styles.len() + 4);
    let mut rest = styles.into_iter();
    let mut next = rest.next();
    for (part, what) in parts {
        // What is before it stays.
        while let Some((range, style)) = next.take() {
            if range.start >= part.start {
                next = Some((range, style));
                break;
            }
            out.push((range.start..range.end.min(part.start), style));
            next = match range.end > part.start {
                true => Some((part.start..range.end, style)),
                false => rest.next(),
            };
        }
        let mut at = part.start;
        while at < part.end {
            let (to, style) = match &next {
                Some((range, style)) if range.start <= at => (range.end.min(part.end), *style),
                Some((range, _)) => (range.start.min(part.end), HighlightStyle::default()),
                None => (part.end, HighlightStyle::default()),
            };
            out.push((at..to, look(style, what)));
            at = to;
            next = match next.take() {
                Some((range, _)) if range.end <= at => rest.next(),
                Some((range, style)) => Some((range.start.max(at)..range.end, style)),
                None => None,
            };
        }
    }
    out.extend(next);
    out.extend(rest);
    out
}

/// `top` laid over `under`, in one.
pub(crate) fn layered(under: Hsla, top: Hsla) -> Hsla {
    let (u, t) = (Shade::from(under), Shade::from(top));
    let a = t.a + u.a * (1.0 - t.a);
    if a <= 0.0 {
        return top;
    }
    let mix = |u_part: f32, t_part: f32| (t_part * t.a + u_part * u.a * (1.0 - t.a)) / a;
    Shade { r: mix(u.r, t.r), g: mix(u.g, t.g), b: mix(u.b, t.b), a }.into()
}

#[cfg(test)]
mod tests {
    use trunkr_core::contrast::{contrast_ratio, relative_luminance};
    use trunkr_core::palette::ThemeId;

    use super::*;

    fn red() -> HighlightStyle {
        HighlightStyle { color: Some(gpui::red()), ..HighlightStyle::default() }
    }

    #[test]
    fn a_ground_lies_over_another() {
        let colour = |r, a| Hsla::from(Shade { r, g: 0.0, b: 0.0, a });
        let red = |under, top| {
            let both = Shade::from(layered(under, top));
            ((both.r * 100.0).round(), (both.a * 100.0).round())
        };
        assert_eq!(red(colour(1.0, 1.0), colour(0.0, 0.5)), (50.0, 100.0));
        assert_eq!(red(colour(1.0, 0.5), colour(1.0, 0.5)), (100.0, 75.0));
        assert_eq!(red(colour(1.0, 0.0), colour(0.5, 0.0)).1, 0.0);
    }

    /// WHEN a match lies across what has colours and what has none, THEN all of it is marked once, in
    /// order, and what is beside it stays as it was.
    #[test]
    fn a_match_cuts_what_it_lies_over() {
        let bold = |style: HighlightStyle, what: u8| HighlightStyle {
            fade_out: Some(f32::from(what)),
            ..style
        };
        let tell = |styles: Styles| -> Vec<(Range<usize>, bool, Option<f32>)> {
            styles.into_iter().map(|(at, s)| (at, s.color.is_some(), s.fade_out)).collect()
        };
        let styles = vec![(2..6, red()), (8..10, red()), (12..14, red())];
        assert_eq!(
            tell(restyle(styles.clone(), [(4..9, 1), (9..9, 2), (13..20, 3)], bold)),
            [
                (2..4, true, None),
                (4..6, true, Some(1.0)),
                (6..8, false, Some(1.0)),
                (8..9, true, Some(1.0)),
                (9..10, true, None),
                (12..13, true, None),
                (13..14, true, Some(3.0)),
                (14..20, false, Some(3.0)),
            ]
        );
        assert_eq!(tell(restyle(styles, [], bold)).len(), 3);
        assert_eq!(tell(restyle(Vec::new(), [(0..3, 1)], bold)), [(0..3, false, Some(1.0))]);
    }

    /// WHEN a match is stepped to, THEN it stands out among the others, and both can be read, in every
    /// theme.
    #[test]
    fn a_match_can_be_read_in_every_theme() {
        let light = |c: Hsla| {
            let c = Shade::from(c);
            let part = |of: f32| (of * 255.0).round() as u8;
            relative_luminance(Rgb { r: part(c.r), g: part(c.g), b: part(c.b) })
        };
        for id in ThemeId::ALL {
            let palette = Palette::builtin(id);
            let look = FoundLook::from(&palette);
            for ink in [palette.chrome.text, palette.chrome.text_dim, palette.chrome.link().0] {
                for here in [false, true] {
                    let (ground, ink) = look.on(here, hsla(ink));
                    assert!(contrast_ratio(light(ground), light(ink)) > 4.4, "{id:?}");
                }
            }
        }
    }
}
