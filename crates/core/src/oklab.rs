//! OKLab: a colour as the eye orders it, so a mix of two passes through no mud and two colours'
//! distance says how far apart they look. The light in a theme's ground is laid in it
//! (`theme_ground`), and the shipped themes are measured in it (`theme_ours`).

use std::sync::LazyLock;

use crate::chrome::Rgba;

/// Lightness (0 to 1) and the two colour axes.
pub type Lab = [f32; 3];

fn linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// The screen's curve from linear light to a channel of 0 to 255, at even steps: a power for every
/// channel of a picture is what makes one slow.
static CURVE: LazyLock<Vec<f32>> = LazyLock::new(|| {
    let at = |v: f32| if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (0..=STEPS + 1).map(|i| 255.0 * at(i as f32 / STEPS as f32)).collect()
});
const STEPS: usize = 4096;

/// Linear light as a channel of 0 to 255, not rounded; to a hundredth of a step.
fn channel(v: f32) -> f32 {
    let at = v.clamp(0.0, 1.0) * STEPS as f32;
    let (i, curve) = (at as usize, &*CURVE);
    curve[i] + (curve[i + 1] - curve[i]) * (at - i as f32)
}

/// `c`'s channels in linear light, its alpha left aside.
pub fn light_of(c: Rgba) -> [f32; 3] {
    [c.r, c.g, c.b].map(|v| linear(f32::from(v) / 255.0))
}

/// Channels of 0 to 1, as a screen takes them.
pub fn of_channels(channels: [f32; 3]) -> Lab {
    of_light(channels.map(linear))
}

/// A colour of linear light.
pub fn of_light([r, g, b]: [f32; 3]) -> Lab {
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

pub fn of(c: Rgba) -> Lab {
    of_light(light_of(c))
}

/// `lab` in linear light; what no screen shows lies outside 0 to 1.
pub fn to_light([lightness, a, b]: Lab) -> [f32; 3] {
    let cube = |v: f32| v * v * v;
    let l = cube(lightness + 0.396_337_78 * a + 0.215_803_76 * b);
    let m = cube(lightness - 0.105_561_346 * a - 0.063_854_17 * b);
    let s = cube(lightness - 0.089_484_18 * a - 1.291_485_5 * b);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

/// The channels of `lab` on a screen, 0 to 255 and not rounded; what no screen shows is cut.
pub fn to_channels(lab: Lab) -> [f32; 3] {
    to_light(lab).map(channel)
}

/// `lab` as the nearest colour a screen shows.
pub fn to_rgba(lab: Lab) -> Rgba {
    let [r, g, b] = to_channels(lab).map(|v| v.round() as u8);
    Rgba { r, g, b, a: 1.0 }
}

/// `share` of the way from `a` to `b`.
pub fn mix(a: Lab, b: Lab, share: f32) -> Lab {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * share)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colour_comes_back_as_it_was() {
        for hex in [0x000000, 0xffffff, 0xff5a36, 0x0e3856, 0x8f4419, 0x00b2ec, 0xf4e361] {
            assert_eq!(to_rgba(of(Rgba::hex(hex))), Rgba::hex(hex), "{hex:06x}");
        }
        // As OKLab's author gives them.
        let white = of(Rgba::hex(0xffffff));
        assert!((white[0] - 1.0).abs() < 1e-3 && white[1].abs() < 1e-3 && white[2].abs() < 1e-3);
        let red = of(Rgba::hex(0xff0000));
        assert!((red[0] - 0.628).abs() < 1e-3 && (red[1] - 0.225).abs() < 1e-3, "{red:?}");
    }
}
