//! The pixel buffer the office scene is drawn into: Electron's offscreen 2D canvas at 1x, with the
//! three things the scene does on it (`fillRect`, a filled path, a stroked line). Polygons are
//! filled without antialiasing (a pixel is in when its centre is): the scene is pixel art, and two
//! floor tiles that share an edge meet without a seam.

/// A colour as the scene writes it: `#rrggbb`, or `rgba(...)` with its own opacity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Col {
    pub rgb: u32,
    pub a: u8,
}

pub const fn hex(rgb: u32) -> Col {
    Col { rgb, a: 255 }
}

/// `rgba(r, g, b, a)`.
pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Col {
    Col { rgb: ((r as u32) << 16) | ((g as u32) << 8) | b as u32, a: (a * 255.0 + 0.5) as u8 }
}

impl Col {
    /// Drawn at `alpha` (the canvas's `globalAlpha`).
    pub fn faded(self, alpha: f32) -> Col {
        Col { a: (f32::from(self.a) * alpha + 0.5) as u8, ..self }
    }
}

/// JavaScript's `Math.round`: halves go up, also below zero.
pub fn js_round(v: f32) -> f32 {
    (v + 0.5).floor()
}

/// An opaque picture, one `0xRRGGBB` per pixel, row by row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Canvas {
    w: usize,
    h: usize,
    px: Vec<u32>,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Canvas {
        Canvas { w, h, px: vec![0; w * h] }
    }

    pub fn width(&self) -> usize {
        self.w
    }

    pub fn height(&self) -> usize {
        self.h
    }

    pub fn pixels(&self) -> &[u32] {
        &self.px
    }

    pub fn pixel(&self, x: usize, y: usize) -> u32 {
        self.px[y * self.w + x]
    }

    /// A new size, cleared to `c`.
    pub fn reset(&mut self, w: usize, h: usize, c: Col) {
        self.w = w;
        self.h = h;
        self.px.clear();
        self.px.resize(w * h, c.rgb);
    }

    fn put(&mut self, x: usize, y: usize, c: Col) {
        let at = y * self.w + x;
        self.px[at] = match c.a {
            255 => c.rgb,
            0 => return,
            a => blend(self.px[at], c.rgb, u32::from(a)),
        };
    }

    /// `fillRect` with the scene's rounding (`Math.round` on each value), cut to the picture.
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Col) {
        let (x, y) = (js_round(x), js_round(y));
        let (x1, y1) = (x + js_round(w), y + js_round(h));
        let clamp = |v: f32, max: usize| v.clamp(0.0, max as f32) as usize;
        let (xa, xb) = (clamp(x, self.w), clamp(x1, self.w));
        for row in clamp(y, self.h)..clamp(y1, self.h) {
            for col in xa..xb {
                self.put(col, row, c);
            }
        }
    }

    /// A filled polygon (nonzero winding, as the canvas fills a path).
    pub fn poly(&mut self, pts: &[(f32, f32)], c: Col) {
        if pts.len() < 3 || c.a == 0 {
            return;
        }
        let lo = pts.iter().map(|p| p.1).fold(f32::MAX, f32::min);
        let hi = pts.iter().map(|p| p.1).fold(f32::MIN, f32::max);
        let first = (lo - 0.5).ceil().max(0.0) as usize;
        let last = ((hi - 0.5).ceil().max(0.0) as usize).min(self.h);
        let mut cuts: Vec<(f32, i32)> = Vec::new();
        for row in first..last {
            let cy = row as f32 + 0.5;
            cuts.clear();
            for (&a, &b) in pts.iter().zip(pts.iter().cycle().skip(1)) {
                if (a.1..b.1).contains(&cy) || (b.1..a.1).contains(&cy) {
                    let t = (cy - a.1) / (b.1 - a.1);
                    cuts.push((a.0 + t * (b.0 - a.0), if b.1 > a.1 { 1 } else { -1 }));
                }
            }
            cuts.sort_by(|a, b| a.0.total_cmp(&b.0));
            let (mut winding, mut from) = (0, 0.0);
            for &(x, dir) in &cuts {
                let before = winding;
                winding += dir;
                if before == 0 && winding != 0 {
                    from = x;
                } else if before != 0 && winding == 0 {
                    self.span(row, from, x, c);
                }
            }
        }
    }

    /// The pixels of `row` whose centres lie in `[x0, x1)`.
    fn span(&mut self, row: usize, x0: f32, x1: f32, c: Col) {
        let a = (x0 - 0.5).ceil().max(0.0) as usize;
        let b = ((x1 - 0.5).ceil().max(0.0) as usize).min(self.w);
        for col in a..b {
            self.put(col, row, c);
        }
    }

    /// A stroked line from `a` to `b`, `width` pixels thick, as the canvas strokes one between
    /// the two points shifted by half a pixel: one pixel wide along a row or a column, a
    /// staircase on the slant.
    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), c: Col, width: u32) {
        let (mut x, mut y) = ((a.0 + 0.5).floor() as i64, (a.1 + 0.5).floor() as i64);
        let (x1, y1) = ((b.0 + 0.5).floor() as i64, (b.1 + 0.5).floor() as i64);
        let (dx, dy) = ((x1 - x).abs(), -(y1 - y).abs());
        let (sx, sy) = (if x < x1 { 1 } else { -1 }, if y < y1 { 1 } else { -1 });
        let mut err = dx + dy;
        let half = i64::from(width / 2);
        loop {
            for oy in 0..i64::from(width) {
                for ox in 0..i64::from(width) {
                    let (px, py) = (x + ox - half, y + oy - half);
                    if px >= 0 && py >= 0 && (px as usize) < self.w && (py as usize) < self.h {
                        self.put(px as usize, py as usize, c);
                    }
                }
            }
            if x == x1 && y == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }

    /// A polygon's outline, closed.
    pub fn outline(&mut self, pts: &[(f32, f32)], c: Col, width: u32) {
        for (&a, &b) in pts.iter().zip(pts.iter().cycle().skip(1)) {
            self.line(a, b, c, width);
        }
    }
}

/// `src` at opacity `a` (of 255) over `dst`.
fn blend(dst: u32, src: u32, a: u32) -> u32 {
    let ch = |shift: u32| {
        let (d, s) = ((dst >> shift) & 255, (src >> shift) & 255);
        ((s * a + d * (255 - a) + 127) / 255) << shift
    };
    ch(16) | ch(8) | ch(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rect_rounds_like_the_canvas_and_stays_inside() {
        let mut c = Canvas::new(4, 3);
        c.rect(0.5, -1.0, 2.4, 2.0, hex(0xffffff));
        // x 0.5 rounds up to 1, width 2.4 to 2: columns 1 and 2 of row 0 only.
        let all = (0..3).flat_map(|y| (0..4).map(move |x| (x, y)));
        let lit: Vec<(usize, usize)> = all.filter(|&(x, y)| c.pixel(x, y) != 0).collect();
        assert_eq!(lit, [(1, 0), (2, 0)]);
    }

    #[test]
    fn two_tiles_sharing_an_edge_leave_no_gap_and_no_overlap() {
        let mut c = Canvas::new(8, 8);
        c.poly(&[(0.0, 0.0), (4.0, 4.0), (0.0, 8.0)], rgba(255, 0, 0, 0.5));
        c.poly(&[(0.0, 0.0), (8.0, 0.0), (4.0, 4.0)], rgba(255, 0, 0, 0.5));
        c.poly(&[(4.0, 4.0), (8.0, 0.0), (8.0, 8.0), (0.0, 8.0)], rgba(255, 0, 0, 0.5));
        // Every pixel was covered exactly once: half red over black everywhere.
        assert!(c.pixels().iter().all(|&p| p == 0x80_0000), "{:x?}", c.pixels());
    }

    #[test]
    fn opacity_blends_over_what_is_there() {
        let mut c = Canvas::new(1, 1);
        c.reset(1, 1, hex(0x000000));
        c.rect(0.0, 0.0, 1.0, 1.0, rgba(255, 255, 255, 0.5));
        assert_eq!(c.pixel(0, 0), 0x80_8080);
        c.rect(0.0, 0.0, 1.0, 1.0, hex(0x123456).faded(0.0));
        assert_eq!(c.pixel(0, 0), 0x80_8080);
    }

    #[test]
    fn a_slanted_line_is_a_two_to_one_staircase() {
        let mut c = Canvas::new(5, 3);
        c.line((0.0, 0.0), (4.0, 2.0), hex(1), 1);
        let rows: Vec<String> = (0..3)
            .map(|y| (0..5).map(|x| if c.pixel(x, y) == 1 { '#' } else { '.' }).collect())
            .collect();
        assert_eq!(rows, ["#....", ".##..", "...##"]);
    }
}
