//! Who is asking (#503): a lease or a tools token is answered only for a process that is the one
//! it was made for or descends from it ([`trunkr_core::askpass::descends`]). This reads the
//! parents and start times off the OS: a Toolhelp snapshot and `GetProcessTimes` on Windows,
//! `/proc/<pid>/stat` on Linux, `proc_pidinfo` on macOS; elsewhere nothing, so nobody passes.
//! The same tells whether a pane's shell still runs a program ([`has_children`], #759); on
//! Windows that reads one list of every process with its parent and start (#1083).

#[cfg(any(windows, target_os = "linux"))]
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use trunkr_core::askpass::descends;

/// Process `pid` as a token's root: its id and start. `None` when it cannot be read (it is gone).
pub fn root(pid: u32) -> Option<(u32, u64)> {
    Some((pid, sys::start(pid)?))
}

/// Whether process `peer` is `root` or descends from it; no peer or no root: no.
pub fn made_for(peer: Option<u32>, root: Option<(u32, u64)>) -> bool {
    let (Some(peer), Some(root)) = (peer, root) else { return false };
    descends(peer, root, sys::lookup())
}

/// The process that started process `peer`, by its id and start: the agent, of the helper it runs.
/// `None` where that cannot be read, or where that one is gone.
pub fn starter(peer: Option<u32>) -> Option<(u32, u64)> {
    let mut read = sys::lookup();
    let peer = read(peer?)?;
    let start = read(peer.parent)?.start;
    // Windows keeps a dead parent's id on its children: who has it now started later.
    (start <= peer.start).then_some((peer.parent, start))
}

/// Whether process `pid` that started at `start` still runs.
pub fn runs((pid, start): (u32, u64)) -> bool {
    #[cfg(any(windows, target_os = "linux"))]
    {
        sys::runs(pid, start)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        root(pid) == Some((pid, start))
    }
}

/// `roots` and every process they started, and those started, that ran at `since` or later: what ends with a
/// pane. Where the system's list cannot be read, `roots` alone.
pub fn trees(roots: &[(u32, u64)], since: Instant) -> Vec<(u32, u64)> {
    #[cfg(any(windows, target_os = "linux"))]
    if let Some(list) = list_since(since) {
        return trees_in(roots, &list);
    }
    let _ = since;
    roots.to_vec()
}

#[cfg(any(windows, target_os = "linux", test))]
fn trees_in(roots: &[(u32, u64)], list: &[Listed]) -> Vec<(u32, u64)> {
    let mut all = roots.to_vec();
    let mut next = 0;
    while let Some(&(pid, start)) = all.get(next) {
        next += 1;
        // Another process may have the id of one that is gone.
        if !list.iter().any(|p| (p.pid, p.start) == (pid, start)) {
            continue;
        }
        for child in children_in(pid, list) {
            if !all.contains(&(child.pid, child.start)) {
                all.push((child.pid, child.start));
            }
        }
    }
    all
}

/// Whether process `pid` (a pane's shell) has a child running: a program it started. Where that
/// cannot be read, yes, so a program's status stays rather than going while it runs. The answer is
/// from `since` or later: every pane asks, and those that ask at about the same time share one list
/// of the system's processes.
pub fn has_children(pid: u32, since: Instant) -> bool {
    #[cfg(any(windows, target_os = "linux"))]
    {
        // One that started after the list was taken is not in it.
        let old = list_since(since).filter(|list| list.iter().any(|p| p.pid == pid));
        old.or_else(|| list_since(Instant::now())).is_none_or(|list| has_child(pid, &list))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = since;
        sys::has_children(pid)
    }
}

/// [`has_children`] for a holder, which asks for its one shell again and again: the child it found
/// is asked by itself, and the whole list is read again only once that one ended.
#[derive(Default)]
pub struct ChildWatch {
    #[cfg(any(windows, target_os = "linux"))]
    child: Option<(u32, u64)>,
}

impl ChildWatch {
    pub fn has_children(&mut self, pid: u32) -> bool {
        #[cfg(any(windows, target_os = "linux"))]
        {
            if self.child.is_some_and(|(child, start)| sys::runs(child, start)) {
                return true;
            }
            let Some(list) = sys::processes() else { return true };
            self.child = children_in(pid, &list).first().map(|p| (p.pid, p.start));
            has_child(pid, &list)
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        sys::has_children(pid)
    }
}

/// The running processes as they were at `since` or later, `None` where they cannot be read. The
/// last list is kept for whoever asks next.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn list_since(since: Instant) -> Option<Arc<Vec<Listed>>> {
    static LAST: Mutex<Option<(Instant, Arc<Vec<Listed>>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, list)) = last.as_ref().filter(|(at, _)| *at >= since) {
        return Some(list.clone());
    }
    let at = Instant::now();
    let list = Arc::new(sys::processes()?);
    *last = Some((at, list.clone()));
    Some(list)
}

/// A program a shell started that still runs.
#[cfg(windows)]
#[derive(Clone, Debug)]
pub struct Child {
    pub started: std::time::SystemTime,
    /// Its command line, as it was started.
    pub line: String,
}

/// What process `pid` (a pane's shell) runs at `since` or later, the newest first, for its pane's
/// name. Elsewhere than on Windows the terminal itself knows which one is in front
/// (`trunkr_term::foreground`).
#[cfg(windows)]
pub fn children(pid: u32, since: Instant) -> Vec<Child> {
    let mut found = list_since(since).map(|list| children_in(pid, &list)).unwrap_or_default();
    found.sort_by_key(|p| std::cmp::Reverse(p.start));
    let child = |p: &Listed| {
        // In units of 100 ns since the year 1601.
        let since = p.start.checked_sub(116_444_736_000_000_000)?;
        let since = std::time::Duration::from_nanos(since.checked_mul(100)?);
        Some(Child { started: std::time::UNIX_EPOCH + since, line: sys::command_line(p.pid)? })
    };
    found.iter().filter_map(child).collect()
}

/// What the program of process `pid` is called, its file's name without the ending: "node".
pub fn program(pid: u32) -> Option<String> {
    #[cfg(windows)]
    {
        let file = sys::image(pid)?;
        let name = std::path::Path::new(&file).file_stem()?.to_str()?;
        Some(name.to_owned()).filter(|name| !name.is_empty())
    }
    #[cfg(target_os = "linux")]
    {
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        Some(name.trim().to_owned()).filter(|name| !name.is_empty())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = pid;
        None
    }
}

/// A process as a list of all of them names it: its id, its parent's and its start.
#[cfg(any(windows, target_os = "linux", test))]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Listed {
    pub(crate) pid: u32,
    parent: u32,
    start: u64,
}

/// Which of the processes `among` started `pid`, or a program that did, or is it; by `list`. A
/// parent that started later is another process with the id of one that is gone.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn among(pid: u32, among: &[u32], list: &[Listed]) -> Option<u32> {
    let find = |pid: u32| list.iter().find(|p| p.pid == pid);
    let mut at = find(pid)?;
    // No chain is that long.
    for _ in 0..64 {
        if among.contains(&at.pid) {
            return Some(at.pid);
        }
        at = find(at.parent).filter(|parent| parent.pid != at.pid && parent.start <= at.start)?;
    }
    None
}

/// Whether `pid` has a child in `list`: a process that names it as parent and started no sooner
/// than it. Windows keeps a dead parent's id on its children, so one that started before `pid`
/// did names the process that had the id before (#1083). `pid` not in the list: yes.
#[cfg(any(windows, target_os = "linux", test))]
pub(crate) fn has_child(pid: u32, list: &[Listed]) -> bool {
    !list.iter().any(|p| p.pid == pid) || !children_in(pid, list).is_empty()
}

#[cfg(any(windows, target_os = "linux", test))]
fn children_in(pid: u32, list: &[Listed]) -> Vec<Listed> {
    let Some(born) = list.iter().find(|p| p.pid == pid).map(|p| p.start) else { return Vec::new() };
    let own = |p: &&Listed| p.parent == pid && p.pid != pid && p.start >= born;
    list.iter().filter(own).copied().collect()
}

#[cfg(windows)]
mod sys {
    use std::collections::HashMap;

    use trunkr_core::askpass::Proc;
    use windows_sys::Wdk::System::SystemInformation::{
        NtQuerySystemInformation, SystemProcessInformation,
    };
    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationProcess, ProcessCommandLineInformation,
    };
    use windows_sys::Win32::Foundation::{
        CloseHandle, FILETIME, INVALID_HANDLE_VALUE, STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;

    /// When process `pid` was created, in 100 ns units.
    pub fn start(pid: u32) -> Option<u64> {
        Some(times(pid)?.0)
    }

    /// Whether process `pid` that was created at `start` runs. One that ended is there as long as
    /// somebody holds it open.
    pub fn runs(pid: u32, start: u64) -> bool {
        times(pid) == Some((start, 0))
    }

    /// When process `pid` was created and when it ended (0: it runs), in 100 ns units.
    fn times(pid: u32) -> Option<(u64, u64)> {
        // SAFETY: plain call; a null handle is a failure.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return None;
        }
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: an open process handle and four valid out-pointers.
        let ok =
            unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) };
        // SAFETY: opened above, closed once.
        unsafe { CloseHandle(process) };
        let units = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        (ok != 0).then(|| (units(created), units(exited)))
    }

    /// The command line process `pid` was started with; `None` for one that is gone, or of another
    /// user.
    pub fn command_line(pid: u32) -> Option<String> {
        // SAFETY: plain call; a null handle is a failure.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return None;
        }
        // The text follows its `UNICODE_STRING`, and is 64 KiB at most; u64s, so that is aligned.
        let mut buffer = vec![0u64; (64 * 1024 + 64) / 8];
        let size = (buffer.len() * 8) as u32;
        let mut needed = 0u32;
        // SAFETY: an open process handle, `size` writable bytes and a valid out-pointer.
        let status = unsafe {
            NtQueryInformationProcess(
                process,
                ProcessCommandLineInformation,
                buffer.as_mut_ptr().cast(),
                size,
                &mut needed,
            )
        };
        // SAFETY: opened above, closed once.
        unsafe { CloseHandle(process) };
        if status < 0 {
            return None;
        }
        let base = buffer.as_ptr().cast::<u8>();
        // SAFETY: the buffer is larger than a `UNICODE_STRING`, aligned for one, and holds the one
        // the system wrote (or zeros).
        let text = unsafe { base.cast::<UNICODE_STRING>().read() };
        let at = (text.Buffer as usize).checked_sub(base as usize)?;
        let units = usize::from(text.Length) / 2;
        let all = buffer.len() * 4;
        if at % 2 != 0 || at / 2 + units > all {
            return None;
        }
        // SAFETY: checked above: the text lies within the buffer, at a place aligned for u16.
        let text = unsafe { std::slice::from_raw_parts(base.add(at).cast::<u16>(), units) };
        Some(String::from_utf16_lossy(text))
    }

    /// The file of the program that process `pid` runs. Its command line would not do: one without
    /// quotes says no word of where a path with spaces ends.
    pub fn image(pid: u32) -> Option<String> {
        // SAFETY: plain call; a null handle is a failure.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return None;
        }
        let mut path = [0u16; 1024];
        let mut length = path.len() as u32;
        // SAFETY: an open process handle and `length` writable units.
        let read = unsafe {
            QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut length)
        };
        // SAFETY: opened above, closed once.
        unsafe { CloseHandle(process) };
        let path = path.get(..length as usize).filter(|_| read != 0)?;
        Some(String::from_utf16_lossy(path))
    }

    /// Each running process's parent, from one snapshot taken now.
    fn parents() -> HashMap<u32, u32> {
        let mut parents = HashMap::new();
        // SAFETY: plain call; INVALID_HANDLE_VALUE is a failure.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return parents;
        }
        // SAFETY: an all-zero PROCESSENTRY32W is valid once its size is set.
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        // SAFETY: an open snapshot and a sized entry.
        let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while more {
            parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            // SAFETY: as above.
            more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        // SAFETY: opened above, closed once.
        unsafe { CloseHandle(snapshot) };
        parents
    }

    pub fn lookup() -> impl FnMut(u32) -> Option<Proc> {
        let parents = parents();
        move |pid| Some(Proc { parent: *parents.get(&pid)?, start: start(pid)? })
    }

    /// Every running process with its parent and start (in [`start`]'s units: the same creation
    /// time), from one list taken now: `NtQuerySystemInformation`'s, which a Toolhelp snapshot is
    /// made of. It names every child, also one this user may not open (another user's, the
    /// system's) and one that ended since: an open per child could not tell those from the shell's
    /// own and counted them (#1083). `None` when it cannot be read.
    pub fn processes() -> Option<Vec<super::Listed>> {
        // Room for a desktop's processes with their threads (it needs some 512 KiB), so one call
        // is enough; u64s, so each entry is aligned.
        let mut buffer = vec![0u64; 128 * 1024];
        // A few rounds: processes start while the list is asked for.
        for _ in 0..5 {
            let size = u32::try_from(buffer.len() * 8).ok()?;
            let mut needed = 0u32;
            // SAFETY: `buffer` holds `size` writable bytes and `needed` is a valid out-pointer.
            let status = unsafe {
                NtQuerySystemInformation(
                    SystemProcessInformation,
                    buffer.as_mut_ptr().cast(),
                    size,
                    &mut needed,
                )
            };
            if status == STATUS_INFO_LENGTH_MISMATCH {
                let wanted = (needed as usize).max(buffer.len() * 8) + 64 * 1024;
                if wanted > MOST {
                    return None;
                }
                buffer = vec![0u64; wanted.div_ceil(8)];
                continue;
            }
            // NT_SUCCESS: a status below zero is an error.
            if status < 0 {
                return None;
            }
            // What it wrote, or the whole buffer where it says nothing: the last entry ends it.
            let all = buffer.len() * 8;
            let filled = if needed == 0 { all } else { (needed as usize).min(all) };
            return Some(read_list(&buffer, filled));
        }
        None
    }

    /// The process list's size beyond which it is not read (a 64-bit Windows with thousands of
    /// processes needs a few megabytes).
    const MOST: usize = 64 * 1024 * 1024;

    /// The entries of `NtQuerySystemInformation`'s process list in the first `filled` bytes of
    /// `buffer`, each `NextEntryOffset` bytes after the one before, the last with 0.
    fn read_list(buffer: &[u64], filled: usize) -> Vec<super::Listed> {
        let base = buffer.as_ptr().cast::<u8>();
        let size = std::mem::size_of::<SYSTEM_PROCESS_INFORMATION>();
        let mut list = Vec::new();
        let mut at = 0usize;
        while at.checked_add(size).is_some_and(|end| end <= filled) {
            // SAFETY: the entry's bytes lie within the first `filled` bytes of `buffer`, which
            // hold the list as the kernel wrote it; read unaligned, so no alignment is assumed.
            let entry =
                unsafe { base.add(at).cast::<SYSTEM_PROCESS_INFORMATION>().read_unaligned() };
            // `Reserved1` is the documented struct's cover for, at bytes 24..32, the process's
            // `CreateTime` (a LARGE_INTEGER), and `Reserved2` for its parent's id
            // (`InheritedFromUniqueProcessId`), the one Toolhelp names `th32ParentProcessID`.
            let mut created = [0u8; 8];
            created.copy_from_slice(&entry.Reserved1[24..32]);
            list.push(super::Listed {
                pid: entry.UniqueProcessId as usize as u32,
                parent: entry.Reserved2 as usize as u32,
                start: u64::from_le_bytes(created),
            });
            if entry.NextEntryOffset == 0 {
                break;
            }
            at = at.saturating_add(entry.NextEntryOffset as usize);
        }
        list
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use trunkr_core::askpass::Proc;

    pub fn start(pid: u32) -> Option<u64> {
        Some(read(pid)?.start)
    }

    pub fn lookup() -> impl FnMut(u32) -> Option<Proc> {
        read
    }

    fn read(pid: u32) -> Option<Proc> {
        super::parse_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }

    pub fn runs(pid: u32, start: u64) -> bool {
        self::start(pid) == Some(start)
    }

    /// Every running process. An orphan goes to init (or a subreaper), so a child named here is the
    /// shell's own.
    pub fn processes() -> Option<Vec<super::Listed>> {
        let entries = std::fs::read_dir("/proc").ok()?;
        let listed = entries.flatten().filter_map(|e| {
            let pid = e.file_name().to_str()?.parse().ok()?;
            let Proc { parent, start } = read(pid)?;
            Some(super::Listed { pid, parent, start })
        });
        Some(listed.collect())
    }
}

/// `/proc/<pid>/stat`: the parent (field 4) and the start in clock ticks since boot (field 22).
/// The name (field 2) is in parentheses and may hold anything, `)` and spaces too.
#[cfg(any(target_os = "linux", test))]
fn parse_stat(stat: &str) -> Option<trunkr_core::askpass::Proc> {
    let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_whitespace();
    let parent = fields.nth(1)?.parse().ok()?;
    let start = fields.nth(17)?.parse().ok()?;
    Some(trunkr_core::askpass::Proc { parent, start })
}

#[cfg(target_os = "macos")]
mod sys {
    use trunkr_core::askpass::Proc;

    pub fn start(pid: u32) -> Option<u64> {
        Some(read(pid)?.start)
    }

    pub fn lookup() -> impl FnMut(u32) -> Option<Proc> {
        read
    }

    /// The parent and the start in microseconds.
    fn read(pid: u32) -> Option<Proc> {
        // SAFETY: an all-zero proc_bsdinfo is valid storage.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let pid = libc::c_int::try_from(pid).ok()?;
        // SAFETY: `info` holds `size` bytes.
        let n = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
        };
        let start =
            info.pbi_start_tvsec.checked_mul(1_000_000)?.checked_add(info.pbi_start_tvusec)?;
        (n == size).then_some(Proc { parent: info.pbi_ppid, start })
    }

    pub fn has_children(pid: u32) -> bool {
        let Ok(pid) = libc::pid_t::try_from(pid) else { return true };
        let mut pids: [libc::pid_t; 16] = [0; 16];
        let size = std::mem::size_of_val(&pids) as libc::c_int;
        // SAFETY: `pids` holds `size` bytes.
        let n = unsafe { libc::proc_listchildpids(pid, pids.as_mut_ptr().cast(), size) };
        n != 0
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod sys {
    use trunkr_core::askpass::Proc;

    pub fn start(_: u32) -> Option<u64> {
        None
    }

    pub fn lookup() -> impl FnMut(u32) -> Option<Proc> {
        |_| None
    }

    pub fn has_children(_: u32) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use trunkr_core::askpass::Proc;

    #[test]
    fn a_stat_line_is_read_past_a_name_with_parentheses_and_spaces() {
        let stat = "4242 (a) (b c) S 17 4242 4242 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 98765 \
                    1234 56 18446744073709551615";
        assert_eq!(parse_stat(stat), Some(Proc { parent: 17, start: 98765 }));
        assert_eq!(parse_stat("4242 (a) S 17"), None);
        assert_eq!(parse_stat("no name here"), None);
    }

    /// A child this test started (it ends by itself after 30 s at the latest).
    fn sleeper() -> std::process::Child {
        let mut cmd = Command::new(if cfg!(windows) { "ping" } else { "sleep" });
        cmd.args(if cfg!(windows) { &["-n", "30", "127.0.0.1"][..] } else { &["30"][..] });
        // DETACHED_PROCESS: no console host of its own, which would be its child.
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0000_0008);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
    }

    #[test]
    fn a_child_descends_from_this_process_and_not_the_other_way_round() {
        let me = std::process::id();
        let mut child = sleeper();
        let theirs = root(child.id());
        let other_start = theirs.map(|(pid, start)| (pid, start.wrapping_add(1)));
        let checks = [
            made_for(Some(me), root(me)),
            // The child descends from this process...
            made_for(Some(child.id()), root(me)),
            // ...this process not from its child.
            !made_for(Some(me), theirs),
            // A root whose id now names another process (another start) is no root.
            !made_for(Some(child.id()), other_start),
            !made_for(None, root(me)),
            !made_for(Some(me), None),
        ];
        let _ = child.kill();
        let _ = child.wait();
        assert!(theirs.is_some(), "the child's start is not readable");
        assert_eq!(checks, [true; 6]);
    }

    /// The one that asks goes by the process that started its helper, as long as that one runs.
    #[test]
    fn a_process_knows_who_started_it_and_whether_that_one_runs() {
        let mut child = sleeper();
        let mine = root(std::process::id()).unwrap();
        let theirs = root(child.id()).unwrap();
        let checks = [
            starter(Some(child.id())) == Some(mine),
            starter(None).is_none(),
            runs(mine) && runs(theirs),
            // Another process with that id.
            !runs((theirs.0, theirs.1.wrapping_add(1))),
        ];
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(checks, [true; 4]);
        assert!(!runs(theirs));
    }

    /// #759: a shell with a program running has a child; the program itself has none.
    #[test]
    fn a_process_running_a_child_has_one() {
        let mut child = sleeper();
        let now = Instant::now();
        let checks = [has_children(std::process::id(), now), !has_children(child.id(), now)];
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(checks, [true, true]);
    }

    /// Panes that ask at about the same time read the system's list once, and nobody gets one from
    /// before the time they name.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn askers_share_a_list_that_is_new_enough_for_them() {
        // The other tests here ask too, and may put a newer list there in between.
        let shared = (0..50).any(|_| {
            let since = Instant::now();
            let (first, second) = (list_since(since).unwrap(), list_since(since).unwrap());
            Arc::ptr_eq(&first, &second)
        });
        assert!(shared, "each asker read a list of its own");
        let before = Instant::now();
        let first = list_since(before).unwrap();
        let mut child = sleeper();
        // One that is not in the shared list yet is no reason to say yes.
        let runs = has_children(child.id(), before);
        let later = list_since(Instant::now()).unwrap();
        let named = |list: &[Listed]| list.iter().any(|p| p.pid == child.id());
        let seen = (named(&first), named(&later), runs);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(seen, (false, true, false));
    }

    /// A holder's watch goes on after the child it found ended, and says so once none is left.
    #[test]
    fn a_watched_child_that_ended_is_no_child() {
        let mut child = sleeper();
        let (mut mine, mut theirs) = (ChildWatch::default(), ChildWatch::default());
        let checks = [
            mine.has_children(std::process::id()),
            mine.has_children(std::process::id()),
            !theirs.has_children(child.id()),
        ];
        #[cfg(any(windows, target_os = "linux"))]
        let id = {
            let id = (child.id(), sys::start(child.id()).unwrap());
            assert!(sys::runs(id.0, id.1));
            id
        };
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(checks, [true; 3]);
        // `child` still holds the ended process open, as the shell that started it can.
        #[cfg(any(windows, target_os = "linux"))]
        assert!(!sys::runs(id.0, id.1));
        drop(child);
    }

    /// What a pane is named after: the program its shell runs, with its line and its start.
    #[cfg(windows)]
    #[test]
    fn a_child_tells_its_line_and_when_it_started() {
        let before = std::time::SystemTime::now();
        let mut child = sleeper();
        let found = children(std::process::id(), Instant::now());
        let _ = child.kill();
        let _ = child.wait();
        let own = found.iter().find(|c| c.line.ends_with("-n 30 127.0.0.1")).expect("the sleeper");
        assert!(own.line.contains("ping"), "{}", own.line);
        let near = |a: std::time::SystemTime| {
            let gap = a.duration_since(before).unwrap_or_else(|e| e.duration());
            gap < std::time::Duration::from_secs(20)
        };
        assert!(near(own.started), "{:?} is not now", own.started);
    }

    /// #1083: a process that names the shell's id as its parent but started before the shell did
    /// is another's (Windows keeps a dead parent's id on its children); one started after it is
    /// the shell's.
    #[test]
    fn a_process_that_started_before_the_shell_is_not_its_child() {
        let shell = Listed { pid: 40, parent: 8, start: 1_000 };
        let older = Listed { pid: 77, parent: 40, start: 500 };
        let program = Listed { pid: 78, parent: 40, start: 1_200 };
        assert!(!has_child(40, &[shell, older]));
        assert!(has_child(40, &[shell, older, program]));
        // A shell the list does not name (gone, or never read): yes, so its status stays.
        assert!(has_child(41, &[shell, older]));
    }

    #[test]
    fn a_tree_is_the_process_and_all_that_come_from_it() {
        let p = |pid, parent, start| Listed { pid, parent, start };
        let list = [p(40, 8, 100), p(50, 40, 200), p(60, 50, 300), p(61, 50, 90), p(70, 8, 300)];
        assert_eq!(trees_in(&[(40, 100)], &list), [(40, 100), (50, 200), (60, 300)]);
        // Its id is another's by now.
        assert_eq!(trees_in(&[(40, 99)], &list), [(40, 99)]);
        assert_eq!(trees_in(&[(40, 100), (50, 200)], &list).len(), 3);
    }

    /// #1083: the list, read without opening a process (so also one this user may not open),
    /// names this process and its child with the parents and starts that Toolhelp and
    /// `GetProcessTimes` read, and the system's process.
    #[cfg(windows)]
    #[test]
    fn the_list_names_each_process_with_its_parent_and_start() {
        let mut child = sleeper();
        let list = sys::processes();
        let mut lookup = sys::lookup();
        let (me, mine) = (std::process::id(), child.id());
        let (me_read, mine_read) = (lookup(me), lookup(mine));
        let _ = child.kill();
        let _ = child.wait();
        let list = list.expect("the process list");
        let listed = |pid| list.iter().find(|p| p.pid == pid).copied();
        let me_listed = listed(me).expect("this process is listed");
        let mine_listed = listed(mine).expect("its child is listed");
        assert_eq!(Some((me_listed.parent, me_listed.start)), me_read.map(|p| (p.parent, p.start)));
        assert_eq!(mine_listed.parent, me);
        assert_eq!(
            Some((mine_listed.parent, mine_listed.start)),
            mine_read.map(|p| (p.parent, p.start))
        );
        assert!(mine_listed.start >= me_listed.start);
        assert!(listed(4).is_some_and(|p| p.parent == 0), "the system's process (id 4)");
    }
}
