//! The pages the agents made, as the app has them ([`trunkr_chat::pages`]): the one list of them for
//! all windows, read off the UI's thread at the first page of a run and written after every change,
//! and the pages' files. What shows a page follows [`PageEvent`].

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_channel::{Receiver, Sender};
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Global, Task};
use trunkr_chat::page;
pub(crate) use trunkr_chat::pages::FOLDER;
use trunkr_chat::pages::{Found, INDEX, MAX_INDEX, Page, Pages, Told, Writer, Written};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::folder_move::Moves;

/// The folder is swept again after so many answers with pages.
const SWEEPS: usize = 64;
/// What was shown in the last day does not go: a chat may have it still. In ms.
const SHOWN: u64 = 24 * 60 * 60 * 1000;

/// The switch "Pages in answers", in `settings`; they are on where nobody said.
pub(crate) const SWITCH: &str = "chatPages";

/// What became of the pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PageEvent {
    /// The page with this id has another newest version, or is new.
    Newer(String),
    /// The list is another one: a name, one that is kept, one that went.
    Changed,
}

enum Job {
    /// `told` closes once it is done.
    Note {
        writer: Writer,
        pages: Vec<Written>,
        css: Arc<str>,
        told: Option<Sender<()>>,
    },
    /// Folders have other names: once the list is read.
    Move(Moves),
    Save,
    Tidy,
}

pub(crate) struct PageStore {
    pages: Pages,
    /// The data folder; without one nothing is written.
    data: Option<PathBuf>,
    /// The list was read.
    read: bool,
    jobs: Sender<Job>,
    _work: Task<()>,
}

struct Shared(Entity<PageStore>);

impl Global for Shared {}

impl EventEmitter<PageEvent> for PageStore {}

/// The one store; the first who asks has it read.
pub(crate) fn store(cx: &mut App) -> Entity<PageStore> {
    if !cx.has_global::<Shared>() {
        let data = crate::config::data_dir(cx);
        let store = cx.new(|cx| PageStore::new(data, cx));
        cx.set_global(Shared(store));
    }
    cx.global::<Shared>().0.clone()
}

/// Whether the user wants pages at all: agents hear of them, and those they write show as such.
pub(crate) fn are_on(cx: &App) -> bool {
    crate::config::setting(cx, SWITCH, true)
}

/// It, once somebody asked for it.
pub(crate) fn known(cx: &App) -> Option<&PageStore> {
    Some(cx.try_global::<Shared>()?.0.read(cx))
}

impl PageStore {
    fn new(data: Option<PathBuf>, cx: &mut Context<Self>) -> PageStore {
        let (jobs, todo) = async_channel::unbounded();
        let _work = cx.spawn(async move |this, cx| {
            let _ = work(this, todo, cx).await;
        });
        PageStore { pages: Pages::default(), data, read: false, jobs, _work }
    }

    /// `writer` wrote `pages`, in this order. They are files with the look `css` before anybody hears
    /// of them.
    pub fn note(&self, writer: Writer, pages: Vec<Written>, css: Arc<str>) {
        if !pages.is_empty() {
            let _ = self.jobs.try_send(Job::Note { writer, pages, css, told: None });
        }
    }

    /// The same of one page, for who waits until it is there: what comes back ends then.
    pub fn note_one(&self, writer: Writer, page: Written, css: Arc<str>) -> Receiver<()> {
        let (told, done) = async_channel::bounded(1);
        let _ = self.jobs.try_send(Job::Note { writer, pages: vec![page], css, told: Some(told) });
        done
    }
}

impl PageStore {
    pub fn pages(&self) -> &Pages {
        &self.pages
    }

    /// Whether the list was read: before that nobody knows what there is.
    pub fn is_read(&self) -> bool {
        self.read
    }

    /// Where the version in `file` lies.
    pub fn path_of(&self, file: &str) -> Option<PathBuf> {
        let is = page::is_file_name(file);
        Some(self.data.as_ref().filter(|_| is)?.join(FOLDER).join(file))
    }

    pub fn keep(&mut self, id: &str, kept: bool, cx: &mut Context<Self>) {
        let changed = self.pages.keep(id, kept);
        self.changed(changed, cx);
    }

    pub fn rename(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        let changed = self.pages.rename(id, name);
        self.changed(changed, cx);
    }

    /// Takes a page out of the list; an Undo gives it to [`Self::put_back`]. Its files go at a later
    /// start, a day after they were last shown; until then it can come back.
    pub fn remove(&mut self, id: &str, cx: &mut Context<Self>) -> Option<Page> {
        let page = self.pages.remove(id);
        self.changed(page.is_some(), cx);
        page
    }

    pub fn put_back(&mut self, page: Page, cx: &mut Context<Self>) {
        self.pages.put_back(page);
        self.changed(true, cx);
    }

    /// The pages of the agents that worked in the folders of `moves` go by their new names.
    pub fn move_folders(&self, moves: &Moves) {
        let _ = self.jobs.try_send(Job::Move(moves.clone()));
    }

    /// A page's file was not there: what has none any more leaves the list.
    pub fn is_missed(&self) {
        let _ = self.jobs.try_send(Job::Tidy);
    }

    fn changed(&self, changed: bool, cx: &mut Context<Self>) {
        if changed {
            let _ = self.jobs.try_send(Job::Save);
            cx.emit(PageEvent::Changed);
            cx.notify();
        }
    }
}

/// Reads the list, then does one thing after the other: what is written last is what is so last.
async fn work(
    this: gpui::WeakEntity<PageStore>,
    todo: Receiver<Job>,
    cx: &mut gpui::AsyncApp,
) -> Option<()> {
    let data = this.read_with(cx, |this, _| this.data.clone()).ok()?;
    if let Some(data) = data.clone() {
        let (pages, changed) = cx.background_spawn(async move { load(&data) }).await;
        this.update(cx, |this, _| this.pages = pages).ok()?;
        if changed {
            save(&this, cx).await?;
        }
    }
    this.update(cx, |this, cx| {
        this.read = true;
        cx.emit(PageEvent::Changed);
        cx.notify();
    })
    .ok()?;
    let mut noted = 0;
    while let Ok(job) = todo.recv().await {
        if matches!(job, Job::Tidy) {
            tidy(&this, cx).await?;
        } else if let Job::Move(moves) = job {
            let moved = this.update(cx, |this, cx| {
                let moved = this.pages.move_folders(|folder| moves.now(folder));
                if moved {
                    cx.emit(PageEvent::Changed);
                    cx.notify();
                }
                moved
            });
            if !moved.ok()? {
                continue;
            }
        } else if let Job::Note { writer, pages, css, told: _told } = job {
            let folder = data.as_ref().map(|data| data.join(FOLDER));
            let write = async move { files_of(folder.as_deref(), &css, pages) };
            let told = cx.background_spawn(write).await;
            let news = this
                .update(cx, |this, cx| {
                    let news = this.pages.note(&writer, &told, epoch_now_ms());
                    news.pages.iter().for_each(|id| cx.emit(PageEvent::Newer(id.clone())));
                    if news.changed {
                        cx.notify();
                    }
                    news
                })
                .ok()?;
            if !news.changed {
                continue;
            }
            noted += 1;
            if noted % SWEEPS == 0 {
                tidy(&this, cx).await?;
            }
        }
        save(&this, cx).await?;
    }
    Some(())
}

/// Writes the list as it is now.
async fn save(this: &gpui::WeakEntity<PageStore>, cx: &mut gpui::AsyncApp) -> Option<()> {
    let now =
        |this: &PageStore, _: &App| Some((this.data.as_ref()?.join(INDEX), this.pages.clone()));
    let Some((file, pages)) = this.read_with(cx, now).ok()? else { return Some(()) };
    let write = async move {
        trunkr_config::atomic::write_atomic(&file, pages.to_json().as_bytes())
            .inspect_err(|e| log::warn!("pages: the list was not kept: {e}"))
    };
    let _ = cx.background_spawn(write).await;
    Some(())
}

/// Takes away what is old or too much.
async fn tidy(this: &gpui::WeakEntity<PageStore>, cx: &mut gpui::AsyncApp) -> Option<()> {
    let folder = this.read_with(cx, |this, _| Some(this.data.as_ref()?.join(FOLDER))).ok()?;
    let Some(folder) = folder else { return Some(()) };
    let from = folder.clone();
    let files = cx.background_spawn(async move { files_in(&from) }).await;
    let Some(files) = files else { return Some(()) };
    let goes = this.update(cx, |this, cx| {
        let (goes, changed) = sweep(&mut this.pages, &files);
        if changed {
            cx.emit(PageEvent::Changed);
            cx.notify();
        }
        (goes, this.data.clone().map(|data| (data, this.pages.clone())))
    });
    let (goes, stay) = goes.ok()?;
    let clear = async move {
        delete(&folder, &goes);
        if let Some((data, pages)) = stay {
            crate::page_tiles::sweep(&data, &pages);
        }
    };
    cx.background_spawn(clear).await;
    Some(())
}

/// The pages of an answer as files in `folder`: those that could be written.
fn files_of(folder: Option<&Path>, css: &str, pages: Vec<Written>) -> Vec<Told> {
    let there = |one: &Written| {
        let Some(folder) = folder else { return true };
        let written = write_page(folder, css, &one.title, &one.html);
        written.inspect_err(|e| log::warn!("a page: {e}")).is_ok()
    };
    pages.into_iter().filter(there).map(|one| one.told()).collect()
}

fn ms(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |at| at.as_millis() as u64)
}

/// The files in the pages' folder; `None`: it cannot be read, which says nothing of them.
fn files_in(folder: &Path) -> Option<Vec<Found>> {
    let all = match std::fs::read_dir(folder) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        all => all.inspect_err(|e| log::warn!("the pages: {e}")).ok()?,
    };
    let found = |file: std::fs::DirEntry| {
        let meta = file.metadata().ok().filter(|meta| meta.is_file())?;
        let used = ms(meta.modified().ok()?);
        Some(Found { file: file.file_name().into_string().ok()?, used, size: meta.len() })
    };
    Some(all.flatten().filter_map(found).collect())
}

/// Deletes `files`, but not one that was shown since.
fn delete(folder: &Path, files: &[Found]) {
    for found in files {
        let file = folder.join(&found.file);
        let used = std::fs::symlink_metadata(&file).and_then(|meta| meta.modified()).map(ms);
        if used.is_ok_and(|used| used == found.used) {
            let _ = std::fs::remove_file(&file);
        }
    }
}

/// The list as it is on the disk, with what the folder has besides and without what is old. Whether
/// it is to be written. Reads and writes the disk.
fn load(data: &Path) -> (Pages, bool) {
    let (index, folder) = (data.join(INDEX), data.join(FOLDER));
    let now = epoch_now_ms();
    let small = std::fs::metadata(&index).is_ok_and(|meta| meta.len() <= MAX_INDEX);
    let read = small.then(|| text_of(&index)).flatten();
    let read = read.and_then(|text| Pages::read(&text));
    let lost = read.is_none() && index.exists();
    let (mut pages, whole) = read.unwrap_or_default();
    if lost {
        log::warn!("pages: the list does not read and is moved aside");
        let _ = std::fs::rename(&index, index.with_extension("json.bad"));
    }
    let Some(mut files) = files_in(&folder) else { return (pages, false) };
    if lost {
        // Nobody knows any more which of them were to be kept: all have their time anew.
        for found in files.iter_mut().filter(|found| page::is_file_name(&found.file)) {
            if used(&folder.join(&found.file)).is_ok() {
                found.used = now;
            }
        }
    }
    if !whole {
        for (found, title) in titles_of(&folder, pages.unknown(&files)) {
            pages.adopt(&found, &title);
        }
    }
    let (goes, changed) = sweep(&mut pages, &files);
    delete(&folder, &goes);
    crate::page_tiles::sweep(data, &pages);
    (pages, changed || !whole && !files.is_empty())
}

/// What `file` says. Another program may hold it for a moment, which is no damage.
fn text_of(file: &Path) -> Option<String> {
    use std::io::ErrorKind::{InvalidData, NotFound};
    for _ in 0..10 {
        match std::fs::read_to_string(file) {
            Ok(text) => return Some(text),
            Err(e) if matches!(e.kind(), NotFound | InvalidData) => return None,
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
    None
}

/// Brings `pages` and the folder's `files` together. Which are to go, and whether the list is another
/// one.
fn sweep(pages: &mut Pages, files: &[Found]) -> (Vec<Found>, bool) {
    let now = epoch_now_ms();
    let (mut goes, changed) = pages.sweep(files, now);
    // A chat may still show it, though the user took it out of the list.
    goes.retain(|found| now.saturating_sub(found.used) > SHOWN);
    (goes, changed)
}

/// Each of `files` with what it is called: its beginning says it, which is the app's.
fn titles_of(folder: &Path, files: Vec<&Found>) -> Vec<(Found, String)> {
    let title = |file: &Found| {
        let mut head = Vec::new();
        let read = std::fs::File::open(folder.join(&file.file));
        read.ok()?.take(64 * 1024).read_to_end(&mut head).ok()?;
        Some(page::parts_of(&String::from_utf8_lossy(&head))?.0)
    };
    files.into_iter().map(|file| (file.clone(), title(file).unwrap_or_default())).collect()
}

/// A page's file is as new as its last use.
fn used(file: &Path) -> std::io::Result<()> {
    std::fs::File::options().write(true).open(file)?.set_modified(SystemTime::now())
}

/// The file of the page `html` called `title` in `folder`, written if it is not there or has another
/// look than `css`. Writes the disk.
pub(crate) fn write_page(
    folder: &Path,
    css: &str,
    title: &str,
    html: &str,
) -> std::io::Result<PathBuf> {
    let document = page::document(title, css, html);
    let file = folder.join(page::file_name(title, html));
    let is_so = std::fs::read(&file).is_ok_and(|was| was == document.as_bytes());
    if !is_so || used(&file).is_err() {
        std::fs::create_dir_all(folder)?;
        trunkr_config::atomic::write_atomic(&file, document.as_bytes())?;
    }
    Ok(file)
}

/// [`dress`] for a small picture of it, which is no look at it: the page is as old as it was. Writes
/// the disk.
pub(crate) fn dress_unseen(file: &Path, css: &str) -> std::io::Result<()> {
    let was = std::fs::metadata(file)?.modified()?;
    dress(file, css)?;
    std::fs::File::options().write(true).open(file)?.set_modified(was)
}

/// Gives the page in `file` the look `css`, for one that shows without its conversation. Writes the
/// disk.
pub(crate) fn dress(file: &Path, css: &str) -> std::io::Result<()> {
    let text = std::fs::read_to_string(file)?;
    let none = || std::io::Error::from(std::io::ErrorKind::InvalidData);
    let (title, html) = page::parts_of(&text).ok_or_else(none)?;
    let folder = file.parent().ok_or_else(none)?;
    write_page(folder, css, &title, html).map(drop)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::TestAppContext;

    use super::*;

    const DAY: u64 = 24 * 60 * 60;

    /// Lets `file` rest for so many days.
    fn rest(file: &Path, days: u64) {
        let file = std::fs::File::options().write(true).open(file).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(days * DAY + 60)).unwrap();
    }

    fn start(data: &Path, cx: &mut TestAppContext) -> Entity<PageStore> {
        cx.executor().allow_parking();
        let config = crate::config::load_isolated(data);
        cx.update(|cx| cx.set_global(crate::config::AppConfig(config)));
        let store = cx.new(|cx| PageStore::new(Some(data.into()), cx));
        cx.run_until_parked();
        assert!(store.read_with(cx, |store, _| store.is_read()));
        store
    }

    fn note(store: &Entity<PageStore>, title: &str, html: &str, cx: &mut TestAppContext) {
        let writer =
            Writer { agent: "claude".into(), conversation: Some("a".into()), folder: "/x".into() };
        let page = Written { block: 0, title: title.into(), nth: 0, html: html.into(), at: None };
        store.read_with(cx, |store, _| store.note(writer, vec![page], "a{}\n".into()));
        cx.run_until_parked();
    }

    /// WHEN an agent wrote a page THEN its file is there as somebody hears of it, and the next start
    /// knows it with its versions and what the user made of it.
    #[gpui::test]
    fn the_next_start_knows_the_pages(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let store = start(dir.path(), cx);
        let heard = std::rc::Rc::<std::cell::RefCell<Vec<PageEvent>>>::default();
        let (to, data) = (heard.clone(), dir.path().to_path_buf());
        cx.update(|cx| {
            cx.subscribe(&store, move |store, event, cx| {
                for page in store.read(cx).pages().all() {
                    assert!(data.join(FOLDER).join(&page.newest().file).is_file());
                }
                to.borrow_mut().push(event.clone());
            })
            .detach();
        });
        note(&store, "Map", "1", cx);
        note(&store, "Map", "2", cx);
        let id = store.read_with(cx, |store, _| store.pages().all()[0].id.clone());
        assert_eq!(*heard.borrow(), [PageEvent::Newer(id.clone()), PageEvent::Newer(id.clone())]);
        note(&store, "Map", "2", cx);
        assert_eq!(heard.borrow().len(), 2, "it is no news");
        store.update(cx, |store, cx| store.rename(&id, "The hall", cx));
        cx.run_until_parked();
        assert_eq!(heard.borrow().last(), Some(&PageEvent::Changed));

        let again = start(dir.path(), cx);
        again.read_with(cx, |store, _| {
            let page = store.pages().page(&id).unwrap();
            assert_eq!((page.name(), page.kept, page.versions().len()), ("The hall", true, 2));
            assert!(store.path_of(&page.newest().file).unwrap().is_file());
            assert_eq!(store.path_of("../chat-pages.json"), None);
        });
    }

    /// WHEN the app starts THEN pages from before there was a list are in it, a list that is damaged
    /// is moved aside and no page is lost with it, and what is old goes.
    #[gpui::test]
    fn pages_without_a_list_are_found(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(FOLDER);
        let [new, old] =
            ["New & <b>", "Old"].map(|title| write_page(&folder, "", title, "x").unwrap());
        std::fs::write(folder.join("report.html"), "the user's").unwrap();
        rest(&old, 31);
        let names = |store: &Entity<PageStore>, cx: &mut TestAppContext| -> Vec<String> {
            store.read_with(cx, |s, _| s.pages().all().iter().map(|p| p.name().into()).collect())
        };
        let store = start(dir.path(), cx);
        assert_eq!(names(&store, cx), ["New & <b>"]);
        assert!(new.is_file() && !old.exists() && folder.join("report.html").is_file());

        rest(&new, 31);
        std::fs::write(dir.path().join(INDEX), "{\"pages\": [").unwrap();
        let store = start(dir.path(), cx);
        assert_eq!(names(&store, cx), ["New & <b>"], "it may have been one to keep");
        let half = write_page(&folder, "", "Half", "x").unwrap();
        let store = start(dir.path(), cx);
        assert_eq!(names(&store, cx), ["New & <b>"], "the list is good, and does not have it");
        assert!(half.is_file(), "a chat shows it");
        assert!(dir.path().join("chat-pages.json.bad").is_file());
        assert!(Pages::read(&std::fs::read_to_string(dir.path().join(INDEX)).unwrap()).is_some());
    }

    /// WHEN the user takes a page away THEN it is out of the list at once, comes back whole while its
    /// file is there, and is gone from the disk at a later start.
    #[gpui::test]
    fn a_page_that_is_taken_away_can_come_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let store = start(dir.path(), cx);
        note(&store, "Map", "1", cx);
        let (id, file) = store.read_with(cx, |store, _| {
            let page = store.pages().all()[0].clone();
            (page.id.clone(), store.path_of(&page.newest().file).unwrap())
        });
        let page = store.update(cx, |store, cx| store.remove(&id, cx)).unwrap();
        note(&store, "Map", "1", cx);
        assert!(store.read_with(cx, |store, _| store.pages().is_empty()));
        start(dir.path(), cx);
        assert!(file.is_file(), "a chat may still show it");
        store.update(cx, |store, cx| store.put_back(page, cx));
        cx.run_until_parked();
        rest(&file, 2);
        let store = start(dir.path(), cx);
        assert!(file.is_file() && store.read_with(cx, |s, _| s.pages().page(&id).is_some()));
        store.update(cx, |store, cx| store.remove(&id, cx));
        cx.run_until_parked();
        start(dir.path(), cx);
        assert!(!file.exists());
    }

    /// WHEN a page gets another look THEN it is the same file with the same words.
    #[test]
    fn a_page_is_written_once() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pages");
        let file = write_page(&folder, "a{}\n", "One", "<p>1").unwrap();
        for by in [true, false] {
            rest(&file, 3);
            match by {
                true => dress(&file, "b{}\n").unwrap(),
                false => assert_eq!(write_page(&folder, "b{}\n", "One", "<p>1").unwrap(), file),
            }
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(text.contains("b{}") && !text.contains("a{}") && text.contains("<p>1"));
            let ago = file.metadata().unwrap().modified().unwrap().elapsed().unwrap_or_default();
            assert!(ago < Duration::from_secs(DAY), "it was just used");
        }
        let users = folder.join("report.html");
        std::fs::write(&users, "<p>the user's").unwrap();
        assert!(dress(&users, "b{}\n").is_err());
    }
}
