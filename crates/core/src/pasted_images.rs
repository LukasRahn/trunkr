//! A screenshot pasted into a pane (Electron #1225, `shared/pasted-images.ts` and
//! `main/pasted-image-store.ts`). When the app's own paste finds NO text on the clipboard but an
//! image, the image is saved as a PNG and the pane gets the file's quoted path instead, so an agent
//! in the pane can pick the picture up as a file.
//!
//! The rules that keep this from becoming a place anything can write to or read from:
//! - the app builds the path: its own folder in its data folder (never the system temp folder,
//!   which other users of the machine can list) and a random name;
//! - the folder is owner-only where the OS has such a thing, and a link in its place is refused;
//! - a file is created exclusively (never written through an existing name or a planted link);
//! - old files are removed at start, by age, and only regular files whose names this module mints:
//!   never a link, never a subfolder, never anything else that happens to be there.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::drop_path_quote::PathPasteRefusal;

/// The folder in the app's data folder.
pub const PASTED_IMAGES_DIR: &str = "pasted-images";
/// Above this the PNG is refused rather than written: several 8K screenshots' worth.
pub const MAX_PASTED_IMAGE_BYTES: usize = 25 * 1024 * 1024;
/// Checked BEFORE encoding, so a gigantic bitmap costs no PNG encode.
pub const MAX_PASTED_IMAGE_PIXELS: u64 = 64_000_000;
/// A pasted image is kept this long: long enough for the session that pasted it to read it again.
pub const PASTED_IMAGE_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// `paste-` + 16 lower-case hex digits + `.png` from 8 random bytes: the ONLY names this feature
/// ever writes or deletes.
pub fn pasted_image_name(random: [u8; 8]) -> String {
    let hex: String = random.iter().map(|b| format!("{b:02x}")).collect();
    format!("paste-{hex}.png")
}

/// A new name, from the OS random source.
pub fn new_pasted_image_name() -> io::Result<String> {
    let mut random = [0u8; 8];
    getrandom::getrandom(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(pasted_image_name(random))
}

/// Whether `name` is one [`pasted_image_name`] mints (`^paste-[0-9a-f]{16}\.png$`).
pub fn is_pasted_image_name(name: &str) -> bool {
    let hex = name.strip_prefix("paste-").and_then(|rest| rest.strip_suffix(".png"));
    hex.is_some_and(|h| h.len() == 16 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// What a folder listing says about one entry, as the cleanup needs it. `is_file` comes from the
/// entry itself, never through a link (a link is NOT a file here, whatever it points at).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PastedImageEntry {
    pub name: String,
    pub is_file: bool,
    pub modified: SystemTime,
}

/// The names the cleanup deletes (`expiredPastedImages`): our own files, older than `max_age`. A
/// link, a folder, a foreign name, a file from the future (a clock that jumped): all left alone.
pub fn expired_pasted_images(
    entries: &[PastedImageEntry],
    now: SystemTime,
    max_age: Duration,
) -> Vec<String> {
    entries
        .iter()
        .filter(|e| e.is_file && is_pasted_image_name(&e.name))
        .filter(|e| now.duration_since(e.modified).is_ok_and(|age| age > max_age))
        .map(|e| e.name.clone())
        .collect()
}

/// Why an image was not pasted: the path refusals (a remote pane, a shell we cannot quote for, …)
/// plus the image's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImagePasteRefusal {
    Path(PathPasteRefusal),
    /// The clipboard had nothing to paste: the quiet one, as a paste of nothing always was.
    NoImage,
    TooLarge,
    Failed,
}

impl ImagePasteRefusal {
    /// The toast; empty for the quiet one.
    pub fn text(self) -> &'static str {
        match self {
            ImagePasteRefusal::Path(r) => r.text(),
            ImagePasteRefusal::NoImage => "",
            ImagePasteRefusal::TooLarge => "Image too large",
            ImagePasteRefusal::Failed => "Couldn\u{2019}t save the image",
        }
    }
}

/// The folder, made if missing, and only if it is a real directory: a link or junction in its
/// place is refused, so a write can never land wherever one points. Owner-only (0700) where modes
/// exist, and tightened back to that if it existed wider. Windows has no mode bits: there it
/// inherits the data folder's ACL, which is already per user (`%APPDATA%`).
fn own_folder(dir: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    #[cfg(not(unix))]
    fs::create_dir_all(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(true)
}

/// Writes `png` as `dir/name` (`savePastedImage`). Exclusive create: an existing file or a planted
/// link at that name fails the write instead of being written through. The file is 0600 where
/// modes exist. `name` must be one [`pasted_image_name`] minted.
pub fn save_pasted_image(dir: &Path, name: &str, png: &[u8]) -> Result<PathBuf, ImagePasteRefusal> {
    if png.len() > MAX_PASTED_IMAGE_BYTES {
        return Err(ImagePasteRefusal::TooLarge);
    }
    if !is_pasted_image_name(name) || !own_folder(dir).unwrap_or(false) {
        return Err(ImagePasteRefusal::Failed);
    }
    let path = dir.join(name);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path).map_err(|_| ImagePasteRefusal::Failed)?;
    if file.write_all(png).is_err() {
        // Ours: it was created exclusively a moment ago. Half an image is no image.
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(ImagePasteRefusal::Failed);
    }
    Ok(path)
}

/// The cleanup at start (`prunePastedImages`): our own images older than the limit, and nothing
/// else. Never recurses, never follows a link: the folder itself must be a real directory (a link
/// there is left alone entirely), each entry is judged without following, and only names
/// [`pasted_image_name`] mints are considered. Every failure is swallowed: a cleanup that cannot
/// run must not cost the user anything else. Returns the names it removed.
pub fn prune_pasted_images(dir: &Path, now: SystemTime) -> Vec<String> {
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let Ok(listing) = fs::read_dir(dir) else { return Vec::new() };
    let entries: Vec<PastedImageEntry> = listing
        .flatten()
        .filter(|d| d.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|d| {
            let name = d.file_name().into_string().ok().filter(|n| is_pasted_image_name(n))?;
            let meta = fs::symlink_metadata(dir.join(&name)).ok()?;
            Some(PastedImageEntry {
                is_file: meta.is_file(),
                modified: meta.modified().ok()?,
                name,
            })
        })
        .collect();
    expired_pasted_images(&entries, now, PASTED_IMAGE_MAX_AGE)
        .into_iter()
        .filter(|name| fs::remove_file(dir.join(name)).is_ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    #[test]
    fn a_name_is_paste_and_sixteen_lower_case_hex_digits() {
        let name = pasted_image_name([0x00, 0x01, 0xab, 0xcd, 0xef, 0x10, 0x99, 0xff]);
        assert_eq!(name, "paste-0001abcdef1099ff.png");
        assert!(is_pasted_image_name(&name));
        let fresh = new_pasted_image_name().unwrap();
        assert!(is_pasted_image_name(&fresh), "{fresh}");
        assert_ne!(fresh, new_pasted_image_name().unwrap(), "random, not fixed");
    }

    #[test]
    fn only_minted_names_count_as_ours() {
        let foreign = [
            "paste-0001abcdef1099f.png",
            "paste-0001abcdef1099fff.png",
            "paste-0001ABCDEF1099FF.png",
            "paste-0001abcdef1099fg.png",
            "paste-0001abcdef1099ff.png.bak",
            "xpaste-0001abcdef1099ff.png",
            "paste-0001abcdef1099ff.PNG",
            "paste-0001abcdef1099ff.png\n",
            "notes.txt",
            "",
        ];
        for name in foreign {
            assert!(!is_pasted_image_name(name), "{name:?}");
        }
    }

    fn entry(name: &str, is_file: bool, age: Duration, now: SystemTime) -> PastedImageEntry {
        PastedImageEntry { name: name.into(), is_file, modified: now - age }
    }

    #[test]
    fn the_cleanup_takes_only_our_old_files() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_000_000);
        let old = "paste-00000000000000aa.png";
        let young = "paste-00000000000000bb.png";
        let entries = [
            entry(old, true, 8 * DAY, now),
            entry(young, true, 6 * DAY, now),
            // Exactly the limit is not older than it.
            entry("paste-00000000000000cc.png", true, 7 * DAY, now),
            entry("paste-00000000000000dd.png", false, 30 * DAY, now),
            entry("screenshot.png", true, 30 * DAY, now),
            PastedImageEntry {
                name: "paste-00000000000000ee.png".into(),
                is_file: true,
                modified: now + DAY,
            },
        ];
        assert_eq!(expired_pasted_images(&entries, now, PASTED_IMAGE_MAX_AGE), [old]);
        assert_eq!(PASTED_IMAGE_MAX_AGE, 7 * DAY);
    }

    #[test]
    fn every_refusal_but_the_quiet_one_has_a_short_toast() {
        assert_eq!(ImagePasteRefusal::NoImage.text(), "");
        assert_eq!(ImagePasteRefusal::TooLarge.text(), "Image too large");
        assert_eq!(ImagePasteRefusal::Failed.text(), "Couldn\u{2019}t save the image");
        let remote = ImagePasteRefusal::Path(PathPasteRefusal::Remote);
        assert_eq!(remote.text(), PathPasteRefusal::Remote.text());
    }

    #[test]
    fn an_image_is_saved_into_a_folder_made_for_it() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("data").join(PASTED_IMAGES_DIR);
        let name = pasted_image_name([1; 8]);
        let path = save_pasted_image(&dir, &name, b"png bytes").unwrap();
        assert_eq!(path, dir.join(&name));
        assert_eq!(fs::read(&path).unwrap(), b"png bytes");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn an_existing_file_of_that_name_is_never_written_through() {
        let tmp = tempfile::tempdir().unwrap();
        let name = pasted_image_name([2; 8]);
        fs::write(tmp.path().join(&name), b"theirs").unwrap();
        assert_eq!(save_pasted_image(tmp.path(), &name, b"ours"), Err(ImagePasteRefusal::Failed));
        assert_eq!(fs::read(tmp.path().join(&name)).unwrap(), b"theirs");
    }

    #[test]
    fn a_name_that_was_not_minted_or_too_many_bytes_are_refused_before_the_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("images");
        assert_eq!(save_pasted_image(&dir, "../evil.png", b"x"), Err(ImagePasteRefusal::Failed));
        let big = vec![0u8; MAX_PASTED_IMAGE_BYTES + 1];
        assert_eq!(
            save_pasted_image(&dir, &pasted_image_name([3; 8]), &big),
            Err(ImagePasteRefusal::TooLarge)
        );
        assert!(!dir.exists(), "nothing was made for a refused image");
        // Negative control: exactly the limit is written.
        let limit = vec![0u8; MAX_PASTED_IMAGE_BYTES];
        assert!(save_pasted_image(&dir, &pasted_image_name([3; 8]), &limit).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_place_of_the_folder_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let dir = tmp.path().join(PASTED_IMAGES_DIR);
        std::os::unix::fs::symlink(&elsewhere, &dir).unwrap();
        let name = pasted_image_name([4; 8]);
        assert_eq!(save_pasted_image(&dir, &name, b"x"), Err(ImagePasteRefusal::Failed));
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert!(prune_pasted_images(&dir, SystemTime::now() + 30 * DAY).is_empty());
    }

    /// Windows: a junction (what a user can make without admin rights) in place of the folder.
    #[cfg(windows)]
    #[test]
    fn a_junction_in_place_of_the_folder_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let dir = tmp.path().join(PASTED_IMAGES_DIR);
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&dir)
            .arg(&elsewhere)
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink: {}", String::from_utf8_lossy(&made.stdout));
        assert!(dir.is_dir(), "premise: the junction leads to a folder");
        let name = pasted_image_name([9; 8]);
        assert_eq!(save_pasted_image(&dir, &name, b"x"), Err(ImagePasteRefusal::Failed));
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        // Nor is anything behind it cleaned.
        let theirs = elsewhere.join(pasted_image_name([10; 8]));
        fs::write(&theirs, b"x").unwrap();
        assert!(prune_pasted_images(&dir, SystemTime::now() + 30 * DAY).is_empty());
        assert!(theirs.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_wider_folder_is_tightened_back_to_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(PASTED_IMAGES_DIR);
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        save_pasted_image(&dir, &pasted_image_name([5; 8]), b"x").unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
    }

    #[test]
    fn the_cleanup_removes_old_images_of_ours_and_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let old = pasted_image_name([6; 8]);
        let young = pasted_image_name([7; 8]);
        for name in [old.as_str(), young.as_str(), "foreign.png"] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        fs::create_dir(dir.join(pasted_image_name([8; 8]))).unwrap();
        let now = SystemTime::now();
        for name in [old.as_str(), "foreign.png"] {
            File::options()
                .write(true)
                .open(dir.join(name))
                .unwrap()
                .set_modified(now - 10 * DAY)
                .unwrap();
        }
        assert_eq!(prune_pasted_images(dir, now), [old.as_str()]);
        assert!(!dir.join(&old).exists());
        assert!(dir.join(&young).exists());
        assert!(dir.join("foreign.png").exists());
        assert!(dir.join(pasted_image_name([8; 8])).is_dir());
        // A folder that is not there is nothing to clean.
        assert!(prune_pasted_images(&dir.join("missing"), now).is_empty());
    }
}
