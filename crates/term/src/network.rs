//! Which folders lie on another computer. Whether one of those is there is the server's to answer,
//! and where it does not, Windows waits some 20 s for it: nobody on the UI's thread may ask.

use std::path::Path;

use trunkr_core::path_links::is_network_path;

/// Whether `folder` is on another computer: a share by its name, or a drive letter that stands for
/// one. Said without a look at it, so at once.
// shortcut: a mounted share off Windows is not known as one; ask the mount table if a dead one is
// felt there.
pub fn on_network(folder: &Path) -> bool {
    is_network_path(&folder.to_string_lossy()) || is_network_drive(folder)
}

#[cfg(windows)]
fn is_network_drive(folder: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;

    let mut path = folder.as_os_str().encode_wide();
    let letter = path.next().filter(|&c| u8::try_from(c).is_ok_and(|c| c.is_ascii_alphabetic()));
    let (Some(letter), Some(0x3a)) = (letter, path.next()) else { return false };
    let drive = [letter, 0x3a, 0];
    let mut device = [0u16; 1024];
    // SAFETY: the name ends in a zero, and the buffer is as long as it says.
    let len = unsafe { QueryDosDeviceW(drive.as_ptr(), device.as_mut_ptr(), device.len() as u32) };
    // What the letter stands for now comes first.
    let now = device[..len as usize].split(|&c| c == 0).next().unwrap_or_default();
    is_remote_device(&String::from_utf16_lossy(now))
}

#[cfg(not(windows))]
fn is_network_drive(_: &Path) -> bool {
    false
}

/// Whether `device`, what Windows has a drive letter stand for, is a share: every kind of network
/// drive is `\Device\<its kind>\;Z:<session>\server\share`, one of `subst` `\??\UNC\server\share`.
#[cfg(any(windows, test))]
fn is_remote_device(device: &str) -> bool {
    device.contains("\\;") || device.starts_with(r"\??\UNC\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_is_on_another_computer_and_a_local_folder_is_not() {
        assert!(on_network(Path::new(r"\\server.example\share\project")));
        assert!(!on_network(&std::env::temp_dir()));
        assert!(!on_network(Path::new("project")) && !on_network(Path::new("")));
    }

    #[test]
    fn a_drive_letter_is_known_by_what_it_stands_for() {
        for remote in [
            r"\Device\LanmanRedirector\;Z:000000000001a2b3\server\share",
            r"\Device\WebDavRedirector\;W:000000000001a2b3\server@SSL\DavWWWRoot",
            r"\??\UNC\server\share",
        ] {
            assert!(is_remote_device(remote), "{remote}");
        }
        for local in [r"\Device\HarddiskVolume3", r"\Device\CdRom0", r"\??\C:\work", ""] {
            assert!(!is_remote_device(local), "{local}");
        }
    }
}
