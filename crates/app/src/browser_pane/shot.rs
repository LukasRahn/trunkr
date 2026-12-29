//! A picture of an HTML file's page, taken out of sight: what a chat shows of a page in an answer.
//! One is taken at a time, each by a page of its own that is gone right after.
//!
//! Nobody clicked for such a page, so it reaches nothing: it is served with rules that let it load
//! only what lies beside it and open no window and no dialog ([`FileServer::start_shut`]), in a
//! store of its own whose engine has no network besides ([`Store::Shut`]). It downloads nothing
//! and asks nothing, as nobody listens to it. A page that does not come to an end in time has no
//! picture. macOS takes none yet ([`TAKES`]).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use async_channel::{Receiver, Sender};
use gpui::{Bounds, FutureExt as _, Pixels, point, px, size};
use trunkr_core::page_files::FileServer;

use super::guard::PageEvent;
use super::page::Page;
use super::*;

/// Whether pictures are taken here. What such a page can do in macOS' engine has not been tried on a
/// Mac.
pub const TAKES: bool = cfg!(any(test, not(target_os = "macos")));

/// The folder of the pages' engine, below the data folder: another than the panes' ([`FOLDER`]), as
/// one engine has one network.
const ENGINE: &str = "page-pictures";
/// How long the whole may take, the start of the engine included.
const WAIT: Duration = Duration::from_secs(12);
/// How high the page's room is before it is measured, and the most of it a picture shows, in CSS
/// pixels.
const FIRST: f32 = 360.0;
pub const HIGHEST: f32 = 1600.0;
/// No side of a picture is longer, in its own pixels.
const LONGEST: f64 = 4096.0;
/// So far from the window's corner nothing of it shows on any screen.
const AWAY: f32 = 20_000.0;

/// The page is measured once its fonts are there and what it draws as it loads is drawn; what
/// moves in is where it ends. It gets its whole width: no scroll bar.
const MEASURE: &str = "(async () => {
    document.documentElement.style.scrollbarWidth = 'none';
    await document.fonts.ready;
    await new Promise(done => setTimeout(done, 250));
    for (const one of document.getAnimations()) try { one.finish(); } catch {}
    const page = document.documentElement;
    const high = page.scrollHeight > page.clientHeight
        ? page.scrollHeight : page.getBoundingClientRect().height;
    return String(Math.ceil(high));
})()";
/// Two frames after it got its height, where it draws any.
const DRAWN: &str = "new Promise(done => {
    requestAnimationFrame(() => requestAnimationFrame(() => done('')));
    setTimeout(() => done(''), 400);
})";

/// The script with which a page tells both by itself, to `hears`: how high it is, and once it got
/// that height that it is drawn.
#[cfg(target_os = "linux")]
pub(super) fn tells(hears: &str) -> String {
    format!(
        "addEventListener('load', async () => {{
            const tell = words => webkit.messageHandlers.{hears}.postMessage(words);
            tell(await {MEASURE});
            await new Promise(done => {{
                addEventListener('resize', done, {{ once: true }});
                setTimeout(done, 400);
            }});
            tell(await {DRAWN});
        }}, {{ once: true }});"
    )
}

/// The picture of a page.
pub struct Shot {
    pub png: Vec<u8>,
    /// How high it is drawn, in the window's own measure.
    pub high: f32,
    /// The page goes on below it.
    pub cut: bool,
}

/// The page in the folder it is served from, without a network.
pub(super) struct Site {
    server: FileServer,
    name: String,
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
/// is over then. `None`: it has none, or this window cannot hold a page.
pub async fn take(
    _turn: Turn,
    file: PathBuf,
    wide: f32,
    zoom: f32,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<Shot> {
    #[cfg(test)]
    if true {
        return cx.update(|_, cx| tests::Fake::take(&file, wide, zoom, cx)).ok()?;
    }
    let site = cx.background_spawn(async move { Site::of(&file) }).await?;
    let (page, events, scale) = cx.update(open).ok()??;
    let clock = cx.background_executor().clone();
    let shot = steps(&page, &events, &site, (wide, zoom, scale));
    let shot = shot.with_timeout(WAIT, &clock).await;
    shot.inspect_err(|_| log::warn!("a page's picture: it took too long")).ok()?
}

type Opened = (Rc<Page>, Receiver<PageEvent>, f32);

fn open(window: &mut Window, cx: &mut App) -> Option<Opened> {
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

/// The way to the picture; `wide`, `zoom` and the window's scale say how it is drawn.
pub(super) async fn steps(
    page: &Page,
    events: &Receiver<PageEvent>,
    site: &Site,
    (wide, zoom, scale): (f32, f32, f32),
) -> Option<Shot> {
    until(events, |e| matches!(e, PageEvent::Ready).then_some(())).await?;
    let place = |high: f32| {
        let at: Bounds<Pixels> =
            Bounds::new(point(px(AWAY), px(0.0)), size(px(wide), px((high * zoom).ceil())));
        page.place(Some((physical(at, scale), f64::from(zoom))), true, &[]);
    };
    place(FIRST);
    page.mute(true);
    page.navigate(&site.server.url_of(&site.name), site.server.zone());
    let whole = high_of(&measured(page, events).await?)?;
    let high = whole.clamp(24.0, HIGHEST);
    place(high);
    drawn(page, events).await?;
    let (done, png) = pick::answer();
    page.picture(None, LONGEST, done);
    Some(Shot { png: png.await??, high: (high * zoom).ceil(), cut: whole > HIGHEST })
}

/// How high a page says it is. A page can have its own say in that: what is no number is none.
fn high_of(said: &str) -> Option<f32> {
    said.parse().ok().filter(|high: &f32| high.is_finite())
}

/// How high the page says it is, once it is loaded.
#[cfg(not(target_os = "linux"))]
async fn measured(page: &Page, events: &Receiver<PageEvent>) -> Option<String> {
    until(events, |e| matches!(e, PageEvent::Loaded(Ok(()))).then_some(())).await?;
    ask(page, MEASURE).await
}

/// Waits until the page is drawn at the height it got.
#[cfg(not(target_os = "linux"))]
async fn drawn(page: &Page, _: &Receiver<PageEvent>) -> Option<String> {
    ask(page, DRAWN).await
}

#[cfg(target_os = "linux")]
use {said as drawn, said as measured};

/// What the page says next ([`tells`]).
#[cfg(target_os = "linux")]
async fn said(_: &Page, events: &Receiver<PageEvent>) -> Option<String> {
    until(events, |e| match e {
        PageEvent::Said(words) => Some(words.clone()),
        _ => None,
    })
    .await
}

#[cfg(not(target_os = "linux"))]
async fn ask(page: &Page, js: &str) -> Option<String> {
    let (done, answer) = pick::answer();
    page.run(js, done);
    answer.await?
}

/// Waits for one of the page's events; `None` where it will not come any more.
async fn until<T>(events: &Receiver<PageEvent>, is: impl Fn(&PageEvent) -> Option<T>) -> Option<T> {
    loop {
        let event = events.recv().await.ok()?;
        if let Some(it) = is(&event) {
            return Some(it);
        }
        match event {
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

    /// Takes the pictures in a test: what it was asked for, and how high a page is.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub asked: Vec<(PathBuf, f32, f32)>,
        pub high: f32,
    }

    impl gpui::Global for Fake {}

    impl Fake {
        pub(super) fn take(file: &Path, wide: f32, zoom: f32, cx: &mut App) -> Option<Shot> {
            let fake = cx.has_global::<Fake>().then(|| cx.global_mut::<Fake>())?;
            fake.asked.push((file.to_owned(), wide, zoom));
            let mut png = std::io::Cursor::new(Vec::new());
            let page = image::RgbImage::from_pixel(wide as u32, 20, image::Rgb([200, 30, 30]));
            page.write_to(&mut png, image::ImageFormat::Png).ok()?;
            let high = fake.high;
            (high > 0.0).then(|| Shot { png: png.into_inner(), high, cut: high >= HIGHEST })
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
        assert_eq!(["760", "-1"].map(high_of), [Some(760.0), Some(-1.0)]);
        assert_eq!(["NaN", "inf", "-infinity", "", "[object]"].map(high_of), [None; 5]);
    }
}
