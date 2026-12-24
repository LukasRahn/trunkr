//! The colours and sizes of the app's controls (Electron calls them the chrome): each theme's CSS
//! variables from `src/shared/themes.ts`, the fixed tokens from
//! `src/renderer/styles/00-tokens.css`, and the colours CSS mixes from them.
//!
//! One deliberate difference (#529): `text_faint` moved towards `text_dim` only as far as 4.5:1 on
//! `bg` and `bg_elev` needs (Electron's were 2.5–4.4:1). Where that left no visible step below dim
//! text (Nord, Gruvbox) or dim text itself was under 4.5:1 (Solarized Light), `text_dim` moved
//! towards `text` too.

use crate::contrast::{ensure_contrast_ratio, relative_luminance};
use crate::palette::{Rgb, ThemeId};

/// A colour with alpha, as CSS writes it: 8-bit channels, alpha 0..=1.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

impl Rgba {
    pub const fn hex(v: u32) -> Rgba {
        Rgba::hexa(v, 1.0)
    }

    pub const fn hexa(v: u32, a: f32) -> Rgba {
        Rgba { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8, a }
    }

    pub fn with_alpha(self, a: f32) -> Rgba {
        Rgba { a, ..self }
    }

    /// CSS `color-mix(in srgb, self weight, other)`: premultiplied, so mixing with `transparent`
    /// keeps the colour and only scales its alpha.
    pub fn mix(self, other: Rgba, weight: f32) -> Rgba {
        let a = self.a * weight + other.a * (1.0 - weight);
        if a <= 0.0 {
            return Rgba::hexa(0, 0.0);
        }
        let ch = |s: u8, o: u8| {
            let v = (f32::from(s) * self.a * weight + f32::from(o) * other.a * (1.0 - weight)) / a;
            v.round().clamp(0.0, 255.0) as u8
        };
        Rgba { r: ch(self.r, other.r), g: ch(self.g, other.g), b: ch(self.b, other.b), a }
    }

    /// CSS `filter: brightness(f)` on an sRGB colour.
    pub fn brightness(self, f: f32) -> Rgba {
        let ch = |c: u8| (f32::from(c) * f).round().min(255.0) as u8;
        Rgba { r: ch(self.r), g: ch(self.g), b: ch(self.b), a: self.a }
    }

    /// A fixed colour (Pulse's, the same in every theme) as text on the opaque `bg`: moved only
    /// as far as 4.5:1 needs, so the light themes get readable words while dots keep the colour.
    pub fn readable_on(self, bg: Rgba) -> Rgba {
        self.contrast_on(bg, 4.5)
    }

    /// [`Rgba::readable_on`] for a thin outline (a mark's ring or arc, #773): moved only as far
    /// as 3:1, what a graphic needs, so a grey that has it keeps its own shade.
    pub fn visible_on(self, bg: Rgba) -> Rgba {
        self.contrast_on(bg, 3.0)
    }

    fn contrast_on(self, bg: Rgba, ratio: f64) -> Rgba {
        let rgb = |c: Rgba| Rgb { r: c.r, g: c.g, b: c.b };
        ensure_contrast_ratio(rgb(bg), rgb(self), ratio).map_or(self, |c| Rgba::hex(c.to_hex()))
    }

    /// `self` painted over the opaque `bg`: what the screen shows.
    pub fn over(self, bg: Rgba) -> Rgba {
        let ch =
            |s: u8, b: u8| (f32::from(s) * self.a + f32::from(b) * (1.0 - self.a)).round() as u8;
        Rgba { r: ch(self.r, bg.r), g: ch(self.g, bg.g), b: ch(self.b, bg.b), a: 1.0 }
    }
}

/// The added diff lines' green in every built-in theme (`ChromeTheme::added`).
const ADDED: Rgba = Rgba::hex(0x6fb36f);

/// Pulse's state colours (`theme_file::STATE_DEFAULTS`) in every built-in theme.
const STATES: [Rgba; 6] = {
    let d = crate::theme_file::STATE_DEFAULTS;
    [
        Rgba::hex(d[0]),
        Rgba::hex(d[1]),
        Rgba::hex(d[2]),
        Rgba::hex(d[3]),
        Rgba::hex(d[4]),
        Rgba::hex(d[5]),
    ]
};

/// The dialogs' backdrop (`rgba(0,0,0,.5)`), in every theme; a pane dims in it too (#557).
pub const BACKDROP: Rgba = Rgba::hexa(0, 0.5);

/// The theme's chrome variables, named as in Electron's CSS (`--bg-elev` → `bg_elev`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ChromeTheme {
    pub bg: Rgba,
    pub bg_elev: Rgba,
    pub bg_active: Rgba,
    pub ground: Rgba,
    pub border: Rgba,
    pub border_active: Rgba,
    pub text: Rgba,
    pub text_dim: Rgba,
    pub text_faint: Rgba,
    pub hover: Rgba,
    pub scroll: Rgba,
    pub scroll_hover: Rgba,
    pub accent: Rgba,
    pub accent_contrast: Rgba,
    pub danger: Rgba,
    pub warning: Rgba,
    /// The agent pane's added diff lines (#815): no colour of Electron's, the same green in every
    /// built-in theme, which a theme file can change.
    pub added: Rgba,
    /// The agents' state colours (#815), in `theme_file::STATE_KEYS`' order: Pulse's in every
    /// built-in theme; see [`ChromeTheme::state`].
    pub states: [Rgba; 6],
}

impl ChromeTheme {
    /// Graphite, Electron's default (`themes.ts:108-123`), in the user's three levels since #754:
    /// the chrome darkest, the ground behind the panes, the panes lightest, a hairline border.
    pub const GRAPHITE: ChromeTheme = ChromeTheme {
        bg: Rgba::hex(0x101114),
        bg_elev: Rgba::hex(0x1d2026),
        bg_active: Rgba::hex(0x24272e),
        ground: Rgba::hex(0x131518),
        // `#ffffff17`, as a theme file writes it: white at 9 %.
        border: Rgba::hexa(0xffffff, 23.0 / 255.0),
        border_active: Rgba::hex(0x5a5a5a),
        text: Rgba::hex(0xe6e6e6),
        text_dim: Rgba::hex(0x9a9a9a),
        text_faint: Rgba::hex(0x8a8a8a),
        hover: Rgba::hexa(0xffffff, 0.06),
        scroll: Rgba::hex(0x3a3a3a),
        scroll_hover: Rgba::hex(0x4d4d4d),
        accent: Rgba::hex(0x5fa3a3),
        accent_contrast: Rgba::hex(0x0f1717),
        danger: Rgba::hex(0xc96e6e),
        warning: Rgba::hex(0xd9b06c),
        added: ADDED,
        states: STATES,
    };

    /// Light (`themes.ts`), in Graphite's three levels (#1039).
    pub const LIGHT: ChromeTheme = ChromeTheme {
        bg: Rgba::hex(0xe4e4e3),
        bg_elev: Rgba::hex(0xffffff),
        bg_active: Rgba::hex(0xd7d7d6),
        ground: Rgba::hex(0xeaeae9),
        border: Rgba::hexa(0x000000, 23.0 / 255.0),
        border_active: Rgba::hex(0xb3b3b0),
        text: Rgba::hex(0x1f1f1f),
        text_dim: Rgba::hex(0x575757),
        text_faint: Rgba::hex(0x646464),
        hover: Rgba::hexa(0x000000, 0.05),
        scroll: Rgba::hex(0xc9c9c7),
        scroll_hover: Rgba::hex(0xb0b0ae),
        accent: Rgba::hex(0x2f7d7d),
        accent_contrast: Rgba::hex(0xf2f8f8),
        danger: Rgba::hex(0xb34a4a),
        warning: Rgba::hex(0x8a6410),
        added: ADDED,
        states: STATES,
    };

    /// Ocean (dark) (`themes.ts`), in Graphite's three levels (#1039).
    pub const OCEAN: ChromeTheme = ChromeTheme {
        bg: Rgba::hex(0x0e1116),
        bg_elev: Rgba::hex(0x1b212b),
        bg_active: Rgba::hex(0x232b38),
        ground: Rgba::hex(0x11151b),
        border: Rgba::hexa(0xffffff, 23.0 / 255.0),
        border_active: Rgba::hex(0x4a5a72),
        text: Rgba::hex(0xe3e8f0),
        text_dim: Rgba::hex(0x93a0b3),
        text_faint: Rgba::hex(0x7b889d),
        hover: Rgba::hexa(0xffffff, 0.06),
        scroll: Rgba::hex(0x2f3a4c),
        scroll_hover: Rgba::hex(0x43526a),
        accent: Rgba::hex(0x5aa0d8),
        accent_contrast: Rgba::hex(0x0d1420),
        danger: Rgba::hex(0xc96e6e),
        warning: Rgba::hex(0xd9a55f),
        added: ADDED,
        states: STATES,
    };

    /// Amber (dark) (`themes.ts`), in Graphite's three levels (#1039).
    pub const AMBER: ChromeTheme = ChromeTheme {
        bg: Rgba::hex(0x14120f),
        bg_elev: Rgba::hex(0x25211d),
        bg_active: Rgba::hex(0x2f2a24),
        ground: Rgba::hex(0x181512),
        border: Rgba::hexa(0xffffff, 23.0 / 255.0),
        border_active: Rgba::hex(0x5e5447),
        text: Rgba::hex(0xece6dd),
        text_dim: Rgba::hex(0xa99e8e),
        text_faint: Rgba::hex(0x918778),
        hover: Rgba::hexa(0xffffff, 0.05),
        scroll: Rgba::hex(0x3d362e),
        scroll_hover: Rgba::hex(0x524940),
        accent: Rgba::hex(0xd9a05f),
        accent_contrast: Rgba::hex(0x201409),
        danger: Rgba::hex(0xc96e6e),
        warning: Rgba::hex(0xd9b06c),
        added: ADDED,
        states: STATES,
    };

    /// Nord (dark) (`themes.ts`), in Graphite's three levels (#1039).
    pub const NORD: ChromeTheme = ChromeTheme {
        bg: Rgba::hex(0x20242d),
        bg_elev: Rgba::hex(0x353c4a),
        bg_active: Rgba::hex(0x434c5e),
        ground: Rgba::hex(0x252a34),
        border: Rgba::hexa(0xffffff, 23.0 / 255.0),
        border_active: Rgba::hex(0x616e88),
        text: Rgba::hex(0xeceff4),
        text_dim: Rgba::hex(0xacb6c8),
        text_faint: Rgba::hex(0x9aa6bb),
        hover: Rgba::hexa(0xffffff, 0.06),
        scroll: Rgba::hex(0x434c5e),
        scroll_hover: Rgba::hex(0x4c566a),
        accent: Rgba::hex(0x88c0d0),
        accent_contrast: Rgba::hex(0x0e161c),
        danger: Rgba::hex(0xbf616a),
        warning: Rgba::hex(0xebcb8b),
        added: ADDED,
        states: STATES,
    };

    /// Dracula (dark) (`themes.ts`), in Graphite's three levels (#1039).
    pub const DRACULA: ChromeTheme = ChromeTheme {
        bg: Rgba::hex(0x1c1d26),
        bg_elev: Rgba::hex(0x313445),
        bg_active: Rgba::hex(0x44475a),
        ground: Rgba::hex(0x21222d),
        border: Rgba::hexa(0xffffff, 23.0 / 255.0),
        border_active: Rgba::hex(0x6272a4),
        text: Rgba::hex(0xf8f8f2),
        text_dim: Rgba::hex(0xa8aec5),
        text_faint: Rgba::hex(0x939cbb),
        hover: Rgba::hexa(0xffffff, 0.06),
        scroll: Rgba::hex(0x44475a),
        scroll_hover: Rgba::hex(0x565b74),
        accent: Rgba::hex(0xbd93f9),
        accent_contrast: Rgba::hex(0x1a1425),
        danger: Rgba::hex(0xff5555),
        warning: Rgba::hex(0xf1fa8c),
        added: ADDED,
        states: STATES,
    };

    /// Gruvbox (dark) (`themes.ts`), in Graphite's three levels (#1039).
    pub const GRUVBOX: ChromeTheme = ChromeTheme {
        bg: Rgba::hex(0x1c1c1c),
        bg_elev: Rgba::hex(0x32302f),
        bg_active: Rgba::hex(0x3c3836),
        ground: Rgba::hex(0x212120),
        border: Rgba::hexa(0xffffff, 23.0 / 255.0),
        border_active: Rgba::hex(0x665c54),
        text: Rgba::hex(0xebdbb2),
        text_dim: Rgba::hex(0xb5a68d),
        text_faint: Rgba::hex(0xa49681),
        hover: Rgba::hexa(0xffffff, 0.05),
        scroll: Rgba::hex(0x453f3b),
        scroll_hover: Rgba::hex(0x504945),
        accent: Rgba::hex(0xd79921),
        accent_contrast: Rgba::hex(0x1d2021),
        danger: Rgba::hex(0xfb4934),
        warning: Rgba::hex(0xfabd2f),
        added: ADDED,
        states: STATES,
    };

    /// Tokyo Night (dark) (`themes.ts`), in Graphite's three levels (#1039).
    pub const TOKYO: ChromeTheme = ChromeTheme {
        bg: Rgba::hex(0x12131b),
        bg_elev: Rgba::hex(0x20222f),
        bg_active: Rgba::hex(0x292e42),
        ground: Rgba::hex(0x151620),
        border: Rgba::hexa(0xffffff, 23.0 / 255.0),
        border_active: Rgba::hex(0x414868),
        text: Rgba::hex(0xc0caf5),
        text_dim: Rgba::hex(0x9aa5ce),
        text_faint: Rgba::hex(0x7d88b1),
        hover: Rgba::hexa(0xffffff, 0.06),
        scroll: Rgba::hex(0x2f334d),
        scroll_hover: Rgba::hex(0x414868),
        accent: Rgba::hex(0x7aa2f7),
        accent_contrast: Rgba::hex(0x0d1220),
        danger: Rgba::hex(0xf7768e),
        warning: Rgba::hex(0xe0af68),
        added: ADDED,
        states: STATES,
    };

    /// Catppuccin Mocha (dark) (`themes.ts`), in Graphite's three levels (#1039).
    pub const CATPPUCCIN: ChromeTheme = ChromeTheme {
        bg: Rgba::hex(0x151520),
        bg_elev: Rgba::hex(0x27273a),
        bg_active: Rgba::hex(0x313244),
        ground: Rgba::hex(0x191926),
        border: Rgba::hexa(0xffffff, 23.0 / 255.0),
        border_active: Rgba::hex(0x585b70),
        text: Rgba::hex(0xcdd6f4),
        text_dim: Rgba::hex(0xa6adc8),
        text_faint: Rgba::hex(0x888ea7),
        hover: Rgba::hexa(0xffffff, 0.06),
        scroll: Rgba::hex(0x313244),
        scroll_hover: Rgba::hex(0x45475a),
        accent: Rgba::hex(0xcba6f7),
        accent_contrast: Rgba::hex(0x1e1526),
        danger: Rgba::hex(0xf38ba8),
        warning: Rgba::hex(0xf9e2af),
        added: ADDED,
        states: STATES,
    };

    /// Solarized (light) (`themes.ts`), in Graphite's three levels (#1039).
    pub const SOLARIZED_LIGHT: ChromeTheme = ChromeTheme {
        bg: Rgba::hex(0xede6d4),
        bg_elev: Rgba::hex(0xfefaed),
        bg_active: Rgba::hex(0xded8c6),
        ground: Rgba::hex(0xf1ebda),
        border: Rgba::hexa(0x000000, 23.0 / 255.0),
        border_active: Rgba::hex(0xb5ad95),
        text: Rgba::hex(0x073642),
        text_dim: Rgba::hex(0x445d65),
        text_faint: Rgba::hex(0x536a70),
        hover: Rgba::hexa(0x000000, 0.05),
        scroll: Rgba::hex(0xd5cdb4),
        scroll_hover: Rgba::hex(0xc0b8a0),
        accent: Rgba::hex(0x2aa198),
        accent_contrast: Rgba::hex(0xf4fbfa),
        danger: Rgba::hex(0xdc322f),
        warning: Rgba::hex(0x8a6708),
        added: ADDED,
        states: STATES,
    };

    /// The colour to draw a state colour of Pulse's in (one of `theme_file::STATE_DEFAULTS`, as
    /// `manifold_pulse` hands them out): this theme's; any other colour as it is.
    pub fn state(&self, colour: u32) -> Rgba {
        crate::theme_file::STATE_DEFAULTS
            .iter()
            .position(|&c| c == colour)
            .map_or(Rgba::hex(colour), |i| self.states[i])
    }

    /// `.confirm-btn:hover`: `color-mix(in srgb, var(--bg-active) 86%, var(--text))`.
    pub fn button_hover(&self) -> Rgba {
        self.bg_active.mix(self.text, 0.86)
    }

    /// `.confirm-btn.primary:hover`: `filter: brightness(1.08)`.
    pub fn primary_hover(&self) -> Rgba {
        self.accent.brightness(1.08)
    }

    /// `.confirm-btn.danger:hover`: `filter: brightness(1.08)`.
    pub fn danger_hover(&self) -> Rgba {
        self.danger.brightness(1.08)
    }

    /// `.settings-btn:hover`: `filter: brightness(1.1)`.
    pub fn compact_primary_hover(&self) -> Rgba {
        self.accent.brightness(1.1)
    }

    /// The focus ring's colour: `color-mix(in srgb, var(--accent) 28%, transparent)`.
    pub fn ring(&self) -> Rgba {
        self.accent.mix(Rgba::hexa(0, 0.0), 0.28)
    }

    /// `--border-soft`, the lines inside a card (a pane header's underline, the sidebar's tree
    /// lines): `color-mix(in srgb, var(--text) 6%, transparent)`.
    pub fn border_soft(&self) -> Rgba {
        self.text.mix(Rgba::hexa(0, 0.0), 0.06)
    }

    /// A switch's track and knob (`manifold_ui::Switch`, #580): on, the accent with its contrast
    /// colour; off, a `text_faint` track with a knob in the raised background.
    pub fn switch_colors(&self, on: bool) -> (Rgba, Rgba) {
        if on { (self.accent, self.accent_contrast) } else { (self.text_faint, self.bg_elev) }
    }

    /// The brand mark's dark end: `color-mix(in srgb, var(--accent), #000 45%)`.
    pub fn brand_dark(&self) -> Rgba {
        self.accent.mix(Rgba::hex(0), 0.55)
    }

    /// The Premium ring's gold (#695), its light end and its deep end. Gold is no theme colour:
    /// one pair for the dark themes and a deeper one for the light ones, so both ends read on
    /// `bg`, `bg_elev` and `ground`.
    pub fn premium_gold(&self) -> (Rgba, Rgba) {
        let bg = Rgb { r: self.bg.r, g: self.bg.g, b: self.bg.b };
        if relative_luminance(bg) > 0.2 {
            (Rgba::hex(0xa56c00), Rgba::hex(0x7a4f00))
        } else {
            (Rgba::hex(0xf4cf6b), Rgba::hex(0xc98a1b))
        }
    }

    /// The fill of a button that carries a sign-in provider's logo (#694): the window's own
    /// background. On it every colour of Google's and Microsoft's logos keeps 3:1 in each dark
    /// theme; on `bg_active`, a button's usual fill, Google's red has 2.2:1 in Nord.
    pub fn logo_ground(&self) -> Rgba {
        self.bg
    }
}

impl ThemeId {
    /// This theme's chrome colours.
    pub fn chrome(self) -> &'static ChromeTheme {
        match self {
            ThemeId::Graphite => &ChromeTheme::GRAPHITE,
            ThemeId::Light => &ChromeTheme::LIGHT,
            ThemeId::Ocean => &ChromeTheme::OCEAN,
            ThemeId::Amber => &ChromeTheme::AMBER,
            ThemeId::Nord => &ChromeTheme::NORD,
            ThemeId::Dracula => &ChromeTheme::DRACULA,
            ThemeId::Gruvbox => &ChromeTheme::GRUVBOX,
            ThemeId::Tokyo => &ChromeTheme::TOKYO,
            ThemeId::Catppuccin => &ChromeTheme::CATPPUCCIN,
            ThemeId::SolarizedLight => &ChromeTheme::SOLARIZED_LIGHT,
        }
    }
}

/// Electron's fixed tokens (`00-tokens.css`), in CSS pixels.
pub mod tokens {
    pub const UI_FONT_XS: f32 = 12.0;
    pub const UI_FONT_SM: f32 = 13.0;
    pub const UI_FONT_MD: f32 = 14.0;
    pub const UI_FONT_LG: f32 = 16.0;
    pub const RADIUS_LG: f32 = 14.0;
    pub const RADIUS_MD: f32 = 10.0;
    pub const RADIUS_SM: f32 = 8.0;
    pub const CTL_H: f32 = 34.0;
    pub const CTL_RADIUS: f32 = 8.0;
    pub const CTL_FONT: f32 = 14.0;
    pub const CTL_H_SM: f32 = 30.0;
    pub const CTL_RADIUS_SM: f32 = 6.0;
    pub const CTL_FONT_SM: f32 = 13.0;
    pub const MENU_PAD: f32 = 4.0;
    pub const MENU_ITEM_PAD_Y: f32 = 6.0;
    pub const MENU_ITEM_PAD_X: f32 = 10.0;
    pub const MENU_ITEM_RADIUS: f32 = 4.0;
    pub const MENU_EDGE: f32 = 8.0;
    /// The ✓ column before a menu row's label, when any row of the menu can carry one.
    pub const MENU_GUTTER: f32 = 18.0;
    /// Space between a menu row's label and its right column (shortcut, value, state).
    pub const MENU_RIGHT_GAP: f32 = 16.0;
    pub const RING_WIDTH: f32 = 3.0;
    /// Chromium's `line-height: normal` for Segoe UI.
    pub const LINE_HEIGHT: f32 = 1.33;
    pub const FADE_MS: u64 = 150;
    pub const DIALOG_IN_MS: u64 = 160;

    /// A drop shadow straight down: `0 <y>px <blur>px rgba(0,0,0,<alpha>)`.
    #[derive(Clone, Copy, PartialEq, Debug)]
    pub struct Shadow {
        pub y: f32,
        pub blur: f32,
        pub alpha: f32,
    }

    pub const SHADOW_MODAL: Shadow = Shadow { y: 24.0, blur: 64.0, alpha: 0.6 };
    pub const SHADOW_POPOVER: Shadow = Shadow { y: 10.0, blur: 30.0, alpha: 0.5 };
    /// Under a key cap (`kbd`): `0 1px 0 rgba(0,0,0,.4)`.
    pub const SHADOW_KEY: Shadow = Shadow { y: 1.0, blur: 0.0, alpha: 0.4 };
}

#[cfg(test)]
mod tests {
    use super::{ChromeTheme, Rgba};

    const G: ChromeTheme = ChromeTheme::GRAPHITE;

    #[test]
    fn derived_colours_match_electron() {
        // From #754's `bg_active`; the rest as in Electron.
        assert_eq!(G.button_hover(), Rgba::hex(0x3f4248));
        assert_eq!(G.primary_hover(), Rgba::hex(0x67b0b0));
        assert_eq!(G.danger_hover(), Rgba::hex(0xd97777));
        assert_eq!(G.compact_primary_hover(), Rgba::hex(0x69b3b3));
        assert_eq!(G.ring(), Rgba::hexa(0x5fa3a3, 0.28));
        assert_eq!(G.border_soft(), Rgba::hexa(0xe6e6e6, 0.06));
        assert_eq!(G.brand_dark(), Rgba::hex(0x345a5a));
    }

    #[test]
    fn a_switch_reads_in_every_theme() {
        use crate::contrast::{contrast_ratio, relative_luminance};
        use crate::palette::{Rgb, ThemeId};
        let lum = |c: Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
        let ratio = |a: Rgba, b: Rgba| contrast_ratio(lum(a), lum(b));
        for id in ThemeId::ALL {
            let t = id.chrome();
            for on in [true, false] {
                let (track, knob) = t.switch_colors(on);
                assert!(ratio(knob, track) >= 3.0, "{} knob, on {on}", id.id());
            }
            // Off has no accent to stand out with: its track must read on the card.
            let (off, _) = t.switch_colors(false);
            for bg in [t.bg, t.bg_elev] {
                assert!(ratio(off, bg) >= 3.0, "{} off track", id.id());
            }
        }
    }

    /// #695: the Premium ring is clearly visible wherever an avatar sits, light theme or dark.
    #[test]
    fn the_premium_gold_reads_in_every_theme() {
        use crate::contrast::{contrast_ratio, relative_luminance};
        use crate::palette::{Rgb, ThemeId};
        let lum = |c: Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
        for id in ThemeId::ALL {
            let t = id.chrome();
            let (light, deep) = t.premium_gold();
            for (gold, end) in [(light, "light"), (deep, "deep")] {
                for bg in [t.bg, t.bg_elev, t.ground] {
                    let ratio = contrast_ratio(lum(gold), lum(bg));
                    assert!(ratio >= 3.0, "{}: the {end} end at {ratio:.2}", id.id());
                }
            }
        }
    }

    #[test]
    fn mix_and_brightness_round_like_chromium() {
        assert_eq!(Rgba::hex(0x2c2c2c).mix(Rgba::hex(0xe6e6e6), 0.86), Rgba::hex(0x464646));
        assert_eq!(Rgba::hex(0xffffff).brightness(1.5), Rgba::hex(0xffffff));
        // 95 * 1.1 = 104.5 rounds up to 105.
        assert_eq!(Rgba::hex(0x5f5f5f).brightness(1.1), Rgba::hex(0x696969));
        // Mixing with transparent keeps the colour and scales the alpha (premultiplied).
        assert_eq!(Rgba::hex(0x5fa3a3).mix(Rgba::hexa(0, 0.0), 0.28), Rgba::hexa(0x5fa3a3, 0.28));
    }

    /// #1039: every built-in theme in Graphite's three levels: the chrome darkest, the ground
    /// between it and the panes, the panes lightest; light and dark themes alike.
    #[test]
    fn every_theme_has_the_three_levels() {
        use crate::contrast::relative_luminance;
        use crate::palette::{Rgb, ThemeId};
        let lum = |c: Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
        for id in ThemeId::ALL {
            let t = id.chrome();
            let (chrome, ground, panes) = (lum(t.bg), lum(t.ground), lum(t.bg_elev));
            assert!(chrome < ground, "{id:?}: the ground is not above the chrome");
            assert!(ground < panes, "{id:?}: the panes are not above the ground");
        }
    }

    /// #1039: the cards' border is a hairline in the theme's own direction: white at 9 % on a
    /// dark theme, black at 9 % on a light one.
    #[test]
    fn every_theme_has_a_hairline_border() {
        use crate::palette::ThemeId;
        for id in ThemeId::ALL {
            let hair = if id.is_light() { 0x000000 } else { 0xffffff };
            assert_eq!(id.chrome().border, Rgba::hexa(hair, 23.0 / 255.0), "{id:?}");
        }
    }

    /// Electron's where #754 left them; the three levels the user picked where it moved them.
    #[test]
    fn graphite_values_are_electrons_but_the_three_levels() {
        assert_eq!((G.bg, G.ground), (Rgba::hex(0x101114), Rgba::hex(0x131518)));
        assert_eq!(G.border, Rgba::hexa(0xffffff, 23.0 / 255.0), "a hairline, white at 9 %");
        assert_eq!(G.hover, Rgba::hexa(0xffffff, 0.06));
        assert_eq!(G.accent_contrast, Rgba::hex(0x0f1717));
        assert_eq!(G.border_active, Rgba::hex(0x5a5a5a));
    }
}
