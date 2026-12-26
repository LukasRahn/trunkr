//! The connections to servers: as ureq opens its own, but for two things it has no setting for. The
//! other side is asked now and then whether it is still there, so that a call whose connection died
//! without a word (this computer slept, a router forgot it) ends and does not wait for ever. And one
//! that did not come about, as its server was not found or did not take it, is told apart from one
//! that broke: only then was nothing sent.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use ureq::Error;
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout, ShutdownHandle,
    Transport,
};

/// After how many seconds without a word the other side is asked, how often from then on, and how
/// many answers may be missing: a dead connection ends within a minute and a half, and a server that
/// only takes its time is waited for.
const IDLE: i32 = 30;
const EVERY: i32 = 10;
const MISSED: i32 = 6;

/// Finds the servers.
#[derive(Debug, Default)]
pub struct Names(DefaultResolver);

impl Resolver for Names {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, Error> {
        self.0.resolve(uri, config, timeout).map_err(|e| match e {
            Error::Io(_) => Error::HostNotFound,
            e => e,
        })
    }
}

/// Opens them, unless a proxy has done so already.
#[derive(Debug)]
pub struct Tcp;

impl<In: Transport> Connector<In> for Tcp {
    type Out = Either<In, Stream>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, Error> {
        if chained.is_some() {
            return Ok(chained.map(Either::A));
        }
        let stream = connect(&details.addrs, details.timeout)?;
        let _ = stream.set_nodelay(true);
        keep_alive(&stream);
        let stream = Arc::new(stream);
        // What ends it from another thread ([`crate::http::Client::cut`]).
        (details.register_shutdown)(Arc::downgrade(&stream) as Weak<dyn ShutdownHandle>)?;
        let (input, output) =
            (details.config.input_buffer_size(), details.config.output_buffer_size());
        Ok(Some(Either::B(Stream { stream, buffers: LazyBuffers::new(input, output) })))
    }
}

/// The first of `addrs` that takes a connection. Each has half of the time that is left, the last
/// one all of it.
fn connect(addrs: &[SocketAddr], timeout: NextTimeout) -> Result<TcpStream, Error> {
    let began = Instant::now();
    let limit = timeout.not_zero().map(|limit| *limit);
    let mut late = false;
    for (n, addr) in addrs.iter().enumerate() {
        let left = limit.map(|limit| limit.saturating_sub(began.elapsed()));
        let share = if n + 1 < addrs.len() { 2 } else { 1 };
        let tried = match left {
            Some(left) => {
                TcpStream::connect_timeout(addr, (left / share).max(Duration::from_millis(10)))
            }
            None => TcpStream::connect(addr),
        };
        match tried {
            Ok(stream) => return Ok(stream),
            Err(e) => late = e.kind() == io::ErrorKind::TimedOut,
        }
    }
    Err(if late { Error::Timeout(timeout.reason) } else { Error::ConnectionFailed })
}

/// Has the system ask the other side whether it is there. Where it takes one of these times not, it
/// goes by its own.
fn keep_alive(stream: &TcpStream) {
    use sys::{IPPROTO_TCP, SO_KEEPALIVE, SOL_SOCKET, TCP_KEEPCNT, TCP_KEEPIDLE, TCP_KEEPINTVL};
    sys::set(stream, IPPROTO_TCP, TCP_KEEPIDLE, IDLE);
    sys::set(stream, IPPROTO_TCP, TCP_KEEPINTVL, EVERY);
    sys::set(stream, IPPROTO_TCP, TCP_KEEPCNT, MISSED);
    sys::set(stream, SOL_SOCKET, SO_KEEPALIVE, 1);
}

/// A socket's options, which the standard library does not have.
#[cfg(unix)]
mod sys {
    use std::net::TcpStream;
    use std::os::fd::AsRawFd as _;

    #[cfg(target_os = "macos")]
    pub use libc::TCP_KEEPALIVE as TCP_KEEPIDLE;
    #[cfg(not(target_os = "macos"))]
    pub use libc::TCP_KEEPIDLE;
    pub use libc::{IPPROTO_TCP, SO_KEEPALIVE, SOL_SOCKET, TCP_KEEPCNT, TCP_KEEPINTVL};

    pub fn set(stream: &TcpStream, level: i32, name: i32, value: i32) {
        // SAFETY: the socket is open as long as `stream` is, and the value is an int of that size.
        unsafe {
            let (at, size) = ((&raw const value).cast(), size_of::<i32>() as libc::socklen_t);
            libc::setsockopt(stream.as_raw_fd(), level, name, at, size);
        }
    }

    #[cfg(test)]
    pub fn get(stream: &TcpStream, level: i32, name: i32) -> i32 {
        let (mut value, mut size) = (0_i32, size_of::<i32>() as libc::socklen_t);
        // SAFETY: as in `set`; the system writes at most `size` bytes.
        unsafe {
            let at = (&raw mut value).cast();
            libc::getsockopt(stream.as_raw_fd(), level, name, at, &raw mut size);
        }
        value
    }
}

#[cfg(windows)]
mod sys {
    use std::net::TcpStream;
    use std::os::windows::io::AsRawSocket as _;

    use windows_sys::Win32::Networking::WinSock;
    pub use windows_sys::Win32::Networking::WinSock::{
        IPPROTO_TCP, SO_KEEPALIVE, SOL_SOCKET, TCP_KEEPCNT, TCP_KEEPIDLE, TCP_KEEPINTVL,
    };

    pub fn set(stream: &TcpStream, level: i32, name: i32, value: i32) {
        // SAFETY: the socket is open as long as `stream` is, and the value is an int of that size.
        unsafe {
            let (at, size) = ((&raw const value).cast(), size_of::<i32>() as i32);
            WinSock::setsockopt(stream.as_raw_socket() as _, level, name, at, size);
        }
    }

    #[cfg(test)]
    pub fn get(stream: &TcpStream, level: i32, name: i32) -> i32 {
        let (mut value, mut size) = (0_i32, size_of::<i32>() as i32);
        // SAFETY: as in `set`; the system writes at most `size` bytes.
        unsafe {
            let at = (&raw mut value).cast();
            WinSock::getsockopt(stream.as_raw_socket() as _, level, name, at, &raw mut size);
        }
        value
    }
}

/// An open connection.
pub struct Stream {
    stream: Arc<TcpStream>,
    buffers: LazyBuffers,
}

/// Never what goes over it: the user's keys do.
impl fmt::Debug for Stream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stream").field("to", &self.stream.peer_addr().ok()).finish_non_exhaustive()
    }
}

/// How long one read or write may take.
fn limit(timeout: &NextTimeout) -> Result<Option<Duration>, Error> {
    match timeout.after.is_zero() {
        true => Err(Error::Timeout(timeout.reason)),
        false => Ok(timeout.not_zero().map(|limit| *limit)),
    }
}

/// `e` as ureq has it. Without a limit of ours it is the system's word that the other side is gone.
fn failed(e: io::Error, timeout: &NextTimeout, limit: Option<Duration>) -> Error {
    match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock if limit.is_some() => {
            Error::Timeout(timeout.reason)
        }
        _ => Error::Io(e),
    }
}

impl Transport for Stream {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        let timeout = timeout.for_write();
        let limit = limit(&timeout)?;
        self.stream.set_write_timeout(limit)?;
        let sent = (&*self.stream).write_all(&self.buffers.output()[..amount]);
        sent.map_err(|e| failed(e, &timeout, limit))
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        let timeout = timeout.for_read();
        let limit = limit(&timeout)?;
        self.stream.set_read_timeout(limit)?;
        let read = loop {
            match (&*self.stream).read(self.buffers.input_append_buf()) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                read => break read.map_err(|e| failed(e, &timeout, limit))?,
            }
        };
        self.buffers.input_appended(read);
        Ok(read > 0)
    }

    /// Whether it serves for another message: open, and nothing came that nobody asked for.
    fn is_open(&mut self) -> bool {
        let quiet = self.stream.set_nonblocking(true).is_ok()
            && matches!((&*self.stream).read(&mut [0]), Err(e) if e.kind() == io::ErrorKind::WouldBlock);
        quiet && self.stream.set_nonblocking(false).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpListener};

    use super::*;

    /// A call may be silent for as long as it likes, but not on a connection that is gone.
    #[test]
    fn the_other_side_is_asked_whether_it_is_there() {
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addrs = [server.local_addr().unwrap()];
        let stream = connect(&addrs, NextTimeout::default()).unwrap();
        assert_eq!(sys::get(&stream, sys::SOL_SOCKET, sys::SO_KEEPALIVE), 0);
        keep_alive(&stream);
        assert_ne!(sys::get(&stream, sys::SOL_SOCKET, sys::SO_KEEPALIVE), 0);
        let own = [sys::TCP_KEEPIDLE, sys::TCP_KEEPINTVL, sys::TCP_KEEPCNT];
        let own = own.map(|name| sys::get(&stream, sys::IPPROTO_TCP, name));
        assert_eq!(own, [IDLE, EVERY, MISSED]);
    }

    #[test]
    fn the_next_address_is_tried_and_none_at_all_says_so() {
        let nobody = Uri::from_static("http://nobody..here:80/");
        let found = Names::default().resolve(&nobody, &Config::default(), NextTimeout::default());
        assert!(matches!(found, Err(Error::HostNotFound)), "{found:?}");
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let there = server.local_addr().unwrap();
        let gone = {
            let other = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            other.local_addr().unwrap()
        };
        assert!(connect(&[gone, there], NextTimeout::default()).is_ok());
        for none in [&[gone][..], &[]] {
            let failed = connect(none, NextTimeout::default());
            assert!(matches!(failed, Err(Error::ConnectionFailed)), "{failed:?}");
        }
    }
}
