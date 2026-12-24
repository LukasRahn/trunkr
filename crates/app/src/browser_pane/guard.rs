//! What the page backends of the three systems share: what a page tells its pane, and the guard
//! that judges where it goes. The rules themselves are [`trunkr_core::browser_pane`]'s; this keeps
//! what they are asked about: the page shown, the load under way, and the origins on this computer
//! and its network the pane has been on.
//!
//! An engine's callback may run inside gpui's own work, so nothing here touches gpui: it reads
//! and writes its cells and sends a [`PageEvent`].

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use async_channel::Sender;
use trunkr_core::browser_pane::{
    LoadError, Move, Zone, frame_allowed, host_of, near_origin, request_allowed, top_move,
};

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
    /// The user clicked a link out of a file's folder: a page of its own.
    Leave(String),
    /// The page took the keyboard, or gave it up.
    Focus(bool),
    /// Its browser process ended: this page is dead, only a new one shows anything. WebKit only
    /// ever loses a page's web process, which a reload brings back.
    #[cfg_attr(not(windows), allow(dead_code))]
    Gone,
}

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

pub struct Guard {
    events: Sender<PageEvent>,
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

    fn judge(&self, to: &str, redirect: Redirect) -> Move {
        let (page, under_way) = (self.page.borrow(), self.under_way.borrow());
        let from: &[&str] = match redirect {
            Redirect::No => &[&page],
            Redirect::Yes => &[&under_way],
            Redirect::Maybe => &[&page, &under_way],
        };
        let known = self.known.borrow();
        let judged = from
            .iter()
            .map(|from| top_move(self.zone.get(), (!from.is_empty()).then_some(*from), to, &known));
        judged.into_iter().find(|judged| *judged != Move::Go).unwrap_or(Move::Go)
    }

    /// Whether the top frame may go to `to`. A refused move is the pane's to tell, one the user
    /// asked for by a click or by an address that led there; a question is a refusal until there
    /// is a place to ask it.
    pub fn top(&self, to: &str, redirect: Redirect, clicked: bool) -> bool {
        if redirect == Redirect::No || self.asked.get() {
            self.by_user.set(self.asked.get());
        }
        let clicked = clicked || (redirect != Redirect::No && self.by_user.get());
        match self.judge(to, redirect) {
            Move::Go => {
                self.known.borrow_mut().extend(near_origin(to));
                *self.under_way.borrow_mut() = to.to_owned();
                return true;
            }
            Move::Leave if clicked => self.send(PageEvent::Leave(to.to_owned())),
            _ => self.send(PageEvent::Blocked(host_of(to), clicked)),
        }
        false
    }

    /// Whether a frame inside the page may go to `to`. Refused without a word: no user asked.
    pub fn frame(&self, to: &str) -> bool {
        frame_allowed(self.zone.get(), &self.page.borrow(), to)
    }

    /// Whether a move of some frame may go on, where the engine does not say which: by either
    /// rule. The top frame is judged by [`Guard::top`] once its load starts.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn any_frame(&self, to: &str, redirect: Redirect) -> bool {
        self.judge(to, redirect) == Move::Go || self.frame(to)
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
        match self.judge(to, Redirect::No) {
            Move::Go => return true,
            Move::Leave => self.send(PageEvent::Leave(to.to_owned())),
            _ => self.send(PageEvent::Blocked(host_of(to), true)),
        }
        false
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
        // The user asked for the address that led there, so the refusal is said.
        let blocked =
            std::iter::from_fn(|| events.try_recv().ok()).filter_map(|event| match event {
                PageEvent::Blocked(host, said) => Some((host, said)),
                _ => None,
            });
        let host = "localhost:3000".to_owned();
        assert_eq!(blocked.collect::<Vec<_>>(), [(host.clone(), true), (host, true)]);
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
