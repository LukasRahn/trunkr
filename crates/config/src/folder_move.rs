//! The disk's side of folders that get another name ([`trunkr_core::folder_move`]): the renames
//! themselves, all or none, and the file that tells the next start of one that was cut off.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use trunkr_core::folder_move::{Journal, Moves, Seen};
use trunkr_core::workspace_files::same_file;

use crate::atomic::write_atomic;
use crate::format::{parse, to_pretty};

/// What a journal's file in the data folder is called, before and after the time it began. Each has its
/// own: one whose drive is away waits for its folders, and another folder can be renamed meanwhile.
const FILE: (&str, &str) = ("folder-move-", ".json");

/// How long a folder is tried that something holds: a virus scanner, the search index and a program
/// that is just ending let go in a moment.
pub const PATIENCE: Duration = Duration::from_secs(5);
const TRY_AGAIN: Duration = Duration::from_millis(100);

fn file_of(data: &Path, journal: &Journal) -> PathBuf {
    data.join(format!("{}{}{}", FILE.0, journal.at_ms, FILE.1))
}

/// Writes `journal` into the data folder `data`, over what it said before.
pub fn write(data: &Path, journal: &Journal) -> io::Result<()> {
    write_atomic(&file_of(data, journal), to_pretty(&journal.to_json()).as_bytes())
}

/// The renames that were cut off, the oldest first. A file that does not read says nothing of the
/// folders, and nothing is done about it.
pub fn read(data: &Path, windows: bool) -> Vec<Journal> {
    let its = |name: &str| name.starts_with(FILE.0) && name.ends_with(FILE.1);
    let one = |entry: fs::DirEntry| {
        let text = fs::read_to_string(entry.path()).ok()?;
        Journal::from_json(&parse(&text).ok()?, windows)
    };
    let all = fs::read_dir(data).into_iter().flatten().flatten();
    let mut all: Vec<Journal> =
        all.filter(|e| its(&e.file_name().to_string_lossy())).filter_map(one).collect();
    all.sort_by_key(|journal| journal.at_ms);
    all
}

/// The rename of `journal` is over: the next start has nothing to do for it.
pub fn clear(data: &Path, journal: &Journal) -> io::Result<()> {
    match fs::remove_file(file_of(data, journal)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// What there is of each folder in `moves`, for [`Journal::plan`].
pub fn seen(moves: &Moves) -> Vec<Seen> {
    moves.folders().map(|(old, new)| seen_at(Path::new(&old), Path::new(&new))).collect()
}

fn seen_at(old: &Path, new: &Path) -> Seen {
    // Never through a link: it is not the folder that was renamed.
    let folder = |path: &Path| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir());
    let repository = |path: &Path| fs::symlink_metadata(path.join(".git")).is_ok();
    match (folder(old), folder(new)) {
        (false, false) => Seen::None,
        (true, false) => Seen::Old,
        (false, true) => Seen::New,
        // One folder that only changes its case, which the disk takes in any.
        (true, true) if same_file(old, new) => {
            if is_spelled(new) {
                Seen::New
            } else {
                Seen::Old
            }
        }
        // A program made an empty one again, or put its own files into one.
        (true, true) => match (repository(old), repository(new)) {
            (true, false) => Seen::Old,
            (false, true) => Seen::New,
            _ => Seen::Both,
        },
    }
}

/// Whether the disk has `path` under exactly this name.
fn is_spelled(path: &Path) -> bool {
    let named = |name: &OsStr| path.file_name() == Some(name);
    let all = path.parent().and_then(|folder| fs::read_dir(folder).ok());
    all.into_iter().flatten().flatten().any(|entry| named(&entry.file_name()))
}

/// Why [`rename`] renamed nothing.
#[derive(Debug)]
pub struct Stopped {
    /// The folder that could not get its new name.
    pub folder: PathBuf,
    pub error: io::Error,
    /// A folder before it could not get its old name back: the journal stays, and the next try or the
    /// next start goes on.
    pub half: bool,
}

impl Stopped {
    /// Something is there under the new name already.
    pub fn is_taken(&self) -> bool {
        self.error.kind() == ErrorKind::AlreadyExists
    }

    /// Another program may be the reason.
    pub fn is_held(&self) -> bool {
        is_held(&self.error)
    }
}

/// Renames the folders of `moves`, each tried for `patience` while something holds it. One that has its
/// new name is done, and one that is not there is left out, as the folder of the worktrees often is.
/// Where one cannot be renamed, those before it get their old name back.
pub fn rename(moves: &Moves, patience: Duration) -> Result<(), Stopped> {
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (old, new) in moves.folders() {
        let (old, new) = (PathBuf::from(old), PathBuf::from(new));
        let renamed = match seen_at(&old, &new) {
            Seen::New | Seen::None => continue,
            // The system may put a folder in the place of an empty one.
            _ if fs::symlink_metadata(&new).is_ok() && !same_file(&old, &new) => {
                Err(ErrorKind::AlreadyExists.into())
            }
            _ => rename_patiently(&old, &new, patience),
        };
        if let Err(error) = renamed {
            let back = |(old, new): &(PathBuf, PathBuf)| rename_patiently(new, old, patience);
            // Not `any`, which stops at the first.
            let half = done.iter().rev().map(back).filter(Result::is_err).count() > 0;
            return Err(Stopped { folder: old, error, half });
        }
        done.push((old, new));
    }
    Ok(())
}

fn rename_patiently(from: &Path, to: &Path, patience: Duration) -> io::Result<()> {
    let until = Instant::now() + patience;
    loop {
        match fs::rename(from, to) {
            Err(e) if is_held(&e) && Instant::now() < until => thread::sleep(TRY_AGAIN),
            done => return done,
        }
    }
}

/// Whether another program may be the reason. Windows says "access denied" of a folder with an open file
/// in it, or that somebody else uses it.
fn is_held(e: &io::Error) -> bool {
    const SHARING_VIOLATION: i32 = 32;
    cfg!(windows)
        && (e.kind() == ErrorKind::PermissionDenied || e.raw_os_error() == Some(SHARING_VIOLATION))
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::folder_move::Plan;

    /// A repository and the folder of its worktrees in `root`, and the rename of both.
    fn shop(root: &Path) -> Moves {
        fs::create_dir_all(root.join("shop/.git")).unwrap();
        fs::write(root.join("shop/a.txt"), "a").unwrap();
        fs::create_dir_all(root.join("shop.worktrees/fix")).unwrap();
        fs::create_dir_all(root.join("shop-old")).unwrap();
        moves(root, "store")
    }

    fn moves(root: &Path, name: &str) -> Moves {
        Moves::rename(&root.join("shop").to_string_lossy(), name, true, cfg!(windows))
    }

    fn names(root: &Path) -> Vec<String> {
        let all = fs::read_dir(root).unwrap().flatten();
        let mut all: Vec<_> = all.map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        all.sort();
        all
    }

    #[test]
    fn a_folder_and_its_worktrees_get_the_new_name_and_the_old_one_again() {
        let tmp = tempfile::tempdir().unwrap();
        let there = shop(tmp.path());
        assert_eq!(seen(&there), [Seen::Old, Seen::Old]);
        rename(&there, Duration::ZERO).unwrap();
        assert_eq!(names(tmp.path()), ["shop-old", "store", "store.worktrees"]);
        assert_eq!(seen(&there), [Seen::New, Seen::New]);
        rename(&there, Duration::ZERO).expect("again: nothing left to do");
        rename(&there.back(), Duration::ZERO).unwrap();
        assert_eq!(names(tmp.path()), ["shop", "shop-old", "shop.worktrees"]);
        fs::remove_dir_all(tmp.path().join("shop.worktrees")).unwrap();
        rename(&there, Duration::ZERO).expect("it has no worktrees");
        assert_eq!(names(tmp.path()), ["shop-old", "store"]);
        assert_eq!(seen(&there), [Seen::New, Seen::None]);
    }

    #[test]
    fn a_name_that_is_taken_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let there = shop(tmp.path());
        // The second one: the first gets its old name back. An empty folder is taken too.
        fs::create_dir(tmp.path().join("store.worktrees")).unwrap();
        let stopped = rename(&there, Duration::ZERO).unwrap_err();
        assert!(stopped.is_taken() && !stopped.half, "{stopped:?}");
        assert_eq!(stopped.folder, tmp.path().join("shop.worktrees"));
        assert_eq!(names(tmp.path()), ["shop", "shop-old", "shop.worktrees", "store.worktrees"]);
        fs::write(tmp.path().join("store"), "a file").unwrap();
        assert!(rename(&there, Duration::ZERO).unwrap_err().is_taken());
        assert_eq!(fs::read(tmp.path().join("store")).unwrap(), b"a file");
    }

    /// The case of a name alone, on a disk that takes any and on one that tells them apart.
    #[test]
    fn a_folder_can_change_just_its_case() {
        let tmp = tempfile::tempdir().unwrap();
        shop(tmp.path());
        let there = moves(tmp.path(), "Shop");
        assert_eq!(seen(&there), [Seen::Old, Seen::Old]);
        rename(&there, Duration::ZERO).unwrap();
        assert_eq!(names(tmp.path()), ["Shop", "Shop.worktrees", "shop-old"]);
        assert_eq!(seen(&there), [Seen::New, Seen::New]);
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_that_is_held_stays_and_is_tried_for_a_while() {
        let tmp = tempfile::tempdir().unwrap();
        let there = shop(tmp.path());
        let held = fs::File::open(tmp.path().join("shop/a.txt")).unwrap();
        let stopped = rename(&there, Duration::from_millis(150)).unwrap_err();
        assert!(!stopped.is_taken() && !stopped.half, "{stopped:?}");
        assert_eq!(seen(&there), [Seen::Old, Seen::Old]);
        let let_go = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        rename(&there, Duration::from_secs(30)).expect("it is let go in the meantime");
        let_go.join().unwrap();
        assert_eq!(seen(&there), [Seen::New, Seen::New]);
    }

    /// The app ends at each point there is: the next start finds what to do.
    #[test]
    fn the_next_start_knows_what_was_cut_off() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, windows) = (tmp.path().join("data"), cfg!(windows));
        fs::create_dir(&data).unwrap();
        assert_eq!(read(&data, windows), []);
        let there = shop(tmp.path());
        let mut journal = Journal {
            moves: there.clone(),
            renamed: false,
            picked: false,
            addresses: Vec::new(),
            called: None,
            at_ms: 5,
        };
        write(&data, &journal).unwrap();
        let plan = || read(&data, windows)[0].plan(&seen(&there));
        assert_eq!(plan(), Plan::Drop);
        fs::rename(tmp.path().join("shop"), tmp.path().join("store")).unwrap();
        assert_eq!(plan(), Plan::Finish(there.clone()));
        rename(&there, Duration::ZERO).unwrap();
        journal.renamed = true;
        write(&data, &journal).unwrap();
        // A build tool goes on writing where the folder was.
        fs::create_dir_all(tmp.path().join("shop/target")).unwrap();
        assert_eq!(plan(), Plan::Finish(there.clone()));
        // One whose drive is away waits, and another is on its way.
        let next = Journal { moves: moves(tmp.path(), "mall"), at_ms: 9, ..journal.clone() };
        write(&data, &next).unwrap();
        assert_eq!(read(&data, windows), [journal.clone(), next.clone()]);
        clear(&data, &journal).unwrap();
        clear(&data, &journal).expect("it is gone already");
        assert_eq!(read(&data, windows), [next]);
        fs::write(data.join("folder-move-9.json"), "{").unwrap();
        assert_eq!(read(&data, windows), []);
    }
}
