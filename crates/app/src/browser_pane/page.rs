//! A browser pane's page on Windows: a WebView2 (the system's Edge runtime) in a child window of
//! the app's window, locked down:
//! - its profile is the pane's [`Store`]: the shared one keeps its logins, so it may offer to save
//!   and fill them (#513); a file's page has an InPrivate one of its slot, cleared before each new
//!   page loads, so nothing of a page survives it or mixes with another pane's;
//! - no bridge into the page (no host objects, no web messages), no context menu, no browser
//!   shortcuts; its dev tools are the user's, in a window of their own;
//! - every permission request but autoplay refused, downloads cancelled, new windows refused (one
//!   a click asks for loads in the pane), no credential prompt, no external program for a link, no
//!   screen capture (a runtime without these hooks makes no page);
//! - the top frame, every frame inside it and every request go where [`Guard`] lets them, through
//!   every redirect: nothing nearer to this computer than the page itself. A navigation whose
//!   address cannot be read is refused;
//! - what comes by no hook (a WebSocket, WebRTC, what a page has loaded ahead) meets the engine's
//!   own rule for this computer and its network, switched on here ([`OWN_NETWORK_RULE`]), and a
//!   profile that loads nothing ahead ([`load_nothing_ahead`]);
//! - no JavaScript dialogs, no file dropped onto the page, no way past a certificate error.
//!
//! What it does NOT protect against: a bug in the browser engine exploitable from web content (the
//! runtime's sandbox has to hold then, as in any browser), and what [`trunkr_core::browser_pane`]
//! names as known limits.
//!
//! The app's own drawing lies over this window (gpui's composition is topmost), so the page shows
//! only where the window paints nothing ([`super::BrowserPane`] leaves that hole). Every call and
//! callback runs on the UI thread, WebView2's apartment; a callback only sends a [`PageEvent`].

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::{Rc, Weak};

use async_channel::Sender;
use serde_json::{Map, Value};
use trunkr_core::browser_pane::{CertificateWhy, LoadError, Store, Zone, request_allowed};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    BasicAuthenticationRequestedEventHandler, ClearBrowsingDataCompletedHandler,
    ContentLoadingEventHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    DocumentTitleChangedEventHandler, DownloadStartingEventHandler, FocusChangedEventHandler,
    HistoryChangedEventHandler, LaunchingExternalUriSchemeEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler,
    ScreenCaptureStartingEventHandler, ScriptDialogOpeningEventHandler,
    ServerCertificateErrorDetectedEventHandler, SourceChangedEventHandler,
    WebResourceRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{E_POINTER, HWND, RECT};
use windows::Win32::System::Com::IStream;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w};

use super::guard::{Guard, Known, PageEvent, PageState, Redirect};

struct Live {
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
}

/// One pane's page. Dropping it closes the page.
pub struct Page {
    parent: HWND,
    live: Rc<RefCell<Option<Live>>>,
    focused: Rc<Cell<bool>>,
    guard: Rc<Guard>,
    store: Store,
    /// Where it was put last, in the window's pixels, and its zoom; `None` while hidden.
    placed: Cell<Option<(RECT, f64)>>,
}

/// The engine has dev tools, and the shared profile's logins can be forgotten.
pub const DEV_TOOLS: bool = true;
pub const SIGN_OUT: bool = true;
/// A failed load leaves a document of its own, so Back leads to the page before it.
pub const ERROR_IS_A_PAGE: bool = true;

/// Deletes the profile claude.ai had for itself in older versions: its pages are in the shared one
/// now. A folder that is in use or gone stays as it is.
pub fn forget_claude(folder: &Path) {
    let old = folder.join("EBWebView").join("browser-claude");
    std::thread::spawn(move || std::fs::remove_dir_all(old));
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

/// Makes the profile of `store` load nothing ahead: what a page has the engine fetch or connect to
/// before the user goes there comes by no hook, and neither rule holds it. The runtime offers no
/// call for it, only this setting of its own, which it reads as it opens the profile.
fn load_nothing_ahead(folder: &Path, store: &Store) -> std::io::Result<()> {
    /// Chromium's `NetworkPredictionOptions::kDisabled`.
    const NEVER: i64 = 2;
    let profile = folder.join("EBWebView").join(format!("WV2Profile_{}", store.windows_profile()));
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
        events: Sender<PageEvent>,
    ) -> Result<Page, String> {
        let live = Rc::new(RefCell::new(None));
        let focused = Rc::new(Cell::new(false));
        let guard = Guard::new(known, events);
        let weak = Rc::downgrade(&live);
        let (marked, judge, profile) = (focused.clone(), guard.clone(), store.clone());
        let handler =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
                let made = result.and_then(|()| {
                    let env = env.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
                    controller(env, parent, &profile, judge.clone(), weak, marked)
                });
                if let Err(e) = made {
                    judge.send(PageEvent::Failed(e.message()));
                }
                Ok(())
            }));
        if store.is_kept()
            && let Err(e) = load_nothing_ahead(folder, &store)
        {
            log::warn!("browser pane: its profile may load ahead: {e}");
        }
        let options = CoreWebView2EnvironmentOptions::default();
        unsafe { options.set_additional_browser_arguments(OWN_NETWORK_RULE.into()) };
        let options: ICoreWebView2EnvironmentOptions = options.into();
        let folder = HSTRING::from(folder.as_os_str());
        let made = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &folder, &options, &handler)
        };
        made.map_err(|e| e.message())?;
        Ok(Page { parent, live, focused, guard, store, placed: Cell::new(None) })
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
        self.guard.ask(url, zone);
        let url = HSTRING::from(url);
        self.with(|l| unsafe { l.webview.Navigate(&url) });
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
        self.with(|l| unsafe { l.webview.Stop() });
    }

    /// Reload past the cache.
    pub fn hard_reload(&self) {
        let (method, cache) =
            (HSTRING::from("Page.reload"), HSTRING::from(r#"{"ignoreCache":true}"#));
        let done = None::<&ICoreWebView2CallDevToolsProtocolMethodCompletedHandler>;
        self.with(|l| unsafe { l.webview.CallDevToolsProtocolMethod(&method, &cache, done) });
    }

    /// Runs `js` in the page, whose answer nobody reads: the page gets no way back to the app.
    pub fn script(&self, js: &str) {
        let js = HSTRING::from(js);
        let done = None::<&ICoreWebView2ExecuteScriptCompletedHandler>;
        self.with(|l| unsafe { l.webview.ExecuteScript(&js, done) });
    }

    /// The engine's dev tools, in a window of their own.
    pub fn dev_tools(&self) {
        self.with(|l| unsafe { l.webview.OpenDevToolsWindow() });
    }

    /// Forgets the profile's cookies, so every site's login, then loads the page again. Saved
    /// passwords stay.
    pub fn sign_out(&self) {
        self.with(|l| unsafe {
            let view = l.webview.clone();
            let cleared =
                ClearBrowsingDataCompletedHandler::create(Box::new(move |_| view.Reload()));
            let profile: ICoreWebView2Profile2 =
                l.webview.cast::<ICoreWebView2_13>()?.Profile()?.cast()?;
            profile.ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS_COOKIES, &cleared)
        });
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
                title: text(&|v| webview.DocumentTitle(v)),
                can_back: back.as_bool(),
                can_forward: forward.as_bool(),
            })
        }
    }

    /// Puts the page at `rect` (the window's pixels) at `zoom`, or hides it. A page that had the
    /// keyboard gives it back to the window as it hides, so a dialog over it gets Enter and Esc.
    pub fn place(&self, at: Option<(RECT, f64)>) {
        if self.live.borrow().is_none() || self.placed.get() == at {
            return;
        }
        self.placed.set(at);
        if at.is_none() {
            self.release_keys();
        }
        self.with(|l| unsafe {
            match at {
                Some((rect, zoom)) => {
                    l.controller.SetBounds(rect)?;
                    l.controller.SetZoomFactor(zoom)?;
                    l.controller.SetIsVisible(true)
                }
                None => l.controller.SetIsVisible(false),
            }
        });
    }

    /// Silences the page, or gives it its sound back.
    pub fn mute(&self, muted: bool) {
        self.with(|l| unsafe { l.webview.cast::<ICoreWebView2_8>()?.SetIsMuted(muted) });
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
        self.release_keys();
        if let Some(live) = self.live.borrow_mut().take() {
            let _ = unsafe { live.controller.Close() };
        }
    }
}

/// The environment is there: make the page's window, in the profile of `store`.
fn controller(
    env: ICoreWebView2Environment,
    parent: HWND,
    store: &Store,
    guard: Rc<Guard>,
    live: Weak<RefCell<Option<Live>>>,
    focused: Rc<Cell<bool>>,
) -> windows::core::Result<()> {
    let kept = store.is_kept();
    let maker: ICoreWebView2Environment10 = env.cast()?;
    let options = unsafe { maker.CreateCoreWebView2ControllerOptions()? };
    unsafe {
        options.SetProfileName(&HSTRING::from(store.windows_profile()))?;
        options.SetIsInPrivateModeEnabled(!kept)?;
    }
    let done = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            let controller = result
                .and_then(|()| controller.ok_or_else(|| windows::core::Error::from(E_POINTER)));
            let made = controller.and_then(|controller| {
                // The pane closed while its page was being made: close the page too.
                let Some(live) = live.upgrade() else {
                    unsafe { controller.Close()? };
                    return Ok(());
                };
                // A kept profile keeps what it holds: that is its point.
                let set_up =
                    lock_down(&controller, &env, kept, &guard, &focused).and_then(|webview| {
                        if kept {
                            guard.send(PageEvent::Ready);
                        } else {
                            clear_then_ready(&webview, &guard)?;
                        }
                        Ok(webview)
                    });
                match set_up {
                    Ok(webview) => {
                        *live.borrow_mut() = Some(Live { controller, webview });
                        Ok(())
                    }
                    // A page that is not locked down is no page: closed at once.
                    Err(e) => {
                        let _ = unsafe { controller.Close() };
                        Err(e)
                    }
                }
            });
            if let Err(e) = made {
                guard.send(PageEvent::Failed(e.message()));
            }
            Ok(())
        },
    ));
    unsafe { maker.CreateCoreWebView2ControllerWithOptions(parent, &options, &done) }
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
    /// It turned into a download, which goes nowhere.
    download: Cell<bool>,
    /// Its address has a certificate that was not taken. The runtime then calls the load
    /// cancelled.
    certificate: Cell<Option<CertificateWhy>>,
}

impl Load {
    fn begins(&self, id: u64) {
        self.id.set(id);
        self.shows.set(false);
        self.download.set(false);
        self.certificate.set(None);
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
        if self.download.get() {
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
            // A worker belongs to no page of this pane for sure: as a public one when it says
            // nothing of itself.
            return Ok(request_allowed(owner.as_deref().unwrap_or_default(), &to));
        }
        Ok(guard.request(owner.as_deref(), &to))
    }
}

/// The settings and the handlers that make the page harmless and tell the pane what it does.
fn lock_down(
    controller: &ICoreWebView2Controller,
    env: &ICoreWebView2Environment,
    kept: bool,
    guard: &Rc<Guard>,
    focused: &Rc<Cell<bool>>,
) -> windows::core::Result<ICoreWebView2> {
    let mut token = 0i64;
    unsafe {
        controller.SetIsVisible(false)?;
        // A file dropped on the page goes nowhere: one meant for a terminal must not reach it.
        controller.cast::<ICoreWebView2Controller4>()?.SetAllowExternalDrop(false)?;
        let webview = controller.CoreWebView2()?;
        let settings = webview.Settings()?;
        settings.SetAreDevToolsEnabled(true)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        // No alert, confirm or prompt: WebView2 answers them as cancelled (but a page may leave).
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        // The pane says what went wrong.
        settings.SetIsBuiltInErrorPageEnabled(false)?;
        // The preview sets the zoom; Ctrl+wheel would undo it.
        settings.SetIsZoomControlEnabled(false)?;
        settings.cast::<ICoreWebView2Settings3>()?.SetAreBrowserAcceleratorKeysEnabled(false)?;
        let autofill = settings.cast::<ICoreWebView2Settings4>()?;
        // A kept profile keeps its logins, so it may offer to save and fill them (#513); a file's
        // page saves nothing.
        autofill.SetIsPasswordAutosaveEnabled(kept)?;
        autofill.SetIsGeneralAutofillEnabled(kept)?;

        // The top frame, redirects included (they start a navigation too, under the same number).
        // A navigation whose address cannot be read is refused.
        let load = Rc::new(Load::default());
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
        let (judge, env) = (guard.clone(), env.clone());
        let requests = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            // One that cannot be read is refused.
            if request_may(&judge, &args).unwrap_or(false) {
                return Ok(());
            }
            let nothing = None::<&IStream>;
            let refused = env.CreateWebResourceResponse(nothing, 403, w!("Forbidden"), w!(""))?;
            args.SetResponse(&refused)
        }));
        webview.add_WebResourceRequested(&requests, &mut token)?;
        // No credential prompt (an https iframe answering 401), no handing a link to another
        // program, no screen capture: all refused.
        let login = BasicAuthenticationRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                args.SetCancel(true)?;
            }
            Ok(())
        }));
        webview.cast::<ICoreWebView2_10>()?.add_BasicAuthenticationRequested(&login, &mut token)?;
        let launch = LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                args.SetCancel(true)?;
            }
            Ok(())
        }));
        webview.cast::<ICoreWebView2_18>()?.add_LaunchingExternalUriScheme(&launch, &mut token)?;
        let capture = ScreenCaptureStartingEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                args.SetCancel(true)?;
            }
            Ok(())
        }));
        webview.cast::<ICoreWebView2_27>()?.add_ScreenCaptureStarting(&capture, &mut token)?;
        // Handled without a window of its own: nothing opens. The one a click asks for loads in
        // the pane itself, judged by the guard like any navigation (#513).
        // shortcut: a sign-in that answers its opener has none here, a real popup window if one does
        let judge = guard.clone();
        let popup = NewWindowRequestedEventHandler::create(Box::new(move |view, args| {
            let Some(args) = args else { return Ok(()) };
            args.SetHandled(true)?;
            let to = text_of(|v| args.Uri(v))?;
            if judge.new_window(&to, says(|v| args.IsUserInitiated(v)))
                && let Some(view) = view
            {
                view.Navigate(&HSTRING::from(to))?;
            }
            Ok(())
        }));
        webview.add_NewWindowRequested(&popup, &mut token)?;
        // Autoplay alone is allowed: a feed starts the next video on a wheel swipe, no gesture.
        let refuse = PermissionRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                args.PermissionKind(&mut kind)?;
                args.SetState(match kind {
                    COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY => COREWEBVIEW2_PERMISSION_STATE_ALLOW,
                    _ => COREWEBVIEW2_PERMISSION_STATE_DENY,
                })?;
            }
            Ok(())
        }));
        webview.add_PermissionRequested(&refuse, &mut token)?;
        let begun = load.clone();
        let download = DownloadStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                begun.download.set(true);
                args.SetCancel(true)?;
                args.SetHandled(true)?;
            }
            Ok(())
        }));
        webview.cast::<ICoreWebView2_4>()?.add_DownloadStarting(&download, &mut token)?;
        // A certificate error fails the load, as in WebKit: Edge's page would offer a way past it.
        // The page's own certificate, not a picture's, is why the load failed.
        let (judge, begun) = (guard.clone(), load.clone());
        let certificate =
            ServerCertificateErrorDetectedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)?;
                let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                args.ErrorStatus(&mut status)?;
                if text_of(|v| args.RequestUri(v))? == judge.under_way() && !begun.shows.get() {
                    let why = certificate_why(status).unwrap_or(CertificateWhy::Invalid);
                    begun.certificate.set(Some(why));
                }
                Ok(())
            }));
        webview
            .cast::<ICoreWebView2_14>()?
            .add_ServerCertificateErrorDetected(&certificate, &mut token)?;
        // A dialog unanswered is cancelled; a `beforeunload` one would keep the page from leaving
        // (an address typed in the bar), so it is answered "leave", as macOS's WebKit does.
        let dialog = ScriptDialogOpeningEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                let mut kind = COREWEBVIEW2_SCRIPT_DIALOG_KIND::default();
                args.Kind(&mut kind)?;
                if kind == COREWEBVIEW2_SCRIPT_DIALOG_KIND_BEFOREUNLOAD {
                    args.Accept()?;
                }
            }
            Ok(())
        }));
        webview.add_ScriptDialogOpening(&dialog, &mut token)?;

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
                tell.committed(shows);
            }
            Ok(())
        }));
        webview.add_ContentLoading(&content, &mut token)?;
        let (tell, ended) = (guard.clone(), load);
        let completed = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let (mut id, mut answer) = (0, 0);
            args.NavigationId(&mut id)?;
            // One that another load replaced, or that the guard refused.
            if id != ended.id.get() {
                return Ok(());
            }
            let ok = says(|v| args.IsSuccess(v));
            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
            args.WebErrorStatus(&mut status)?;
            args.cast::<ICoreWebView2NavigationCompletedEventArgs2>()?
                .HttpStatusCode(&mut answer)?;
            match ended.end(ok, status, answer) {
                Some(end) => tell.send(PageEvent::Loaded(end)),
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
            let changed = FocusChangedEventHandler::create(Box::new(move |_, _| {
                focused.set(got);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The setting goes into the profile the pages live in, beside what the runtime keeps there.
    #[test]
    fn a_profile_loads_nothing_ahead() {
        let folder = tempfile::tempdir().expect("a folder");
        let profile = folder.path().join("EBWebView").join("WV2Profile_browser-feeds");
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
        load.download.set(true);
        assert_eq!(load.end(false, ABORTED, 200), None);
        assert_eq!(load.end(false, ABORTED, 0), None);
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
