//! The links to other folders in a worktree that goes.
//!
//! On Windows git takes a junction for a folder: `git worktree remove` goes into it and deletes what
//! is there, which belongs to another folder (`npm link`, a `node_modules` joined with the main
//! checkout's). So these links leave the worktree before git comes. Elsewhere git removes a link as
//! what it is.
//!
//! A step to another commit goes into one as well, where it took the place of a folder git knows. There
//! the link cannot leave and come back, as git makes the folder in its place: a step that changes files
//! below one is refused. In a terminal git takes it. No change of the user's is lost there, but where a
//! file goes git may take the link away too, and leave what is in the other folder behind.

use std::collections::HashSet;
use std::fs::{self, FileType};
use std::io::{self, ErrorKind::NotADirectory, ErrorKind::NotFound};
use std::path::{Path, PathBuf};

use trunkr_core::sftp::visible_name;

use crate::run::{Call, SCAN};
use crate::service::{Git, RepoAt, not_run};

/// The links out of a worktree, in a folder of their own beside it. Dropped, each goes back to its
/// place: git refused.
pub(crate) struct Aside {
    folder: PathBuf,
    /// Where each was; the link itself is in `folder`, called by its place in this list.
    links: Vec<PathBuf>,
}

impl Aside {
    /// `None`: there are none. `Err`: not every folder could be looked at or not every link moved,
    /// and all are where they were.
    pub(crate) fn of(worktree: &Path) -> io::Result<Option<Aside>> {
        let links = if cfg!(windows) { folder_links(worktree)? } else { Vec::new() };
        if links.is_empty() {
            return Ok(None);
        }
        let mut aside = Aside { folder: folder_beside(worktree)?, links: Vec::new() };
        for link in links {
            fs::rename(&link, aside.at(aside.links.len()))?;
            aside.links.push(link);
        }
        Ok(Some(aside))
    }

    fn at(&self, link: usize) -> PathBuf {
        self.folder.join(link.to_string())
    }

    /// The worktree is gone, so the links go too, never what they lead to.
    pub(crate) fn remove(mut self) {
        for link in 0..self.links.len() {
            let _ = fs::remove_dir(self.at(link));
        }
        self.links.clear();
    }
}

impl Drop for Aside {
    fn drop(&mut self) {
        for (link, place) in self.links.iter().enumerate() {
            let at = self.at(link);
            // Where git was ended half way, the folder it was in may be gone.
            if fs::rename(&at, place).is_err() && !place.parent().is_some_and(Path::exists) {
                let _ = fs::remove_dir(at);
            }
        }
        // Only an empty one goes.
        let _ = fs::remove_dir(&self.folder);
    }
}

impl Git {
    /// Refuses a step that would write or delete in another folder, through a link: it changes the files
    /// that are in each difference `between` names, as `git diff` reads them. Commits git cannot compare
    /// are for the step itself to say.
    pub(crate) fn past_no_link(&self, at: &RepoAt, between: &[&str]) -> Result<(), String> {
        if !cfg!(windows) || !self.is_here() {
            return Ok(());
        }
        let mut changed: Option<Vec<String>> = None;
        for between in between {
            let args = ["diff", "--name-only", "--no-renames", "-z", between, "--"];
            let out = self.run(&Call::new(&args, &at.root, &SCAN)).map_err(not_run)?;
            if out.code != 0 {
                return Ok(());
            }
            let paths: HashSet<&str> = out.stdout.split('\0').collect();
            match &mut changed {
                Some(changed) => changed.retain(|path| paths.contains(&**path)),
                None => changed = Some(out.stdout.split('\0').map(str::to_owned).collect()),
            }
        }
        let changed = changed.unwrap_or_default();
        match link_on_the_way(Path::new(&at.root), changed.iter().map(String::as_str)) {
            Some(link) => Err(format!(
                "{} leads to another folder, where files would change. Use a terminal",
                visible_name(link)
            )),
            None => Ok(()),
        }
    }
}

/// The first folder on the way to one of `paths` below `root` that is a link git may take for one.
fn link_on_the_way<'a>(root: &Path, paths: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut seen = HashSet::new();
    let mut folders =
        paths.flat_map(|path| path.match_indices('/').map(move |(end, _)| &path[..end]));
    folders.find(|folder| {
        let at = root.join(folder);
        seen.insert(*folder)
            && fs::symlink_metadata(&at).is_ok_and(|meta| leads_to_a_folder(meta.file_type()))
            && !is_relative(&at)
    })
}

/// Every link below `root` that git may take for a folder. It goes into none of them.
fn folder_links(root: &Path) -> io::Result<Vec<PathBuf>> {
    let (mut links, mut folders) = (Vec::new(), vec![root.to_owned()]);
    while let Some(folder) = folders.pop() {
        let entries = match fs::read_dir(&folder) {
            Err(e) if matches!(e.kind(), NotFound | NotADirectory) => continue,
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            let kind = entry.file_type()?;
            if leads_to_a_folder(kind) {
                if !is_relative(&entry.path()) {
                    links.push(entry.path());
                }
            } else if kind.is_dir() {
                folders.push(entry.path());
            }
        }
    }
    Ok(links)
}

/// A junction, a mounted drive or a symbolic link to a folder.
#[cfg(windows)]
fn leads_to_a_folder(kind: FileType) -> bool {
    std::os::windows::fs::FileTypeExt::is_symlink_dir(&kind)
}

#[cfg(not(windows))]
fn leads_to_a_folder(_: FileType) -> bool {
    false
}

/// Whether `path` is a junction or a mounted drive, which git takes for a folder in any case. A symbolic
/// link it may know for one.
#[cfg(windows)]
pub(crate) fn is_junction(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FileAttributeTagInfo, GetFileInformationByHandleEx,
    };
    use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;
    let mut open = fs::OpenOptions::new();
    open.access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    let Ok(link) = open.open(path) else { return false };
    let mut info = FILE_ATTRIBUTE_TAG_INFO { FileAttributes: 0, ReparseTag: 0 };
    let size = size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32;
    let (handle, to) = (link.as_raw_handle(), (&raw mut info).cast());
    // SAFETY: an open handle, and a struct of the kind and size named.
    let told = unsafe { GetFileInformationByHandleEx(handle, FileAttributeTagInfo, to, size) } != 0;
    told && info.ReparseTag == IO_REPARSE_TAG_MOUNT_POINT
}

#[cfg(not(windows))]
pub(crate) fn is_junction(_: &Path) -> bool {
    false
}

/// A symbolic link as a repository holds one: git knows it for a link, and refuses the removal where
/// it is missing. A junction's target is never relative.
fn is_relative(link: &Path) -> bool {
    fs::read_link(link).is_ok_and(|to| !to.has_root())
}

/// A new folder beside `worktree`: on its drive, so that a link can move there.
fn folder_beside(worktree: &Path) -> io::Result<PathBuf> {
    let name = worktree.file_name().ok_or(io::ErrorKind::InvalidInput)?.to_string_lossy();
    let mut last = io::ErrorKind::AlreadyExists.into();
    for n in 1..100 {
        let folder = worktree.with_file_name(format!(".{name}.links-{n}"));
        match fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_link_that_git_knows_for_one_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("fix");
        fs::create_dir_all(folder.join("skills")).unwrap();
        let link = folder.join("link");
        // Windows lets not every account make one.
        if std::os::windows::fs::symlink_dir("skills", &link).is_err() {
            return;
        }
        assert!(is_relative(&link));
        assert!(folder_links(&folder).unwrap().is_empty());
    }
}
