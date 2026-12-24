//! A screenshot pasted into an SSH pane (#764): the PNG goes into the app's own folder on the host,
//! `pasted-images` of the app's folder ([`HOST_DIRS`]), under a name the app mints, and the pane gets its path there. The
//! rules of the local paste (`trunkr_core::pasted_images`) hold on the host too: each folder must
//! be a real one (a link in its place is refused, never followed) and the last is owner-only; the
//! file is created exclusively (nothing is ever written over) and owner-only; half an image is
//! removed again. Old images of ours are pruned as the local ones are, at each paste.

use std::time::{Duration, SystemTime, UNIX_EPOCH};
use trunkr_core::names;

use trunkr_core::drop_path_quote::{PasteShell, PasteTarget, PathPasteRefusal, paste_paths_text};
use trunkr_core::pasted_images::{
    MAX_PASTED_IMAGE_BYTES, PASTED_IMAGE_MAX_AGE, PASTED_IMAGES_DIR, PastedImageEntry,
    expired_pasted_images, is_pasted_image_name,
};
use trunkr_core::sftp::Kind;

use crate::fs::Fs;
use crate::session::{Error, ErrorKind, Result};

/// The app's folder in the host's home, then the images' folder in it.
pub const HOST_DIRS: [&str; 2] = [names::HOST_DIR, PASTED_IMAGES_DIR];

/// The most entries a prune looks at: a folder somebody filled stays cheap.
const PRUNE_LIST_MAX: usize = 1000;

/// Where [`upload`] puts `name` under `home` on `fs`: known before anything is written, so the
/// path's text for the host's shell is checked first.
pub fn host_path(fs: &dyn Fs, home: &str, name: &str) -> String {
    let dir = HOST_DIRS.iter().fold(home.to_owned(), |dir, part| fs.join(&dir, part));
    fs.join(&dir, name)
}

/// Puts `png` into [`HOST_DIRS`] under `home` on `fs` as `name` (one `is_pasted_image_name`
/// mints); the path it got there, [`host_path`]'s.
pub fn upload(fs: &dyn Fs, home: &str, name: &str, png: &[u8]) -> Result<String> {
    if png.len() > MAX_PASTED_IMAGE_BYTES {
        return Err(Error::new(ErrorKind::Invalid, "Image too large"));
    }
    if !is_pasted_image_name(name) {
        return Err(Error::new(ErrorKind::Invalid, format!("Not a pasted image's name: {name}")));
    }
    let mut dir = home.to_owned();
    for (i, part) in HOST_DIRS.iter().enumerate() {
        dir = fs.join(&dir, part);
        real_folder(fs, &dir, i + 1 == HOST_DIRS.len())?;
    }
    let path = fs.join(&dir, name);
    // A Windows host has no mode bits for it to take.
    let mode = (!fs.windows_host()).then_some(0o600);
    let mut file = fs.create_new(&path, mode)?;
    let stat = match file.write(png).and_then(|()| file.finish(None)) {
        Ok(stat) => stat,
        Err(e) => {
            // Ours: created exclusively a moment ago. Half an image is no image.
            let _ = fs.unlink(&path);
            return Err(e);
        }
    };
    // By the host's clock, which wrote the new image's time: one far behind this PC's would
    // count that image as old.
    if let Some(ms) = stat.mtime_ms.filter(|ms| ms.is_finite() && *ms >= 0.0) {
        prune(fs, &dir, UNIX_EPOCH + Duration::from_millis(ms as u64));
    }
    Ok(path)
}

/// `dir`, made if missing, and only if it is a real folder; `own`: owner-only too, tightened back
/// to that if it was wider. The file inside is owner-only from its first moment either way.
fn real_folder(fs: &dyn Fs, dir: &str, own: bool) -> Result<()> {
    if let Err(e) = fs.mkdir(dir)
        && e.kind != ErrorKind::Exists
    {
        return Err(e);
    }
    let stat = fs.lstat(dir)?;
    if stat.is_none_or(|s| s.kind != Kind::Dir) {
        return Err(Error::new(ErrorKind::Invalid, format!("Not a folder: {dir}")));
    }
    if own && !fs.windows_host() && stat.and_then(|s| s.mode).is_some_and(|m| m & 0o077 != 0) {
        fs.chmod(dir, 0o700)?;
    }
    Ok(())
}

/// Our own images in `dir` older than the local ones are kept; every failure swallowed, as the
/// local prune's: a cleanup that cannot run costs the paste nothing.
fn prune(fs: &dyn Fs, dir: &str, now: SystemTime) {
    let Ok(listing) = fs.list(dir, PRUNE_LIST_MAX) else { return };
    let entries: Vec<PastedImageEntry> = listing
        .entries
        .into_iter()
        .filter_map(|e| {
            let ms = e.mtime_ms.filter(|ms| ms.is_finite() && *ms >= 0.0)?;
            let modified = UNIX_EPOCH + Duration::from_millis(ms as u64);
            Some(PastedImageEntry { name: e.name, is_file: e.kind == Kind::File, modified })
        })
        .collect();
    for name in expired_pasted_images(&entries, now, PASTED_IMAGE_MAX_AGE) {
        let _ = fs.unlink(&fs.join(dir, &name));
    }
}

/// What the pane gets for `path` on the host: quoted for a Unix shell whose name is not known
/// (the host's is not), or on a Windows host (its paths `/C:/…`) as Windows writes it, quoted for
/// cmd (whose double quotes PowerShell reads the same).
pub fn paste_text(path: &str, windows_host: bool) -> std::result::Result<String, PathPasteRefusal> {
    if windows_host {
        let windows = path.strip_prefix('/').unwrap_or(path).replace('/', "\\");
        return paste_paths_text(&[&windows], PasteTarget::Shell(PasteShell::Cmd), None);
    }
    paste_paths_text(&[path], PasteTarget::Shell(PasteShell::UnixOther), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::LocalFs;
    use trunkr_core::names;

    const NAME: &str = "paste-0123456789abcdef.png";

    fn temp_home() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap().to_owned();
        (dir, path)
    }

    /// Acceptance: the image lands in the app's own folder on the host, and its path is what the
    /// pane gets.
    #[test]
    fn the_image_lands_in_the_apps_folder_and_its_path_comes_back() {
        let (_keep, home) = temp_home();
        let fs = LocalFs::default();
        let path = upload(&fs, &home, NAME, b"png bytes").unwrap();
        assert_eq!(path, host_path(&fs, &home, NAME), "known before the write");
        let expected =
            std::path::Path::new(&home).join(names::HOST_DIR).join("pasted-images").join(NAME);
        assert_eq!(std::path::Path::new(&path), expected);
        assert_eq!(std::fs::read(&expected).unwrap(), b"png bytes");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode();
            assert_eq!(mode(&expected) & 0o777, 0o600);
            assert_eq!(mode(expected.parent().unwrap()) & 0o777, 0o700);
        }
        // A second paste finds the folders there.
        let other = "paste-fedcba9876543210.png";
        assert!(upload(&fs, &home, other, b"2").unwrap().ends_with(other));
    }

    /// Acceptance (the copy fails): nothing is written over, and nothing goes where a file or a
    /// link stands in for a folder.
    #[test]
    fn a_taken_name_or_a_fake_folder_fails_and_writes_nothing() {
        let (_keep, home) = temp_home();
        let fs = LocalFs::default();
        upload(&fs, &home, NAME, b"first").unwrap();
        let again = upload(&fs, &home, NAME, b"second").unwrap_err();
        assert_eq!(again.kind, ErrorKind::Exists);
        let kept =
            std::path::Path::new(&home).join(names::HOST_DIR).join("pasted-images").join(NAME);
        assert_eq!(std::fs::read(kept).unwrap(), b"first");
        // The app's folder is a file here.
        let (_keep, other) = temp_home();
        std::fs::write(std::path::Path::new(&other).join(names::HOST_DIR), b"x").unwrap();
        assert!(upload(&fs, &other, NAME, b"png").is_err());
        // A name the app did not mint, and too many bytes, never reach the host.
        assert_eq!(upload(&fs, &other, "../x.png", b"png").unwrap_err().kind, ErrorKind::Invalid);
        let huge = vec![0u8; MAX_PASTED_IMAGE_BYTES + 1];
        assert_eq!(upload(&fs, &other, NAME, &huge).unwrap_err().kind, ErrorKind::Invalid);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_place_of_the_images_folder_is_not_followed() {
        let (_keep, home) = temp_home();
        let (_elsewhere, target) = temp_home();
        let app = std::path::Path::new(&home).join(names::HOST_DIR);
        std::fs::create_dir(&app).unwrap();
        std::os::unix::fs::symlink(&target, app.join("pasted-images")).unwrap();
        let fs = LocalFs::default();
        assert_eq!(upload(&fs, &home, NAME, b"png").unwrap_err().kind, ErrorKind::Invalid);
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    }

    /// Our own images past their age go at the next paste; anything else stays.
    #[test]
    fn old_images_of_ours_are_pruned_and_nothing_else() {
        let (_keep, home) = temp_home();
        let fs = LocalFs::default();
        upload(&fs, &home, NAME, b"old").unwrap();
        let dir = std::path::Path::new(&home).join(names::HOST_DIR).join("pasted-images");
        std::fs::write(dir.join("notes.txt"), b"mine").unwrap();
        let later = SystemTime::now() + PASTED_IMAGE_MAX_AGE + Duration::from_secs(60);
        prune(&fs, dir.to_str().unwrap(), later);
        assert!(!dir.join(NAME).exists());
        assert!(dir.join("notes.txt").exists());
    }

    #[test]
    fn the_path_is_quoted_for_the_hosts_shell() {
        // One trailing space, as every paste of a path has.
        let spaced = paste_text("/home/a b/.app/x.png", false).unwrap();
        assert_eq!(spaced, "'/home/a b/.app/x.png' ");
        let windows = paste_text("/C:/Users/a b/.app/x.png", true).unwrap();
        assert_eq!(windows, "\"C:\\Users\\a b\\.app\\x.png\" ");
        // A path no shell there could read back is refused, not pasted wrong: fish and tcsh
        // read `\` and `!` inside single quotes.
        assert_eq!(paste_text("/home/a!b/x.png", false), Err(PathPasteRefusal::Unsupported));
        assert_eq!(paste_text("/C:/Users/100%/x.png", true), Err(PathPasteRefusal::Unsupported));
    }
}
