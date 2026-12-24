//! No `conpty.dll` from a folder on PATH or from the current folder (#1152): a pty runs on the
//! pinned one beside the program, loaded by its absolute path, or on Windows' own. Alone in its
//! binary: a process decides its pseudoconsole once, at its first pty.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use manifold_core::palette::ThemeId;
use manifold_term::{SpawnSpec, Terminal, WindowSize};

/// The folder with the pinned pseudoconsole: `MANIFOLD_CONPTY_DIR` (CI), else the build folder's
/// `debug` (`node scripts/conpty.mjs target/debug`).
fn bundled_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("MANIFOLD_CONPTY_DIR") {
        return dir.into();
    }
    let exe = std::env::current_exe().unwrap();
    exe.parent().and_then(Path::parent).expect("the build folder").to_path_buf()
}

/// Where the `conpty.dll` this process loaded is, if it loaded one.
fn loaded_conpty() -> Option<PathBuf> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
    let name: Vec<u16> = "conpty.dll".encode_utf16().chain(Some(0)).collect();
    let mut path = [0u16; 1024];
    // SAFETY: a module of this process, and a buffer as long as said.
    let len = unsafe {
        let module = GetModuleHandleW(name.as_ptr());
        if module.is_null() {
            return None;
        }
        GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32)
    };
    Some(PathBuf::from(String::from_utf16_lossy(&path[..len as usize])))
}

/// Acceptance: a `conpty.dll` lies in a folder on PATH (and in the current folder): the app does
/// not load it.
#[test]
fn a_conpty_dll_on_path_or_in_the_current_folder_is_not_loaded() {
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
    let real = bundled_dir().join("conpty.dll");
    let planted = tempfile::tempdir().unwrap();
    let copy = planted.path().join("conpty.dll");
    if let Err(e) = std::fs::copy(&real, &copy) {
        panic!("{}: {e}: node scripts/conpty.mjs {}", real.display(), bundled_dir().display());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(planted.path().to_path_buf()).chain(std::env::split_paths(&path));
    let path = std::env::join_paths(dirs).unwrap();
    // SAFETY: the one test of this binary, before it starts a thread.
    unsafe { std::env::set_var("PATH", &path) };
    std::env::set_current_dir(planted.path()).unwrap();

    let cmd = PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    let args = ["/d", "/c", "echo", "started"].map(String::from);
    let spec =
        SpawnSpec { program: cmd, args: Vec::from(args), cwd: planted.path().into(), env: vec![] };
    let size = WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 17 };
    let (wake, _woken) = async_channel::bounded(1);
    let theme = *ThemeId::Graphite.terminal();
    let terminal = Terminal::spawn(size, &spec, theme, wake, None).expect("spawn");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !terminal.tail_text(10).lines().any(|line| line.trim_end() == "started") {
        assert!(Instant::now() < deadline, "cmd printed nothing:\n{}", terminal.tail_text(10));
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(loaded_conpty(), None, "a conpty.dll was loaded");
    assert!(!manifold_term::conpty::bundled(), "the folder of this test holds no pseudoconsole");

    // The counter-check: by its bare name the planted one is found, so the app kept it out.
    let name: Vec<u16> = "conpty.dll".encode_utf16().chain(Some(0)).collect();
    // SAFETY: a plain load by name; the module stays loaded until this test process ends.
    let module = unsafe { LoadLibraryW(name.as_ptr()) };
    assert!(!module.is_null(), "the DLL search path does not reach {}", copy.display());
    let found = loaded_conpty().and_then(|dll| std::fs::canonicalize(dll).ok());
    assert_eq!(found, std::fs::canonicalize(&copy).ok());
}
