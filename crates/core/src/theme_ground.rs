//! What lies behind the panes and under Home and Settings when a theme's ground is more than one
//! colour (`theme_style`): the lights over the ground's own colours, as a picture that is the same
//! whatever shape the window has, and the pattern printed on it, as pieces drawn a pixel to a
//! pixel. UI-free: the app makes both once, when a theme is taken, and then only draws them.

use crate::chrome::{ChromeTheme, Rgba};
use crate::contrast::contrast_ratio;
use crate::oklab::{self, Lab};
use crate::theme_style::{Fill, Light, Pattern, Print, Style};

/// The lights' picture for a window, without its rim: soft as they are, no more is seen of them.
pub const PICTURE: (u32, u32) = (640, 400);
/// How much of the pattern is left where words stand on the ground: Home, Settings and the like.
pub const PATTERN_UNDER_WORDS: f32 = 0.4;
/// The words that stand on the ground and what they keep against a light wherever it is brightest,
/// also right under the title bar: the shipped themes hold that everywhere, and more for the faint
/// ones where a page has words.
const WORDS: [f64; 3] = [7.0, 4.5, 3.0];
/// The dots start to get smaller under the title bar, not at the window's edge.
const DOTS_FROM: f32 = 40.0;

/// The ground with its lights.
#[derive(Clone, Debug, PartialEq)]
pub struct Ground {
    across: bool,
    stops: Vec<Rgba>,
    light: Vec<Light>,
}

impl Ground {
    pub fn of(chrome: &ChromeTheme, style: &Style) -> Ground {
        let under = |c: &Rgba| c.over(chrome.ground);
        let (across, stops) = match &style.ground {
            None => (false, vec![chrome.ground]),
            Some(Fill::Colour(c)) => (false, vec![under(c)]),
            Some(Fill::Gradient { across, stops }) => (*across, stops.iter().map(under).collect()),
        };
        Ground { across, stops, light: style.light.clone() }
    }

    /// The ground's own colour `at` of the way along its gradient.
    fn own(&self, at: f32) -> Lab {
        let last = self.stops.len() - 1;
        let place = at.clamp(0.0, 1.0) * last as f32;
        let i = (place as usize).min(last.saturating_sub(1));
        let (a, b) = (self.stops[i], self.stops[(i + 1).min(last)]);
        let share = place - i as f32;
        let ch = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * share) / 255.0;
        oklab::of_channels([ch(a.r, b.r), ch(a.g, b.g), ch(a.b, b.b)])
    }

    /// The colour at `x`, `y`, as shares of the window.
    pub fn at(&self, x: f32, y: f32) -> Lab {
        self.laid(&[x], &[y]).at(0, 0)
    }

    /// The ground at every crossing of `across` and `down`, shares of the window: what is the same
    /// all along a line is worked out once.
    fn laid(&self, across: &[f32], down: &[f32]) -> Laid {
        let along = |light: &Light, axis: usize, at: &[f32], share: f32| -> Vec<f32> {
            at.iter().map(|at| falls(light, axis, *at) * share).collect()
        };
        let one = |l: &Light| {
            (along(l, 0, across, l.strength), along(l, 1, down, 1.0), oklab::of(l.colour))
        };
        Laid {
            across: self.across,
            own: if self.across { across } else { down }.iter().map(|at| self.own(*at)).collect(),
            lights: self.light.iter().map(one).collect(),
        }
    }

    /// Whether every one of `words` keeps on the ground what it needs, or what the ground's own
    /// colours leave it.
    fn holds(&self, words: &[(f64, f64)]) -> bool {
        let shares = |of: u32| (0..=of).map(|i| i as f32 / of as f32).collect::<Vec<_>>();
        let (across, down) = (shares(40), shares(25));
        let laid = self.laid(&across, &down);
        (0..across.len() * down.len()).all(|i| {
            let there = laid.at(i % across.len(), i / across.len());
            let light = luminance(oklab::to_light(there));
            words.iter().all(|(word, least)| contrast_ratio(*word, light) >= *least)
        })
    }

    /// The lights' picture ([`PICTURE`], or smaller) and a rim of one texel all round, so nothing
    /// beside it in a texture shines in: rows of blue, green, red and alpha.
    pub fn picture(&self, (wide, high): (u32, u32)) -> Vec<u8> {
        // The middle of a texel, the rim's as its neighbour's.
        let shares = |of: u32| -> Vec<f32> {
            (0..of + 2).map(|i| (i.clamp(1, of) as f32 - 0.5) / of as f32).collect()
        };
        let laid = self.laid(&shares(wide), &shares(high));
        let mut out = Vec::with_capacity(((wide + 2) * (high + 2) * 4) as usize);
        for y in 0..high + 2 {
            for x in 0..wide + 2 {
                let [r, g, b] = oklab::to_channels(laid.at(x as usize, y as usize));
                // A grain under one step of a channel: without it the dark ones show in bands.
                let grain = grain(x.clamp(1, wide), y.clamp(1, high));
                let ch = |v: f32| (v + grain).clamp(0.0, 255.0) as u8;
                out.extend([ch(b), ch(g), ch(r), 255]);
            }
        }
        out
    }
}

/// [`Ground::laid`].
struct Laid {
    across: bool,
    own: Vec<Lab>,
    /// How much of each light is left along the window's width and its height, and its colour.
    lights: Vec<(Vec<f32>, Vec<f32>, Lab)>,
}

impl Laid {
    fn at(&self, x: usize, y: usize) -> Lab {
        let own = self.own[if self.across { x } else { y }];
        self.lights.iter().fold(own, |under, (across, down, colour)| {
            oklab::mix(under, *colour, across[x] * down[y])
        })
    }
}

/// How much of `light` is left at `at` on one axis.
fn falls(light: &Light, axis: usize, at: f32) -> f32 {
    let away = (at - light.at[axis]) / light.size[axis];
    (-away * away).exp()
}

/// 0 to 1, the same for the same place.
fn grain(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9e37_79b1) ^ y.wrapping_mul(0x85eb_ca77);
    h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
    h = (h ^ (h >> 12)).wrapping_mul(0x297a_2d39);
    ((h ^ (h >> 15)) >> 8) as f32 / (1 << 24) as f32
}

fn luminance([r, g, b]: [f32; 3]) -> f64 {
    let ch = |v: f32| f64::from(v.clamp(0.0, 1.0));
    0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b)
}

/// How much of its lights a theme keeps so the window's words can be read on them everywhere (they
/// stand on the ground in Home and Settings): 1 all of it. A word the ground's own colours give
/// less than it needs is held to what they give.
pub fn light_kept(chrome: &ChromeTheme, style: &Style) -> f32 {
    let mut ground = Ground::of(chrome, style);
    if ground.light.is_empty() {
        return 1.0;
    }
    let own: Vec<f64> = ground.stops.iter().map(|c| luminance(oklab::light_of(*c))).collect();
    let words = [chrome.text, chrome.text_dim, chrome.text_faint];
    let words: Vec<(f64, f64)> = words
        .into_iter()
        .zip(WORDS)
        .map(|(word, need)| {
            let word = luminance(oklab::light_of(word));
            let given = own.iter().map(|c| contrast_ratio(word, *c)).fold(f64::MAX, f64::min);
            // A step of a channel less than the colours themselves give is none.
            (word, need.min(given) - 0.02)
        })
        .collect();
    let full = ground.light.clone();
    (1..=20)
        .rev()
        .map(|twentieth| twentieth as f32 / 20.0)
        .find(|kept| {
            for (light, full) in ground.light.iter_mut().zip(&full) {
                light.strength = full.strength * kept;
            }
            ground.holds(&words)
        })
        .unwrap_or(0.0)
}

/// A pattern as pictures drawn a pixel to a pixel: `tile` over and over, and for dots that get
/// smaller a `head` as wide above it.
#[derive(Clone, Debug, PartialEq)]
pub struct Printed {
    pub wide: u32,
    pub head: Option<(u32, Vec<u8>)>,
    pub tile: (u32, Vec<u8>),
}

/// `pattern` where a pixel of the window is `scale` pixels of the screen. Each line and dot is a
/// whole number of the screen's pixels, so all of them look the same.
pub fn printed(pattern: &Pattern, scale: f32) -> Printed {
    let pitch = (pattern.pitch * scale).round().max(2.0) as u32;
    let width = (pattern.width * scale).round().max(1.0) as u32;
    let wide = (240 / pitch).max(1) * pitch;
    // Four by four points of each pixel, so slants and dots have soft edges.
    const POINTS: u32 = 4;
    // One pitch across, then over and over.
    let draw = |high: u32, inked: &dyn Fn(u32, u32) -> bool| -> Vec<u8> {
        let Rgba { r, g, b, .. } = pattern.colour;
        let mut out = Vec::with_capacity((wide * high * 4) as usize);
        for y in 0..high {
            let start = out.len();
            for x in 0..pitch {
                let point = |i: u32| (x * POINTS + i % POINTS, y * POINTS + i / POINTS);
                let hits = (0..POINTS * POINTS).filter(|i| {
                    let (x, y) = point(*i);
                    inked(x, y)
                });
                let share = hits.count() as u32 * 255 / (POINTS * POINTS);
                out.extend([b, g, r, share as u8]);
            }
            for _ in 1..wide / pitch {
                out.extend_from_within(start..start + (pitch * 4) as usize);
            }
        }
        out
    };
    match pattern.kind {
        Print::Lines { turn } => {
            let inked = |x: u32, y: u32| {
                let along = match turn {
                    45 => x + y,
                    90 => x,
                    _ => y,
                };
                along % (pitch * POINTS) < width * POINTS
            };
            Printed { wide, head: None, tile: (wide, draw(wide, &inked)) }
        }
        Print::Dots { fade } => {
            let turn = std::f32::consts::TAU / (pitch * POINTS) as f32;
            let wave: Vec<f32> =
                (0..pitch * POINTS).map(|i| ((i as f32 + 0.5) * turn).cos()).collect();
            let wave = |i: u32| wave[(i % (pitch * POINTS)) as usize];
            // `share`: how much of the ground the dots cover.
            let inked = |share: f32, x: u32, y: u32| (wave(x) + wave(y)) / 2.0 > 1.0 - 2.0 * share;
            let largest = (width as f32 / pitch as f32).powi(2) * 1.2;
            if fade <= 0.0 {
                let tile = draw(wide, &|x, y| inked(largest, x, y));
                return Printed { wide, head: None, tile: (wide, tile) };
            }
            let high = ((DOTS_FROM + fade) * scale / pitch as f32).ceil() as u32 * pitch;
            let shares: Vec<f32> = (0..high * POINTS)
                .map(|i| {
                    let y = (i as f32 + 0.5) / POINTS as f32 / scale;
                    let way = ((y - DOTS_FROM) / fade).clamp(0.0, 1.0);
                    largest * (1.0 - 0.84 * (1.0 - (1.0 - way).powf(2.2)))
                })
                .collect();
            Printed {
                wide,
                head: Some((high, draw(high, &|x, y| inked(shares[y as usize], x, y)))),
                tile: (wide, draw(wide, &|x, y| inked(largest * 0.16, x, y))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::ThemeId;

    fn light(at: [f32; 2], colour: u32, strength: f32) -> Light {
        Light { at, size: [0.4, 0.4], colour: Rgba::hex(colour), strength }
    }

    #[test]
    fn a_light_is_strongest_at_its_middle_and_gone_far_from_it() {
        let chrome = ThemeId::Graphite.chrome();
        let style = Style { light: vec![light([0.0, 0.0], 0x0e3856, 1.0)], ..Style::default() };
        let ground = Ground::of(chrome, &style);
        assert_eq!(oklab::to_rgba(ground.at(0.0, 0.0)), Rgba::hex(0x0e3856));
        assert_eq!(oklab::to_rgba(ground.at(1.0, 1.0)), chrome.ground);
        // The picture has the same at the same places, within its grain, and is opaque.
        let picture = ground.picture(PICTURE);
        let (wide, high) = (PICTURE.0 as usize + 2, PICTURE.1 as usize + 2);
        assert_eq!(picture.len(), wide * high * 4);
        assert!(picture.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        let last = &picture[picture.len() - 4..];
        let near = |a: u8, b: u8| a.abs_diff(b) <= 1;
        assert!(near(last[0], chrome.ground.b) && near(last[2], chrome.ground.r), "{last:?}");
        assert!(near(picture[0], 0x56) && near(picture[2], 0x0e), "{:?}", &picture[..4]);
    }

    #[test]
    fn a_gradient_runs_the_way_it_says() {
        let stops = vec![Rgba::hex(0x101010), Rgba::hex(0x303030), Rgba::hex(0x202020)];
        for across in [false, true] {
            let fill = Fill::Gradient { across, stops: stops.clone() };
            let style = Style { ground: Some(fill), ..Style::default() };
            let ground = Ground::of(ThemeId::Graphite.chrome(), &style);
            let at = |v: f32| ground.at(if across { v } else { 0.3 }, if across { 0.3 } else { v });
            assert_eq!([0.0, 0.5, 1.0].map(|v| oklab::to_rgba(at(v))), stops[..]);
        }
    }

    #[test]
    fn a_light_words_cannot_be_read_on_is_taken_back() {
        let chrome = ThemeId::Graphite.chrome();
        let kept = |strength: f32, colour: u32| {
            let light = vec![light([0.5, 0.5], colour, strength)];
            light_kept(chrome, &Style { light, ..Style::default() })
        };
        assert_eq!(kept(0.8, 0x14304a), 1.0);
        let bright = kept(1.0, 0xf0f0f0);
        assert!(bright > 0.0 && bright < 0.6, "{bright}");
        // What is left of it does hold.
        assert_eq!(kept(bright, 0xf0f0f0), 1.0);
        assert_eq!(light_kept(chrome, &Style::default()), 1.0);
    }

    #[test]
    fn lines_and_dots_repeat_without_a_seam() {
        let pattern = |kind| Pattern { kind, colour: Rgba::hex(0x112233), pitch: 6.0, width: 1.0 };
        let ink = |rows: &[u8], wide: u32, x: u32, y: u32| rows[((y * wide + x) * 4 + 3) as usize];
        // At one and a half a line is two pixels of nine, all of them alike.
        let lines = printed(&pattern(Print::Lines { turn: 0 }), 1.5);
        let (high, rows) = &lines.tile;
        assert_eq!((lines.wide % 9, high % 9), (0, 0));
        for y in 0..*high {
            assert_eq!(ink(rows, lines.wide, 5, y), if y % 9 < 2 { 255 } else { 0 });
        }
        assert_eq!(&rows[..3], [0x33, 0x22, 0x11]);
        let aslant = printed(&pattern(Print::Lines { turn: 45 }), 1.0);
        let at = |x, y| ink(&aslant.tile.1, aslant.wide, x, y);
        assert_eq!(at(0, 3), at(aslant.wide - 6, 3), "it goes on beside itself");
        assert_eq!(at(3, 0), at(3 + 6, 0));
        // The dots of the head end as the tile's go on.
        let dots = Pattern { width: 5.0, ..pattern(Print::Dots { fade: 60.0 }) };
        let dots = printed(&dots, 1.0);
        let (high, head) = dots.head.as_ref().expect("they get smaller from the top");
        assert_eq!(high % 6, 0);
        let row = |rows: &[u8], y: u32| -> u32 {
            (0..dots.wide).map(|x| u32::from(ink(rows, dots.wide, x, y))).sum()
        };
        assert!(row(head, 0) > row(head, high - 6));
        assert_eq!(row(head, high - 1), row(&dots.tile.1, 5));
    }
}
