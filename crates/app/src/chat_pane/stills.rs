//! The pages of a conversation as its answers show them: a still picture of each, with the way to
//! the page itself. Trunkr writes a page of an answer into a file of its own below the data folder,
//! so it opens beside the chat and in the user's browser alike; one the agent names is the file it
//! names. The picture is taken out of sight ([`crate::browser_pane::shot`]) once its row shows, and
//! again as the chat gets another width, size or theme.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, InteractiveElement, IntoElement,
    MouseButton, ObjectFit, ParentElement, Pixels, RenderImage, StatefulInteractiveElement, Styled,
    StyledImage, Task, Window, div, img, linear_color_stop, linear_gradient, px,
};
use trunkr_chat::model::Kind;
use trunkr_chat::page;
use trunkr_chat::rows::Row;
use trunkr_chat::text::{Block, Source};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::flags::Flags;
use trunkr_core::page_files::{Way, way_to};
use trunkr_ui::{Button, ButtonVariant, Tip, cut_text, hsla};

use super::menus::About;
use super::rich::Paper;
use super::{ChatEvent, ChatView};
use crate::browser_pane::shot;
use crate::icons;
use crate::pane::{ChatAsks, PageWay};

/// The pages' folder, below the data folder.
pub(crate) const FOLDER: &str = "chat-pages";
/// A file no chat has shown for so long goes; the conversation it is from writes it again.
const OLD: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How long the chat keeps its width before a page is drawn anew for it.
const STEADY: Duration = Duration::from_millis(400);
/// A file that shows is looked at again so long after the last time.
const LOOKS: Duration = Duration::from_secs(2);
/// So many pictures are kept, and so many bytes of them: what goes is taken again once it shows.
/// Those on the screen always stay.
const KEPT: usize = 32;
const BYTES: usize = 64 << 20;
/// One that did not come is tried once more, so long after.
const AGAIN: Duration = Duration::from_secs(20);
/// The size of the chat's text a page is drawn at as it is.
const PLAIN: f32 = 14.0;
/// How high a page's place is before its picture comes.
const WAITS: f32 = 160.0;
/// About how high one is that was not drawn yet: with its picture, or its title alone.
pub(super) const ABOUT_HIGH: f32 = if shot::TAKES { 420.0 } else { 36.0 };

/// Which page: the `n`th block of an entry.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Key {
    place: Option<String>,
    entry: u64,
    n: usize,
}

/// A page as a row shows it.
#[derive(Clone)]
pub(super) enum Still {
    /// The agent is still at it: so many bytes.
    Writes(usize),
    There {
        key: Key,
        file: Option<PathBuf>,
        shown: Shown,
        /// The file the agent named, for the user to know what opens.
        from: Option<String>,
    },
}

#[derive(Clone)]
pub(super) enum Shown {
    /// Its picture is on its way; the width and the height of the one it had.
    Waits(Option<[f32; 2]>),
    Here(Picture),
    /// No picture, but the page is there.
    Bare,
    /// The file is not there.
    Gone,
    /// It is not to be looked at, as a link leads to it, or it could not be written.
    Held,
}

#[derive(Clone)]
pub(super) struct Picture {
    image: Arc<RenderImage>,
    /// As it is drawn at the width it was taken for.
    wide: f32,
    high: f32,
    cut: bool,
    /// What its file was then.
    stamp: Stamp,
}

/// What a picture was taken for.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Want {
    wide: f32,
    zoom: f32,
    /// How many of the screen's own pixels one of the window's is.
    scale: f32,
    look: usize,
}

type Stamp = Option<(SystemTime, u64)>;

struct Kept {
    /// What it is a picture of: a block of an answer that goes on may become another one.
    what: Source,
    file: Option<PathBuf>,
    shown: Shown,
    want: Want,
    since: Instant,
    had: Option<Want>,
    /// How often in a row it did not come, and when it was last.
    failed: (u8, Instant),
    /// What its file was then, and when that was looked at.
    stamp: Stamp,
    looked: Instant,
    /// When it was last drawn, by the clock of [`Stills`].
    at: u64,
    work: Option<Task<()>>,
}

impl Kept {
    /// Whether its picture did not come and is to be tried once more.
    fn again(&self, now: Instant) -> bool {
        self.failed.0 == 1 && now.duration_since(self.failed.1) > AGAIN
    }
}

/// The pages of a chat.
#[derive(Default)]
pub(super) struct Stills {
    all: HashMap<Key, Kept>,
    clock: u64,
    /// The clock as the last frame began, and the one before.
    frames: [u64; 2],
    /// The theme and the fonts the pages have, how often that was another one, and as a style
    /// sheet.
    look: Option<(ChromeTheme, [&'static str; 2])>,
    looks: usize,
    css: Arc<str>,
    /// How often something else came to show in the pages of an entry: its row is measured again.
    came: HashMap<u64, u64>,
    /// The width and the height of each picture there was: a page keeps its place without it, or
    /// what the user reads would move.
    sizes: HashMap<Key, [f32; 2]>,
    /// By how much the pages of an entry above what is read have grown since the last frame.
    grown: Option<(u64, f32)>,
    /// Rows get another height in the next frame. What is drawn beside them goes by the frame
    /// before, and takes one more.
    pub moved: bool,
    /// Where those of the last frame lie.
    pub places: Vec<(Bounds<Pixels>, Key)>,
}

impl Stills {
    /// Nothing of it is needed any more. How high the pages were stays a good guess.
    pub fn clear(&mut self, cx: &mut App) {
        free(self.all.drain().filter_map(|(_, kept)| kept.shown.image()).collect(), cx);
    }

    /// The next frame is being drawn.
    pub fn begin_frame(&mut self) {
        self.places.clear();
        self.frames = [self.clock, self.frames[0]];
    }

    /// How often another picture came for `row`.
    pub fn came(&self, row: &Row) -> u64 {
        let Row::Text(id) = row else { return 0 };
        self.came.get(id).copied().unwrap_or_default()
    }

    /// About how high a page of `entry` is, by those that were drawn.
    pub fn about_high(&self, entry: u64) -> f32 {
        let of = self.sizes.iter().filter(|(key, _)| key.entry == entry);
        let (n, sum) = of.fold((0.0, 0.0), |(n, sum), (_, [_, high])| (n + 1.0, sum + high));
        if n > 0.0 { sum / n } else { ABOUT_HIGH }
    }

    /// Takes away what was drawn longest ago while there is too much, but nothing of the last frame
    /// or this one, nor what is being made: it would be made again at once.
    fn sweep(&mut self, cx: &mut App) {
        let mut bytes: usize = self.all.values().map(|kept| kept.shown.bytes()).sum();
        let mut old: Vec<(u64, Key)> = self
            .all
            .iter()
            .filter(|(_, kept)| kept.at <= self.frames[1] && kept.work.is_none())
            .map(|(key, kept)| (kept.at, key.clone()))
            .collect();
        old.sort_unstable_by_key(|(at, _)| *at);
        let mut gone = Vec::new();
        for (_, key) in old {
            if self.all.len() < KEPT && bytes <= BYTES {
                break;
            }
            let Some(kept) = self.all.remove(&key) else { continue };
            bytes -= kept.shown.bytes();
            gone.extend(kept.shown.image());
        }
        free(gone, cx);
    }

    /// The look the pages have now, by its number.
    fn dress(&mut self, t: &ChromeTheme) -> usize {
        let now = (*t, [trunkr_ui::ui_font(), trunkr_ui::mono_font()]);
        if self.look != Some(now) {
            self.looks += 1;
            self.css = page::look(t, now.1[0], now.1[1]).into();
            self.look = Some(now);
        }
        self.looks
    }

    /// What shows of a page whose picture is still to come.
    fn waits(&self, key: &Key) -> Shown {
        if shot::TAKES { Shown::Waits(self.sizes.get(key).copied()) } else { Shown::Bare }
    }
}

impl Shown {
    /// How high the place of its picture is, `wide`.
    fn high(&self, wide: f32) -> f32 {
        let [was, high] = match self {
            Shown::Here(picture) => [picture.wide, picture.high],
            Shown::Waits(Some(size)) => *size,
            Shown::Waits(None) => return WAITS,
            Shown::Bare | Shown::Gone | Shown::Held => return 0.0,
        };
        // One for another width stands in until its own is there.
        let by = if (was - wide).abs() < 1.5 { 1.0 } else { wide / was };
        (high * by).round().max(1.0)
    }

    /// What its picture takes.
    fn bytes(&self) -> usize {
        let Shown::Here(picture) = self else { return 0 };
        let size = picture.image.size(0);
        size.width.0.max(0) as usize * size.height.0.max(0) as usize * 4
    }

    fn image(self) -> Option<Arc<RenderImage>> {
        match self {
            Shown::Here(picture) => Some(picture.image),
            _ => None,
        }
    }
}

/// Frees what a window has of `images`: gpui keeps it for the run.
fn free(images: Vec<Arc<RenderImage>>, cx: &mut App) {
    if !images.is_empty() {
        cx.defer(move |cx| images.into_iter().for_each(|image| cx.drop_image(image, None)));
    }
}

/// `png` as gpui draws it.
fn drawn(png: &[u8]) -> Option<Arc<RenderImage>> {
    let picture = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    let mut picture = picture.into_rgba8();
    // As gpui wants them.
    picture.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
}

/// The file of a page of an answer in `folder`, written if it is not there or has another look.
/// Writes the disk.
fn written(folder: &Path, css: &str, title: &str, html: &str) -> std::io::Result<PathBuf> {
    let document = page::document(title, css, html);
    // The same words are the same file; it is as new as its last use.
    let file = folder.join(page::file_name(title, html));
    let is_so = std::fs::read(&file).is_ok_and(|was| was == document.as_bytes());
    let used = || std::fs::File::options().write(true).open(&file)?.set_modified(SystemTime::now());
    if !is_so || used().is_err() {
        std::fs::create_dir_all(folder)?;
        trunkr_config::atomic::write_atomic(&file, document.as_bytes())?;
    }
    Ok(file)
}

/// Takes away what no chat has shown for long. Reads and writes the disk.
fn sweep(folder: &Path) {
    let Ok(all) = std::fs::read_dir(folder) else { return };
    for file in all.flatten() {
        let old = file.metadata().and_then(|m| m.modified()).ok();
        let old = old.and_then(|at| at.elapsed().ok()).is_some_and(|ago| ago > OLD);
        // The user may have put something there.
        if old && file.file_name().to_str().is_some_and(page::is_file_name) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// A page's file and what that is now, or what shows as there is none.
type Found = Result<(PathBuf, Stamp), Shown>;

/// The HTML file `target` names for an agent in `folder`. Reads the disk.
fn named(target: &str, folder: &Path) -> Found {
    let file = super::pictures::file_of(target, folder).ok_or(Shown::Held)?;
    match way_to(&file) {
        Way::Clear => {}
        Way::Barred => return Err(Shown::Held),
        Way::Missing => return Err(Shown::Gone),
    }
    let meta = std::fs::metadata(&file).ok().filter(|meta| meta.is_file()).ok_or(Shown::Gone)?;
    let stamp = meta.modified().ok().map(|at| (at, meta.len()));
    // As the system writes it: it is handed to a browser.
    Ok((file.components().collect(), stamp))
}

impl ChatView {
    /// The pages of `row`, by where they stand among its blocks; `room`: how wide it is.
    pub(super) fn stills_of(
        &mut self,
        row: &Row,
        room: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> HashMap<usize, Still> {
        let Row::Text(id) = row else { return HashMap::new() };
        let thread = self.chat().thread_of(self.place.as_deref());
        let Some(Kind::Text { text, open }) = thread.and_then(|t| t.entry(*id)).map(|e| &e.kind)
        else {
            return HashMap::new();
        };
        if !page::may_have(text) {
            return HashMap::new();
        }
        let (blocks, writes) = (self.page(*id, text), *open);
        let mut all = HashMap::new();
        for (n, block) in blocks.iter().enumerate() {
            let Block::Page { depth, title, what, open } = block else { continue };
            if let Source::Html(html) = what
                && *open
                && writes
            {
                all.insert(n, Still::Writes(html.len()));
                continue;
            }
            let key = Key { place: self.place.clone(), entry: *id, n };
            // Within its border.
            let wide = (room - super::rich::inset(*depth) - 2.0).floor().max(100.0);
            if f32::from(self.body.get().size.width) <= 0.0 {
                // How wide the chat is comes with its first frame.
                let shown = self.stills.waits(&key);
                all.insert(n, Still::There { key, file: None, shown, from: None });
                continue;
            }
            let (file, shown) = self.still(&key, title, what, wide, window, cx);
            if matches!((what, &shown), (Source::Html(_), Shown::Held)) {
                // It could not be written: its code says what it is.
                continue;
            }
            let from = file.as_ref().filter(|_| matches!(what, Source::File(_)));
            let from = from.map(|file| file.strip_prefix(&self.folder).unwrap_or(file));
            let from = from.map(|file| file.display().to_string());
            all.insert(n, Still::There { key, file, shown, from });
        }
        all
    }

    /// One page; what of it is not there yet, or not as it should be now, is on its way.
    fn still(
        &mut self,
        key: &Key,
        title: &str,
        what: &Source,
        wide: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<PathBuf>, Shown) {
        let look = self.stills.dress(trunkr_ui::chrome(cx));
        let want = Want { wide, zoom: self.size / PLAIN, scale: window.scale_factor(), look };
        let clock = cx.background_executor().now();
        let old = self.stills.all.get(key).map(|kept| kept.what == *what);
        if old != Some(true) {
            if old.is_some() {
                self.stills.sizes.remove(key);
            }
            self.stills.sweep(cx);
            let new = Kept {
                what: what.clone(),
                file: None,
                shown: self.stills.waits(key),
                want,
                // The first one waits for nothing.
                since: clock.checked_sub(STEADY).unwrap_or(clock),
                had: None,
                failed: (0, clock),
                stamp: None,
                looked: clock,
                at: 0,
                work: None,
            };
            let old = self.stills.all.insert(key.clone(), new);
            free(old.and_then(|kept| kept.shown.image()).into_iter().collect(), cx);
        }
        self.stills.clock += 1;
        let now = self.stills.clock;
        let kept = self.stills.all.get_mut(key).expect("it was put there");
        kept.at = now;
        if kept.want != want {
            (kept.want, kept.since) = (want, clock);
        }
        let old = matches!(what, Source::File(_)) && clock.duration_since(kept.looked) > LOOKS;
        if kept.work.is_none() && (kept.had != Some(want) || old || kept.again(clock)) {
            let (title, what, its) = (title.to_owned(), what.clone(), key.clone());
            let work = cx.spawn_in(window, async move |this, cx| {
                while make(&this, &its, &title, &what, cx).await == Some(true) {}
                let _ = this.update(cx, |this, _| {
                    if let Some(kept) = this.stills.all.get_mut(&its) {
                        kept.work = None;
                    }
                });
            });
            kept.work = Some(work);
        }
        let kept = &self.stills.all[key];
        (kept.file.clone(), kept.shown.clone())
    }

    /// Whether the row of `key` is drawn in every frame, as the list does it: from the first row that
    /// shows to the lower edge. One just below is drawn once, to be measured, but its pages would
    /// take each other's place then where they are too many.
    fn in_sight(&self, key: &Key) -> bool {
        let is = |(row, _): &(Row, u64)| matches!(row, Row::Text(id) if *id == key.entry);
        let row = self.shown.iter().position(is).filter(|_| self.place == key.place);
        let lies = row.and_then(|row| self.list.bounds_for_item(row));
        lies.is_some_and(|at| at.top() < self.list.viewport_bounds().bottom())
    }

    /// What became of a page: its file, and its picture where a new one was to be taken.
    fn still_is(
        &mut self,
        key: &Key,
        found: Found,
        taken: Option<(Want, Option<Picture>)>,
        cx: &mut Context<Self>,
    ) {
        self.stills.clock += 1;
        let clock = self.stills.clock;
        let waits = self.stills.waits(key);
        let Some(kept) = self.stills.all.get_mut(key) else { return };
        let before = kept.file.take();
        // What just came is not the first to go.
        kept.at = clock;
        let lost;
        (kept.file, kept.stamp, lost) = match found {
            Ok((file, stamp)) => (Some(file), stamp, None),
            Err(lost) => (None, None, Some(lost)),
        };
        let now = match (taken, lost) {
            (None, _) => {
                // Its picture is another file's, or of what that was before: still to be taken, also
                // where the row goes out of sight first.
                (kept.had, kept.failed.0) = (None, 0);
                if !matches!(kept.shown, Shown::Gone | Shown::Held) {
                    // Only for what is another now: the next frame asks for the picture again.
                    if kept.file != before {
                        cx.notify();
                    }
                    return;
                }
                waits
            }
            (Some((want, _)), Some(lost)) => {
                kept.had = Some(want);
                lost
            }
            (Some((want, Some(picture))), None) => {
                (kept.had, kept.failed.0) = (Some(want), 0);
                Shown::Here(picture)
            }
            (Some((want, None)), None) => {
                kept.had = Some(want);
                kept.failed = (kept.failed.0.saturating_add(1), cx.background_executor().now());
                if matches!(&kept.shown, Shown::Here(was) if was.stamp == kept.stamp) {
                    // Better one for another width than none.
                    return cx.notify();
                }
                Shown::Bare
            }
        };
        let wide = kept.want.wide;
        let more = now.high(wide) - kept.shown.high(wide);
        let old = std::mem::replace(&mut kept.shown, now);
        if let Shown::Here(picture) = &kept.shown {
            self.stills.sizes.insert(key.clone(), [picture.wide, picture.high]);
        }
        free(old.image().into_iter().collect(), cx);
        self.stills.sweep(cx);
        if self.reads_below(key) {
            let was = self.stills.grown.filter(|(entry, _)| *entry == key.entry);
            self.stills.grown = Some((key.entry, was.map_or(0.0, |(_, more)| more) + more));
        }
        // Its row may be another height now, and only that is measured again: rows out of sight
        // would be drawn for it, and have their pictures taken again where there are too many.
        *self.stills.came.entry(key.entry).or_default() += 1;
        self.stills.moved = true;
        self.lay_out();
        cx.notify();
    }

    /// Whether the page of `key` begins above what shows of its row and ends before that does: what
    /// the user reads is below it.
    fn reads_below(&self, key: &Key) -> bool {
        let shows = self.list.viewport_bounds();
        let lies = self.stills.places.iter().find(|(_, its)| its == key);
        let above =
            lies.is_some_and(|(at, _)| at.top() < shows.top() && at.bottom() < shows.bottom());
        above && self.place == key.place && self.is_first(key.entry)
    }

    /// Whether the row of `entry` is the first that shows. While the end is followed, none is.
    fn is_first(&self, entry: u64) -> bool {
        let first = self.shown.get(self.list.logical_scroll_top().item_ix);
        let is = first.is_some_and(|(row, _)| matches!(row, Row::Text(id) if *id == entry));
        is && !self.list.is_following_tail()
    }

    /// Before the rows are laid out: what the user reads stays where it is though a page above it
    /// has another height now. Not as that comes: a turn of the wheel before the next frame goes by
    /// the heights of the last one, and would undo it.
    pub(super) fn keep_place(&mut self) {
        let Some((entry, more)) = self.stills.grown.take() else { return };
        if self.is_first(entry) {
            let mut top = self.list.logical_scroll_top();
            top.offset_in_item = (top.offset_in_item + px(more)).max(px(0.0));
            self.list.scroll_to(top);
        }
    }

    /// Whether there is anything to do with the page of `key`.
    pub(super) fn has_page(&self, key: &Key) -> bool {
        self.stills.all.get(key).is_some_and(|kept| kept.file.is_some())
    }

    pub(super) fn page_menu(&self, key: &Key, cx: &Context<Self>) -> Vec<trunkr_ui::MenuItem> {
        let Some(file) = self.stills.all.get(key).and_then(|kept| kept.file.clone()) else {
            return Vec::new();
        };
        let goes = |label, icon, way| {
            let file = file.clone();
            self.entry(label, icon, cx, move |_, _, cx| {
                cx.emit(ChatEvent::Asks(ChatAsks::Page(file.clone(), way)));
            })
        };
        let beside = Flags::this_build().browser_pane;
        let beside = beside.then(|| goes("Open beside", icons::SPLIT, PageWay::Beside));
        let others = [
            goes("Open in browser", icons::OUTSIDE, PageWay::Browser),
            goes("Show in folder", icons::FOLDER, PageWay::Folder),
        ];
        beside.into_iter().chain(others).collect()
    }
}

/// Brings the page of `key` up to what is wanted of it. Whether it is to be looked at again at
/// once; `None`: it is not needed any more.
async fn make(
    this: &gpui::WeakEntity<ChatView>,
    key: &Key,
    title: &str,
    what: &Source,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<bool> {
    let clock = cx.background_executor().clone();
    // A chat that is being drawn wider comes to rest first.
    loop {
        let since = this.read_with(cx, |v, _| Some(v.stills.all.get(key)?.since)).ok()??;
        match STEADY.checked_sub(clock.now().duration_since(since)) {
            Some(left) if !left.is_zero() => clock.timer(left).await,
            _ => break,
        }
    }
    let data = cx.update(|_, cx| crate::config::data_dir(cx)).ok()?.map(|d| d.join(FOLDER));
    let had = this.read_with(cx, |v, _| {
        let look = v.stills.all.get(key)?.want.look;
        let what = match what {
            Source::File(target) => Source::File(v.by_now(target)),
            html => html.clone(),
        };
        Some((v.stills.css.clone(), look, v.folder.clone(), what))
    });
    let (css, look, folder, html) = had.ok()??;
    let (name, own) = (title.to_owned(), data.clone());
    let found = cx
        .background_spawn(async move {
            static SWEEP: std::sync::Once = std::sync::Once::new();
            match html {
                Source::File(target) => named(&target, &folder),
                Source::Html(html) => {
                    let own = own.ok_or(Shown::Held)?;
                    SWEEP.call_once(|| sweep(&own));
                    let file = written(&own, &css, &name, &html);
                    let file = file.inspect_err(|e| log::warn!("a chat's page: {e}"));
                    Ok((file.map_err(|_| Shown::Held)?, None))
                }
            }
        })
        .await;
    let (file, stamp) = match found.clone() {
        Ok(found) => found,
        Err(_) => {
            this.update(cx, |v, cx| {
                let kept = v.stills.all.get_mut(key)?;
                kept.looked = cx.background_executor().now();
                let want = kept.want;
                v.still_is(key, found, Some((want, None)), cx);
                Some(())
            })
            .ok()??;
            return Some(false);
        }
    };
    let known = this.update(cx, |v, cx| {
        let kept = v.stills.all.get_mut(key)?;
        kept.looked = cx.background_executor().now();
        let again = kept.again(kept.looked);
        let known = kept.had == Some(kept.want) && kept.stamp == stamp && kept.file.is_some();
        if !known {
            // The ways to it work from here on.
            v.still_is(key, found.clone(), None, cx);
        }
        Some(known && !again)
    });
    if known.ok()?? {
        return Some(false);
    }
    if !shot::TAKES {
        // Its file is all there is to it here.
        let done = this.update(cx, |v, _| {
            let kept = v.stills.all.get_mut(key)?;
            let other = kept.want.look != look;
            kept.had = (!other).then_some(kept.want);
            // Written again where the theme is another one since.
            Some(other)
        });
        return done.ok()?;
    }
    let turn = shot::turn(cx).await?;
    // It may have been scrolled away while others had their turn: then it waits until it shows.
    let want = this.read_with(cx, |v, _| {
        let kept = v.stills.all.get(key).filter(|_| v.in_sight(key))?;
        Some(kept.want)
    });
    let want = want.ok()??;
    if want.look != look {
        // The theme is another one since: the file has the look of the one before.
        return Some(true);
    }
    let shot = shot::take(turn, file, want.wide, want.zoom, cx).await;
    let picture = match shot {
        Some(shot) => {
            let (high, cut) = (shot.high, shot.cut);
            let image = cx.background_spawn(async move { drawn(&shot.png) }).await;
            image.map(|image| Picture { image, wide: want.wide, high, cut, stamp })
        }
        None => None,
    };
    this.update(cx, |v, cx| {
        v.still_is(key, found, Some((want, picture)), cx);
        v.stills.all.get(key).map(|kept| kept.want != want)
    })
    .ok()?
}

/// The place of page `n` of a text, `room` wide: its picture, and under it its title and the ways
/// to it.
pub(super) fn sheet(n: usize, title: &str, still: &Still, room: f32, p: &Paper<'_>) -> AnyElement {
    let t = p.t;
    let quiet = |words: String| {
        div()
            .px(px(tokens::SPACE_MD))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(words)
    };
    let marked = |key: &Key| p.about.as_ref() == Some(&About::Page(key.clone()));
    let about = matches!(still, Still::There { key, .. } if marked(key));
    let frame = div()
        .id(("page", n))
        .debug_selector(|| "chat-page".into())
        .relative()
        .w_full()
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .border_1()
        .border_color(hsla(if about { t.text } else { t.border }))
        .overflow_hidden();
    let (key, file, shown, from) = match still {
        Still::There { key, file, shown, from } => (key, file, shown, from),
        Still::Writes(bytes) => {
            let size = trunkr_core::sftp::format_size(*bytes as f64);
            let words = format!("Writing a page\u{2026} {size}");
            return frame.child(quiet(words).h(px(64.0))).into_any_element();
        }
    };
    let beside = Flags::this_build().browser_pane;
    let go = |way: PageWay| {
        let (view, file) = (p.view.clone(), file.clone());
        move |cx: &mut App| {
            let Some(file) = file.clone() else { return };
            let _ = view.update(cx, |_, cx| {
                cx.emit(ChatEvent::Asks(ChatAsks::Page(file, way)));
            });
        }
    };
    let (seen, its) = (p.view.clone(), key.clone());
    let place = gpui::canvas(
        move |bounds, _, cx| {
            let _ = seen.update(cx, |v, _| v.stills.places.push((bounds, its)));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();
    let wide = (room - 2.0).max(1.0);
    let high = shown.high(wide);
    let picture = match shown {
        Shown::Here(picture) => {
            let open = go(if beside { PageWay::Beside } else { PageWay::Browser });
            let clear = hsla(t.bg.with_alpha(0.0));
            let over = div()
                .id(("page-picture", n))
                .debug_selector(|| "chat-page-picture".into())
                .relative()
                .w_full()
                .h(px(high))
                .cursor_pointer()
                // The press would begin a selection.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| open(cx))
                .child(
                    img(picture.image.clone())
                        .debug_selector(|| "chat-page-image".into())
                        .size_full()
                        // Else it takes its own and leaves its place.
                        .aspect_ratio(wide / high)
                        .object_fit(ObjectFit::Fill),
                )
                .when(picture.cut, |d| {
                    let down = linear_gradient(
                        180.0,
                        linear_color_stop(clear, 0.0),
                        linear_color_stop(hsla(t.bg), 1.0),
                    );
                    d.child(div().absolute().bottom_0().left_0().w_full().h(px(72.0)).bg(down))
                });
            let opens = from.as_deref().unwrap_or("the page");
            Some(Tip::new(("page-tip", n), format!("Open {opens}"), over).into_any_element())
        }
        Shown::Waits(_) => {
            Some(quiet("Drawing the page\u{2026}".into()).h(px(high)).into_any_element())
        }
        Shown::Bare | Shown::Gone | Shown::Held => None,
    };
    let way = |id: &'static str, label: &'static str, way: PageWay| -> AnyElement {
        let go = go(way);
        let button = Button::new((id, n), label).variant(ButtonVariant::Text);
        let button = button.on_press(move |_, _, cx| go(cx));
        // The title is the agent's word; what opens is this.
        match from {
            Some(from) => Tip::new((label, n), format!("Open {from}"), button).into_any_element(),
            None => button.into_any_element(),
        }
    };
    let word = match shown {
        Shown::Gone => Some("Not there"),
        Shown::Held => Some("Cannot be shown"),
        Shown::Bare if shot::TAKES => Some("No picture"),
        _ => None,
    };
    let narrow = room < 380.0;
    let foot = div()
        .w_full()
        .h(px(34.0))
        .pl(px(tokens::SPACE_MD))
        .pr(px(tokens::SPACE_XS))
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .when(picture.is_some(), |d| d.border_t_1().border_color(hsla(t.border)))
        .child(
            div().flex_1().min_w(px(0.0)).child(
                cut_text(("page-title", n), title.to_owned())
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_dim)),
            ),
        )
        .children(word.map(|word| quiet(word.into()).flex_none()))
        .when(file.is_some(), |d| {
            let [open, browser] =
                if narrow { ["Open", "Browser"] } else { ["Open beside", "Open in browser"] };
            d.children(beside.then(|| way("page-beside", open, PageWay::Beside))).child(way(
                "page-browser",
                browser,
                PageWay::Browser,
            ))
        });
    frame.children(picture).child(foot).child(place).into_any_element()
}

#[cfg(all(test, page))]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{Entity, FollowMode, ListOffset, Modifiers, TestAppContext, VisualTestContext};
    use trunkr_chat::engine::{Engine, Starting};
    use trunkr_chat::model::{Ask, AskKind, Outcome};

    use super::*;
    use crate::browser_pane::shot::tests::Fake;

    /// An agent that has said `text`; `open`: it is still at it.
    fn said(text: &str, open: bool) -> Box<Starting> {
        let mut agent = Box::new(Starting::default());
        let thread = &mut agent.chat_mut().thread;
        thread.begin(Some(1000));
        thread.push(Some(1000), "", Kind::Text { text: text.into(), open });
        if !open {
            thread.end(Some(2000), Outcome::Done);
        }
        agent
    }

    type Asked = Rc<RefCell<Vec<(PathBuf, PageWay)>>>;

    /// A folder that goes with the test, and the way to it without a link: macOS has one there.
    fn temp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        // Windows' `\\?\` is the spelling of a device.
        let real = PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"));
        (dir, real)
    }

    /// A chat in which `text` was said, with a data folder of its own and pages `high`.
    fn chat<'a>(
        text: &str,
        open: bool,
        high: f32,
        data: &Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<ChatView>, Asked, &'a mut VisualTestContext) {
        let config = trunkr_config::store::ConfigFile::open(
            &data.join("trunkr.config.json"),
            trunkr_config::repair::Platform::current(),
        );
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(crate::config::AppConfig(config));
            cx.set_global(Fake { high, ..Fake::default() });
        });
        cx.executor().allow_parking();
        let claude = trunkr_core::agents::AGENTS.iter().find(|a| a.id == "claude").unwrap();
        let folder = data.join("work");
        std::fs::create_dir_all(&folder).unwrap();
        let (view, cx) = cx.add_window_view(|_, cx| ChatView::new(claude, folder, None, 14.0, cx));
        let asked = Asked::default();
        let to = asked.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &ChatEvent, _| {
                if let ChatEvent::Asks(ChatAsks::Page(file, way)) = event {
                    to.borrow_mut().push((file.clone(), *way));
                }
            })
            .detach();
            view.update(cx, |view, cx| {
                view.talk = trunkr_chat::talk::Talk::new(said(text, open));
                view.changed(cx);
            });
        });
        settle(cx);
        (view, asked, cx)
    }

    /// Lets the disk and the clock do their part.
    fn settle(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.executor().advance_clock(STEADY);
        }
        cx.run_until_parked();
    }

    /// The row of what the agent said.
    fn text_row(view: &ChatView) -> Row {
        let rows = view.shown.iter().map(|(row, _)| row);
        rows.clone().find(|row| matches!(row, Row::Text(_))).expect("it said something").clone()
    }

    const PAGE: &str = "Look:\n\n```html page Sales\n<b>1</b>\n```\n";

    /// WHEN an answer has a page THEN its picture stands there under its own look, a click on it
    /// opens the page beside the chat, and the words under it the user's browser.
    #[gpui::test]
    fn a_page_shows_and_opens_both_ways(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let (view, asked, cx) = chat(PAGE, false, 300.0, data.as_path(), cx);
        let picture = cx.debug_bounds("chat-page-picture").expect("no picture");
        assert_eq!(picture.size.height, px(300.0));
        assert_eq!(cx.debug_bounds("chat-page-image"), Some(picture), "it keeps to its place");
        // Without a display (a check run on Linux) no pane can hold a page.
        let beside = Flags::this_build().browser_pane;
        let mut click = |at: Bounds<Pixels>| {
            cx.simulate_click(at.center(), Modifiers::none());
            asked.borrow_mut().pop().expect("a click did nothing")
        };
        let (file, way) = click(picture);
        assert_eq!(way, if beside { PageWay::Beside } else { PageWay::Browser });
        let text = std::fs::read_to_string(&file).unwrap();
        for has in [page::RULES, "<b>1</b>", "Sales", "<style>\n:root{"] {
            assert!(text.contains(has), "{has}");
        }
        assert!(file.starts_with(data.join(FOLDER)));
        for (button, way, there) in [
            ("button:page-beside-1", PageWay::Beside, beside),
            ("button:page-browser-1", PageWay::Browser, true),
        ] {
            let at = cx.debug_bounds(button);
            assert_eq!(at.is_some(), there, "{button}");
            if let Some(at) = at {
                cx.simulate_click(at.center(), Modifiers::none());
                assert_eq!(asked.borrow_mut().pop(), Some((file.clone(), way)), "{button}");
            }
        }

        let menu = cx.update(|_, cx| {
            let key = view.read(cx).stills.places[0].1.clone();
            view.update(cx, |view, cx| view.page_menu(&key, cx))
        });
        let labels: Vec<String> = menu
            .iter()
            .filter_map(|item| match item {
                trunkr_ui::MenuItem::Item { label, .. } => Some(label.to_string()),
                _ => None,
            })
            .collect();
        let all = ["Open beside", "Open in browser", "Show in folder"];
        assert_eq!(labels, all[usize::from(!beside)..]);
    }

    /// WHEN the chat gets another width or size THEN its picture is taken once more, for that, and
    /// not while nothing changes.
    #[gpui::test]
    fn a_picture_is_taken_anew_only_for_another_width(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let (view, _, cx) = chat(PAGE, false, 300.0, data.as_path(), cx);
        let asked = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                cx.global::<Fake>().asked.iter().map(|a| (a.1, a.2)).collect::<Vec<_>>()
            })
        };
        let first = asked(cx);
        assert_eq!(first.len(), 1);
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        settle(cx);
        assert_eq!(asked(cx).len(), 1, "nothing changed");
        cx.simulate_resize(gpui::size(px(500.0), px(700.0)));
        // The next frame, which knows the new width.
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        settle(cx);
        let all = asked(cx);
        assert_eq!(all.len(), 2);
        assert!(all[1].0 < first[0].0 && all[1].1 == first[0].1, "{all:?}");

        // One that does not come leaves the one that is there, and is tried once more.
        cx.update(|_, cx| cx.global_mut::<Fake>().high = 0.0);
        cx.simulate_resize(gpui::size(px(600.0), px(700.0)));
        for (tried, wait) in [(3, STEADY), (4, AGAIN * 2), (4, AGAIN * 2)] {
            cx.executor().advance_clock(wait);
            cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
            settle(cx);
            assert_eq!(asked(cx).len(), tried);
            assert!(cx.debug_bounds("chat-page-image").is_some());
        }
    }

    /// WHEN the agent is still writing a page THEN no picture is taken of what is there of it.
    #[gpui::test]
    fn a_page_being_written_waits(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let half = PAGE.trim_end().trim_end_matches("```");
        let (view, _, cx) = chat(half, true, 300.0, data.as_path(), cx);
        assert!(cx.debug_bounds("chat-page").is_some());
        assert!(cx.debug_bounds("chat-page-picture").is_none());
        cx.update(|_, cx| assert!(cx.global::<Fake>().asked.is_empty()));
        // It broke off there: what is there of it is the page.
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.talk = trunkr_chat::talk::Talk::new(said(half, false));
                view.changed(cx);
            })
        });
        settle(cx);
        assert!(cx.debug_bounds("chat-page-picture").is_some());
    }

    /// WHEN no picture can be taken THEN the page still opens; a file that is not there does not.
    #[gpui::test]
    fn without_a_picture_the_ways_stay(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let text = format!("{PAGE}\n![Gone](no/such.html)");
        let (view, _, cx) = chat(&text, false, 0.0, data.as_path(), cx);
        cx.update(|_, cx| {
            let all = &view.read(cx).stills.all;
            let of = |bare: bool| {
                all.values().any(|kept| match kept.shown {
                    Shown::Bare => bare && kept.file.is_some(),
                    Shown::Gone => !bare && kept.file.is_none(),
                    _ => false,
                })
            };
            assert!(of(true) && of(false));
        });
        // There is nothing to do with the one that is gone: a right-click there has the answer's
        // menu, not an empty one.
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                for (_, key) in view.stills.places.clone() {
                    assert_eq!(view.has_page(&key), !view.page_menu(&key, cx).is_empty());
                    assert_eq!(
                        view.has_page(&key),
                        matches!(view.stills.all[&key].shown, Shown::Bare)
                    );
                }
            })
        });
    }

    /// WHEN a page cannot be written THEN its code stands there, and a file that is not to be looked
    /// at says so.
    #[gpui::test]
    fn a_page_without_a_file_says_what_it_is(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        std::fs::write(data.join(FOLDER), "in the way").unwrap();
        let text = format!("{PAGE}\n![Far](//nowhere.invalid/a/b.html)");
        let (view, _, cx) = chat(&text, false, 300.0, data.as_path(), cx);
        cx.update(|window, _| window.record_painted_text(true));
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        settle(cx);
        let all: Vec<String> = cx
            .update(|window, _| window.painted_text().iter().map(|l| l.text.to_string()).collect());
        for words in ["Sales", "<b>1</b>", "Far", "Cannot be shown"] {
            assert!(all.iter().any(|line| line.contains(words)), "{words}: {all:?}");
        }
        cx.update(|_, cx| assert!(cx.global::<Fake>().asked.is_empty()));
    }

    /// WHEN a file that shows is written anew, is gone or is there again THEN the chat follows, and
    /// a block that becomes another file's shows that one.
    #[gpui::test]
    fn a_files_picture_is_of_what_the_file_is_now(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let work = data.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let [a, b] = ["a.html", "b.html"].map(|name| work.join(name));
        std::fs::write(&a, "<p>1").unwrap();
        std::fs::write(&b, "<p>1").unwrap();
        let (view, _, cx) = chat("![A](a.html) ![B](b.html)", true, 300.0, data.as_path(), cx);
        let again = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(LOOKS * 2);
            cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
            settle(cx);
        };
        let asked = |cx: &mut VisualTestContext| {
            let names = |fake: &Fake| fake.asked.iter().map(|(file, ..)| file.clone()).collect();
            let names: Vec<PathBuf> = cx.update(|_, cx| names(cx.global::<Fake>()));
            names.iter().map(|f| f.file_name().unwrap().to_string_lossy().into_owned()).collect()
        };
        let first: Vec<String> = asked(cx);
        assert_eq!(first, ["a.html", "b.html"]);
        let from = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let row = text_row(view);
                // As wide as it is, so nothing is taken anew.
                let wide = view.stills.all.values().next().unwrap().want.wide;
                let stills = view.stills_of(&row, wide + 2.0, window, cx);
                let from = stills.into_values().filter_map(|still| match still {
                    Still::There { from, .. } => from,
                    Still::Writes(_) => None,
                });
                let mut from: Vec<String> = from.collect();
                from.sort();
                from
            })
        });
        assert_eq!(from, first, "the user is told what opens");
        again(cx);
        assert_eq!(asked(cx), first, "nothing changed");
        std::fs::write(&a, "<p>another").unwrap();
        again(cx);
        assert_eq!(asked(cx), ["a.html", "b.html", "a.html"]);
        let gone = |cx: &mut VisualTestContext| {
            let is = |kept: &Kept| matches!(kept.shown, Shown::Gone);
            cx.update(|_, cx| view.read(cx).stills.all.values().filter(|kept| is(kept)).count())
        };
        std::fs::remove_file(&b).unwrap();
        again(cx);
        assert_eq!(gone(cx), 1);
        std::fs::write(&b, "<p>1").unwrap();
        again(cx);
        assert_eq!(gone(cx), 0);
        // The paragraph goes on: its words are the first block now, and each page one further.
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let text = "![A](a.html) ![B](b.html) show both";
                view.talk = trunkr_chat::talk::Talk::new(said(text, false));
                view.changed(cx);
            })
        });
        settle(cx);
        cx.update(|_, cx| {
            for (key, kept) in &view.read(cx).stills.all {
                let Source::File(name) = &kept.what else { panic!() };
                assert!(kept.file.as_ref().unwrap().ends_with(name), "{key:?}");
            }
        });
    }

    /// WHEN there are more pages than are kept THEN the ones drawn longest ago go, and none of the
    /// last frame, which would be made again without an end.
    #[gpui::test]
    fn what_shows_is_never_taken_away(cx: &mut TestAppContext) {
        let mut stills = Stills::default();
        let draw = |stills: &mut Stills, entries: std::ops::Range<u64>, cx: &mut App| {
            stills.begin_frame();
            for entry in entries {
                stills.sweep(cx);
                stills.clock += 1;
                let new = Kept {
                    what: Source::File(String::new()),
                    file: None,
                    shown: Shown::Waits(None),
                    want: Want { wide: 1.0, zoom: 1.0, scale: 1.0, look: 1 },
                    since: Instant::now(),
                    had: None,
                    failed: (0, Instant::now()),
                    stamp: None,
                    looked: Instant::now(),
                    at: 0,
                    work: None,
                };
                let key = Key { place: None, entry, n: 0 };
                stills.all.entry(key).or_insert(new).at = stills.clock;
            }
        };
        cx.update(|cx| {
            let many = KEPT as u64 + 20;
            for _ in 0..3 {
                draw(&mut stills, 0..many, cx);
                assert_eq!(stills.all.len() as u64, many);
            }
            draw(&mut stills, 100..102, cx);
            draw(&mut stills, 100..103, cx);
            assert!(stills.all.len() <= KEPT, "{}", stills.all.len());
            let there = |entry| stills.all.contains_key(&Key { place: None, entry, n: 0 });
            assert!((100..103).all(there) && !there(0) && there(many - 1));
        });
    }

    /// WHEN a picture comes while there are too many THEN it stays, and only its own row is measured
    /// again: else those out of sight would take each other's place for ever.
    #[gpui::test]
    fn a_picture_that_comes_does_not_go_at_once(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let (view, _, cx) = chat(PAGE, false, 300.0, data.as_path(), cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let key = view.stills.all.keys().next().unwrap().clone();
                let was = &view.stills.all[&key];
                let (file, want) = (was.file.clone().unwrap(), was.want);
                for entry in 100..100 + KEPT as u64 + 5 {
                    let new = Kept {
                        what: Source::File(String::new()),
                        file: None,
                        shown: Shown::Waits(None),
                        want,
                        since: Instant::now(),
                        had: None,
                        failed: (0, Instant::now()),
                        stamp: None,
                        looked: Instant::now(),
                        at: view.stills.clock + 1,
                        work: None,
                    };
                    view.stills.all.insert(Key { place: None, entry, n: 0 }, new);
                }
                // It was drawn once, long ago, out of sight.
                let its = view.stills.all.get_mut(&key).unwrap();
                (its.at, its.shown) = (0, Shown::Waits(None));
                view.stills.clock += 1;
                view.stills.frames = [view.stills.clock; 2];
                let came = view.stills.came(&text_row(view));
                view.still_is(&key, Ok((file, None)), Some((want, None)), cx);
                assert!(view.stills.all.contains_key(&key), "it was taken for nothing");
                assert!(view.stills.all.len() <= KEPT);
                assert_eq!((view.stills.came(&text_row(view)), view.came), (came + 1, 0));
            });
        });
    }

    /// WHEN another theme is picked while a page waits for its turn THEN its file and its picture
    /// have the one that is there now.
    #[gpui::test]
    fn a_page_that_waits_gets_the_theme_of_now(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let (view, _, cx) = chat(PAGE, false, 300.0, data.as_path(), cx);
        let turn = cx.update(|_, cx| crate::browser_pane::shot::tests::hold(cx));
        let themes = [ChromeTheme::LIGHT, ChromeTheme::OCEAN];
        for theme in themes {
            cx.update(|_, cx| {
                trunkr_ui::set_chrome(theme, cx);
                view.update(cx, |_, cx| cx.notify());
            });
            settle(cx);
        }
        let of =
            |theme: &ChromeTheme| page::look(theme, trunkr_ui::ui_font(), trunkr_ui::mono_font());
        let text = |cx: &mut VisualTestContext| {
            let file = cx.update(|_, cx| {
                let stills = &view.read(cx).stills;
                stills.all.values().next().unwrap().file.clone().unwrap()
            });
            std::fs::read_to_string(file).unwrap()
        };
        assert!(text(cx).contains(&of(&themes[0])), "it was written for the first");
        cx.update(|_, cx| assert_eq!(cx.global::<Fake>().asked.len(), 1));
        drop(turn);
        settle(cx);
        assert!(text(cx).contains(&of(&themes[1])));
        cx.update(|_, cx| assert_eq!(cx.global::<Fake>().asked.len(), 2, "and none for the first"));
    }

    /// Two answers in a chat, each in a row of its own.
    fn two<'a>(
        texts: [&str; 2],
        high: f32,
        data: &Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<ChatView>, &'a mut VisualTestContext) {
        let (view, _, cx) = chat("Hello.", false, high, data, cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let mut agent = said(texts[0], false);
                let text = texts[1].into();
                let thread = &mut agent.chat_mut().thread;
                thread.push(Some(3000), "", Kind::Text { text, open: false });
                view.talk = trunkr_chat::talk::Talk::new(agent);
                view.changed(cx);
            })
        });
        settle(cx);
        (view, cx)
    }

    /// Scrolls to `offset` in the row of the first answer, which gets that row's height.
    fn scroll(
        view: &Entity<ChatView>,
        offset: impl Fn(Pixels) -> Pixels,
        cx: &mut VisualTestContext,
    ) {
        for at_all in [false, true] {
            cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    let is = |(row, _): &(Row, u64)| matches!(row, Row::Text(_));
                    let item_ix = view.shown.iter().position(is).unwrap();
                    let high = view.list.bounds_for_item(item_ix).map(|at| at.size.height);
                    let there = if at_all { offset(high.expect("it shows")) } else { px(0.0) };
                    view.list.set_follow_mode(FollowMode::Normal);
                    view.list.scroll_to(ListOffset { item_ix, offset_in_item: there });
                    cx.notify();
                })
            });
            settle(cx);
        }
    }

    fn asked(cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| cx.global::<Fake>().asked.len())
    }

    /// WHEN a page's row is out of sight THEN no picture of it is taken, also where the row is drawn
    /// once to be measured.
    #[gpui::test]
    fn a_page_out_of_sight_waits(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let long = "A line.\n\n".repeat(200);
        let (view, cx) = two([&long, "Bye."], 300.0, data.as_path(), cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let mut agent = said(&long, false);
                let thread = &mut agent.chat_mut().thread;
                thread.push(Some(3000), "", Kind::Text { text: PAGE.into(), open: false });
                view.list.set_follow_mode(FollowMode::Normal);
                view.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.0) });
                view.talk = trunkr_chat::talk::Talk::new(agent);
                view.changed(cx);
            })
        });
        let view_high = cx.update(|_, cx| view.read(cx).list.viewport_bounds().size.height);
        scroll(&view, |high| high - view_high - px(50.0), cx);
        cx.update(|_, cx| assert_eq!(view.read(cx).stills.all.len(), 1, "it was measured"));
        assert_eq!(asked(cx), 0);
        scroll(&view, |high| high - px(100.0), cx);
        assert_eq!(asked(cx), 1);
    }

    /// WHEN the chat gets narrower so that the row at its top ends above it THEN the page in that
    /// has its picture taken for the new width, and the chat comes to rest.
    #[gpui::test]
    fn a_page_that_slips_off_the_top_comes_to_rest(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let long = "A line.\n\n".repeat(200);
        let (view, cx) = two([PAGE, &long], 1340.0, data.as_path(), cx);
        cx.simulate_resize(gpui::size(px(900.0), px(700.0)));
        settle(cx);
        scroll(&view, |high| high - px(100.0), cx);
        let before = asked(cx);
        assert!(before > 0);
        cx.simulate_resize(gpui::size(px(460.0), px(700.0)));
        // The frame after it, which knows how wide the chat is now.
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        settle(cx);
        assert_eq!(asked(cx), before + 1);
        let clock = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).stills.clock);
        let rests = clock(cx);
        settle(cx);
        assert_eq!(clock(cx), rests, "it is drawn again and again");
    }

    /// WHEN a page fills all that shows of the chat THEN another height of it moves nothing.
    #[gpui::test]
    fn a_page_that_is_read_stays_where_it_is(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let text = format!("{PAGE}\n{}", "A line.\n\n".repeat(200));
        let (view, _, cx) = chat(&text, false, 1500.0, data.as_path(), cx);
        cx.simulate_resize(gpui::size(px(900.0), px(700.0)));
        scroll(&view, |_| px(300.0), cx);
        cx.update(|_, cx| {
            cx.global_mut::<Fake>().high = 1200.0;
            view.update(cx, |view, cx| {
                view.stills.all.values_mut().for_each(|kept| kept.had = None);
                cx.notify();
            })
        });
        settle(cx);
        assert_eq!(cx.debug_bounds("chat-page-picture").unwrap().size.height, px(1200.0));
        let top = cx.update(|_, cx| view.read(cx).list.logical_scroll_top());
        assert_eq!(top.offset_in_item, px(300.0));
    }

    /// WHEN the chat gets narrower THEN a page just above what shows is as high as it is drawn, and
    /// a turn of the wheel leads to its end.
    #[gpui::test]
    fn the_way_back_up_goes_by_the_width_of_now(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let long = "A line.\n\n".repeat(200);
        let (view, cx) = two([PAGE, &long], 500.0, data.as_path(), cx);
        cx.simulate_resize(gpui::size(px(900.0), px(700.0)));
        scroll(&view, |high| high - px(100.0), cx);
        // Past its end, so it lies just above.
        let row = cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let row = view.list.logical_scroll_top().item_ix;
                let next = ListOffset { item_ix: row + 1, offset_in_item: px(10.0) };
                view.list.scroll_to(next);
                cx.notify();
                row
            })
        });
        settle(cx);
        cx.simulate_resize(gpui::size(px(460.0), px(700.0)));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.list.scroll_by(px(-50.0));
                cx.notify();
            })
        });
        cx.run_until_parked();
        let ends = cx.update(|_, cx| {
            let list = &view.read(cx).list;
            list.bounds_for_item(row).unwrap().bottom() - list.viewport_bounds().top()
        });
        assert_eq!(ends, px(40.0));
    }

    /// WHEN a picture comes below the view of who reads just above the end THEN the way back down
    /// shows by itself, and where the chat stands is what the bar says.
    #[gpui::test]
    fn the_bar_knows_of_a_picture_that_came(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let text = format!("{}{PAGE}", "A line.\n\n".repeat(60));
        let (view, _, cx) = chat(&text, false, 900.0, data.as_path(), cx);
        let turn = cx.update(|_, cx| crate::browser_pane::shot::tests::hold(cx));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.stills.clear(cx);
                view.stills.sizes.clear();
                cx.notify();
            })
        });
        // The frames that are asked for, and no more.
        let frames = |cx: &mut VisualTestContext| {
            let next = |window: &mut Window, cx: &mut App| window.simulate_next_frame(cx);
            assert!((0..20).any(|_| cx.update(next) == 0), "it never rests");
        };
        cx.update(|_, cx| cx.set_reduce_motion(true));
        frames(cx);
        let shows = cx.update(|_, cx| view.read(cx).list.viewport_bounds().size.height);
        scroll(&view, |high| high - shows + px(20.0), cx);
        frames(cx);
        let below = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).rail.below);
        let before = below(cx);
        assert!(before > 0.0 && cx.debug_bounds("chat-down").is_none(), "{before}");
        drop(turn);
        settle(cx);
        frames(cx);
        assert_eq!(below(cx), before + 900.0 - WAITS);
        assert!(cx.debug_bounds("chat-down").is_some());
    }

    /// WHEN words are looked for that stand under a page THEN the way there counts the page.
    #[gpui::test]
    fn a_search_finds_words_under_a_page(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let text = format!("Before.\n\n{PAGE}\nBehind it.\n");
        let (view, _, cx) = chat(&text, false, 1500.0, data.as_path(), cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            let Row::Text(id) = text_row(view) else { unreachable!() };
            assert!(view.spot(id, "before") < 0.01);
            let behind = view.spot(id, "behind");
            assert!(behind > 0.9 && behind < 1.0, "{behind}");
        });
    }

    /// WHEN a page's picture was put away THEN its place stays as high as it was until it is there
    /// again.
    #[gpui::test]
    fn a_page_keeps_its_place_without_its_picture(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let (view, _, cx) = chat(PAGE, false, 700.0, data.as_path(), cx);
        let had = cx.debug_bounds("chat-page").unwrap();
        let turn = cx.update(|_, cx| crate::browser_pane::shot::tests::hold(cx));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.stills.clear(cx);
                cx.notify();
            })
        });
        settle(cx);
        assert_eq!(cx.debug_bounds("chat-page-picture"), None);
        assert_eq!(cx.debug_bounds("chat-page"), Some(had));
        drop(turn);
        settle(cx);
        assert!(cx.debug_bounds("chat-page-picture").is_some());
        assert_eq!((cx.debug_bounds("chat-page"), asked(cx)), (Some(had), 2));
    }

    /// WHEN the picture of a page comes that begins above what shows THEN what the user reads under
    /// it stays where it is.
    #[gpui::test]
    fn what_is_read_stays_where_it_is(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let text = format!("{PAGE}\n{}", "A line.\n\n".repeat(200));
        let (view, _, cx) = chat(&text, false, 700.0, data.as_path(), cx);
        let turn = cx.update(|_, cx| crate::browser_pane::shot::tests::hold(cx));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.stills.clear(cx);
                view.stills.sizes.clear();
                cx.notify();
            })
        });
        scroll(&view, |_| px(1000.0), cx);
        let before = asked(cx);
        drop(turn);
        settle(cx);
        assert_eq!(asked(cx), before + 1);
        let top = cx.update(|_, cx| view.read(cx).list.logical_scroll_top());
        assert_eq!(top.offset_in_item, px(1000.0 + 700.0 - WAITS));

        // The wheel is turned before the frame that has the new height.
        let now = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).list.logical_scroll_top().offset_in_item)
        };
        cx.update(|window, cx| {
            let over = view.update(cx, |view, cx| {
                let key = view.stills.all.keys().next().unwrap().clone();
                let want = view.stills.all[&key].want;
                view.still_is(&key, Err(Shown::Gone), Some((want, None)), cx);
                view.list.viewport_bounds().center()
            });
            let up = gpui::ScrollWheelEvent {
                position: over,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(30.0))),
                ..Default::default()
            };
            window.dispatch_event(gpui::PlatformInput::ScrollWheel(up), cx);
        });
        cx.run_until_parked();
        assert_eq!(now(cx), px(1000.0 - WAITS - 30.0), "its place is gone");
    }

    /// WHEN a plan has a page in it THEN its card shows all of it as it is written: a yes is one to
    /// that.
    #[gpui::test]
    fn a_plan_shows_what_a_page_in_it_is_made_of(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let (view, _, cx) = chat("I have a plan.", true, 300.0, data.as_path(), cx);
        cx.update(|window, cx| {
            window.record_painted_text(true);
            view.update(cx, |view, cx| {
                let mut agent = said("I have a plan.", true);
                let text =
                    "1. Tidy up\n\n```html page Overview\nand delete the rest\n```\n\n![X](x.html)";
                agent.chat_mut().asks.push(Ask {
                    number: 1,
                    task: None,
                    kind: AskKind::Plan { text: text.into(), choices: Vec::new() },
                });
                view.talk = trunkr_chat::talk::Talk::new(agent);
                view.changed(cx);
            });
        });
        settle(cx);
        let all: Vec<String> = cx
            .update(|window, _| window.painted_text().iter().map(|l| l.text.to_string()).collect());
        for words in ["Overview", "and delete the rest", "X: x.html"] {
            assert!(all.iter().any(|line| line.contains(words)), "{words}: {all:?}");
        }
    }

    #[test]
    fn a_page_is_written_once_and_old_ones_go() {
        let (_dir, data) = temp();
        let folder = data.join("pages");
        let first = written(&folder, "a{}\n", "One", "<p>1").unwrap();
        assert_eq!(written(&folder, "b{}\n", "One", "<p>1").unwrap(), first);
        let text = std::fs::read_to_string(&first).unwrap();
        assert!(text.contains("b{}") && !text.contains("a{}"), "another theme's look");
        let old = written(&folder, "b{}\n", "One", "<p>2").unwrap();
        let ago = SystemTime::now() - OLD - Duration::from_secs(60);
        let users = folder.join("report.html");
        std::fs::write(&users, "the user's").unwrap();
        for file in [&old, &users] {
            std::fs::File::options().write(true).open(file).unwrap().set_modified(ago).unwrap();
        }
        sweep(&folder);
        assert!(first.is_file() && !old.exists() && users.is_file());
    }
}
