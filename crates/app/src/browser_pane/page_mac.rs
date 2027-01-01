//! A browser pane's page on macOS: a WKWebView (the system's WebKit) beside gpui's view in the
//! app's window, locked down as the Windows page ([`super::page`] there):
//! - its data store is the pane's [`Store`]: the shared one keeps its logins, one per data folder;
//!   a file's page has one that nothing keeps (`nonPersistentDataStore`), new for every page;
//! - no bridge into the page (no script message handlers): what the app runs in it, and the one
//!   script that hears its errors, are in a world of the app's own ([`shared::WORLD`]); no full
//!   screen, no file dropped onto it;
//! - camera, microphone, a log-in, a script's dialog and a certificate near this computer are the
//!   user's to answer ([`Guard::ask_user`]). WebKit has no public question for location and the
//!   clipboard: it refuses the one and asks itself for the other. A new window only after a click,
//!   and a real one only as the pane's pop-up ([`Delegate::open_popup`]); a file goes into the
//!   user's folder ([`Receiver`]);
//! - the top frame and every frame inside it go where [`Guard`] lets them, through every redirect;
//!   every other request is judged by the rule list WebKit compiles ([`webkit_rules`]): nothing
//!   nearer to this computer than the page itself. A page without that list is no page. A
//!   navigation whose address cannot be read is refused.
//!
//! What it does NOT protect against: a bug in the browser engine exploitable from web content (its
//! sandbox has to hold then, as in Safari), and what [`trunkr_core::browser_pane`] names as known
//! limits.
//!
//! Unlike the Windows page this view lies OVER gpui's drawing, so it shows wherever it is placed;
//! the pane hides it whenever anything of the app lies over it. Every call and callback runs on the
//! main thread; a callback only sends a [`PageEvent`]. The app runs on macOS 10.15 too: a message
//! newer than that goes only to what answers it.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{NonNull, null, null_mut};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use async_channel::Sender;
use block2::{DynBlock, RcBlock};
use gpui::{Bounds, Pixels};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSAutoresizingMaskOptions, NSBitmapImageFileType, NSBitmapImageRep, NSEvent,
    NSEventModifierFlags, NSImage, NSMenu, NSMenuItem, NSModalResponse, NSModalResponseOK,
    NSOpenPanel, NSResponder, NSUserInterfaceItemIdentification, NSView,
};
use objc2_foundation::{
    NSArray, NSBundle, NSData, NSDate, NSDictionary, NSError, NSHTTPURLResponse,
    NSKeyValueObservingOptions, NSNumber, NSObjectNSKeyValueObserverRegistration, NSPoint,
    NSProgressReporting, NSRect, NSSize, NSString, NSURL, NSURLAuthenticationChallenge,
    NSURLAuthenticationMethodDefault, NSURLAuthenticationMethodHTTPBasic,
    NSURLAuthenticationMethodHTTPDigest, NSURLAuthenticationMethodNTLM,
    NSURLAuthenticationMethodServerTrust, NSURLCredential, NSURLCredentialPersistence,
    NSURLErrorDomain, NSURLProtectionSpace, NSURLQuarantinePropertiesKey, NSURLRequest,
    NSURLResponse, NSURLSessionAuthChallengeDisposition, NSUUID, NSUnderlyingErrorKey,
};
use objc2_security::SecTrust;
use objc2_web_kit::{
    WKAudiovisualMediaTypes, WKContentRuleList, WKContentRuleListStore, WKContentWorld, WKDownload,
    WKDownloadDelegate, WKDownloadRedirectPolicy, WKFindConfiguration, WKFindResult, WKFrameInfo,
    WKMediaCaptureType, WKMediaPlaybackState, WKNavigation, WKNavigationAction,
    WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationResponse,
    WKNavigationResponsePolicy, WKNavigationType, WKOpenPanelParameters, WKPermissionDecision,
    WKSecurityOrigin, WKSnapshotConfiguration, WKUIDelegate, WKUserContentController, WKUserScript,
    WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
    WKWindowFeatures,
};
use trunkr_core::browser_pane::{CertificateWhy, LoadError, Store, Zone, may_trust, webkit_rules};
use trunkr_core::page_asks::{
    Answer, Ask, AskId, DialogKind, Permission, clean_line, clean_text, origin_of,
};
use trunkr_core::page_downloads::State;
use trunkr_core::page_keys::spelled;

use super::guard::{
    Chords, Done, Guard, Known, Loads, NO_RULES, PageAct, PageEvent, PageState, Redirect, Run, Wish,
};
use super::trust;
use super::webkit::{self as shared, Row};

/// The properties whose change the pane reads again.
const OBSERVED: [&str; 4] = ["URL", "title", "canGoBack", "canGoForward"];

/// The id file of the data store claude.ai had for itself in older versions (#691).
const CLAUDE_STORE_ID: &str = "claude-store-id";

/// WebKit's number for the middle button.
const MIDDLE: isize = 4;

/// The name the rule list is compiled under, and that of a server's pages.
const RULES: &str = "trunkr-near";
const SERVER_RULES: &str = "trunkr-server";

thread_local! {
    /// The rule list, compiled at the first page of a run.
    static COMPILED: RefCell<Option<Retained<WKContentRuleList>>> = const { RefCell::new(None) };
}

/// What the pages of one pane are made with: a pop-up has its opener's.
#[derive(Clone)]
pub struct Kit {
    /// gpui's view: the page lies over it, in the same superview.
    host: Retained<NSView>,
    store: Store,
    chords: Chords,
    /// The pages' own folder.
    folder: PathBuf,
}

/// One pane's page, or its pop-up. Dropping it closes the page.
pub struct Page {
    kit: Kit,
    /// Holds the view, and nothing else but WebKit's inspector while that is docked to the page: it
    /// takes its room from the superview of the page's view.
    area: Retained<NSView>,
    view: Retained<PageView>,
    delegate: Retained<Delegate>,
    /// Where it was put last, in the window's points, its zoom and gpui's view's height (AppKit
    /// counts from the bottom); `None` while hidden.
    placed: Cell<Option<(Bounds<Pixels>, f64, f64)>>,
    /// Its media is suspended: WebKit wants suspend and resume in pairs.
    muted: Cell<bool>,
    /// It played when WebKit was asked last.
    played: Rc<Cell<bool>>,
    /// Its pages have no WebRTC ([`Page::navigate_own`]).
    no_peers: Cell<bool>,
    /// The zone whose own rules it has, and how many loads were asked for.
    ruled: Rc<Cell<Zone>>,
    asks: Rc<Cell<usize>>,
    /// The pane has a pop-up as long as this is there.
    _open: Option<Rc<()>>,
}

/// WebKit opens its inspector from its own menu only: the pane's menu does not offer it.
pub const DEV_TOOLS: bool = false;
/// A failed load leaves the page before it as it was.
pub const ERROR_IS_A_PAGE: bool = false;
/// The page is a view over gpui's: it hides while something of the app lies over it.
pub const LIES_UNDER: bool = false;
/// The user may go past a certificate's error where [`may_trust`].
pub const MAY_TRUST: bool = true;
/// What [`Page::console`] hears.
pub const CONSOLE: &str = shared::CONSOLE;

/// An element of a page can be picked: that needs a world of the app's own in it (macOS 11).
pub fn picks() -> bool {
    AnyClass::get(c"WKContentWorld").is_some()
}

/// Whether this WebKit downloads for an app (macOS 11.3).
fn downloads() -> bool {
    AnyClass::get(c"WKDownload").is_some()
}

/// Whether every [`Store`] is one of its own: before macOS 14 the app has one that is kept.
pub fn keeps_apart() -> bool {
    store_class_has(sel!(dataStoreForIdentifier:))
}

/// Empties the store of a page that is closed for it.
pub struct Emptier(Retained<WKWebsiteDataStore>, MainThreadMarker);

impl Emptier {
    pub fn of(page: Rc<Page>) -> Emptier {
        let store = unsafe { page.view.configuration().websiteDataStore() };
        Emptier(store, page.view.mtm())
    }

    /// Takes everything out of the store; `told` hears that it is empty.
    pub fn empty(&self, told: Sender<bool>) {
        let done = RcBlock::new(move || {
            let _ = told.try_send(true);
        });
        unsafe {
            self.0.removeDataOfTypes_modifiedSince_completionHandler(
                &WKWebsiteDataStore::allWebsiteDataTypes(self.1),
                &NSDate::distantPast(),
                &done,
            );
        }
    }
}

/// Deletes the store claude.ai had for itself in older versions: its pages are in the shared one
/// now. Its id goes once the store is gone.
pub fn forget_claude(folder: &Path) {
    let file = folder.join(CLAUDE_STORE_ID);
    let id = std::fs::read_to_string(&file).ok();
    let id = id.and_then(|text| uuid::Uuid::parse_str(text.trim()).ok());
    let (Some(id), Some(mtm)) = (id, MainThreadMarker::new()) else { return };
    if !store_class_has(sel!(removeDataStoreForIdentifier:completionHandler:)) {
        return;
    }
    let done = RcBlock::new(move |error: *mut NSError| {
        if error.is_null() {
            let _ = std::fs::remove_file(&file);
        }
    });
    let id = NSUUID::from_bytes(*id.as_bytes());
    unsafe {
        WKWebsiteDataStore::removeDataStoreForIdentifier_completionHandler(&id, &done, mtm);
    }
}

impl Page {
    /// Makes a page beside `host` (gpui's view), in the data store of `store`, the stores' ids in
    /// `folder`; [`PageEvent::Ready`] follows once the rule list is on it.
    pub fn open(
        host: Retained<NSView>,
        folder: &Path,
        store: Store,
        known: Known,
        loads: &Rc<Loads>,
        chords: Chords,
        events: Sender<PageEvent>,
    ) -> Result<Page, String> {
        if store == Store::Shut {
            return Err("macOS takes no picture of a page yet".into());
        }
        let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
        let data = data_store(folder, &store, mtm)?;
        let config = unsafe { WKWebViewConfiguration::new(mtm) };
        unsafe {
            config.setWebsiteDataStore(&data);
            // Autoplay alone is allowed: a feed starts the next video on a swipe, no gesture.
            config.setMediaTypesRequiringUserActionForPlayback(WKAudiovisualMediaTypes::None);
            // No AirPlay picker on a video: it would hand the page to another device.
            config.setAllowsAirPlayForMediaPlayback(false);
            config.setApplicationNameForUserAgent(Some(&NSString::from_str(&agent())));
            let prefs = config.preferences();
            // Every window a script asks for comes to the guard, which blocks those without a click.
            prefs.setJavaScriptCanOpenWindowsAutomatically(true);
            // A video's full screen is a window of its own, outside the pane. Before macOS 12.3
            // there is no such setting, nor element full screen: the message would abort the app.
            if prefs.respondsToSelector(sel!(setElementFullscreenEnabled:)) {
                let _: () = msg_send![&*prefs, setElementFullscreenEnabled: false];
            }
            // "Inspect Element" in its menu: WebKit has no public switch for it.
            if prefs.respondsToSelector(sel!(_setDeveloperExtrasEnabled:)) {
                let _: () = msg_send![&*prefs, _setDeveloperExtrasEnabled: true];
            }
            if picks() {
                let hears =
                    WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                        WKUserScript::alloc(mtm),
                        &NSString::from_str(shared::HEARD),
                        WKUserScriptInjectionTime::AtDocumentStart,
                        true,
                        &world(mtm),
                    );
                config.userContentController().addUserScript(&hears);
            }
        }
        let guard = Guard::new(known, loads, events);
        let kit = Kit { host, store, chords, folder: folder.to_owned() };
        let page = Page::make(kit, &config, guard.clone(), None)?;
        // Nothing is loaded before: a rule must not be missing.
        rule_then_ready(folder, unsafe { config.userContentController() }, guard, mtm)?;
        Ok(page)
    }

    /// Makes a view of `config`, locked down and out of sight.
    fn make(
        kit: Kit,
        config: &WKWebViewConfiguration,
        guard: Rc<Guard>,
        open: Option<Rc<()>>,
    ) -> Result<Page, String> {
        let mtm = kit.host.mtm();
        let superview = unsafe { kit.host.superview() }.ok_or("gpui's view has no superview")?;
        let hands: Rc<Hands> = Rc::default();
        let delegate = Delegate::new(
            mtm,
            DelegateIvars {
                kit: kit.clone(),
                guard: guard.clone(),
                hands: hands.clone(),
                load: Cell::new(null()),
                clicked: Cell::new(false),
                is_file: Cell::new(false),
                refused: RefCell::default(),
                waiting: Rc::default(),
            },
        );
        let nowhere = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
        let area = NSView::initWithFrame(NSView::alloc(mtm), nowhere);
        let chords = kit.chords.clone();
        let view = PageView::new(mtm, nowhere, config, PageViewIvars { guard, hands, chords });
        unsafe {
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            view.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            // No back and forward by a two-finger swipe: the bar's buttons do that.
            view.setAllowsBackForwardNavigationGestures(false);
            // The preview sets the zoom; a pinch would undo it.
            view.setAllowsMagnification(false);
            // A file dropped on the page goes nowhere: one meant for a terminal must not reach it.
            view.unregisterDraggedTypes();
            if view.respondsToSelector(sel!(setInspectable:)) {
                view.setInspectable(true);
            }
            for key in OBSERVED {
                view.addObserver_forKeyPath_options_context(
                    &delegate,
                    &NSString::from_str(key),
                    NSKeyValueObservingOptions::empty(),
                    null_mut(),
                );
            }
        }
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        area.setHidden(true);
        area.addSubview(&view);
        superview.addSubview(&area);
        Ok(Page {
            kit,
            area,
            view,
            delegate,
            placed: Cell::new(None),
            muted: Cell::new(false),
            played: Rc::default(),
            no_peers: Cell::default(),
            ruled: Rc::default(),
            asks: Rc::default(),
            _open: open,
        })
    }

    fn guard(&self) -> &Rc<Guard> {
        &self.delegate.ivars().guard
    }

    /// The store it was made in: a page of another one needs another `Page`.
    pub fn store(&self) -> &Store {
        &self.kit.store
    }

    /// Its downloads are another pane's from here on.
    pub fn loads_go_to(&self, loads: &Rc<Loads>) {
        self.guard().loads_go_to(loads);
    }

    /// Whether it has something of a site in it that is not on this computer.
    pub fn frames_others(&self) -> bool {
        self.guard().frames_others()
    }

    /// Loads `url`, which the user typed or picked and the caller has judged
    /// ([`trunkr_core::browser_pane`]); the guard judges every navigation again.
    pub fn navigate(&self, url: &str, zone: Zone) {
        self.guard().ask(url, zone);
        // Of its bytes, as WebKit makes one: before macOS 14 a text with a `|` or `{` gives none.
        let bytes = NSData::with_bytes(url.as_bytes());
        let address = NSURL::URLWithDataRepresentation_relativeToURL(&bytes, None);
        let request = NSURLRequest::requestWithURL(&address);
        self.asks.set(self.asks.get() + 1);
        if zone.servers_ports().next().is_none() || self.ruled.get() == zone {
            unsafe { self.view.loadRequest(&request) };
            return;
        }
        // A server's page has rules by its ports: nothing of it loads before they are there.
        let (asks, mine) = (self.asks.clone(), self.asks.get());
        let (view, guard, ruled) = (self.view.clone(), self.guard().clone(), self.ruled.clone());
        let rules = webkit_rules(false, zone);
        let done = compile(&self.kit.folder, SERVER_RULES, &rules, view.mtm(), move |list| {
            let (Some(list), Some(general)) = (list, COMPILED.with_borrow(Clone::clone)) else {
                return guard.send(PageEvent::Failed(NO_RULES.into()));
            };
            unsafe {
                // Those for other ports would keep the page from its own.
                let rules = view.configuration().userContentController();
                rules.removeAllContentRuleLists();
                rules.addContentRuleList(&general);
                rules.addContentRuleList(&list);
            }
            ruled.set(zone);
            // It may have been sent somewhere else meanwhile.
            if asks.get() == mine {
                unsafe { view.loadRequest(&request) };
            }
        });
        if let Err(e) = done {
            self.guard().send(PageEvent::Failed(e));
        }
    }

    /// The same for a page an agent wrote. It gets no WebRTC, which none of its rules holds, and no page
    /// in here does from then on: its next version comes without a click.
    pub fn navigate_own(&self, url: &str, zone: Zone) {
        const NO_PEERS: &str =
            "delete window.RTCPeerConnection; delete window.webkitRTCPeerConnection;";
        if !self.no_peers.replace(true)
            && let Some(mtm) = MainThreadMarker::new()
        {
            unsafe {
                let without = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                    WKUserScript::alloc(mtm),
                    &NSString::from_str(NO_PEERS),
                    WKUserScriptInjectionTime::AtDocumentStart,
                    false,
                );
                self.view.configuration().userContentController().addUserScript(&without);
            }
        }
        self.navigate(url, zone);
    }

    pub fn back(&self) {
        unsafe { self.view.goBack() };
    }

    pub fn forward(&self) {
        unsafe { self.view.goForward() };
    }

    pub fn reload(&self) {
        unsafe { self.view.reload() };
    }

    pub fn stop(&self) {
        unsafe { self.view.stopLoading() };
    }

    /// Reload past the cache.
    pub fn hard_reload(&self) {
        unsafe { self.view.reloadFromOrigin() };
    }

    /// The user's answer to a question of the page.
    pub fn answer(&self, id: AskId, answer: Answer) {
        self.guard().answer(id, answer);
    }

    /// Whether the page may lead to `url` without a question.
    pub fn leads_to(&self, url: &str) -> bool {
        self.guard().leads_to(url)
    }

    /// The user goes past the certificate the last load failed on: loaded again, the page shows.
    pub fn trust_host(&self) {
        let Some(shown) = self.delegate.ivars().refused.take() else { return };
        if may_trust(&self.guard().under_way()).is_some_and(|host| host == shown.0) {
            trust::pass(&self.kit.store, shown);
        }
    }

    /// The next match of `text` in the page (the one before, not `forward`), round its end.
    /// WebKit selects it and says whether there is one, not how many ([`PageEvent::Finds`]).
    pub fn find(&self, text: &str, forward: bool) {
        if text.is_empty() {
            return self.end_find();
        }
        // Before macOS 11 the page's own search, which tells nobody.
        if !self.view.respondsToSelector(sel!(findString:withConfiguration:completionHandler:)) {
            return self.script(&super::find_script(text, forward));
        }
        let guard = self.guard().clone();
        let told = RcBlock::new(move |found: NonNull<WKFindResult>| {
            // SAFETY: WebKit hands over a live result.
            let shows = unsafe { found.as_ref().matchFound() };
            guard.send(if shows { PageEvent::Finds } else { PageEvent::Found { at: 0, of: 0 } });
        });
        unsafe {
            let how = WKFindConfiguration::new(self.view.mtm());
            how.setBackwards(!forward);
            how.setCaseSensitive(false);
            how.setWraps(true);
            let text = NSString::from_str(text);
            self.view.findString_withConfiguration_completionHandler(&text, Some(&how), &told);
        }
    }

    /// Nothing is looked for any more.
    pub fn end_find(&self) {
        self.script(shared::UNSELECT);
    }

    /// Runs `js` in the page, whose answer nobody reads: the page gets no way back to the app.
    pub fn script(&self, js: &str) {
        unsafe { self.view.evaluateJavaScript_completionHandler(&NSString::from_str(js), None) };
    }

    /// The value of `js`, a text or the promise of one, in the app's own world of the page: it
    /// shares the page's elements, not its variables. `None` where it has none, and once the page
    /// went.
    pub fn run(&self, js: &str, done: Done<Option<String>>) {
        if !picks() {
            return done(None);
        }
        let told = once(done);
        let answer = RcBlock::new(move |value: *mut AnyObject, _: *mut NSError| {
            // SAFETY: WebKit hands over a live value or null.
            let text = unsafe { value.as_ref() }.and_then(|value| value.downcast_ref::<NSString>());
            told(text.map(|text| text.to_string()));
        });
        unsafe {
            self.view.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                &NSString::from_str(&shared::body(js)),
                None,
                None,
                &world(self.view.mtm()),
                Some(&answer),
            );
        }
    }

    /// A picture of what the page shows, as PNG: `at` of it (left, top, width, height in the
    /// viewport, CSS pixels) with a little around it, or all.
    pub fn picture(&self, at: Option<[f64; 4]>, most: f64, done: Done<Option<Vec<u8>>>) {
        let zoom = self.placed.get().map_or(1.0, |(_, zoom, _)| zoom);
        let size = self.view.bounds().size;
        let view = [size.width / zoom, size.height / zoom];
        let Some(part) = shared::region(at, view) else { return done(None) };
        let [x, y, w, h] = part.map(|n| n * zoom);
        let scale = self.view.window().map_or(1.0, |window| window.backingScaleFactor());
        let longest = w.max(h) * scale;
        let told = once(done);
        let taken = RcBlock::new(move |image: *mut NSImage, _: *mut NSError| {
            // SAFETY: WebKit hands over a live image or null.
            told(unsafe { image.as_ref() }.and_then(png_of));
        });
        unsafe {
            let how = WKSnapshotConfiguration::new(self.view.mtm());
            how.setRect(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)));
            // Nothing is waited for: a page out of sight would not come to it.
            how.setAfterScreenUpdates(false);
            if longest > most {
                let width = NSNumber::new_f64(w * most / longest);
                how.setSnapshotWidth(Some(&width));
            }
            self.view.takeSnapshotWithConfiguration_completionHandler(Some(&how), &taken);
        }
    }

    /// What went wrong in the page since it loaded, the oldest first ([`CONSOLE`]).
    pub fn console(&self, done: Done<Vec<String>>) {
        self.run(shared::READ_HEARD, Box::new(|answer| done(shared::heard(answer))));
    }

    /// Not here ([`DEV_TOOLS`]).
    pub fn dev_tools(&self) {}

    /// Whether it plays something, as WebKit said last: what it plays is paused while hidden or
    /// muted ([`Page::mute`]), and it played then.
    pub fn plays(&self) -> bool {
        if !self.muted.get() {
            self.ask_what_plays();
        }
        self.played.get()
    }

    /// WebKit (from macOS 12 on) says a moment later whether something plays.
    fn ask_what_plays(&self) {
        let asks = sel!(requestMediaPlaybackStateWithCompletionHandler:);
        if !self.view.respondsToSelector(asks) {
            return;
        }
        let played = self.played.clone();
        let told = RcBlock::new(move |state: WKMediaPlaybackState| {
            played.set(state == WKMediaPlaybackState::Playing);
        });
        unsafe { self.view.requestMediaPlaybackStateWithCompletionHandler(&told) };
    }

    /// Its address, title and history.
    pub fn state(&self) -> Option<PageState> {
        unsafe {
            let url = self.view.URL().and_then(|u| u.absoluteString());
            Some(PageState {
                url: url.map(|u| u.to_string()).unwrap_or_default(),
                committed: self.guard().page(),
                title: self.view.title().map(|t| t.to_string()).unwrap_or_default(),
                can_back: self.view.canGoBack(),
                can_forward: self.view.canGoForward(),
            })
        }
    }

    /// Puts the page at `at` (the window's points, from its top left) at `zoom`, or hides it. A
    /// page that had the keyboard gives it back to gpui's view as it hides, so a dialog over it
    /// gets Enter and Esc. The pane never shows it beneath something ([`LIES_UNDER`]).
    pub fn place(&self, at: Option<(Bounds<Pixels>, f64)>, _under: bool, _over: &[Bounds<Pixels>]) {
        let host = self.kit.host.frame();
        let key = at.map(|(b, zoom)| (b, zoom, host.size.height));
        if self.placed.get() == key {
            return;
        }
        self.placed.set(key);
        let Some((b, zoom)) = at else {
            self.release_keys();
            self.area.setHidden(true);
            return;
        };
        let (x, y) = (f64::from(f32::from(b.origin.x)), f64::from(f32::from(b.origin.y)));
        let (w, h) = (f64::from(f32::from(b.size.width)), f64::from(f32::from(b.size.height)));
        // gpui's view fills its superview; AppKit counts from the bottom unless it is flipped.
        let flipped = unsafe { self.kit.host.superview() }.is_some_and(|s| s.isFlipped());
        let top =
            if flipped { host.origin.y + y } else { host.origin.y + host.size.height - y - h };
        let frame = NSRect::new(NSPoint::new(host.origin.x + x, top), NSSize::new(w, h));
        self.area.setFrame(frame);
        // Before macOS 11 a page has its own size only.
        if self.view.respondsToSelector(sel!(setPageZoom:)) {
            unsafe { self.view.setPageZoom(zoom) };
        }
        self.area.setHidden(false);
    }

    /// Silences the page, or gives it its sound back: WebKit has no mute of its own, so its media
    /// pauses while hidden and goes on when shown again.
    pub fn mute(&self, muted: bool) {
        if self.muted.replace(muted) == muted {
            return;
        }
        if muted {
            // Asked first: suspended, nothing plays.
            self.ask_what_plays();
        }
        if self.view.respondsToSelector(sel!(setAllMediaPlaybackSuspended:completionHandler:)) {
            unsafe { self.view.setAllMediaPlaybackSuspended_completionHandler(muted, None) };
        }
    }

    /// The window moved: a WKWebView's popups follow it by themselves.
    pub fn moved(&self) {}

    /// Whether the page has the keyboard, or its inspector.
    pub fn focused(&self) -> bool {
        has_keys(&self.area)
    }

    /// The keyboard to the page.
    pub fn take_keys(&self) {
        if let Some(window) = self.view.window() {
            window.makeFirstResponder(Some(&self.view));
        }
    }

    /// The keyboard back to gpui's view, if the page has it: a click on the app never reaches the
    /// page, so the app takes it back itself.
    pub fn release_keys(&self) {
        if self.focused()
            && let Some(window) = self.view.window()
        {
            window.makeFirstResponder(Some(&self.kit.host));
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.guard().no_more();
        self.release_keys();
        unsafe {
            for key in OBSERVED {
                self.view.removeObserver_forKeyPath(&self.delegate, &NSString::from_str(key));
            }
            self.view.setNavigationDelegate(None);
            self.view.setUIDelegate(None);
            self.view.stopLoading();
        }
        self.view.removeFromSuperview();
        self.area.removeFromSuperview();
    }
}

/// How Safari's user agent ends: some sign-in pages refuse a browser that names no version.
fn agent() -> String {
    let safari = NSBundle::bundleWithPath(&NSString::from_str("/Applications/Safari.app"));
    let key = NSString::from_str("CFBundleShortVersionString");
    let version = safari
        .and_then(|safari| safari.objectForInfoDictionaryKey(&key))
        .and_then(|version| version.downcast_ref::<NSString>().map(|v| v.to_string()))
        .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.'));
    format!("Version/{} Safari/605.1.15", version.as_deref().unwrap_or("18.0"))
}

/// The app's own world in a page. WebKit has one of the name as long as a page's script is in it.
fn world(mtm: MainThreadMarker) -> Retained<WKContentWorld> {
    unsafe { WKContentWorld::worldWithName(&NSString::from_str(shared::WORLD), mtm) }
}

/// What WebKit may call as often as it likes, and calls once.
fn once<T>(done: impl FnOnce(T) + 'static) -> impl Fn(T) + 'static {
    let done = Cell::new(Some(done));
    move |value| {
        if let Some(done) = done.take() {
            done(value);
        }
    }
}

fn png_of(image: &NSImage) -> Option<Vec<u8>> {
    let bits = NSBitmapImageRep::imageRepWithData(&*image.TIFFRepresentation()?)?;
    let how = NSDictionary::new();
    let png = unsafe { bits.representationUsingType_properties(NSBitmapImageFileType::PNG, &how) };
    png.map(|png| png.to_vec())
}

/// Whether the keyboard is `view`'s, or that of one inside it.
fn has_keys(view: &NSView) -> bool {
    let Some(responder) = view.window().and_then(|window| window.firstResponder()) else {
        return false;
    };
    let responder: &AnyObject = &responder;
    responder.downcast_ref::<NSView>().is_some_and(|one| one.isDescendantOf(view))
}

/// The address of a request, empty for none.
fn address(request: &NSURLRequest) -> String {
    text_of(request.URL())
}

fn text_of(url: Option<Retained<NSURL>>) -> String {
    url.and_then(|url| url.absoluteString()).map(|url| url.to_string()).unwrap_or_default()
}

/// Puts the rule list on a page's `rules`, compiled at the first one of a run; only then is the
/// page ready.
fn rule_then_ready(
    folder: &Path,
    rules: Retained<WKUserContentController>,
    guard: Rc<Guard>,
    mtm: MainThreadMarker,
) -> Result<(), String> {
    if let Some(list) = COMPILED.with(|c| c.borrow().clone()) {
        unsafe { rules.addContentRuleList(&list) };
        guard.send(PageEvent::Ready);
        return Ok(());
    }
    compile(folder, RULES, &webkit_rules(false, Zone::Web), mtm, move |list| {
        let Some(list) = list else { return guard.send(PageEvent::Failed(NO_RULES.into())) };
        unsafe { rules.addContentRuleList(&list) };
        COMPILED.with(|c| *c.borrow_mut() = Some(list));
        guard.send(PageEvent::Ready);
    })
}

/// Compiles `rules` under `name`, in the pages' `folder`. `then` gets the list: none where WebKit
/// takes none.
fn compile(
    folder: &Path,
    name: &str,
    rules: &str,
    mtm: MainThreadMarker,
    then: impl Fn(Option<Retained<WKContentRuleList>>) + 'static,
) -> Result<(), String> {
    let folder = folder.join("rules");
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let at = NSURL::fileURLWithPath(&NSString::from_str(&folder.to_string_lossy()));
    let store = unsafe { WKContentRuleListStore::storeWithURL(Some(&at), mtm) }
        .ok_or("WebKit has no place for the rule list")?;
    let done = RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
        // SAFETY: WebKit hands over a live list or null.
        let list = unsafe { Retained::retain(list) };
        if list.is_none() {
            // SAFETY: likewise for its error.
            let why = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
            log::error!("browser pane: the rule list: {}", why.unwrap_or_default());
        }
        then(list);
    });
    unsafe {
        store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
            Some(&NSString::from_str(name)),
            Some(&NSString::from_str(rules)),
            Some(&done),
        );
    }
    Ok(())
}

/// Whether this macOS has a method of `WKWebsiteDataStore`'s class.
fn store_class_has(method: objc2::runtime::Sel) -> bool {
    let class = <WKWebsiteDataStore as objc2::ClassType>::class();
    unsafe { msg_send![class, respondsToSelector: method] }
}

/// The data store of `store`: a persistent one has its id in `folder` (made on first use). Before
/// macOS 14 there are no stores by id: the app's own one is the shared one then.
fn data_store(
    folder: &Path,
    store: &Store,
    mtm: MainThreadMarker,
) -> Result<Retained<WKWebsiteDataStore>, String> {
    let Some(file) = store.mac_id_file() else {
        return Ok(unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) });
    };
    if !store_class_has(sel!(dataStoreForIdentifier:)) {
        return Ok(unsafe { WKWebsiteDataStore::defaultDataStore(mtm) });
    }
    let uuid = NSUUID::from_bytes(*store_id(folder, &file)?.as_bytes());
    Ok(unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&uuid, mtm) })
}

/// The store id in `folder`'s file `name`, a new one written when there is none (or none readable).
fn store_id(folder: &Path, name: &str) -> Result<uuid::Uuid, String> {
    let file = folder.join(name);
    if let Ok(text) = std::fs::read_to_string(&file)
        && let Ok(id) = uuid::Uuid::parse_str(text.trim())
        && !id.is_nil()
    {
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4();
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    std::fs::write(&file, id.to_string()).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(id)
}

/// Why a load failed; `None` for one that was only stopped, replaced by another or refused by the
/// guard.
fn load_error(error: &NSError) -> Option<LoadError> {
    let code = error.code();
    let other = LoadError::Other(i32::try_from(code).unwrap_or_default());
    if !error.domain().isEqualToString(unsafe { NSURLErrorDomain }) {
        // WebKit's own: 102 is a load the guard (or a download) interrupted.
        return (code != 102).then_some(other);
    }
    Some(match code {
        -999 => return None,
        -1004 => LoadError::Refused,
        -1001 => LoadError::Timeout,
        -1003 | -1006 => LoadError::NoHost,
        -1009 => LoadError::Offline,
        -1005 => LoadError::Reset,
        -1007 | -1010 => LoadError::Redirects,
        -1201 => LoadError::Certificate(CertificateWhy::Expired),
        -1202 | -1203 => LoadError::Certificate(CertificateWhy::Untrusted),
        -1204 => LoadError::Certificate(CertificateWhy::Invalid),
        _ => other,
    })
}

/// What the user did last in a page: WebKit does not say of a window or a file who asked for it.
#[derive(Default)]
pub struct Hands {
    /// They clicked in it, or pressed a key.
    last: Cell<Option<Instant>>,
    /// They picked this of a link in its menu, whose address WebKit says once it opens a window.
    link: Cell<Option<(Row, Instant)>>,
}

impl Hands {
    /// How long what the page does goes back to it.
    const HOLDS: Duration = Duration::from_secs(2);

    fn moved(&self) {
        self.last.set(Some(Instant::now()));
    }

    fn clicked(&self) -> bool {
        self.last.get().is_some_and(|at| at.elapsed() < Self::HOLDS)
    }

    fn picked(&self) -> Option<Row> {
        self.link.take().filter(|(_, at)| at.elapsed() < Self::HOLDS).map(|(row, _)| row)
    }
}

/// A key press as gpui spells it on macOS.
fn stroke_of(key: &NSEvent) -> String {
    use NSEventModifierFlags as Held;

    let held = key.modifierFlags();
    let (cmd, mut shift) = (held.contains(Held::Command), held.contains(Held::Shift));
    let first = |text: Option<Retained<NSString>>| text.and_then(|t| t.to_string().chars().next());
    let named = first(key.charactersIgnoringModifiers()).and_then(shared::mac_key);
    let name = named.unwrap_or_else(|| {
        let typed = |held| first(key.charactersByApplyingModifiers(held));
        let (mut plain, mut shifted) = (typed(Held::empty()), typed(Held::Shift));
        // The keyboard's Cmd layout: for Cmd, and where the other one types no ASCII.
        if cmd || plain.is_some_and(|c| !c.is_ascii()) {
            let (one, both) = (typed(Held::Command), typed(Held::Command | Held::Shift));
            if cmd || one.is_some_and(|c| c.is_ascii()) {
                shifted = if both == one { shifted } else { both };
                plain = one;
            }
        }
        let name = plain.map(|c| shared::with_shift(c, shifted.unwrap_or(c), &mut shift));
        name.map(String::from).unwrap_or_default()
    });
    spelled(&name, held.contains(Held::Control), held.contains(Held::Option), shift, cmd)
}

/// WebKit's own row, where the app keeps it. [`Row::Tab`] is the one that opens a link in a window.
fn kept(item: &NSMenuItem) -> Option<Row> {
    /// "Cut" has no name of its own there.
    const CUT: isize = 13;
    let name = item.identifier().map(|name| name.to_string()).unwrap_or_default();
    Some(match name.strip_prefix("WKMenuItemIdentifier").unwrap_or_default() {
        "OpenLinkInNewWindow" => Row::Tab,
        "CopyLink" => Row::CopyLink,
        "CopyImage" => Row::Engine(PageAct::CopyPicture),
        "Copy" => Row::Engine(PageAct::Copy),
        "Paste" => Row::Engine(PageAct::Paste),
        "GoBack" => Row::Engine(PageAct::Back),
        "GoForward" => Row::Engine(PageAct::Forward),
        "Reload" => Row::Engine(PageAct::Reload),
        "InspectElement" => Row::Engine(PageAct::Inspect),
        "" if item.tag() == CUT && !item.isSeparatorItem() => Row::Engine(PageAct::Cut),
        _ => return None,
    })
}

pub struct PageViewIvars {
    guard: Rc<Guard>,
    hands: Rc<Hands>,
    chords: Chords,
}

define_class!(
    /// The view, so the pane hears when it takes the keyboard and of the app's keys, and the menu
    /// of a right-click has what the app keeps of it.
    #[unsafe(super(WKWebView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TrunkrBrowserPage"]
    #[ivars = PageViewIvars]
    pub struct PageView;

    impl PageView {
        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            let took: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
            if took {
                self.ivars().guard.send(PageEvent::Focus(true));
            }
            took
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            let gave: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            if gave {
                self.ivars().guard.send(PageEvent::Focus(false));
            }
            gave
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.ivars().hands.moved();
            let _: () = unsafe { msg_send![super(self), mouseDown: event] };
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.ivars().hands.moved();
            let _: () = unsafe { msg_send![super(self), mouseUp: event] };
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            self.ivars().hands.moved();
            let _: () = unsafe { msg_send![super(self), otherMouseUp: event] };
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if self.is_the_apps(event) {
                return;
            }
            self.ivars().hands.moved();
            let _: () = unsafe { msg_send![super(self), keyDown: event] };
        }

        /// AppKit asks every view of the window, whoever has the keyboard.
        #[unsafe(method(performKeyEquivalent:))]
        fn key_equivalent(&self, event: &NSEvent) -> bool {
            let is_ours = has_keys(self) && self.is_the_apps(event);
            is_ours || unsafe { msg_send![super(self), performKeyEquivalent: event] }
        }

        /// The menu of a right-click: WebKit's own, as one of the app's would hide the page, with
        /// what the app keeps of it in the app's words, and the link's two ways out. An empty one
        /// does not show.
        #[unsafe(method(willOpenMenu:withEvent:))]
        fn will_open_menu(&self, menu: &NSMenu, _event: &NSEvent) {
            let mut rows = Vec::new();
            for item in menu.itemArray() {
                match kept(&item) {
                    // Its server's address is nothing to hand on.
                    Some(Row::Tab) if self.ivars().guard.is_file() => {}
                    Some(Row::Tab) => {
                        let ways = [Row::Tab, Row::Browser];
                        rows.extend(ways.map(|row| (row, self.link_row(row, &item))));
                    }
                    Some(row) => {
                        item.setTitle(&NSString::from_str(row.label()));
                        rows.push((row, item));
                    }
                    None => {}
                }
            }
            menu.removeAllItems();
            for (n, group) in shared::in_groups(rows).into_iter().enumerate() {
                if n > 0 {
                    menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
                }
                group.iter().for_each(|item| menu.addItem(item));
            }
        }

        /// One of a link's two rows: WebKit opens its window, whose address goes where the row
        /// says ([`Delegate::window_for`]).
        #[unsafe(method(trunkrOpenLink:))]
        fn open_link(&self, sender: &NSMenuItem) {
            let row = if sender.tag() == 0 { Row::Tab } else { Row::Browser };
            let own = sender.representedObject().and_then(|own| own.downcast::<NSMenuItem>().ok());
            let Some(own) = own else { return };
            let Some(action) = own.action() else { return };
            self.ivars().hands.link.set(Some((row, Instant::now())));
            let app = NSApplication::sharedApplication(self.mtm());
            unsafe { app.sendAction_to_from(action, own.target().as_deref(), Some(&own)) };
        }
    }
);

impl PageView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        config: &WKWebViewConfiguration,
        ivars: PageViewIvars,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        unsafe { msg_send![super(this), initWithFrame: frame, configuration: config] }
    }

    /// Whether a key press is a chord of the app's, which the page does not get.
    fn is_the_apps(&self, event: &NSEvent) -> bool {
        let stroke = stroke_of(event);
        let is = self.ivars().chords.borrow().contains(&stroke);
        if is {
            self.ivars().guard.send(PageEvent::Key(stroke, event.isARepeat()));
        }
        is
    }

    /// The app's `row` for a link, over WebKit's `own` that opens it in a window.
    fn link_row(&self, row: Row, own: &NSMenuItem) -> Retained<NSMenuItem> {
        let (title, no_key) = (NSString::from_str(row.label()), NSString::new());
        unsafe {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(self.mtm()),
                &title,
                Some(sel!(trunkrOpenLink:)),
                &no_key,
            );
            item.setTarget(Some(self));
            item.setRepresentedObject(Some(own));
            item.setTag(isize::from(row == Row::Browser));
            item
        }
    }
}

/// What a page's callbacks go by, and what they keep from one to the next.
pub struct DelegateIvars {
    kit: Kit,
    guard: Rc<Guard>,
    hands: Rc<Hands>,
    /// The load under way, null once its page is there or it ended: another load's end is not
    /// this one's. Only ever compared.
    load: Cell<*const WKNavigation>,
    /// The user clicked for what a frame loads.
    clicked: Cell<bool>,
    /// The load under way became a file.
    is_file: Cell<bool>,
    /// The certificate of a load, where WebKit may refuse it and the user go past that.
    refused: RefCell<Option<trust::Shown>>,
    /// The downloads that have no file yet. WebKit knows their delegates weakly.
    waiting: Rc<RefCell<Vec<Retained<Receiver>>>>,
}

impl DelegateIvars {
    /// Whether `navigation` is the load under way.
    fn is_under_way(&self, navigation: Option<&WKNavigation>) -> bool {
        navigation.map_or(null(), |n| n as *const WKNavigation) == self.load.get()
    }

    /// The load ended with `error`.
    fn failed(&self, error: &NSError) {
        match load_error(error) {
            Some(error) => self.guard.failed(error),
            None if self.is_file.take() => self.guard.was_file(),
            None => self.guard.stopped(),
        }
    }
}

/// The user clicked with Cmd or the middle button.
fn is_behind(action: &WKNavigationAction) -> bool {
    let (keys, button) = unsafe { (action.modifierFlags(), action.buttonNumber()) };
    keys.contains(NSEventModifierFlags::Command) || button == MIDDLE
}

/// The server in `space` with the certificate it shows, where the user may go past an error in
/// that, and what lets it pass.
fn shown_by(space: &NSURLProtectionSpace) -> Option<(trust::Shown, Retained<NSURLCredential>)> {
    let port = i64::try_from(space.port()).ok()?;
    let host = may_trust(&shared::origin_in_parts("https", &space.host().to_string(), port))?;
    unsafe {
        let server: *mut SecTrust = msg_send![space, serverTrust];
        // SAFETY: the space has it as long as it is there.
        let server = server.as_ref()?;
        // The one after it came with macOS 12.
        #[allow(deprecated)]
        let certificate = server.certificate_at_index(0)?;
        let passes = msg_send![NSURLCredential::class(), credentialForTrust: server];
        Some(((host, certificate.data().to_vec()), passes))
    }
}

/// What WebKit asks about a certificate or a log-in is told.
type Credential = DynBlock<dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential)>;

/// Lets a server's certificate pass where the user went past that very one in `store`, else WebKit
/// judges it. What the user may go past.
fn judge_certificate(
    space: &NSURLProtectionSpace,
    store: &Store,
    answer: &Credential,
) -> Option<trust::Shown> {
    use NSURLSessionAuthChallengeDisposition as Goes;

    let (shown, passes) = shown_by(space).unzip();
    match passes.filter(|_| shown.as_ref().is_some_and(|shown| trust::is_passed(store, shown))) {
        Some(passes) => {
            answer.call((Goes::UseCredential, Retained::as_ptr(&passes).cast_mut()));
            None
        }
        None => {
            answer.call((Goes::PerformDefaultHandling, null_mut()));
            shown
        }
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TrunkrBrowserPageDelegate"]
    #[ivars = DelegateIvars]
    pub struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl WKNavigationDelegate for Delegate {
        /// Every frame's moves, redirects included (they ask again). One without a target frame is
        /// a new window's, judged as WebKit asks for that ([`Delegate::window_for`]).
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_action(
            &self,
            _view: &WKWebView,
            action: &WKNavigationAction,
            decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let ivars = self.ivars();
            let guard = &ivars.guard;
            let to = unsafe { address(&action.request()) };
            let kind = unsafe { action.navigationType() };
            let link = kind == WKNavigationType::LinkActivated;
            let by_hand = link || kind == WKNavigationType::FormSubmitted;
            let clicked = by_hand && ivars.hands.clicked();
            ivars.clicked.set(clicked);
            let is_file = action.respondsToSelector(sel!(shouldPerformDownload))
                && unsafe { action.shouldPerformDownload() };
            let redirect =
                if ivars.load.get().is_null() { Redirect::No } else { Redirect::Maybe };
            let allowed = if link && clicked && is_behind(action) {
                guard.tab(&to, true);
                false
            } else if is_file {
                // A link with a `download` of its own.
                if guard.one_more_file(false, clicked) && guard.download(&to) {
                    return decide.call((WKNavigationActionPolicy::Download,));
                }
                false
            } else {
                match unsafe { action.targetFrame() } {
                    None => true,
                    Some(_) if to.is_empty() => false,
                    Some(frame) if unsafe { frame.isMainFrame() } => {
                        if kind == WKNavigationType::BackForward {
                            guard.goes_back();
                        }
                        guard.top(&to, redirect, clicked)
                    }
                    Some(_) => guard.frame(&to),
                }
            };
            decide.call((if allowed {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            },));
        }

        /// What the page cannot show, or its server sends as a file, is a download, where the
        /// guard lets it begin.
        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_response(
            &self,
            _view: &WKWebView,
            response: &WKNavigationResponse,
            decide: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            let ivars = self.ivars();
            let (shows, top) = unsafe { (response.canShowMIMEType(), response.isForMainFrame()) };
            let answer = unsafe { response.response() };
            let kept = answer.downcast_ref::<NSHTTPURLResponse>().and_then(|answer| {
                answer.valueForHTTPHeaderField(&NSString::from_str("Content-Disposition"))
            });
            let kept = kept.map(|kept| kept.to_string());
            if shows && !shared::is_attachment(kept.as_deref()) {
                return decide.call((WKNavigationResponsePolicy::Allow,));
            }
            if top {
                ivars.is_file.set(true);
            }
            let guard = &ivars.guard;
            let may = downloads()
                && guard.one_more_file(top, ivars.clicked.get())
                && guard.download(&text_of(answer.URL()));
            decide.call((if may {
                WKNavigationResponsePolicy::Download
            } else {
                WKNavigationResponsePolicy::Cancel
            },));
        }

        #[unsafe(method(webView:navigationAction:didBecomeDownload:))]
        fn action_downloads(
            &self,
            _view: &WKWebView,
            action: &WKNavigationAction,
            download: &WKDownload,
        ) {
            self.receive(download, unsafe { address(&action.request()) });
        }

        #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
        fn response_downloads(
            &self,
            _view: &WKWebView,
            response: &WKNavigationResponse,
            download: &WKDownload,
        ) {
            self.receive(download, text_of(unsafe { response.response() }.URL()));
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn started(&self, _view: &WKWebView, navigation: Option<&WKNavigation>) {
            self.ivars().load.set(navigation.map_or(null(), |n| n as *const WKNavigation));
            self.ivars().is_file.set(false);
            self.ivars().guard.started();
        }

        #[unsafe(method(webView:didReceiveServerRedirectForProvisionalNavigation:))]
        fn redirected(&self, _view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.ivars().guard.started();
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn failed_early(
            &self,
            _view: &WKWebView,
            navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            if self.ivars().is_under_way(navigation) {
                self.ivars().load.set(null());
                self.ivars().failed(error);
            }
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn committed(&self, _view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.ivars().load.set(null());
            self.ivars().guard.committed(true);
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, _view: &WKWebView, _navigation: Option<&WKNavigation>) {
            // Not while the next one is under way: that one's end is told.
            if self.ivars().load.get().is_null() {
                self.ivars().guard.send(PageEvent::Loaded(Ok(())));
            }
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn failed(&self, _view: &WKWebView, _nav: Option<&WKNavigation>, error: &NSError) {
            if self.ivars().load.get().is_null() {
                self.ivars().failed(error);
            }
        }

        /// A server's certificate, and one that wants a user and a password: it gets them from the
        /// user, when it is the page's own. They are kept as long as the app runs, by WebKit alone.
        /// A proxy, a client's certificate and the system's sign-in go WebKit's own way.
        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        fn challenged(
            &self,
            _view: &WKWebView,
            challenge: &NSURLAuthenticationChallenge,
            answer: &Credential,
        ) {
            use NSURLSessionAuthChallengeDisposition as Goes;

            let ivars = self.ivars();
            let space = challenge.protectionSpace();
            let method = space.authenticationMethod();
            if method.isEqualToString(unsafe { NSURLAuthenticationMethodServerTrust }) {
                let shown = judge_certificate(&space, &ivars.kit.store, answer);
                // The page's own server: a frame's error is no page of the pane's.
                let own = may_trust(&ivars.guard.under_way());
                if let Some(shown) = shown.filter(|(host, _)| own.as_ref() == Some(host)) {
                    ivars.refused.replace(Some(shown));
                }
                return;
            }
            let by_password = unsafe {
                [
                    NSURLAuthenticationMethodDefault,
                    NSURLAuthenticationMethodHTTPBasic,
                    NSURLAuthenticationMethodHTTPDigest,
                    NSURLAuthenticationMethodNTLM,
                ]
            };
            if space.isProxy() || !by_password.iter().any(|one| method.isEqualToString(one)) {
                return answer.call((Goes::PerformDefaultHandling, null_mut()));
            }
            let scheme = space.protocol().map(|scheme| scheme.to_string()).unwrap_or_default();
            let port = i64::try_from(space.port()).unwrap_or_default();
            let origin = shared::origin_in_parts(&scheme, &space.host().to_string(), port);
            let realm = space.realm().map(|realm| realm.to_string());
            let again = challenge.previousFailureCount() > 0;
            let Some(ask) = shared::login(&ivars.guard, origin, realm.as_deref(), again) else {
                return answer.call((Goes::CancelAuthenticationChallenge, null_mut()));
            };
            let answer = answer.copy();
            ivars.guard.ask_user(ask, ivars.guard.is_coming(), move |given| {
                let Answer::Login { user, password } = given else {
                    return answer.call((Goes::CancelAuthenticationChallenge, null_mut()));
                };
                let given = NSURLCredential::credentialWithUser_password_persistence(
                    &NSString::from_str(&user),
                    &NSString::from_str(&password),
                    NSURLCredentialPersistence::ForSession,
                );
                answer.call((Goes::UseCredential, Retained::as_ptr(&given).cast_mut()));
            });
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn crashed(&self, _view: &WKWebView) {
            self.ivars().load.set(null());
            self.ivars().guard.failed(LoadError::Crashed);
        }
    }

    unsafe impl WKUIDelegate for Delegate {
        /// A window the page asks for, or a link of its menu: only a pop-up is one, all else is the
        /// pane's to open.
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn new_window(
            &self,
            _view: &WKWebView,
            config: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            self.window_for(config, action, features)
        }

        #[unsafe(method(webViewDidClose:))]
        fn closed(&self, _view: &WKWebView) {
            self.ivars().guard.send(PageEvent::Closed);
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alerts(
            &self,
            _view: &WKWebView,
            text: &NSString,
            frame: &WKFrameInfo,
            told: &DynBlock<dyn Fn()>,
        ) {
            let told = told.copy();
            self.ask_dialog(frame, DialogKind::Alert, text, move |_| told.call(()));
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirms(
            &self,
            _view: &WKWebView,
            text: &NSString,
            frame: &WKFrameInfo,
            told: &DynBlock<dyn Fn(Bool)>,
        ) {
            let told = told.copy();
            self.ask_dialog(frame, DialogKind::Confirm, text, move |answer| {
                told.call((Bool::new(answer == Answer::Yes),));
            });
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompts(
            &self,
            _view: &WKWebView,
            text: &NSString,
            first: Option<&NSString>,
            frame: &WKFrameInfo,
            told: &DynBlock<dyn Fn(*mut NSString)>,
        ) {
            let told = told.copy();
            let first = first.map(|first| first.to_string()).unwrap_or_default();
            let kind = DialogKind::Prompt(clean_line(&first));
            self.ask_dialog(frame, kind, text, move |answer| match answer {
                Answer::Text(text) => {
                    let text = NSString::from_str(&text);
                    told.call((Retained::as_ptr(&text).cast_mut(),));
                }
                _ => told.call((null_mut(),)),
            });
        }

        /// Camera and microphone, from macOS 12 on: before it there are none for a page.
        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn capture(
            &self,
            _view: &WKWebView,
            origin: &WKSecurityOrigin,
            _frame: &WKFrameInfo,
            kind: WKMediaCaptureType,
            decide: &DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            let kinds: &'static [Permission] = match kind {
                WKMediaCaptureType::Camera => &[Permission::Camera],
                WKMediaCaptureType::Microphone => &[Permission::Microphone],
                WKMediaCaptureType::CameraAndMicrophone => {
                    &[Permission::Camera, Permission::Microphone]
                }
                _ => &[],
            };
            let decide = decide.copy();
            shared::ask_permissions(&self.ivars().guard, origin_named(origin), kinds, move |yes| {
                decide.call((if yes {
                    WKPermissionDecision::Grant
                } else {
                    WKPermissionDecision::Deny
                },));
            });
        }

        /// The page's own file field: the user picks what it gets.
        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn choose_files(
            &self,
            view: &WKWebView,
            wants: &WKOpenPanelParameters,
            _frame: &WKFrameInfo,
            told: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            let Some(window) = view.window() else { return told.call((null_mut(),)) };
            let panel = NSOpenPanel::openPanel(self.mtm());
            panel.setAllowsMultipleSelection(unsafe { wants.allowsMultipleSelection() });
            panel.setCanChooseDirectories(unsafe { wants.allowsDirectories() });
            let (told, picked) = (told.copy(), panel.clone());
            let done = RcBlock::new(move |answer: NSModalResponse| {
                let files = (answer == NSModalResponseOK).then(|| picked.URLs());
                told.call((files.as_ref().map_or(null_mut(), |f| Retained::as_ptr(f).cast_mut()),));
            });
            panel.beginSheetModalForWindow_completionHandler(&window, &done);
        }
    }

    impl Delegate {
        /// Its address, title or history changed.
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observed(
            &self,
            _key: Option<&NSString>,
            _object: Option<&AnyObject>,
            _change: Option<&NSDictionary>,
            _context: *mut c_void,
        ) {
            self.ivars().guard.send(PageEvent::Changed);
        }
    }
);

/// `origin` as [`origin_of`] writes one.
fn origin_named(origin: &WKSecurityOrigin) -> String {
    let (scheme, host, port) = unsafe { (origin.protocol(), origin.host(), origin.port()) };
    let port = i64::try_from(port).unwrap_or_default();
    shared::origin_in_parts(&scheme.to_string(), &host.to_string(), port)
}

impl Delegate {
    fn new(mtm: MainThreadMarker, ivars: DelegateIvars) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }

    fn window_for(
        &self,
        config: &WKWebViewConfiguration,
        action: &WKNavigationAction,
        features: &WKWindowFeatures,
    ) -> Option<Retained<WKWebView>> {
        let ivars = self.ivars();
        let guard = &ivars.guard;
        let to = unsafe { address(&action.request()) };
        match ivars.hands.picked() {
            Some(Row::Browser) => {
                guard.outside(&to);
                return None;
            }
            Some(_) => {
                guard.tab(&to, false);
                return None;
            }
            None => {}
        }
        let wish = Wish {
            // WebKit does not say it.
            name: String::new(),
            has_size: unsafe { features.width().is_some() || features.height().is_some() },
            clicked: ivars.hands.clicked(),
            background: is_behind(action),
        };
        if !guard.new_window(&to, &wish) {
            return None;
        }
        match self.open_popup(config) {
            Ok(view) => Some(view),
            Err(e) => {
                log::error!("browser pane: a pop-up: {e}");
                guard.send(PageEvent::PopupBlocked(to));
                None
            }
        }
    }

    /// The view of the pop-up the guard lets the page have, made of the page's own configuration as
    /// WebKit wants it. The pane has it from here on.
    fn open_popup(&self, config: &WKWebViewConfiguration) -> Result<Retained<WKWebView>, String> {
        let ivars = self.ivars();
        let rules = COMPILED.with_borrow(Clone::clone).ok_or("no rule list")?;
        // It is on the opener's already, whose content controller this one is: once more does not
        // harm, and a page without it is none.
        unsafe { config.userContentController().addContentRuleList(&rules) };
        let (tx, events) = async_channel::unbounded();
        let (guard, open) = ivars.guard.popup(tx);
        let page = Page::make(ivars.kit.clone(), config, guard, Some(open))?;
        let view = Retained::into_super(page.view.clone());
        ivars.guard.send(PageEvent::Popup(Box::new(page), events));
        Ok(view)
    }

    /// `alert`, `confirm` and `prompt`: unanswered they are cancelled.
    fn ask_dialog(
        &self,
        frame: &WKFrameInfo,
        kind: DialogKind,
        text: &NSString,
        told: impl FnOnce(Answer) + 'static,
    ) {
        let guard = &self.ivars().guard;
        let origin = unsafe { origin_named(&frame.securityOrigin()) };
        // An empty frame has none: it is the page's.
        let origin = if origin.is_empty() { origin_of(&guard.page()) } else { origin };
        guard.ask_user(
            Ask::Dialog { origin, kind, text: clean_text(&text.to_string()) },
            false,
            told,
        );
    }

    /// `download` of the file at `from` begins, which the guard has let.
    fn receive(&self, download: &WKDownload, from: String) {
        let ivars = self.ivars();
        let receiver = Receiver::new(
            self.mtm(),
            ReceiverIvars {
                guard: ivars.guard.clone(),
                store: ivars.kit.store.clone(),
                from,
                waiting: Rc::downgrade(&ivars.waiting),
                of: Cell::new(None),
                path: RefCell::default(),
                ended: Cell::new(None),
            },
        );
        unsafe { download.setDelegate(Some(ProtocolObject::from_ref(&*receiver))) };
        ivars.waiting.borrow_mut().push(receiver);
    }
}

/// Why a download ended without its file.
fn why(error: &NSError) -> &'static str {
    let under = error.userInfo().objectForKey(unsafe { NSUnderlyingErrorKey });
    let under = under.and_then(|under| under.downcast::<NSError>().ok());
    let is_full = |error: &NSError| {
        let full = [("NSPOSIXErrorDomain", 28), ("NSCocoaErrorDomain", 640)];
        full.contains(&(error.domain().to_string().as_str(), error.code()))
    };
    if is_full(error) || under.is_some_and(|under| is_full(&under)) {
        return "The disk is full";
    }
    match error.code() {
        _ if !error.domain().isEqualToString(unsafe { NSURLErrorDomain }) => {
            "It ended before the file was complete"
        }
        -3007..=-3000 => "The file could not be written",
        -1001 | -1005..=-1003 | -1009 => "The connection was lost",
        _ => "It ended before the file was complete",
    }
}

/// Marks the file at `path` as one from the web, so macOS checks it before it is opened. Its
/// address stays out: every program can read that mark.
fn quarantine(path: &Path) {
    let text = NSString::from_str;
    let (kind, agent) = (text("LSQuarantineTypeWebDownload"), text("Trunkr"));
    let keys = [&*text("LSQuarantineType"), &*text("LSQuarantineAgentName")];
    let mark = NSDictionary::<NSString, NSString>::from_slices(&keys, &[&*kind, &*agent]);
    let file = NSURL::fileURLWithPath(&text(&path.to_string_lossy()));
    let set =
        unsafe { file.setResourceValue_forKey_error(Some(&mark), NSURLQuarantinePropertiesKey) };
    if let Err(e) = set {
        log::warn!("browser pane: no mark on a download: {}", e.localizedDescription());
    }
}

pub struct ReceiverIvars {
    guard: Rc<Guard>,
    store: Store,
    from: String,
    /// Where it is until it has a file: its page's.
    waiting: Weak<RefCell<Vec<Retained<Receiver>>>>,
    /// How long the server says the file is.
    of: Cell<Option<u64>>,
    path: RefCell<Option<PathBuf>>,
    ended: Cell<Option<State>>,
}

define_class!(
    /// Hears of one download, and names its file.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TrunkrBrowserDownload"]
    #[ivars = ReceiverIvars]
    pub struct Receiver;

    unsafe impl NSObjectProtocol for Receiver {}

    unsafe impl WKDownloadDelegate for Receiver {
        #[unsafe(method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:))]
        fn decide_file(
            &self,
            download: &WKDownload,
            response: &NSURLResponse,
            suggested: &NSString,
            decide: &DynBlock<dyn Fn(*mut NSURL)>,
        ) {
            let ivars = self.ivars();
            // The run has one, and may be refused before this is through.
            let (_here, receiver) = (self.retain(), self.retain());
            self.waits_no_more();
            ivars.of.set(u64::try_from(response.expectedContentLength()).ok().filter(|of| *of > 0));
            let came_from = text_of(response.URL());
            let may = came_from.is_empty()
                || came_from == ivars.from
                || ivars.guard.may_send(&ivars.from, &came_from);
            let path = may.then(|| shared::file_for(&suggested.to_string())).flatten();
            let path = path.filter(|path| {
                ivars.path.replace(Some(path.clone()));
                let run = Receiving { download: download.retain(), receiver };
                ivars.guard.load_begins(path.clone(), run)
            });
            let Some(path) = path else { return decide.call((null_mut(),)) };
            let file = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            decide.call((Retained::as_ptr(&file).cast_mut(),));
        }

        /// Nobody is asked while its server sends it on: a public page's file comes from no server
        /// here.
        #[unsafe(method(download:willPerformHTTPRedirection:newRequest:decisionHandler:))]
        fn redirected(
            &self,
            _download: &WKDownload,
            _response: &NSHTTPURLResponse,
            request: &NSURLRequest,
            decide: &DynBlock<dyn Fn(WKDownloadRedirectPolicy)>,
        ) {
            let may = self.ivars().guard.may_send(&self.ivars().from, &address(request));
            decide.call((if may {
                WKDownloadRedirectPolicy::Allow
            } else {
                WKDownloadRedirectPolicy::Cancel
            },));
        }

        /// A certificate the user went past for the page holds for its files; a log-in WebKit knows
        /// from the page.
        #[unsafe(method(download:didReceiveAuthenticationChallenge:completionHandler:))]
        fn challenged(
            &self,
            _download: &WKDownload,
            challenge: &NSURLAuthenticationChallenge,
            answer: &Credential,
        ) {
            judge_certificate(&challenge.protectionSpace(), &self.ivars().store, answer);
        }

        #[unsafe(method(downloadDidFinish:))]
        fn finished(&self, _download: &WKDownload) {
            if let Some(path) = &*self.ivars().path.borrow() {
                quarantine(path);
            }
            self.ivars().ended.set(Some(State::Done));
        }

        #[unsafe(method(download:didFailWithError:resumeData:))]
        fn failed(&self, _download: &WKDownload, error: &NSError, _resume: Option<&NSData>) {
            let this = self.retain();
            self.waits_no_more();
            this.ivars().ended.set(Some(State::Failed(why(error))));
        }
    }
);

impl Receiver {
    fn new(mtm: MainThreadMarker, ivars: ReceiverIvars) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }

    /// Its page has it no more: it may be gone with that.
    fn waits_no_more(&self) {
        if let Some(waiting) = self.ivars().waiting.upgrade() {
            waiting.borrow_mut().retain(|one| !std::ptr::eq(&**one, self));
        }
    }
}

/// A download that has a file.
struct Receiving {
    download: Retained<WKDownload>,
    receiver: Retained<Receiver>,
}

impl Receiving {
    fn got(&self) -> u64 {
        u64::try_from(self.download.progress().completedUnitCount()).unwrap_or_default()
    }
}

impl Run for Receiving {
    fn from(&self) -> &str {
        &self.receiver.ivars().from
    }

    fn state(&self) -> State {
        let ivars = self.receiver.ivars();
        ivars.ended.get().unwrap_or_else(|| State::Running { got: self.got(), of: ivars.of.get() })
    }

    /// WebKit checks no file: none waits for the user.
    fn keep(&self) -> bool {
        false
    }

    /// WebKit leaves the part file, to go on later.
    fn end(&self) {
        let ivars = self.receiver.ivars();
        let ended = ivars.ended.get();
        let Some(path) = ivars.path.borrow().clone().filter(|_| ended != Some(State::Done)) else {
            return;
        };
        // Never one that somebody else put there under its name, which is why it failed.
        let empty = std::fs::metadata(&path).is_ok_and(|file| file.len() == 0);
        let ours = self.got() > 0 || empty;
        let part_goes = move || {
            if ours {
                let _ = std::fs::remove_file(&path);
            }
        };
        if ended.is_some() {
            return part_goes();
        }
        part_goes();
        let gone = RcBlock::new(move |_: *mut NSData| part_goes());
        unsafe { self.download.cancel(Some(&gone)) };
    }
}

/// gpui's view of `window`, which the page lies beside.
pub fn host_view(window: &gpui::Window) -> Option<Retained<NSView>> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    let view = handle.ns_view.as_ptr().cast::<NSView>();
    // SAFETY: gpui's handle is its live NSView, and the window outlives this call.
    unsafe { Retained::retain(view) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_keeps_its_id_and_replaces_a_broken_one() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("browser-panes");
        let shared = Store::Shared.mac_id_file().unwrap();
        let first = store_id(&folder, &shared).unwrap();
        assert_eq!(store_id(&folder, &shared).unwrap(), first);
        std::fs::write(folder.join(&shared), "not a uuid").unwrap();
        let second = store_id(&folder, &shared).unwrap();
        assert_ne!(second, first);
        assert!(!second.is_nil());
        assert_eq!(store_id(&folder, &shared).unwrap(), second);
    }

    #[test]
    fn a_failed_load_says_why() {
        let error = |code: isize| NSError::new(code, unsafe { NSURLErrorDomain });
        assert_eq!(load_error(&error(-999)), None);
        assert_eq!(load_error(&error(-1004)), Some(LoadError::Refused));
        let untrusted = LoadError::Certificate(CertificateWhy::Untrusted);
        assert_eq!(load_error(&error(-1202)), Some(untrusted));
        assert_eq!(load_error(&error(-1022)), Some(LoadError::Other(-1022)));
    }

    #[test]
    fn a_download_says_why_it_failed() {
        let error = |domain: &str, code| NSError::new(code, &NSString::from_str(domain));
        let network = |code| NSError::new(code, unsafe { NSURLErrorDomain });
        assert_eq!(why(&network(-1005)), "The connection was lost");
        assert_eq!(why(&network(-3003)), "The file could not be written");
        assert_eq!(why(&network(-999)), "It ended before the file was complete");
        assert_eq!(why(&error("NSPOSIXErrorDomain", 28)), "The disk is full");
        assert_eq!(why(&error("NSCocoaErrorDomain", 640)), "The disk is full");
    }
}
