//! The themes the app offers, in the order Settings lists them: the shipped pairs of a day and a
//! night side (theme files over Light and Graphite, `themes/`), then the built-in ones, dark and
//! light. What each looks like in plain words too, so a search for a colour finds it.
//!
//! Some are not offered any more ([`is_retired`]). They stay whole for whoever uses one: its id is
//! read from the settings and from other devices as ever, and Settings lists it while it is in use.

use crate::palette::ThemeId;

/// A shipped theme with both its sides; a side is its id and its file.
pub struct Duo {
    pub name: &'static str,
    /// What it is of, as its tile's tooltip says it.
    pub tip: &'static str,
    /// Its colours, as someone would search for them.
    pub colours: &'static str,
    pub day: (&'static str, &'static str),
    pub night: (&'static str, &'static str),
}

macro_rules! duo {
    ($id:literal, $name:literal, $tip:literal, $colours:literal) => {
        Duo {
            name: $name,
            tip: $tip,
            colours: $colours,
            day: (concat!(":", $id, "-day"), include_str!(concat!("themes/", $id, "-day.json"))),
            night: (
                concat!(":", $id, "-night"),
                include_str!(concat!("themes/", $id, "-night.json")),
            ),
        }
    };
}

/// The calm ones first, the reds last: those take getting used to.
pub const DUOS: [Duo; 12] = [
    duo!("halflight", "Halflight", "The quarter hour after sunset", "blue orange apricot plum"),
    duo!("fathom", "Fathom", "Under water, with a lamp", "teal aqua turquoise yellow"),
    duo!("crocus", "Crocus", "Violet petals in the first grass", "purple violet lilac green"),
    duo!("fanal", "Fanal", "A laurel forest in the cloud", "green moss lichen pink"),
    duo!("nacre", "Nacre", "The inside of a shell", "white pearl grey gray rose lilac"),
    duo!("squall", "Squall", "A rape field with a storm coming in", "slate blue grey gray yellow"),
    duo!("kerb", "Kerb", "Road paint on concrete", "yellow grey gray black white"),
    duo!("oleander", "Oleander", "Leaves against a pink wall", "pink green"),
    duo!("overprint", "Overprint", "Printed in two inks", "blue ultramarine coral"),
    duo!("brine", "Brine", "Salt ponds at the blue hour", "pink salmon slate wine red"),
    duo!("morello", "Morello", "A cherry-red book", "red cherry light blue"),
    duo!("safelight", "Safelight", "A darkroom and its lamp", "red black white grey gray"),
];

/// The built-in themes offered, dark and light, each with its colours for the search.
pub const DARK: [(ThemeId, &str); 6] = [
    (ThemeId::Graphite, "grey gray black orange"),
    (ThemeId::Dracula, "purple violet pink"),
    (ThemeId::Catppuccin, "purple violet lilac mauve"),
    (ThemeId::Tokyo, "purple violet blue"),
    (ThemeId::Nord, "blue ice grey gray"),
    (ThemeId::Gruvbox, "brown yellow beige"),
];
pub const LIGHT: [(ThemeId, &str); 2] =
    [(ThemeId::Light, "white grey gray orange"), (ThemeId::SolarizedLight, "beige yellow teal")];

/// The soft dark theme, over Graphite; not offered any more.
const SOFT: (&str, &str) = (":soft", include_str!("themes/soft.json"));

/// The theme of a start with no settings yet, for a computer set to dark or to light.
pub fn first(dark: bool) -> &'static str {
    let side = if dark { &DUOS[0].night } else { &DUOS[0].day };
    side.0
}

/// Whether the theme of this id (a built-in one's or a shipped one's) is no longer offered.
pub fn is_retired(id: &str) -> bool {
    [ThemeId::Ocean.id(), ThemeId::Amber.id(), SOFT.0].contains(&id)
}

/// Every shipped theme file: its id and its text.
pub(crate) fn files() -> impl Iterator<Item = (&'static str, &'static str)> {
    DUOS.iter().flat_map(|duo| [duo.day, duo.night]).chain([SOFT])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::Rgba;
    use crate::contrast::{contrast_ratio, ensure_contrast_ratio, relative_luminance};
    use crate::oklab;
    use crate::palette::Rgb;
    use crate::theme_file::{self, Palette, SYNTAX_KEYS, TERMINAL_KEYS, ThemeFile, bundled};
    use crate::theme_ground::{Ground, PATTERN_UNDER_WORDS};
    use crate::theme_style::Fill;

    /// Every side of ours with its id, and whether it is the night's.
    fn sides() -> Vec<(&'static str, bool, ThemeFile)> {
        let of = |id: &str| bundled().iter().find(|(have, _)| have == id).expect(id).1.clone();
        DUOS.iter()
            .flat_map(|duo| [(duo.day.0, false), (duo.night.0, true)])
            .map(|(id, night)| (id, night, of(id)))
            .collect()
    }

    #[test]
    fn every_shipped_theme_reads_whole_and_names_its_other_side() {
        for (id, text) in files() {
            let parsed = theme_file::parse(id, text);
            assert!(parsed.warnings.is_empty(), "{id}: {:?}", parsed.warnings);
            assert!(parsed.theme.is_ok(), "{id}: {:?}", parsed.theme.err());
        }
        assert_eq!(bundled().len(), DUOS.len() * 2 + 1);
        for (id, night, theme) in sides() {
            let other = theme.pair.clone().expect("it has another side");
            let back = bundled().iter().find(|(have, _)| *have == other).expect(&other);
            assert_eq!(back.1.pair.as_deref(), Some(id));
            let base = if night { ThemeId::Graphite } else { ThemeId::Light };
            assert_eq!(
                (theme.palette.base, theme.palette.chrome.is_light()),
                (base, !night),
                "{id}"
            );
        }
        for duo in &DUOS {
            let theme = &bundled().iter().find(|(id, _)| id == duo.day.0).expect("it ships").1;
            assert_eq!(theme.name, format!("{} Day", duo.name));
        }
    }

    #[test]
    fn every_built_in_theme_is_offered_or_retired() {
        for id in ThemeId::ALL {
            let offered = DARK.iter().chain(&LIGHT).filter(|(have, _)| *have == id).count();
            assert_eq!(offered, usize::from(!is_retired(id.id())), "{id:?}");
        }
        assert!(DARK.iter().all(|(id, _)| !id.chrome().is_light()));
        assert!(LIGHT.iter().all(|(id, _)| id.chrome().is_light()));
        assert!(is_retired(":soft") && !is_retired(first(true)) && !is_retired(first(false)));
    }

    /// How people with no red, no green or no blue cones see a colour (Machado and others, 2009),
    /// in linear light.
    const EYES: [[[f32; 3]; 3]; 3] = [
        [
            [0.152_286, 1.052_583, -0.204_868],
            [0.114_503, 0.786_281, 0.099_216],
            [-0.003_882, -0.048_116, 1.051_998],
        ],
        [
            [0.367_322, 0.860_646, -0.227_968],
            [0.280_085, 0.672_501, 0.047_413],
            [-0.011_82, 0.042_94, 0.968_881],
        ],
        [
            [1.255_528, -0.076_749, -0.178_779],
            [-0.078_411, 0.930_809, 0.147_602],
            [0.004_733, 0.691_367, 0.303_9],
        ],
    ];

    /// How far apart two colours look, times 100: 2 is just seen, 10 told at a glance. First to
    /// every cone, then the least of the three kinds of colour blindness.
    fn apart(a: Rgba, b: Rgba) -> (f32, f32) {
        let far = |a: [f32; 3], b: [f32; 3]| {
            let (a, b) = (oklab::of_light(a), oklab::of_light(b));
            100.0 * (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
        };
        let (a, b) = (oklab::light_of(a), oklab::light_of(b));
        let seen = |c: [f32; 3], eye: &[[f32; 3]; 3]| {
            let row = |r: &[f32; 3]| (0..3).map(|i| r[i] * c[i]).sum::<f32>().clamp(0.0, 1.0);
            [row(&eye[0]), row(&eye[1]), row(&eye[2])]
        };
        let blind = EYES.iter().map(|eye| far(seen(a, eye), seen(b, eye)));
        (far(a, b), blind.fold(f32::MAX, f32::min))
    }

    fn rgb(c: Rgba) -> Rgb {
        Rgb { r: c.r, g: c.g, b: c.b }
    }

    fn rgba(c: Rgb) -> Rgba {
        Rgba::hex(c.to_hex())
    }

    fn contrast(a: Rgba, b: Rgba) -> f64 {
        contrast_ratio(relative_luminance(rgb(a)), relative_luminance(rgb(b)))
    }

    /// A fill's colours as they show over `under`; none when the theme leaves it to `under`.
    fn stops(fill: &Option<Fill>, under: Rgba) -> Vec<Rgba> {
        match fill {
            None => Vec::new(),
            Some(Fill::Colour(c)) => vec![c.over(under)],
            Some(Fill::Gradient { stops, .. }) => stops.iter().map(|c| c.over(under)).collect(),
        }
    }

    type Places = Vec<(&'static str, Rgba)>;

    /// What a theme falls short of.
    struct Measure {
        theme: &'static str,
        fell: Vec<String>,
    }

    impl Measure {
        /// `colour` keeps `least` to one on each of `places`.
        fn reads(&mut self, what: &str, colour: Rgba, places: &[(&str, Rgba)], least: f64) {
            let on = places.iter().map(|(place, on)| (contrast(colour, *on), place));
            let Some((worst, place)) = on.min_by(|a, b| a.0.total_cmp(&b.0)) else { return };
            // As the designer's measure rounds: a hundredth is nobody's to see.
            if worst < least - 0.005 {
                self.fell.push(format!("{}: {what} on {place} {worst:.2} of {least}", self.theme));
            }
        }

        fn told_apart(&mut self, what: &str, a: Rgba, b: Rgba, least: f32, blind: f32) {
            let (all, worst) = apart(a, b);
            if all < least || worst < blind {
                let fell = format!("{}: {what} {all:.1} of {least}, {worst:.1}", self.theme);
                self.fell.push(format!("{fell} of {blind} to the colour blind"));
            }
        }
    }

    /// Every theme of ours can be read and told apart everywhere: its main text at 7 to one on all
    /// it stands on (the lights and the pattern of the ground under Home and Settings too), dim
    /// text at 4.5, and faint text too where small words stand, a step quieter than dim all the
    /// same; lines that mean something at 3, the terminal's colours at 4.5;
    /// added and removed, the agents' states and the accent never taken for one another, by the
    /// colour blind neither.
    #[test]
    fn every_theme_of_ours_can_be_read_and_told_apart() {
        let mut fell = Vec::new();
        for (id, night, theme) in sides() {
            let mut measure = Measure { theme: id, fell: Vec::new() };
            window(&mut measure, &theme);
            terminal_and_code(&mut measure, &theme.palette, night);
            colours_apart(&mut measure, &theme.palette);
            fell.append(&mut measure.fell);
        }
        assert!(fell.is_empty(), "{} fall short:\n{}", fell.len(), fell.join("\n"));
    }

    fn window(m: &mut Measure, theme: &ThemeFile) {
        let (c, style) = (&theme.palette.chrome, &theme.style);
        let terminal = rgba(theme.palette.terminal.background);
        let paper = theme.palette.paper().chrome.bg;
        let named = |place: &'static str, fill: &Option<Fill>, under: Rgba| -> Places {
            stops(fill, under).into_iter().map(|c| (place, c)).collect()
        };
        let sidebar = named("the sidebar", &style.sidebar, c.bg);
        // A project in the sidebar is a raised box the air shines through.
        let boxes: Places = if sidebar.is_empty() {
            vec![("a project", c.bg_elev.mix(c.bg, 0.5))]
        } else {
            sidebar.iter().map(|(_, s)| ("a project", c.box_on_fill().over(*s))).collect()
        };
        let current: Places = style.active_tab.map(|t| ("the open tab", t)).into_iter().collect();
        let headers = named("a pane's header", &style.pane_header, c.bg);

        let mut marks: Places = vec![("bg", c.bg), ("a chosen row", c.bg_active)];
        marks.extend(sidebar.iter().chain(&boxes).chain(&current).chain(&headers).copied());
        for (i, state) in ["working", "needs you", "done"].into_iter().enumerate() {
            m.reads(state, c.states[i], &marks, 3.0);
        }

        // Where times, counts and captions stand: not on a chosen row, and on the ground from where a
        // page begins, not right under the title bar.
        let mut small: Places = vec![("bg", c.bg), ("a card", c.bg_elev), ("the ground", c.ground)];
        small.extend(sidebar.iter().chain(&boxes).chain(&headers).copied());
        small.extend(named("the side panel", &style.side_panel, c.bg));
        const PAGE: f32 = 0.1;

        let mut words = marks;
        words.extend([("a card", c.bg_elev), ("the ground", c.ground), ("a terminal", terminal)]);
        words.push(("a card on a document", c.text.with_alpha(0.06).over(paper)));
        words.extend(style.tab.map(|t| ("a tab", t)));
        words.extend(named("the title bar", &style.title_bar, c.ground));
        words.extend(named("the side panel", &style.side_panel, c.bg));
        let ground = Ground::of(c, style);
        for i in 0..=80 * 50 {
            let (x, y) = ((i % 80) as f32 / 79.0, (i / 80) as f32 / 50.0);
            let there = ("the ground's light", oklab::to_rgba(ground.at(x, y)));
            words.push(there);
            small.extend((y >= PAGE).then_some(there));
        }
        if let Some(pattern) = style.pattern {
            let printed = pattern.colour.with_alpha(PATTERN_UNDER_WORDS).over(c.ground);
            words.push(("the ground's pattern", printed));
            small.push(("the ground's pattern", printed));
        }
        for (what, colour) in [("danger", c.danger), ("warning", c.warning), ("added", c.added)] {
            m.reads(what, colour, &words, 4.5);
        }

        let step = c.hover_step();
        words.extend([
            ("a row under the pointer", c.hover_on(c.bg)),
            ("a menu's", step.over(c.bg_elev)),
        ]);
        words.extend(boxes.iter().map(|(_, b)| ("a project's under the pointer", step.over(*b))));
        m.reads("dim text", c.text_dim, &words, 4.5);
        m.reads("faint text", c.text_faint, &words, 3.0);
        m.reads("small faint words", c.text_faint, &small, 4.5);
        let step = contrast(c.text_dim, c.bg) / contrast(c.text_faint, c.bg);
        if step < 1.2 {
            m.fell.push(format!("{}: faint text is as loud as dim, {step:.2}", m.theme));
        }
        words.push(("a button", c.button().over(c.bg_elev)));
        words.push(("a button under the pointer", c.button_hover().over(c.bg_elev)));
        m.reads("text", c.text, &words, 7.0);

        let grounds = [("bg", c.bg), ("a card", c.bg_elev), ("the ground", c.ground)];
        m.reads("the accent", c.accent, &grounds, 3.0);
        m.reads("a main button's text", c.accent_contrast, &[("it", c.accent)], 4.5);
        m.reads("the frame of the pane in use", c.border_active.over(c.ground), &grounds[2..], 3.0);
        if let Some(day) = style.calendar {
            m.reads("a full day of the calendar", day, &grounds[2..], 3.0);
        }
    }

    fn terminal_and_code(m: &mut Measure, palette: &Palette, night: bool) {
        let (c, t) = (&palette.chrome, &palette.terminal);
        let on = [("the terminal", rgba(t.background))];
        m.reads("the terminal's text", rgba(t.foreground), &on, 7.0);
        m.reads("the cursor", rgba(t.cursor), &on, 3.0);
        for (i, colour) in t.ansi.into_iter().enumerate() {
            // Black on a dark ground and white on a light one are faint by nature.
            let faint: &[usize] = if night { &[0] } else { &[7, 15] };
            if !faint.contains(&i) {
                m.reads(TERMINAL_KEYS[5 + i].0, rgba(colour), &on, 4.5);
            }
        }
        // Code stands on the terminals' ground, in a diff and in the chat, and is moved there as far
        // as it must be: none of ours has to be.
        let paper = palette.paper().chrome.bg;
        let line = |tint: Rgba, a: f32, on: Rgba| tint.with_alpha(a).over(on);
        let codes = [
            ("an added line", line(c.added, 0.12, paper)),
            ("a removed line", line(c.danger, 0.12, paper)),
            ("the chat", c.bg),
            ("an added line in the chat", line(c.added, 0.13, c.bg)),
            ("a removed line in the chat", line(c.danger, 0.13, c.bg)),
            ("a card in the chat", c.bg_elev),
        ];
        for ((key, _), colour) in SYNTAX_KEYS.into_iter().zip(palette.syntax) {
            m.reads(key, colour, &[("a file", paper)], 4.5);
            let moved = ensure_contrast_ratio(rgb(paper), rgb(colour), 4.5);
            m.reads(key, moved.map_or(colour, rgba), &codes, 4.0);
        }
    }

    fn colours_apart(m: &mut Measure, palette: &Palette) {
        let (c, t) = (&palette.chrome, &palette.terminal);
        let [working, needs, done] = [c.states[0], c.states[1], c.states[2]];
        m.told_apart("working / needs you", working, needs, 10.0, 6.0);
        m.told_apart("working / done", working, done, 10.0, 6.0);
        m.told_apart("needs you / done", needs, done, 10.0, 6.0);
        for (what, state) in [("working", working), ("needs you", needs), ("done", done)] {
            m.told_apart(&format!("{what} / the accent"), state, c.accent, 10.0, 6.0);
        }
        m.told_apart("needs you / an error", needs, c.danger, 8.0, 6.0);
        m.told_apart("added / removed", c.added, c.danger, 14.0, 8.0);
        let paper = palette.paper().chrome.bg;
        let (plus, minus) =
            (c.added.with_alpha(0.12).over(paper), c.danger.with_alpha(0.12).over(paper));
        m.told_apart("an added line / a removed one", plus, minus, 3.0, 1.5);
        m.told_apart("an added line / the file", plus, paper, 3.0, 2.0);
        m.told_apart("a removed line / the file", minus, paper, 3.0, 2.0);
        let ground = rgba(t.background);
        let (hit, here) = (rgba(t.search.matched), rgba(t.search.active_match));
        m.told_apart("selected text / the terminal", rgba(t.selection), ground, 8.0, 5.0);
        m.told_apart("a find / the terminal", hit, ground, 14.0, 8.0);
        m.told_apart("the find it stands on / a find", here, hit, 14.0, 8.0);
        let [red, green, yellow, blue, magenta, cyan] = [1, 2, 3, 4, 5, 6].map(|i| rgba(t.ansi[i]));
        m.told_apart("terminal green / red", green, red, 14.0, 8.0);
        m.told_apart("terminal yellow / red", yellow, red, 10.0, 6.0);
        m.told_apart("terminal blue / magenta", blue, magenta, 8.0, 4.0);
        m.told_apart("terminal blue / cyan", blue, cyan, 8.0, 4.0);
    }

    /// The parts of a window stay parts: a pane, a card and a chosen row are each told from what
    /// they lie on.
    #[test]
    fn the_layers_of_every_theme_of_ours_are_seen() {
        for (id, night, theme) in sides() {
            let c = theme.palette.chrome;
            // By day a card is white on nearly white: its line parts it, a chosen row has none.
            for (what, a, b, least) in [
                ("a card", c.bg_elev, c.bg, if night { 4.0 } else { 1.4 }),
                ("a chosen row", c.bg_active, c.bg, 5.0),
                ("a chosen row on a card", c.bg_active, c.bg_elev, 5.0),
            ] {
                assert!(apart(a, b).0 >= least, "{id}: {what} {:.1}", apart(a, b).0);
            }
        }
    }
}
