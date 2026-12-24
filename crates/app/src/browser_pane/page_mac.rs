//! A browser pane's page on macOS: a WKWebView (the system's WebKit) beside gpui's view in the
//! app's window, locked down as the Windows page ([`super::page`] there) and Electron's
//! `main/browser-panes.ts` (#1226, #487):
//! - a local page: a data store of its own that nothing keeps (`nonPersistentDataStore`), new for
//!   every page, so nothing of a page survives it or mixes with another pane's. A feed page: the
//!   one persistent store every feed pane shares, one per data folder ([`kept_store`]), so a login
//!   to a feed stays (#299); claude.ai's likewise in a store of its own (#691);
//! - no bridge into the page (no script message handlers, no injected scripts), no inspector, no
//!   context menu, no JavaScript dialogs (no UI delegate method for them: WebKit answers them
//!   itself), no file dropped onto it;
//! - camera and microphone refused, downloads cancelled, new windows refused (no popup, no system
//!   browser), no credential prompt, no external program for a link;
//! - the top frame stays on loopback, a feed or a file's folder (#691), whichever the address bar picked ([`top_frame_url`]),
//!   through every navigation and redirect; a subframe may load http(s) and about:blank only (no
//!   loopback one under a feed), so no frame hands off to an OS program. A navigation whose address
//!   cannot be read is refused.
//!
//! What it does NOT protect against: a bug in the browser engine exploitable from web content (its
//! sandbox has to hold then, as in Safari), and what the page fetches for itself.
//!
//! Unlike the Windows page this view lies OVER gpui's drawing, so it shows wherever it is placed;
//! the pane hides it whenever anything of the app lies over it, as on Windows. Every call and
//! callback runs on the main thread; a callback only sends a [`PageEvent`].

use std::cell::Cell;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;

use async_channel::Sender;
use block2::DynBlock;
use gpui::{Bounds, Pixels};
use manifold_core::browser_pane::{Kept, Zone, host_of, subframe_allowed, top_frame_url};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSEvent, NSMenu, NSResponder, NSView};
use objc2_foundation::{
    NSDictionary, NSError, NSKeyValueObservingOptions, NSObjectNSKeyValueObserverRegistration,
    NSPoint, NSRect, NSSize, NSString, NSURL, NSURLAuthenticationChallenge,
    NSURLAuthenticationMethodClientCertificate, NSURLAuthenticationMethodServerTrust,
    NSURLCredential, NSURLErrorDomain, NSURLRequest, NSURLSessionAuthChallengeDisposition, NSUUID,
};
use objc2_web_kit::{
    WKAudiovisualMediaTypes, WKFrameInfo, WKMediaCaptureType, WKNavigation, WKNavigationAction,
    WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationResponse,
    WKNavigationResponsePolicy, WKPermissionDecision, WKSecurityOrigin, WKUIDelegate, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataStore, WKWindowFeatures,
};

/// What the page tells its pane.
pub enum PageEvent {
    /// The page exists: what was asked of it before can happen now.
    Ready,
    /// It could not be made. WebKit makes its view at once; kept for the Windows page's shape.
    #[allow(dead_code)]
    Failed(String),
    /// Its address, title or history changed: read them again.
    Changed,
    /// A top-frame load started.
    Loading,
    /// A top-frame load ended; with why, when it failed (its web process ended, too).
    Loaded(Option<String>),
    /// A navigation to this host was refused.
    Blocked(String),
    /// The page took the keyboard, or gave it up.
    Focus(bool),
    /// Its browser ended. WebKit only loses a page's web process, which a reload brings back.
    #[allow(dead_code)]
    Gone,
}

/// What the pane shows of its page.
pub struct PageState {
    pub url: String,
    pub title: String,
    pub can_back: bool,
    pub can_forward: bool,
}

/// The properties whose change the pane reads again.
const OBSERVED: [&str; 4] = ["URL", "title", "canGoBack", "canGoForward"];

/// The id file of the feeds' persistent data store, in the data folder's `browser-panes`.
const FEED_STORE_ID: &str = "feed-store-id";
/// The id file of claude.ai's persistent data store (#691), beside the feeds' one.
const CLAUDE_STORE_ID: &str = "claude-store-id";

/// One pane's page. Dropping it closes the page.
pub struct Page {
    /// gpui's view: the page lies over it, in the same superview.
    host: Retained<NSView>,
    view: Retained<PageView>,
    delegate: Retained<Delegate>,
    /// Made in a kept store ([`kept_store`]), not one of its own.
    kept: Option<Kept>,
    /// Where it was put last, in the window's points, its zoom and gpui's view's height (AppKit
    /// counts from the bottom); `None` while hidden.
    placed: Cell<Option<(Bounds<Pixels>, f64, f64)>>,
    /// Its media is suspended: WebKit wants suspend and resume in pairs.
    muted: Cell<bool>,
}

/// WebKit opens its inspector from its own menu only, and the feeds' store is not cleared from
/// here yet: the pane's menu offers neither.
pub const DEV_TOOLS: bool = false;
pub const SIGN_OUT: bool = false;

impl Page {
    /// Makes a page beside `host` (gpui's view), in the kept store of `kept` and else in a
    /// store of its own, the kept stores' ids in `folder`; [`PageEvent::Ready`] follows.
    pub fn open(
        host: Retained<NSView>,
        folder: &Path,
        kept: Option<Kept>,
        events: Sender<PageEvent>,
    ) -> Result<Page, String> {
        let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
        let superview = unsafe { host.superview() }.ok_or("gpui's view has no superview")?;
        let store = match kept {
            Some(kept) => kept_store(folder, kept, mtm)?,
            None => unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) },
        };
        let config = unsafe { WKWebViewConfiguration::new(mtm) };
        unsafe {
            config.setWebsiteDataStore(&store);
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
        let zone = Cell::new(Zone::first(kept));
        let delegate = Delegate::new(mtm, DelegateIvars { events: events.clone(), local: zone });
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
        let view = PageView::new(mtm, frame, &config, events.clone());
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
        let _ = events.try_send(PageEvent::Ready);
        Ok(Page { host, view, delegate, kept, placed: Cell::new(None), muted: Cell::new(false) })
    }

    /// The kept store it was made in: a page of another zone's needs another page.
    pub fn holds(&self) -> Option<Kept> {
        self.kept
    }

    /// Loads `url`, which the caller has judged ([`manifold_core::browser_pane`]); the guard
    /// judges every navigation again, and keeps the page in `url`'s zone.
    pub fn navigate(&self, url: &str, zone: Zone) {
        self.delegate.ivars().local.set(zone);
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

    /// Runs `js` in the page, whose answer nobody reads: the page gets no way back to the app.
    pub fn script(&self, js: &str) {
        unsafe { self.view.evaluateJavaScript_completionHandler(&NSString::from_str(js), None) };
    }

    /// Not here ([`DEV_TOOLS`], [`SIGN_OUT`]).
    pub fn dev_tools(&self) {}

    pub fn sign_out(&self) {}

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
    /// gets Enter and Esc.
    pub fn place(&self, at: Option<(Bounds<Pixels>, f64)>) {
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

/// The persistent store `kept` lives in (the feeds', claude.ai's): one each per data folder, its
/// id kept in `folder` (made on first use). Before macOS 14 there are no stores by id: a store
/// that nothing keeps then, so a login lasts as long as its pane.
fn kept_store(
    folder: &Path,
    kept: Kept,
    mtm: MainThreadMarker,
) -> Result<Retained<WKWebsiteDataStore>, String> {
    let class = <WKWebsiteDataStore as objc2::ClassType>::class();
    let by_id: bool =
        unsafe { msg_send![class, respondsToSelector: sel!(dataStoreForIdentifier:)] };
    if !by_id {
        return Ok(unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) });
    }
    let file = match kept {
        Kept::Feeds => FEED_STORE_ID,
        Kept::Claude => CLAUDE_STORE_ID,
    };
    let id = store_id(folder, file)?;
    let uuid = NSUUID::from_bytes(*id.as_bytes());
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

/// A failed load in one short line; `None` for one that was only replaced by another or that
/// the guard stopped.
fn load_error(error: &NSError) -> Option<String> {
    let code = error.code();
    if error.domain().isEqualToString(unsafe { NSURLErrorDomain }) {
        return Some(match code {
            -999 => return None,
            -1004 => "Connection refused".into(),
            -1001 => "Timed out".into(),
            -1003 => "Host not found".into(),
            -1009 | -1005 => "Server unreachable".into(),
            other => format!("Load error {other}"),
        });
    }
    // WebKit's own: 102 is a load the guard (or a download) interrupted.
    match code {
        102 => None,
        other => Some(format!("Load error {other}")),
    }
}

/// The view, so the pane hears when it takes the keyboard, and the context menu stays empty.
pub struct PageViewIvars {
    events: Sender<PageEvent>,
}

define_class!(
    #[unsafe(super(WKWebView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ManifoldBrowserPage"]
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
    events: Sender<PageEvent>,
    /// The zone the last [`Page::navigate`] picked: loopback, a feed, or a file's folder (#691).
    local: Cell<Zone>,
}

impl DelegateIvars {
    fn send(&self, event: PageEvent) {
        let _ = self.events.try_send(event);
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ManifoldBrowserPageDelegate"]
    #[ivars = DelegateIvars]
    pub struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl WKNavigationDelegate for Delegate {
        /// The top frame stays on loopback or a feed, whichever the address bar picked, redirects
        /// included (they ask again). No target frame is a new window: refused.
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_action(
            &self,
            _view: &WKWebView,
            action: &WKNavigationAction,
            decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let ivars = self.ivars();
            let url = unsafe { action.request().URL().and_then(|u| u.absoluteString()) }
                .map(|u| u.to_string());
            let frame: Option<Retained<WKFrameInfo>> = unsafe { action.targetFrame() };
            let allowed = match (&url, &frame) {
                (Some(url), Some(frame)) if unsafe { frame.isMainFrame() } => {
                    top_frame_url(ivars.local.get(), url).is_some()
                }
                (Some(url), Some(_)) => subframe_allowed(ivars.local.get(), url),
                _ => false,
            };
            if allowed {
                decide.call((WKNavigationActionPolicy::Allow,));
                return;
            }
            decide.call((WKNavigationActionPolicy::Cancel,));
            if let Some(url) = url {
                ivars.send(PageEvent::Blocked(host_of(&url)));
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
        fn started(&self, _view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.ivars().send(PageEvent::Loading);
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn failed_early(&self, _view: &WKWebView, _nav: Option<&WKNavigation>, error: &NSError) {
            self.ivars().send(PageEvent::Loaded(load_error(error)));
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, _view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.ivars().send(PageEvent::Loaded(None));
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn failed(&self, _view: &WKWebView, _nav: Option<&WKNavigation>, error: &NSError) {
            self.ivars().send(PageEvent::Loaded(load_error(error)));
        }

        /// No credential prompt (an https iframe answering 401), as Electron cancels `login`;
        /// the server's certificate and a client certificate go WebKit's own way.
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
            self.ivars().send(PageEvent::Loaded(Some("Page crashed".into())));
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
            self.ivars().send(PageEvent::Changed);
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
    fn the_feed_store_keeps_its_id_and_replaces_a_broken_one() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("browser-panes");
        let first = store_id(&folder, FEED_STORE_ID).unwrap();
        assert_eq!(store_id(&folder, FEED_STORE_ID).unwrap(), first);
        std::fs::write(folder.join(FEED_STORE_ID), "not a uuid").unwrap();
        let second = store_id(&folder, FEED_STORE_ID).unwrap();
        assert_ne!(second, first);
        assert!(!second.is_nil());
        assert_eq!(store_id(&folder, FEED_STORE_ID).unwrap(), second);
        let claude = store_id(&folder, CLAUDE_STORE_ID).unwrap();
        assert_ne!(claude, second, "claude.ai's store is apart from the feeds'");
    }
}
