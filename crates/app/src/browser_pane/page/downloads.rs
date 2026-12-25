//! A page's downloads: into the user's folder, under the name the engine picked where that is a
//! plain one ([`download_name`]), with its own shelf hidden. Its check of what comes and its mark
//! of the web stay on. One is a no until everything of it is set up.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use trunkr_core::page_downloads::{State, download_name};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    BytesReceivedChangedEventHandler, DownloadStartingEventHandler, StateChangedEventHandler,
};
use windows::core::{HSTRING, Interface};

use super::{Load, text_of};
use crate::browser_pane::guard::Guard;

type Done = windows::core::Result<()>;

/// The file a download goes into, and whether that is not the one the engine `picked`.
fn file_for(picked: &Path, folder: &Path) -> (PathBuf, bool) {
    let name = picked.file_name().unwrap_or_default().to_string_lossy();
    if picked.parent() == Some(folder) && download_name(&name, |_| false) == name {
        return (picked.to_owned(), false);
    }
    (folder.join(download_name(&name, |name| folder.join(name).exists())), true)
}

/// Why one ended without its file.
fn why(reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON) -> &'static str {
    match reason {
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE => "The disk is full",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_MALICIOUS
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_BLOCKED_BY_POLICY
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_SECURITY_CHECK_FAILED => "Blocked as unsafe",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_ACCESS_DENIED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_FAILED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NAME_TOO_LONG
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_LARGE
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TRANSIENT_ERROR => {
            "The file could not be written"
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_DISCONNECTED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_SERVER_DOWN
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CONTENT_LENGTH_MISMATCH => {
            "The connection was lost"
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_BAD_CONTENT => "The server has no such file",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_UNAUTHORIZED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FORBIDDEN => "The server refused",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CERTIFICATE_PROBLEM => {
            "The server's certificate is not trusted"
        }
        _ => "It ended before the file was complete",
    }
}

/// How `op` stands.
fn state_of(op: &ICoreWebView2DownloadOperation) -> windows::core::Result<State> {
    let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
    unsafe { op.State(&mut state)? };
    Ok(match state {
        COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED => State::Done,
        COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED => {
            let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
            unsafe { op.InterruptReason(&mut reason)? };
            State::Failed(why(reason))
        }
        _ => {
            let (mut got, mut of) = (0, 0);
            unsafe {
                op.BytesReceived(&mut got)?;
                op.TotalBytesToReceive(&mut of)?;
            }
            State::Running {
                got: got.try_into().unwrap_or(0),
                of: of.try_into().ok().filter(|of| *of > 0),
            }
        }
    })
}

/// Tells the pane how `op`, its download `id`, goes on.
fn watch(op: &ICoreWebView2DownloadOperation, id: u32, guard: &Rc<Guard>) -> Done {
    let mut token = 0;
    let tell = guard.clone();
    let got = BytesReceivedChangedEventHandler::create(Box::new(move |op, _| {
        if let Some(op) = op {
            tell.load_now(id, state_of(&op)?);
        }
        Ok(())
    }));
    let tell = guard.clone();
    let state = StateChangedEventHandler::create(Box::new(move |op, _| {
        let Some(op) = op else { return Ok(()) };
        let state = state_of(&op)?;
        tell.load_now(id, state);
        if matches!(state, State::Failed(_)) {
            // The engine keeps the part of a file whose connection was lost, to go on later.
            unsafe { op.Cancel()? };
        }
        Ok(())
    }));
    unsafe {
        op.add_BytesReceivedChanged(&got, &mut token)?;
        op.add_StateChanged(&state, &mut token)
    }
}

pub(super) fn listen(webview: &ICoreWebView2, guard: &Rc<Guard>, load: &Rc<Load>) -> Done {
    let folder = trunkr_config::paths::download_dir();
    if let Some(folder) = &folder {
        // The engine takes a folder that is not there for none.
        if let Err(e) = std::fs::create_dir_all(folder) {
            log::warn!("browser pane: no folder for downloads: {e}");
        }
        unsafe {
            let profile = webview.cast::<ICoreWebView2_13>()?.Profile()?;
            profile.SetDefaultDownloadFolderPath(&HSTRING::from(folder.as_os_str()))?;
        }
    }
    let (judge, begun) = (guard.clone(), load.clone());
    let starting = DownloadStartingEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        begun.download.set(true);
        unsafe {
            args.SetCancel(true)?;
            args.SetHandled(true)?;
            let Some(folder) = &folder else { return Ok(()) };
            let op = args.DownloadOperation()?;
            if !judge.download(&text_of(|v| op.Uri(v))?) {
                return Ok(());
            }
            let picked = PathBuf::from(text_of(|v| args.ResultFilePath(v))?);
            let (path, other) = file_for(&picked, folder);
            if other {
                args.SetResultFilePath(&HSTRING::from(path.as_os_str()))?;
            }
            let ends = op.clone();
            let end = move || {
                if let Err(e) = ends.Cancel() {
                    log::warn!("browser pane: a download goes on: {e}");
                }
            };
            args.SetCancel(false)?;
            if let Some(id) = judge.load_begins(path, end) {
                watch(&op, id, &judge)?;
            }
            Ok(())
        }
    }));
    let mut token = 0;
    unsafe { webview.cast::<ICoreWebView2_4>()?.add_DownloadStarting(&starting, &mut token) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engines_file_is_taken_where_it_is_a_plain_one() {
        let folder = tempfile::tempdir().expect("a folder");
        let folder = folder.path();
        let plain = folder.join("report (1).pdf");
        assert_eq!(file_for(&plain, folder), (plain.clone(), false));
        // A name nobody can read as it is, one that is taken once it is clean, another folder.
        std::fs::write(folder.join("a.pdfexe"), "").expect("a file");
        let hidden = folder.join("a.pdf\u{202E}exe");
        assert_eq!(file_for(&hidden, folder), (folder.join("a (2).pdfexe"), true));
        let elsewhere = folder.join("sub").join("report.pdf");
        assert_eq!(file_for(&elsewhere, folder), (folder.join("report.pdf"), true));
    }
}
