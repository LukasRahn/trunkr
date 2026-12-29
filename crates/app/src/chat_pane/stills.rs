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
use trunkr_core::page_files::there_without_links;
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
/// The size of the chat's text a page is drawn at as it is.
const PLAIN: f32 = 14.0;
/// How high a page's place is before its picture comes.
const WAITS: f32 = 160.0;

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
    },
}

#[derive(Clone)]
pub(super) enum Shown {
    Waits,
    Here(Picture),
    /// No picture, but the page is there.
    Bare,
    /// The file is not there.
    Gone,
}

#[derive(Clone)]
pub(super) struct Picture {
    image: Arc<RenderImage>,
    /// As it is drawn at the width it was taken for.
    wide: f32,
    high: f32,
    cut: bool,
}

/// What a picture was taken for.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Want {
    wide: f32,
    zoom: f32,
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
    /// What its file was then, and when that was looked at.
    stamp: Stamp,
    looked: Instant,
    /// When it was last drawn, by the clock of [`Stills`].
    at: u64,
    work: Option<Task<()>>,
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
    /// Where those of the last frame lie.
    pub places: Vec<(Bounds<Pixels>, Key)>,
}

impl Stills {
    /// Nothing of it is needed any more.
    pub fn clear(&mut self, cx: &mut App) {
        free(self.all.drain().filter_map(|(_, kept)| kept.shown.image()).collect(), cx);
    }

    /// The next frame is being drawn.
    pub fn begin_frame(&mut self) {
        self.places.clear();
        self.frames = [self.clock, self.frames[0]];
    }

    /// Takes away what was drawn longest ago while there is too much, but nothing of the last frame
    /// or this one: it would be made again at once.
    fn sweep(&mut self, cx: &mut App) {
        let mut bytes: usize = self.all.values().map(|kept| kept.shown.bytes()).sum();
        let mut old: Vec<(u64, Key)> = self
            .all
            .iter()
            .filter(|(_, kept)| kept.at <= self.frames[1])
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
}

impl Shown {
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

/// The file of a page of an answer in `folder`, written if it is not there, with its look beside
/// it. Writes the disk.
fn written(folder: &Path, css: &str, title: &str, html: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    dressed(folder, css)?;
    let document = page::document(title, html);
    let file = folder.join(page::file_name(title, &document));
    // The same words are the same file; it is as new as its last use.
    let used = std::fs::File::options().write(true).open(&file);
    if used.and_then(|file| file.set_modified(SystemTime::now())).is_err() {
        trunkr_config::atomic::write_atomic(&file, document.as_bytes())?;
    }
    Ok(file)
}

fn dressed(folder: &Path, css: &str) -> std::io::Result<()> {
    let look = folder.join(page::LOOK);
    match std::fs::read(&look) {
        Ok(was) if was == css.as_bytes() => Ok(()),
        _ => trunkr_config::atomic::write_atomic(&look, css.as_bytes()),
    }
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

/// The HTML file `target` names for an agent in `folder`, and what it is now. Reads the disk.
fn named(target: &str, folder: &Path) -> Option<(PathBuf, Stamp)> {
    let file = super::pictures::file_of(target, folder).filter(|file| there_without_links(file))?;
    let meta = std::fs::metadata(&file).ok().filter(|meta| meta.is_file())?;
    let stamp = meta.modified().ok().map(|at| (at, meta.len()));
    // As the system writes it: it is handed to a browser.
    Some((file.components().collect(), stamp))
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
                all.insert(n, Still::There { key, file: None, shown: Shown::Waits });
                continue;
            }
            let (file, shown) = self.still(&key, title, what, wide, window, cx);
            all.insert(n, Still::There { key, file, shown });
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
        let want = Want { wide, zoom: self.size / PLAIN, look };
        let clock = cx.background_executor().now();
        if self.stills.all.get(key).is_none_or(|kept| kept.what != *what) {
            self.stills.sweep(cx);
            let new = Kept {
                what: what.clone(),
                file: None,
                shown: Shown::Waits,
                want,
                // The first one waits for nothing.
                since: clock.checked_sub(STEADY).unwrap_or(clock),
                had: None,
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
        if kept.work.is_none() && (kept.had != Some(want) || old) {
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

    /// Whether the row of entry `id` shows.
    fn in_sight(&self, key: &Key) -> bool {
        let is = |(row, _): &(Row, u64)| matches!(row, Row::Text(id) if *id == key.entry);
        let row = self.shown.iter().position(is).filter(|_| self.place == key.place);
        row.is_some_and(|row| self.list.bounds_for_item(row).is_some())
    }

    /// What became of a page: its file, and its picture where a new one was taken.
    fn still_is(
        &mut self,
        key: &Key,
        found: Option<(PathBuf, Stamp)>,
        taken: Option<(Want, Option<Picture>)>,
        cx: &mut Context<Self>,
    ) {
        let Some(kept) = self.stills.all.get_mut(key) else { return };
        let there = found.is_some();
        (kept.file, kept.stamp) = found.map_or((None, None), |(file, stamp)| (Some(file), stamp));
        let now = match taken {
            Some((want, picture)) => {
                kept.had = Some(want);
                picture.map_or(if there { Shown::Bare } else { Shown::Gone }, Shown::Here)
            }
            None => {
                // Its picture is another file's, or of what that was before: still to be taken, also
                // where the row goes out of sight first.
                kept.had = None;
                if matches!(kept.shown, Shown::Gone) {
                    kept.shown = Shown::Waits;
                }
                return cx.notify();
            }
        };
        let old = std::mem::replace(&mut kept.shown, now);
        free(old.image().into_iter().collect(), cx);
        self.stills.sweep(cx);
        // Its row may be another height now.
        self.pictures_came(cx);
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
    let (css, folder) = this.read_with(cx, |v, _| (v.stills.css.clone(), v.folder.clone())).ok()?;
    let (html, name, own) = (what.clone(), title.to_owned(), data.clone());
    let found = cx
        .background_spawn(async move {
            static SWEEP: std::sync::Once = std::sync::Once::new();
            match html {
                Source::File(target) => named(&target, &folder),
                Source::Html(html) => {
                    let own = own?;
                    SWEEP.call_once(|| sweep(&own));
                    let file = written(&own, &css, &name, &html);
                    let file = file.inspect_err(|e| log::warn!("a chat's page: {e}")).ok()?;
                    Some((file, None))
                }
            }
        })
        .await;
    let (file, stamp) = match found.clone() {
        Some(found) => found,
        None => {
            this.update(cx, |v, cx| {
                let kept = v.stills.all.get_mut(key)?;
                kept.looked = cx.background_executor().now();
                let want = kept.want;
                v.still_is(key, None, Some((want, None)), cx);
                Some(())
            })
            .ok()??;
            return Some(false);
        }
    };
    let known = this.update(cx, |v, cx| {
        let kept = v.stills.all.get_mut(key)?;
        kept.looked = cx.background_executor().now();
        let known = kept.had == Some(kept.want) && kept.stamp == stamp && kept.file.is_some();
        if !known {
            // The ways to it work from here on.
            v.still_is(key, found.clone(), None, cx);
        }
        Some(known)
    });
    if known.ok()?? {
        return Some(false);
    }
    let turn = shot::turn(cx).await?;
    // It may have been scrolled away while others had their turn: then it waits until it shows.
    let want = this.read_with(cx, |v, _| {
        let kept = v.stills.all.get(key).filter(|_| v.in_sight(key))?;
        Some(kept.want)
    });
    let want = want.ok()??;
    let shot = shot::take(&turn, file, want.wide, want.zoom, cx).await;
    drop(turn);
    let picture = match shot {
        Some(shot) => {
            let (high, cut) = (shot.high, shot.cut);
            let image = cx.background_spawn(async move { drawn(&shot.png) }).await;
            image.map(|image| Picture { image, wide: want.wide, high, cut })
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
    let (key, file, shown) = match still {
        Still::There { key, file, shown } => (key, file, shown),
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
    let picture = match shown {
        Shown::Here(picture) => {
            // One for another width stands in until its own is there.
            let wide = (room - 2.0).max(1.0);
            let by = if (picture.wide - wide).abs() < 1.5 { 1.0 } else { wide / picture.wide };
            let open = go(if beside { PageWay::Beside } else { PageWay::Browser });
            let clear = hsla(t.bg.with_alpha(0.0));
            let over = div()
                .id(("page-picture", n))
                .debug_selector(|| "chat-page-picture".into())
                .relative()
                .w_full()
                .h(px((picture.high * by).round()))
                .cursor_pointer()
                // The press would begin a selection.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| open(cx))
                .child(img(picture.image.clone()).size_full().object_fit(ObjectFit::Fill))
                .when(picture.cut, |d| {
                    let down = linear_gradient(
                        180.0,
                        linear_color_stop(clear, 0.0),
                        linear_color_stop(hsla(t.bg), 1.0),
                    );
                    d.child(div().absolute().bottom_0().left_0().w_full().h(px(72.0)).bg(down))
                });
            Some(Tip::new(("page-tip", n), "Open the page", over).into_any_element())
        }
        Shown::Waits => {
            Some(quiet("Drawing the page\u{2026}".into()).h(px(WAITS)).into_any_element())
        }
        Shown::Bare | Shown::Gone => None,
    };
    let way = |id: &'static str, label: &'static str, way: PageWay| {
        let go = go(way);
        Button::new((id, n), label).variant(ButtonVariant::Text).on_press(move |_, _, cx| go(cx))
    };
    let word = match shown {
        Shown::Gone => Some("Not there any more"),
        Shown::Bare => Some("No picture"),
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

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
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

    const PAGE: &str = "Look:\n\n```html page Sales\n<b>1</b>\n```\n";

    /// WHEN an answer has a page THEN its picture stands there under its own look, a click on it
    /// opens the page beside the chat, and the words under it the user's browser.
    #[gpui::test]
    fn a_page_shows_and_opens_both_ways(cx: &mut TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let (view, asked, cx) = chat(PAGE, false, 300.0, data.path(), cx);
        let picture = cx.debug_bounds("chat-page-picture").expect("no picture");
        assert_eq!(picture.size.height, px(300.0));
        cx.simulate_click(picture.center(), Modifiers::none());
        let (file, way) = asked.borrow_mut().pop().expect("a click did nothing");
        assert_eq!(way, PageWay::Beside);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains(page::RULES) && text.contains("<b>1</b>") && text.contains("Sales"));
        assert!(file.starts_with(data.path().join(FOLDER)));
        let look = std::fs::read_to_string(file.with_file_name(page::LOOK)).unwrap();
        assert!(look.starts_with(":root{"));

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
        assert_eq!(labels, ["Open beside", "Open in browser", "Show in folder"]);
    }

    /// WHEN the chat gets another width or size THEN its picture is taken once more, for that, and
    /// not while nothing changes.
    #[gpui::test]
    fn a_picture_is_taken_anew_only_for_another_width(cx: &mut TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let (view, _, cx) = chat(PAGE, false, 300.0, data.path(), cx);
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
    }

    /// WHEN the agent is still writing a page THEN no picture is taken of what is there of it.
    #[gpui::test]
    fn a_page_being_written_waits(cx: &mut TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let half = PAGE.trim_end().trim_end_matches("```");
        let (view, _, cx) = chat(half, true, 300.0, data.path(), cx);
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
        let data = tempfile::tempdir().unwrap();
        let text = format!("{PAGE}\n![Gone](no/such.html)");
        let (view, _, cx) = chat(&text, false, 0.0, data.path(), cx);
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
    }

    /// WHEN a file that shows is written anew, is gone or is there again THEN the chat follows, and
    /// a block that becomes another file's shows that one.
    #[gpui::test]
    fn a_files_picture_is_of_what_the_file_is_now(cx: &mut TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let work = data.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let [a, b] = ["a.html", "b.html"].map(|name| work.join(name));
        std::fs::write(&a, "<p>1").unwrap();
        std::fs::write(&b, "<p>1").unwrap();
        let (view, _, cx) = chat("![A](a.html) ![B](b.html)", true, 300.0, data.path(), cx);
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
                    shown: Shown::Waits,
                    want: Want { wide: 1.0, zoom: 1.0, look: 1 },
                    since: Instant::now(),
                    had: None,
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

    /// WHEN a plan has a page in it THEN its card shows all of it as it is written: a yes is one to
    /// that.
    #[gpui::test]
    fn a_plan_shows_what_a_page_in_it_is_made_of(cx: &mut TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let (view, _, cx) = chat("I have a plan.", true, 300.0, data.path(), cx);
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
        let data = tempfile::tempdir().unwrap();
        let folder = data.path().join("pages");
        let first = written(&folder, "a{}", "One", "<p>1").unwrap();
        assert_eq!(written(&folder, "b{}", "One", "<p>1").unwrap(), first);
        assert_eq!(std::fs::read_to_string(folder.join(page::LOOK)).unwrap(), "b{}");
        let old = written(&folder, "b{}", "One", "<p>2").unwrap();
        let ago = SystemTime::now() - OLD - Duration::from_secs(60);
        let users = folder.join("report.html");
        std::fs::write(&users, "the user's").unwrap();
        for file in [&old, &users, &folder.join(page::LOOK)] {
            std::fs::File::options().write(true).open(file).unwrap().set_modified(ago).unwrap();
        }
        sweep(&folder);
        assert!(first.is_file() && !old.exists() && folder.join(page::LOOK).is_file());
        assert!(users.is_file());
    }
}
