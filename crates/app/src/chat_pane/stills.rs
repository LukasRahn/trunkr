//! The pages of a conversation as its answers show them: a still picture of each, with the way to
//! the page itself. Trunkr writes a page of an answer into a file of its own below the data folder,
//! so it opens beside the chat and in the user's browser alike; one the agent names is the file it
//! names. The picture is taken out of sight ([`crate::browser_pane::shot`]) once its row shows, and
//! again as the chat gets another width, size or theme.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui::{App, AppContext as _, Bounds, Context, Pixels, RenderImage, Task, Window, px};
use trunkr_chat::model::Kind;
use trunkr_chat::page;
use trunkr_chat::page::wrong::{Around, Way as Does, Wrong};
use trunkr_chat::pages::Told;
use trunkr_chat::rows::Row;
use trunkr_chat::text::{Block, Source};
use trunkr_chat::versions::{Version, Versions};
use trunkr_core::chrome::{ChromeTheme, Rgba};
use trunkr_core::page_files::{Way, url_of, way_to};

use super::stage::{Beat, MORPH, SOFT, Spring};
use super::{ChatEvent, ChatView};
use crate::browser_pane::{decoded, shot};
use crate::page_rows;
use crate::page_store::{FOLDER, write_page};
use crate::pane::ChatAsks;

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
/// How high its foot is, and the frame around both.
pub(super) const FOOT: f32 = 34.0;
const FRAME: f32 = 2.0;
/// The most of the chat's height a page takes, and what it has at least however low that is.
const MOST: f32 = 0.9;
const LEAST: f32 = 120.0;
/// About how high one is that was not drawn yet: with its picture, or its title alone.
pub(super) const ABOUT_HIGH: f32 = if shot::TAKES { 420.0 } else { 36.0 };

/// Which page: the `n`th block of an entry.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Key {
    pub place: Option<String>,
    pub entry: u64,
    pub n: usize,
}

/// A page as a row shows it.
#[derive(Clone)]
pub(super) enum Still {
    /// The agent is still at it, in a place so high.
    Writes(f32),
    There(Box<There>),
}

#[derive(Clone)]
pub(super) struct There {
    pub key: Key,
    pub file: Option<PathBuf>,
    pub shown: Shown,
    /// The file the agent named, for the user to know what opens.
    pub from: Option<String>,
    /// How high what stands over its foot is now, and how clear a picture that just came.
    pub high: f32,
    pub clear: f32,
    /// Its picture is higher than that will ever be.
    pub cut: bool,
    /// Which version it is, of how many.
    pub version: Option<[usize; 2]>,
    /// An older version than the newest: folded to a line, or opened by the user.
    pub older: Option<Older>,
    /// It is one of so many that only a line of it shows.
    pub line: bool,
    /// The answer ended within it.
    pub broke_off: bool,
    /// It is open beside the chat.
    pub beside: bool,
    /// The keys are at it.
    pub at: bool,
}

impl There {
    /// What is wrong with it.
    pub fn wrong(&self) -> Option<&Wrong> {
        if self.broke_off { Some(&Wrong::BrokeOff) } else { self.shown.wrong() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Older {
    Folded,
    Open,
}

#[derive(Clone)]
pub(super) enum Shown {
    /// Its picture is on its way; the width and the height of the one it had.
    Waits(Option<[f32; 2]>),
    Here(Picture),
    /// No picture, but the page is there: why, where one was to come.
    Bare(Option<Wrong>),
    /// The file is not there.
    Gone,
    /// It is not to be looked at, as a link leads to it, or it could not be written.
    Held,
}

#[derive(Clone)]
pub(super) struct Picture {
    pub image: Arc<RenderImage>,
    /// As it is drawn at the width it was taken for.
    wide: f32,
    high: f32,
    pub around: Around,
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
    /// It is to be seen: of a page that is one line only its file is made.
    whole: bool,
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

/// The place over a page's foot: as high as its picture, or on its way there.
struct Stand {
    high: Spring,
    clear: Spring,
    /// How far it is moved in, and the width and the most of a height it was measured for.
    inset: f32,
    fits: [f32; 2],
    /// One of too many of an answer.
    line: bool,
    /// Its page is one line now, being an older version.
    folded: bool,
    writes: bool,
    /// The last frame it was drawn in.
    drawn: u64,
}

impl Stand {
    /// How high it is drawn.
    fn now(&self) -> f32 {
        self.high.now.round().max(0.0)
    }
}

/// The pages of a chat.
#[derive(Default)]
pub(super) struct Stills {
    /// The user wants no pages: each is the code it is written in.
    pub off: bool,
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
    stands: HashMap<Key, Stand>,
    /// Which version each page is, by the place in the chat it stands in.
    versions: HashMap<Option<String>, Versions>,
    /// The older versions the user has opened.
    pub opened: HashSet<Key>,
    beat: Beat,
    /// Whether a place was on its way in the last frame.
    moves: bool,
    frame: u64,
    /// The height of the chat, and the most its list had of it: the page does not follow the field,
    /// which grows with what is typed.
    room: [f32; 2],
    /// By how much the pages of an entry above what is read have grown since the last frame.
    grown: Option<(u64, f32)>,
    /// The addresses the panes beside the chat show.
    beside: Vec<String>,
    /// The chat is not drawn: the width it had last may be one it had on its way out of sight.
    away: bool,
    /// The page the keys are at, or else the pin; and the page the chat is on its way to, with how
    /// many frames that may take.
    pub at: Option<Key>,
    pub pin: Option<u64>,
    pub goes: Option<(Key, u8)>,
    /// Rows get another height in the next frame. What is drawn beside them goes by the frame
    /// before, and takes one more.
    pub moved: bool,
    /// Where those of the last frame lie.
    pub places: Vec<(Bounds<Pixels>, Key)>,
}

impl Stills {
    /// Nothing of it is needed any more. How high the pages were stays a good guess.
    pub fn clear(&mut self, cx: &mut App) {
        self.stands.clear();
        self.opened.clear();
        self.versions.clear();
        free(self.all.drain().filter_map(|(_, kept)| kept.shown.image()).collect(), cx);
    }

    /// The next frame is being drawn.
    pub fn begin_frame(&mut self) {
        self.places.clear();
        self.frame += 1;
        self.frames = [self.clock, self.frames[0]];
    }

    /// How often another picture came for `row`.
    pub fn came(&self, row: &Row) -> u64 {
        let Row::Text(id) = row else { return 0 };
        self.came.get(id).copied().unwrap_or_default()
    }

    /// About how high a page of `entry` is, by those that were drawn.
    pub fn about_high(&self, entry: u64) -> f32 {
        let of = self.stands.iter().filter(|(key, _)| key.entry == entry);
        let (n, sum) = of.fold((0.0, 0.0), |(n, sum), (_, at)| (n + 1.0, sum + at.high.to));
        if n > 0.0 { sum / n + FOOT } else { ABOUT_HIGH }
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

    /// The look the pages have now as a style sheet.
    pub fn css(&mut self, t: &ChromeTheme) -> Arc<str> {
        self.dress(t);
        self.css.clone()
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
        if shot::TAKES { Shown::Waits(self.sizes.get(key).copied()) } else { Shown::Bare(None) }
    }
}

impl Stills {
    /// Whether only a line of the page of `key` shows, which opens it in its place.
    pub fn is_folded(&self, key: &Key) -> bool {
        self.stands.get(key).is_some_and(|stand| stand.folded)
    }

    pub fn file(&self, key: &Key) -> Option<PathBuf> {
        self.all.get(key)?.file.clone()
    }

    /// Which version the page of `key` is, once it is written.
    pub fn version(&self, key: &Key) -> Option<Version> {
        self.versions.get(&key.place)?.at(key.entry, key.n)
    }

    /// What was told of the page in `file` in the agent's own answers.
    pub fn told(&self, file: &str) -> Option<&Told> {
        self.versions.get(&None)?.told(file)
    }

    /// Whether the page of `key` is folded to a line: there is a newer one. One that stands there
    /// whole stays until that has its picture.
    fn folds(&self, key: &Key, version: Option<&Version>) -> bool {
        let Some((entry, n)) = version.and_then(|version| version.newest) else { return false };
        if self.opened.contains(key) {
            return false;
        }
        let newest = self.all.get(&Key { place: key.place.clone(), entry, n });
        let comes = newest.is_none_or(|kept| matches!(kept.shown, Shown::Waits(_)));
        let whole = self.stands.get(key).is_some_and(|stand| !stand.folded && !stand.writes);
        let seen = self.all.get(key).is_some_and(|kept| matches!(kept.shown, Shown::Here(_)));
        !(comes && whole && seen)
    }

    /// The place of a page that is drawn now: how high it is, and how clear its picture. One that was
    /// not in the last frame is where it goes at once.
    fn stand(
        &mut self,
        key: &Key,
        inset: f32,
        fits: [f32; 2],
        [line, folded, writes]: [bool; 3],
        shown: &Shown,
    ) -> &Stand {
        let frame = self.frame;
        let stand = self.stands.entry(key.clone()).or_insert_with(|| Stand {
            high: Spring::new(0.0, MORPH),
            clear: Spring::new(0.0, SOFT),
            inset,
            fits,
            line,
            folded,
            writes,
            drawn: 0,
        });
        let seen = stand.drawn + 1 >= frame;
        (stand.inset, stand.line, stand.writes, stand.drawn) = (inset, line, writes, frame);
        if !seen {
            stand.folded = folded;
            stand.aim(shown, fits, true);
        }
        stand
    }
}

impl Stand {
    /// Where it goes with `shown` in it, `fits` wide and high at the most; at once where `now`.
    fn aim(&mut self, shown: &Shown, fits: [f32; 2], now: bool) {
        self.fits = fits;
        let high = match self.line || self.folded {
            true => 0.0,
            false if self.writes => WAITS,
            false => shown.high(fits[0]).min(fits[1]),
        };
        let clear = f32::from(u8::from(matches!(shown, Shown::Here(_))));
        (self.high.to, self.clear.to) = (high, clear);
        if now {
            self.high.set(high);
        }
        // What is gone does not fade: there is nothing left of it.
        if now || clear == 0.0 {
            self.clear.set(clear);
        }
    }
}

/// Whether one of the addresses `urls` is the page in `file`. One of the app's own is known by its
/// name: that is another one for each page, and its folder may be spelled in several ways.
fn shows(urls: &[String], file: &Path) -> bool {
    if urls.is_empty() {
        return false;
    }
    let name = file.file_name().and_then(|name| name.to_str());
    let own = name.filter(|name| page::is_file_name(name));
    let at = if own.is_none() { url_of(file) } else { None };
    let is = |url: &String| match own {
        Some(name) => url.starts_with("file:") && url.rsplit('/').next() == Some(name),
        None => at.as_ref() == Some(url),
    };
    urls.iter().any(is)
}

/// How wide the picture of a page is that is moved in so far in a row with `room`.
fn wide_in(room: f32, inset: f32) -> f32 {
    (room - inset - FRAME).floor().max(100.0)
}

/// The most of a picture that shows in a list so high; nothing is known of that before its first
/// frame.
fn most(list: f32) -> f32 {
    if list <= 0.0 { f32::INFINITY } else { (list * MOST - FOOT - FRAME).max(LEAST).floor() }
}

impl Picture {
    /// The ground of the page where it is cut, `part` of it from the top: at its left edge.
    pub fn ground_at(&self, part: f32) -> Option<Rgba> {
        let size = self.image.size(0);
        let (wide, high) = (size.width.0.max(0) as usize, size.height.0.max(0) as usize);
        let row = ((part * high as f32) as usize).min(high.checked_sub(1)?);
        let at = (row * wide + 1.min(wide)) * 4;
        let &[b, g, r, _] = self.image.as_bytes(0)?.get(at..at + 4)? else { return None };
        Some(Rgba { r, g, b, a: 1.0 })
    }
}

impl Shown {
    /// How high the place of its picture is, `wide`.
    pub fn high(&self, wide: f32) -> f32 {
        let [was, high] = match self {
            Shown::Here(picture) => [picture.wide, picture.high],
            Shown::Waits(Some(size)) => *size,
            Shown::Waits(None) => return WAITS,
            Shown::Bare(_) | Shown::Gone | Shown::Held => return 0.0,
        };
        // One for another width stands in until its own is there.
        let by = if (was - wide).abs() < 1.5 { 1.0 } else { wide / was };
        (high * by).round().max(1.0)
    }

    /// What is wrong with the page.
    pub fn wrong(&self) -> Option<&Wrong> {
        match self {
            Shown::Here(picture) => picture.around.wrong.as_ref(),
            Shown::Bare(wrong) => wrong.as_ref(),
            Shown::Waits(_) | Shown::Gone | Shown::Held => None,
        }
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
        if self.stills.off || !page::may_have(text) {
            return HashMap::new();
        }
        let (blocks, writes) = (self.page(*id, text), *open);
        let pages = blocks.iter().enumerate().filter_map(|(n, block)| match block {
            Block::Page { depth, title, what, open } => Some((n, *depth, title, what, *open)),
            _ => None,
        });
        let mut all = HashMap::new();
        for (nth, (n, depth, title, what, open)) in pages.enumerate() {
            let key = Key { place: self.place.clone(), entry: *id, n };
            let version = self.stills.version(&key);
            let folded = self.stills.folds(&key, version.as_ref());
            let line = nth >= page::MAX;
            let is_written = open && writes && matches!(what, Source::Html(_));
            let broke_off = matches!(what, Source::Html(html) if open && page::broke_off(html));
            let inset = super::rich::inset(depth);
            // How wide the chat is comes with its first frame.
            let known = f32::from(self.body.get().size.width) > 0.0;
            let wide = wide_in(room, inset);
            let (file, shown) = if is_written || !known {
                (None, self.stills.waits(&key))
            } else {
                self.still(&key, title, what, (wide, !line && !folded), window, cx)
            };
            let fits = [wide, most(self.stills.room[1])];
            let stand = self.stills.stand(&key, inset, fits, [line, folded, is_written], &shown);
            let (high, clear) = (stand.now(), stand.clear.now);
            let cut = shown.high(wide) > stand.high.to + 1.0;
            if is_written {
                all.insert(n, Still::Writes(high));
                continue;
            }
            if matches!((what, &shown), (Source::Html(_), Shown::Held)) {
                // It could not be written: its code says what it is.
                continue;
            }
            let from = file.as_ref().filter(|_| matches!(what, Source::File(_)));
            let from = from.map(|file| file.strip_prefix(&self.folder).unwrap_or(file));
            let from = from.map(|file| file.display().to_string());
            // One that only waits for the newest's picture is folded by nobody but that.
            let older = match folded {
                true => Some(Older::Folded),
                false => self.stills.opened.contains(&key).then_some(Older::Open),
            };
            let version = version.and_then(|version| self.number_of(&version, cx));
            let at = self.stills.at.as_ref() == Some(&key);
            let beside = file.as_deref().is_some_and(|file| shows(&self.stills.beside, file));
            let there = There {
                key,
                file,
                shown,
                from,
                high,
                clear,
                cut,
                version,
                older,
                line,
                broke_off,
                beside,
                at,
            };
            all.insert(n, Still::There(Box::new(there)));
        }
        all
    }

    /// Which version it is, of how many: the list of all pages knows of those before what there is of
    /// the conversation here.
    fn number_of(&self, version: &Version, cx: &mut App) -> Option<[usize; 2]> {
        let listed = crate::page_store::store(cx).read(cx).pages();
        let page = listed.with_file(&version.file, self.talk_id());
        let listed =
            page.and_then(|page| Some([page.number_of(&version.file)?, page.versions().len()]));
        let listed = listed.filter(|[_, all]| *all > version.all);
        Some(listed.unwrap_or([version.number, version.all])).filter(|[_, all]| *all > 1)
    }

    /// Before the rows are laid out: each page that shows is as high as it is to be, or a step
    /// further on its way.
    pub(super) fn move_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let off = !crate::page_store::are_on(cx);
        if std::mem::replace(&mut self.stills.off, off) != off {
            self.stills.clear(cx);
            self.list.remeasure();
        }
        self.follow_versions();
        let area = f32::from(self.body.get().size.height);
        let list = f32::from(self.list.viewport_bounds().size.height);
        let had = if self.stills.room[0] == area { self.stills.room[1] } else { 0.0 };
        self.stills.room = [area, had.max(list)];
        let room = self.row_room();
        let secs = self.stills.beat.passed(self.stills.moves);
        let still = !trunkr_ui::motion::moving(cx);
        self.stills.moves = false;
        let mut again = false;
        let drawn: HashSet<Key> = self.stills.places.iter().map(|(_, key)| key.clone()).collect();
        for key in drawn {
            let version = self.stills.version(&key);
            let folded = self.stills.folds(&key, version.as_ref());
            let below = self.reads_below(&key);
            let shown = self.stills.all.get(&key).map(|kept| &kept.shown);
            let shown = shown.cloned().unwrap_or(Shown::Waits(None));
            let Some(stand) = self.stills.stands.get_mut(&key) else { continue };
            stand.folded = folded;
            let fits = [wide_in(room, stand.inset), most(self.stills.room[1])];
            let was = stand.now();
            stand.aim(&shown, fits, still || stand.fits != fits);
            stand.high.run(secs);
            stand.clear.run(secs);
            again |= !stand.high.rests() || !stand.clear.rests();
            let more = stand.now() - was;
            if more != 0.0 {
                self.stills.moved = true;
                if below {
                    let was = self.stills.grown.filter(|(entry, _)| *entry == key.entry);
                    self.stills.grown = Some((key.entry, was.map_or(0.0, |(_, more)| more) + more));
                }
            }
        }
        self.stills.moves = again;
        if again {
            window.request_animation_frame();
        }
        self.follow_goal(window, cx);
    }

    /// Learns which pages have ended since the last time. The rows of what was the newest version of
    /// one are measured anew.
    fn follow_versions(&mut self) {
        let Some(thread) = self.talk.chat().thread_of(self.place.as_deref()) else { return };
        let versions = self.stills.versions.entry(self.place.clone()).or_default();
        let before = versions.follow(thread);
        if !before.is_empty() {
            before.into_iter().for_each(|entry| *self.stills.came.entry(entry).or_default() += 1);
            self.lay_out();
        }
    }

    /// Whether the chat is not drawn, as another pane has the tab or its tab is not in front.
    pub(crate) fn is_away(&self) -> bool {
        self.stills.away
    }

    pub(crate) fn set_away(&mut self, away: bool, cx: &mut Context<Self>) {
        self.stills.away = away;
        if !away {
            // It comes back as narrow as it went, and grows from there.
            let now = cx.background_executor().now();
            let there = |kept: &&mut Kept| matches!(kept.shown, Shown::Here(_));
            self.stills.all.values_mut().filter(there).for_each(|kept| kept.since = now);
        }
    }

    /// The panes beside the chat show `urls`.
    pub(crate) fn hear_beside(&mut self, urls: &[String], cx: &mut Context<Self>) {
        if self.stills.beside != urls {
            self.stills.beside = urls.to_vec();
            cx.notify();
        }
    }

    /// Opens an older version in its place, or folds it again.
    pub(super) fn fold_page(&mut self, key: &Key, cx: &mut Context<Self>) {
        if !self.stills.opened.remove(key) {
            self.stills.opened.insert(key.clone());
        }
        cx.notify();
    }

    /// Takes the picture of a page once more.
    pub(super) fn page_again(&mut self, key: &Key, cx: &mut Context<Self>) {
        let clock = cx.background_executor().now();
        let waits = self.stills.waits(key);
        if let Some(kept) = self.stills.all.get_mut(key) {
            (kept.had, kept.failed, kept.shown) = (None, (0, clock), waits);
            kept.since = clock.checked_sub(STEADY).unwrap_or(clock);
            cx.notify();
        }
    }

    /// One page; what of it is not there yet, or not as it should be now, is on its way.
    fn still(
        &mut self,
        key: &Key,
        title: &str,
        what: &Source,
        (wide, whole): (f32, bool),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<PathBuf>, Shown) {
        let look = self.stills.dress(trunkr_ui::chrome(cx));
        let scale = window.scale_factor();
        let want = Want { wide, zoom: self.size / PLAIN, scale, look, whole };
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
        let waits = self.stills.waits(key);
        let kept = self.stills.all.get_mut(key).expect("it was put there");
        kept.at = now;
        let was = std::mem::replace(&mut kept.want, want);
        if was != want {
            // Only one that is drawn wider or larger may go on with that.
            let grows = Want { whole, ..was } != want;
            kept.since = if grows { clock } else { clock.checked_sub(STEADY).unwrap_or(clock) };
            if whole && !was.whole && matches!(kept.shown, Shown::Bare(_)) {
                kept.shown = waits;
            }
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
        let there = self.place == key.place && !self.stills.away;
        let row = self.shown.iter().position(is).filter(|_| there);
        let lies = row.and_then(|row| self.list.bounds_for_item(row));
        lies.is_some_and(|at| at.top() < self.list.viewport_bounds().bottom())
    }

    /// What became of a page: its file, and its picture where a new one was to be taken or why it has none.
    fn still_is(
        &mut self,
        key: &Key,
        found: Found,
        taken: Option<(Want, Result<Picture, Option<Wrong>>)>,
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
            (Some((want, Ok(picture))), None) => {
                (kept.had, kept.failed.0) = (Some(want), 0);
                Shown::Here(picture)
            }
            (Some((want, Err(wrong))), None) => {
                kept.had = Some(want);
                let tries = wrong.as_ref().is_some_and(|wrong| wrong.way() == Does::Again);
                let failed = if tries { kept.failed.0.saturating_add(1) } else { 0 };
                kept.failed = (failed, cx.background_executor().now());
                if tries && matches!(&kept.shown, Shown::Here(was) if was.stamp == kept.stamp) {
                    // Better one for another width than none.
                    return cx.notify();
                }
                Shown::Bare(wrong)
            }
        };
        let old = std::mem::replace(&mut kept.shown, now);
        if let Shown::Here(picture) = &kept.shown {
            self.stills.sizes.insert(key.clone(), [picture.wide, picture.high]);
        }
        free(old.image().into_iter().collect(), cx);
        self.stills.sweep(cx);
        // Its row may be another height now, and only that is measured again: rows out of sight
        // would be drawn for it, and have their pictures taken again where there are too many. And
        // those of the versions before it, which are a line from now on.
        let versions = self.stills.versions.get(&key.place);
        let before = versions.map(|all| all.before(key.entry, key.n)).unwrap_or_default();
        for entry in before.into_iter().chain([key.entry]) {
            *self.stills.came.entry(entry).or_default() += 1;
        }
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
        let goes = |row: &page_rows::PageRow| {
            let (file, way) = (file.clone(), row.way);
            self.entry(row.label, row.icon, cx, move |_, _, cx| {
                cx.emit(ChatEvent::Asks(ChatAsks::Page(file.clone(), way)));
            })
        };
        page_rows::menu(page_rows::of(&file, self.talk_id(), cx), goes)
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
            match html {
                Source::File(target) => named(&target, &folder),
                Source::Html(html) => {
                    let own = own.ok_or(Shown::Held)?;
                    let file = write_page(&own, &css, &name, &html);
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
                v.still_is(key, found, Some((want, Err(None))), cx);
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
    let whole = this.read_with(cx, |v, _| Some(v.stills.all.get(key)?.want.whole)).ok()??;
    if !shot::TAKES || !whole {
        // Its file is all there is to it here.
        let done = this.update(cx, |v, _| {
            let kept = v.stills.all.get_mut(key)?;
            let other = kept.want.look != look || shot::TAKES && kept.want.whole;
            kept.had = (!other).then_some(kept.want);
            if !other && matches!(kept.shown, Shown::Waits(_)) {
                kept.shown = Shown::Bare(None);
            }
            // Made again where the theme is another one since, or it is to be seen after all.
            Some(other)
        });
        return done.ok()?;
    }
    let turn = shot::turn(cx).await?;
    // It may have been scrolled away while others had their turn: then it waits until it shows.
    let want = this.read_with(cx, |v, _| {
        let kept = v.stills.all.get(key).filter(|_| v.in_sight(key))?;
        Some((kept.want, clock.now().duration_since(kept.since) >= STEADY))
    });
    let (want, rests) = want.ok()??;
    if want.look != look || !want.whole || !rests {
        // The theme is another one since: the file has the look of the one before. Or the chat is
        // being drawn wider again.
        return Some(true);
    }
    let shot = shot::take(turn, file, want.wide, want.zoom, cx).await;
    let picture = match shot {
        // Nothing shows on it, so nothing is shown of it.
        Ok(shot) if shot.around.empty => Err(shot.around.wrong.or(Some(Wrong::Empty))),
        Ok(shot) => {
            let (high, around) = (shot.high, shot.around);
            let image = cx.background_spawn(async move { decoded(&shot.png) }).await;
            let picture = |image| Picture { image, wide: want.wide, high, around, stamp };
            image.map(picture).ok_or(Some(Wrong::NoPicture))
        }
        Err(wrong) => Err(Some(wrong)),
    };
    this.update(cx, |v, cx| {
        v.still_is(key, found, Some((want, picture)), cx);
        v.stills.all.get(key).map(|kept| kept.want != want)
    })
    .ok()?
}

#[cfg(all(test, page))]
pub(super) mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{Entity, FollowMode, ListOffset, Modifiers, TestAppContext, VisualTestContext};
    use trunkr_chat::engine::{Engine, Starting};
    use trunkr_chat::model::{Ask, AskKind, Outcome};

    use trunkr_core::flags::Flags;

    use super::*;
    use crate::browser_pane::shot::tests::Fake;
    use crate::pane::PageWay;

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

    pub type Asked = Rc<RefCell<Vec<(PathBuf, PageWay)>>>;

    /// A folder that goes with the test, and the way to it without a link: macOS has one there.
    pub fn temp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        // Windows' `\\?\` is the spelling of a device.
        let real = PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"));
        (dir, real)
    }

    /// A chat in which `text` was said, with a data folder of its own and pages `high`.
    pub fn chat<'a>(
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
            // All stands at once where it goes.
            cx.set_reduce_motion(true);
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
    pub fn settle(cx: &mut VisualTestContext) {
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
    /// and one on the words under it open the page beside the chat, and its menu has the rest.
    #[gpui::test]
    fn a_page_shows_and_opens_both_ways(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let (view, asked, cx) = chat(PAGE, false, 300.0, data.as_path(), cx);
        let picture = cx.debug_bounds("chat-page-picture").expect("no picture");
        assert_eq!(picture.size.height, px(300.0));
        assert_eq!(cx.debug_bounds("chat-page-image"), Some(picture), "it keeps to its place");
        // Without a display (a check run on Linux) no pane can hold a page.
        let beside = Flags::this_build().browser_pane;
        let click = |at: Bounds<Pixels>, cx: &mut VisualTestContext| {
            cx.simulate_click(at.center(), Modifiers::none());
            asked.borrow_mut().pop().expect("a click did nothing")
        };
        let (file, way) = click(picture, cx);
        assert_eq!(way, if beside { PageWay::Beside } else { PageWay::Browser });
        let text = std::fs::read_to_string(&file).unwrap();
        for has in [page::RULES, "<b>1</b>", "Sales", "<style>\n:root{"] {
            assert!(text.contains(has), "{has}");
        }
        assert!(file.starts_with(data.join(FOLDER)));
        let button = cx.debug_bounds("button:page-beside-1");
        assert_eq!(button.is_some(), beside);
        if let Some(button) = button {
            assert_eq!(click(button, cx), (file, PageWay::Beside));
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
        let list = crate::workspace::PAGES;
        let all =
            ["Open beside", "Open in browser", "Show in folder", "Copy as picture", "Keep", list];
        assert_eq!(labels, all[usize::from(!beside)..]);
    }

    /// WHEN the user switches pages off THEN one in an answer is the code it is written in, no
    /// engine starts for it, and it is not listed; switched on again it shows as before.
    #[gpui::test]
    fn without_pages_an_answer_has_the_code(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let (view, _, cx) = chat("Hello", false, 300.0, data.as_path(), cx);
        let switch = |on: bool, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                crate::config::set_setting(cx, crate::page_store::SWITCH, on.into());
                cx.refresh_windows();
            });
            settle(cx);
        };
        let shows = |cx: &mut VisualTestContext| cx.debug_bounds("chat-page-picture").is_some();
        switch(false, cx);
        view.update(cx, |view, cx| {
            view.talk = trunkr_chat::talk::Talk::new(said(PAGE, false));
            view.changed(cx);
        });
        settle(cx);
        assert!(!shows(cx) && cx.update(|_, cx| cx.global::<Fake>().asked.is_empty()));
        let row = view.update(cx, |view, _| text_row(view));
        let places = |view: &ChatView| view.stills.places.len();
        assert_eq!(view.update(cx, |view, _| places(view)), 0);
        let stills = cx.update(|window, cx| {
            view.update(cx, |view, cx| view.stills_of(&row, 700.0, window, cx).len())
        });
        assert_eq!(stills, 0);
        switch(true, cx);
        assert!(shows(cx));
        switch(false, cx);
        assert!(!shows(cx));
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

    /// WHEN the chat goes out of sight as it gets narrower THEN no picture is taken for that width, and
    /// the one it had is there as it comes back.
    #[gpui::test]
    fn a_chat_on_its_way_out_keeps_its_pictures(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let (view, _, cx) = chat(PAGE, false, 300.0, data.as_path(), cx);
        let wide = cx.update(|_, cx| cx.global::<Fake>().asked[0].1);
        cx.simulate_resize(gpui::size(px(400.0), px(700.0)));
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |view, cx| view.set_away(true, cx)));
        settle(cx);
        let widths = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.global::<Fake>().asked.iter().map(|a| a.1).collect::<Vec<_>>())
        };
        assert_eq!(widths(cx), [wide]);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.set_away(false, cx);
                cx.notify();
            })
        });
        // It is as narrow as it went for a moment.
        cx.run_until_parked();
        cx.simulate_resize(gpui::size(px(1600.0), px(900.0)));
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        settle(cx);
        assert!(widths(cx).iter().all(|its| *its == wide), "{:?}", widths(cx));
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
                    Shown::Bare(_) => bare && kept.file.is_some(),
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
                        matches!(view.stills.all[&key].shown, Shown::Bare(_))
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
                    Still::There(there) => there.from,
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
                    want: Want { wide: 1.0, zoom: 1.0, scale: 1.0, look: 1, whole: true },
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
                view.still_is(&key, Ok((file, None)), Some((want, Err(None))), cx);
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

    /// WHEN a page is higher than the chat THEN it takes nine tenths of that and says that it goes
    /// on, and what is read under it stays where it is as it gets lower.
    #[gpui::test]
    fn a_long_page_leaves_room_for_the_chat(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let text = format!("{PAGE}\n{}", "A line.\n\n".repeat(200));
        let (view, _, cx) = chat(&text, false, 1500.0, data.as_path(), cx);
        cx.simulate_resize(gpui::size(px(900.0), px(700.0)));
        scroll(&view, |_| px(0.0), cx);
        let picture = |cx: &mut VisualTestContext| {
            f32::from(cx.debug_bounds("chat-page-picture").unwrap().size.height)
        };
        let room = cx.update(|_, cx| f32::from(view.read(cx).list.viewport_bounds().size.height));
        let high = picture(cx);
        assert!(high + FOOT <= room * 0.9 && high + FOOT > room * 0.85, "{high} of {room}");
        assert!(painted(&view, cx).iter().any(|words| words == "Goes on"));
        assert_eq!(asked(cx), 1, "it is cut as it is drawn");

        scroll(&view, |_| px(300.0), cx);
        cx.update(|_, cx| {
            cx.global_mut::<Fake>().high = 200.0;
            view.update(cx, |view, cx| {
                view.stills.all.values_mut().for_each(|kept| kept.had = None);
                cx.notify();
            })
        });
        settle(cx);
        assert_eq!(picture(cx), 200.0);
        let top = cx.update(|_, cx| view.read(cx).list.logical_scroll_top());
        assert_eq!(top.offset_in_item, px(300.0 - (high - 200.0)));
        assert!(!painted(&view, cx).iter().any(|words| words == "Goes on"));
    }

    /// What of the chat was painted, in words.
    fn painted(view: &Entity<ChatView>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|window, _| window.record_painted_text(true));
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
        let all = |window: &mut Window, _: &mut App| {
            window.painted_text().iter().map(|line| line.text.to_string()).collect()
        };
        let all = cx.update(all);
        cx.update(|window, _| window.record_painted_text(false));
        all
    }

    /// A chat in which each of `said` was the answer to a message of its own.
    pub fn turns(said: &[&str]) -> Box<Starting> {
        let mut agent = Box::new(Starting::default());
        let thread = &mut agent.chat_mut().thread;
        for (n, text) in said.iter().enumerate() {
            let at = Some(1000 * (n as u64 + 1));
            thread.begin(at);
            thread.push(at, "", Kind::Text { text: (*text).into(), open: false });
            thread.end(at, Outcome::Done);
        }
        agent
    }

    /// The pages as the last frame had them, without their frame, in the order they stand in.
    fn all_shown(view: &Entity<ChatView>, cx: &mut VisualTestContext) -> Vec<(f32, Option<bool>)> {
        cx.update(|_, cx| {
            let stills = &view.read(cx).stills;
            let of = stills.places.iter().map(|(at, key)| {
                let folds = stills.version(key).filter(|version| version.newest.is_some());
                let folds = folds.map(|_| stills.stands[key].folded);
                (f32::from(at.size.height), folds)
            });
            of.collect()
        })
    }

    /// WHEN a page gets a new version THEN the one before stays until that has its picture, and is
    /// a line from then on; a click opens it in its place, and Hide folds it again.
    #[gpui::test]
    fn an_older_version_is_one_line(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let (view, _, cx) = chat(PAGE, false, 200.0, data.as_path(), cx);
        cx.simulate_resize(gpui::size(px(900.0), px(900.0)));
        settle(cx);
        let whole = 200.0 + FOOT;
        assert_eq!(all_shown(&view, cx), [(whole, None)]);
        let turn = cx.update(|_, cx| crate::browser_pane::shot::tests::hold(cx));
        let newer = PAGE.replace("<b>1</b>", "<b>2</b>");
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.talk = trunkr_chat::talk::Talk::new(turns(&[PAGE, &newer]));
                view.changed(cx);
            })
        });
        settle(cx);
        let waits = WAITS + FOOT;
        assert_eq!(all_shown(&view, cx), [(whole, Some(false)), (waits, None)]);
        drop(turn);
        settle(cx);
        let line = FOOT;
        assert_eq!(all_shown(&view, cx), [(line, Some(true)), (whole, None)]);
        assert_eq!(asked(cx), 2, "nothing is taken anew");
        let words = painted(&view, cx);
        assert!(["1 of 2", "2 of 2"].iter().all(|w| words.iter().any(|has| has == w)), "{words:?}");

        let lies = cx.update(|_, cx| view.read(cx).stills.places[0].0.center());
        cx.simulate_click(lies, Modifiers::none());
        settle(cx);
        assert_eq!(all_shown(&view, cx), [(whole, Some(false)), (whole, None)]);
        let hide = cx.debug_bounds("button:page-hide-1").expect("there is no way back");
        cx.simulate_click(hide.center(), Modifiers::none());
        settle(cx);
        assert_eq!(all_shown(&view, cx), [(line, Some(true)), (whole, None)]);
    }

    /// WHEN something is wrong with a page THEN its foot says what, and the one thing to do about
    /// it: words for the agent, which wait in the field, or another try.
    #[gpui::test]
    fn what_is_wrong_with_a_page_has_one_way_on(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let (view, _, cx) = chat(PAGE, false, 200.0, data.as_path(), cx);
        let becomes = |wrong: Wrong, high: f32, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let fake = cx.global_mut::<Fake>();
                (fake.high, fake.around.empty) = (high, wrong == Wrong::Empty);
                fake.around.wrong = Some(wrong).filter(|wrong| *wrong != Wrong::Empty);
                view.update(cx, |view, cx| {
                    let key = view.stills.all.keys().next().unwrap().clone();
                    view.page_again(&key, cx);
                })
            });
            settle(cx);
        };
        let at = "button:page-wrong-way-1";
        let script = || Wrong::Script("total is not defined".into());
        for (wrong, high, says, button) in [
            (script(), 200.0, "A script failed", "Tell the agent"),
            (Wrong::Load("a.js".into()), 200.0, "Part of it did not load", "Tell the agent"),
            (Wrong::Empty, 200.0, "Empty page", "Tell the agent"),
            (Wrong::TookLong, 0.0, "It took too long", "Try again"),
            (Wrong::NoPicture, 0.0, "No picture", "Try again"),
        ] {
            becomes(wrong, high, cx);
            let words = painted(&view, cx);
            for has in [says, button] {
                assert!(words.iter().any(|line| line == has), "{has}: {words:?}");
            }
            let picture = cx.debug_bounds("chat-page-picture").is_some();
            assert_eq!(picture, high > 0.0 && says != "Empty page", "{says}");
        }
        let before = asked(cx);
        cx.update(|_, cx| *cx.global_mut::<Fake>() = Fake { high: 200.0, ..Fake::default() });
        let button = cx.debug_bounds(at).unwrap().center();
        cx.simulate_click(button, Modifiers::none());
        settle(cx);
        assert_eq!(asked(cx), 1, "it is tried at once, {before} times before");
        assert!(cx.debug_bounds(at).is_none());

        becomes(script(), 200.0, cx);
        let button = cx.debug_bounds(at).unwrap().center();
        cx.simulate_click(button, Modifiers::none());
        settle(cx);
        let (field, said) = cx.update(|_, cx| {
            let view = view.read(cx);
            let field = view.composer.read(cx).input().read(cx).text().to_string();
            (field, view.chat().thread.entries().len())
        });
        assert!(field.contains("Sales") && field.contains("total is not defined"), "{field}");
        assert_eq!(said, 1, "nothing is sent");
    }

    /// WHEN an answer ends within a page THEN its foot says so, and nothing of one that only lacks
    /// its last fence.
    #[gpui::test]
    fn a_page_that_broke_off_says_so(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let cut = "```html page Sales\n<p>The first part is here, and then it bro";
        let (view, _, cx) = chat(cut, false, 200.0, data.as_path(), cx);
        let says = |words: &[String]| words.iter().any(|line| line == "It broke off");
        assert!(says(&painted(&view, cx)));
        assert!(cx.debug_bounds("chat-page-picture").is_some(), "what there is of it shows");
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.talk = trunkr_chat::talk::Talk::new(said(&format!("{cut}ke</p>\n"), false));
                view.changed(cx);
            })
        });
        settle(cx);
        assert!(!says(&painted(&view, cx)));
    }

    /// WHEN an answer has more pages than get a picture THEN those are a line that opens them.
    #[gpui::test]
    fn one_page_too_many_is_a_line(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let page = |n: usize| format!("```html page Page {n}\n<p>{n}</p>\n```\n\n");
        let text: String = (0..=page::MAX).map(page).collect();
        let (view, opened, cx) = chat(&text, false, 100.0, data.as_path(), cx);
        cx.simulate_resize(gpui::size(px(900.0), px(3000.0)));
        settle(cx);
        let last = format!("Page {}", page::MAX);
        let shown = all_shown(&view, cx);
        assert_eq!(shown.len(), page::MAX + 1);
        assert_eq!(shown[page::MAX].0, FOOT);
        assert!(shown[..page::MAX].iter().all(|(high, _)| *high == 100.0 + FOOT));
        assert_eq!(asked(cx), page::MAX);
        let words = painted(&view, cx);
        assert!(words.contains(&last) && !words.iter().any(|w| w.contains("<p>")), "{words:?}");
        if Flags::this_build().browser_pane {
            let at = format!("button:page-beside-{}", page::MAX);
            let at = cx.debug_bounds(Box::leak(at.into_boxed_str())).expect("no way to it");
            cx.simulate_click(at.center(), Modifiers::none());
            let (file, _) = opened.borrow_mut().pop().expect("it does not open");
            assert!(std::fs::read_to_string(file).unwrap().contains(&last));
        }
    }

    /// WHEN a picture comes THEN its place grows to it step by step, and in each step what is read
    /// under it stays where it is.
    #[gpui::test]
    fn a_place_grows_to_its_picture(cx: &mut TestAppContext) {
        let (_dir, data) = temp();
        let text = format!("{PAGE}\n{}", "A line.\n\n".repeat(200));
        let (view, _, cx) = chat(&text, false, 400.0, data.as_path(), cx);
        let turn = cx.update(|_, cx| crate::browser_pane::shot::tests::hold(cx));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.stills.clear(cx);
                view.stills.sizes.clear();
                cx.notify();
            })
        });
        // The end of its place shows still, so it is drawn.
        scroll(&view, |_| px(150.0), cx);
        cx.update(|_, cx| cx.set_reduce_motion(false));
        drop(turn);
        cx.run_until_parked();
        let mut was = WAITS;
        let mut steps = 0;
        for _ in 0..400 {
            let more = cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            let (high, top) = cx.update(|_, cx| {
                let view = view.read(cx);
                let high = view.stills.places[0].0.size.height;
                (f32::from(high) - FOOT, view.list.logical_scroll_top().offset_in_item)
            });
            assert!(high >= was, "{high} after {was}");
            assert_eq!(top, px(150.0 + high - WAITS));
            steps += u32::from(high > was);
            was = high;
            if more == 0 {
                break;
            }
            // The springs go by the clock.
            std::thread::sleep(Duration::from_millis(4));
        }
        assert_eq!(was, 400.0);
        assert!(steps > 3, "{steps}");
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
        let (view, _, cx) = chat(&text, false, 400.0, data.as_path(), cx);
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
        assert_eq!(below(cx), before + 400.0 - WAITS);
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
                view.still_is(&key, Err(Shown::Gone), Some((want, Err(None))), cx);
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
}
