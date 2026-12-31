//! A browser pane's page on Windows: a WebView2 (the system's Edge runtime) in a child window of
//! the app's window, locked down:
//! - its profile is the pane's [`Store`]: the shared one keeps its logins, so it may offer to save
//!   and fill them (#513); a file's page has an InPrivate one of its slot, cleared before each new
//!   page loads, so nothing of a page survives it or mixes with another pane's;
//! - no bridge into the page (no host objects, no web messages), no menu and no shortcuts of the
//!   engine's: the app shows its own ([`menu`], [`keys`]); its dev tools are the user's, in a
//!   window of their own;
//! - a permission, a log-in and a script's dialog are the user's to answer, each a no from the
//!   start ([`ask`]); every other permission but autoplay refused, no external program for a link
//!   without the user's word, no screen capture (a runtime without these hooks makes no page);
//! - a new window only after a click: a tab of the app's, or a second page set up as this one
//!   ([`popup`]); a download goes into the user's folder under a plain name ([`downloads`]);
//! - the top frame, every frame inside it and every request go where [`Guard`] lets them, through
//!   every redirect: nothing nearer to this computer than the page itself. A navigation whose
//!   address cannot be read is refused;
//! - what comes by no hook (a WebSocket, WebRTC, what a page has loaded ahead) meets the engine's
//!   own rule for this computer and its network, switched on here ([`OWN_NETWORK_RULE`]), and a
//!   profile that loads nothing ahead ([`load_nothing_ahead`]);
//! - no file dropped onto the page, no way past a certificate error of a public server.
//!
//! What it does NOT protect against: a bug in the browser engine exploitable from web content (the
//! runtime's sandbox has to hold then, as in any browser), and what [`trunkr_core::browser_pane`]
//! names as known limits.
//!
//! The app's own drawing lies over this window (gpui's composition is topmost), so the page shows
//! only where the window paints nothing ([`super::BrowserPane`] leaves that hole), and goes on
//! showing under a menu or a dialog ([`host`]). Every call and callback runs on the UI thread,
//! WebView2's apartment; a callback only sends a [`PageEvent`].

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use async_channel::Sender;
use serde_json::{Map, Value};
use trunkr_core::browser_pane::{CertificateWhy, LoadError, Store, Zone};
use trunkr_core::page_asks::{Answer, AskId};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, ClearBrowsingDataCompletedHandler,
    ContentLoadingEventHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    DocumentTitleChangedEventHandler, FocusChangedEventHandler, HistoryChangedEventHandler,
    LaunchingExternalUriSchemeEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, ProcessFailedEventHandler, ScreenCaptureStartingEventHandler,
    SourceChangedEventHandler, WebResourceRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{E_POINTER, HWND, RECT};
use windows::Win32::System::Com::IStream;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SetFocus, VIRTUAL_KEY, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w};

use super::cdp;
use super::data::delete_store;
use super::guard::{Chords, Done, Guard, Known, Loads, PageEvent, PageState, Redirect};
use super::trust;

mod ask;
mod downloads;
mod find;
mod host;
mod keys;
mod menu;
mod popup;

use find::Finder;
use host::Host;
use popup::Opening;

/// Takes WebRTC from every document of a page nobody clicked for ([`Guard::shut`]), before anything
/// of the page's own runs: no rule and no hook sees what that sends.
const NO_PEERS: &str = "delete window.RTCPeerConnection; delete window.webkitRTCPeerConnection;";

struct Live {
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
    /// `None` with an older runtime.
    finder: Option<Finder>,
}

/// One pane's page. Dropping it closes the page.
pub struct Page {
    parent: HWND,
    host: Host,
    live: Rc<RefCell<Option<Live>>>,
    focused: Rc<Cell<bool>>,
    searched: Searched,
    guard: Rc<Guard>,
    load: Rc<Load>,
    store: Store,
    /// Counts what it was sent to.
    asks: Rc<Cell<u64>>,
    /// Its pages have no WebRTC ([`Page::navigate_own`]).
    no_peers: Cell<bool>,
    /// Where it was put last, in the window's pixels, and its zoom; `None` while hidden.
    placed: Cell<Option<(RECT, f64)>>,
    /// Something of the app lies over all of it, or over these parts.
    under: Cell<bool>,
    over: RefCell<Vec<RECT>>,
    /// A pop-up says with this that it is there ([`Guard::popup`]).
    open: Cell<Option<Rc<()>>>,
    /// How many scripts of [`Page::run`] have not answered yet.
    waits: Rc<Cell<usize>>,
    console: Rc<cdp::Console>,
}

/// What the pages of a pane are made with, a pop-up like its opener.
#[derive(Clone)]
struct Kit {
    store: Store,
    chords: Chords,
    /// The app's window.
    app: HWND,
}

/// The size a page has until it is placed: one that loads unseen lays itself out in it.
const UNSEEN: RECT = RECT { left: 0, top: 0, right: 1280, bottom: 800 };

/// When the page was last asked for a text while the app's window had the keys. The engine gives
/// them to the page each time a search ends, and a longer text ends the one before it: what the
/// user types into the strip goes on there.
type Searched = Rc<Cell<Option<Instant>>>;
const SEARCH_ENDS: Duration = Duration::from_secs(1);

/// The engine has dev tools.
pub const DEV_TOOLS: bool = true;
/// A failed load leaves a document of its own, so Back leads to the page before it.
pub const ERROR_IS_A_PAGE: bool = true;
/// The app's drawing lies over the page, which goes on showing beneath it.
pub const LIES_UNDER: bool = true;
/// The user may go past a certificate's error where [`trunkr_core::browser_pane::may_trust`].
pub const MAY_TRUST: bool = true;
/// What [`Page::console`] hears.
pub const CONSOLE: &str = "errors and warnings";

/// An element of a page can be picked.
pub fn picks() -> bool {
    true
}

/// Whether every [`Store`] is one of its own: a profile each.
pub fn keeps_apart() -> bool {
    true
}

/// What a store holds but the saved passwords: "all" would take those too.
const DATA: COREWEBVIEW2_BROWSING_DATA_KINDS = COREWEBVIEW2_BROWSING_DATA_KINDS(
    COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE.0
        | COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE.0
        | COREWEBVIEW2_BROWSING_DATA_KINDS_GENERAL_AUTOFILL.0
        | COREWEBVIEW2_BROWSING_DATA_KINDS_BROWSING_HISTORY.0
        | COREWEBVIEW2_BROWSING_DATA_KINDS_DOWNLOAD_HISTORY.0
        | COREWEBVIEW2_BROWSING_DATA_KINDS_SETTINGS.0,
);

/// Empties the store of a page that is closed for it. The engine reaches a profile only through
/// a page, so this one stays, empty and out of sight, until it is done.
pub struct Emptier(Rc<Page>);

impl Emptier {
    pub fn of(page: Rc<Page>) -> Emptier {
        page.retire();
        Emptier(page)
    }

    /// Takes everything out of the store. `told` hears whether it is empty; nothing, where the
    /// engine did not begin.
    pub fn empty(&self, told: Sender<bool>) {
        self.0.with(|l| unsafe {
            let done = ClearBrowsingDataCompletedHandler::create(Box::new(move |result| {
                if let Err(e) = &result {
                    log::error!("browser pane: its data is not cleared: {e}");
                }
                let _ = told.try_send(result.is_ok());
                Ok(())
            }));
            let profile: ICoreWebView2Profile2 =
                l.webview.cast::<ICoreWebView2_13>()?.Profile()?.cast()?;
            profile.ClearBrowsingData(DATA, &done)
        });
    }
}

/// The profile claude.ai had for itself in older versions.
const CLAUDE_PROFILE: &str = "browser-claude";

/// Where the runtime, with its files in `folder`, keeps the profile `name`.
fn profile_folder(folder: &Path, name: &str) -> PathBuf {
    folder.join("EBWebView").join(format!("WV2Profile_{name}"))
}

/// Deletes the profile claude.ai had for itself in older versions: its pages are in the shared one
/// now.
pub fn forget_claude(folder: &Path) -> std::thread::JoinHandle<()> {
    let old = profile_folder(folder, CLAUDE_PROFILE);
    std::thread::spawn(move || delete_store(&old))
}

/// Switches on the engine's own guard of this computer and its network, which WebView2 leaves off.
/// It judges addresses, not names, and holds what comes by no hook of the app: a WebSocket, WebRTC,
/// a public name that leads here, a request sent as the page goes. What it would ask the user is
/// a permission request, refused as every other. A runtime that does not know a name of these
/// goes without.
const OWN_NETWORK_RULE: &str = "--enable-features=msWebViewAllowLocalNetworkAccessChecks,\
    LocalNetworkAccessChecks,LocalNetworkAccessChecksWebSockets,LocalNetworkAccessChecksWebRTC,\
    LocalNetworkAccessChecksWebTransport,LocalNetworkAccessForWorkers,\
    LocalNetworkAccessForSubframeNavigations";

/// Beyond that for a page nobody clicked for ([`Store::Shut`]): no name and no address leads
/// anywhere but to this computer, where its own server is, no proxy takes what it asks, and WebRTC,
/// which such a page has not ([`without_peers`]), would send nothing by itself. So what no rule of a
/// page's holds, a connection made ahead, does not leave this computer.
const NO_NETWORK: &str = "--host-resolver-rules=\"MAP * ~NOTFOUND, EXCLUDE 127.0.0.1\" \
    --no-proxy-server --webrtc-ip-handling-policy=disable_non_proxied_udp \
    --force-webrtc-ip-handling-policy=disable_non_proxied_udp";

/// Makes the profile of `store` load nothing ahead: what a page has the engine fetch or connect to
/// before the user goes there comes by no hook, and neither rule holds it. The runtime offers no
/// call for it, only this setting of its own, which it reads as it opens the profile.
fn load_nothing_ahead(folder: &Path, store: &Store) -> std::io::Result<()> {
    /// Chromium's `NetworkPredictionOptions::kDisabled`.
    const NEVER: i64 = 2;
    let profile = profile_folder(folder, &store.windows_profile());
    let file = profile.join("Preferences");
    let mut kept: Map<String, Value> = match std::fs::read(&file) {
        Ok(text) => serde_json::from_slice(&text)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Map::new(),
        Err(e) => return Err(e),
    };
    let net = kept.entry("net").or_insert_with(|| Map::new().into());
    let Some(net) = net.as_object_mut() else { return Ok(()) };
    if net.insert("network_prediction_options".into(), NEVER.into()) == Some(NEVER.into()) {
        return Ok(());
    }
    std::fs::create_dir_all(&profile)?;
    trunkr_config::atomic::write_atomic(&file, &serde_json::to_vec(&kept)?)
}

impl Page {
    /// Starts making a page in `parent`, in the profile of `store`, the runtime's files in
    /// `folder`; [`PageEvent::Ready`] says when it is there.
    pub fn open(
        parent: HWND,
        folder: &Path,
        store: Store,
        known: Known,
        loads: &Rc<Loads>,
        chords: Chords,
        events: Sender<PageEvent>,
    ) -> Result<Page, String> {
        let judge = Guard::new(known, loads, events);
        if store == Store::Shut {
            judge.shut();
        }
        let kit = Kit { store: store.clone(), chords, app: parent };
        let (page, making) = Page::begin(&kit, judge.clone(), None).map_err(|e| e.message())?;
        let mut making = Some(making);
        let handler =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
                let made = result.and_then(|()| {
                    let env = env.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
                    let making =
                        making.take().ok_or_else(|| windows::core::Error::from(E_POINTER))?;
                    making.controller(env)
                });
                if let Err(e) = made {
                    judge.send(PageEvent::Failed(e.message()));
                }
                Ok(())
            }));
        if (store.is_kept() || store == Store::Shut)
            && let Err(e) = load_nothing_ahead(folder, &store)
        {
            log::warn!("browser pane: its profile may load ahead: {e}");
        }
        let options = CoreWebView2EnvironmentOptions::default();
        let rules = match store {
            Store::Shut => format!("{OWN_NETWORK_RULE} {NO_NETWORK}"),
            _ => OWN_NETWORK_RULE.to_owned(),
        };
        unsafe { options.set_additional_browser_arguments(rules) };
        let options: ICoreWebView2EnvironmentOptions = options.into();
        let folder = HSTRING::from(folder.as_os_str());
        let made = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &folder, &options, &handler)
        };
        made.map_err(|e| e.message())?;
        Ok(page)
    }

    /// A page with its window and nothing in it, and what makes the rest. `open`: it is a pop-up.
    fn begin(
        kit: &Kit,
        guard: Rc<Guard>,
        open: Option<Rc<()>>,
    ) -> windows::core::Result<(Page, Making)> {
        let host = Host::new(kit.app)?;
        let making = Making {
            kit: kit.clone(),
            inside: host.0,
            guard: guard.clone(),
            load: Rc::default(),
            live: Weak::new(),
            focused: Rc::default(),
            searched: Searched::default(),
            opening: None,
        };
        let page = Page {
            parent: kit.app,
            host,
            live: Rc::default(),
            focused: making.focused.clone(),
            searched: making.searched.clone(),
            guard,
            load: making.load.clone(),
            store: kit.store.clone(),
            placed: Cell::new(None),
            under: Cell::new(false),
            over: RefCell::default(),
            asks: Rc::default(),
            no_peers: Cell::default(),
            open: Cell::new(open),
            waits: Rc::default(),
            console: Rc::default(),
        };
        let making = Making { live: Rc::downgrade(&page.live), ..making };
        Ok((page, making))
    }

    /// Nobody sees it any more, and only its downloads still need it: it is emptied.
    pub fn retire(&self) {
        self.guard.retire();
        self.open.take();
        self.place(None, false, &[]);
        self.mute(true);
        self.with(|l| unsafe { l.webview.Navigate(w!("about:blank")) });
    }

    /// Its downloads are another pane's from here on.
    pub fn loads_go_to(&self, loads: &Rc<Loads>) {
        self.guard.loads_go_to(loads);
    }

    /// Whether it has something of a site in it that is not on this computer.
    pub fn frames_others(&self) -> bool {
        self.guard.frames_others()
    }

    /// The store it was made in: a page of another one needs another `Page`.
    pub fn store(&self) -> &Store {
        &self.store
    }

    fn with(&self, f: impl FnOnce(&Live) -> windows::core::Result<()>) {
        if let Some(live) = self.live.borrow().as_ref()
            && let Err(e) = f(live)
        {
            log::error!("browser pane: {e}");
        }
    }

    /// Loads `url`, which the user typed or picked and the caller has judged
    /// ([`trunkr_core::browser_pane`]); the guard judges every navigation again.
    pub fn navigate(&self, url: &str, zone: Zone) {
        self.asks.set(self.asks.get() + 1);
        self.guard.ask(url, zone);
        let url = HSTRING::from(url);
        self.with(|l| unsafe { l.webview.Navigate(&url) });
    }

    /// The same for a page an agent wrote. It gets no WebRTC, which none of its rules holds, and no page
    /// in here does from then on: its next version comes without a click.
    pub fn navigate_own(&self, url: &str, zone: Zone) {
        if self.no_peers.replace(true) {
            return self.navigate(url, zone);
        }
        self.guard.ask(url, zone);
        self.asks.set(self.asks.get() + 1);
        let (asks, mine) = (self.asks.clone(), self.asks.get());
        let (guard, url) = (self.guard.clone(), HSTRING::from(url));
        self.with(|l| {
            let view = l.webview.clone();
            let set = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
                move |result, _| {
                    // It may have been sent somewhere else meanwhile.
                    let goes = result.and_then(|()| match asks.get() == mine {
                        true => unsafe { view.Navigate(&url) },
                        false => Ok(()),
                    });
                    if let Err(e) = goes {
                        guard.send(PageEvent::Failed(e.message()));
                    }
                    Ok(())
                },
            ));
            unsafe { l.webview.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(NO_PEERS), &set) }
        });
    }

    pub fn back(&self) {
        self.with(|l| unsafe { l.webview.GoBack() });
    }

    pub fn forward(&self) {
        self.with(|l| unsafe { l.webview.GoForward() });
    }

    pub fn reload(&self) {
        self.with(|l| unsafe { l.webview.Reload() });
    }

    pub fn stop(&self) {
        self.load.stopped.set(true);
        self.with(|l| unsafe { l.webview.Stop() });
    }

    /// Reload past the cache.
    pub fn hard_reload(&self) {
        let (method, cache) =
            (HSTRING::from("Page.reload"), HSTRING::from(r#"{"ignoreCache":true}"#));
        let done = None::<&ICoreWebView2CallDevToolsProtocolMethodCompletedHandler>;
        self.with(|l| unsafe { l.webview.CallDevToolsProtocolMethod(&method, &cache, done) });
    }

    /// The user's answer to a question of the page.
    pub fn answer(&self, id: AskId, answer: Answer) {
        self.guard.answer(id, answer);
    }

    /// Whether the page may lead to `url` without a question.
    pub fn leads_to(&self, url: &str) -> bool {
        self.guard.leads_to(url)
    }

    /// The user goes past the certificate the last load failed on: loaded again, the page shows.
    pub fn trust_host(&self) {
        ask::pass(&self.store, &self.load);
    }

    /// The next match of `text` in the page (the one before, not `forward`), the first of a new
    /// text. [`PageEvent::Found`] says how many there are, but for an older runtime.
    pub fn find(&self, text: &str, forward: bool) {
        if text.is_empty() {
            return self.end_find();
        }
        self.searched.set((!self.focused.get()).then(Instant::now));
        self.with(|l| match &l.finder {
            Some(finder) => finder.find(text, forward),
            None => {
                self.script(&super::find_script(text, forward));
                Ok(())
            }
        });
    }

    /// Nothing is looked for any more.
    pub fn end_find(&self) {
        self.searched.set(None);
        self.with(|l| match &l.finder {
            Some(finder) => finder.end(),
            None => {
                self.script("getSelection().removeAllRanges()");
                Ok(())
            }
        });
    }

    /// Runs `js` in the page, whose answer nobody reads: the page gets no way back to the app.
    pub fn script(&self, js: &str) {
        let js = HSTRING::from(js);
        let done = None::<&ICoreWebView2ExecuteScriptCompletedHandler>;
        self.with(|l| unsafe { l.webview.ExecuteScript(&js, done) });
    }

    /// The engine's page, while there is one, for what the dev tools' protocol does ([`cdp`]).
    pub fn with_view(&self, f: impl FnOnce(&ICoreWebView2)) {
        let view = self.live.borrow().as_ref().map(|live| live.webview.clone());
        if let Some(view) = view {
            f(&view);
        }
    }

    /// The value of `js`, a text or the promise of one, in the app's own world of the page.
    /// `None` where it has none, and once the page went.
    pub fn run(&self, js: &str, done: Done<Option<String>>) {
        let (waits, console) = (self.waits.clone(), self.console.clone());
        self.with_view(|view| {
            waits.set(waits.get() + 1);
            let page = view.clone();
            let done = move |answer| {
                waits.set(waits.get() - 1);
                if waits.get() == 0 {
                    console.off(&page);
                }
                done(answer);
            };
            cdp::run(view, js.to_owned(), Box::new(done));
        });
    }

    /// A picture of what the page shows, as PNG: `at` of it (left, top, width, height in the
    /// viewport, CSS pixels) with a little around it, or all; no side longer than `most` of its own
    /// pixels.
    pub fn picture(&self, at: Option<[f64; 4]>, most: f64, done: Done<Option<Vec<u8>>>) {
        self.with_view(|view| cdp::picture(view, at, most, done));
    }

    /// All the page shows as PNG, `fine` as it is on the screen.
    pub fn whole(&self, fine: f64, done: Done<Option<Vec<u8>>>) {
        self.with_view(|view| cdp::whole(view, fine, done));
    }

    /// The page as it prints, on A4.
    pub fn pdf(&self, done: Done<Option<Vec<u8>>>) {
        self.with_view(|view| cdp::pdf(view, done));
    }

    /// The errors and warnings in the page's console since it loaded, the oldest first.
    pub fn console(&self, done: Done<Vec<String>>) {
        let waits = self.waits.clone();
        self.with_view(|view| self.console.read(view, move || waits.get() > 0, done));
    }

    /// The engine's dev tools, in a window of their own.
    pub fn dev_tools(&self) {
        self.with(|l| unsafe { l.webview.OpenDevToolsWindow() });
    }

    /// Its address, title and history, once it exists.
    pub fn state(&self) -> Option<PageState> {
        let live = self.live.borrow();
        let webview = &live.as_ref()?.webview;
        let text = |read: &dyn Fn(*mut PWSTR) -> windows::core::Result<()>| {
            text_of(read).unwrap_or_default()
        };
        let mut back = BOOL::default();
        let mut forward = BOOL::default();
        unsafe {
            let _ = webview.CanGoBack(&mut back);
            let _ = webview.CanGoForward(&mut forward);
            Some(PageState {
                url: text(&|v| webview.Source(v)),
                committed: self.guard.page(),
                title: text(&|v| webview.DocumentTitle(v)),
                can_back: back.as_bool(),
                can_forward: forward.as_bool(),
            })
        }
    }

    /// Puts the page at `rect` (the window's pixels) at `zoom`, or hides it; `under`: something of
    /// the app lies over it and gets its mouse. A page that had the keyboard gives it back to the
    /// window then, and as it hides, so a dialog over it gets Enter and Esc.
    pub fn place(&self, at: Option<(RECT, f64)>, under: bool, over: &[RECT]) {
        if self.live.borrow().is_none() {
            return;
        }
        if self.under.replace(under) != under {
            self.host.takes_mouse(!under);
        }
        if at.is_none() || under {
            self.release_keys();
        }
        let moved = self.placed.get() != at;
        if let Some((rect, _)) = at
            && (moved || *self.over.borrow() != over)
        {
            self.host.leave(rect, over);
            over.clone_into(&mut self.over.borrow_mut());
        }
        if !moved {
            return;
        }
        self.placed.set(at);
        self.with(|l| unsafe {
            match at {
                Some((rect, zoom)) => {
                    self.host.put(rect)?;
                    let (right, bottom) = (rect.right - rect.left, rect.bottom - rect.top);
                    l.controller.SetBounds(RECT { left: 0, top: 0, right, bottom })?;
                    l.controller.SetZoomFactor(zoom)?;
                    l.controller.SetIsVisible(true)
                }
                None => {
                    l.controller.SetIsVisible(false)?;
                    self.host.hide()
                }
            }
        });
    }

    /// Sets the zoom anew where the engine lost it: only another one brings it back.
    pub fn zoom_again(&self) {
        let Some((_, zoom)) = self.placed.get() else { return };
        self.with(|l| unsafe {
            l.controller.SetZoomFactor(1.0)?;
            l.controller.SetZoomFactor(zoom)
        });
    }

    /// Silences the page, or gives it its sound back.
    pub fn mute(&self, muted: bool) {
        self.with(|l| unsafe { l.webview.cast::<ICoreWebView2_8>()?.SetIsMuted(muted) });
    }

    /// Whether it plays a sound, muted or not.
    pub fn plays(&self) -> bool {
        let live = self.live.borrow();
        let view = live.as_ref().and_then(|l| l.webview.cast::<ICoreWebView2_8>().ok());
        view.is_some_and(|view| says(|yes| unsafe { view.IsDocumentPlayingAudio(yes) }))
    }

    /// The window moved: the page's own popups (a `<select>`) follow it.
    pub fn moved(&self) {
        self.with(|l| unsafe { l.controller.NotifyParentWindowPositionChanged() });
    }

    /// Whether the page has the keyboard.
    pub fn focused(&self) -> bool {
        self.focused.get()
    }

    /// The keyboard to the page.
    pub fn take_keys(&self) {
        self.with(|l| unsafe {
            l.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)
        });
    }

    /// The keyboard back to the app's window, if the page has it: a click on the app never
    /// reaches the page's window, so the app takes it back itself.
    pub fn release_keys(&self) {
        if self.focused.get() {
            let _ = unsafe { SetFocus(Some(self.parent)) };
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.guard.no_more();
        self.release_keys();
        if let Some(live) = self.live.borrow_mut().take() {
            let _ = unsafe { live.controller.Close() };
        }
    }
}

/// What the page being made is, until the runtime has made it.
struct Making {
    kit: Kit,
    /// The page's own window.
    inside: HWND,
    guard: Rc<Guard>,
    load: Rc<Load>,
    live: Weak<RefCell<Option<Live>>>,
    focused: Rc<Cell<bool>>,
    searched: Searched,
    /// It is a pop-up, and its opener waits.
    opening: Option<Opening>,
}

impl Making {
    /// The environment is there: makes the page in its window, in its store's profile.
    fn controller(mut self, env: ICoreWebView2Environment) -> windows::core::Result<()> {
        let maker: ICoreWebView2Environment10 = env.cast()?;
        let options = unsafe { maker.CreateCoreWebView2ControllerOptions()? };
        unsafe {
            options.SetProfileName(&HSTRING::from(self.kit.store.windows_profile()))?;
            options.SetIsInPrivateModeEnabled(!self.kit.store.is_kept())?;
        }
        let inside = self.inside;
        let done = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |result, controller| {
                let controller = result
                    .and_then(|()| controller.ok_or_else(|| windows::core::Error::from(E_POINTER)));
                let made = controller.and_then(|controller| self.made(controller, &env));
                match (self.opening.take(), made) {
                    (Some(opening), made) => opening.end(made),
                    (None, Err(e)) => self.guard.send(PageEvent::Failed(e.message())),
                    (None, Ok(())) => {}
                }
                Ok(())
            },
        ));
        unsafe { maker.CreateCoreWebView2ControllerWithOptions(inside, &options, &done) }
    }

    fn made(
        &self,
        controller: ICoreWebView2Controller,
        env: &ICoreWebView2Environment,
    ) -> windows::core::Result<()> {
        // The pane closed while its page was being made: close the page too.
        let Some(live) = self.live.upgrade() else {
            unsafe { controller.Close()? };
            return Ok(());
        };
        let set_up = self.lock_down(&controller, env).and_then(|webview| {
            if self.opening.is_some() {
                // The profile is its opener's, as it is.
                return Ok(webview);
            }
            // A kept profile keeps what it holds: that is its point.
            if self.kit.store.is_kept() {
                ask::forget_saved(&webview)?;
                self.guard.send(PageEvent::Ready);
            } else if self.kit.store == Store::Shut {
                without_peers(&webview, &self.guard)?;
            } else {
                clear_then_ready(&webview, &self.guard)?;
            }
            Ok(webview)
        });
        match set_up {
            Ok(webview) => {
                let finder = Finder::new(env, &webview, &self.guard);
                *live.borrow_mut() = Some(Live { controller, webview, finder });
                Ok(())
            }
            // A page that is not locked down is no page: closed at once.
            Err(e) => {
                let _ = unsafe { controller.Close() };
                Err(e)
            }
        }
    }
}

/// Takes WebRTC from the page ([`NO_PEERS`]), and only then goes on to make it ready.
fn without_peers(webview: &ICoreWebView2, guard: &Rc<Guard>) -> windows::core::Result<()> {
    let (view, guard) = (webview.clone(), guard.clone());
    let set =
        AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |result, _| {
            if let Err(e) = result.and_then(|()| clear_then_ready(&view, &guard)) {
                guard.send(PageEvent::Failed(e.message()));
            }
            Ok(())
        }));
    unsafe { webview.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(NO_PEERS), &set) }
}

/// The slot's profile may still hold a closed page's cookies and storage (its `Close()` does not
/// wait): cleared before this page loads anything. Only then is the page ready.
fn clear_then_ready(webview: &ICoreWebView2, guard: &Rc<Guard>) -> windows::core::Result<()> {
    let guard = guard.clone();
    let cleared = ClearBrowsingDataCompletedHandler::create(Box::new(move |result| {
        guard.send(match result {
            Ok(()) => PageEvent::Ready,
            Err(e) => PageEvent::Failed(e.message()),
        });
        Ok(())
    }));
    unsafe {
        let profile: ICoreWebView2Profile2 =
            webview.cast::<ICoreWebView2_13>()?.Profile()?.cast()?;
        profile.ClearBrowsingDataAll(&cleared)
    }
}

/// A text an object of the runtime hands out.
fn text_of(
    read: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>,
) -> windows::core::Result<String> {
    let mut value = PWSTR::null();
    read(&mut value).map(|()| take_pwstr(value))
}

/// A yes or no an object of the runtime hands out; no when it does not say.
fn says(read: impl FnOnce(*mut BOOL) -> windows::core::Result<()>) -> bool {
    let mut value = BOOL::default();
    read(&mut value).is_ok() && value.as_bool()
}

/// Why a certificate was not taken, if that is what `status` says.
fn certificate_why(status: COREWEBVIEW2_WEB_ERROR_STATUS) -> Option<CertificateWhy> {
    Some(match status {
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT => CertificateWhy::Name,
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED => CertificateWhy::Expired,
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED => CertificateWhy::Revoked,
        // The runtime names an authority it does not know so.
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID => CertificateWhy::Untrusted,
        COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS => CertificateWhy::Invalid,
        _ => return None,
    })
}

/// Why a load failed; `None` for one that was only stopped or replaced by another.
fn load_error(status: COREWEBVIEW2_WEB_ERROR_STATUS) -> Option<LoadError> {
    if let Some(why) = certificate_why(status) {
        return Some(LoadError::Certificate(why));
    }
    Some(match status {
        COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED => return None,
        COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT => LoadError::Refused,
        COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED => LoadError::NoHost,
        COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE
        | COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT => LoadError::Timeout,
        COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED => LoadError::Offline,
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET => LoadError::Reset,
        COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED => LoadError::Redirects,
        other => LoadError::Other(other.0),
    })
}

/// What is known of the load under way until it ends.
#[derive(Default)]
struct Load {
    /// The runtime's number for it: another load's end is not this one's.
    id: Cell<u64>,
    /// Its page is there.
    shows: Cell<bool>,
    /// It turned into a download, and the page before stays.
    download: Cell<bool>,
    /// It ended, and was told as a lost connection.
    lost: Cell<bool>,
    /// The user has stopped it, which the runtime calls a lost connection.
    stopped: Cell<bool>,
    /// Its address has a certificate that was not taken. The runtime then calls the load
    /// cancelled.
    certificate: Cell<Option<CertificateWhy>>,
    /// That certificate with its host, where the user may go past it.
    refused: RefCell<Option<trust::Shown>>,
    /// The user is asked for a log-in to its address. The runtime ends the load meanwhile and
    /// begins another with the answer.
    asks_login: Cell<bool>,
    /// The origin the user has given a user and a password for, until a page comes: asked again,
    /// they were wrong.
    signed_in: RefCell<String>,
}

impl Load {
    fn begins(&self, id: u64) {
        self.id.set(id);
        self.shows.set(false);
        self.download.set(false);
        self.lost.set(false);
        self.stopped.set(false);
        self.certificate.set(None);
        self.refused.take();
    }

    /// Whether `url` is asked for as its page, on its way to `goes_to`, and not by that page. No
    /// request has the `#` of an address.
    fn is_for(&self, url: &str, goes_to: &str) -> bool {
        let bare = |url: &str| url.split('#').next().map(str::to_owned);
        !self.shows.get() && bare(url) == bare(goes_to)
    }

    /// It is one of a file. Whether its end was told already, as something else: the runtime says
    /// that it lost the connection, and mostly only then what it was.
    fn was_file(&self) -> bool {
        self.download.set(true);
        self.lost.take()
    }

    /// What its end means, by the runtime's `ok` and `status` and the server's `answer` (its HTTP
    /// status, 0 without one): `None` where neither a page nor an error is there.
    fn end(
        &self,
        ok: bool,
        status: COREWEBVIEW2_WEB_ERROR_STATUS,
        answer: i32,
    ) -> Option<Result<(), LoadError>> {
        // A server's own page for "not found" is a page, though the runtime calls it a failure.
        if ok || (self.shows.get() && answer != 0) {
            return Some(Ok(()));
        }
        if let Some(why) = self.certificate.get() {
            return Some(Err(LoadError::Certificate(why)));
        }
        if self.download.get() || self.stopped.get() {
            return None;
        }
        match answer {
            0 => load_error(status).map(Err),
            // An answer with nothing to show: the page before stays.
            200..400 => None,
            _ => Some(Err(LoadError::Other(answer))),
        }
    }
}

/// The addresses whose requests come to the app, all that [`trunkr_core::browser_pane::reach`]
/// calls near: the pattern language has `*` and `?` only, so it is wider and the handler judges
/// the address itself. A host of one label has no pattern.
fn near_patterns() -> Vec<String> {
    const STARTS: [&str; 9] =
        ["localhost", "127.", "0.", "[", "10.", "172.", "192.168.", "169.254.", "100."];
    const ENDS: [&str; 5] = [".localhost", ".local", ".lan", ".internal", ".home.arpa"];
    let mut patterns = Vec::new();
    for scheme in ["http", "https"] {
        for start in STARTS {
            patterns.push(format!("{scheme}://{start}*"));
        }
        for end in ENDS {
            for after in ["/", ":", "./", ".:"] {
                patterns.push(format!("{scheme}://*{end}{after}*"));
            }
        }
    }
    patterns
}

/// The page (or worker) `args` comes from asks for something near this computer: whether it may.
fn request_may(
    guard: &Guard,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
) -> windows::core::Result<bool> {
    unsafe {
        let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
        args.ResourceContext(&mut context)?;
        let request = args.Request()?;
        let to = text_of(|v| request.Uri(v))?;
        if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
            return Ok(guard.document(&to));
        }
        let headers = request.Headers()?;
        let header = |name: PCWSTR| {
            let value = text_of(|v| headers.GetHeader(name, v)).ok();
            value.filter(|v| v.starts_with("http"))
        };
        // No page can write either: the engine names the page or frame that asks.
        let owner = header(w!("Origin")).or_else(|| header(w!("Referer")));
        let mut kind = COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS::default();
        args.cast::<ICoreWebView2WebResourceRequestedEventArgs2>()?
            .RequestedSourceKind(&mut kind)?;
        if kind != COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_DOCUMENT {
            return Ok(guard.worker(owner.as_deref(), &to));
        }
        Ok(guard.request(owner.as_deref(), &to))
    }
}

/// Whether the user presses a button of the mouse: the page under it takes the keys rightly.
fn mouse_down() -> bool {
    let down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0.into()) } < 0;
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].into_iter().any(down)
}

impl Making {
    /// The settings and the handlers that make the page harmless and tell the pane what it does.
    fn lock_down(
        &self,
        controller: &ICoreWebView2Controller,
        env: &ICoreWebView2Environment,
    ) -> windows::core::Result<ICoreWebView2> {
        let Making { kit: Kit { store, chords, .. }, guard, load, focused, .. } = self;
        let kept = store.is_kept();
        let mut token = 0i64;
        unsafe {
            controller.SetIsVisible(false)?;
            controller.SetBounds(UNSEEN)?;
            // A file dropped on the page goes nowhere: one meant for a terminal must not reach it.
            controller.cast::<ICoreWebView2Controller4>()?.SetAllowExternalDrop(false)?;
            let webview = controller.CoreWebView2()?;
            let settings = webview.Settings()?;
            settings.SetAreDevToolsEnabled(true)?;
            // The app shows its own; without the engine's there is nothing to ask what works.
            settings.SetAreDefaultContextMenusEnabled(true)?;
            menu::listen(&webview, guard)?;
            keys::listen(controller, guard, chords.clone())?;
            // The pane shows them.
            settings.SetAreDefaultScriptDialogsEnabled(false)?;
            ask::dialogs(&webview, guard)?;
            ask::permissions(&webview, guard, load)?;
            ask::logins(&webview, guard, load)?;
            ask::certificates(&webview, store, guard, load)?;
            settings.SetAreHostObjectsAllowed(false)?;
            settings.SetIsWebMessageEnabled(false)?;
            settings.SetIsStatusBarEnabled(false)?;
            // The pane says what went wrong.
            settings.SetIsBuiltInErrorPageEnabled(false)?;
            // The preview sets the zoom; Ctrl+wheel would undo it.
            settings.SetIsZoomControlEnabled(false)?;
            settings
                .cast::<ICoreWebView2Settings3>()?
                .SetAreBrowserAcceleratorKeysEnabled(false)?;
            let autofill = settings.cast::<ICoreWebView2Settings4>()?;
            // A kept profile keeps its logins, so it may offer to save and fill them (#513); a file's
            // page saves nothing.
            autofill.SetIsPasswordAutosaveEnabled(kept)?;
            autofill.SetIsGeneralAutofillEnabled(kept)?;

            // The top frame, redirects included (they start a navigation too, under the same number).
            // A navigation whose address cannot be read is refused.
            let (judge, begun) = (guard.clone(), load.clone());
            let top = NavigationStartingEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let redirected = says(|v| args.IsRedirected(v));
                let clicked = says(|v| args.IsUserInitiated(v));
                let redirect = if redirected { Redirect::Yes } else { Redirect::No };
                if text_of(|v| args.Uri(v)).is_ok_and(|to| judge.top(&to, redirect, clicked)) {
                    let mut id = 0;
                    args.NavigationId(&mut id)?;
                    begun.begins(id);
                    judge.started();
                    return Ok(());
                }
                args.SetCancel(true)
            }));
            webview.add_NavigationStarting(&top, &mut token)?;
            let judge = guard.clone();
            let frame = NavigationStartingEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                if text_of(|v| args.Uri(v)).is_ok_and(|to| judge.frame(&to)) {
                    return Ok(());
                }
                args.SetCancel(true)
            }));
            webview.add_FrameNavigationStarting(&frame, &mut token)?;
            // Everything else a page asks for: what it may not have is answered in the server's place.
            let near = webview.cast::<ICoreWebView2_22>()?;
            for pattern in near_patterns() {
                near.AddWebResourceRequestedFilterWithRequestSourceKinds(
                    &HSTRING::from(pattern),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
                )?;
            }
            let (judge, answers) = (guard.clone(), env.clone());
            let requests = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                // One that cannot be read is refused.
                if request_may(&judge, &args).unwrap_or(false) {
                    return Ok(());
                }
                let nothing = None::<&IStream>;
                let refused =
                    answers.CreateWebResourceResponse(nothing, 403, w!("Forbidden"), w!(""))?;
                args.SetResponse(&refused)
            }));
            webview.add_WebResourceRequested(&requests, &mut token)?;
            // No link goes to another program by itself (the guard has asked), no screen capture.
            let launch = LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                }
                Ok(())
            }));
            webview
                .cast::<ICoreWebView2_18>()?
                .add_LaunchingExternalUriScheme(&launch, &mut token)?;
            let capture = ScreenCaptureStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                }
                Ok(())
            }));
            webview.cast::<ICoreWebView2_27>()?.add_ScreenCaptureStarting(&capture, &mut token)?;
            popup::listen(&webview, env, self)?;
            downloads::listen(&webview, guard, load)?;
            // What the pane shows of it.
            let tell = guard.clone();
            let source = SourceChangedEventHandler::create(Box::new(move |_, _| {
                tell.send(PageEvent::Changed);
                Ok(())
            }));
            webview.add_SourceChanged(&source, &mut token)?;
            let tell = guard.clone();
            let history = HistoryChangedEventHandler::create(Box::new(move |_, _| {
                tell.send(PageEvent::Changed);
                Ok(())
            }));
            webview.add_HistoryChanged(&history, &mut token)?;
            let tell = guard.clone();
            let title = DocumentTitleChangedEventHandler::create(Box::new(move |_, _| {
                tell.send(PageEvent::Changed);
                Ok(())
            }));
            webview.add_DocumentTitleChanged(&title, &mut token)?;
            let (tell, begun) = (guard.clone(), load.clone());
            let content = ContentLoadingEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut id = 0;
                args.NavigationId(&mut id)?;
                if id == begun.id.get() {
                    let shows = !says(|v| args.IsErrorPage(v));
                    begun.shows.set(shows);
                    if shows {
                        begun.signed_in.take();
                    }
                    tell.committed(shows);
                }
                Ok(())
            }));
            webview.add_ContentLoading(&content, &mut token)?;
            let (tell, ended) = (guard.clone(), load.clone());
            let completed = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let (mut id, mut answer) = (0, 0);
                args.NavigationId(&mut id)?;
                // One that another load replaced, or that the guard refused; or it goes on once
                // the user has signed in.
                if id != ended.id.get() || ended.asks_login.get() {
                    return Ok(());
                }
                let ok = says(|v| args.IsSuccess(v));
                let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                args.WebErrorStatus(&mut status)?;
                args.cast::<ICoreWebView2NavigationCompletedEventArgs2>()?
                    .HttpStatusCode(&mut answer)?;
                match ended.end(ok, status, answer) {
                    Some(end) => {
                        ended.lost.set(end == Err(LoadError::Reset));
                        tell.send(PageEvent::Loaded(end));
                    }
                    None => tell.gave_up(),
                }
                Ok(())
            }));
            webview.add_NavigationCompleted(&completed, &mut token)?;
            let tell = guard.clone();
            let crashed = ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                args.ProcessFailedKind(&mut kind)?;
                let event = match kind {
                    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => PageEvent::Gone,
                    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => {
                        PageEvent::Loaded(Err(LoadError::Crashed))
                    }
                    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => {
                        PageEvent::Loaded(Err(LoadError::Hangs))
                    }
                    // An iframe's renderer, the GPU or a helper: the page goes on.
                    _ => return Ok(()),
                };
                tell.send(event);
                Ok(())
            }));
            webview.add_ProcessFailed(&crashed, &mut token)?;
            for got in [true, false] {
                let (tell, focused) = (guard.clone(), focused.clone());
                let (searched, app) = (self.searched.clone(), self.kit.app);
                let changed = FocusChangedEventHandler::create(Box::new(move |_, _| {
                    focused.set(got);
                    let search = searched.get().is_some_and(|at| at.elapsed() < SEARCH_ENDS);
                    if got && search && !mouse_down() {
                        SetFocus(Some(app))?;
                        return Ok(());
                    }
                    tell.send(PageEvent::Focus(got));
                    Ok(())
                }));
                if got {
                    controller.add_GotFocus(&changed, &mut token)?;
                } else {
                    controller.add_LostFocus(&changed, &mut token)?;
                }
            }
            Ok(webview)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The setting goes into the profile the pages live in, beside what the runtime keeps there.
    #[test]
    fn a_profile_loads_nothing_ahead() {
        let folder = tempfile::tempdir().expect("a folder");
        let profile = profile_folder(folder.path(), "browser-feeds");
        let file = profile.join("Preferences");
        let read = || -> Value {
            serde_json::from_slice(&std::fs::read(&file).expect("the file")).expect("its settings")
        };
        load_nothing_ahead(folder.path(), &Store::Shared).expect("a new profile");
        assert_eq!(read(), serde_json::json!({ "net": { "network_prediction_options": 2 } }));
        let before = r#"{"a":{"b":1.5},"net":{"c":[],"network_prediction_options":0}}"#;
        std::fs::write(&file, before).expect("the runtime's");
        load_nothing_ahead(folder.path(), &Store::Shared).expect("a used profile");
        assert_eq!(read()["a"]["b"], 1.5);
        assert_eq!(read()["net"], serde_json::json!({ "c": [], "network_prediction_options": 2 }));
        std::fs::write(&file, "{").expect("a broken one");
        assert!(load_nothing_ahead(folder.path(), &Store::Shared).is_err());
        assert_eq!(std::fs::read(&file).expect("left alone"), b"{");
    }

    /// The old profile of claude.ai goes whole, by the name the runtime gives its folder.
    #[test]
    fn the_old_log_in_to_claude_is_deleted() {
        let folder = tempfile::tempdir().expect("a folder");
        let profiles = folder.path().join("EBWebView");
        let (old, kept) =
            (profiles.join("WV2Profile_browser-claude"), profiles.join("WV2Profile_browser-feeds"));
        for profile in [&old, &kept] {
            std::fs::create_dir_all(profile.join("Network")).expect("a profile");
            std::fs::write(profile.join("Network").join("Cookies"), "a").expect("its cookies");
        }
        forget_claude(folder.path()).join().expect("no panic");
        assert!(!old.exists() && kept.join("Network").join("Cookies").exists());
        forget_claude(folder.path()).join().expect("nothing to do");
    }

    /// Only the page that loads is asked for as one: what its script asks for later is not.
    #[test]
    fn a_request_is_the_loads_until_its_page_is_there() {
        let load = Load::default();
        load.begins(1);
        let page = "https://shop.example/a?b=c#top";
        assert!(load.is_for("https://shop.example/a?b=c", page) && load.is_for(page, page));
        assert!(!load.is_for("https://shop.example/api", page));
        load.shows.set(true);
        assert!(!load.is_for("https://shop.example/a?b=c", page));
    }

    #[test]
    fn a_loads_end_is_a_page_an_error_or_neither() {
        const CANCELED: COREWEBVIEW2_WEB_ERROR_STATUS =
            COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED;
        const ABORTED: COREWEBVIEW2_WEB_ERROR_STATUS =
            COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED;
        let load = Load::default();
        load.begins(7);
        assert_eq!(load.end(false, CANCELED, 0), None);
        assert_eq!(load.end(false, ABORTED, 0), Some(Err(LoadError::Reset)));
        assert_eq!(load.end(false, ABORTED, 204), None, "an answer without a page");
        assert_eq!(load.end(false, ABORTED, 502), Some(Err(LoadError::Other(502))));
        load.shows.set(true);
        assert_eq!(load.end(false, ABORTED, 404), Some(Ok(())), "the server's own page");
        load.begins(8);
        load.certificate.set(Some(CertificateWhy::Expired));
        let expired = Some(Err(LoadError::Certificate(CertificateWhy::Expired)));
        assert_eq!(load.end(false, CANCELED, 0), expired);
        load.begins(9);
        assert!(!load.was_file(), "nothing was told of it yet");
        assert_eq!(load.end(false, ABORTED, 200), None);
        assert_eq!(load.end(false, ABORTED, 0), None);
        load.begins(10);
        load.stopped.set(true);
        assert_eq!(load.end(false, ABORTED, 0), None, "the page before stays");
        let refused = load_error(COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT);
        assert_eq!(refused, Some(LoadError::Refused));
    }

    /// Whether the runtime's pattern `p` takes `text`: `*` is any run of characters.
    fn takes(p: &str, text: &str) -> bool {
        let mut parts = p.split('*');
        let Some(mut rest) = text.strip_prefix(parts.next().unwrap()) else { return false };
        for part in parts {
            match rest.find(part) {
                Some(at) => rest = &rest[at + part.len()..],
                None => return false,
            }
        }
        true
    }

    #[test]
    fn every_near_address_comes_to_the_app() {
        let patterns = near_patterns();
        for url in [
            "http://localhost/",
            "https://localhost:3000/x",
            "http://a.localhost:5173/",
            "http://127.0.0.1:8080/",
            "http://0.0.0.0/",
            "http://[::1]:3000/",
            "http://10.0.0.1/",
            "http://172.16.0.1/",
            "http://192.168.1.1/",
            "http://169.254.169.254/latest",
            "http://100.64.0.1/",
            "http://printer.local/",
            "http://box.lan:8080/",
            "http://x.internal./",
            "https://tv.home.arpa.:8443/",
        ] {
            assert!(patterns.iter().any(|p| takes(p, url)), "{url}");
        }
        assert!(!patterns.iter().any(|p| takes(p, "https://cdn.example.com/a.js")));
    }
}
