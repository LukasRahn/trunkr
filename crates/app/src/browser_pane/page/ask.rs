//! What a page asks the user through the engine: a permission, a log-in, a script's dialog, and
//! the certificates the user went past. Each question holds the engine's own event open until the
//! answer ([`Guard::ask_user`]) and is a no from the start, so nothing opens by a mistake here.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use trunkr_core::browser_pane::{Store, is_here, may_trust};
use trunkr_core::page_asks::{
    Answer, Ask, DialogKind, Permission, clean_line, clean_text, origin_of, realm_of,
};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    BasicAuthenticationRequestedEventHandler, GetNonDefaultPermissionSettingsCompletedHandler,
    PermissionRequestedEventHandler, ScriptDialogOpeningEventHandler,
    ServerCertificateErrorDetectedEventHandler, SetPermissionStateCompletedHandler,
};
use windows::core::{HSTRING, Interface};

use super::{Load, certificate_why, text_of};
use crate::browser_pane::guard::Guard;
use trunkr_core::browser_pane::CertificateWhy;

type Done = windows::core::Result<()>;

/// An answer the engine did not take is only said in the log: the page has its no already.
fn said(what: &str, done: Done) {
    if let Err(e) = done {
        log::warn!("browser pane: {what}: {e}");
    }
}

fn asked_for(kind: COREWEBVIEW2_PERMISSION_KIND) -> Option<Permission> {
    Some(match kind {
        COREWEBVIEW2_PERMISSION_KIND_CAMERA => Permission::Camera,
        COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => Permission::Microphone,
        COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION => Permission::Location,
        COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ => Permission::Clipboard,
        _ => return None,
    })
}

/// Camera, microphone, location and the clipboard are asked for, over a connection nobody reads
/// along on; autoplay is allowed (a feed starts the next video on a wheel swipe, no gesture), and
/// every other kind refused. Nothing of it is the profile's to keep.
pub(super) fn permissions(webview: &ICoreWebView2, guard: &Rc<Guard>, load: &Rc<Load>) -> Done {
    let (judge, load) = (guard.clone(), load.clone());
    let handler = PermissionRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        unsafe {
            let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
            args.PermissionKind(&mut kind)?;
            if kind == COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY {
                return args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW);
            }
            args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
            args.cast::<ICoreWebView2PermissionRequestedEventArgs3>()?.SetSavesInProfile(false)?;
            // A page that starts one file after another; a click in it still gets the next.
            let files = kind == COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS;
            if files && load.was_file() {
                judge.was_file();
            }
            let from = text_of(|v| args.Uri(v))?;
            let safe = from.starts_with("https:") || is_here(&from);
            let Some(kind) = asked_for(kind).filter(|_| safe) else { return Ok(()) };
            let ask =
                Ask::Permission { origin: origin_of(&from), page: origin_of(&judge.page()), kind };
            let deferral = args.GetDeferral()?;
            judge.ask_user(ask, false, move |answer| {
                let allowed = match answer == Answer::Yes {
                    true => args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW),
                    false => Ok(()),
                };
                said("a permission", allowed.and(deferral.Complete()));
            });
            Ok(())
        }
    }));
    let mut token = 0;
    unsafe { webview.add_PermissionRequested(&handler, &mut token) }
}

/// Forgets the refusals an older version left in a kept profile: the engine would go on refusing
/// by itself, and nobody would be asked.
pub(super) fn forget_saved(webview: &ICoreWebView2) -> Done {
    let profile: ICoreWebView2Profile4 =
        unsafe { webview.cast::<ICoreWebView2_13>()?.Profile()?.cast()? };
    let of = profile.clone();
    let each = GetNonDefaultPermissionSettingsCompletedHandler::create(Box::new(move |_, kept| {
        let Some(kept) = kept else { return Ok(()) };
        let mut count = 0;
        unsafe {
            kept.Count(&mut count)?;
            for at in 0..count {
                let one = kept.GetValueAtIndex(at)?;
                let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                one.PermissionKind(&mut kind)?;
                if asked_for(kind).is_some() {
                    let origin = HSTRING::from(text_of(|v| one.PermissionOrigin(v))?);
                    let done = SetPermissionStateCompletedHandler::create(Box::new(|_| Ok(())));
                    of.SetPermissionState(
                        kind,
                        &origin,
                        COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
                        &done,
                    )?;
                }
            }
        }
        Ok(())
    }));
    unsafe { profile.GetNonDefaultPermissionSettings(&each) }
}

/// A server that wants a user and a password gets them from the user, when it is the page's own:
/// a picture's or a frame's could pass for it.
pub(super) fn logins(webview: &ICoreWebView2, guard: &Rc<Guard>, load: &Rc<Load>) -> Done {
    let (judge, load) = (guard.clone(), load.clone());
    let handler = BasicAuthenticationRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        unsafe {
            let origin = origin_of(&text_of(|v| args.Uri(v))?);
            if origin != origin_of(&judge.under_way()) {
                return args.SetCancel(true);
            }
            let realm = realm_of(&text_of(|v| args.Challenge(v))?);
            let again = *load.signed_in.borrow() == origin;
            let ask = Ask::Login { origin: origin.clone(), realm, again };
            let deferral = args.GetDeferral()?;
            let load = load.clone();
            load.asks_login.set(true);
            judge.ask_user(ask, false, move |answer| {
                load.asks_login.set(false);
                let given = match answer {
                    Answer::Login { user, password } => {
                        *load.signed_in.borrow_mut() = origin;
                        args.Response().and_then(|to| {
                            to.SetUserName(&HSTRING::from(user))?;
                            to.SetPassword(&HSTRING::from(password))
                        })
                    }
                    _ => args.SetCancel(true),
                };
                said("a log-in", given.and(deferral.Complete()));
            });
            Ok(())
        }
    }));
    let mut token = 0;
    unsafe {
        webview.cast::<ICoreWebView2_10>()?.add_BasicAuthenticationRequested(&handler, &mut token)
    }
}

/// `alert`, `confirm` and `prompt`: unanswered they are cancelled. A `beforeunload` one would
/// keep the page from leaving (an address typed in the bar), so it is answered "leave", as
/// macOS's WebKit does.
pub(super) fn dialogs(webview: &ICoreWebView2, guard: &Rc<Guard>) -> Done {
    let judge = guard.clone();
    let handler = ScriptDialogOpeningEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        unsafe {
            let mut kind = COREWEBVIEW2_SCRIPT_DIALOG_KIND::default();
            args.Kind(&mut kind)?;
            let kind = match kind {
                COREWEBVIEW2_SCRIPT_DIALOG_KIND_BEFOREUNLOAD => return args.Accept(),
                COREWEBVIEW2_SCRIPT_DIALOG_KIND_ALERT => DialogKind::Alert,
                COREWEBVIEW2_SCRIPT_DIALOG_KIND_CONFIRM => DialogKind::Confirm,
                _ => DialogKind::Prompt(clean_line(&text_of(|v| args.DefaultText(v))?)),
            };
            let origin = origin_of(&text_of(|v| args.Uri(v))?);
            let text = clean_text(&text_of(|v| args.Message(v))?);
            let deferral = args.GetDeferral()?;
            judge.ask_user(Ask::Dialog { origin, kind, text }, false, move |answer| {
                let given = match answer {
                    Answer::Yes => args.Accept(),
                    Answer::Text(text) => {
                        args.SetResultText(&HSTRING::from(text)).and_then(|()| args.Accept())
                    }
                    _ => Ok(()),
                };
                said("a dialog", given.and(deferral.Complete()));
            });
            Ok(())
        }
    }));
    let mut token = 0;
    unsafe { webview.add_ScriptDialogOpening(&handler, &mut token) }
}

/// A certificate the user went past, by its profile, the host with its port and the certificate
/// itself: another one of the same host is asked about anew.
type Passed = (String, String, String);

thread_local! {
    /// Those of this run. The engine keeps them as long, for every page of the profile.
    static PASSED: RefCell<HashSet<Passed>> = RefCell::default();
}

/// Whether the user went past a certificate of `url`'s host in `store`.
pub fn is_unchecked(store: &Store, url: &str) -> bool {
    let Some(host) = may_trust(url) else { return false };
    let profile = store.windows_profile();
    PASSED.with_borrow(|passed| passed.iter().any(|(p, h, _)| *p == profile && *h == host))
}

/// The user goes past the certificate the last load failed on, if that may be.
pub(super) fn pass(store: &Store, load: &Load) {
    if let Some((host, certificate)) = load.refused.take() {
        let one = (store.windows_profile(), host, certificate);
        PASSED.with_borrow_mut(|passed| passed.insert(one));
    }
}

/// A certificate error fails the load, as in WebKit: Edge's page would offer a way past it. Past
/// one of this computer or its network the user may go, by the pane's error page. The page's own
/// certificate, not a picture's, is why the load failed.
pub(super) fn certificates(
    webview: &ICoreWebView2,
    store: &Store,
    guard: &Rc<Guard>,
    load: &Rc<Load>,
) -> Done {
    let (judge, begun, profile) = (guard.clone(), load.clone(), store.windows_profile());
    let handler = ServerCertificateErrorDetectedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        unsafe {
            args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)?;
            let url = text_of(|v| args.RequestUri(v))?;
            let certificate = args.ServerCertificate()?;
            let near = match may_trust(&url) {
                Some(host) => Some((host, text_of(|v| certificate.ToPemEncoding(v))?)),
                None => None,
            };
            if let Some((host, pem)) = near.clone()
                && PASSED.with_borrow(|passed| passed.contains(&(profile.clone(), host, pem)))
            {
                return args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_ALWAYS_ALLOW);
            }
            if url == judge.under_way() && !begun.shows.get() {
                let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                args.ErrorStatus(&mut status)?;
                let why = certificate_why(status).unwrap_or(CertificateWhy::Invalid);
                begun.certificate.set(Some(why));
                *begun.refused.borrow_mut() = near;
            }
            Ok(())
        }
    }));
    let mut token = 0;
    unsafe {
        webview.cast::<ICoreWebView2_14>()?.add_ServerCertificateErrorDetected(&handler, &mut token)
    }
}
