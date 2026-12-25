//! One running app per data folder: every instance saves the whole config it holds, so a second one
//! would undo the first one's changes at its next save. The first start locks [`LOCK_FILE`] for its
//! life and listens on a loopback port; a later start finds the lock taken, hands over to that port
//! (the running app comes forward) and ends.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

/// Locked by the folder's running instance. Windows locks a file's bytes against reading too, so
/// the address is in a file of its own.
pub const LOCK_FILE: &str = "instance.lock";
/// `<port> <token>`: where the running instance listens, and the word it answers to.
pub const ADDRESS_FILE: &str = "instance.addr";

/// How long a later start may take to connect, and to write its token.
const DEADLINE: Duration = Duration::from_secs(2);
/// How long the running instance waits for a connection's token: [`hand_over`] writes it right
/// after it connects, and connections are served one at a time, so one that says nothing holds
/// up the next start.
const TOKEN_WAIT: Duration = Duration::from_millis(500);
/// How long a later start keeps trying while the running instance has no address out yet: it
/// writes it just after it takes the lock.
const ADDRESS_WAIT: Duration = Duration::from_secs(1);
/// The longest line read: a token is 32 hex digits.
const MAX_LINE: usize = 64;
/// How long until the running instance tries again to be reachable for later starts.
const DOOR_AGAIN: Duration = Duration::from_secs(30);

/// The folder's running instance: this process, as long as it holds this.
pub struct Instance {
    _lock: File,
    /// `None` while no later start can reach it (a full disk, a blocked loopback): the folder is
    /// its own all the same, and [`Instance::serve`] tries again.
    door: Option<Door>,
}

/// Where the running instance listens for later starts.
struct Door {
    listener: TcpListener,
    token: String,
}

/// Takes `dir`'s instance lock; `Ok(None)` while another process holds it. `wait`: waits for the
/// lock instead, for a start that a quitting instance made (it holds the lock until it ends).
pub fn claim(dir: &Path, wait: bool) -> io::Result<Option<Instance>> {
    fs::create_dir_all(dir)?;
    claim_existing(dir, wait)
}

/// [`claim`] of a folder that is there: one that went meanwhile (another start gave it its new
/// name) is `NotFound` and never made again.
pub fn claim_existing(dir: &Path, wait: bool) -> io::Result<Option<Instance>> {
    let path = dir.join(LOCK_FILE);
    let mut open = OpenOptions::new();
    open.create(true).truncate(false).write(true);
    // Owner-only: anyone who can open it can lock it, and a start that finds it locked ends.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let lock = open.open(path)?;
    if wait {
        lock.lock()?;
    } else {
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
    let door = Door::open(dir);
    if door.is_err() {
        // The last run's: whatever has its port now is not this app.
        let _ = fs::remove_file(dir.join(ADDRESS_FILE));
    }
    Ok(Some(Instance { _lock: lock, door: door.ok() }))
}

/// Whether an app holds `dir`'s instance lock. Opened, never created: a folder without the file
/// has no app.
pub fn is_held(dir: &Path) -> bool {
    let Ok(lock) = OpenOptions::new().write(true).open(dir.join(LOCK_FILE)) else { return false };
    matches!(lock.try_lock(), Err(TryLockError::WouldBlock))
}

/// Asks `dir`'s running instance to come forward. A start just after the instance took the lock
/// finds no address yet, or the last run's: it tries again for [`ADDRESS_WAIT`].
pub fn hand_over(dir: &Path) -> io::Result<()> {
    use std::io::ErrorKind::{ConnectionRefused, NotFound, TimedOut};
    let give_up = Instant::now() + ADDRESS_WAIT;
    loop {
        let started = Instant::now();
        match send_token(dir) {
            // A closed port can take Windows the whole connect timeout instead of a refusal.
            Err(e) if matches!(e.kind(), NotFound | ConnectionRefused | TimedOut) => {
                if started >= give_up {
                    return Err(e);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            done => return done,
        }
    }
}

/// One try of [`hand_over`].
fn send_token(dir: &Path) -> io::Result<()> {
    let address = fs::read_to_string(dir.join(ADDRESS_FILE))?;
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "no address");
    let (port, token) = address.trim().split_once(' ').ok_or_else(bad)?;
    let port: u16 = port.parse().map_err(|_| bad())?;
    let to = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&to, DEADLINE)?;
    stream.set_write_timeout(Some(DEADLINE))?;
    stream.write_all(format!("{token}\n").as_bytes())
}

impl Instance {
    /// Whether a later start can reach this one.
    pub fn is_reachable(&self) -> bool {
        self.door.is_some()
    }

    /// Answers the later starts on `dir`, for good: `come_forward` for each one that brings this
    /// instance's token. On a thread of its own; the lock stays held while this runs.
    pub fn serve(mut self, dir: &Path, come_forward: impl Fn()) {
        let door = loop {
            match self.door.take().or_else(|| Door::open(dir).ok()) {
                Some(door) => break door,
                None => std::thread::sleep(DOOR_AGAIN),
            }
        };
        for stream in door.listener.incoming() {
            let Ok(stream) = stream else {
                // A lasting accept error (out of handles) must not spin.
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            if door.is_handover(stream) {
                come_forward();
            }
        }
    }
}

impl Door {
    /// A port to listen on, its address written into `dir`.
    fn open(dir: &Path) -> io::Result<Door> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let token = new_token()?;
        let address = format!("{} {token}\n", listener.local_addr()?.port());
        crate::atomic::write_atomic(&dir.join(ADDRESS_FILE), address.as_bytes())?;
        Ok(Door { listener, token })
    }

    /// The connection's first line is this instance's token, complete within [`TOKEN_WAIT`] (an
    /// absolute deadline, so a byte-drip does not extend it). Any local process can connect.
    fn is_handover(&self, mut stream: TcpStream) -> bool {
        let deadline = Instant::now() + TOKEN_WAIT;
        let mut line = Vec::new();
        let mut chunk = [0u8; MAX_LINE];
        while line.len() <= MAX_LINE {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
                return false;
            }
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return false,
                Ok(n) => line.extend_from_slice(&chunk[..n]),
            }
            if let Some(end) = line.iter().position(|&b| b == b'\n') {
                return line[..end] == *self.token.as_bytes();
            }
        }
        false
    }
}

/// 16 bytes from the OS random source, as hex.
fn new_token() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::{claim, claim_existing, hand_over, is_held};
    use std::io::Write;
    use std::net::{Ipv4Addr, TcpStream};
    use std::time::Duration;

    /// A second start on the same folder finds it taken; another folder, or the same one once
    /// the first instance is gone, is free.
    #[test]
    fn one_instance_per_folder() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let first = claim(a.path(), false).unwrap().expect("a free folder");
        assert!(claim(a.path(), false).unwrap().is_none(), "the folder's lock is held");
        assert!(claim(b.path(), false).unwrap().is_some(), "another folder is free");
        assert!(is_held(a.path()) && !is_held(b.path()));
        drop(first);
        assert!(claim(a.path(), false).unwrap().is_some(), "free again once the first is gone");
    }

    /// The folder stays this start's own where its address cannot be written (a full disk): a
    /// second start would undo its changes, and find none of its terminals.
    #[test]
    fn a_start_no_other_can_reach_still_owns_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        // A folder with something in it, which no write and no removal replaces.
        std::fs::create_dir_all(dir.path().join(super::ADDRESS_FILE).join("x")).unwrap();
        let first = claim(dir.path(), false).unwrap().expect("the lock is free");
        assert!(!first.is_reachable());
        assert!(claim(dir.path(), false).unwrap().is_none(), "the folder's lock is held");
    }

    #[test]
    fn a_folder_that_went_is_not_made_again() {
        let gone = tempfile::tempdir().unwrap().path().join("gone");
        let claimed = claim_existing(&gone, false).err().expect("no folder to claim");
        assert_eq!(claimed.kind(), std::io::ErrorKind::NotFound);
        assert!(!is_held(&gone) && !gone.exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_lock_file_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let _held = claim(dir.path(), false).unwrap().unwrap();
        let meta = std::fs::metadata(dir.path().join(super::LOCK_FILE)).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    /// A handover brings the running instance's token; a connection without it is no handover.
    #[test]
    fn a_handover_needs_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let instance = claim(dir.path(), false).unwrap().unwrap().door.unwrap();
        // The connection waits in the listen queue, so no thread is needed.
        hand_over(dir.path()).unwrap();
        let (stream, _) = instance.listener.accept().unwrap();
        assert!(instance.is_handover(stream));
        let port = instance.listener.local_addr().unwrap().port();
        let mut other = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        other.write_all(b"0123456789abcdef0123456789abcdef\n").unwrap();
        let (stream, _) = instance.listener.accept().unwrap();
        assert!(!instance.is_handover(stream), "a wrong token");
        drop(other);
        let other = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        drop(other);
        let (stream, _) = instance.listener.accept().unwrap();
        assert!(!instance.is_handover(stream), "a connection that says nothing");
    }

    /// A start just before the running instance wrote its address hands over once it is there.
    #[test]
    fn a_handover_waits_for_the_address() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let early = std::thread::spawn(move || hand_over(&path));
        std::thread::sleep(Duration::from_millis(200));
        let instance = claim(dir.path(), false).unwrap().unwrap().door.unwrap();
        early.join().unwrap().expect("handed over once the address was there");
        let (stream, _) = instance.listener.accept().unwrap();
        assert!(instance.is_handover(stream));
    }
}
