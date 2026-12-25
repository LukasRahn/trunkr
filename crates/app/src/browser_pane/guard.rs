//! What the page backends of the three systems share: what a page tells its pane, and the guard
//! that judges where it goes. The rules themselves are [`trunkr_core::browser_pane`]'s; this keeps
//! what they are asked about: the page shown, the load under way, and the origins on this computer
//! and its network the pane has been on.
//!
//! An engine's callback may run inside gpui's own work, so nothing here touches gpui: it reads
//! and writes its cells and sends a [`PageEvent`].

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_channel::Sender;
use trunkr_core::browser_pane::{
    LoadError, Move, Zone, frame_allowed, host_of, near_origin, request_allowed, top_move,
};
use trunkr_core::page_asks::{Answer, Ask, AskId};

/// Why there is no page where WebKit takes no rules for what a page may ask for.
#[cfg_attr(windows, allow(dead_code))]
pub const NO_RULES: &str = "WebKit took no rules that keep pages off this computer.";

/// What the page tells its pane.
pub enum PageEvent {
    /// The page exists: what was asked of it before can happen now.
    Ready,
    /// It could not be made, and why.
    Failed(String),
    /// Its address, title or history changed: read them again.
    Changed,
    /// A top-frame load of this address started, or was redirected to it.
    Loading(String),
    /// The page of the load under way is there and shows from now on.
    Commit,
    /// The load ended; with why, when it failed (its renderer crashed or hangs, too).
    Loaded(Result<(), LoadError>),
    /// The load ended with neither page nor error (stopped, or a download): what was there stays.
    Stopped,
    /// A move of the top frame to this host was refused; whether the user had clicked.
    Blocked(String, bool),
    /// It asks the user something, and waits for [`Guard::answer`]. An [`Ask::Inward`] says
    /// besides whether the user had clicked: one that did not is not asked twice.
    Ask(AskId, Ask, bool),
    /// The matches of [`super::page::Page::find`]: which one shows, from 1, of how many.
    #[cfg_attr(not(windows), allow(dead_code))]
    Found { at: usize, of: usize },
    /// A keystroke the page does not get ([`Chords`]), as `keystroke_of` spells it.
    #[cfg_attr(not(windows), allow(dead_code))]
    Key(String),
    /// The user asks for the menu of what is under the mouse.
    #[cfg_attr(not(windows), allow(dead_code))]
    Menu(PageMenu),
    /// The user clicked a link out of a file's folder: a page of its own.
    Leave(String),
    /// The page took the keyboard, or gave it up.
    Focus(bool),
    /// Its browser process ended: this page is dead, only a new one shows anything. WebKit only
    /// ever loses a page's web process, which a reload brings back.
    #[cfg_attr(not(windows), allow(dead_code))]
    Gone,
}

/// A right-click in the page.
pub struct PageMenu {
    /// Where, from the page's corner, in the screen's pixels.
    pub at: (i32, i32),
    /// The engine's own that work there, by its command: what they say, and whether they do
    /// something now.
    pub items: Vec<(PageAct, i32, bool)>,
    /// The link and the picture under the mouse.
    pub link: Option<String>,
    pub picture: Option<String>,
    /// Runs one of the engine's; it learns that nobody will once this is gone.
    pub pick: Rc<dyn Fn(i32)>,
}

/// What of an engine's own menu the app's keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageAct {
    Back,
    Forward,
    Reload,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    CopyPicture,
    Inspect,
}

/// The keystrokes a page never gets, shared by every page: they change with the keyboard's
/// settings ([`trunkr_core::page_keys::kept_from_page`]).
pub type Chords = Rc<RefCell<HashSet<String>>>;

/// What the pane shows of its page.
#[derive(Clone)]
pub struct PageState {
    pub url: String,
    pub title: String,
    pub can_back: bool,
    pub can_forward: bool,
}

/// The origins on this computer and its network a pane has shown or was told to open. The pane
/// has it, so it outlives a page.
pub type Known = Rc<RefCell<HashSet<String>>>;

/// Whether a move is the server's redirect of the load under way, as far as the engine says.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Redirect {
    No,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Yes,
    /// WKWebView does not say: judged as both.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Maybe,
}

/// What the engine does with the user's answer.
type Told = Box<dyn FnOnce(Answer)>;

pub struct Guard {
    events: Sender<PageEvent>,
    /// The questions the engine waits with.
    waiting: RefCell<HashMap<AskId, Told>>,
    asks: Cell<u64>,
    /// The zone the last [`Guard::ask`] picked.
    zone: Cell<Zone>,
    known: Known,
    /// The address of the page shown, without its own later changes; empty before the first.
    page: RefCell<String>,
    /// The address of the last load that began.
    under_way: RefCell<String>,
    /// The pane asked for a load the engine has not begun yet.
    asked: Cell<bool>,
    /// The last load that began was the pane's.
    by_user: Cell<bool>,
}

impl Guard {
    pub fn new(known: Known, events: Sender<PageEvent>) -> Rc<Guard> {
        Rc::new(Guard {
            events,
            waiting: RefCell::default(),
            asks: Cell::new(0),
            zone: Cell::default(),
            known,
            page: RefCell::default(),
            under_way: RefCell::default(),
            asked: Cell::new(false),
            by_user: Cell::new(false),
        })
    }

    pub fn send(&self, event: PageEvent) {
        let _ = self.events.try_send(event);
    }

    /// The pane loads `url` in `zone`: the user typed or picked it, so the page may be there.
    pub fn ask(&self, url: &str, zone: Zone) {
        self.zone.set(zone);
        self.known.borrow_mut().extend(near_origin(url));
        self.asked.set(true);
    }

    /// What becomes of a move to `to`, and the address it comes from.
    fn judge(&self, to: &str, redirect: Redirect) -> (Move, String) {
        let (page, under_way) = (self.page.borrow(), self.under_way.borrow());
        let from: &[&str] = match redirect {
            Redirect::No => &[&page],
            Redirect::Yes => &[&under_way],
            Redirect::Maybe => &[&page, &under_way],
        };
        let known = self.known.borrow();
        let mut judged = from.iter().map(|from| {
            let there = (!from.is_empty()).then_some(*from);
            (top_move(self.zone.get(), there, to, &known), (*from).to_owned())
        });
        judged.find(|(judged, _)| *judged != Move::Go).unwrap_or((Move::Go, String::new()))
    }

    /// Asks the user; `told` gets the answer, once: a no when nobody is there to ask.
    pub fn ask_user(&self, ask: Ask, clicked: bool, told: impl FnOnce(Answer) + 'static) {
        let id = AskId(self.asks.get());
        self.asks.set(id.0 + 1);
        self.waiting.borrow_mut().insert(id, Box::new(told));
        if self.events.try_send(PageEvent::Ask(id, ask, clicked)).is_err() {
            self.answer(id, Answer::No);
        }
    }

    /// The user's answer to question `id`, or the pane's no. A second one changes nothing.
    pub fn answer(&self, id: AskId, answer: Answer) {
        // Out of the map first: the engine may ask the next thing at once.
        let told = self.waiting.borrow_mut().remove(&id);
        if let Some(told) = told {
            told(answer);
        }
    }

    /// The page goes: no to all it still asks.
    pub fn no_more(&self) {
        let waiting = std::mem::take(&mut *self.waiting.borrow_mut());
        waiting.into_values().for_each(|told| told(Answer::No));
    }

    /// Tells the pane of a move of the top frame that does not go on by itself: a question where
    /// one may be asked, else a refusal. The pane goes on from a yes, so the engine waits for
    /// nothing. Another program only after a click: a script never brings one up.
    fn held(&self, judged: Move, from: String, to: &str, clicked: bool) {
        match judged {
            Move::Leave if clicked => self.send(PageEvent::Leave(to.to_owned())),
            Move::Ask => self.ask_user(Ask::Inward { from, to: to.to_owned() }, clicked, |_| {}),
            Move::External if clicked => {
                self.ask_user(Ask::External { from, url: to.to_owned() }, clicked, |_| {});
            }
            _ => self.send(PageEvent::Blocked(host_of(to), clicked)),
        }
    }

    /// The address of the page shown; empty before the first.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn page(&self) -> String {
        self.page.borrow().clone()
    }

    /// Whether the top frame may go to `to`. What it may not is the pane's to tell or to ask, by
    /// whether the user clicked or gave the address that led there.
    pub fn top(&self, to: &str, redirect: Redirect, clicked: bool) -> bool {
        if redirect == Redirect::No || self.asked.get() {
            self.by_user.set(self.asked.get());
        }
        let clicked = clicked || (redirect != Redirect::No && self.by_user.get());
        let (judged, from) = self.judge(to, redirect);
        if judged != Move::Go {
            self.held(judged, from, to, clicked);
            return false;
        }
        self.known.borrow_mut().extend(near_origin(to));
        *self.under_way.borrow_mut() = to.to_owned();
        true
    }

    /// Whether a frame inside the page may go to `to`. Refused without a word: no user asked.
    pub fn frame(&self, to: &str) -> bool {
        frame_allowed(self.zone.get(), &self.page.borrow(), to)
    }

    /// Whether a move of some frame may go on, where the engine does not say which: by either
    /// rule. The top frame is judged by [`Guard::top`] once its load starts.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn any_frame(&self, to: &str, redirect: Redirect) -> bool {
        self.judge(to, redirect).0 == Move::Go || self.frame(to)
    }

    /// Whether `to` may be asked for anything that is no document, by the page or frame `owner`,
    /// where the request names one. One that names none may be the page's shown or, sent as that
    /// one came, the next one's: both have to be allowed it.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn request(&self, owner: Option<&str>, to: &str) -> bool {
        if let Some(owner) = owner {
            return request_allowed(owner, to);
        }
        let page = self.page.borrow();
        request_allowed(&self.under_way.borrow(), to)
            && (page.is_empty() || request_allowed(&page, to))
    }

    /// Whether the document at `to` may be asked for: the one the top frame goes to, or a frame's.
    /// The engine may load one ahead that no frame has gone to.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn document(&self, to: &str) -> bool {
        let goes_there = near_origin(to) == near_origin(&self.under_way.borrow());
        goes_there || self.frame(to)
    }

    /// A new window the page asks for never opens. The one a user's click asks for (a sign-in's)
    /// loads in the pane itself: whether the engine is to do that with `to`.
    pub fn new_window(&self, to: &str, clicked: bool) -> bool {
        if !clicked || to.is_empty() || to.starts_with("about:") {
            return false;
        }
        let (judged, from) = self.judge(to, Redirect::No);
        if judged != Move::Go {
            self.held(judged, from, to, true);
        }
        judged == Move::Go
    }

    /// Whether the page may open `to` elsewhere, without asking: what its menu offers.
    pub fn leads_to(&self, to: &str) -> bool {
        matches!(self.judge(to, Redirect::No).0, Move::Go | Move::Leave)
    }

    /// The load [`Guard::top`] let go on has begun, or goes on at another address.
    pub fn started(&self) {
        self.asked.set(false);
        self.send(PageEvent::Loading(self.under_way.borrow().clone()));
    }

    /// The document of the load under way is there; `shows`: it is the page's, not the engine's
    /// for an error.
    pub fn committed(&self, shows: bool) {
        *self.page.borrow_mut() = self.under_way.borrow().clone();
        if shows {
            self.send(PageEvent::Commit);
        }
    }

    /// The load under way.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn under_way(&self) -> String {
        self.under_way.borrow().clone()
    }

    /// The load ended with neither page nor error. Not told when the pane has asked for the next
    /// one: that is what ended it.
    pub fn stopped(&self) {
        if !self.asked.get() {
            self.send(PageEvent::Stopped);
        }
    }

    /// [`Guard::stopped`] where the engine numbers its loads, so that none has begun since: what
    /// the ended one was let go to is nobody's any more.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn gave_up(&self) {
        *self.under_way.borrow_mut() = self.page.borrow().clone();
        self.stopped();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> (Rc<Guard>, async_channel::Receiver<PageEvent>) {
        let (tx, rx) = async_channel::unbounded();
        (Guard::new(Known::default(), tx), rx)
    }

    /// Goes to `url` as the engine reports it: begun, then shown.
    fn shows(guard: &Guard, url: &str) {
        assert!(guard.top(url, Redirect::No, false), "{url}");
        guard.started();
        guard.committed(true);
    }

    /// A typed public address that redirects to this computer is refused, whatever page is
    /// shown; one the user typed there passes, and so does the way back to it.
    #[test]
    fn a_redirect_is_judged_by_where_it_comes_from() {
        let (guard, events) = guard();
        guard.ask("http://localhost:5173/", Zone::Web);
        shows(&guard, "http://localhost:5173/");
        guard.ask("https://example.com/", Zone::Web);
        assert!(guard.top("https://example.com/", Redirect::No, false));
        assert!(!guard.top("http://localhost:3000/", Redirect::Yes, false));
        assert!(!guard.top("http://localhost:3000/", Redirect::Maybe, false));
        assert!(guard.top("http://localhost:5173/callback", Redirect::Yes, false));
        // The user asked for the address that led there; the question says who leads inward.
        let asked = std::iter::from_fn(|| events.try_recv().ok()).filter_map(|event| match event {
            PageEvent::Ask(_, ask, clicked) => Some((ask.line(), clicked)),
            _ => None,
        });
        let line = "example.com wants to open localhost:3000".to_owned();
        assert_eq!(asked.collect::<Vec<_>>(), [(line.clone(), true), (line, true)]);
    }

    /// A question is answered once, by a no where nobody can be asked or the page goes.
    #[test]
    fn a_question_gets_one_answer() {
        let (guard, events) = guard();
        let told: Rc<RefCell<Vec<&str>>> = Rc::default();
        let ask = |guard: &Guard| {
            let told = told.clone();
            let line = Ask::Inward { from: String::new(), to: String::new() };
            guard.ask_user(line, true, move |answer| {
                told.borrow_mut().push(if answer == Answer::Yes { "yes" } else { "no" });
            });
        };
        (0..3).for_each(|_| ask(&guard));
        let Ok(PageEvent::Ask(id, ..)) = events.try_recv() else { panic!("no question") };
        guard.answer(id, Answer::Yes);
        guard.answer(id, Answer::No);
        assert_eq!(*told.borrow(), ["yes"]);
        guard.no_more();
        guard.no_more();
        assert_eq!(*told.borrow(), ["yes", "no", "no"]);
        drop(events);
        ask(&guard);
        assert_eq!(told.borrow().len(), 4, "no pane is there");
    }

    /// Another program is asked for after a click only, and never for what would run or read a
    /// file here.
    #[test]
    fn only_a_click_leads_to_another_program() {
        let (guard, events) = guard();
        guard.ask("https://example.com/", Zone::Web);
        shows(&guard, "https://example.com/");
        while events.try_recv().is_ok() {}
        assert!(!guard.top("mailto:a@b.example", Redirect::No, false));
        assert!(matches!(events.try_recv(), Ok(PageEvent::Blocked(_, false))));
        assert!(!guard.top("mailto:a@b.example", Redirect::No, true));
        assert!(matches!(
            events.try_recv(),
            Ok(PageEvent::Ask(_, Ask::External { url, .. }, true)) if url == "mailto:a@b.example"
        ));
        assert!(!guard.new_window("file:///C:/x.html", true));
        assert!(matches!(events.try_recv(), Ok(PageEvent::Blocked(_, true))));
        assert!(!guard.leads_to("http://localhost:3000/") && guard.leads_to("http://a.example/"));
    }

    /// A load the pane's next one ended is not told; one the user stopped is.
    #[test]
    fn a_load_ended_by_the_next_says_nothing() {
        let (guard, events) = guard();
        let stops = || {
            let all = std::iter::from_fn(|| events.try_recv().ok());
            all.filter(|e| matches!(e, PageEvent::Stopped)).count()
        };
        guard.ask("https://example.com/", Zone::Web);
        shows(&guard, "https://example.com/");
        guard.ask("https://example.org/", Zone::Web);
        guard.stopped();
        assert_eq!(stops(), 0);
        assert!(guard.top("https://example.org/", Redirect::No, false));
        guard.started();
        guard.stopped();
        assert_eq!(stops(), 1);
    }

    /// A request is judged by who it says asks; one that says nothing, between two pages, by both.
    /// A document is let through where a frame may go or the top frame is on its way to.
    #[test]
    fn a_request_between_two_pages_is_judged_by_its_own() {
        const DEV: &str = "http://localhost:5173/";
        const TOOL: &str = "http://localhost:3000/x";
        let (guard, _events) = guard();
        // The first page of all, before the engine said that it is there.
        guard.ask(DEV, Zone::Web);
        assert!(guard.top(DEV, Redirect::No, false));
        assert!(guard.request(None, "http://localhost:5173/main.css") && guard.document(DEV));
        guard.committed(true);
        guard.ask("https://example.com/", Zone::Web);
        assert!(guard.top("https://example.com/", Redirect::No, false));
        assert!(guard.request(Some(DEV), TOOL), "the local page's own");
        assert!(!guard.request(Some("https://example.com"), TOOL), "the next page's");
        assert!(!guard.request(None, TOOL), "nobody's");
        guard.committed(true);
        assert!(!guard.request(None, TOOL) && !guard.document(TOOL) && !guard.document(DEV));
        // On the way to a local page again; stopped, the public one keeps nothing of it.
        guard.ask(DEV, Zone::Web);
        assert!(guard.top(DEV, Redirect::No, false));
        assert!(guard.document(DEV) && !guard.document(TOOL) && !guard.request(None, DEV));
        guard.started();
        guard.gave_up();
        assert!(!guard.document(DEV));
    }

    /// A click out of a file's folder is the pane's to open; a script's move there is refused,
    /// and so is a public page's frame or request on this computer.
    #[test]
    fn a_page_gets_out_of_its_zone_by_a_click_only() {
        let (guard, events) = guard();
        let zone = Zone::File { port: 4123, token: 7 };
        let page = format!("{}a.html", zone.file_base().unwrap());
        guard.ask(&page, zone);
        shows(&guard, &page);
        while events.try_recv().is_ok() {}
        assert!(!guard.top("https://example.com/", Redirect::No, false));
        assert!(matches!(events.try_recv(), Ok(PageEvent::Blocked(_, false))));
        assert!(!guard.top("https://example.com/", Redirect::No, true));
        assert!(
            matches!(events.try_recv(), Ok(PageEvent::Leave(to)) if to == "https://example.com/")
        );
        assert!(!guard.new_window("https://example.com/", true));
        assert!(matches!(events.try_recv(), Ok(PageEvent::Leave(_))));
        assert!(!guard.new_window("https://example.com/", false) && events.try_recv().is_err());

        let (guard, _events) = self::guard();
        guard.ask("https://example.com/", Zone::Web);
        shows(&guard, "https://example.com/");
        assert!(guard.new_window("https://example.org/", true));
        assert!(!guard.new_window("mailto:a@b.c", true));
        assert!(!guard.frame("http://localhost:3000/") && guard.frame("https://example.org/"));
        assert!(!guard.request(None, "http://nas/x"));
        assert!(guard.request(None, "https://example.org/x.png"));
        assert!(!guard.any_frame("http://192.168.0.1/", Redirect::No));
        assert!(guard.any_frame("about:blank", Redirect::No));
    }
}
