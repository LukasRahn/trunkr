//! The files of one folder, for the tab Files: on this device, or on a server over SFTP, with the
//! same results and the same refusals. A path in it is relative, `/` between its parts, and `""` is
//! the folder itself.
//!
//! On a server every path is checked twice, as `workspace_files` does here: part by part, and then
//! where it really is, so no link leads a read, a write or a delete out of the folder. Between the
//! look and the step somebody there may still swap a folder for a link: SFTP has no call that would
//! close that, and the server is the authority over its own disk anyway.

use std::path::PathBuf;
use std::sync::Arc;

use trunkr_core::file_stamp::{FileStamp, SaveExpect};
use trunkr_core::sftp::{Kind, is_dir_like};
use trunkr_core::text_eol::Eol;
use trunkr_core::workspace_files::{self as here, FileEntry, FileError, FileList, FileText};
use trunkr_core::workspace_files::{MAX_ENTRIES, Unreadable};

use crate::fs::{Fs, is_inside, name_allowed, remove_tree};
use crate::session::{Error, ErrorKind, Result};
use crate::text::{NotOpened, Saved, left_of, read_bytes, read_text, stamp_of, write_text};

/// Said of whatever the connection went away under: what ssh said last tells nobody more.
const LOST: &str = "Connection lost";

#[derive(Clone)]
pub enum Files {
    /// A folder of this device.
    Here(PathBuf),
    /// Folder `root` of the server `fs` leads to.
    There { fs: Arc<dyn Fs>, root: String },
}

impl From<PathBuf> for Files {
    fn from(folder: PathBuf) -> Files {
        Files::Here(folder)
    }
}

impl Files {
    /// The connection they came over is gone: nothing here works any more.
    pub fn closed(&self) -> bool {
        matches!(self, Files::There { fs, .. } if fs.closed())
    }

    /// One folder level. `None`: it cannot be read.
    pub fn list(&self, rel: &str) -> Option<FileList> {
        match self {
            Files::Here(root) => here::list_dir(root, rel),
            Files::There { fs, root } => There::of(fs, root).list(rel).ok(),
        }
    }

    /// The version of file `rel` that is there now. `None`: there is no such file, or no answer.
    pub fn stamp(&self, rel: &str) -> Option<FileStamp> {
        match self {
            Files::Here(root) => {
                let path = here::on_disk(&here::safe_resolve_real(root, rel)?);
                std::fs::metadata(path).ok().map(|meta| FileStamp::of(&meta))
            }
            Files::There { fs, root } => There::of(fs, root).stamp(rel).ok()?,
        }
    }

    /// The text of file `rel`.
    pub fn read(&self, rel: &str) -> std::result::Result<FileText, NotOpened> {
        match self {
            Files::Here(root) => here::read_file(root, rel).map_err(NotOpened::from),
            Files::There { fs, root } => There::of(fs, root).read(rel).map_err(|no| {
                let message = no.message.map(|why| if self.closed() { LOST.into() } else { why });
                NotOpened { message, ..no }
            }),
        }
    }

    /// All bytes of file `rel`, of at most `max`, whatever they are, with the version they are of.
    pub fn bytes(
        &self,
        rel: &str,
        max: u64,
    ) -> std::result::Result<(Vec<u8>, FileStamp), NotOpened> {
        match self {
            Files::Here(root) => here::read_bytes(root, rel, max).map_err(NotOpened::from),
            Files::There { fs, root } => There::of(fs, root).bytes(rel, max).map_err(|no| {
                let message = no.message.map(|why| if self.closed() { LOST.into() } else { why });
                NotOpened { message, ..no }
            }),
        }
    }

    /// Whether file `rel` is gone while its folder is there: a save makes it again.
    pub fn is_gone(&self, rel: &str) -> bool {
        let (folder, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        self.list(folder).is_some_and(|all| all.entries.iter().all(|entry| entry.name != name))
    }

    /// Saves `content` with every line ending `eol`, only over the version `expect` names
    /// ([`here::write_file`]); the stamp of what was written.
    pub fn write(
        &self,
        rel: &str,
        content: &str,
        eol: Eol,
        expect: SaveExpect,
    ) -> std::result::Result<FileStamp, FileError> {
        match self {
            Files::Here(root) => here::write_file(root, rel, content, eol, expect),
            Files::There { fs, root } => {
                let there = There::of(fs, root);
                let path = there.writable(rel).map_err(refused)?;
                match write_text(there.fs, &path, content, eol, expect) {
                    Saved::Written(stamp) => Ok(stamp),
                    Saved::Conflict => Err(FileError::Conflict),
                    Saved::Refused(_) if self.closed() => Err(FileError::Io(LOST.into())),
                    Saved::Refused(why) => Err(FileError::Io(why)),
                    Saved::CutOff(_) if self.closed() => Err(FileError::CutOff(LOST.into())),
                    Saved::CutOff(why) => Err(FileError::CutOff(why)),
                }
            }
        }
    }

    /// The version of file `rel` that a save of `content` left when it broke off. `None`: something
    /// else is there.
    pub fn left_of(&self, rel: &str, content: &str, eol: Eol) -> Option<FileStamp> {
        match self {
            Files::Here(root) => here::left_of(root, rel, content, eol),
            Files::There { fs, root } => {
                let (path, _) = There::of(fs, root).real(rel).ok()?;
                left_of(fs.as_ref(), &path, content, eol)
            }
        }
    }

    /// A new, empty file, with any missing folders on the way; never over an existing entry.
    pub fn create_file(&self, rel: &str) -> std::result::Result<(), FileError> {
        match self {
            Files::Here(root) => here::create_file(root, rel),
            Files::There { fs, root } => {
                let there = There::of(fs, root);
                there.free(rel).and_then(|path| there.fs.create_file(&path)).map_err(refused)
            }
        }
    }

    /// A new, empty folder, with any missing parents; never over an existing entry.
    pub fn create_folder(&self, rel: &str) -> std::result::Result<(), FileError> {
        match self {
            Files::Here(root) => here::create_folder(root, rel),
            Files::There { fs, root } => {
                let there = There::of(fs, root);
                there.free(rel).and_then(|path| there.fs.mkdir(&path)).map_err(refused)
            }
        }
    }

    /// Renames or moves a file or folder, with any missing folders at the destination; never over
    /// an existing entry.
    pub fn rename(&self, from: &str, to: &str) -> std::result::Result<(), FileError> {
        match self {
            Files::Here(root) => here::rename(root, from, to),
            Files::There { fs, root } => There::of(fs, root).rename(from, to).map_err(refused),
        }
    }

    /// Deletes a file, or a folder with everything in it. Already gone counts as done. A link is
    /// removed itself, never what it points at.
    pub fn delete(&self, rel: &str) -> std::result::Result<(), FileError> {
        match self {
            Files::Here(root) => here::delete(root, rel),
            Files::There { fs, root } => {
                let there = There::of(fs, root);
                let done = there.entry(rel).and_then(|p| remove_tree(there.fs, &p, &|| false));
                done.map_err(refused)
            }
        }
    }
}

/// `e` as the same refusal on this device says it.
fn refused(e: Error) -> FileError {
    match e.kind {
        ErrorKind::Invalid => FileError::InvalidPath,
        ErrorKind::Exists => FileError::Exists,
        ErrorKind::NotFound => FileError::Gone,
        ErrorKind::Disconnected => FileError::Io(LOST.into()),
        _ => FileError::Io(e.message),
    }
}

/// A path that leads out of the folder, or cannot be one there.
fn outside() -> Error {
    Error::new(ErrorKind::Invalid, FileError::InvalidPath.to_string())
}

/// A folder of a server.
struct There<'a> {
    fs: &'a dyn Fs,
    root: &'a str,
}

impl<'a> There<'a> {
    fn of(fs: &'a Arc<dyn Fs>, root: &'a str) -> There<'a> {
        There { fs: fs.as_ref(), root }
    }

    /// `rel` as a path there, checked part by part.
    fn path(&self, rel: &str) -> Result<String> {
        let mut path = self.fs.normalize(self.root);
        for part in rel.split('/').filter(|_| !rel.is_empty()) {
            if !name_allowed(self.fs, part) {
                return Err(outside());
            }
            path = self.fs.join(&path, part);
        }
        Ok(path)
    }

    /// [`There::path`], only if it really is in the folder, and whether it is the folder itself
    /// under another name. What is not there yet is where the nearest folder over it is.
    fn real(&self, rel: &str) -> Result<(String, bool)> {
        let path = self.path(rel)?;
        let root = self.fs.realpath(self.root)?;
        let (mut at, mut missing) = (path.clone(), Vec::new());
        let real = loop {
            match self.fs.realpath(&at) {
                Ok(real) => break real,
                Err(e) if e.kind == ErrorKind::NotFound && self.fs.parent(&at) != at => {
                    missing.push(self.fs.basename(&at));
                    at = self.fs.parent(&at);
                }
                Err(e) => return Err(e),
            }
        };
        let real = missing.iter().rev().fold(real, |dir, name| self.fs.join(&dir, name));
        if !is_inside(self.fs, &real, &root, true) {
            return Err(outside());
        }
        let itself = !is_inside(self.fs, &real, &root, false);
        Ok((path, itself))
    }

    /// The path of an entry in the folder: never the folder itself.
    fn entry(&self, rel: &str) -> Result<String> {
        let (path, itself) = self.real(rel)?;
        if itself { Err(outside()) } else { Ok(path) }
    }

    /// The path of an entry that is not there yet, the folders on the way made.
    fn free(&self, rel: &str) -> Result<String> {
        let path = self.entry(rel)?;
        if self.fs.lstat(&path)?.is_some() {
            return Err(Error::new(ErrorKind::Exists, FileError::Exists.to_string()));
        }
        self.make_way(&path)?;
        Ok(path)
    }

    /// Makes the folders over `path` that are missing.
    fn make_way(&self, path: &str) -> Result<()> {
        let mut missing = Vec::new();
        let mut at = self.fs.parent(path);
        while self.fs.stat(&at)?.is_none() && self.fs.parent(&at) != at {
            missing.push(at.clone());
            at = self.fs.parent(&at);
        }
        for folder in missing.iter().rev() {
            match self.fs.mkdir(folder) {
                // Somebody else was faster.
                Err(e) if e.kind == ErrorKind::Exists => {}
                made => made?,
            }
        }
        Ok(())
    }

    /// The path of a file to write. A server follows a link that leads nowhere, and makes a file
    /// wherever it points.
    fn writable(&self, rel: &str) -> Result<String> {
        let path = self.entry(rel)?;
        let link = self.fs.lstat(&path)?.is_some_and(|st| st.kind == Kind::Link);
        if link && self.fs.stat(&path)?.is_none() { Err(outside()) } else { Ok(path) }
    }

    fn list(&self, rel: &str) -> Result<FileList> {
        let (path, _) = self.real(rel)?;
        let list = self.fs.list(&path, MAX_ENTRIES)?;
        let entries = list.entries.into_iter();
        let entries = entries.map(|e| FileEntry { dir: is_dir_like(&e), name: e.name }).collect();
        Ok(FileList::new(entries, list.truncated))
    }

    fn stamp(&self, rel: &str) -> Result<Option<FileStamp>> {
        let (path, _) = self.real(rel)?;
        let stat = self.fs.stat(&path)?.filter(|st| st.kind == Kind::File);
        Ok(stat.map(|st| stamp_of(&st)))
    }

    fn read(&self, rel: &str) -> std::result::Result<FileText, NotOpened> {
        read_text(self.fs, &self.readable(rel)?)
    }

    fn bytes(
        &self,
        rel: &str,
        max: u64,
    ) -> std::result::Result<(Vec<u8>, FileStamp), NotOpened> {
        read_bytes(self.fs, &self.readable(rel)?, max)
    }

    /// The path of a file to read.
    fn readable(&self, rel: &str) -> std::result::Result<String, NotOpened> {
        match self.real(rel) {
            Ok((path, _)) => Ok(path),
            Err(e) if matches!(e.kind, ErrorKind::Invalid | ErrorKind::NotFound) => {
                Err(Unreadable::Missing.into())
            }
            Err(e) => Err(NotOpened { why: Unreadable::Error, message: Some(e.message) }),
        }
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        let (from, to) = (self.entry(from)?, self.entry(to)?);
        if self.fs.lstat(&from)?.is_none() {
            return Err(Error::new(ErrorKind::NotFound, FileError::Gone.to_string()));
        }
        if is_inside(self.fs, &to, &from, false) {
            let why = "A folder can\u{2019}t move into itself";
            return Err(Error::new(ErrorKind::Failed, why));
        }
        self.make_way(&to)?;
        self.fs.rename(&from, &to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::LocalFs;
    use std::fs;
    use std::path::Path;

    /// A link at `link` to the folder `target`. On Windows a junction, which any user can make.
    fn link(link: &Path, target: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            // cmd takes a `/` for an option.
            let own = |path: &Path| path.to_str().unwrap().replace('/', "\\");
            let mut make = std::process::Command::new("cmd");
            make.args(["/C", "mklink", "/J", &own(link), &own(target)]);
            let out = make.output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
    }

    /// This disk as if it were a server's, with the folder `root` of it.
    fn posing(root: &Path) -> Files {
        Files::There { fs: Arc::new(LocalFs::default()), root: root.to_str().unwrap().into() }
    }

    fn save(files: &Files, rel: &str) -> std::result::Result<FileStamp, FileError> {
        files.write(rel, "new\n", Eol::Lf, SaveExpect::Overwrite)
    }

    #[test]
    fn a_save_goes_over_what_the_last_one_left_when_it_broke_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        for files in [Files::Here(dir.path().into()), posing(dir.path())] {
            fs::write(&path, "one\r\ntw").unwrap();
            let left = files.left_of("a.txt", "one\ntwo\n", Eol::Crlf).expect("its own");
            let expect = SaveExpect::Stamp(left);
            assert!(files.write("a.txt", "one\ntwo\n", Eol::Crlf, expect).is_ok());
            assert_eq!(fs::read_to_string(&path).unwrap(), "one\r\ntwo\r\n");
            fs::write(&path, "one\r\nof another").unwrap();
            assert_eq!(files.left_of("a.txt", "one\ntwo\n", Eol::Crlf), None);
        }
    }

    /// A file that is only out of reach, as its folder is, is not gone: a save would not make it.
    #[test]
    fn a_file_is_gone_only_from_a_folder_that_is_there() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "one").unwrap();
        fs::create_dir(dir.path().join("in")).unwrap();
        let there =
            |files: &Files| ["a.txt", "in", "b.txt", "in/b.txt"].map(|rel| files.is_gone(rel));
        for files in [Files::Here(dir.path().into()), posing(dir.path())] {
            assert_eq!(there(&files), [false, false, true, true]);
            assert!(!files.is_gone("away/b.txt"));
        }
        let away = dir.path().join("away");
        for files in [Files::Here(away.clone()), posing(&away)] {
            assert!(!files.is_gone("b.txt"));
        }
        let gone = |rel: &str| {
            crate::text::is_gone(&LocalFs::default(), dir.path().join(rel).to_str().unwrap())
        };
        assert_eq!(["a.txt", "in", "b.txt", "away/b.txt"].map(gone), [false, false, true, false]);
    }

    #[test]
    fn a_link_that_leads_out_is_refused_on_a_server_as_here() {
        let dir = tempfile::tempdir().unwrap();
        let (root, away) = (dir.path().join("app"), dir.path().join("away"));
        for folder in [&root, &away, &root.join("src")] {
            fs::create_dir(folder).unwrap();
        }
        fs::write(away.join("secret.txt"), "secret\n").unwrap();
        fs::write(root.join("src/a.txt"), "a\n").unwrap();
        link(&root.join("out"), &away);
        link(&root.join("again"), &root);
        link(&root.join("in"), &root.join("src"));
        for files in [Files::Here(root.clone()), posing(&root)] {
            let missing = Err(NotOpened::from(Unreadable::Missing));
            let no = FileError::InvalidPath;
            for rel in ["out/secret.txt", "../away/secret.txt", "src/../../away/secret.txt"] {
                assert_eq!(files.read(rel), missing, "{rel}");
                assert_eq!(files.stamp(rel), None, "{rel}");
                assert_eq!(save(&files, rel), Err(no.clone()), "{rel}");
                assert_eq!(files.delete(rel), Err(no.clone()), "{rel}");
                assert_eq!(files.rename(rel, "mine.txt"), Err(no.clone()), "{rel}");
                assert_eq!(files.rename("src/a.txt", rel), Err(no.clone()), "{rel}");
            }
            assert_eq!(files.list("out"), None);
            assert_eq!(files.create_file("out/new.txt"), Err(no.clone()));
            assert_eq!(files.create_folder("out/new/deep"), Err(no.clone()));
            // The folder itself, under any name.
            for rel in ["", "again"] {
                assert_eq!(files.delete(rel), Err(no.clone()), "{rel}");
                assert_eq!(files.rename(rel, "moved"), Err(no.clone()), "{rel}");
            }
            // One that stays inside is a folder like any other.
            assert_eq!(files.read("in/a.txt").unwrap().content, "a\n");
            assert!(save(&files, "in/a.txt").is_ok());
            assert_eq!(fs::read_to_string(root.join("src/a.txt")).unwrap(), "new\n");
            fs::write(root.join("src/a.txt"), "a\n").unwrap();
        }
        assert_eq!(fs::read_to_string(away.join("secret.txt")).unwrap(), "secret\n");
        assert_eq!(fs::read_dir(&away).unwrap().count(), 1);
        // A folder goes with the links in it, not with what they lead to.
        link(&root.join("src/out"), &away);
        assert_eq!(posing(&root).delete("src"), Ok(()));
        assert!(!root.join("src").exists() && away.join("secret.txt").exists());
    }

    #[test]
    fn a_path_is_checked_part_by_part() {
        let dir = tempfile::tempdir().unwrap();
        let files = posing(dir.path());
        for rel in ["/", "/a", "a//b", "a/", "./a", "a/.", "..", "a/../b", "\0"] {
            assert_eq!(files.create_file(rel), Err(FileError::InvalidPath), "{rel:?}");
            assert_eq!(files.list(rel), None, "{rel:?}");
        }
        let there = Files::There { fs: Arc::new(LocalFs::default()), root: "gone".into() };
        assert!(there.list("").is_none() && there.create_file("a").is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
