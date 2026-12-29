//! One file system interface, two sides: this device's own disk ([`LocalFs`]) and an open SFTP
//! session ([`RemoteFs`]). The transfer engine and the editor's text I/O speak [`Fs`] and never
//! care which side they are on, which is what lets host to host copies exist without a third code
//! path.
//!
//! Two rules every side keeps, because the layers above rely on them for safety:
//! 1. `lstat` and `list` never follow a link when describing an entry, and `unlink` removes the
//!    link itself. A walk that followed links could loop forever or leave the tree the user picked.
//! 2. `list` leaves out names that cannot be addressed (`.`, `..`, a `/` or NUL inside, not UTF-8)
//!    and COUNTS them in [`Listing::invalid`]. A server chooses these strings; a name with a `/`
//!    would join into a path that points somewhere else entirely.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use trunkr_core::file_save::{self, Unsaved};
use trunkr_core::share_links::leads_to_a_share;

use trunkr_core::sftp::{
    Entry, Kind, LinkTo, PathStyle, base_name, join_path, parent_path, path_style, posix_normalize,
};

use crate::session::{self, Error, ErrorKind, Result, Session, Ticket};
use crate::wire::{self, Attrs};

/// The entries one listing returns before it says it was cut off.
pub const MAX_LIST_ENTRIES: usize = 20_000;
/// The entries a folder may hold at all, even for a walk that wants every one: past this a server
/// is taken to be flooding, and the listing fails rather than eat the memory.
pub const MAX_FOLDER_ENTRIES: usize = 2_000_000;
/// The bytes of names one listing keeps, for the same reason.
pub const MAX_LISTING_BYTES: usize = 64 * 1024 * 1024;
/// A name longer than this exists on no real file system (Linux: 255 bytes, Windows: 255 UTF-16
/// units): a server that sends one is not describing a file.
pub const MAX_NAME_BYTES: usize = 1024;
/// READs or WRITEs one remote file keeps in flight.
const IN_FLIGHT: usize = 16;
/// Folders of a Windows host one listing opens at once to tell what they are. Its server answers no
/// more past some 250 open at a time, and two transfers list 32 folders beside each other.
const OPEN_AT_ONCE: usize = 4;
/// Bytes read from the local disk at a time.
const LOCAL_CHUNK: usize = 64 * 1024;

/// What a stat says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FsStat {
    pub kind: Kind,
    /// 0 for anything but a file.
    pub size: u64,
    pub mtime_ms: Option<f64>,
    /// `& 0o7777`; `None` where it means nothing (Windows).
    pub mode: Option<u32>,
}

/// One folder's entries.
#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    /// The folder, normalized.
    pub path: String,
    pub entries: Vec<Entry>,
    /// More entries existed than asked for.
    pub truncated: bool,
    /// Names left out because they cannot be addressed.
    pub invalid: usize,
}

/// A file being read, chunk by chunk.
pub trait ReadFile: Send {
    /// The next bytes; `None` at the end.
    fn next_chunk(&mut self) -> Result<Option<Vec<u8>>>;
}

/// A file being written, from its start.
pub trait WriteFile: Send {
    fn write(&mut self, data: &[u8]) -> Result<()>;
    /// Everything written, and the modification time set to `mtime_ms` if given (on the open
    /// file: a read-only one could not be opened again for it): the stat of the OPEN file, taken
    /// before it is closed, so it names exactly what was written and not what another writer put
    /// there after.
    fn finish(self: Box<Self>, mtime_ms: Option<f64>) -> Result<FsStat>;
}

/// A side: this disk or a host.
pub trait Fs: Send + Sync {
    /// A host (POSIX paths), as opposed to this device.
    fn remote(&self) -> bool;
    /// This device runs Windows: its paths and its rules for names.
    fn windows(&self) -> bool;
    /// Two names that differ only in case are one file here (Windows, macOS).
    fn folds_case(&self) -> bool;

    /// A host that runs Windows (its paths `/C:/…`): a name it gets must pass Windows' rules,
    /// or a `\` in it would be a separator there and lead out of the folder.
    fn windows_host(&self) -> bool {
        false
    }

    /// The way to this side is gone for good (a host's connection ended).
    fn closed(&self) -> bool {
        false
    }

    /// At most `limit` entries of folder `dir`.
    fn list(&self, dir: &str, limit: usize) -> Result<Listing>;
    /// Follows links; `None` when nothing is there (or a broken link).
    fn stat(&self, p: &str) -> Result<Option<FsStat>>;
    /// Never follows a link; `None` when nothing is there.
    fn lstat(&self, p: &str) -> Result<Option<FsStat>>;
    /// Where `p` really is, every link on the way followed. [`ErrorKind::NotFound`] when nothing is
    /// there; a host may also answer for a last part that is missing.
    fn realpath(&self, p: &str) -> Result<String>;
    fn mkdir(&self, p: &str) -> Result<()>;
    /// Fails with [`ErrorKind::Exists`] when anything is at `to`: the transfer engine relies on
    /// exactly that as its re-check before it puts a finished file in place, so the look at `to`
    /// belongs here, not only on the server.
    fn rename(&self, from: &str, to: &str) -> Result<()>;
    /// Moves `from` onto `to`, replacing a file (or the link itself) there, never a folder.
    fn rename_replacing(&self, from: &str, to: &str) -> Result<()>;
    fn unlink(&self, p: &str) -> Result<()>;
    fn rmdir(&self, p: &str) -> Result<()>;
    /// Whether the folder `p` went without a look into it, on a side that cannot say for sure of a
    /// folder that it is no link. `false`: something is in it, to be deleted first.
    fn went_unopened(&self, _p: &str) -> Result<bool> {
        Ok(false)
    }
    fn chmod(&self, p: &str, mode: u32) -> Result<()>;
    /// An empty file; fails when anything is there already.
    fn create_file(&self, p: &str) -> Result<()>;
    fn home(&self) -> Result<String>;
    fn open_read(&self, p: &str) -> Result<Box<dyn ReadFile>>;
    /// Creates or truncates `p`. A file it creates gets permission bits `mode` (narrowed further
    /// by the side's umask) from its first moment; `None` leaves them to the side.
    fn create(&self, p: &str, mode: Option<u32>) -> Result<Box<dyn WriteFile>>;
    /// [`Fs::create`], but only where nothing is: fails when anything is at `p`, a link (even a
    /// dangling one) included, which is then neither followed nor truncated (`O_EXCL`).
    fn create_new(&self, p: &str, mode: Option<u32>) -> Result<Box<dyn WriteFile>>;
    fn normalize(&self, p: &str) -> String;

    fn style(&self) -> PathStyle {
        path_style(!self.remote(), self.windows())
    }

    fn join(&self, dir: &str, name: &str) -> String {
        join_path(self.style(), dir, name)
    }

    fn parent(&self, p: &str) -> String {
        parent_path(self.style(), &self.normalize(p))
    }

    fn basename(&self, p: &str) -> String {
        base_name(self.style(), p).to_string()
    }

    /// Creates or truncates `p` with `data`; the stat of what was written.
    fn write_file_stat(&self, p: &str, data: &[u8]) -> Result<FsStat> {
        let mut file = self.create(p, None)?;
        file.write(data)?;
        file.finish(None)
    }
}

/// May `name` become one path segment on `fs`? This device's rules, a POSIX host's (only what
/// stops a segment from being one), or a Windows host's (Windows' own: a `\` there is a separator,
/// a `:` a stream).
pub fn name_allowed(fs: &dyn Fs, name: &str) -> bool {
    use trunkr_core::sftp::{safe_local_name, safe_remote_name};
    match (fs.remote(), fs.windows_host()) {
        (true, true) => safe_local_name(name, true),
        (true, false) => safe_remote_name(name),
        (false, _) => safe_local_name(name, fs.windows()),
    }
}

/// Is `child` the same as, or inside, `parent` on `fs`? Case-insensitive where the disk is.
pub fn is_inside(fs: &dyn Fs, child: &str, parent: &str, allow_equal: bool) -> bool {
    let fold = |p: String| if fs.folds_case() { p.to_lowercase() } else { p };
    let (c, p) = (fold(fs.normalize(child)), fold(fs.normalize(parent)));
    if c == p {
        return allow_equal;
    }
    let sep = if fs.style() == PathStyle::Windows { '\\' } else { '/' };
    let prefix = if p.ends_with(sep) { p } else { format!("{p}{sep}") };
    c.starts_with(&prefix)
}

/// Folders below one that a walk goes, deletes or copies: deeper is a server making a tree up.
pub const MAX_DEPTH: usize = 256;

/// Deletes `p` and, for a folder, everything in it, deepest first. Never follows a link: a link is
/// removed itself, whatever it points at (rule 1). Stops at the first failure, at [`MAX_DEPTH`],
/// or when `stop` says so. A walk of its own, not recursion: a server's tree has no bottom it must
/// respect.
///
/// What a folder's listing calls a file or a link is removed on the listing's word, one request
/// each: `unlink` never follows a link either, and fails on a folder put there meanwhile. Anything
/// else is looked at first: a server that sends no permissions makes a folder `Kind::Other`.
///
/// A folder is looked at again right before its entries are listed, and refused if it is no
/// longer a folder (swapped for a link meanwhile). That narrows the window between the look and
/// the listing, it does not close it: that would take handle-relative calls (`openat`), which SFTP
/// has none of. On a host the server is the authority over its own disk anyway; here it takes a
/// program with write access to that very folder. Where a server cannot tell a link to a folder from
/// one, it is asked to take it away as it is first ([`Fs::went_unopened`]).
pub fn remove_tree(fs: &dyn Fs, p: &str, stop: &dyn Fn() -> bool) -> Result<()> {
    let cancelled = || Error::new(ErrorKind::Failed, "Cancelled");
    // (path, depth, what its folder's listing called it, listed): a folder is visited twice, to
    // list it and, once empty, to remove it.
    let mut stack = vec![(p.to_string(), 0usize, None, false)];
    while let Some((path, depth, listed_as, listed)) = stack.pop() {
        if stop() {
            return Err(cancelled());
        }
        if listed {
            fs.rmdir(&path)?;
            continue;
        }
        if matches!(listed_as, Some(Kind::File | Kind::Link)) {
            match fs.unlink(&path) {
                Err(e) if e.kind == ErrorKind::NotFound => {} // gone meanwhile
                done => done?,
            }
            continue;
        }
        let Some(st) = fs.lstat(&path)? else { continue };
        if st.kind != Kind::Dir {
            fs.unlink(&path)?;
            continue;
        }
        if depth >= MAX_DEPTH {
            let message = format!("Folders nested too deep to delete: {path}");
            return Err(Error::new(ErrorKind::Failed, message));
        }
        if fs.lstat(&path)?.is_none_or(|s| s.kind != Kind::Dir) {
            let message = format!("Changed while it was deleted: {path}");
            return Err(Error::new(ErrorKind::Failed, message));
        }
        if fs.went_unopened(&path)? {
            continue;
        }
        let entries = fs.list(&path, usize::MAX)?.entries;
        stack.push((path.clone(), depth, None, true));
        for e in entries {
            stack.push((fs.join(&path, &e.name), depth + 1, Some(e.kind), false));
        }
    }
    Ok(())
}

fn kind_of_mode(mode: u32) -> Kind {
    match mode & 0o170000 {
        0o040000 => Kind::Dir,
        0o100000 => Kind::File,
        0o120000 => Kind::Link,
        _ => Kind::Other,
    }
}

fn time_of(ms: f64) -> SystemTime {
    if ms >= 0.0 {
        UNIX_EPOCH + Duration::from_secs_f64(ms / 1000.0)
    } else {
        UNIX_EPOCH - Duration::from_secs_f64(-ms / 1000.0)
    }
}

fn ms_of(t: SystemTime) -> Option<f64> {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => Some(d.as_secs_f64() * 1000.0),
        Err(e) => Some(-e.duration().as_secs_f64() * 1000.0),
    }
}

// ---- this device ---------------------------------------------------------------------------------

/// This device's disk. On Windows the empty path is a virtual root listing the drives, so "Up"
/// from `C:\` has somewhere to go.
pub struct LocalFs {
    windows: bool,
}

// Not derivable: the default is `cfg!(windows)`, which a derive would make `false` everywhere.
#[allow(clippy::derivable_impls)]
impl Default for LocalFs {
    fn default() -> Self {
        LocalFs { windows: cfg!(windows) }
    }
}

fn local_error(e: std::io::Error, p: &str) -> Error {
    use std::io::ErrorKind as Io;
    match e.kind() {
        Io::NotFound => Error::new(ErrorKind::NotFound, format!("No such file or folder: {p}")),
        Io::PermissionDenied => {
            Error::new(ErrorKind::Permission, format!("Permission denied: {p}"))
        }
        Io::AlreadyExists => Error::new(ErrorKind::Exists, format!("Already exists: {p}")),
        Io::DirectoryNotEmpty => {
            Error::new(ErrorKind::NotEmpty, format!("Folder is not empty: {p}"))
        }
        _ => Error::new(ErrorKind::Failed, format!("{e}: {p}")),
    }
}

/// `from` to `to` in one step, refused with `AlreadyExists` when anything is at `to` (the disk's
/// plain rename replaces a file there). A disk that cannot do that (Linux: some network and FUSE
/// file systems; other Unixes) gets the plain rename after a look: two steps there, so a name
/// taken in between is written over. NOT closed on those.
#[cfg(target_os = "linux")]
fn rename_no_replace(from: &str, to: &str) -> std::io::Result<()> {
    let (a, b) = (c_path(from)?, c_path(to)?);
    let (cwd, flags) = (libc::AT_FDCWD, libc::RENAME_NOREPLACE);
    // SAFETY: two NUL-terminated paths that live across the call.
    if unsafe { libc::renameat2(cwd, a.as_ptr(), cwd, b.as_ptr(), flags) } == 0 {
        return Ok(());
    }
    match std::io::Error::last_os_error() {
        e if matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS)) => {
            rename_after_look(from, to)
        }
        e => Err(e),
    }
}

#[cfg(target_vendor = "apple")]
fn rename_no_replace(from: &str, to: &str) -> std::io::Result<()> {
    let (a, b) = (c_path(from)?, c_path(to)?);
    // SAFETY: two NUL-terminated paths that live across the call.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) } == 0 {
        return Ok(());
    }
    match std::io::Error::last_os_error() {
        e if matches!(e.raw_os_error(), Some(libc::ENOTSUP | libc::EINVAL)) => {
            rename_after_look(from, to)
        }
        e => Err(e),
    }
}

#[cfg(windows)]
fn rename_no_replace(from: &str, to: &str) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let (a, b) = (wide_verbatim(from), wide_verbatim(to));
    // No MOVEFILE_REPLACE_EXISTING: a taken name fails with ERROR_ALREADY_EXISTS. No
    // MOVEFILE_COPY_ALLOWED: a part file is next to its destination, never on another drive.
    // SAFETY: two NUL-terminated UTF-16 paths that live across the call.
    if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), 0) } != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple", windows)))]
fn rename_no_replace(from: &str, to: &str) -> std::io::Result<()> {
    rename_after_look(from, to)
}

/// A junction or a symlink to a folder (whether that folder is there or not): Windows removes
/// that as a folder, not as a file.
#[cfg(windows)]
fn is_folder_link(meta: &fs::Metadata) -> bool {
    std::os::windows::fs::FileTypeExt::is_symlink_dir(&meta.file_type())
}

#[cfg(not(windows))]
fn is_folder_link(_: &fs::Metadata) -> bool {
    false
}

/// The two-step fallback of [`rename_no_replace`].
#[cfg(unix)]
fn rename_after_look(from: &str, to: &str) -> std::io::Result<()> {
    match fs::symlink_metadata(to) {
        Ok(_) => Err(std::io::ErrorKind::AlreadyExists.into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::rename(from, to),
        Err(e) => Err(e),
    }
}

#[cfg(unix)]
fn c_path(p: &str) -> std::io::Result<std::ffi::CString> {
    std::ffi::CString::new(p).map_err(|_| std::io::ErrorKind::InvalidInput.into())
}

/// `p` (absolute: a drive or a UNC path) as a `\\?\` path, as the standard library hands paths
/// to Windows: past MAX_PATH too. The lexical normalizing is what Windows would do to it.
#[cfg(windows)]
fn wide_verbatim(p: &str) -> Vec<u16> {
    let p = windows_normalize(p);
    let p = match p.strip_prefix("\\\\") {
        Some(unc) => format!("\\\\?\\UNC\\{unc}"),
        None => format!("\\\\?\\{p}"),
    };
    p.encode_utf16().chain(std::iter::once(0)).collect()
}

impl LocalFs {
    fn assert_abs(&self, p: &str) -> Result<()> {
        let invalid = || Error::new(ErrorKind::Invalid, format!("Not an absolute path: {p}"));
        if self.windows {
            if p.is_empty() {
                return Ok(());
            }
            // The device and literal namespaces (`\\?\`, `\\.\`): no view produces one, and they
            // reach things a file browser has no business with (a raw disk, a named pipe).
            let b = p.as_bytes();
            let device = b.len() >= 4
                && matches!(b[0], b'\\' | b'/')
                && matches!(b[1], b'\\' | b'/')
                && matches!(b[2], b'?' | b'.')
                && matches!(b[3], b'\\' | b'/');
            if device {
                return Err(Error::new(ErrorKind::Invalid, format!("Not a file path: {p}")));
            }
            let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':';
            let drive = drive && matches!(b[2], b'\\' | b'/');
            let unc = p.starts_with("\\\\") || p.starts_with("//");
            return if drive || unc { Ok(()) } else { Err(invalid()) };
        }
        if p.starts_with('/') { Ok(()) } else { Err(invalid()) }
    }

    fn stat_of(&self, meta: &fs::Metadata) -> FsStat {
        let t = meta.file_type();
        let kind = if t.is_symlink() {
            Kind::Link
        } else if t.is_dir() {
            Kind::Dir
        } else if t.is_file() {
            Kind::File
        } else {
            Kind::Other
        };
        FsStat {
            kind,
            size: if kind == Kind::File { meta.len() } else { 0 },
            mtime_ms: meta.modified().ok().and_then(ms_of),
            mode: self.mode_of(meta),
        }
    }

    #[cfg(unix)]
    fn mode_of(&self, meta: &fs::Metadata) -> Option<u32> {
        use std::os::unix::fs::MetadataExt;
        Some(meta.mode() & 0o7777)
    }

    /// Windows reports synthetic bits that say nothing about its ACLs.
    #[cfg(not(unix))]
    fn mode_of(&self, _: &fs::Metadata) -> Option<u32> {
        None
    }

    fn drives(&self) -> Listing {
        let entries = (b'A'..=b'Z')
            .map(|c| format!("{}:\\", c as char))
            .filter(|root| Path::new(root).exists())
            .map(|name| Entry {
                name,
                kind: Kind::Dir,
                link_to: None,
                size: 0,
                mtime_ms: None,
                mode: None,
            })
            .collect();
        Listing { path: String::new(), entries, truncated: false, invalid: 0 }
    }
}

/// A Windows path with `.` and `..` resolved and `/` turned into `\`, lexically; `..` never climbs
/// above the drive or share. A bare `C:` is the drive's root here (to Windows it is the drive's
/// current folder, which a typed path never means).
fn windows_normalize(p: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    let p = p.replace('/', "\\");
    let (prefix, rest) = if let Some(unc) = p.strip_prefix("\\\\") {
        // `\\server\share` is the root of a UNC path.
        let mut parts = unc.splitn(3, '\\');
        let server = parts.next().unwrap_or_default();
        let share = parts.next().unwrap_or_default();
        (format!("\\\\{server}\\{share}"), parts.next().unwrap_or_default().to_string())
    } else if p.len() >= 2 && p.as_bytes()[1] == b':' {
        (p[..2].to_ascii_uppercase(), p[2..].to_string())
    } else {
        (String::new(), p)
    };
    let mut out: Vec<&str> = Vec::new();
    for seg in rest.split('\\') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    let tail = out.join("\\");
    if prefix.ends_with(':') && tail.is_empty() {
        return format!("{prefix}\\");
    }
    if tail.is_empty() { prefix } else { format!("{prefix}\\{tail}") }
}

struct LocalRead(File);

impl ReadFile for LocalRead {
    fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        let mut buf = vec![0; LOCAL_CHUNK];
        loop {
            match self.0.read(&mut buf) {
                Ok(0) => return Ok(None),
                Ok(n) => {
                    buf.truncate(n);
                    return Ok(Some(buf));
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(local_error(e, "")),
            }
        }
    }
}

struct LocalWrite {
    file: File,
    path: String,
    fs: LocalFs,
}

impl WriteFile for LocalWrite {
    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.file.write_all(data).map_err(|e| local_error(e, &self.path))
    }

    fn finish(mut self: Box<Self>, mtime_ms: Option<f64>) -> Result<FsStat> {
        self.file.flush().map_err(|e| local_error(e, &self.path))?;
        if let Some(ms) = mtime_ms {
            // Best effort: the bytes are what counts.
            let _ = self.file.set_modified(time_of(ms));
        }
        let meta = self.file.metadata().map_err(|e| local_error(e, &self.path))?;
        Ok(self.fs.stat_of(&meta))
    }
}

impl Fs for LocalFs {
    fn remote(&self) -> bool {
        false
    }

    /// On this device a save cut short leaves the file as it was where that can be (#861,
    /// [`file_save`]). Through a link, as on a host, what it leads to is written in place.
    fn write_file_stat(&self, p: &str, data: &[u8]) -> Result<FsStat> {
        self.assert_abs(p)?;
        if fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) {
            let mut file = self.create(p, None)?;
            file.write(data)?;
            return file.finish(None);
        }
        // Whether the version there may go was asked before.
        match file_save::save(Path::new(p), data, || true) {
            Ok(meta) => Ok(self.stat_of(&meta)),
            Err(Unsaved::Untouched(e) | Unsaved::Cut(e)) => Err(local_error(e, p)),
            Err(Unsaved::Changed) => Err(local_error(std::io::ErrorKind::ResourceBusy.into(), p)),
        }
    }

    fn windows(&self) -> bool {
        self.windows
    }

    fn folds_case(&self) -> bool {
        self.windows || cfg!(target_os = "macos")
    }

    fn list(&self, dir: &str, limit: usize) -> Result<Listing> {
        if self.windows && dir.is_empty() {
            return Ok(self.drives());
        }
        self.assert_abs(dir)?;
        let path = self.normalize(dir);
        let read = fs::read_dir(&path).map_err(|e| local_error(e, &path))?;
        let (mut entries, mut invalid, mut truncated) = (Vec::new(), 0, false);
        // Where the folder really is, asked once and only for a link in it.
        let mut real = None;
        for (seen, item) in read.enumerate() {
            if seen >= MAX_FOLDER_ENTRIES {
                let message = format!("The folder has too many entries: {path}");
                return Err(Error::new(ErrorKind::Failed, message));
            }
            let Ok(item) = item else { continue };
            // A name this side cannot write back as it is would become another file's.
            let Ok(name) = item.file_name().into_string() else {
                invalid += 1;
                continue;
            };
            if entries.len() >= limit {
                truncated = true;
                break;
            }
            // Gone between the listing and the look: left out.
            let Ok(meta) = fs::symlink_metadata(item.path()) else { continue };
            let st = self.stat_of(&meta);
            let mut entry = Entry {
                name,
                kind: st.kind,
                link_to: None,
                size: st.size,
                mtime_ms: st.mtime_ms,
                mode: st.mode,
            };
            if st.kind == Kind::Link {
                let real = real.get_or_insert_with(|| {
                    fs::canonicalize(&path).unwrap_or_else(|_| PathBuf::from(&path))
                });
                // A share is not looked at before the user goes there: the link itself says whether
                // it is one to a folder.
                let away = leads_to_a_share(real, Path::new(&entry.name));
                entry.link_to = Some(if away {
                    if is_folder_link(&meta) { LinkTo::Dir } else { LinkTo::File }
                } else {
                    match fs::metadata(item.path()) {
                        Ok(t) if t.is_dir() => LinkTo::Dir,
                        Ok(t) => {
                            entry.size = t.len();
                            LinkTo::File
                        }
                        Err(_) => LinkTo::Broken,
                    }
                });
            }
            entries.push(entry);
        }
        Ok(Listing { path, entries, truncated, invalid })
    }

    fn stat(&self, p: &str) -> Result<Option<FsStat>> {
        self.assert_abs(p)?;
        match fs::metadata(p) {
            Ok(meta) => Ok(Some(self.stat_of(&meta))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(local_error(e, p)),
        }
    }

    fn lstat(&self, p: &str) -> Result<Option<FsStat>> {
        self.assert_abs(p)?;
        match fs::symlink_metadata(p) {
            Ok(meta) => Ok(Some(self.stat_of(&meta))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(local_error(e, p)),
        }
    }

    fn realpath(&self, p: &str) -> Result<String> {
        self.assert_abs(p)?;
        let real = fs::canonicalize(p).map_err(|e| local_error(e, p))?;
        let not_utf8 = |_| Error::new(ErrorKind::Invalid, format!("Not a UTF-8 path: {p}"));
        let real = real.into_os_string().into_string().map_err(not_utf8)?;
        // Windows answers in its literal namespace, which nothing else here speaks.
        Ok(match (real.strip_prefix(r"\\?\UNC\"), real.strip_prefix(r"\\?\")) {
            (Some(share), _) if self.windows => format!(r"\\{share}"),
            (_, Some(drive)) if self.windows => drive.to_owned(),
            _ => real,
        })
    }

    fn mkdir(&self, p: &str) -> Result<()> {
        self.assert_abs(p)?;
        fs::create_dir(p).map_err(|e| local_error(e, p))
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.assert_abs(from)?;
        self.assert_abs(to)?;
        // The disk's rename silently REPLACES a file; the host's refuses, and a move that
        // overwrote here but not there would be two different products. A case-only rename finds
        // the SAME file at `to` on a case-insensitive disk: that is the user renaming. Only when it
        // really is that file: a case-sensitive folder can hold `readme` and `README` as two.
        let case_only = self.folds_case() && from != to && from.to_lowercase() == to.to_lowercase();
        let same = case_only
            && matches!((fs::canonicalize(from), fs::canonicalize(to)), (Ok(a), Ok(b)) if a == b);
        if same {
            return fs::rename(from, to).map_err(|e| local_error(e, from));
        }
        if self.lstat(to)?.is_some() {
            return Err(Error::new(ErrorKind::Exists, format!("Already exists: {to}")));
        }
        // The look above is only for a clear answer: a shell or an editor can take the name
        // between it and the rename, so the rename itself refuses a taken name, in one step.
        rename_no_replace(from, to).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => local_error(e, to),
            _ => local_error(e, from),
        })
    }

    fn rename_replacing(&self, from: &str, to: &str) -> Result<()> {
        self.assert_abs(from)?;
        self.assert_abs(to)?;
        if self.lstat(to)?.is_some_and(|s| s.kind == Kind::Dir) {
            return Err(Error::new(ErrorKind::Exists, format!("A folder is in the way: {to}")));
        }
        // The bytes reach the disk before the rename can (#861): a power loss may otherwise keep
        // the rename and lose them, the user's old file gone and the new one empty.
        OpenOptions::new()
            .write(true)
            .open(from)
            .and_then(|f| f.sync_all())
            .map_err(|e| local_error(e, from))?;
        // Replaces a file or a link AT `to` in one step, never writing through the link.
        fs::rename(from, to).map_err(|e| local_error(e, to))?;
        // Best effort, and nothing on Windows (a folder does not open as a file): the rename too.
        if let Some(dir) = Path::new(to).parent()
            && let Ok(d) = File::open(dir)
        {
            let _ = d.sync_all();
        }
        Ok(())
    }

    fn unlink(&self, p: &str) -> Result<()> {
        self.assert_abs(p)?;
        // A link to a folder is a directory entry on Windows: removed as one, never followed.
        // Told by the link itself, so one whose folder is gone (or offline) is removed too.
        let dir_link = fs::symlink_metadata(p).is_ok_and(|m| is_folder_link(&m));
        let removed = if dir_link { fs::remove_dir(p) } else { fs::remove_file(p) };
        removed.map_err(|e| local_error(e, p))
    }

    fn rmdir(&self, p: &str) -> Result<()> {
        self.assert_abs(p)?;
        fs::remove_dir(p).map_err(|e| local_error(e, p))
    }

    #[cfg(unix)]
    fn chmod(&self, p: &str, mode: u32) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        self.assert_abs(p)?;
        fs::set_permissions(p, fs::Permissions::from_mode(mode & 0o7777))
            .map_err(|e| local_error(e, p))
    }

    /// Windows keeps its permissions in ACLs, which a mode cannot say.
    #[cfg(not(unix))]
    fn chmod(&self, p: &str, _: u32) -> Result<()> {
        self.assert_abs(p)
    }

    fn create_file(&self, p: &str) -> Result<()> {
        self.assert_abs(p)?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(p)
            .map(drop)
            .map_err(|e| local_error(e, p))
    }

    fn home(&self) -> Result<String> {
        trunkr_config::paths::home_dir()
            .and_then(|home| home.into_os_string().into_string().ok())
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "No home folder"))
    }

    fn open_read(&self, p: &str) -> Result<Box<dyn ReadFile>> {
        self.assert_abs(p)?;
        Ok(Box::new(LocalRead(File::open(p).map_err(|e| local_error(e, p))?)))
    }

    fn create(&self, p: &str, mode: Option<u32>) -> Result<Box<dyn WriteFile>> {
        self.open_write(p, mode, false)
    }

    fn create_new(&self, p: &str, mode: Option<u32>) -> Result<Box<dyn WriteFile>> {
        self.open_write(p, mode, true)
    }

    fn normalize(&self, p: &str) -> String {
        if self.windows { windows_normalize(p) } else { posix_normalize(p) }
    }
}

impl LocalFs {
    fn open_write(&self, p: &str, mode: Option<u32>, new: bool) -> Result<Box<dyn WriteFile>> {
        self.assert_abs(p)?;
        let mut options = OpenOptions::new();
        // `create_new` is `O_CREAT | O_EXCL` (`CREATE_NEW` on Windows): it never follows a link.
        options.write(true).create_new(new).create(true).truncate(!new);
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(mode & 0o777);
        }
        #[cfg(not(unix))]
        let _ = mode;
        let file = options.open(p).map_err(|e| local_error(e, p))?;
        Ok(Box::new(LocalWrite {
            file,
            path: p.to_string(),
            fs: LocalFs { windows: self.windows },
        }))
    }
}

// ---- a host ---------------------------------------------------------------------------------------

/// An open SFTP session. Paths are POSIX, normalized lexically (the server resolves links).
#[derive(Clone)]
pub struct RemoteFs {
    session: Session,
    windows_host: bool,
}

/// A home folder as a Windows OpenSSH server names it: `/C:/Users/me`.
pub fn windows_home(home: &str) -> bool {
    let b = home.as_bytes();
    b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':'
}

impl RemoteFs {
    /// A host whose kind is not known: POSIX names (the tests' `sftp-server` on this device).
    pub fn new(session: Session) -> RemoteFs {
        RemoteFs { session, windows_host: false }
    }

    /// A host told apart by its home folder (`realpath(".")`): one that answers `/C:/…` runs
    /// Windows, and gets Windows' rules for the names it is sent.
    pub fn with_home(session: Session, home: &str) -> RemoteFs {
        RemoteFs { session, windows_host: windows_home(home) }
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    fn assert_abs(&self, p: &str) -> Result<()> {
        if p.starts_with('/') {
            Ok(())
        } else {
            Err(Error::new(ErrorKind::Invalid, format!("Not an absolute path: {p}")))
        }
    }

    /// A request about `p` alone, its reply still to come.
    fn ask(&self, what: u8, p: &str) -> Result<Ticket> {
        self.session.send(|id| wire::Packet::request(what, id).str(p).finish())
    }

    /// Which of `folders` on a Windows host are links to a folder, which rule 1 takes for the links
    /// they are, and to what. Each comes with the time it was listed or looked at with.
    ///
    /// The server calls a junction a folder. Asked for its target it gives none for a plain folder
    /// ("Failure"), and cannot put into words that of a junction ("Bad message"), nor that of a folder
    /// kept in a cloud (OneDrive's), which is no link. Those two differ in their times: opened, a
    /// junction has that of the folder it leads to, any other folder still its own. Where that tells
    /// nothing it stays a folder here, and [`Fs::went_unopened`] keeps a delete out of it.
    fn folder_links(&self, folders: &[(String, Option<u32>)]) -> Result<Vec<Option<LinkTo>>> {
        use wire::{Packet, Reply, fxp, status};
        let mut links = vec![None; folders.len()];
        let mut unclear = Vec::new();
        let asks: Vec<_> = folders.iter().map(|(p, _)| self.ask(fxp::READLINK, p)).collect();
        for (i, ask) in asks.into_iter().enumerate() {
            match ask?.wait()? {
                Reply::Name { .. } => links[i] = Some(LinkTo::Dir),
                Reply::Status { code: status::BAD_MESSAGE, .. } => unclear.push(i),
                _ => {}
            }
        }
        for some in unclear.chunks(OPEN_AT_ONCE) {
            let open = |p: &str| {
                let read = |id| Packet::request(fxp::OPEN, id).str(p).u32(wire::open::READ);
                self.session.send(|id| read(id).attrs(&Attrs::default()).finish())
            };
            let opened: Vec<_> = some.iter().map(|&i| (i, open(&folders[i].0))).collect();
            let mut looks = Vec::new();
            for (i, opened) in opened {
                match opened?.wait()? {
                    Reply::Handle { handle, .. } => {
                        let on = |what: u8| {
                            self.session
                                .send(|id| Packet::request(what, id).bytes(&handle).finish())
                        };
                        let (there, close) = (on(fxp::FSTAT), on(fxp::CLOSE));
                        // Its own time once more, after the other: a folder may change meanwhile.
                        looks.push((i, there, close, self.ask(fxp::LSTAT, &folders[i].0)));
                    }
                    Reply::Status { code: status::NO_SUCH_FILE, .. } => {
                        links[i] = Some(LinkTo::Broken);
                    }
                    _ => {}
                }
            }
            let time = |look: Result<Ticket>| -> Result<Option<u32>> {
                match look?.wait()? {
                    Reply::Attrs { attrs, .. } => Ok(mtime(&attrs)),
                    _ => Ok(None),
                }
            };
            for (i, there, close, own) in looks {
                let (there, own) = (time(there)?, time(own)?);
                close?.wait()?;
                if own == folders[i].1 && own.is_some() && there.is_some() && there != own {
                    links[i] = Some(LinkTo::Dir);
                }
            }
        }
        Ok(links)
    }
}

fn mtime(a: &Attrs) -> Option<u32> {
    a.atime_mtime.map(|(_, m)| m)
}

fn remote_stat(a: &Attrs) -> FsStat {
    let mode = a.permissions.unwrap_or(0);
    let kind = if a.permissions.is_some() { kind_of_mode(mode) } else { Kind::Other };
    FsStat {
        kind,
        size: if kind == Kind::File { a.size.unwrap_or(0) } else { 0 },
        mtime_ms: a.atime_mtime.map(|(_, m)| f64::from(m) * 1000.0),
        mode: a.permissions.map(|m| m & 0o7777),
    }
}

/// `None` for a path that is not there, the error for anything else.
fn absent(r: Result<Attrs>) -> Result<Option<FsStat>> {
    match r {
        Ok(a) => Ok(Some(remote_stat(&a))),
        Err(e) if e.kind == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// A name a server sent that cannot become a path segment at all.
fn unaddressable(name: &str) -> bool {
    name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0'])
}

struct RemoteRead {
    session: Session,
    handle: Vec<u8>,
    /// The next offset to ask for.
    next: u64,
    in_flight: VecDeque<(u64, Ticket)>,
    eof: bool,
}

impl RemoteRead {
    fn fill(&mut self) -> Result<()> {
        while !self.eof && self.in_flight.len() < IN_FLIGHT {
            let ticket = self.session.send_read(&self.handle, self.next, wire::CHUNK as u32)?;
            self.in_flight.push_back((self.next, ticket));
            self.next += wire::CHUNK as u64;
        }
        Ok(())
    }
}

impl ReadFile for RemoteRead {
    fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        self.fill()?;
        let Some((offset, ticket)) = self.in_flight.pop_front() else { return Ok(None) };
        let Some(mut data) = session::read_reply(ticket.wait()?)? else {
            // The end: whatever else is in flight lies past it.
            self.eof = true;
            self.in_flight.clear();
            return Ok(None);
        };
        // A short answer before the end: the rest of this range is asked for again, in order, or
        // the file would come out with a hole.
        let want = wire::CHUNK as u64;
        while (data.len() as u64) < want {
            let at = offset + data.len() as u64;
            let left = (want - data.len() as u64) as u32;
            let more = self.session.send_read(&self.handle, at, left)?.wait()?;
            match session::read_reply(more)? {
                Some(more) if !more.is_empty() => data.extend(more),
                _ => {
                    self.eof = true;
                    self.in_flight.clear();
                    break;
                }
            }
        }
        // A reply longer than asked for: the rest is not this range's (the next one is asked for
        // on its own), and a server would put it in twice.
        data.truncate(wire::CHUNK);
        Ok(Some(data))
    }
}

impl Drop for RemoteRead {
    fn drop(&mut self) {
        // The replies still in flight are dropped with their tickets.
        let _ = self.session.close(&self.handle);
    }
}

struct RemoteWrite {
    session: Session,
    handle: Option<Vec<u8>>,
    offset: u64,
    in_flight: VecDeque<Ticket>,
    path: String,
}

impl RemoteWrite {
    fn settle(&mut self, keep: usize) -> Result<()> {
        while self.in_flight.len() > keep {
            let ticket = self.in_flight.pop_front().expect("in flight");
            session::expect_ok(ticket.wait()?).map_err(|e| with_path(e, &self.path))?;
        }
        Ok(())
    }
}

fn with_path(e: Error, path: &str) -> Error {
    if e.kind == ErrorKind::Disconnected || e.message.contains(path) {
        e
    } else {
        Error::new(e.kind, format!("{}: {path}", e.message))
    }
}

impl WriteFile for RemoteWrite {
    fn write(&mut self, data: &[u8]) -> Result<()> {
        let handle = self.handle.clone().expect("open");
        for chunk in data.chunks(wire::CHUNK) {
            self.settle(IN_FLIGHT - 1)?;
            self.in_flight.push_back(self.session.send_write(&handle, self.offset, chunk)?);
            self.offset += chunk.len() as u64;
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>, mtime_ms: Option<f64>) -> Result<FsStat> {
        self.settle(0)?;
        let handle = self.handle.take().expect("open");
        if let Some(ms) = mtime_ms {
            let secs = (ms / 1000.0).clamp(0.0, f64::from(u32::MAX)) as u32;
            let attrs = Attrs { atime_mtime: Some((secs, secs)), ..Attrs::default() };
            // Best effort: a server that refuses it still has the bytes.
            let _ = self.session.fsetstat(&handle, &attrs);
        }
        let stat = self.session.fstat(&handle).map(|a| remote_stat(&a));
        let closed = self.session.close(&handle);
        let stat = stat?;
        closed.map_err(|e| with_path(e, &self.path))?;
        Ok(stat)
    }
}

impl Drop for RemoteWrite {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = self.session.close(&handle);
        }
    }
}

impl Fs for RemoteFs {
    fn remote(&self) -> bool {
        true
    }

    fn windows(&self) -> bool {
        false
    }

    fn folds_case(&self) -> bool {
        // NTFS behind a Windows server folds case like this side's own disk would.
        self.windows_host
    }

    fn windows_host(&self) -> bool {
        self.windows_host
    }

    fn closed(&self) -> bool {
        self.session.closed().is_some()
    }

    fn list(&self, dir: &str, limit: usize) -> Result<Listing> {
        self.assert_abs(dir)?;
        let path = self.normalize(dir);
        let (mut invalid, mut seen, mut bytes) = (0, 0usize, 0usize);
        let mut kept = Vec::new();
        let mut truncated = false;
        // Taken one at a time and no further than needed: the server decides how many it sends.
        self.session.list_each(&path, |n| {
            seen += 1;
            if seen > MAX_FOLDER_ENTRIES || bytes > MAX_LISTING_BYTES {
                return false;
            }
            if n.filename.len() > MAX_NAME_BYTES {
                invalid += 1;
                return true;
            }
            let name = String::from_utf8(n.filename);
            let Ok(name) = name.as_ref().map(String::as_str) else {
                invalid += 1;
                return true;
            };
            if unaddressable(name) {
                // `.` and `..` come from most servers and are no finding; anything else is.
                if name != "." && name != ".." {
                    invalid += 1;
                }
                return true;
            }
            if kept.len() == limit {
                truncated = true;
                return false;
            }
            bytes += name.len();
            kept.push((name.to_string(), n.attrs));
            true
        })?;
        if seen > MAX_FOLDER_ENTRIES || bytes > MAX_LISTING_BYTES {
            let message = format!("The folder has too many entries: {path}");
            return Err(Error::new(ErrorKind::Failed, message));
        }
        // The links' targets, asked for all at once: one round trip, not one per link.
        let mut asks = Vec::new();
        for (i, (name, attrs)) in kept.iter().enumerate() {
            if remote_stat(attrs).kind == Kind::Link {
                asks.push((i, self.ask(wire::fxp::STAT, &self.join(&path, name))));
            }
        }
        let mut entries: Vec<Entry> = kept
            .iter()
            .map(|(name, attrs)| {
                let st = remote_stat(attrs);
                Entry {
                    name: name.clone(),
                    kind: st.kind,
                    link_to: None,
                    size: st.size,
                    mtime_ms: st.mtime_ms,
                    mode: st.mode,
                }
            })
            .collect();
        for (i, ticket) in asks {
            // A connection that is gone fails the listing at once, not once per link.
            let reply = match ticket.and_then(Ticket::wait) {
                Err(e) if e.kind == ErrorKind::Disconnected => return Err(e),
                reply => reply.ok(),
            };
            let target = reply.and_then(|reply| match reply {
                wire::Reply::Attrs { attrs, .. } => Some(remote_stat(&attrs)),
                _ => None,
            });
            entries[i].link_to = Some(match target {
                Some(t) if t.kind == Kind::Dir => LinkTo::Dir,
                Some(t) => {
                    entries[i].size = t.size;
                    LinkTo::File
                }
                None => LinkTo::Broken,
            });
        }
        // Which of a Windows host's folders are none. No other host is asked.
        let folder = |attrs: &Attrs| self.windows_host && remote_stat(attrs).kind == Kind::Dir;
        let (at, folders): (Vec<usize>, Vec<_>) = kept
            .iter()
            .enumerate()
            .filter(|(_, (_, attrs))| folder(attrs))
            .map(|(i, (name, attrs))| (i, (self.join(&path, name), mtime(attrs))))
            .unzip();
        for (i, to) in at.into_iter().zip(self.folder_links(&folders)?) {
            if to.is_some() {
                (entries[i].kind, entries[i].link_to) = (Kind::Link, to);
            }
        }
        Ok(Listing { path, entries, truncated, invalid })
    }

    fn stat(&self, p: &str) -> Result<Option<FsStat>> {
        self.assert_abs(p)?;
        absent(self.session.stat(p))
    }

    fn lstat(&self, p: &str) -> Result<Option<FsStat>> {
        self.assert_abs(p)?;
        let attrs = match self.session.lstat(p) {
            Err(e) if e.kind == ErrorKind::NotFound => return Ok(None),
            attrs => attrs?,
        };
        let mut st = remote_stat(&attrs);
        if self.windows_host
            && st.kind == Kind::Dir
            && self.folder_links(&[(p.to_owned(), mtime(&attrs))])?[0].is_some()
        {
            st.kind = Kind::Link;
        }
        Ok(Some(st))
    }

    fn realpath(&self, p: &str) -> Result<String> {
        self.assert_abs(p)?;
        self.session.realpath(p)
    }

    fn mkdir(&self, p: &str) -> Result<()> {
        self.assert_abs(p)?;
        match self.session.mkdir(p) {
            Ok(()) => Ok(()),
            // OpenSSH says only "Failure" for a name that is taken.
            Err(e)
                if e.kind != ErrorKind::Disconnected && self.lstat(p).ok().flatten().is_some() =>
            {
                Err(Error::new(ErrorKind::Exists, format!("Already exists: {p}")))
            }
            Err(e) => Err(e),
        }
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.assert_abs(from)?;
        self.assert_abs(to)?;
        if self.lstat(to)?.is_some() {
            return Err(Error::new(ErrorKind::Exists, format!("Already exists: {to}")));
        }
        self.session.rename(from, to)
    }

    fn rename_replacing(&self, from: &str, to: &str) -> Result<()> {
        self.assert_abs(from)?;
        self.assert_abs(to)?;
        let existing = self.lstat(to)?;
        if existing.is_some_and(|s| s.kind == Kind::Dir) {
            return Err(Error::new(ErrorKind::Exists, format!("A folder is in the way: {to}")));
        }
        if existing.is_none() {
            return self.rename(from, to);
        }
        // OpenSSH's posix-rename replaces in one step. A failure of it is the failure: only a
        // server WITHOUT it gets the two-step way, the old file removed first.
        if self.session.has_extension("posix-rename@openssh.com") {
            match self.session.posix_rename(from, to) {
                Err(e) if e.kind == ErrorKind::Unsupported => {}
                done => return done,
            }
        }
        self.unlink(to)?;
        // The old file is gone now: if the new one cannot take its name, it stays where it is
        // (`from`) and the error says so. The caller must not remove it, or both are lost.
        self.session.rename(from, to).map_err(|e| {
            let message = format!("The old file was removed; the new one is kept as {from}");
            Error::new(
                if e.kind == ErrorKind::Disconnected { e.kind } else { ErrorKind::Failed },
                message,
            )
        })
    }

    fn unlink(&self, p: &str) -> Result<()> {
        self.assert_abs(p)?;
        self.session.remove(p).or_else(|e| {
            // Windows removes a link to a folder as a folder: the link alone, never what is in there.
            let link = self.windows_host
                && e.kind != ErrorKind::Disconnected
                && self.lstat(p)?.is_some_and(|st| st.kind == Kind::Link);
            if link { self.session.rmdir(p).map_err(|_| e) } else { Err(e) }
        })
    }

    fn rmdir(&self, p: &str) -> Result<()> {
        self.assert_abs(p)?;
        self.session.rmdir(p).map_err(|e| {
            // A folder with something in it: the server only says "Failure". The look reads at
            // most `.`, `..` and one more: a hostile server may never send the listing's end.
            let (mut full, mut seen) = (false, 0);
            if e.kind == ErrorKind::Failed {
                let _ = self.session.list_each(p, |n| {
                    seen += 1;
                    full = n.filename != b"." && n.filename != b"..";
                    !full && seen < 3
                });
            }
            if full {
                Error::new(ErrorKind::NotEmpty, format!("Folder is not empty: {p}"))
            } else {
                e
            }
        })
    }

    /// A Windows host takes a junction away as a folder, whatever is in the one it leads to, and never
    /// that one, or says why not. Only of a folder with something in it does it say "Failure".
    fn went_unopened(&self, p: &str) -> Result<bool> {
        use wire::{Reply, status};
        self.assert_abs(p)?;
        if !self.windows_host {
            return Ok(false);
        }
        match self.ask(wire::fxp::RMDIR, p)?.wait()? {
            Reply::Status { code: status::FAILURE, .. } => Ok(false),
            reply => session::expect_ok(reply).map(|()| true).map_err(|e| with_path(e, p)),
        }
    }

    fn chmod(&self, p: &str, mode: u32) -> Result<()> {
        self.assert_abs(p)?;
        let attrs = Attrs { permissions: Some(mode & 0o7777), ..Attrs::default() };
        self.session.setstat(p, &attrs)
    }

    fn create_file(&self, p: &str) -> Result<()> {
        self.assert_abs(p)?;
        let flags = wire::open::WRITE | wire::open::CREAT | wire::open::EXCL;
        match self.session.open(p, flags, &Attrs::default()) {
            Ok(handle) => self.session.close(&handle),
            Err(e)
                if e.kind != ErrorKind::Disconnected && self.lstat(p).ok().flatten().is_some() =>
            {
                Err(Error::new(ErrorKind::Exists, format!("Already exists: {p}")))
            }
            Err(e) => Err(e),
        }
    }

    fn home(&self) -> Result<String> {
        self.session.realpath(".")
    }

    fn open_read(&self, p: &str) -> Result<Box<dyn ReadFile>> {
        self.assert_abs(p)?;
        let handle = self.session.open(p, wire::open::READ, &Attrs::default())?;
        Ok(Box::new(RemoteRead {
            session: self.session.clone(),
            handle,
            next: 0,
            in_flight: VecDeque::new(),
            eof: false,
        }))
    }

    fn create(&self, p: &str, mode: Option<u32>) -> Result<Box<dyn WriteFile>> {
        self.open_write(p, mode, wire::open::TRUNC)
    }

    fn create_new(&self, p: &str, mode: Option<u32>) -> Result<Box<dyn WriteFile>> {
        // OpenSSH's server opens with `O_EXCL` for it.
        self.open_write(p, mode, wire::open::EXCL)
    }

    fn normalize(&self, p: &str) -> String {
        posix_normalize(p)
    }
}

impl RemoteFs {
    fn open_write(&self, p: &str, mode: Option<u32>, flag: u32) -> Result<Box<dyn WriteFile>> {
        self.assert_abs(p)?;
        let flags = wire::open::WRITE | wire::open::CREAT | flag;
        let attrs = Attrs { permissions: mode.map(|m| m & 0o777), ..Attrs::default() };
        let handle = self.session.open(p, flags, &attrs)?;
        Ok(Box::new(RemoteWrite {
            session: self.session.clone(),
            handle: Some(handle),
            offset: 0,
            in_flight: VecDeque::new(),
            path: p.to_string(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part_files(dir: &Path) -> Vec<String> {
        let names = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name());
        names.map(|n| n.to_string_lossy().into_owned()).filter(|n| n.contains("part")).collect()
    }

    #[test]
    fn a_save_on_this_device_never_writes_the_old_file_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("notes.txt");
        fs::write(&p, "old").unwrap();
        let local = LocalFs::default();
        let st = local.write_file_stat(&p.to_string_lossy(), b"new text").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "new text");
        assert_eq!(st.size, 8);
        // The stamp is the file's now: the next save does not take it for another writer's.
        assert_eq!(st.mtime_ms, local.stat_of(&fs::metadata(&p).unwrap()).mtime_ms);
        assert!(part_files(dir.path()).is_empty(), "no part file left");
        // A new file is written the same way.
        let fresh = dir.path().join("fresh.txt");
        local.write_file_stat(&fresh.to_string_lossy(), b"x").unwrap();
        assert_eq!(fs::read_to_string(&fresh).unwrap(), "x");
    }

    #[cfg(unix)]
    #[test]
    fn a_save_that_fails_midway_leaves_the_file_as_it_was() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("notes.txt");
        fs::write(&p, "old").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o640)).unwrap();
        // A reader holding the old file sees it whole: no byte of it was written over.
        let mut held = File::open(&p).unwrap();
        let local = LocalFs::default();
        local.write_file_stat(&p.to_string_lossy(), b"new").unwrap();
        let mut was = String::new();
        held.read_to_string(&mut was).unwrap();
        assert_eq!(was, "old");
        let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640, "the old file's permissions kept");
    }

    #[cfg(unix)]
    #[test]
    fn a_writable_file_in_a_folder_the_user_may_not_write_to_still_saves() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let ro = dir.path().join("ro");
        fs::create_dir(&ro).unwrap();
        let q = ro.join("f.txt");
        fs::write(&q, "before").unwrap();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o500)).unwrap();
        let saved = LocalFs::default().write_file_stat(&q.to_string_lossy(), b"after");
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o700)).unwrap();
        // No part file beside it: written in place, as before #861.
        saved.unwrap();
        assert_eq!(fs::read_to_string(&q).unwrap(), "after");
        assert!(part_files(&ro).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_save_names_the_file_not_its_part_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("locked.txt");
        fs::write(&p, "before").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o444)).unwrap();
        // Root may write a read-only file: then there is no refusal to look at.
        if fs::OpenOptions::new().write(true).open(&p).is_ok() {
            return;
        }
        // #868: the folder is the user's, so a rename could replace it.
        let e = LocalFs::default().write_file_stat(&p.to_string_lossy(), b"after").unwrap_err();
        assert!(e.message.contains("locked.txt") && !e.message.contains("part"), "{e}");
        assert_eq!(fs::read_to_string(&p).unwrap(), "before");
        assert!(part_files(dir.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_with_two_names_stays_one_file() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.conf"), dir.path().join("b.conf"));
        fs::write(&a, "old").unwrap();
        fs::hard_link(&a, &b).unwrap();
        LocalFs::default().write_file_stat(&a.to_string_lossy(), b"new").unwrap();
        assert_eq!(fs::read_to_string(&b).unwrap(), "new");
        assert_eq!(fs::metadata(&a).unwrap().ino(), fs::metadata(&b).unwrap().ino());
    }

    #[cfg(windows)]
    #[test]
    fn a_hidden_file_stays_hidden() {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("hidden.txt");
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .attributes(FILE_ATTRIBUTE_HIDDEN)
            .open(&p)
            .unwrap();
        f.write_all(b"old").unwrap();
        drop(f);
        LocalFs::default().write_file_stat(&p.to_string_lossy(), b"new").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "new");
        assert_ne!(fs::metadata(&p).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN, 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_save_through_a_link_keeps_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.txt");
        let link = dir.path().join("link.txt");
        fs::write(&real, "old").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        LocalFs::default().write_file_stat(&link.to_string_lossy(), b"new").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "new");
    }

    #[test]
    fn the_no_replace_rename_refuses_a_taken_name_by_itself() {
        // Called without the look in front of it: what a name taken between that look and the
        // rename meets. A file and a folder at the name both stay as they are.
        let dir = tempfile::tempdir().unwrap();
        let at = |n: &str| dir.path().join(n).to_string_lossy().into_owned();
        fs::write(at("part"), "new").unwrap();
        fs::write(at("theirs"), "theirs").unwrap();
        fs::create_dir(at("folder")).unwrap();
        for taken in ["theirs", "folder"] {
            let err = rename_no_replace(&at("part"), &at(taken)).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "{taken}: {err}");
        }
        assert_eq!(fs::read_to_string(at("theirs")).unwrap(), "theirs");
        assert!(fs::metadata(at("folder")).unwrap().is_dir());
        rename_no_replace(&at("part"), &at("free")).unwrap();
        assert_eq!(fs::read_to_string(at("free")).unwrap(), "new");
        assert!(fs::symlink_metadata(at("part")).is_err());
        // A folder moves the same way.
        fs::create_dir(at("sub")).unwrap();
        rename_no_replace(&at("sub"), &at("moved")).unwrap();
        assert!(fs::metadata(at("moved")).unwrap().is_dir());
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_whose_folder_is_gone_is_deleted_as_a_link() {
        // A junction needs no privilege (a folder symlink does): made by cmd's mklink.
        let dir = tempfile::tempdir().unwrap();
        let at = |n: &str| dir.path().join(n).to_string_lossy().into_owned();
        fs::create_dir(at("target")).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &at("link"), &at("target")])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        fs::remove_dir(at("target")).unwrap();
        assert!(fs::metadata(at("link")).is_err(), "the junction should dangle");
        LocalFs::default().unlink(&at("link")).unwrap();
        assert!(fs::symlink_metadata(at("link")).is_err(), "the junction is still there");
    }

    #[test]
    fn local_rename_answers_a_taken_name_with_exists_naming_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let at = |n: &str| dir.path().join(n).to_string_lossy().into_owned();
        fs::write(at("a"), "a").unwrap();
        fs::write(at("b"), "b").unwrap();
        let err = LocalFs::default().rename(&at("a"), &at("b")).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Exists);
        assert!(err.message.ends_with(&at("b")), "{}", err.message);
        assert_eq!(fs::read_to_string(at("b")).unwrap(), "b");
    }

    #[test]
    fn a_new_file_never_opens_what_is_already_there() {
        // A part file's name taken by a file, or planted as a link (live or dangling): refused,
        // the file keeps its bytes and the link's target is never made or written.
        let dir = tempfile::tempdir().unwrap();
        let at = |n: &str| dir.path().join(n).to_string_lossy().into_owned();
        fs::write(at("taken"), "theirs").unwrap();
        let local = LocalFs::default();
        assert!(local.create_new(&at("taken"), None).is_err());
        assert_eq!(fs::read_to_string(at("taken")).unwrap(), "theirs");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(at("taken"), at("live")).unwrap();
            std::os::unix::fs::symlink(at("nowhere"), at("dangling")).unwrap();
            assert!(local.create_new(&at("live"), None).is_err());
            assert!(local.create_new(&at("dangling"), None).is_err());
            assert_eq!(fs::read_to_string(at("taken")).unwrap(), "theirs");
            assert!(fs::symlink_metadata(at("nowhere")).is_err());
        }
        let mut fresh = local.create_new(&at("fresh"), None).unwrap();
        fresh.write(b"mine").unwrap();
        fresh.finish(None).unwrap();
        assert_eq!(fs::read_to_string(at("fresh")).unwrap(), "mine");
    }

    #[test]
    fn windows_paths_normalize_lexically() {
        let cases = [
            ("", ""),
            ("c:", "C:\\"),
            ("C:\\", "C:\\"),
            ("C:/Users/./me/../you/", "C:\\Users\\you"),
            ("C:\\..\\..", "C:\\"),
            ("\\\\srv\\share\\a\\..\\b", "\\\\srv\\share\\b"),
            ("\\\\srv\\share\\..", "\\\\srv\\share"),
        ];
        for (raw, want) in cases {
            assert_eq!(windows_normalize(raw), want, "{raw}");
        }
    }

    #[test]
    fn inside_is_by_whole_segments_and_folds_case_where_the_disk_does() {
        let local = LocalFs { windows: true };
        assert!(is_inside(&local, "C:\\a\\b", "c:\\A", false));
        assert!(!is_inside(&local, "C:\\ab", "C:\\a", true));
        assert!(!is_inside(&local, "C:\\a", "C:\\a", false));
        assert!(is_inside(&local, "C:\\a", "C:\\a", true));
        let posix = LocalFs { windows: false };
        assert!(is_inside(&posix, "/a/b", "/a", false));
        assert!(!is_inside(&posix, "/A/b", "/a", false) || posix.folds_case());
    }

    #[test]
    fn a_device_path_is_refused_on_windows() {
        let local = LocalFs { windows: true };
        for p in ["\\\\?\\C:\\x", "\\\\.\\PhysicalDrive0", "//./pipe/x", "relative", "C:x"] {
            assert!(local.assert_abs(p).is_err(), "{p}");
        }
        for p in ["", "C:\\", "c:/x", "\\\\srv\\share\\x"] {
            assert!(local.assert_abs(p).is_ok(), "{p}");
        }
    }

    /// Says VERSION, takes INIT and the first READ (handle `h`: 9 and 26 bytes, so the READ is
    /// waited for before its reply), answers it with twice the bytes asked for, then waits.
    fn oversending_server() -> std::process::Child {
        use std::process::{Command, Stdio};
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("powershell");
            let script = "$i = [Console]::OpenStandardInput(); \
                $o = [Console]::OpenStandardOutput(); \
                $o.Write([byte[]](0,0,0,5,2,0,0,0,3), 0, 9); $o.Flush(); \
                $b = New-Object byte[] 35; $r = 0; \
                while ($r -lt 35) { \
                    $k = $i.Read($b, $r, 35 - $r); if ($k -le 0) { exit }; $r += $k }; \
                $o.Write([byte[]](0,1,0,9,103,0,0,0,1,0,1,0,0), 0, 13); \
                $o.Write((New-Object byte[] 65536), 0, 65536); $o.Flush(); Start-Sleep 30";
            c.args(["-NoProfile", "-NonInteractive", "-Command", script]);
            c
        } else {
            let mut c = Command::new("sh");
            let script = r"printf '\000\000\000\005\002\000\000\000\003'; \
                dd bs=1 count=35 of=/dev/null 2>/dev/null; \
                printf '\000\001\000\011\147\000\000\000\001\000\001\000\000'; \
                dd if=/dev/zero bs=65536 count=1 2>/dev/null; exec sleep 30";
            c.args(["-c", script]);
            c
        };
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.spawn().expect("a shell for the server")
    }

    #[test]
    fn a_read_reply_longer_than_asked_for_is_cut_to_its_range() {
        let session = Session::start(oversending_server()).unwrap();
        let mut read = RemoteRead {
            session: session.clone(),
            handle: b"h".to_vec(),
            next: 0,
            in_flight: VecDeque::new(),
            eof: false,
        };
        let chunk = read.next_chunk().unwrap().unwrap();
        assert_eq!(chunk.len(), wire::CHUNK);
        session.disconnect();
    }

    #[test]
    fn a_remote_mode_says_the_kind() {
        let a = |mode| Attrs { permissions: Some(mode), size: Some(5), ..Attrs::default() };
        assert_eq!(remote_stat(&a(0o100644)).kind, Kind::File);
        assert_eq!(remote_stat(&a(0o100644)).size, 5);
        assert_eq!(remote_stat(&a(0o040755)).kind, Kind::Dir);
        assert_eq!(remote_stat(&a(0o040755)).size, 0);
        assert_eq!(remote_stat(&a(0o120777)).kind, Kind::Link);
        assert_eq!(remote_stat(&a(0o140000)).kind, Kind::Other);
        assert_eq!(remote_stat(&a(0o104755)).mode, Some(0o4755));
        assert_eq!(remote_stat(&Attrs::default()).kind, Kind::Other);
    }
}
