//! A file in the system's own file manager, marked there; a folder opens itself. And a file in the
//! system's own program for it.
//!
//! Windows' shell takes no path with a `/` in it, and an agent, a project's file list and a page
//! all write one, so what goes to the system is spelled its way first.

use std::path::{Path, PathBuf};

use gpui::{App, Task};
use trunkr_core::file_kind::{is_page, opens_outside};

/// `path` as the system writes it: its own separators, and on Windows without the `\\?\` before a
/// drive.
pub(crate) fn as_the_system_writes(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(rest) = path.to_str().and_then(|p| p.strip_prefix(r"\\?\"))
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return Path::new(rest).components().collect();
    }
    path.components().collect()
}

/// Shows `path`; whether that went well.
pub(crate) fn show(path: &Path, cx: &App) -> Task<bool> {
    let path = as_the_system_writes(path);
    #[cfg(windows)]
    {
        cx.background_executor().spawn(async move {
            shell::show(&path)
                .inspect_err(|e| log::error!("a file could not be shown in its folder: {e}"))
                .is_ok()
        })
    }
    #[cfg(not(windows))]
    {
        // On macOS an app is a folder too, and opening it would start it.
        match path.is_dir() && !cfg!(target_os = "macos") {
            true => cx.open_with_system(&path),
            false => cx.reveal_path(&path),
        }
        Task::ready(true)
    }
}

/// Opens the page in `file` in the user's browser: by the user's own click only. Windows has a
/// program for the files and one for the web, and only that is a browser for sure: without one the
/// file shows in its folder, or it might open where the user writes such files.
pub(crate) fn browse(file: &Path, cx: &mut App) {
    let Some(url) = trunkr_core::page_files::url_of(file) else { return };
    // A check run must not open one (`crate::pane::open_link`).
    if cfg!(debug_assertions) && std::env::var_os("TRUNKR_LINK_LOG").is_some() {
        return log::warn!("open page {url}");
    }
    #[cfg(windows)]
    match shell::browser().map(|browser| std::process::Command::new(browser).arg(url).spawn()) {
        Some(Ok(_)) => {}
        none => {
            log::warn!("the user's browser did not start: {:?}", none.map(|e| e.err()));
            show(file, cx).detach();
        }
    }
    #[cfg(not(windows))]
    cx.open_url(&url);
}

/// Opens `file` with the system's own program for it: by the user's own click only, and only what
/// [`opens_outside`] names, under its name and where a link of that name leads. Whether that went
/// well.
pub(crate) fn open_outside(file: &Path, cx: &App) -> Task<bool> {
    let file = file.to_owned();
    cx.spawn(async move |cx| {
        let named = |path: &Path| path.to_str().is_some_and(opens_outside);
        let looked = file.clone();
        let is_one = cx.background_executor().spawn(async move {
            let real = looked.canonicalize().ok().filter(|real| real.is_file());
            named(&looked) && real.is_some_and(|real| named(&real))
        });
        if !is_one.await {
            return false;
        }
        // A check run must not open one (`crate::pane::open_link`).
        if cfg!(debug_assertions) && std::env::var_os("TRUNKR_LINK_LOG").is_some() {
            log::warn!("open file {}", file.display());
            return true;
        }
        if file.to_str().is_some_and(is_page) {
            cx.update(|cx| browse(&file, cx));
            return true;
        }
        let file = as_the_system_writes(&file);
        #[cfg(windows)]
        let went = cx.background_executor().spawn(async move { shell::launch(&file) }).await;
        #[cfg(not(windows))]
        let went = {
            cx.update(|cx| cx.open_with_system(&file));
            std::io::Result::Ok(())
        };
        went.inspect_err(|e| log::error!("a file could not be opened outside: {e}")).is_ok()
    })
}

#[cfg(windows)]
mod shell {
    use std::path::{Path, PathBuf};

    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        ASSOCF_IS_PROTOCOL, ASSOCSTR_EXECUTABLE, AssocQueryStringW, ILFree,
        SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{Error, HSTRING, PCWSTR, PWSTR, Result, w};

    /// The shell's name for something on the disk.
    pub(super) struct Item(*mut ITEMIDLIST);

    impl Item {
        pub(super) fn of(path: &Path) -> Result<Item> {
            let mut item = std::ptr::null_mut();
            // SAFETY: the shell writes the item it makes to `item`, which this one then owns.
            unsafe { SHParseDisplayName(&HSTRING::from(path), None, &mut item, 0, None)? };
            Ok(Item(item))
        }
    }

    impl Drop for Item {
        fn drop(&mut self) {
            // SAFETY: made by the shell in `of`, and freed only here.
            unsafe { ILFree(Some(self.0)) };
        }
    }

    pub(super) fn show(path: &Path) -> Result<()> {
        // The shell's calls need COM on their thread, and a thread of the pool has none.
        // SAFETY: undone below on the same thread, where it was done at all.
        let com =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        let shown = match path.is_dir() {
            true => open(path),
            // Where Explorer does not mark it, its folder is still better than nothing.
            false => mark(path).or_else(|e| open(path.parent().ok_or(e)?)),
        };
        if com.is_ok() {
            // SAFETY: as above.
            unsafe { CoUninitialize() };
        }
        shown
    }

    /// The program the user has for web pages.
    pub(super) fn browser() -> Option<PathBuf> {
        let mut path = [0u16; 1024];
        let mut length = path.len() as u32;
        let (flags, what) = (ASSOCF_IS_PROTOCOL, ASSOCSTR_EXECUTABLE);
        let into = Some(PWSTR(path.as_mut_ptr()));
        // SAFETY: the buffer is as long as `length` says, and lives until after the call.
        let found =
            unsafe { AssocQueryStringW(flags, what, w!("https"), w!("open"), into, &mut length) };
        found.ok().ok()?;
        let end = path.iter().position(|c| *c == 0)?;
        Some(PathBuf::from(String::from_utf16(&path[..end]).ok()?)).filter(|path| path.is_file())
    }

    /// Opens a file with the program the user has for it. Without one Windows asks which.
    pub(super) fn launch(file: &Path) -> Result<()> {
        const NO_PROGRAM: isize = 31;
        // SAFETY: as in `show`.
        let com =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        let file = HSTRING::from(file);
        let run = |what: PCWSTR| {
            // SAFETY: both strings live until after the call.
            let done = unsafe { ShellExecuteW(None, what, &file, None, None, SW_SHOWNORMAL) };
            match done.0 as isize {
                // Its answer is a number above 32 where it went well.
                33.. => Ok(()),
                no => Err((no, Error::from_thread())),
            }
        };
        let done = match run(w!("open")) {
            Err((NO_PROGRAM, _)) => run(w!("openas")),
            done => done,
        };
        if com.is_ok() {
            // SAFETY: as in `show`.
            unsafe { CoUninitialize() };
        }
        done.map_err(|(_, e)| e)
    }

    fn mark(path: &Path) -> Result<()> {
        let item = Item::of(path)?;
        // SAFETY: the item lives until after the call. With no list of its own the shell opens the
        // folder it is in and marks it.
        unsafe { SHOpenFolderAndSelectItems(item.0, None, 0) }
    }

    /// Opens a folder. The separator at its end says it is one: without it the shell could take a
    /// program of the same name for it.
    fn open(folder: &Path) -> Result<()> {
        let folder = HSTRING::from(folder.join("").as_path());
        // SAFETY: both strings live until after the call.
        let done = unsafe { ShellExecuteW(None, w!("open"), &folder, None, None, SW_SHOWNORMAL) };
        // Its answer is a number above 32 where it went well.
        if done.0 as isize > 32 { Ok(()) } else { Err(Error::from_thread()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN a path has both separators, or Windows' long spelling, THEN the shell still finds what
    /// it names.
    #[cfg(windows)]
    #[test]
    fn the_shell_finds_what_an_agent_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a b.rs"), "").unwrap();
        let long = dir.path().canonicalize().unwrap();
        for path in [dir.path().join("src/a b.rs"), long.join("src").join("a b.rs")] {
            assert!(shell::Item::of(&path).is_err(), "the shell takes {path:?} as it is now");
            let path = as_the_system_writes(&path);
            assert!(shell::Item::of(&path).is_ok(), "{path:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_browser_is_a_program() {
        // None on a computer without one.
        assert!(shell::browser().is_none_or(|browser| browser.extension().is_some()));
    }

    #[test]
    fn a_path_keeps_what_it_names() {
        let path = Path::new("one/two/three.rs");
        assert_eq!(as_the_system_writes(path), path);
    }
}
