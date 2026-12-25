//! A page's downloads: into the user's folder, under the name the engine picked where that is a
//! plain one ([`download_name`]), with its own shelf hidden. Its check of what comes and its mark
//! of the web stay on. One is a no until everything of it is set up.
//!
//! What that check does not vouch for (a program few people have downloaded) the engine holds until
//! the user has picked in its shelf. With the shelf hidden the pane asks ([`State::Unsure`]).

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use trunkr_core::page_downloads::{State, download_name};
use webview2_com::DownloadStartingEventHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use windows::core::{HSTRING, Interface};

use super::{Load, text_of};
use crate::browser_pane::guard::{Guard, Run};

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

/// Whether the file at `path` is there and nobody writes it any more.
fn is_written(path: &Path) -> bool {
    // Read and deleted by others, but not written.
    File::options().read(true).share_mode(1 | 4).open(path).is_ok()
}

/// How long the engine's check of a whole file takes at most, in the common case. After that the
/// user is asked; a check that ends later still counts.
const CHECK: Duration = Duration::from_secs(5);
/// How long the engine takes to delete the file of a download that was cancelled.
const CLEARS: Duration = Duration::from_secs(1);

/// A download of the engine's. It is asked how it stands: what it tells by itself leaves out a lost
/// connection, and a file that waits for the user.
struct Op {
    op: ICoreWebView2DownloadOperation,
    from: String,
    path: PathBuf,
    /// How much of it was there when it was last asked.
    got: Cell<u64>,
    /// Since when all of the file has been there.
    whole: Cell<Option<Instant>>,
    /// The user keeps it, since then: the engine only lets go of the file by deleting it, which it
    /// cannot while this has it open.
    kept: RefCell<Option<(File, Instant)>>,
}

impl Op {
    fn read(&self) -> windows::core::Result<State> {
        let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
        let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
        let (mut got, mut of) = (0, 0);
        unsafe {
            self.op.State(&mut state)?;
            self.op.InterruptReason(&mut reason)?;
            self.op.BytesReceived(&mut got)?;
            self.op.TotalBytesToReceive(&mut of)?;
        }
        Ok(match state {
            COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED => State::Done,
            // One that lost its connection says that it goes on, and may never.
            COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS
                if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE =>
            {
                let of = of.try_into().ok().filter(|of| *of > 0);
                let got = got.try_into().unwrap_or(0);
                // Of a file whose length the server did not tell, the engine does not always say
                // that it is whole. It has let go of it then.
                let whole = match of {
                    Some(of) => of == got,
                    None => self.got.replace(got) == got && is_written(&self.path),
                };
                if !whole {
                    self.whole.set(None);
                } else if self.whole.get().is_none() {
                    self.whole.set(Some(Instant::now()));
                }
                match self.whole.get() {
                    Some(since) if since.elapsed() > CHECK => State::Unsure,
                    _ => State::Running { got, of },
                }
            }
            _ => State::Failed(why(reason)),
        })
    }
}

impl Run for Op {
    fn from(&self) -> &str {
        &self.from
    }

    fn state(&self) -> State {
        if let Some((file, since)) = &*self.kept.borrow() {
            let got = file.metadata().map_or(0, |of| of.len());
            return match since.elapsed() > CLEARS {
                true => State::Done,
                false => State::Running { got, of: Some(got) },
            };
        }
        self.read().unwrap_or_else(|e| {
            log::warn!("browser pane: a download: {e}");
            State::Failed("The browser has ended")
        })
    }

    fn keep(&self) -> bool {
        // Read and written by others, but not deleted.
        let open = File::options().read(true).share_mode(1 | 2).open(&self.path);
        match open {
            Ok(file) => {
                *self.kept.borrow_mut() = Some((file, Instant::now()));
                self.end();
                true
            }
            Err(e) => {
                log::warn!("browser pane: a download was not kept: {e}");
                false
            }
        }
    }

    fn end(&self) {
        if let Err(e) = unsafe { self.op.Cancel() } {
            log::warn!("browser pane: a download was not ended: {e}");
        }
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
        let told = begun.was_file();
        unsafe {
            args.SetCancel(true)?;
            args.SetHandled(true)?;
            let op = args.DownloadOperation()?;
            let from = text_of(|v| op.Uri(v))?;
            let may = judge.download(&from);
            // Judged by where the load went, so only now.
            if told {
                judge.was_file();
            }
            let Some(folder) = folder.as_ref().filter(|_| may) else { return Ok(()) };
            let picked = PathBuf::from(text_of(|v| args.ResultFilePath(v))?);
            let (path, other) = file_for(&picked, folder);
            if other {
                args.SetResultFilePath(&HSTRING::from(path.as_os_str()))?;
            }
            args.SetCancel(false)?;
            let (got, whole, kept) = Default::default();
            judge.load_begins(path.clone(), Op { op, from, path, got, whole, kept });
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

    #[test]
    fn a_file_is_written_once_its_writer_has_let_go() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("tool.exe");
        assert!(!is_written(&path));
        let writer = File::options().append(true).create(true).open(&path).expect("a file");
        assert!(!is_written(&path));
        drop(writer);
        assert!(is_written(&path));
    }
}
