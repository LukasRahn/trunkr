//! The minimum contrast between text and its background (`minimumContrastRatio: 4.5` in Electron's
//! terminal), as xterm.js computes it (`src/common/Color.ts` and `RendererUtils.ts` of
//! `@xterm/xterm` 6.0.0, the version Electron ships): WCAG relative luminance, and a foreground
//! stepped 10% at a time toward black or white until the ratio is met. xterm asks dim text for
//! half the ratio (`ratio / 2`), so it stays apart from normal text; the pane has to ask the
//! same.

use crate::palette::Rgb;

/// The ratio Electron's panes ask for.
pub const MINIMUM_CONTRAST_RATIO: f64 = 4.5;

/// WCAG relative luminance, as xterm computes it.
pub fn relative_luminance(c: Rgb) -> f64 {
    let channel = |v: u8| f64::from_bits(LINEAR[usize::from(v)]);
    channel(c.r) * 0.2126 + channel(c.g) * 0.7152 + channel(c.b) * 0.0722
}

/// Each channel value in linear light: `v / 255 / 12.92` up to 0.03928, else
/// `((v / 255 + 0.055) / 1.055) ^ 2.4`, as Electron 43's V8 computes it (bits; made with
/// `ELECTRON_RUN_AS_NODE=1 electron.exe`). The last bit of `pow` is the engine's: Rust's `powf`
/// (MSVC) differs from Electron 43 in 1 of the 256 values, Node 22's `Math.pow` in 33. That can
/// tip a contrast decision only on its threshold, never for 4.5 or 2.25 (checked over every
/// colour pair), but the table keeps it exact. `linear_table_is_the_formula` checks each entry
/// against the formula to the last few bits.
const LINEAR: [u64; 256] = [
    0x0000000000000000,
    0x3f33e45677c176f7,
    0x3f43e45677c176f7,
    0x3f4dd681b3a23272,
    0x3f53e45677c176f7,
    0x3f58dd6c15b1d4b4,
    0x3f5dd681b3a23272,
    0x3f6167cba8c94818,
    0x3f63e45677c176f7,
    0x3f6660e146b9a5d5,
    0x3f68dd6c15b1d4b4,
    0x3f6b6a31b5259c99,
    0x3f6e1e31d70c99dd,
    0x3f707c38bf8583a9,
    0x3f71fcc2beed6421,
    0x3f7390ffaf95e279,
    0x3f753936cc7bc928,
    0x3f76f5addb50c915,
    0x3f78c6a94031b561,
    0x3f7aac6c0fb97351,
    0x3f7ca7381f9f602b,
    0x3f7eb74e160978d0,
    0x3f806e76bbda92b8,
    0x3f818c2a5a8a8044,
    0x3f82b4e09b3f0ae3,
    0x3f83e8b7b3bde965,
    0x3f8527cd60af8b85,
    0x3f86723eea8d3709,
    0x3f87c8292a3db6b3,
    0x3f8929a88d67b521,
    0x3f8a96d91a8016bd,
    0x3f8c0fd67499fab6,
    0x3f8d94bbdefd740e,
    0x3f8f25a44089883f,
    0x3f9061551372c694,
    0x3f9135f3e4c2cce2,
    0x3f9210bb8642b172,
    0x3f92f1b8c1ae46bd,
    0x3f93d8f839b79c0b,
    0x3f94c6866b3e9fa4,
    0x3f95ba6fae794313,
    0x3f96b4c0380d2def,
    0x3f97b5841a1bf3ac,
    0x3f98bcc74542addb,
    0x3f99ca95898dc8b5,
    0x3f9adefa9761c020,
    0x3f9bfa0200597bd9,
    0x3f9d1bb7381aec1f,
    0x3f9e442595227bca,
    0x3f9f73585185e1b5,
    0x3fa054ad45d76878,
    0x3fa0f31ba386ff26,
    0x3fa194fcb663747b,
    0x3fa23a55e62a662a,
    0x3fa2e32c8e148d11,
    0x3fa38f85fd21eacf,
    0x3fa43f67766310ff,
    0x3fa4f2d6313fa8d0,
    0x3fa5a9d759ba5ed0,
    0x3fa6647010b254ee,
    0x3fa722a56c2239ee,
    0x3fa7e47c775d2427,
    0x3fa8a9fa33494b07,
    0x3fa973239698b9cc,
    0x3faa3ffd8e001389,
    0x3fab108cfc6b7fbc,
    0x3fabe4d6bb31d522,
    0x3facbcdf9a4616f2,
    0x3fad98ac60675833,
    0x3fae7841cb4f16df,
    0x3faf5ba48fde2048,
    0x3fb0216cad240765,
    0x3fb096f2671eb815,
    0x3fb10e65c38a5192,
    0x3fb187c90bf8bce2,
    0x3fb2031e85f5d6da,
    0x3fb28068731a1952,
    0x3fb2ffa9111cb94b,
    0x3fb380e299e53f92,
    0x3fb40417439ca10f,
    0x3fb4894940bddbfb,
    0x3fb5107ac0261e59,
    0x3fb599aded247aac,
    0x3fb624e4ef892ed4,
    0x3fb6b221ebb4817e,
    0x3fb7416702a539d1,
    0x3fb7d2b65206b527,
    0x3fb86611f43e9e6a,
    0x3fb8fb7c007a4a70,
    0x3fb992f68abbbc89,
    0x3fba2c83a3e6566d,
    0x3fbac82559cb3644,
    0x3fbb65ddb7354604,
    0x3fbc05aec3f4fe5e,
    0x3fbca79a84ebe030,
    0x3fbd4ba2fc17a6a5,
    0x3fbdf1ca289d34b8,
    0x3fbe9a1206d34003,
    0x3fbf447c904cbb4e,
    0x3fbff10bbbe302c2,
    0x3fc04fe0bedfe5f1,
    0x3fc0a84fe3b36d8f,
    0x3fc101d443dfc06f,
    0x3fc15c6ed58eefdf,
    0x3fc1b8208da5fef0,
    0x3fc214ea5fc9514a,
    0x3fc272cd3e610123,
    0x3fc2d1ca1a9d1cfb,
    0x3fc331e1e479cdf5,
    0x3fc393158ac3674e,
    0x3fc3f565fb1a5fd5,
    0x3fc458d421f735df,
    0x3fc4bd60eaae3e73,
    0x3fc5230d3f736034,
    0x3fc589da095dbaa1,
    0x3fc5f1c8306b3a3c,
    0x3fc65ad89b841a2b,
    0x3fc6c50c307e53bf,
    0x3fc73063d420fc80,
    0x3fc79ce06a279303,
    0x3fc80a82d5453b5d,
    0x3fc8794bf727eb3f,
    0x3fc8e93cb07b8679,
    0x3fc95a55e0ecec0b,
    0x3fc9cc98672cf47e,
    0x3fca400520f3619c,
    0x3fcab49ceb01c003,
    0x3fcb2a60a1263b0a,
    0x3fcba1511e3e632d,
    0x3fcc196f3c39e76f,
    0x3fcc92bbd41d41fe,
    0x3fcd0d37be045851,
    0x3fcd88e3d1250f68,
    0x3fce05c0e3d1d3e0,
    0x3fce83cfcb7c16f0,
    0x3fcf03115cb6bfd3,
    0x3fcf83866b38924d,
    0x3fd00297e4ef4553,
    0x3fd044072557177a,
    0x3fd086115f6beb3a,
    0x3fd0c8b6fb5c735e,
    0x3fd10bf860ef039a,
    0x3fd14fd5f782a5a6,
    0x3fd1945026102997,
    0x3fd1d967532b31b1,
    0x3fd21f1be50339e7,
    0x3fd2656e41649ae3,
    0x3fd2ac5ecdb988f8,
    0x3fd2f3edef0b0ed8,
    0x3fd33c1c0a020438,
    0x3fd384e982e800b1,
    0x3fd3ce56bda84a81,
    0x3fd418641dd0c1bc,
    0x3fd463120692c7af,
    0x3fd4ae60dac4229d,
    0x3fd4fa50fcdfde15,
    0x3fd546e2cf0727a9,
    0x3fd59416b3022858,
    0x3fd5e1ed0a40daab,
    0x3fd6306635dbdd7b,
    0x3fd67f82969543a2,
    0x3fd6cf428cd96079,
    0x3fd71fa678bf915d,
    0x3fd770aeba0b042a,
    0x3fd7c25bb02b7ac5,
    0x3fd814adba3e0bd9,
    0x3fd867a5370de0b1,
    0x3fd8bb428514f067,
    0x3fd90f86027cb84e,
    0x3fd964700d1ef1b1,
    0x3fd9ba0102864521,
    0x3fda10393feefafd,
    0x3fda67192247a9be,
    0x3fdabea10631e195,
    0x3fdb16d14802d5ca,
    0x3fdb6faa43c403bb,
    0x3fdbc92c5533d785,
    0x3fdc2357d7c64e5d,
    0x3fdc7e2d26a596de,
    0x3fdcd9ac9cb2aef2,
    0x3fdd35d69485ffc5,
    0x3fdd92ab686ff782,
    0x3fddf02b7279a10d,
    0x3fde4e570c6539c5,
    0x3fdead2e8faec526,
    0x3fdf0cb2558c9ea4,
    0x3fdf6ce2b6f00983,
    0x3fdfcdc00c85bec2,
    0x3fe017a5575b3cb2,
    0x3fe048c17ad3c04b,
    0x3fe07a349c9d9837,
    0x3fe0abfee888c050,
    0x3fe0de208a4444c8,
    0x3fe11099ad5e83eb,
    0x3fe1436a7d456eef,
    0x3fe176932546ca12,
    0x3fe1aa13d0906bda,
    0x3fe1ddecaa307b85,
    0x3fe2121ddd15aece,
    0x3fe246a7940f86d1,
    0x3fe27b89f9ce8c4b,
    0x3fe2b0c538e48b07,
    0x3fe2e6597bc4cca0,
    0x3fe31c46ecc4528d,
    0x3fe3528db61a0f73,
    0x3fe3892e01df1fcc,
    0x3fe3c027fa0f01eb,
    0x3fe3f77bc887cd3b,
    0x3fe42f29970a68f8,
    0x3fe467318f3ac22d,
    0x3fe49f93daa00113,
    0x3fe4d850a2a4bde1,
    0x3fe51168109734e5,
    0x3fe54ada4da97a1b,
    0x3fe584a782f1ac23,
    0x3fe5becfd96a2698,
    0x3fe5f95379f1b3ed,
    0x3fe634328d4bbe97,
    0x3fe66f6d3c2081cf,
    0x3fe6ab03aefd39aa,
    0x3fe6e6f60e5452b1,
    0x3fe72344827d98f6,
    0x3fe75fef33b6669b,
    0x3fe79cf64a21d1e2,
    0x3fe7da59edc8dab0,
    0x3fe8181a469a9787,
    0x3fe856377c6c6224,
    0x3fe894b1b6fa0377,
    0x3fe8d3891de5df49,
    0x3fe912bdd8b91f45,
    0x3fe952500ee3dda5,
    0x3fe9923fe7bd4f67,
    0x3fe9d28d8a83edfc,
    0x3fea13391e5da09f,
    0x3fea5442ca57e52e,
    0x3fea95aab567f88f,
    0x3fead771066afec2,
    0x3feb1995e4262a69,
    0x3feb5c197546e3f8,
    0x3feb9efbe062f086,
    0x3febe23d4bf8981b,
    0x3fec25ddde6ecbbb,
    0x3fec69ddbe154af1,
    0x3fecae3d1124c90b,
    0x3fecf2fbfdbf11f1,
    0x3fed381aa9ef2e82,
    0x3fed7d993ba988d4,
    0x3fedc377d8cc0fd5,
    0x3fee09b6a71e5aa6,
    0x3fee5055cc51cbb4,
    0x3fee97556e01b351,
    0x3feedeb5b1b37216,
    0x3fef2676bcd69ade,
    0x3fef6e98b4c51466,
    0x3fefb71bbec33ab2,
    0x3ff0000000000000,
];

/// WCAG contrast ratio of two luminances, either order.
pub fn contrast_ratio(l1: f64, l2: f64) -> f64 {
    if l1 < l2 { (l2 + 0.05) / (l1 + 0.05) } else { (l1 + 0.05) / (l2 + 0.05) }
}

/// The foreground to draw `fg` with on `bg` so the contrast is at least `ratio`; `None` when `fg`
/// already has it. Darker text gets darker first, lighter text lighter; when one end (black,
/// white) is not enough, the other direction is tried and the better of the two is taken.
pub fn ensure_contrast_ratio(bg: Rgb, fg: Rgb, ratio: f64) -> Option<Rgb> {
    let bg_l = relative_luminance(bg);
    let fg_l = relative_luminance(fg);
    // xterm's comparisons as written (`cr < ratio`): a NaN ratio then changes nothing.
    if contrast_ratio(bg_l, fg_l) < ratio {
        let ratio_of = |c: Rgb| contrast_ratio(bg_l, relative_luminance(c));
        type Step = fn(Rgb, Rgb, f64) -> Rgb;
        let (first, second): (Step, Step) = if fg_l < bg_l {
            (reduce_luminance, increase_luminance)
        } else {
            (increase_luminance, reduce_luminance)
        };
        let a = first(bg, fg, ratio);
        if ratio_of(a) < ratio {
            let b = second(bg, fg, ratio);
            return Some(if ratio_of(a) > ratio_of(b) { a } else { b });
        }
        return Some(a);
    }
    None
}

fn reduce_luminance(bg: Rgb, fg: Rgb, ratio: f64) -> Rgb {
    let bg_l = relative_luminance(bg);
    let mut c = fg;
    while contrast_ratio(relative_luminance(c), bg_l) < ratio && (c.r > 0 || c.g > 0 || c.b > 0) {
        let step = |v: u8| v - (f64::from(v) * 0.1).ceil() as u8;
        c = Rgb { r: step(c.r), g: step(c.g), b: step(c.b) };
    }
    c
}

fn increase_luminance(bg: Rgb, fg: Rgb, ratio: f64) -> Rgb {
    let bg_l = relative_luminance(bg);
    let mut c = fg;
    while contrast_ratio(relative_luminance(c), bg_l) < ratio
        && (c.r < 255 || c.g < 255 || c.b < 255)
    {
        let step = |v: u8| (f64::from(v) + (f64::from(255 - v) * 0.1).ceil()).min(255.0) as u8;
        c = Rgb { r: step(c.r), g: step(c.g), b: step(c.b) };
    }
    c
}

/// Glyphs xterm draws as background, never adjusted for contrast: Powerline symbols
/// (U+E0A4–U+E0D6) and box drawing and block elements (U+2500–U+259F).
pub fn treat_glyph_as_background_color(codepoint: u32) -> bool {
    (0xe0a4..=0xe0d6).contains(&codepoint) || (0x2500..=0x259f).contains(&codepoint)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rgb(hex: u32) -> Rgb {
        Rgb { r: (hex >> 16) as u8, g: (hex >> 8) as u8, b: hex as u8 }
    }

    #[test]
    fn linear_table_is_the_formula() {
        for (v, bits) in LINEAR.iter().enumerate() {
            let s = v as f64 / 255.0;
            let formula = if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) };
            let table = f64::from_bits(*bits);
            assert!((table - formula).abs() <= formula * 1e-15, "{v}: {table} vs {formula}");
        }
    }

    #[test]
    fn enough_contrast_is_left_alone() {
        assert_eq!(ensure_contrast_ratio(rgb(0x000000), rgb(0xffffff), 4.5), None);
        assert!((contrast_ratio(1.0, 0.0) - 21.0).abs() < 1e-12);
    }

    #[test]
    fn dim_text_on_dark_gets_lighter_and_meets_the_ratio() {
        let bg = rgb(0x1a1a1a);
        let fixed = ensure_contrast_ratio(bg, rgb(0x3a3a3a), 4.5).unwrap();
        assert!(contrast_ratio(relative_luminance(bg), relative_luminance(fixed)) >= 4.5);
        assert!(fixed.r > 0x3a);
    }

    #[test]
    fn powerline_and_box_glyphs_are_background() {
        assert!(treat_glyph_as_background_color(0xe0b0));
        assert!(treat_glyph_as_background_color(0x2588));
        assert!(!treat_glyph_as_background_color('a' as u32));
    }
}
