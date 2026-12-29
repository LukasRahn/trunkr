//! One side of the SFTP window: this device or a host. The host list until one is picked,
//! "Connecting…", then the folder as a table: sortable, multi-select, double-click into folders, a
//! file opens in the editor. Its menu: Open/Edit, Copy to the other side, Rename, Permissions, Copy
//! path, Delete; the empty area's: New folder, New file, Refresh, hidden files. Drag rows onto the
//! other side (or a folder row there) to copy, or files from the system onto a side to upload.
//!
//! Every disk or server operation runs off the UI thread; what the server sends is shown through
//! `visible_name` only.

use std::cell::Cell as StdCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use chrono::TimeZone;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, Entity, ExternalPaths, FocusHandle,
    Focusable, KeyBinding, MouseButton, MouseDownEvent, Pixels, Point, Render, ScrollHandle,
    SharedString, Stateful, Subscription, Task, WeakEntity, Window, actions, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::sftp::{
    Entry, HostSection, Kind, LinkTo, Selection, SortKey, can_chmod, click_select, format_size,
    host_sections, is_dir_like, is_hidden, kind_label, mode_string, move_focus, parse_octal_mode,
    prune_selection, select_all, sort_entries, visible_name,
};
use trunkr_core::ssh::SshRef;
use trunkr_sftp::fs::{MAX_LIST_ENTRIES, is_inside, name_allowed, remove_tree};
use trunkr_sftp::{Fs, Listing, LocalFs, RemoteFs, Session};
use trunkr_ui::{
    Button, ButtonVariant, IconButton, IconKind, MenuFamily, MenuItem, Pressed, Problem,
    PromptOptions, ScrollArea, TextFieldEvent, TextInput, Tip, chrome, confirm, flash_refused,
    hsla, open_menu, prompt,
};

use super::{DraggedFiles, SftpWindow};
use crate::icons::{self, icon};
use crate::ssh_exec::lease_or_no_questions;
use crate::workspace::{Message, Workspace, say_in_main};

actions!(
    sftp,
    [
        OpenRow,
        Parent,
        Refresh,
        DeleteRows,
        RenameRow,
        SelectAllRows,
        NextRow,
        PrevRow,
        NextRange,
        PrevRange
    ]
);

const CONTEXT: &str = "SftpColumn";
/// Left and right of the rows, and between the columns of the table.
const EDGE: f32 = tokens::SPACE_SM;
const GAP: f32 = tokens::SPACE_MD;
/// The least the names keep: a column that would take from it is not shown.
const NAME_MIN: f32 = 168.0;

/// The table's columns, in the order they are drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cell {
    Name,
    Modified,
    Size,
    Kind,
    Mode,
}

impl Cell {
    const ALL: [Cell; 5] = [Cell::Name, Cell::Modified, Cell::Size, Cell::Kind, Cell::Mode];

    fn label(self) -> &'static str {
        match self {
            Cell::Name => "Name",
            Cell::Modified => "Modified",
            Cell::Size => "Size",
            Cell::Kind => "Kind",
            Cell::Mode => "Permissions",
        }
    }

    fn sorts(self) -> Option<SortKey> {
        match self {
            Cell::Name => Some(SortKey::Name),
            Cell::Modified => Some(SortKey::Mtime),
            Cell::Size => Some(SortKey::Size),
            Cell::Kind => Some(SortKey::Kind),
            Cell::Mode => None,
        }
    }

    /// `None`: what the others leave.
    fn width(self) -> Option<f32> {
        match self {
            Cell::Name => None,
            Cell::Modified => Some(116.0),
            Cell::Size => Some(72.0),
            Cell::Kind => Some(80.0),
            Cell::Mode => Some(84.0),
        }
    }

    fn place(self, d: Div) -> Div {
        match self.width() {
            Some(w) => d.flex_none().w(px(w)),
            None => d.flex_1().min_w(px(0.0)),
        }
    }
}

/// The columns a table `width` px wide has room for. The kind goes first, as the icon says most of
/// it, then the permissions and the size; the names stay.
fn cells_for(width: f32) -> Vec<Cell> {
    let mut left = width - 2.0 * (EDGE + tokens::SPACE_SM) - NAME_MIN;
    let mut shown = vec![Cell::Name];
    for cell in [Cell::Modified, Cell::Size, Cell::Mode, Cell::Kind] {
        left -= GAP + cell.width().unwrap_or(0.0);
        if left < 0.0 {
            break;
        }
        shown.push(cell);
    }
    Cell::ALL.into_iter().filter(|c| shown.contains(c)).collect()
}

/// The table's keys: bound with the app's own.
pub fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![
        KeyBinding::new("enter", OpenRow, c),
        KeyBinding::new("backspace", Parent, c),
        KeyBinding::new("f5", Refresh, c),
        KeyBinding::new("delete", DeleteRows, c),
        KeyBinding::new("f2", RenameRow, c),
        KeyBinding::new("secondary-a", SelectAllRows, c),
        KeyBinding::new("down", NextRow, c),
        KeyBinding::new("up", PrevRow, c),
        KeyBinding::new("shift-down", NextRange, c),
        KeyBinding::new("shift-up", PrevRange, c),
    ]
}

/// What a menu entry does to the side it was opened on.
type RowAction = Box<dyn Fn(&mut Column, &mut Window, &mut Context<Column>)>;

/// What a side shows: this device, or an open connection.
#[derive(Clone)]
pub struct Place {
    pub fs: Arc<dyn Fs>,
    /// The same id is the same file system.
    pub id: String,
    pub label: String,
    /// The connection, for a host.
    pub session: Option<Session>,
    /// The host; `None`: this device.
    pub host: Option<SshRef>,
}

impl Place {
    pub(super) fn local() -> Place {
        Place {
            fs: Arc::new(LocalFs::default()),
            id: "local".into(),
            label: "Local".into(),
            session: None,
            host: None,
        }
    }
}

enum View {
    Hosts,
    Connecting { label: String },
    Failed { label: String, message: String, reference: SshRef },
    List,
}

pub struct Column {
    side: usize,
    /// Asks the window for something; never while this column is being updated (the window then
    /// reads the columns): see [`Column::to_window`].
    win: WeakEntity<SftpWindow>,
    /// Where ssh's questions for this side's connections go: the window's dialogs.
    ask_tx: Sender<super::Question>,
    workspace: WeakEntity<Workspace>,
    pub(super) place: Option<Place>,
    view: View,
    pub(super) path: String,
    listing: Option<Listing>,
    /// The rows as shown: filtered and sorted.
    rows: Vec<Entry>,
    sort: SortKey,
    desc: bool,
    hidden: bool,
    filter: Entity<TextInput>,
    path_field: Entity<TextInput>,
    search: Entity<TextInput>,
    sel: Selection,
    back: Vec<String>,
    /// Bumped with every listing asked for: an older one's answer is dropped.
    load_seq: u64,
    _load: Option<Task<()>>,
    _connect: Option<Task<()>>,
    /// Stops the connection being made (its ssh is killed).
    stop: Option<Arc<AtomicBool>>,
    /// What this side is connected to, for Reconnect once the connection is gone.
    connected: Option<SshRef>,
    /// The folder to show once it is connected; `None`: the home folder there.
    first: Option<String>,
    /// The hosts of `~/.ssh/config`, read when the host list shows.
    config_hosts: Vec<String>,
    /// Stops the deletes started at this side's place, all of them; `None` while none runs, and
    /// once the side shows another place (those deletes then run to their end).
    deleting: Option<Arc<AtomicBool>>,
    /// The folder asked for did not list: said until one does.
    unlisted: Problem,
    /// What the last action on this side's files failed at, said until the next one.
    problem: Problem,
    scroll: ScrollHandle,
    /// What the other side is called, while it can take a copy.
    other: Option<String>,
    /// How wide it was drawn last: which columns of the table have room.
    width: Rc<StdCell<Pixels>>,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
    #[cfg(test)]
    draws: usize,
}

fn field(placeholder: &str, cx: &mut Context<Column>) -> Entity<TextInput> {
    let placeholder: SharedString = placeholder.to_owned().into();
    cx.new(|cx| {
        let mut input = TextInput::new(false, "", cx);
        input.set_placeholder(placeholder, cx);
        input
    })
}

/// The hosts of the user's `~/.ssh/config` (never the workspace's: a view must not read the
/// workspace while drawing, it may be the one being updated).
fn read_config_hosts() -> Vec<String> {
    trunkr_config::paths::home_dir()
        .map(|home| crate::launch::config_hosts(&home))
        .unwrap_or_default()
}

/// What a delete of `entries` cannot take back.
fn delete_says(entries: impl IntoIterator<Item = Entry>) -> &'static str {
    match entries.into_iter().any(|e| e.kind == Kind::Dir) {
        true => "Folders go with everything in them. This can’t be undone.",
        false => "This can’t be undone.",
    }
}

/// A file's time as the table shows it: local, to the minute.
fn time_text(ms: Option<f64>) -> String {
    let Some(ms) = ms.filter(|m| m.is_finite()) else { return String::new() };
    match chrono::Local.timestamp_millis_opt(ms as i64).single() {
        Some(t) => t.format("%Y-%m-%d %H:%M").to_string(),
        None => String::new(),
    }
}

/// A list's empty state.
fn empty_note(text: &str, t: &ChromeTheme) -> AnyElement {
    div()
        .px(px(EDGE + tokens::SPACE_SM))
        .py(px(tokens::SPACE_MD))
        .text_size(px(tokens::UI_FONT_SM))
        .line_height(gpui::relative(1.5))
        .text_color(hsla(t.text_faint))
        .child(text.to_owned())
        .into_any_element()
}

impl Column {
    pub fn new(
        side: usize,
        win: WeakEntity<SftpWindow>,
        ask_tx: Sender<super::Question>,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = field("Filter", cx);
        let path_field = field("Path", cx);
        path_field.update(cx, |f, cx| f.set_end_shown(true, cx));
        let search = field("Search servers", cx);
        let subs = vec![
            cx.subscribe(&filter, |this, _, e: &TextFieldEvent, cx| {
                if *e == TextFieldEvent::Changed {
                    this.reshape(cx);
                }
            }),
            cx.subscribe(&path_field, |this, field, e: &TextFieldEvent, cx| {
                if *e == TextFieldEvent::Submit {
                    let typed = field.read(cx).text().trim().to_string();
                    this.navigate(typed, true, cx);
                }
            }),
            cx.subscribe(&search, |_, _, e: &TextFieldEvent, cx| {
                if *e == TextFieldEvent::Changed {
                    cx.notify();
                }
            }),
        ];
        Column {
            side,
            win,
            ask_tx,
            workspace,
            place: None,
            view: View::Hosts,
            path: String::new(),
            listing: None,
            rows: Vec::new(),
            sort: SortKey::Name,
            desc: false,
            hidden: false,
            filter,
            path_field,
            search,
            sel: Selection::default(),
            back: Vec::new(),
            load_seq: 0,
            _load: None,
            _connect: None,
            stop: None,
            connected: None,
            first: None,
            config_hosts: read_config_hosts(),
            deleting: None,
            unlisted: Problem::default(),
            problem: Problem::default(),
            scroll: ScrollHandle::new(),
            other: None,
            width: Rc::default(),
            focus: cx.focus_handle(),
            _subs: subs,
            #[cfg(test)]
            draws: 0,
        }
    }

    // ---- what it shows ------------------------------------------------------------------------

    /// This device, at its home folder (or `path`).
    pub fn show_local(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        self.drop_connection();
        let place = Place::local();
        let start = path.or_else(|| place.fs.home().ok()).unwrap_or_default();
        self.place = Some(place);
        self.view = View::List;
        self.back.clear();
        self.navigate(start, false, cx);
    }

    /// This device's OpenSSH `sftp-server` as a "host" (debug builds: check runs).
    #[cfg(debug_assertions)]
    pub fn show_test_server(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        self.drop_connection();
        let server = std::path::Path::new(r"C:\Windows\System32\OpenSSH\sftp-server.exe");
        match trunkr_sftp::connect::start(server, &[], &[]) {
            Ok(session) => {
                let home = session.realpath(".").unwrap_or_else(|_| "/".into());
                let fs = RemoteFs::with_home(session.clone(), &home);
                let label = "test-server".to_string();
                self.place = Some(Place {
                    fs: Arc::new(fs),
                    id: "ssh:test".into(),
                    label,
                    session: Some(session),
                    host: Some(SshRef::ConfigHost { host: String::new() }),
                });
                self.view = View::List;
                self.navigate(path.unwrap_or(home), false, cx);
            }
            Err(e) => {
                let reference = SshRef::ConfigHost { host: String::new() };
                self.view =
                    View::Failed { label: "test-server".into(), message: e.message, reference };
                cx.notify();
            }
        }
    }

    pub fn show_hosts(&mut self, cx: &mut Context<Self>) {
        self.drop_connection();
        self.place = None;
        self.view = View::Hosts;
        self.config_hosts = read_config_hosts();
        cx.notify();
    }

    /// Lets go of this side's connection. Not ended here: a transfer on it holds it and goes on,
    /// as when the window closes; the session ends with its last handle.
    fn drop_connection(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self._connect = None;
        // A listing still on its way belongs to the old connection.
        self.load_seq += 1;
        self._load = None;
        self.connected = None;
        // Its deletes are not this place's: their Stop would say otherwise.
        self.deleting = None;
        // Nor are its rows: a Delete would find their names on the next server.
        self.listing = None;
        self.rows.clear();
        self.sel = Selection::default();
    }

    /// Opens `host` here, in the folder it names.
    pub(crate) fn connect_to(&mut self, host: super::Host, cx: &mut Context<Self>) {
        self.connect(host.to, host.label, cx);
        self.first = host.folder;
    }

    /// Whether `host` is open here; an error says why it will not be. `None`: it is on its way.
    pub(super) fn is_on(&self, host: &SshRef) -> Option<Result<Place, String>> {
        match (&self.view, &self.place) {
            (View::Connecting { .. }, _) => None,
            (View::Failed { message, .. }, _) => Some(Err(message.clone())),
            (_, Some(place)) if place.host.as_ref() == Some(host) => Some(Ok(place.clone())),
            _ => Some(Err("not connected".into())),
        }
    }

    /// Opens `reference` here: ssh asks its questions through the window's dialogs.
    pub fn connect(&mut self, reference: SshRef, label: String, cx: &mut Context<Self>) {
        self.first = None;
        self.drop_connection();
        self.place = None;
        let Some(workspace) = self.workspace.upgrade() else { return };
        let profiles = crate::config::ssh_profiles(cx);
        let stop = Arc::new(AtomicBool::new(false));
        // Cancel on one of ssh's questions ends the connect: OpenSSH reads it as an empty
        // password and asks again, a failed login on the host each time.
        let prompter: trunkr_askpass::Prompter = {
            let (inner, stop) =
                (super::prompter_for(self.ask_tx.clone(), label.clone()), stop.clone());
            Arc::new(move |prompt: &str, hint: &str| {
                let answer = inner(prompt, hint);
                if answer.is_none() && hint != "none" {
                    stop.store(true, Ordering::Relaxed);
                }
                answer
            })
        };
        let start = workspace.read(cx).sftp_start(&reference, &profiles, prompter);
        let start = match start {
            Ok(start) => start,
            Err(message) => {
                self.view = View::Failed { label, message, reference };
                cx.notify();
                return;
            }
        };
        let label = start.label.clone();
        self.view = View::Connecting { label: label.clone() };
        cx.notify();
        self.stop = Some(stop.clone());
        // The askpass lease and the home folder too, off this thread: the lease may wait for the
        // `ssh -V` verdict, the home folder says whether the host runs Windows.
        let mut start = start;
        let opened = cx.background_executor().spawn(async move {
            // Held until the connection is made or failed, also when the connect was given up. An ssh
            // nobody can answer for fails with its reason: its question would come up on no screen.
            let lease = lease_or_no_questions(&mut start);
            let session = trunkr_sftp::connect::start_until(
                &start.program,
                &start.args,
                &start.env,
                Some(stop),
                |pid| {
                    if let Some(lease) = &lease {
                        lease.bind(pid);
                    }
                },
            )?;
            let home = session.realpath(".").unwrap_or_else(|_| "/".into());
            Ok::<_, trunkr_sftp::Error>((session, home))
        });
        self._connect = Some(cx.spawn(async move |this, cx| {
            let opened = opened.await;
            let _ = this.update(cx, |this, cx| {
                this.stop = None;
                // Cancelled meanwhile: what opened goes again.
                if !matches!(this.view, View::Connecting { .. }) {
                    if let Ok((session, _)) = opened {
                        session.disconnect();
                    }
                    return;
                }
                match opened {
                    Ok((session, home)) => {
                        let fs = RemoteFs::with_home(session.clone(), &home);
                        this.connected = Some(reference.clone());
                        this.place = Some(Place {
                            fs: Arc::new(fs),
                            // The reference, not the label: two hosts may share a name.
                            id: format!("ssh:{reference:?}"),
                            label: label.clone(),
                            session: Some(session),
                            host: Some(reference.clone()),
                        });
                        this.view = View::List;
                        this.back.clear();
                        let first = this.first.take().unwrap_or(home);
                        this.navigate(first, false, cx);
                    }
                    Err(e) => {
                        this.view =
                            View::Failed { label: label.clone(), message: e.message, reference };
                        cx.notify();
                    }
                }
            });
        }));
    }

    /// The folder `path`; `remember`: the one left is where Back goes.
    pub fn navigate(&mut self, path: String, remember: bool, cx: &mut Context<Self>) {
        let Some(place) = self.place.clone() else { return };
        self.load_seq += 1;
        let seq = self.load_seq;
        let fs = place.fs.clone();
        let target = path.clone();
        let task =
            cx.background_executor().spawn(async move { fs.list(&target, MAX_LIST_ENTRIES) });
        // Nothing of this place shows yet: what was asked for stands there, also when it does not
        // list.
        if self.listing.is_none() {
            self.path = path;
            self.show_path(cx);
        }
        let left = self.listing.as_ref().map(|l| l.path.clone());
        self._load = Some(cx.spawn(async move |this, cx| {
            let listed = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.load_seq != seq {
                    return;
                }
                match listed {
                    Ok(listing) => {
                        let same = left.as_ref() == Some(&listing.path);
                        if remember && !same {
                            this.back.extend(left.filter(|left| !left.is_empty()));
                        }
                        this.path = listing.path.clone();
                        this.listing = Some(listing);
                        this.unlisted.clear();
                        if !same {
                            // It was about the folder left.
                            this.problem.clear();
                            this.sel = Selection::default();
                            this.scroll.set_offset(Point::default());
                            this.filter.update(cx, |f, cx| f.set_text("", cx));
                        }
                        this.reshape(cx);
                        // Read again only, it leaves what is being typed there.
                        if remember || !same {
                            this.show_path(cx);
                        }
                    }
                    Err(e) => {
                        if e.kind == trunkr_sftp::ErrorKind::Disconnected {
                            this.lost(e.message, cx);
                        } else {
                            // It may name what the server sent (#921).
                            this.unlisted.set(visible_name(&e.message));
                            cx.notify();
                        }
                    }
                }
            });
        }));
    }

    /// The connection is gone: the side says so, and offers to connect again.
    fn lost(&mut self, message: String, cx: &mut Context<Self>) {
        let label = self.place.as_ref().map(|p| p.label.clone()).unwrap_or_default();
        let reference = self.connected.clone();
        self.drop_connection();
        self.place = None;
        let reference = reference.unwrap_or(SshRef::ConfigHost { host: String::new() });
        self.view = View::Failed { label, message, reference };
        cx.notify();
    }

    fn show_path(&mut self, cx: &mut Context<Self>) {
        let shown = match &self.place {
            Some(place) => {
                trunkr_core::sftp::display_path(place.fs.style(), &self.path).to_string()
            }
            None => String::new(),
        };
        self.path_field.update(cx, |f, cx| {
            f.set_text(&shown, cx);
        });
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.place.is_some() {
            self.navigate(self.path.clone(), false, cx);
        }
    }

    /// A file of location `id` did not open: said on the side that shows the location.
    pub fn not_opened(&mut self, id: &str, why: String, cx: &mut Context<Self>) {
        if self.place.as_ref().is_some_and(|p| p.id == id) {
            self.problem.set(why);
            cx.notify();
        }
    }

    /// Refreshes if this side shows folder `dir` of location `id`.
    pub fn refresh_if_showing(&mut self, id: &str, dir: &str, cx: &mut Context<Self>) {
        let showing =
            self.place.as_ref().is_some_and(|p| p.id == id && p.fs.normalize(dir) == self.path);
        if showing {
            self.refresh(cx);
        }
    }

    /// The rows from the listing: hidden ones out unless asked for, the filter, the sort.
    fn reshape(&mut self, cx: &mut Context<Self>) {
        let filter = self.filter.read(cx).text().trim().to_lowercase();
        let entries: Vec<Entry> = self
            .listing
            .iter()
            .flat_map(|l| l.entries.iter())
            .filter(|e| self.hidden || !is_hidden(&e.name))
            .filter(|e| filter.is_empty() || e.name.to_lowercase().contains(&filter))
            .cloned()
            .collect();
        self.rows = sort_entries(&entries, self.sort, self.desc);
        self.sel = prune_selection(&self.order(), &self.sel);
        cx.notify();
    }

    fn order(&self) -> Vec<String> {
        self.rows.iter().map(|e| e.name.clone()).collect()
    }

    pub fn can_receive(&self) -> bool {
        matches!(self.view, View::List) && self.place.is_some() && !self.at_drive_list()
    }

    /// The other side is `other` now, or takes no copy.
    pub fn set_other(&mut self, other: Option<String>, cx: &mut Context<Self>) {
        if self.other != other {
            self.other = other;
            cx.notify();
        }
    }

    fn at_drive_list(&self) -> bool {
        self.place.as_ref().is_some_and(|p| p.fs.windows() && !p.fs.remote())
            && self.path.is_empty()
    }

    fn join(&self, name: &str) -> Option<String> {
        Some(self.place.as_ref()?.fs.join(&self.path, name))
    }

    fn selected_paths(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter(|e| self.sel.selected.contains(&e.name))
            .filter_map(|e| self.join(&e.name))
            .collect()
    }

    /// Runs `f` on the window once this column's update is over: the window reads the columns,
    /// and reading one that is being updated panics. (`Window::defer`: `Context::defer_in` would
    /// run it inside this column's update again.)
    fn to_window(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut SftpWindow, &mut Window, &mut Context<SftpWindow>) + 'static,
    ) {
        let win = self.win.clone();
        window.defer(cx, move |window, cx| {
            let _ = win.update(cx, |w, cx| f(w, window, cx));
        });
    }

    // ---- acting on rows -----------------------------------------------------------------------

    fn open_entry(&mut self, e: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.join(&e.name) else { return };
        if is_dir_like(e) {
            self.navigate(path, true, cx);
        } else if e.kind == Kind::File || e.link_to == Some(LinkTo::File) {
            self.edit(path, window, cx);
        }
    }

    fn edit(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(place) = self.place.clone() else { return };
        self.to_window(window, cx, move |w, window, cx| w.open_editor(place, path, window, cx));
    }

    fn go_up(&mut self, cx: &mut Context<Self>) {
        let Some(place) = &self.place else { return };
        let up = place.fs.parent(&self.path);
        if up != self.path {
            self.navigate(up, true, cx);
        }
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.back.pop() {
            self.navigate(prev, false, cx);
        }
    }

    /// Runs `op` on this side's file system off the UI thread; a failure is said under
    /// the path, or as a message where this side has left that place or closed meanwhile. The
    /// folder is read again either way.
    fn run(
        &mut self,
        cx: &mut Context<Self>,
        op: impl FnOnce(&dyn Fs) -> trunkr_sftp::Result<()> + Send + 'static,
    ) {
        let Some(place) = self.place.clone() else { return };
        self.problem.clear();
        cx.notify();
        let id = place.id.clone();
        let task = cx.background_executor().spawn(async move { op(place.fs.as_ref()) });
        cx.spawn(async move |this, cx| {
            let why = task.await.err().map(|e| visible_name(&e.message));
            let here = this.update(cx, |this, cx| {
                let here = this.place.as_ref().is_some_and(|p| p.id == id);
                if let Some(why) = why.clone().filter(|_| here) {
                    this.problem.set(why);
                }
                // The last delete is over: an op lets go of its Stop when it returns.
                if this.deleting.as_ref().is_some_and(|stop| Arc::strong_count(stop) == 1) {
                    this.deleting = None;
                }
                this.refresh(cx);
                here
            });
            if let Some(why) = why.filter(|_| !here.unwrap_or_default()) {
                cx.update(|cx| say_in_main(cx, Message::failed(trunkr_core::sftp::NAME, why)));
            }
        })
        .detach();
    }

    /// The place this side shows, for a question about it ([`Self::still_at`]).
    fn at(&self) -> Option<String> {
        self.place.as_ref().map(|p| p.id.clone())
    }

    /// Whether this side still shows `asked`, the place a question was about, once it is answered:
    /// the main window can take it to another server under the question, where the same path is
    /// somebody else's file. One that shows it no more says so.
    fn still_at(&self, asked: &Option<String>, window: &Window, cx: &mut App) -> bool {
        let still = self.at() == *asked;
        if !still {
            flash_refused(window, cx, "This side shows another place by now");
        }
        still
    }

    fn new_item(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_receive() {
            return;
        }
        let this = cx.weak_entity();
        let (at, dir) = (self.at(), self.path.clone());
        let rule = {
            let place = self.place.clone();
            move |name: &str| -> Result<(), SharedString> {
                let ok = place.as_ref().is_some_and(|p| name_allowed(p.fs.as_ref(), name));
                if ok { Ok(()) } else { Err("Not a name this side can hold".into()) }
            }
        };
        let opts = PromptOptions {
            title: if folder { "New folder" } else { "New file" }.into(),
            initial: SharedString::default(),
            placeholder: "Name".into(),
            ok_label: "Create".into(),
            cancel_label: "Cancel".into(),
            validate: Some(std::rc::Rc::new(rule)),
        };
        prompt(window, cx, opts, move |name, window, cx| {
            let Some(name) = name else { return };
            let _ = this.update(cx, |this, cx| {
                if this.still_at(&at, window, cx) {
                    this.run(cx, move |fs| {
                        let path = fs.join(&dir, &name);
                        if folder { fs.mkdir(&path) } else { fs.create_file(&path) }
                    });
                }
            });
        });
    }

    fn rename(&mut self, e: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.join(&e.name) else { return };
        let this = cx.weak_entity();
        let (at, dir) = (self.at(), self.path.clone());
        let (place, old) = (self.place.clone(), e.name.clone());
        let rule = move |name: &str| -> Result<(), SharedString> {
            if name == old {
                return Err("Enter a different name".into());
            }
            let ok = place.as_ref().is_some_and(|p| name_allowed(p.fs.as_ref(), name));
            if ok { Ok(()) } else { Err("Not a name this side can hold".into()) }
        };
        let opts = PromptOptions {
            title: "Rename".into(),
            initial: e.name.clone().into(),
            placeholder: SharedString::default(),
            ok_label: "Rename".into(),
            cancel_label: "Cancel".into(),
            validate: Some(std::rc::Rc::new(rule)),
        };
        prompt(window, cx, opts, move |name, window, cx| {
            let Some(name) = name else { return };
            let _ = this.update(cx, |this, cx| {
                if this.still_at(&at, window, cx) {
                    this.run(cx, move |fs| fs.rename(&from, &fs.join(&dir, &name)));
                }
            });
        });
    }

    fn chmod(&mut self, e: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(path), Some(mode)) = (self.join(&e.name), e.mode.filter(|_| can_chmod(e))) else {
            return;
        };
        let (this, at) = (cx.weak_entity(), self.at());
        let rule = |s: &str| -> Result<(), SharedString> {
            match parse_octal_mode(s) {
                Some(_) => Ok(()),
                None => Err("Octal, like 644 or 0755".into()),
            }
        };
        let opts = PromptOptions {
            title: format!("Permissions of {}", visible_name(&e.name)).into(),
            initial: format!("{:o}", mode & 0o7777).into(),
            placeholder: SharedString::default(),
            ok_label: "Set".into(),
            cancel_label: "Cancel".into(),
            validate: Some(std::rc::Rc::new(rule)),
        };
        prompt(window, cx, opts, move |text, window, cx| {
            let Some(mode) = text.as_deref().and_then(parse_octal_mode) else { return };
            let _ = this.update(cx, |this, cx| {
                if this.still_at(&at, window, cx) {
                    this.run(cx, move |fs| fs.chmod(&path, mode));
                }
            });
        });
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        let what = match paths.len() {
            1 => format!(
                "“{}”",
                visible_name(
                    &self.place.as_ref().map(|p| p.fs.basename(&paths[0])).unwrap_or_default()
                )
            ),
            n => format!("{n} items"),
        };
        let (this, at) = (cx.weak_entity(), self.at());
        let title = format!("Delete {what}?");
        let selected = self.rows.iter().filter(|e| self.sel.selected.contains(&e.name));
        let body = delete_says(selected.cloned());
        confirm(window, cx, title, body, "Delete", "Cancel", move |yes, window, cx| {
            if yes {
                let _ = this.update(cx, |this, cx| {
                    if this.still_at(&at, window, cx) {
                        this.remove(paths, cx);
                    }
                });
            }
        });
    }

    /// Deletes `paths` (folders with everything in them) until the foot's Stop.
    fn remove(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        if self.place.is_none() {
            return;
        }
        // One Stop for every delete running here; one already stopped is not joined.
        if self.deleting.as_ref().is_none_or(|stop| stop.load(Ordering::Relaxed)) {
            self.deleting = Some(Arc::default());
        }
        let stop = self.deleting.clone().unwrap_or_default();
        cx.notify();
        self.run(cx, move |fs| {
            let stopped = || stop.load(Ordering::Relaxed);
            paths.iter().try_for_each(|p| remove_tree(fs, p, &stopped))
        });
    }

    fn stop_deletes(&mut self, cx: &mut Context<Self>) {
        if let Some(stop) = &self.deleting {
            stop.store(true, Ordering::Relaxed);
        }
        cx.notify();
    }

    fn copy_paths(&self, paths: Vec<String>, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(paths.join("\n")));
    }

    /// Copies the selection to the other side's folder.
    fn copy_to_other(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sources = self.selected_paths();
        if sources.is_empty() {
            return;
        }
        let side = self.side;
        self.to_window(window, cx, move |w, window, cx| {
            w.copy_across(side, sources, None, window, cx)
        });
    }

    // ---- menus --------------------------------------------------------------------------------

    fn row_menu(
        &mut self,
        e: Entry,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sel.selected.contains(&e.name) {
            self.sel = click_select(&self.order(), &self.sel, &e.name, false, false);
            cx.notify();
        }
        let many = self.sel.selected.len() > 1;
        let this = cx.weak_entity();
        let act = |f: RowAction| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |c, cx| f(c, window, cx));
            }
        };
        let other = self.win.upgrade().map(|w| w.read(cx).other_label(self.side, cx));
        let mut items = Vec::new();
        if !many && is_dir_like(&e) {
            let e2 = e.clone();
            items.push(
                MenuItem::item("Open", act(Box::new(move |c, w, cx| c.open_entry(&e2, w, cx))))
                    .icon(icons::FOLDER),
            );
        } else if !many && (e.kind == Kind::File || e.link_to == Some(LinkTo::File)) {
            let e2 = e.clone();
            items.push(
                MenuItem::item("Edit", act(Box::new(move |c, w, cx| c.open_entry(&e2, w, cx))))
                    .icon(icons::FILE),
            );
        }
        if let Some(other) = other.flatten() {
            let label = format!("Copy to {other}");
            let copy = MenuItem::item(label, act(Box::new(|c, w, cx| c.copy_to_other(w, cx))));
            items.push(copy.icon(icons::FORWARD));
        }
        if !many {
            items.push(MenuItem::Separator);
            let e2 = e.clone();
            items.push(
                MenuItem::item("Rename…", act(Box::new(move |c, w, cx| c.rename(&e2, w, cx))))
                    .icon(icons::PENCIL),
            );
            if can_chmod(&e) {
                let e3 = e.clone();
                items.push(
                    MenuItem::item(
                        "Permissions…",
                        act(Box::new(move |c, w, cx| c.chmod(&e3, w, cx))),
                    )
                    .icon(icons::LOCK),
                );
            }
        }
        let label = if many { "Copy paths" } else { "Copy path" };
        items.push(
            MenuItem::item(label, act(Box::new(|c, _, cx| c.copy_paths(c.selected_paths(), cx))))
                .icon(icons::COPY),
        );
        items.push(MenuItem::Separator);
        // It asks first.
        let label = if many {
            format!("Delete {} items\u{2026}", self.sel.selected.len())
        } else {
            "Delete\u{2026}".into()
        };
        let delete = MenuItem::item(label, act(Box::new(|c, w, cx| c.delete(w, cx))));
        items.push(delete.icon(icons::TRASH).danger());
        open_menu(window, cx, MenuFamily::Context, at, items);
    }

    fn background_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.view, View::List) {
            return;
        }
        self.sel = Selection::default();
        cx.notify();
        let this = cx.weak_entity();
        let act = |f: RowAction| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |c, cx| f(c, window, cx));
            }
        };
        let receive = self.can_receive();
        let mut folder =
            MenuItem::item("New folder…", act(Box::new(|c, w, cx| c.new_item(true, w, cx))))
                .icon(icons::FOLDER_NEW);
        let mut file =
            MenuItem::item("New file…", act(Box::new(|c, w, cx| c.new_item(false, w, cx))))
                .icon(icons::FILE);
        if !receive {
            folder = folder.disabled();
            file = file.disabled();
        }
        // New file first, as in the Files panel; Show hidden files a ✓ switch (#583).
        let items = vec![
            file,
            folder,
            MenuItem::Separator,
            MenuItem::item("Refresh", act(Box::new(|c, _, cx| c.refresh(cx)))).icon(icons::RELOAD),
            MenuItem::item("Show hidden files", act(Box::new(|c, _, cx| c.toggle_hidden(cx))))
                .icon(icons::EYE)
                .current(self.hidden),
            MenuItem::item(
                "Copy folder path",
                act(Box::new(|c, _, cx| c.copy_paths(vec![c.path.clone()], cx))),
            )
            .icon(icons::COPY),
        ];
        open_menu(window, cx, MenuFamily::Context, at, items);
    }

    fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        self.hidden = !self.hidden;
        self.reshape(cx);
    }

    fn source_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let local = {
            let this = this.clone();
            move |_: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |c, cx| c.show_local(None, cx));
            }
        };
        let hosts = {
            let this = this.clone();
            move |_: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |c, cx| c.show_hosts(cx));
            }
        };
        let mut items = vec![
            MenuItem::item("Local files", local).icon(icons::DEVICES),
            MenuItem::item("Choose a server…", hosts).icon(icons::SERVER),
        ];
        if self.place.as_ref().is_some_and(|p| p.session.is_some()) {
            let disconnect = move |_: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |c, cx| c.show_hosts(cx));
            };
            items.push(MenuItem::Separator);
            items.push(MenuItem::item("Disconnect", disconnect).icon(icons::PLUG));
        }
        trunkr_ui::open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    // ---- keys and clicks ----------------------------------------------------------------------

    fn click_row(
        &mut self,
        e: &Entry,
        ev: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        if ev.click_count() >= 2 {
            self.open_entry(e, window, cx);
            return;
        }
        let m = ev.modifiers();
        self.sel = click_select(&self.order(), &self.sel, &e.name, m.secondary(), m.shift);
        cx.notify();
    }

    fn step(&mut self, delta: isize, range: bool, cx: &mut Context<Self>) {
        self.sel = move_focus(&self.order(), &self.sel, delta, range);
        if let Some(i) =
            self.sel.focus.as_ref().and_then(|f| self.rows.iter().position(|e| &e.name == f))
        {
            self.scroll.scroll_to_item(i);
        }
        cx.notify();
    }

    fn focused_entry(&self) -> Option<Entry> {
        let focus = self.sel.focus.as_ref()?;
        self.rows.iter().find(|e| &e.name == focus).cloned()
    }

    fn sort_by(&mut self, key: SortKey, cx: &mut Context<Self>) {
        if self.sort == key {
            self.desc = !self.desc;
        } else {
            self.sort = key;
            self.desc = false;
        }
        self.reshape(cx);
    }

    // ---- drops --------------------------------------------------------------------------------

    /// Rows from the other side let go here: copied into `dir` (this folder, or a folder row).
    fn drop_rows(
        &mut self,
        d: &DraggedFiles,
        dir: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_receive() {
            return;
        }
        if d.side == self.side {
            // Onto a folder row of this side: moved there.
            if let Some(dir) = dir {
                self.move_into(d.paths.to_vec(), dir, cx);
            }
            return;
        }
        let side = d.side;
        let paths = d.paths.to_vec();
        self.to_window(window, cx, move |w, window, cx| {
            w.copy_across(side, paths, dir, window, cx)
        });
    }

    /// Rows of this side dropped on folder `dir`: renamed into it, a taken name refused (the
    /// file system's rename never replaces), the folder itself and its own parents left out.
    fn move_into(&mut self, paths: Vec<String>, dir: String, cx: &mut Context<Self>) {
        self.run(cx, move |fs| {
            for path in &paths {
                let to = fs.join(&dir, &fs.basename(path));
                if is_inside(fs, &dir, path, true) || fs.normalize(&to) == fs.normalize(path) {
                    continue;
                }
                fs.rename(path, &to)?;
            }
            Ok(())
        });
    }

    /// Files from the system: uploaded into `dir` (this folder, or a folder row).
    fn drop_external(
        &mut self,
        paths: &ExternalPaths,
        dir: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_receive() {
            return;
        }
        let sources: Vec<String> =
            paths.paths().iter().map(|p: &PathBuf| p.to_string_lossy().into_owned()).collect();
        let to = self.side;
        let path = dir.unwrap_or_else(|| self.path.clone());
        self.to_window(window, cx, move |w, window, cx| {
            w.copy_from_disk(sources, to, path, window, cx)
        });
    }

    // ---- drawing ------------------------------------------------------------------------------

    /// What this side shows, and what acts on its whole folder.
    fn render_top(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let label = match (&self.place, &self.view) {
            (Some(p), _) => p.label.clone(),
            (None, View::Connecting { label } | View::Failed { label, .. }) => label.clone(),
            _ => "Choose a server".into(),
        };
        let mark = match &self.place {
            Some(p) if p.session.is_none() => icons::FOLDER,
            _ => icons::SERVER,
        };
        let chip = div()
            .id(("sftp-source", self.side))
            .relative()
            .child(trunkr_ui::menu_anchor(trunkr_ui::Align::Left))
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .min_w(px(0.0))
            .h(px(tokens::SIDE_ROW_H))
            .px(px(tokens::SPACE_SM))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_MD))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(hsla(t.text))
            .hover(|s| s.bg(hsla(t.hover)))
            .child(icon(mark, tokens::ICON).text_color(hsla(t.text_dim)))
            // A long host name ends in "…".
            .child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label.clone()),
            )
            .child(icon(icons::CHEVRON, 14.0).text_color(hsla(t.text_faint)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    this.source_menu(e.position, window, cx)
                }),
            );
        // The tip leads with the name, which a narrow column cuts.
        let tip = format!("{label}\nChoose what this side shows");
        let chip = Tip::new(("sftp-source-tip", self.side), tip, chip).min_w(px(0.0));
        let tools = matches!(self.view, View::List).then(|| {
            let hidden_tip = if self.hidden { "Hide hidden files" } else { "Show hidden files" };
            let new = self.tool("sftp-new", icons::FOLDER_NEW).on_press(
                cx.listener(|this, _: &Pressed, window, cx| this.new_item(true, window, cx)),
            );
            let hidden = self
                .tool("sftp-hidden", icons::EYE)
                .on(self.hidden)
                .on_press(cx.listener(|this, _: &Pressed, _, cx| this.toggle_hidden(cx)));
            let refresh = self
                .tool("sftp-refresh", icons::RELOAD)
                .on_press(cx.listener(|this, _: &Pressed, _, cx| this.refresh(cx)));
            [
                Tip::new(("sftp-new-tip", self.side), "New folder", new),
                Tip::new(("sftp-hidden-tip", self.side), hidden_tip, hidden),
                Tip::new(("sftp-refresh-tip", self.side), "Refresh (F5)", refresh),
            ]
        });
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .h(px(tokens::ROW_H_TWO))
            .px(px(tokens::SPACE_SM))
            .child(chip)
            .child(div().flex_1())
            .children(tools.into_iter().flatten())
    }

    fn tool(&self, id: &'static str, icon: &'static [u8]) -> IconButton {
        IconButton::svg((id, self.side), IconKind::Header, icon)
    }

    /// The way back and up, the path to type one into, and the filter.
    fn render_nav(&self, t: &ChromeTheme, window: &Window, cx: &mut Context<Self>) -> Div {
        let field = |input: &Entity<TextInput>| {
            trunkr_ui::input_box(input, input.read(cx).is_focused(window), t)
        };
        let path = field(&self.path_field).flex_1().min_w(px(56.0));
        let filter = field(&self.filter).flex_none().w(px(match f32::from(self.width.get()) {
            ..260.0 => 64.0,
            ..380.0 => 88.0,
            _ => 150.0,
        }));
        let back = self
            .tool("sftp-back", icons::BACK)
            .on_press(cx.listener(|this, _: &Pressed, _, cx| this.go_back(cx)));
        let up = self
            .tool("sftp-up", icons::UP)
            .on_press(cx.listener(|this, _: &Pressed, _, cx| this.go_up(cx)));
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .px(px(tokens::SPACE_SM))
            .pb(px(tokens::SPACE_SM))
            .child(Tip::new(("sftp-back-tip", self.side), "Back", back))
            .child(Tip::new(("sftp-up-tip", self.side), "Up one folder (Backspace)", up))
            .child(path.ml(px(tokens::SPACE_XS)))
            .child(filter.ml(px(tokens::SPACE_XS)))
    }

    /// Under the path: the folder that did not list, else the action that failed.
    fn render_problem(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let shown = if self.unlisted.is_set() { &self.unlisted } else { &self.problem };
        let id = if self.side == 0 { "sftp-problem-left" } else { "sftp-problem-right" };
        let clear = cx.listener(|this, _: &Pressed, _, cx| {
            this.unlisted.clear();
            this.problem.clear();
            cx.notify();
        });
        shown.row(id, t, clear)
    }

    /// What a column is headed with: a click sorts by it, another turns the order round.
    fn header_cell(&self, cell: Cell, t: &ChromeTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let label = cell.label();
        let key = cell.sorts();
        let arrow = key.is_some_and(|k| k == self.sort).then(|| {
            let icon = icon(if self.desc { icons::CHEVRON } else { icons::CHEVRON_UP }, 12.0);
            icon.text_color(hsla(t.text_dim))
        });
        let head = cell
            .place(div())
            .id(SharedString::from(format!("sftp-h-{label}-{}", self.side)))
            .debug_selector({
                let side = self.side;
                move || format!("sftp-h-{label}-{side}")
            })
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .whitespace_nowrap()
            .child(label)
            .children(arrow);
        match key {
            Some(k) => head
                .cursor_pointer()
                .hover(|s| s.text_color(hsla(t.text)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.sort_by(k, cx))),
            None => head,
        }
    }

    /// `active`: this side has the keyboard, which its selection shows (`.sf-view:focus-within`).
    fn render_table(&self, active: bool, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let cells = cells_for(f32::from(self.width.get()));
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(GAP))
            .h(px(tokens::ROW_H))
            .px(px(EDGE + tokens::SPACE_SM))
            .children(cells.iter().map(|&cell| self.header_cell(cell, t, cx)));
        let picked: Arc<[String]> = self.selected_paths().into();
        let rows: Vec<AnyElement> = self
            .rows
            .iter()
            .enumerate()
            .map(|(ix, e)| self.render_row(ix, e, &picked, active, &cells, t, cx))
            .collect();
        let side = self.side;
        let body =
            div()
                .id(("sftp-body", side))
                .flex_1()
                .min_h(px(0.0))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, e: &MouseDownEvent, window, cx| {
                        this.background_menu(e.position, window, cx)
                    }),
                )
                .drag_over::<DraggedFiles>(move |s, d, _, cx| {
                    if d.side != side { s.bg(hsla(chrome(cx).hover)) } else { s }
                })
                .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                .on_drop(cx.listener(|this, d: &DraggedFiles, window, cx| {
                    this.drop_rows(d, None, window, cx)
                }))
                .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    this.drop_external(paths, None, window, cx)
                }))
                .child(
                    ScrollArea::new(("sftp-rows", side), &self.scroll)
                        .children(rows)
                        .children(self.empty_note(t)),
                );
        // Narrower than its columns (a pane of the main window, #940): cut at its edge, the name kept.
        let table = div().flex().flex_col().flex_1().min_h(px(0.0)).overflow_hidden();
        table.child(header).child(body).into_any_element()
    }

    /// Why the table has no rows: an empty folder, or the filter and hidden files hide them all.
    fn empty_note(&self, t: &ChromeTheme) -> Option<AnyElement> {
        let listing = self.listing.as_ref().filter(|_| self.rows.is_empty())?;
        let text = if listing.entries.is_empty() {
            "This folder is empty"
        } else {
            "Nothing matches. Hidden files are off, or the filter hides them."
        };
        Some(empty_note(text, t))
    }

    #[allow(clippy::too_many_arguments)]
    fn render_row(
        &self,
        ix: usize,
        e: &Entry,
        picked: &Arc<[String]>,
        active: bool,
        cells: &[Cell],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.sel.selected.contains(&e.name);
        let focused = self.sel.focus.as_ref() == Some(&e.name);
        let dir = is_dir_like(e);
        let name = visible_name(&e.name);
        let glyph = match (e.kind, e.link_to) {
            (Kind::Dir, _) | (Kind::Link, Some(LinkTo::Dir)) => icons::FOLDER,
            (Kind::Link, _) => icons::LINK,
            _ => icons::FILE,
        };
        let size = if dir { String::new() } else { format_size(e.size as f64) };
        let (click, menu, drop_entry) = (e.clone(), e.clone(), e.clone());
        let disk_entry = e.clone();
        let drag = DraggedFiles {
            side: self.side,
            paths: if selected { picked.clone() } else { self.join(&e.name).into_iter().collect() },
            label: if selected && self.sel.selected.len() > 1 {
                format!("{} items", self.sel.selected.len())
            } else {
                name.clone()
            },
        };
        let side = self.side;
        let dim = |text: String| div().text_color(hsla(t.text_dim)).child(text);
        let cells: Vec<Div> = cells
            .iter()
            .map(|&cell| {
                let body = match cell {
                    Cell::Name => div()
                        .flex()
                        .items_center()
                        .gap(px(tokens::SPACE_SM))
                        .child(icon(glyph, tokens::ICON).text_color(hsla(t.text_dim)))
                        .child(trunkr_ui::cut_text(
                            ("sftp-row-name", side * 1_000_000 + ix),
                            name.clone(),
                        )),
                    Cell::Modified => dim(time_text(e.mtime_ms)),
                    Cell::Size => dim(size.clone()),
                    Cell::Kind => dim(kind_label(e).to_string()),
                    Cell::Mode => {
                        dim(mode_string(e.mode, e.kind)).font_family(trunkr_ui::term_font())
                    }
                };
                cell.place(body).overflow_hidden().whitespace_nowrap()
            })
            .collect();
        let selected_bg = if active { t.button_hover() } else { t.bg_active };
        // Which row the arrows go on from, where the selection does not say it.
        let marked = focused && active && !(selected && self.sel.selected.len() == 1);
        div()
            .id(("sftp-row", side * 1_000_000 + ix))
            .flex()
            .items_center()
            .gap(px(GAP))
            .h(px(tokens::MENU_ROW_H))
            .mx(px(EDGE))
            .px(px(tokens::SPACE_SM))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(if e.link_to == Some(LinkTo::Broken) { t.text_faint } else { t.text }))
            // The side with the keyboard has the brighter selection: the one place that says where
            // Delete, F2 and the arrows go.
            .when(selected, |d| d.bg(hsla(selected_bg)))
            .when(!selected, |d| d.hover(|s| s.bg(hsla(t.hover))))
            // Inset, not a border: the row's content stays where it was.
            .when(marked, |d| {
                d.shadow(vec![gpui::BoxShadow {
                    color: hsla(t.ring()),
                    offset: gpui::point(px(0.0), px(0.0)),
                    blur_radius: px(0.0),
                    spread_radius: px(1.0),
                    inset: true,
                }])
            })
            .children(cells)
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.click_row(&click, ev, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.row_menu(menu.clone(), ev.position, window, cx);
                }),
            )
            .on_drag(drag, |d, grab, _, cx| trunkr_ui::drag_chip(d.clone(), grab, cx))
            .when(dir, |d| {
                d.drag_over::<DraggedFiles>(|s, _, _, cx| s.bg(hsla(chrome(cx).bg_active)))
                    .on_drop(cx.listener(move |this, d: &DraggedFiles, window, cx| {
                        cx.stop_propagation();
                        let dir = this.join(&drop_entry.name);
                        this.drop_rows(d, dir, window, cx);
                    }))
                    .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                        cx.stop_propagation();
                        let dir = this.join(&disk_entry.name);
                        this.drop_external(paths, dir, window, cx);
                    }))
            })
            .into_any_element()
    }

    fn render_hosts(&self, t: &ChromeTheme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let query = self.search.read(cx).text().to_string();
        let profiles = crate::config::list(cx, "sshProfiles");
        let groups = crate::config::list(cx, "sshGroups");
        let sections: Vec<HostSection> =
            host_sections(&profiles, &groups, &self.config_hosts, &query);
        let empty = if profiles.is_empty() && self.config_hosts.is_empty() {
            Some("No servers yet. Add one in Settings › Servers, or a Host in ~/.ssh/config.")
        } else if sections.is_empty() && !query.trim().is_empty() {
            Some("No server matches.")
        } else {
            None
        };
        let mut list: Vec<AnyElement> = Vec::new();
        list.push(self.host_row(
            "local",
            icons::FOLDER,
            "Local files",
            trunkr_core::here!(Begin),
            t,
            cx,
            |c, _, cx| c.show_local(None, cx),
        ));
        for section in sections {
            list.push(
                div()
                    .px(px(EDGE + tokens::SPACE_SM))
                    .pt(px(tokens::SPACE_LG))
                    .pb(px(tokens::SPACE_XS))
                    .text_size(px(tokens::UI_FONT_XS))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(hsla(t.text_dim))
                    .child(section.title.clone())
                    .into_any_element(),
            );
            for item in section.items {
                let (reference, label) = (item.reference.clone(), item.name.clone());
                let key = format!("h-{}", item.key);
                let connect = move |c: &mut Column, _: &mut Window, cx: &mut Context<Column>| {
                    c.connect(reference.clone(), label.clone(), cx)
                };
                let (name, detail) = (&item.name, &item.detail);
                list.push(self.host_row(&key, icons::SERVER, name, detail, t, cx, connect));
            }
        }
        list.extend(empty.map(|text| empty_note(text, t)));
        let search = trunkr_ui::input_box(&self.search, self.search.read(cx).is_focused(window), t);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .child(search.flex_none().mx(px(tokens::SPACE_SM)).mb(px(tokens::SPACE_SM)))
            .child(ScrollArea::new(("sftp-hosts", self.side), &self.scroll).children(list))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn host_row(
        &self,
        key: &str,
        mark: &'static [u8],
        name: &str,
        detail: &str,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
        on: impl Fn(&mut Column, &mut Window, &mut Context<Column>) + 'static,
    ) -> AnyElement {
        let id = gpui::ElementId::from(SharedString::from(format!("sftp-{key}-{}", self.side)));
        let line = |part: &'static str, text: &str| {
            trunkr_ui::cut_text((id.clone(), part), text.to_owned()).flex_initial()
        };
        div()
            .id(id.clone())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::SIDE_ROW_H))
            .mx(px(EDGE))
            .px(px(tokens::SPACE_SM))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.hover)))
            .child(icon(mark, tokens::ICON).text_color(hsla(t.text_dim)))
            .child(line("name", name).text_size(px(tokens::UI_FONT_MD)).text_color(hsla(t.text)))
            .child(
                line("detail", detail)
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint)),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| on(this, window, cx)))
            .into_any_element()
    }

    /// While it connects, and why it did not: in the middle, with the way on under it.
    fn render_message(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let button = |id: &'static str, label: &'static str| Button::new((id, self.side), label);
        let hosts = cx.listener(|this, _: &Pressed, _, cx| this.show_hosts(cx));
        let line = div().max_w_full().text_center().line_height(gpui::relative(1.5));
        let (line, actions) = match &self.view {
            View::Connecting { label } => (
                line.flex()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .child(trunkr_ui::motion::spinner(
                        "sftp-connecting",
                        tokens::ICON,
                        hsla(t.text_dim),
                        cx,
                    ))
                    .child(format!("Connecting to {label}\u{2026}")),
                vec![button("sftp-cancel", "Cancel").on_press(hosts)],
            ),
            View::Failed { label, message, reference } => {
                // The head above says which server. Red is for what went wrong, not for a "no".
                let stopped = message == "Cancelled";
                let line =
                    line.when(!stopped, |d| d.text_color(hsla(t.danger))).child(message.clone());
                // The check run's server is no host to try again.
                let again = !matches!(reference, SshRef::ConfigHost { host } if host.is_empty());
                let actions = if again {
                    let (reference, label) = (reference.clone(), label.clone());
                    let retry = cx.listener(move |this, _: &Pressed, _, cx| {
                        this.connect(reference.clone(), label.clone(), cx)
                    });
                    vec![
                        button("sftp-retry", "Reconnect").on_press(retry),
                        button("sftp-other", "Choose another server")
                            .variant(ButtonVariant::Ghost)
                            .on_press(hosts),
                    ]
                } else {
                    vec![button("sftp-other", "Choose a server").on_press(hosts)]
                };
                (line, actions)
            }
            _ => (line, Vec::new()),
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .items_center()
            .justify_center()
            .gap(px(tokens::SPACE_LG))
            .p(px(tokens::SPACE_XL))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .child(div().max_w(px(440.0)).child(line))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(tokens::SPACE_SM))
                    .children(actions),
            )
            .into_any_element()
    }

    fn render_foot(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let deleting = self.deleting.is_some();
        let text = match (&self.view, &self.listing) {
            _ if deleting => "Deleting\u{2026}".to_string(),
            (View::List, Some(l)) => {
                let n = self.rows.len();
                let mut parts = vec![match self.sel.selected.len() {
                    0 => format!("{n} items"),
                    s => format!("{s} of {n} selected"),
                }];
                if l.truncated {
                    parts.push(format!("first {MAX_LIST_ENTRIES} shown"));
                }
                if l.invalid > 0 {
                    parts.push(format!("{} unusable names left out", l.invalid));
                }
                parts.join(" \u{b7} ")
            }
            _ => String::new(),
        };
        let stop = deleting.then(|| {
            let button = Button::new(("sftp-stop-delete", self.side), "Stop")
                .variant(ButtonVariant::Text)
                .on_press(cx.listener(|this, _: &Pressed, _, cx| this.stop_deletes(cx)));
            Tip::new(
                ("sftp-stop-tip", self.side),
                "Stops the deletes on this side; what is gone stays gone",
                div().debug_selector(|| "sftp-stop-delete".into()).child(button),
            )
        });
        let picked = !deleting && !self.sel.selected.is_empty();
        let copy = self.other.as_ref().filter(|_| picked).map(|other| {
            let label = format!("Copy to {other}");
            let button =
                Button::new(("sftp-copy", self.side), label).variant(ButtonVariant::Text).on_press(
                    cx.listener(|this, _: &Pressed, window, cx| this.copy_to_other(window, cx)),
                );
            div().flex_none().debug_selector(|| "sftp-copy".into()).child(button)
        });
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::ROW_H))
            .px(px(EDGE + tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(trunkr_ui::cut_text(("sftp-foot", self.side), text).flex_1())
            .children(copy)
            .children(stop)
    }
}

impl Focusable for Column {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Drop for Column {
    /// The window closed during a connect: that ssh goes. An open session is not ended here, so
    /// its transfers go on.
    fn drop(&mut self) {
        if let Some(stop) = &self.stop {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

impl Render for Column {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.draws += 1;
        }
        let t = *chrome(cx);
        let active = self.focus.contains_focused(window, cx);
        let body = match self.view {
            View::Hosts => self.render_hosts(&t, window, cx),
            View::Connecting { .. } | View::Failed { .. } => self.render_message(&t, cx),
            View::List => self.render_table(active, &t, cx),
        };
        div()
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &OpenRow, window, cx| {
                // Enter in the path or the filter is theirs.
                if !this.focus.is_focused(window) {
                    cx.propagate();
                } else if let Some(e) = this.focused_entry() {
                    this.open_entry(&e, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Parent, _, cx| this.go_up(cx)))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(cx)))
            .on_action(cx.listener(|this, _: &DeleteRows, window, cx| this.delete(window, cx)))
            .on_action(cx.listener(|this, _: &RenameRow, window, cx| {
                if let Some(e) = this.focused_entry() {
                    this.rename(&e, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectAllRows, _, cx| {
                this.sel = select_all(&this.order());
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &NextRow, _, cx| this.step(1, false, cx)))
            .on_action(cx.listener(|this, _: &PrevRow, _, cx| this.step(-1, false, cx)))
            .on_action(cx.listener(|this, _: &NextRange, _, cx| this.step(1, true, cx)))
            .on_action(cx.listener(|this, _: &PrevRange, _, cx| this.step(-1, true, cx)))
            .flex()
            .flex_col()
            .relative()
            .size_full()
            .child(super::measured(&self.width, cx))
            .child(self.render_top(&t, cx))
            .when(matches!(self.view, View::List), |d| {
                let nav = self.render_nav(&t, window, cx);
                d.child(nav).children(self.render_problem(&t, cx))
            })
            .child(body)
            .when(matches!(self.view, View::List), |d| d.child(self.render_foot(&t, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use std::time::{Duration, Instant};

    /// The window with both sides on this device, each in a folder of its own; the left one
    /// holds `a.txt` and the folder `src`.
    fn two_sides(
        cx: &mut TestAppContext,
    ) -> (Entity<SftpWindow>, &mut VisualTestContext, [tempfile::TempDir; 2]) {
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        std::fs::write(dirs[0].path().join("a.txt"), "one\n").unwrap();
        std::fs::create_dir(dirs[0].path().join("src")).unwrap();
        std::fs::write(dirs[0].path().join("src").join("b.txt"), "two\n").unwrap();
        cx.update(|cx| {
            trunkr_ui::init(cx);
            let platform = trunkr_config::repair::Platform::current();
            let file = trunkr_config::store::ConfigFile::detached(platform);
            cx.set_global(crate::config::AppConfig(file));
        });
        let (win, cx) = cx.add_window_view(|window, cx| {
            SftpWindow::new(WeakEntity::new_invalid(), None, false, window, cx)
        });
        for (side, dir) in dirs.iter().enumerate() {
            let path = dir.path().to_string_lossy().into_owned();
            cx.update(|_, cx| {
                let column = win.read(cx).columns[side].clone();
                column.update(cx, |c, cx| c.show_local(Some(path), cx));
            });
        }
        cx.run_until_parked();
        (win, cx, dirs)
    }

    fn column(win: &Entity<SftpWindow>, side: usize, cx: &mut VisualTestContext) -> Entity<Column> {
        cx.update(|_, cx| win.read(cx).columns[side].clone())
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn draws(win: &Entity<SftpWindow>, cx: &mut VisualTestContext) -> [usize; 2] {
        cx.update(|_, cx| [0, 1].map(|side| win.read(cx).columns[side].read(cx).draws))
    }

    /// WHEN what had the keyboard goes (a side's button, with what it did) THEN a side has it.
    #[gpui::test]
    fn the_keyboard_stays_in_the_window_when_a_control_goes(cx: &mut TestAppContext) {
        let (win, cx, _dirs) = two_sides(cx);
        let side = column(&win, 0, cx);
        cx.update(|window, cx| window.focus(&side.focus_handle(cx), cx));
        draw(cx);
        cx.update(|window, cx| window.focus(&cx.focus_handle(), cx));
        draw(cx);
        cx.run_until_parked();
        assert!(cx.update(|window, cx| side.focus_handle(cx).contains_focused(window, cx)));
    }

    #[test]
    fn a_narrow_side_shows_the_columns_that_have_room() {
        use Cell::{Mode, Modified, Name, Size};
        assert_eq!(cells_for(0.0), [Name]);
        assert_eq!(cells_for(240.0), [Name]);
        assert_eq!(cells_for(330.0), [Name, Modified]);
        assert_eq!(cells_for(420.0), [Name, Modified, Size]);
        assert_eq!(cells_for(512.0), [Name, Modified, Size, Mode]);
        // Wide enough for all, they stand in their own order.
        assert_eq!(cells_for(700.0), Cell::ALL);
    }

    #[gpui::test]
    fn a_tick_of_the_window_draws_neither_side_again(cx: &mut TestAppContext) {
        let (win, cx, _dirs) = two_sides(cx);
        cx.update(|window, _| window.refresh());
        // A few frames first: a scroll area asks for one more once it has measured itself.
        for _ in 0..3 {
            draw(cx);
            cx.update(|window, cx| window.simulate_next_frame(cx));
        }
        draw(cx);
        let before = draws(&win, cx);
        assert!(before.iter().all(|&n| n > 0), "{before:?}");
        // What the tick does while a transfer runs, every 120 ms.
        for _ in 0..3 {
            cx.update(|_, cx| win.update(cx, |_, cx| cx.notify()));
            draw(cx);
        }
        assert_eq!(draws(&win, cx), before, "a tick drew the sides again");
        // A side that changed is drawn again, alone.
        let left = column(&win, 0, cx);
        cx.update(|_, cx| left.update(cx, |_, cx| cx.notify()));
        draw(cx);
        let after = draws(&win, cx);
        assert!(after[0] > before[0] && after[1] == before[1], "{before:?} -> {after:?}");
    }

    fn select(column: &Entity<Column>, name: &str, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            column.update(cx, |c, _| c.sel = select_all(&[name.to_string()]));
        });
    }

    /// The copy runs on the engine's threads: waits for it to land.
    fn landed(path: &std::path::Path) -> bool {
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            if path.exists() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[gpui::test]
    fn copy_to_the_other_side_runs_after_the_columns_own_update(cx: &mut TestAppContext) {
        let (win, cx, dirs) = two_sides(cx);
        let left = column(&win, 0, cx);
        select(&left, "a.txt", cx);
        // The menu's "Copy to …" runs inside the column's update; the window then reads it.
        cx.update(|window, cx| left.update(cx, |c, cx| c.copy_to_other(window, cx)));
        cx.run_until_parked();
        assert!(landed(&dirs[1].path().join("a.txt")), "the copy never started");
    }

    /// WHEN something is selected and the other side can take it THEN the foot has a button that
    /// copies it there; else it has none.
    #[gpui::test]
    fn the_foot_copies_the_selection_to_the_other_side(cx: &mut TestAppContext) {
        let (win, cx, dirs) = two_sides(cx);
        let left = column(&win, 0, cx);
        let shown = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| left.update(cx, |_, cx| cx.notify()));
            draw(cx);
            cx.debug_bounds("sftp-copy")
        };
        assert_eq!(shown(cx), None);
        select(&left, "a.txt", cx);
        let button = shown(cx).expect("no button to copy with");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(landed(&dirs[1].path().join("a.txt")), "the copy never started");
        // The hosts show over there: nowhere to copy to.
        let right = column(&win, 1, cx);
        cx.update(|_, cx| right.update(cx, |c, cx| c.show_hosts(cx)));
        cx.run_until_parked();
        assert_eq!(shown(cx), None);
    }

    #[gpui::test]
    fn rows_dropped_on_the_other_side_are_copied(cx: &mut TestAppContext) {
        let (win, cx, dirs) = two_sides(cx);
        let right = column(&win, 1, cx);
        let source = dirs[0].path().join("a.txt").to_string_lossy().into_owned();
        let dragged = DraggedFiles { side: 0, paths: vec![source].into(), label: "a.txt".into() };
        // The drop lands in the target column's update; the window then reads that column.
        cx.update(|window, cx| right.update(cx, |c, cx| c.drop_rows(&dragged, None, window, cx)));
        cx.run_until_parked();
        assert!(landed(&dirs[1].path().join("a.txt")), "the copy never started");
    }

    #[gpui::test]
    fn rows_dropped_on_a_folder_of_their_own_side_move_into_it(cx: &mut TestAppContext) {
        let (win, cx, dirs) = two_sides(cx);
        let left = column(&win, 0, cx);
        let at = |name: &str| dirs[0].path().join(name).to_string_lossy().into_owned();
        // The folder itself is in the drag too: it stays where it is.
        let paths = vec![at("a.txt"), at("src")];
        let dragged = DraggedFiles { side: 0, paths: paths.into(), label: "2 items".into() };
        cx.update(|window, cx| {
            left.update(cx, |c, cx| c.drop_rows(&dragged, Some(at("src")), window, cx))
        });
        cx.run_until_parked();
        assert!(dirs[0].path().join("src").join("a.txt").exists(), "not moved");
        assert!(!dirs[0].path().join("a.txt").exists(), "copied, not moved");
        assert!(dirs[0].path().join("src").join("b.txt").exists());
        // Dropped on its own side's background: nothing happens.
        let back = at("src") + std::path::MAIN_SEPARATOR_STR + "a.txt";
        let dragged = DraggedFiles { side: 0, paths: vec![back].into(), label: "a.txt".into() };
        cx.update(|window, cx| left.update(cx, |c, cx| c.drop_rows(&dragged, None, window, cx)));
        cx.run_until_parked();
        assert!(dirs[0].path().join("src").join("a.txt").exists());
        assert!(!dirs[0].path().join("a.txt").exists());
    }

    /// A file opened from a side lies under the title bar (#219), its head with Save and ✕
    /// included: on Windows the window's minimize, maximize and close sit over the bar's right end
    /// and take every click there.
    #[gpui::test]
    fn an_open_file_leaves_the_title_bar_and_its_buttons_free(cx: &mut TestAppContext) {
        use crate::window_chrome::{TITLE_BAR_HEIGHT, WINDOW_BUTTON_WIDTH};
        let (win, cx, dirs) = two_sides(cx);
        let left = column(&win, 0, cx);
        let path = dirs[0].path().join("a.txt").to_string_lossy().into_owned();
        cx.update(|window, cx| left.update(cx, |c, cx| c.edit(path, window, cx)));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| win.read(cx).editor.is_some()), "the file did not open");
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let head = cx.debug_bounds("sftp-editor-head").expect("the editor is drawn");
        let width = cx.update(|window, _| window.viewport_size().width);
        let buttons = gpui::Bounds::new(
            gpui::point(width - px(3.0 * WINDOW_BUTTON_WIDTH), px(0.0)),
            gpui::size(px(3.0 * WINDOW_BUTTON_WIDTH), px(TITLE_BAR_HEIGHT)),
        );
        assert!(!head.intersects(&buttons), "the head lies under the window's buttons");
        assert!(head.top() >= px(TITLE_BAR_HEIGHT), "the head lies in the title bar");
    }

    #[gpui::test]
    fn stop_ends_a_delete_and_its_button_goes(cx: &mut TestAppContext) {
        let (win, cx, dirs) = two_sides(cx);
        let left = column(&win, 0, cx);
        let src = dirs[0].path().join("src");
        let paths = vec![src.to_string_lossy().into_owned()];
        // Stopped before the delete's thread gets its turn: nothing goes.
        cx.update(|_, cx| {
            left.update(cx, |c, cx| {
                c.remove(paths, cx);
                assert!(c.deleting.is_some(), "no Stop while it deletes");
            })
        });
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        assert!(cx.debug_bounds("sftp-stop-delete").is_some(), "the foot shows no Stop");
        cx.update(|_, cx| left.update(cx, |c, cx| c.stop_deletes(cx)));
        cx.run_until_parked();
        assert!(src.join("b.txt").exists(), "deleted after the Stop");
        cx.update(|_, cx| assert!(left.read(cx).deleting.is_none(), "the Stop stayed"));
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        assert!(cx.debug_bounds("sftp-stop-delete").is_none(), "the foot still shows Stop");
        // Unstopped, it deletes. The side moving on to another place drops the Stop, not the
        // delete: that Stop would be another place's.
        let paths = vec![src.to_string_lossy().into_owned()];
        let elsewhere = dirs[1].path().to_string_lossy().into_owned();
        cx.update(|_, cx| {
            left.update(cx, |c, cx| {
                c.remove(paths, cx);
                c.show_local(Some(elsewhere), cx);
                assert!(c.deleting.is_none(), "another place shows this one's Stop");
            })
        });
        cx.run_until_parked();
        assert!(!src.exists(), "not deleted");
    }

    #[gpui::test]
    fn another_folder_starts_afresh(cx: &mut TestAppContext) {
        let (win, cx, dirs) = two_sides(cx);
        let left = column(&win, 0, cx);
        cx.update(|_, cx| {
            left.update(cx, |c, cx| {
                c.problem.set("a.txt did not open");
                c.filter.update(cx, |f, cx| f.set_text("src", cx));
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let c = left.read(cx);
            assert!(c.order() == ["src"] && c.problem.is_set());
        });
        let inner = dirs[0].path().join("src").to_string_lossy().into_owned();
        cx.update(|_, cx| left.update(cx, |c, cx| c.navigate(inner, true, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let c = left.read(cx);
            assert_eq!(c.filter.read(cx).text(), "", "the filter stayed");
            assert!(!c.problem.is_set(), "what went wrong in the folder left stayed");
            assert_eq!(c.order(), ["b.txt"]);
        });
    }

    /// A question asked about one server acts on no other: the main window can take the side there
    /// while it is up, and the same path is another file then. In another folder of the same place
    /// it acts on what it was asked about.
    #[gpui::test]
    fn an_answer_acts_only_where_its_question_was_asked(cx: &mut TestAppContext) {
        let (win, cx, dirs) = two_sides(cx);
        let left = column(&win, 0, cx);
        let there = |name: &str| dirs[0].path().join(name).exists();
        let elsewhere = |id: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                left.update(cx, |c, _| c.place.as_mut().unwrap().id = id.to_owned());
            });
        };
        let entry = |name: &str| Entry {
            name: name.into(),
            kind: Kind::File,
            link_to: None,
            size: 0,
            mtime_ms: None,
            mode: None,
        };
        let ask = |what: &str, cx: &mut VisualTestContext| {
            select(&left, "a.txt", cx);
            cx.update(|window, cx| {
                left.update(cx, |c, cx| match what {
                    "delete" => c.delete(window, cx),
                    "rename" => c.rename(&entry("a.txt"), window, cx),
                    _ => c.new_item(true, window, cx),
                })
            });
            draw(cx);
        };
        let answer = |what: &str, cx: &mut VisualTestContext| {
            match what {
                "delete" => cx.simulate_keystrokes("tab enter"),
                _ => {
                    cx.simulate_input("new");
                    cx.simulate_keystrokes("enter");
                }
            }
            cx.run_until_parked();
        };
        for what in ["delete", "rename", "folder"] {
            ask(what, cx);
            elsewhere("ssh:other", cx);
            answer(what, cx);
            assert!(there("a.txt") && !there("new"), "{what}: it acted on another server");
            elsewhere("local", cx);
        }

        // The side went into a folder meanwhile, on the same device.
        ask("rename", cx);
        let inner = dirs[0].path().join("src").to_string_lossy().into_owned();
        cx.update(|_, cx| left.update(cx, |c, cx| c.navigate(inner, true, cx)));
        cx.run_until_parked();
        answer("rename", cx);
        assert!(there("new") && !there("a.txt"), "not renamed where it was");
    }

    /// Nothing of the place before stands under the next one's name, also when that lists nothing:
    /// a Delete would find those names there.
    #[gpui::test]
    fn another_place_shows_no_rows_of_the_one_before(cx: &mut TestAppContext) {
        let (win, cx, dirs) = two_sides(cx);
        let left = column(&win, 0, cx);
        select(&left, "a.txt", cx);
        let gone = dirs[1].path().join("gone").to_string_lossy().into_owned();
        cx.update(|_, cx| left.update(cx, |c, cx| c.show_local(Some(gone.clone()), cx)));
        for _ in 0..2 {
            cx.update(|_, cx| {
                let c = left.read(cx);
                assert!(c.order().is_empty() && c.selected_paths().is_empty(), "{:?}", c.order());
                assert_eq!(c.path, gone);
            });
            cx.run_until_parked();
        }
        cx.update(|_, cx| assert!(left.read(cx).unlisted.is_set()));
    }

    /// The path being typed stays when the folder is read again and when it does not list, and
    /// Enter there, or in the filter, opens no file. Once it lists, the field says where it is.
    #[gpui::test]
    fn the_path_field_keeps_what_is_typed(cx: &mut TestAppContext) {
        let (win, cx, dirs) = two_sides(cx);
        cx.update(|_, cx| cx.bind_keys(bindings()));
        let left = column(&win, 0, cx);
        select(&left, "a.txt", cx);
        draw(cx);
        let path = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| left.read(cx).path_field.read(cx).text().to_owned())
        };
        let write = |text: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let field = left.read(cx).path_field.clone();
                field.update(cx, |f, cx| f.set_text(text, cx));
                window.focus(&field.focus_handle(cx), cx);
            });
        };
        let typed = dirs[0].path().join("sr").to_string_lossy().into_owned();
        write(&typed, cx);
        cx.update(|_, cx| left.update(cx, |c, cx| c.refresh(cx)));
        cx.run_until_parked();
        assert_eq!(path(cx), typed, "the folder read again took it");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| left.read(cx).unlisted.is_set()));
        assert_eq!(path(cx), typed, "a mistyped path is to be typed anew");
        assert!(cx.update(|_, cx| win.read(cx).editor.is_none()), "Enter opened the file");

        write(&format!("{typed}c{}", std::path::MAIN_SEPARATOR), cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(path(cx), format!("{typed}c"));
        assert_eq!(cx.update(|_, cx| left.read(cx).order()), ["b.txt"]);

        select(&left, "b.txt", cx);
        cx.update(|window, cx| {
            let filter = left.read(cx).filter.focus_handle(cx);
            window.focus(&filter, cx);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| win.read(cx).editor.is_none()), "Enter in the filter opened it");
        cx.update(|window, cx| {
            let table = left.read(cx).focus.clone();
            window.focus(&table, cx);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| win.read(cx).editor.is_some()), "Enter on the row opens it");
    }

    /// The question about a taken name goes with its transfer: its answer would do nothing, and the
    /// next question waits behind it.
    #[gpui::test]
    fn a_question_goes_with_its_cancelled_transfer(cx: &mut TestAppContext) {
        let (win, cx, dirs) = two_sides(cx);
        std::fs::write(dirs[1].path().join("a.txt"), "theirs\n").unwrap();
        let left = column(&win, 0, cx);
        select(&left, "a.txt", cx);
        cx.update(|window, cx| left.update(cx, |c, cx| c.copy_to_other(window, cx)));
        cx.run_until_parked();
        // The engine asks from a thread of its own.
        let ticks = |up: bool, cx: &mut VisualTestContext| {
            (0..500).any(|_| {
                std::thread::sleep(Duration::from_millis(20));
                cx.update(|window, cx| {
                    win.update(cx, |w, cx| w.tick(window, cx));
                    let w = win.read(cx);
                    w.overlay.read(cx).top_dialog_title(cx).is_some() == up && w.asking == up
                })
            })
        };
        assert!(ticks(true, cx), "nothing asked");
        cx.update(|_, cx| {
            let engine = win.read(cx).engine.clone();
            engine.snapshot().iter().for_each(|row| engine.cancel(row.id));
        });
        assert!(ticks(false, cx), "the question stayed");
        let theirs = std::fs::read_to_string(dirs[1].path().join("a.txt")).unwrap();
        assert_eq!(theirs, "theirs\n");
    }

    /// WHEN an action fails after its side left the place it was for THEN a message says it.
    #[gpui::test]
    fn a_failure_in_a_place_left_is_a_message(cx: &mut TestAppContext) {
        let (workspace, cx) = crate::workspace::onboarding::bare_window(cx);
        let (win, cx, _dirs) = two_sides(cx);
        let left = column(&win, 0, cx);
        cx.update(|_, cx| {
            left.update(cx, |c, cx| {
                c.run(cx, |fs| fs.list("no such folder", 1).map(drop));
                c.place = None;
            })
        });
        cx.run_until_parked();
        let said = cx.update(|_, cx| workspace.read(cx).messages());
        assert!(said.len() == 1 && said[0].0 == trunkr_core::sftp::NAME, "{said:?}");
        cx.update(|_, cx| assert!(!left.read(cx).problem.is_set(), "said on another place"));
    }

    /// The name in `text` with its controls as marks: nothing reordered, no line broken.
    fn shows_marks(text: &str) {
        assert!(!text.contains('\u{202e}') && !text.contains('\n'), "{text:?}");
        assert!(text.contains("u{202E}"), "the name is not in it: {text:?}");
    }

    /// #921: a folder that does not list, an action that fails and a save that fails show the
    /// names in their errors as the file list shows names.
    #[gpui::test]
    fn errors_show_the_controls_of_a_name_as_marks(cx: &mut TestAppContext) {
        let (win, cx, dirs) = two_sides(cx);
        let left = column(&win, 0, cx);
        // Not there (and no name on Windows): each try fails with the path in its error.
        let odd = dirs[0].path().join("x\u{202e}y\nz").to_string_lossy().into_owned();
        cx.update(|_, cx| left.update(cx, |c, cx| c.navigate(odd.clone(), false, cx)));
        cx.run_until_parked();
        let said = |p: &Problem| p.text().expect("no problem said").to_owned();
        shows_marks(&cx.update(|_, cx| said(&left.read(cx).unlisted)));

        let action = move |fs: &dyn Fs| fs.list(&odd, 1).map(drop);
        cx.update(|_, cx| left.update(cx, |c, cx| c.run(cx, action)));
        cx.run_until_parked();
        shows_marks(&cx.update(|_, cx| said(&left.read(cx).problem)));

        // A file whose folder goes while it is open: the save fails with its path.
        let folder = dirs[0].path().join("f\u{202e}d");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), "one\n").unwrap();
        let path = folder.join("a.txt").to_string_lossy().into_owned();
        cx.update(|window, cx| left.update(cx, |c, cx| c.edit(path, window, cx)));
        cx.run_until_parked();
        let editor = cx.update(|_, cx| win.read(cx).editor.clone()).expect("the file opened");
        std::fs::remove_dir_all(&folder).unwrap();
        let overwrite = Some(trunkr_core::file_stamp::SaveExpect::Overwrite);
        cx.update(|window, cx| editor.update(cx, |e, cx| e.save(overwrite, window, cx)));
        cx.run_until_parked();
        let said = cx.update(|_, cx| editor.read(cx).problem_text()).expect("no problem said");
        assert!(said.contains("a.txt"), "the save's own problem: {said:?}");
        shows_marks(&said);
    }
}
