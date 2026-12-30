use super::WinChild;
use crate::cmdbuilder::CommandBuilder;
use crate::win::procthreadattr::ProcThreadAttributeList;
use anyhow::{bail, ensure, Error};
use filedescriptor::{FileDescriptor, OwnedHandle};
use lazy_static::lazy_static;
use shared_library::shared_library;
use std::ffi::{c_void, OsString};
use std::io::Error as IoError;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::{mem, ptr};
use winapi::shared::minwindef::{BOOL, DWORD, HMODULE};
use winapi::shared::winerror::{HRESULT, S_OK};
use winapi::um::handleapi::*;
use winapi::um::processthreadsapi::*;
use winapi::um::winbase::{
    CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};
use winapi::um::wincon::COORD;
use winapi::um::winnt::HANDLE;

pub type HPCON = HANDLE;

pub const PSUEDOCONSOLE_INHERIT_CURSOR: DWORD = 0x1;
pub const PSEUDOCONSOLE_RESIZE_QUIRK: DWORD = 0x2;
pub const PSEUDOCONSOLE_WIN32_INPUT_MODE: DWORD = 0x4;
#[allow(dead_code)]
pub const PSEUDOCONSOLE_PASSTHROUGH_MODE: DWORD = 0x8;
// Trunkr: a newer conpty.dll counts columns per character, as the terminal does. Its default
// counts per grapheme: a character with U+FE0F or a joined emoji is as wide there as one emoji.
const PSEUDOCONSOLE_GLYPH_WIDTH_WCSWIDTH: DWORD = 0x10;

shared_library!(ConPtyFuncs,
    pub fn CreatePseudoConsole(
        size: COORD,
        hInput: HANDLE,
        hOutput: HANDLE,
        flags: DWORD,
        hpc: *mut HPCON
    ) -> HRESULT,
    pub fn ResizePseudoConsole(hpc: HPCON, size: COORD) -> HRESULT,
    pub fn ClosePseudoConsole(hpc: HPCON),
);

// Trunkr: the conpty.dll this process's pseudoconsoles come from, by its absolute path, or
// `None` for Windows' own (kernel32's). Decided once, at the latest by the first pseudoconsole.
static CONPTY_DLL: OnceLock<Option<PathBuf>> = OnceLock::new();

// Trunkr: LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32: what the DLL itself
// loads comes from its own folder or System32, never the current folder or PATH.
const SEARCH_DLL_DIR_AND_SYSTEM32: DWORD = 0x0000_0100 | 0x0000_0800;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: HANDLE, flags: DWORD) -> HMODULE;
    fn GetProcAddress(module: HMODULE, name: *const u8) -> *const c_void;
}

/// Trunkr: `ConptyClearPseudoConsole` of the named DLL: the console empties its screen, the row of
/// the cursor staying as the first one, without a word in its output.
type Clear = unsafe extern "system" fn(HPCON, BOOL) -> HRESULT;

/// Trunkr: which conpty.dll the pseudoconsoles of this process use: the one at `path` (an
/// absolute path, and loaded by that path alone), or `None` for Windows' own. Only the first
/// call counts, and only before the first pseudoconsole: `false` when it came too late.
pub fn use_conpty_dll(path: Option<PathBuf>) -> bool {
    CONPTY_DLL.set(path).is_ok()
}

/// Trunkr: with the functions, the flags only the named DLL takes and how it clears a screen
/// (none of both for Windows' own).
fn load_conpty() -> (ConPtyFuncs, DWORD, Option<Clear>) {
    // If the kernel doesn't export these functions then their system is
    // too old and we cannot run.
    let kernel = ConPtyFuncs::open(Path::new("kernel32.dll")).expect(
        "this system does not support conpty.  Windows 10 October 2018 or newer is required",
    );

    // Trunkr: never a conpty.dll found through the DLL search path (the program's folder, the
    // current folder, PATH), only the one `use_conpty_dll` named. Loaded first with a search of
    // its own folder and System32 alone for what it needs; `open` then gets that same module.
    match CONPTY_DLL.get_or_init(|| None) {
        Some(path) if path.is_absolute() => {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            let flags = SEARCH_DLL_DIR_AND_SYSTEM32;
            let module = unsafe { LoadLibraryExW(wide.as_ptr(), ptr::null_mut(), flags) };
            if module.is_null() {
                return (kernel, 0, None);
            }
            let clear = unsafe { GetProcAddress(module, b"ConptyClearPseudoConsole\0".as_ptr()) };
            let clear = (!clear.is_null())
                .then(|| unsafe { mem::transmute::<*const c_void, Clear>(clear) });
            match ConPtyFuncs::open(path) {
                Ok(named) => (named, PSEUDOCONSOLE_GLYPH_WIDTH_WCSWIDTH, clear),
                Err(_) => (kernel, 0, None),
            }
        }
        _ => (kernel, 0, None),
    }
}

lazy_static! {
    static ref CONPTY: (ConPtyFuncs, DWORD, Option<Clear>) = load_conpty();
}

pub struct PsuedoCon {
    con: HPCON,
}

unsafe impl Send for PsuedoCon {}
unsafe impl Sync for PsuedoCon {}

impl Drop for PsuedoCon {
    fn drop(&mut self) {
        unsafe { (CONPTY.0.ClosePseudoConsole)(self.con) };
    }
}

impl PsuedoCon {
    pub fn new(size: COORD, input: FileDescriptor, output: FileDescriptor) -> Result<Self, Error> {
        let mut con: HPCON = INVALID_HANDLE_VALUE;
        let result = unsafe {
            (CONPTY.0.CreatePseudoConsole)(
                size,
                input.as_raw_handle() as _,
                output.as_raw_handle() as _,
                PSUEDOCONSOLE_INHERIT_CURSOR
                    | PSEUDOCONSOLE_RESIZE_QUIRK
                    | PSEUDOCONSOLE_WIN32_INPUT_MODE
                    | CONPTY.1,
                &mut con,
            )
        };
        ensure!(
            result == S_OK,
            "failed to create psuedo console: HRESULT {}",
            result
        );
        Ok(Self { con })
    }

    pub fn resize(&self, size: COORD) -> Result<(), Error> {
        let result = unsafe { (CONPTY.0.ResizePseudoConsole)(self.con, size) };
        ensure!(
            result == S_OK,
            "failed to resize console to {}x{}: HRESULT: {}",
            size.X,
            size.Y,
            result
        );
        Ok(())
    }

    /// Trunkr: whether [`Self::clear`] does anything.
    pub fn clears() -> bool {
        CONPTY.2.is_some()
    }

    /// Trunkr: empties the console's screen but for the cursor's row, which becomes the first.
    pub fn clear(&self) {
        if let Some(clear) = CONPTY.2 {
            unsafe { clear(self.con, 1) };
        }
    }

    pub fn spawn_command(&self, cmd: CommandBuilder) -> anyhow::Result<WinChild> {
        let mut si: STARTUPINFOEXW = unsafe { mem::zeroed() };
        si.StartupInfo.cb = mem::size_of::<STARTUPINFOEXW>() as u32;
        // Explicitly set the stdio handles as invalid handles otherwise
        // we can end up with a weird state where the spawned process can
        // inherit the explicitly redirected output handles from its parent.
        // For example, when daemonizing wezterm-mux-server, the stdio handles
        // are redirected to a log file and the spawned process would end up
        // writing its output there instead of to the pty we just created.
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        si.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        si.StartupInfo.hStdError = INVALID_HANDLE_VALUE;

        let mut attrs = ProcThreadAttributeList::with_capacity(1)?;
        attrs.set_pty(self.con)?;
        si.lpAttributeList = attrs.as_mut_ptr();

        let mut pi: PROCESS_INFORMATION = unsafe { mem::zeroed() };

        let (mut exe, mut cmdline) = cmd.cmdline()?;
        let cmd_os = OsString::from_wide(&cmdline);

        let cwd = cmd.current_directory();

        let res = unsafe {
            CreateProcessW(
                exe.as_mut_slice().as_mut_ptr(),
                cmdline.as_mut_slice().as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                cmd.environment_block().as_mut_slice().as_mut_ptr() as *mut _,
                cwd.as_ref()
                    .map(|c| c.as_slice().as_ptr())
                    .unwrap_or(ptr::null()),
                &mut si.StartupInfo,
                &mut pi,
            )
        };
        if res == 0 {
            let err = IoError::last_os_error();
            let msg = format!(
                "CreateProcessW `{:?}` in cwd `{:?}` failed: {}",
                cmd_os,
                cwd.as_ref().map(|c| OsString::from_wide(c)),
                err
            );
            log::error!("{}", msg);
            bail!("{}", msg);
        }

        // Make sure we close out the thread handle so we don't leak it;
        // we do this simply by making it owned
        let _main_thread = unsafe { OwnedHandle::from_raw_handle(pi.hThread as _) };
        let proc = unsafe { OwnedHandle::from_raw_handle(pi.hProcess as _) };

        Ok(WinChild {
            proc: Mutex::new(proc),
        })
    }
}
