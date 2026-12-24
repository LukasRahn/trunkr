//! An ssh the app starts without a terminal that must not outlive the app, a crash included: a
//! port forward's `ssh -N` (#387) would otherwise go on holding its port, or keep a way into this
//! device open, and an agent's `ssh_run` (#866) run on, logged in, with nothing left to show it.
//! A pane's ssh needs none of this: it ends with its pseudoconsole.
//!
//! - Windows: the process joins a job that kills everything in it once its last handle closes,
//!   which is the app's own, on any end of the app. What ssh starts after (a jump host's ssh) is
//!   in the job too.
//! - Linux: the process is told to die with the thread that started it (`PR_SET_PDEATHSIG`).
//! - Elsewhere (macOS): nothing; a forward ends with the app's normal quit only, and an
//!   `ssh_run` outlives the app (its time limit is the app's).

use std::process::{Child, Command};

/// Spawns `cmd` tied to the app. On Linux the child dies with the thread that spawns it: spawn
/// from a thread that lives as long as the app (gpui's background threads do) or as long as the
/// child (one that waits for it).
pub fn spawn(cmd: &mut Command) -> std::io::Result<Child> {
    before_spawn(cmd);
    let child = cmd.spawn()?;
    after_spawn(&child);
    Ok(child)
}

/// Before the spawn: on Linux, the child dies with the thread that spawns it.
fn before_spawn(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        let parent = std::process::id() as libc::pid_t;
        // SAFETY: between fork and exec only async-signal-safe calls (prctl, getppid, _exit).
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // The app ended before the line above took effect: end now.
                if libc::getppid() != parent {
                    libc::_exit(1);
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cmd;
}

/// After the spawn: on Windows, the child joins the app's kill-on-close job. Best effort: a child
/// that could not join still ends with the app's normal quit.
fn after_spawn(child: &Child) {
    #[cfg(windows)]
    windows::join(child);
    #[cfg(not(windows))]
    let _ = child;
}

#[cfg(windows)]
pub(crate) mod windows {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    /// The process's job, made once; its handle stays open for the life of the process on
    /// purpose. Kept as an address: a raw handle is not `Sync`. 0: no job could be made.
    static JOB: OnceLock<usize> = OnceLock::new();

    /// The kill-on-close job (null when none could be made): the app's forwards and `ssh_run`s
    /// join it, and the SSH exit relay joins it itself (`relay::signals::die_together`).
    pub(crate) fn job() -> HANDLE {
        let job = *JOB.get_or_init(|| {
            // SAFETY: a fresh job, not inheritable (no attributes), so no child holds it open.
            // `limit` is valid for its size.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return 0;
                }
                let mut limit: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
                let info = (&raw const limit).cast();
                let set =
                    SetInformationJobObject(job, JobObjectExtendedLimitInformation, info, size);
                if set == 0 {
                    return 0;
                }
                job as usize
            }
        });
        job as HANDLE
    }

    pub fn join(child: &Child) {
        let job = job();
        if job.is_null() {
            return;
        }
        // SAFETY: both handles are open: the job's for the life of the process, the child's as
        // long as `child` is.
        unsafe { AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) };
    }
}
