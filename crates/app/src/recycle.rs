//! The system's recycle bin: what the user deletes on this computer goes there, and comes back from
//! there.
//!
//! Nothing here ever deletes for good. Where the bin cannot take something (a network drive, a
//! stick, more than it holds, a bin that is switched off) the answer is [`Why::NoBin`], and the one
//! who asked puts it to the user.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use trunkr_core::folder_move::Moves;
use trunkr_core::sftp::is_device_name;
use trunkr_sftp::{ErrorKind, Fs as _, LocalFs};

/// What the system calls its bin.
pub(crate) const NAME: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

/// Why something did not go to the bin. It is where it was, untouched.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// It was no longer there.
    Gone,
    /// There is no bin for it here, or it does not fit in.
    NoBin,
    /// What to tell the user.
    Failed(String),
}

/// Why something did not come back. It is still in the bin where that says nothing else.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NotBack {
    /// The bin was emptied, or somebody took it out.
    Emptied,
    /// Something has its name by now.
    Taken,
    Failed(String),
}

impl fmt::Display for NotBack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotBack::Emptied => write!(f, "No longer in the {NAME}"),
            NotBack::Taken => {
                write!(f, "Something has that name by now, so it stayed in the {NAME}")
            }
            NotBack::Failed(why) => write!(f, "Still in the {NAME}: {why}"),
        }
    }
}

/// Something in the bin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Gone {
    /// Where it lies in the bin.
    now: PathBuf,
    /// Where it came from.
    was: PathBuf,
    /// What the bin keeps about it beside it.
    note: Option<PathBuf>,
}

/// Puts the file or folder at `path` into the bin, whole. A link is none of the bin's: what it
/// leads to could be meant. Nor is a name Windows' shell would read as another.
pub(crate) fn recycle(path: &Path) -> Result<Gone, Why> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Why::Gone),
        Err(e) => return Err(Why::Failed(e.to_string())),
        Ok(meta) if !meta.is_dir() && !meta.is_file() => return Err(Why::NoBin),
        Ok(_) => {}
    }
    let path = crate::show_in_folder::as_the_system_writes(path);
    if cfg!(windows) && !is_read_as_written(&path) {
        return Err(Why::NoBin);
    }
    system(&path)
}

/// Whether Windows takes every name in `path` as it stands there. It leaves out a dot and a space at
/// the end of one, so `notes.` would be `notes` beside it, and `nul` with any ending is a device.
fn is_read_as_written(path: &Path) -> bool {
    let is_plain = |name: &str| {
        let base = name.split('.').next().unwrap_or(name);
        !name.ends_with(['.', ' ']) && !is_device_name(base.trim_end_matches(' '))
    };
    path.components().all(|part| match part {
        Component::Normal(name) => is_plain(&name.to_string_lossy()),
        _ => true,
    })
}

impl Gone {
    /// Whether `other` is the same thing in the bin.
    pub(crate) fn is(&self, other: &Gone) -> bool {
        self.now == other.now
    }

    /// The folders have the names `moves` gives them: it goes back into them.
    pub(crate) fn move_folders(&mut self, moves: &Moves) {
        self.was = moves.path(&self.was);
    }

    /// Back to where it was, with the folders it was in. Never over anything there.
    pub(crate) fn put_back(&self) -> Result<(), NotBack> {
        let failed = |e: io::Error| NotBack::Failed(e.to_string());
        if fs::symlink_metadata(&self.now).is_err() {
            return Err(NotBack::Emptied);
        }
        if let Some(folder) = self.was.parent() {
            fs::create_dir_all(folder).map_err(failed)?;
        }
        let as_text = |path: &Path| path.to_string_lossy().into_owned();
        let moved = LocalFs::default().rename(&as_text(&self.now), &as_text(&self.was));
        moved.map_err(|e| match e.kind {
            ErrorKind::Exists => NotBack::Taken,
            ErrorKind::NotFound => NotBack::Emptied,
            _ => NotBack::Failed(e.to_string()),
        })?;
        // The bin would still list it.
        if let Some(note) = &self.note {
            let _ = fs::remove_file(note);
        }
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    /// The bin of a test: never the user's own. None: there is no bin.
    pub(crate) static TEST_BIN: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn system(path: &Path) -> Result<Gone, Why> {
    match TEST_BIN.with_borrow(Clone::clone) {
        Some(bin) => folder::into(&bin, path),
        None => Err(Why::NoBin),
    }
}

#[cfg(all(windows, not(test)))]
use windows_shell::recycle as system;

#[cfg(all(target_os = "macos", not(test)))]
fn system(path: &Path) -> Result<Gone, Why> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};

    let failed = |why: &str| Why::Failed(why.to_owned());
    let name = path.to_str().ok_or_else(|| failed("Its name cannot be read"))?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(name));
    let mut into = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut into))
        .map_err(|e| match e.code() {
            // NSFeatureUnsupportedError: a disk without a trash.
            3328 => Why::NoBin,
            _ => Why::Failed(e.localizedDescription().to_string()),
        })?;
    let now = into.and_then(|url| url.path()).ok_or(Why::NoBin)?;
    Ok(Gone { now: PathBuf::from(now.to_string()), was: path.to_owned(), note: None })
}

/// The home trash of the desktop's common rules. What lies on another disk than the user's own
/// folder is not carried over: that would be a copy, and could take for ever.
#[cfg(all(unix, not(target_os = "macos"), not(test)))]
fn system(path: &Path) -> Result<Gone, Why> {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let home = || std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"));
    let bin = data.or_else(home).ok_or(Why::NoBin)?.join("Trash");
    folder::into(&bin, path)
}

/// A bin that is a plain folder: `files` with what is in it, `info` with where each came from.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
mod folder {
    use super::*;

    /// Two of a name get a number, and nobody has this many.
    const NAMES: usize = 1000;

    pub(super) fn into(bin: &Path, path: &Path) -> Result<Gone, Why> {
        let (files, info) = (bin.join("files"), bin.join("info"));
        for folder in [&files, &info] {
            fs::create_dir_all(folder).map_err(|_| Why::NoBin)?;
        }
        let name = path.file_name().ok_or(Why::NoBin)?.to_string_lossy();
        let when = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S");
        let from: String = path.to_string_lossy().bytes().map(written).collect();
        let text = format!("[Trash Info]\nPath={from}\nDeletionDate={when}\n");
        for n in 1..=NAMES {
            let name = if n == 1 { name.to_string() } else { format!("{name}.{n}") };
            let note = info.join(format!("{name}.trashinfo"));
            // Whoever makes the note has the name.
            match fs::OpenOptions::new().write(true).create_new(true).open(&note) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(Why::NoBin),
                Ok(mut file) => {
                    use io::Write as _;
                    let _ = file.write_all(text.as_bytes());
                }
            }
            let now = files.join(&name);
            let moved =
                if now.exists() { Err(Why::NoBin) } else { fs::rename(path, &now).map_err(why) };
            return match moved {
                Ok(()) => Ok(Gone { now, was: path.to_owned(), note: Some(note) }),
                Err(why) => {
                    let _ = fs::remove_file(&note);
                    Err(why)
                }
            };
        }
        Err(Why::NoBin)
    }

    fn why(e: io::Error) -> Why {
        match e.kind() {
            io::ErrorKind::CrossesDevices => Why::NoBin,
            io::ErrorKind::NotFound => Why::Gone,
            _ => Why::Failed(e.to_string()),
        }
    }

    /// A byte of a path as the note has it.
    fn written(byte: u8) -> String {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        }
    }
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
mod windows_shell {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use windows::Win32::Foundation::{E_ABORT, ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
        CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        COPYENGINE_E_ACCESS_DENIED_SRC, COPYENGINE_E_SHARING_VIOLATION_SRC, FOF_ALLOWUNDO,
        FOF_NO_CONNECTED_ELEMENTS, FOF_NO_UI, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE,
        FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
        IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH, TSF_DELETE_RECYCLE_IF_POSSIBLE,
    };
    use windows::core::{HRESULT, HSTRING, PCWSTR, Ref, Result as Com};
    use windows_core::implement;

    use super::{Gone, Path, PathBuf, Why};

    /// What the shell said while it worked.
    #[derive(Default)]
    struct Told {
        /// It would have deleted it for good, and was stopped.
        for_good: Cell<bool>,
        done: Cell<HRESULT>,
        now: RefCell<Option<PathBuf>>,
    }

    #[implement(IFileOperationProgressSink)]
    struct Listener(Rc<Told>);

    /// What the shell calls a file on the disk.
    fn path_of(item: &IShellItem) -> Option<PathBuf> {
        // SAFETY: the name is the shell's to make and ours to free, which happens right after.
        unsafe {
            let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path = name.to_string();
            CoTaskMemFree(Some(name.0.cast()));
            path.ok().map(PathBuf::from)
        }
    }

    #[allow(non_snake_case)]
    impl IFileOperationProgressSink_Impl for Listener_Impl {
        fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Com<()> {
            // Without this the shell deletes for good what the bin does not take, and asks nobody.
            if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 != 0 {
                return Ok(());
            }
            self.0.for_good.set(true);
            Err(E_ABORT.into())
        }

        fn PostDeleteItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            done: HRESULT,
            now: Ref<IShellItem>,
        ) -> Com<()> {
            self.0.done.set(done);
            if let Some(path) = now.as_ref().and_then(path_of) {
                self.0.now.replace(Some(path));
            }
            Ok(())
        }

        fn StartOperations(&self) -> Com<()> {
            Ok(())
        }
        fn FinishOperations(&self, _: HRESULT) -> Com<()> {
            Ok(())
        }
        fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Com<()> {
            Ok(())
        }
        fn PostRenameItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            _: &PCWSTR,
            _: HRESULT,
            _: Ref<IShellItem>,
        ) -> Com<()> {
            Ok(())
        }
        fn PreMoveItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            _: Ref<IShellItem>,
            _: &PCWSTR,
        ) -> Com<()> {
            Ok(())
        }
        fn PostMoveItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            _: Ref<IShellItem>,
            _: &PCWSTR,
            _: HRESULT,
            _: Ref<IShellItem>,
        ) -> Com<()> {
            Ok(())
        }
        fn PreCopyItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            _: Ref<IShellItem>,
            _: &PCWSTR,
        ) -> Com<()> {
            Ok(())
        }
        fn PostCopyItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            _: Ref<IShellItem>,
            _: &PCWSTR,
            _: HRESULT,
            _: Ref<IShellItem>,
        ) -> Com<()> {
            Ok(())
        }
        fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Com<()> {
            Ok(())
        }
        fn PostNewItem(
            &self,
            _: u32,
            _: Ref<IShellItem>,
            _: &PCWSTR,
            _: &PCWSTR,
            _: u32,
            _: HRESULT,
            _: Ref<IShellItem>,
        ) -> Com<()> {
            Ok(())
        }
        fn UpdateProgress(&self, _: u32, _: u32) -> Com<()> {
            Ok(())
        }
        fn ResetTimer(&self) -> Com<()> {
            Ok(())
        }
        fn PauseTimer(&self) -> Com<()> {
            Ok(())
        }
        fn ResumeTimer(&self) -> Com<()> {
            Ok(())
        }
    }

    pub(super) fn recycle(path: &Path) -> Result<Gone, Why> {
        // The shell needs COM on its thread, and a thread of the pool has none.
        // SAFETY: undone below on the same thread, where it was done at all.
        let com =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        let done = with_com(path);
        if com.is_ok() {
            // SAFETY: as above; everything of COM's is dropped by now.
            unsafe { CoUninitialize() };
        }
        done
    }

    fn with_com(path: &Path) -> Result<Gone, Why> {
        let told = Rc::new(Told::default());
        let run = || -> Com<()> {
            let listener: IFileOperationProgressSink = Listener(told.clone()).into();
            // No window and no question of the shell's own, and nothing but the item itself (a
            // saved page's folder would go along with it).
            let flags = FOF_NO_UI
                | FOF_ALLOWUNDO
                | FOF_NO_CONNECTED_ELEMENTS
                | FOFX_EARLYFAILURE
                | FOFX_RECYCLEONDELETE;
            // SAFETY: plain calls on this thread, whose COM is up; every argument outlives them.
            unsafe {
                let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
                work.SetOperationFlags(flags)?;
                let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
                work.DeleteItem(&item, &listener)?;
                work.PerformOperations()
            }
        };
        let ran = run();
        if told.for_good.get() {
            return Err(Why::NoBin);
        }
        let now = told.now.take();
        match (ran.and_then(|()| told.done.get().ok()), now) {
            (Ok(()), Some(now)) => {
                let note = note_of(&now);
                Ok(Gone { now, was: path.to_owned(), note })
            }
            // Nothing says that it went, or where to.
            (Ok(()), None) if path.exists() => Err(Why::NoBin),
            (Ok(()), None) => Err(Why::Gone),
            (Err(e), _) => Err(why(e.code(), &e.message())),
        }
    }

    /// The bin keeps `$Rxyz.txt`, and beside it `$Ixyz.txt`, which says where that came from.
    pub(super) fn note_of(now: &Path) -> Option<PathBuf> {
        let name = now.file_name()?.to_str()?.strip_prefix("$R")?;
        Some(now.with_file_name(format!("$I{name}")))
    }

    fn why(code: HRESULT, said: &str) -> Why {
        let (busy, denied) =
            (HRESULT::from(ERROR_SHARING_VIOLATION), HRESULT::from(ERROR_ACCESS_DENIED));
        Why::Failed(match code {
            c if c == busy || c == COPYENGINE_E_SHARING_VIOLATION_SRC => {
                "A program has it open".into()
            }
            c if c == denied || c == COPYENGINE_E_ACCESS_DENIED_SRC => {
                "No permission to delete it".into()
            }
            _ if said.is_empty() => format!("Windows said {:#010x}", code.0),
            _ => said.trim_end().trim_end_matches('.').to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bin that goes with the test.
    fn bin() -> tempfile::TempDir {
        let bin = tempfile::tempdir().unwrap();
        TEST_BIN.set(Some(bin.path().to_owned()));
        bin
    }

    #[test]
    fn what_was_deleted_comes_back_with_its_folder() {
        let (_bin, dir) = (bin(), tempfile::tempdir().unwrap());
        let file = dir.path().join("src/a b.txt");
        fs::create_dir(file.parent().unwrap()).unwrap();
        fs::write(&file, "one").unwrap();
        let gone = recycle(&file).unwrap();
        assert!(!file.exists());
        fs::remove_dir(file.parent().unwrap()).unwrap();
        gone.put_back().unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "one");
        // Its note went with it, and a second press finds nothing.
        assert!(!gone.note.as_ref().unwrap().exists());
        assert_eq!(gone.put_back(), Err(NotBack::Emptied));
        assert_eq!(recycle(&dir.path().join("none")).unwrap_err(), Why::Gone);
    }

    #[test]
    fn nothing_that_is_there_by_now_is_written_over() {
        let (_bin, dir) = (bin(), tempfile::tempdir().unwrap());
        let file = dir.path().join("a.txt");
        fs::write(&file, "one").unwrap();
        let first = recycle(&file).unwrap();
        fs::write(&file, "two").unwrap();
        // The same name twice: each has its own place in the bin.
        let second = recycle(&file).unwrap();
        fs::write(&file, "three").unwrap();
        assert_eq!(first.put_back(), Err(NotBack::Taken));
        assert_eq!(fs::read_to_string(&file).unwrap(), "three");
        fs::remove_file(&file).unwrap();
        second.put_back().unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "two");
    }

    #[test]
    fn without_a_bin_nothing_is_deleted() {
        TEST_BIN.set(None);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, "one").unwrap();
        assert_eq!(recycle(&file).unwrap_err(), Why::NoBin);
        assert!(file.exists());
    }

    /// WHEN Windows' shell would read a name as another, THEN its bin is not asked: it would take the
    /// file beside it.
    #[test]
    fn a_name_windows_reads_otherwise_is_none_for_its_bin() {
        for name in
            ["notes.", "notes ", "a./b.txt", "nul", "NUL.txt", "con .log", "com1", "x/aux.c/y"]
        {
            assert!(!is_read_as_written(Path::new(name)), "{name:?}");
        }
        for name in ["notes", ".env", "a.b/c d.txt", "null", "nul-1", "console.log", "com", "com10"]
        {
            assert!(is_read_as_written(Path::new(name)), "{name:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn of_two_names_windows_reads_as_one_neither_goes_to_the_bin_for_the_other() {
        let (_bin, dir) = (bin(), tempfile::tempdir().unwrap());
        let folder = dir.path().canonicalize().unwrap();
        for name in ["notes", "notes.", "nul", "solo."] {
            fs::write(folder.join(name), name).unwrap();
        }
        for name in ["notes.", "nul", "solo."] {
            assert_eq!(recycle(&folder.join(name)), Err(Why::NoBin), "{name}");
            assert_eq!(fs::read_to_string(folder.join(name)).unwrap(), name);
        }
        assert!(recycle(&folder.join("notes")).is_ok());
        assert_eq!(fs::read_to_string(folder.join("notes.")).unwrap(), "notes.");
        // For good, and only what was clicked.
        let root = trunkr_core::workspace_files::entry_path(&folder, "nul");
        assert_eq!(root.unwrap(), folder.join("nul"));
        for name in ["notes.", "nul", "solo."] {
            trunkr_core::workspace_files::delete(&folder, name).unwrap();
        }
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    }

    /// WHEN Windows' own bin takes a file or a whole folder, THEN it lies there and comes back
    /// whole, and the bin keeps nothing of it.
    #[cfg(windows)]
    #[test]
    fn windows_own_bin_gives_everything_back() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("a folder");
        fs::create_dir_all(folder.join("in/it")).unwrap();
        fs::write(folder.join("in/it/deep.txt"), "deep").unwrap();
        fs::write(dir.path().join("a.txt"), "one").unwrap();
        for path in [dir.path().join("a.txt"), folder.clone()] {
            let gone = match windows_shell::recycle(&path) {
                Ok(gone) => gone,
                // A computer whose bin is switched off.
                Err(Why::NoBin) => {
                    assert!(path.exists());
                    continue;
                }
                Err(why) => panic!("{path:?}: {why:?}"),
            };
            assert!(!path.exists() && gone.now.exists(), "{gone:?}");
            assert!(gone.note.as_ref().is_some_and(|note| note.exists()), "{gone:?}");
            gone.put_back().unwrap();
            assert!(path.exists() && !gone.note.as_ref().unwrap().exists());
        }
        assert_eq!(fs::read_to_string(folder.join("in/it/deep.txt")).unwrap(), "deep");
    }

    /// WHEN a program has a file open, THEN it stays, and the reason is said in plain words.
    #[cfg(windows)]
    #[test]
    fn a_file_in_use_stays() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "one").unwrap();
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        match windows_shell::recycle(&path) {
            Err(Why::Failed(why)) => assert_eq!(why, "A program has it open"),
            other => panic!("{other:?}"),
        }
        drop(held);
        assert!(path.exists());
    }
}
