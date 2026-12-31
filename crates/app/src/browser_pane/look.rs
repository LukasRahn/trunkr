//! What an agent is shown of the pane's page (`read_page`, `page_picture`): where the page is, its
//! console, its picture. Whether the user is asked first is the workspace's to say, but for a page
//! the user opened on that agent's card, which the pane remembers while it stays there.

use gpui::{FutureExt as _, Task};
use trunkr_core::browser_pane::is_here;
use trunkr_core::page_asks::origin_of;
use trunkr_core::page_pick::{new_mark, page_answer};

use super::*;

/// How long a page may take to answer.
const WAIT: Duration = Duration::from_secs(2);

/// What an agent hears when the page is not the one the user agreed to any more.
pub(crate) const CHANGED: &str = "The page changed";
const NO_PICTURE: &str = "No picture: the page drew none in time";

#[cfg(page)]
const HEARS: &str = page::CONSOLE;
#[cfg(not(page))]
const HEARS: &str = "not read here";

/// Where the pane's page is, as an agent is told.
pub(crate) struct Look {
    /// Whole, with what it may keep secret.
    pub url: String,
    title: String,
    state: &'static str,
    /// The engine has that page.
    there: bool,
}

impl Look {
    /// What it is a page of: one site, or this computer's files.
    pub fn place(&self) -> String {
        place_of(&self.url)
    }

    /// Whether it is an HTML file's: its page has none of the user's logins.
    pub fn is_file(&self) -> bool {
        self.url.starts_with("file:")
    }
}

fn place_of(url: &str) -> String {
    if url.starts_with("file:") { "file:".into() } else { origin_of(url) }
}

/// What an agent's look at the pane leans on.
#[derive(Default)]
pub(super) struct Seen {
    /// The origin the user opened on an agent's card, while the page stays on it.
    opened: Option<String>,
    /// Counts the pages: one that came meanwhile is not the one looked at.
    pages: usize,
    /// An agent's call that looks at the page holds this too, until its answer is there.
    under_way: Rc<()>,
    /// A test's console and picture, in place of an engine's.
    #[cfg(test)]
    fake: (Vec<String>, Option<Vec<u8>>),
    /// Its page has another site in a frame.
    #[cfg(test)]
    fake_frame: bool,
    #[cfg(test)]
    shots: std::cell::Cell<usize>,
}

impl Seen {
    pub fn page_came(&mut self) {
        self.pages += 1;
    }

    /// The page is on `url` now.
    pub fn went(&mut self, url: &str) {
        self.opened = self.opened.take().filter(|opened| *opened == origin_of(url));
    }

    /// Whether an agent's call looks at the page now.
    pub fn is_looked_at(&self) -> bool {
        Rc::strong_count(&self.under_way) > 1
    }

    /// The user went elsewhere by themselves.
    pub fn users_own(&mut self) {
        self.opened = None;
    }
}

/// With it the panes of a test have pages no engine made.
#[cfg(all(test, page))]
pub(crate) struct TestEngine;

#[cfg(all(test, page))]
impl gpui::Global for TestEngine {}

impl BrowserPane {
    /// The user clicked Open on an agent's card for `url`, and the card said the agent sees it.
    pub(crate) fn opened_for_agent(&mut self, url: &str) {
        self.seen.opened = is_here(url).then(|| origin_of(url));
    }

    /// Whether the agent that opened the pane needs no yes for the page at `look`, or for a
    /// `picture` of it. That shows what other sites have in it too, where the user may be signed in.
    pub(crate) fn is_agents(&self, look: &Look, picture: bool) -> bool {
        let opened = is_here(&look.url) && self.seen.opened.as_ref() == Some(&look.place());
        opened && !(picture && self.frames_others())
    }

    fn frames_others(&self) -> bool {
        #[cfg(test)]
        if self.seen.fake_frame {
            return true;
        }
        #[cfg(page)]
        return self.page.as_ref().is_some_and(|page| page.frames_others());
        #[cfg(not(page))]
        false
    }

    /// Where the page is now; `None` while the pane is on none.
    pub(crate) fn look(&self) -> Option<Look> {
        let not_there = |url: &str, state| {
            let url = Some(url).filter(|url| !url.is_empty())?.to_owned();
            Some(Look { url, title: String::new(), state, there: false })
        };
        if let Some(failed) = &self.shown.error {
            return not_there(&failed.url, failed.says().0);
        }
        let state = if self.shown.loading { "loading" } else { "loaded" };
        #[cfg(page)]
        if let Some(page) = self.page_state()
            && let Some(url) = self.address_of(&page.url)
        {
            let title = if is_its_address(&page.title, &url) { String::new() } else { page.title };
            return Some(Look { url, title, state, there: true });
        }
        not_there(self.url(), state)
    }

    /// Whether the user can see the pane's page.
    pub(crate) fn in_sight(&self) -> bool {
        !self.hidden && !self.covered && self.popup.is_none() && !self.feed_paused()
    }

    /// The page, while it is one of `place` and still the one that was there after `pages`.
    fn look_again(&self, place: &str, pages: usize) -> Result<Look, &'static str> {
        let look = self.look().filter(|look| look.place() == place && self.seen.pages == pages);
        look.ok_or(CHANGED)
    }

    /// What `read_page` answers of the page of `place`.
    pub(crate) fn read_for_agent(
        &self,
        place: &str,
        cx: &mut Context<Self>,
    ) -> Task<Result<String, &'static str>> {
        let (place, pages) = (place.to_owned(), self.seen.pages);
        let there = match self.look_again(&place, pages) {
            Ok(look) => look.there,
            Err(why) => return Task::ready(Err(why)),
        };
        let console = self.console(there).with_timeout(WAIT, cx.background_executor());
        let looks = self.seen.under_way.clone();
        cx.spawn(async move |this, cx| {
            let _looks = looks;
            let lines = console.await.ok().flatten().unwrap_or_default();
            let look = this.read_with(cx, |this, _| this.look_again(&place, pages));
            let look = look.unwrap_or(Err(CHANGED))?;
            let mark = new_mark()
                .map_err(|_| concat!(trunkr_core::here!(Begin), " gives no random number"))?;
            Ok(page_answer(look.state, &look.title, &look.url, HEARS, &lines, &mark))
        })
    }

    /// `page_picture`'s PNG of the page of `place`, as it shows now. `agreed`: on the user's yes,
    /// else only while it needs none.
    pub(crate) fn picture_for_agent(
        &self,
        place: &str,
        agreed: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<u8>, &'static str>> {
        let (place, pages) = (place.to_owned(), self.seen.pages);
        match self.look_again(&place, pages) {
            Ok(look) if !look.there => return Task::ready(Err(look.state)),
            Ok(_) => {}
            Err(why) => return Task::ready(Err(why)),
        }
        let picture = self.shot().with_timeout(WAIT, cx.background_executor());
        let looks = self.seen.under_way.clone();
        cx.spawn(async move |this, cx| {
            let _looks = looks;
            let png = picture.await.ok().flatten().flatten();
            let may = this.read_with(cx, |this, _| {
                let look = this.look_again(&place, pages)?;
                let may = agreed || look.is_file() || this.is_agents(&look, true);
                may.then_some(()).ok_or(CHANGED)
            });
            may.unwrap_or(Err(CHANGED))?;
            png.ok_or(NO_PICTURE)
        })
    }

    /// Whether the page is there, loaded and to see.
    pub(crate) fn is_to_see(&self) -> bool {
        let there = self.look().is_some_and(|look| look.there);
        there && self.in_sight() && !self.shown.loading
    }

    /// A picture of the page as it shows now (PNG), for the overview; `None` while it is not
    /// [`Self::is_to_see`]. It is kept in memory alone.
    pub(crate) fn picture_now(
        &self,
    ) -> Option<impl Future<Output = Option<Option<Vec<u8>>>> + use<>> {
        self.is_to_see().then(|| self.shot())
    }

    /// How many pictures of it were taken.
    #[cfg(test)]
    pub(crate) fn shots(&self) -> usize {
        self.seen.shots.get()
    }

    /// The page's console, where the engine has that page.
    #[cfg(page)]
    fn console(&self, there: bool) -> impl Future<Output = Option<Vec<String>>> + use<> {
        let (done, lines) = pick::answer();
        #[cfg(test)]
        if self.page.is_none() {
            done(self.seen.fake.0.clone());
            return lines;
        }
        if there {
            self.with_page(|page| page.console(done));
        }
        lines
    }

    #[cfg(page)]
    fn shot(&self) -> impl Future<Output = Option<Option<Vec<u8>>>> + use<> {
        let (done, png) = pick::answer();
        #[cfg(test)]
        self.seen.shots.set(self.seen.shots.get() + 1);
        #[cfg(test)]
        if self.page.is_none() {
            done(self.seen.fake.1.clone());
            return png;
        }
        self.with_page(|page| page.picture(None, guard::PICTURE_MAX, done));
        png
    }

    #[cfg(not(page))]
    fn console(&self, _: bool) -> impl Future<Output = Option<Vec<String>>> + use<> {
        async { None }
    }

    #[cfg(not(page))]
    fn shot(&self) -> impl Future<Output = Option<Option<Vec<u8>>>> + use<> {
        async { None }
    }

    /// The page of a test has another site in a frame.
    #[cfg(test)]
    pub(crate) fn frames_another_site(&mut self) {
        self.seen.fake_frame = true;
    }

    /// The page [`TestEngine`] has for what is asked for: there at once.
    #[cfg(all(test, page))]
    pub(super) fn open_in_test(&mut self, store: Store, cx: &mut Context<Self>) -> Made {
        let asked = self.asked.as_ref().map(|asked| asked.url.clone()).unwrap_or_default();
        self.on_test_page(&asked, (&[], None), cx);
        self.fake_store = Some(store);
        Made::Ready
    }

    /// The pane on a page no engine has, with its console and its picture.
    #[cfg(all(test, page))]
    pub(crate) fn on_test_page(
        &mut self,
        url: &str,
        (console, picture): (&[&str], Option<&[u8]>),
        cx: &mut Context<Self>,
    ) {
        self.made = Made::Ready;
        self.seen.fake = (
            console.iter().map(|line| line.to_string()).collect(),
            picture.map(|picture| picture.to_vec()),
        );
        self.fake = Some(PageState {
            url: url.into(),
            committed: url.into(),
            title: "Shop".into(),
            can_back: false,
            can_forward: false,
        });
        self.asked = None;
        self.seen.page_came();
        self.shown.title = "Shop".into();
        self.page_went(url.to_owned(), cx);
    }
}
