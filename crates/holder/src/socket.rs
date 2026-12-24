//! A holder's address on macOS and Linux: a Unix socket in a folder of this user's alone, which
//! the app makes; the holder and the app both refuse one elsewhere. A connection is split into a
//! reader, a writer and a [`Closer`] that ends both.

use std::io;
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub type Reader = UnixStream;
pub type Writer = UnixStream;

/// Ends a connection both ways: a read gets its end, a write fails.
#[derive(Clone)]
pub struct Closer(Arc<UnixStream>);

impl Closer {
    pub fn close(&self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

pub struct Conn {
    pub reader: Reader,
    pub writer: Writer,
    pub closer: Closer,
}

fn split(stream: UnixStream) -> io::Result<Conn> {
    Ok(Conn {
        reader: stream.try_clone()?,
        writer: stream.try_clone()?,
        closer: Closer(Arc::new(stream)),
    })
}

/// The socket's folder must be this user's and closed to everyone else: elsewhere another user
/// could have put a socket there, or take its place.
fn private_folder(socket: &Path) -> io::Result<()> {
    let folder = socket.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let meta = std::fs::symlink_metadata(folder)?;
    // SAFETY: a plain getter.
    let me = unsafe { libc::geteuid() };
    if meta.is_dir() && meta.uid() == me && meta.mode() & 0o077 == 0 {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, "the socket's folder is not private"))
    }
}

pub struct Listener(UnixListener);

impl Listener {
    pub fn bind(address: &str) -> io::Result<Listener> {
        let path = PathBuf::from(address);
        private_folder(&path)?;
        Ok(Listener(UnixListener::bind(&path)?))
    }

    pub fn accept(&mut self) -> io::Result<Conn> {
        let (stream, _) = self.0.accept()?;
        split(stream)
    }
}

/// Connects to the holder at `address` whose process is `holder`; anything else there is refused
/// before a byte is sent: a process of this user can put a socket of its own in the folder, and
/// the folder can change between the check and the connect.
pub fn connect(address: &str, holder: u32) -> io::Result<Conn> {
    let path = Path::new(address);
    private_folder(path)?;
    let stream = UnixStream::connect(path)?;
    if peer_pid(&stream) != Some(holder) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not the holder's process"));
    }
    split(stream)
}

/// The process at the other end of `stream`, as it listened.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_pid(stream: &UnixStream) -> Option<u32> {
    // SAFETY: an all-zero ucred is valid storage.
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: a connected socket; `cred` and `len` describe valid storage.
    let ok = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &mut len,
        )
    };
    if ok == 0 { u32::try_from(cred.pid).ok() } else { None }
}

/// The process at the other end of `stream`, as it listened.
#[cfg(target_os = "macos")]
fn peer_pid(stream: &UnixStream) -> Option<u32> {
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: a connected socket; `pid` and `len` describe valid storage.
    let ok = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &mut len,
        )
    };
    if ok == 0 { u32::try_from(pid).ok() } else { None }
}

/// Not known here: nothing is connected to.
#[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
fn peer_pid(_: &UnixStream) -> Option<u32> {
    None
}

/// What a holder that ends leaves at `address`: its socket's file.
pub fn remove(address: &str) {
    let _ = std::fs::remove_file(address);
}

#[cfg(test)]
mod tests {
    use super::Listener;
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_socket_goes_only_into_a_folder_closed_to_everyone_else() {
        let folder = tempfile::tempdir().unwrap();
        let address = folder.path().join("h.sock");
        let address = address.to_str().unwrap();
        let mode = |bits| {
            std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(bits)).unwrap();
        };
        mode(0o755);
        let refused = Listener::bind(address).err().expect("refused");
        assert_eq!(refused.kind(), ErrorKind::PermissionDenied);
        mode(0o700);
        assert!(Listener::bind(address).is_ok());
    }
}
