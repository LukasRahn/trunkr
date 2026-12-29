//! What the page backends of the three systems share: what a page tells its pane, and the guard
//! that judges where it goes. The rules themselves are [`trunkr_core::browser_pane`]'s; this keeps
//! what they are asked about: the page shown, the load under way, and the origins on this computer
//! and its network the pane has been on.
//!
//! An engine's callback may run inside gpui's own work, so nothing here touches gpui: it reads
//! and writes its cells and sends a [`PageEvent`].

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU32, Ordering};

use async_channel::{Receiver, Sender};
use trunkr_core::browser_pane::{
    LoadError, Move, NewWindow, Zone, frame_allowed, host_of, is_here, near_origin, new_window,
    request_allowed, top_move,
};
use trunkr_core::page_asks::{Answer, Ask, AskId};
use trunkr_core::page_downloads::{MAX_RUNNING, State};

/// What takes an answer of a page, once. Dropped, it says that none will come.
pub type Done<T> = Box<dyn FnOnce(T)>;

/// The longest side of a picture an agent gets of a page, in its own pixels.
pub const PICTURE_MAX: f64 = 1600.0;

/// Why there is no page where WebKit takes no rules for what a page may ask for.
#[cfg_attr(windows, allow(dead_code))]
pub const NO_RULES: &str = "WebKit took no rules that keep pages off this computer.";

/// Takes WebRTC from every document of a page nobody clicked for ([`Guard::shut`]), before anything
/// of the page's own runs: no rule and no hook sees what that sends. WebKitGTK has a switch.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub const NO_PEERS: &str =
    "delete window.RTCPeerConnection; delete window.webkitRTCPeerConnection;";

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
    /// The load ended with neither page nor error (stopped, or a file): what was there stays.
    Stopped,
    /// The load that ended last, with an error, was one of a file: what was there stays.
    WasFile,
    /// A move of the top frame to this host was refused; whether the user had clicked.
    Blocked(String, bool),
    /// It asks the user something, and waits for [`Guard::answer`]. Besides, whether that is on
    /// the user's way: an [`Ask::Inward`] after a click, an [`Ask::Login`] for the page that
    /// loads. One that is not is not asked twice.
    Ask(AskId, Ask, bool),
    /// The matches of [`super::page::Page::find`]: which one shows, from 1, of how many.
    Found { at: usize, of: usize },
    /// One of them shows, in an engine that does not count them, or not so many.
    #[cfg_attr(windows, allow(dead_code))]
    Finds,
    /// A keystroke the page does not get ([`Chords`]), as `keystroke_of` spells it, and whether
    /// that is only the repeat of a key held down.
    Key(String, bool),
    /// The user asks for the menu of what is under the mouse, where the engine shows none itself.
    #[cfg_attr(not(windows), allow(dead_code))]
    Menu(PageMenu),
    /// The user clicked a link out of a file's folder: a page of its own.
    Leave(String),
    /// The user clicked what opens in a new window: a tab, behind this one for `background`. The
    /// page may have waited a few seconds with it.
    NewTab { url: String, background: bool },
    /// The user picked "Open link in new tab" in the engine's own menu.
    #[cfg_attr(windows, allow(dead_code))]
    InTab(String),
    /// The user picked "Open link in your browser" in the engine's own menu.
    #[cfg_attr(windows, allow(dead_code))]
    Outside(String),
    /// The page opened a real window, which talks back to it: a page of its own, set up, with
    /// what it says from now on.
    Popup(Box<super::page::Page>, Receiver<PageEvent>),
    /// It wanted a window for this address and got none.
    PopupBlocked(String),
    /// A pop-up closes itself.
    Closed,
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
    /// What the engine names, and the address of the page that came last ([`Guard::page`]).
    pub url: String,
    pub committed: String,
    pub title: String,
    pub can_back: bool,
    pub can_forward: bool,
}

impl PageState {
    /// The address of the page shown. WebKit names one that is still on its way there too, over
    /// the page before it; a page itself never changes its host.
    pub fn own_url(&self) -> Option<&str> {
        (host_of(&self.url) == host_of(&self.committed)).then_some(&self.url)
    }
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

/// What a page says of a window it asks for, besides its address.
#[derive(Default)]
pub struct Wish {
    pub name: String,
    pub has_size: bool,
    pub clicked: bool,
    /// The user clicked with Ctrl (Cmd) or the middle button.
    pub background: bool,
}

/// What a pane hears of a download that wants to begin.
pub enum LoadNews {
    /// It did, under this number and into this file. `only`: its page has shown nothing, it was
    /// opened for this.
    Began { id: u32, path: PathBuf, only: bool },
    /// It is one more than may run at once: refused.
    TooMany,
}

/// A download the engine runs.
pub trait Run {
    /// Its address.
    fn from(&self) -> &str;
    /// How it stands.
    fn state(&self) -> State;
    /// The user keeps one that is [`State::Unsure`]. Whether its file is still there.
    fn keep(&self) -> bool;
    /// Ends it, and its part file with it.
    fn end(&self);
}

/// What a pane's pages download. The pane has it, so one goes on where its page closes; it ends
/// with the pane.
pub struct Loads {
    news: Sender<LoadNews>,
    /// Never held while one is asked for something: the engine may begin the next one meanwhile.
    running: RefCell<HashMap<u32, Rc<dyn Run>>>,
    /// Closed pages that these still need ([`Loads::outlive`]).
    pages: RefCell<Vec<Rc<super::page::Page>>>,
}

impl Loads {
    pub fn new() -> (Rc<Loads>, Receiver<LoadNews>) {
        let (news, heard) = async_channel::unbounded();
        (Rc::new(Loads { news, running: RefCell::default(), pages: RefCell::default() }), heard)
    }

    /// Whether the file at `from` may be downloaded now; says so where that is one too many. The
    /// engine by itself begins one again that has lost its connection: that one has failed.
    fn has_room(&self, from: &str) -> bool {
        let running: Vec<_> = self.running.borrow().values().cloned().collect();
        let failed = |run: &Rc<dyn Run>| matches!(run.state(), State::Failed(_));
        if running.iter().any(|run| run.from() == from && failed(run)) {
            return false;
        }
        let room = running.len() < MAX_RUNNING;
        if !room {
            let _ = self.news.try_send(LoadNews::TooMany);
        }
        room
    }

    /// One began: it gets a number that no other pane's has.
    fn begins(&self, path: PathBuf, only: bool, run: Rc<dyn Run>) {
        static LAST: AtomicU32 = AtomicU32::new(0);
        let id = LAST.fetch_add(1, Ordering::Relaxed) + 1;
        self.running.borrow_mut().insert(id, run);
        let _ = self.news.try_send(LoadNews::Began { id, path, only });
    }

    /// How each that runs stands now. One that has ended is told once.
    pub fn look(&self) -> Vec<(u32, State)> {
        let running: Vec<_> =
            self.running.borrow().iter().map(|(id, run)| (*id, run.clone())).collect();
        let states = running.into_iter().map(|(id, run)| (id, run.state()));
        let states: Vec<_> = states.collect();
        for (id, state) in &states {
            match state {
                State::Running { .. } | State::Unsure => {}
                State::Done => drop(self.running.borrow_mut().remove(id)),
                // Its part goes: the engine may keep it, to go on later.
                State::Failed(_) => self.end(*id),
            }
        }
        if self.running.borrow().is_empty() {
            drop(self.pages.take());
        }
        states
    }

    /// `page` is closed: emptied and out of sight while something downloads, which would end
    /// with it, and gone after that. WebKit's downloads go on without their page.
    pub fn outlive(&self, page: Option<Rc<super::page::Page>>) {
        #[cfg(windows)]
        if let Some(page) = &page
            && !self.running.borrow().is_empty()
        {
            page.retire();
            self.pages.borrow_mut().push(page.clone());
        }
        drop(page);
    }

    pub fn keep(&self, id: u32) -> bool {
        let run = self.running.borrow().get(&id).cloned();
        run.is_some_and(|run| run.keep())
    }

    pub fn end(&self, id: u32) {
        let run = self.running.borrow_mut().remove(&id);
        if let Some(run) = run {
            run.end();
        }
    }

    pub fn end_all(&self) {
        let running = std::mem::take(&mut *self.running.borrow_mut());
        running.into_values().for_each(|run| run.end());
    }

    /// Those that run are `other`'s from here on.
    pub fn hand_to(&self, other: &Loads) {
        other.running.borrow_mut().extend(self.running.borrow_mut().drain());
        other.pages.borrow_mut().append(&mut self.pages.borrow_mut());
    }
}

impl Drop for Loads {
    fn drop(&mut self) {
        self.end_all();
    }
}

/// What the engine does with the user's answer.
type Told = Box<dyn FnOnce(Answer)>;

pub struct Guard {
    events: Sender<PageEvent>,
    /// The questions the engine waits with, numbered with those of the pane's other page.
    waiting: RefCell<HashMap<AskId, Told>>,
    asks: Rc<Cell<u64>>,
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
    /// A pop-up that has gone nowhere yet: its empty page is its opener's, and so is what is
    /// written there. `page` names the opener's until it has one of its own.
    blank: Cell<bool>,
    /// A page has shown.
    has_shown: Cell<bool>,
    /// The page of the last load that began is not there yet.
    coming: Cell<bool>,
    /// The page shown has let a frame go to a site that is not on this computer.
    frames_others: Cell<bool>,
    /// The load under way leads back or forward, in WebKit ([`Guard::goes_back`]).
    back: Cell<bool>,
    /// The page shown has started a file without a click ([`Guard::one_more_file`]).
    gave_file: Cell<bool>,
    /// It is closed, and there for its downloads alone ([`Loads::outlive`]).
    retired: Cell<bool>,
    /// Nobody clicked for its page ([`Guard::shut`]).
    shut: Cell<bool>,
    /// There while the pane has a pop-up: a pane has one at most.
    popup: RefCell<Weak<()>>,
    loads: RefCell<Weak<Loads>>,
}

impl Guard {
    pub fn new(known: Known, loads: &Rc<Loads>, events: Sender<PageEvent>) -> Rc<Guard> {
        Rc::new(Guard {
            events,
            waiting: RefCell::default(),
            asks: Rc::default(),
            zone: Cell::default(),
            known,
            page: RefCell::default(),
            under_way: RefCell::default(),
            asked: Cell::new(false),
            by_user: Cell::new(false),
            blank: Cell::new(false),
            has_shown: Cell::new(false),
            coming: Cell::new(false),
            frames_others: Cell::new(false),
            back: Cell::new(false),
            gave_file: Cell::new(false),
            retired: Cell::new(false),
            shut: Cell::new(false),
            popup: RefCell::default(),
            loads: RefCell::new(Rc::downgrade(loads)),
        })
    }

    /// The guard of a pop-up of this page, and what the pop-up's page holds as long as it is
    /// there. Where it goes first is judged from its opener.
    pub fn popup(&self, events: Sender<PageEvent>) -> (Rc<Guard>, Rc<()>) {
        let open = Rc::new(());
        *self.popup.borrow_mut() = Rc::downgrade(&open);
        let page = self.page();
        let guard = Guard {
            events,
            waiting: RefCell::default(),
            asks: self.asks.clone(),
            zone: self.zone.clone(),
            known: self.known.clone(),
            page: RefCell::new(page.clone()),
            under_way: RefCell::new(page),
            asked: Cell::new(false),
            by_user: Cell::new(false),
            blank: Cell::new(true),
            has_shown: Cell::new(false),
            coming: Cell::new(false),
            frames_others: Cell::new(false),
            back: Cell::new(false),
            gave_file: Cell::new(false),
            retired: Cell::new(false),
            shut: self.shut.clone(),
            popup: self.popup.clone(),
            loads: self.loads.clone(),
        };
        (Rc::new(guard), open)
    }

    /// Nobody clicked for its page: neither that nor a frame of it goes anywhere or asks for
    /// anything but below its folder's address, and all it wants of the user is a no at once.
    pub fn shut(&self) {
        self.shut.set(true);
    }

    /// Whether [`Guard::shut`] keeps the page from `to`.
    fn keeps_from(&self, to: &str) -> bool {
        let own = |base: String| to.starts_with(&base);
        let stays =
            is_blank(to) || to == "about:srcdoc" || self.zone.get().file_base().is_some_and(own);
        self.shut.get() && !stays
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
    pub fn ask_user(&self, ask: Ask, by_user: bool, told: impl FnOnce(Answer) + 'static) {
        let id = AskId(self.asks.get());
        self.asks.set(id.0 + 1);
        self.waiting.borrow_mut().insert(id, Box::new(told));
        let heard = !self.retired.get() && !self.shut.get();
        if !heard || self.events.try_send(PageEvent::Ask(id, ask, by_user)).is_err() {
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

    /// The page is closed but for its downloads: it goes nowhere from here on but to an empty one.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn retire(&self) {
        self.retired.set(true);
        self.no_more();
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
    pub fn page(&self) -> String {
        self.page.borrow().clone()
    }

    /// Whether the top frame may go to `to`. What it may not is the pane's to tell or to ask, by
    /// whether the user clicked or gave the address that led there. Where nobody says whether that
    /// address leads there or a script of the page before it, only a click counts.
    pub fn top(&self, to: &str, redirect: Redirect, clicked: bool) -> bool {
        if self.retired.get() || self.blank.get() && is_blank(to) {
            return is_blank(to);
        }
        if redirect == Redirect::No || self.asked.get() {
            self.by_user.set(self.asked.get());
        }
        let clicked = clicked || (redirect == Redirect::Yes && self.by_user.get());
        let (judged, from) = self.judge(to, redirect);
        if judged != Move::Go {
            self.held(judged, from, to, clicked);
            return false;
        }
        self.known.borrow_mut().extend(near_origin(to));
        *self.under_way.borrow_mut() = to.to_owned();
        self.blank.set(false);
        true
    }

    /// Whether a frame inside the page may go to `to`. Refused without a word: no user asked.
    pub fn frame(&self, to: &str) -> bool {
        let may = !self.keeps_from(to) && frame_allowed(self.zone.get(), &self.page.borrow(), to);
        if may && !is_here(to) && !to.starts_with("about:") {
            self.frames_others.set(true);
        }
        may
    }

    /// The top frame is about to go back or forward. WebKit may show that page as it was left, its
    /// frames too, and asks for none of them again: what is in them is not known then.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn goes_back(&self) {
        self.back.set(true);
    }

    /// Whether the page shown has something of a site in it that is not on this computer.
    pub fn frames_others(&self) -> bool {
        self.frames_others.get()
    }

    /// Whether a move of some frame may go on, where the engine does not say which: by either
    /// rule. The top frame is judged by [`Guard::top`] once its load starts.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn any_frame(&self, to: &str, redirect: Redirect) -> bool {
        // The frame first: it may be one either way.
        self.frame(to) || self.judge(to, redirect).0 == Move::Go
    }

    /// Whether `to` may be asked for anything that is no document, by the page or frame `owner`,
    /// where the request names one. One that names none may be the page's shown or, sent as that
    /// one came, the next one's: both have to be allowed it.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn request(&self, owner: Option<&str>, to: &str) -> bool {
        if self.keeps_from(to) {
            return false;
        }
        if let Some(owner) = owner {
            return request_allowed(owner, to);
        }
        let page = self.page.borrow();
        request_allowed(&self.under_way.borrow(), to)
            && (page.is_empty() || request_allowed(&page, to))
    }

    /// The same for a worker of `owner`, which belongs to no page of this pane for sure: as a public
    /// one when it says nothing of itself.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn worker(&self, owner: Option<&str>, to: &str) -> bool {
        !self.keeps_from(to) && request_allowed(owner.unwrap_or_default(), to)
    }

    /// Whether the document at `to` may be asked for: the one the top frame goes to, or a frame's.
    /// The engine may load one ahead that no frame has gone to.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn document(&self, to: &str) -> bool {
        let goes_there = near_origin(to) == near_origin(&self.under_way.borrow());
        (goes_there && !self.keeps_from(to)) || self.frame(to)
    }

    /// The page asks for a new window at `to`. The pane hears of a tab to open and of a pop-up
    /// that was blocked. Whether the engine is to make a pop-up, under [`Guard::popup`].
    pub fn new_window(&self, to: &str, wish: &Wish) -> bool {
        if self.retired.get() || self.shut.get() {
            return false;
        }
        let (judged, from) = match is_blank(to) {
            true => (Move::Go, String::new()),
            false => self.judge(to, Redirect::No),
        };
        if !matches!(judged, Move::Go | Move::Leave) {
            // No user asked for one that comes without a click.
            if wish.clicked {
                self.held(judged, from, to, true);
            }
            return false;
        }
        let url = to.to_owned();
        match new_window(to, &wish.name, wish.has_size, wish.clicked, wish.background) {
            // Out of a file's folder nobody is to be answered.
            NewWindow::Popup if judged == Move::Leave => {
                self.send(PageEvent::NewTab { url, background: false });
            }
            NewWindow::Popup if self.popup.borrow().upgrade().is_none() => return true,
            NewWindow::Tab { background } => self.send(PageEvent::NewTab { url, background }),
            NewWindow::Popup | NewWindow::Blocked => self.send(PageEvent::PopupBlocked(url)),
        }
        false
    }

    /// Whether the file at `from` may be downloaded: one the page may ask for, or where its top
    /// frame is on its way to. One more than may run at once is refused too.
    pub fn download(&self, from: &str) -> bool {
        let goes_there = near_origin(from) == near_origin(&self.under_way.borrow());
        let shut = self.retired.get() || self.shut.get();
        let may = !shut && (goes_there || request_allowed(&self.page.borrow(), from));
        may && self.loads.borrow().upgrade().is_some_and(|loads| loads.has_room(from))
    }

    /// Whether the page may start one more file: one for each click of the user's (`clicked`), or
    /// for the address they gave (`top`: the top frame goes there), and one by itself. Windows'
    /// engine sees to that alone.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn one_more_file(&self, top: bool, clicked: bool) -> bool {
        clicked || (top && self.by_user.get()) || !self.gave_file.replace(true)
    }

    /// The download [`Guard::download`] let begin goes into the file at `path`. Whether a pane
    /// has it from here on: WebKit names the file a while after, and it may be one too many then.
    pub fn load_begins(&self, path: PathBuf, run: impl Run + 'static) -> bool {
        let loads = self.loads.borrow().upgrade().filter(|loads| loads.has_room(run.from()));
        if let Some(loads) = &loads {
            loads.begins(path, !self.has_shown.get(), Rc::new(run));
        }
        loads.is_some()
    }

    /// The load that ended last, and none has begun since, was one of a file, whether the user
    /// gets it or not. Windows' engine called it a lost connection.
    pub fn was_file(&self) {
        self.coming.set(false);
        *self.under_way.borrow_mut() = self.page.borrow().clone();
        self.send(PageEvent::WasFile);
    }

    /// Another pane's list has the page's downloads from here on.
    pub fn loads_go_to(&self, loads: &Rc<Loads>) {
        *self.loads.borrow_mut() = Rc::downgrade(loads);
    }

    /// Whether the page may open `to` elsewhere, without asking: what its menu offers.
    pub fn leads_to(&self, to: &str) -> bool {
        matches!(self.judge(to, Redirect::No).0, Move::Go | Move::Leave)
    }

    /// The user wants `to`, a link of the page, in a tab: from its menu, or by a click with Ctrl
    /// (Cmd) or the middle button, which puts it behind this one. Where the page may not lead by
    /// itself the user is asked, as after a click.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn tab(&self, to: &str, background: bool) {
        if self.retired.get() || is_blank(to) {
            return;
        }
        match self.judge(to, Redirect::No) {
            (Move::Go | Move::Leave, _) => self.send(match background {
                true => PageEvent::NewTab { url: to.to_owned(), background },
                false => PageEvent::InTab(to.to_owned()),
            }),
            (judged, from) => self.held(judged, from, to, true),
        }
    }

    /// The user wants `to`, a link of the page, in their own browser.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn outside(&self, to: &str) {
        if self.leads_to(to) {
            self.send(PageEvent::Outside(to.to_owned()));
        }
    }

    /// Whether the page is an HTML file's: its server's address is nothing to hand on.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn is_file(&self) -> bool {
        matches!(self.zone.get(), Zone::File { .. })
    }

    /// The load [`Guard::top`] let go on has begun, or goes on at another address.
    pub fn started(&self) {
        self.asked.set(false);
        self.coming.set(true);
        self.send(PageEvent::Loading(self.under_way.borrow().clone()));
    }

    /// The document of the load under way is there; `shows`: it is the page's, not the engine's
    /// for an error.
    pub fn committed(&self, shows: bool) {
        *self.page.borrow_mut() = self.under_way.borrow().clone();
        self.gave_file.set(false);
        self.coming.set(false);
        self.frames_others.set(self.back.take());
        if shows {
            self.has_shown.set(!self.blank.get());
            self.send(PageEvent::Commit);
        }
    }

    /// Whether a load has begun whose page is not there yet.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn is_coming(&self) -> bool {
        self.coming.get()
    }

    /// The load under way.
    pub fn under_way(&self) -> String {
        self.under_way.borrow().clone()
    }

    /// Whether it has shown a page: a pop-up's first empty one is its opener's.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn has_shown(&self) -> bool {
        self.has_shown.get()
    }

    /// The load ended without its page, or the page crashed.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn failed(&self, why: LoadError) {
        self.coming.set(false);
        self.send(PageEvent::Loaded(Err(why)));
    }

    /// The load ended with neither page nor error. Not told when the pane has asked for the next
    /// one: that is what ended it.
    pub fn stopped(&self) {
        self.coming.set(false);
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

/// What a page says next, in order. A lost connection waits a moment: the engine calls a load so
/// that became a file, and says only then what it was.
pub async fn next_of(
    events: &Receiver<PageEvent>,
    moment: impl Future<Output = ()>,
) -> Option<Vec<PageEvent>> {
    let first = events.recv().await.ok()?;
    if !matches!(first, PageEvent::Loaded(Err(LoadError::Reset))) {
        return Some(vec![first]);
    }
    moment.await;
    let more: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    let was_file = more.iter().any(|event| matches!(event, PageEvent::WasFile));
    Some((!was_file).then_some(first).into_iter().chain(more).collect())
}

/// The empty page a new window without an address has.
pub fn is_blank(url: &str) -> bool {
    matches!(url, "" | "about:blank")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> (Rc<Guard>, Receiver<PageEvent>) {
        let (tx, rx) = async_channel::unbounded();
        (Guard::new(Known::default(), &Loads::new().0, tx), rx)
    }

    fn click() -> Wish {
        Wish { clicked: true, ..Wish::default() }
    }

    fn all(events: &Receiver<PageEvent>) -> Vec<PageEvent> {
        std::iter::from_fn(|| events.try_recv().ok()).collect()
    }

    /// Goes to `url` as the engine reports it: begun, then shown.
    fn shows(guard: &Guard, url: &str) {
        assert!(guard.top(url, Redirect::No, false), "{url}");
        guard.started();
        guard.committed(true);
    }

    /// A typed public address that redirects to this computer is refused, whatever page is
    /// shown; one the user typed there passes, and so does the way back to it. Where the engine
    /// does not say that it was a redirect, the question is not the user's own.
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
        assert_eq!(asked.collect::<Vec<_>>(), [(line.clone(), true), (line, false)]);
    }

    /// While the address the user typed is on its way, a script of the page before it brings up no
    /// other program: WKWebView does not say that it was no redirect.
    #[test]
    fn a_script_is_no_click_while_a_typed_address_loads() {
        let (guard, events) = guard();
        guard.ask("https://example.com/", Zone::Web);
        shows(&guard, "https://example.com/");
        guard.ask("https://example.org/", Zone::Web);
        assert!(guard.top("https://example.org/", Redirect::Maybe, false));
        guard.started();
        all(&events);
        assert!(!guard.top("zoommtg://x", Redirect::Maybe, false));
        assert!(matches!(&all(&events)[..], [PageEvent::Blocked(_, false)]));
        assert!(!guard.top("zoommtg://x", Redirect::Maybe, true));
        assert!(matches!(&all(&events)[..], [PageEvent::Ask(_, Ask::External { .. }, true)]));
    }

    /// A load that ends without a page is over: what asks for a log-in then is the page shown,
    /// and a no holds for it.
    #[test]
    fn a_load_without_a_page_is_not_coming_any_more() {
        let (guard, _events) = guard();
        let ends: [&dyn Fn(); 4] = [
            &|| guard.stopped(),
            &|| guard.was_file(),
            &|| guard.failed(LoadError::Refused),
            // The next one ended it.
            &|| {
                guard.ask("https://example.org/", Zone::Web);
                guard.stopped();
            },
        ];
        guard.ask("https://example.com/", Zone::Web);
        shows(&guard, "https://example.com/");
        for end in ends {
            assert!(guard.top("https://example.com/a", Redirect::No, false));
            guard.started();
            assert!(guard.is_coming());
            end();
            assert!(!guard.is_coming());
        }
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
        assert!(!guard.new_window("file:///C:/x.html", &click()));
        assert!(matches!(events.try_recv(), Ok(PageEvent::Blocked(_, true))));
        assert!(!guard.leads_to("http://localhost:3000/") && guard.leads_to("http://a.example/"));
    }

    /// A click opens a tab or a real window, one a pane; a script gets neither, and the user hears
    /// of it only where they could go there.
    #[test]
    fn a_new_window_needs_a_click_and_a_place() {
        let (guard, events) = guard();
        guard.ask("https://example.com/", Zone::Web);
        shows(&guard, "https://example.com/");
        all(&events);
        let to = "https://example.org/";
        assert!(!guard.new_window(to, &Wish { background: true, ..click() }));
        assert!(
            matches!(&all(&events)[..], [PageEvent::NewTab { url, background: true }] if url == to)
        );
        assert!(!guard.new_window(to, &Wish::default()));
        assert!(matches!(&all(&events)[..], [PageEvent::PopupBlocked(url)] if url == to));
        assert!(!guard.new_window("http://localhost:3000/", &Wish::default()));
        assert!(all(&events).is_empty(), "nobody asked");
        assert!(!guard.new_window("http://localhost:3000/", &click()));
        assert!(matches!(&all(&events)[..], [PageEvent::Ask(_, Ask::Inward { .. }, true)]));

        let sized = Wish { has_size: true, ..click() };
        assert!(guard.new_window(to, &sized) && guard.new_window("about:blank", &click()));
        let (tx, _of_popup) = async_channel::unbounded();
        let (popup, open) = guard.popup(tx);
        assert!(!guard.new_window(to, &sized) && !popup.new_window(to, &sized));
        assert!(matches!(&all(&events)[..], [PageEvent::PopupBlocked(_)]));
        drop(open);
        assert!(guard.new_window(to, &sized));
    }

    /// A pop-up starts as its opener's: what it may do first is judged from there, and its
    /// questions are told apart from the opener's.
    #[test]
    fn a_popup_is_judged_from_its_opener() {
        let (guard, events) = guard();
        guard.ask("https://example.com/", Zone::Web);
        shows(&guard, "https://example.com/");
        all(&events);
        let (tx, of_popup) = async_channel::unbounded();
        let (popup, _open) = guard.popup(tx);
        assert!(popup.top("about:blank", Redirect::No, false));
        popup.started();
        popup.committed(true);
        assert_eq!(popup.page(), "https://example.com/");
        all(&of_popup);
        assert!(!popup.has_shown());
        // Never as if the user had typed it.
        assert!(!popup.top("http://localhost:3000/", Redirect::No, false));
        assert!(!popup.frame("http://localhost:3000/"));
        guard.top("http://localhost:3000/", Redirect::No, false);
        let id = |events: &Receiver<PageEvent>| match &all(events)[..] {
            [PageEvent::Ask(id, ..)] => *id,
            _ => panic!("one question"),
        };
        assert_ne!(id(&of_popup), id(&events));
        // Once it has a page of its own, the empty one is gone for good.
        shows(&popup, "https://login.example.org/");
        assert_eq!(popup.page(), "https://login.example.org/");
        assert!(!popup.top("about:blank", Redirect::No, false));
        assert!(popup.has_shown());
        // Back to where the pane has been: a sign-in's way home.
        guard.ask("http://localhost:5173/", Zone::Web);
        assert!(popup.top("http://localhost:5173/callback", Redirect::Yes, false));
    }

    /// A file comes from where the page may ask, or where the user goes; the fourth at once is
    /// refused, and with the pane every one ends.
    #[test]
    fn a_download_is_judged_as_a_request_and_ends_with_its_pane() {
        let (loads, heard) = Loads::new();
        let guard = Guard::new(Known::default(), &loads, async_channel::unbounded().0);
        guard.ask("http://localhost:5173/a.zip", Zone::Web);
        assert!(guard.top("http://localhost:5173/a.zip", Redirect::No, false));
        assert!(guard.download("http://localhost:5173/a.zip"), "typed");
        guard.ask("https://example.com/", Zone::Web);
        shows(&guard, "https://example.com/");
        assert!(guard.download("https://cdn.example.org/a.zip"));
        assert!(guard.download("blob:https://example.com/1-2"));
        assert!(!guard.download("http://localhost:5173/a.zip"), "a public page's");

        let ended: Rc<RefCell<Vec<u32>>> = Rc::default();
        struct Fake(u32, State, Rc<RefCell<Vec<u32>>>);
        impl Run for Fake {
            fn from(&self) -> &str {
                ["https://example.com/0", "", "https://example.com/2"][self.0 as usize]
            }
            fn state(&self) -> State {
                self.1
            }
            fn keep(&self) -> bool {
                true
            }
            fn end(&self) {
                self.2.borrow_mut().push(self.0);
            }
        }
        let running = State::Running { got: 1, of: None };
        let states = [running, State::Done, State::Failed("Lost")];
        for (n, state) in states.into_iter().enumerate() {
            assert!(guard.load_begins(PathBuf::from("a"), Fake(n as u32, state, ended.clone())));
        }
        assert!(!guard.download("https://example.com/2"), "it has failed, and is no news");
        assert!(!guard.download("https://example.com/a.zip"));
        let one_more = Fake(0, running, Rc::default());
        assert!(!guard.load_begins(PathBuf::from("a"), one_more), "its file was named late");
        let news: Vec<_> = std::iter::from_fn(|| heard.try_recv().ok()).collect();
        assert!(matches!(
            &news[..],
            [
                LoadNews::Began { only: false, .. },
                LoadNews::Began { .. },
                LoadNews::Began { .. },
                LoadNews::TooMany,
                LoadNews::TooMany,
            ]
        ));
        // Each end is told once, and the part of the one that failed goes.
        assert_eq!(loads.look().len(), 3);
        assert_eq!(loads.look().iter().map(|(_, state)| *state).collect::<Vec<_>>(), [running]);
        assert_eq!(*ended.borrow(), [2]);
        assert!(guard.download("https://example.com/a.zip"));
        // Another pane takes the last one over, and it goes on.
        let (other, _heard) = Loads::new();
        loads.hand_to(&other);
        guard.loads_go_to(&other);
        drop(loads);
        assert_eq!(*ended.borrow(), [2]);
        drop(other);
        assert_eq!(*ended.borrow(), [2, 0]);
        assert!(!guard.download("https://example.com/a.zip"), "no pane");
    }

    /// A page starts one file by itself, and one for each click; the next page starts anew. What
    /// the user typed is theirs.
    #[test]
    fn a_page_starts_one_file_by_itself() {
        let (guard, _events) = guard();
        guard.ask("https://example.com/a.zip", Zone::Web);
        assert!(guard.top("https://example.com/a.zip", Redirect::No, false));
        guard.started();
        assert!(guard.one_more_file(true, false) && guard.one_more_file(true, false), "typed");
        shows(&guard, "https://example.com/");
        assert!(guard.one_more_file(false, false));
        assert!(!guard.one_more_file(false, false) && !guard.one_more_file(true, false));
        assert!(guard.one_more_file(false, true));
        guard.committed(true);
        assert!(guard.one_more_file(true, false));
    }

    /// A link the user wants in a tab or in their browser goes there where the page may lead, and
    /// is asked about elsewhere. A file's page hands none on.
    #[test]
    fn a_link_goes_into_a_tab_or_outside() {
        let (guard, events) = guard();
        guard.ask("https://example.com/", Zone::Web);
        shows(&guard, "https://example.com/");
        all(&events);
        // A sign-in too: the user said a tab.
        let to = "https://example.org/oauth/a";
        guard.tab(to, true);
        guard.outside(to);
        assert!(matches!(
            &all(&events)[..],
            [PageEvent::NewTab { url, background: true }, PageEvent::Outside(out)]
                if url == to && out == to
        ));
        guard.tab(to, false);
        assert!(matches!(&all(&events)[..], [PageEvent::InTab(url)] if url == to));
        guard.outside("http://localhost:3000/");
        assert!(all(&events).is_empty());
        guard.tab("http://localhost:3000/", false);
        assert!(matches!(&all(&events)[..], [PageEvent::Ask(_, Ask::Inward { .. }, true)]));
        assert!(!guard.is_file());
        guard.ask("http://127.0.0.1:4123/", Zone::File { port: 4123, token: 7 });
        assert!(guard.is_file());
    }

    /// What a page of this computer has of other sites in it is known until the next page, and a
    /// load asks for its own page until that is there.
    #[test]
    fn a_page_is_known_for_the_sites_it_frames() {
        let (guard, _events) = guard();
        guard.ask("http://localhost:5173/", Zone::Web);
        assert!(guard.top("http://localhost:5173/", Redirect::No, false));
        guard.started();
        assert!(guard.is_coming());
        guard.committed(true);
        assert!(!guard.is_coming());
        for own in ["about:srcdoc", "http://127.0.0.1:3000/"] {
            assert!(guard.frame(own) && !guard.frames_others(), "{own}");
        }
        for (other, says) in [("https://mail.example/", true), ("http://192.168.1.1/", false)] {
            assert!(if says { guard.frame(other) } else { guard.any_frame(other, Redirect::No) });
            assert!(guard.frames_others(), "{other}");
            guard.committed(true);
            assert!(!guard.frames_others(), "another page");
        }
        guard.goes_back();
        guard.committed(true);
        assert!(guard.frames_others(), "it may have come with its frames");
    }

    /// WHEN nobody clicked for a page THEN it and its frames stay below its folder's address, and
    /// what it wants of the user is a no at once.
    #[test]
    fn a_page_nobody_clicked_for_stays_in_its_folder() {
        let (tx, events) = async_channel::unbounded();
        let (loads, _heard) = Loads::new();
        let guard = Guard::new(Known::default(), &loads, tx);
        guard.shut();
        let zone = Zone::File { port: 4000, token: 7 };
        let at = |path: &str| format!("{}{path}", zone.file_base().unwrap());
        guard.ask(&at("a.html"), zone);
        shows(&guard, &at("a.html"));
        assert!(guard.frame(&at("b.html")) && guard.frame("about:srcdoc"));
        assert!(guard.any_frame(&at("b.html"), Redirect::No) && guard.document(&at("b.html")));
        assert!(guard.request(Some(&at("a.html")), &at("a.css")));
        assert!(guard.worker(Some(&at("a.html")), &at("a.css")));
        for to in [
            "https://example.com/",
            "http://localhost:5173/",
            "http://127.0.0.1:4000/",
            "http://127.0.0.1:4001/x",
            "mailto:a@example.com",
        ] {
            assert!(
                !guard.top(to, Redirect::No, true) && !guard.top(to, Redirect::Yes, true),
                "{to}"
            );
            assert!(!guard.frame(to) && !guard.any_frame(to, Redirect::No), "{to}");
            assert!(!guard.request(None, to) && !guard.document(to), "{to}");
            assert!(!guard.worker(Some(&at("a.html")), to), "{to}");
            assert!(!guard.new_window(to, &click()) && !guard.download(to), "{to}");
        }
        assert!(!guard.download(&at("a.zip")) && !guard.new_window(&at("b.html"), &click()));
        let refused = Rc::new(Cell::new(false));
        let told = refused.clone();
        let ask = Ask::External { from: String::new(), url: "mailto:a@example.com".into() };
        guard.ask_user(ask, true, move |answer| told.set(answer == Answer::No));
        assert!(refused.get(), "it waits for nobody");
        assert!(!all(&events).iter().any(|event| matches!(event, PageEvent::Ask(..))));
    }

    /// A page that is only there for its downloads does nothing more.
    #[test]
    fn a_retired_page_goes_nowhere_but_empty() {
        let (tx, events) = async_channel::unbounded();
        let (loads, _heard) = Loads::new();
        let guard = Guard::new(Known::default(), &loads, tx);
        guard.ask("https://example.com/", Zone::Web);
        shows(&guard, "https://example.com/");
        let refused = Rc::new(Cell::new(0));
        let asks = || {
            let refused = refused.clone();
            let ask = Ask::External { from: String::new(), url: "mailto:a@example.com".into() };
            guard.ask_user(ask, true, move |answer| {
                refused.set(refused.get() + u8::from(answer == Answer::No));
            });
        };
        asks();
        all(&events);
        guard.retire();
        assert_eq!(refused.get(), 1);
        asks();
        assert_eq!(refused.get(), 2);
        assert!(!guard.top("https://example.com/next", Redirect::No, true));
        assert!(!guard.new_window("https://example.com/next", &click()));
        assert!(!guard.download("https://example.com/a.zip"));
        assert!(all(&events).is_empty());
        assert!(guard.top("about:blank", Redirect::No, false));
    }

    /// The engine calls a load that became a file a lost connection: the pane hears of a file.
    #[test]
    fn a_file_is_no_lost_connection() {
        let (guard, events) = guard();
        guard.ask("https://example.com/", Zone::Web);
        shows(&guard, "https://example.com/");
        all(&events);
        let next = || {
            let next = gpui::block_on(next_of(&events, std::future::ready(())));
            next.unwrap_or_default()
        };
        let lost = || guard.send(PageEvent::Loaded(Err(LoadError::Reset)));
        assert!(guard.top("https://example.com/a.zip", Redirect::No, true));
        lost();
        guard.send(PageEvent::Changed);
        guard.was_file();
        assert!(matches!(&next()[..], [PageEvent::Changed, PageEvent::WasFile]));
        assert_eq!(guard.under_way(), "https://example.com/");
        lost();
        guard.send(PageEvent::Changed);
        assert!(matches!(&next()[..], [PageEvent::Loaded(Err(_)), PageEvent::Changed]));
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
        // One it wants for a window of its own is a tab, sized or not.
        for has_size in [false, true] {
            let wish = Wish { has_size, ..click() };
            assert!(!guard.new_window("https://example.com/", &wish));
            assert!(matches!(events.try_recv(), Ok(PageEvent::NewTab { .. })));
        }
        assert!(!guard.new_window("https://example.com/", &Wish::default()));
        assert!(matches!(events.try_recv(), Ok(PageEvent::PopupBlocked(_))));

        let (guard, _events) = self::guard();
        guard.ask("https://example.com/", Zone::Web);
        shows(&guard, "https://example.com/");
        assert!(!guard.frame("http://localhost:3000/") && guard.frame("https://example.org/"));
        assert!(!guard.request(None, "http://nas/x"));
        assert!(guard.request(None, "https://example.org/x.png"));
        assert!(!guard.any_frame("http://192.168.0.1/", Redirect::No));
        assert!(guard.any_frame("about:blank", Redirect::No));
    }
}
