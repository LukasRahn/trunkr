//! The small pictures in the list of all pages: the top of each page, as it looks in the theme that
//! shows. They lie in a folder of their own beside the pages', one for each page, so the list has
//! them at once the next time. One that is not there yet is taken out of sight
//! ([`crate::browser_pane::shot`]), one after the other and only while its tile shows; until then
//! the one in the theme before stands in. They go with their page.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext as _, AsyncWindowContext, Context, Global, RenderImage, Task, WeakEntity,
    Window,
};
use image::{ImageFormat, RgbaImage, imageops};
use trunkr_chat::page;
use trunkr_chat::pages::Pages;
use trunkr_core::chrome::ChromeTheme;
use trunkr_ui::{chrome, mono_font, ui_font};

use crate::browser_pane::shot;
use crate::page_store::{FOLDER as PAGES, dress_unseen};

/// The pictures' folder, below the data folder.
pub(crate) const FOLDER: &str = "chat-page-tiles";
/// A picture's size in the window's own measure, as a tile of a card of full width shows it, and how
/// large the page is in it: about half of what it is in a chat.
pub(crate) const WIDE: f32 = 284.0;
pub(crate) const HIGH: f32 = 176.0;
const ZOOM: f32 = 0.5;
/// It is taken so many times as large: made smaller it is sharper than the engine draws such small
/// letters.
const FINE: f32 = 2.0;
/// What is larger is no picture of ours.
const MAX_FILE: u64 = 4 << 20;
/// So many are kept in memory beside those that show.
const KEPT: usize = 48;

/// The look the pages have in the theme that shows, as a style sheet.
pub(crate) fn css(cx: &App) -> String {
    page::look(chrome(cx), ui_font(), mono_font())
}

/// What a tile shows of its page.
#[derive(Clone)]
pub(crate) enum Shows {
    /// Its picture is on its way.
    Waits,
    /// It, how high it is for its width, and when it came.
    Here(Arc<RenderImage>, f32, Instant),
    /// There is none.
    Bare,
}

enum State {
    /// The folder is being looked at.
    Reads,
    /// It is to be taken.
    Wanted,
    /// It is as it should be. Without an image there is nothing to see on it.
    Done,
    /// It did not come.
    Failed,
}

struct Tile {
    image: Option<(Arc<RenderImage>, f32, Instant)>,
    state: State,
    /// When it was last shown, by the clock of [`Tiles`].
    at: u64,
}

/// The look the pictures are to have.
#[derive(Clone)]
struct Look {
    theme: ChromeTheme,
    fonts: [&'static str; 2],
    scale: f32,
    css: Arc<str>,
    /// In a picture's name.
    sum: String,
}

/// Those that did not come in this run: none is tried twice in one look, as each may take its time.
#[derive(Default)]
struct Failed(HashSet<String>);

impl Global for Failed {}

/// The pictures of the list that is open.
pub(crate) struct Tiles {
    data: Option<PathBuf>,
    all: HashMap<String, Tile>,
    look: Option<Look>,
    /// The files of the tiles that show, the first one first.
    sight: Vec<String>,
    clock: u64,
    work: Option<Task<()>>,
}

impl Tiles {
    pub fn new(cx: &mut Context<Self>) -> Tiles {
        cx.on_release(|this, cx| {
            let images = this.all.drain().filter_map(|(_, tile)| tile.image);
            free(images.map(|(image, ..)| image).collect(), cx);
        })
        .detach();
        let data = crate::config::data_dir(cx);
        Tiles { data, all: HashMap::new(), look: None, sight: Vec::new(), clock: 0, work: None }
    }

    /// What shows of the page in `file`.
    pub fn of(&self, file: &str) -> Shows {
        let Some(tile) = self.all.get(file) else { return Shows::Waits };
        match (&tile.image, &tile.state) {
            (Some((image, high, came)), _) => Shows::Here(image.clone(), *high, *came),
            (None, State::Failed | State::Done) => Shows::Bare,
            (None, State::Wanted) if !shot::TAKES => Shows::Bare,
            (None, _) => Shows::Waits,
        }
    }

    /// The tiles of `files` are the ones that show now.
    pub fn show(&mut self, files: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.dress(window, cx);
        self.clock += 1;
        for file in &files {
            match self.all.get_mut(file) {
                Some(tile) => tile.at = self.clock,
                None => {
                    let tile = Tile { image: None, state: State::Reads, at: self.clock };
                    self.all.insert(file.clone(), tile);
                    self.read(file, window, cx);
                }
            }
        }
        self.sight = files;
        self.sweep(cx);
        self.work_on(window, cx);
    }

    /// Another theme, font or screen: all are to be taken anew, and what there is stands in.
    fn dress(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (theme, fonts) = (*chrome(cx), [ui_font(), mono_font()]);
        let scale = window.scale_factor();
        let same = |l: &Look| l.theme == theme && l.fonts == fonts && l.scale == scale;
        if self.look.as_ref().is_some_and(same) {
            return;
        }
        let css = css(cx);
        // What the picture's look depends on.
        let all = format!("{css}\n{WIDE} {HIGH} {ZOOM} {scale}");
        let sum = page::file_name("look", &all);
        let sum = page::sum_in(&sum).unwrap_or_default().to_owned();
        self.look = Some(Look { theme, fonts, scale, css: css.into(), sum });
        let files: Vec<String> = self.all.keys().cloned().collect();
        for file in files {
            self.all.get_mut(&file).expect("it is one of them").state = State::Reads;
            self.read(&file, window, cx);
        }
    }

    /// Looks for the picture of `file` in the folder.
    fn read(&self, file: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((data, look)) = self.data.clone().zip(self.look.clone()) else { return };
        let (Some(sum), file) = (page::sum_in(file).map(str::to_owned), file.to_owned()) else {
            return;
        };
        let its = look.sum.clone();
        let read = cx.background_spawn(async move { read(&data.join(FOLDER), &sum, &its) });
        cx.spawn_in(window, async move |this, cx| {
            let (picture, done) = read.await;
            let image = cx.background_spawn(async move { picture.and_then(drawn) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.look.as_ref().is_none_or(|now| now.sum != look.sum) {
                    return;
                }
                let failed = cx.default_global::<Failed>().0.contains(&name_of(&file, &look.sum));
                let state = match () {
                    _ if done => State::Done,
                    _ if failed => State::Failed,
                    _ => State::Wanted,
                };
                this.set(&file, image, state, cx);
                this.work_on(window, cx);
            });
        })
        .detach();
    }

    fn set(
        &mut self,
        file: &str,
        image: Option<(Arc<RenderImage>, f32)>,
        state: State,
        cx: &mut Context<Self>,
    ) {
        let now = cx.background_executor().now();
        let Some(tile) = self.all.get_mut(file) else { return };
        tile.state = state;
        if image.is_none() && matches!(tile.state, State::Done) {
            free(tile.image.take().into_iter().map(|(image, ..)| image).collect(), cx);
        } else if let Some((image, high)) = image {
            // Only the first one fades in: another look of it takes its place at once.
            let came = tile.image.as_ref().map_or(now, |(_, _, came)| *came);
            let old = tile.image.replace((image, high, came));
            free(old.into_iter().map(|(image, ..)| image).collect(), cx);
        }
        cx.notify();
    }

    /// Frees what showed longest ago while there is too much of it.
    fn sweep(&mut self, cx: &mut Context<Self>) {
        let mut old: Vec<(u64, String)> = self.all.iter().map(|(f, t)| (t.at, f.clone())).collect();
        old.retain(|(at, _)| *at < self.clock);
        old.sort_unstable();
        let over = old.len().saturating_sub(KEPT);
        let gone = old.into_iter().take(over).filter_map(|(_, file)| self.all.remove(&file)?.image);
        free(gone.map(|(image, ..)| image).collect(), cx);
    }

    /// The first that shows and is to be taken.
    fn next(&self) -> Option<String> {
        let wanted =
            |file: &&String| matches!(self.all.get(*file), Some(Tile { state: State::Wanted, .. }));
        self.sight.iter().find(wanted).cloned()
    }

    /// Takes one picture after the other for as long as tiles show that wait for theirs.
    fn work_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !shot::TAKES || self.work.is_some() || self.next().is_none() {
            return;
        }
        self.work = Some(cx.spawn_in(window, async move |this, cx| {
            while take_next(&this, cx).await.is_some() {}
            let _ = this.update(cx, |this, _| this.work = None);
        }));
    }
}

/// Takes the picture that is next. `None`: there is none to take, or nobody wants them any more.
async fn take_next(this: &WeakEntity<Tiles>, cx: &mut AsyncWindowContext) -> Option<()> {
    let turn = shot::turn(cx).await?;
    // Only now: what shows may be another tile since.
    let (file, data, look) = this
        .read_with(cx, |this, _| Some((this.next()?, this.data.clone()?, this.look.clone()?)))
        .ok()??;
    let (page, css) = (data.join(PAGES).join(&file), look.css.clone());
    let dressed = page.clone();
    let there = cx.background_spawn(async move { dress_unseen(&dressed, &css) }).await;
    let shot = match there {
        Ok(()) => shot::take(turn, page, WIDE * FINE, ZOOM * FINE, cx).await.ok(),
        Err(_) => None,
    };
    let (sum, its, scale) = (page::sum_in(&file)?.to_owned(), look.sum.clone(), look.scale);
    let image = cx
        .background_spawn(async move {
            let picture = fine(top_of(&shot?.png)?, scale);
            let _ = write(&data.join(FOLDER), &sum, &its, &picture)
                .inspect_err(|e| log::warn!("a page's small picture: {e}"));
            Some(drawn(picture))
        })
        .await;
    this.update(cx, |this, cx| {
        let (failed, name) = (image.is_none(), name_of(&file, &look.sum));
        if failed {
            cx.default_global::<Failed>().0.insert(name);
        }
        // In another theme it is still to be taken.
        if this.look.as_ref().is_some_and(|now| now.sum == look.sum) {
            let state = if failed { State::Failed } else { State::Done };
            this.set(&file, image.flatten(), state, cx);
        }
    })
    .ok()
}

/// Frees what a window has of `images`: gpui keeps it for the run.
fn free(images: Vec<Arc<RenderImage>>, cx: &mut App) {
    if !images.is_empty() {
        cx.defer(move |cx| images.into_iter().for_each(|image| cx.drop_image(image, None)));
    }
}

/// What the picture of the page in `file` is called in the look `look`.
fn name_of(file: &str, look: &str) -> String {
    format!("{}-{look}.png", page::sum_in(file).unwrap_or_default())
}

/// The sum of its page in a picture's name; `None`: it is none of ours.
fn page_in(name: &str) -> Option<&str> {
    let (sum, look) = name.strip_suffix(".png")?.split_once('-')?;
    let is = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_hexdigit());
    (is(sum) && is(look)).then_some(sum)
}

/// The top of a page's picture, as high as a tile shows it.
fn top_of(png: &[u8]) -> Option<RgbaImage> {
    let all = image::load_from_memory_with_format(png, ImageFormat::Png).ok()?.into_rgba8();
    let high = (all.width() as f32 * HIGH / WIDE).round() as u32;
    let high = high.min(all.height());
    (high > 0).then(|| imageops::crop_imm(&all, 0, 0, all.width(), high).to_image())
}

/// `picture`, which was taken larger, as large as a tile shows it on a screen of this scale.
fn fine(picture: RgbaImage, scale: f32) -> RgbaImage {
    let wide = (WIDE * scale).round() as u32;
    if picture.width() <= wide {
        return picture;
    }
    let high = (picture.height() as f32 * wide as f32 / picture.width() as f32).round() as u32;
    imageops::resize(&picture, wide, high.max(1), imageops::FilterType::CatmullRom)
}

/// `picture` as gpui draws it, and how high it is for its width. `None`: there is nothing on it.
fn drawn(mut picture: RgbaImage) -> Option<(Arc<RenderImage>, f32)> {
    let first = *picture.pixels().next()?;
    if picture.pixels().all(|pixel| *pixel == first) {
        return None;
    }
    let high = picture.height() as f32 / picture.width().max(1) as f32;
    // As gpui wants them.
    picture.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Some((Arc::new(RenderImage::new(vec![image::Frame::new(picture)])), high))
}

/// The picture of the page with this sum, and whether it has the look `look`: else it is one that
/// stands in. Reads the disk.
fn read(folder: &Path, sum: &str, look: &str) -> (Option<RgbaImage>, bool) {
    let picture = |file: &Path| {
        let small = std::fs::metadata(file).is_ok_and(|meta| meta.len() <= MAX_FILE);
        let png = small.then(|| std::fs::read(file).ok()).flatten()?;
        top_of(&png)
    };
    if let Some(picture) = picture(&folder.join(format!("{sum}-{look}.png"))) {
        return (Some(picture), true);
    }
    let all = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let its = |file: &std::fs::DirEntry| {
        file.file_name().to_str().and_then(page_in).is_some_and(|its| its == sum)
    };
    (all.filter(its).find_map(|file| picture(&file.path())), false)
}

/// The picture there is of the page in `file`, in whatever look, for a place that has none of its own
/// yet. Reads the disk.
pub(crate) fn kept(data: &Path, file: &str) -> Option<Arc<RenderImage>> {
    let (picture, _) = read(&data.join(FOLDER), page::sum_in(file)?, "");
    drawn(picture?).map(|(image, _)| image)
}

/// Writes the picture of the page with this sum, and takes away the one in another look.
fn write(folder: &Path, sum: &str, look: &str, picture: &RgbaImage) -> std::io::Result<()> {
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, ImageFormat::Png).map_err(std::io::Error::other)?;
    std::fs::create_dir_all(folder)?;
    let name = format!("{sum}-{look}.png");
    trunkr_config::atomic::write_atomic(&folder.join(&name), png.get_ref())?;
    delete(folder, |its, file| its == sum && file != name);
    Ok(())
}

/// Deletes the pictures of pages that are not in the list any more, or have a newer version. Reads
/// and writes the disk.
pub(crate) fn sweep(data: &Path, pages: &Pages) {
    let all = pages.all();
    let known: HashSet<&str> =
        all.iter().filter_map(|page| page::sum_in(&page.newest().file)).collect();
    delete(&data.join(FOLDER), |sum, _| !known.contains(sum));
}

/// Deletes the pictures `goes` says by the sum of their page and their name.
fn delete(folder: &Path, goes: impl Fn(&str, &str) -> bool) {
    for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = file.file_name();
        let Some(name) = name.to_str() else { continue };
        if page_in(name).is_some_and(|sum| goes(sum, name)) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// How far a picture that came at `came` has faded in, and whether it still does.
pub(crate) fn faded(came: Instant, cx: &App) -> (f32, bool) {
    use trunkr_ui::motion::{Curve, duration};
    let (since, long) = (
        cx.background_executor().now().duration_since(came),
        duration(cx, trunkr_core::chrome::tokens::FADE_MS),
    );
    if long == Duration::ZERO || since >= long {
        return (1.0, false);
    }
    (Curve::EASE_OUT.at(since.as_secs_f32() / long.as_secs_f32()), true)
}

#[cfg(test)]
mod tests {
    use trunkr_chat::pages::{Told, Writer};

    use super::*;

    /// WHEN a page's picture is taken in another theme THEN the one before goes, stands in until then,
    /// and both are gone once the page is.
    #[test]
    fn a_page_has_one_small_picture() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(FOLDER);
        let names = || -> Vec<String> {
            let all = std::fs::read_dir(&folder).unwrap().flatten();
            let mut all: Vec<_> = all.map(|file| file.file_name().into_string().unwrap()).collect();
            all.sort();
            all
        };
        let file = page::file_name("Map", "1");
        let sum = page::sum_in(&file).unwrap();
        assert!(read(&folder, sum, "aa").0.is_none());
        let picture = RgbaImage::from_pixel(288, 60, image::Rgba([1, 2, 3, 255]));
        write(&folder, sum, "aa", &picture).unwrap();
        assert_eq!(read(&folder, sum, "aa"), (Some(picture.clone()), true));
        assert_eq!(read(&folder, sum, "bb"), (Some(picture.clone()), false), "it stands in");
        write(&folder, "00ff", "aa", &picture).unwrap();
        write(&folder, sum, "bb", &picture).unwrap();
        std::fs::write(folder.join("mine.png"), "the user's").unwrap();
        assert_eq!(names().len(), 3, "{:?}", names());

        let mut pages = Pages::default();
        let writer = Writer { agent: "claude".into(), conversation: None, folder: "/x".into() };
        let told = Told { title: "Map".into(), nth: 0, file: file.clone(), at: None };
        pages.note(&writer, &[told], 1);
        sweep(dir.path(), &pages);
        assert_eq!(names(), [name_of(&file, "bb"), "mine.png".into()]);
        sweep(dir.path(), &Pages::default());
        assert_eq!(names(), ["mine.png"]);
    }

    /// WHEN a page is high THEN its tile shows the top of it.
    #[test]
    fn a_tile_shows_the_top() {
        let mut page = RgbaImage::from_pixel(568, 2000, image::Rgba([9, 9, 9, 255]));
        page.put_pixel(0, 0, image::Rgba([200, 0, 0, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        page.write_to(&mut png, ImageFormat::Png).unwrap();
        let top = top_of(png.get_ref()).unwrap();
        assert_eq!((top.dimensions(), top.get_pixel(0, 0).0[0]), ((568, 352), 200));
        assert_eq!(fine(top.clone(), 1.0).dimensions(), (284, 176));
        assert_eq!(fine(top.clone(), 2.0).dimensions(), (568, 352), "it is never made larger");
        assert_eq!(drawn(top).unwrap().1, HIGH / WIDE);
        let blank = RgbaImage::from_pixel(8, 8, image::Rgba([9, 9, 9, 255]));
        assert!(drawn(blank).is_none(), "its name stands there");
        assert!(top_of(b"no picture").is_none());
    }
}
