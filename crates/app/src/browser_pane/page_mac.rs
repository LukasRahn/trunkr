//! A browser pane's page on macOS: a WKWebView (the system's WebKit) beside gpui's view in the
//! app's window, locked down as the Windows page ([`super::page`] there):
//! - its data store is the pane's [`Store`]: the shared one keeps its logins, one per data folder;
//!   a file's page has one that nothing keeps (`nonPersistentDataStore`), new for every page;
//! - no bridge into the page (no script message handlers, no injected scripts), no inspector, no
//!   context menu, no JavaScript dialogs (no UI delegate method for them: WebKit answers them
//!   itself), no file dropped onto it;
//! - camera and microphone refused, downloads cancelled, a new window only after a click and as a
//!   tab of the app's (one that would talk back to the page loads in its place), no credential
//!   prompt, no external program for a link without the user's word;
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
//! main thread; a callback only sends a [`PageEvent`].

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::rc::Rc;

use async_channel::Sender;
use block2::{DynBlock, RcBlock};
use gpui::{Bounds, Pixels};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSMenu, NSResponder, NSView};
use objc2_foundation::{
    NSDate, NSDictionary, NSError, NSKeyValueObservingOptions,
    NSObjectNSKeyValueObserverRegistration, NSPoint, NSRect, NSSize, NSString, NSURL,
    NSURLAuthenticationChallenge, NSURLAuthenticationMethodClientCertificate,
    NSURLAuthenticationMethodServerTrust, NSURLCredential, NSURLErrorDomain, NSURLRequest,
    NSURLSessionAuthChallengeDisposition, NSUUID,
};
use objc2_web_kit::{
    WKAudiovisualMediaTypes, WKContentRuleList, WKContentRuleListStore, WKFrameInfo,
    WKMediaCaptureType, WKNavigation, WKNavigationAction, WKNavigationActionPolicy,
    WKNavigationDelegate, WKNavigationResponse, WKNavigationResponsePolicy, WKNavigationType,
    WKPermissionDecision, WKSecurityOrigin, WKUIDelegate, WKUserContentController, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataStore, WKWindowFeatures,
};
use trunkr_core::browser_pane::{CertificateWhy, LoadError, Store, Zone, webkit_rules};
use trunkr_core::page_asks::{Answer, AskId};

use super::guard::{
    Chords, Done, Guard, Known, Loads, NO_RULES, PageEvent, PageState, Redirect, Wish, is_blank,
};

/// The properties whose change the pane reads again.
const OBSERVED: [&str; 4] = ["URL", "title", "canGoBack", "canGoForward"];

/// The id file of the data store claude.ai had for itself in older versions (#691).
const CLAUDE_STORE_ID: &str = "claude-store-id";

/// WebKit's number for the middle button.
const MIDDLE: isize = 4;

/// The name the rule list is compiled under.
const RULES: &str = "trunkr-near";

thread_local! {
    /// The rule list, compiled at the first page of a run.
    static COMPILED: RefCell<Option<Retained<WKContentRuleList>>> = const { RefCell::new(None) };
}

/// One pane's page. Dropping it closes the page.
pub struct Page {
    /// gpui's view: the page lies over it, in the same superview.
    host: Retained<NSView>,
    view: Retained<PageView>,
    delegate: Retained<Delegate>,
    store: Store,
    /// Where it was put last, in the window's points, its zoom and gpui's view's height (AppKit
    /// counts from the bottom); `None` while hidden.
    placed: Cell<Option<(Bounds<Pixels>, f64, f64)>>,
    /// Its media is suspended: WebKit wants suspend and resume in pairs.
    muted: Cell<bool>,
}

/// WebKit opens its inspector from its own menu only: the pane's menu does not offer it.
pub const DEV_TOOLS: bool = false;
/// A failed load leaves the page before it as it was.
pub const ERROR_IS_A_PAGE: bool = false;
/// The page is a view over gpui's: it hides while something of the app lies over it.
pub const LIES_UNDER: bool = false;
/// A certificate WebKit refuses has no way past it here.
pub const MAY_TRUST: bool = false;
/// Picking an element needs a world of the app's own in the page.
pub const PICKS: bool = false;
/// What [`Page::console`] hears.
pub const CONSOLE: &str = "not read here";

/// Whether `url` shows past a certificate the user waved through ([`MAY_TRUST`]).
pub fn is_unchecked(_store: &Store, _url: &str) -> bool {
    false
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
        _chords: Chords,
        events: Sender<PageEvent>,
    ) -> Result<Page, String> {
        let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
        let superview = unsafe { host.superview() }.ok_or("gpui's view has no superview")?;
        let data = data_store(folder, &store, mtm)?;
        let config = unsafe { WKWebViewConfiguration::new(mtm) };
        unsafe {
            config.setWebsiteDataStore(&data);
            // Autoplay alone is allowed: a feed starts the next video on a swipe, no gesture.
            config.setMediaTypesRequiringUserActionForPlayback(WKAudiovisualMediaTypes::None);
            // No AirPlay picker on a video: it would hand the page to another device.
            config.setAllowsAirPlayForMediaPlayback(false);
            let prefs = config.preferences();
            prefs.setJavaScriptCanOpenWindowsAutomatically(false);
            // A video's full screen is a window of its own, outside the pane. Before macOS 12.3
            // there is no such setting, nor element full screen: the message would abort the app.
            if prefs.respondsToSelector(sel!(setElementFullscreenEnabled:)) {
                let _: () = msg_send![&*prefs, setElementFullscreenEnabled: false];
            }
        }
        let guard = Guard::new(known, loads, events.clone());
        let ivars = DelegateIvars { guard: guard.clone(), load: Cell::new(null()) };
        let delegate = Delegate::new(mtm, ivars);
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
        let view = PageView::new(mtm, frame, &config, events);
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
                view.setInspectable(false);
            }
            view.setHidden(true);
            for key in OBSERVED {
                view.addObserver_forKeyPath_options_context(
                    &delegate,
                    &NSString::from_str(key),
                    NSKeyValueObservingOptions::empty(),
                    null_mut(),
                );
            }
            superview.addSubview(&view);
        }
        // Nothing is loaded before: a rule must not be missing.
        rule_then_ready(folder, unsafe { config.userContentController() }, guard, mtm)?;
        Ok(Page { host, view, delegate, store, placed: Cell::new(None), muted: Cell::new(false) })
    }

    /// The store it was made in: a page of another one needs another `Page`.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Its downloads are another pane's from here on.
    pub fn loads_go_to(&self, loads: &Rc<Loads>) {
        self.delegate.ivars().guard.loads_go_to(loads);
    }

    /// The address of the page shown, by what came: a script never changes its host.
    pub fn committed(&self) -> String {
        self.delegate.ivars().guard.page()
    }

    /// Loads `url`, which the user typed or picked and the caller has judged
    /// ([`trunkr_core::browser_pane`]); the guard judges every navigation again.
    pub fn navigate(&self, url: &str, zone: Zone) {
        self.delegate.ivars().guard.ask(url, zone);
        let Some(address) = NSURL::URLWithString(&NSString::from_str(url)) else {
            log::error!("browser pane: no URL in {url:?}");
            return;
        };
        unsafe { self.view.loadRequest(&NSURLRequest::requestWithURL(&address)) };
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
        self.delegate.ivars().guard.answer(id, answer);
    }

    /// Whether the page may lead to `url` without a question.
    pub fn leads_to(&self, url: &str) -> bool {
        self.delegate.ivars().guard.leads_to(url)
    }

    /// Not here ([`MAY_TRUST`]).
    pub fn trust_host(&self) {}

    /// The next match of `text` in the page (the one before, not `forward`), round its end.
    /// WebKit selects it; how many there are nobody hears.
    pub fn find(&self, text: &str, forward: bool) {
        if text.is_empty() {
            return self.end_find();
        }
        self.script(&super::find_script(text, forward));
    }

    /// Nothing is looked for any more.
    pub fn end_find(&self) {
        self.script("getSelection().removeAllRanges()");
    }

    /// Runs `js` in the page, whose answer nobody reads: the page gets no way back to the app.
    pub fn script(&self, js: &str) {
        unsafe { self.view.evaluateJavaScript_completionHandler(&NSString::from_str(js), None) };
    }

    /// Nothing runs in a page of WebKit's yet: no value.
    pub fn run(&self, _js: &str, done: Done<Option<String>>) {
        done(None);
    }

    /// No picture of a page yet.
    pub fn picture(&self, _at: Option<[f64; 4]>, done: Done<Option<Vec<u8>>>) {
        done(None);
    }

    /// Nothing is heard of a page's console yet.
    pub fn console(&self, done: Done<Vec<String>>) {
        done(Vec::new());
    }

    /// Not here ([`DEV_TOOLS`]).
    pub fn dev_tools(&self) {}

    /// Whether it plays a sound: what a hidden page plays is paused ([`Page::mute`]).
    pub fn plays(&self) -> bool {
        false
    }

    /// Its address, title and history.
    pub fn state(&self) -> Option<PageState> {
        unsafe {
            let url = self.view.URL().and_then(|u| u.absoluteString());
            Some(PageState {
                url: url.map(|u| u.to_string()).unwrap_or_default(),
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
        let host = self.host.frame();
        let key = at.map(|(b, zoom)| (b, zoom, host.size.height));
        if self.placed.get() == key {
            return;
        }
        self.placed.set(key);
        let Some((b, zoom)) = at else {
            self.release_keys();
            self.view.setHidden(true);
            return;
        };
        let (x, y) = (f64::from(f32::from(b.origin.x)), f64::from(f32::from(b.origin.y)));
        let (w, h) = (f64::from(f32::from(b.size.width)), f64::from(f32::from(b.size.height)));
        // gpui's view fills its superview; AppKit counts from the bottom unless it is flipped.
        let flipped = unsafe { self.host.superview() }.is_some_and(|s| s.isFlipped());
        let top =
            if flipped { host.origin.y + y } else { host.origin.y + host.size.height - y - h };
        let frame = NSRect::new(NSPoint::new(host.origin.x + x, top), NSSize::new(w, h));
        unsafe {
            self.view.setFrame(frame);
            self.view.setPageZoom(zoom);
            self.view.setHidden(false);
        }
    }

    /// Silences the page, or gives it its sound back: WebKit has no mute of its own, so its media
    /// pauses while hidden and goes on when shown again.
    pub fn mute(&self, muted: bool) {
        if self.muted.replace(muted) == muted {
            return;
        }
        if self.view.respondsToSelector(sel!(setAllMediaPlaybackSuspended:completionHandler:)) {
            unsafe { self.view.setAllMediaPlaybackSuspended_completionHandler(muted, None) };
        }
    }

    /// The window moved: a WKWebView's popups follow it by themselves.
    pub fn moved(&self) {}

    /// Whether the page has the keyboard.
    pub fn focused(&self) -> bool {
        let Some(responder) = self.view.window().and_then(|w| w.firstResponder()) else {
            return false;
        };
        let responder: &AnyObject = &responder;
        responder.downcast_ref::<NSView>().is_some_and(|v| v.isDescendantOf(&self.view))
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
            window.makeFirstResponder(Some(&self.host));
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.delegate.ivars().guard.no_more();
        self.release_keys();
        unsafe {
            for key in OBSERVED {
                self.view.removeObserver_forKeyPath(&self.delegate, &NSString::from_str(key));
            }
            self.view.setNavigationDelegate(None);
            self.view.setUIDelegate(None);
            self.view.stopLoading();
            self.view.removeFromSuperview();
        }
    }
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
    let folder = folder.join("rules");
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let at = NSURL::fileURLWithPath(&NSString::from_str(&folder.to_string_lossy()));
    let store = unsafe { WKContentRuleListStore::storeWithURL(Some(&at), mtm) }
        .ok_or("WebKit has no place for the rule list")?;
    let done = RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
        // SAFETY: WebKit hands over a live list or null.
        let Some(list) = (unsafe { Retained::retain(list) }) else {
            // SAFETY: likewise for its error.
            let why = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
            log::error!("browser pane: the rule list: {}", why.unwrap_or_default());
            return guard.send(PageEvent::Failed(NO_RULES.into()));
        };
        unsafe { rules.addContentRuleList(&list) };
        COMPILED.with(|c| *c.borrow_mut() = Some(list));
        guard.send(PageEvent::Ready);
    });
    unsafe {
        store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
            Some(&NSString::from_str(RULES)),
            Some(&NSString::from_str(&webkit_rules())),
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

/// The view, so the pane hears when it takes the keyboard, and the context menu stays empty.
pub struct PageViewIvars {
    events: Sender<PageEvent>,
}

define_class!(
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
                let _ = self.ivars().events.try_send(PageEvent::Focus(true));
            }
            took
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            let gave: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            if gave {
                let _ = self.ivars().events.try_send(PageEvent::Focus(false));
            }
            gave
        }

        /// No context menu: an empty one does not show.
        #[unsafe(method(willOpenMenu:withEvent:))]
        fn will_open_menu(&self, menu: &NSMenu, _event: &NSEvent) {
            menu.removeAllItems();
        }
    }
);

impl PageView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        config: &WKWebViewConfiguration,
        events: Sender<PageEvent>,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(PageViewIvars { events });
        unsafe { msg_send![super(this), initWithFrame: frame, configuration: config] }
    }
}

/// The guard and what the pane hears of the page.
pub struct DelegateIvars {
    guard: Rc<Guard>,
    /// The load under way, null once its page is there or it ended: another load's end is not
    /// this one's. Only ever compared.
    load: Cell<*const WKNavigation>,
}

impl DelegateIvars {
    /// Whether `navigation` is the load under way.
    fn is_under_way(&self, navigation: Option<&WKNavigation>) -> bool {
        navigation.map_or(null(), |n| n as *const WKNavigation) == self.load.get()
    }

    /// The load ended with `error`.
    fn failed(&self, error: &NSError) {
        match load_error(error) {
            Some(error) => self.guard.send(PageEvent::Loaded(Err(error))),
            None => self.guard.stopped(),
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
        /// Every frame's moves, redirects included (they ask again). No target frame is a new
        /// window, which WebKit asks for only on a click: refused, its address loads here.
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_action(
            &self,
            view: &WKWebView,
            action: &WKNavigationAction,
            decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let guard = &self.ivars().guard;
            let request = unsafe { action.request() };
            let url = request.URL().and_then(|u| u.absoluteString()).map(|u| u.to_string());
            let frame: Option<Retained<WKFrameInfo>> = unsafe { action.targetFrame() };
            let kind = unsafe { action.navigationType() };
            let clicked =
                kind == WKNavigationType::LinkActivated || kind == WKNavigationType::FormSubmitted;
            let redirect =
                if self.ivars().load.get().is_null() { Redirect::No } else { Redirect::Maybe };
            let allowed = match (&url, &frame) {
                (Some(url), Some(frame)) if unsafe { frame.isMainFrame() } => {
                    guard.top(url, redirect, clicked)
                }
                (Some(url), Some(_)) => guard.frame(url),
                _ => false,
            };
            decide.call((if allowed {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            },));
            if let (Some(url), None) = (&url, &frame) {
                let (keys, button) = unsafe { (action.modifierFlags(), action.buttonNumber()) };
                let background = keys.contains(NSEventModifierFlags::Command) || button == MIDDLE;
                let wish = Wish { clicked: true, background, ..Wish::default() };
                if guard.new_window(url, &wish) && !is_blank(url) {
                    unsafe { view.loadRequest(&request) };
                }
            }
        }

        /// What the page cannot show would be a download: cancelled.
        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_response(
            &self,
            _view: &WKWebView,
            response: &WKNavigationResponse,
            decide: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            let shows = unsafe { response.canShowMIMEType() };
            decide.call((if shows {
                WKNavigationResponsePolicy::Allow
            } else {
                WKNavigationResponsePolicy::Cancel
            },));
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn started(&self, _view: &WKWebView, navigation: Option<&WKNavigation>) {
            self.ivars().load.set(navigation.map_or(null(), |n| n as *const WKNavigation));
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

        /// No credential prompt (an https iframe answering 401); the server's certificate and a
        /// client certificate go WebKit's own way.
        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        fn challenged(
            &self,
            _view: &WKWebView,
            challenge: &NSURLAuthenticationChallenge,
            answer: &DynBlock<dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential)>,
        ) {
            let method = challenge.protectionSpace().authenticationMethod();
            let own = unsafe {
                method.isEqualToString(NSURLAuthenticationMethodServerTrust)
                    || method.isEqualToString(NSURLAuthenticationMethodClientCertificate)
            };
            let disposition = if own {
                NSURLSessionAuthChallengeDisposition::PerformDefaultHandling
            } else {
                NSURLSessionAuthChallengeDisposition::CancelAuthenticationChallenge
            };
            answer.call((disposition, null_mut()));
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn crashed(&self, _view: &WKWebView) {
            self.ivars().load.set(null());
            self.ivars().guard.send(PageEvent::Loaded(Err(LoadError::Crashed)));
        }
    }

    unsafe impl WKUIDelegate for Delegate {
        /// Handled without a window of its own: nothing opens.
        #[unsafe(method(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn new_window(
            &self,
            _view: &WKWebView,
            _config: &WKWebViewConfiguration,
            _action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> *mut WKWebView {
            null_mut()
        }

        /// Camera and microphone: refused.
        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn capture(
            &self,
            _view: &WKWebView,
            _origin: &WKSecurityOrigin,
            _frame: &WKFrameInfo,
            _kind: WKMediaCaptureType,
            decide: &DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            decide.call((WKPermissionDecision::Deny,));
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

impl Delegate {
    fn new(mtm: MainThreadMarker, ivars: DelegateIvars) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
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
}
