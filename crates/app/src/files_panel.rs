//! The right panel's Files tab (Electron's `files-panel.ts`, gotcha #16): the active workspace's
//! folder as a tree that reads a folder level when it opens, file operations on its rows' menu,
//! and the file a click opens, as a document over the panes ([`doc`]). The folder comes from the
//! workspace id, never from the view: its root on this device, or a folder picked here in the
//! system's dialog for the session. Every file operation is `manifold_core::workspace_files`',
//! behind its guards, and runs off the UI thread: a big folder deleted or a slow share stalls no
//! window. While the panel shows or a file is open, the folder and the file are looked at again
//! every two seconds, and an open file with nothing unsaved follows the disk.

pub(crate) mod doc;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gpui::{
    AnyElement, AnyView, App, ClickEvent, ClipboardItem, Context, Entity, EventEmitter,
    FocusHandle, KeyBinding, MouseButton, MouseDownEvent, PathPromptOptions, Pixels, Point,
    ScrollHandle, SharedString, Subscription, Task, Window, div, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::file_stamp::FileStamp;
use manifold_core::workspace_files::{
    FileError, FileList, FileText, create_file, create_folder, delete, files_root, list_dir,
    on_disk, read_file, rename, safe_resolve, safe_resolve_real,
};
use manifold_ui::{
    Choice, ChoiceKind, DialogOptions, IconButton, IconKind, MenuFamily, MenuItem, PromptOptions,
    ScrollArea, Tip, chrome, confirm, hsla, open_dialog, open_menu, prompt, toast, toast_refused,
};

use crate::config::AppConfig;
use crate::editor_dialogs::{ask_discard, ask_discard_all, unreadable};
use crate::workspace::side_panel::{DocEvent, SideContext, SideTabView};
use doc::{DocOut, FileDoc};

/// Folders picked with "Change folder", per workspace, for this session: the Files tab browses
/// them, and a pane's printed paths are files of them (Electron's `effectiveRoot`).
#[derive(Default)]
pub struct PickedRoots(HashMap<String, PathBuf>);

impl gpui::Global for PickedRoots {}

/// The folder workspace `id`'s files are under on this device: one picked this session, else its
/// own; `None` for a workspace this device has no folder for. From the id, never from a view
/// (gotcha #16). A plain tab's [`pane_folder_key`] (#485) is its pane's folder, or one picked.
pub fn effective_root(id: &str, cx: &App) -> Option<PathBuf> {
    let config = cx.try_global::<AppConfig>().map(|c| &c.0.config)?;
    let none = HashMap::new();
    let picked = cx.try_global::<PickedRoots>().map_or(&none, |p| &p.0);
    files_root(config, id, picked)
        .or_else(|| pane_folder(id).map(|own| picked.get(id).cloned().unwrap_or(own)))
}

/// What a tab that is no saved workspace keys its files under (#485): the folder its active pane's
/// shell started in, which Files shows and a printed path or `open_file` reads from.
const PANE_FOLDER: &str = "pane-folder:";

/// The Files key of a plain tab's pane started in `dir`; `None` for no absolute folder.
pub fn pane_folder_key(dir: &Path) -> Option<String> {
    dir.is_absolute().then(|| format!("{PANE_FOLDER}{}", dir.display()))
}

/// The folder a [`pane_folder_key`] stands for.
fn pane_folder(id: &str) -> Option<PathBuf> {
    id.strip_prefix(PANE_FOLDER).map(PathBuf::from)
}

/// How often the folder and the open file are looked at again (Electron watches the folder).
// shortcut: a poll of the open folders, not a file system watcher (none is in Cargo.lock); a
// watcher once trees get deep enough for the listing to cost.
const POLL: Duration = Duration::from_secs(2);

/// The tree's notes: one short line each, the rest in their tooltip ([`note_tip`]).
/// A plain tab's pane with no folder here (#485): an SSH pane, a browser pane.
const NO_LOCAL: &str = "No local folder";
const NO_FOLDER: &str = "Folder not on this device";
const UNREADABLE: &str = "Can’t read this folder";
const EMPTY: &str = "Empty folder";

/// What a note means, on its tooltip.
fn note_tip(note: &str) -> &'static str {
    match note {
        NO_LOCAL => {
            "This pane has no folder on this device. An SSH pane's folder is on its \
            server: browse it with SFTP."
        }
        NO_FOLDER => "This workspace has no folder on this device. Pick one in Workspaces.",
        UNREADABLE => "It may have been moved or deleted.",
        _ => "Right-click to add a file or folder.",
    }
}

/// The editor's keys.
pub fn bindings() -> Vec<KeyBinding> {
    doc::bindings()
}

/// Opens `path` (from the folder shown) in the editor, for screenshots without a mouse
/// (`--actions files::OpenTestFile={"path":"src/main.rs"}`). Debug builds only.
#[cfg(debug_assertions)]
#[derive(Clone, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
#[action(namespace = files)]
pub struct OpenTestFile {
    pub path: String,
}

/// One line of the tree.
#[derive(Debug, PartialEq)]
enum Row {
    /// A file or folder: its path from the root (`/` between the parts), its name, how deep it
    /// sits, and for a folder whether it is open.
    Entry { rel: String, name: String, dir: bool, depth: usize, open: bool },
    /// A folder's note: empty, unreadable, cut short.
    Note { text: &'static str, depth: usize },
}

/// The tree as rows: `listings` holds each folder level read so far (`""` the root, `None` for
/// one that could not be read), `expanded` the folders shown open.
fn tree_rows(listings: &HashMap<String, Option<FileList>>, expanded: &HashSet<String>) -> Vec<Row> {
    let mut rows = Vec::new();
    if let Some(Some(root)) = listings.get("") {
        level_rows(&mut rows, listings, expanded, root, "", 0);
    }
    rows
}

fn level_rows(
    rows: &mut Vec<Row>,
    listings: &HashMap<String, Option<FileList>>,
    expanded: &HashSet<String>,
    list: &FileList,
    parent: &str,
    depth: usize,
) {
    for entry in &list.entries {
        let rel = match parent {
            "" => entry.name.clone(),
            _ => format!("{parent}/{}", entry.name),
        };
        let open = entry.dir && expanded.contains(&rel);
        let name = entry.name.clone();
        rows.push(Row::Entry { rel: rel.clone(), name, dir: entry.dir, depth, open });
        if !open {
            continue;
        }
        let inner = depth + 1;
        match listings.get(&rel) {
            None => {}
            Some(None) => rows.push(Row::Note { text: "can’t read folder", depth: inner }),
            Some(Some(list)) if list.entries.is_empty() => {
                rows.push(Row::Note { text: "empty", depth: inner })
            }
            Some(Some(list)) => level_rows(rows, listings, expanded, list, &rel, inner),
        }
    }
    if list.truncated {
        rows.push(Row::Note { text: "… more items (list truncated)", depth });
    }
}

/// A typed path in the one spelling the tree and the open file use: `/` between the parts, no
/// `.` parts, no empty ones (`a\b/./c/` is `a/b/c`). Without it, a file opened as `notes\a.md`
/// would not follow its folder `notes` being renamed or deleted.
fn tidy_rel_path(value: &str) -> String {
    let parts = value.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".");
    parts.collect::<Vec<_>>().join("/")
}

/// What is wrong with a typed path (`validateRelPath`); the file operations check it again.
fn check_rel_path(value: &str) -> Result<(), SharedString> {
    if tidy_rel_path(value).is_empty() {
        return Err("Enter a name".into());
    }
    if value.starts_with(['/', '\\']) {
        return Err("Use a path relative to the workspace (no leading slash)".into());
    }
    if value.split(['/', '\\']).any(|part| part == "..") {
        return Err("Path can’t contain “..”".into());
    }
    if value.contains([':', '*', '?', '"', '<', '>', '|']) {
        return Err("Path contains invalid characters".into());
    }
    Ok(())
}

/// The folder holding `path` (`""` for a top-level entry).
fn parent_dir(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

/// Where `open` is after `from` moved to `to`: there itself, or inside a moved folder.
fn moved(open: &str, from: &str, to: &str) -> Option<String> {
    if open == from {
        return Some(to.to_owned());
    }
    open.strip_prefix(from).filter(|rest| rest.starts_with('/')).map(|rest| format!("{to}{rest}"))
}

/// The unsaved-changes question when a workspace switch would close the file.
#[derive(Clone, Copy)]
enum Leave {
    Discard,
    Stay,
    Save,
}

/// What a poll reads off the UI thread: the open folders, and each open file that changed.
struct Look {
    generation: u64,
    root: PathBuf,
    dirs: Vec<String>,
    files: Vec<(PathBuf, String, FileStamp)>,
}

struct Seen {
    generation: u64,
    listings: Vec<(String, Option<FileList>)>,
    /// Each open file read anew, with the version the editor showed when the poll looked.
    files: Vec<(String, FileStamp, FileText)>,
}

impl Look {
    fn run(self) -> Seen {
        let listings = read_levels(&self.root, self.dirs);
        // A file is read only when its version moved.
        let files = self.files.into_iter().filter_map(|(root, path, seen)| {
            let abs = on_disk(&safe_resolve_real(&root, &path)?);
            let now = std::fs::metadata(abs).ok().map(|m| FileStamp::of(&m))?;
            (now != seen).then(|| read_file(&root, &path).ok()).flatten().map(|f| (path, seen, f))
        });
        Seen { generation: self.generation, listings, files: files.collect() }
    }
}

/// Each of `dirs` as it is now under `root`.
fn read_levels(root: &Path, dirs: Vec<String>) -> Vec<(String, Option<FileList>)> {
    dirs.into_iter()
        .map(|dir| {
            let list = list_dir(root, &dir);
            (dir, list)
        })
        .collect()
}

pub struct FilesPanel {
    workspace: Option<String>,
    name: Option<String>,
    /// The folder shown: the workspace's own on this device or one picked here; `None` without
    /// a saved workspace, or with one whose folder this device does not know.
    root: Option<PathBuf>,
    /// The workspace's own folder here, to tell a picked one from it (⌂).
    home: Option<PathBuf>,
    listings: HashMap<String, Option<FileList>>,
    expanded: HashSet<String>,
    /// Bumped with every new folder and every change made here: a read started before it is
    /// dropped.
    generation: u64,
    /// Bumped with every file asked to open and every new folder: an older read is dropped.
    load_seq: u64,
    /// Held by each create, rename and delete while it runs, so a second one (the same big folder
    /// deleted again) meets the disk the first one left.
    // shortcut: one lock for all of them; a rename waits behind a long delete elsewhere.
    ops: Arc<Mutex<()>>,
    /// Bumped with every switch asked for: an answer to an older one's dialog is dropped.
    switch_gen: u64,
    shown: bool,
    /// The workspace the user did not want to leave over unsaved changes: not asked again until
    /// the window moves on to another.
    declined: Option<Option<String>>,
    scroll: ScrollHandle,
    /// The file shown: one of `docs`.
    doc: Entity<FileDoc>,
    /// Every open file, in the order of the editor's tabs (#996): a second one opens beside the
    /// first only while the layout has an editor block; else there is one, `doc`.
    docs: Vec<Entity<FileDoc>>,
    /// The layout in use has an editor block.
    editor: bool,
    /// The doc the last load reads into, and the one shown before a new tab was made for it:
    /// a tab whose file does not open goes again, and that one shows (#996).
    loading: Option<Entity<FileDoc>>,
    before_tab: Option<Entity<FileDoc>>,
    poll: Option<Task<()>>,
    _docs: HashMap<gpui::EntityId, Subscription>,
}

impl EventEmitter<DocEvent> for FilesPanel {}

impl FilesPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (doc, events) = Self::make_doc(window, cx);
        // The panel is not on the focus path the action comes down, so it listens app-wide and
        // opens the file once the window is free again.
        #[cfg(debug_assertions)]
        {
            let this = cx.weak_entity();
            let app: &mut App = cx;
            app.on_action(move |action: &OpenTestFile, cx: &mut App| {
                let (this, path) = (this.clone(), action.path.clone());
                cx.defer(move |cx| {
                    let Some(handle) = cx.windows().into_iter().next() else { return };
                    let _ = handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |this, cx| this.load(path, None, window, cx));
                    });
                });
            });
        }
        FilesPanel {
            workspace: None,
            name: None,
            root: None,
            home: None,
            listings: HashMap::new(),
            expanded: HashSet::new(),
            generation: 0,
            load_seq: 0,
            ops: Arc::default(),
            switch_gen: 0,
            shown: false,
            declined: None,
            scroll: ScrollHandle::new(),
            docs: vec![doc.clone()],
            _docs: HashMap::from([(doc.entity_id(), events)]),
            doc,
            editor: false,
            loading: None,
            before_tab: None,
            poll: None,
        }
    }

    /// A document, empty, and what it asks of the panel: about itself, which comes to the front.
    fn make_doc(window: &mut Window, cx: &mut Context<Self>) -> (Entity<FileDoc>, Subscription) {
        let doc = cx.new(|cx| FileDoc::new(window, cx));
        let events = cx.subscribe_in(&doc, window, |this, doc, event, window, cx| {
            if this.doc != *doc && this.docs.contains(doc) {
                this.doc = doc.clone();
            }
            match event {
                DocOut::Rename => {
                    if let Some(path) = this.doc.read(cx).path().map(str::to_owned) {
                        this.rename_entry(path, window, cx);
                    }
                }
                DocOut::Close => this.ask_close(window, cx),
            }
        });
        (doc, events)
    }

    /// A new, empty tab right of the one shown, shown now (#996).
    fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (doc, events) = Self::make_doc(window, cx);
        let at = self.docs.iter().position(|d| *d == self.doc).map_or(self.docs.len(), |i| i + 1);
        self.docs.insert(at, doc.clone());
        self._docs.insert(doc.entity_id(), events);
        self.before_tab = Some(std::mem::replace(&mut self.doc, doc));
    }

    /// `doc`, a tab whose file never opened, goes; the tab shown before it shows again.
    fn drop_empty(&mut self, doc: &Entity<FileDoc>, cx: &mut Context<Self>) {
        if self.docs.len() < 2 || doc.read(cx).is_open() || !self.docs.contains(doc) {
            return;
        }
        self.docs.retain(|d| d != doc);
        self._docs.remove(&doc.entity_id());
        if self.doc == *doc {
            let back = self.before_tab.take().filter(|d| self.docs.contains(d));
            self.doc = back.unwrap_or_else(|| self.docs[self.docs.len() - 1].clone());
        }
        cx.notify();
    }

    /// The open document of `path`, if one is.
    fn doc_of(&self, path: &str, cx: &App) -> Option<Entity<FileDoc>> {
        self.docs.iter().find(|d| d.read(cx).path() == Some(path)).cloned()
    }

    /// What the editor's tabs show (#996): each open file's path, whether it has unsaved changes,
    /// and whether it is the one shown. A tab is named by its path, which no two tabs share.
    pub fn tabs(&self, cx: &App) -> Vec<(String, bool, bool)> {
        let open = self.docs.iter().filter_map(|d| {
            let doc = d.read(cx);
            Some((doc.path()?.to_owned(), doc.is_dirty(), *d == self.doc))
        });
        open.collect()
    }

    /// The editor's tab of `path` clicked: its file shown, with the keyboard.
    pub fn select_tab(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(doc) = self.doc_of(path, cx) else { return };
        self.doc = doc;
        self.report(true, cx);
        cx.notify();
    }

    /// × on the editor's tab of `path`: closed, asking first about unsaved changes.
    pub fn close_tab(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.doc_of(path, cx) else { return };
        self.doc = doc;
        self.ask_close(window, cx);
    }

    /// The open files with unsaved changes.
    fn dirty_docs(&self, cx: &App) -> Vec<Entity<FileDoc>> {
        self.docs.iter().filter(|d| d.read(cx).is_dirty()).cloned().collect()
    }

    /// The paths of the open files with unsaved changes.
    fn dirty_paths(&self, cx: &App) -> Vec<String> {
        let paths = self.dirty_docs(cx).into_iter();
        paths.map(|d| d.read(cx).path().unwrap_or_default().to_owned()).collect()
    }

    /// The folder workspace `id` shows here, and its own folder without a picked one.
    fn roots(&self, id: &str, cx: &App) -> (Option<PathBuf>, Option<PathBuf>) {
        let Some(config) = cx.try_global::<AppConfig>().map(|c| &c.0.config) else {
            return (None, None);
        };
        let own = files_root(config, id, &HashMap::new()).or_else(|| pane_folder(id));
        (effective_root(id, cx), own)
    }

    /// Moves to another workspace (or none). Unsaved changes in the open file are asked about
    /// first (`setWorkspace`): Save, Discard, or stay where it is.
    fn switch(
        &mut self,
        workspace: Option<String>,
        name: Option<String>,
        root: Option<PathBuf>,
        home: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_gen += 1;
        let generation = self.switch_gen;
        let dirty = self.dirty_paths(cx);
        if dirty.is_empty() {
            self.declined = None;
            return self.commit(workspace, name, root, home, cx);
        }
        if self.declined.as_ref() == Some(&workspace) {
            return;
        }
        // Its workspace was removed meanwhile: there is nowhere to save it any more (#591).
        let gone = self.workspace.as_deref().is_none_or(|id| self.roots(id, cx).0.is_none());
        if gone {
            let said = match dirty.as_slice() {
                [one] => format!("Workspace removed: “{one}” not saved"),
                many => format!("Workspace removed: {} files not saved", many.len()),
            };
            crate::workspace::notice(window, cx, "Files", said);
            return self.commit(workspace, name, root, home, cx);
        }
        let mut opts = DialogOptions::new(
            "Unsaved changes",
            vec![
                Choice::new("Discard", ChoiceKind::Danger, Leave::Discard),
                Choice::new("Cancel", ChoiceKind::Normal, Leave::Stay),
                Choice::new("Save", ChoiceKind::Primary, Leave::Save),
            ],
        );
        let what = match dirty.as_slice() {
            [one] => format!("“{one}”"),
            many => format!("{} files", many.len()),
        };
        opts.body = Some(format!("Save changes to {what} before switching?").into());
        opts.dismiss = 1;
        opts.focus = 2;
        let this = cx.weak_entity();
        open_dialog(window, cx, opts, move |choice, window, cx| {
            let _ = this.update(cx, |this, cx| {
                // Another switch came while this dialog was up (two dialogs stack): that one
                // decides; this one's workspace, root and name are out of date.
                if this.switch_gen != generation {
                    return;
                }
                match choice {
                    Leave::Stay => this.declined = Some(workspace),
                    Leave::Discard => this.commit(workspace, name, root, home, cx),
                    Leave::Save => {
                        let panel = cx.weak_entity();
                        let then = move |_: &mut Window, cx: &mut App| {
                            let _ = panel.update(cx, |this, cx| {
                                // Another switch came while it saved: that one decides.
                                if this.switch_gen == generation {
                                    this.commit(workspace, name, root, home, cx);
                                }
                            });
                        };
                        save_all(this.dirty_docs(cx), window, cx, Box::new(then));
                    }
                }
            });
        });
    }

    /// Shows `root` for `workspace`: the tree read anew, the open file closed. The header names
    /// the workspace only from here: a switch that was cancelled leaves it on the one shown.
    fn commit(
        &mut self,
        workspace: Option<String>,
        name: Option<String>,
        root: Option<PathBuf>,
        home: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.workspace = workspace;
        self.name = name;
        self.root = root;
        self.home = home;
        self.generation += 1;
        self.load_seq += 1;
        self.listings.clear();
        self.expanded.clear();
        self.close_all(cx);
        self.refresh(cx);
        self.watch(cx);
        cx.notify();
    }

    /// Reads the root and every open folder again, keeping what is open (`refreshTreePreserving`);
    /// a closed folder is read again when it opens. A read that started before is dropped: it
    /// could bring back what was just deleted.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let expanded = &self.expanded;
        self.listings.retain(|dir, _| dir.is_empty() || expanded.contains(dir));
        self.read_dirs(self.open_dirs(), cx);
    }

    /// Reads `dirs` off the UI thread; they are taken in unless a change made here came first.
    fn read_dirs(&self, dirs: Vec<String>, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let generation = self.generation;
        let read = cx.background_executor().spawn(async move { read_levels(&root, dirs) });
        cx.spawn(async move |this, cx| {
            let listings = read.await;
            let seen = Seen { generation, listings, files: Vec::new() };
            let _ = this.update(cx, |this, cx| this.seen(seen, cx));
        })
        .detach();
    }

    /// Looks again every [`POLL`] while the panel shows or a file is open; stops otherwise.
    fn watch(&mut self, cx: &mut Context<Self>) {
        let wanted = self.root.is_some() && (self.shown || self.doc.read(cx).is_open());
        if !wanted {
            self.poll = None;
            return;
        }
        if self.poll.is_some() {
            return;
        }
        self.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let Ok(look) = this.update(cx, |this, cx| this.look(cx)) else { break };
                let Some(look) = look else { continue };
                let seen = cx.background_executor().spawn(async move { look.run() }).await;
                if this.update(cx, |this, cx| this.seen(seen, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn look(&self, cx: &App) -> Option<Look> {
        let root = self.root.clone()?;
        let files = self.docs.iter().filter_map(|d| d.read(cx).clean_file()).collect();
        Some(Look { generation: self.generation, root, dirs: self.open_dirs(), files })
    }

    /// The root and every open folder.
    fn open_dirs(&self) -> Vec<String> {
        let mut dirs: Vec<String> = self.expanded.iter().cloned().collect();
        dirs.push(String::new());
        dirs
    }

    fn seen(&mut self, seen: Seen, cx: &mut Context<Self>) {
        if seen.generation != self.generation {
            return;
        }
        for (dir, list) in seen.listings {
            // A folder closed meanwhile keeps nothing.
            let open = dir.is_empty() || self.expanded.contains(&dir);
            if open && self.listings.get(&dir) != Some(&list) {
                self.listings.insert(dir, list);
                cx.notify();
            }
        }
        for (path, looked, file) in seen.files {
            if let Some(doc) = self.doc_of(&path, cx) {
                doc.update(cx, |doc, cx| doc.follow_disk(&path, looked, file, cx));
            }
        }
    }

    fn toggle(&mut self, rel: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(rel) {
            self.expand(rel, cx);
        }
        cx.notify();
    }

    /// Opens folder `rel`, reading it unless it was read: a folder that could not be read is
    /// tried again.
    fn expand(&mut self, rel: &str, cx: &mut Context<Self>) {
        self.expanded.insert(rel.to_owned());
        if !matches!(self.listings.get(rel), Some(Some(_))) {
            self.read_dirs(vec![rel.to_owned()], cx);
        }
    }

    /// Opens every folder above `rel`, so its row shows.
    fn reveal(&mut self, rel: &str, cx: &mut Context<Self>) {
        let mut at = 0;
        while let Some(i) = rel[at..].find('/') {
            self.expand(&rel[..at + i], cx);
            at += i + 1;
        }
    }

    /// The document's row: its name, the whole path on the tooltip.
    fn report(&self, front: bool, cx: &mut Context<Self>) {
        let Some(path) = self.doc.read(cx).path().map(str::to_owned) else { return };
        let title = path.rsplit('/').next().unwrap_or(&path).to_owned();
        cx.emit(DocEvent::Open { title, tip: path, front });
    }

    /// Opens `rel` in the editor; the open file's unsaved changes are asked about first.
    fn open_file(&mut self, rel: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_file_at(rel, None, window, cx);
    }

    /// [`open_file`](Self::open_file), the caret then on line `at.0` (column `at.1`).
    fn open_file_at(
        &mut self,
        rel: String,
        at: Option<(u32, Option<u32>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Already open: it comes to the front, as a click that did nothing would read as dead.
        if let Some(open) = self.doc_of(&rel, cx) {
            self.doc = open;
            if let Some((line, col)) = at {
                self.doc.update(cx, |doc, cx| doc.go_to(line, col, cx));
            }
            cx.notify();
            return self.report(true, cx);
        }
        // An editor block (#996): a tab of its own beside the one shown, which stays as it is.
        if self.editor && self.doc.read(cx).is_open() {
            self.new_tab(window, cx);
        }
        let doc = self.doc.read(cx);
        if doc.is_dirty() {
            let path = doc.path().unwrap_or_default().to_owned();
            let this = cx.weak_entity();
            return ask_discard(&path, window, cx, move |window, cx| {
                let _ = this.update(cx, |this, cx| this.load(rel, at, window, cx));
            });
        }
        self.load(rel, at, window, cx);
    }

    fn load(
        &mut self,
        rel: String,
        at: Option<(u32, Option<u32>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root.clone() else { return };
        self.load_seq += 1;
        let seq = self.load_seq;
        let (at_root, path) = (root.clone(), rel.clone());
        let target = self.doc.clone();
        self.loading = Some(target.clone());
        let read = cx.background_executor().spawn(async move { read_file(&at_root, &path) });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Another file was asked for, or the panel moved on, while this one was read: a
                // tab made for this one alone goes again.
                if this.load_seq != seq || !this.docs.contains(&target) {
                    if this.loading.as_ref() != Some(&target) {
                        this.drop_empty(&target, cx);
                    }
                    return;
                }
                this.loading = None;
                let file = match read {
                    Ok(file) => file,
                    Err(why) => {
                        this.drop_empty(&target, cx);
                        return toast_refused(window, cx, unreadable(why));
                    }
                };
                this.doc = target;
                // Typed into the file shown meanwhile: asked about first, and read again.
                if this.doc.read(cx).is_dirty() {
                    return this.open_file_at(rel, at, window, cx);
                }
                this.doc.update(cx, |doc, cx| {
                    doc.show(root, rel, file, window, cx);
                    if let Some((line, col)) = at {
                        doc.go_to(line, col, cx);
                    }
                });
                this.report(true, cx);
                this.watch(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// A file a pane's output pointed at (#848), `rel` from the root and found to be a file there:
    /// its row shown, the file open, the caret on its line, the keyboard on the document, never in
    /// the text (keys meant for the terminal must not edit the file). Nothing when the panel is not
    /// on workspace `id`: the switch to it was refused over an unsaved edit.
    pub fn open_at(
        &mut self,
        id: &str,
        rel: String,
        line: Option<u32>,
        col: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.as_deref() != Some(id) || self.root.is_none() {
            return;
        }
        // The tree may not know it yet (an agent made it while nothing watched): read again.
        if !self.listings.contains_key(parent_dir(&rel)) {
            self.refresh(cx);
        }
        self.reveal(&rel, cx);
        self.open_file_at(rel, line.map(|line| (line, col)), window, cx);
        cx.notify();
    }

    /// The open file's path while it has unsaved changes: what quitting would lose.
    pub fn unsaved(&self, cx: &App) -> Vec<String> {
        self.dirty_paths(cx)
    }

    #[cfg(test)]
    pub(crate) fn doc_for_test(&self) -> Entity<FileDoc> {
        self.doc.clone()
    }

    /// ✕, Esc or the document row's ×: closes the file, asking first about unsaved changes.
    fn ask_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let doc = self.doc.read(cx);
        if !doc.is_dirty() {
            return self.close_now(cx);
        }
        let path = doc.path().unwrap_or_default().to_owned();
        let this = cx.weak_entity();
        ask_discard(&path, window, cx, move |_, cx| {
            let _ = this.update(cx, |this, cx| this.close_now(cx));
        });
    }

    fn close_now(&mut self, cx: &mut Context<Self>) {
        if !self.doc.read(cx).is_open() {
            return;
        }
        // Another tab is left (#996): its file shows, with the keyboard.
        if let Some(at) =
            self.docs.iter().position(|d| *d == self.doc).filter(|_| self.docs.len() > 1)
        {
            let gone = self.docs.remove(at);
            self._docs.remove(&gone.entity_id());
            self.doc = self.docs[at.min(self.docs.len() - 1)].clone();
            self.report(true, cx);
            self.watch(cx);
            return cx.notify();
        }
        self.doc.update(cx, |doc, cx| doc.reset(cx));
        cx.emit(DocEvent::Closed);
        self.watch(cx);
        cx.notify();
    }

    /// Every open file closed, without asking: the panel moves on.
    fn close_all(&mut self, cx: &mut Context<Self>) {
        let keep = self.doc.clone();
        self.docs.retain(|d| *d == keep);
        self._docs.retain(|id, _| *id == keep.entity_id());
        self.close_now(cx);
    }

    /// The open file at `path`, or inside it, closed without asking: it was deleted.
    fn close_under(&mut self, path: &str, cx: &mut Context<Self>) {
        let under = |d: &Entity<FileDoc>, cx: &App| {
            d.read(cx).path().and_then(|p| moved(p, path, "")).is_some()
        };
        // The tabs behind go quietly; the one shown closes as ✕ closes it.
        let behind: Vec<_> =
            self.docs.iter().filter(|d| **d != self.doc && under(d, cx)).cloned().collect();
        for doc in behind {
            self.docs.retain(|d| *d != doc);
            self._docs.remove(&doc.entity_id());
        }
        if under(&self.doc, cx) {
            self.close_now(cx);
        }
        cx.notify();
    }

    fn row_menu(
        &mut self,
        row: Option<(String, bool)>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.root.is_none() {
            return;
        }
        type Op = fn(&mut FilesPanel, String, &mut Window, &mut Context<FilesPanel>);
        let (this, shown) = (cx.weak_entity(), self.root.clone());
        let act = |op: Op, arg: String| {
            let (this, shown) = (this.clone(), shown.clone());
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| {
                    // The panel moved on while the menu was open (#890): its rows were another
                    // folder's.
                    if this.root != shown {
                        return toast_refused(window, cx, "The folder changed: nothing done");
                    }
                    op(this, arg.clone(), window, cx)
                });
            }
        };
        let items = match row {
            Some((path, dir)) => {
                // Inside a folder, or beside a file.
                let base = if dir { path.clone() } else { parent_dir(&path).to_owned() };
                let remove: Op = if dir { Self::delete_folder } else { Self::delete_file };
                vec![
                    MenuItem::item("New file…", act(Self::new_file, base.clone())),
                    MenuItem::item("New folder…", act(Self::new_folder, base)),
                    MenuItem::Separator,
                    MenuItem::item("Rename…", act(Self::rename_entry, path.clone())),
                    MenuItem::item("Copy path", act(Self::copy_path, path.clone())),
                    MenuItem::Separator,
                    MenuItem::item("Delete\u{2026}", act(remove, path)).danger(),
                ]
            }
            None => vec![
                MenuItem::item("New file…", act(Self::new_file, String::new())),
                MenuItem::item("New folder…", act(Self::new_folder, String::new())),
            ],
        };
        open_menu(window, cx, MenuFamily::Context, at, items);
    }

    fn new_file(&mut self, base: String, window: &mut Window, cx: &mut Context<Self>) {
        let (this, asked) = (cx.weak_entity(), self.root.clone());
        let hint = if base.is_empty() { "e.g. notes.md or src/notes.md" } else { "name.ext" };
        ask_path(&base, "New file", hint, window, cx, move |rel, window, cx| {
            let _ = this.update(cx, |this, cx| this.create(rel, false, asked, window, cx));
        });
    }

    fn new_folder(&mut self, base: String, window: &mut Window, cx: &mut Context<Self>) {
        let (this, asked) = (cx.weak_entity(), self.root.clone());
        ask_path(&base, "New folder", "folder name", window, cx, move |rel, window, cx| {
            let _ = this.update(cx, |this, cx| this.create(rel, true, asked, window, cx));
        });
    }

    /// Runs file operation `op` on the folder shown, off the UI thread; a refusal is a toast.
    /// `asked`: the folder shown when the user was asked; once the panel shows another (a
    /// notice's tab came forward under the dialog, #890), nothing is done. `then` follows a
    /// success, unless the panel shows another folder by then.
    fn run(
        &mut self,
        asked: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
        op: impl FnOnce(&Path) -> Result<(), FileError> + Send + 'static,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(root) = self.root.clone() else { return };
        if asked.as_ref() != Some(&root) {
            return toast_refused(window, cx, "The folder changed: nothing done");
        }
        let (ops, at) = (self.ops.clone(), root.clone());
        let task = cx.background_executor().spawn(async move {
            let _one = ops.lock().unwrap_or_else(PoisonError::into_inner);
            op(&at)
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = task.await;
            let _ = this.update_in(cx, |this, window, cx| match done {
                Err(e) => toast_refused(window, cx, e.to_string()),
                Ok(()) if this.root.as_ref() == Some(&root) => then(this, window, cx),
                Ok(()) => {}
            });
        })
        .detach();
    }

    /// Creates `rel` (never over an existing entry): a file opens, a folder shows open.
    fn create(
        &mut self,
        rel: String,
        folder: bool,
        asked: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = rel.clone();
        let op = move |root: &Path| {
            if folder { create_folder(root, &path) } else { create_file(root, &path) }
        };
        self.run(asked, window, cx, op, move |this, window, cx| {
            this.reveal(&rel, cx);
            this.refresh(cx);
            if folder {
                this.expand(&rel, cx);
            } else {
                this.open_file(rel, window, cx);
            }
            cx.notify();
        });
    }

    /// Rename or move a file or folder; the open file follows it (`renameEntry`).
    fn rename_entry(&mut self, from: String, window: &mut Window, cx: &mut Context<Self>) {
        let same = from.clone();
        let validate = Rc::new(move |to: &str| -> Result<(), SharedString> {
            check_rel_path(to)?;
            if tidy_rel_path(to) == same { Err("Enter a different path".into()) } else { Ok(()) }
        });
        let opts = PromptOptions {
            title: "Rename / move".into(),
            initial: from.clone().into(),
            placeholder: "new/path/name".into(),
            ok_label: "Rename".into(),
            cancel_label: "Cancel".into(),
            validate: Some(validate),
        };
        let (this, asked) = (cx.weak_entity(), self.root.clone());
        prompt(window, cx, opts, move |to, window, cx| {
            let Some(to) = to.as_deref().map(tidy_rel_path) else { return };
            let _ = this.update(cx, |this, cx| this.move_entry(from, to, asked, window, cx));
        });
    }

    fn move_entry(
        &mut self,
        from: String,
        to: String,
        asked: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (a, b) = (from.clone(), to.clone());
        let op = move |root: &Path| rename(root, &a, &b);
        self.run(asked, window, cx, op, move |this, _, cx| {
            for doc in this.docs.clone() {
                let open = doc.read(cx).path().and_then(|p| moved(p, &from, &to));
                if let Some(path) = open {
                    doc.update(cx, |doc, cx| doc.retarget(path, cx));
                }
            }
            this.report(false, cx);
            this.reveal(&to, cx);
            this.refresh(cx);
            cx.notify();
        });
    }

    /// The entry's whole path on this disk, to the clipboard (#583).
    fn copy_path(&mut self, rel: String, _: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.root.as_deref().and_then(|root| safe_resolve(root, &rel)) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(path.to_string_lossy().into_owned()));
    }

    fn delete_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_delete(path, false, window, cx);
    }

    fn delete_folder(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_delete(path, true, window, cx);
    }

    fn ask_delete(&mut self, path: String, dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (title, body) = if dir {
            let body = format!("“{path}” and everything inside it will be permanently deleted.");
            ("Delete folder?", body)
        } else {
            ("Delete file?", format!("“{path}” will be permanently deleted."))
        };
        let (this, asked) = (cx.weak_entity(), self.root.clone());
        confirm(window, cx, title, body, "Delete", "Cancel", move |yes, window, cx| {
            if yes {
                let _ = this.update(cx, |this, cx| this.remove(path, asked, window, cx));
            }
        });
    }

    fn remove(
        &mut self,
        path: String,
        asked: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = path.clone();
        let op = move |root: &Path| delete(root, &at);
        self.run(asked, window, cx, op, move |this, window, cx| {
            // An open file was it, or inside it.
            this.close_under(&path, cx);
            this.refresh(cx);
            toast(window, cx, "Deleted");
            cx.notify();
        });
    }

    /// "Change folder": another folder in the system's dialog, for this workspace and session.
    /// Unsaved changes are asked about first: the open file may not be in the new folder.
    fn choose_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty = self.dirty_paths(cx);
        if dirty.is_empty() {
            return self.pick_root(window, cx);
        }
        let this = cx.weak_entity();
        ask_discard_all(&dirty, window, cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| this.pick_root(window, cx));
        });
    }

    fn pick_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.workspace.clone() else { return };
        let generation = self.generation;
        let options =
            PathPromptOptions { files: false, directories: true, multiple: false, prompt: None };
        let picked = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    // The panel moved on while the system's dialog was up: not this folder's.
                    let same = this.workspace.as_deref() == Some(id.as_str());
                    if same && this.generation == generation {
                        this.reroot(&id, Some(path), cx);
                    }
                });
            }
        })
        .detach();
    }

    /// ⌂: back to the workspace's own folder.
    fn reset_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.workspace.clone() else { return };
        let dirty = self.dirty_paths(cx);
        if dirty.is_empty() {
            return self.reroot(&id, None, cx);
        }
        let this = cx.weak_entity();
        ask_discard_all(&dirty, window, cx, move |_, cx| {
            let _ = this.update(cx, |this, cx| {
                if this.workspace.as_deref() == Some(id.as_str()) {
                    this.reroot(&id, None, cx);
                }
            });
        });
    }

    fn reroot(&mut self, id: &str, folder: Option<PathBuf>, cx: &mut Context<Self>) {
        let picked = &mut cx.default_global::<PickedRoots>().0;
        match folder {
            Some(folder) => picked.insert(id.to_owned(), folder),
            None => picked.remove(id),
        };
        let (root, home) = self.roots(id, cx);
        self.commit(Some(id.to_owned()), self.name.clone(), root, home, cx);
    }

    fn render_row(
        &self,
        ix: usize,
        row: &Row,
        open: Option<&str>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (rel, name, dir, depth, expanded) = match row {
            Row::Note { text, depth } => {
                return div()
                    .pl(px(*depth as f32 * 12.0 + 8.0))
                    .pr(px(10.0))
                    .py(px(3.0))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .child(*text)
                    .into_any_element();
            }
            Row::Entry { rel, name, dir, depth, open } => (rel, name, *dir, *depth, *open),
        };
        let active = !dir && open == Some(rel.as_str());
        let pad = depth as f32 * 12.0 + 8.0 + if dir { 0.0 } else { 15.0 };
        let (click, menu) = (rel.clone(), rel.clone());
        let chevron = dir.then(|| {
            div()
                .flex()
                .flex_none()
                .justify_center()
                .w(px(12.0))
                .text_size(px(10.0))
                .text_color(hsla(t.text_faint))
                .child(if expanded { "▾" } else { "▸" })
        });
        div()
            .id(("files-row", ix))
            .relative()
            .flex()
            .items_center()
            .gap(px(4.0))
            .pl(px(pad))
            .pr(px(10.0))
            .py(px(3.0))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .whitespace_nowrap()
            .overflow_hidden()
            .when(active, |d| {
                d.bg(hsla(t.bg_active)).child(
                    div().absolute().left_0().top_0().bottom_0().w(px(2.0)).bg(hsla(t.accent)),
                )
            })
            .when(!active, |d| d.hover(|s| s.bg(hsla(t.hover))))
            .children(chevron)
            .child(manifold_ui::cut_text(("files-row-name", ix), name.clone()))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                if dir {
                    this.toggle(&click, cx);
                } else {
                    this.open_file(click.clone(), window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.row_menu(Some((menu.clone(), dir)), e.position, window, cx);
                }),
            )
            .into_any_element()
    }

    fn render_tree(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let note = |text: &'static str| {
            let line = div()
                .p(px(12.0))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child(text);
            Tip::new("files-note", note_tip(text), line).into_any_element()
        };
        if self.workspace.is_none() {
            return note(NO_LOCAL);
        }
        if self.root.is_none() {
            return note(NO_FOLDER);
        }
        match self.listings.get("") {
            None => return div().into_any_element(),
            Some(None) => return note(UNREADABLE),
            Some(Some(list)) if list.entries.is_empty() => return note(EMPTY),
            Some(Some(_)) => {}
        }
        let open = self.doc.read(cx).path().map(str::to_owned);
        let rows: Vec<AnyElement> = tree_rows(&self.listings, &self.expanded)
            .iter()
            .enumerate()
            .map(|(ix, row)| self.render_row(ix, row, open.as_deref(), t, cx))
            .collect();
        ScrollArea::new("files-tree", &self.scroll).children(rows).into_any_element()
    }
}

/// A name for a new entry in folder `base` (`promptRelPath`); `then` gets its path from the root.
fn ask_path(
    base: &str,
    title: &str,
    placeholder: &str,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(String, &mut Window, &mut App) + 'static,
) {
    let title = if base.is_empty() { title.to_owned() } else { format!("{title} in {base}") };
    let opts = PromptOptions {
        title: title.into(),
        initial: SharedString::default(),
        placeholder: placeholder.into(),
        ok_label: "Create".into(),
        cancel_label: "Cancel".into(),
        validate: Some(Rc::new(check_rel_path)),
    };
    let base = base.to_owned();
    prompt(window, cx, opts, move |name, window, cx| {
        if let Some(name) = name {
            let name = tidy_rel_path(&name);
            let rel = if base.is_empty() { name } else { format!("{base}/{name}") };
            then(rel, window, cx);
        }
    });
}

/// What runs once every file is saved.
type Then = Box<dyn FnOnce(&mut Window, &mut App)>;

/// Saves each of `docs` in turn, then runs `then`; a save that does not land stops there.
fn save_all(mut docs: Vec<Entity<FileDoc>>, window: &mut Window, cx: &mut App, then: Then) {
    let Some(doc) = docs.pop() else { return then(window, cx) };
    let next = move |window: &mut Window, cx: &mut App| save_all(docs, window, cx, then);
    doc.update(cx, |doc, cx| doc.save_then(window, cx, next));
}

impl SideTabView for FilesPanel {
    fn doc_view(&self) -> AnyView {
        self.doc.clone().into()
    }

    fn doc_focus(&self, cx: &App) -> FocusHandle {
        self.doc.read(cx).focus()
    }

    fn close_doc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_close(window, cx);
    }

    fn set_context(&mut self, context: &SideContext, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = context.shown;
        // No editor block any more: the other tabs go, but one with unsaved changes (#996).
        if self.editor && !context.editor {
            let shown = self.doc.clone();
            self.docs.retain(|d| *d == shown || d.read(cx).is_dirty());
            let kept: HashSet<_> = self.docs.iter().map(|d| d.entity_id()).collect();
            self._docs.retain(|id, _| kept.contains(id));
        }
        self.editor = context.editor;
        let (root, home) = match &context.files {
            Some(id) => self.roots(id, cx),
            None => (None, None),
        };
        // A plain tab's pane folder (#485) is named after the folder.
        let folder = || home.as_ref()?.file_name().map(|n| n.to_string_lossy().into_owned());
        let name = context.workspace_name.clone().or_else(folder);
        if context.files != self.workspace || root != self.root {
            self.switch(context.files.clone(), name, root, home, window, cx);
        } else {
            self.declined = None;
            self.home = home;
            // The same workspace, renamed perhaps.
            self.name = name;
        }
        self.watch(cx);
        cx.notify();
    }
}

impl Render for FilesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let title = match &self.name {
            Some(name) if self.workspace.is_some() => format!("Files · {name}"),
            _ => "Files".to_owned(),
        };
        let this = cx.weak_entity();
        let new_file = IconButton::new("files-new", IconKind::Header, "+").on_press({
            let this = this.clone();
            move |_, window, cx| {
                let _ = this.update(cx, |this, cx| this.new_file(String::new(), window, cx));
            }
        });
        let refresh = IconButton::new("files-refresh", IconKind::Header, "⟳").on_press({
            let this = this.clone();
            move |_, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.refresh(cx);
                    cx.notify();
                });
            }
        });
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .px(px(10.0))
            .py(px(8.0))
            .border_b_1()
            .border_color(hsla(t.border_soft()))
            .child(
                manifold_ui::cut_text("files-title", title)
                    .text_size(px(tokens::UI_FONT_MD))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(hsla(t.text)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.0))
                    .pl(px(8.0))
                    .when(self.root.is_some(), |d| {
                        d.child(Tip::new("files-new-tip", "New file", new_file))
                    })
                    .child(Tip::new("files-refresh-tip", "Refresh", refresh)),
            );
        let picked = self.root.is_some() && self.root != self.home;
        let pathbar = self.root.as_ref().map(|root| {
            let path = root.display().to_string();
            let home = div()
                .id("files-home")
                .flex_none()
                .cursor_pointer()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .hover(|s| s.text_color(hsla(t.text)))
                .child("⌂")
                .on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.reset_root(window, cx)),
                );
            let tip = format!("{path}\nClick to change folder");
            let folder = div()
                .id("files-root")
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_start()
                .cursor_pointer()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .hover(|s| s.text_color(hsla(t.text)))
                .child(path)
                .on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.choose_root(window, cx)),
                );
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .px(px(10.0))
                .py(px(3.0))
                .border_b_1()
                .border_color(hsla(t.border_soft()))
                .child(Tip::new("files-root-tip", tip, folder).flex_1().min_w(px(0.0)))
                .when(picked, |d| {
                    d.child(Tip::new("files-home-tip", "Back to the workspace folder", home))
                })
        });
        let tree = div()
            .id("files-tree-area")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(40.0))
            .py(px(4.0))
            .child(self.render_tree(&t, cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    this.row_menu(None, e.position, window, cx)
                }),
            );
        div().flex().flex_col().size_full().child(header).children(pathbar).child(tree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use manifold_core::workspace_files::FileEntry;

    fn list(entries: &[(&str, bool)]) -> Option<FileList> {
        let entries =
            entries.iter().map(|(n, dir)| FileEntry { name: (*n).into(), dir: *dir }).collect();
        Some(FileList { entries, truncated: false })
    }

    #[test]
    fn the_tree_shows_open_folders_with_their_notes() {
        let mut listings = HashMap::new();
        listings.insert(String::new(), list(&[("src", true), ("docs", true), ("a.md", false)]));
        listings.insert("src".to_owned(), list(&[("lib", true), ("main.rs", false)]));
        listings.insert("src/lib".to_owned(), list(&[]));
        listings.insert("docs".to_owned(), None);
        let expanded: HashSet<String> =
            ["src", "src/lib", "docs"].into_iter().map(String::from).collect();
        let rows = tree_rows(&listings, &expanded);
        let shown: Vec<String> = rows
            .iter()
            .map(|r| match r {
                Row::Entry { rel, depth, open, .. } => format!("{depth} {rel} {open}"),
                Row::Note { text, depth } => format!("{depth} ({text})"),
            })
            .collect();
        assert_eq!(
            shown,
            [
                "0 src true",
                "1 src/lib true",
                "2 (empty)",
                "1 src/main.rs false",
                "0 docs true",
                "1 (can’t read folder)",
                "0 a.md false",
            ]
        );
        // A closed folder hides what was read of it.
        let rows = tree_rows(&listings, &HashSet::new());
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn a_typed_path_has_one_spelling() {
        assert_eq!(tidy_rel_path("notes\\todo.md"), "notes/todo.md");
        assert_eq!(tidy_rel_path("./a//b/./c/"), "a/b/c");
        assert!(check_rel_path("./").is_err());
        // The open file follows its folder, whichever slash it was typed with.
        let open = tidy_rel_path("notes\\todo.md");
        assert_eq!(moved(&open, "notes", "done").as_deref(), Some("done/todo.md"));
        assert!(moved(&open, "notes", "").is_some());
    }

    /// A panel over two saved workspaces, Alpha and Beta, each folder holding `a.txt`; it shows
    /// Alpha with `a.txt` open.
    fn two_workspaces(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<FilesPanel>, &mut gpui::VisualTestContext, [tempfile::TempDir; 2]) {
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        for d in &dirs {
            std::fs::write(d.path().join("a.txt"), "one\n").unwrap();
        }
        cx.update(|cx| {
            manifold_ui::init(cx);
            let platform = manifold_config::repair::Platform::current();
            let mut file = manifold_config::store::ConfigFile::detached(platform);
            let workspaces = serde_json::json!([
                {"id": "wa", "name": "Alpha", "rootCwd": dirs[0].path()},
                {"id": "wb", "name": "Beta", "rootCwd": dirs[1].path()},
            ]);
            file.config.insert("workspaces".into(), workspaces);
            cx.set_global(AppConfig(file));
        });
        let (panel, cx) = cx.add_window_view(FilesPanel::new);
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.set_context(&at("wa", "Alpha"), window, cx);
                p.load("a.txt".into(), None, window, cx);
            })
        });
        // The folder and the file are read off the UI thread.
        cx.run_until_parked();
        (panel, cx, dirs)
    }

    fn at(id: &str, name: &str) -> SideContext {
        SideContext {
            shown: true,
            workspace: Some(id.into()),
            workspace_name: Some(name.into()),
            files: Some(id.into()),
            ..Default::default()
        }
    }

    #[gpui::test]
    fn a_switch_not_yet_decided_leaves_the_header_on_the_workspace_shown(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, cx, _dirs) = two_workspaces(cx);
        cx.update(|_, cx| panel.update(cx, |p, cx| p.doc.update(cx, |d, cx| d.type_text("x", cx))));
        // Unsaved: the switch to Beta asks first (no dialog layer here, so it stays asked).
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.set_context(&at("wb", "Beta"), window, cx))
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let p = panel.read(cx);
            assert_eq!(p.workspace.as_deref(), Some("wa"));
            assert_eq!(p.name.as_deref(), Some("Alpha"), "the header named Beta over Alpha's tree");
        });
        // Nothing unsaved: the switch commits, and the header follows.
        cx.update(|_, cx| panel.update(cx, |p, cx| p.close_now(cx)));
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.set_context(&at("wb", "Beta"), window, cx))
        });
        cx.update(|_, cx| assert_eq!(panel.read(cx).name.as_deref(), Some("Beta")));
    }

    /// What quitting asks about: the open file, once it has unsaved changes.
    #[gpui::test]
    fn the_open_file_is_unsaved_once_typed_into(cx: &mut gpui::TestAppContext) {
        let (panel, cx, _dirs) = two_workspaces(cx);
        cx.update(|_, cx| assert!(panel.read(cx).unsaved(cx).is_empty()));
        cx.update(|_, cx| panel.update(cx, |p, cx| p.doc.update(cx, |d, cx| d.type_text("x", cx))));
        cx.update(|_, cx| assert_eq!(panel.read(cx).unsaved(cx), ["a.txt"]));
    }

    /// The panel of [`two_workspaces`] with an editor block, `b.txt` and `c.txt` beside `a.txt`.
    fn with_editor(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<FilesPanel>, &mut gpui::VisualTestContext, [tempfile::TempDir; 2]) {
        let (panel, cx, dirs) = two_workspaces(cx);
        std::fs::write(dirs[0].path().join("b.txt"), "two\n").unwrap();
        std::fs::write(dirs[0].path().join("c.txt"), "three\n").unwrap();
        let editor = SideContext { editor: true, ..at("wa", "Alpha") };
        cx.update(|window, cx| panel.update(cx, |p, cx| p.set_context(&editor, window, cx)));
        (panel, cx, dirs)
    }

    fn open_in(panel: &Entity<FilesPanel>, name: &str, cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| panel.update(cx, |p, cx| p.open_file(name.into(), window, cx)));
        cx.run_until_parked();
    }

    fn tab_names(panel: &Entity<FilesPanel>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| panel.read(cx).tabs(cx).into_iter().map(|t| t.0).collect())
    }

    /// #996: a file that does not open (binary) leaves no tab, the one shown before shows, and
    /// each tab's ✕ closes its own file.
    #[gpui::test]
    fn a_file_that_does_not_open_leaves_no_tab(cx: &mut gpui::TestAppContext) {
        let (panel, cx, dirs) = with_editor(cx);
        std::fs::write(dirs[0].path().join("x.bin"), [0u8, 1, 2]).unwrap();
        open_in(&panel, "b.txt", cx);
        cx.update(|_, cx| panel.update(cx, |p, cx| p.select_tab("a.txt", cx)));
        open_in(&panel, "x.bin", cx);
        cx.update(|_, cx| {
            let p = panel.read(cx);
            assert_eq!(p.docs.len(), 2, "a tab stayed for the file that did not open");
            assert_eq!(p.doc.read(cx).path(), Some("a.txt"), "the tab shown before is gone");
        });
        open_in(&panel, "c.txt", cx);
        cx.update(|window, cx| panel.update(cx, |p, cx| p.close_tab("c.txt", window, cx)));
        assert_eq!(tab_names(&panel, cx), ["a.txt", "b.txt"], "another tab closed");
    }

    /// #996: a file deleted in a tab behind goes quietly; the one shown stays shown and named.
    #[gpui::test]
    fn deleting_a_file_behind_keeps_the_one_shown(cx: &mut gpui::TestAppContext) {
        let (panel, cx, dirs) = with_editor(cx);
        open_in(&panel, "b.txt", cx);
        open_in(&panel, "c.txt", cx);
        cx.update(|_, cx| panel.update(cx, |p, cx| p.select_tab("a.txt", cx)));
        let said = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let log = said.clone();
        cx.update(|_, cx| {
            cx.subscribe(&panel, move |_, e: &DocEvent, _| {
                if let DocEvent::Open { title, .. } = e {
                    log.borrow_mut().push(title.clone());
                }
            })
            .detach()
        });
        let root = Some(dirs[0].path().to_path_buf());
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.remove("c.txt".into(), root, window, cx))
        });
        cx.run_until_parked();
        let tabs = cx.update(|_, cx| panel.read(cx).tabs(cx));
        assert_eq!(tabs, [("a.txt".into(), false, true), ("b.txt".into(), false, false)]);
        assert!(said.borrow().iter().all(|t| t == "a.txt"), "named another: {:?}", said.borrow());
    }

    /// #996: Save before a switch writes every tab with unsaved changes.
    #[gpui::test]
    fn save_before_a_switch_saves_every_tab(cx: &mut gpui::TestAppContext) {
        let (panel, cx, dirs) = with_editor(cx);
        cx.update(|_, cx| panel.update(cx, |p, cx| p.doc.update(cx, |d, cx| d.type_text("x", cx))));
        open_in(&panel, "b.txt", cx);
        cx.update(|_, cx| panel.update(cx, |p, cx| p.doc.update(cx, |d, cx| d.type_text("y", cx))));
        let done = std::rc::Rc::new(std::cell::Cell::new(false));
        let then = done.clone();
        cx.update(|window, cx| {
            let dirty = panel.read(cx).dirty_docs(cx);
            save_all(dirty, window, cx, Box::new(move |_, _| then.set(true)));
        });
        cx.run_until_parked();
        assert!(done.get(), "the switch did not go on");
        let read = |name: &str| std::fs::read_to_string(dirs[0].path().join(name)).unwrap();
        assert_eq!((read("a.txt"), read("b.txt")), ("xone\n".into(), "ytwo\n".into()));
    }

    /// #996: with an editor block each file has a tab; quitting and a switch ask about every
    /// one with unsaved changes, and without the block the clean ones go.
    #[gpui::test]
    fn every_tab_with_unsaved_changes_is_asked_about(cx: &mut gpui::TestAppContext) {
        let (panel, cx, dirs) = two_workspaces(cx);
        std::fs::write(dirs[0].path().join("b.txt"), "two\n").unwrap();
        std::fs::write(dirs[0].path().join("c.txt"), "three\n").unwrap();
        let editor = SideContext { editor: true, ..at("wa", "Alpha") };
        cx.update(|window, cx| panel.update(cx, |p, cx| p.set_context(&editor, window, cx)));
        let type_into = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                panel.update(cx, |p, cx| p.doc.update(cx, |d, cx| d.type_text("x", cx)))
            })
        };
        type_into(cx);
        for name in ["b.txt", "c.txt"] {
            cx.update(|window, cx| panel.update(cx, |p, cx| p.open_file(name.into(), window, cx)));
            cx.run_until_parked();
        }
        cx.update(|_, cx| assert_eq!(panel.read(cx).tabs(cx).len(), 3));
        type_into(cx);
        cx.update(|_, cx| assert_eq!(panel.read(cx).unsaved(cx), ["a.txt", "c.txt"]));
        // No editor block any more: the clean tab goes, the unsaved ones stay.
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.set_context(&at("wa", "Alpha"), window, cx))
        });
        let open: Vec<String> =
            cx.update(|_, cx| panel.read(cx).tabs(cx).into_iter().map(|t| t.0).collect());
        assert_eq!(open, ["a.txt", "c.txt"]);
    }

    #[gpui::test]
    fn a_clicked_path_opens_at_its_line_only_in_its_own_workspace(cx: &mut gpui::TestAppContext) {
        let (panel, cx, dirs) = two_workspaces(cx);
        std::fs::create_dir(dirs[0].path().join("src")).unwrap();
        std::fs::write(dirs[0].path().join("src").join("b.rs"), "one\ntwo\nthree\n").unwrap();
        cx.update(|_, cx| panel.update(cx, |p, cx| p.close_now(cx)));
        // Another workspace's path means nothing here.
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.open_at("wb", "src/b.rs".into(), Some(2), None, window, cx))
        });
        cx.update(|_, cx| assert_eq!(panel.read(cx).doc.read(cx).path(), None));
        // Its own: the folder shows open, the file is open with the caret on line 3, column 2.
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.open_at("wa", "src/b.rs".into(), Some(3), Some(2), window, cx)
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let p = panel.read(cx);
            assert!(p.expanded.contains("src"), "the file's folder is not shown open");
            assert!(p.listings.get("src").is_some_and(Option::is_some), "the folder was not read");
            let doc = p.doc.read(cx);
            assert_eq!(doc.path(), Some("src/b.rs"));
            assert_eq!(doc.caret(cx), 9..9);
            assert!(!doc.is_dirty());
        });
    }

    #[gpui::test]
    fn a_poll_from_before_a_change_made_here_is_dropped(cx: &mut gpui::TestAppContext) {
        let (panel, cx, dirs) = two_workspaces(cx);
        let root = dirs[0].path().to_owned();
        // A poll looks and reads the folder with a.txt in it ...
        let seen = cx.update(|_, cx| panel.read(cx).look(cx).expect("a folder").run());
        // ... the file is deleted here, and the tree read again, before the poll's answer lands.
        std::fs::remove_file(root.join("a.txt")).unwrap();
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                p.close_now(cx);
                p.refresh(cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                p.seen(seen, cx);
                let top = p.listings.get("").cloned().flatten().expect("the root's listing");
                assert!(top.entries.is_empty(), "the deleted file came back: {top:?}");
            })
        });
    }

    #[gpui::test]
    fn the_file_asked_for_last_opens(cx: &mut gpui::TestAppContext) {
        let (panel, cx, dirs) = two_workspaces(cx);
        for name in ["b.txt", "c.txt"] {
            std::fs::write(dirs[0].path().join(name), name).unwrap();
        }
        // Two clicks before either read lands: whichever read ends first, the second click wins.
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.load("b.txt".into(), None, window, cx);
                p.load("c.txt".into(), None, window, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(panel.read(cx).doc.read(cx).path(), Some("c.txt")));
    }

    #[gpui::test]
    fn a_folder_deleted_here_takes_its_open_file_along(cx: &mut gpui::TestAppContext) {
        let (panel, cx, dirs) = two_workspaces(cx);
        let sub = dirs[0].path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("b.txt"), "two\n").unwrap();
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.load("sub/b.txt".into(), None, window, cx))
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(panel.read(cx).doc.read(cx).path(), Some("sub/b.txt")));
        // Deleted twice, as a second click while the first delete still runs: one goes through,
        // the other finds nothing left, and the tree and the editor end up as the disk is.
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                let asked = p.root.clone();
                p.remove("sub".into(), asked.clone(), window, cx);
                p.remove("sub".into(), asked, window, cx);
            })
        });
        cx.run_until_parked();
        assert!(!sub.exists());
        cx.update(|_, cx| {
            let p = panel.read(cx);
            assert_eq!(p.doc.read(cx).path(), None, "the deleted file stayed open");
            let top = p.listings.get("").cloned().flatten().expect("the root's listing");
            let names: Vec<&str> = top.entries.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, ["a.txt"]);
        });
    }

    /// Acceptance (#890): Delete, Rename and New answered after the panel moved to another
    /// folder change nothing in either; answered on the folder they were asked on, they work.
    #[gpui::test]
    fn a_question_answered_after_the_folder_changed_does_nothing(cx: &mut gpui::TestAppContext) {
        let (panel, cx, dirs) = two_workspaces(cx);
        let alpha = cx.update(|_, cx| panel.read(cx).root.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.close_now(cx)));
        // A notice's tab comes forward while the dialogs are up: the panel follows it to Beta.
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.set_context(&at("wb", "Beta"), window, cx))
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.remove("a.txt".into(), alpha.clone(), window, cx);
                p.move_entry("a.txt".into(), "b.txt".into(), alpha.clone(), window, cx);
                p.create("new.txt".into(), false, alpha.clone(), window, cx);
            })
        });
        cx.run_until_parked();
        for dir in &dirs {
            assert!(dir.path().join("a.txt").exists(), "a.txt went in {:?}", dir.path());
            assert!(!dir.path().join("b.txt").exists(), "a.txt was renamed in {:?}", dir.path());
            assert!(!dir.path().join("new.txt").exists(), "a file was made in {:?}", dir.path());
        }
        // Asked on Beta, answered on Beta: done there.
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                let beta = p.root.clone();
                p.create("new.txt".into(), false, beta, window, cx);
            })
        });
        cx.run_until_parked();
        assert!(dirs[1].path().join("new.txt").exists(), "the file was not made in Beta");
        assert!(!dirs[0].path().join("new.txt").exists());
    }

    #[gpui::test]
    fn a_disk_read_from_before_a_save_is_not_taken_in(cx: &mut gpui::TestAppContext) {
        let (panel, cx, dirs) = two_workspaces(cx);
        let file = dirs[0].path().join("a.txt");
        // The poll looks while the editor shows "one", and reads someone else's version ...
        let look = cx.update(|_, cx| panel.read(cx).look(cx).expect("a folder"));
        std::fs::write(&file, "theirs, longer\n").unwrap();
        let seen = look.run();
        assert!(!seen.files.is_empty(), "the poll read the changed file");
        // ... while the user's own save writes over the version it opened (a conflict would ask;
        // here the save goes over by name, as Overwrite does).
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| p.doc.update(cx, |d, cx| d.type_text("mine ", cx)))
        });
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| p.doc.update(cx, |d, cx| d.overwrite_for_test(window, cx)))
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                p.seen(seen, cx);
                assert_eq!(p.doc.read(cx).text(cx).as_ref(), "mine one\n");
            })
        });
    }

    #[test]
    fn a_typed_path_stays_inside_the_folder() {
        assert!(check_rel_path("src/notes.md").is_ok());
        assert!(check_rel_path("").is_err());
        assert!(check_rel_path("/etc/passwd").is_err());
        assert!(check_rel_path("\\x").is_err());
        assert!(check_rel_path("a/../../b").is_err());
        assert!(check_rel_path("..").is_err());
        assert!(check_rel_path("a..b/c").is_ok());
        assert!(check_rel_path("C:/x").is_err());
        assert!(check_rel_path("a|b").is_err());
    }

    #[test]
    fn the_open_file_follows_a_move() {
        assert_eq!(moved("src/a.rs", "src/a.rs", "lib/a.rs").as_deref(), Some("lib/a.rs"));
        assert_eq!(moved("src/x/a.rs", "src", "core").as_deref(), Some("core/x/a.rs"));
        assert_eq!(moved("srcs/a.rs", "src", "core"), None);
        assert_eq!(parent_dir("src/x/a.rs"), "src/x");
        assert_eq!(parent_dir("a.rs"), "");
    }
}
