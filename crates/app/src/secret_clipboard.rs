//! A one-time secret on the clipboard (the recovery key, the backup codes, the two-factor key): gone
//! after a minute or with the app, unless something else was copied meanwhile. Windows and macOS are
//! told to keep it out of their clipboard history and off the account's other devices. A Linux
//! clipboard manager is told nothing (gpui offers text alone there), so [`COPIED`] does not promise
//! it.

use std::time::Duration;

use gpui::{App, ClipboardItem, Global, Task, Window};
use zeroize::Zeroizing;

/// How long a secret stays there.
const STAYS: Duration = Duration::from_secs(60);
/// What a dialog says once its secret was copied.
pub const COPIED: &str = if cfg!(any(windows, target_os = "macos")) {
    "Copied. The clipboard clears automatically in 60 seconds."
} else {
    "Copied. It clears in 60 seconds, but a clipboard manager may keep it."
};

/// The secret this app put on the clipboard last, and the wait for its end.
struct Held(Option<(Zeroizing<String>, Task<()>)>);

impl Global for Held {}

/// Copies `secret` and says so. Whether it is on the clipboard: another program may have that open.
pub fn copy(secret: &str, window: &Window, cx: &mut App) -> bool {
    if !put(secret, cx) {
        trunkr_ui::flash_refused(window, cx, "Not copied, try again");
        return false;
    }
    // The wait ends with the app, so its quit clears too.
    if !cx.has_global::<Held>() {
        cx.on_app_quit(|cx| {
            clear(cx);
            async {}
        })
        .detach();
    }
    let wait = cx.spawn(async move |cx| {
        cx.background_executor().timer(STAYS).await;
        cx.update(clear);
    });
    cx.set_global(Held(Some((Zeroizing::new(secret.to_owned()), wait))));
    trunkr_ui::flash(window, cx, "Copied");
    true
}

/// Empties the clipboard while it still holds the secret.
fn clear(cx: &mut App) {
    let Some((secret, wait)) = cx.global_mut::<Held>().0.take() else { return };
    // It may be this very wait that runs.
    wait.detach();
    let there = cx.read_from_clipboard().and_then(|item| item.text()).map(Zeroizing::new);
    if there.as_deref() == Some(&*secret) {
        cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
    }
}

/// A test writes to gpui's clipboard, never the computer's, and notes that it came this way.
#[cfg(test)]
fn put(secret: &str, cx: &mut App) -> bool {
    cx.default_global::<tests::Marked>().0.push(secret.to_owned());
    cx.write_to_clipboard(ClipboardItem::new_string(secret.to_owned()));
    true
}

#[cfg(all(not(test), windows))]
fn put(secret: &str, _: &mut App) -> bool {
    match windows_clipboard::write(&windows_clipboard::formats(secret)) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("the clipboard took no secret: {e}");
            false
        }
    }
}

#[cfg(all(not(test), target_os = "macos"))]
fn put(secret: &str, _: &mut App) -> bool {
    use objc2_app_kit::{NSPasteboard, NSPasteboardContentsOptions, NSPasteboardTypeString};
    use objc2_foundation::{NSString, ns_string};

    let board = NSPasteboard::generalPasteboard();
    // Not on the account's other devices, and marked as clipboard managers agreed on
    // (nspasteboard.org).
    board.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
    board.setString_forType(ns_string!(""), ns_string!("org.nspasteboard.ConcealedType"));
    // SAFETY: AppKit's own constant.
    board.setString_forType(&NSString::from_str(secret), unsafe { NSPasteboardTypeString })
}

#[cfg(all(not(test), not(any(windows, target_os = "macos"))))]
fn put(secret: &str, cx: &mut App) -> bool {
    cx.write_to_clipboard(ClipboardItem::new_string(secret.to_owned()));
    true
}

/// Windows' clipboard, written with more than text: gpui writes text alone, and what is put there
/// in a second go is a new copy.
#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
mod windows_clipboard {
    use std::time::Duration;

    use windows::Win32::Foundation::{E_FAIL, HANDLE};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::core::{Error, HSTRING, Owned, Result};

    #[derive(Clone, Debug, PartialEq)]
    pub enum Format {
        /// `CF_UNICODETEXT`.
        Text,
        Named(&'static str),
    }

    /// `secret` as text, behind the marks that keep it out of the clipboard history and the cloud
    /// clipboard. The first one alone does both on a Windows that knows it, the others are its two
    /// halves, a `DWORD` 0 each. Before the text: no moment has that without them.
    pub fn formats(secret: &str) -> Vec<(Format, Vec<u8>)> {
        let no = 0u32.to_ne_bytes().to_vec();
        let text = secret.encode_utf16().chain([0]).flat_map(u16::to_ne_bytes).collect();
        vec![
            (Format::Named("ExcludeClipboardContentFromMonitorProcessing"), no.clone()),
            (Format::Named("CanIncludeInClipboardHistory"), no.clone()),
            (Format::Named("CanUploadToCloudClipboard"), no),
            (Format::Text, text),
        ]
    }

    /// `CF_UNICODETEXT`.
    const TEXT: u32 = 13;

    /// Closes it whatever comes of the write.
    struct Open;

    impl Open {
        /// Another program (a clipboard manager, a remote desktop) has it for a moment at a time.
        fn new() -> Result<Open> {
            let mut tries = 0;
            loop {
                // SAFETY: closed by `Drop`; without a window this process is the owner.
                match unsafe { OpenClipboard(None) } {
                    Ok(()) => return Ok(Open),
                    Err(e) if tries == 9 => return Err(e),
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
                tries += 1;
            }
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: open since `new`.
            let _ = unsafe { CloseClipboard() };
        }
    }

    /// `formats` as the clipboard's one content; it is empty where one of them could not be put
    /// there.
    pub fn write(formats: &[(Format, Vec<u8>)]) -> Result<()> {
        let _open = Open::new()?;
        // SAFETY: the clipboard is open.
        unsafe { EmptyClipboard()? };
        for (format, bytes) in formats {
            if let Err(e) = set(format, bytes) {
                // SAFETY: as above.
                let _ = unsafe { EmptyClipboard() };
                return Err(e);
            }
        }
        Ok(())
    }

    fn set(format: &Format, bytes: &[u8]) -> Result<()> {
        let format = match format {
            Format::Text => TEXT,
            // SAFETY: a string that ends in a NUL.
            Format::Named(name) => match unsafe { RegisterClipboardFormatW(&HSTRING::from(*name)) }
            {
                0 => return Err(Error::from_thread()),
                id => id,
            },
        };
        // SAFETY: the block holds `bytes.len()` bytes, and is the system's once it took it.
        unsafe {
            let block = Owned::new(GlobalAlloc(GMEM_MOVEABLE, bytes.len())?);
            let at = GlobalLock(*block);
            if at.is_null() {
                return Err(E_FAIL.into());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast(), bytes.len());
            let _ = GlobalUnlock(*block);
            SetClipboardData(format, Some(HANDLE(block.0)))?;
            std::mem::forget(block);
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    #[derive(Default)]
    pub(super) struct Marked(pub Vec<String>);

    impl Global for Marked {}

    /// What was copied as a secret, in order.
    pub(crate) fn marked(cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| cx.default_global::<Marked>().0.clone())
    }

    fn window(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.update(trunkr_ui::init);
        cx.add_empty_window()
    }

    fn secret(text: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| assert!(copy(text, window, cx)));
    }

    fn there(cx: &mut VisualTestContext) -> Option<String> {
        cx.read_from_clipboard().and_then(|item| item.text()).filter(|text| !text.is_empty())
    }

    /// The app ends, the test does not: gpui's own `quit` frees `cx`.
    pub(crate) fn quit(cx: &mut VisualTestContext) {
        cx.cx.update(|cx| cx.shutdown());
    }

    /// A minute, and the clock's next step.
    fn minute(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(STAYS);
        cx.run_until_parked();
    }

    /// WHEN a minute is over THEN a copied secret is gone; one copied anew has its whole minute.
    #[gpui::test]
    fn a_copied_secret_goes_after_a_minute(cx: &mut TestAppContext) {
        let cx = window(cx);
        secret("key", cx);
        cx.executor().advance_clock(STAYS / 2);
        cx.run_until_parked();
        assert_eq!(there(cx).as_deref(), Some("key"));
        secret("key", cx);
        cx.executor().advance_clock(STAYS / 2);
        cx.run_until_parked();
        assert_eq!(there(cx).as_deref(), Some("key"));
        minute(cx);
        assert_eq!(there(cx), None);
    }

    /// WHEN something else was copied meanwhile THEN it stays, after the minute and after a quit.
    #[gpui::test]
    fn what_was_copied_since_stays(cx: &mut TestAppContext) {
        let cx = window(cx);
        secret("key", cx);
        cx.write_to_clipboard(ClipboardItem::new_string("mine".into()));
        minute(cx);
        assert_eq!(there(cx).as_deref(), Some("mine"));
        secret("key", cx);
        cx.write_to_clipboard(ClipboardItem::new_string("mine".into()));
        quit(cx);
        assert_eq!(there(cx).as_deref(), Some("mine"));
    }

    /// WHEN the app quits within the minute THEN the secret goes with it.
    #[gpui::test]
    fn a_quit_takes_the_secret_along(cx: &mut TestAppContext) {
        let cx = window(cx);
        secret("key", cx);
        quit(cx);
        assert_eq!(there(cx), None);
    }

    /// Windows keeps what carries these marks out of the clipboard history and the cloud, and they
    /// are there before the text is.
    #[cfg(windows)]
    #[test]
    fn the_marks_for_windows_come_with_the_text() {
        use windows_clipboard::{Format, formats};
        let formats = formats("a\u{fc}\n");
        let named = |name| (Format::Named(name), vec![0u8; 4]);
        assert_eq!(
            formats[..3],
            [
                named("ExcludeClipboardContentFromMonitorProcessing"),
                named("CanIncludeInClipboardHistory"),
                named("CanUploadToCloudClipboard"),
            ]
        );
        assert_eq!(formats[3..], [(Format::Text, vec![b'a', 0, 0xfc, 0, b'\n', 0, 0, 0])]);
    }
}
