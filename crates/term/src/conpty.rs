//! Microsoft's newer pseudoconsole (#1152): `conpty.dll` and the `OpenConsole.exe` it starts from
//! its own folder, shipped beside the app and the holder (`scripts/conpty.mjs` fetches them from
//! the NuGet package `conpty.json` pins). Windows' own pseudoconsole drops the cursor move after a
//! row a program filled exactly, so the terminal took such a row for a wrapped one, and a wider
//! pane joined it with the next. Only the pinned bytes are used, loaded by their absolute path
//! (the patched `portable_pty::win::use_conpty_dll`, `vendor/README.md`): never a `conpty.dll`
//! found through the DLL search path. Without them every pty runs on Windows' own, as before.

#[cfg(windows)]
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::OnceLock;

/// The NuGet package and its version, as `conpty.json` names them.
pub const PACKAGE: (&str, &str) = ("Microsoft.Windows.Console.ConPTY", "1.25.261109001");

/// The files beside the program in an x64 build, each with its SHA-256.
pub const X64: [(&str, &str); 2] = [
    ("conpty.dll", "e971856f89748dc3b458125e9afdd79b5e9574a7c937676116d3cbbd3b71f492"),
    ("OpenConsole.exe", "b17e48b07ef153b420f0a6e178bacd31fb4c3390e21ae746586213fc0719a775"),
];

/// The files beside the program in an arm64 build, each with its SHA-256.
pub const ARM64: [(&str, &str); 2] = [
    ("conpty.dll", "3608cef830a1c4fbbf3981594ad3f64ebe2df6db98fe43a48a4ca7d2875d8959"),
    ("OpenConsole.exe", "c04334f450b5731930b63a28ac4da8a058367242dbcf2fb9b323ea25e5a23252"),
];

/// The files of this build, each with its SHA-256: none off Windows.
#[cfg(all(windows, target_arch = "x86_64"))]
pub const FILES: &[(&str, &str)] = &X64;
#[cfg(all(windows, target_arch = "aarch64"))]
pub const FILES: &[(&str, &str)] = &ARM64;
#[cfg(not(all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))))]
pub const FILES: &[(&str, &str)] = &[];

/// Whether `bytes` are the ones `sha256` (lowercase hex) pins: never for an empty pin.
#[cfg(windows)]
pub fn is_pinned(bytes: &[u8], sha256: &str) -> bool {
    use sha2::{Digest, Sha256};
    let hex: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    !sha256.is_empty() && hex == sha256
}

/// Why `dir` does not hold each of [`FILES`] with exactly its pinned bytes, if it does not.
#[cfg(windows)]
pub fn check(dir: &Path) -> Result<(), String> {
    if FILES.is_empty() {
        return Err("none is pinned for this build".into());
    }
    for (name, sha256) in FILES {
        let path = dir.join(name);
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if !is_pinned(&bytes, sha256) {
            return Err(format!("{} is not the pinned one", path.display()));
        }
    }
    Ok(())
}

/// The `conpty.dll` this process's ptys use, decided once: `None` for Windows' own.
#[cfg(windows)]
static CHOSEN: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Whether this process's ptys run on the bundled pseudoconsole; `false` before the first pty.
#[cfg(windows)]
pub fn bundled() -> bool {
    CHOSEN.get().is_some_and(Option::is_some)
}

/// Before every pty: the bundled pseudoconsole beside this program (the app's exe, or the
/// holder's, which runs from the holders' copy), if it is there as pinned. Decided once.
#[cfg(windows)]
pub(crate) fn ensure() {
    let _ = CHOSEN.get_or_init(|| {
        let exe = std::env::current_exe().unwrap_or_default();
        choose(exe.parent().unwrap_or(Path::new("")))
    });
}

#[cfg(not(windows))]
pub(crate) fn ensure() {}

/// Whether this is the x64 build on an ARM64 Windows. The bundled `conpty.dll` starts the
/// `OpenConsole.exe` beside it, here the x64 one, and an ARM64 Windows needs its own.
#[cfg(windows)]
fn emulated() -> bool {
    use windows_sys::Win32::System::SystemInformation::{
        IMAGE_FILE_MACHINE_ARM64, IMAGE_FILE_MACHINE_UNKNOWN,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, IsWow64Process2};
    let (mut process, mut native) = (IMAGE_FILE_MACHINE_UNKNOWN, IMAGE_FILE_MACHINE_UNKNOWN);
    // SAFETY: a plain query on this process, into two locals.
    let asked = unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, &mut native) } != 0;
    cfg!(target_arch = "x86_64") && asked && native == IMAGE_FILE_MACHINE_ARM64
}

/// The bundled `conpty.dll` in `dir` (absolute) if [`check`] passes, else `None`, told to
/// portable-pty (which loads it by that absolute path alone) and in one log line.
#[cfg(windows)]
fn choose(dir: &Path) -> Option<PathBuf> {
    let checked = if emulated() {
        Err("the x64 build on an ARM64 Windows".into())
    } else if dir.is_absolute() {
        check(dir)
    } else {
        Err(format!("no folder: {dir:?}"))
    };
    let chosen = match checked {
        Ok(()) => Some(dir.join("conpty.dll")),
        Err(why) => {
            log::warn!("Windows' own pseudoconsole: {why}");
            None
        }
    };
    if !portable_pty::win::use_conpty_dll(chosen.clone()) {
        log::warn!("the pseudoconsole was chosen before this program chose: {chosen:?} not taken");
        return None;
    }
    if let Some(dll) = &chosen {
        log::info!("the bundled pseudoconsole: {}", dll.display());
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::{ARM64, PACKAGE, X64};

    /// `scripts/conpty.mjs` fetches what `conpty.json` pins: the same package and files as here.
    #[test]
    fn the_script_fetches_the_files_pinned_here() {
        let pins: serde_json::Value =
            serde_json::from_str(include_str!("../conpty.json")).expect("conpty.json reads");
        let package = (pins["package"].as_str(), pins["version"].as_str());
        assert_eq!(package, (Some(PACKAGE.0), Some(PACKAGE.1)));
        for (arch, files) in [("x64", X64), ("arm64", ARM64)] {
            let named: Vec<(&str, &str)> = pins["files"][arch]
                .as_array()
                .unwrap_or_else(|| panic!("conpty.json has no {arch}"))
                .iter()
                .map(|f| (f["name"].as_str().unwrap_or(""), f["sha256"].as_str().unwrap_or("")))
                .collect();
            assert_eq!(named, files, "{arch}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn only_the_pinned_bytes_pass() {
        use super::{FILES, check, is_pinned};
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(is_pinned(b"abc", abc));
        assert!(!is_pinned(b"abd", abc));
        assert!(!is_pinned(b"abc", ""), "an empty pin pins nothing");
        let dir = tempfile::tempdir().unwrap();
        assert!(check(dir.path()).is_err(), "nothing there");
        for (name, _) in FILES {
            std::fs::write(dir.path().join(name), b"other bytes").unwrap();
        }
        assert!(check(dir.path()).is_err(), "other bytes");
    }
}
