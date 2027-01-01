//! A page an agent wrote, open in this pane: a pane is one as long as its address is that of a file in
//! the pages' folder, so nothing more is saved. What it is called, its versions and who wrote it are
//! the list's ([`crate::page_store`]); from which pane it comes says the workspace, as it draws.
//!
//! It follows its page: a new version comes by itself, with a short fade and where one had scrolled to,
//! unless the user went back to an older one or left something on it, which a click on a control of the
//! page does too. Another theme and another size of the text reach it as it stands. Its bar is
//! `page_bar`, what the user says on it `says`.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Animation, AnimationExt, FutureExt as _, Global, ObjectFit, Point, RenderImage, img};
use trunkr_chat::page;
use trunkr_chat::pages::Page;
use trunkr_core::motion::Curve;
use trunkr_core::own_page::{Now, now};
use trunkr_core::page_files::{real_folder, url_of};
use trunkr_ui::{mono_font, motion};

use super::compare::Compare;
use super::notes::Notes;
use super::start::Remedy;
use super::*;
use crate::page_files_out::Left;
use crate::page_store::{self, FOLDER as PAGES, dress, store};
use crate::page_tiles;

/// How long the page may take to say where it is, and to draw the next version, before the pane goes
/// on without that.
pub(super) const SAYS_WITHIN: Duration = Duration::from_millis(400);
pub(super) const DRAWS_WITHIN: Duration = Duration::from_millis(2500);
/// How long the version before fades, in ms.
const FADE: u64 = 180;
/// The text size a page's own measures are made for.
const PLAIN: f64 = 14.0;

/// Where the conversation is that a page is from.
#[derive(Clone, Default)]
pub(crate) enum Home {
    /// Nobody knows it.
    #[default]
    Unknown,
    /// No pane has it now. `opens`: it can be opened again.
    Closed { opens: bool },
    /// The pane that has it, by what the user calls it.
    There { name: SharedString, mark: PaneMark },
}

/// The way back from a page that has the whole tab, as the bar says it.
#[derive(Clone)]
pub(crate) struct Back {
    pub label: &'static str,
    /// Where to, in full.
    pub tip: SharedString,
}

/// The look a page wears.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Look {
    theme: ChromeTheme,
    fonts: [&'static str; 2],
}

impl Look {
    pub fn now(cx: &App) -> Look {
        Look { theme: *chrome(cx), fonts: [ui_font(), mono_font()] }
    }
}

/// What showed before, over the page until that is drawn.
struct Before {
    image: Arc<RenderImage>,
    /// It fades.
    goes: bool,
}

/// Where the page was drawn last: in the pane's stage, and how large.
#[derive(Clone, Copy, Default)]
pub(super) struct Seat {
    /// Its corner, from that of the stage.
    pub page: Point<Pixels>,
    pub wide: Pixels,
    pub high: Pixels,
    /// The stage's size.
    pub room: gpui::Size<Pixels>,
    /// So much of the window is a pixel of the page's.
    pub zoom: f64,
}

/// What the pane knows of the page.
#[derive(Default)]
pub(super) struct Own {
    /// The name of its file, as the address has it.
    pub file: String,
    /// What the list has of it.
    pub page: Option<Page>,
    pub home: Home,
    /// The text size of the pane its conversation is in.
    text: f32,
    /// Where the way back leads: it has the whole tab, for want of room beside where it was opened.
    pub back: Option<Back>,
    /// A newer version came, and the pane did not go there.
    pub news: bool,
    /// The conversation it was opened from: the same words may stand in two.
    talk: Option<String>,
    /// The file that was given a look, and which.
    dressed: Option<(String, Look)>,
    before: Option<Before>,
    /// Something of the user's is on the page that it would not have once loaded anew: what they wrote
    /// or chose there.
    pub used: bool,
    /// Where the user was, for the next version once it is there.
    place: Option<Now>,
    /// The way to another version while it is on it, and which one the user asked for.
    way: Option<Task<()>>,
    heads_for: Option<String>,
    /// The one before fades.
    fades: Option<Task<()>>,
    pub seat: Rc<Cell<Seat>>,
    pub notes: Notes,
    pub compare: Option<Box<Compare>>,
    /// Counts the pages it listened to.
    pub hears: usize,
    _store: Option<Subscription>,
    #[cfg(test)]
    pub fake: Fake,
}

/// What the page of a test answers, each once, and what it was asked.
#[cfg(test)]
#[derive(Default)]
pub(super) struct Fake {
    pub says: RefCell<std::collections::HashMap<&'static str, String>>,
    pub asked: RefCell<Vec<(&'static str, Value)>>,
}

impl Own {
    /// Which version it is, from 1, and of how many.
    pub fn version(&self) -> Option<(usize, usize)> {
        let page = self.page.as_ref()?;
        Some((page.number_of(&self.file)?, page.versions().len()))
    }

    pub fn is_older(&self) -> bool {
        self.version().is_some_and(|(at, of)| at < of)
    }

    /// What the pane says and offers where the version's file is not there any more: neither its path
    /// nor another try helps.
    pub fn gone(&self) -> (&'static str, String, Vec<(String, Remedy)>) {
        match self.version() {
            Some((at, of)) if at < of => {
                let newest = (format!("Show version {of}"), Remedy::Newest);
                ("This version is gone", String::new(), vec![newest])
            }
            Some((_, 2..)) => ("This version is gone", String::new(), Vec::new()),
            _ => ("This page is gone", String::new(), Vec::new()),
        }
    }

    pub fn name(&self) -> String {
        self.page.as_ref().map_or_else(|| words_of(&self.file), |page| page.name().to_owned())
    }

    /// What its agent calls it.
    pub fn title(&self) -> String {
        self.page.as_ref().map_or_else(|| words_of(&self.file), |page| page.title().to_owned())
    }
}

/// What the page in `file` is called, as far as the file's name says it.
fn words_of(file: &str) -> String {
    let slug = file.rsplit_once('-').map_or(file, |(slug, _)| slug).replace('-', " ");
    let mut letters = slug.chars();
    letters.next().map_or(slug.clone(), |first| first.to_uppercase().chain(letters).collect())
}

/// What the page of an agent's at `url` is called while nobody knows more of it than its address;
/// `None`: that is no such page's.
pub(super) fn called(url: &str) -> Option<String> {
    let file = url.strip_prefix("file:")?.rsplit('/').next()?;
    page::is_file_name(file).then(|| words_of(file))
}

/// Whether the address in a pane's leaf is that of such a page, for its sign: read off the address,
/// as the pane may sleep.
pub(crate) fn looks_own(leaf: &Value) -> bool {
    let url = leaf.get("browser").and_then(|browser| browser.get("url")?.as_str());
    let parts = url.filter(|url| url.starts_with("file:")).and_then(|url| url.rsplit_once('/'));
    parts.is_some_and(|(folder, file)| folder.ends_with(PAGES) && page::is_file_name(file))
}

/// The addresses of the pages' folder: as the data folder is written and as the disk has it.
struct PagesAt(Vec<String>);

impl Global for PagesAt {}

/// The name of the file at `url`, where that is a page of the app's.
pub(crate) fn own_file(url: &str, cx: &mut App) -> Option<String> {
    let (folder, file) = url.rsplit_once('/').filter(|(_, file)| page::is_file_name(file))?;
    if !cx.has_global::<PagesAt>() {
        let at = crate::config::data_dir(cx)?.join(PAGES);
        let real = real_folder(&at);
        let known = real.is_some();
        let all: Vec<_> =
            [Some(at), real].into_iter().flatten().filter_map(|at| url_of(&at)).collect();
        // A folder that is not there yet may be behind a link once it is.
        if !known {
            return PagesAt::has(&all, folder).then(|| file.to_owned());
        }
        cx.set_global(PagesAt(all));
    }
    PagesAt::has(&cx.global::<PagesAt>().0, folder).then(|| file.to_owned())
}

impl PagesAt {
    fn has(all: &[String], folder: &str) -> bool {
        all.iter().any(|at| at == folder)
    }
}

impl BrowserPane {
    /// The address changed: whether it is that of a page an agent wrote, and which one.
    pub(super) fn note_own(&mut self, window: &Window, cx: &mut Context<Self>) {
        let url = self.bar_url().to_owned();
        let Some(file) = own_file(&url, cx) else {
            return self.leave_own(cx);
        };
        let pages = store(cx);
        let own = self.own.get_or_insert_with(Box::default);
        if own._store.is_none() {
            own._store = Some(cx.subscribe_in(&pages, window, |this, _, event, window, cx| {
                this.pages_changed(event, window, cx);
            }));
        }
        let list = pages.read(cx).pages();
        // Another version of the page it is on, before one with the same words.
        let same = own.page.as_ref().and_then(|page| list.page(&page.id));
        let same = same.filter(|page| page.number_of(&file).is_some());
        // One the user took out of the list stays what it is here while it is open, and is not the one
        // another conversation has with these words.
        let was = own.page.as_ref().filter(|page| page.number_of(&file).is_some());
        let talk = was.and_then(|page| page.conversation.as_ref());
        let listed = || {
            let page = list.with_file(&file, own.talk.as_deref())?;
            (talk.is_none() || talk == page.conversation.as_ref()).then_some(page)
        };
        let now = same.or_else(listed).or(was).cloned();
        let other = now.as_ref().map(|page| &page.id) != own.page.as_ref().map(|page| &page.id);
        let compared = own.compare.take_if(|_| own.file != file);
        let known = own.page.is_some();
        own.used &= own.file == file;
        (own.page, own.file) = (now, file);
        own.news &= own.is_older();
        // On the way to a version of the page before it goes no further.
        let left = (other && known).then(|| {
            (own.way, own.heads_for, own.place) = (None, None, None);
            own.before.take()
        });
        let left = left.flatten().map(|before| before.image);
        let compared = compared.into_iter().flat_map(|compare| compare.images());
        let gone: Vec<_> = left.into_iter().chain(compared).collect();
        if !gone.is_empty() {
            cx.defer(move |cx| gone.into_iter().for_each(|image| cx.drop_image(image, None)));
        }
        if other {
            own.notes = Notes::default();
            self.find_notes(cx);
        }
    }

    /// The page it shows is no agent's any more, or the pane goes.
    pub(super) fn leave_own(&mut self, cx: &mut App) {
        let Some(own) = self.own.take() else { return };
        // The window keeps its pictures for the run else.
        let before = own.before.map(|before| before.image);
        let compared = own.compare.into_iter().flat_map(|compare| compare.images());
        let images: Vec<_> = before.into_iter().chain(compared).collect();
        if !images.is_empty() {
            cx.defer(move |cx| images.into_iter().for_each(|image| cx.drop_image(image, None)));
        }
    }

    /// It stands beside conversation `talk`, which has these words.
    pub(crate) fn is_from(
        &mut self,
        talk: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(own) = &mut self.own
            && talk.is_some()
            && own.talk != talk
        {
            own.talk = talk;
            own.page = None;
            self.note_own(window, cx);
        }
    }

    /// No list has the page it shows, and the chat beside has it as `page`.
    pub(crate) fn is_unlisted(&mut self, page: Page, cx: &App) {
        let Some(own) = self.own.as_mut().filter(|own| own.page.is_none()) else { return };
        own.page = Some(page);
        self.find_notes(cx);
    }

    /// Whether something of the user's is on the page of an agent's it shows: what they wrote or chose
    /// there, or notes they have not sent. No other page takes its place then.
    pub(crate) fn is_in_use(&self) -> bool {
        self.own.as_ref().is_some_and(|own| own.used || own.notes.any())
    }

    /// What the user left on the page in `file`, where this pane shows it: with `pdf` the page as it
    /// stands here, as far as the engine prints one.
    pub(crate) fn left_on(&self, file: &std::path::Path, pdf: bool) -> Left {
        let its = file.file_name().and_then(|name| name.to_str());
        if !self.own.as_ref().is_some_and(|own| own.used && Some(own.file.as_str()) == its) {
            return Left::Nothing;
        }
        if !pdf || !shot::TAKES || !self.shows_a_page() {
            return Left::Behind;
        }
        let (tx, live) = async_channel::bounded(1);
        #[cfg(test)]
        if let Some(pdf) =
            self.own.as_ref().and_then(|own| own.fake.says.borrow_mut().remove("pdf"))
        {
            let _ = tx.try_send(Some(pdf.into_bytes()));
        }
        #[cfg(all(page, windows))]
        self.with_page(|page| {
            page.pdf(Box::new(move |pdf| {
                let _ = tx.try_send(pdf);
            }));
        });
        #[cfg(not(all(page, windows)))]
        drop(tx);
        Left::Comes(live)
    }

    /// The user is led to the newest version, and the one that shows stays: its bar says that there is
    /// a newer one.
    pub(crate) fn stays_on_version(&mut self, cx: &mut Context<Self>) {
        if let Some(own) = &mut self.own {
            own.news = own.is_older();
            cx.notify();
        }
    }

    /// The page of an agent's it shows, with the version's file; the first may not be known.
    pub(crate) fn own_page(&self) -> Option<(&str, Option<&Page>)> {
        self.own.as_ref().map(|own| (own.file.as_str(), own.page.as_ref()))
    }

    /// Where its page is from, as the workspace has it now, with the text size there, and the way
    /// back where it has the whole tab.
    pub(crate) fn set_home(&mut self, home: Home, text: f32, back: Option<Back>) {
        if let Some(own) = &mut self.own {
            (own.home, own.text, own.back) = (home, text, back);
        }
    }

    /// Something became of the pages.
    fn pages_changed(
        &mut self,
        event: &page_store::PageEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(own) = &self.own else { return };
        let was_newest = !own.is_older() && own.heads_for.is_none();
        let known = own.page.is_some();
        self.note_own(window, cx);
        cx.notify();
        let Some(own) = &mut self.own else { return };
        let its = own.page.as_ref();
        let newer =
            matches!(event, page_store::PageEvent::Newer(id) if its.is_some_and(|p| p.id == *id));
        if !newer || !known || !own.is_older() {
            return;
        }
        match was_newest && self.may_follow() {
            true => self.follow(window, cx),
            false => self.own.iter_mut().for_each(|own| own.news = true),
        }
    }

    /// Nothing of the user's hangs on the version that shows.
    fn may_follow(&self) -> bool {
        !self.is_in_use() && self.own.as_ref().is_some_and(|own| own.compare.is_none())
    }

    /// On to the newest version, unless the user wrote or chose something on this one.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.ask_own("now", Value::Null, cx);
        let way = cx.spawn_in(window, async move |this, cx| {
            let now = now.await.and_then(|now| self::now(&now));
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(own) = &mut this.own else { return };
                if now.as_ref().is_some_and(|now| now.wrote) {
                    own.news = true;
                    return cx.notify();
                }
                let newest = own.page.as_ref().map(|page| page.newest().file.clone());
                if let Some(file) = newest {
                    this.go_to_version(&file, now, window, cx);
                }
            });
        });
        self.on_the_way(way);
    }

    fn on_the_way(&mut self, way: Task<()>) {
        if let Some(own) = &mut self.own {
            own.way = Some(way);
        }
    }

    /// The version `by` steps on, by the user's click. A second one goes on from where the first leads.
    pub(super) fn step_version(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(own) = &self.own else { return };
        let from = own.heads_for.as_ref().unwrap_or(&own.file);
        let to = own.page.as_ref().and_then(|page| page.step(from, by));
        if let Some(file) = to.map(|version| version.file.clone()) {
            self.show_version(file, window, cx);
        }
    }

    /// To the newest version, by the user's click on what says it is there.
    pub(super) fn show_newest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let newest = self.own.as_ref().and_then(|own| own.page.as_ref());
        if let Some(file) = newest.map(|page| page.newest().file.clone()) {
            self.show_version(file, window, cx);
        }
    }

    fn show_version(&mut self, file: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(own) = &mut self.own {
            own.heads_for = Some(file.clone());
        }
        let now = self.ask_own("now", Value::Null, cx);
        let way = cx.spawn_in(window, async move |this, cx| {
            let now = now.await.and_then(|now| self::now(&now));
            let _ =
                this.update_in(cx, |this, window, cx| this.go_to_version(&file, now, window, cx));
        });
        self.on_the_way(way);
    }

    /// Goes to the version in `file`: what shows stays over it until that is drawn, scrolled to where
    /// this one is `now` and with the same tabs.
    fn go_to_version(
        &mut self,
        file: &str,
        now: Option<Now>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let url = self.bar_url().rsplit_once('/').map(|(folder, _)| format!("{folder}/{file}"));
        let Some(url) = url else { return };
        let seen = self.shows_a_page() && !self.hidden && LIES_UNDER;
        let picture = seen.then(|| self.view_now(cx));
        let way = cx.spawn_in(window, async move |this, cx| {
            let image = match picture {
                Some(picture) => picture.await,
                None => None,
            };
            let there = this.update_in(cx, |this, window, cx| {
                this.drop_before(cx);
                this.end_compare(window, cx);
                let Some(own) = &mut this.own else { return };
                own.place = now.filter(|now| now.place != [0.0; 2] || !now.tabs.is_empty());
                own.before = image.map(|image| Before { image, goes: false });
                (own.fades, own.heads_for, own.news) = (None, None, false);
                match this.sleeps() {
                    // It loads that once it is shown.
                    true => {
                        this.state.url.clone_from(&url);
                        this.asked = Some(Asked { url, typed: None, begun: false });
                        this.put_address(window, cx);
                        cx.emit(BrowserEvent::Save(this.state.to_json()));
                    }
                    false => this.ask(url, None, false, window, cx),
                }
                cx.notify();
            });
            if there.is_err() {
                return;
            }
            // However the load ends, nothing stays over it.
            cx.background_executor().timer(DRAWS_WITHIN).await;
            let _ = this.update(cx, |this, cx| this.next_is_drawn(cx));
        });
        self.on_the_way(way);
    }

    /// The page as it shows now, for as long as the next one takes.
    fn view_now(&self, cx: &App) -> impl Future<Output = Option<Arc<RenderImage>>> + use<> {
        let clock = cx.background_executor().clone();
        let (tx, png) = async_channel::bounded(1);
        #[cfg(page)]
        if let Some(page) = &self.page {
            let done = move |png| {
                let _ = tx.try_send(png);
            };
            page.picture(None, guard::PICTURE_MAX, Box::new(done));
        }
        #[cfg(not(page))]
        drop::<async_channel::Sender<Option<Vec<u8>>>>(tx);
        async move {
            let png = png.recv().with_timeout(SAYS_WITHIN, &clock).await.ok()?.ok()??;
            clock.spawn(async move { decoded(&png) }).await
        }
    }

    /// The version it went to is there, or will not be: the one before goes.
    pub(super) fn next_is_drawn(&mut self, cx: &mut Context<Self>) {
        let Some(own) = &mut self.own else { return };
        let Some(before) = own.before.as_mut().filter(|before| !before.goes) else { return };
        before.goes = true;
        let fades = Duration::from_millis(motion::ms(cx, FADE));
        own.fades = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(fades).await;
            let _ = this.update(cx, |this, cx| this.drop_before(cx));
        }));
        cx.notify();
    }

    fn drop_before(&mut self, cx: &mut Context<Self>) {
        if let Some(before) = self.own.as_mut().and_then(|own| own.before.take()) {
            // The window keeps it for the run else.
            cx.defer(move |cx| cx.drop_image(before.image, None));
            cx.notify();
        }
    }

    /// The version before, over the page's place at `at` in the stage.
    pub(super) fn render_before(&self, cx: &App) -> Option<AnyElement> {
        let own = self.own.as_ref()?;
        let (before, seat) = (own.before.as_ref()?, own.seat.get());
        // The engine draws a page without its scroll bar.
        let its = before.image.size(0);
        let wide = f32::from(seat.high) * its.width.0 as f32 / its.height.0.max(1) as f32;
        let wide = px(wide).min(seat.wide);
        let picture = div()
            .absolute()
            .top(seat.page.y)
            .left(seat.page.x)
            .w(wide)
            .h(seat.high)
            .debug_selector(|| "own-before".into())
            .child(img(before.image.clone()).size_full().object_fit(ObjectFit::Fill));
        if !before.goes || !motion::moving(cx) {
            return Some(picture.into_any_element());
        }
        let fades: Animation = motion::animation(cx, FADE, Curve::EASE_OUT);
        let fades = picture.with_animation("own-before-goes", fades, |d, at| d.opacity(1.0 - at));
        Some(fades.into_any_element())
    }

    /// The page is there: it is brought to where the user was, and heard from now on.
    #[cfg(page)]
    pub(super) fn own_is_there(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(own) = &mut self.own else { return };
        let place = own.place.take();
        // The page says it again where it is still the same one.
        own.used = false;
        // Another theme may have come while it loaded.
        self.tell_own("look", page_css(cx).into(), cx);
        if self.own.as_ref().is_some_and(|own| own.before.is_some()) || place.is_some() {
            let Now { place, tabs, .. } = place.unwrap_or_default();
            let to = serde_json::json!({"place": place, "tabs": tabs});
            let drawn = self.ask_own("place", to, cx);
            cx.spawn(async move |this, cx| {
                let _ = drawn.await;
                let _ = this.update(cx, |this, cx| this.next_is_drawn(cx));
            })
            .detach();
        }
        self.notes_find_places(window, cx);
        self.hear_own(window, cx);
        #[cfg(windows)]
        self.keep_zoom(cx);
    }

    /// On a busy computer the engine can lose the zoom a page got before it came, and go on saying it
    /// has it: the page is laid out as wide as without one then.
    #[cfg(windows)]
    fn keep_zoom(&self, cx: &mut Context<Self>) {
        let now = self.ask_own("now", Value::Null, cx);
        cx.spawn(async move |this, cx| {
            let Some(now) = now.await.and_then(|now| self::now(&now)) else { return };
            let _ = this.update(cx, |this, _| {
                let Some(own) = &this.own else { return };
                let seat = own.seat.get();
                let wide = f64::from(seat.wide) / seat.zoom.max(0.01);
                if seat.zoom != 1.0 && now.wide > 0.0 && (now.wide - wide).abs() > 3.0 {
                    this.with_page(|page| page.zoom_again());
                }
            });
        })
        .detach();
    }

    /// Gives the file of the page asked for the look there is now, before it loads. Whether the load
    /// waits for that.
    pub(super) fn dress_first(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let look = Look::now(cx);
        let Some(own) = &self.own else { return false };
        let now = (own.file.clone(), look);
        if own.dressed.as_ref() == Some(&now) {
            return false;
        }
        let Some(path) = self.own_path(cx) else { return false };
        let css = page_tiles::css(cx);
        // One that cannot be dressed loads as it is, or says why it does not.
        let dresses = cx.background_spawn(async move {
            let _ = dress(&path, &css).inspect_err(|e| log::warn!("a page's look: {e}"));
        });
        cx.spawn_in(window, async move |this, cx| {
            dresses.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(own) = this.own.as_mut().filter(|own| own.file == now.0) {
                    own.dressed = Some(now);
                    this.load(window, cx);
                }
            });
        })
        .detach();
        true
    }

    /// Where the file of its page lies.
    pub(super) fn own_path(&self, cx: &App) -> Option<PathBuf> {
        let file = &self.own.as_ref()?.file;
        Some(crate::config::data_dir(cx)?.join(PAGES).join(file))
    }

    /// The page gets the look there is now, as it stands.
    pub(super) fn wear(&mut self, cx: &mut Context<Self>) {
        let look = Look::now(cx);
        let Some(own) = &mut self.own else { return };
        let Some((file, worn)) = &mut own.dressed else { return };
        if *worn == look || *file != own.file {
            return;
        }
        *worn = look;
        self.tell_own("look", page_css(cx).into(), cx);
        if let Some(path) = self.own_path(cx) {
            let css = page_tiles::css(cx);
            cx.background_spawn(async move {
                let _ = dress(&path, &css).inspect_err(|e| log::warn!("a page's look: {e}"));
            })
            .detach();
        }
    }

    /// How large a page of an agent's is drawn: as the text of the chats, and the user's zoom.
    pub(super) fn own_scale(&self) -> f64 {
        let text = self.own.as_ref().filter(|_| self.popup.is_none()).map_or(0.0, |own| own.text);
        if text <= 0.0 {
            return 1.0;
        }
        // As a chat does, whose text is a step larger than a terminal's.
        let step = f64::from(text) - trunkr_core::zoom::DEFAULT_FONT_SIZE;
        ((PLAIN + step) / PLAIN).max(0.5)
    }
}

/// `png` as gpui draws it.
pub(crate) fn decoded(png: &[u8]) -> Option<Arc<RenderImage>> {
    let picture = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    let mut picture = picture.into_rgba8();
    // As gpui wants them.
    picture.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
}

/// The text of the page's first style sheet, as its file has it.
fn page_css(cx: &App) -> String {
    format!("\n{}", page_tiles::css(cx))
}

/// What the tests of the workspace do on a page no engine has.
#[cfg(test)]
impl BrowserPane {
    /// The page answers `act` with `answer`, once.
    pub(crate) fn page_answers(&self, act: &'static str, answer: &str) {
        let own = self.own.as_ref().expect("a page of an agent's");
        own.fake.says.borrow_mut().insert(act, answer.to_owned());
    }

    /// What the page was asked since the last look.
    pub(crate) fn page_was_asked(&self) -> Vec<(&'static str, Value)> {
        self.own.as_ref().map(|own| own.fake.asked.take()).unwrap_or_default()
    }

    /// The user did on the page what the script tells in `json`.
    pub(crate) fn page_hears(&mut self, json: &str, window: &mut Window, cx: &mut Context<Self>) {
        let heard = trunkr_core::own_page::heard(json).expect("a word of the script's");
        self.own_said(heard, window, cx);
    }

    /// The page has loaded.
    #[cfg(page)]
    pub(crate) fn page_is_there(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.own_is_there(window, cx);
    }

    /// The page is there, and calls itself `name`.
    #[cfg(page)]
    pub(crate) fn page_names_itself(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file = self.own_path(cx).expect("a page of an agent's");
        let (committed, _) = self.serve(&file).expect("its server");
        let url = self.files.as_ref().expect("its server").url_of(name);
        let title = String::new();
        self.fake = Some(PageState { url, committed, title, can_back: false, can_forward: false });
        self.settled = true;
        self.read_page(window, cx);
    }

    /// What its way back says, and its tooltip.
    #[cfg(page)]
    pub(crate) fn way_back(&self) -> Option<(String, String)> {
        let back = self.own.as_ref()?.back.as_ref()?;
        Some((back.label.to_owned(), back.tip.to_string()))
    }

    /// Which version it shows and of how many, and whether it says that a newer one is there.
    pub(crate) fn version_shown(&self) -> Option<((usize, usize), bool)> {
        self.own.as_ref().and_then(|own| Some((own.version()?, own.news)))
    }

    pub(crate) fn steps_version(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.step_version(by, window, cx);
    }

    /// The two versions it compares.
    pub(crate) fn compared(&self) -> Option<[usize; 2]> {
        self.own.as_ref()?.compare.as_ref().map(|compare| compare.versions())
    }

    pub(crate) fn points(&self) -> bool {
        self.own.as_ref().is_some_and(|own| own.notes.points())
    }

    pub(crate) fn toggle_point_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_point(window, cx);
    }
}
