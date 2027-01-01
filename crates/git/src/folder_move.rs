//! A repository whose folder gets another name ([`Moves`]): whether it can, that git stays out of it
//! meanwhile, that its worktrees and it find each other again, and that what is kept of a checkout by its
//! folder goes along (its trust, what was discarded there, what the user wrote for it).
//!
//! The order. [`Git::can_move`], [`Git::hold`] and [`Git::follow_folders`] come before the folders are renamed.
//! From then on the trust is under both names, so a start after a crash has the one that is there.
//! [`Git::repair_worktrees`] and [`crate::discard::move_roots`] come after, and [`Git::leave_folders`] at the end. All of
//! it can be done again. For a way back, or for one that was stopped, the same with [`Moves::back`].

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use trunkr_core::folder_move::Moves;
use trunkr_core::path_links::is_network_path;
use trunkr_core::sftp::visible_name;

use crate::diff::GIT_DIRS_ARGS;
use crate::drafts::{Drafts, Pull};
use crate::notes::Notes;
use crate::preflight;
use crate::run::{Call, LOCAL, WRITE};
use crate::service::{Disk, Git, RepoAt, failure, lock, not_run};
use crate::trust::{PendingWrite, TrustStore, UNTRUSTED_ACTION_MESSAGE};
use crate::worktrees::same_path;

/// What git answers in a folder that is about to have another name.
pub const RENAMING: &str = "The folder is being renamed";

const BUSY: &str = "Another git works in it. Try again";
/// How many folders one call of git names: a command line holds only so much.
const AT_ONCE: usize = 50;

/// The folders git stays out of ([`Git::hold`]), each hold under its number.
pub(crate) type Holds = Arc<Mutex<Vec<(u64, Moves)>>>;

/// While it is there, git runs nowhere in the folders that are renamed.
#[must_use]
pub struct Held {
    id: u64,
    holds: Holds,
}

impl Drop for Held {
    fn drop(&mut self) {
        lock(&self.holds).retain(|(id, _)| *id != self.id);
    }
}

/// A worktree, as the files of its repository know it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Linked {
    pub folder: String,
    /// It is there and leads back: git finds both from either.
    pub whole: bool,
}

/// The worktrees of the repository on `main`, as its own files say: git cannot be asked in folders that
/// are renamed halfway.
pub fn linked_worktrees(main: &Path) -> Vec<Linked> {
    let common = main.join(".git");
    let real = preflight::real(&common);
    let all = std::fs::read_dir(common.join("worktrees")).into_iter().flatten().flatten();
    let one = |entry: std::fs::DirEntry| {
        let its = entry.path();
        let dot = preflight::pointer(&its.join("gitdir"), "").ok()?;
        // Written as the way from there, or as a whole path.
        let folder = straight(&its.join(dot)).parent()?.to_path_buf();
        let whole = preflight::dirs_at(&folder).is_some_and(|(_, back)| {
            same_path(&preflight::real(&back).to_string_lossy(), &real.to_string_lossy())
        });
        Some(Linked { folder: folder.to_string_lossy().into_owned(), whole })
    };
    all.filter_map(one).collect()
}

/// A repository in a folder that gets another name, or with a worktree there. It is not on that folder
/// itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Within {
    /// Its own checkout. Of a bare one, which has none, the worktree that was found.
    pub main: String,
    /// Those of its worktrees that git finds, wherever they are.
    pub linked: Vec<String>,
    /// It is bare: its worktrees cannot be linked again.
    pub bare: bool,
}

impl Within {
    /// Of the folder `at`, or the next one up that is a checkout and in one of the folders of `moves`.
    fn of(at: &Path, moves: &Moves) -> Option<Within> {
        let inside = |at: &&Path| moves.to(&at.to_string_lossy()).is_some();
        let own = |at: &&Path| at.join(".git").symlink_metadata().is_ok();
        let at = at.ancestors().take_while(inside).find(own)?;
        // A worktree names the shared folder by the way from its own, `..` and all.
        let (dir, common) = preflight::dirs_at(at)?;
        let (dir, common) = (straight(&dir), straight(&common));
        let name = |at: &Path| at.to_string_lossy().into_owned();
        let Some(main) = common.parent().filter(|_| common.ends_with(".git")) else {
            // A submodule goes with its repository.
            return (dir != common).then(|| Within { main: name(at), linked: vec![], bare: true });
        };
        let linked = linked_worktrees(main).into_iter().filter(|it| it.whole);
        let linked = linked.map(|it| it.folder).collect();
        Some(Within { main: name(main), linked, bare: false })
    }

    fn name(&self) -> String {
        visible_name(self.main.rsplit(['/', '\\']).next().unwrap_or(&self.main))
    }
}

/// How many folders in one that is no repository are looked at for some.
const LOOKED_AT: usize = 1_000;

/// The checkouts in the plain folder `folder` and in the folders right below it.
fn checkouts_below(folder: &Path) -> Vec<PathBuf> {
    let (mut found, mut looked) = (Vec::new(), 0);
    let mut below = |folder: &Path| -> Vec<PathBuf> {
        let all = std::fs::read_dir(folder).into_iter().flatten().flatten();
        let plain = all.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
        let named = plain.map(|entry| entry.path()).filter(|path| {
            path.file_name().is_some_and(|name| name != "node_modules" && name != ".git")
        });
        let some: Vec<PathBuf> = named.take(LOOKED_AT.saturating_sub(looked)).collect();
        looked += some.len();
        let (own, plain) = some
            .into_iter()
            .partition::<Vec<_>, _>(|path| path.join(".git").symlink_metadata().is_ok());
        found.extend(own);
        plain
    };
    for folder in below(folder) {
        below(&folder);
    }
    found
}

/// `path` without a `..`, going by its names alone.
fn straight(path: &Path) -> PathBuf {
    let mut straight = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                straight.pop();
            }
            Component::CurDir => {}
            part => straight.push(part),
        }
    }
    straight
}

impl RepoAt {
    /// The same checkout once the folders have the names `moves` gives them.
    #[must_use]
    pub fn moved(&self, moves: &Moves) -> RepoAt {
        if self.disk != Disk::Here {
            return self.clone();
        }
        let now = |dir: &Path| PathBuf::from(moves.now(&dir.to_string_lossy()));
        RepoAt {
            root: moves.now(&self.root),
            git_dir: now(&self.git_dir),
            common_dir: now(&self.common_dir),
            disk: Disk::Here,
        }
    }
}

impl TrustStore {
    /// What is trusted in one of the folders is trusted under its new name too.
    pub fn follow_folders(&mut self, moves: &Moves) -> Option<PendingWrite> {
        let new: Vec<String> = self.list().iter().filter_map(|key| moves.to(key)).collect();
        new.iter().filter_map(|root| self.record(root).1).last()
    }

    /// The old names of the folders are not trusted any more: what is put there later is another
    /// repository.
    pub fn leave_folders(&mut self, moves: &Moves) -> Option<PendingWrite> {
        // One whose case alone is another has the same key.
        let went =
            |key: &String| moves.to(key).is_some_and(|new| self.key(&new).as_ref() != Some(key));
        let old: Vec<String> = self.list().into_iter().filter(went).collect();
        old.iter().filter_map(|root| self.forget(root)).last()
    }
}

impl Git {
    /// Whether the folder of the checkout `at` can get another name with all that hangs on it. `Err`: why
    /// not, in one line.
    pub fn can_move(&self, at: &RepoAt) -> Result<(), String> {
        if at.disk != Disk::Here {
            return Err("It is on a server".into());
        }
        self.gate(&at.root)?;
        if at.git_dir != at.common_dir {
            return Err("It is a worktree of another folder".into());
        }
        // A submodule, or a repository whose git folder is somewhere else: something names it there.
        let own = Path::new(&at.root).join(".git");
        let is_folder = own.symlink_metadata().is_ok_and(|meta| meta.is_dir());
        if !is_folder || !same_path(&own.to_string_lossy(), &at.common_dir.to_string_lossy()) {
            return Err("Its git files are in another folder".into());
        }
        if let Some(open) = self.operation(at)? {
            return Err(open.kind.finish_first().into());
        }
        let worktrees = std::fs::read_dir(own.join("worktrees")).into_iter().flatten().flatten();
        let worktrees: Vec<_> = worktrees.map(|entry| entry.path()).collect();
        let locked = |dir: &Path| dir.join("index.lock").symlink_metadata().is_ok();
        if locked(&own) || worktrees.iter().any(|dir| locked(dir)) {
            return Err(BUSY.into());
        }
        // git mends a worktree's own links, not those of the submodules in it.
        if worktrees.iter().any(|dir| dir.join("modules").symlink_metadata().is_ok()) {
            return Err("A worktree of it has submodules".into());
        }
        Ok(())
    }

    /// The repositories in the folders of `moves` and those with a worktree there, but for the one on the
    /// first folder itself: what the user vouched for, what has a folder in `known`, and what lies close
    /// below a plain folder. By their files alone.
    pub fn within(&self, moves: &Moves, known: &[String]) -> Vec<Within> {
        let Some((folder, _)) = moves.folders().next().filter(|_| self.is_here()) else {
            return Vec::new();
        };
        let folder = Path::new(&folder);
        let mut all: Vec<PathBuf> = known.iter().map(PathBuf::from).collect();
        all.extend(self.store().list().into_iter().map(PathBuf::from));
        if !folder.join(".git").exists() {
            all.extend(checkouts_below(folder));
        }
        let mut found: Vec<Within> = Vec::new();
        let real = |main: &str| preflight::real(Path::new(main)).to_string_lossy().into_owned();
        let own = real(&folder.to_string_lossy());
        let mut seen = vec![own];
        for within in all.iter().filter_map(|at| Within::of(at, moves)) {
            let main = real(&within.main);
            if !seen.iter().any(|known| same_path(known, &main)) {
                seen.push(main);
                found.push(within);
            }
        }
        found
    }

    /// Whether the repositories `within` folders that get another name let them: as [`Self::can_move`].
    pub fn can_move_within(&self, within: &[Within]) -> Result<(), String> {
        self.can_mend(within)?;
        for it in within.iter().filter(|it| self.is_trusted(&it.main)) {
            let Ok(at) = self.repo_at(&it.main) else { continue };
            self.can_move(&at).map_err(|why| format!("{}: {why}", it.name()))?;
        }
        Ok(())
    }

    /// Whether their worktrees can be linked again: git runs only where the user vouched for it.
    pub fn can_mend(&self, within: &[Within]) -> Result<(), String> {
        if let Some(it) = within.iter().find(|it| it.bare) {
            return Err(format!("{} in it belongs to a bare repository", it.name()));
        }
        let cannot = |it: &&Within| !it.linked.is_empty() && !self.is_trusted(&it.main);
        match within.iter().find(cannot) {
            Some(it) => Err(format!("{} in it has worktrees and is not trusted", it.name())),
            None => Ok(()),
        }
    }

    /// From now on git runs nowhere in the folders of `moves`, until what this returns is dropped: a
    /// call says [`RENAMING`]. A git of the app that works in a folder would keep it from getting its
    /// name, and one that finds the old one gone would say that the worktrees are. One that runs already
    /// goes on.
    pub fn hold(&self, moves: &Moves) -> Held {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        lock(&self.holds).push((id, moves.clone()));
        Held { id, holds: self.holds.clone() }
    }

    /// Whether `path` is in a folder that is being renamed.
    pub(crate) fn is_held(&self, path: &str) -> bool {
        self.is_here() && lock(&self.holds).iter().any(|(_, moves)| moves.to(path).is_some())
    }

    /// What is trusted in the folders of `moves` is trusted under the new names too, worktrees that have
    /// it from their repository among them. `false`: that could not be saved, and lasts for this run.
    pub fn follow_folders(&self, moves: &Moves) -> bool {
        let write = {
            let mut linked = lock(&self.linked);
            let mut store = self.store();
            let new = |key: &String| store.key(&moves.to(key)?);
            let there = linked.adopted.iter().filter_map(|(path, from)| {
                Some((new(path)?, new(from).unwrap_or_else(|| from.clone())))
            });
            let there: Vec<_> = there.collect();
            linked.adopted.extend(there);
            store.follow_folders(moves)
        };
        let mut whole = lock(&self.whole_folders);
        let new: Vec<String> = whole.iter().filter_map(|root| moves.to(root)).collect();
        whole.extend(new);
        drop(whole);
        write.is_none_or(|write| write.write())
    }

    /// Nothing is known any more of what the folders of `moves` are called now, their trust least of
    /// all. `false`: that could not be saved, and lasts for this run.
    pub fn leave_folders(&self, moves: &Moves) -> bool {
        let write = {
            let mut linked = lock(&self.linked);
            let mut store = self.store();
            let went = |key: &String| {
                moves.to(key).is_some_and(|new| store.key(&new).as_ref() != Some(key))
            };
            let known =
                linked.rows.iter().flat_map(|(root, rows)| std::iter::once(root).chain(rows));
            let known = known.chain(linked.adopted.keys()).chain(linked.common.keys());
            let old: Vec<String> = known.filter(|key| went(key)).cloned().collect();
            linked.forget(&old);
            store.leave_folders(moves)
        };
        let old = |root: &String| moves.to(root).is_some_and(|new| new != *root);
        lock(&self.said).retain(|root, _| !old(root));
        lock(&self.whole_folders).retain(|root| !old(root));
        write.is_none_or(|write| write.write())
    }

    /// The repository on `main` and its worktrees in `paths`, all as they are called now, find each other
    /// again, whichever of them was renamed. One that is not there is left out. `Err`: one is there and
    /// they do not. It runs in folders that are held, too.
    pub fn repair_worktrees(&self, main: &str, paths: &[String]) -> Result<(), String> {
        if !self.is_trusted(main) {
            return Err(UNTRUSTED_ACTION_MESSAGE.into());
        }
        let run = |args: &[&str]| self.run_held(&Call::new(args, main, &WRITE)).map_err(not_run);
        let there: Vec<&str> = paths
            .iter()
            .map(String::as_str)
            .filter(|path| !same_path(path, main) && !is_network_path(path))
            .filter(|path| Path::new(path).is_dir())
            .collect();
        let mut said = String::new();
        for some in there.chunks(AT_ONCE) {
            let out = run(&[&["worktree", "repair", "--"], some].concat())?;
            // It goes on after one it cannot mend, and what counts is what they say now.
            if out.code != 0 {
                said = out.stderr;
            }
        }
        // git works in the repository itself, and names each worktree, which leads back to it.
        let dirs = self.run_held(&Call::new(&GIT_DIRS_ARGS, main, &LOCAL)).map_err(not_run)?;
        let common = dirs.stdout.lines().nth(1).filter(|_| dirs.code == 0);
        let common = common.ok_or_else(|| failure(&dirs.stderr, "git does not work in it"))?;
        let common = preflight::real(Path::new(common));
        let listed = self.entries_by(main, |call| self.run_held(call))?;
        let found = |path: &str| {
            let dirs = preflight::dirs_at(Path::new(path));
            // It is written as the way from the worktree's own folder.
            let leads = dirs.is_some_and(|(_, its)| {
                same_path(&preflight::real(&its).to_string_lossy(), &common.to_string_lossy())
            });
            leads && listed.iter().any(|entry| same_path(&entry.path, path))
        };
        match there.iter().find(|path| !found(path)) {
            None => Ok(()),
            Some(path) => {
                let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
                let name = visible_name(name);
                Err(failure(&said, &format!("git does not find the worktree {name}")))
            }
        }
    }
}

/// `all`, each under the new name of its folder ([`Moves`]) where it has one. Those that went come first,
/// before what was left under that name of a folder that was there before.
fn followed<T>(all: Vec<T>, root: fn(&mut T) -> &mut String, moves: &Moves) -> Vec<T> {
    let (mut went, mut rest) = (Vec::new(), Vec::new());
    for mut it in all {
        match moves.to(root(&mut it)) {
            Some(new) => {
                *root(&mut it) = new;
                went.push(it);
            }
            None => rest.push(it),
        }
    }
    went.extend(rest);
    went
}

/// `more` behind the text that is there.
pub fn join(text: &mut String, more: &str) {
    if !more.trim().is_empty() && !text.contains(more) {
        *text = format!("{}\n\n{more}", text.trim_end());
    }
}

impl Drafts {
    /// What was written for a checkout in one of the folders is for it under its new name. A text that was
    /// left there, for a folder of that name before, comes behind it: nothing anybody wrote is lost.
    pub fn move_roots(&mut self, moves: &Moves) {
        let all = std::mem::take(self);
        for it in followed(all.commits, |it| &mut it.root, moves) {
            match self.commits.iter_mut().find(|own| own.root == it.root) {
                Some(own) => join(&mut own.text, &it.text),
                None => self.commits.push(it),
            }
        }
        for it in followed(all.pulls, |it| &mut it.root, moves) {
            let same = |own: &&mut Pull| own.root == it.root && own.branch == it.branch;
            match self.pulls.iter_mut().find(same) {
                Some(own) => join(&mut own.new.text, &it.new.text),
                None => self.pulls.push(it),
            }
        }
        for it in followed(all.ways, |(at, _)| at, moves) {
            if !self.ways.iter().any(|own| own.0 == it.0) {
                self.ways.push(it);
            }
        }
        self.commits.sort_by(|a, b| a.root.cmp(&b.root));
        self.pulls.sort_by(|a, b| (&a.root, &a.branch).cmp(&(&b.root, &b.branch)));
        self.ways.sort_by(|a, b| a.0.cmp(&b.0));
    }
}

impl Notes {
    /// The notes on a checkout in one of the folders are on it under its new name.
    pub fn move_roots(&mut self, moves: &Moves) {
        self.roots().for_each(|root| *root = moves.now(root));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drafts::Commit;
    use crate::github::New;
    use crate::run::{Failed, Output};
    use crate::service::{NoRepo, NoRoot, Trust};
    use crate::status::GitStatus;
    use crate::steps::After;
    use trunkr_config::repair::Platform;

    fn shop(windows: bool) -> Moves {
        let folder = if windows { r"C:\code\shop" } else { "/code/shop" };
        Moves::rename(folder, "store", true, windows)
    }

    #[test]
    fn a_trust_is_under_both_names_until_the_old_one_is_left() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("repo-trust.json");
        let open = || TrustStore::open(Some(file.clone()), Platform::Windows);
        let mut store = open();
        for root in ["C:/Code/Shop", r"C:\code\shop.worktrees\fix", "C:/code/shop-old", "D:/docs"] {
            store.trust(root);
        }
        let old = store.list();
        assert!(store.follow_folders(&shop(true)).unwrap().write());
        let new = ["C:/code/store", "C:/code/store.worktrees/fix"];
        for store in [&store, &open()] {
            assert!(new.iter().all(|root| store.is_trusted(root)));
            assert!(store.is_trusted("C:/code/shop"), "a crash here leaves it as it was");
            assert!(!store.is_trusted("C:/code/store-old"));
        }
        assert!(store.follow_folders(&shop(true)).is_none(), "again: nothing new");
        assert!(store.leave_folders(&shop(true)).unwrap().write());
        let store_now = open();
        assert_eq!(store_now.list().len(), 4);
        assert!(!store_now.is_trusted("C:/code/shop") && store_now.is_trusted("C:/code/shop-old"));
        // The way back is the same.
        let _ = store.follow_folders(&shop(true).back()).map(PendingWrite::write);
        let _ = store.leave_folders(&shop(true).back()).map(PendingWrite::write);
        let sorted = |mut keys: Vec<String>| {
            keys.sort();
            keys
        };
        assert_eq!(sorted(open().list()), sorted(old));
        // A new case is the same folder.
        let case = Moves::rename(r"C:\code\shop", "Shop", true, true);
        let _ = store.follow_folders(&case);
        assert!(store.leave_folders(&case).is_none() && store.is_trusted("C:/code/Shop"));
    }

    #[test]
    fn git_stays_out_of_a_folder_that_is_renamed() {
        let mut store = TrustStore::open(None, Platform::current());
        for root in ["/code/shop", "/code/shop-old", "/code/store"] {
            store.trust(root);
        }
        let git = Git::new(
            Box::new(|call| match call.args {
                [.., "--show-toplevel", "--is-inside-work-tree"] => {
                    Ok(Output { stdout: format!("{}\ntrue\n", call.cwd), ..Output::default() })
                }
                _ => Err(Failed::Broken),
            }),
            store,
        );
        let refused = |folder: &str| match git.repo_at(folder) {
            Err(NoRepo::No(NoRoot::Failed(why))) => why == RENAMING,
            _ => false,
        };
        let held = git.hold(&shop(cfg!(windows)));
        // The folder's own spelling is the system's.
        let shop_at = if cfg!(windows) { r"c:\Code\shop" } else { "/code/shop" };
        assert!(refused(shop_at) && refused(&format!("{shop_at}.worktrees/fix")));
        let own = git.status(shop_at, None);
        assert!(matches!(own, GitStatus::Untrusted { .. } | GitStatus::NoGit), "{own:?}");
        assert!(!refused("/code/shop-old"), "a neighbour");
        assert!(!refused(&shop_at.replace("shop", "store")), "where it goes");
        let twice = git.hold(&shop(cfg!(windows)));
        drop(held);
        assert!(refused(shop_at), "somebody else holds it still");
        drop(twice);
        assert!(!refused(shop_at));
        let root = shop_at.to_owned();
        assert!(matches!(
            git.trust(&crate::service::PaneRoot { root, reported: false }, None),
            Trust::Trusted(_)
        ));
        let _held = git.hold(&shop(cfg!(windows)));
        assert_eq!(git.gate(shop_at).unwrap_err(), RENAMING);
    }

    #[test]
    fn what_was_written_for_a_checkout_goes_along_and_comes_back() {
        let commit =
            |root: &str, text: &str| Commit { root: root.into(), text: text.into(), amend: None };
        let new = New { title: "T".into(), text: "x".into(), base: "main".into(), draft: false };
        let pull = |root: &str| Pull { root: root.into(), branch: "fix".into(), new: new.clone() };
        let was = Drafts {
            commits: vec![commit("C:/code/shop", "Fix"), commit("C:/code/shop-old", "Old")],
            pulls: vec![pull("c:/Code/Shop.worktrees/fix")],
            ways: vec![("C:/code/shop/.git".into(), After::Nothing)],
        };
        let mut now = was.clone();
        now.move_roots(&shop(true));
        assert_eq!(
            now.commits,
            [commit("C:/code/shop-old", "Old"), commit("C:/code/store", "Fix")]
        );
        assert_eq!(now.pulls[0].root, "c:/Code/store.worktrees/fix");
        assert_eq!(now.ways[0].0, "C:/code/store/.git");
        let once = now.clone();
        now.move_roots(&shop(true));
        assert_eq!(now, once, "again: nothing left to follow");
        now.move_roots(&shop(true).back());
        let mut back = was.clone();
        // As the folder itself is called, whatever case it was written in.
        back.pulls[0].root = "c:/Code/shop.worktrees/fix".into();
        assert_eq!(now, back);

        // Something was left for a folder that had the name before.
        now.commits.push(commit("C:/code/store", "Left"));
        now.pulls.push(pull("c:/Code/store.worktrees/fix"));
        now.ways.push(("C:/code/store/.git".into(), After::PullRequest));
        now.move_roots(&shop(true));
        assert_eq!(now.commits[1], commit("C:/code/store", "Fix\n\nLeft"));
        assert_eq!((now.pulls.len(), &*now.pulls[0].new.text), (1, "x"));
        assert_eq!(now.ways, [("C:/code/store/.git".to_owned(), After::Nothing)]);
    }
}
