//! What a turn changed, over the whole of its chat: its files on the left, the diff of each under
//! the one before on the right, and notes on the lines, which go out together as the next message.
//! It unfolds from the line at the turn's end and goes back into it.
//!
//! The rows are a [`gpui::ListState`]'s: only those in view are drawn, and a long line wraps, so
//! nothing of it is out of sight. What takes time (the colours, a look at the files as they are now)
//! is done off the UI thread, file by file, while the rows stand there already.

mod draw;
mod notes;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, AppContext as _, Bounds, ClipboardItem, Context, EventEmitter, FocusHandle, KeyBinding,
    ListAlignment, ListOffset, ListState, Pixels, SharedString, Task, UniformListScrollHandle,
    actions, point, px,
};
use trunkr_chat::changes::File;
use trunkr_chat::placed::{Now, place};
use trunkr_core::diff_lines::{DiffKind, DiffLine};
use trunkr_core::sftp::visible_name;
use trunkr_core::syntax::Lang;
use trunkr_git::notes::Lines;

use super::pictures::file_of;
use super::stage::{GLIDE, MORPH, Spring, Stage};
use crate::git_panel::{DrawnLine, drawn_lines, with_words};
use crate::workspace::chat_ways::on_disk;
use notes::{Card, Mark, Put};

actions!(
    chat_changes,
    [
        CloseChanges,
        PrevFile,
        NextFile,
        PrevChange,
        NextChange,
        LineUp,
        LineDown,
        MoreUp,
        MoreDown,
        PageUp,
        PageDown,
        ToStart,
        ToEnd,
        WriteNote,
        CopyLines,
        SendNotes,
        SaveNote,
        LeaveNote,
        OpenHere,
        LeaveChanges,
    ]
);

/// While the keys are the sheet's, and while a note is written.
const CONTEXT: &str = "ChatChanges";
const WRITES: &str = "ChatChangesNote";

/// The keys that go from file to file and from change to change are those of the Git tab's diff.
/// Bound with the app's own keys (`bind_all_keys`).
pub(crate) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![
        KeyBinding::new("escape", CloseChanges, c),
        // The chord that opens it.
        KeyBinding::new("ctrl-d", LeaveChanges, c),
        KeyBinding::new("alt-left", PrevFile, c),
        KeyBinding::new("alt-right", NextFile, c),
        KeyBinding::new("shift-f7", PrevChange, c),
        KeyBinding::new("f7", NextChange, c),
        KeyBinding::new("up", LineUp, c),
        KeyBinding::new("down", LineDown, c),
        KeyBinding::new("shift-up", MoreUp, c),
        KeyBinding::new("shift-down", MoreDown, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("home", ToStart, c),
        KeyBinding::new("end", ToEnd, c),
        KeyBinding::new("enter", WriteNote, c),
        KeyBinding::new("n", WriteNote, c),
        KeyBinding::new("o", OpenHere, c),
        KeyBinding::new("secondary-c", CopyLines, c),
        KeyBinding::new("secondary-enter", SendNotes, c),
        KeyBinding::new("secondary-enter", SaveNote, Some(WRITES)),
        KeyBinding::new("escape", LeaveNote, Some(WRITES)),
    ]
}

/// The line over the rows with a file's name.
const HEAD: f32 = 38.0;
/// How far around what the keys go to is kept in view.
const AIR: f32 = 56.0;
/// How far beyond what is in view the list knows its rows.
const OVERDRAW: f32 = 400.0;
/// A larger file is not looked at.
const READS: u64 = 2 * 1024 * 1024;

/// What the sheet asks of its chat.
pub(super) enum Out {
    /// It begins to go: the keys are the chat's again.
    Closes,
    /// Nothing of it is left to be seen.
    Shut,
    Open(String, Option<u32>),
    /// Every change of the folder, in the Git tab.
    Git,
    /// The notes, as the next message.
    Send(String),
    Copied,
}

/// What it is opened with.
pub(super) struct Of {
    pub turn: u64,
    pub files: Rc<Vec<File>>,
    /// A command nobody knows ran in the turn: it may have changed more.
    pub more: bool,
    pub folder: PathBuf,
    /// The folder the agent works in, as it says itself.
    pub cwd: String,
    /// What the notes are kept under: the checkout, else the folder.
    pub root: String,
    /// There is a Git tab for it.
    pub git: bool,
    /// When the turn ended.
    pub when: Option<String>,
    /// How large the chat's text is.
    pub size: f32,
    /// The line it unfolds from, and the chat.
    pub line: Bounds<Pixels>,
    pub body: Rc<Cell<Bounds<Pixels>>>,
}

/// The file on the disk beside what the turn made of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Disk {
    /// Nobody could look, or not yet.
    Unread,
    There,
    Changed,
    Gone,
}

/// A file as the sheet shows it.
struct Shown {
    path: String,
    name: SharedString,
    folder: SharedString,
    /// As a note names it: from the checkout, with one kind of slash.
    noted: String,
    added: usize,
    removed: usize,
    new: bool,
    gone: bool,
    cut: bool,
    rows: Arc<Vec<DiffLine>>,
    /// The rows a part begins at that does not follow from the one before.
    later: Vec<usize>,
    /// As `rows`, once they are ready.
    lines: Option<Arc<Vec<DrawnLine>>>,
    disk: Disk,
}

/// One row of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    Head(usize),
    /// A line of the diff, or the place it is at.
    Row(usize, usize),
    /// What follows does not follow from what is above.
    Later(usize, usize),
    /// A note, by its number.
    Note(u64),
    /// Where one is written.
    Card,
    /// Nobody told the lines.
    Blank(usize),
    Cut(usize),
    Air(usize),
    More,
}

/// How rows were picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum By {
    Gutter,
    Text,
    Keys,
}

/// Rows that are picked, for a note or to be copied: from where it began to where it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pick {
    file: usize,
    from: usize,
    to: usize,
    by: By,
    /// The button is still down.
    held: bool,
}

impl Pick {
    fn holds(&self, file: usize, row: usize) -> bool {
        self.file == file && (self.from.min(self.to)..=self.from.max(self.to)).contains(&row)
    }
}

/// The list on its way to a row.
struct Glide {
    item: usize,
    /// How far under the top that row comes.
    air: f32,
    left: Spring,
}

pub(super) struct Review {
    of: Of,
    files: Vec<Shown>,
    items: Vec<Item>,
    list: ListState,
    focus: FocusHandle,
    marks: Vec<Mark>,
    /// The notes written here: they stay in sight when their lines go.
    own: HashSet<u64>,
    card: Option<Card>,
    /// Frames until the card, which is as high as it is by then, comes into view.
    shows_card: u8,
    /// What Esc put away last: it comes back on the same lines.
    put: Option<Put>,
    pick: Option<Pick>,
    /// The line the last note was written under, by its file and row: the keys go on from there.
    stood: Option<(usize, usize)>,
    /// The lines a note is about to be on, or is written on, and their file.
    held: Option<(usize, Lines)>,
    /// How many digits the longest line number has.
    digits: usize,
    /// The file gone to, until the user scrolls themselves.
    to: Option<usize>,
    glide: Option<Glide>,
    /// Where in the bar's thumb it is held.
    thumb: Option<f32>,
    names: UniformListScrollHandle,
    /// The file the names were scrolled to last.
    named: Option<usize>,
    /// 0: a line at the turn's end; 1: over the whole chat.
    opens: Spring,
    shuts: bool,
    stage: Stage,
    reads: Task<()>,
    _quits: gpui::Subscription,
}

impl EventEmitter<Out> for Review {}

/// `path` as it reads from `base`: with one kind of slash, and without the folder where it is in it.
pub(super) fn under(path: &str, base: &str) -> String {
    let (own, base) = (path.replace('\\', "/"), base.replace('\\', "/"));
    let base = base.trim_end_matches('/');
    let same = own.get(..base.len()).is_some_and(|head| match cfg!(windows) {
        true => head.eq_ignore_ascii_case(base),
        false => head == base,
    });
    match own.get(base.len() + 1..).filter(|_| same && own.as_bytes()[base.len()] == b'/') {
        Some(rest) if !rest.is_empty() => rest.to_owned(),
        _ => own,
    }
}

/// `path` as a note names it: an agent may name a file from the folder it works in.
pub(super) fn noted(path: &str, cwd: &str, root: &str) -> String {
    let own = path.replace('\\', "/");
    let whole = own.starts_with('/') || own.as_bytes().get(1) == Some(&b':');
    let own = match whole {
        true => own,
        false => format!("{}/{}", cwd.trim_end_matches(['/', '\\']), own.trim_start_matches("./")),
    };
    under(&own, root)
}

impl Shown {
    fn of(file: &File, of: &Of) -> Shown {
        let short = under(&file.path, &of.cwd);
        let (folder, name) = short.rsplit_once('/').unwrap_or(("", &short));
        let mut later = Vec::new();
        let mut rows = Vec::new();
        for part in &file.change.parts {
            if !rows.is_empty() {
                later.push(rows.len());
            }
            rows.extend_from_slice(part);
        }
        Shown {
            name: visible_name(name).into(),
            folder: visible_name(folder).into(),
            noted: noted(&file.path, &of.cwd, &of.root),
            path: file.path.clone(),
            added: file.change.added,
            removed: file.change.removed,
            new: file.change.new,
            gone: file.change.gone,
            cut: file.change.cut,
            rows: Arc::new(rows),
            later,
            lines: None,
            disk: Disk::Unread,
        }
    }

    /// The number of the first line under row `at`, the head of a hunk.
    fn first_under(&self, at: usize) -> Option<u32> {
        let under = self.rows[at + 1..].iter().take_while(|row| row.kind != DiffKind::Hunk);
        under.clone().find_map(|row| row.new_line).or(under.clone().find_map(|row| row.old_line))
    }

    /// Whether that head shows: a gap in the file does, and what the lines are in.
    fn says_where(&self, at: usize) -> bool {
        let first = at == 0 || self.later.contains(&at);
        !first || self.place(at).is_some() && self.first_under(at).is_some_and(|n| n > 1)
    }

    /// What it says: the function they are in, where the agent told it.
    fn place(&self, at: usize) -> Option<SharedString> {
        let inside = self.rows[at].text.splitn(3, "@@").nth(2)?.trim();
        (!inside.is_empty()).then(|| trunkr_chat::claude::visible(inside).into())
    }

    /// The line to open the file at.
    fn line(&self) -> Option<u32> {
        let changed = |row: &&DiffLine| row.kind == DiffKind::Add;
        self.rows.iter().find(changed).or(self.rows.iter().find(|r| r.new_line.is_some()))?.new_line
    }
}

/// `parts` with the numbers they have in the file as it is, and how that stands to them.
fn look(path: &str, folder: &Path, parts: &mut [Vec<DiffLine>]) -> Disk {
    let small =
        |file: &Path| std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() <= READS);
    if let Some(file) = on_disk(path, folder, folder) {
        let text = small(&file).then(|| std::fs::read(file).ok()).flatten();
        return match text.and_then(|bytes| String::from_utf8(bytes).ok()) {
            Some(text) if place(parts, &text) == Now::There => Disk::There,
            Some(_) => Disk::Changed,
            None => Disk::Unread,
        };
    }
    // Only what is known not to be there: a link or a share is just not looked at.
    let missing = |e: std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    let gone = file_of(path, folder).and_then(|file| std::fs::symlink_metadata(file).err());
    if gone.is_some_and(missing) { Disk::Gone } else { Disk::Unread }
}

impl Review {
    pub(super) fn new(of: Of, cx: &mut Context<Self>) -> Review {
        let list = ListState::new(0, ListAlignment::Top, px(OVERDRAW));
        let this = cx.weak_entity();
        list.set_scroll_handler(move |_, _, cx| {
            let this = this.clone();
            cx.defer(move |cx| {
                let _ = this.update(cx, |this, cx| {
                    (this.glide, this.to) = (None, None);
                    cx.notify();
                });
            });
        });
        crate::git_panel::follow_notes(cx, |this: &mut Review, cx| this.look_at_notes(cx));
        // What is being written when the chat goes, or the app.
        cx.on_release(|this, cx| this.keep(cx)).detach();
        let quits = cx.on_app_quit(|this, cx| {
            this.keep(cx);
            crate::git_panel::save_notes(cx);
            std::future::ready(())
        });
        let mut opens = Spring::new(0.0, MORPH);
        opens.to = 1.0;
        if cx.reduce_motion() {
            opens.set(1.0);
        }
        let mut this = Review {
            files: Vec::new(),
            items: Vec::new(),
            list,
            focus: cx.focus_handle(),
            marks: Vec::new(),
            own: HashSet::new(),
            card: None,
            shows_card: 0,
            put: None,
            pick: None,
            stood: None,
            held: None,
            digits: 0,
            to: None,
            glide: None,
            thumb: None,
            names: UniformListScrollHandle::new(),
            named: None,
            opens,
            shuts: false,
            stage: Stage::default(),
            reads: Task::ready(()),
            _quits: quits,
            of,
        };
        this.shows(cx);
        this
    }

    pub(super) fn turn(&self) -> u64 {
        self.of.turn
    }

    pub(super) fn focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// The turn's files are others now: one it set to work goes on.
    pub(super) fn follow(&mut self, files: Rc<Vec<File>>, more: bool, cx: &mut Context<Self>) {
        self.of.more = more;
        if !Rc::ptr_eq(&files, &self.of.files) && files != self.of.files {
            self.of.files = files;
            self.shows(cx);
        }
    }

    pub(super) fn set_size(&mut self, size: f32, cx: &mut Context<Self>) {
        self.of.size = size;
        self.list.remeasure();
        cx.notify();
    }

    /// Takes the files as they are told, and reads what takes longer.
    fn shows(&mut self, cx: &mut Context<Self>) {
        let was: HashMap<String, Shown> =
            std::mem::take(&mut self.files).into_iter().map(|f| (f.path.clone(), f)).collect();
        self.files = self.of.files.iter().map(|file| Shown::of(file, &self.of)).collect();
        for file in &mut self.files {
            // Until it is read again, one that did not change stays as it was read.
            if let Some(was) = was.get(&file.path).filter(|was| was.rows == file.rows) {
                (file.lines, file.disk) = (was.lines.clone(), was.disk);
            }
        }
        (self.pick, self.stood) = (None, None);
        self.count_digits();
        self.look_at_notes(cx);
        let folder = self.of.folder.clone();
        let jobs: Vec<_> =
            self.of.files.iter().map(|f| (f.path.clone(), f.change.clone())).collect();
        self.reads = cx.spawn(async move |this, cx| {
            for (at, (path, mut change)) in jobs.into_iter().enumerate() {
                let folder = folder.clone();
                let read = cx.background_spawn(async move {
                    let disk = match change.gone {
                        true => Disk::Unread,
                        false => look(&path, &folder, &mut change.parts),
                    };
                    let rows = change.parts.concat();
                    let lines = drawn_lines(&rows, Lang::for_path(&path));
                    (Arc::new(rows), Arc::new(lines), disk)
                });
                let (rows, lines, disk) = read.await;
                let read = this.update(cx, |this, cx| {
                    let Some(file) = this.files.get_mut(at) else { return };
                    let moved = file.rows != rows;
                    (file.rows, file.lines, file.disk) = (rows, Some(lines), disk);
                    if moved {
                        this.count_digits();
                        this.look_at_notes(cx);
                    }
                    this.measure(at);
                    cx.notify();
                });
                if read.is_err() {
                    return;
                }
            }
        });
        cx.notify();
    }

    fn count_digits(&mut self) {
        let numbers = self.files.iter().flat_map(|file| file.rows.iter());
        let most = numbers.filter_map(|row| row.new_line.or(row.old_line)).max();
        self.digits = most.map_or(0, |most| most.to_string().len().max(2));
    }

    /// The rows of file `at` may be higher now.
    fn measure(&mut self, at: usize) {
        let of = |item: &Item| self.file_of(item) == Some(at);
        let first = self.items.iter().position(of);
        let last = self.items.iter().rposition(of);
        if let Some((first, last)) = first.zip(last) {
            self.list.remeasure_items(first..last + 1);
        }
    }

    fn file_of(&self, item: &Item) -> Option<usize> {
        match item {
            Item::Head(f) | Item::Blank(f) | Item::Cut(f) | Item::Air(f) => Some(*f),
            Item::Row(f, _) | Item::Later(f, _) => Some(*f),
            Item::Note(id) => self.marks.iter().find(|m| m.id == *id).map(|m| m.file),
            Item::Card => self.card.as_ref().map(|c| c.file),
            Item::More => None,
        }
    }

    /// All rows, in order.
    fn all_items(&self) -> Vec<Item> {
        let mut under: HashMap<(usize, Option<usize>), Vec<Item>> = HashMap::new();
        let writes = self.card.as_ref().and_then(|card| card.id);
        for mark in self.marks.iter().filter(|mark| Some(mark.id) != writes) {
            under
                .entry((mark.file, mark.rows.map(|(_, last)| last)))
                .or_default()
                .push(Item::Note(mark.id));
        }
        if let Some(card) = &self.card {
            under.entry((card.file, card.row)).or_default().push(Item::Card);
        }
        let mut all = Vec::new();
        for (f, file) in self.files.iter().enumerate() {
            all.push(Item::Head(f));
            all.extend(under.remove(&(f, None)).into_iter().flatten());
            if file.rows.is_empty() {
                all.push(Item::Blank(f));
            }
            for (r, row) in file.rows.iter().enumerate() {
                if file.later.contains(&r) {
                    all.push(Item::Later(f, r));
                }
                if row.kind != DiffKind::Hunk || file.says_where(r) {
                    all.push(Item::Row(f, r));
                }
                all.extend(under.remove(&(f, Some(r))).into_iter().flatten());
            }
            if file.cut {
                all.push(Item::Cut(f));
            }
            all.push(Item::Air(f));
        }
        if self.of.more {
            all.push(Item::More);
        }
        all
    }

    /// Brings the list up to the rows as they are now; what the user looks at stays where it is.
    fn lay_out(&mut self, cx: &App) {
        let (was, now) = (std::mem::take(&mut self.items), self.all_items());
        let head = was.iter().zip(&now).take_while(|(a, b)| a == b).count();
        let most = was.len().min(now.len()) - head;
        let tail = was.iter().rev().zip(now.iter().rev()).take(most);
        let tail = tail.take_while(|(a, b)| a == b).count();
        let (old, new) = (head..was.len() - tail, head..now.len() - tail);
        if !old.is_empty() || !new.is_empty() {
            let keys = |item: &Item| match item {
                Item::Card => self.card.as_ref().map(|card| card.keys(cx)),
                _ => None,
            };
            self.list.splice_focusable(old, now[new].iter().map(keys));
            // What is not drawn yet counts as one line for the bar.
            let _ = self.list.clone().with_uniform_item_height(px(self.row_high()));
        }
        self.items = now;
    }

    /// How high a line that fits is.
    fn row_high(&self) -> f32 {
        ((self.of.size - 1.0) * 1.55).round()
    }

    // ---- where it stands -----------------------------------------------------------------------

    /// The file in view: the one gone to, or that of the line the keys are at, else the one at the
    /// top.
    fn here(&self) -> usize {
        let keys = || match self.keys_at() {
            (at, true) => self.is_line(at).map(|(file, _)| file),
            _ => None,
        };
        let top = || self.file_at(self.list.logical_scroll_top().item_ix);
        self.to.or_else(keys).unwrap_or_else(top)
    }

    /// The file whose rows stand at item `at`.
    fn file_at(&self, at: usize) -> usize {
        let before = self.items.iter().take(at + 1).rev();
        before.filter_map(|item| self.file_of(item)).next().unwrap_or(0)
    }

    fn item_of(&self, file: usize, row: usize) -> Option<usize> {
        self.items.iter().position(|item| *item == Item::Row(file, row))
    }

    /// Brings item `item` to `air` px under the top.
    fn go_to(&mut self, item: usize, air: f32, cx: &mut Context<Self>) {
        let still = cx.reduce_motion();
        let view = self.list.viewport_bounds();
        let room = f32::from(view.size.height);
        let near = self.list.bounds_for_item(item).map(|b| f32::from(b.top() - view.top()) - air);
        let mut left = Spring::new(near.unwrap_or_default(), GLIDE);
        if near.is_none_or(|far| far.abs() > room) {
            // Too far to be shown the way: the last bit of it.
            let down = item > self.list.logical_scroll_top().item_ix;
            left.now = if down { room * 0.4 } else { -room * 0.4 };
            self.come_to(item, air);
            self.list.scroll_by(px(-left.now));
        }
        left.to = 0.0;
        self.glide = Some(Glide { item, air, left });
        if still {
            self.glide = None;
            self.come_to(item, air);
        }
        cx.notify();
    }

    fn come_to(&self, item: usize, air: f32) {
        self.list.scroll_to(ListOffset { item_ix: item, offset_in_item: px(0.0) });
        self.list.scroll_by(px(-air));
    }

    /// The list goes on its way for `secs`. Whether it does so after this frame too.
    fn glides(&mut self, secs: f32) -> bool {
        let Some(mut glide) = self.glide.take() else { return false };
        let was = glide.left.now;
        glide.left.run(secs);
        if glide.left.now.abs() < 0.5 && glide.left.speed.abs() < 40.0 {
            self.come_to(glide.item, glide.air);
        } else {
            self.list.scroll_by(px(was - glide.left.now));
            self.glide = Some(glide);
        }
        true
    }

    /// It opens at the file `path`.
    pub(super) fn begin_at(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(at) = self.files.iter().position(|file| file.path == path) else { return };
        if let Some(item) = self.items.iter().position(|item| *item == Item::Head(at)) {
            self.to = Some(at);
            self.come_to(item, 0.0);
            cx.notify();
        }
    }

    fn go_to_file(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(item) = self.items.iter().position(|item| *item == Item::Head(at)) else { return };
        self.to = Some(at);
        self.go_to(item, 0.0, cx);
    }

    fn step_file(&mut self, forward: bool, cx: &mut Context<Self>) {
        let here = self.here();
        let to = if forward { here + 1 } else { here.saturating_sub(1) };
        if to < self.files.len() {
            (self.pick, self.stood) = (None, None);
            self.go_to_file(to, cx);
        }
    }

    // ---- lines ---------------------------------------------------------------------------------

    /// Whether item `at` is a line of the diff that the keys stop at.
    fn is_line(&self, at: usize) -> Option<(usize, usize)> {
        match self.items.get(at) {
            Some(Item::Row(f, r)) if self.files[*f].rows[*r].kind != DiffKind::Hunk => {
                Some((*f, *r))
            }
            _ => None,
        }
    }

    /// The item the keys go on from: what is picked, or where the last note is, while that is in
    /// view, and `true`; else the first line that is.
    fn keys_at(&self) -> (usize, bool) {
        let view = self.list.viewport_bounds();
        let in_view = |at: &usize| {
            let seen = self.list.bounds_for_item(*at);
            seen.is_some_and(|b| b.bottom() > view.top() + px(HEAD) && b.top() < view.bottom())
        };
        let at = self.pick.map(|pick| (pick.file, pick.to)).or(self.stood);
        match at.and_then(|(file, row)| self.item_of(file, row)).filter(in_view) {
            Some(at) => (at, true),
            None => {
                // The file gone to begins further down where the list is at its end, or on the way.
                // Of one that begins above what is in view, what is in view counts.
                let top = self.list.logical_scroll_top().item_ix;
                let head =
                    self.to.and_then(|to| self.items.iter().position(|i| *i == Item::Head(to)));
                let head = head.filter(|head| *head >= top || self.glide.is_some());
                let from = head.unwrap_or(top);
                let there = |at: &usize| head.is_some() || in_view(at);
                let first =
                    (from..self.items.len()).find(|at| there(at) && self.is_line(*at).is_some());
                (first.unwrap_or(from), false)
            }
        }
    }

    /// One line up or down; `more`: what is picked grows by it, within its file.
    fn step_line(&mut self, forward: bool, more: bool, cx: &mut Context<Self>) {
        let (from, on) = self.keys_at();
        let next = match (on, forward) {
            (false, _) => self.is_line(from).map(|_| from),
            (true, true) => (from + 1..self.items.len()).find(|at| self.is_line(*at).is_some()),
            (true, false) => (0..from).rev().find(|at| self.is_line(*at).is_some()),
        };
        let Some((at, (file, row))) = next.and_then(|at| Some((at, self.is_line(at)?))) else {
            return;
        };
        self.to = None;
        self.pick = match self.pick.filter(|pick| more && on && pick.file == file) {
            Some(pick) => Some(Pick { to: row, by: By::Keys, ..pick }),
            None if more && on => return,
            None => Some(Pick { file, from: row, to: row, by: By::Keys, held: false }),
        };
        self.keep_in_view(at);
        cx.notify();
    }

    /// Scrolls no further than item `at` needs.
    fn keep_in_view(&mut self, at: usize) {
        self.glide = None;
        let view = self.list.viewport_bounds();
        match self.list.bounds_for_item(at) {
            Some(b) if b.top() < view.top() + px(AIR) => {
                self.list.scroll_by(b.top() - view.top() - px(AIR));
            }
            Some(b) if b.bottom() > view.bottom() - px(AIR - HEAD) => {
                self.list.scroll_by(b.bottom() - view.bottom() + px(AIR - HEAD));
            }
            Some(_) => {}
            None => self.come_to(at, AIR),
        }
    }

    /// The change before or after, all of its lines picked.
    fn step_change(&mut self, forward: bool, cx: &mut Context<Self>) {
        let changed = |at: usize| {
            let (f, r) = self.is_line(at)?;
            (self.files[f].rows[r].kind != DiffKind::Ctx).then_some((f, r))
        };
        let begins = |at: &usize| changed(*at).is_some() && (*at == 0 || changed(at - 1).is_none());
        let (from, on) = self.keys_at();
        let to = match forward {
            true => (from + usize::from(on)..self.items.len()).find(begins),
            false => {
                // Its own beginning is no way back.
                let own = (0..=from).rev().find(|at| *at == 0 || changed(at - 1).is_none());
                (0..own.unwrap_or(from)).rev().find(begins)
            }
        };
        let Some(to) = to else { return };
        let last =
            (to..self.items.len()).take_while(|at| changed(*at).is_some()).last().unwrap_or(to);
        let (Some((file, from)), Some((_, end))) = (changed(to), changed(last)) else { return };
        self.pick = Some(Pick { file, from, to: end, by: By::Keys, held: false });
        self.to = None;
        self.go_to(to, AIR + 2.0 * self.row_high(), cx);
    }

    fn page(&mut self, forward: bool, cx: &mut Context<Self>) {
        let page = (self.list.viewport_bounds().size.height - px(HEAD)) * 0.9;
        (self.glide, self.to, self.pick) = (None, None, None);
        self.list.scroll_by(if forward { page } else { -page });
        cx.notify();
    }

    /// To the first file, or the last one, whose name may stand further down than at the top.
    fn jump(&mut self, end: bool, cx: &mut Context<Self>) {
        (self.glide, self.pick, self.stood) = (None, None, None);
        self.to = if end { self.files.len().checked_sub(1) } else { None };
        match end {
            true => self.list.scroll_to_end(),
            false => self.list.scroll_to(ListOffset::default()),
        }
        cx.notify();
    }

    /// The line at `y`, the nearest one where something else is there.
    fn line_at(&self, y: Pixels) -> Option<(usize, usize)> {
        let view = self.list.viewport_bounds();
        let mut last = None;
        for at in self.list.logical_scroll_top().item_ix..self.items.len() {
            let Some(b) = self.list.bounds_for_item(at) else { break };
            last = self.is_line(at).or(last);
            if y < b.bottom() && last.is_some() || b.top() > view.bottom() {
                break;
            }
        }
        last
    }

    fn press(&mut self, file: usize, row: usize, by: By, cx: &mut Context<Self>) {
        if by == By::Gutter && Lines::pick(&self.files[file].rows, row, row).is_none() {
            return;
        }
        self.pick = Some(Pick { file, from: row, to: row, by, held: true });
        cx.notify();
    }

    /// The lines a pick on the numbers is about, or the card.
    fn held_lines(&self) -> Option<(usize, Lines)> {
        match self.pick {
            Some(pick) if pick.by == By::Gutter => {
                let rows = &self.files.get(pick.file)?.rows;
                Some((pick.file, Lines::pick(rows, pick.from, pick.to)?))
            }
            Some(_) => None,
            None => {
                let card = self.card.as_ref().filter(|card| card.row.is_some())?;
                Some((card.file, card.lines.clone()))
            }
        }
    }

    /// The pointer is at `y` with the button down.
    fn drag(&mut self, y: Pixels, cx: &mut Context<Self>) {
        if self.thumb.is_some() {
            let top = self.list.viewport_bounds().top();
            return self.scroll_bar_to(f32::from(y - top), cx);
        }
        let Some(pick) = self.pick.filter(|pick| pick.held) else { return };
        let view = self.list.viewport_bounds();
        // Beyond an edge the rows go along.
        if y < view.top() + px(HEAD) {
            self.list.scroll_by(px(-self.row_high()));
        } else if y > view.bottom() {
            self.list.scroll_by(px(self.row_high()));
        }
        let Some((file, row)) = self.line_at(y) else { return };
        let row = match file.cmp(&pick.file) {
            std::cmp::Ordering::Equal => row,
            std::cmp::Ordering::Less => 0,
            std::cmp::Ordering::Greater => self.files[pick.file].rows.len() - 1,
        };
        self.pick = Some(Pick { to: row, ..pick });
        cx.notify();
    }

    /// The button is up. On the numbers a note begins; on the text the lines stay picked, and a
    /// click alone picks none.
    fn leave(&mut self, cx: &mut Context<Self>) {
        if self.thumb.take().is_some() {
            self.list.scrollbar_drag_ended();
            return cx.notify();
        }
        let Some(pick) = self.pick.filter(|pick| pick.held) else { return };
        self.pick =
            Some(Pick { held: false, ..pick }).filter(|p| p.by != By::Text || p.from != p.to);
        if pick.by == By::Gutter {
            self.write(cx);
        }
        cx.notify();
    }

    /// The text of the lines picked, as the file has them.
    fn picked(&self) -> Option<String> {
        let pick = self.pick?;
        let rows = &self.files.get(pick.file)?.rows;
        let (from, to) = (pick.from.min(pick.to), pick.from.max(pick.to));
        let lines = rows.get(from..=to)?.iter().filter(|r| r.kind != DiffKind::Hunk);
        let lines: Vec<&str> =
            lines.map(|r| r.text.get(1..).unwrap_or_default().trim_end_matches('\r')).collect();
        Some(lines.join("\n"))
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.picked() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            cx.emit(Out::Copied);
        }
    }

    // ---- the way out ---------------------------------------------------------------------------

    /// It goes back into the line it came from. What was being written stays, as a note.
    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.keep(cx);
        self.shuts = true;
        self.opens.to = 0.0;
        if cx.reduce_motion() {
            self.opens.set(0.0);
        }
        cx.emit(Out::Closes);
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn told(&self) -> Vec<String> {
        let one = |f: &Shown| format!("{}/{} +{} -{}", f.folder, f.name, f.added, f.removed);
        self.files.iter().map(one).collect()
    }

    /// The line it goes back into stands here by now.
    pub(super) fn goes_to(&mut self, line: Bounds<Pixels>) {
        self.of.line = line;
    }

    /// Whether nothing of it is left to be seen.
    pub(super) fn is_shut(&self) -> bool {
        self.shuts && self.opens.now < 0.02
    }

    pub(super) fn shuts(&self) -> bool {
        self.shuts
    }

    fn scroll_bar_to(&mut self, y: f32, cx: &mut Context<Self>) {
        let Some(grab) = self.thumb else { return };
        let view = f32::from(self.list.viewport_bounds().size.height);
        let all = view + f32::from(self.list.max_offset_for_scrollbar().y);
        let to = trunkr_ui::offset_for_thumb(y - grab, view, all);
        (self.glide, self.to) = (None, None);
        self.list.set_offset_from_scrollbar(point(px(0.0), px(-to)));
        cx.notify();
    }

    fn open_file(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(file) = self.files.get(at).filter(|f| !f.gone && f.disk != Disk::Gone) else {
            return;
        };
        cx.emit(Out::Open(file.path.clone(), file.line()));
    }

    /// The file at the line that is picked, else the one in view.
    fn open_here(&mut self, cx: &mut Context<Self>) {
        let Some(pick) = self.pick else { return self.open_file(self.here(), cx) };
        let Some(file) = self.files.get(pick.file) else { return };
        if file.gone || file.disk == Disk::Gone {
            return;
        }
        // Of a line that is gone the nearest one under it, else over it.
        let (rows, at) = (&file.rows, pick.from.min(pick.to));
        let number = |row: &DiffLine| row.new_line;
        let line = rows[at..].iter().find_map(number).or(rows[..at].iter().rev().find_map(number));
        cx.emit(Out::Open(file.path.clone(), line));
    }
}
