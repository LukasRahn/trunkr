//! The transfer engine on real folders, and through OpenSSH's own `sftp-server`: what it copies,
//! what it asks, and that nothing the user already had is lost whatever is answered.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use trunkr_core::names;

use trunkr_core::sftp::{Entry, Kind};
use trunkr_sftp::engine::{Ask, ConflictAction, Endpoint, Engine, Question, Snapshot, State};
use trunkr_sftp::fs::{Listing, ReadFile, WriteFile};
use trunkr_sftp::{Error, ErrorKind, Fs, FsStat, LocalFs, RemoteFs, Result};

fn local(id: &str) -> Endpoint {
    Endpoint { fs: Arc::new(LocalFs::default()), label: "Local".into(), id: id.into() }
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Answers every question with `action` (for all: `all`), and keeps the questions.
fn answering(action: ConflictAction, all: bool) -> (Ask, Arc<Mutex<Vec<Question>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let ask: Ask = Arc::new(move |q| {
        log.lock().unwrap().push(q);
        (action, all)
    });
    (ask, asked)
}

fn run(from: Endpoint, sources: &[&Path], to: Endpoint, dir: &Path, ask: Ask) -> Snapshot {
    let engine = Engine::default();
    let sources = sources.iter().map(|p| s(p)).collect();
    let id = engine.start(from, sources, to, s(dir), ask);
    engine.wait(id).expect("the transfer")
}

/// No part file anywhere under `dir`.
fn no_part_files(dir: &Path) {
    for entry in walk(dir) {
        let name = entry.file_name().unwrap().to_string_lossy().into_owned();
        assert!(!name.starts_with(names::PART_PREFIX), "a part file was left: {entry:?}");
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if e.file_type().unwrap().is_dir() {
            out.extend(walk(&p));
        }
        out.push(p);
    }
    out
}

/// A tree: `src/a.txt`, `src/sub/b.txt`, `src/sub/deeper/c.txt`.
fn tree(root: &Path) -> PathBuf {
    let src = root.join("src");
    std::fs::create_dir_all(src.join("sub").join("deeper")).unwrap();
    std::fs::write(src.join("a.txt"), "aaa").unwrap();
    std::fs::write(src.join("sub").join("b.txt"), "bbbb").unwrap();
    std::fs::write(src.join("sub").join("deeper").join("c.txt"), "c").unwrap();
    src
}

#[test]
fn copies_a_file_and_a_nested_folder_with_its_totals() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = tree(a.path());
    let (ask, asked) = answering(ConflictAction::Cancel, false);
    let snap = run(local("local"), &[&src], local("local"), b.path(), ask);
    assert_eq!(snap.state, State::Done, "{snap:?}");
    assert_eq!((snap.files_done, snap.files_total, snap.bytes_total), (3, Some(3), Some(8)));
    assert_eq!(snap.bytes_done, 8);
    let out = b.path().join("src");
    assert_eq!(std::fs::read_to_string(out.join("sub").join("deeper").join("c.txt")).unwrap(), "c");
    assert!(asked.lock().unwrap().is_empty());
    no_part_files(b.path());
}

#[test]
fn a_taken_name_asks_skip_keeps_replace_overwrites_keep_both_numbers() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = a.path().join("f.txt");
    std::fs::write(&file, "new").unwrap();
    let theirs = b.path().join("f.txt");
    for (action, want) in [(ConflictAction::Skip, "old"), (ConflictAction::Replace, "new")] {
        std::fs::write(&theirs, "old").unwrap();
        let (ask, asked) = answering(action, false);
        let snap = run(local("local"), &[&file], local("local"), b.path(), ask);
        assert_eq!(snap.state, State::Done);
        assert_eq!(std::fs::read_to_string(&theirs).unwrap(), want, "{action:?}");
        assert_eq!(asked.lock().unwrap().len(), 1);
    }
    std::fs::write(&theirs, "old").unwrap();
    let (ask, _) = answering(ConflictAction::KeepBoth, false);
    run(local("local"), &[&file], local("local"), b.path(), ask);
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "old");
    assert_eq!(std::fs::read_to_string(b.path().join("f (1).txt")).unwrap(), "new");
    no_part_files(b.path());
}

#[test]
fn an_answer_for_all_is_asked_once_and_cancel_ends_the_transfer() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let names = ["1.txt", "2.txt", "3.txt"];
    for n in names {
        std::fs::write(a.path().join(n), "new").unwrap();
        std::fs::write(b.path().join(n), "old").unwrap();
    }
    let sources: Vec<PathBuf> = names.iter().map(|n| a.path().join(n)).collect();
    let refs: Vec<&Path> = sources.iter().map(PathBuf::as_path).collect();
    let (ask, asked) = answering(ConflictAction::Skip, true);
    let snap = run(local("local"), &refs, local("local"), b.path(), ask);
    assert_eq!((snap.state, snap.skipped), (State::Done, 3));
    assert_eq!(asked.lock().unwrap().len(), 1, "an answer for all was asked again");
    let (ask, _) = answering(ConflictAction::Cancel, false);
    let snap = run(local("local"), &refs, local("local"), b.path(), ask);
    assert_eq!(snap.state, State::Cancelled);
    for n in names {
        assert_eq!(std::fs::read_to_string(b.path().join(n)).unwrap(), "old");
    }
    no_part_files(b.path());
}

#[test]
fn an_existing_folder_is_merged_into_without_a_question() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = tree(a.path());
    std::fs::create_dir_all(b.path().join("src").join("sub")).unwrap();
    std::fs::write(b.path().join("src").join("mine.txt"), "mine").unwrap();
    let (ask, asked) = answering(ConflictAction::Cancel, false);
    let snap = run(local("local"), &[&src], local("local"), b.path(), ask);
    assert_eq!(snap.state, State::Done);
    assert!(asked.lock().unwrap().is_empty());
    assert!(b.path().join("src").join("mine.txt").exists());
    assert!(b.path().join("src").join("sub").join("b.txt").exists());
}

#[test]
fn a_folder_onto_a_file_asks_about_the_file_and_skip_keeps_it() {
    // For a folder, Replace means merge: asked as one, the user's Replace would delete the file.
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = tree(a.path());
    std::fs::write(b.path().join("src"), "mine").unwrap();
    let (ask, asked) = answering(ConflictAction::Skip, false);
    let snap = run(local("local"), &[&src], local("local"), b.path(), ask);
    assert_eq!(snap.state, State::Done, "{snap:?}");
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert!(!asked[0].is_dir, "a file is in the way, not a folder");
    assert_eq!(std::fs::read_to_string(b.path().join("src")).unwrap(), "mine");
    no_part_files(b.path());
}

/// A save whose connection goes in the middle says so, and what it left is known again: nothing, a
/// part, or all of what it sent. Somebody else's text is not.
#[test]
fn what_a_save_that_broke_off_left_is_known_again() {
    use trunkr_core::file_stamp::SaveExpect;
    use trunkr_core::text_eol::Eol;
    use trunkr_sftp::text::{Saved, left_of, read_text, write_text};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    let path = s(&file);
    let mut fs = odd_fs(None, &[], false);
    for bytes in [0, 3, 100] {
        std::fs::write(&file, "before\n").unwrap();
        Arc::get_mut(&mut fs).unwrap().drops_after = Some(bytes);
        let expect = SaveExpect::Stamp(read_text(&*fs, &path).unwrap().stamp);
        let sent = "a\nb\n";
        let saved = write_text(&*fs, &path, sent, Eol::Crlf, expect);
        assert_eq!(saved, Saved::CutOff("Connection lost".into()));
        assert_eq!(std::fs::read(&file).unwrap(), b"a\r\nb\r\n"[..bytes.min(6)]);
        assert_eq!(write_text(&*fs, &path, sent, Eol::Crlf, expect), Saved::Conflict);
        let left = left_of(&*fs, &path, sent, Eol::Crlf).expect("its own");
        Arc::get_mut(&mut fs).unwrap().drops_after = None;
        let again = write_text(&*fs, &path, "a\nb\nc\n", Eol::Crlf, SaveExpect::Stamp(left));
        assert!(matches!(again, Saved::Written(_)));
        for other in ["a\n", "a\r\nb\r\nc", "x"] {
            std::fs::write(&file, other).unwrap();
            assert_eq!(left_of(&*fs, &path, sent, Eol::Crlf), None, "{other:?}");
        }
    }
}

#[test]
fn a_tree_is_deleted_without_a_look_at_each_file() {
    // A host is two round trips per file otherwise: a big folder takes minutes for nothing.
    let a = tempfile::tempdir().unwrap();
    let src = tree(a.path());
    let fs = odd_fs(None, &[], false);
    trunkr_sftp::fs::remove_tree(&*fs, &s(&src), &|| false).unwrap();
    assert!(!src.exists());
    // Two looks for each of the three folders (src, sub, deeper), none for the three files.
    assert_eq!(fs.lstats.load(Ordering::Relaxed), 6);
    // A folder the listing does not call one is looked at, not unlinked.
    let src = tree(a.path());
    let mut fs = odd_fs(None, &[], false);
    Arc::get_mut(&mut fs).unwrap().dirs_unknown = true;
    trunkr_sftp::fs::remove_tree(&*fs, &s(&src), &|| false).unwrap();
    assert!(!src.exists());
}

#[test]
fn a_folder_into_itself_or_a_file_onto_itself_is_left_alone() {
    let a = tempfile::tempdir().unwrap();
    let src = tree(a.path());
    let (ask, _) = answering(ConflictAction::Replace, true);
    let snap = run(local("local"), &[&src], local("local"), &src.join("sub"), ask.clone());
    assert_eq!(snap.failed, 1);
    assert!(snap.notes.iter().any(|n| n.contains("into itself")), "{:?}", snap.notes);
    assert!(!src.join("sub").join("src").exists());
    // The same file onto itself: skipped, even with Replace for all.
    let file = src.join("a.txt");
    let snap = run(local("local"), &[&file], local("local"), &src, ask);
    assert_eq!(snap.skipped, 1);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "aaa");
}

#[test]
fn a_destination_that_is_gone_fails_the_transfer() {
    let a = tempfile::tempdir().unwrap();
    let file = a.path().join("f");
    std::fs::write(&file, "x").unwrap();
    let (ask, _) = answering(ConflictAction::Cancel, false);
    let snap = run(local("local"), &[&file], local("local"), &a.path().join("gone"), ask);
    assert_eq!(snap.state, State::Failed);
    assert!(snap.error.unwrap().contains("does not exist"));
}

/// The local disk, but a read of one file fails, and a listing can carry names a hostile server
/// would send.
struct Odd {
    inner: LocalFs,
    unreadable: Option<String>,
    planted: Vec<String>,
    /// A replacing rename removes the old file and then fails, as a two-step one can.
    broken_replace: bool,
    /// How many folder listings were asked for.
    lists: AtomicUsize,
    /// How many looks at a path that never follow a link.
    lstats: AtomicUsize,
    /// The size the planted names claim.
    size: u64,
    /// Lists folders as `Kind::Other`, as a server that sends no permissions does.
    dirs_unknown: bool,
    /// Every file read goes on past its end, as from a server that never says EOF.
    endless: bool,
    /// The connection goes once so many bytes of a file are written.
    drops_after: Option<usize>,
    /// Somebody makes this file while another is read from here.
    made_meanwhile: Option<PathBuf>,
}

/// Reads a file, and makes the other once the data is on its way.
struct Making(Box<dyn ReadFile>, PathBuf);

impl ReadFile for Making {
    fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        let chunk = self.0.next_chunk()?;
        std::fs::write(&self.1, "old").unwrap();
        Ok(chunk)
    }
}

/// Writes what fits into its bytes, then the connection is gone.
struct Dropping(Box<dyn WriteFile>, usize);

impl WriteFile for Dropping {
    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.0.write(&data[..self.1.min(data.len())])?;
        Err(Error::new(ErrorKind::Disconnected, "Connection lost"))
    }
    fn finish(self: Box<Self>, mtime_ms: Option<f64>) -> Result<FsStat> {
        self.0.finish(mtime_ms)
    }
}

/// A file that never ends, up to 96 MiB: past the 64 MiB the engine takes beyond a listed size,
/// and still an end, so a missing bound fails the test rather than fill the disk.
struct Endless(u64);

impl ReadFile for Endless {
    fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        if self.0 >= 96 << 20 {
            return Ok(None);
        }
        self.0 += 1 << 20;
        Ok(Some(vec![0; 1 << 20]))
    }
}

impl Fs for Odd {
    fn remote(&self) -> bool {
        self.inner.remote()
    }
    fn windows(&self) -> bool {
        self.inner.windows()
    }
    fn folds_case(&self) -> bool {
        self.inner.folds_case()
    }
    fn list(&self, dir: &str, limit: usize) -> Result<Listing> {
        self.lists.fetch_add(1, Ordering::Relaxed);
        let mut l = self.inner.list(dir, limit)?;
        for e in l.entries.iter_mut().filter(|e| self.dirs_unknown && e.kind == Kind::Dir) {
            e.kind = Kind::Other;
        }
        for name in &self.planted {
            let kind = Kind::File;
            let e = Entry {
                name: name.clone(),
                kind,
                link_to: None,
                size: self.size,
                mtime_ms: None,
                mode: None,
            };
            l.entries.push(e);
        }
        Ok(l)
    }
    fn stat(&self, p: &str) -> Result<Option<FsStat>> {
        self.inner.stat(p)
    }
    fn lstat(&self, p: &str) -> Result<Option<FsStat>> {
        self.lstats.fetch_add(1, Ordering::Relaxed);
        self.inner.lstat(p)
    }
    fn realpath(&self, p: &str) -> Result<String> {
        self.inner.realpath(p)
    }
    fn mkdir(&self, p: &str) -> Result<()> {
        self.inner.mkdir(p)
    }
    fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.inner.rename(from, to)
    }
    fn rename_replacing(&self, from: &str, to: &str) -> Result<()> {
        if self.broken_replace {
            self.inner.unlink(to)?;
            return Err(Error::new(ErrorKind::Failed, "rename failed after the old file went"));
        }
        self.inner.rename_replacing(from, to)
    }
    fn unlink(&self, p: &str) -> Result<()> {
        self.inner.unlink(p)
    }
    fn rmdir(&self, p: &str) -> Result<()> {
        self.inner.rmdir(p)
    }
    fn chmod(&self, p: &str, mode: u32) -> Result<()> {
        self.inner.chmod(p, mode)
    }
    fn create_file(&self, p: &str) -> Result<()> {
        self.inner.create_file(p)
    }
    fn home(&self) -> Result<String> {
        self.inner.home()
    }
    fn open_read(&self, p: &str) -> Result<Box<dyn ReadFile>> {
        if self.unreadable.as_deref() == Some(p) {
            return Err(Error::new(ErrorKind::Permission, "Permission denied"));
        }
        if self.endless {
            return Ok(Box::new(Endless(0)));
        }
        let file = self.inner.open_read(p)?;
        Ok(match &self.made_meanwhile {
            Some(other) => Box::new(Making(file, other.clone())),
            None => file,
        })
    }
    fn create(&self, p: &str, mode: Option<u32>) -> Result<Box<dyn WriteFile>> {
        let file = self.inner.create(p, mode)?;
        Ok(match self.drops_after {
            Some(bytes) => Box::new(Dropping(file, bytes)),
            None => file,
        })
    }
    fn create_new(&self, p: &str, mode: Option<u32>) -> Result<Box<dyn WriteFile>> {
        self.inner.create_new(p, mode)
    }
    fn windows_host(&self) -> bool {
        self.inner.windows_host()
    }
    fn normalize(&self, p: &str) -> String {
        self.inner.normalize(p)
    }
}

fn odd_fs(unreadable: Option<String>, planted: &[&str], broken_replace: bool) -> Arc<Odd> {
    let planted = planted.iter().map(|n| n.to_string()).collect();
    let (lists, lstats) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let inner = LocalFs::default();
    let (size, dirs_unknown, endless) = (1, false, false);
    Arc::new(Odd {
        inner,
        unreadable,
        planted,
        broken_replace,
        lists,
        lstats,
        size,
        dirs_unknown,
        endless,
        drops_after: None,
        made_meanwhile: None,
    })
}

fn odd(unreadable: Option<String>, planted: &[&str]) -> Endpoint {
    Endpoint { fs: odd_fs(unreadable, planted, false), label: "Odd".into(), id: "odd".into() }
}

#[test]
fn sizes_a_server_lies_about_do_not_overflow_the_total() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = a.path().join("src");
    std::fs::create_dir(&src).unwrap();
    let mut fs = odd_fs(None, &["big1", "big2"], false);
    Arc::get_mut(&mut fs).unwrap().size = u64::MAX;
    let from = Endpoint { fs, label: "Odd".into(), id: "odd".into() };
    let (ask, _) = answering(ConflictAction::Cancel, false);
    let engine = Engine::default();
    let id = engine.start(from, vec![s(&src)], local("local"), s(b.path()), ask);
    // Polled, never waited on: an overflow ends the transfer's thread and the row runs for ever.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let snap = loop {
        let snap = engine.snapshot().into_iter().find(|r| r.id == id).unwrap();
        if snap.state.finished() || std::time::Instant::now() > until {
            break snap;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(snap.state.finished(), "{snap:?}");
}

#[test]
fn a_file_far_past_its_listed_size_fails_and_leaves_nothing() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = a.path().join("f.txt");
    std::fs::write(&file, "hello").unwrap();
    let mut fs = odd_fs(None, &[], false);
    Arc::get_mut(&mut fs).unwrap().endless = true;
    let from = Endpoint { fs, label: "Odd".into(), id: "odd".into() };
    let (ask, _) = answering(ConflictAction::Cancel, false);
    let snap = run(from, &[&file], local("local"), b.path(), ask);
    assert_eq!((snap.state, snap.failed), (State::Done, 1), "{snap:?}");
    assert_eq!(snap.notes, ["files larger than listed"]);
    assert!(!b.path().join("f.txt").exists());
    no_part_files(b.path());
}

#[test]
fn replace_keeps_the_original_when_the_source_cannot_be_read() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = a.path().join("f.txt");
    std::fs::write(&file, "new").unwrap();
    std::fs::write(b.path().join("f.txt"), "precious").unwrap();
    let (ask, _) = answering(ConflictAction::Replace, false);
    let snap = run(odd(Some(s(&file)), &[]), &[&file], local("local"), b.path(), ask);
    assert_eq!((snap.state, snap.failed), (State::Done, 1));
    assert_eq!(std::fs::read_to_string(b.path().join("f.txt")).unwrap(), "precious");
    no_part_files(b.path());
}

#[test]
fn a_replace_that_removed_the_old_file_keeps_the_new_one() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = a.path().join("f.txt");
    std::fs::write(&file, "new").unwrap();
    std::fs::write(b.path().join("f.txt"), "old").unwrap();
    let dest = Endpoint { fs: odd_fs(None, &[], true), label: "Odd".into(), id: "odd".into() };
    let (ask, _) = answering(ConflictAction::Replace, false);
    let snap = run(local("local"), &[&file], dest, b.path(), ask);
    assert_eq!(snap.failed, 1, "{snap:?}");
    // The old file is gone; the new bytes are still on disk, and the notes say where.
    let kept: Vec<PathBuf> = walk(b.path());
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), "new");
    assert!(snap.notes.iter().any(|n| n.contains("kept as")), "{:?}", snap.notes);
}

/// The same where the name was free as the copy began, and the question came only at its end.
#[test]
fn a_replace_answered_after_the_copy_keeps_the_new_one_too() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = a.path().join("f.txt");
    std::fs::write(&file, "new").unwrap();
    let mut source = odd_fs(None, &[], false);
    Arc::get_mut(&mut source).unwrap().made_meanwhile = Some(b.path().join("f.txt"));
    let from = Endpoint { fs: source, label: "Local".into(), id: "local".into() };
    let dest = Endpoint { fs: odd_fs(None, &[], true), label: "Odd".into(), id: "odd".into() };
    let (ask, asked) = answering(ConflictAction::Replace, false);
    let snap = run(from, &[&file], dest, b.path(), ask);
    assert_eq!((snap.failed, asked.lock().unwrap().len()), (1, 1), "{snap:?}");
    let kept: Vec<PathBuf> = walk(b.path());
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), "new");
    assert!(snap.notes.iter().any(|n| n.contains("kept as")), "{:?}", snap.notes);
}

#[test]
fn cancelling_a_transfer_ends_the_question_it_waits_on() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = a.path().join("f.txt");
    std::fs::write(&file, "new").unwrap();
    std::fs::write(b.path().join("f.txt"), "old").unwrap();
    // An asker that never gets an answer from its user: it waits until the transfer is cancelled.
    let ask: Ask = Arc::new(|q: Question| {
        while !q.cancelled.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        (ConflictAction::Cancel, false)
    });
    let engine = Engine::default();
    let id = engine.start(local("local"), vec![s(&file)], local("local"), s(b.path()), ask);
    std::thread::sleep(std::time::Duration::from_millis(200));
    engine.cancel(id);
    let snap = engine.wait(id).unwrap();
    assert_eq!(snap.state, State::Cancelled);
    assert_eq!(std::fs::read_to_string(b.path().join("f.txt")).unwrap(), "old");
    no_part_files(b.path());
}

/// A side whose file system the test can count the holders of.
fn counted(id: &str) -> (Endpoint, Arc<LocalFs>) {
    let fs = Arc::new(LocalFs::default());
    (Endpoint { fs: fs.clone(), label: "Local".into(), id: id.into() }, fs)
}

#[test]
fn a_finished_transfer_lets_go_of_its_sides_and_keeps_its_row() {
    // A host's `Fs` owns its ssh process: a finished row that held it would keep that ssh alive
    // until Clear finished, the window closed or not.
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = tree(a.path());
    let ((from, from_fs), (to, to_fs)) = (counted("local"), counted("local"));
    let (ask, _) = answering(ConflictAction::Cancel, false);
    let engine = Engine::default();
    let id = engine.start(from, vec![s(&src)], to, s(b.path()), ask.clone());
    let snap = engine.wait(id).unwrap();
    assert_eq!(snap.state, State::Done, "{snap:?}");
    assert_eq!(Arc::strong_count(&from_fs), 1, "the source side is still held");
    assert_eq!(Arc::strong_count(&to_fs), 1, "the destination side is still held");
    assert_eq!(Arc::strong_count(&ask), 1, "the asker is still held");
    assert_eq!(
        engine.snapshot().iter().map(|r| (r.id, r.state)).collect::<Vec<_>>(),
        [(id, State::Done)]
    );
}

#[test]
fn a_transfer_cancelled_while_queued_lets_go_of_its_sides() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = a.path().join("f.txt");
    std::fs::write(&file, "new").unwrap();
    std::fs::write(b.path().join("f.txt"), "old").unwrap();
    // Two transfers that wait on a question until they are cancelled fill every running slot.
    let ask: Ask = Arc::new(|q: Question| {
        while !q.cancelled.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        (ConflictAction::Cancel, false)
    });
    let engine = Engine::default();
    let start =
        |end: Endpoint| engine.start(end, vec![s(&file)], local("local"), s(b.path()), ask.clone());
    let busy = [start(local("local")), start(local("local"))];
    let (queued_end, queued_fs) = counted("local");
    let queued = start(queued_end);
    std::thread::sleep(std::time::Duration::from_millis(200));
    let state = |id| engine.snapshot().into_iter().find(|r| r.id == id).unwrap().state;
    assert_eq!(state(queued), State::Queued);
    assert_eq!(Arc::strong_count(&queued_fs), 2, "a queued transfer holds its side");
    engine.cancel(queued);
    assert_eq!(state(queued), State::Cancelled);
    assert_eq!(
        Arc::strong_count(&queued_fs),
        1,
        "a cancelled queued transfer still holds its side"
    );
    for id in busy {
        engine.cancel(id);
        assert_eq!(engine.wait(id).unwrap().state, State::Cancelled);
    }
    assert_eq!(std::fs::read_to_string(b.path().join("f.txt")).unwrap(), "old");
}

/// The app ends: every transfer stops, and one that waited does not start in the place of another.
#[test]
fn cancel_all_stops_every_transfer_and_starts_none() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = a.path().join("f.txt");
    std::fs::write(&file, "new").unwrap();
    std::fs::write(b.path().join("f.txt"), "old").unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let ask: Ask = Arc::new(move |q: Question| {
        count.fetch_add(1, Ordering::Relaxed);
        while !q.cancelled.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        (ConflictAction::Cancel, false)
    });
    let engine = Engine::default();
    for _ in 0..4 {
        engine.start(local("local"), vec![s(&file)], local("local"), s(b.path()), ask.clone());
    }
    let within = |over: &dyn Fn() -> bool| {
        (0..500).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            over()
        })
    };
    assert!(within(&|| asked.load(Ordering::Relaxed) == 2), "two of them run");
    engine.cancel_all();
    assert!(within(&|| !engine.is_running()), "a transfer runs on");
    let states: Vec<State> = engine.snapshot().iter().map(|row| row.state).collect();
    assert_eq!(states, [State::Cancelled; 4]);
    assert_eq!(asked.load(Ordering::Relaxed), 2, "one that waited has started");
    assert_eq!(std::fs::read_to_string(b.path().join("f.txt")).unwrap(), "old");
    no_part_files(b.path());
}

#[test]
fn hostile_names_from_the_source_are_skipped_and_counted_never_written() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = a.path().join("src");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("ok.txt"), "ok").unwrap();
    // What a server could send: a path, a parent, and (on Windows) names Windows cannot keep.
    let mut planted = vec!["../escape", "a/b", ".."];
    if cfg!(windows) {
        planted.extend(["CON", "x:y", "trailing."]);
    }
    let (ask, _) = answering(ConflictAction::Cancel, false);
    let snap = run(odd(None, &planted), &[&src], local("local"), b.path(), ask);
    assert_eq!(snap.state, State::Done, "{snap:?}");
    assert_eq!(snap.skipped as usize, planted.len());
    let written: Vec<_> = walk(b.path());
    assert_eq!(written.len(), 2, "{written:?}"); // src and src/ok.txt
    assert!(!a.path().join("escape").exists());
}

#[test]
fn keep_both_never_overwrites_a_file() {
    for _ in 0..10 {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let names: Vec<String> = (0..12).map(|i| format!("{i}.txt")).collect();
        for n in &names {
            std::fs::write(a.path().join(n), format!("new {n}")).unwrap();
            std::fs::write(b.path().join(n), "old").unwrap();
        }
        // A name the counter would pick is taken too.
        std::fs::write(b.path().join("0 (1).txt"), "old").unwrap();
        let sources: Vec<PathBuf> = names.iter().map(|n| a.path().join(n)).collect();
        let refs: Vec<&Path> = sources.iter().map(PathBuf::as_path).collect();
        let (ask, _) = answering(ConflictAction::KeepBoth, true);
        let fs = odd_fs(None, &[], false);
        let dest = Endpoint { fs: fs.clone(), label: "Odd".into(), id: "odd".into() };
        let snap = run(local("local"), &refs, dest, b.path(), ask);
        assert_eq!((snap.state, snap.files_done), (State::Done, 12));
        // The destination is listed once for all twelve, not once per file.
        assert_eq!(fs.lists.load(Ordering::Relaxed), 1);
        let olds =
            walk(b.path()).iter().filter(|p| std::fs::read_to_string(p).unwrap() == "old").count();
        assert_eq!(olds, 13, "an existing file was overwritten");
        assert_eq!(std::fs::read_to_string(b.path().join("0 (2).txt")).unwrap(), "new 0.txt");
    }
}

/// A private key stays private on the way: the part file has the source's bits from its first
/// moment, never the side's default (0644 under the usual umask).
#[cfg(unix)]
#[test]
fn a_private_file_is_never_readable_by_others_on_the_way() {
    use std::os::unix::fs::PermissionsExt;
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let key = a.path().join("id_ed25519");
    std::fs::write(&key, "secret").unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let (ask, _) = answering(ConflictAction::Cancel, false);
    let snap = run(local("local"), &[&key], local("local"), b.path(), ask);
    assert_eq!(snap.state, State::Done);
    let mode = std::fs::metadata(b.path().join("id_ed25519")).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    // A read-only source: the copy keeps its time and is the owner's to write.
    let ro = a.path().join("ro.txt");
    std::fs::write(&ro, "ro").unwrap();
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
    std::fs::File::options().write(true).open(&ro).unwrap().set_modified(old).unwrap();
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o444)).unwrap();
    let (ask, _) = answering(ConflictAction::Cancel, false);
    run(local("local"), &[&ro], local("local"), b.path(), ask);
    let meta = std::fs::metadata(b.path().join("ro.txt")).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o644);
    assert_eq!(meta.modified().unwrap(), old);
}

#[cfg(windows)]
#[test]
fn a_tree_is_deleted_whole_and_a_link_in_it_only_as_a_link() {
    let a = tempfile::tempdir().unwrap();
    let src = tree(a.path());
    let outside = a.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), "keep").unwrap();
    let link = src.join("link");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J", &s(&link), &s(&outside)])
        .output()
        .unwrap();
    assert!(made.status.success());
    trunkr_sftp::fs::remove_tree(&LocalFs::default(), &s(&src), &|| false).unwrap();
    assert!(!src.exists());
    assert_eq!(std::fs::read_to_string(outside.join("keep.txt")).unwrap(), "keep");
}

#[cfg(windows)]
#[test]
fn a_link_inside_a_folder_is_not_followed() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = tree(a.path());
    let secret = a.path().join("secret");
    std::fs::create_dir(&secret).unwrap();
    std::fs::write(secret.join("id_ed25519"), "key").unwrap();
    let link = src.join("ssh");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J", &s(&link), &s(&secret)])
        .output()
        .unwrap();
    assert!(made.status.success());
    let (ask, _) = answering(ConflictAction::Cancel, false);
    let snap = run(local("local"), &[&src], local("local"), b.path(), ask);
    assert_eq!(snap.state, State::Done);
    assert!(snap.notes.iter().any(|n| n.contains("not followed")), "{:?}", snap.notes);
    assert!(!b.path().join("src").join("ssh").exists());
    assert_eq!(snap.files_done, 3);
}

// ---- through sftp-server -------------------------------------------------------------------------

fn server() -> Option<PathBuf> {
    [
        r"C:\Windows\System32\OpenSSH\sftp-server.exe",
        "/usr/lib/openssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.is_file())
}

fn remote_path(dir: &Path) -> String {
    let p = s(dir).replace('\\', "/");
    if cfg!(windows) { format!("/{p}") } else { p }
}

/// A junction on a Windows host is no folder of the tree that is copied from there.
#[cfg(windows)]
#[test]
fn a_junction_on_a_windows_host_is_not_followed() {
    let Some(server) = server() else { return };
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = tree(a.path());
    let shared = a.path().join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::write(shared.join("big.bin"), "big").unwrap();
    // Not of the same second as the junction to it.
    let mut open = std::fs::OpenOptions::new();
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut open, 0x0200_0000);
    let folder = open.write(true).open(&shared).unwrap();
    folder.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1 << 30)).unwrap();
    drop(folder);
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J", &s(&src.join("link")), &s(&shared)])
        .output()
        .unwrap();
    assert!(made.status.success());
    let session = trunkr_sftp::connect::start(&server, &[], &[]).unwrap();
    let fs = Arc::new(RemoteFs::with_home(session, &remote_path(a.path())));
    let host = Endpoint { fs, label: "host".into(), id: "c1".into() };
    let engine = Engine::default();
    let (ask, _) = answering(ConflictAction::Cancel, false);
    let id = engine.start(host, vec![remote_path(&src)], local("local"), s(b.path()), ask);
    let snap = engine.wait(id).unwrap();
    assert_eq!((snap.state, snap.files_done), (State::Done, 3), "{snap:?}");
    assert!(snap.notes.iter().any(|n| n.contains("not followed")), "{:?}", snap.notes);
    assert!(b.path().join("src").is_dir() && !b.path().join("src").join("link").exists());
}

#[test]
fn a_folder_goes_up_and_comes_back_byte_for_byte() {
    let Some(server) = server() else { return };
    let session = trunkr_sftp::connect::start(&server, &[], &[]).unwrap();
    let host =
        Endpoint { fs: Arc::new(RemoteFs::new(session)), label: "host".into(), id: "c1".into() };
    let (a, up, down) =
        (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = tree(a.path());
    let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(src.join("big.bin"), &big).unwrap();
    let engine = Engine::default();
    let (ask, _) = answering(ConflictAction::Cancel, false);
    let id = engine.start(
        local("local"),
        vec![s(&src)],
        host.clone(),
        remote_path(up.path()),
        ask.clone(),
    );
    let snap = engine.wait(id).unwrap();
    assert_eq!((snap.state, snap.files_done), (State::Done, 4), "{snap:?}");
    let id = engine.start(
        host.clone(),
        vec![format!("{}/src", remote_path(up.path()))],
        local("local"),
        s(down.path()),
        ask.clone(),
    );
    let snap = engine.wait(id).unwrap();
    assert_eq!((snap.state, snap.files_done), (State::Done, 4), "{snap:?}");
    assert_eq!(std::fs::read(down.path().join("src").join("big.bin")).unwrap(), big);
    assert_eq!(
        std::fs::read_to_string(down.path().join("src").join("sub").join("b.txt")).unwrap(),
        "bbbb"
    );
    no_part_files(up.path());
    no_part_files(down.path());
    // Host to host on one connection.
    let id = engine.start(
        host.clone(),
        vec![format!("{}/src/a.txt", remote_path(up.path()))],
        host,
        format!("{}/src/sub", remote_path(up.path())),
        ask,
    );
    assert_eq!(engine.wait(id).unwrap().state, State::Done);
    assert_eq!(
        std::fs::read_to_string(up.path().join("src").join("sub").join("a.txt")).unwrap(),
        "aaa"
    );
}

/// OpenSSH's sftp-server on Windows takes `\\` as a separator: a name with one would lead out of
/// the destination folder there (the review reproduced it). A host that answers `/C:/…` gets
/// Windows' rules.
#[cfg(windows)]
#[test]
fn a_name_with_a_backslash_never_reaches_a_windows_host() {
    let Some(server) = server() else { return };
    let session = trunkr_sftp::connect::start(&server, &[], &[]).unwrap();
    let home = session.realpath(".").unwrap();
    assert!(trunkr_sftp::fs::windows_home(&home), "{home}");
    let host = RemoteFs::with_home(session, &home);
    let dest = Endpoint { fs: Arc::new(host), label: "host".into(), id: "c1".into() };
    let (a, up) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = a.path().join("src");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("ok.txt"), "ok").unwrap();
    let inner = up.path().join("in");
    std::fs::create_dir(&inner).unwrap();
    let planted = ["..\\..\\escape.txt", "a:b"];
    let (ask, _) = answering(ConflictAction::Cancel, false);
    let snap = run(odd(None, &planted), &[&src], dest, &inner, ask);
    assert_eq!((snap.state, snap.skipped), (State::Done, 2), "{snap:?}");
    assert!(!up.path().join("escape.txt").exists());
    assert!(!a.path().join("escape.txt").exists());
    assert!(inner.join("src").join("ok.txt").exists());
}

#[test]
fn a_connection_that_never_speaks_can_be_stopped() {
    let (program, args): (&str, Vec<String>) = if cfg!(windows) {
        ("powershell", vec!["-NoProfile".into(), "-Command".into(), "Start-Sleep 30".into()])
    } else {
        ("sleep", vec!["30".into()])
    };
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let started = std::time::Instant::now();
    let result =
        trunkr_sftp::connect::start_until(Path::new(program), &args, &[], Some(stop), |_| ());
    assert!(result.is_err());
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
}

#[test]
fn a_lost_connection_fails_the_transfer_with_a_reason() {
    let Some(server) = server() else { return };
    let session = trunkr_sftp::connect::start(&server, &[], &[]).unwrap();
    let host = Endpoint {
        fs: Arc::new(RemoteFs::new(session.clone())),
        label: "host".into(),
        id: "c1".into(),
    };
    let (a, up) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = a.path().join("f");
    std::fs::write(&file, "x").unwrap();
    session.disconnect();
    // The reader sees the end of the output and says so to everyone after.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while session.closed().is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let (ask, _) = answering(ConflictAction::Cancel, false);
    let engine = Engine::default();
    let id = engine.start(local("local"), vec![s(&file)], host, remote_path(up.path()), ask);
    let snap = engine.wait(id).unwrap();
    assert_eq!(snap.state, State::Failed);
    assert!(snap.error.is_some_and(|e| !e.is_empty()));
    assert_eq!(session.lstat("/").unwrap_err().kind, ErrorKind::Disconnected);
}

/// A source that makes a tree up: below its root a chain of [`DEEP_LEVELS`] folders with long
/// names, and [`DEEP_FILES`] files at the bottom. Few items, but each holds its whole long path.
struct Deep {
    inner: LocalFs,
    name: String,
}

const DEEP_LEVELS: usize = 250;
const DEEP_FILES: usize = 2000;

impl Fs for Deep {
    fn remote(&self) -> bool {
        self.inner.remote()
    }
    fn windows(&self) -> bool {
        self.inner.windows()
    }
    fn folds_case(&self) -> bool {
        self.inner.folds_case()
    }
    fn list(&self, dir: &str, _limit: usize) -> Result<Listing> {
        let entry = |name: String, kind| Entry {
            name,
            kind,
            link_to: None,
            size: 1,
            mtime_ms: None,
            mode: None,
        };
        let entries = if dir.matches(&self.name).count() < DEEP_LEVELS {
            vec![entry(self.name.clone(), Kind::Dir)]
        } else {
            (0..DEEP_FILES).map(|i| entry(format!("f{i}"), Kind::File)).collect()
        };
        Ok(Listing { path: dir.into(), entries, truncated: false, invalid: 0 })
    }
    fn stat(&self, p: &str) -> Result<Option<FsStat>> {
        self.inner.stat(p)
    }
    fn lstat(&self, p: &str) -> Result<Option<FsStat>> {
        self.inner.lstat(p)
    }
    fn realpath(&self, p: &str) -> Result<String> {
        self.inner.realpath(p)
    }
    fn mkdir(&self, p: &str) -> Result<()> {
        self.inner.mkdir(p)
    }
    fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.inner.rename(from, to)
    }
    fn rename_replacing(&self, from: &str, to: &str) -> Result<()> {
        self.inner.rename_replacing(from, to)
    }
    fn unlink(&self, p: &str) -> Result<()> {
        self.inner.unlink(p)
    }
    fn rmdir(&self, p: &str) -> Result<()> {
        self.inner.rmdir(p)
    }
    fn chmod(&self, p: &str, mode: u32) -> Result<()> {
        self.inner.chmod(p, mode)
    }
    fn create_file(&self, p: &str) -> Result<()> {
        self.inner.create_file(p)
    }
    fn home(&self) -> Result<String> {
        self.inner.home()
    }
    fn open_read(&self, p: &str) -> Result<Box<dyn ReadFile>> {
        self.inner.open_read(p)
    }
    fn create(&self, p: &str, mode: Option<u32>) -> Result<Box<dyn WriteFile>> {
        self.inner.create(p, mode)
    }
    fn create_new(&self, p: &str, mode: Option<u32>) -> Result<Box<dyn WriteFile>> {
        self.inner.create_new(p, mode)
    }
    fn windows_host(&self) -> bool {
        self.inner.windows_host()
    }
    fn normalize(&self, p: &str) -> String {
        self.inner.normalize(p)
    }
}

#[test]
fn a_made_up_tree_of_long_paths_fails_the_walk_before_it_eats_the_memory() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = a.path().join("src");
    std::fs::create_dir(&src).unwrap();
    // Far below the item cap, yet about 280 MB of paths.
    let deep = Deep { inner: LocalFs::default(), name: "d".repeat(250) };
    let from = Endpoint { fs: Arc::new(deep), label: "Deep".into(), id: "deep".into() };
    let (ask, _) = answering(ConflictAction::Cancel, false);
    let snap = run(from, &[&src], local("local"), b.path(), ask);
    assert_eq!(snap.state, State::Failed, "{snap:?}");
    assert_eq!(snap.error.as_deref(), Some("Too many files in one transfer"));
    assert!(walk(b.path()).is_empty(), "nothing is written before the walk is whole");
}
