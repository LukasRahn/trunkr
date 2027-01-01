//! The files of a folder the user is in, for finding one by its name (Ctrl+K, the search in Files) or
//! by what stands in it. Names are read off the UI's thread as git has them, where it may be asked,
//! else by a walk of the folder, and what was read stays for the next time. Read when something is
//! looked for, never by a timer. And the files the user opened last, on this device.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Context, Entity, Global, Task};
use serde::{Deserialize, Serialize};
use trunkr_config::atomic::write_atomic;
use trunkr_core::file_find::{Hits, Names};
use trunkr_core::file_walk::{self, Until, Walked};
use trunkr_core::folder_move::Moves;
use trunkr_core::server_place::ServerPlace;
use trunkr_core::sftp::{Kind, posix_join};
use trunkr_core::text_find::{Found, Needle, in_folder};
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git, NoRepo, NoRoot};
use trunkr_sftp::Fs;

use crate::files_panel::moved::key_now;
use crate::files_panel::{effective_root, pane_folder_key};
use crate::servers::{self, Link};

/// How many folders' names are kept.
const KEPT: usize = 6;
/// How old a list may be to be used as it is: git is quick to ask again, and so is a walk of a folder
/// here, but for a large one. One over a server's files is not.
const FRESH: Duration = Duration::from_secs(3);
const FRESH_WALK: Duration = Duration::from_secs(60);
/// A walk here comes again only after so many times what it took.
const WALK_RESTS: u32 = 20;
/// Where a walk ends, here and over a server's files.
const MOST: usize = 50_000;
const TIME: Duration = Duration::from_secs(15);
const MOST_THERE: usize = 5_000;
const TIME_THERE: Duration = Duration::from_secs(12);
/// Up to so many names are looked through at each letter while the window waits; so few in a test that
/// it has both ways.
const AT_ONCE: usize = if cfg!(test) { 5 } else { 20_000 };
/// Of one folder there.
const MOST_IN_ONE: usize = 1_000;
/// How long a text is looked for in the files here, where git does not do it.
const LOOK_TIME: Duration = Duration::from_secs(30);

/// The files opened last, over all folders.
const RECENT_FILE: &str = "files-recent.json";
const RECENT: usize = 200;

/// A folder whose files are looked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Folder {
    pub disk: Disk,
    /// As its own system writes it.
    pub path: String,
}

impl Folder {
    /// The one Files shows under `key`; `None`: it is not known on this device.
    pub fn of(key: &str, cx: &App) -> Option<Folder> {
        if let Some(there) = ServerPlace::of_text(key) {
            return Some(Folder { disk: Disk::Server(there.profile.into()), path: there.folder });
        }
        let path = effective_root(key, cx)?.to_string_lossy().into_owned();
        Some(Folder { disk: Disk::Here, path })
    }

    /// What it goes by, whichever of the keys of Files led to it.
    fn key(&self) -> Option<String> {
        match &self.disk {
            Disk::Here => pane_folder_key(Path::new(&self.path)),
            Disk::Server(profile) => Some(ServerPlace::new(profile, &self.path)?.text()),
        }
    }

    /// The home folder or a whole disk: nobody looks for a file of a project there, and to read all
    /// that is in it takes long.
    pub fn is_vast(&self) -> bool {
        let home = trunkr_config::paths::home_dir().unwrap_or_default();
        let path = Path::new(&self.path);
        path.parent().is_none() || self.disk == Disk::Here && path == home
    }

    /// Whether its files can be reached now.
    pub fn is_there(&self, cx: &App) -> bool {
        match &self.disk {
            Disk::Here => true,
            Disk::Server(profile) => servers::link(profile, cx) == Link::On,
        }
    }
}

/// The names of a folder, as they were read.
struct Listed {
    folder: Folder,
    names: Arc<Names>,
    at: Instant,
    fresh: Duration,
    /// By a walk, so a text is looked for in these files and in no others.
    walked: bool,
}

/// A file the user opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Opened {
    folder: String,
    path: String,
}

/// What was read, and what is being read. Who shows names observes it.
pub(crate) struct Lists {
    /// The one read last at the end.
    of: Vec<Listed>,
    reading: Vec<(Folder, Watch, Task<()>)>,
    /// The one opened last first.
    opened: Vec<Opened>,
}

struct TheLists(Entity<Lists>);

impl Global for TheLists {}

pub(crate) fn lists(cx: &mut App) -> Entity<Lists> {
    if let Some(lists) = cx.try_global::<TheLists>() {
        return lists.0.clone();
    }
    let opened = opened_file(cx).and_then(|file| std::fs::read_to_string(file).ok());
    let opened = opened.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    let lists = cx.new(|_| Lists { of: Vec::new(), reading: Vec::new(), opened });
    cx.set_global(TheLists(lists.clone()));
    lists
}

/// [`lists`], if anything was looked for yet.
pub(crate) fn try_lists(cx: &App) -> Option<Entity<Lists>> {
    cx.try_global::<TheLists>().map(|lists| lists.0.clone())
}

fn opened_file(cx: &App) -> Option<PathBuf> {
    crate::config::data_dir(cx).map(|dir| dir.join(RECENT_FILE))
}

impl Lists {
    /// The names in `folder`, as far as they are known.
    pub fn names(&self, folder: &Folder) -> Option<Arc<Names>> {
        self.of.iter().find(|listed| listed.folder == *folder).map(|listed| listed.names.clone())
    }

    /// [`Self::names`], where they are from a walk of a folder here: what a text is looked for in.
    pub fn walked(&self, folder: &Folder) -> Option<&Arc<Names>> {
        let listed = self.of.iter().find(|listed| listed.folder == *folder)?;
        (listed.walked && folder.disk == Disk::Here).then_some(&listed.names)
    }

    pub fn is_reading(&self, folder: &Folder) -> bool {
        self.reading.iter().any(|(at, ..)| at == folder)
    }

    /// The files of `folder` are others by the user's own doing: its names are read anew when they
    /// are asked for next, and what is being read is from before.
    pub fn forget(&mut self, folder: &Folder, cx: &mut Context<Self>) {
        for listed in self.of.iter_mut().filter(|listed| listed.folder == *folder) {
            listed.fresh = Duration::ZERO;
        }
        if let Some(at) = self.reading.iter().position(|(at, ..)| at == folder) {
            self.reading.remove(at).1.cancel();
            self.look(folder, cx);
        }
    }

    /// Reads the names in `folder`, unless any are known: to have them once they are asked for.
    pub fn look_first(&mut self, folder: &Folder, cx: &mut Context<Self>) {
        if self.names(folder).is_none() {
            self.look(folder, cx);
        }
    }

    /// Reads the names in `folder` anew, unless they were read just now.
    pub fn look(&mut self, folder: &Folder, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let known = self.of.iter().find(|listed| listed.folder == *folder);
        let is_fresh = known.is_some_and(|known| now.duration_since(known.at) < known.fresh);
        if is_fresh || self.is_reading(folder) || !folder.is_there(cx) {
            return;
        }
        let git = crate::workspace::git_on(&folder.disk, cx);
        let of = folder.clone();
        let last = known.map(|known| known.names.clone());
        let watch = Watch::default();
        let on = watch.clone();
        let read = cx.spawn(async move |this, cx| {
            let (path, by) = (of.path.clone(), on.clone());
            let names = cx.background_spawn(async move { by_git(&git, &path, &by) }).await;
            let walked = names.is_none();
            let (names, fresh) = match names {
                Some(names) => (Some(names), FRESH),
                None => {
                    let fs = match &of.disk {
                        Disk::Here => Ok(None),
                        Disk::Server(profile) => {
                            let answer = cx.update(|cx| servers::files_quietly(profile, cx));
                            answer.recv().await.unwrap_or(Err(String::new())).map(Some)
                        }
                    };
                    let path = of.path.clone();
                    let names = cx.background_spawn(async move {
                        let began = Instant::now();
                        Some(match fs.ok()? {
                            Some(fs) => (by_walk_there(&*fs, &path, &on), FRESH_WALK),
                            None => {
                                let names = by_walk(Path::new(&path), &|| on.cancelled());
                                let rest = began.elapsed() * WALK_RESTS;
                                (names, rest.clamp(FRESH, FRESH_WALK))
                            }
                        })
                    });
                    names.await.map_or((None, FRESH), |(names, fresh)| (Some(names), fresh))
                }
            };
            // The same names stay the same list: nothing is looked for again in them.
            let names = cx.background_spawn(async move {
                names.map(|names| match last {
                    Some(last) if *last == names => last,
                    _ => Arc::new(names),
                })
            });
            let names = names.await;
            let _ = this.update(cx, |this, cx| {
                this.reading.retain(|(at, ..)| *at != of);
                if let Some(names) = names {
                    let at = cx.background_executor().now();
                    this.of.retain(|listed| listed.folder != of);
                    this.of.push(Listed { folder: of, names, at, fresh, walked });
                    let more = this.of.len().saturating_sub(KEPT);
                    this.of.drain(..more);
                }
                cx.notify();
            });
        });
        self.reading.push((folder.clone(), watch, read));
        cx.notify();
    }

    /// The files of `folder` the user opened, the last one first.
    pub fn recent(&self, folder: &Folder) -> Vec<String> {
        let Some(key) = folder.key() else { return Vec::new() };
        let of = self.opened.iter().filter(|opened| opened.folder == key);
        of.map(|opened| opened.path.clone()).collect()
    }

    /// The user opened `path` of the folder Files shows under `key`.
    pub fn note(&mut self, key: &str, path: &str, cx: &mut Context<Self>) {
        let Some(folder) = Folder::of(key, cx).and_then(|folder| folder.key()) else { return };
        let opened = Opened { folder, path: path.to_owned() };
        if self.opened.first() == Some(&opened) {
            return;
        }
        self.opened.retain(|known| *known != opened);
        self.opened.insert(0, opened);
        self.opened.truncate(RECENT);
        self.keep_opened(cx);
    }

    /// The folders have the names `moves` gives them: what was opened in them was opened there.
    pub fn move_folders(&mut self, moves: &Moves, cx: &mut Context<Self>) {
        let mut moved = false;
        for opened in &mut self.opened {
            let folder = key_now(moves, &opened.folder);
            moved |= folder != opened.folder;
            opened.folder = folder;
        }
        if moved {
            self.keep_opened(cx);
        }
    }

    fn keep_opened(&self, cx: &mut Context<Self>) {
        // Losing it costs only an order.
        if let (Some(file), Ok(text)) = (opened_file(cx), serde_json::to_vec(&self.opened)) {
            cx.background_spawn(async move {
                let _ = write_atomic(&file, &text);
            })
            .detach();
        }
    }
}

/// What was found among names, now or a moment later.
pub(crate) enum Among {
    Now(Hits),
    Later(Task<Hits>),
}

/// What `find` makes of `names`: at once, or where there are many of them off the UI's thread.
pub(crate) fn among(
    names: Arc<Names>,
    find: impl FnOnce(&Names) -> Hits + Send + 'static,
    cx: &App,
) -> Among {
    match names.len() <= AT_ONCE {
        true => Among::Now(find(&names)),
        false => Among::Later(cx.background_spawn(async move { find(&names) })),
    }
}

/// `None`: git may not be asked there, or has no answer.
fn by_git(git: &Git, folder: &str, watch: &Watch) -> Option<Names> {
    let at = git.repo_at(folder).ok()?;
    let files = git.files(&at, folder, watch).ok()?;
    Some(Names::new(files.paths, files.cut))
}

fn by_walk(folder: &Path, stop: &(dyn Fn() -> bool + Sync)) -> Names {
    let Walked { paths, cut } = file_walk::walk(folder, &Until { most: MOST, time: TIME, stop });
    Names::new(paths, cut)
}

/// The walk over a server's files. A link is none of its folder's, wherever it leads.
fn by_walk_there(fs: &dyn Fs, folder: &str, watch: &Watch) -> Names {
    let read = |at: &str| {
        let dir = if at.is_empty() { folder.to_owned() } else { posix_join(folder, at) };
        let list = fs.list(&dir, MOST_IN_ONE).ok()?;
        let entries = list.entries.into_iter().filter(|entry| {
            matches!(entry.kind, Kind::Dir | Kind::File) && !entry.name.contains(['/', '\0'])
        });
        let found = |entry: trunkr_core::sftp::Entry| file_walk::Found {
            dir: entry.kind == Kind::Dir,
            name: entry.name,
        };
        Some(entries.map(found).collect())
    };
    let stop = || fs.closed() || watch.cancelled();
    let until = Until { most: MOST_THERE, time: TIME_THERE, stop: &stop };
    let Walked { paths, cut } = file_walk::walk_with(read, &until);
    Names::new(paths, cut)
}

/// What stands in the way of looking into the files of a server's folder.
pub(crate) const ONLY_TRUSTED: &str = "On a server only in a repository you trust";

/// `needle` in the files of `folder`: by git, where it may be asked, else in every file `names` has,
/// or a walk finds. Not on the UI's thread.
pub(crate) fn search(
    git: &Git,
    folder: &Folder,
    names: Option<&Names>,
    needle: &Needle,
    watch: &Watch,
) -> Result<Found, String> {
    let here = folder.disk == Disk::Here;
    match git.repo_at(&folder.path) {
        Ok(at) => match git.search(&at, &folder.path, needle, watch) {
            // One that cannot do it leaves it to us.
            Err(why) if !here || watch.cancelled() => return Err(why),
            Err(_) => {}
            found => return found,
        },
        Err(no) if !here => {
            return Err(match &no {
                NoRepo::No(NoRoot::NotRepo) | NoRepo::Untrusted { .. } => ONLY_TRUSTED.into(),
                NoRepo::No(why) => why.message().to_owned(),
                NoRepo::OldGit => "git there is too old".into(),
            });
        }
        Err(_) => {}
    }
    let folder = Path::new(&folder.path);
    let stop = || watch.cancelled();
    let walked;
    let names = match names {
        Some(names) => names,
        None => {
            walked = by_walk(folder, &stop);
            &walked
        }
    };
    Ok(in_folder(folder, names, needle, &Until { most: MOST, time: LOOK_TIME, stop: &stop }))
}
