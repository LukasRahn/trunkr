//! Colours: the ten themes of the Electron app for the terminal, and xterm's 256-colour table.

/// A colour as the terminal and the theme name it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn hex(v: u32) -> Rgb {
        Rgb { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 }
    }

    pub const fn to_hex(self) -> u32 {
        (self.r as u32) << 16 | (self.g as u32) << 8 | self.b as u32
    }

    /// SGR 2 (faint): two thirds of the brightness, as alacritty draws it.
    pub fn dim(self) -> Rgb {
        let f = |c: u8| (u16::from(c) * 2 / 3) as u8;
        Rgb { r: f(self.r), g: f(self.g), b: f(self.b) }
    }
}

/// Where the Ctrl+F search marks its hits: the colours Electron hands the xterm search addon.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SearchColors {
    /// Every hit.
    pub matched: Rgb,
    /// A hit's mark beside the scrollbar.
    pub match_ruler: Rgb,
    /// The hit the search stands on.
    pub active_match: Rgb,
}

/// A theme's terminal colours: Electron's `xterm` palette and `search` colours of that theme, or
/// a theme file's (#815).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Theme {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    /// The character under a block cursor, in xterm.js. Not used here yet: the native block
    /// cursor is a half-transparent fill over the character's own colour.
    pub cursor_accent: Rgb,
    pub selection: Rgb,
    /// The 16 ANSI colours: 0–7 normal, 8–15 bright.
    pub ansi: [Rgb; 16],
    pub search: SearchColors,
}

/// The Electron app's ten themes, in its order (`THEMES` in `src/shared/themes.ts` there).
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum ThemeId {
    #[default]
    Graphite,
    Light,
    Ocean,
    Amber,
    Nord,
    Dracula,
    Gruvbox,
    Tokyo,
    Catppuccin,
    SolarizedLight,
}

impl ThemeId {
    pub const ALL: [ThemeId; 10] = [
        ThemeId::Graphite,
        ThemeId::Light,
        ThemeId::Ocean,
        ThemeId::Amber,
        ThemeId::Nord,
        ThemeId::Dracula,
        ThemeId::Gruvbox,
        ThemeId::Tokyo,
        ThemeId::Catppuccin,
        ThemeId::SolarizedLight,
    ];

    /// The id the config stores (`settings.theme`).
    pub const fn id(self) -> &'static str {
        match self {
            ThemeId::Graphite => "graphite",
            ThemeId::Light => "light",
            ThemeId::Ocean => "ocean",
            ThemeId::Amber => "amber",
            ThemeId::Nord => "nord",
            ThemeId::Dracula => "dracula",
            ThemeId::Gruvbox => "gruvbox",
            ThemeId::Tokyo => "tokyo",
            ThemeId::Catppuccin => "catppuccin",
            ThemeId::SolarizedLight => "solarized-light",
        }
    }

    /// The name the theme picker shows.
    pub const fn label(self) -> &'static str {
        match self {
            ThemeId::Graphite => "Graphite Dark",
            ThemeId::Light => "Light",
            ThemeId::Ocean => "Ocean (dark)",
            ThemeId::Amber => "Amber (dark)",
            ThemeId::Nord => "Nord (dark)",
            ThemeId::Dracula => "Dracula (dark)",
            ThemeId::Gruvbox => "Gruvbox (dark)",
            ThemeId::Tokyo => "Tokyo Night (dark)",
            ThemeId::Catppuccin => "Catppuccin Mocha (dark)",
            ThemeId::SolarizedLight => "Solarized (light)",
        }
    }

    /// The theme with this config id. `None` for an id Electron does not know either; it falls
    /// back to the default then (`getTheme`), which is `ThemeId::default()`.
    pub fn from_id(id: &str) -> Option<ThemeId> {
        ThemeId::ALL.into_iter().find(|theme| theme.id() == id)
    }

    /// Whether the terminal's background is light (#682), as [`Theme::is_light`].
    pub fn is_light(self) -> bool {
        self.terminal().is_light()
    }

    /// `COLORFGBG` for a shell started in this theme (#682), as [`Theme::colorfgbg`].
    pub fn colorfgbg(self) -> &'static str {
        self.terminal().colorfgbg()
    }

    pub const fn terminal(self) -> &'static Theme {
        match self {
            ThemeId::Graphite => &GRAPHITE,
            ThemeId::Light => &LIGHT,
            ThemeId::Ocean => &OCEAN,
            ThemeId::Amber => &AMBER,
            ThemeId::Nord => &NORD,
            ThemeId::Dracula => &DRACULA,
            ThemeId::Gruvbox => &GRUVBOX,
            ThemeId::Tokyo => &TOKYO,
            ThemeId::Catppuccin => &CATPPUCCIN,
            ThemeId::SolarizedLight => &SOLARIZED_LIGHT,
        }
    }
}

// The palettes below are Electron's `xterm` and `search` values of each theme, verbatim;
// tests/themes.rs checks every one against the output of Electron's own `themes.ts`.

/// The low-glare ANSI palette Electron's Graphite, Ocean and Amber share (`DARK_ANSI` there).
const DARK_ANSI: [Rgb; 16] = [
    Rgb::hex(0x2a2a2a),
    Rgb::hex(0xd16969),
    Rgb::hex(0x7fb37f),
    Rgb::hex(0xd9b06c),
    Rgb::hex(0x6a9fd4),
    Rgb::hex(0xc08bc0),
    Rgb::hex(0x6fb0b0),
    Rgb::hex(0xc4c4c4),
    Rgb::hex(0x6e6e6e),
    Rgb::hex(0xe08a8a),
    Rgb::hex(0x95c795),
    Rgb::hex(0xe8c987),
    Rgb::hex(0x86b4e0),
    Rgb::hex(0xd4a3d4),
    Rgb::hex(0x8fc7c7),
    Rgb::hex(0xededed),
];

/// The Light theme's dark, saturated ANSI colours, legible on its near-white background
/// (`LIGHT_ANSI` there).
const LIGHT_ANSI: [Rgb; 16] = [
    Rgb::hex(0x24292e),
    Rgb::hex(0xc0392b),
    Rgb::hex(0x116329),
    Rgb::hex(0x9a6700),
    Rgb::hex(0x0550ae),
    Rgb::hex(0x6639ba),
    Rgb::hex(0x1b7c83),
    Rgb::hex(0x6e7781),
    Rgb::hex(0x57606a),
    Rgb::hex(0xa40e26),
    Rgb::hex(0x1a7f37),
    Rgb::hex(0x7d4e00),
    Rgb::hex(0x0969da),
    Rgb::hex(0x8250df),
    Rgb::hex(0x3192aa),
    Rgb::hex(0x24292e),
];

/// Electron's Graphite, on the panes' level of #754's three (`#17191d`).
pub const GRAPHITE: Theme = Theme {
    foreground: Rgb::hex(0xd6d6d6),
    background: Rgb::hex(0x17191d),
    cursor: Rgb::hex(0xd6d6d6),
    cursor_accent: Rgb::hex(0x17191d),
    selection: Rgb::hex(0x3a4250),
    ansi: DARK_ANSI,
    search: SearchColors {
        matched: Rgb::hex(0x4a6e6e),
        match_ruler: Rgb::hex(0x5fa3a3),
        active_match: Rgb::hex(0xd9b06c),
    },
};

pub const LIGHT: Theme = Theme {
    foreground: Rgb::hex(0x2b2b2b),
    background: Rgb::hex(0xf4f4f3),
    cursor: Rgb::hex(0x2b2b2b),
    cursor_accent: Rgb::hex(0xf4f4f3),
    selection: Rgb::hex(0xcfe3e3),
    ansi: LIGHT_ANSI,
    search: SearchColors {
        matched: Rgb::hex(0xb8dede),
        match_ruler: Rgb::hex(0x2f7d7d),
        active_match: Rgb::hex(0xf0c97a),
    },
};

pub const OCEAN: Theme = Theme {
    foreground: Rgb::hex(0xd4dceb),
    background: Rgb::hex(0x14181f),
    cursor: Rgb::hex(0x5aa0d8),
    cursor_accent: Rgb::hex(0x14181f),
    selection: Rgb::hex(0x2c3c52),
    ansi: DARK_ANSI,
    search: SearchColors {
        matched: Rgb::hex(0x3a5578),
        match_ruler: Rgb::hex(0x5aa0d8),
        active_match: Rgb::hex(0xd9b06c),
    },
};

pub const AMBER: Theme = Theme {
    foreground: Rgb::hex(0xe3d9c9),
    background: Rgb::hex(0x1c1916),
    cursor: Rgb::hex(0xd9a05f),
    cursor_accent: Rgb::hex(0x1c1916),
    selection: Rgb::hex(0x463a28),
    ansi: DARK_ANSI,
    search: SearchColors {
        matched: Rgb::hex(0x6e5a35),
        match_ruler: Rgb::hex(0xd9a05f),
        active_match: Rgb::hex(0xe8c987),
    },
};

pub const NORD: Theme = Theme {
    foreground: Rgb::hex(0xd8dee9),
    background: Rgb::hex(0x2e3440),
    cursor: Rgb::hex(0xd8dee9),
    cursor_accent: Rgb::hex(0x2e3440),
    selection: Rgb::hex(0x434c5e),
    ansi: [
        Rgb::hex(0x3b4252),
        Rgb::hex(0xbf616a),
        Rgb::hex(0xa3be8c),
        Rgb::hex(0xebcb8b),
        Rgb::hex(0x81a1c1),
        Rgb::hex(0xb48ead),
        Rgb::hex(0x88c0d0),
        Rgb::hex(0xe5e9f0),
        Rgb::hex(0x4c566a),
        Rgb::hex(0xbf616a),
        Rgb::hex(0xa3be8c),
        Rgb::hex(0xebcb8b),
        Rgb::hex(0x81a1c1),
        Rgb::hex(0xb48ead),
        Rgb::hex(0x8fbcbb),
        Rgb::hex(0xeceff4),
    ],
    search: SearchColors {
        matched: Rgb::hex(0x3f5668),
        match_ruler: Rgb::hex(0x88c0d0),
        active_match: Rgb::hex(0xebcb8b),
    },
};

pub const DRACULA: Theme = Theme {
    foreground: Rgb::hex(0xf8f8f2),
    background: Rgb::hex(0x282a36),
    cursor: Rgb::hex(0xf8f8f2),
    cursor_accent: Rgb::hex(0x282a36),
    selection: Rgb::hex(0x44475a),
    ansi: [
        Rgb::hex(0x21222c),
        Rgb::hex(0xff5555),
        Rgb::hex(0x50fa7b),
        Rgb::hex(0xf1fa8c),
        Rgb::hex(0xbd93f9),
        Rgb::hex(0xff79c6),
        Rgb::hex(0x8be9fd),
        Rgb::hex(0xf8f8f2),
        Rgb::hex(0x6272a4),
        Rgb::hex(0xff6e6e),
        Rgb::hex(0x69ff94),
        Rgb::hex(0xffffa5),
        Rgb::hex(0xd6acff),
        Rgb::hex(0xff92df),
        Rgb::hex(0xa4ffff),
        Rgb::hex(0xffffff),
    ],
    search: SearchColors {
        matched: Rgb::hex(0x5a4a7d),
        match_ruler: Rgb::hex(0xbd93f9),
        active_match: Rgb::hex(0xf1fa8c),
    },
};

pub const GRUVBOX: Theme = Theme {
    foreground: Rgb::hex(0xebdbb2),
    background: Rgb::hex(0x282828),
    cursor: Rgb::hex(0xebdbb2),
    cursor_accent: Rgb::hex(0x282828),
    selection: Rgb::hex(0x504945),
    ansi: [
        Rgb::hex(0x282828),
        Rgb::hex(0xcc241d),
        Rgb::hex(0x98971a),
        Rgb::hex(0xd79921),
        Rgb::hex(0x458588),
        Rgb::hex(0xb16286),
        Rgb::hex(0x689d6a),
        Rgb::hex(0xa89984),
        Rgb::hex(0x928374),
        Rgb::hex(0xfb4934),
        Rgb::hex(0xb8bb26),
        Rgb::hex(0xfabd2f),
        Rgb::hex(0x83a598),
        Rgb::hex(0xd3869b),
        Rgb::hex(0x8ec07c),
        Rgb::hex(0xebdbb2),
    ],
    search: SearchColors {
        matched: Rgb::hex(0x5a4f27),
        match_ruler: Rgb::hex(0xd79921),
        active_match: Rgb::hex(0xfabd2f),
    },
};

pub const TOKYO: Theme = Theme {
    foreground: Rgb::hex(0xc0caf5),
    background: Rgb::hex(0x1a1b26),
    cursor: Rgb::hex(0xc0caf5),
    cursor_accent: Rgb::hex(0x1a1b26),
    selection: Rgb::hex(0x33467c),
    ansi: [
        Rgb::hex(0x15161e),
        Rgb::hex(0xf7768e),
        Rgb::hex(0x9ece6a),
        Rgb::hex(0xe0af68),
        Rgb::hex(0x7aa2f7),
        Rgb::hex(0xbb9af7),
        Rgb::hex(0x7dcfff),
        Rgb::hex(0xa9b1d6),
        Rgb::hex(0x414868),
        Rgb::hex(0xf7768e),
        Rgb::hex(0x9ece6a),
        Rgb::hex(0xe0af68),
        Rgb::hex(0x7aa2f7),
        Rgb::hex(0xbb9af7),
        Rgb::hex(0x7dcfff),
        Rgb::hex(0xc0caf5),
    ],
    search: SearchColors {
        matched: Rgb::hex(0x3d59a1),
        match_ruler: Rgb::hex(0x7aa2f7),
        active_match: Rgb::hex(0xe0af68),
    },
};

pub const CATPPUCCIN: Theme = Theme {
    foreground: Rgb::hex(0xcdd6f4),
    background: Rgb::hex(0x1e1e2e),
    cursor: Rgb::hex(0xf5e0dc),
    cursor_accent: Rgb::hex(0x1e1e2e),
    selection: Rgb::hex(0x45475a),
    ansi: [
        Rgb::hex(0x45475a),
        Rgb::hex(0xf38ba8),
        Rgb::hex(0xa6e3a1),
        Rgb::hex(0xf9e2af),
        Rgb::hex(0x89b4fa),
        Rgb::hex(0xf5c2e7),
        Rgb::hex(0x94e2d5),
        Rgb::hex(0xbac2de),
        Rgb::hex(0x585b70),
        Rgb::hex(0xf38ba8),
        Rgb::hex(0xa6e3a1),
        Rgb::hex(0xf9e2af),
        Rgb::hex(0x89b4fa),
        Rgb::hex(0xf5c2e7),
        Rgb::hex(0x94e2d5),
        Rgb::hex(0xa6adc8),
    ],
    search: SearchColors {
        matched: Rgb::hex(0x574a6e),
        match_ruler: Rgb::hex(0xcba6f7),
        active_match: Rgb::hex(0xf9e2af),
    },
};

pub const SOLARIZED_LIGHT: Theme = Theme {
    foreground: Rgb::hex(0x586e75),
    background: Rgb::hex(0xfdf6e3),
    cursor: Rgb::hex(0x586e75),
    cursor_accent: Rgb::hex(0xfdf6e3),
    selection: Rgb::hex(0xd0e0dd),
    ansi: [
        Rgb::hex(0x073642),
        Rgb::hex(0xdc322f),
        Rgb::hex(0x859900),
        Rgb::hex(0xb58900),
        Rgb::hex(0x268bd2),
        Rgb::hex(0xd33682),
        Rgb::hex(0x2aa198),
        Rgb::hex(0x657b83),
        Rgb::hex(0x586e75),
        Rgb::hex(0xcb4b16),
        Rgb::hex(0x859900),
        Rgb::hex(0xb58900),
        Rgb::hex(0x268bd2),
        Rgb::hex(0x6c71c4),
        Rgb::hex(0x2aa198),
        Rgb::hex(0x073642),
    ],
    search: SearchColors {
        matched: Rgb::hex(0xbcded9),
        match_ruler: Rgb::hex(0x2aa198),
        active_match: Rgb::hex(0xe5c477),
    },
};

impl Theme {
    /// Whether the background is light (#682): by its brightness, so a theme file (#815) is told
    /// apart without a list.
    pub fn is_light(&self) -> bool {
        let bg = self.background;
        // Rec. 601 luma, in 0..=255 000.
        let luma = 299 * u32::from(bg.r) + 587 * u32::from(bg.g) + 114 * u32::from(bg.b);
        luma > 128 * 1000
    }

    /// `COLORFGBG` for a shell started in this theme (#682), in rxvt's three-field form
    /// `fg;default;bg`. vim reads only the last field to tell a dark background from a light
    /// one; S-Lang programs (mc, whiptail) paint their default colours with the first two and,
    /// on `default`, keep the terminal's own. Plain `0;15` would give them ANSI 0 on 15, which
    /// are the same dark colour in the light palettes.
    pub fn colorfgbg(&self) -> &'static str {
        if self.is_light() { "0;default;15" } else { "15;default;0" }
    }

    /// Colour `index` of xterm's 256: the theme's 16, then the 6×6×6 cube, then 24 greys.
    pub fn indexed(&self, index: u8) -> Rgb {
        match index {
            0..=15 => self.ansi[usize::from(index)],
            16..=231 => {
                let i = index - 16;
                let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
                Rgb { r: level(i / 36), g: level(i / 6 % 6), b: level(i % 6) }
            }
            _ => {
                let v = 8 + 10 * (index - 232);
                Rgb { r: v, g: v, b: v }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{GRAPHITE, Rgb, ThemeId};

    /// A terminal keeps its theme as `theme as u8` and reads it back as `ALL[n]`.
    #[test]
    fn all_is_in_declaration_order() {
        for (i, theme) in ThemeId::ALL.into_iter().enumerate() {
            assert_eq!(theme as usize, i, "{theme:?}");
        }
    }

    /// #682: the two light themes say so to the programs in their panes, the eight dark ones too,
    /// read as vim reads it (`term_bg_default`: the last field, one digit 0-6 or 8 is dark).
    #[test]
    fn colorfgbg_tells_the_light_themes_from_the_dark_ones() {
        for theme in ThemeId::ALL {
            let light = matches!(theme, ThemeId::Light | ThemeId::SolarizedLight);
            assert_eq!(theme.is_light(), light, "{theme:?}");
            let last = theme.colorfgbg().rsplit(';').next().unwrap();
            let vim_dark = matches!(last.as_bytes(), [b'0'..=b'6' | b'8']);
            assert_eq!(vim_dark, !light, "{theme:?}: {}", theme.colorfgbg());
        }
    }

    /// #682: S-Lang programs (mc, whiptail) paint their default colour pair with the first two
    /// fields (`get_default_colors` in `sldisply.c`), or keep the terminal's own when either is
    /// `default`. Whatever they read must stay legible in every theme.
    #[test]
    fn colorfgbg_leaves_slang_programs_legible() {
        use crate::contrast::{MINIMUM_CONTRAST_RATIO, contrast_ratio, relative_luminance};
        for theme in ThemeId::ALL {
            let mut fields = theme.colorfgbg().split(';');
            let (fg, bg) = (fields.next().unwrap(), fields.next().unwrap_or(""));
            if fg == "default" || bg == "default" {
                continue;
            }
            let colour = |n: &str| relative_luminance(theme.terminal().indexed(n.parse().unwrap()));
            let ratio = contrast_ratio(colour(fg), colour(bg));
            assert!(ratio >= MINIMUM_CONTRAST_RATIO, "{theme:?}: {fg} on {bg} is {ratio:.2}");
        }
    }

    #[test]
    fn the_first_sixteen_are_the_themes() {
        assert_eq!(GRAPHITE.indexed(1), Rgb::hex(0xd16969));
        assert_eq!(GRAPHITE.indexed(15), Rgb::hex(0xededed));
    }

    #[test]
    fn the_colour_cube_follows_xterm() {
        assert_eq!(GRAPHITE.indexed(16), Rgb::hex(0x000000));
        assert_eq!(GRAPHITE.indexed(196), Rgb::hex(0xff0000));
        assert_eq!(GRAPHITE.indexed(67), Rgb::hex(0x5f87af));
        assert_eq!(GRAPHITE.indexed(231), Rgb::hex(0xffffff));
    }

    #[test]
    fn the_grey_ramp_follows_xterm() {
        assert_eq!(GRAPHITE.indexed(232), Rgb::hex(0x080808));
        assert_eq!(GRAPHITE.indexed(255), Rgb::hex(0xeeeeee));
    }

    #[test]
    fn hex_round_trips_and_dim_darkens() {
        assert_eq!(Rgb::hex(0x123456).to_hex(), 0x123456);
        assert_eq!(Rgb::hex(0x996633).dim(), Rgb::hex(0x664422));
    }
}
