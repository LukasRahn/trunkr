//! Which programs hold a folder on Windows, where one that is in use can be neither renamed nor
//! moved. It only gives a message a name: nothing is decided from it, whatever cannot be read is not
//! named, and a program may be named that is gone a moment later. Elsewhere a folder in use can be
//! renamed, so nobody is ever named.

#[cfg(not(windows))]
use std::path::PathBuf;

/// A program that holds a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    pub pid: u32,
    /// What the program calls itself ("Windows PowerShell"), else its file's name.
    pub name: String,
}

/// The programs that stand in one of `folders`, a shell, an agent or an editor started there: as long
/// as they run it stays. Of this user's; not this one, nor one that is `ours`. Takes some
/// milliseconds: never on the UI's thread.
#[cfg(not(windows))]
pub fn who_stands_in(_: &[PathBuf], _: &dyn Fn(u32) -> bool) -> Vec<Holder> {
    Vec::new()
}

/// Who may be in the way of one of `folders` that could not be renamed: [`who_stands_in`], and if
/// that is nobody, who has it or something near its top open. One of those may do so without being in
/// the way, and a second goes by: only for a rename that failed.
#[cfg(not(windows))]
pub fn who_holds(_: &[PathBuf], _: &dyn Fn(u32) -> bool) -> Vec<Holder> {
    Vec::new()
}

#[cfg(windows)]
pub use sys::{who_holds, who_stands_in};

/// What a program calls itself, as a line to show: another program's text.
#[cfg(any(windows, test))]
fn plain(name: &str) -> Option<String> {
    const LONGEST: usize = 60;
    let name: String = name.chars().filter(|c| !c.is_control()).take(LONGEST).collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Whether `path` is `folder` or in it, as Windows compares them.
#[cfg(any(windows, test))]
fn within(path: &str, folder: &str) -> bool {
    let plain = |path: &str| {
        let path = path.strip_prefix(r"\\?\").unwrap_or(path).replace('/', r"\");
        path.trim_end_matches('\\').to_lowercase()
    };
    let (path, folder) = (plain(path), plain(folder));
    let rest = path.strip_prefix(&folder).filter(|_| !folder.is_empty());
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

#[cfg(windows)]
mod sys {
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::fs::{self, OpenOptions};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::time::{Duration, Instant};

    use windows_sys::Wdk::Storage::FileSystem::{
        FileProcessIdsUsingFileInformation, NtQueryInformationFile,
    };
    use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
    use windows_sys::Win32::Foundation::{
        CloseHandle, HANDLE, INVALID_HANDLE_VALUE, UNICODE_STRING,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_BASIC_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
        QueryFullProcessImageNameW,
    };

    use super::{Holder, plain, within};

    /// How long is looked for who has something open: Windows goes through every open file of the PC
    /// for each one asked about.
    const LOOKS: Duration = Duration::from_secs(1);

    pub fn who_stands_in(folders: &[PathBuf], ours: &dyn Fn(u32) -> bool) -> Vec<Holder> {
        let stands = |pid: u32| {
            let at = Process::open(pid)?.folder()?;
            folders.iter().any(|folder| within(&at, &folder.to_string_lossy())).then_some(pid)
        };
        let running = running();
        let found: Vec<u32> = running.keys().filter_map(|&pid| stands(pid)).collect();
        named(found, &running, ours)
    }

    pub fn who_holds(folders: &[PathBuf], ours: &dyn Fn(u32) -> bool) -> Vec<Holder> {
        let stand = who_stands_in(folders, ours);
        if !stand.is_empty() {
            return stand;
        }
        let until = Instant::now() + LOOKS;
        // The folders themselves, then what lies in them.
        let inside = folders.iter().flat_map(|folder| fs::read_dir(folder).into_iter().flatten());
        let inside = inside.flatten().map(|entry| entry.path());
        let mut found = Vec::new();
        for path in folders.iter().cloned().chain(inside) {
            if Instant::now() >= until {
                break;
            }
            found.extend(users_of(&path));
        }
        found.sort_unstable();
        found.dedup();
        named(found, &running(), ours)
    }

    /// The processes `pids` with what their programs are called.
    fn named(
        pids: Vec<u32>,
        running: &BTreeMap<u32, String>,
        ours: &dyn Fn(u32) -> bool,
    ) -> Vec<Holder> {
        // The first two are Windows itself.
        let other = |pid: &u32| *pid > 4 && *pid != std::process::id() && !ours(*pid);
        let name = |pid: u32| {
            let own = Process::open(pid).and_then(|process| description(&process.program()?));
            let file = || plain(file_name(running.get(&pid)?));
            Some(Holder { pid, name: own.or_else(file)? })
        };
        pids.into_iter().filter(other).filter_map(name).collect()
    }

    /// "notepad.exe" without what every program ends in.
    fn file_name(name: &str) -> &str {
        let cut = name.len().saturating_sub(4);
        match name.get(cut..) {
            Some(end) if end.eq_ignore_ascii_case(".exe") => &name[..cut],
            _ => name,
        }
    }

    /// Every running process with its program's file name.
    fn running() -> BTreeMap<u32, String> {
        let mut all = BTreeMap::new();
        // SAFETY: plain call; INVALID_HANDLE_VALUE is a failure.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return all;
        }
        // SAFETY: an all-zero PROCESSENTRY32W is valid once its size is set.
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        // SAFETY: an open snapshot and a sized entry.
        let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while more {
            let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            all.insert(entry.th32ProcessID, name);
            // SAFETY: as above.
            more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        // SAFETY: opened above, closed once.
        unsafe { CloseHandle(snapshot) };
        all
    }

    /// An open process of this user.
    struct Process(HANDLE);

    impl Drop for Process {
        fn drop(&mut self) {
            // SAFETY: opened by `open`, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Where a 64-bit process keeps its parameters, and they its current folder.
    const PARAMETERS: usize = 0x20;
    const FOLDER: usize = 0x38;

    impl Process {
        /// Its memory may be read only for this user's own; of another one just the program is told.
        fn open(pid: u32) -> Option<Process> {
            let ask = [
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                PROCESS_QUERY_LIMITED_INFORMATION,
            ];
            // SAFETY: plain calls; a null handle is a failure.
            let mut opened = ask.into_iter().map(|access| unsafe { OpenProcess(access, 0, pid) });
            opened.find(|process| !process.is_null()).map(Process)
        }

        /// The file it runs.
        fn program(&self) -> Option<String> {
            let mut path = vec![0u16; 32 * 1024];
            let mut size = path.len() as u32;
            // SAFETY: an open process and `size` writable units.
            let ok = unsafe { QueryFullProcessImageNameW(self.0, 0, path.as_mut_ptr(), &mut size) };
            (ok != 0).then(|| String::from_utf16_lossy(&path[..size as usize]))
        }

        /// Its current folder. Nothing says where it stands but the process's own memory, whose
        /// layout no page of Windows names: whatever is no path there names nobody.
        fn folder(&self) -> Option<String> {
            // SAFETY: all zeros are a valid value of this plain struct.
            let mut basic: PROCESS_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            let size = size_of::<PROCESS_BASIC_INFORMATION>() as u32;
            // SAFETY: an open process, `size` writable bytes, and no wish for the length.
            let status = unsafe {
                NtQueryInformationProcess(
                    self.0,
                    ProcessBasicInformation,
                    (&raw mut basic).cast(),
                    size,
                    ptr::null_mut(),
                )
            };
            if status < 0 || basic.PebBaseAddress.is_null() {
                return None;
            }
            let parameters: usize = self.read(basic.PebBaseAddress as usize + PARAMETERS)?;
            let text: UNICODE_STRING = self.read(parameters.checked_add(FOLDER)?)?;
            let mut units = vec![0u16; usize::from(text.Length) / 2];
            self.fill(text.Buffer as usize, units.as_mut_ptr().cast(), units.len() * 2)?;
            Some(String::from_utf16_lossy(&units))
        }

        /// The plain value at `at` in its memory.
        fn read<T: Copy>(&self, at: usize) -> Option<T> {
            let mut value = std::mem::MaybeUninit::<T>::zeroed();
            self.fill(at, value.as_mut_ptr().cast(), size_of::<T>())?;
            // SAFETY: only numbers and pointers are read so, for which any bytes are a value.
            Some(unsafe { value.assume_init() })
        }

        fn fill(&self, at: usize, to: *mut c_void, size: usize) -> Option<()> {
            let mut read = 0;
            // SAFETY: the callers give `size` writable bytes at `to`; `at` is an address in the
            // other process, which the system checks.
            let ok = unsafe { ReadProcessMemory(self.0, at as *const c_void, to, size, &mut read) };
            (ok != 0 && read == size).then_some(())
        }
    }

    /// The processes that have the file or folder `path` open.
    fn users_of(path: &Path) -> Vec<u32> {
        let mut open = OpenOptions::new();
        // Asks for nothing anybody could be in the way of, nor be kept out by.
        open.access_mode(FILE_READ_ATTRIBUTES).share_mode(7);
        open.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
        let Ok(file) = open.open(path) else { return Vec::new() };
        // A count, then that many ids, each as wide as a pointer.
        let mut list = [0usize; 256];
        // SAFETY: all zeros are a valid value of this plain struct.
        let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        // SAFETY: an open file and as many writable bytes as are named.
        let said = unsafe {
            NtQueryInformationFile(
                file.as_raw_handle(),
                &mut status,
                list.as_mut_ptr().cast(),
                size_of_val(&list) as u32,
                FileProcessIdsUsingFileInformation,
            )
        };
        if said < 0 {
            return Vec::new();
        }
        // The count is 32 bits wide, whatever stands behind it.
        let count = (list[0] as u32 as usize).min(list.len() - 1);
        list[1..=count].iter().map(|&pid| pid as u32).collect()
    }

    /// What the program in the file `program` says it is.
    fn description(program: &str) -> Option<String> {
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let file = wide(program);
        // SAFETY: a text that ends in a zero, and no wish for the unused handle.
        let size = unsafe { GetFileVersionInfoSizeW(file.as_ptr(), ptr::null_mut()) };
        if size == 0 || size > 1024 * 1024 {
            return None;
        }
        let mut info = vec![0u32; (size as usize).div_ceil(4)];
        // SAFETY: a text that ends in a zero and `size` writable bytes.
        if unsafe { GetFileVersionInfoW(file.as_ptr(), 0, size, info.as_mut_ptr().cast()) } == 0 {
            return None;
        }
        // What it holds under `key`, as so many units.
        let value = |key: &str| {
            let (key, mut at, mut len) = (wide(key), ptr::null_mut(), 0u32);
            // SAFETY: the block read above, a text that ends in a zero, two valid out-pointers.
            let ok =
                unsafe { VerQueryValueW(info.as_ptr().cast(), key.as_ptr(), &mut at, &mut len) };
            if ok == 0 || at.is_null() {
                return None;
            }
            Some((at.cast::<u16>().cast_const(), len as usize))
        };
        let (at, _) = value(r"\VarFileInfo\Translation").filter(|(_, bytes)| *bytes >= 4)?;
        // SAFETY: at least four bytes lie there, aligned as the block lays out its values.
        let (language, page) = unsafe { (at.read_unaligned(), at.add(1).read_unaligned()) };
        let key = format!(r"\StringFileInfo\{language:04x}{page:04x}\FileDescription");
        let (at, units) = value(&key)?;
        // SAFETY: `units` of the block, which lives on; the count takes the zero at the end in.
        let text = unsafe { std::slice::from_raw_parts(at, units) };
        let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
        plain(&String::from_utf16_lossy(&text[..end]))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::process::{Child, Command, Stdio};

        /// A program with `cwd` as its current folder that waits for its stdin, ended with the test.
        struct Waits(Child);

        impl Waits {
            fn run(program: &Path, args: &[&str], cwd: &Path) -> Waits {
                let mut command = Command::new(program);
                command.args(args).current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::null());
                Waits(command.spawn().unwrap())
            }
        }

        impl Drop for Waits {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        fn root() -> String {
            std::env::var("SystemRoot").unwrap_or_default()
        }

        fn cmd() -> PathBuf {
            trunkr_core::shell::system32(&root(), "cmd.exe")
        }

        /// `who`'s answer about `folder` for process `pid`: a program is in its folder a moment after
        /// it began.
        fn named_by(
            who: impl Fn(&[PathBuf], &dyn Fn(u32) -> bool) -> Vec<Holder>,
            folder: &Path,
            pid: u32,
        ) -> Option<Holder> {
            let since = Instant::now();
            loop {
                let all = who(&[folder.to_owned()], &|_| false);
                let own = all.into_iter().find(|holder| holder.pid == pid);
                if own.is_some() || since.elapsed() > Duration::from_secs(5) {
                    return own;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        #[test]
        fn a_program_that_stands_in_the_folder_is_named_and_none_beside_it() {
            let tmp = tempfile::tempdir().unwrap();
            let (shop, deep) = (tmp.path().join("Shop"), tmp.path().join(r"Shop\a\b\c\d"));
            let beside = tmp.path().join("Shop-old");
            fs::create_dir_all(&deep).unwrap();
            fs::create_dir_all(&beside).unwrap();
            let inside = Waits::run(&cmd(), &["/q", "/k"], &deep);
            let other = Waits::run(&cmd(), &["/q", "/k"], &beside);
            let spelled = PathBuf::from(shop.to_string_lossy().to_uppercase().replace('\\', "/"));
            let named = named_by(who_stands_in, &spelled, inside.0.id()).expect("it stands there");
            // In the language of this Windows.
            assert_ne!(named.name, "cmd");
            let shops = [shop.clone()];
            assert_eq!(who_stands_in(&shops, &|_| false), [named]);
            assert_eq!(who_stands_in(&shops, &|pid| pid == inside.0.id()), []);
            assert!(named_by(who_stands_in, &beside, other.0.id()).is_some());

            let store = tmp.path().join("Store");
            assert!(fs::rename(&shop, &store).is_err(), "it is in the way");
            drop(inside);
            assert_eq!(who_stands_in(&shops, &|_| false), []);
            fs::rename(&shop, &store).unwrap();
        }

        #[test]
        fn a_program_that_has_something_open_in_the_folder_is_named() {
            let tmp = tempfile::tempdir().unwrap();
            let shop = tmp.path().join("shop");
            fs::create_dir(&shop).unwrap();
            // What it says goes into the file for as long as it runs, and it stands elsewhere.
            let mut command = Command::new(cmd());
            command.args(["/q", "/k"]).current_dir(tmp.path()).stdin(Stdio::piped());
            command.stdout(fs::File::create(shop.join("log.txt")).unwrap());
            let writes = Waits(command.spawn().unwrap());
            drop(command);
            assert!(named_by(who_holds, &shop, writes.0.id()).is_some());
            assert_eq!(who_stands_in(std::slice::from_ref(&shop), &|_| false), []);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_s_neighbours_are_not_in_it() {
        for (path, is) in [
            (r"C:\code\shop", true),
            (r"C:\Code\Shop\", true),
            (r"\\?\C:\code\shop\src", true),
            (r"C:\code\shop-old", false),
            (r"C:\code", false),
        ] {
            assert_eq!(within(path, "c:/code/shop/"), is, "{path}");
        }
        assert!(!within(r"C:\code", ""));
    }

    #[test]
    fn a_name_is_one_short_line() {
        assert_eq!(plain("Note\npad\u{7}  ").as_deref(), Some("Notepad"));
        assert_eq!(plain(&"x".repeat(500)).unwrap().len(), 60);
        assert_eq!(plain(" \r\n"), None);
    }
}
