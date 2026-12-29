//! A file in the system's own file manager, marked there; a folder opens itself.
//!
//! Windows' shell takes no path with a `/` in it, and an agent, a project's file list and a page
//! all write one, so what goes to the system is spelled its way first.

use std::path::{Path, PathBuf};

use gpui::{App, Task};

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

#[cfg(windows)]
mod shell {
    use std::path::Path;

    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        ILFree, SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{Error, HSTRING, Result, w};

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

    #[test]
    fn a_path_keeps_what_it_names() {
        let path = Path::new("one/two/three.rs");
        assert_eq!(as_the_system_writes(path), path);
    }
}
