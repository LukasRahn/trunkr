//! The number Windows gives a folder on its drive. It stays when the folder is renamed or moved there, and
//! no other folder gets it after that one is gone: so a folder that went elsewhere can be found, whatever
//! it is called by now, without a search. Only on drives that keep such numbers for good, which a stick's
//! FAT and a share do not. Elsewhere than on Windows a folder has no number to find it by.

use std::path::{Path, PathBuf};

/// A folder, whatever it is called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FolderId {
    /// The drive's.
    drive: u64,
    folder: u128,
}

impl FolderId {
    /// As it is kept: "1a2b-3c4d".
    pub fn to_text(self) -> String {
        format!("{:x}-{:x}", self.drive, self.folder)
    }

    pub fn from_text(text: &str) -> Option<FolderId> {
        let (drive, folder) = text.split_once('-')?;
        let plain = |part: &str| !part.starts_with('+');
        Some(FolderId {
            drive: u64::from_str_radix(drive, 16).ok().filter(|_| plain(drive))?,
            folder: u128::from_str_radix(folder, 16).ok().filter(|_| plain(folder))?,
        })
    }

    /// The number of `folder`. `None`: there is no folder, only a link to one, or its drive keeps none.
    /// Looks at the disk: never on the UI's thread, and never at a path on a network.
    #[cfg(not(windows))]
    pub fn of(_: &Path) -> Option<FolderId> {
        None
    }

    /// Where the folder is now, which was at `was`. `None`: it is not on this computer any more, or it lies
    /// in the recycle bin. As [`Self::of`].
    #[cfg(not(windows))]
    pub fn find(self, _was: &Path) -> Option<PathBuf> {
        None
    }

    #[cfg(windows)]
    pub fn of(folder: &Path) -> Option<FolderId> {
        sys::id_of(folder)
    }

    #[cfg(windows)]
    pub fn find(self, was: &Path) -> Option<PathBuf> {
        sys::find(self, was)
    }
}

#[cfg(windows)]
mod sys {
    use std::fs::{File, OpenOptions};
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::path::{Component, Path, PathBuf, Prefix};
    use std::ptr;

    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        ExtendedFileIdType, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_128, FILE_ID_DESCRIPTOR,
        FILE_ID_DESCRIPTOR_0, FILE_ID_INFO, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FileIdInfo,
        GetDriveTypeW, GetFileInformationByHandleEx, GetFinalPathNameByHandleW, GetLogicalDrives,
        GetVolumeInformationByHandleW, OpenFileById,
    };

    use super::FolderId;

    /// What `GetDriveTypeW` says of a disk that is built in, and of one behind a network.
    const FIXED: u32 = 3;
    const REMOTE: u32 = 4;
    /// Others may do with it what they want meanwhile, rename it too.
    const SHARE_ALL: u32 = 7;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// Asks for nothing anybody could be in the way of.
    fn open(path: &Path) -> Option<File> {
        let mut open = OpenOptions::new();
        open.access_mode(FILE_READ_ATTRIBUTES).share_mode(SHARE_ALL);
        open.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
        open.open(path).ok()
    }

    /// "E:\\" of a path on a drive with a letter.
    fn root_of(path: &Path) -> Option<String> {
        let Component::Prefix(prefix) = path.components().next()? else { return None };
        match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                Some(format!("{}:\\", char::from(letter)))
            }
            _ => None,
        }
    }

    fn kind_of(root: &str) -> u32 {
        // SAFETY: a text that ends in a zero.
        unsafe { GetDriveTypeW(wide(root).as_ptr()) }
    }

    /// Whether the numbers on the drive of `file` are for good.
    fn keeps_numbers(file: &File) -> bool {
        let mut name = [0u16; 32];
        // SAFETY: an open file, as many writable units as are named, and no wish for the rest.
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                file.as_raw_handle(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                name.as_mut_ptr(),
                name.len() as u32,
            )
        };
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        ok != 0 && matches!(&*String::from_utf16_lossy(&name[..end]), "NTFS" | "ReFS")
    }

    fn number(file: &File) -> Option<FolderId> {
        // SAFETY: all zeros are a valid value of this plain struct.
        let mut info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
        let size = size_of::<FILE_ID_INFO>() as u32;
        // SAFETY: an open file and `size` writable bytes.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&raw mut info).cast(),
                size,
            )
        };
        let folder = u128::from_le_bytes(info.FileId.Identifier);
        (ok != 0 && folder != 0).then_some(FolderId { drive: info.VolumeSerialNumber, folder })
    }

    /// Whether it is a folder itself, not a link to one.
    fn is_folder(file: &File) -> bool {
        let of = |meta: std::fs::Metadata| meta.file_attributes();
        file.metadata().map(of).is_ok_and(|its| {
            its & FILE_ATTRIBUTE_DIRECTORY != 0 && its & FILE_ATTRIBUTE_REPARSE_POINT == 0
        })
    }

    pub fn id_of(folder: &Path) -> Option<FolderId> {
        // A drive of a letter may be a share all the same.
        if kind_of(&root_of(folder)?) == REMOTE {
            return None;
        }
        let file = open(folder)?;
        if !is_folder(&file) || !keeps_numbers(&file) {
            return None;
        }
        number(&file)
    }

    pub fn find(id: FolderId, was: &Path) -> Option<PathBuf> {
        let own = root_of(was);
        // The drive it was on, under another letter too. Not every drive there is: a card reader without a
        // card may ask for one.
        // SAFETY: plain call.
        let letters = unsafe { GetLogicalDrives() };
        let others = (0..26).filter(|at| letters & (1 << at) != 0);
        let others = others.map(|at| format!("{}:\\", char::from(b'A' + at)));
        let others = others.filter(|root| kind_of(root) == FIXED && Some(root) != own.as_ref());
        let drive = own.iter().filter(|root| kind_of(root) != REMOTE).cloned().chain(others);
        let has = |root: String| {
            open(Path::new(&root)).filter(|it| number(it).is_some_and(|it| it.drive == id.drive))
        };
        let drive = drive.into_iter().find_map(has)?;
        let descriptor = FILE_ID_DESCRIPTOR {
            dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
            Type: ExtendedFileIdType,
            Anonymous: FILE_ID_DESCRIPTOR_0 {
                ExtendedFileId: FILE_ID_128 { Identifier: id.folder.to_le_bytes() },
            },
        };
        // SAFETY: an open file on the drive and a descriptor of the size it names; no security wished for.
        let found = unsafe {
            OpenFileById(
                drive.as_raw_handle(),
                &descriptor,
                FILE_READ_ATTRIBUTES,
                SHARE_ALL,
                ptr::null(),
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            )
        };
        if found == INVALID_HANDLE_VALUE {
            return None;
        }
        // SAFETY: opened above, closed once by the file.
        let found = unsafe { File::from_raw_handle(found) };
        let there = is_folder(&found) && keeps_numbers(&found) && number(&found) == Some(id);
        path_of(&found).filter(|path| there && !is_thrown_away(path))
    }

    fn path_of(file: &File) -> Option<PathBuf> {
        let mut path = vec![0u16; 32 * 1024];
        // SAFETY: an open file and as many writable units as are named.
        let len = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                path.as_mut_ptr(),
                path.len() as u32,
                FILE_NAME_NORMALIZED,
            )
        };
        let path = path.get(..len as usize).filter(|path| !path.is_empty())?;
        let path = String::from_utf16(path).ok()?;
        // A drive without a letter has a longer name, which nobody goes to.
        let path = path.strip_prefix(r"\\?\")?;
        root_of(Path::new(path)).map(|_| PathBuf::from(path))
    }

    /// In the recycle bin, or where Windows keeps what is deleted while somebody still has it open.
    fn is_thrown_away(path: &Path) -> bool {
        let mut parts = path.components().filter(|part| matches!(part, Component::Normal(_)));
        let first = parts.next().map(|part| part.as_os_str().to_string_lossy().to_uppercase());
        first.is_none_or(|first| matches!(&*first, "$RECYCLE.BIN" | "$EXTEND" | "RECYCLER"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn what_is_thrown_away_is_not_found() {
            for path in [r"E:\$RECYCLE.BIN\S-1-5\$R1", r"E:\$Extend\$Deleted\1", r"E:\"] {
                assert!(is_thrown_away(Path::new(path)), "{path}");
            }
            assert!(!is_thrown_away(Path::new(r"E:\code\$recycle.bin")));
            assert_eq!(root_of(Path::new(r"e:\code\shop")).as_deref(), Some(r"E:\"));
            assert_eq!(root_of(Path::new(r"\\server\share\shop")), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_reads_as_it_was_written() {
        let id = FolderId { drive: 0x1a2b, folder: u128::MAX - 1 };
        assert_eq!(FolderId::from_text(&id.to_text()), Some(id));
        for other in ["", "-", "1a", "x-1", "1-", "+1-1", "1--1", &format!("{}-1", "f".repeat(17))]
        {
            assert_eq!(FolderId::from_text(other), None, "{other}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_is_found_whatever_it_is_called_and_none_in_its_place() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        // The test's folder may have a short name on this PC.
        let real = fs::canonicalize(tmp.path()).unwrap();
        let real = PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"));
        let (shop, store) = (real.join("shop"), real.join("deep").join("Store"));
        fs::create_dir_all(&shop).unwrap();
        fs::create_dir(real.join("deep")).unwrap();
        // A drive without numbers has nothing to test.
        let Some(id) = FolderId::of(&shop) else { return };
        assert_eq!(id.find(&shop), Some(shop.clone()));
        fs::rename(&shop, &store).unwrap();
        // Another one took its place.
        fs::create_dir(&shop).unwrap();
        assert_ne!(FolderId::of(&shop), Some(id));
        assert_eq!(id.find(&shop), Some(store.clone()));
        assert_eq!(
            id.find(Path::new(r"Q:\shop")),
            Some(store.clone()),
            "its drive had another letter"
        );
        fs::write(real.join("a.txt"), "a").unwrap();
        assert_eq!(FolderId::of(&real.join("a.txt")), None, "a file is no folder");
        fs::remove_dir(&store).unwrap();
        assert_eq!((id.find(&shop), FolderId::of(&store)), (None, None));
    }
}
