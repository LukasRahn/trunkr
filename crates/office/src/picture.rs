//! The scene as the window shows it (`office-page.ts`'s `drawImage` and `office-filter.ts`'s
//! `veilAllBut`): the 1x picture grown to device pixels, each one the scene pixel under it, and
//! under the waiting filter darkened everywhere but the waiting figures. Here and not in the
//! window's code so that it is compiled optimized in a debug build too (the root `Cargo.toml`):
//! it runs for every device pixel at every step and every move of a pan.

use crate::canvas::Canvas;
use crate::scene::SceneHit;

/// How dark the office goes around the figures that wait: `rgba(8, 8, 12, 0.62)`.
const VEIL: (u32, u32) = (0x08080c, 158);

/// The picture's bytes for the GPU (BGRA): `size` device pixels, the one at `(x, y)` the scene
/// pixel at `((x + origin.0) / scale, (y + origin.1) / scale)`, darkened by the veil unless it
/// lies in a `lit` figure.
///
/// Each column maps to one scene column and each row to one scene row, so a row is worked out
/// once per scene row and copied while the zoom repeats it, and within a row a scene pixel once
/// per run: at 3x that is a ninth of the pixels, four times a second and at every move of a pan.
pub fn picture(
    img: &Canvas,
    size: (u32, u32),
    origin: (f32, f32),
    scale: f32,
    lit: Option<&[&SceneHit]>,
) -> Vec<u8> {
    let (sw, sh) = (img.width(), img.height());
    let scene = |v: u32, o: f32, n: usize| (((v as f32 + o) / scale).max(0.0) as usize).min(n - 1);
    let cols: Vec<usize> = (0..size.0).map(|x| scene(x, origin.0, sw)).collect();
    let row = size.0 as usize * 4;
    let mut out = Vec::with_capacity(row * size.1 as usize);
    let mut last_row = None;
    for y in 0..size.1 {
        let sy = scene(y, origin.1, sh);
        if last_row == Some(sy) {
            out.extend_from_within(out.len() - row..);
            continue;
        }
        last_row = Some(sy);
        let mut last: Option<(usize, [u8; 4])> = None;
        for &sx in &cols {
            let bgra = match last {
                Some((at, bgra)) if at == sx => bgra,
                _ => {
                    let rgb = shade(img, sx, sy, lit);
                    let bgra = [rgb as u8, (rgb >> 8) as u8, (rgb >> 16) as u8, 255];
                    last = Some((sx, bgra));
                    bgra
                }
            };
            out.extend_from_slice(&bgra);
        }
    }
    out
}

/// Scene pixel `(sx, sy)`, veiled unless it lies in a `lit` figure.
fn shade(img: &Canvas, sx: usize, sy: usize, lit: Option<&[&SceneHit]>) -> u32 {
    let rgb = img.pixel(sx, sy);
    let Some(lit) = lit else { return rgb };
    let (px, py) = (sx as f32, sy as f32);
    let inside = |h: &&SceneHit| (h.x..h.x + h.w).contains(&px) && (h.y..h.y + h.h).contains(&py);
    if lit.iter().any(inside) { rgb } else { veiled(rgb) }
}

/// A pixel under the waiting filter's veil.
fn veiled(rgb: u32) -> u32 {
    let (veil, a) = VEIL;
    let ch = |shift: u32| {
        let (d, s) = ((rgb >> shift) & 255, (veil >> shift) & 255);
        ((s * a + d * (255 - a) + 127) / 255) << shift
    };
    ch(16) | ch(8) | ch(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::hex;

    #[test]
    fn the_picture_grows_each_scene_pixel_and_veils_all_but_the_waiting() {
        let mut img = Canvas::default();
        img.reset(2, 1, hex(0xffffff));
        img.rect(1.0, 0.0, 1.0, 1.0, hex(0x102030));
        // Twice as big: each scene pixel becomes two, in BGRA.
        let bytes = picture(&img, (4, 1), (0.0, 0.0), 2.0, None);
        let white = [255, 255, 255, 255];
        let dark = [0x30, 0x20, 0x10, 255];
        assert_eq!(bytes, [white, white, dark, dark].concat());
        // Under the filter only the waiting figure's pixels keep their colour.
        let hit = SceneHit { id: "a".into(), x: 1.0, y: 0.0, w: 1.0, h: 1.0 };
        let lit = [&hit];
        let bytes = picture(&img, (2, 1), (0.0, 0.0), 1.0, Some(&lit[..]));
        assert_eq!(bytes[4..], dark);
        assert_eq!(veiled(0xffffff), 0x66_6668);
        assert_eq!(bytes[..4], [0x68, 0x66, 0x66, 255]);
    }

    /// Every device pixel on its own, as the picture was made before the rows were reused.
    fn pixel_by_pixel(
        img: &Canvas,
        size: (u32, u32),
        origin: (f32, f32),
        scale: f32,
        lit: Option<&[&SceneHit]>,
    ) -> Vec<u8> {
        let (sw, sh) = (img.width(), img.height());
        let mut out = Vec::new();
        for y in 0..size.1 {
            for x in 0..size.0 {
                let (fx, fy) = ((x as f32 + origin.0) / scale, (y as f32 + origin.1) / scale);
                let (sx, sy) =
                    ((fx.max(0.0) as usize).min(sw - 1), (fy.max(0.0) as usize).min(sh - 1));
                let rgb = shade(img, sx, sy, lit);
                out.extend_from_slice(&[rgb as u8, (rgb >> 8) as u8, (rgb >> 16) as u8, 255]);
            }
        }
        out
    }

    #[test]
    fn reused_rows_and_runs_give_the_same_picture_as_every_pixel_on_its_own() {
        let mut img = Canvas::default();
        img.reset(23, 17, hex(0x204060));
        for k in 0..23 {
            let (x, y) = (k as f32, (k * 7 % 17) as f32);
            img.rect(x, y, 1.0, 1.0, hex(0x010203 * (k + 1)));
        }
        let hit = SceneHit { id: "a".into(), x: 4.0, y: 3.0, w: 6.0, h: 5.0 };
        let lit = [&hit];
        // Whole and fractional zooms, the picture cut out at a pan, and past the scene's edge.
        for scale in [1.0, 2.0, 3.0, 2.857, 1.37] {
            for origin in [(0.0, 0.0), (5.0, 9.0), (-3.0, -2.0)] {
                for lit in [None, Some(&lit[..])] {
                    let size = ((23.0 * scale) as u32 + 4, (17.0 * scale) as u32 + 3);
                    let reused = picture(&img, size, origin, scale, lit);
                    assert_eq!(reused, pixel_by_pixel(&img, size, origin, scale, lit), "{scale}");
                }
            }
        }
    }
}
