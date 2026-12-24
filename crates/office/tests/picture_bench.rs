//! How long the office's picture takes (#201), printed, not checked:
//! `cargo test --release -p manifold_office --test picture_bench -- --ignored --nocapture`.

use std::hint::black_box;
use std::time::Instant;

use manifold_office::canvas::{Canvas, hex};
use manifold_office::picture::picture;
use manifold_office::scene::SceneHit;

#[test]
#[ignore = "a timing, run on its own in release"]
fn bench_picture() {
    // A scene of a few rooms, grown into a 2000 x 1125 window: a second screen at 1080p and more.
    let mut img = Canvas::default();
    img.reset(700, 450, hex(0x202020));
    for k in 0..400u32 {
        let (x, y) = ((k * 37 % 700) as f32, (k * 53 % 450) as f32);
        img.rect(x, y, 9.0, 7.0, hex(k.wrapping_mul(0x030507) & 0xffffff));
    }
    let hit = SceneHit { id: "a".into(), x: 100.0, y: 80.0, w: 24.0, h: 40.0 };
    let lit = [&hit];
    let window = (2000, 1125);
    let cases = [
        ("fit (2.857x)", window, 2000.0 / 700.0, None),
        ("3x", window, 3.0, None),
        ("3x, waiting filter", window, 3.0, Some(&lit[..])),
        ("1x, the whole scene", (700, 450), 1.0, None),
    ];
    for (name, size, scale, lit) in cases {
        const RUNS: u32 = 20;
        let started = Instant::now();
        for _ in 0..RUNS {
            black_box(picture(&img, size, (0.0, 0.0), scale, lit));
        }
        let ms = started.elapsed().as_secs_f64() * 1000.0 / f64::from(RUNS);
        println!("bench_picture {name}: {ms:.2} ms");
    }
}
