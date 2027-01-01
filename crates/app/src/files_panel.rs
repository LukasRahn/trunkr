//! The right panel's Files tab: the active workspace's folder as a tree that reads a folder level
//! when it opens, file operations on its rows' menu, and the file a click opens, as a document over
//! the panes ([`doc`]). The folder comes from the workspace id, never from the view: its root on
//! this device, a folder picked here in the system's dialog for the session, or one on a server.
//! Every file operation is one of [`Files`], behind its guards, and runs off the UI thread: a big
//! folder deleted or a slow share stalls no window. While the panel shows or a file is open, the
//! folder and the file are looked at again every two seconds, on a server every ten, and an open
//! file with nothing unsaved follows the disk.
//!
//! A server's files are there while its connection stands ([`servers::link`]): the panel then asks
//! for them once it shows ([`Reach`]). What was read stays while a lost connection is tried again.

mod bin;
mod colours;
pub(crate) mod doc;
mod face;
mod follow;
pub(crate) mod moved;
mod reading;
mod search;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, AnyView, App, ClickEvent, ClipboardItem, Context, Div, Entity, EventEmitter,
    FocusHandle, KeyBinding, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent,
    PathPromptOptions, ScrollHandle, SharedString, Subscription, SvgRenderer, Task, Window, div,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::file_kind::opens_outside;
use trunkr_core::file_stamp::FileStamp;
use trunkr_core::home::inside;
use trunkr_core::server_place::ServerPlace;
use trunkr_core::sftp::{posix_join, visible_name};
use trunkr_core::unsaved::{At, Unsaved};
use trunkr_core::workspace_files::{
    FileError, FileList, FileText, Unreadable, files_root, safe_resolve, safe_resolve_real,
};
use trunkr_git::refresh::Why;
use trunkr_sftp::text::NotOpened;
use trunkr_sftp::{Files, Fs};
use trunkr_ui::{
    Button, IconButton, IconKind, MenuFamily, MenuItem, Place, Pressed, Problem, PromptOptions,
    RowKey, ScrollArea, Size, Tip, chrome, confirm, cut_text, flash_refused, hsla, open_dropdown,
    open_menu, prompt, tabbing_in,
};

use crate::config::AppConfig;
use crate::editor_dialogs::{Leave, ask_save, gone, unreadable};
use crate::file_lists::Folder;
use crate::git_panel::{Help, Off, PATIENCE, middle, off_line, running};
use crate::icons;
use crate::list_keys::ListKeys;
use crate::servers::{self, Link, Reached, Servers};
use crate::workspace::Message;
use crate::workspace::side_panel::{DocEvent, DrawnAt, SideContext, SideTabView, is_asked};
use crate::workspace::unsaved::{Done, NotBack};
use doc::{DocOut, FileDoc};
use face::Opened;
use search::{Search, SearchEvent};

/// Folders picked with "Change folder", per workspace, for this session: the Files tab browses
/// them, and a pane's printed paths are files of them.
#[derive(Default)]
pub struct PickedRoots(HashMap<String, PathBuf>);

impl gpui::Global for PickedRoots {}

/// The folder workspace `id`'s files are under on this device: one picked this session, else its
/// own; `None` for a workspace this device has no folder for. From the id, never from a view. A
/// plain tab's [`pane_folder_key`] (#485) is its pane's folder, or one picked.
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
pub(crate) fn pane_folder(id: &str) -> Option<PathBuf> {
    id.strip_prefix(PANE_FOLDER).map(PathBuf::from)
}

/// What the row of the file `name` begins with, by its kind where there is an icon for that.
pub(crate) fn file_icon(name: &str) -> &'static [u8] {
    let kind = name.rsplit_once('.').map(|(_, kind)| kind.to_ascii_lowercase());
    match kind.as_deref() {
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "avif") => {
            icons::IMAGE
        }
        Some("md" | "markdown" | "txt" | "rst") => icons::NOTE,
        _ => icons::FILE,
    }
}

/// The Files key of a project's or a checkout's folder: of one on a server its
/// [`ServerPlace::text`], else its [`pane_folder_key`].
pub fn folder_key(folder: &str) -> Option<String> {
    match ServerPlace::of_text(folder) {
        Some(place) => Some(place.text()),
        None => pane_folder_key(Path::new(folder)),
    }
}

/// A folder the panel shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Root {
    Here(PathBuf),
    There(ServerPlace),
}

impl Root {
    fn is_there(&self) -> bool {
        matches!(self, Root::There(_))
    }

    /// The folder, or its entry `rel`, as its own system writes it.
    fn path(&self, rel: &str) -> String {
        match self {
            Root::Here(root) => {
                let path = safe_resolve(root, rel).filter(|_| !rel.is_empty());
                path.as_ref().unwrap_or(root).to_string_lossy().into_owned()
            }
            Root::There(at) if rel.is_empty() => at.folder.clone(),
            Root::There(at) => posix_join(&at.folder, rel),
        }
    }

    /// Its last part.
    fn name(&self) -> Option<String> {
        match self {
            Root::Here(root) => root.file_name().map(|name| name.to_string_lossy().into_owned()),
            Root::There(at) => {
                at.folder.rsplit('/').find(|part| !part.is_empty()).map(str::to_owned)
            }
        }
    }

    /// Whether its entry `rel` lies in `folder`, which may be a [`ServerPlace::text`].
    fn is_in(&self, rel: &str, folder: &str) -> bool {
        match (self, ServerPlace::of_text(folder)) {
            (Root::Here(_), None) => inside(&self.path(rel), folder, cfg!(windows)),
            (Root::There(at), Some(of)) => {
                at.profile == of.profile && below(&self.path(rel), &of.folder).is_some()
            }
            _ => false,
        }
    }

    /// How often it is looked at again.
    fn every(&self) -> Duration {
        if self.is_there() { POLL_THERE } else { POLL }
    }
}

/// `path` of a server from its folder `folder`. `None`: it is not below it.
fn below<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    path.strip_prefix(folder.trim_end_matches('/'))?.strip_prefix('/')
}

/// The way to the files of a server's folder.
#[derive(Default)]
enum Reach {
    /// Nothing asked for it yet, or it is gone.
    #[default]
    Closed,
    Opening {
        _waits: Task<()>,
    },
    Open(Arc<dyn Fs>),
    /// Why there is none.
    Failed(String),
}

/// Where the caret goes in a file that opens.
#[derive(Clone, Debug)]
enum Spot {
    /// A line and a column, from 1.
    At(u32, Option<u32>),
    /// The first of these words from that line on, in the find bar.
    Found(u32, String),
    /// The first mark of a conflict.
    Mark,
    /// A heading, where the file shows as it is read.
    Heading(String),
}

impl Spot {
    fn show(self, doc: &mut FileDoc, cx: &mut Context<FileDoc>) {
        match self {
            Spot::At(line, col) => doc.go_to(line, col, cx),
            Spot::Found(line, words) => doc.find_from(line, &words, cx),
            Spot::Mark => doc.go_to_mark(cx),
            Spot::Heading(name) => doc.go_to_heading(&name, cx),
        }
    }
}

/// How tall a row of the tree is, what it keeps free at the panel's edges, how much further in each
/// level begins, and the side of a folder's chevron.
const ROW: f32 = 30.0;
const EDGE: f32 = tokens::SPACE_XS;
const IN: f32 = 14.0;
const FOLD: f32 = 14.0;

/// How often the folder and the open file are looked at again.
// shortcut: a poll of the open folders, not a file system watcher (none is in Cargo.lock); a
// watcher once trees get deep enough for the listing to cost.
const POLL: Duration = Duration::from_secs(2);
/// The same on a server.
const POLL_THERE: Duration = Duration::from_secs(10);
/// How long the way to a server's files must have stood to be opened again at once.
const STOOD: Duration = Duration::from_secs(5);

/// The tree's notes: one short line each, the rest in their tooltip ([`note_tip`]).
/// A plain tab's pane with no folder here (#485): an SSH pane, a browser pane.
const NO_LOCAL: &str = "No local folder";
const NO_FOLDER: &str = concat!("The folder is not on ", trunkr_core::here!());
const UNREADABLE: &str = "Can’t read this folder";
const EMPTY: &str = "Empty folder";

/// What a note means, on its tooltip.
fn note_tip(note: &str) -> &'static str {
    match note {
        NO_LOCAL => {
            concat!(
                "This pane has no folder on ",
                trunkr_core::here!(),
                ". A terminal on a server has its folder there: copy its files with the tools' Copy files."
            )
        }
        NO_FOLDER => "Find it in the project's menu.",
        UNREADABLE => "It may have been moved or deleted.",
        _ => "Right-click to add a file or folder.",
    }
}

/// The editor's keys.
pub fn bindings() -> Vec<KeyBinding> {
    let mut keys = doc::bindings();
    keys.extend(search::bindings());
    keys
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

impl Row {
    /// A file's or folder's path, whether it is a folder, and an open one.
    fn entry(&self) -> Option<(&String, bool, bool)> {
        match self {
            Row::Entry { rel, dir, open, .. } => Some((rel, *dir, *open)),
            Row::Note { .. } => None,
        }
    }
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
        rows.push(Row::Note { text: "the rest is not shown", depth });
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
/// `there`: it is one of a server, which has fewer rules for a name.
fn check_rel_path(value: &str, there: bool) -> Result<(), SharedString> {
    if tidy_rel_path(value).is_empty() {
        return Err("Enter a name".into());
    }
    if value.starts_with(['/', '\\']) {
        return Err("Use a path inside this folder (no leading slash)".into());
    }
    if value.split(['/', '\\']).any(|part| part == "..") {
        return Err("Path can’t contain “..”".into());
    }
    if there && value.contains('\\') {
        return Err("Use / between folders".into());
    }
    if !there && value.contains([':', '*', '?', '"', '<', '>', '|']) {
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

/// A file as it is asked about: by its name, as the head over it shows it.
fn file_name(path: &str) -> String {
    visible_name(path.rsplit('/').next().unwrap_or(path))
}

/// What a row of a menu does with the entry it is about.
type Op = fn(&mut FilesPanel, String, &mut Window, &mut Context<FilesPanel>);

/// What a poll reads off the UI thread: the open folders, and the open file if it changed.
struct Look {
    generation: u64,
    files: Files,
    dirs: Vec<String>,
    file: Option<(String, FileStamp)>,
    svg: SvgRenderer,
}

struct Seen {
    generation: u64,
    listings: Vec<(String, Option<FileList>)>,
    /// The open file read anew, with the version the editor showed when the poll looked.
    file: Option<(String, FileStamp, Opened)>,
    /// The way to the server's files broke: what was read says nothing.
    lost: bool,
}

impl Look {
    fn run(self) -> Seen {
        let (files, svg) = (self.files, self.svg);
        let read = |dir: String| {
            let list = files.list(&dir);
            (dir, list)
        };
        let listings = self.dirs.into_iter().map(read).collect();
        // The file is read only when its version moved.
        let file = self.file.and_then(|(path, seen)| {
            let moved = files.stamp(&path)? != seen;
            let file = moved.then(|| face::open(&files, &path, svg).ok()).flatten()?;
            Some((path, seen, file))
        });
        Seen { generation: self.generation, listings, file, lost: files.closed() }
    }
}

/// A workspace the panel did not go to, and its name.
#[derive(Clone)]
struct Declined {
    workspace: Option<String>,
    name: Option<String>,
}

/// Said of a file git names.
pub(crate) const OUTSIDE: &str = "It is outside the folder Files shows";

/// An action asked for in one folder, answered while the panel shows another.
const FOLDER_CHANGED: &str = "The folder changed: nothing done";

pub struct FilesPanel {
    workspace: Option<String>,
    name: Option<String>,
    /// The folder shown: the workspace's own on this device or one picked here; `None` without
    /// a saved workspace, or with one whose folder this device does not know.
    root: Option<Root>,
    /// The workspace's own folder here, to tell a picked one from it (⌂).
    home: Option<Root>,
    /// The way to the files, of a folder on a server.
    reach: Reach,
    /// When that opened last.
    reached: Option<Instant>,
    /// The first read of a server's folder takes longer than a moment.
    slow: bool,
    listings: HashMap<String, Option<FileList>>,
    expanded: HashSet<String>,
    /// Bumped with every new folder and every change made here: a read started before it is
    /// dropped.
    generation: u64,
    /// Bumped with every file the user asks for and every new folder: an older read is dropped.
    load_seq: u64,
    /// The file the user asked for, while it is read.
    loading: Option<String>,
    /// Reads the file that opens behind, beside that one.
    behind: Option<Task<()>>,
    /// Held by each create, rename and delete while it runs, so a second one (the same big folder
    /// deleted again) meets the disk the first one left.
    // shortcut: one lock for all of them; a rename waits behind a long delete elsewhere.
    ops: Arc<Mutex<()>>,
    /// Bumped with every switch asked for: an answer to an older one's dialog is dropped.
    switch_gen: u64,
    shown: bool,
    /// Where the user went while they stayed here for unsaved changes: not asked again until the
    /// window moves on to another, and gone to once the file is out of the way ([`Self::move_on`]).
    declined: Option<Declined>,
    /// The file of a text from the last run is read ([`Self::put_back`]): the panel stays for it.
    putting_back: bool,
    /// What is on its way to the bin, and from which folder.
    going: Vec<(Root, String)>,
    /// What went there, the last one last.
    undo: Vec<bin::Undo>,
    /// What git says of the rows.
    colours: colours::Colours,
    /// What the last action here failed at, under the header until the next one.
    problem: Problem,
    scroll: ScrollHandle,
    /// The keyboard in the tree: a file or folder by its path.
    keys: ListKeys<String>,
    /// Its field stands over the tree while it is open, what it finds in the tree's place.
    search: Entity<Search>,
    searching: bool,
    doc: Entity<FileDoc>,
    /// The open file as it was on the disk last.
    on_disk: Option<(String, FileStamp)>,
    /// What the window was told last.
    told_unsaved: bool,
    poll: Option<Task<()>>,
    _doc: Subscription,
}

impl EventEmitter<DocEvent> for FilesPanel {}

impl FilesPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let doc = cx.new(|cx| FileDoc::new(window, cx));
        let _doc = cx.subscribe_in(&doc, window, |this, _, event, window, cx| match event {
            DocOut::Rename => {
                if let Some(path) = this.doc.read(cx).path().map(str::to_owned) {
                    this.rename_entry(path, window, cx);
                }
            }
            DocOut::Menu(at) => {
                if let Some(path) = this.doc.read(cx).path().map(str::to_owned) {
                    let items = this.entry_items(path, false, cx);
                    open_dropdown(window, cx, MenuFamily::Context, *at, items);
                }
            }
            DocOut::Close => this.ask_close(window, cx),
            DocOut::ToList => cx.emit(DocEvent::ToList),
            DocOut::Follow(to, words) => this.follow(to, words, window, cx),
            DocOut::Ticked => this.doc.update(cx, |doc, cx| doc.save_ticks(window, cx)),
            DocOut::Outside | DocOut::Folder => {
                if let Some(path) = this.doc.read(cx).path().map(str::to_owned) {
                    match event {
                        DocOut::Outside => this.open_outside(path, window, cx),
                        _ => this.show_in_folder(path, window, cx),
                    }
                }
            }
        });
        // The tree marks the file it shows, and its tab says whether it is unsaved.
        cx.observe_in(&doc, window, |this, doc, window, cx| {
            let unsaved = doc.read(cx).is_dirty();
            if unsaved != this.told_unsaved {
                if !unsaved {
                    this.colours_moved(Why::OwnWrite, cx);
                }
                this.report(false, cx);
            }
            this.move_on_later(window, cx);
            this.follow_written(cx);
            cx.notify();
        })
        .detach();
        let search = cx.new(Search::new);
        cx.subscribe_in(&search, window, Self::searched).detach();
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        let keys = ListKeys::new(cx);
        let keyboard = doc.read(cx).whole_focus();
        for focus in [&keyboard, &keys.focus] {
            cx.on_focus_out(focus, window, |this, _, window, cx| this.move_on_later(window, cx))
                .detach();
        }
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
                        let _ = this.update(cx, |this, cx| this.load(path, None, true, window, cx));
                    });
                });
            });
        }
        FilesPanel {
            workspace: None,
            name: None,
            root: None,
            home: None,
            reach: Reach::Closed,
            reached: None,
            slow: false,
            listings: HashMap::new(),
            expanded: HashSet::new(),
            generation: 0,
            load_seq: 0,
            loading: None,
            behind: None,
            ops: Arc::default(),
            switch_gen: 0,
            shown: false,
            declined: None,
            putting_back: false,
            going: Vec::new(),
            undo: Vec::new(),
            colours: colours::Colours::default(),
            problem: Problem::default(),
            scroll: ScrollHandle::new(),
            keys,
            search,
            searching: false,
            doc,
            on_disk: None,
            told_unsaved: false,
            poll: None,
            _doc,
        }
    }

    /// The folder workspace `id` shows here, and its own folder without a picked one.
    fn roots(&self, id: &str, cx: &App) -> (Option<Root>, Option<Root>) {
        if let Some(there) = ServerPlace::of_text(id).map(Root::There) {
            return (Some(there.clone()), Some(there));
        }
        let Some(config) = cx.try_global::<AppConfig>().map(|c| &c.0.config) else {
            return (None, None);
        };
        let own = files_root(config, id, &HashMap::new()).or_else(|| pane_folder(id));
        (effective_root(id, cx).map(Root::Here), own.map(Root::Here))
    }

    /// The files of the folder shown. `None`: there is no folder, or no way to its server now.
    fn files(&self) -> Option<Files> {
        match (self.root.as_ref()?, &self.reach) {
            (Root::Here(folder), _) => Some(Files::Here(folder.clone())),
            (Root::There(at), Reach::Open(fs)) => {
                Some(Files::There { fs: fs.clone(), root: at.folder.clone() })
            }
            (Root::There(_), _) => None,
        }
    }

    /// Why the folder's files are out of reach. `None`: they are not, or it is a folder of this
    /// device.
    fn off(&self, cx: &App) -> Option<Off> {
        let Some(Root::There(at)) = &self.root else { return None };
        off_line(&at.profile, cx).or_else(|| match &self.reach {
            Reach::Open(_) => None,
            Reach::Failed(why) => Some(Off::NoConnection(why.clone())),
            Reach::Closed | Reach::Opening { .. } => {
                Some(Off::Connecting(servers::name(&at.profile, cx).unwrap_or_default()))
            }
        })
    }

    /// Opens the way to the files of a server's folder, once its connection stands and they are
    /// needed. One that failed is tried again only `by_hand`: ssh may ask its questions then.
    fn reach_out(&mut self, by_hand: bool, cx: &mut Context<Self>) {
        let Some(Root::There(at)) = &self.root else {
            self.reach = Reach::Closed;
            return;
        };
        let id = at.profile.clone();
        let connected = servers::link(&id, cx) == Link::On;
        let stands = match &self.reach {
            Reach::Open(fs) => !fs.closed(),
            Reach::Opening { .. } | Reach::Failed(_) => !by_hand,
            Reach::Closed => false,
        };
        if connected && stands {
            return;
        }
        self.reach = Reach::Closed;
        cx.notify();
        if !connected {
            self.reached = None;
            return;
        }
        if !self.shown && !self.doc.read(cx).is_open() {
            return;
        }
        // One that ends as soon as it is up is left to the next look, not opened in a row.
        let now = cx.background_executor().now();
        if !by_hand && self.reached.is_some_and(|at| now.duration_since(at) < STOOD) {
            return;
        }
        let answer = match by_hand {
            true => servers::files(&id, cx),
            false => servers::files_quietly(&id, cx),
        };
        if let Ok(reached) = answer.try_recv() {
            return self.reached(reached, cx);
        }
        let _waits = cx.spawn(async move |this, cx| {
            // The server is forgotten, with who waited for it.
            let Ok(reached) = answer.recv().await else { return };
            let _ = this.update(cx, |this, cx| this.reached(reached, cx));
        });
        self.reach = Reach::Opening { _waits };
    }

    fn reached(&mut self, reached: Reached, cx: &mut Context<Self>) {
        cx.notify();
        match reached {
            Err(why) => self.reach = Reach::Failed(why),
            Ok(fs) => {
                self.reach = Reach::Open(fs);
                self.reached = Some(cx.background_executor().now());
                // What was lost with the last one works again.
                self.problem.clear();
                if let Some(files) = self.files() {
                    self.doc.update(cx, |doc, cx| doc.go_over(files, cx));
                }
                self.refresh(cx);
                self.wait_to_say(cx);
            }
        }
    }

    /// The connection to a server came up, dropped or was given up.
    pub fn servers_changed(&mut self, cx: &mut Context<Self>) {
        self.reach_out(false, cx);
        cx.notify();
    }

    /// "Reading…" shows only when the first read of a server's folder takes longer than a moment.
    fn wait_to_say(&mut self, cx: &mut Context<Self>) {
        self.slow = false;
        let reached = self.reached;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.reached == reached && !this.listings.contains_key("") {
                    this.slow = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Nothing can be done in the folder: its server is out of reach.
    fn say_off(&mut self, cx: &mut Context<Self>) {
        if let Some(off) = self.off(cx) {
            self.failed(off.line(), cx);
        }
    }

    /// Runs `then` once the open file's unsaved changes are out of the way: at once without any,
    /// else after the question; not at all where the user stays, or a save does not go through.
    fn leave_file(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(path) = self.unsaved(cx) else { return then(self, window, cx) };
        let (this, asked) = (cx.weak_entity(), self.root.clone());
        let within = Some(self.doc.read(cx).at.within());
        ask_save(&file_name(&path), false, within, window, cx, move |choice, window, cx| {
            let _ = this.update(cx, |this, cx| {
                // The panel moved on under the question (#890): it was about another folder's file.
                if this.root == asked {
                    this.left_file(choice, window, cx, then);
                }
            });
        });
    }

    /// The question of [`leave_file`](Self::leave_file) was answered.
    fn left_file(
        &mut self,
        choice: Leave,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        match choice {
            // Back to the text, from whatever was pressed to leave it.
            Leave::Stay => window.focus(&self.doc.read(cx).focus(cx), cx),
            Leave::DontSave => {
                self.doc.update(cx, |doc, cx| doc.drop_changes(cx));
                then(self, window, cx);
            }
            Leave::Save => {
                let (this, asked) = (cx.weak_entity(), self.root.clone());
                let then = move |window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |this, cx| {
                        if this.root == asked {
                            then(this, window, cx);
                        }
                    });
                };
                self.doc.update(cx, |doc, cx| doc.save_then(window, cx, then));
            }
        }
    }

    /// Moves to another workspace (or none). Unsaved changes in the open file are asked about
    /// first (`setWorkspace`).
    fn switch(
        &mut self,
        workspace: Option<String>,
        name: Option<String>,
        root: Option<Root>,
        home: Option<Root>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_gen += 1;
        let generation = self.switch_gen;
        if self.putting_back {
            self.declined = Some(Declined { workspace, name });
            return;
        }
        let Some(dirty) = self.unsaved(cx) else {
            return self.commit(workspace, name, root, home, cx);
        };
        if let Some(declined) = self.declined.as_mut().filter(|to| to.workspace == workspace) {
            declined.name = name;
            return;
        }
        self.declined = None;
        // Its project was removed meanwhile: there is nowhere to save it any more (#591).
        let gone = self.workspace.as_deref().is_none_or(|id| self.roots(id, cx).0.is_none());
        if gone {
            let said = format!("Project removed: “{dirty}” not saved");
            crate::workspace::say(window, cx, Message::failed("Files", said));
            return self.commit(workspace, name, root, home, cx);
        }
        let this = cx.weak_entity();
        let within = Some(self.doc.read(cx).at.within());
        ask_save(&file_name(&dirty), true, within, window, cx, move |choice, window, cx| {
            let _ = this.update(cx, |this, cx| {
                // Another switch came while this dialog was up (two dialogs stack): that one
                // decides; this one's workspace, root and name are out of date.
                if this.switch_gen != generation {
                    return;
                }
                if choice == Leave::Stay {
                    this.declined = Some(Declined { workspace, name });
                    return;
                }
                this.left_file(choice, window, cx, move |this, _, cx| {
                    // Another switch came while it saved: that one decides.
                    if this.switch_gen == generation {
                        this.commit(workspace, name, root, home, cx);
                    }
                });
            });
        });
    }

    /// [`Self::move_on`], after what goes on now: the file may be saved only to open another.
    fn move_on_later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.declined.is_some() {
            cx.defer_in(window, Self::move_on);
        }
    }

    /// Goes where the user is, once the file they stayed for is saved or closed. Never away from
    /// under their hands: while the keyboard is in the file or in the tree, it waits.
    fn move_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let doc = self.doc.read(cx);
        let writes = doc.whole_focus().contains_focused(window, cx)
            || self.keys.focus.contains_focused(window, cx);
        if doc.is_dirty()
            || (doc.is_open() && writes)
            || self.loading.is_some()
            || self.putting_back
            || is_asked(window, cx)
        {
            return;
        }
        self.go_on(cx);
    }

    /// To where the user went while the panel stayed.
    fn go_on(&mut self, cx: &mut Context<Self>) {
        let Some(Declined { workspace, name }) = self.declined.take() else { return };
        let (root, home) =
            workspace.as_deref().map_or((None, None), |workspace| self.roots(workspace, cx));
        self.commit(workspace, name, root, home, cx);
    }

    /// Shows `root` for `workspace`: the tree read anew, the open file closed. The header names
    /// the workspace only from here: a switch that was cancelled leaves it on the one shown.
    fn commit(
        &mut self,
        workspace: Option<String>,
        name: Option<String>,
        root: Option<Root>,
        home: Option<Root>,
        cx: &mut Context<Self>,
    ) {
        self.declined = None;
        self.workspace = workspace;
        self.name = name;
        self.root = root;
        self.home = home;
        self.reach = Reach::Closed;
        self.reached = None;
        self.slow = false;
        self.generation += 1;
        self.load_seq += 1;
        self.loading = None;
        self.behind = None;
        self.listings.clear();
        self.expanded.clear();
        self.problem.clear();
        self.close_now(cx);
        self.drop_colours();
        self.refresh(cx);
        self.reach_out(false, cx);
        self.aim_search(cx);
        self.poll = None;
        self.watch(cx);
        cx.notify();
    }

    /// The search looks in the folder shown.
    fn aim_search(&mut self, cx: &mut Context<Self>) {
        let folder = self.workspace.as_deref().filter(|_| self.root.is_some());
        let folder = folder.and_then(|key| Folder::of(key, cx));
        let open = self.searching;
        self.search.update(cx, |search, cx| search.go_to(folder, open, cx));
    }

    /// The search over the tree, with the keyboard, on `text`, else on what is marked in the
    /// open file, else as it was left.
    pub(crate) fn open_search(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.root.is_none() {
            return;
        }
        // Not connected: the way to the files is what shows, and the keyboard is there.
        if self.off(cx).is_some_and(|off| !off.passes()) {
            return window.focus(&self.keys.focus.clone(), cx);
        }
        let doc = self.doc.read(cx);
        let written = doc.whole_focus().contains_focused(window, cx);
        let marked = Some(text).filter(|text| !text.is_empty()).map(str::to_owned);
        let marked = marked.or_else(|| written.then(|| doc.marked_words(cx)).flatten());
        self.searching = true;
        self.search.update(cx, |search, cx| search.begin(marked.as_deref(), window, cx));
        cx.notify();
    }

    /// Whether what the search finds stands in the tree's place.
    fn finds(&self, cx: &App) -> bool {
        self.searching && !self.search.read(cx).is_blank()
    }

    /// The tree alone again; the search keeps its words for the next time.
    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.searching = false;
        self.search.update(cx, |search, _| search.stop());
        window.focus(&self.keys.focus.clone(), cx);
        cx.notify();
    }

    fn searched(
        &mut self,
        _: &Entity<Search>,
        event: &SearchEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SearchEvent::Closed => self.close_search(window, cx),
            SearchEvent::IntoTree => window.focus(&self.keys.focus.clone(), cx),
            SearchEvent::Menu { path, at } => {
                let items = self.entry_items(path.clone(), false, cx);
                open_menu(window, cx, MenuFamily::Context, *at, items);
            }
            SearchEvent::Open { path, at } => {
                if self.files().is_none() {
                    return self.say_off(cx);
                }
                let spot = at.clone().map(|(line, words)| match words.is_empty() {
                    true => Spot::At(line, None),
                    false => Spot::Found(line, words),
                });
                self.reveal(path, cx);
                self.open_file_at(path.clone(), spot, window, cx);
            }
        }
    }

    /// The open file was written, here or by an agent: what the search found in it may stand
    /// elsewhere now.
    fn follow_written(&mut self, cx: &mut Context<Self>) {
        let Some(now) = self.doc.read(cx).clean_file() else { return };
        let was = self.on_disk.replace(now.clone());
        let written = was.is_some_and(|was| was.0 == now.0 && was.1 != now.1);
        if written && self.searching {
            self.search.update(cx, |search, cx| search.again(cx));
        }
    }

    /// The files are others by the user's own doing.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
        let open = self.searching;
        self.search.update(cx, |search, cx| search.files_changed(open, cx));
    }

    /// Reads the root and every open folder again, keeping what is open (`refreshTreePreserving`);
    /// a closed folder is read again when it opens. A read that started before is dropped: it
    /// could bring back what was just deleted.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let expanded = &self.expanded;
        self.listings.retain(|dir, _| dir.is_empty() || expanded.contains(dir));
        self.read_dirs(self.open_dirs(), cx);
        self.colours_moved(Why::OwnWrite, cx);
    }

    /// Reads `dirs` off the UI thread; they are taken in unless a change made here came first.
    fn read_dirs(&self, dirs: Vec<String>, cx: &mut Context<Self>) {
        let Some(files) = self.files().filter(|_| !self.waits_for_its_name(cx)) else { return };
        let svg = cx.svg_renderer();
        let look = Look { generation: self.generation, files, dirs, file: None, svg };
        let read = cx.background_executor().spawn(async move { look.run() });
        cx.spawn(async move |this, cx| {
            let seen = read.await;
            let _ = this.update(cx, |this, cx| this.seen(seen, cx));
        })
        .detach();
    }

    /// Looks again every [`Root::every`] while the panel shows or a file is open; stops otherwise.
    /// While the app is behind another it waits: the next look after that sees what came meanwhile.
    fn watch(&mut self, cx: &mut Context<Self>) {
        let wanted = self.shown || self.doc.read(cx).is_open();
        let Some(every) = self.root.as_ref().filter(|_| wanted).map(Root::every) else {
            self.poll = None;
            return;
        };
        if self.poll.is_some() {
            return;
        }
        self.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(every).await;
                let look = |this: &mut Self, cx: &mut Context<Self>| {
                    this.colour(cx);
                    cx.active_window()?;
                    this.reach_out(false, cx);
                    this.look(cx)
                };
                let Ok(look) = this.update(cx, look) else { break };
                let Some(look) = look else { continue };
                let seen = cx.background_executor().spawn(async move { look.run() }).await;
                if this.update(cx, |this, cx| this.seen(seen, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn look(&self, cx: &App) -> Option<Look> {
        let file = self.doc.read(cx).clean_file();
        Some(Look {
            generation: self.generation,
            files: self.files().filter(|_| !self.waits_for_its_name(cx))?,
            dirs: self.open_dirs(),
            file,
            svg: cx.svg_renderer(),
        })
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
        if seen.lost {
            return self.reach_out(false, cx);
        }
        let mut moved = false;
        for (dir, list) in seen.listings {
            // A folder closed meanwhile keeps nothing.
            let open = dir.is_empty() || self.expanded.contains(&dir);
            if open && self.listings.get(&dir) != Some(&list) {
                // One that opens says nothing new.
                moved |= self.listings.insert(dir, list).is_some();
                cx.notify();
            }
        }
        if moved {
            self.colours_moved(Why::AgentRested, cx);
        }
        if let Some((path, looked, file)) = seen.file {
            self.doc.update(cx, |doc, cx| doc.follow_disk(&path, looked, file, cx));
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

    /// The document's row: its name, the whole path on the tooltip, whether it is unsaved.
    fn report(&mut self, front: bool, cx: &mut Context<Self>) {
        let unsaved = self.doc.read(cx).is_dirty();
        self.told_unsaved = unsaved;
        let Some(path) = self.doc.read(cx).path().map(str::to_owned) else { return };
        let title = visible_name(path.rsplit('/').next().unwrap_or(&path));
        cx.emit(DocEvent::Open { title, tip: visible_name(&path), unsaved, front });
    }

    /// Opens `rel` in the editor; the open file's unsaved changes are asked about first.
    fn open_file(&mut self, rel: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_file_at(rel, None, window, cx);
    }

    /// [`open_file`](Self::open_file), the caret then at `at`.
    fn open_file_at(
        &mut self,
        rel: String,
        at: Option<Spot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keys.mark(rel.clone());
        // Already open: it comes to the front, as a click that did nothing would read as dead.
        if self.doc.read(cx).path() == Some(rel.as_str()) {
            if let Some(at) = at {
                self.doc.update(cx, |doc, cx| at.show(doc, cx));
            }
            return self.report(true, cx);
        }
        self.leave_file(window, cx, move |this, window, cx| this.load(rel, at, true, window, cx));
    }

    /// Reads `rel` into the document, which comes to the `front` or stays behind: then no click
    /// asked for it, so nothing is asked or said, and it gives way to the file a click asks for and
    /// to what is typed meanwhile.
    fn load(
        &mut self,
        rel: String,
        at: Option<Spot>,
        front: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(files) = self.files() else {
            if front {
                self.say_off(cx);
            }
            return;
        };
        if front {
            self.load_seq += 1;
            self.loading = Some(rel.clone());
            self.problem.clear();
            cx.notify();
        }
        let seq = self.load_seq;
        let (from, path, svg) = (files.clone(), rel.clone(), cx.svg_renderer());
        let read = cx.background_executor().spawn(async move { face::open(&from, &path, svg) });
        let load = cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if front {
                    // Another file was asked for, or the panel moved on, while this one was read.
                    if this.load_seq != seq {
                        return;
                    }
                    this.loading = None;
                }
                let file = match read {
                    Ok(file) => file,
                    Err(_) if !front => return,
                    Err(no) => {
                        this.reach_out(false, cx);
                        let why = no.message.unwrap_or_else(|| unreadable(no.why).into());
                        return this.refuse(why, window, cx);
                    }
                };
                // Typed into the file shown meanwhile: asked about first, and read again.
                if this.doc.read(cx).is_dirty() {
                    if front {
                        this.open_file_at(rel, at, window, cx);
                    }
                    return;
                }
                // The way to a server's files may be another one since.
                let files = this.files().unwrap_or(files);
                this.doc.update(cx, |doc, cx| {
                    doc.show(files, rel, file, cx);
                    if let Some(at) = at {
                        at.show(doc, cx);
                    }
                });
                this.report(front, cx);
                this.watch(cx);
                if front {
                    this.note_opened(cx);
                }
                cx.notify();
            });
        });
        match front {
            true => load.detach(),
            false => self.behind = Some(load),
        }
    }

    /// The user opened the file that shows: `/` in Ctrl+K has it first.
    fn note_opened(&self, cx: &mut Context<Self>) {
        let path = self.doc.read(cx).path().map(str::to_owned);
        if let Some((key, path)) = self.workspace.clone().zip(path) {
            let lists = crate::file_lists::lists(cx);
            lists.update(cx, |lists, cx| lists.note(&key, &path, cx));
        }
    }

    /// The open file came to the front: it stays, whatever is still to open behind.
    pub fn keep_open(&mut self) {
        self.behind = None;
    }

    /// [`open_at`](Self::open_at) behind what the user looks at, in the folder shown: only while
    /// nothing in the open file is unsaved.
    pub fn open_behind(
        &mut self,
        rel: &str,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.root.is_some() && !self.doc.read(cx).is_dirty() {
            let at = line.map(|line| Spot::At(line, None));
            self.load(rel.to_owned(), at, false, window, cx);
        }
    }

    /// A file a pane's output pointed at (#848), `rel` from the root and found to be a file there:
    /// its row shown, the file open over the panes, the caret on its line. Nothing when the panel is
    /// not on workspace `id`: the switch to it was refused over an unsaved edit.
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
        self.open_file_at(rel, line.map(|line| Spot::At(line, col)), window, cx);
        cx.notify();
    }

    /// [`open_at`](Self::open_at) for a file found by its name or by what stands in it. On a server
    /// nothing may have needed the files yet. Where the panel stayed in another folder for what is
    /// unsaved there, that is asked about again: a pick that did nothing would read as dead.
    pub(crate) fn open_found(
        &mut self,
        id: &str,
        rel: String,
        line: Option<u32>,
        col: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = id.to_owned();
        let stayed = |to: &Declined| to.workspace.as_ref() == Some(&id);
        if let Some(open) = self.unsaved(cx).filter(|_| self.declined.as_ref().is_some_and(stayed))
        {
            let (this, asked) = (cx.weak_entity(), self.root.clone());
            let within = Some(self.doc.read(cx).at.within());
            return ask_save(&file_name(&open), false, within, window, cx, {
                move |choice, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if choice == Leave::Stay || this.root != asked {
                            return;
                        }
                        this.left_file(choice, window, cx, move |this, window, cx| {
                            this.go_on(cx);
                            this.open_found(&id, rel, line, col, window, cx);
                        });
                    });
                }
            });
        }
        let there = match &self.root {
            Some(Root::There(place)) if self.files().is_none() => place.clone(),
            _ => return self.open_at(&id, rel, line, col, window, cx),
        };
        if let Some(off) = off_line(&there.profile, cx) {
            return self.refuse(off.line(), window, cx);
        }
        let answer = servers::files(&there.profile, cx);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(reached) = answer.recv().await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                if this.root != Some(Root::There(there)) {
                    return;
                }
                if let Err(why) = &reached {
                    return this.refuse(why, window, cx);
                }
                if this.files().is_none() {
                    this.reached(reached, cx);
                }
                if this.files().is_some() {
                    this.open_at(&id, rel, line, col, window, cx);
                }
            });
        })
        .detach();
    }

    /// The file `path` of the git checkout in `root`, on the server of the folder shown, as
    /// [`open_at`](Self::open_at) opens one; `at_mark`: at the first mark of a conflict. git writes
    /// the checkout's folder with its links followed.
    pub fn open_there(
        &mut self,
        id: &str,
        root: String,
        path: String,
        at_mark: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.root.clone().filter(|_| self.workspace.as_deref() == Some(id));
        let Some(Root::There(place)) = shown else { return };
        if let Some(off) = off_line(&place.profile, cx) {
            return self.refuse(off.line(), window, cx);
        }
        // Nothing may have needed the files yet.
        let answer = servers::files(&place.profile, cx);
        let (file, folder) = (posix_join(&root, &path), place.folder.clone());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(reached) = answer.recv().await else { return };
            let fs = reached.clone().ok();
            let looked = cx.background_executor().spawn(async move {
                let real = fs?.realpath(&folder);
                let rel = below(&file, &folder).or_else(|| below(&file, real.as_deref().ok()?));
                rel.map(str::to_owned)
            });
            let rel = looked.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.root != Some(Root::There(place)) {
                    return;
                }
                if let Err(why) = &reached {
                    this.refuse(why, window, cx);
                }
                if this.files().is_none() {
                    this.reached(reached, cx);
                }
                if this.files().is_none() {
                    return;
                }
                let Some(rel) = rel else { return this.refuse(OUTSIDE, window, cx) };
                this.reveal(&rel, cx);
                this.open_file_at(rel, at_mark.then_some(Spot::Mark), window, cx);
            });
        })
        .detach();
    }

    /// The open file's text while it is unsaved, for the next start.
    pub(crate) fn unsaved_text(&self, cx: &App) -> Option<Unsaved> {
        let folder = match self.root.as_ref()? {
            Root::Here(folder) => pane_folder_key(folder)?,
            Root::There(at) => at.text(),
        };
        let name = self.name.clone();
        self.doc.read(cx).unsaved_text(|path| At::File { folder, name, path }, cx)
    }

    /// Opens the file `was` was typed into, that text over it as unsaved. It may lie elsewhere than
    /// in the folder of `context`, where the user is: the panel then goes there once the text is
    /// saved or dropped, as if they had stayed for it.
    pub(crate) fn put_back(
        &mut self,
        was: Unsaved,
        context: &SideContext,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: Done,
    ) {
        if let Some(open) = self.unsaved(cx) {
            return done(Err(NotBack::after(&file_name(&open))), cx);
        }
        let At::File { folder, name, path } = was.at.clone() else { return };
        let there = ServerPlace::of_text(&folder);
        let off = there.as_ref().and_then(|at| off_line(&at.profile, cx));
        if let Some(off) = off {
            let no = match off {
                Off::NoServer => NotBack::for_good(off.line()),
                _ => NotBack::for_now(off.line()),
            };
            return done(Err(no), cx);
        }
        let profile = there.as_ref().map(|at| at.profile.clone());
        let root = there.map(Root::There).or_else(|| pane_folder(&folder).map(Root::Here));
        let Some(root) = root else {
            return done(Err(NotBack::for_good("its folder is not known here")), cx);
        };
        self.set_context(context, window, cx);
        if self.root.as_ref() != Some(&root) {
            let here = Declined { workspace: self.workspace.clone(), name: self.name.clone() };
            self.commit(Some(folder), name, Some(root.clone()), Some(root), cx);
            self.declined = Some(here);
        }
        self.reveal(&path, cx);
        self.keys.mark(path.clone());
        self.putting_back = true;
        self.load_seq += 1;
        let seq = self.load_seq;
        // Nothing may have needed the server's files yet.
        let answer = profile.map(|id| servers::files(&id, cx));
        cx.spawn_in(window, async move |this, cx| {
            let reached = match answer {
                Some(answer) => Some(answer.recv().await.unwrap_or(Err("no answer".into()))),
                None => None,
            };
            let failed = reached.as_ref().and_then(|reached| reached.as_ref().err().cloned());
            let files = this.update(cx, |this, cx| {
                if let Some(reached) = reached.filter(|_| this.files().is_none()) {
                    this.reached(reached, cx);
                }
                this.files()
            });
            let Ok(files) = files else { return };
            let read = files.map(|files| {
                let (path, eol) = (path.clone(), was.eol);
                cx.background_executor().spawn(async move {
                    let read = match files.read(&path) {
                        Err(no) if no.why == Unreadable::Missing && files.is_gone(&path) => {
                            Ok(gone(eol))
                        }
                        read => read,
                    };
                    (read, files)
                })
            });
            let read = match read {
                Some(read) => Some(read.await),
                None => None,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.putting_back = false;
                let back = match read {
                    Some((read, files)) => this.lay_back(seq, files, path, read, &was, cx),
                    None => Err(NotBack::for_now(failed.unwrap_or("not connected".into()))),
                };
                if back.is_err() {
                    this.move_on_later(window, cx);
                }
                done(back, cx);
            });
        })
        .detach();
    }

    /// The file of `was` is read: open, with that text over it. Nothing of what the user opened or
    /// typed meanwhile gives way.
    fn lay_back(
        &mut self,
        seq: u64,
        files: Files,
        path: String,
        read: Result<FileText, NotOpened>,
        was: &Unsaved,
        cx: &mut Context<Self>,
    ) -> Result<(), NotBack> {
        if let Some(open) = self.unsaved(cx) {
            return Err(NotBack::after(&file_name(&open)));
        }
        if self.load_seq != seq {
            return Err(NotBack::for_now("another file was opened"));
        }
        let file = read.map_err(NotBack::unread)?;
        self.doc.update(cx, |doc, cx| {
            doc.show(files, path, file, cx);
            doc.put_back(was, cx);
        });
        self.report(true, cx);
        self.watch(cx);
        cx.notify();
        Ok(())
    }

    /// The open file's path while it has unsaved changes: what quitting would lose.
    pub fn unsaved(&self, cx: &App) -> Option<String> {
        let doc = self.doc.read(cx);
        doc.path().filter(|_| doc.is_dirty()).map(str::to_owned)
    }

    /// [`Self::unsaved`], where the file lies in `folder`.
    pub fn unsaved_in(&self, folder: &str, cx: &App) -> Option<String> {
        self.unsaved(cx).filter(|_| self.doc_in(folder, cx))
    }

    /// `folder` goes, as the user agreed: the open file closes with it, unsaved changes and all.
    pub fn forget_in(&mut self, folder: &str, cx: &mut Context<Self>) {
        if self.doc_in(folder, cx) {
            self.close_now(cx);
        }
    }

    /// The file that is open in the folder with the key `id`: none while the panel stays in another.
    pub(crate) fn open_in(&self, id: &str, cx: &App) -> Option<String> {
        let here = self.workspace.as_deref() == Some(id);
        self.doc.read(cx).path().filter(|_| here).map(str::to_owned)
    }

    /// Whether the open file lies in `folder`: it closes before the panel shows another root.
    fn doc_in(&self, folder: &str, cx: &App) -> bool {
        let open = self.doc.read(cx).path();
        open.zip(self.root.as_ref()).is_some_and(|(path, root)| root.is_in(path, folder))
    }

    /// What the search is on, while it is open.
    #[cfg(test)]
    pub(crate) fn searched_for(&self, cx: &App) -> Option<String> {
        self.searching.then(|| self.search.read(cx).text().to_owned())
    }

    #[cfg(test)]
    pub(crate) fn doc_for_test(&self) -> Entity<FileDoc> {
        self.doc.clone()
    }

    /// ✕, Esc or the document row's ×: closes the file, asking first about unsaved changes.
    fn ask_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_file(window, cx, |this, _, cx| this.close_now(cx));
    }

    fn close_now(&mut self, cx: &mut Context<Self>) {
        if !self.doc.read(cx).is_open() {
            return;
        }
        self.doc.update(cx, |doc, cx| doc.reset(cx));
        cx.emit(DocEvent::Closed);
        self.watch(cx);
        cx.notify();
    }

    /// The open file at `path`, or inside it, closed without asking: it was deleted.
    fn close_under(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.doc.read(cx).path().and_then(|p| moved(p, path, "")).is_some() {
            self.close_now(cx);
        }
    }

    fn row_menu(
        &mut self,
        row: Option<(String, bool)>,
        at: impl Into<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.files().is_none() {
            return;
        }
        // Inside a folder, or beside a file.
        let base = match &row {
            Some((path, true)) => path.clone(),
            Some((path, false)) => parent_dir(path).to_owned(),
            None => String::new(),
        };
        let mut items = vec![
            self.entry_item("New file…", Self::new_file, base.clone(), cx).icon(icons::FILE),
            self.entry_item("New folder…", Self::new_folder, base, cx).icon(icons::FOLDER_NEW),
        ];
        if let Some((path, dir)) = row {
            items.push(MenuItem::Separator);
            items.extend(self.entry_items(path, dir, cx));
        }
        open_menu(window, cx, MenuFamily::Context, at, items);
    }

    /// What can be done with the entry `path` itself: on its row, and over the file while it is open.
    fn entry_items(&self, path: String, dir: bool, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let mut items = vec![
            self.entry_item("Rename…", Self::rename_entry, path.clone(), cx).icon(icons::PENCIL),
            self.entry_item("Copy path", Self::copy_path, path.clone(), cx).icon(icons::COPY),
        ];
        if matches!(self.root, Some(Root::Here(_))) {
            if !dir && opens_outside(&path) {
                let open = self.entry_item("Open outside", Self::open_outside, path.clone(), cx);
                items.push(open.icon(icons::OUTSIDE));
            }
            let show = self.entry_item("Show in folder", Self::show_in_folder, path.clone(), cx);
            items.push(show.icon(icons::FOLDER));
        }
        let remove: Op = if dir { Self::delete_folder } else { Self::delete_file };
        // Only what goes for good asks.
        let says = if matches!(self.root, Some(Root::Here(_))) { "Delete" } else { "Delete…" };
        items.push(MenuItem::Separator);
        items.push(self.entry_item(says, remove, path, cx).icon(icons::TRASH).danger());
        items
    }

    fn entry_item(
        &self,
        says: &'static str,
        op: Op,
        path: String,
        cx: &mut Context<Self>,
    ) -> MenuItem {
        let (this, shown) = (cx.weak_entity(), self.root.clone());
        MenuItem::item(says, move |window, cx| {
            let _ = this.update(cx, |this, cx| {
                // The panel moved on while the menu was open (#890): its rows were another
                // folder's.
                if this.root != shown {
                    return this.failed(FOLDER_CHANGED, cx);
                }
                op(this, path.clone(), window, cx)
            });
        })
    }

    fn new_file(&mut self, base: String, window: &mut Window, cx: &mut Context<Self>) {
        let (this, asked) = (cx.weak_entity(), self.root.clone());
        let hint = if base.is_empty() { "e.g. notes.md or src/notes.md" } else { "name.ext" };
        let there = self.root.as_ref().is_some_and(Root::is_there);
        ask_path(&base, "New file", hint, there, window, cx, move |rel, window, cx| {
            let _ = this.update(cx, |this, cx| this.create(rel, false, asked, window, cx));
        });
    }

    fn new_folder(&mut self, base: String, window: &mut Window, cx: &mut Context<Self>) {
        let (this, asked) = (cx.weak_entity(), self.root.clone());
        let there = self.root.as_ref().is_some_and(Root::is_there);
        ask_path(&base, "New folder", "folder name", there, window, cx, move |rel, window, cx| {
            let _ = this.update(cx, |this, cx| this.create(rel, true, asked, window, cx));
        });
    }

    /// `why` may hold what a server said.
    fn failed(&mut self, why: impl AsRef<str>, cx: &mut Context<Self>) {
        self.problem.set(visible_name(why.as_ref()));
        cx.notify();
    }

    /// [`failed`](Self::failed), said at the press where nobody sees the panel: the file was asked
    /// for from the tab Git.
    fn refuse(&mut self, why: impl AsRef<str>, window: &mut Window, cx: &mut Context<Self>) {
        match self.shown {
            true => self.failed(why, cx),
            false => flash_refused(window, cx, visible_name(why.as_ref())),
        }
    }

    /// Runs file operation `op` on the folder shown, off the UI thread; a refusal is said
    /// under the header.
    /// `asked`: the folder shown when the user was asked; once the panel shows another (a
    /// notice's tab came forward under the dialog, #890), nothing is done. `then` follows a
    /// success, unless the panel shows another folder by then.
    fn run(
        &mut self,
        asked: Option<Root>,
        window: &mut Window,
        cx: &mut Context<Self>,
        op: impl FnOnce(&Files) -> Result<(), FileError> + Send + 'static,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(root) = self.root.clone() else { return };
        self.problem.clear();
        cx.notify();
        if asked.as_ref() != Some(&root) {
            return self.failed(FOLDER_CHANGED, cx);
        }
        let Some(files) = self.files() else { return self.say_off(cx) };
        let ops = self.ops.clone();
        let task = cx.background_executor().spawn(async move {
            let _one = ops.lock().unwrap_or_else(PoisonError::into_inner);
            op(&files)
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = task.await;
            let _ = this.update_in(cx, |this, window, cx| match done {
                // Said even where the panel moved on: what the user asked for did not happen.
                Err(e) => {
                    this.reach_out(false, cx);
                    this.failed(e.to_string(), cx);
                }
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
        asked: Option<Root>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = rel.clone();
        let op = move |files: &Files| {
            if folder { files.create_folder(&path) } else { files.create_file(&path) }
        };
        self.run(asked, window, cx, op, move |this, window, cx| {
            this.reveal(&rel, cx);
            this.changed(cx);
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
        let there = self.root.as_ref().is_some_and(Root::is_there);
        let validate = Rc::new(move |to: &str| -> Result<(), SharedString> {
            check_rel_path(to, there)?;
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
        asked: Option<Root>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (a, b) = (from.clone(), to.clone());
        let op = move |files: &Files| files.rename(&a, &b);
        self.run(asked, window, cx, op, move |this, _, cx| {
            let open = this.doc.read(cx).path().and_then(|p| moved(p, &from, &to));
            if let Some(path) = open {
                this.doc.update(cx, |doc, cx| doc.retarget(path, cx));
                this.report(false, cx);
            }
            this.reveal(&to, cx);
            this.changed(cx);
            cx.notify();
        });
    }

    /// The entry's whole path on its disk, to the clipboard (#583).
    fn copy_path(&mut self, rel: String, _: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = &self.root else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(root.path(&rel)));
    }

    /// The entry in the system's own file manager, marked there.
    fn show_in_folder(&mut self, rel: String, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(root @ Root::Here(_)) = &self.root {
            crate::show_in_folder::show(Path::new(&root.path(&rel)), cx).detach();
        }
    }

    /// The file in the system's own program for it.
    fn open_outside(&mut self, rel: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Root::Here(root)) = &self.root else { return };
        let Some(file) = safe_resolve_real(root, &rel) else { return };
        let opens = crate::show_in_folder::open_outside(&file, cx);
        cx.spawn_in(window, async move |this, cx| {
            if !opens.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.refuse("It could not be opened", window, cx)
                });
            }
        })
        .detach();
    }

    fn delete_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.delete_entry(path, false, window, cx);
    }

    fn delete_folder(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.delete_entry(path, true, window, cx);
    }

    /// "Change folder": another folder in the system's dialog, for this workspace and session.
    /// Unsaved changes are asked about first: the open file may not be in the new folder.
    fn choose_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_file(window, cx, |this, window, cx| this.pick_root(window, cx));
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
        self.leave_file(window, cx, move |this, _, cx| {
            if this.workspace.as_deref() == Some(id.as_str()) {
                this.reroot(&id, None, cx);
            }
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
        ring: Option<Div>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (rel, name, dir, depth, expanded) = match row {
            Row::Note { text, depth } => {
                return div()
                    .pl(px(EDGE + *depth as f32 * IN + 8.0))
                    .pr(px(12.0))
                    .py(px(4.0))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_faint))
                    .child(*text)
                    .into_any_element();
            }
            Row::Entry { rel, name, dir, depth, open } => (rel, name, *dir, *depth, *open),
        };
        // The file that is on its way shows as open already: a server may take a while.
        let coming = self.loading.as_deref();
        let active = !dir && coming.or(open) == Some(rel.as_str());
        // A file's name begins below those of the folders beside it.
        let pad = depth as f32 * IN + 8.0 + if dir { 0.0 } else { FOLD + 4.0 };
        let (click, menu) = (rel.clone(), rel.clone());
        let chevron = dir.then(|| {
            let glyph = if expanded { icons::CHEVRON } else { icons::RIGHT };
            icons::icon(glyph, FOLD).flex_none().text_color(hsla(t.text_faint))
        });
        let glyph = if dir { icons::FOLDER } else { file_icon(name) };
        let glyph = icons::icon(glyph, tokens::ICON).flex_none().text_color(hsla(t.text_faint));
        let (colour, mark) = self.row_colour(ix, rel, dir, expanded, t);
        div()
            .id(("files-row", ix))
            .relative()
            .flex()
            .items_center()
            .gap(px(4.0))
            .h(px(ROW))
            .mx(px(EDGE))
            .pl(px(pad))
            .pr(px(8.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_MD))
            .text_color(hsla(colour))
            .whitespace_nowrap()
            .overflow_hidden()
            .when(active, |d| d.bg(hsla(t.bg_active)))
            .when(self.is_going(rel), |d| d.opacity(0.4))
            .hover(|s| s.bg(hsla(if active { t.hover_on(t.bg_active) } else { t.hover })))
            .children(chevron)
            .child(glyph)
            .child(cut_text(("files-row-name", ix), visible_name(name)).flex_1())
            .children(mark)
            .children(ring)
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

    /// The keys of the tree, while the tab itself has the keyboard.
    fn list_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.keys.focus.is_focused(window) {
            return;
        }
        if e.keystroke.key == "z" && e.keystroke.modifiers == Modifiers::secondary_key() {
            self.undo_last(window, cx);
            return cx.stop_propagation();
        }
        let key = RowKey::of(&e.keystroke);
        if self.finds(cx) {
            if key.is_some_and(|key| self.search.update(cx, |search, cx| search.list_key(key, cx)))
            {
                cx.stop_propagation();
            }
            return;
        }
        // As the system's own file manager has it.
        let deletes = match cfg!(target_os = "macos") {
            true => e.keystroke.key == "backspace" && e.keystroke.modifiers == Modifiers::command(),
            false => e.keystroke.key == "delete" && !e.keystroke.modifiers.modified(),
        };
        if key.is_none() && !deletes {
            return;
        }
        let rows = tree_rows(&self.listings, &self.expanded);
        let rows: Vec<(&String, bool, bool)> = rows.iter().filter_map(Row::entry).collect();
        let Some(at) = self.keys.place(&rows, |row, mark| row.0 == mark) else { return };
        // Up out of the tree is the field over it.
        if self.searching && at == 0 && key == Some(RowKey::Up) {
            cx.stop_propagation();
            return self.search.update(cx, |search, cx| search.focus(window, cx));
        }
        let page = f32::from(self.scroll.bounds().size.height) / ROW;
        let (rel, dir, open) = (rows[at].0.clone(), rows[at].1, rows[at].2);
        let next = (at + 1).min(rows.len() - 1);
        let Some(key) = key else {
            // The keyboard stays about where it was: on what follows, or on what is above.
            let left = |row: &&(&String, bool, bool)| moved(row.0, &rel, "").is_none();
            let to = rows[at..].iter().find(left).or_else(|| rows[..at].last());
            self.keys.mark(to.map_or(rel.clone(), |row| row.0.clone()));
            self.delete_entry(rel, dir, window, cx);
            return cx.stop_propagation();
        };
        let to = match key {
            RowKey::In if open => Some(rows[next].0.clone()),
            RowKey::Out if !open && !parent_dir(&rel).is_empty() => {
                Some(parent_dir(&rel).to_owned())
            }
            _ => key.to(Some(at), rows.len(), page as usize).map(|to| rows[to].0.clone()),
        };
        if let Some(to) = to {
            self.keys.mark(to);
            cx.notify();
            return cx.stop_propagation();
        }
        self.keys.mark(rel.clone());
        match key {
            RowKey::Open if !dir => self.open_file(rel, window, cx),
            RowKey::Open => self.toggle(&rel, cx),
            RowKey::In if dir => self.toggle(&rel, cx),
            RowKey::Out if open => self.toggle(&rel, cx),
            RowKey::Rename => self.rename_entry(rel, window, cx),
            RowKey::Menu => {
                self.row_menu(Some((rel, dir)), self.keys.menu_at(), window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_tree(&self, window: &Window, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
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
        // What was read stays while the server is on its way back.
        let off = self.off(cx);
        if let Some(off) = off.filter(|off| !off.passes() || !self.was_read()) {
            return self.render_off(&off, t, cx).into_any_element();
        }
        match self.listings.get("") {
            None if self.slow => {
                let reads = running("files-reading", "Reading\u{2026}", t, cx);
                return middle().text_size(px(tokens::UI_FONT_SM)).child(reads).into_any_element();
            }
            None => return div().into_any_element(),
            Some(None) => return note(UNREADABLE),
            Some(Some(list)) if list.entries.is_empty() => return note(EMPTY),
            Some(Some(_)) => {}
        }
        let open = self.doc.read(cx).path().map(str::to_owned);
        let rows = tree_rows(&self.listings, &self.expanded);
        let keys = self.keys.show(window).then(|| {
            let entries: Vec<_> = rows.iter().filter_map(Row::entry).collect();
            let at = self.keys.place(&entries, |row, mark| row.0 == mark)?;
            Some(entries[at].0)
        });
        let keys = keys.flatten();
        let row = |(ix, row): (usize, &Row)| {
            let here = keys.is_some() && row.entry().map(|entry| entry.0) == keys;
            let ring = here.then(|| self.keys.ring(ix, t));
            self.render_row(ix, row, open.as_deref(), ring, t, cx)
        };
        let rows: Vec<AnyElement> = rows.iter().enumerate().map(row).collect();
        ScrollArea::new("files-tree", &self.scroll).children(rows).into_any_element()
    }

    /// The folder itself was read since it shows.
    fn was_read(&self) -> bool {
        matches!(self.listings.get(""), Some(Some(_)))
    }

    /// Why the files of a server are out of reach, and what helps, as the tab Git says it.
    fn render_off(&self, off: &Off, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let path = self.root.as_ref().map(|root| root.path("")).unwrap_or_default();
        let line: SharedString = off.line().into();
        let line = match off.tip(&path) {
            Some(tip) => Tip::new("files-off", tip, line).truncate(),
            None => cut_text("files-off", line),
        };
        let line = line.max_w_full().text_color(hsla(t.text_faint));
        let button = match off.help() {
            Some(Help::Connect | Help::TryAgain) => {
                let press = cx.listener(|this, _: &Pressed, _, cx| this.connect(cx));
                Some(Button::new("files-connect", "Connect").on_press(press))
            }
            Some(Help::Cancel) => {
                let press = cx.listener(|this, _: &Pressed, _, cx| {
                    if let Some(Root::There(at)) = &this.root {
                        Servers::disconnect(&at.profile, cx);
                    }
                });
                Some(Button::new("files-cancel", "Cancel").on_press(press))
            }
            Some(Help::Trust | Help::Create) | None => None,
        };
        let button = button.map(|button| button.size(Size::Compact));
        middle().text_size(px(tokens::UI_FONT_SM)).child(line).children(button)
    }

    /// Connects the server of the folder, or only the way to its files where it is connected.
    fn connect(&mut self, cx: &mut Context<Self>) {
        let Some(Root::There(at)) = &self.root else { return };
        match servers::link(&at.profile, cx) {
            Link::On => self.reach_out(true, cx),
            _ => Servers::connect(&at.profile, cx),
        }
    }
}

/// A name for a new entry in folder `base` (`promptRelPath`); `then` gets its path from the root.
fn ask_path(
    base: &str,
    title: &str,
    placeholder: &str,
    there: bool,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(String, &mut Window, &mut App) + 'static,
) {
    let title = match base {
        "" => title.to_owned(),
        _ => format!("{title} in {}", visible_name(base)),
    };
    let opts = PromptOptions {
        title: title.into(),
        initial: SharedString::default(),
        placeholder: placeholder.into(),
        ok_label: "Create".into(),
        cancel_label: "Cancel".into(),
        validate: Some(Rc::new(move |name: &str| check_rel_path(name, there))),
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

impl SideTabView for FilesPanel {
    fn focus(&self) -> FocusHandle {
        self.keys.focus.clone()
    }

    fn doc_view(&self) -> AnyView {
        self.doc.clone().into()
    }

    fn doc_focus(&self, cx: &App) -> FocusHandle {
        self.doc.read(cx).focus(cx)
    }

    fn close_doc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_close(window, cx);
    }

    fn set_doc_at(&mut self, at: DrawnAt, cx: &mut Context<Self>) {
        self.doc.update(cx, |doc, _| doc.at = at);
    }

    fn set_context(&mut self, context: &SideContext, window: &mut Window, cx: &mut Context<Self>) {
        let came = context.shown && !self.shown;
        self.shown = context.shown;
        let (root, home) = match &context.files {
            Some(id) => self.roots(id, cx),
            None => (None, None),
        };
        // A loose tab's pane folder (#485) is named after the folder.
        let folder = || home.as_ref()?.name();
        let name = context.name.clone().or_else(folder);
        if context.files != self.workspace || root != self.root {
            self.switch(context.files.clone(), name, root, home, window, cx);
        } else {
            self.declined = None;
            self.home = home;
            // The same folder, on another branch perhaps.
            self.name = name;
            self.reach_out(false, cx);
            // The next look at a server is a while away.
            if came && self.root.as_ref().is_some_and(Root::is_there) {
                self.refresh(cx);
            }
        }
        self.watch(cx);
        self.colour(cx);
        cx.notify();
    }
}

impl Render for FilesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        // The tab over it says Files: this names whose.
        let title = match &self.name {
            Some(name) if self.workspace.is_some() => name.clone(),
            _ => "Files".to_owned(),
        };
        let this = cx.weak_entity();
        let new_file = IconButton::svg("files-new", IconKind::Header, icons::PLUS).on_press({
            let this = this.clone();
            move |_, window, cx| {
                let _ = this.update(cx, |this, cx| this.new_file(String::new(), window, cx));
            }
        });
        let refresh = IconButton::svg("files-refresh", IconKind::Header, icons::RELOAD).on_press({
            let this = this.clone();
            move |_, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.reach_out(false, cx);
                    this.changed(cx);
                    cx.notify();
                });
            }
        });
        let search = IconButton::svg("files-search", IconKind::Header, icons::SEARCH)
            .on(self.searching)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| match this.searching {
                true => this.close_search(window, cx),
                false => this.open_search("", window, cx),
            }));
        let keys = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
        let find = match keys.chord(trunkr_core::keybindings::Action::SearchFiles) {
            Some(chord) => format!("Search in files ({chord})"),
            None => "Search in files".to_owned(),
        };
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(tokens::SIDE_ROW_H + 2.0 * tokens::SPACE_XS))
            .pl(px(tokens::SPACE_MD))
            .pr(px(tokens::SPACE_XS))
            .child(
                trunkr_ui::cut_text("files-title", title)
                    .text_size(px(tokens::UI_FONT_MD))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(hsla(t.text)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(tokens::SPACE_XS))
                    .pl(px(tokens::SPACE_SM))
                    .when(self.files().is_some(), |d| {
                        d.child(Tip::new("files-search-tip", find, search)).child(Tip::new(
                            "files-new-tip",
                            "New file",
                            new_file,
                        ))
                    })
                    .child(Tip::new("files-refresh-tip", "Refresh", refresh)),
            );
        let picked = self.root.is_some() && self.root != self.home;
        let pathbar = self.root.as_ref().map(|root| {
            let path = visible_name(&root.path(""));
            let shown = match root {
                Root::Here(_) => crate::workspace::projects::shown_folder(&path),
                Root::There(_) => path.clone(),
            };
            let home = IconButton::svg("files-home", IconKind::Nav, icons::HOME)
                .on_press(cx.listener(|this, _: &Pressed, window, cx| this.reset_root(window, cx)));
            let server = match root {
                Root::There(at) => Some(servers::name(&at.profile, cx).unwrap_or_default()),
                Root::Here(_) => None,
            };
            let tip = match &server {
                Some(name) => format!("On {name}: {path}"),
                None => format!("{path}\nClick to change folder"),
            };
            let choose =
                cx.listener(|this, _: &ClickEvent, window, cx| this.choose_root(window, cx));
            let folder = div()
                .id("files-root")
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_start()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .child(shown)
                .when(server.is_none(), |d| {
                    d.cursor_pointer().hover(|s| s.text_color(hsla(t.text))).on_click(choose)
                });
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(tokens::SPACE_XS))
                .min_h(px(tokens::SPACE_XL))
                .pl(px(tokens::SPACE_MD))
                .pr(px(if picked { tokens::SPACE_XS } else { tokens::SPACE_MD }))
                .child(Tip::new("files-root-tip", tip, folder).flex_1().min_w(px(0.0)))
                .when(picked, |d| {
                    d.child(Tip::new("files-home-tip", "Back to the project's folder", home))
                })
        });
        let stale = self.off(cx).filter(|off| off.passes() && self.was_read()).map(|off| {
            let line = cut_text("files-stale", format!("Not up to date: {}", off.line()));
            let line = line.px(px(tokens::SPACE_MD)).text_color(hsla(t.warning));
            line.flex_none().text_size(px(tokens::UI_FONT_XS))
        });
        let tree = div()
            .id("files-tree-area")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(40.0))
            .py(px(4.0))
            .child(self.render_tree(window, &t, cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    this.row_menu(None, e.position, window, cx)
                }),
            );
        let is_on = self.searching && self.files().is_some();
        let tree = (!is_on || !self.finds(cx)).then_some(tree);
        let close = cx.listener(|this, _: &Pressed, _, cx| {
            this.problem.clear();
            cx.notify();
        });
        tabbing_in(div(), "", &self.keys.focus)
            .track_focus(&self.keys.focus)
            .on_key_down(cx.listener(Self::list_key))
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .children(self.problem.row("files-problem", &t, close))
            .children(pathbar)
            .children(stale)
            .children(is_on.then(|| self.search.clone()))
            .children(tree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::workspace_files::FileEntry;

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
        assert!(check_rel_path("./", false).is_err());
        // The open file follows its folder, whichever slash it was typed with.
        let open = tidy_rel_path("notes\\todo.md");
        assert_eq!(moved(&open, "notes", "done").as_deref(), Some("done/todo.md"));
        assert!(moved(&open, "notes", "").is_some());
    }

    /// Two saved workspaces, Alpha and Beta, each folder holding `a.txt`.
    pub(super) fn alpha_and_beta(cx: &mut gpui::TestAppContext) -> [tempfile::TempDir; 2] {
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        for d in &dirs {
            std::fs::write(d.path().join("a.txt"), "one\n").unwrap();
        }
        cx.update(|cx| {
            trunkr_ui::init(cx);
            let platform = trunkr_config::repair::Platform::current();
            let mut file = trunkr_config::store::ConfigFile::detached(platform);
            let workspaces = serde_json::json!([
                {"id": "wa", "name": "Alpha", "rootCwd": dirs[0].path()},
                {"id": "wb", "name": "Beta", "rootCwd": dirs[1].path()},
            ]);
            file.config.insert("workspaces".into(), workspaces);
            cx.set_global(AppConfig(file));
        });
        dirs
    }

    /// Alpha with `a.txt` open.
    fn on_alpha(panel: &Entity<FilesPanel>, cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.set_context(&at("wa", "Alpha"), window, cx);
                p.load("a.txt".into(), None, true, window, cx);
            })
        });
        // The folder and the file are read off the UI thread.
        cx.run_until_parked();
    }

    /// A panel over [`alpha_and_beta`]; it shows Alpha with `a.txt` open.
    fn two_workspaces(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<FilesPanel>, &mut gpui::VisualTestContext, [tempfile::TempDir; 2]) {
        let dirs = alpha_and_beta(cx);
        let (panel, cx) = cx.add_window_view(FilesPanel::new);
        on_alpha(&panel, cx);
        (panel, cx, dirs)
    }

    pub(super) fn at(id: &str, name: &str) -> SideContext {
        SideContext {
            shown: true,
            name: Some(name.into()),
            files: Some(id.into()),
            ..Default::default()
        }
    }

    /// The panel and its open file with their questions, and a place beside them for the keyboard.
    pub(super) struct Host {
        pub(super) panel: Entity<FilesPanel>,
        beside: FocusHandle,
        overlay: Entity<trunkr_ui::OverlayHost>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let doc = self.panel.read(cx).doc.clone();
            let beside = div().track_focus(&self.beside);
            let all = div().size_full().child(self.panel.clone()).child(doc).child(beside);
            trunkr_ui::window_root(all, &self.overlay)
        }
    }

    /// [`two_workspaces`] in such a window.
    pub(super) fn hosted(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Host>, &mut gpui::VisualTestContext, [tempfile::TempDir; 2]) {
        let dirs = alpha_and_beta(cx);
        cx.update(crate::bind_all_keys);
        let (host, cx) = cx.add_window_view(|window, cx| Host {
            panel: cx.new(|cx| FilesPanel::new(window, cx)),
            beside: cx.focus_handle(),
            overlay: trunkr_ui::OverlayHost::install(window, cx),
        });
        // The focus tells of itself only there.
        cx.update(|window, _| window.activate_window());
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        on_alpha(&panel, cx);
        (host, cx, dirs)
    }

    /// The keyboard goes into the open file, or beside the panel.
    pub(super) fn keys_to(host: &Entity<Host>, file: bool, cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            let host = host.read(cx);
            let to = if file { host.panel.read(cx).doc_focus(cx) } else { host.beside.clone() };
            window.focus(&to, cx);
        });
        settle(cx);
    }

    /// What the focus and the open file tell is heard as the window is drawn.
    pub(super) fn settle(cx: &mut gpui::VisualTestContext) {
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        }
    }

    /// The workspace shown, the open file, and how many questions are up.
    pub(super) fn stands(
        host: &Entity<Host>,
        cx: &mut gpui::VisualTestContext,
    ) -> (Option<String>, Option<String>, usize) {
        cx.update(|_, cx| {
            let host = host.read(cx);
            let panel = host.panel.read(cx);
            let file = panel.doc.read(cx).path().map(str::to_owned);
            (panel.name.clone(), file, host.overlay.read(cx).dialog_count())
        })
    }

    fn goes(host: &Entity<Host>, to: &SideContext, cx: &mut gpui::VisualTestContext) {
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        cx.update(|window, cx| panel.update(cx, |p, cx| p.set_context(to, window, cx)));
        settle(cx);
    }

    pub(super) fn some(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    /// WHEN a file of the folder in front is picked while the panel stayed in another for what is
    /// unsaved there THEN that is asked about, and the picked one opens once it is out of the way.
    #[gpui::test]
    fn a_found_file_gets_past_the_one_the_panel_stayed_for(cx: &mut gpui::TestAppContext) {
        let (host, cx, dirs) = hosted(cx);
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        std::fs::write(dirs[1].path().join("b.txt"), "two\n").unwrap();
        cx.update(|_, cx| panel.update(cx, |p, cx| p.doc.update(cx, |d, cx| d.type_text("x", cx))));
        goes(&host, &at("wb", "Beta"), cx);
        cx.simulate_keystrokes("escape");
        settle(cx);
        let open_in = |id: &str, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| panel.read(cx).open_in(id, cx))
        };
        assert_eq!(open_in("wa", cx), some("a.txt"));
        assert_eq!(open_in("wb", cx), None, "Alpha's file is none of Beta's");
        let found = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                panel.update(cx, |p, cx| p.open_found("wb", "b.txt".into(), None, None, window, cx))
            });
            settle(cx);
        };
        found(cx);
        assert_eq!(stands(&host, cx), (some("Alpha"), some("a.txt"), 1));
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert_eq!(stands(&host, cx), (some("Alpha"), some("a.txt"), 0));
        found(cx);
        // Save has the keyboard.
        cx.simulate_keystrokes("enter");
        settle(cx);
        settle(cx);
        let saved = std::fs::read_to_string(dirs[0].path().join("a.txt")).unwrap();
        assert_eq!(saved, "xone\n");
        assert_eq!(stands(&host, cx), (some("Beta"), some("b.txt"), 0));
    }

    /// The user went on to Beta and stayed with Alpha's file for what is unsaved in it. Once that
    /// is saved or closed the panel is in Beta too, but never while the keyboard is in the file.
    #[gpui::test]
    fn the_panel_moves_on_once_the_file_it_stayed_for_is_saved(cx: &mut gpui::TestAppContext) {
        let (host, cx, _dirs) = hosted(cx);
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        let save = |cx: &mut gpui::VisualTestContext| {
            let doc = cx.update(|_, cx| panel.read(cx).doc.clone());
            doc.update_in(cx, |doc, window, cx| doc.save_then(window, cx, |_, _| {}));
            settle(cx);
        };
        let (alpha, beta) = (at("wa", "Alpha"), at("wb", "Beta"));
        for (in_file, saves) in [(true, true), (false, true), (false, false)] {
            goes(&host, &alpha, cx);
            on_alpha(&panel, cx);
            keys_to(&host, in_file, cx);
            cx.update(|_, cx| {
                panel.update(cx, |p, cx| p.doc.update(cx, |d, cx| d.type_text("x", cx)))
            });
            goes(&host, &beta, cx);
            assert_eq!(stands(&host, cx), (some("Alpha"), some("a.txt"), 1));
            cx.simulate_keystrokes("escape");
            settle(cx);
            assert_eq!(stands(&host, cx), (some("Alpha"), some("a.txt"), 0));
            match saves {
                true => save(cx),
                false => cx.update(|_, cx| panel.update(cx, |p, cx| p.close_now(cx))),
            }
            if in_file {
                let still = (some("Alpha"), some("a.txt"), 0);
                assert_eq!(stands(&host, cx), still, "taken from under the user's hands");
                keys_to(&host, false, cx);
            }
            settle(cx);
            assert_eq!(stands(&host, cx), (some("Beta"), None, 0), "saved: {saves}");
        }
    }

    /// A text of the last run lies in Alpha while the user is in Beta: it opens over the panel's
    /// folder without a question about going back, and once saved the panel is in Beta again.
    #[gpui::test]
    fn a_text_from_the_last_run_opens_from_another_workspace(cx: &mut gpui::TestAppContext) {
        let (host, cx, dirs) = hosted(cx);
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| p.doc.update(cx, |d, cx| d.type_text("mine ", cx)))
        });
        let was = cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                let was = p.unsaved_text(cx).expect("nothing is unsaved");
                p.close_now(cx);
                was
            })
        });
        let beta = at("wb", "Beta");
        goes(&host, &beta, cx);
        keys_to(&host, false, cx);
        assert_eq!(stands(&host, cx), (some("Beta"), None, 0));
        let back = std::rc::Rc::new(std::cell::Cell::new(None));
        let heard = back.clone();
        cx.update(|window, cx| {
            let done: Done = Box::new(move |back, _| heard.set(Some(back.is_ok())));
            panel.update(cx, |p, cx| p.put_back(was, &beta, window, cx, done));
        });
        // Said again, as with every frame in which something of it changed.
        goes(&host, &beta, cx);
        assert_eq!(back.get(), Some(true));
        assert_eq!(stands(&host, cx), (some("Alpha"), some("a.txt"), 0));
        cx.update(|_, cx| {
            let doc = panel.read(cx).doc.read(cx);
            assert_eq!((&*doc.text(cx), doc.is_dirty()), ("mine one\n", true));
        });
        let doc = cx.update(|_, cx| panel.read(cx).doc.clone());
        doc.update_in(cx, |doc, window, cx| doc.save_then(window, cx, |_, _| {}));
        settle(cx);
        let saved = std::fs::read_to_string(dirs[0].path().join("a.txt")).unwrap();
        assert_eq!(saved, "mine one\n");
        assert_eq!(stands(&host, cx), (some("Beta"), None, 0));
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

    /// A file typed into and left for another: Save keeps the text and moves on, "Don't save"
    /// leaves the disk alone and asks no second time, Cancel stays.
    #[gpui::test]
    fn a_changed_file_is_saved_or_dropped_before_the_next_one_opens(cx: &mut gpui::TestAppContext) {
        let (panel, cx, dirs) = two_workspaces(cx);
        let file = dirs[0].path().join("a.txt");
        std::fs::write(dirs[0].path().join("b.txt"), "two\n").unwrap();
        for (choice, on_disk, shown) in [
            (Leave::Stay, "one\n", "a.txt"),
            (Leave::DontSave, "one\n", "b.txt"),
            (Leave::Save, "xone\n", "b.txt"),
        ] {
            cx.update(|window, cx| {
                panel.update(cx, |p, cx| {
                    p.close_now(cx);
                    p.load("a.txt".into(), None, true, window, cx);
                })
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                panel.update(cx, |p, cx| {
                    p.doc.update(cx, |d, cx| d.type_text("x", cx));
                    p.left_file(choice, window, cx, |p, window, cx| {
                        p.open_file("b.txt".into(), window, cx)
                    });
                })
            });
            cx.run_until_parked();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), on_disk, "{choice:?}");
            cx.update(|_, cx| {
                let p = panel.read(cx);
                assert_eq!(p.doc.read(cx).path(), Some(shown), "{choice:?}");
                assert_eq!(p.unsaved(cx).is_some(), choice == Leave::Stay, "{choice:?}");
            });
            if choice == Leave::Stay {
                let text = |window: &gpui::Window, cx: &App| {
                    panel.read(cx).doc.read(cx).focus(cx).is_focused(window)
                };
                cx.update(|window, cx| assert!(text(window, cx), "the keys do not go to the text"));
            }
        }
    }

    /// What quitting asks about: the open file, once it has unsaved changes.
    #[gpui::test]
    fn the_open_file_is_unsaved_once_typed_into(cx: &mut gpui::TestAppContext) {
        let (panel, cx, _dirs) = two_workspaces(cx);
        cx.update(|_, cx| assert_eq!(panel.read(cx).unsaved(cx), None));
        cx.update(|_, cx| panel.update(cx, |p, cx| p.doc.update(cx, |d, cx| d.type_text("x", cx))));
        cx.update(|_, cx| assert_eq!(panel.read(cx).unsaved(cx).as_deref(), Some("a.txt")));
    }

    /// A file that is not there any more leaves the one shown as it is.
    #[gpui::test]
    fn a_file_that_does_not_open_leaves_the_one_shown(cx: &mut gpui::TestAppContext) {
        let (panel, cx, _dirs) = two_workspaces(cx);
        cx.update(|window, cx| panel.update(cx, |p, cx| p.open_file("x.txt".into(), window, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(panel.read(cx).doc.read(cx).path(), Some("a.txt")));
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
                p.load("b.txt".into(), None, true, window, cx);
                p.load("c.txt".into(), None, true, window, cx);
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
            panel.update(cx, |p, cx| p.load("sub/b.txt".into(), None, true, window, cx))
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
        assert!(seen.file.is_some(), "the poll read the changed file");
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
        assert!(check_rel_path("src/notes.md", false).is_ok());
        assert!(check_rel_path("", false).is_err());
        assert!(check_rel_path("/etc/passwd", false).is_err());
        assert!(check_rel_path("\\x", false).is_err());
        assert!(check_rel_path("a/../../b", false).is_err());
        assert!(check_rel_path("..", false).is_err());
        assert!(check_rel_path("a..b/c", false).is_ok());
        assert!(check_rel_path("C:/x", false).is_err());
        assert!(check_rel_path("a|b", false).is_err());
        // A server has its own names, and one separator.
        for (path, fine) in [("a|b: c?", true), ("a/../b", false), ("/a", false), ("a\\b", false)] {
            assert_eq!(check_rel_path(path, true).is_ok(), fine, "{path}");
        }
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
