//! The downloaded artifact against the signed manifest (Electron's `verifyStagedInstaller`): right
//! before it runs, the file on disk must have the SIGNED size and SHA-512. Checked again then, not
//! at the download: the file sits in a folder other programs can write to in between.
//!
//! The check hands back the file still OPEN ([`Verified`]), and the caller hands it on to the
//! installer it starts ([`Verified::hand_to`]): on Windows it is opened sharing read only, so while
//! it is held nobody can write, replace, rename or delete it, and the bytes that run are the bytes
//! that were checked, up to the installer's end. Starting the file is still allowed (a process
//! start opens it for reading and executing). Other systems have no such lock: there the caller
//! stages into a folder only it can write.

use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;
use std::process::Child;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::digest::{Context, SHA512};

/// A file that matched the signed bytes, kept open. Drop it only once the installer runs.
#[derive(Debug)]
pub struct Verified {
    _file: File,
}

impl Verified {
    /// Gives `child` (the installer started from this file) a handle of its own on the lock, closed
    /// when it exits. A per-machine update re-launches the installer elevated from its own path, and
    /// the outer one waits for that (the UAC plugin's `UAC_RunElevated`): the path must stay the
    /// checked file for that whole time, not only until this process quits (#504). A copy made
    /// into the child, not an inheritable handle: a spawn on another thread could inherit that too.
    #[cfg(windows)]
    pub fn hand_to(self, child: &Child) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        let mut copy: HANDLE = std::ptr::null_mut();
        // SAFETY: the file and the child's process handle are open for the whole call.
        let ok = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                self._file.as_raw_handle(),
                child.as_raw_handle(),
                &mut copy,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    /// No lock to hand on here.
    #[cfg(not(windows))]
    pub fn hand_to(self, _: &Child) -> io::Result<()> {
        Ok(())
    }
}

/// The file at `path` if it is exactly `size` bytes with the base64 SHA-512 `sha512`, held open
/// ([`Verified`]); `None` if not. A file that cannot be read (or that another program holds open
/// for writing, on Windows) is an error, which the caller treats as a refusal like `None`.
pub fn verify(path: &Path, sha512: &str, size: u64) -> io::Result<Option<Verified>> {
    let mut file = open_locked(path)?;
    // The size first: a wrong one needs no hashing.
    if file.metadata()?.len() != size {
        return Ok(None);
    }
    let mut hash = Context::new(&SHA512);
    let mut buf = vec![0; 1 << 16];
    let mut read = 0u64;
    loop {
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            // A signal is no reason to refuse: read on.
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hash.update(&buf[..n]);
        read += n as u64;
    }
    // The bytes hashed, not the size the file system reported: it may have grown meanwhile.
    let ok = read == size && STANDARD.encode(hash.finish()) == sha512;
    Ok(ok.then_some(Verified { _file: file }))
}

#[cfg(windows)]
fn open_locked(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_SHARE_READ only: no FILE_SHARE_WRITE, no FILE_SHARE_DELETE (which a rename needs too).
    const FILE_SHARE_READ: u32 = 0x1;
    OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path)
}

#[cfg(not(windows))]
fn open_locked(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).open(path)
}

#[cfg(test)]
mod tests {
    use super::verify;
    use std::io::Write;

    /// `printf 'fake installer bytes' | sha512sum`, its digest in base64.
    const SHA512: &str =
        "IpL5U+GiQLzTp4fHxbUNz4yBN0kkDSTRDxemFdbLP5CHkML2MM8M+pPebr8CM/jL2pFtq1JvDhqPnSo9l4bF2A==";

    /// A downloaded file, its write handle closed: one still open for writing is refused.
    fn file(bytes: &[u8]) -> tempfile::TempPath {
        let mut f = tempfile::NamedTempFile::new().expect("temp file");
        f.write_all(bytes).expect("write");
        f.into_temp_path()
    }

    #[test]
    fn the_signed_bytes_match() {
        let f = file(b"fake installer bytes");
        assert!(verify(&f, SHA512, 20).unwrap().is_some());
    }

    #[test]
    fn other_bytes_another_size_or_another_hash_do_not() {
        let tampered = file(b"fake installer bytez");
        assert!(verify(&tampered, SHA512, 20).unwrap().is_none());
        let f = file(b"fake installer bytes");
        assert!(verify(&f, SHA512, 21).unwrap().is_none());
        assert!(verify(&f, "aGFzaA==", 20).unwrap().is_none());
        assert!(verify(&f, "", 20).unwrap().is_none());
    }

    #[cfg(windows)]
    #[test]
    fn a_file_still_open_for_writing_is_refused() {
        let mut f = tempfile::NamedTempFile::new().expect("temp file");
        f.write_all(b"fake installer bytes").expect("write");
        assert!(verify(f.path(), SHA512, 20).is_err());
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(verify(&dir.path().join("gone.exe"), SHA512, 20).is_err());
    }

    /// While the check's handle is held, the file cannot be changed, replaced or removed, and it
    /// still starts; once it is dropped, all of that works again.
    #[cfg(windows)]
    #[test]
    fn a_held_file_is_locked_against_change_but_still_starts() {
        use ring::digest::{SHA512 as ALG, digest};
        use std::fs::{self, OpenOptions};
        use std::process::Command;

        let dir = tempfile::tempdir().expect("temp dir");
        let exe = dir.path().join("whoami.exe");
        let system = std::env::var_os("SystemRoot").expect("SystemRoot");
        fs::copy(std::path::Path::new(&system).join(r"System32\whoami.exe"), &exe).expect("copy");
        let bytes = fs::read(&exe).expect("read");
        let sha512 = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            digest(&ALG, &bytes),
        );

        let held = verify(&exe, &sha512, bytes.len() as u64).unwrap().expect("matches");
        assert!(OpenOptions::new().write(true).open(&exe).is_err(), "write while held");
        assert!(fs::rename(&exe, dir.path().join("moved.exe")).is_err(), "rename while held");
        assert!(fs::remove_file(&exe).is_err(), "delete while held");
        let fake = dir.path().join("fake.exe");
        fs::write(&fake, b"other").expect("write fake");
        assert!(fs::rename(&fake, &exe).is_err(), "replace while held");
        let status = Command::new(&exe).output().expect("starts while held").status;
        assert!(status.success());

        drop(held);
        assert!(OpenOptions::new().write(true).open(&exe).is_ok(), "write after drop");
        fs::remove_file(&exe).expect("delete after drop");
    }

    /// Handed to a child process (the installer, in the app), the lock outlives this process's own
    /// handle: while the child runs, the file cannot be renamed or replaced, and once it has ended
    /// it can (#504).
    #[cfg(windows)]
    #[test]
    fn a_handed_lock_holds_until_the_child_ends() {
        use std::fs;
        use std::process::{Command, Stdio};

        let dir = tempfile::tempdir().expect("temp dir");
        let installer = dir.path().join("setup.bin");
        fs::write(&installer, b"fake installer bytes").expect("write installer");
        let fake = dir.path().join("fake.bin");
        fs::write(&fake, b"other").expect("write fake");
        let moved = dir.path().join("moved.bin");
        let system = std::env::var_os("SystemRoot").expect("SystemRoot");
        let ping = std::path::Path::new(&system).join(r"System32\PING.EXE");

        let held = verify(&installer, SHA512, 20).unwrap().expect("matches");
        // About 30 s: long enough for the checks below, killed right after them.
        let mut child = Command::new(ping)
            .args(["-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .expect("ping starts");
        let handed = held.hand_to(&child);
        let renamed = fs::rename(&installer, &moved);
        let replaced = fs::rename(&fake, &installer);
        let _ = child.kill();
        let _ = child.wait();
        handed.expect("handed to the child");
        assert!(renamed.is_err(), "renamed while the child runs");
        assert!(replaced.is_err(), "replaced while the child runs");
        // The child's handles close as it ends, perhaps a moment after the wait returned.
        let freed = (0..50).any(|_| {
            let ok = fs::rename(&installer, &moved).is_ok();
            if !ok {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            ok
        });
        assert!(freed, "still locked after the child ended");
    }
}
