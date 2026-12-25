//! The menu of a right-click in the page: the engine says what works there, the app shows its own
//! menu with what it keeps of that, and hands the pick back.

use std::cell::Cell;
use std::rc::Rc;

use webview2_com::ContextMenuRequestedEventHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use windows::Win32::Foundation::POINT;
use windows::core::Interface;

use super::{says, text_of};
use crate::browser_pane::guard::{Guard, PageAct, PageEvent, PageMenu};

/// The engine's event, open until the menu is gone: the last pick's owner lets go of it.
struct Open {
    args: ICoreWebView2ContextMenuRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    picked: Cell<bool>,
}

impl Open {
    fn pick(&self, command: i32) {
        if !self.picked.replace(true)
            && let Err(e) = unsafe { self.args.SetSelectedCommandId(command) }
        {
            log::warn!("browser pane: its menu: {e}");
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let _ = unsafe { self.deferral.Complete() };
    }
}

/// The engine's item `name` (its own, in no language), where the app keeps it.
fn kept(name: &str) -> Option<PageAct> {
    Some(match name {
        "back" => PageAct::Back,
        "forward" => PageAct::Forward,
        "reload" => PageAct::Reload,
        "undo" => PageAct::Undo,
        "redo" => PageAct::Redo,
        "cut" => PageAct::Cut,
        "copy" => PageAct::Copy,
        "paste" => PageAct::Paste,
        "selectAll" => PageAct::SelectAll,
        "copyImage" => PageAct::CopyPicture,
        "inspectElement" => PageAct::Inspect,
        _ => return None,
    })
}

pub(super) fn listen(webview: &ICoreWebView2, guard: &Rc<Guard>) -> windows::core::Result<()> {
    let tell = guard.clone();
    let handler = ContextMenuRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        unsafe {
            // The engine's own never shows, whatever goes wrong below.
            args.SetHandled(true)?;
            let mut at = POINT::default();
            args.Location(&mut at)?;
            let (all, mut count) = (args.MenuItems()?, 0);
            all.Count(&mut count)?;
            let mut items = Vec::new();
            for n in 0..count {
                let item = all.GetValueAtIndex(n)?;
                if let Some(act) = kept(&text_of(|v| item.Name(v))?) {
                    let mut command = 0;
                    item.CommandId(&mut command)?;
                    items.push((act, command, says(|v| item.IsEnabled(v))));
                }
            }
            let target = args.ContextMenuTarget()?;
            let mut kind = COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND::default();
            target.Kind(&mut kind)?;
            let link = match says(|v| target.HasLinkUri(v)) {
                true => Some(text_of(|v| target.LinkUri(v))?),
                false => None,
            };
            let is_picture = kind == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_IMAGE;
            let picture = match is_picture && says(|v| target.HasSourceUri(v)) {
                true => Some(text_of(|v| target.SourceUri(v))?),
                false => None,
            };
            let deferral = args.GetDeferral()?;
            let open = Open { args, deferral, picked: Cell::new(false) };
            let pick = Rc::new(move |command| open.pick(command));
            let menu = PageMenu { at: (at.x, at.y), items, link, picture, pick };
            tell.send(PageEvent::Menu(menu));
            Ok(())
        }
    }));
    let mut token = 0;
    unsafe { webview.cast::<ICoreWebView2_11>()?.add_ContextMenuRequested(&handler, &mut token) }
}
