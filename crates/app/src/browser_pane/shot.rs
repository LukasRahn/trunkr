//! A picture of an HTML file's page, taken out of sight: what a chat shows of a page in an answer.
//! One is taken at a time, each by a page of its own that is gone right after.
//!
//! Nobody clicked for such a page, so it reaches nothing: it is served with rules that let it load
//! only what lies beside it and open no window and no dialog ([`FileServer::start_shut`]), in a
//! store of its own whose engine has no network besides ([`Store::Shut`]). It downloads nothing
//! and asks nothing, as nobody listens to it. A page that does not come to an end in time has no
//! picture. Only Windows takes one so far ([`TAKES`]).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use async_channel::{Receiver, Sender};
use gpui::{Bounds, FutureExt as _, Pixels, point, px, size};
use trunkr_chat::page::wrong::{Around, Wrong};
use trunkr_core::page_files::FileServer;

use super::guard::PageEvent;
use super::page::Page;
use super::*;

/// Whether pictures are taken here: only where the engine is known to give such a page nothing.
pub const TAKES: bool = cfg!(any(test, windows));

/// The folder of the pages' engine, below the data folder: another than the panes' ([`FOLDER`]), as
/// one engine has one network.
const ENGINE: &str = "page-pictures";
/// How long the engine may take to start, which is long on a busy computer; no page has a say in it.
pub(super) const START: Duration = Duration::from_secs(60);
/// How long a page may take from there on.
const WAIT: Duration = Duration::from_secs(12);
/// How high the page's room is before it is measured, and the most of it a picture shows, in CSS
/// pixels.
pub(super) const FIRST: f32 = 360.0;
pub const HIGHEST: f32 = 1600.0;
/// No side of a picture is longer, in its own pixels.
const LONGEST: f64 = 4096.0;
/// So far from the window's corner nothing of it shows on any screen, in the screen's own pixels: a
/// place beyond 32767 of them is none everywhere.
pub(super) const AWAY: f32 = 20_000.0;

/// How long its console may take to answer: a page in an endless script says nothing more.
const CONSOLE: Duration = Duration::from_secs(1);

/// Whether the page has the width it was given, once it had a moment for it: `other` if not.
pub(super) const HAS_WIDTH: &str = "(async () => {
    const other = () => Math.abs(innerWidth - WIDE) > 2;
    for (let n = 0; n < 15 && other(); n++) await new Promise(done => setTimeout(done, 20));
    return other() ? 'other' : '';
})()";

/// The page is made ready and measured by a script in a world of the app's own.
pub(super) const READY: &str = include_str!("shot.js");
/// Two frames after the window has the height it was given, which takes a while on a busy computer; the
/// frames may not come where nobody sees them. What is as high as its window has grown with that, and
/// then the page goes on: more height would only make it higher again.
pub(super) const DRAWN: &str = "(async () => {
    const page = document.documentElement;
    const rest = (ms) => new Promise(done => setTimeout(done, ms));
    const frame = () => Promise.race([new Promise(done => requestAnimationFrame(done)), rest(200)]);
    for (let n = 0; n < 100 && Math.abs(innerHeight - HIGH) > 2; n++) await rest(20);
    await frame();
    await frame();
    return page.scrollHeight - page.clientHeight > 4 ? 'more' : '';
})()";

/// The picture of a page.
pub struct Shot {
    pub png: Vec<u8>,
    /// How high it is drawn, in the window's own measure.
    pub high: f32,
    /// What of the page is not in it, and what is wrong with it.
    pub around: Around,
}

/// The page in the folder it is served from, without a network.
pub(super) struct Site {
    pub server: FileServer,
    pub name: String,
}

impl Site {
    /// Reads the disk.
    pub fn of(file: &Path) -> Option<Site> {
        let file = html_file(file, &wide_folders()).ok()?;
        let server = FileServer::start_shut(&file.folder);
        let server = server.inspect_err(|e| log::warn!("a page's picture: {e}")).ok()?;
        Some(Site { server, name: file.name })
    }
}

/// Whose turn it is: who has what lies in it.
struct Turns(Sender<()>, Receiver<()>);

impl gpui::Global for Turns {}

/// One's turn, until it is dropped.
pub struct Turn(Sender<()>);

impl Drop for Turn {
    fn drop(&mut self) {
        let _ = self.0.try_send(());
    }
}

/// Waits for a turn to take a picture.
pub async fn turn(cx: &mut gpui::AsyncWindowContext) -> Option<Turn> {
    let (over, turn) = cx
        .update(|_, cx| {
            if !cx.has_global::<Turns>() {
                let (over, turn) = async_channel::bounded(1);
                let _ = over.try_send(());
                cx.set_global(Turns(over, turn));
            }
            let turns = cx.global::<Turns>();
            (turns.0.clone(), turns.1.clone())
        })
        .ok()?;
    turn.recv().await.ok()?;
    Some(Turn(over))
}

/// Takes the picture of `file`'s page, `wide` as it is drawn in the window and at `zoom`; the turn
/// is over then. An error: it has none, or this window cannot hold a page.
pub async fn take(
    _turn: Turn,
    file: PathBuf,
    wide: f32,
    zoom: f32,
    cx: &mut gpui::AsyncWindowContext,
) -> Result<Shot, Wrong> {
    #[cfg(test)]
    if true {
        let shot = cx.update(|_, cx| tests::Fake::take(&file, wide, zoom, cx));
        return shot.unwrap_or(Err(Wrong::NoPicture));
    }
    let none = Wrong::NoPicture;
    let site = cx.background_spawn(async move { Site::of(&file) }).await.ok_or(none.clone())?;
    let opened = cx.update(open).ok().flatten();
    let (page, events, scale) = opened.ok_or(none.clone())?;
    let clock = cx.background_executor().clone();
    let starts = started(&events).with_timeout(START, &clock).await;
    let starts =
        starts.inspect_err(|_| log::warn!("a page's picture: the engine did not start")).ok();
    starts.flatten().ok_or(none.clone())?;
    let shot = steps(&page, &events, &site, (wide, zoom, scale));
    let shot = shot.with_timeout(WAIT, &clock).await.map_err(|_| Wrong::TookLong)?;
    let mut shot = shot.ok_or(none)?;
    if let Ok(Some(wrong)) = failed(&page).with_timeout(CONSOLE, &clock).await {
        shot.around.wrong = Some(wrong);
    }
    Ok(shot)
}

/// What the page's console tells of what went wrong with it, once it was drawn.
pub(super) async fn failed(page: &Page) -> Option<Wrong> {
    let (done, answer) = pick::answer();
    page.console(done);
    Wrong::in_console(answer.await?.iter().map(String::as_str))
}

type Opened = (Rc<Page>, Receiver<PageEvent>, f32);

pub(super) fn open(window: &mut Window, cx: &mut App) -> Option<Opened> {
    let folder = crate::config::data_dir(cx)?.join(ENGINE);
    let parent = page_session(window).then(|| page_parent(window))??;
    // Nobody has its downloads, so it gets none.
    let loads = guard::Loads::new().0;
    let (known, chords) = Default::default();
    let (tx, events) = async_channel::unbounded();
    #[cfg(target_os = "linux")]
    let page = Page::open(parent, &folder, Store::Shut, known, &loads, chords, tx, cx);
    #[cfg(not(target_os = "linux"))]
    let page = Page::open(parent, &folder, Store::Shut, known, &loads, chords, tx);
    let page = page.inspect_err(|e| log::warn!("a page's picture: {e}")).ok()?;
    Some((Rc::new(page), events, window.scale_factor()))
}

/// Waits until the engine is there.
pub(super) async fn started(events: &Receiver<PageEvent>) -> Option<()> {
    until(events, |e| matches!(e, PageEvent::Ready)).await
}

/// The way to the picture once it is; `wide`, `zoom` and the window's scale say how it is drawn.
pub(super) async fn steps(
    page: &Page,
    events: &Receiver<PageEvent>,
    site: &Site,
    (wide, zoom, scale): (f32, f32, f32),
) -> Option<Shot> {
    let place_at = |high: f32, zoom_now: f32| {
        let at: Bounds<Pixels> =
            Bounds::new(point(px(AWAY / scale), px(0.0)), size(px(wide), px((high * zoom).ceil())));
        page.place(Some((physical(at, scale), f64::from(zoom_now))), true, &[]);
    };
    let place = |high: f32| place_at(high, zoom);
    place(FIRST);
    page.mute(true);
    page.navigate(&site.server.url_of(&site.name), site.server.zone());
    until(events, |e| matches!(e, PageEvent::Loaded(Ok(())))).await?;
    // On a busy computer the engine can lose the zoom it had before the page came: it goes on
    // saying it has it, and only another one brings it back.
    let has_width = HAS_WIDTH.replace("WIDE", &(wide / zoom).to_string());
    for _ in 0..5 {
        if ask(page, &has_width).await? != "other" {
            break;
        }
        place_at(FIRST, 1.0);
        place(FIRST);
    }
    let (whole, mut around) = measured(&ask(page, READY).await?)?;
    let high = whole.clamp(24.0, HIGHEST);
    around.below = whole > HIGHEST;
    place(high);
    let drawn = DRAWN.replace("HIGH", &high.to_string());
    around.below |= ask(page, &drawn).await? == "more";
    let (done, png) = pick::answer();
    page.picture(None, LONGEST, done);
    Some(Shot { png: png.await??, high: (high * zoom).ceil(), around })
}

/// How high a page is and what of it goes on to the right, as [`READY`] says it. A page can have its
/// own say in that: what is no number is none.
pub(super) fn measured(said: &str) -> Option<(f32, Around)> {
    #[derive(serde::Deserialize)]
    struct Said {
        high: f32,
        right: Option<u32>,
        empty: bool,
    }
    let said: Said = serde_json::from_str(said).ok()?;
    let wrong = said.empty.then_some(Wrong::Empty);
    let right = said.right.map(|n| n.min(999));
    let around = Around { below: false, right, empty: said.empty, wrong };
    said.high.is_finite().then_some((said.high, around))
}

pub(super) async fn ask(page: &Page, js: &str) -> Option<String> {
    let (done, answer) = pick::answer();
    page.run(js, done);
    answer.await?
}

/// Waits for one of the page's events; `None` where it will not come any more.
pub(super) async fn until(
    events: &Receiver<PageEvent>,
    is: impl Fn(&PageEvent) -> bool,
) -> Option<()> {
    loop {
        match events.recv().await.ok()? {
            event if is(&event) => return Some(()),
            PageEvent::Failed(e) => {
                log::warn!("a page's picture: {e}");
                return None;
            }
            PageEvent::Loaded(Err(_)) | PageEvent::Stopped | PageEvent::Gone => return None,
            _ => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Takes the pictures in a test: what it was asked for, how high a page is and what is around it.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub asked: Vec<(PathBuf, f32, f32)>,
        /// 0: there is no picture, for what is wrong or without a word.
        pub high: f32,
        pub around: Around,
    }

    impl gpui::Global for Fake {}

    impl Fake {
        pub(super) fn take(file: &Path, wide: f32, zoom: f32, cx: &mut App) -> Result<Shot, Wrong> {
            let fake = cx.has_global::<Fake>().then(|| cx.global_mut::<Fake>());
            let fake = fake.ok_or(Wrong::NoPicture)?;
            fake.asked.push((file.to_owned(), wide, zoom));
            let mut png = std::io::Cursor::new(Vec::new());
            let page = image::RgbImage::from_pixel(wide as u32, 20, image::Rgb([200, 30, 30]));
            page.write_to(&mut png, image::ImageFormat::Png).map_err(|_| Wrong::NoPicture)?;
            let (high, around) = (fake.high, fake.around.clone());
            if high <= 0.0 {
                return Err(around.wrong.unwrap_or(Wrong::NoPicture));
            }
            let around = Around { below: high >= HIGHEST, ..around };
            Ok(Shot { png: png.into_inner(), high, around })
        }
    }

    /// Takes the turn as a picture that takes its time does.
    pub(crate) fn hold(cx: &mut App) -> Turn {
        let turns = cx.global::<Turns>();
        turns.1.try_recv().expect("somebody has it");
        Turn(turns.0.clone())
    }

    /// WHEN a page says something else than how high it is THEN there is no picture of it.
    #[test]
    fn only_a_number_is_a_height() {
        let said =
            |high: &str| measured(&format!("{{\"high\":{high},\"right\":4000,\"empty\":true}}"));
        let (high, around) = said("760").unwrap();
        assert_eq!((high, around.right, around.wrong), (760.0, Some(999), Some(Wrong::Empty)));
        for no in ["\"9\"", "null", "1e999", "[1]", ""] {
            assert_eq!(said(no), None, "{no}");
        }
        assert_eq!(
            measured("{\"high\":3,\"right\":null,\"empty\":false}").unwrap().1,
            Around::default()
        );
        for no in ["", "760", "{}", "{\"high\":3,\"right\":-1,\"empty\":false}"] {
            assert_eq!(measured(no), None, "{no}");
        }
    }
}
