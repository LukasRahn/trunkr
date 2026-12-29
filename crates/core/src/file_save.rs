//! A file saved so that its old text is not gone before the new one is whole: the bytes go to a
//! part file beside it, reach the disk and only then take its place, with the permissions, the
//! attributes and the creation time the file had. Where a new file would not be the same one to the
//! user ([`can_be_replaced`]), or the system refuses one there ([`is_refusal`]), the file itself is
//! written; only such a save can break off halfway, and it says so ([`Unsaved::Cut`]). On Windows a
//! file with extended attributes is written itself too, as no swap keeps them: WSL and Docker have its
//! Linux mode and owner there.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::names::PART_PREFIX;
use crate::workspace_files::on_disk;

/// Why [`save`] did not save.
#[derive(Debug)]
pub enum Unsaved {
    /// It is no longer the version to go over. Nothing was written.
    Changed,
    /// The file is as it was.
    Untouched(io::Error),
    /// Writing the file itself broke off: a part of the new text may be there, or all.
    Cut(io::Error),
}

/// Writes `bytes` to `path`, over what is there or as a new file, never through a link at its end.
/// `still` is asked last, right before the file changes: whether what is there may go. The metadata
/// is that of the very file written.
pub fn save(path: &Path, bytes: &[u8], still: impl Fn() -> bool) -> Result<Metadata, Unsaved> {
    save_by(path, &|file| file.write_all(bytes), &still)
}

type Fill<'a> = &'a dyn Fn(&mut File) -> io::Result<()>;

/// [`save`], with `fill` writing the text: a test breaks it off.
fn save_by(path: &Path, fill: Fill, still: &dyn Fn() -> bool) -> Result<Metadata, Unsaved> {
    let path = &std::path::absolute(path).map(|p| on_disk(&p)).map_err(Unsaved::Untouched)?;
    let old = match fs::symlink_metadata(path) {
        Ok(old) if can_be_replaced(path, &old) => Some(old),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        _ => return in_place(path, fill, still),
    };
    beside(path, old.as_ref(), fill, still).unwrap_or_else(|| in_place(path, fill, still))
}

/// Whether a new file in `old`'s place is still that file to the user: a plain one with one name
/// and nothing attached that would stay behind. And whether they may write it: a rename asks for no
/// leave (a `0444` file in their own folder), so the write in place refuses that one as ever.
fn can_be_replaced(path: &Path, old: &Metadata) -> bool {
    let mut open = OpenOptions::new();
    // Windows tells what is attached to a file only to one who reads it too.
    open.read(cfg!(windows)).write(true);
    old.is_file() && open.open(path).is_ok_and(|file| is_plain(&file))
}

/// The new text in a file of its own, then in `path`'s place. `None`: that is refused, and nothing
/// changed.
fn beside(
    path: &Path,
    old: Option<&Metadata>,
    fill: Fill,
    still: &dyn Fn() -> bool,
) -> Option<Result<Metadata, Unsaved>> {
    let failed = |e| if is_refusal(&e) { None } else { Some(Err(Unsaved::Untouched(e))) };
    let (part, mut file) = match new_part(path, old) {
        Ok(made) => made,
        Err(e) => return failed(e),
    };
    let done = if old.is_some_and(|old| !same_owner(&file, old)) {
        None
    } else {
        match fill(&mut file).and_then(|()| finish(file, &part, old)) {
            // A disk without room for it says so here, before the old text goes.
            Err(e) => Some(Err(Unsaved::Untouched(e))),
            Ok(_) if !still() => Some(Err(Unsaved::Changed)),
            Ok(file) => match swap(&part, path, old.is_some()) {
                // From the file itself, and only now: the swap may give it another time, and a look
                // at the path could take another writer's version for ours.
                Ok(()) => return Some(file.metadata().map_err(Unsaved::Cut)),
                Err(_) if old.is_some() && is_gone(path) && !is_gone(&part) => {
                    let name = part.file_name().unwrap_or_default().to_string_lossy();
                    let why = format!("The old file is gone, the new text is in {name}");
                    return Some(Err(Unsaved::Cut(io::Error::other(why))));
                }
                Err(e) => failed(e),
            },
        }
    };
    let _ = fs::remove_file(&part);
    done
}

/// A new file beside `path`, no more open to others than `old` is.
fn new_part(path: &Path, old: Option<&Metadata>) -> io::Result<(PathBuf, File)> {
    let mut random = [0u8; 8];
    getrandom::getrandom(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
    let part = path.with_file_name(format!("{PART_PREFIX}{:016x}", u64::from_ne_bytes(random)));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(old) = old {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        options.mode(old.mode() & 0o777);
    }
    #[cfg(not(unix))]
    let _ = old;
    let file = options.open(&part)?;
    Ok((part, file))
}

/// Gives `file`, which is `part`, what `old` has and a new file does not, then waits for its bytes to
/// reach the disk: a power loss may otherwise keep the rename and lose them (#861). What comes back
/// knows the file whatever it is called.
fn finish(file: File, part: &Path, old: Option<&Metadata>) -> io::Result<File> {
    #[cfg(unix)]
    if let Some(old) = old {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // The umask may have narrowed them.
        file.set_permissions(fs::Permissions::from_mode(old.mode() & 0o7777))?;
    }
    #[cfg(target_vendor = "apple")]
    if let Some(created) = old.and_then(|old| old.created().ok()) {
        use std::os::darwin::fs::FileTimesExt;
        // Best effort: the bytes are what counts.
        let _ = file.set_times(fs::FileTimes::new().set_created(created));
    }
    // Windows carries them over in the swap itself.
    #[cfg(not(unix))]
    let _ = old;
    match file.sync_all() {
        // A disk that knows no such wait.
        Err(e) if matches!(e.kind(), io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported) => {}
        done => done?,
    }
    let_go(file, part)
}

#[cfg(not(windows))]
fn let_go(file: File, _part: &Path) -> io::Result<File> {
    Ok(file)
}

/// Windows swaps in no file that somebody still has open to write, this save included. A look at its
/// attributes is in nobody's way.
#[cfg(windows)]
fn let_go(file: File, part: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;
    let look = OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).open(part)?;
    drop(file);
    Ok(look)
}

/// `part` in `path`'s place, in one step.
#[cfg(not(windows))]
fn swap(part: &Path, path: &Path, _over: bool) -> io::Result<()> {
    fs::rename(part, path)?;
    // Best effort: the rename itself reaches the disk too.
    if let Some(dir) = path.parent()
        && let Ok(dir) = File::open(dir)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// `part` in `path`'s place. `ReplaceFileW` keeps what a rename would drop there: the file's own
/// rights, its attributes, its creation time and its further streams (not its owner: that is who saves
/// it). It takes more than one step: another program may find no file there for a moment, but never
/// half a text, and both are whole on the disk until the new one is in place.
#[cfg(windows)]
fn swap(part: &Path, path: &Path, over: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    if !over {
        return fs::rename(part, path);
    }
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (to, from) = (wide(path), wide(part));
    // SAFETY: two NUL-terminated UTF-16 paths that live across the call; the rest is left out.
    if unsafe { ReplaceFileW(to.as_ptr(), from.as_ptr(), null(), 0, null(), null()) } != 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    // It can stop with the old file gone and the new one still beside it.
    if is_gone(path) && fs::rename(part, path).is_ok() { Ok(()) } else { Err(e) }
}

/// `path` itself written over, or made.
fn in_place(path: &Path, fill: Fill, still: &dyn Fn() -> bool) -> Result<Metadata, Unsaved> {
    if !still() {
        return Err(Unsaved::Changed);
    }
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    // A link put there since the caller's look may lead anywhere, so it is never followed (#159).
    // Windows has no such flag for a file to be cut: a link there is looked for.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
    #[cfg(windows)]
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(Unsaved::Untouched(io::ErrorKind::PermissionDenied.into()));
    }
    let mut file = options.open(path).map_err(Unsaved::Untouched)?;
    fill(&mut file).and_then(|()| file.metadata()).map_err(Unsaved::Cut)
}

fn is_gone(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

/// The system takes no new file beside the old one or none in its place: a folder the user may not
/// write to, a program that holds the file, a file mounted on its own, a disk that cannot swap two.
/// Writing the file itself may still be allowed.
fn is_refusal(e: &io::Error) -> bool {
    use io::ErrorKind as Kind;
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            ERROR_CALL_NOT_IMPLEMENTED, ERROR_EAS_NOT_SUPPORTED, ERROR_INVALID_FUNCTION,
            ERROR_INVALID_LEVEL, ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
            ERROR_SHARING_VIOLATION, ERROR_UNABLE_TO_MOVE_REPLACEMENT,
            ERROR_UNABLE_TO_REMOVE_REPLACED,
        };
        let refused = [
            ERROR_SHARING_VIOLATION,
            ERROR_UNABLE_TO_REMOVE_REPLACED,
            ERROR_UNABLE_TO_MOVE_REPLACEMENT,
            // What disks and servers say that know no such call, or not all that it carries over.
            ERROR_CALL_NOT_IMPLEMENTED,
            ERROR_EAS_NOT_SUPPORTED,
            ERROR_INVALID_FUNCTION,
            ERROR_INVALID_LEVEL,
            ERROR_INVALID_NAME,
            ERROR_INVALID_PARAMETER,
            ERROR_NOT_SUPPORTED,
        ];
        if e.raw_os_error().is_some_and(|code| refused.contains(&(code as u32))) {
            return true;
        }
    }
    matches!(
        e.kind(),
        Kind::PermissionDenied
            | Kind::ReadOnlyFilesystem
            | Kind::ResourceBusy
            | Kind::CrossesDevices
            | Kind::Unsupported
    )
}

/// Whether the file has one name only, as a new one would part it from its other names, and no
/// extended attribute that would stay behind. What else is attached to it goes along ([`swap`]).
#[cfg(windows)]
fn is_plain(file: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    // SAFETY: a plain-data struct the call fills, and a handle that lives through the call.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let asked = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0;
    asked && info.nNumberOfLinks <= 1 && extended(file).is_some_and(|list| !holds_more(&list))
}

/// The extended attributes of `file` as Windows lists them, one behind the other: 4 bytes for where
/// the next one starts (0: the last), one of flags, one for the length of the name, two for that of the
/// value, the name, a NUL, the value. Empty on a disk that keeps none; `None`: more than fit.
#[cfg(windows)]
fn extended(file: &File) -> Option<Vec<u8>> {
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null;
    use windows_sys::Wdk::Storage::FileSystem::NtQueryEaFile;
    use windows_sys::Win32::Foundation::{
        STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL, STATUS_SUCCESS,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
    const ROOM: usize = 1 << 16;
    #[repr(align(4))]
    struct List([u8; ROOM]);
    let mut list = List([0; ROOM]);
    let (handle, to) = (file.as_raw_handle(), list.0.as_mut_ptr().cast());
    // SAFETY: a plain-data struct the call fills.
    let mut told: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: an open file, and a buffer of the size given; all of them are asked for, from the first.
    let status =
        unsafe { NtQueryEaFile(handle, &mut told, to, ROOM as u32, 0, null(), 0, null(), 1) };
    match status {
        STATUS_SUCCESS => list.0.get(..told.Information).map(<[u8]>::to_vec),
        STATUS_BUFFER_OVERFLOW | STATUS_BUFFER_TOO_SMALL => None,
        _ => Some(Vec::new()),
    }
}

/// Whether the `list` of [`extended`] names one that a write in place would keep. What Windows found in
/// a file (its virus and signature checks) goes with every change of the text, and is on many a file.
#[cfg(windows)]
fn holds_more(mut list: &[u8]) -> bool {
    while let [a, b, c, d, _, length, _, _, rest @ ..] = list {
        if !rest[..rest.len().min(usize::from(*length))].starts_with(b"$KERNEL.PURGE.") {
            return true;
        }
        match u32::from_ne_bytes([*a, *b, *c, *d]) {
            0 => return false,
            next => list = list.get(next as usize..).unwrap_or_default(),
        }
    }
    false
}

/// Whether the file has one name only and nothing attached that a new one would not have: Finder's
/// tags, a rights list of its own on Linux. What the system puts on every file by itself is nothing.
// shortcut: a rights list on macOS (`chmod +a`) is not looked at.
#[cfg(any(target_os = "linux", target_vendor = "apple"))]
fn is_plain(file: &File) -> bool {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    const BY_ITSELF: [&[u8]; 2] = [b"security.selinux", b"com.apple.provenance"];
    let mut names = [0u8; 4096];
    let (fd, at) = (file.as_raw_fd(), names.as_mut_ptr().cast());
    // SAFETY: an open file, and a buffer of the length given.
    #[cfg(target_vendor = "apple")]
    let len = unsafe { libc::flistxattr(fd, at, names.len(), 0) };
    #[cfg(not(target_vendor = "apple"))]
    let len = unsafe { libc::flistxattr(fd, at, names.len()) };
    let plain = match usize::try_from(len) {
        Ok(len) => {
            let mut names = names[..len].split(|b| *b == 0).filter(|name| !name.is_empty());
            names.all(|name| BY_ITSELF.contains(&name))
        }
        // More names than fit; any other answer is of a disk that keeps none.
        Err(_) => io::Error::last_os_error().raw_os_error() != Some(libc::ERANGE),
    };
    plain && file.metadata().is_ok_and(|m| m.nlink() == 1)
}

#[cfg(all(unix, not(any(target_os = "linux", target_vendor = "apple"))))]
fn is_plain(file: &File) -> bool {
    file.metadata().is_ok_and(|m| std::os::unix::fs::MetadataExt::nlink(&m) == 1)
}

/// Whether the part file has `old`'s owner and group: in its place it would hand the file to the
/// user who saves it (and their group), away from whoever shared it.
#[cfg(unix)]
fn same_owner(part: &File, old: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    part.metadata().is_ok_and(|new| (new.uid(), new.gid()) == (old.uid(), old.gid()))
}

#[cfg(not(unix))]
fn same_owner(_: &File, _: &Metadata) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with `notes.txt` in it, which holds "old text".
    fn notes() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        fs::write(&path, "old text").unwrap();
        (dir, path)
    }

    fn text(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    fn names(dir: &tempfile::TempDir) -> Vec<String> {
        let entries = fs::read_dir(dir.path()).unwrap();
        let mut names: Vec<String> =
            entries.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// The disk is full after the first few bytes.
    fn broken_off(file: &mut File) -> io::Result<()> {
        file.write_all(b"new")?;
        Err(io::ErrorKind::StorageFull.into())
    }

    #[test]
    fn a_save_that_breaks_off_leaves_the_old_text_whole() {
        let (dir, path) = notes();
        let e = save_by(&path, &broken_off, &|| true).unwrap_err();
        assert!(matches!(&e, Unsaved::Untouched(e) if e.kind() == io::ErrorKind::StorageFull));
        assert_eq!(text(&path), "old text");
        assert_eq!(names(&dir), ["notes.txt"], "no part file left");
        // Nor is there half a new file.
        let new = dir.path().join("new.txt");
        assert!(matches!(save_by(&new, &broken_off, &|| true), Err(Unsaved::Untouched(_))));
        assert_eq!(names(&dir), ["notes.txt"]);
    }

    #[test]
    fn a_save_puts_the_new_text_in_the_old_ones_place() {
        let (dir, path) = notes();
        let meta = save(&path, b"new", || true).unwrap();
        assert_eq!(text(&path), "new");
        let now = fs::metadata(&path).unwrap();
        assert_eq!((meta.len(), meta.modified().unwrap()), (3, now.modified().unwrap()));
        save(&dir.path().join("new.txt"), b"x", || true).unwrap();
        assert_eq!(names(&dir), ["new.txt", "notes.txt"]);
    }

    /// The old file is not written: it goes as a whole once the new one is whole. Whoever has it
    /// open reads on in the old text.
    #[test]
    fn a_save_writes_the_new_text_beside_the_old_one_only() {
        let (dir, path) = notes();
        let mut old = File::open(&path).unwrap();
        let written = std::cell::Cell::new(0);
        let fill = |file: &mut File| {
            written.set(written.get() + 1);
            file.write_all(b"new")
        };
        save_by(&path, &fill, &|| true).unwrap();
        assert_eq!((written.get(), text(&path)), (1, "new".into()));
        assert_eq!(io::read_to_string(&mut old).unwrap(), "old text");
        assert_eq!(names(&dir), ["notes.txt"]);
    }

    #[test]
    fn a_swap_that_fails_leaves_the_old_text_whole() {
        let (dir, path) = notes();
        assert!(swap(&dir.path().join("nothing"), &path, true).is_err());
        assert_eq!((text(&path), names(&dir)), ("old text".into(), vec!["notes.txt".to_owned()]));
    }

    #[test]
    fn a_file_that_changed_meanwhile_stays_as_it_is() {
        let (dir, path) = notes();
        assert!(matches!(save(&path, b"new", || false), Err(Unsaved::Changed)));
        assert_eq!((text(&path), names(&dir)), ("old text".into(), vec!["notes.txt".to_owned()]));
    }

    #[test]
    fn a_file_with_two_names_stays_one_and_says_when_it_was_cut() {
        let (dir, path) = notes();
        let other = dir.path().join("other.txt");
        fs::hard_link(&path, &other).unwrap();
        save(&path, b"both", || true).unwrap();
        assert_eq!(text(&other), "both");
        assert!(matches!(save(&path, b"x", || false), Err(Unsaved::Changed)));
        assert_eq!(text(&other), "both");
        assert!(matches!(save_by(&path, &broken_off, &|| true), Err(Unsaved::Cut(_))));
        assert_eq!(text(&other), "new", "as far as it came");
        assert_eq!(names(&dir), ["notes.txt", "other.txt"]);
    }

    #[cfg(windows)]
    #[test]
    fn a_saved_file_keeps_its_rights_attributes_streams_and_creation_time() {
        use std::os::windows::fs::MetadataExt;
        use std::process::Command;
        let (dir, path) = notes();
        let stream = dir.path().join("notes.txt:origin");
        fs::write(&stream, "from the web").unwrap();
        let run = |program: &str, args: &[&str]| {
            let out = Command::new(program).args(args).arg(&path).output().unwrap();
            assert!(out.status.success(), "{program}: {out:?}");
        };
        let rights = || {
            let out = Command::new("icacls").arg(&path).output().unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        // Everyone may read it: a right no file of this folder has by itself.
        let everyone = Command::new("icacls").arg(&path).args(["/grant", "*S-1-1-0:(R)"]).output();
        assert!(everyone.unwrap().status.success());
        run("attrib", &["+h", "+s"]);
        let (was, had) = (fs::metadata(&path).unwrap(), rights());
        let mut old = File::open(&path).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let meta = save(&path, b"new", || true).unwrap();
        let now = fs::metadata(&path).unwrap();
        assert_eq!(text(&path), "new");
        assert_eq!(io::read_to_string(&mut old).unwrap(), "old text", "another file now");
        assert_eq!(rights(), had);
        assert_eq!(now.file_attributes(), was.file_attributes());
        assert_eq!(now.creation_time(), was.creation_time());
        assert_eq!(text(&stream), "from the web");
        assert_eq!(meta.modified().unwrap(), now.modified().unwrap(), "the next save's version");
        assert_eq!(names(&dir), ["notes.txt"]);
    }

    /// Extended attributes of these names as Windows lists them, with "mode" in each.
    #[cfg(windows)]
    fn list_of(names: &[&str]) -> Vec<u8> {
        let mut list = Vec::new();
        for (at, name) in names.iter().enumerate() {
            let mut one = [&[0, name.len() as u8, 4, 0], name.as_bytes(), b"\0mode"].concat();
            one.resize(one.len().next_multiple_of(4), 0);
            let next = if at + 1 < names.len() { one.len() as u32 + 4 } else { 0 };
            list.extend(next.to_ne_bytes().into_iter().chain(one));
        }
        list
    }

    /// WSL and Docker keep a file's Linux mode and owner there.
    #[cfg(windows)]
    #[test]
    fn a_saved_file_keeps_its_linux_mode() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Wdk::Storage::FileSystem::NtSetEaFile;
        let (dir, path) = notes();
        let kept = || extended(&File::open(&path).unwrap()).unwrap();
        assert_eq!(kept(), b"");
        let (list, file) = (list_of(&["$LXMOD"]), OpenOptions::new().write(true).open(&path));
        // SAFETY: a plain-data struct, an open file, and a list of the length given.
        let set = unsafe {
            let (mut told, handle) = (std::mem::zeroed(), file.as_ref().unwrap().as_raw_handle());
            NtSetEaFile(handle, &mut told, list.as_ptr().cast(), list.len() as u32)
        };
        drop(file);
        let had = kept();
        if set != 0 {
            return; // A disk that keeps no such thing.
        }
        assert!(had.ends_with(b"$LXMOD\0mode"), "{had:?}");
        save(&path, b"new", || true).unwrap();
        assert_eq!((text(&path), kept()), ("new".into(), had));
        assert_eq!(names(&dir), ["notes.txt"]);
    }

    /// Windows' own are on many a file a download or git made: no reason to write over it.
    #[cfg(windows)]
    #[test]
    fn what_windows_notes_on_a_file_does_not_count_as_attached() {
        let of_windows = ["$KERNEL.PURGE.NLLAV", "$KERNEL.PURGE.ESBCACHE"];
        assert!(!holds_more(&list_of(&[])) && !holds_more(&list_of(&of_windows)));
        for one in ["$LXMOD", "$LXUID", "USER.TAG", "$KERNEL.SMARTLOCKER.ORIGINCLAIM"] {
            assert!(holds_more(&list_of(&[one])), "{one}");
            assert!(holds_more(&list_of(&[of_windows[0], one, of_windows[1]])), "{one} among them");
        }
    }

    /// Nothing may take the name of a file another program holds, but its text may be written.
    #[cfg(windows)]
    #[test]
    fn a_file_another_program_holds_is_written_itself() {
        use std::os::windows::fs::OpenOptionsExt;
        let (dir, path) = notes();
        // Shared for reading and writing, not for a delete.
        let held = OpenOptions::new().read(true).share_mode(3).open(&path).unwrap();
        save(&path, b"new", || true).unwrap();
        drop(held);
        assert_eq!((text(&path), names(&dir)), ("new".into(), vec!["notes.txt".to_owned()]));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_of_another_owner_is_not_handed_to_the_saver() {
        let (_dir, path) = notes();
        let file = File::open(&path).unwrap();
        let own = file.metadata().unwrap();
        assert!(same_owner(&file, &own));
        // root's, unless the test runs as root.
        if std::os::unix::fs::MetadataExt::uid(&own) != 0 {
            assert!(!same_owner(&file, &fs::symlink_metadata("/").unwrap()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_put_there_meanwhile_is_not_written_through() {
        let (dir, path) = notes();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(save(&link, b"new", || true).is_err());
        assert_eq!(text(&path), "old text");
    }

    /// A tag the user gave the file is on it after the save too.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_saved_file_keeps_what_is_attached_to_it() {
        let (_dir, path) = notes();
        let name = c"user.tag";
        let at = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: two NUL-terminated strings and a value of the length given.
        let tagged =
            unsafe { libc::setxattr(at.as_ptr(), name.as_ptr(), b"red".as_ptr().cast(), 3, 0) };
        if tagged != 0 {
            return; // A disk that keeps no such thing.
        }
        save(&path, b"new", || true).unwrap();
        let mut value = [0u8; 8];
        // SAFETY: two NUL-terminated strings and a buffer of the length given.
        let len = unsafe {
            libc::getxattr(at.as_ptr(), name.as_ptr(), value.as_mut_ptr().cast(), value.len())
        };
        assert_eq!((text(&path).as_str(), len, &value[..3]), ("new", 3, &b"red"[..]));
    }
}
