//! The SFTP version 3 wire format (draft-ietf-secsh-filexfer-02), what OpenSSH's `sftp-server`
//! speaks. A packet is a `u32` length, a type byte and its payload; numbers are big-endian, a
//! string is a `u32` length and its bytes. Every request after INIT starts with a `u32` id that its
//! reply repeats.
//!
//! The server is untrusted: every length is checked against what is left of the packet before it
//! is used, and a packet longer than [`MAX_PACKET`] is refused before it is read.

/// The protocol version asked for and spoken.
pub const VERSION: u32 = 3;

/// The longest packet taken from the server: OpenSSH's sftp-server sends at most 256 KiB
/// (`SFTP_MAX_MSG_LENGTH`), a reply to a request it was sent never more.
pub const MAX_PACKET: usize = 256 * 1024;

/// The bytes asked for per READ, and written per WRITE: OpenSSH's own client's default.
pub const CHUNK: usize = 32 * 1024;

/// Packet types.
pub mod fxp {
    pub const INIT: u8 = 1;
    pub const VERSION: u8 = 2;
    pub const OPEN: u8 = 3;
    pub const CLOSE: u8 = 4;
    pub const READ: u8 = 5;
    pub const WRITE: u8 = 6;
    pub const LSTAT: u8 = 7;
    pub const FSTAT: u8 = 8;
    pub const SETSTAT: u8 = 9;
    pub const FSETSTAT: u8 = 10;
    pub const OPENDIR: u8 = 11;
    pub const READDIR: u8 = 12;
    pub const REMOVE: u8 = 13;
    pub const MKDIR: u8 = 14;
    pub const RMDIR: u8 = 15;
    pub const REALPATH: u8 = 16;
    pub const STAT: u8 = 17;
    pub const RENAME: u8 = 18;
    pub const READLINK: u8 = 19;
    pub const STATUS: u8 = 101;
    pub const HANDLE: u8 = 102;
    pub const DATA: u8 = 103;
    pub const NAME: u8 = 104;
    pub const ATTRS: u8 = 105;
    pub const EXTENDED: u8 = 200;
    pub const EXTENDED_REPLY: u8 = 201;
}

/// OPEN's `pflags`.
pub mod open {
    pub const READ: u32 = 0x01;
    pub const WRITE: u32 = 0x02;
    pub const CREAT: u32 = 0x08;
    pub const TRUNC: u32 = 0x10;
    pub const EXCL: u32 = 0x20;
}

/// STATUS codes.
pub mod status {
    pub const OK: u32 = 0;
    pub const EOF: u32 = 1;
    pub const NO_SUCH_FILE: u32 = 2;
    pub const PERMISSION_DENIED: u32 = 3;
    pub const FAILURE: u32 = 4;
    pub const BAD_MESSAGE: u32 = 5;
    pub const OP_UNSUPPORTED: u32 = 8;
}

const ATTR_SIZE: u32 = 0x01;
const ATTR_UIDGID: u32 = 0x02;
const ATTR_PERMISSIONS: u32 = 0x04;
const ATTR_ACMODTIME: u32 = 0x08;
const ATTR_EXTENDED: u32 = 0x8000_0000;

/// A file's attributes; a field the server left out is `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attrs {
    pub size: Option<u64>,
    pub uid_gid: Option<(u32, u32)>,
    /// The whole `st_mode`: the type bits and the permission bits.
    pub permissions: Option<u32>,
    /// Seconds since the epoch.
    pub atime_mtime: Option<(u32, u32)>,
}

/// One entry of a NAME reply. The name is the server's bytes, unchecked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameEntry {
    pub filename: Vec<u8>,
    pub attrs: Attrs,
}

/// A reply from the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Version { version: u32, extensions: Vec<(String, Vec<u8>)> },
    Status { id: u32, code: u32, message: String },
    Handle { id: u32, handle: Vec<u8> },
    Data { id: u32, data: Vec<u8> },
    Name { id: u32, names: Vec<NameEntry> },
    Attrs { id: u32, attrs: Attrs },
    ExtendedReply { id: u32, data: Vec<u8> },
}

impl Reply {
    /// The request this answers; `None` for VERSION, which answers INIT.
    pub fn id(&self) -> Option<u32> {
        match self {
            Reply::Version { .. } => None,
            Reply::Status { id, .. }
            | Reply::Handle { id, .. }
            | Reply::Data { id, .. }
            | Reply::Name { id, .. }
            | Reply::Attrs { id, .. }
            | Reply::ExtendedReply { id, .. } => Some(*id),
        }
    }
}

/// A packet the server sent that is not one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Malformed(pub &'static str);

/// Builds one request.
pub struct Packet(Vec<u8>);

impl Packet {
    /// A packet of type `kind`; its length is filled in by [`Packet::finish`].
    pub fn new(kind: u8) -> Packet {
        let mut buf = Vec::with_capacity(64);
        buf.extend_from_slice(&[0, 0, 0, 0, kind]);
        Packet(buf)
    }

    /// A request of type `kind` with id `id`.
    pub fn request(kind: u8, id: u32) -> Packet {
        Packet::new(kind).u32(id)
    }

    pub fn u32(mut self, v: u32) -> Packet {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }

    pub fn u64(mut self, v: u64) -> Packet {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }

    pub fn bytes(mut self, v: &[u8]) -> Packet {
        self = self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
        self
    }

    pub fn str(self, v: &str) -> Packet {
        self.bytes(v.as_bytes())
    }

    pub fn attrs(self, a: &Attrs) -> Packet {
        let mut flags = 0;
        flags |= if a.size.is_some() { ATTR_SIZE } else { 0 };
        flags |= if a.uid_gid.is_some() { ATTR_UIDGID } else { 0 };
        flags |= if a.permissions.is_some() { ATTR_PERMISSIONS } else { 0 };
        flags |= if a.atime_mtime.is_some() { ATTR_ACMODTIME } else { 0 };
        let mut p = self.u32(flags);
        if let Some(size) = a.size {
            p = p.u64(size);
        }
        if let Some((uid, gid)) = a.uid_gid {
            p = p.u32(uid).u32(gid);
        }
        if let Some(mode) = a.permissions {
            p = p.u32(mode);
        }
        if let Some((atime, mtime)) = a.atime_mtime {
            p = p.u32(atime).u32(mtime);
        }
        p
    }

    /// The framed bytes, length first.
    pub fn finish(mut self) -> Vec<u8> {
        let len = (self.0.len() - 4) as u32;
        self.0[..4].copy_from_slice(&len.to_be_bytes());
        self.0
    }
}

/// Reads a packet's fields, every length checked against what is left.
struct Fields<'a> {
    buf: &'a [u8],
}

impl<'a> Fields<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        if self.buf.len() < n {
            return Err(Malformed("packet ends early"));
        }
        let (head, rest) = self.buf.split_at(n);
        self.buf = rest;
        Ok(head)
    }

    fn u32(&mut self) -> Result<u32, Malformed> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, Malformed> {
        Ok(u64::from(self.u32()?) << 32 | u64::from(self.u32()?))
    }

    fn bytes(&mut self) -> Result<Vec<u8>, Malformed> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }

    fn string(&mut self) -> Result<String, Malformed> {
        Ok(String::from_utf8_lossy(&self.bytes()?).into_owned())
    }

    fn attrs(&mut self) -> Result<Attrs, Malformed> {
        let flags = self.u32()?;
        let mut a = Attrs::default();
        if flags & ATTR_SIZE != 0 {
            a.size = Some(self.u64()?);
        }
        if flags & ATTR_UIDGID != 0 {
            a.uid_gid = Some((self.u32()?, self.u32()?));
        }
        if flags & ATTR_PERMISSIONS != 0 {
            a.permissions = Some(self.u32()?);
        }
        if flags & ATTR_ACMODTIME != 0 {
            a.atime_mtime = Some((self.u32()?, self.u32()?));
        }
        if flags & ATTR_EXTENDED != 0 {
            let count = self.u32()?;
            for _ in 0..count {
                self.bytes()?;
                self.bytes()?;
            }
        }
        Ok(a)
    }
}

/// A packet's body (its type byte and payload, the length taken off) as a reply.
pub fn parse(body: &[u8]) -> Result<Reply, Malformed> {
    let (&kind, rest) = body.split_first().ok_or(Malformed("empty packet"))?;
    let mut f = Fields { buf: rest };
    let reply = match kind {
        fxp::VERSION => {
            let version = f.u32()?;
            let mut extensions = Vec::new();
            while !f.buf.is_empty() {
                extensions.push((f.string()?, f.bytes()?));
            }
            Reply::Version { version, extensions }
        }
        fxp::STATUS => {
            let id = f.u32()?;
            let code = f.u32()?;
            // Version 3 servers may leave the message and language out.
            let message = if f.buf.is_empty() { String::new() } else { f.string()? };
            Reply::Status { id, code, message }
        }
        fxp::HANDLE => Reply::Handle { id: f.u32()?, handle: f.bytes()? },
        fxp::DATA => Reply::Data { id: f.u32()?, data: f.bytes()? },
        fxp::NAME => {
            let id = f.u32()?;
            let count = f.u32()? as usize;
            // Each entry is at least 12 bytes: a count past that is a lie.
            if count > f.buf.len() / 12 {
                return Err(Malformed("more names than the packet holds"));
            }
            let mut names = Vec::with_capacity(count);
            for _ in 0..count {
                let filename = f.bytes()?;
                f.bytes()?; // the longname, `ls -l` style: not used
                names.push(NameEntry { filename, attrs: f.attrs()? });
            }
            Reply::Name { id, names }
        }
        fxp::ATTRS => Reply::Attrs { id: f.u32()?, attrs: f.attrs()? },
        fxp::EXTENDED_REPLY => Reply::ExtendedReply { id: f.u32()?, data: f.buf.to_vec() },
        _ => return Err(Malformed("unknown packet type")),
    };
    Ok(reply)
}

/// The length a framed packet announces, if it is one this side takes.
pub fn packet_len(header: [u8; 4]) -> Result<usize, Malformed> {
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 || len > MAX_PACKET + 1024 {
        return Err(Malformed("packet length out of range"));
    }
    Ok(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reply as the server frames it, the length taken off.
    fn body(p: Packet) -> Vec<u8> {
        p.finish()[4..].to_vec()
    }

    #[test]
    fn a_request_is_framed_with_its_length() {
        let p = Packet::request(fxp::OPEN, 7)
            .str("/a")
            .u32(open::READ)
            .attrs(&Attrs::default())
            .finish();
        let want = [
            &[0, 0, 0, 19][..],
            &[fxp::OPEN],
            &[0, 0, 0, 7],
            &[0, 0, 0, 2, b'/', b'a'],
            &[0, 0, 0, 1],
            &[0, 0, 0, 0],
        ]
        .concat();
        assert_eq!(p, want);
    }

    #[test]
    fn attributes_round_trip_with_only_the_fields_set() {
        let all = Attrs {
            size: Some(1 << 40),
            uid_gid: Some((1, 2)),
            permissions: Some(0o100644),
            atime_mtime: Some((3, 4)),
        };
        for a in [all, Attrs::default(), Attrs { permissions: Some(0o40755), ..Attrs::default() }] {
            let p = body(Packet::new(fxp::ATTRS).u32(9).attrs(&a));
            assert_eq!(parse(&p), Ok(Reply::Attrs { id: 9, attrs: a }));
        }
    }

    #[test]
    fn replies_parse_and_extended_attributes_are_skipped() {
        let v = body(Packet::new(fxp::VERSION).u32(3).str("posix-rename@openssh.com").str("1"));
        let want = vec![("posix-rename@openssh.com".to_string(), b"1".to_vec())];
        assert_eq!(parse(&v), Ok(Reply::Version { version: 3, extensions: want }));
        let s = body(Packet::new(fxp::STATUS).u32(1).u32(status::EOF).str("End").str(""));
        assert_eq!(parse(&s), Ok(Reply::Status { id: 1, code: 1, message: "End".into() }));
        // A version 3 status may end after its code.
        let bare = body(Packet::new(fxp::STATUS).u32(1).u32(status::OK));
        assert_eq!(parse(&bare), Ok(Reply::Status { id: 1, code: 0, message: String::new() }));
        let ext = body(
            Packet::new(fxp::NAME)
                .u32(2)
                .u32(1)
                .str("a")
                .str("-rw-r--r-- a")
                .u32(ATTR_SIZE | ATTR_EXTENDED)
                .u64(5)
                .u32(1)
                .str("k")
                .str("v"),
        );
        let attrs = Attrs { size: Some(5), ..Attrs::default() };
        let names = vec![NameEntry { filename: b"a".to_vec(), attrs }];
        assert_eq!(parse(&ext), Ok(Reply::Name { id: 2, names }));
    }

    #[test]
    fn a_hostile_packet_is_refused_not_trusted() {
        // A length past the packet, a count past what it holds, an unknown type, nothing at all.
        let long = body(Packet::new(fxp::HANDLE).u32(1).u32(1000));
        assert!(parse(&long).is_err());
        let count = body(Packet::new(fxp::NAME).u32(1).u32(u32::MAX));
        assert!(parse(&count).is_err());
        assert!(parse(&[77, 0, 0, 0, 1]).is_err());
        assert!(parse(&[]).is_err());
        assert!(packet_len([0, 0, 0, 0]).is_err());
        assert!(packet_len(u32::MAX.to_be_bytes()).is_err());
        assert_eq!(packet_len(100u32.to_be_bytes()), Ok(100));
    }
}
