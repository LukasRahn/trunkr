//! What git says about each project's folder, and when it is asked again. Every few seconds a look
//! at a handful of small files ([`Git::worktrees_stamp`]) says whether anything changed; git lists
//! the worktrees only then, and once a minute anyway. All of it off the UI thread and each project
//! on its own, so a folder that does not answer holds up no other.
//!
//! A project on a server is looked at only while that is connected, and less often: there is no
//! look at files there, git answers every time, one call after the other over one connection.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use gpui::{AppContext as _, Context};
use trunkr_core::folder_marks::Mark;
use trunkr_core::folder_move::Moves;
use trunkr_core::home::{inside, same_path};
use trunkr_core::layout::PaneId;
use trunkr_core::path_links::is_network_path;
use trunkr_core::projects::{Checkout, GitState, Listing, Project, listing_key, own_git};
use trunkr_git::preflight;
use trunkr_git::service::{Disk, Git, NoRoot};
use trunkr_git::worktrees::Row;

use super::went_to::{Seen, seek};
use super::{WINDOWS, from_disk, on_disk};
use crate::folder_move::is_under_way;
use crate::workspace::Workspace;
use crate::workspace::git::{AT_ONCE, service_on};

/// How often each project is looked at, while the window is in front and while it is not.
const IN_FRONT: Duration = Duration::from_secs(3);
const BEHIND: Duration = Duration::from_secs(30);
/// How often one on a server is while the user is in it, and one that only has its rows in the list.
/// None is while the window is not in front.
const THERE: Duration = Duration::from_secs(15);
const THERE_BESIDE: Duration = Duration::from_secs(60);
/// How old a listing gets though nothing seems to have changed: a repository can keep its branches
/// where the look does not see them.
const LIST_EVERY: Duration = Duration::from_secs(60);
/// The same where git did not answer.
const ASK_AGAIN: Duration = Duration::from_secs(10);

const NO_ANSWER: &str = "git did not answer in time";

/// The projects under watch, by [`listing_key`] of their folder.
#[derive(Default)]
pub(super) struct Watch {
    by: HashMap<String, Watched>,
    /// Whose look waits for one of the [`AT_ONCE`] places.
    queue: VecDeque<String>,
    running: usize,
    /// The worktrees whose own files are looked at before they take their repository's trust.
    adopting: HashSet<String>,
    /// Who waits for the next listing of a project: told by the end of the channel.
    waiting: Vec<(String, Sender<()>)>,
}

impl Watch {
    pub(super) fn is_adopting(&self, folder: &str) -> bool {
        self.adopting.contains(&listing_key(folder, WINDOWS))
    }

    /// Whether git said that the folder `key` is in no repository.
    pub(super) fn is_in_none(&self, key: &str) -> bool {
        let last = self.by.get(key).and_then(|watched| watched.last.as_ref());
        last.is_some_and(|last| last.root.is_none())
    }

    /// The repository's root of the project `key`, as git spelled it at the last listing.
    pub(super) fn root(&self, key: &str) -> Option<String> {
        self.by.get(key)?.last.as_ref()?.root.clone()
    }

    /// The folders have the names `moves` gives them: what is on its way for one was read under the old
    /// name and does not count, and git lists there at the next look.
    pub(super) fn move_folders(&mut self, moves: &Moves) {
        for (old, watched) in std::mem::take(&mut self.by) {
            let Some(key) = moves.to(&old).map(|new| listing_key(&new, WINDOWS)) else {
                self.by.entry(old).or_insert(watched);
                continue;
            };
            let last = watched.last.map(|last| Last {
                root: last.root.map(|root| moves.now(&root)),
                there: last.there.iter().map(|(path, there)| (moves.path(path), *there)).collect(),
                ..last
            });
            let generation = watched.generation + 1;
            let moved = Watched { generation, list: true, last, ..Watched::default() };
            // Whatever was under that name before is another folder's.
            self.by.insert(key, moved);
        }
        self.queue.retain(|key| moves.to(key).is_none());
    }

    /// The folders are getting other names: a look at one that began before says nothing.
    pub(super) fn let_go(&mut self, moves: &Moves) {
        let concerned = self.by.iter_mut().filter(|(key, _)| moves.to(key).is_some());
        concerned.for_each(|(_, watched)| watched.generation += 1);
    }

    /// Whether a look at project `key` is under way or waits for its turn.
    fn is_busy(&self, key: &str) -> bool {
        self.by.get(key).is_some_and(|watched| watched.running)
            || self.queue.iter().any(|queued| queued == key)
    }
}

#[derive(Default)]
struct Watched {
    /// Raised by what the app itself changed there: the answer of a look from before is dropped.
    generation: u64,
    running: bool,
    /// Asked for while a look ran.
    again: bool,
    /// Git lists at the next look, whatever the stamp says.
    list: bool,
    /// When the last look began.
    looked: Option<Instant>,
    last: Option<Last>,
}

/// What the disk looked like at a project's last listing.
#[derive(Clone, Debug)]
struct Last {
    at: Instant,
    /// How old it gets at most.
    keep: Duration,
    /// The repository's root, as git spells it.
    root: Option<String>,
    stamp: Option<u64>,
    /// Which of the folders and files it hangs on were there.
    there: Vec<(PathBuf, bool)>,
}

impl Last {
    fn is_stale(&self, git: &Git) -> bool {
        self.at.elapsed() >= self.keep
            || self.there.iter().any(|(path, there)| is_there(path) != *there)
            || self.root.as_ref().and_then(|root| git.worktrees_stamp(root)) != self.stamp
    }

    /// Whether the project's own folder was there.
    fn folder_there(&self) -> bool {
        self.there.first().is_some_and(|(_, there)| *there)
    }
}

/// Whether `path` is there: a project's folder, one of its worktrees, or its `.git`. That one is
/// never looked at through a link: it may lead to a share.
fn is_there(path: &Path) -> bool {
    match (path.file_name(), path.parent()) {
        (Some(name), Some(folder)) if name == ".git" => own_git(folder).is_some(),
        _ => path.exists(),
    }
}

/// One look, as it leaves the UI thread.
struct Ask {
    folder: String,
    /// The listing the rows show now.
    now: Option<Listing>,
    last: Option<Last>,
    list: bool,
    /// What was noted of the folder.
    mark: Option<Mark>,
}

/// What a look brings: the listing, what the disk looked like, and where the folder itself is, of one on
/// this device.
type Answer = (Listing, Last, Option<Seen>);

/// `None`: nothing changed since the last listing.
fn look(git: &Git, ask: &Ask) -> Option<Answer> {
    if !git.is_here() {
        let at = Instant::now();
        let (listing, root, _) = list(git, &ask.folder, ask.now.as_ref());
        // Never asked whether it is stale: the time alone says when git is asked again.
        let last = Last { at, keep: THERE, root, stamp: None, there: Vec::new() };
        return Some((listing, last, None));
    }
    if !ask.list && ask.last.as_ref().is_some_and(|last| !last.is_stale(git)) {
        return None;
    }
    let at = Instant::now();
    // From before the listing: a change while git lists is seen by the next look.
    let (listing, root, stamp) = list(git, &ask.folder, ask.now.as_ref());
    let folder = Path::new(&ask.folder);
    let rows = listing.rows.iter().filter(|row| !is_network_path(&row.folder));
    let mut there = vec![folder.to_path_buf(), folder.join(".git")];
    there.extend(rows.map(|row| PathBuf::from(&row.folder)));
    let there = there.into_iter().map(|path| (is_there(&path), path));
    let there = there.map(|(there, path)| (path, there)).collect();
    let answered = listing.state != GitState::Unknown && listing.error.is_none();
    let keep = if answered { LIST_EVERY } else { ASK_AGAIN };
    let last = Last { at, keep, root, stamp, there };
    let seen = seek(&ask.folder, last.folder_there(), listing.state, ask.mark.as_ref());
    Some((listing, last, Some(seen)))
}

/// Whether `folder`, a path on the disk of `git`, is `root` itself, the root of a repository as git
/// spells it: with every link resolved. A server's was when the project got it.
pub(super) fn is_whole(git: &Git, root: &str, folder: &str) -> bool {
    if !git.is_here() {
        return same_path(root, folder, false);
    }
    let real = preflight::real(Path::new(folder));
    same_path(root, folder, WINDOWS) || same_path(root, &real.to_string_lossy(), WINDOWS)
}

fn state(state: GitState) -> Listing {
    Listing { state, rows: Vec::new(), error: None }
}

/// Asks git about `folder`: the listing, the repository's root and its stamp. In a repository the
/// user has not trusted nothing runs after the root probe. No answer never empties the rows of
/// `now`.
fn list(git: &Git, folder: &str, now: Option<&Listing>) -> (Listing, Option<String>, Option<u64>) {
    let kept = |error: String| match now {
        Some(now) => Listing { error: Some(error), ..now.clone() },
        None => Listing { error: Some(error), ..state(GitState::Unknown) },
    };
    let (disk, path) = on_disk(folder);
    // Not on this device, or on a drive that is not there now.
    if git.is_here() && !Path::new(folder).is_dir() {
        return (state(GitState::Unknown), None, None);
    }
    let root = match git.resolve_root(&path) {
        Ok(root) => root,
        Err(NoRoot::Unsafe) => return (state(GitState::Unsafe), None, None),
        Err(NoRoot::NotRepo | NoRoot::Bare) => return (state(GitState::Folder), None, None),
        Err(NoRoot::NoFolder) if !git.is_here() => {
            let own = Checkout { folder: folder.to_owned(), gone: true, ..Checkout::default() };
            return (Listing { rows: vec![own], ..state(GitState::Folder) }, None, None);
        }
        // A server without git has folders all the same.
        Err(NoRoot::NoGit) if !git.is_here() => return (state(GitState::Folder), None, None),
        // Without git nobody knows what the folder is.
        Err(NoRoot::NoGit | NoRoot::NoFolder) => return (state(GitState::Unknown), None, None),
        Err(NoRoot::Unknown) => return (kept(NO_ANSWER.into()), None, None),
        Err(NoRoot::Failed(why)) => return (kept(why), None, None),
        Err(why @ NoRoot::Owner) => {
            let error = Some(why.message().to_owned());
            return (Listing { error, ..state(GitState::Folder) }, None, None);
        }
    };
    let whole = is_whole(git, &root, &path);
    if !git.is_trusted(&root) {
        let said = if whole { GitState::Untrusted } else { GitState::Folder };
        return (state(said), Some(root), None);
    }
    let stamp = git.worktrees_stamp(&root);
    let rows = match git.list_worktrees(&root, &[]) {
        Ok(rows) => rows,
        Err(error) => return (kept(error), Some(root), stamp),
    };
    // The project's own row goes by the project's own spelling, the others by the system's.
    let checkout = |row: Row| {
        let windows = WINDOWS && git.is_here();
        let own = same_path(&row.entry.path, &root, windows);
        let path = if windows { row.entry.path.replace('/', "\\") } else { row.entry.path };
        Some(Checkout {
            folder: if own { folder.to_owned() } else { from_disk(&disk, &path)? },
            branch: row.entry.branch,
            head: Some(row.entry.head).filter(|head| !head.is_empty()),
            main: row.main,
            locked: row.entry.locked,
            gone: row.gone,
            merged: row.merged,
            ..Checkout::default()
        })
    };
    let mut rows: Vec<Checkout> =
        rows.into_iter().filter(|row| !row.entry.bare).filter_map(checkout).collect();
    if !whole {
        // A folder in a repository: its branch, but none of the worktrees.
        rows.retain(|row| row.folder == folder);
        return (Listing { rows, ..state(GitState::Folder) }, Some(root), stamp);
    }
    (Listing { rows, ..state(GitState::Repo) }, Some(root), stamp)
}

/// Whether git has said what there is for every one of `projects`.
pub(super) fn all_answered(projects: &[Project], listings: &HashMap<String, Listing>) -> bool {
    projects.iter().all(|project| {
        let said = listings.get(&listing_key(&project.folder, WINDOWS));
        said.is_some_and(|said| {
            said.error.is_none() && matches!(said.state, GitState::Folder | GitState::Repo)
        })
    })
}

impl Workspace {
    /// Looks at every project now and then, as long as the window is there.
    pub(in crate::workspace) fn watch_projects(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let every = this.update(cx, |ws, cx| {
                    ws.look_at_projects(cx);
                    if cx.active_window().is_some() { IN_FRONT } else { BEHIND }
                });
                let Ok(every) = every else { break };
                cx.background_executor().timer(every).await;
            }
        })
        .detach();
    }

    /// Looks at every project now: the window came to the front, or git changed something. At one on
    /// a server only when it is time, and it can be seen.
    pub(in crate::workspace) fn look_at_projects(&mut self, cx: &mut Context<Self>) {
        let front = cx.active_window().is_some();
        let chosen = self.chosen_spot().map(|(project, _)| project);
        let mut folders = Vec::new();
        for (at, project) in self.projects.built.iter().enumerate() {
            if project.server().is_some() {
                let every = if chosen == Some(at) { THERE } else { THERE_BESIDE };
                let watched = self.projects.watch.by.get(&listing_key(&project.folder, WINDOWS));
                let looked = watched.and_then(|watched| watched.looked);
                let seen = front && (chosen == Some(at) || !project.hidden);
                if !seen || looked.is_some_and(|looked| looked.elapsed() < every) {
                    continue;
                }
            }
            folders.push(project.folder.clone());
        }
        let all = self.projects.built.iter().map(|p| &p.folder);
        let keys: HashSet<String> = all.map(|f| listing_key(f, WINDOWS)).collect();
        let watch = &mut self.projects.watch;
        watch.by.retain(|key, watched| watched.running || keys.contains(key));
        for folder in folders {
            self.look_at_project(&folder, false, cx);
        }
        self.look_for_pictures(cx);
        self.prune_work();
        self.prune_setups();
        self.look_at_work(cx);
        self.watch_name(cx);
    }

    /// Looks at the project on `folder`; with `list` git lists its worktrees whatever the look says.
    pub(in crate::workspace) fn look_at_project(
        &mut self,
        folder: &str,
        list: bool,
        cx: &mut Context<Self>,
    ) {
        let key = listing_key(folder, WINDOWS);
        // Never looked at: a share answers with a login, and the home folder is no project's.
        let blind = folder.is_empty()
            || is_network_path(folder)
            || same_path(folder, &self.projects.home, WINDOWS);
        if blind {
            self.projects.listings.entry(key).or_insert_with(|| state(GitState::Folder));
            return;
        }
        // Once it is connected git is asked anyway, and once it has its other name.
        if !self.is_reachable(folder) || is_under_way(folder, cx) {
            return;
        }
        let watch = &mut self.projects.watch;
        let watched = watch.by.entry(key.clone()).or_default();
        watched.list |= list;
        if watched.running {
            watched.again |= list;
        } else if !watch.queue.contains(&key) {
            watch.queue.push_back(key);
        }
        self.start_looks(cx);
    }

    /// Git lists the worktrees of the project on `folder` now. The channel closes once their rows
    /// are there, or `limit` is over.
    pub(in crate::workspace) fn list_now(
        &mut self,
        folder: &str,
        limit: Duration,
        cx: &mut Context<Self>,
    ) -> Receiver<()> {
        self.look_at_project(folder, true, cx);
        let (told, listed) = async_channel::bounded(1);
        let key = listing_key(folder, WINDOWS);
        if self.projects.watch.is_busy(&key) {
            self.projects.watch.waiting.push((key, told.clone()));
            let timer = cx.background_executor().timer(limit);
            cx.background_spawn(async move {
                timer.await;
                told.close();
            })
            .detach();
        }
        listed
    }

    /// The app itself changed the repository on `folder` (its trust, a worktree): what git was
    /// asked before that does not count any more, and it lists again.
    pub(in crate::workspace) fn project_changed(&mut self, folder: &str, cx: &mut Context<Self>) {
        let watched = self.projects.watch.by.entry(listing_key(folder, WINDOWS)).or_default();
        watched.generation += 1;
        self.look_at_project(folder, true, cx);
    }

    /// The agent in pane `pane` ended its turn, or its shell reported the folder `reported`: the
    /// project it is in may have a new worktree.
    pub(in crate::workspace) fn look_after_pane(
        &mut self,
        pane: PaneId,
        reported: Option<&Path>,
        cx: &mut Context<Self>,
    ) {
        if let Some(folder) = self.pane_folder(pane).filter(|_| reported.is_none()) {
            self.work_moved(Some(&folder.to_string_lossy()));
        }
        let project = self.tab_index_of_pane(pane).and_then(|index| self.spot_of_tab(index));
        let Some(project) = project.and_then(|(p, _)| self.projects.built.get(p)) else { return };
        let known = |dir: &Path| {
            let dir = dir.to_string_lossy();
            project.checkouts.iter().any(|c| inside(&dir, &c.folder, WINDOWS))
        };
        let folder = project.folder.clone();
        let list = reported.is_none_or(|dir| !known(dir));
        self.look_at_project(&folder, list, cx);
    }

    /// The root of the repository on `folder`, as git spelled it at the last listing.
    pub(super) fn root_of(&self, folder: &str) -> Option<String> {
        self.projects.watch.root(&listing_key(folder, WINDOWS))
    }

    /// Starts the looks that wait, [`AT_ONCE`] at a time. Those on servers wait for each other there,
    /// and hold up none here.
    fn start_looks(&mut self, cx: &mut Context<Self>) {
        while self.projects.watch.running < AT_ONCE {
            let Some(key) = self.projects.watch.queue.pop_front() else { return };
            let folder = self.projects.built.iter().map(|project| &project.folder);
            // Removed while it waited.
            let Some(folder) = folder.into_iter().find(|f| listing_key(f, WINDOWS) == key) else {
                continue;
            };
            let folder = folder.clone();
            // Whoever renames it has it looked at after.
            if is_under_way(&folder, cx) {
                continue;
            }
            let now = self.projects.listings.get(&key).cloned();
            let Some(watched) = self.projects.watch.by.get_mut(&key) else { continue };
            watched.running = true;
            watched.looked = Some(Instant::now());
            let list = std::mem::take(&mut watched.list);
            let (disk, _) = on_disk(&folder);
            let mark = self.projects.whereabouts.mark(&key);
            let ask = Ask { folder, now, last: watched.last.clone(), list, mark };
            let generation = watched.generation;
            self.projects.watch.running += usize::from(disk == Disk::Here);
            let git = service_on(&disk, cx);
            let task = cx.background_executor().spawn(async move { look(&git, &ask) });
            cx.spawn(async move |this, cx| {
                let answer = task.await;
                let _ = this.update(cx, |ws, cx| ws.looked(&key, &disk, generation, answer, cx));
            })
            .detach();
        }
    }

    /// The look at `key` on `disk` is over. The key does not tell the disk: that of a server's root
    /// folder has lost its `/`.
    fn looked(
        &mut self,
        key: &str,
        disk: &Disk,
        generation: u64,
        answer: Option<Answer>,
        cx: &mut Context<Self>,
    ) {
        let watch = &mut self.projects.watch;
        watch.running -= usize::from(*disk == Disk::Here);
        if let Some(watched) = watch.by.get_mut(key) {
            watched.running = false;
            let current = watched.generation == generation;
            if std::mem::take(&mut watched.again) || !current {
                watched.list = true;
                watch.queue.push_back(key.to_owned());
            }
            if let Some((listing, last, seen)) = answer.filter(|_| current) {
                let there = last.folder_there();
                let was = watched.last.as_ref().map(Last::folder_there);
                let root = last.root.clone();
                watched.last = Some(last);
                self.take_listing(key, disk, listing, root, cx);
                // Its drive came or went.
                if was.is_some_and(|was| was != there) {
                    self.refresh_missing(cx);
                }
                if let Some(seen) = seen {
                    self.folder_seen(key, seen, cx);
                }
            }
        }
        self.look_for_pictures(cx);
        self.start_looks(cx);
        let watch = &mut self.projects.watch;
        let mut waiting = std::mem::take(&mut watch.waiting);
        waiting.retain(|(key, told)| {
            let waits = watch.is_busy(key) && !told.is_closed();
            if !waits {
                told.close();
            }
            waits
        });
        watch.waiting = waiting;
    }

    fn take_listing(
        &mut self,
        key: &str,
        disk: &Disk,
        mut listing: Listing,
        root: Option<String>,
        cx: &mut Context<Self>,
    ) {
        // git lists a new worktree before it is done with it: until then it has its own row.
        listing.rows.retain(|row| !self.is_pending(&row.folder));
        if let Some(root) = root.filter(|_| listing.state == GitState::Repo) {
            self.adopt_worktrees(disk, root, &listing, cx);
        }
        if self.projects.listings.get(key) != Some(&listing) {
            let was = self.projects.listings.insert(key.to_owned(), listing);
            self.refresh_projects(cx);
            self.leave_gone(cx);
            self.forget_removed(key, was, cx);
            self.tell_git_panel(cx);
            cx.notify();
        }
        self.follow_topics(cx);
    }

    /// The worktrees that git listed for a project in `was` and no longer does are over, and what
    /// was written for them with them: another one made in such a folder begins with nothing of
    /// theirs. What it was called stays for as long as a tab still has its row. One that is being
    /// removed keeps all of it until that is done, for its Undo.
    fn forget_removed(&mut self, key: &str, was: Option<Listing>, cx: &mut Context<Self>) {
        let rows = was.iter().flat_map(|was| &was.rows).map(|row| &row.folder);
        let going: Vec<String> = rows.filter(|at| self.is_ending(at)).cloned().collect();
        let projects = &mut self.projects;
        let now = projects.listings.get(key);
        if now.is_none_or(|now| now.state != GitState::Repo || now.error.is_some()) {
            return;
        }
        let mut over = Vec::new();
        for row in was.into_iter().flat_map(|was| was.rows) {
            if going.contains(&row.folder) {
                continue;
            }
            let is = |folder: &str| same_path(folder, &row.folder, WINDOWS);
            let mut there = projects.built.iter().flat_map(|project| &project.checkouts);
            if !there.any(|checkout| is(&checkout.folder)) {
                projects.kept.forget(&row.folder, WINDOWS);
            }
            let known = |p: &Project| projects.listings.get(&listing_key(&p.folder, WINDOWS));
            let mut listed = projects.built.iter().filter_map(known).flat_map(|said| &said.rows);
            // The main one is the repository itself, which no worktree takes the place of.
            if !row.main && !listed.any(|listed| is(&listed.folder)) {
                over.push(row.folder);
            }
        }
        for folder in over {
            self.forget_written(&folder, cx);
        }
    }

    /// The worktrees git lists for `root` take its trust, each after a look at its own git files
    /// ([`Git::adopt_linked`]); the panes in one then show its branch at once.
    fn adopt_worktrees(
        &mut self,
        disk: &Disk,
        root: String,
        listing: &Listing,
        cx: &mut Context<Self>,
    ) {
        let git = service_on(disk, cx);
        let there = listing.rows.iter().filter(|r| !r.gone && !is_network_path(&r.folder));
        let new: Vec<String> = there
            .map(|r| r.folder.clone())
            .filter(|folder| !git.is_trusted(&on_disk(folder).1))
            .collect();
        if new.is_empty() {
            return;
        }
        let used = |folder: &String| {
            self.panes.values().any(|p| match p.launch.server_place() {
                Some(there) => inside(&there.text(), folder, WINDOWS),
                None => inside(&p.cwd.to_string_lossy(), folder, WINDOWS),
            })
        };
        // Those with a pane first: its header asks for the trust until then.
        let (used, rest): (Vec<String>, Vec<String>) = new.into_iter().partition(used);
        let keys = |some: &[String]| -> Vec<String> {
            some.iter().map(|folder| listing_key(folder, WINDOWS)).collect()
        };
        self.projects.watch.adopting.extend([keys(&used), keys(&rest)].concat());
        cx.spawn(async move |this, cx| {
            for some in [used, rest] {
                let (git, root, keys) = (git.clone(), root.clone(), keys(&some));
                let adopt = cx.background_executor().spawn(async move {
                    // Not `any`, which stops at the first.
                    let adopt = |folder: &&String| git.adopt_linked(&root, &on_disk(folder).1);
                    some.iter().filter(adopt).count() > 0
                });
                let adopted = adopt.await;
                let _ = this.update(cx, |ws, cx| {
                    ws.projects.watch.adopting.retain(|key| !keys.contains(key));
                    if adopted {
                        ws.refresh_panes(None, cx).detach();
                    }
                    ws.tell_git_panel(cx);
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::is_there;

    /// Whether its folder answers or not, a `.git` that is a link is there: nobody looks where it
    /// leads.
    #[test]
    fn a_git_folder_behind_a_link_is_not_looked_through() {
        let tmp = tempfile::tempdir().unwrap();
        let (gone, git) = (tmp.path().join("gone"), tmp.path().join(".git"));
        assert!(!is_there(&git));
        std::fs::create_dir(&gone).unwrap();
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("cmd");
            let made = cmd.args(["/C", "mklink", "/J"]).arg(&git).arg(&gone).output().unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&gone, &git).unwrap();
        std::fs::remove_dir(&gone).unwrap();
        assert!(is_there(&git) && !is_there(&gone) && is_there(tmp.path()));
    }
}
