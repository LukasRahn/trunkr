//! The colours and sizes of the app's controls: each theme's colours, the fixed tokens, and the
//! colours mixed from them.
//!
//! `text_faint` stands as far from `text_dim` as 4.5:1 on `bg` and `bg_elev` allows (#529). Where
//! that left no visible step below dim text (Nord, Gruvbox) or dim text itself was under 4.5:1
//! (Solarized Light), `text_dim` is nearer to `text` too. `danger`, `warning` and `added` are words
//! as well as fills: they keep 4.5:1 wherever a menu, a dialog or a panel writes them, under the
//! pointer too.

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

/// The added diff lines' green (`ChromeTheme::added`) in the built-in dark themes whose cards are
/// near black, in the three with lighter ones, and in the light ones.
const ADDED: Rgba = Rgba::hex(0x6fb36f);
const ADDED_BRIGHT: Rgba = Rgba::hex(0x86cb86);
const ADDED_DEEP: Rgba = Rgba::hex(0x266329);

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

/// The theme's chrome colours.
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
    /// A row, a tab or a button of the window under the pointer: a colour of the theme's own, no
    /// veil ([`ChromeTheme::hover_of`]). On any other ground: [`ChromeTheme::hover_on`].
    pub hover: Rgba,
    pub scroll: Rgba,
    pub scroll_hover: Rgba,
    pub accent: Rgba,
    pub accent_contrast: Rgba,
    pub danger: Rgba,
    pub warning: Rgba,
    /// A diff's added lines and their count (#815), which a theme file can change.
    pub added: Rgba,
    /// The agents' state colours (#815), in `theme_file::STATE_KEYS`' order: Pulse's in every
    /// built-in theme; see [`ChromeTheme::state`].
    pub states: [Rgba; 6],
}

impl ChromeTheme {
    /// Graphite, the default, in three levels (#754): the chrome darkest, the ground behind the
    /// panes, the panes lightest, a hairline border.
    pub const GRAPHITE: ChromeTheme = ChromeTheme {
        bg: Rgba::hex(0x101114),
        bg_elev: Rgba::hex(0x1d2026),
        bg_active: Rgba::hex(0x2a2d35),
        ground: Rgba::hex(0x131518),
        // `#ffffff17`, as a theme file writes it: white at 9 %.
        border: Rgba::hexa(0xffffff, 23.0 / 255.0),
        border_active: Rgba::hex(0x5a5a5a),
        text: Rgba::hex(0xe6e6e6),
        text_dim: Rgba::hex(0x9a9a9a),
        text_faint: Rgba::hex(0x8a8a8a),
        hover: Rgba::hex(0x1b1d22),
        scroll: Rgba::hex(0x3a3a3a),
        scroll_hover: Rgba::hex(0x4d4d4d),
        accent: Rgba::hex(0xff5a36),
        accent_contrast: Rgba::hex(0x1c1210),
        danger: Rgba::hex(0xe96882),
        warning: Rgba::hex(0xd9b06c),
        added: ADDED,
        states: STATES,
    };

    /// Light, in Graphite's three levels (#1039). Its accent is Graphite's orange, darker: as it is
    /// there it has 2.4:1 on `bg`.
    pub const LIGHT: ChromeTheme = ChromeTheme {
        bg: Rgba::hex(0xe4e4e3),
        bg_elev: Rgba::hex(0xffffff),
        bg_active: Rgba::hex(0xcdcdcb),
        ground: Rgba::hex(0xeaeae9),
        border: Rgba::hexa(0x000000, 23.0 / 255.0),
        border_active: Rgba::hex(0xb3b3b0),
        text: Rgba::hex(0x1f1f1f),
        text_dim: Rgba::hex(0x575757),
        text_faint: Rgba::hex(0x646464),
        hover: Rgba::hex(0xdadad9),
        scroll: Rgba::hex(0xc9c9c7),
        scroll_hover: Rgba::hex(0xb0b0ae),
        accent: Rgba::hex(0xe64e10),
        accent_contrast: Rgba::hex(0x1c1210),
        danger: Rgba::hex(0xa8324f),
        warning: Rgba::hex(0x7e5900),
        added: ADDED_DEEP,
        states: STATES,
    };

    /// Ocean (dark), in Graphite's three levels (#1039).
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
        hover: Rgba::hex(0x171c24),
        scroll: Rgba::hex(0x2f3a4c),
        scroll_hover: Rgba::hex(0x43526a),
        accent: Rgba::hex(0x5aa0d8),
        accent_contrast: Rgba::hex(0x0d1420),
        danger: Rgba::hex(0xd57979),
        warning: Rgba::hex(0xd9a55f),
        added: ADDED,
        states: STATES,
    };

    /// Amber (dark), in Graphite's three levels (#1039).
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
        hover: Rgba::hex(0x1f1c18),
        scroll: Rgba::hex(0x3d362e),
        scroll_hover: Rgba::hex(0x524940),
        accent: Rgba::hex(0xd9a05f),
        accent_contrast: Rgba::hex(0x201409),
        danger: Rgba::hex(0xd77a7a),
        warning: Rgba::hex(0xd9b06c),
        added: ADDED,
        states: STATES,
    };

    /// Nord (dark), in Graphite's three levels (#1039).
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
        hover: Rgba::hex(0x2f3542),
        scroll: Rgba::hex(0x434c5e),
        scroll_hover: Rgba::hex(0x4c566a),
        accent: Rgba::hex(0x88c0d0),
        accent_contrast: Rgba::hex(0x0e161c),
        danger: Rgba::hex(0xfc989f),
        warning: Rgba::hex(0xebcb8b),
        added: ADDED_BRIGHT,
        states: STATES,
    };

    /// Dracula (dark), in Graphite's three levels (#1039).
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
        hover: Rgba::hex(0x2d2f3c),
        scroll: Rgba::hex(0x44475a),
        scroll_hover: Rgba::hex(0x565b74),
        accent: Rgba::hex(0xbd93f9),
        accent_contrast: Rgba::hex(0x1a1425),
        danger: Rgba::hex(0xff8a84),
        warning: Rgba::hex(0xf1fa8c),
        added: ADDED_BRIGHT,
        states: STATES,
    };

    /// Gruvbox (dark), in Graphite's three levels (#1039).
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
        hover: Rgba::hex(0x292827),
        scroll: Rgba::hex(0x453f3b),
        scroll_hover: Rgba::hex(0x504945),
        accent: Rgba::hex(0xd79921),
        accent_contrast: Rgba::hex(0x1d2021),
        danger: Rgba::hex(0xff7d69),
        warning: Rgba::hex(0xfabd2f),
        added: ADDED_BRIGHT,
        states: STATES,
    };

    /// Tokyo Night (dark), in Graphite's three levels (#1039).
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
        hover: Rgba::hex(0x1c1e2b),
        scroll: Rgba::hex(0x2f334d),
        scroll_hover: Rgba::hex(0x414868),
        accent: Rgba::hex(0x7aa2f7),
        accent_contrast: Rgba::hex(0x0d1220),
        danger: Rgba::hex(0xf7768e),
        warning: Rgba::hex(0xe0af68),
        added: ADDED,
        states: STATES,
    };

    /// Catppuccin Mocha (dark), in Graphite's three levels (#1039).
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
        hover: Rgba::hex(0x21212f),
        scroll: Rgba::hex(0x313244),
        scroll_hover: Rgba::hex(0x45475a),
        accent: Rgba::hex(0xcba6f7),
        accent_contrast: Rgba::hex(0x1e1526),
        danger: Rgba::hex(0xf38ba8),
        warning: Rgba::hex(0xf9e2af),
        added: ADDED,
        states: STATES,
    };

    /// Solarized (light), in Graphite's three levels (#1039). Its accent is Solarized's cyan, darker:
    /// as picked it has 2.5:1 on `bg`, and its text 3:1 on it.
    pub const SOLARIZED_LIGHT: ChromeTheme = ChromeTheme {
        bg: Rgba::hex(0xede6d4),
        bg_elev: Rgba::hex(0xfefaed),
        bg_active: Rgba::hex(0xd5cdb7),
        ground: Rgba::hex(0xf1ebda),
        border: Rgba::hexa(0x000000, 23.0 / 255.0),
        border_active: Rgba::hex(0xb5ad95),
        text: Rgba::hex(0x073642),
        text_dim: Rgba::hex(0x415a62),
        text_faint: Rgba::hex(0x536a70),
        hover: Rgba::hex(0xe3dcc8),
        scroll: Rgba::hex(0xd5cdb4),
        scroll_hover: Rgba::hex(0xc0b8a0),
        accent: Rgba::hex(0x1d7a73),
        accent_contrast: Rgba::hex(0xf4fbfa),
        danger: Rgba::hex(0xc30c17),
        warning: Rgba::hex(0x7c5c01),
        added: ADDED_DEEP,
        states: STATES,
    };

    /// The colour to draw a state colour of Pulse's in (one of `theme_file::STATE_DEFAULTS`, as
    /// `trunkr_pulse` hands them out): this theme's; any other colour as it is.
    pub fn state(&self, colour: u32) -> Rgba {
        crate::theme_file::STATE_DEFAULTS
            .iter()
            .position(|&c| c == colour)
            .map_or(Rgba::hex(colour), |i| self.states[i])
    }

    /// The hover colour of a theme that names none: on the way from the window's ground to a chosen
    /// row, so a row under the pointer is seen as one and is never taken for the chosen one.
    pub fn hover_of(bg: Rgba, bg_active: Rgba) -> Rgba {
        bg_active.mix(bg, 0.42)
    }

    /// What lies under the pointer where the ground is not known, laid over it: a little of the
    /// text, or the theme's own hover colour.
    pub fn hover_step(&self) -> Rgba {
        if self.hover == ChromeTheme::hover_of(self.bg, self.bg_active) {
            self.text.with_alpha(0.06)
        } else {
            self.hover
        }
    }

    /// The colour of a row or a button under the pointer on the opaque ground `on`: `hover` on the
    /// window's own, one step further on a chosen row or a raised card, so each of them answers.
    pub fn hover_on(&self, on: Rgba) -> Rgba {
        if on == self.bg || on == self.ground {
            return self.hover.over(on);
        }
        // A solid colour of a theme's own would be the same on a chosen row, or darker than it.
        let step = self.hover_step();
        let step =
            if on == self.bg_elev || step.a < 1.0 { step } else { self.text.with_alpha(0.06) };
        step.over(on)
    }

    /// The fill of a button that is not the primary one, and of the picked choice of a segmented
    /// control: a little of the text over whatever is under it, so it is one step above a page, a
    /// raised card and a chosen row alike.
    pub fn button(&self) -> Rgba {
        self.text.with_alpha(0.11)
    }

    /// [`ChromeTheme::button`] under the pointer.
    pub fn button_hover(&self) -> Rgba {
        self.text.with_alpha(0.19)
    }

    /// The primary button under the pointer: away from its label, which only gets clearer.
    pub fn primary_hover(&self) -> Rgba {
        let light = |c: Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
        let apart = |c: Rgba| (light(c) - light(self.accent_contrast)).abs();
        let away = if apart(self.text) > apart(self.bg_elev) { self.text } else { self.bg_elev };
        self.accent.mix(away, 0.9)
    }

    /// Under the word on a delete button while the pointer is on it: a trace of its red, as the word
    /// must still read on it. At rest it has only a line of that round it, in every theme, so it is
    /// never taken for the main button, which is filled.
    pub fn danger_hover(&self) -> Rgba {
        self.danger.with_alpha(0.06)
    }

    /// The line round a delete button.
    pub fn danger_line(&self) -> Rgba {
        self.danger.with_alpha(0.6)
    }

    /// The focus ring, and the frame of what something is dragged over: the text at 57 %, just
    /// enough for 3:1 on every theme's darkest row.
    pub fn ring(&self) -> Rgba {
        self.text.mix(Rgba::hexa(0, 0.0), 0.57)
    }

    /// Behind selected text in a field: the text at 22 %, so the words on it stay readable.
    pub fn selection(&self) -> Rgba {
        self.text.mix(Rgba::hexa(0, 0.0), 0.22)
    }

    /// The ground and the letter of an entry's tile: one of a few quiet colours, always the same
    /// for the same name, so a list of them is told apart at a glance.
    pub fn tile(&self, name: &str) -> (Rgba, Rgba) {
        const HUES: [u32; 8] =
            [0x5b8def, 0x3fa7a0, 0x6aa84f, 0xb58b2e, 0xd0743c, 0xc8607e, 0x9a6fd0, 0x5f87a8];
        let hue = Rgba::hex(HUES[pick(name, HUES.len())]);
        let ground = hue.mix(self.bg_elev, 0.2);
        (ground, hue.readable_on(ground))
    }

    /// A text link: its words in the text's colour, and the line under them at 40 %, which is
    /// whole under the pointer.
    pub fn link(&self) -> (Rgba, Rgba) {
        (self.text, self.text.mix(Rgba::hexa(0, 0.0), 0.4))
    }

    /// The active pane's frame.
    pub fn active_frame(&self) -> Rgba {
        self.border_active.over(self.ground).visible_on(self.ground)
    }

    /// The line round a field or a select.
    pub fn field_line(&self) -> Rgba {
        self.text.mix(Rgba::hexa(0, 0.0), 0.16)
    }

    /// The line round the field or select that has the keyboard.
    pub fn field_focus(&self) -> Rgba {
        self.border_active.over(self.bg_elev).visible_on(self.bg_elev)
    }

    /// The surface of a project in the sidebar: seen as one on the sidebar's ground, and quieter than
    /// a chosen row on it.
    pub fn box_ground(&self) -> Rgba {
        self.bg_elev.mix(self.bg, 0.5)
    }

    /// [`ChromeTheme::box_ground`] where the sidebar has a fill of its own: raised over it, with its
    /// colours still shining through.
    pub fn box_on_fill(&self) -> Rgba {
        self.bg_elev.with_alpha(if self.is_light() { 0.55 } else { 0.45 })
    }

    /// What a bar fills, a line that only divides, what is off: always a grey of the theme, never
    /// its accent, and quieter than all that is drawn on it.
    pub fn track(&self) -> Rgba {
        self.text.with_alpha(0.3)
    }

    /// [`ChromeTheme::track`] where it is wider than a line: what a ring fills.
    pub fn track_soft(&self) -> Rgba {
        self.text.with_alpha(0.2)
    }

    /// The line round it; that round the one the user is in is a little clearer.
    pub fn box_line(&self, here: bool) -> Rgba {
        self.text.with_alpha(if here { 0.16 } else { 0.06 })
    }

    /// This on a surface `ground` of its own: the hover colour is a step from that then.
    pub fn on(&self, ground: Rgba) -> ChromeTheme {
        ChromeTheme { bg: ground, hover: self.hover_step().over(ground), ..*self }
    }

    /// The faint lines inside a card (the sidebar's tree lines): the text at 6 %.
    pub fn border_soft(&self) -> Rgba {
        self.text.mix(Rgba::hexa(0, 0.0), 0.06)
    }

    /// A switch's track, knob and edge (`trunkr_ui::Switch`, #580): filled while it is on, in the
    /// theme's accent, and hollow while it is off: a pale track with its edge and its knob in
    /// `text_faint`. Where the accent is a built-in theme's, which keep it for what matters now, or
    /// its knob would not stand off from it, on is the text with a knob in the ground's colour, as a
    /// checked box and its tick; off is a `text_faint` track there on a dark ground.
    pub fn switch_colors(&self, on: bool) -> (Rgba, Rgba, Rgba) {
        let accent = self.fills_with_accent();
        if on && accent {
            (self.accent, self.accent_contrast, self.accent)
        } else if on {
            (self.text, self.bg, self.text)
        } else if accent || self.is_light() {
            let track = self.text.with_alpha(0.06).over(self.bg_elev);
            (track, self.text_faint, self.text_faint)
        } else {
            (self.text_faint, self.bg_elev, self.text_faint)
        }
    }

    /// Whether what is on can be filled with the accent: the theme has one of its own, seen on every
    /// ground a switch stands on, and what lies on it is seen too.
    fn fills_with_accent(&self) -> bool {
        let seen = |on: Rgba| self.accent.visible_on(on) == self.accent;
        let own = || ThemeId::ALL.iter().all(|id| id.chrome().accent != self.accent);
        let knob = self.accent_contrast.visible_on(self.accent) == self.accent_contrast;
        knob && seen(self.bg) && seen(self.bg_elev) && own()
    }

    pub fn is_light(&self) -> bool {
        relative_luminance(Rgb { r: self.bg.r, g: self.bg.g, b: self.bg.b }) > 0.2
    }

    /// How much of a shadow's strength (`tokens::Shadow`) this theme takes. On a light ground the
    /// one a dark ground needs is a dark cloud round every menu.
    pub fn shade(&self) -> f32 {
        if self.is_light() { 0.4 } else { 1.0 }
    }

    /// The Premium ring's gold (#695), its light end and its deep end. Gold is no theme colour:
    /// one pair for the dark themes and a deeper one for the light ones, so both ends read on
    /// `bg`, `bg_elev` and `ground`.
    pub fn premium_gold(&self) -> (Rgba, Rgba) {
        if self.is_light() {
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

/// Which of `n` colours the name `name` has: always the same one. Names that begin or end alike are
/// not to have the same.
pub(crate) fn pick(name: &str, n: usize) -> usize {
    let sum = name
        .bytes()
        .fold(0x811c_9dc5_u32, |sum, byte| (sum ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    let sum = (sum ^ sum >> 16).wrapping_mul(0x85eb_ca6b);
    let sum = (sum ^ sum >> 13).wrapping_mul(0xc2b2_ae35);
    (sum ^ sum >> 16) as usize % n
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

/// The fixed tokens, in px.
pub mod tokens {
    pub const UI_FONT_XS: f32 = 12.0;
    pub const UI_FONT_SM: f32 = 13.0;
    pub const UI_FONT_MD: f32 = 14.0;
    pub const UI_FONT_LG: f32 = 16.0;
    /// Between an icon and its text in a tight place.
    pub const SPACE_XS: f32 = 4.0;
    /// Between things in a row, and at a row's sides.
    pub const SPACE_SM: f32 = 8.0;
    /// Inside cards, and between the rows of a form.
    pub const SPACE_MD: f32 = 12.0;
    /// Between groups.
    pub const SPACE_LG: f32 = 16.0;
    /// Around a page and inside a dialog.
    pub const SPACE_XL: f32 = 24.0;
    /// Dialogs.
    pub const RADIUS_LG: f32 = 14.0;
    /// Pane cards, and cards on a page.
    pub const RADIUS_MD: f32 = 10.0;
    /// Menus and messages.
    pub const RADIUS_SM: f32 = 8.0;
    /// Rows, icon buttons and tooltips.
    pub const RADIUS_XS: f32 = 6.0;
    /// A row of a list, and one with a second line.
    pub const ROW_H: f32 = 28.0;
    pub const ROW_H_TWO: f32 = 44.0;
    /// A row of the sidebar and of the right panel's lists, and what heads such rows: a project, the
    /// list's own title.
    pub const SIDE_ROW_H: f32 = 32.0;
    pub const SIDE_HEAD_H: f32 = 36.0;
    /// An icon in a row or a button.
    pub const ICON: f32 = 16.0;
    pub const CTL_H: f32 = 34.0;
    pub const CTL_RADIUS: f32 = 8.0;
    pub const CTL_FONT: f32 = 14.0;
    pub const CTL_H_SM: f32 = 30.0;
    pub const CTL_RADIUS_SM: f32 = 6.0;
    pub const CTL_FONT_SM: f32 = 13.0;
    pub const MENU_PAD: f32 = 6.0;
    /// A menu's row of one line.
    pub const MENU_ROW_H: f32 = 30.0;
    pub const MENU_ITEM_PAD_Y: f32 = 6.0;
    pub const MENU_ITEM_PAD_X: f32 = 10.0;
    pub const MENU_ITEM_RADIUS: f32 = 6.0;
    pub const MENU_EDGE: f32 = 8.0;
    /// Space between a menu row's label and its right column (shortcut, value, state).
    pub const MENU_RIGHT_GAP: f32 = 16.0;
    pub const RING_WIDTH: f32 = 2.0;
    /// Between a control and its focus ring.
    pub const RING_GAP: f32 = 1.0;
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
    /// A tooltip is a line or two: a menu's shadow under it is a smear.
    pub const SHADOW_TIP: Shadow = Shadow { y: 4.0, blur: 12.0, alpha: 0.28 };
}

#[cfg(test)]
mod tests {
    use super::{ChromeTheme, Rgba};

    const G: ChromeTheme = ChromeTheme::GRAPHITE;

    #[test]
    fn derived_colours_are_mixed_as_named() {
        assert_eq!(G.button().over(G.bg_elev), Rgba::hex(0x33363b));
        assert_eq!(G.primary_hover(), Rgba::hex(0xfd6848));
        assert_eq!(G.danger_hover(), G.danger.with_alpha(0.06));
        assert_eq!(G.ring(), Rgba::hexa(0xe6e6e6, 0.57));
        assert_eq!(G.selection(), Rgba::hexa(0xe6e6e6, 0.22));
        assert_eq!(G.link(), (G.text, Rgba::hexa(0xe6e6e6, 0.4)));
        assert_eq!(G.field_line(), Rgba::hexa(0xe6e6e6, 0.16));
        assert_eq!(G.border_soft(), Rgba::hexa(0xe6e6e6, 0.06));
    }

    /// The contrast of two colours, `a` laid over `b` first.
    fn ratio(a: Rgba, b: Rgba) -> f64 {
        use crate::contrast::{contrast_ratio, relative_luminance};
        let lum = |c: Rgba| relative_luminance(crate::palette::Rgb { r: c.r, g: c.g, b: c.b });
        contrast_ratio(lum(a.over(b)), lum(b))
    }

    /// The accent is for what matters now: its button must read and stand out, and what carries no
    /// accent (the ring, the frames, a field's line in use) must still show, in every theme.
    #[test]
    fn the_accent_and_the_quiet_frames_read_in_every_theme() {
        for id in crate::palette::ThemeId::ALL {
            let t = id.chrome();
            let name = id.id();
            for accent in [t.accent, t.primary_hover()] {
                let text = ratio(t.accent_contrast, accent);
                assert!(text >= 4.5, "{name}: a primary button's text at {text:.2}");
            }
            let bar = ratio(t.accent, t.bg);
            assert!(bar >= 3.0, "{name}: the accent on bg at {bar:.2}");
            for (on, bg) in [
                ("bg", t.bg),
                ("ground", t.ground),
                ("bg_elev", t.bg_elev),
                ("bg_active", t.bg_active),
            ] {
                let ring = ratio(t.ring(), bg);
                assert!(ring >= 3.0, "{name}: the ring on {on} at {ring:.2}");
            }
            let frame = ratio(t.active_frame(), t.ground);
            assert!(frame >= 3.0, "{name}: the active pane's frame at {frame:.2}");
            let field = ratio(t.field_focus(), t.bg_elev);
            assert!(field >= 3.0, "{name}: a field in use at {field:.2}");
            let selected = ratio(t.text, t.selection().over(t.bg_elev));
            assert!(selected >= 4.5, "{name}: selected text at {selected:.2}");
            for fill in [t.button(), t.button_hover()] {
                for under in [t.bg, t.bg_elev] {
                    let label = ratio(t.text, fill.over(under));
                    assert!(label >= 4.5, "{name}: a button's text at {label:.2}");
                }
            }
        }
    }

    /// What says that something is gone for good, went wrong or was added reads wherever it is
    /// written: in a menu, a dialog and a panel, the row under the pointer included.
    #[test]
    fn delete_warning_and_added_words_read_in_every_theme() {
        for id in crate::palette::ThemeId::ALL {
            let (t, name) = (id.chrome(), id.id());
            for on in [t.bg, t.ground, t.bg_elev, t.hover, t.hover_on(t.bg_elev)] {
                let words = [("danger", t.danger), ("warning", t.warning), ("added", t.added)];
                for (what, colour) in words {
                    let read = ratio(colour, on);
                    assert!(read >= 4.5, "{name}: {what} on {on:?} at {read:.2}");
                }
            }
            for on in [t.bg, t.ground, t.bg_elev] {
                let label = ratio(t.danger, t.danger_hover().over(on));
                assert!(label >= 4.5, "{name}: a delete button's text at {label:.2}");
                let line = ratio(t.danger_line(), on);
                assert!(line >= 2.0, "{name}: the line round a delete button at {line:.2}");
            }
        }
    }

    #[test]
    fn a_tile_has_its_names_colour_and_reads_in_every_theme() {
        let names = ["GitHub", "Playwright", "Postgres", "Sentry", "Linear", "Notion", "Figma"];
        for id in crate::palette::ThemeId::ALL {
            let t = id.chrome();
            for name in names {
                let (ground, letter) = t.tile(name);
                let read = ratio(letter, ground);
                assert!(read >= 4.5, "{}: {name} at {read:.2}", id.id());
            }
        }
        assert_eq!(G.tile("GitHub"), G.tile("GitHub"));
        let colours = names.map(|name| G.tile(name).0);
        assert!(colours.iter().any(|c| *c != colours[0]), "all of one colour");
    }

    /// A row under the pointer is seen, on every ground it can lie on, and stays short of a chosen
    /// one; its words read as before.
    #[test]
    fn the_hover_is_a_colour_of_its_own_between_the_ground_and_a_chosen_row() {
        use crate::contrast::relative_luminance;
        let light = |c: Rgba| {
            let y = relative_luminance(crate::palette::Rgb { r: c.r, g: c.g, b: c.b });
            if y > 0.008856 { 116.0 * y.cbrt() - 16.0 } else { 903.3 * y }
        };
        for id in crate::palette::ThemeId::ALL {
            let (t, name) = (id.chrome(), id.id());
            assert_eq!(t.hover, ChromeTheme::hover_of(t.bg, t.bg_active), "{name}");
            let step = |from: Rgba, to: Rgba| (light(to) - light(from)).abs();
            assert!(step(t.bg, t.hover) >= 3.0, "{name}: {:.1}", step(t.bg, t.hover));
            assert!(step(t.hover, t.bg_active) >= 3.5, "{name}: as a chosen row");
            for on in [t.bg_elev, t.bg_active] {
                let hover = t.hover_on(on);
                assert!(step(on, hover) >= 2.5, "{name}: {:.1} on {on:?}", step(on, hover));
                assert!(ratio(t.text, hover) >= 4.5, "{name}: the text on {on:?}");
            }
            assert!(ratio(t.text_dim, t.hover) >= 4.5, "{name}: dim text under the pointer");
            assert_eq!(t.hover_on(t.bg), t.hover);
            // A project's box in the sidebar is one step between the two, with a hover of its own.
            let own = t.on(t.box_ground());
            assert!(step(t.bg, own.bg) >= 2.0, "{name}: {:.1}, the box", step(t.bg, own.bg));
            let hover = own.hover_on(own.bg);
            assert!(step(own.bg, hover) >= 2.5, "{name}: {:.1} in it", step(own.bg, hover));
            assert!(step(hover, t.bg_active) >= 2.0, "{name}: {:.1}", step(hover, t.bg_active));
            assert!(ratio(t.text_faint, own.bg) >= 4.0, "{name}: faint text in it");
            assert!(ratio(t.text_dim, hover) >= 4.5, "{name}: dim text in it under the pointer");
        }
        // A theme's own: on every ground as it says, but never hiding that a row is chosen.
        let veil = ChromeTheme { hover: Rgba::hexa(0xffffff, 0.1), ..G };
        assert_eq!(veil.hover_on(G.bg), veil.hover.over(G.bg));
        assert_eq!(veil.hover_on(G.bg_active), veil.hover.over(G.bg_active));
        let solid = ChromeTheme { hover: Rgba::hex(0x30201c), ..G };
        assert_eq!([G.bg, G.ground, G.bg_elev].map(|on| solid.hover_on(on)), [solid.hover; 3]);
        assert_eq!(solid.hover_on(G.bg_active), G.hover_on(G.bg_active));
    }

    /// The ten built-in themes and every one the app ships beside them, by their ids.
    fn all() -> Vec<(String, ChromeTheme)> {
        let ten = crate::palette::ThemeId::ALL.map(|id| (id.id().to_owned(), *id.chrome()));
        let shipped = crate::theme_file::bundled().iter();
        let shipped = shipped.map(|(id, theme)| (id.clone(), theme.palette.chrome));
        ten.into_iter().chain(shipped).collect()
    }

    /// A switch says by itself whether it is on, in every theme: on and off are told apart by more
    /// than the knob's place, by the fill.
    #[test]
    fn a_switch_reads_in_every_theme() {
        for (name, t) in all() {
            for on in [true, false] {
                let (track, knob, edge) = t.switch_colors(on);
                assert!(ratio(knob, track) >= 3.0, "{name} knob, on {on}");
                for bg in [t.bg, t.bg_elev] {
                    assert!(ratio(edge, bg) >= 3.0, "{name} edge, on {on}");
                }
            }
            let [on, off] = [true, false].map(|on| t.switch_colors(on).0);
            assert!(ratio(on, off) >= 2.0, "{name} on and off look the same");
        }
        // Graphite keeps its accent for what matters now; an accent of a theme's own fills it, unless
        // the knob would be lost on it.
        assert_eq!(G.switch_colors(true), (G.text, G.bg, G.text));
        let own = ChromeTheme { accent: Rgba::hex(0x5fd0a0), ..G };
        assert_eq!(own.switch_colors(true), (own.accent, own.accent_contrast, own.accent));
        let lost = ChromeTheme { accent_contrast: Rgba::hex(0x9be8c8), ..own };
        assert_eq!(lost.switch_colors(true), G.switch_colors(true));
    }

    /// What a bar or a ring has not used yet is seen, and never taken for what it has: in no theme is
    /// it an accent, and what fills it stands off from it.
    #[test]
    fn a_track_is_quieter_than_what_fills_it_in_every_theme() {
        for (name, t) in all() {
            for on in [t.bg, t.bg_elev, t.ground] {
                for (what, track) in [("track", t.track()), ("soft track", t.track_soft())] {
                    let seen = ratio(track, on);
                    assert!(seen >= 1.4, "{name}: the {what} at {seen:.2}");
                    for (fill, colour) in [("text", t.text), ("dim", t.text_dim)] {
                        let over = ratio(colour, track.over(on));
                        assert!(over >= 2.0, "{name}: {fill} on the {what} at {over:.2}");
                    }
                }
            }
        }
    }

    /// A light theme's shadows are softer, and no theme is without them.
    #[test]
    fn a_light_theme_has_softer_shadows() {
        for id in crate::palette::ThemeId::ALL {
            let t = id.chrome();
            assert_eq!(t.is_light(), id.is_light(), "{}", id.id());
            assert_eq!(t.shade() < 1.0, t.is_light(), "{}", id.id());
            assert!(t.shade() > 0.0);
        }
    }

    /// #695: the Premium ring is clearly visible wherever an avatar sits, light theme or dark.
    #[test]
    fn the_premium_gold_reads_in_every_theme() {
        for id in crate::palette::ThemeId::ALL {
            let t = id.chrome();
            let (light, deep) = t.premium_gold();
            for (gold, end) in [(light, "light"), (deep, "deep")] {
                for bg in [t.bg, t.bg_elev, t.ground] {
                    let read = ratio(gold, bg);
                    assert!(read >= 3.0, "{}: the {end} end at {read:.2}", id.id());
                }
            }
        }
    }

    #[test]
    fn a_mix_rounds_like_chromium() {
        assert_eq!(Rgba::hex(0x2c2c2c).mix(Rgba::hex(0xe6e6e6), 0.86), Rgba::hex(0x464646));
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

    /// The three levels of #754, and the colours around them.
    #[test]
    fn graphite_has_its_three_levels() {
        assert_eq!((G.bg, G.ground), (Rgba::hex(0x101114), Rgba::hex(0x131518)));
        assert_eq!(G.border, Rgba::hexa(0xffffff, 23.0 / 255.0), "a hairline, white at 9 %");
        assert_eq!(G.hover, Rgba::hex(0x1b1d22));
        assert_eq!((G.accent, G.accent_contrast), (Rgba::hex(0xff5a36), Rgba::hex(0x1c1210)));
        assert_eq!(G.border_active, Rgba::hex(0x5a5a5a));
    }
}
