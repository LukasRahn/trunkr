//! Atomic writes: write a tmp sibling `<file>.<pid>.<random>.tmp`, flush it to disk, rename it over
//! the target. A crash leaves the old file or the new one, never half of one.
//!
//! The tmp name carries the writer's pid so the sweep at startup can tell a crashed writer's
//! leftover from the in-flight tmp of another instance that is saving right now.
//!
//! Here rather than in `trunkr_config` (which re-exports it as `trunkr_config::atomic`) so that
//! `Local State` is written the same way.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use aes_gcm::aead::OsRng;
use aes_gcm::aead::rand_core::RngCore;

/// The tmp sibling to write before renaming onto `target`. Its random part (digits) keeps it apart
/// from every other call's, and nobody can guess it to put a file or a link there first (#510).
pub(crate) fn tmp_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.{}.tmp", std::process::id(), OsRng.next_u64()));
    target.with_file_name(name)
}

/// The writer's pid if `name` is a tmp sibling of the file called `prefix`, else `None` (not one
/// of ours, leave it alone). The other half of [`tmp_path`]'s format.
pub fn tmp_writer_pid(name: &str, prefix: &str) -> Option<u32> {
    name.strip_prefix(prefix)?.strip_prefix('.')?;
    let (head, seq) = name.strip_suffix(".tmp")?.rsplit_once('.')?;
    let (_, pid) = head.rsplit_once('.')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if digits(seq) && digits(pid) { pid.parse().ok() } else { None }
}

/// Writes `data` to `target` atomically. On any failure the tmp is removed again. On Unix the new
/// file keeps the old one's permissions: a file the user keeps at 0600 (Claude Code's
/// `settings.json` with tokens in it) must not come back at the umask's 0644. A file that was not
/// there is the user's alone (0600).
pub fn write_atomic(target: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = tmp_path(target);
    let old = fs::metadata(target).ok().filter(fs::Metadata::is_file);
    let result = write_synced(&tmp, data, old.map(|m| m.permissions()))
        .and_then(|()| rename_with_retry(&tmp, target));
    match result {
        Ok(()) => {
            if let Some(dir) = target.parent() {
                sync_dir(dir);
            }
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// [`write_atomic`] for a program, which may run at that moment. Windows lets nobody write over one
/// that does, but its file may be renamed: it is moved out of the way under a tmp's name, for
/// [`sweep_orphan_tmps`] to delete once it has ended, and there again if the new one cannot take its
/// place. On Unix the user alone may run it.
pub fn write_program(target: &Path, data: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    let perms = Some(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    #[cfg(not(unix))]
    let perms = None;
    let tmp = tmp_path(target);
    let put = || match rename_with_retry(&tmp, target) {
        Err(_) if cfg!(windows) && target.is_file() => {
            let old = tmp_path(target);
            fs::rename(target, &old)?;
            fs::rename(&tmp, target).inspect_err(|_| {
                let _ = fs::rename(&old, target);
            })
        }
        done => done,
    };
    write_synced(&tmp, data, perms).and_then(|()| put()).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Copies the file `from` to `target` as [`write_atomic`] writes one, piece by piece: it can be
/// far larger than what is saved here. The copy is the user's alone and as old as `from`. `synced`
/// waits for the disk, as a file that is needed after a power loss has to.
pub fn copy_atomic(from: &Path, target: &Path, synced: bool) -> io::Result<()> {
    let tmp = tmp_path(target);
    let copy = || {
        let mut source = File::open(from)?;
        let mut file = create_tmp(&tmp, None)?;
        io::copy(&mut source, &mut file)?;
        file.set_modified(source.metadata()?.modified()?)?;
        if synced { file.sync_all() } else { Ok(()) }
    };
    copy().and_then(|()| rename_with_retry(&tmp, target)).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// The data reaches the disk before the rename can: otherwise a power loss may keep the rename
/// and lose the bytes, leaving an empty file under the real name.
fn write_synced(path: &Path, data: &[u8], perms: Option<fs::Permissions>) -> io::Result<()> {
    let mut file = create_tmp(path, perms)?;
    file.write_all(data)?;
    file.sync_all()
}

/// The tmp with the target's `perms` (none: 0600) from its first moment on: whoever opens a file
/// while it is readable keeps that handle, also for the bytes written later. A new file only: a
/// file or link already at that name is never written through.
#[cfg(unix)]
fn create_tmp(path: &Path, perms: Option<fs::Permissions>) -> io::Result<File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mode = perms.as_ref().map_or(0o600, PermissionsExt::mode);
    let file = fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(path)?;
    // The umask may have taken bits off that mode (it never adds any): the target's mode exactly.
    if let Some(perms) = perms {
        file.set_permissions(perms)?;
    }
    Ok(file)
}

/// Windows keeps no mode bits: the folder's ACLs apply.
#[cfg(not(unix))]
fn create_tmp(path: &Path, _: Option<fs::Permissions>) -> io::Result<File> {
    fs::OpenOptions::new().write(true).create_new(true).open(path)
}

/// Best effort: makes the rename itself durable where the OS allows syncing a folder (not on
/// Windows, where opening a folder as a file fails and this does nothing).
fn sync_dir(dir: &Path) {
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
}

/// On Windows a rename over the target fails for a moment while another handle holds it (a virus
/// scanner, the search indexer). Retried briefly; a lasting failure is returned.
fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 4 && is_transient(&e) => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(10 * attempt));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Whether another program that holds the file may be why it failed: again in a moment, it can work.
pub fn is_transient(e: &io::Error) -> bool {
    // 32 = ERROR_SHARING_VIOLATION, 33 = ERROR_LOCK_VIOLATION; access denied is PermissionDenied.
    e.kind() == io::ErrorKind::PermissionDenied
        || (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
}

/// Deletes leftover tmp siblings of `target` whose writer is gone, or is this process (which has
/// no save in flight while it starts). Best effort: a locked or raced file is simply left.
pub fn sweep_orphan_tmps(target: &Path) {
    let (Some(dir), Some(prefix)) = (target.parent(), target.file_name().and_then(|n| n.to_str()))
    else {
        return;
    };
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|n| tmp_writer_pid(n, prefix)) else { continue };
        if is_live_foreign_pid(pid) {
            continue;
        }
        let _ = fs::remove_file(entry.path());
    }
}

/// Is `pid` another process that still runs? A recycled pid keeps one stale tmp until a later
/// start — the cheap direction: a leftover file costs nothing, a lost save does.
fn is_live_foreign_pid(pid: u32) -> bool {
    pid != 0 && pid != std::process::id() && pid_alive(pid)
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: plain Win32 calls on a handle this function opens and closes itself.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // Access denied = it exists but belongs to someone else: alive.
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        // A failed query counts as alive, the conservative side.
        !ok || code == STILL_ACTIVE as u32
    }
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    // SAFETY: signal 0 sends nothing, it only asks whether the process exists.
    let exists = unsafe { libc::kill(pid, 0) } == 0;
    // EPERM = it exists but belongs to someone else: alive.
    exists || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(test)]
mod tests {
    use super::{create_tmp, sweep_orphan_tmps, tmp_path, tmp_writer_pid, write_atomic};
    use std::fs;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};

    const FILE: &str = "app.config.json";

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    /// A child that is still running: its pid stands for another app instance mid-save.
    fn long_running() -> Child {
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("30");
            c
        };
        cmd.stdout(Stdio::null()).spawn().unwrap()
    }

    /// A child that has already exited: a writer that crashed before its rename. The returned
    /// handle is still open, so on Windows the process object (and its exit code) still exists.
    fn exited() -> Child {
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", "exit 0"]);
            c
        } else {
            Command::new("true")
        };
        let mut child = cmd.spawn().unwrap();
        child.wait().unwrap();
        child
    }

    /// Kills the child when the test ends, also when an assertion failed first.
    struct KillOnDrop(Child);

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn write_atomic_replaces_and_leaves_no_tmp() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join(FILE);
        write_atomic(&target, b"a").unwrap();
        write_atomic(&target, b"b").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"b");
        assert_eq!(names(dir.path()), vec![FILE.to_string()]);
    }

    /// #169: Pulse rewrites Claude Code's `settings.json`, which often holds tokens.
    #[cfg(unix)]
    #[test]
    fn a_rewrite_keeps_a_private_files_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join(FILE);
        fs::write(&target, b"a").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        write_atomic(&target, b"b").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"b");
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the file is now {mode:o}");
    }

    /// #510: a file new to the folder is the user's alone, not the umask's 0644.
    #[cfg(unix)]
    #[test]
    fn a_new_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join(FILE);
        write_atomic(&target, b"a").unwrap();
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the file is {mode:o}");
    }

    /// #510: the tmp is made new, so a file or a link planted under its name is never written.
    #[test]
    fn the_tmp_never_writes_into_what_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let planted = dir.path().join("planted");
        fs::write(&planted, b"theirs").unwrap();
        let err = create_tmp(&planted, None).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&planted).unwrap(), b"theirs");
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&planted, &link).unwrap();
            assert!(create_tmp(&link, None).is_err());
            assert_eq!(fs::read(&planted).unwrap(), b"theirs");
        }
    }

    #[test]
    fn a_failed_write_removes_its_tmp() {
        let dir = tempfile::tempdir().unwrap();
        // A directory where the file should be: the rename over it fails.
        let target = dir.path().join(FILE);
        fs::create_dir(&target).unwrap();
        fs::write(target.join("inside"), b"x").unwrap();
        assert!(write_atomic(&target, b"new").is_err());
        assert_eq!(names(dir.path()), vec![FILE.to_string()]);
    }

    #[test]
    fn tmp_names_are_unique_per_call() {
        let target = Path::new("x").join(FILE);
        assert_ne!(tmp_path(&target), tmp_path(&target));
    }

    #[test]
    fn tmp_writer_pid_parses_only_our_pattern() {
        assert_eq!(tmp_writer_pid("app.config.json.123.4.tmp", FILE), Some(123));
        assert_eq!(tmp_writer_pid("app.config.json.bak", FILE), None);
        assert_eq!(tmp_writer_pid("other.json.1.2.tmp", FILE), None);
        assert_eq!(tmp_writer_pid("app.config.json.x.2.tmp", FILE), None);
        assert_eq!(tmp_writer_pid("app.config.json.12.x.tmp", FILE), None);
        assert_eq!(tmp_writer_pid("app.config.json.1.tmp", FILE), None);
        assert_eq!(tmp_writer_pid("app.config.json.1.2.tmp.bak", FILE), None);
        // A sibling written through this too (a backup beside the file) is the same file's tmp.
        let backup = "app.config.json.old.bak.4242.3.tmp";
        assert_eq!(tmp_writer_pid(backup, FILE), Some(4242));
    }

    #[test]
    fn the_tmp_name_is_one_the_sweep_recognises() {
        let target = Path::new("x").join(FILE);
        let tmp = tmp_path(&target);
        let name = tmp.file_name().unwrap().to_str().unwrap();
        assert_eq!(tmp_writer_pid(name, FILE), Some(std::process::id()));
    }

    #[test]
    fn sweep_removes_our_own_and_dead_writers_tmps() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join(FILE);
        fs::write(&target, b"{}").unwrap();
        // One writer is gone entirely, one has exited but its parent still holds its handle.
        let gone = exited().id();
        let held = exited();
        for name in [
            format!("{FILE}.{}.1.tmp", std::process::id()),
            format!("{FILE}.{gone}.7.tmp"),
            format!("{FILE}.{}.8.tmp", held.id()),
        ] {
            fs::write(dir.path().join(name), b"x").unwrap();
        }
        sweep_orphan_tmps(&target);
        drop(held);
        assert_eq!(names(dir.path()), vec![FILE.to_string()]);
    }

    #[test]
    fn sweep_spares_a_live_foreign_writer() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join(FILE);
        let writer = KillOnDrop(long_running());
        let live = format!("{FILE}.{}.3.tmp", writer.0.id());
        fs::write(dir.path().join(&live), b"x").unwrap();
        sweep_orphan_tmps(&target);
        assert_eq!(names(dir.path()), vec![live]);
    }

    #[test]
    fn sweep_leaves_unrelated_files() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join(FILE);
        let keep = ["app.config.json.bak", "notes.txt", "other.1.2.tmp"];
        for name in keep {
            fs::write(dir.path().join(name), b"x").unwrap();
        }
        sweep_orphan_tmps(&target);
        assert_eq!(names(dir.path()), keep.map(String::from).to_vec());
    }

    #[test]
    fn sweep_of_a_missing_folder_does_nothing() {
        let dir = tempfile::tempdir().unwrap();
        sweep_orphan_tmps(&dir.path().join("gone").join(FILE));
    }

    /// Windows refuses a rename over a file another handle holds without share-delete (a virus
    /// scanner, the search indexer). That is retried briefly.
    #[cfg(windows)]
    #[test]
    fn a_briefly_locked_target_is_retried() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join(FILE);
        fs::write(&target, b"old").unwrap();
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&target).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            drop(lock);
        });
        write_atomic(&target, b"new").unwrap();
        release.join().unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
    }
}
