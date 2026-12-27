//! What runs in a pane's terminal ([`foreground_args`]), and the folder it works in now, as the OS
//! has it (#1036): most shells send no OSC 7,
//! so a `cd` would go unseen. Asked of the terminal's foreground process group's leader (what the
//! user runs now, or the shell at its prompt), found from the shell's own process: the shell's
//! folder when that leader cannot be read (ended, another user's after `sudo`). Unix only:
//! PowerShell's location is no process folder at all, so Windows' shells report through their
//! prompt (`trunkr_core::shell`).

use std::path::PathBuf;

use trunkr_core::{agents, command_name};

/// The working folder of the foreground process of the terminal shell `pid` runs on, else of
/// the shell itself; `None` on Windows or when neither can be read. Never waits for a disk: the
/// OS gives the path it holds.
pub fn foreground_cwd(pid: u32) -> Option<PathBuf> {
    let leader = sys::foreground_leader(pid).filter(|&p| p != pid);
    leader.and_then(sys::cwd).or_else(|| sys::cwd(pid))
}

/// The arguments of the program the shell `pid` runs in the terminal's foreground, its name first;
/// `None` while that is the shell itself, or on Windows.
pub fn foreground_args(pid: u32) -> Option<Vec<String>> {
    let leader = sys::foreground_leader(pid).filter(|&p| p != pid)?;
    sys::args(leader).filter(|args| !args.is_empty())
}

/// Whether process `pid`, a pane's shell, became an agent itself (`exec claude`): nothing runs in it
/// then, and the agent is there. Never on Windows, which has no `exec`.
pub fn became_agent(pid: u32) -> bool {
    sys::args(pid).is_some_and(|args| is_agent(&args))
}

/// Whether the program with these arguments is an agent.
fn is_agent(args: &[String]) -> bool {
    let name = command_name::command_name(args);
    name.is_some_and(|name| agents::of_line(&name).is_some())
}

/// The arguments in `text`, a NUL behind each, at most `most` of them.
#[cfg(any(unix, test))]
fn split_args(text: &[u8], most: usize) -> Vec<String> {
    let text = text.strip_suffix(b"\0").unwrap_or(text);
    let args = text.split(|&b| b == 0).take(most);
    args.map(|arg| String::from_utf8_lossy(arg).into_owned()).collect()
}

/// The arguments in what macOS tells of a process (`KERN_PROCARGS2`): how many there are, the
/// program's path, NULs up to the next word, the arguments, then the environment.
#[cfg(any(target_os = "macos", test))]
fn told_args(told: &[u8]) -> Option<Vec<String>> {
    let (count, rest) = told.split_first_chunk::<4>()?;
    let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
    let rest = &rest[rest.iter().position(|&b| b == 0)?..];
    let rest = &rest[rest.iter().position(|&b| b != 0)?..];
    Some(split_args(rest, count))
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

    pub fn args(pid: u32) -> Option<Vec<String>> {
        let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, libc::c_int::try_from(pid).ok()?];
        // As much as a process may be started with, its environment too.
        let mut told = vec![0u8; 1024 * 1024];
        let mut size = told.len();
        // SAFETY: `name` holds three numbers, `told` `size` writable bytes; nothing is written.
        let failed = unsafe {
            libc::sysctl(
                name.as_mut_ptr(),
                name.len() as libc::c_uint,
                told.as_mut_ptr().cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if failed != 0 { None } else { super::told_args(told.get(..size)?) }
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

    pub fn args(pid: u32) -> Option<Vec<String>> {
        let told = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        // Empty: a thread of the kernel, or one that ended.
        (!told.is_empty()).then(|| super::split_args(&told, usize::MAX))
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

    pub fn args(_: u32) -> Option<Vec<String>> {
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

    #[test]
    fn a_programs_arguments_end_at_their_nuls() {
        let told = b"npm\0run\0\0dev\0";
        assert_eq!(split_args(told, usize::MAX), ["npm", "run", "", "dev"]);
        let mac = [&3i32.to_ne_bytes()[..], b"/usr/bin/npm\0\0\0\0npm\0run\0dev\0KEY=x\0"].concat();
        assert_eq!(told_args(&mac), Some(vec!["npm".into(), "run".into(), "dev".into()]));
        assert_eq!((told_args(b"\x01"), told_args(b"\x01\0\0\0/bin")), (None, None));
    }

    /// This test's own process: no terminal to follow (or the runner's), but its folder.
    #[cfg(unix)]
    #[test]
    fn a_process_folder_is_read_from_the_os() {
        let here = std::env::current_dir().unwrap();
        let got = sys::cwd(std::process::id()).expect("own folder");
        assert_eq!(got.canonicalize().unwrap(), here.canonicalize().unwrap());
    }

    /// WHEN the shell itself became the agent (`exec claude`) THEN it is that agent, not a shell
    /// that runs nothing.
    #[test]
    fn a_shell_that_became_an_agent_is_one() {
        let is = |args: &[&str]| is_agent(&args.iter().map(|&a| a.into()).collect::<Vec<_>>());
        let codex = "/usr/lib/node_modules/@openai/codex/bin/codex.js";
        let agents: [&[&str]; 3] = [&["claude", "--resume", "x"], &["node", codex], &["opencode"]];
        assert!(agents.into_iter().all(is));
        let shells: [&[&str]; 4] = [&[], &["-zsh"], &["/bin/bash", "-i"], &["vim", "claude"]];
        assert!(!shells.into_iter().any(is));
    }

    /// A shell that became another program goes by that one.
    #[cfg(unix)]
    #[test]
    fn a_shell_that_became_a_program_has_its_arguments() {
        let mut shell = std::process::Command::new("sh").args(["-c", "exec sleep 30"]).spawn();
        let shell = shell.as_mut().unwrap();
        let became = (0..500).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            sys::args(shell.id()).is_some_and(|args| args == ["sleep", "30"])
        });
        let _ = shell.kill();
        let _ = shell.wait();
        assert!(became);
    }
}
