//! The folder a pane's program works in now, as the OS has it (#1036): most shells send no OSC 7,
//! so a `cd` would go unseen. Asked of the terminal's foreground process group's leader (what the
//! user runs now, or the shell at its prompt), found from the shell's own process: the shell's
//! folder when that leader cannot be read (ended, another user's after `sudo`). Unix only:
//! PowerShell's location is no process folder at all, so Windows' shells report through their
//! prompt (`manifold_core::shell`).

use std::path::PathBuf;

/// The working folder of the foreground process of the terminal shell `pid` runs on, else of
/// the shell itself; `None` on Windows or when neither can be read. Never waits for a disk: the
/// OS gives the path it holds.
pub fn foreground_cwd(pid: u32) -> Option<PathBuf> {
    let leader = sys::foreground_leader(pid).filter(|&p| p != pid);
    leader.and_then(sys::cwd).or_else(|| sys::cwd(pid))
}

#[cfg(target_os = "macos")]
mod sys {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;

    /// The terminal's foreground process group, whose leader's id it is.
    pub fn foreground_leader(pid: u32) -> Option<u32> {
        // SAFETY: an all-zero proc_bsdinfo is valid storage.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let pid = libc::c_int::try_from(pid).ok()?;
        // SAFETY: `info` holds `size` bytes.
        let n = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
        };
        (n == size && info.e_tpgid != 0 && info.e_tpgid != u32::MAX).then_some(info.e_tpgid)
    }

    pub fn cwd(pid: u32) -> Option<PathBuf> {
        // SAFETY: an all-zero proc_vnodepathinfo is valid storage.
        let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
        let pid = libc::c_int::try_from(pid).ok()?;
        // SAFETY: `info` holds `size` bytes.
        let n = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, (&raw mut info).cast(), size)
        };
        if n != size {
            return None;
        }
        // SAFETY: `vip_path` is MAXPATHLEN `c_char`s in a row, read as bytes.
        let bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(
                info.pvi_cdir.vip_path.as_ptr().cast(),
                std::mem::size_of_val(&info.pvi_cdir.vip_path),
            )
        };
        let path = CStr::from_bytes_until_nul(bytes).ok()?.to_bytes();
        (!path.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(path)))
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use std::path::PathBuf;

    pub fn foreground_leader(pid: u32) -> Option<u32> {
        super::tpgid(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }

    pub fn cwd(pid: u32) -> Option<PathBuf> {
        // A folder deleted under the process reads as "<path> (deleted)": the caller's look
        // whether it is a folder drops it.
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok().filter(|p| p.is_absolute())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod sys {
    use std::path::PathBuf;

    pub fn foreground_leader(_: u32) -> Option<u32> {
        None
    }

    pub fn cwd(_: u32) -> Option<PathBuf> {
        None
    }
}

/// `/proc/<pid>/stat`'s field 8, the terminal's foreground process group (`-1`: none). The name
/// (field 2) is in parentheses and may hold anything, `)` and spaces too.
#[cfg(any(target_os = "linux", test))]
fn tpgid(stat: &str) -> Option<u32> {
    let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_whitespace();
    fields.nth(5)?.parse::<i64>().ok().and_then(|g| u32::try_from(g).ok()).filter(|&g| g > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_foreground_group_comes_from_field_eight() {
        let stat = "4242 (my (odd) name) S 1 4242 4242 34817 5151 4194304 0";
        assert_eq!(tpgid(stat), Some(5151));
        assert_eq!(tpgid("7 (sh) S 1 7 7 0 -1 4194560 0"), None);
        assert_eq!(tpgid("7 (sh) S 1"), None);
    }

    /// This test's own process: no terminal to follow (or the runner's), but its folder.
    #[cfg(unix)]
    #[test]
    fn a_process_folder_is_read_from_the_os() {
        let here = std::env::current_dir().unwrap();
        let got = sys::cwd(std::process::id()).expect("own folder");
        assert_eq!(got.canonicalize().unwrap(), here.canonicalize().unwrap());
    }
}
