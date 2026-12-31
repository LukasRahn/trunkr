//! Text read and written for the SFTP editor, over either side, with the Files editor's contract
//! (`trunkr_core::workspace_files::read_file`): strict UTF-8 (a latin-1 file refuses to open
//! instead of becoming U+FFFD that the next save writes back for real), a NUL byte means binary,
//! line endings are detected and put back on save, the stamp is taken BEFORE the read, and a save
//! goes only over the version it names.
//!
//! A remote mtime has one-second resolution: an edit there that keeps the byte count and lands in
//! the same second as the version read is invisible to the stamp. Accepted.
//!
//! A save rewrites the file in place rather than a temp file renamed over it: an SFTP v3 rename
//! cannot replace a file, and a rename would also drop the file's owner and group on a shared host.
//! A connection lost mid-write leaves the file cut short; the editor keeps the text for a retry,
//! which goes over what the first try left ([`left_of`]).

use trunkr_core::file_stamp::{FileStamp, SaveExpect};
use trunkr_core::sftp::Kind;
use trunkr_core::text_eol::{Eol, apply_eol, detect_eol};
use trunkr_core::workspace_files::{FileText, Unreadable};

use crate::fs::{Fs, FsStat};
use crate::session::ErrorKind;

/// The Files editor's ceiling.
pub const MAX_TEXT_BYTES: u64 = 2 * 1024 * 1024;

pub(crate) fn stamp_of(st: &FsStat) -> FileStamp {
    FileStamp::new(st.mtime_ms.unwrap_or(f64::NAN), st.size)
}

/// Why a file did not open, with the message of a failure that is none of the plain reasons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotOpened {
    pub why: Unreadable,
    pub message: Option<String>,
}

impl From<Unreadable> for NotOpened {
    fn from(why: Unreadable) -> Self {
        NotOpened { why, message: None }
    }
}

/// The text of file `p`.
pub fn read_text(fs: &dyn Fs, p: &str) -> Result<FileText, NotOpened> {
    let (bytes, stamp) = read_bytes(fs, p, MAX_TEXT_BYTES)?;
    if bytes.contains(&0) {
        return Err(Unreadable::Binary.into());
    }
    let content = String::from_utf8(bytes).map_err(|_| Unreadable::Encoding)?;
    let info = detect_eol(&content);
    Ok(FileText { content, eol: info.eol, mixed_eol: info.mixed, stamp })
}

/// All bytes of file `p`, of at most `max`, with the version they are of.
pub fn read_bytes(fs: &dyn Fs, p: &str, max: u64) -> Result<(Vec<u8>, FileStamp), NotOpened> {
    let failed = |e: crate::Error| NotOpened { why: Unreadable::Error, message: Some(e.message) };
    let st = fs.stat(p).map_err(failed)?.ok_or(Unreadable::Missing)?;
    if st.kind != Kind::File {
        return Err(Unreadable::Missing.into());
    }
    if st.size > max {
        return Err(Unreadable::TooLarge.into());
    }
    // Before the read: a rewrite in between pairs the OLD stamp with the new text (the next save
    // reports a conflict that is none: noisy, safe), never the reverse (a silent overwrite).
    let stamp = stamp_of(&st);
    let mut file = fs.open_read(p).map_err(failed)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = file.next_chunk().map_err(failed)? {
        bytes.extend(chunk);
        if bytes.len() as u64 > max {
            return Err(Unreadable::TooLarge.into());
        }
    }
    Ok((bytes, stamp))
}

/// Whether nothing is at `p` while its folder is there: a save makes the file.
pub fn is_gone(fs: &dyn Fs, p: &str) -> bool {
    let is_folder = |at: Option<FsStat>| at.is_some_and(|at| at.kind == Kind::Dir);
    fs.stat(p).is_ok_and(|at| at.is_none()) && fs.stat(&fs.parent(p)).is_ok_and(is_folder)
}

/// What a save did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Saved {
    /// Written; the stamp of what was written, for the next save.
    Written(FileStamp),
    /// The file is another version than `expect` named: nothing was written.
    Conflict,
    /// Nothing was written.
    Refused(String),
    /// The write broke off: the file may be cut short, or have all of it.
    CutOff(String),
}

/// Writes `content` to `p` with every line ending `eol`, but only over the version `expect`
/// names. `eol` and `expect` have no default on purpose (the silent CRLF rewrite, the silent
/// clobber).
pub fn write_text(fs: &dyn Fs, p: &str, content: &str, eol: Eol, expect: SaveExpect) -> Saved {
    let bytes = apply_eol(content, eol).into_bytes();
    if bytes.len() as u64 > MAX_TEXT_BYTES {
        return Saved::Refused("File too large to save".into());
    }
    let before = match fs.stat(p) {
        Ok(st) => st,
        Err(e) => return Saved::Refused(e.message),
    };
    if before.is_some_and(|st| st.kind != Kind::File) {
        return Saved::Refused("Not a file".into());
    }
    let actual = before.as_ref().map_or(FileStamp::Absent, stamp_of);
    if !expect.allows(actual) {
        return Saved::Conflict;
    }
    // Stamped from the open file before it is closed: a stat of the path afterwards would take
    // another writer's change in between as ours, and the next save would go over it unasked.
    match fs.write_file_stat(p, &bytes) {
        Ok(st) => Saved::Written(stamp_of(&st)),
        Err(e) if e.kind == ErrorKind::Permission => Saved::Refused(e.message),
        Err(e) => Saved::CutOff(e.message),
    }
}

/// The version of `p` that a save of `content` left when it broke off ([`Saved::CutOff`]): the start
/// of it, down to nothing, or all of it. `None`: something else is there.
pub fn left_of(fs: &dyn Fs, p: &str, content: &str, eol: Eol) -> Option<FileStamp> {
    let sent = apply_eol(content, eol).into_bytes();
    let st = fs.stat(p).ok()?.filter(|st| st.kind == Kind::File && st.size <= sent.len() as u64)?;
    let mut rest = sent.as_slice();
    let mut file = fs.open_read(p).ok()?;
    while let Some(chunk) = file.next_chunk().ok()? {
        rest = rest.strip_prefix(chunk.as_slice())?;
    }
    Some(stamp_of(&st))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::LocalFs;

    fn path(dir: &tempfile::TempDir, name: &str) -> String {
        dir.path().join(name).to_string_lossy().into_owned()
    }

    #[test]
    fn text_round_trips_with_its_line_endings_and_refuses_what_it_cannot_keep() {
        let dir = tempfile::tempdir().unwrap();
        let fs = LocalFs::default();
        let crlf = path(&dir, "crlf.txt");
        std::fs::write(&crlf, "a\r\nb\r\n").unwrap();
        let text = read_text(&fs, &crlf).unwrap();
        assert_eq!(text.eol, Eol::Crlf);
        let saved = write_text(&fs, &crlf, "a\nb\nc\n", text.eol, SaveExpect::Stamp(text.stamp));
        assert!(matches!(saved, Saved::Written(_)));
        assert_eq!(std::fs::read(&crlf).unwrap(), b"a\r\nb\r\nc\r\n");
        // The version named is no longer there: nothing is written.
        let stale = write_text(&fs, &crlf, "x", Eol::Lf, SaveExpect::Stamp(text.stamp));
        assert_eq!(stale, Saved::Conflict);
        assert_eq!(std::fs::read(&crlf).unwrap(), b"a\r\nb\r\nc\r\n");
        let bin = path(&dir, "bin");
        std::fs::write(&bin, b"a\0b").unwrap();
        assert_eq!(read_text(&fs, &bin).unwrap_err().why, Unreadable::Binary);
        let latin = path(&dir, "latin");
        std::fs::write(&latin, b"caf\xe9").unwrap();
        assert_eq!(read_text(&fs, &latin).unwrap_err().why, Unreadable::Encoding);
        assert_eq!(read_text(&fs, &path(&dir, "gone")).unwrap_err().why, Unreadable::Missing);
        // A new file is created only when the save says it expects none.
        let new = path(&dir, "new.txt");
        let made = write_text(&fs, &new, "x", Eol::Lf, SaveExpect::Stamp(FileStamp::Absent));
        assert!(matches!(made, Saved::Written(_)));
    }
}
