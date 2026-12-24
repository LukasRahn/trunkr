//! Makes the app's icon files from `assets/brand/icon.svg`: the Windows exe's and the installer's
//! `.ico`, and the picture `ci/macos/dmg.sh` makes the bundle's `.icns` from. Run it when the
//! drawing changes, and commit what it writes:
//!
//!   cargo run --manifest-path ci/icons/Cargo.toml --target-dir target/icons
use std::fs;
use std::io::Cursor;
use std::path::Path;

use image::{ImageFormat, RgbaImage};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree};

/// The drawing's side, and the free edge macOS wants around the shape in it.
const SIDE: f32 = 1024.0;
const MARGIN: f32 = 100.0;
/// The sides Windows asks for: a title bar's and a list's at 100 to 250 %, the taskbar's, and the
/// one Explorer's large pictures are made from.
const ICO_SIDES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let svg = fs::read(root.join("assets/brand/icon.svg")).expect("the brand's icon");
    let tree = Tree::from_data(&svg, &Options::default()).expect("an SVG");

    // Windows gives an icon no free edge: the shape fills it but for its shadow.
    let ico = ico(&ICO_SIDES.map(|side| draw(&tree, side, MARGIN - 16.0)));
    for file in ["crates/app/resources/trunkr.ico", "ci/installer/build/icon.ico"] {
        fs::write(root.join(file), &ico).expect(file);
    }
    let mac = "ci/macos/icon.png";
    fs::write(root.join(mac), png(&draw(&tree, 1024, 0.0))).expect(mac);
}

/// The drawing on `side` × `side` pixels, without `cut` of its units at each edge.
fn draw(tree: &Tree, side: u32, cut: f32) -> RgbaImage {
    let mut map = Pixmap::new(side, side).expect("a side above 0");
    let scale = side as f32 / (SIDE - 2.0 * cut);
    resvg::render(
        tree,
        Transform::from_translate(-cut, -cut).post_scale(scale, scale),
        &mut map.as_mut(),
    );
    let straight = map.pixels().iter().flat_map(|p| {
        let c = p.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    });
    RgbaImage::from_raw(side, side, straight.collect()).expect("four bytes a pixel")
}

fn png(image: &RgbaImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).expect("a PNG in memory");
    out.into_inner()
}

/// An `.ico` of these pictures: each a bitmap, which every reader takes, but the 256 px one a PNG,
/// as Windows' own are.
fn ico(images: &[RgbaImage]) -> Vec<u8> {
    let mut head = vec![0, 0, 1, 0];
    head.extend((images.len() as u16).to_le_bytes());
    let mut data = Vec::new();
    for image in images {
        let side = image.width();
        let picture = if side >= 256 { png(image) } else { bitmap(image) };
        // A side of 256 is written as 0.
        head.extend([side as u8, side as u8, 0, 0, 1, 0, 32, 0]);
        head.extend((picture.len() as u32).to_le_bytes());
        head.extend(((6 + 16 * images.len() + data.len()) as u32).to_le_bytes());
        data.extend(picture);
    }
    head.extend(data);
    head
}

/// A picture as an icon's bitmap: the header with twice the height, the rows from the bottom up in
/// BGRA, then the 1-bit mask, empty: the alpha says what shows.
fn bitmap(image: &RgbaImage) -> Vec<u8> {
    let side = image.width();
    let mut out = Vec::new();
    for field in [40, side, side * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
        out.extend(field.to_le_bytes());
    }
    for row in image.rows().rev() {
        out.extend(row.flat_map(|p| [p[2], p[1], p[0], p[3]]));
    }
    out.resize(out.len() + (side.div_ceil(32) * 4 * side) as usize, 0);
    out
}
