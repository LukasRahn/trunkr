//! The keys a page does not get: the browser's own and the app's chords ([`Chords`]), which work
//! while the page has the keyboard. The engine asks before it hands on a key with Ctrl or Alt or
//! an F key, never for a character that is typed.

use std::rc::Rc;

use trunkr_core::page_keys::spelled;
use webview2_com::AcceleratorKeyPressedEventHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::browser_pane::guard::{Chords, Guard, PageEvent};

/// The key's name as gpui has it, with Shift folded into a character of its own as it does.
fn name(key: VIRTUAL_KEY, shift: &mut bool) -> Option<String> {
    let named = match key {
        VK_LEFT => "left",
        VK_RIGHT => "right",
        VK_UP => "up",
        VK_DOWN => "down",
        VK_HOME => "home",
        VK_END => "end",
        VK_PRIOR => "pageup",
        VK_NEXT => "pagedown",
        VK_INSERT => "insert",
        VK_DELETE => "delete",
        VK_BACK => "backspace",
        VK_RETURN => "enter",
        VK_TAB => "tab",
        VK_ESCAPE => "escape",
        VK_SPACE => "space",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.into());
    }
    if (VK_F1.0..=VK_F24.0).contains(&key.0) {
        return Some(format!("f{}", key.0 - VK_F1.0 + 1));
    }
    let plain = unsafe { MapVirtualKeyW(key.0.into(), MAPVK_VK_TO_CHAR) } & 0xffff;
    let plain = char::from_u32(plain).filter(|c| !c.is_control())?.to_ascii_lowercase();
    if !*shift || plain.is_alphabetic() {
        return Some(plain.into());
    }
    let mut held = [0u8; 256];
    held[usize::from(VK_SHIFT.0)] = 0x80;
    let mut typed = [0u16; 4];
    // Bit 2: the keyboard's own state stays as it is.
    let count = unsafe { ToUnicode(key.0.into(), 0, Some(&held), &mut typed, 1 << 2) };
    let shifted = String::from_utf16_lossy(&typed[..usize::try_from(count).ok()?]);
    *shift = false;
    Some(shifted).filter(|s| !s.is_empty())
}

pub(super) fn listen(
    controller: &ICoreWebView2Controller,
    guard: &Rc<Guard>,
    chords: Chords,
) -> windows::core::Result<()> {
    let tell = guard.clone();
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let (mut kind, mut key) = (COREWEBVIEW2_KEY_EVENT_KIND::default(), 0);
        let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
        unsafe {
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut key)?;
            args.PhysicalKeyStatus(&mut status)?;
        }
        let downs =
            [COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN];
        if !downs.contains(&kind) {
            return Ok(());
        }
        let held = |key: VIRTUAL_KEY| unsafe { GetKeyState(key.0.into()) } < 0;
        let mut shift = held(VK_SHIFT);
        let Some(name) = u16::try_from(key).ok().and_then(|key| name(VIRTUAL_KEY(key), &mut shift))
        else {
            return Ok(());
        };
        let win = held(VK_LWIN) || held(VK_RWIN);
        let stroke = spelled(&name, held(VK_CONTROL), held(VK_MENU), shift, win);
        if chords.borrow().contains(&stroke) {
            tell.send(PageEvent::Key(stroke, status.WasKeyDown.as_bool()));
            unsafe { args.SetHandled(true)? };
        }
        Ok(())
    }));
    let mut token = 0;
    unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) }
}
