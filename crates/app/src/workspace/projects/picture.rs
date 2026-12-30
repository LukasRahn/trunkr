//! The projects' pictures: the one the user chose, else a logo found in the folder, both read and
//! drawn off the UI thread ([`trunkr_core::project_picture`] says where a logo may lie and what of it
//! is drawn). A chosen one is kept as a small copy in the data folder, on this device alone.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    Context, DevicePixels, Div, FontWeight, PathPromptOptions, RenderImage, SvgRenderer, SvgSize,
    Window, div, prelude::*, px,
};
use image::imageops::{self, FilterType};
use image::{DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, Rgba, RgbaImage};
use sha2::{Digest as _, Sha256};
use trunkr_config::atomic::write_atomic;
use trunkr_core::chrome::tokens;
use trunkr_core::folder_move::Moves;
use trunkr_core::project_picture::{
    self, Ground, JUST_A_LETTER, MAX_ASPECT, MAX_SIDE, ground_of, plain_svg,
};
use trunkr_core::projects::{GitState, Project, listing_key};
use trunkr_git::preflight;
use trunkr_ui::{flash_refused, hsla};

use super::WINDOWS;
use crate::workspace::Workspace;

/// The folder of the chosen pictures in the data folder.
const FOLDER: &str = "project-pictures";
/// A picture as it is drawn has twice the pixels of its place, for screens that show more of them.
const SIDE: u32 = 2 * project_picture::SIDE as u32;
/// How large a logo is that does not fill its place itself.
const INSET: u32 = 32;
/// How large the copy of a chosen one is.
const COPY_SIDE: u32 = 128;
/// What the user may choose: a photo is far larger than any logo.
const CHOSEN_BYTES: u64 = 20 * 1024 * 1024;
const CHOSEN_SIDE: u32 = 8192;

/// What was looked at so far: `None`, that there is nothing to draw, or not yet.
#[derive(Default)]
pub(super) struct Pictures {
    /// By the [`listing_key`] of the project's folder.
    found: HashMap<String, Option<Arc<RenderImage>>>,
    /// By the file's name.
    chosen: HashMap<String, Option<Arc<RenderImage>>>,
}

impl Pictures {
    /// The folders have the names `moves` gives them: their pictures are the same.
    pub(super) fn move_folders(&mut self, moves: &Moves) {
        let found = std::mem::take(&mut self.found).into_iter();
        self.found = found.map(|(key, it)| (listing_key(&moves.now(&key), WINDOWS), it)).collect();
    }
}

/// What a project's picture is.
pub(crate) enum Picture {
    Chosen(Arc<RenderImage>),
    Found(Arc<RenderImage>),
    /// Its letter; `hides`: it has a logo, which the user does not want.
    Letter {
        hides: bool,
    },
}

/// The place of a picture, before what is on it.
pub(crate) fn tile(on: impl IntoElement) -> Div {
    let tile = div().flex().flex_none().items_center().justify_center();
    let tile = tile.size(px(project_picture::SIDE));
    tile.rounded(trunkr_ui::rpx(tokens::RADIUS_XS)).child(on)
}

impl Picture {
    /// It, as every place shows the project `name`.
    pub(crate) fn draw(&self, name: &str) -> Div {
        match self {
            Picture::Chosen(picture) | Picture::Found(picture) => {
                let picture = gpui::img(gpui::ImageSource::Render(picture.clone()));
                let corner = trunkr_ui::rpx(tokens::RADIUS_XS);
                tile(picture.size_full().rounded(corner)).debug_selector(|| "picture".into())
            }
            Picture::Letter { .. } => {
                let (ground, letter) = project_picture::tile(name);
                tile(letter)
                    .bg(hsla(ground))
                    .text_size(px(tokens::UI_FONT_XS))
                    .font_weight(FontWeight::BOLD)
                    .text_color(gpui::white())
            }
        }
    }
}

/// `work` on a stack of its own: a broken picture that brings the decoder down is no picture, and
/// the app runs on.
fn apart<T: Send + 'static>(work: impl FnOnce() -> Option<T> + Send + 'static) -> Option<T> {
    let thread = std::thread::Builder::new().name("picture".into()).stack_size(8 * 1024 * 1024);
    thread.spawn(work).ok()?.join().ok()?
}

/// The pixels of the picture `bytes`, at most `side` px wide and tall. An SVG is drawn as large as
/// it will be kept.
fn decode(bytes: &[u8], side: u32, svg: &SvgRenderer) -> Option<RgbaImage> {
    if let Some(text) = plain_svg(bytes) {
        let svg_side = DevicePixels(COPY_SIDE as i32);
        let parsed = svg.parse_svg(text.as_bytes()).ok()?;
        let drawn = svg.render_parsed(&parsed, SvgSize::Size(gpui::size(svg_side, svg_side)));
        let drawn = drawn.ok()?;
        let size = drawn.size(0);
        let mut pixels = drawn.as_bytes(0)?.to_vec();
        pixels.as_chunks_mut::<4>().0.iter_mut().for_each(|pixel| pixel.swap(0, 2));
        return RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, pixels);
    }
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let known = [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Ico, ImageFormat::WebP];
    if !known.contains(&reader.format()?) {
        return None;
    }
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(side), Some(side));
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if width.max(height) > side {
        return None;
    }
    let turned = decoder.orientation().ok();
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(turned) = turned {
        picture.apply_orientation(turned);
    }
    Some(picture.into_rgba8())
}

/// `picture`, `width` by `height`. What is see-through counts for nothing in it, or the edges would
/// take on the colour that lies unseen under it.
fn resized(mut picture: RgbaImage, width: u32, height: u32) -> RgbaImage {
    for pixel in picture.pixels_mut() {
        let alpha = u16::from(pixel[3]);
        (0..3).for_each(|c| pixel[c] = (u16::from(pixel[c]) * alpha / 255) as u8);
    }
    let mut small = imageops::resize(&picture, width, height, FilterType::CatmullRom);
    for pixel in small.pixels_mut().filter(|pixel| pixel[3] > 0) {
        let alpha = u16::from(pixel[3]);
        (0..3).for_each(|c| pixel[c] = (u16::from(pixel[c]) * 255 / alpha).min(255) as u8);
    }
    small
}

/// `picture` without what is see-through around it, made square: a photo loses its sides, a logo
/// gets room above and below. `None`: nothing is on it, or it is a `word` and none is wanted.
fn squared(picture: &RgbaImage, words: bool) -> Option<RgbaImage> {
    let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, _) in picture.enumerate_pixels().filter(|(_, _, pixel)| pixel[3] > 8) {
        (left, top) = (left.min(x), top.min(y));
        (right, bottom) = (right.max(x + 1), bottom.max(y + 1));
    }
    let (width, height) = (right.checked_sub(left)?, bottom.checked_sub(top)?);
    let (long, short) = (width.max(height), width.min(height));
    if !words && long as f32 > MAX_ASPECT * short as f32 {
        return None;
    }
    let of = |x, y, width, height| imageops::crop_imm(picture, x, y, width, height).to_image();
    let whole = of(left, top, width, height);
    if ground_of(&whole) == Ground::Own {
        let side = short.min(COPY_SIDE);
        let middle = of(left + (width - short) / 2, top + (height - short) / 2, short, short);
        return Some(resized(middle, side, side));
    }
    let side = long.min(COPY_SIDE);
    let to = |length: u32| (length * side / long).max(1);
    let logo = resized(whole, to(width), to(height));
    let mut square = RgbaImage::new(side, side);
    let at = |length: u32| i64::from((side - length) / 2);
    imageops::replace(&mut square, &logo, at(logo.width()), at(logo.height()));
    Some(square)
}

/// The square `picture` as it is drawn, on the ground it needs.
fn laid(picture: RgbaImage) -> Arc<RenderImage> {
    let ground = match ground_of(&picture) {
        Ground::Own => None,
        Ground::White => Some([255; 3]),
        Ground::Dark => Some([Ground::DARK.r, Ground::DARK.g, Ground::DARK.b]),
    };
    let mut drawn = match ground {
        None => resized(picture, SIDE, SIDE),
        Some([r, g, b]) => {
            let mut tile = RgbaImage::from_pixel(SIDE, SIDE, Rgba([r, g, b, 255]));
            let at = i64::from((SIDE - INSET) / 2);
            imageops::overlay(&mut tile, &resized(picture, INSET, INSET), at, at);
            tile
        }
    };
    // As gpui wants them.
    drawn.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Arc::new(RenderImage::new(vec![Frame::new(drawn)]))
}

/// The logo in the folder of a project.
fn logo_in(folder: &Path, svg: &SvgRenderer) -> Option<Arc<RenderImage>> {
    let read = |file: &Path, max| preflight::read(file, max).ok();
    let draw = |bytes: &[u8]| squared(&decode(bytes, MAX_SIDE, svg)?, false);
    project_picture::find(folder, read, draw).map(laid)
}

/// The picture the user chose in `file`, as a small copy.
fn copy_of(file: &Path, svg: &SvgRenderer) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(file).ok()?;
    if !meta.is_file() || meta.len() > CHOSEN_BYTES {
        return None;
    }
    let small = squared(&decode(&std::fs::read(file).ok()?, CHOSEN_SIDE, svg)?, true)?;
    let mut png = Cursor::new(Vec::new());
    small.write_to(&mut png, ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

/// Where the copy `name` is: what the config says is a name of ours or none.
fn kept_at(folder: &Path, name: &str) -> Option<PathBuf> {
    let hash = name.strip_suffix(".png")?;
    let ours = !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_hexdigit());
    ours.then(|| folder.join(name))
}

impl Workspace {
    /// The picture project `project` goes by.
    pub(in crate::workspace) fn picture_of(&self, project: &Project) -> Picture {
        let pictures = &self.projects.pictures;
        let drawn = |all: &HashMap<String, Option<Arc<RenderImage>>>, key: &str| {
            all.get(key).cloned().flatten()
        };
        let chosen = self.projects.kept.picture_of(project);
        let found = || drawn(&pictures.found, &listing_key(&project.folder, WINDOWS));
        match chosen {
            Some(JUST_A_LETTER) => Picture::Letter { hides: found().is_some() },
            // A copy that is gone is as if none had been chosen.
            _ => chosen
                .and_then(|name| drawn(&pictures.chosen, name))
                .map(Picture::Chosen)
                .or_else(|| found().map(Picture::Found))
                .unwrap_or(Picture::Letter { hides: false }),
        }
    }

    /// Whether a logo may be looked for in `project`'s folder: a repository the user trusted, a
    /// folder in one, or one that is in none.
    fn may_look_in(&self, project: &Project) -> bool {
        let key = listing_key(&project.folder, WINDOWS);
        let Some(listing) = self.projects.listings.get(&key).filter(|l| l.error.is_none()) else {
            return false;
        };
        project.server().is_none()
            && match listing.state {
                GitState::Repo => true,
                // git lists a checkout in a repository only once that is trusted. Without an answer
                // of git's nobody knows what the folder is in.
                GitState::Folder if listing.rows.is_empty() => self.projects.watch.is_in_none(&key),
                GitState::Folder => true,
                GitState::Unknown | GitState::Untrusted | GitState::Unsafe => false,
            }
    }

    /// Looks once in a run for the logo of each project it may look in, and for each chosen picture.
    pub(super) fn look_for_pictures(&mut self, cx: &mut Context<Self>) {
        let svg = cx.svg_renderer();
        let folder = crate::config::data_dir(cx).map(|data| data.join(FOLDER));
        for project in &self.projects.built {
            let key = listing_key(&project.folder, WINDOWS);
            if !self.projects.pictures.found.contains_key(&key) && self.may_look_in(project) {
                self.projects.pictures.found.insert(key.clone(), None);
                let (root, svg) = (PathBuf::from(&project.folder), svg.clone());
                Self::draw_later(
                    move || logo_in(&root, &svg),
                    cx,
                    move |pictures, logo| {
                        pictures.found.insert(key, logo);
                    },
                );
            }
            let name = self.projects.kept.picture_of(project).map(str::to_owned);
            let name = name.filter(|name| !self.projects.pictures.chosen.contains_key(name));
            let file = name.as_ref().zip(folder.as_ref());
            if let Some((name, file)) = file.and_then(|(n, f)| Some((n.clone(), kept_at(f, n)?))) {
                self.projects.pictures.chosen.insert(name.clone(), None);
                let svg = svg.clone();
                let draw = move || {
                    let bytes = preflight::read(&file, project_picture::MAX_BYTES).ok()?;
                    Some(laid(squared(&decode(&bytes, MAX_SIDE, &svg)?, true)?))
                };
                Self::draw_later(draw, cx, move |pictures, picture| {
                    pictures.chosen.insert(name, picture);
                });
            }
        }
    }

    fn draw_later(
        draw: impl FnOnce() -> Option<Arc<RenderImage>> + Send + 'static,
        cx: &mut Context<Self>,
        put: impl FnOnce(&mut Pictures, Option<Arc<RenderImage>>) + 'static,
    ) {
        let drawn = cx.background_executor().spawn(async move { apart(draw) });
        cx.spawn(async move |this, cx| {
            let drawn = drawn.await;
            let _ = this.update(cx, |ws, cx| {
                put(&mut ws.projects.pictures, drawn);
                cx.notify();
            });
        })
        .detach();
    }

    /// "Picture…": the picture picked is the project's on this device.
    pub(in crate::workspace) fn pick_project_picture(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use this picture".into()),
        });
        let id = id.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this
                .update_in(cx, |ws, window, cx| ws.take_picture(&id, path, window, cx).detach());
        })
        .detach();
    }

    /// The picture in `file` is project `id`'s from now on, as a small copy.
    fn take_picture(
        &mut self,
        id: &str,
        file: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<()> {
        let svg = cx.svg_renderer();
        let folder = crate::config::data_dir(cx).map(|data| data.join(FOLDER));
        let copied = cx.background_executor().spawn(async move {
            let folder = folder.ok_or("Nowhere to keep it")?;
            let png = apart(move || copy_of(&file, &svg)).ok_or("Not a picture Trunkr can show")?;
            let name = format!("{:x}.png", Sha256::digest(&png));
            let kept = std::fs::create_dir_all(&folder)
                .and_then(|()| write_atomic(&folder.join(&name), &png));
            kept.map(|()| name).map_err(|_| "Could not keep the picture")
        });
        let id = id.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let copied = copied.await;
            let _ = this.update_in(cx, |ws, window, cx| match copied {
                Ok(name) => ws.set_project_picture(&id, Some(name), cx),
                Err(why) => flash_refused(window, cx, why),
            });
        })
    }

    /// Project `id` shows no picture any more, or its own logo again.
    pub(in crate::workspace) fn drop_project_picture(
        &mut self,
        id: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project_of_entry(id) else { return };
        let letter = matches!(self.picture_of(project), Picture::Found(_));
        self.set_project_picture(id, letter.then(|| JUST_A_LETTER.to_owned()), cx);
    }

    fn set_project_picture(&mut self, id: &str, name: Option<String>, cx: &mut Context<Self>) {
        let Some(project) = self.project_of_entry(id).cloned() else { return };
        let was = self.projects.kept.picture_of(&project).map(str::to_owned);
        self.keep(|kept, _| kept.set_picture(&project, name), cx);
        self.look_for_pictures(cx);
        // The copy no project shows any more goes.
        let gone = was.filter(|was| self.projects.kept.pictures.iter().all(|(_, n)| n != was));
        let Some(name) = gone else { return };
        self.projects.pictures.chosen.remove(&name);
        let folder = crate::config::data_dir(cx).map(|data| data.join(FOLDER));
        if let Some(file) = folder.and_then(|folder| kept_at(&folder, &name)) {
            let _ = std::fs::remove_file(file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::projects::tests::{change, folders, repository, window_in};
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;

    const RED: [u8; 4] = [200, 30, 30, 255];
    const LINES: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
        <path d="M2 2h20M2 22h20" fill="none" stroke="#1d4ed8" stroke-width="4"/></svg>"##;

    fn png(width: u32, height: u32, colour: [u8; 4]) -> Vec<u8> {
        let mut png = Cursor::new(Vec::new());
        let picture = RgbaImage::from_pixel(width, height, Rgba(colour));
        picture.write_to(&mut png, ImageFormat::Png).unwrap();
        png.into_inner()
    }

    /// The colour of `picture` at a place in it, in shares of its side.
    fn at(picture: &RenderImage, x: f32, y: f32) -> [u8; 3] {
        let of = |share: f32| (share * SIDE as f32) as usize;
        let from = (of(y) * SIDE as usize + of(x)) * 4;
        let pixel = &picture.as_bytes(0).unwrap()[from..from + 4];
        assert_eq!(pixel[3], 255, "something is behind all of it");
        [pixel[2], pixel[1], pixel[0]]
    }

    /// What fills its place is as it is; lines lie on white, white ones on something dark. A word is no
    /// logo, nor is what is no picture.
    #[test]
    fn a_logo_is_seen_on_its_ground() {
        let svg = SvgRenderer::new(Arc::new(()));
        let of = |file: &str, bytes: &[u8]| {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join(file), bytes).unwrap();
            logo_in(dir.path(), &svg)
        };
        assert_eq!(at(&of("icon.png", &png(64, 64, RED)).unwrap(), 0.02, 0.02), [200, 30, 30]);
        let lines = of("favicon.svg", LINES.as_bytes()).unwrap();
        assert_eq!(at(&lines, 0.5, 0.5), [255; 3]);
        let [red, _, blue] = at(&lines, 0.5, 0.18);
        assert!(blue > 180 && red < 90, "its own colour: {red} {blue}");
        let white = of("favicon.svg", LINES.replace("#1d4ed8", "#fff").as_bytes()).unwrap();
        assert_eq!(at(&white, 0.5, 0.5), [Ground::DARK.r, Ground::DARK.g, Ground::DARK.b]);
        assert!(of("logo.png", &png(200, 50, RED)).is_none(), "a word");
        assert!(of("logo.png", &png(64, 64, [0; 4])).is_none(), "nothing on it");
        assert!(of("logo.png", b"no picture").is_none());
        assert!(of("logo.png", &png(MAX_SIDE + 1, 8, RED)).is_none(), "too large");
    }

    fn picture(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Picture {
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            ws.picture_of(&ws.projects.built[0])
        })
    }

    /// The picture the user chose goes before the logo, as a small copy of the app's own; taken away
    /// the logo is back, and that can be taken away too.
    #[gpui::test]
    fn the_picture_chosen_goes_before_the_logo(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop"]);
        repository(&all, true, cx);
        std::fs::write(root.path().join("shop/logo.png"), png(64, 64, RED)).unwrap();
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": all[0],
            "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window_in(data.path(), entries, vec![], cx);
        let Picture::Found(logo) = picture(&view, cx) else { panic!("its logo is not found") };
        assert_eq!(at(&logo, 0.5, 0.5), [200, 30, 30]);

        let photo = root.path().join("photo.png");
        std::fs::write(&photo, png(600, 400, [20, 140, 60, 255])).unwrap();
        let kept = || {
            let files = std::fs::read_dir(data.path().join(FOLDER)).unwrap();
            files.map(|file| file.unwrap().path()).collect::<Vec<_>>()
        };
        change(&view, cx, |ws, window, cx| {
            ws.take_picture("shop", photo.clone(), window, cx).detach()
        });
        let Picture::Chosen(chosen) = picture(&view, cx) else { panic!("it is not taken") };
        assert_eq!(at(&chosen, 0.5, 0.5), [20, 140, 60]);
        let copies = kept();
        assert_eq!(copies.len(), 1);
        assert_eq!(image::image_dimensions(&copies[0]).unwrap(), (COPY_SIDE, COPY_SIDE));

        let drop = |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
            ws.drop_project_picture("shop", window, cx)
        };
        change(&view, cx, drop);
        assert!(matches!(picture(&view, cx), Picture::Found(_)));
        assert!(kept().is_empty(), "a copy nobody shows is left");
        change(&view, cx, drop);
        assert!(matches!(picture(&view, cx), Picture::Letter { hides: true }));
        change(&view, cx, drop);
        assert!(matches!(picture(&view, cx), Picture::Found(_)));
    }

    /// Nothing is read in a repository the user has not trusted.
    #[gpui::test]
    fn an_untrusted_repository_has_a_letter(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop"]);
        repository(&all, false, cx);
        std::fs::write(root.path().join("shop/logo.png"), png(64, 64, RED)).unwrap();
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": all[0],
            "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window_in(data.path(), entries, vec![], cx);
        assert!(matches!(picture(&view, cx), Picture::Letter { hides: false }));
    }
}
