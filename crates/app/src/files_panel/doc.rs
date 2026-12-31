//! The open file as a document over the panes: a head with the unsaved dot, the path, its menu, Save
//! and close, and the text with its syntax colours. Its line breaks are the file's own only on
//! disk: the editor holds `\n` and a save puts back the terminator the read found (#504). A save
//! names the version it replaces and is refused when the file changed since (#503); the conflict
//! dialog then asks. Saves and reloads run off the UI thread.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontStyle, FontWeight,
    HighlightStyle, KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point,
    SharedString, Subscription, Task, Window, actions, div, prelude::*, px, relative,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::file_kind::is_markdown;
use trunkr_core::file_stamp::{FileStamp, SaveExpect};
use trunkr_core::find_text;
use trunkr_core::folder_move::Moves;
use trunkr_core::sftp::visible_name;
use trunkr_core::syntax::{Kind, Lang, highlight};
use trunkr_core::terminal_paths::text_position;
use trunkr_core::text_edit::utf16_to_byte;
use trunkr_core::text_eol::Eol;
use trunkr_core::text_find::few_words;
use trunkr_core::theme_file::Palette;
use trunkr_core::unsaved::{At, Unsaved};
use trunkr_core::workspace_files::{BOM, FileError, FileText};
use trunkr_git::folder_move::RENAMING;
use trunkr_sftp::Files;
use trunkr_ui::{
    Align, FieldLook, IconButton, IconKind, Pressed, Problem, Size as UiSize, TextField,
    TextFieldEvent, TextFieldOptions, TextInput, Tip, hsla, menu_anchor, segmented,
    text_input_actions as text,
};

use super::face::{Face, Opened, Seen};
use super::reading::{Reading, ReadingOut};
use crate::chat_pane::rich::To;
use crate::doc_head::{DocHead, EDGE, SAVE_TIP, close_tip, save_button};
use crate::editor_dialogs::{CHANGED_SINCE, Conflict, GONE_SINCE, ask_over, gone, unmark};
use crate::find_bar::{FindPress, Over, find_bar};
use crate::finder::{Placed, placed};
use crate::folder_move::is_under_way;
use crate::found::FoundLook;
use crate::icons;
use crate::picture::is_svg;
use crate::theme::ActiveTheme;
use crate::workspace::nav_button;
use crate::workspace::onboarding::probe;
use crate::workspace::side_panel::DrawnAt;

actions!(files, [Save, LeaveFile, InsertTab, Outdent, FindInFile, CloseFind, FindPrev, SwitchFace]);

const CONTEXT: &str = "FileDoc";
/// The find bar's keys, over the document's.
const FIND_CONTEXT: &str = "FileFind";

/// Above this many bytes the text is drawn without colours (`HL_MAX_CHARS`): colouring a large
/// file on every keystroke is not worth it.
pub(crate) const HIGHLIGHT_MAX: usize = 100_000;
/// So many matches have a ground of their own; with more only the one stepped to is marked.
const MARKED_MAX: usize = 10_000;

/// Ctrl+S saves, Esc leads out of the text to the list, Tab and Shift+Tab move the text in and out,
/// Ctrl+E goes between what a file shows and its text, and what is shown is marked and copied as a
/// text is. In the find bar Enter goes to the next match, Shift+Enter to the one before, and Esc
/// closes the bar. The find chord is the user's (`FindInFile` in this context, bound with the
/// terminal's), and so is the one that closes the file, a tab's.
pub fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    let find = Some(FIND_CONTEXT);
    vec![
        KeyBinding::new("secondary-s", Save, c),
        KeyBinding::new("escape", LeaveFile, c),
        KeyBinding::new("tab", InsertTab, c),
        KeyBinding::new("shift-tab", Outdent, c),
        KeyBinding::new("secondary-e", SwitchFace, c),
        KeyBinding::new("secondary-c", text::Copy, c),
        KeyBinding::new("secondary-a", text::SelectAll, c),
        KeyBinding::new("escape", CloseFind, find),
        KeyBinding::new("shift-enter", FindPrev, find),
    ]
}

/// The find bar over the text: the query's matches and the one selected.
struct FindBar {
    field: Entity<TextField>,
    /// In the text that is written; in one that is read they are the page's.
    matches: Vec<Range<usize>>,
    count: usize,
    current: Option<usize>,
    query: String,
    _typed: Subscription,
}

/// What the head's buttons and keys ask of the panel.
pub enum DocOut {
    /// A double-click on its name: change the open file's path.
    Rename,
    /// "…", pressed there: what can be done with the file.
    Menu(Point<Pixels>),
    /// ✕: close it, asking first about unsaved changes.
    Close,
    /// Open it with the system's own program.
    Outside,
    /// Show it in the system's file manager.
    Folder,
    /// A link in it, and the words on it.
    Follow(To, String),
    /// A box in it was ticked: that is saved.
    Ticked,
    /// Esc: it stays, and the keyboard goes to the list.
    ToList,
}

/// The file in the editor.
pub(super) struct Open {
    /// The folder it was opened from and its path in it, `/` between the parts.
    pub(super) files: Files,
    pub(super) path: String,
    lang: Lang,
    /// The terminator a save puts back.
    eol: Eol,
    /// The file mixes line endings: a save writes `eol` throughout, which the footer says.
    mixed_eol: bool,
    /// The file starts with a byte order mark, which the editor leaves out and a save puts back.
    bom: bool,
    /// The version the text came from, which a save asserts.
    pub(super) stamp: FileStamp,
    /// The text as last read or saved, as the editor holds it.
    saved: SharedString,
    /// What the last save sent, where it broke off: the file may have a part of it.
    cut_off: Option<String>,
}

/// What a write came to.
type Written = Result<(), FileError>;

/// What the panel does once the file is saved (a workspace switch that asked Save first).
type AfterSave = Box<dyn FnOnce(&mut Window, &mut App)>;

pub struct FileDoc {
    /// The document itself: a click beside the text leaves the keys here.
    focus: FocusHandle,
    input: Entity<TextInput>,
    open: Option<Open>,
    /// What it shows as.
    pub(super) face: Face,
    /// Its other face is in front of its text ([`Self::has_faces`]).
    pub(super) reading: bool,
    pub(super) drawing: Option<Task<()>>,
    /// A Markdown file as it is read.
    page: Option<Entity<Reading>>,
    /// All that is unsaved are boxes ticked there: those are saved at once.
    only_ticks: bool,
    dirty: bool,
    /// A write is on its way to the disk.
    saving: bool,
    /// What the last save or reload failed at, under the head until the next one.
    pub(super) problem: Problem,
    /// Runs once a write has put the text as it is now on disk; a refused save keeps it for the
    /// conflict dialog's Overwrite, Cancel and Reload drop it.
    after_save: Option<AfterSave>,
    /// Bumped with every file shown and every close: a write or read for an earlier one lands
    /// without touching what is shown now.
    pub(super) opened: u64,
    _input: Subscription,
    /// The colours follow a theme switched while the file is open.
    _theme: Subscription,
    find: Option<FindBar>,
    /// Where its head was drawn last.
    room: Rc<Cell<Bounds<Pixels>>>,
    /// Where it lies over the panes.
    pub at: DrawnAt,
}

impl EventEmitter<DocOut> for FileDoc {}

impl FileDoc {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(true, "", cx);
            input.set_tab_width(4, cx);
            input.set_code(cx);
            input
        });
        let events = cx.subscribe_in(&input, window, |this, _, event, _, cx| {
            if let TextFieldEvent::Changed = event {
                this.edited(cx);
            }
        });
        let theme = cx.observe_global::<ActiveTheme>(|this, cx| this.colour(cx));
        FileDoc {
            focus: cx.focus_handle(),
            input,
            open: None,
            face: Face::Text(None),
            reading: false,
            drawing: None,
            page: None,
            only_ticks: false,
            dirty: false,
            saving: false,
            problem: Problem::default(),
            after_save: None,
            opened: 0,
            _input: events,
            _theme: theme,
            find: None,
            room: Rc::default(),
            at: DrawnAt::default(),
        }
    }

    /// Where the keys go when the file comes in front: to the caret, so that typing edits it; with the
    /// find bar open to that, as what it found is marked and the next letter would go over it.
    pub fn focus(&self, cx: &App) -> FocusHandle {
        match &self.find {
            Some(bar) => bar.field.focus_handle(cx),
            None if self.is_written() => self.input.focus_handle(cx),
            None => self.focus.clone(),
        }
    }

    /// What is marked in the text, if that is a few words on one line.
    pub fn marked_words(&self, cx: &App) -> Option<String> {
        if let Some(page) = self.read_page() {
            return few_words(&page.read(cx).picked()?).map(str::to_owned);
        }
        let input = self.input.read(cx);
        few_words(input.content().get(input.selection())?).map(str::to_owned)
    }

    /// Whether what shows is the text to write in.
    pub(super) fn is_written(&self) -> bool {
        self.face.is_text() && !self.reading
    }

    /// Whether its text draws something that can show in place of it.
    pub(super) fn has_faces(&self) -> bool {
        self.face.is_text() && self.path().is_some_and(|path| is_svg(path) || is_markdown(path))
    }

    pub(super) fn shown_file(&self) -> Option<&Open> {
        self.open.as_ref()
    }

    /// The text as it is now.
    pub(super) fn text_now(&self, cx: &App) -> SharedString {
        self.input.read(cx).text()
    }

    /// Its other face in front, or its text.
    fn set_reading(&mut self, reading: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_faces() || self.reading == reading {
            return;
        }
        let had_keys = self.focus.contains_focused(window, cx);
        self.close_find(cx);
        self.reading = reading;
        if reading {
            self.only_ticks = false;
            self.draw_face(true, cx);
        }
        // What one looks at stays in view: the block of the caret's line, or the line of the block.
        if let Some(page) = self.page.clone() {
            if reading {
                let input = self.input.read(cx);
                let caret = input.selection().start;
                let line = input.content()[..caret].matches('\n').count();
                page.update(cx, |page, cx| page.go_to_line(line, cx));
            } else if page.read(cx).has_moved() {
                let line = page.read(cx).line();
                self.go_to(line as u32 + 1, None, cx);
            }
        }
        if had_keys {
            window.focus(&self.focus(cx), cx);
        }
        cx.notify();
    }

    /// Makes what the text draws, as it is now.
    fn draw_face(&mut self, asked: bool, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        if !is_markdown(&open.path) {
            return self.draw_svg(asked, cx);
        }
        let (files, path) = (open.files.clone(), open.path.clone());
        let page = self.page.get_or_insert_with(|| {
            let page = cx.new(|_| Reading::new(files.clone(), &path));
            cx.subscribe(&page, Self::on_page).detach();
            page
        });
        let text = self.input.read(cx).text();
        page.update(cx, |page, cx| {
            page.reach(files, &path);
            page.show(&text, cx);
        });
    }

    fn on_page(&mut self, _: Entity<Reading>, out: &ReadingOut, cx: &mut Context<Self>) {
        match out {
            ReadingOut::Follow(to, words) => cx.emit(DocOut::Follow(to.clone(), words.clone())),
            ReadingOut::Tick(line) => self.tick(*line, cx),
            ReadingOut::Edit(line) => self.go_to(*line as u32 + 1, None, cx),
        }
    }

    /// The box of the task in `line` is ticked, or no more: one mark in the text changes. It is
    /// saved at once, unless something else is unsaved.
    fn tick(&mut self, line: usize, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text();
        let Some((at, mark)) = trunkr_chat::document::ticked(&text, line) else { return };
        self.only_ticks |= !self.dirty;
        let stood = self.input.read(cx).selection();
        self.input.update(cx, |input, cx| {
            input.select(at, cx);
            input.insert(mark, cx);
            input.select(stood, cx);
        });
        self.edited(cx);
        self.draw_face(false, cx);
        if self.only_ticks {
            cx.emit(DocOut::Ticked);
        }
    }

    /// Saves the boxes ticked; one that is ticked while they are written is written after them.
    pub(super) fn save_ticks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_then(window, cx, |_, _| {});
    }

    /// Goes to the heading `name` of the open file.
    pub(super) fn go_to_heading(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(page) = self.page.as_ref().filter(|_| self.reading) {
            page.update(cx, |page, cx| page.go_to_heading(name, cx));
        }
    }

    /// The Markdown file that shows as it is read.
    pub(super) fn read_page(&self) -> Option<&Entity<Reading>> {
        self.page.as_ref().filter(|_| self.reading && self.face.is_text())
    }

    fn on_copy(&mut self, _: &text::Copy, _: &mut Window, cx: &mut Context<Self>) {
        match self.read_page().map(|page| page.read(cx).picked()) {
            Some(Some(text)) => cx.write_to_clipboard(gpui::ClipboardItem::new_string(text)),
            _ => cx.propagate(),
        }
    }

    fn on_mark_all(&mut self, _: &text::SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        match self.read_page().cloned() {
            Some(page) => page.update(cx, |page, cx| page.mark_all(cx)),
            None => cx.propagate(),
        }
    }

    fn on_switch(&mut self, _: &SwitchFace, window: &mut Window, cx: &mut Context<Self>) {
        self.set_reading(!self.reading, window, cx);
    }

    /// The keys of what shows in place of a text.
    fn on_face_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_written() || !self.focus.is_focused(window) {
            return;
        }
        let taken = match self.read_page().cloned() {
            Some(page) => page.update(cx, |page, cx| page.key(e, cx)),
            None => self.picture_key(e, cx),
        };
        if taken {
            cx.stop_propagation();
        }
    }

    /// The whole of it: the text, the bar over it and its head.
    pub fn whole_focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn path(&self) -> Option<&str> {
        self.open.as_ref().map(|o| o.path.as_str())
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// What the watcher compares: the open file and the version shown, while nothing is unsaved.
    pub fn clean_file(&self) -> Option<(String, FileStamp)> {
        let open = self.open.as_ref().filter(|_| !self.dirty)?;
        Some((open.path.clone(), open.stamp))
    }

    /// Shows `file`, read from `path` in the folder of `files`, with the caret at its start.
    pub fn show(
        &mut self,
        files: impl Into<Files>,
        path: String,
        file: impl Into<Opened>,
        cx: &mut Context<Self>,
    ) {
        let nothing = |stamp| FileText { stamp, ..gone(Eol::Lf) };
        let (file, face) = match file.into() {
            Opened::Text(file) => (file, Face::Text(None)),
            Opened::Picture(picture, stamp) => (nothing(stamp), Face::Picture(Seen::new(picture))),
            Opened::Other(why, stamp) => (nothing(stamp), Face::Other(why)),
        };
        let (text, bom) = file.without_bom();
        self.input.update(cx, |input, cx| {
            input.set_text(text, cx);
            input.select(0..0, cx);
        });
        // A query of the file shown before does not carry over, nor what was to follow its save.
        self.find = None;
        self.after_save = None;
        let saved = self.input.read(cx).text();
        let lang = Lang::for_path(&path);
        let FileText { eol, stamp, mixed_eol, .. } = file;
        let files = files.into();
        let cut_off = None;
        self.open = Some(Open { files, path, lang, eol, mixed_eol, bom, stamp, saved, cut_off });
        self.problem.clear();
        self.opened += 1;
        self.dirty = false;
        self.drawing = None;
        self.drop_page(cx);
        self.drop_face(face, cx);
        // One that is empty, as a new one is, is there to be written.
        self.reading = self.has_faces() && !self.text_now(cx).trim().is_empty();
        if self.reading {
            self.draw_face(false, cx);
        }
        self.colour(cx);
    }

    /// The text while it is unsaved, with what its save needs, for the next start.
    pub fn unsaved_text(&self, at: impl FnOnce(String) -> At, cx: &App) -> Option<Unsaved> {
        let open = self.open.as_ref().filter(|_| self.dirty)?;
        let text = self.input.read(cx).content().to_owned();
        let Open { stamp: seen, eol, bom, .. } = *open;
        Some(Unsaved { at: at(open.path.clone()), text, seen, eol, bom })
    }

    /// Lays `was`, what the last run had unsaved here, over the file just shown; undo brings the
    /// file's own text back. Where the file changed since, a save asks.
    pub fn put_back(&mut self, was: &Unsaved, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut().filter(|o| o.saved.as_ref() != was.text) else {
            return;
        };
        match open.stamp {
            FileStamp::Absent => self.problem.set(GONE_SINCE),
            now if now != was.seen => {
                open.stamp = was.seen;
                self.problem.set(CHANGED_SINCE);
            }
            _ => {}
        }
        (open.eol, open.bom) = (was.eol, was.bom);
        self.reading = false;
        self.input.update(cx, |input, cx| {
            input.replace_text(&was.text, cx);
            input.select(0..0, cx);
        });
        self.edited(cx);
    }

    /// The open file's folder is reached over `files` now: its server was connected again.
    pub fn go_over(&mut self, files: Files, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            if let Some(page) = &self.page {
                page.update(cx, |page, _| page.reach(files.clone(), &open.path));
            }
            open.files = files;
            match open.cut_off {
                Some(_) => self.problem.set("Your last save was cut off. Save again"),
                None => self.problem.clear(),
            }
            cx.notify();
        }
    }

    /// The folders have the names `moves` gives them: the open file is saved where it is now.
    pub(super) fn move_folders(&mut self, moves: &Moves, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        if let Files::Here(folder) = &mut open.files {
            *folder = moves.now(&folder.to_string_lossy()).into();
            if let Some(page) = &self.page {
                page.update(cx, |page, _| page.reach(open.files.clone(), &open.path));
            }
            cx.notify();
        }
    }

    /// Back to the text as last read or saved: the user does not want what was typed since.
    pub fn drop_changes(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        open.cut_off = None;
        let saved = open.saved.clone();
        self.after_save = None;
        self.problem.clear();
        self.input.update(cx, |input, cx| input.set_text_keep_caret(&saved, cx));
        self.dirty = false;
        if self.reading {
            self.draw_face(false, cx);
        }
        self.colour(cx);
    }

    /// Types `text` at the caret, as a key press would.
    #[cfg(test)]
    pub fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.insert_text(text, cx));
    }

    /// `text` in place of all of it, as one typed change.
    #[cfg(test)]
    pub fn write_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.replace_text(text, cx));
        self.edited(cx);
    }

    /// Saves over whatever is on disk, as Overwrite does.
    #[cfg(test)]
    pub fn overwrite_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let expect = Some(SaveExpect::Overwrite);
        self.write(expect, window, cx, |_, done, _, _| done.expect("written"));
    }

    /// Where the caret is, in bytes.
    #[cfg(test)]
    pub fn caret(&self, cx: &gpui::App) -> std::ops::Range<usize> {
        self.input.read(cx).selection()
    }

    #[cfg(test)]
    pub fn text(&self, cx: &gpui::App) -> SharedString {
        self.input.read(cx).text()
    }

    /// The caret to `line`, `col` (1-based, clamped to the text), no selection: a selected line
    /// would be replaced by the next key. The editor shows it; the keyboard stays where it is.
    pub fn go_to(&mut self, line: u32, col: Option<u32>, cx: &mut Context<Self>) {
        let text = self.input.read(cx).content();
        let (unit, _) = text_position(text, line, col.unwrap_or(1));
        let byte = utf16_to_byte(text, unit);
        // A line is one of the text.
        self.reading = false;
        self.input.update(cx, |input, cx| input.select_into_view(byte..byte, cx));
    }

    /// The caret to the first mark a conflict left, or to the start.
    pub fn go_to_mark(&mut self, cx: &mut Context<Self>) {
        let mark = |line: &str| line.starts_with("<<<<<<< ") || line.starts_with(">>>>>>> ");
        let line = self.input.read(cx).content().split('\n').position(mark);
        self.go_to(line.map_or(1, |line| line as u32 + 1), None, cx);
    }

    /// Nothing open any more; unsaved text goes with it (the panel asked first).
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        self.find = None;
        self.after_save = None;
        self.problem.clear();
        self.opened += 1;
        self.input.update(cx, |input, cx| input.set_text("", cx));
        self.dirty = false;
        (self.reading, self.drawing) = (false, None);
        self.drop_page(cx);
        self.drop_face(Face::Text(None), cx);
        cx.notify();
    }

    fn drop_page(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.page.take() {
            page.update(cx, |page, cx| page.let_go(cx));
        }
    }

    /// The open file moved to `path` (a rename): the text and its version stay, the colours
    /// follow the new name.
    pub fn retarget(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.lang = Lang::for_path(&path);
            open.path = path;
        }
        self.reading &= self.has_faces();
        if self.reading {
            self.draw_face(false, cx);
        } else {
            self.drop_page(cx);
        }
        self.colour(cx);
    }

    /// A newer version of the open file, read while it had nothing unsaved: shown in place, the
    /// caret where it was. Only over the version `looked` at: a save since then wrote a newer one,
    /// and a read that raced that write may hold half of it.
    pub fn follow_disk(
        &mut self,
        path: &str,
        looked: FileStamp,
        file: Opened,
        cx: &mut Context<Self>,
    ) {
        let now = file.stamp();
        let same = |o: &&Open| o.path == path && o.stamp == looked && o.stamp != now;
        let Some(open) = self.open.as_ref().filter(same) else { return };
        match (file, &self.face) {
            _ if self.dirty => {}
            (Opened::Text(file), Face::Text(_)) => self.take_disk(file, cx),
            // Written just now, and not whole yet: the next look reads it again.
            (Opened::Other(..), Face::Text(_) | Face::Picture(_)) => {}
            (file, _) => {
                let files = open.files.clone();
                let zoom = match &self.face {
                    Face::Picture(seen) => Some((seen.picture.size(), seen.zoom.clone())),
                    _ => None,
                };
                self.show(files, path.to_owned(), file, cx);
                // The same picture made anew is looked at as it was.
                if let (Some((size, zoom)), Face::Picture(seen)) = (zoom, &mut self.face)
                    && size == seen.picture.size()
                {
                    seen.zoom = zoom;
                }
            }
        }
    }

    /// Puts a freshly read version in: text, line endings and version move together, and the
    /// editor is clean again. The caret and the view stay where the reader is.
    fn take_disk(&mut self, file: FileText, cx: &mut Context<Self>) {
        let (text, bom) = file.without_bom();
        self.input.update(cx, |input, cx| input.set_text_keep_caret(text, cx));
        let saved = self.input.read(cx).text();
        if let Some(open) = &mut self.open {
            open.eol = file.eol;
            open.mixed_eol = file.mixed_eol;
            open.bom = bom;
            open.stamp = file.stamp;
            open.saved = saved;
            open.cut_off = None;
        }
        self.dirty = false;
        if self.reading {
            self.draw_face(false, cx);
        }
        self.colour(cx);
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).content();
        // Half a save on disk is not what was read, whatever the text is by now.
        self.dirty = self.open.as_ref().is_some_and(|o| o.saved != text || o.cut_off.is_some());
        self.colour(cx);
    }

    /// The syntax colours for the text as it is now, in the active theme, and the ground under what
    /// the find bar looks for.
    fn colour(&mut self, cx: &mut Context<Self>) {
        let lang = self.open.as_ref().map_or(Lang::Plain, |o| o.lang);
        let text = self.input.read(cx).content();
        let mut styles = highlights(text, lang, cx);
        let mut here = None;
        if let Some(bar) = self.find.as_mut().filter(|_| !self.reading) {
            bar.matches = find_text::matches(text, &bar.query);
            bar.count = bar.matches.len();
            bar.current = bar.current.filter(|at| *at < bar.count);
            here = bar.current.map(|at| bar.matches[at].clone());
            // A letter that stands everywhere marks nothing but the one stepped to.
            let few = bar.count <= MARKED_MAX;
            let hits = bar.matches.iter().map(|hit| (hit.clone(), here.as_ref() == Some(hit)));
            let ink = hsla(crate::theme::paper(cx).chrome.text);
            styles = FoundLook::of(cx).over(styles, hits.filter(|(_, here)| few || *here), ink);
        }
        self.input.update(cx, |input, cx| {
            input.set_highlights(styles, cx);
            input.set_found(here, cx);
        });
        cx.notify();
    }

    /// Writes the text off the UI thread over the version it came from (or over whatever is
    /// there, `expect` `Overwrite`), takes the written version as the one shown, then hands the
    /// outcome to `then`. One write at a time: a second one would assert the version the first
    /// is replacing, so it is dropped (a waiting `after_save` goes with the first).
    fn write(
        &mut self,
        expect: Option<SaveExpect>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Written, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.saving {
            return;
        }
        let Some(open) = &self.open else { return };
        if matches!(&open.files, Files::Here(folder) if is_under_way(&folder.to_string_lossy(), cx))
        {
            self.after_save = None;
            self.problem.set(RENAMING);
            return cx.notify();
        }
        let text = self.input.read(cx).text();
        let (files, path, eol) = (open.files.clone(), open.path.clone(), open.eol);
        let expect = expect.unwrap_or(SaveExpect::Stamp(open.stamp));
        let content = if open.bom { format!("{BOM}{text}") } else { text.to_string() };
        let (opened, cut_off) = (self.opened, open.cut_off.clone());
        self.saving = true;
        self.problem.clear();
        cx.notify();
        let written = cx.background_executor().spawn(async move {
            // What came of a save that broke off is the user's own: this one goes over it.
            let left = cut_off.filter(|_| expect != SaveExpect::Overwrite);
            let left = left.and_then(|sent| files.left_of(&path, &sent, eol));
            let expect = left.map_or(expect, SaveExpect::Stamp);
            (files.write(&path, &content, eol, expect), content)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (written, content) = written.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                let same = this.opened == opened;
                if let (true, Err(FileError::CutOff(_)), Some(open)) =
                    (same, &written, &mut this.open)
                {
                    open.cut_off = Some(content);
                    this.dirty = true;
                }
                let done = written.map(|stamp| {
                    // Closed or another file shown meanwhile: the write still happened, but
                    // what is shown now is not what it wrote.
                    if same && let Some(open) = &mut this.open {
                        open.stamp = stamp;
                        open.mixed_eol = false;
                        open.saved = text.clone();
                        open.cut_off = None;
                        this.dirty = this.input.read(cx).content() != text.as_str();
                    }
                });
                cx.notify();
                match &done {
                    // The file shown before: a continuation waiting is the file shown now's,
                    // whose own write this one held up.
                    _ if !same => {
                        if this.after_save.is_some() {
                            this.save_for_after(window, cx);
                        }
                    }
                    // Typed while it wrote: that is saved too before the panel moves on.
                    Ok(()) if this.after_save.is_some() && this.dirty => {
                        this.save_for_after(window, cx)
                    }
                    Ok(()) => {
                        if let Some(next) = this.after_save.take() {
                            window.defer(cx, next);
                        }
                    }
                    // The conflict dialog decides.
                    Err(FileError::Conflict) => {}
                    _ => this.after_save = None,
                }
                // The file shown before is not this one's to ask about.
                if same || !matches!(done, Err(FileError::Conflict)) {
                    then(this, done, window, cx);
                }
            });
        })
        .detach();
    }

    /// A save refused: a newer version on disk asks what to do, anything else says why.
    fn refused(&mut self, e: FileError, window: &mut Window, cx: &mut Context<Self>) {
        match e {
            FileError::Conflict => self.ask_conflict(window, cx),
            e => self.failed(e.to_string(), cx),
        }
    }

    /// `why` may hold what a server said.
    fn failed(&mut self, why: impl AsRef<str>, cx: &mut Context<Self>) {
        self.problem.set(visible_name(why.as_ref()));
        cx.notify();
    }

    /// Ctrl+S or Save: a refused save over a newer version asks what to do.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dirty {
            return;
        }
        self.write(None, window, cx, Self::written);
    }

    /// Saves before the panel moves on; `then` runs once the text as it is now is on disk, after
    /// this update (moving on resets this document): after a save already on its way, or the
    /// conflict dialog's Overwrite. Cancel, Reload or a failed save leave the panel where it is.
    pub fn save_then(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Window, &mut App) + 'static,
    ) {
        self.after_save = Some(Box::new(then));
        self.save_for_after(window, cx);
    }

    /// A write for `after_save`, which runs when it lands; a write already on its way runs it.
    fn save_for_after(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.write(None, window, cx, Self::written);
    }

    /// What a save came to: the head shows one that went through, its dot gone and Save faded.
    fn written(&mut self, done: Written, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = done {
            self.refused(e, window, cx);
        }
    }

    fn ask_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path().unwrap_or_default().to_owned();
        let cut_off = self.open.as_ref().is_some_and(|open| open.cut_off.is_some());
        let this = cx.weak_entity();
        let within = Some(self.at.within());
        ask_over(&visible_name(&path), cut_off, within, window, cx, move |choice, window, cx| {
            let _ = this.update(cx, |doc, cx| doc.resolve(choice, &path, window, cx));
        });
    }

    fn resolve(
        &mut self,
        choice: Conflict,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The file may have been closed or another opened while the dialog was up.
        if self.path() != Some(path) {
            return;
        }
        match choice {
            Conflict::Cancel => {
                self.after_save = None;
                self.failed("Not saved: the file changed on disk", cx);
            }
            // The one place a save goes over whatever is there, and only by name.
            Conflict::Overwrite => {
                let expect = Some(SaveExpect::Overwrite);
                self.write(expect, window, cx, |this, done, _, cx| {
                    if let Err(e) = done {
                        this.failed(e.to_string(), cx);
                    }
                });
            }
            Conflict::Reload => {
                self.after_save = None;
                self.reload(cx);
            }
        }
    }

    /// The version on disk in place of the text, read off the UI thread.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        let (files, path, opened) = (open.files.clone(), open.path.clone(), self.opened);
        self.problem.clear();
        let read = cx.background_executor().spawn(async move { files.read(&path) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.opened != opened {
                    return;
                }
                match read {
                    Ok(file) => this.take_disk(file, cx),
                    // The text in the editor is the only copy left: it stays.
                    Err(_) => this.failed("Could not reload the file", cx),
                }
            });
        })
        .detach();
    }

    fn on_save(&mut self, _: &Save, window: &mut Window, cx: &mut Context<Self>) {
        self.save(window, cx);
    }

    /// Esc undoes one thing at a time: the find bar, what is marked, then the keyboard is the
    /// list's again. It never closes a text one can write in.
    fn on_leave(&mut self, _: &LeaveFile, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_some() {
            self.on_close_find(&CloseFind, window, cx);
        } else if let Some(page) = self.read_page().cloned() {
            if !page.update(cx, |page, cx| page.unmark(cx)) {
                cx.emit(DocOut::ToList);
            }
        } else if !self.is_written() || !unmark(&self.input, cx) {
            cx.emit(DocOut::ToList);
        }
    }

    /// The find chord (`tryOpenFind`): the bar over the open file, its query selected and searched
    /// again from the caret.
    fn open_find(&mut self, _: &FindInFile, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_none() || !(self.is_written() || self.read_page().is_some()) {
            return;
        }
        self.show_find(cx);
        let Some(field) = self.find.as_ref().map(|f| f.field.clone()) else { return };
        window.focus(&field.focus_handle(cx), cx);
        field.update(cx, |f, cx| f.select_all(cx));
        let query = field.read(cx).text(cx).to_string();
        self.run_find(query, cx);
    }

    /// The find bar on `words`, at the first of them from `line` on.
    pub fn find_from(&mut self, line: u32, words: &str, cx: &mut Context<Self>) {
        self.go_to(line, None, cx);
        self.show_find(cx);
        let Some(bar) = &mut self.find else { return };
        // Known already when the field reports the change.
        bar.query = words.to_owned();
        bar.field.clone().update(cx, |field, cx| field.set_text(words, cx));
        self.run_find(words.to_owned(), cx);
    }

    /// The find bar, empty where there was none.
    fn show_find(&mut self, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let field = cx.new(|cx| {
                let opts = TextFieldOptions {
                    size: UiSize::Compact,
                    placeholder: "Find in file\u{2026}".into(),
                    ..TextFieldOptions::default()
                };
                // The terminal's find field.
                TextField::new(opts, cx).look(FieldLook::Find)
            });
            let typed = cx.subscribe(&field, |this, field, event, cx| {
                let query = field.read(cx).text(cx).to_string();
                match event {
                    // Live; only a real change (Enter also reaches the field as a character the
                    // single line drops, reported as a change).
                    TextFieldEvent::Changed => {
                        if this.find.as_ref().is_some_and(|f| f.query != query) {
                            this.run_find(query, cx);
                        }
                    }
                    TextFieldEvent::Submit => this.step_find(true, cx),
                }
            });
            self.find = Some(FindBar {
                field,
                matches: Vec::new(),
                count: 0,
                current: None,
                query: String::new(),
                _typed: typed,
            });
        }
    }

    /// A typed query (`runFind`): its matches, from the first at or after the caret.
    fn run_find(&mut self, query: String, cx: &mut Context<Self>) {
        if let Some(page) = self.read_page().cloned() {
            let (count, first) = page.update(cx, |page, cx| page.look_for(&query, cx));
            if let Some(bar) = &mut self.find {
                (bar.count, bar.current, bar.query) = (count, first, query);
            }
            return self.show_match(cx);
        }
        let from = self.input.read(cx).selection().start;
        let text = self.input.read(cx).text();
        let Some(bar) = &mut self.find else { return };
        bar.query = query;
        bar.current = find_text::first_from(&find_text::matches(&text, &bar.query), from);
        self.colour(cx);
        self.show_match(cx);
    }

    /// Enter / Shift+Enter (`stepFind`): the next or previous match, round the end, in the text
    /// as it is now.
    fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text();
        let read = self.read_page().map(|page| page.read(cx).count());
        let Some(bar) = &mut self.find else { return };
        if read.is_none() {
            bar.matches = find_text::matches(&text, &bar.query);
        }
        bar.count = read.unwrap_or(bar.matches.len());
        bar.current = find_text::step(bar.count, bar.current, forward);
        if read.is_none() {
            self.colour(cx);
        }
        self.show_match(cx);
    }

    /// The current match selected and in view; the keys stay in the find field.
    fn show_match(&mut self, cx: &mut Context<Self>) {
        let Some(bar) = &self.find else { return };
        if let Some(page) = self.read_page().cloned() {
            if let Some(current) = bar.current {
                page.update(cx, |page, cx| page.show_hit(current, cx));
            }
        } else if let Some(m) = bar.current.and_then(|i| bar.matches.get(i)).cloned() {
            self.input.update(cx, |input, cx| input.select_into_view(m, cx));
        }
        cx.notify();
    }

    fn on_find_prev(&mut self, _: &FindPrev, _: &mut Window, cx: &mut Context<Self>) {
        self.step_find(false, cx);
    }

    /// Esc with the find bar open: it goes, the caret in the text takes the keys.
    fn on_close_find(&mut self, _: &CloseFind, window: &mut Window, cx: &mut Context<Self>) {
        self.close_find(cx);
        window.focus(&self.focus(cx), cx);
        cx.notify();
    }

    fn close_find(&mut self, cx: &mut Context<Self>) {
        let was_open = self.find.take().is_some();
        if let Some(page) = self.read_page().cloned() {
            page.update(cx, |page, cx| _ = page.look_for("", cx));
        } else if was_open {
            self.colour(cx);
        }
    }

    fn find_bar(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Placed {
        let Some(bar) = &self.find else { return Placed::default() };
        let count = (bar.current, bar.count);
        let this = cx.weak_entity();
        let pressed = move |press, window: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                if press == FindPress::Close {
                    return this.on_close_find(&CloseFind, window, cx);
                }
                // The keyboard stays in the field.
                if let Some(bar) = &this.find {
                    window.focus(&bar.field.focus_handle(cx), cx);
                }
                this.step_find(press == FindPress::Next, cx);
            });
        };
        let bar = find_bar(Over::Document, bar.field.clone(), &bar.query, count, true, t, pressed);
        let bar = bar.debug_selector(|| "file-find".into()).key_context(FIND_CONTEXT);
        placed(bar, self.room.get().size.width)
    }

    /// The document's head and what went wrong, with its keys; what shows goes under them.
    fn framed(&self, head: Div, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let clear = cx.listener(|this, _: &Pressed, _, cx| {
            this.problem.clear();
            cx.notify();
        });
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_save))
            .on_action(cx.listener(Self::on_leave))
            .on_action(cx.listener(Self::on_tab))
            .on_action(cx.listener(Self::on_outdent))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_mark_all))
            .on_action(cx.listener(Self::on_switch))
            .on_action(cx.listener(Self::open_find))
            .on_action(cx.listener(Self::on_find_prev))
            .on_action(cx.listener(Self::on_close_find))
            .on_key_down(cx.listener(Self::on_face_key))
            .size_full()
            .flex()
            .flex_col()
            .child(head.relative().child(probe(&self.room)))
            .children(self.problem.row("file-problem", t, clear))
    }

    /// Tab moves the text in while the caret is there, and moves on elsewhere.
    fn on_tab(&mut self, _: &InsertTab, window: &mut Window, cx: &mut Context<Self>) {
        self.indent(false, window, cx);
    }

    fn on_outdent(&mut self, _: &Outdent, window: &mut Window, cx: &mut Context<Self>) {
        self.indent(true, window, cx);
    }

    fn indent(&mut self, out: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.read(cx).is_focused(window) {
            self.input.update(cx, |input, cx| input.indent(out, cx));
        } else {
            cx.propagate();
        }
    }
}

/// The tooltip of the switch between what a file shows and its text.
const FACES_TIP: &str = if cfg!(target_os = "macos") {
    "What it shows, or its text (Cmd+E)"
} else {
    "What it shows, or its text (Ctrl+E)"
};

/// `text`'s syntax colours as `lang`, in the active theme: none for a large text. The Files and
/// the SFTP editor's.
pub(crate) fn highlights(text: &str, lang: Lang, cx: &App) -> Vec<(Range<usize>, HighlightStyle)> {
    if text.len() > HIGHLIGHT_MAX {
        return Vec::new();
    }
    let paper = crate::theme::paper(cx);
    highlight(text, lang).into_iter().map(|t| (t.range, token_style(&paper, t.kind))).collect()
}

/// How a piece of code of this kind is drawn.
pub(crate) fn token_style(palette: &Palette, kind: Kind) -> HighlightStyle {
    HighlightStyle {
        color: Some(hsla(palette.syntax_colour(kind))),
        font_style: (kind == Kind::Comment).then_some(FontStyle::Italic),
        font_weight: (kind == Kind::Heading).then_some(FontWeight::SEMIBOLD),
        ..HighlightStyle::default()
    }
}

/// Under the text of a file that mixes line endings: it cannot come back byte for byte, said
/// before the save rather than by the next `git diff`.
pub(crate) fn mixed_eol_line(eol: Eol, t: &ChromeTheme) -> Div {
    div()
        .flex_none()
        .px(px(EDGE))
        .py(px(tokens::SPACE_SM))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_faint))
        .child(format!("Mixed line endings. Saving uses {}", eol.label()))
}

impl Render for FileDoc {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = crate::theme::paper(cx).chrome;
        let path = visible_name(self.path().unwrap_or_default());
        let (folder, name) = match path.rsplit_once('/') {
            Some((folder, name)) => (Some(folder.to_owned().into()), name.to_owned()),
            None => (None, path),
        };
        let this = cx.weak_entity();
        let rename = move |_: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |_, cx| cx.emit(DocOut::Rename));
        };
        let head = DocHead {
            id: "file-head",
            name: name.into(),
            place: folder,
            dirty: self.dirty,
            on_name_twice: Some(Box::new(rename)),
        };
        let more = nav_button("file-more", icons::MORE, &t).child(menu_anchor(Align::Right));
        let more = more.debug_selector(|| "file-more".into()).on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, e: &MouseDownEvent, _, cx| cx.emit(DocOut::Menu(e.position))),
        );
        let close = IconButton::close("file-close", IconKind::Header)
            .chrome(t)
            .on_press(cx.listener(|_, _: &Pressed, _, cx| cx.emit(DocOut::Close)));
        let save = save_button("file-save", self.dirty).on_press(cx.listener(
            |this, _: &Pressed, window, cx| {
                // The keyboard stays with the text.
                window.focus(&this.input.focus_handle(cx), cx);
                this.save(window, cx);
            },
        ));
        let mut buttons = Vec::new();
        if let Some(page) = self.read_page()
            && let (done, all @ 1..) = page.read(cx).tasks()
        {
            let says = div()
                .pr(px(tokens::SPACE_SM))
                .whitespace_nowrap()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(format!("{done} of {all} done"));
            buttons.push(says.into_any_element());
        }
        if self.has_faces() {
            let faces = [("View", self.reading), ("Edit", !self.reading)];
            let faces = segmented("file-faces", &faces, &t, {
                let this = cx.weak_entity();
                move |at, window, cx| {
                    let _ = this.update(cx, |this, cx| this.set_reading(at == 0, window, cx));
                }
            });
            buttons.push(Tip::new("file-faces-tip", FACES_TIP, faces).into_any_element());
        }
        if self.is_written() || self.dirty {
            buttons.push(Tip::new("file-save-tip", SAVE_TIP, save).into_any_element());
        }
        buttons.push(Tip::new("file-more-tip", "More", more).into_any_element());
        buttons.push(Tip::new("file-close-tip", close_tip(cx), close).into_any_element());
        let head = head.draw(&t, buttons);
        let mixed = self.open.as_ref().filter(|o| o.mixed_eol).map(|o| o.eol);
        let face = match &self.face {
            Face::Text(_) if !self.reading => None,
            Face::Text(_) if self.page.is_some() => {
                self.page.clone().map(|page| page.into_any_element())
            }
            Face::Picture(seen) | Face::Text(Some(seen)) => {
                Some(self.render_picture(seen, &t, cx).into_any_element())
            }
            Face::Other(why) => self.render_other(*why, &t, cx),
            // It is drawn just now.
            Face::Text(None) => Some(div().into_any_element()),
        };
        let finder = self.find_bar(&t, cx);
        let framed = self.framed(head, &t, cx).children(finder.line);
        if let Some(face) = face {
            let face = div().relative().flex_1().min_h(px(0.0)).child(face);
            return framed.child(face.children(finder.over));
        }
        let body = div()
            .debug_selector(|| "file-text".into())
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .child(
                div()
                    .size_full()
                    .px(px(EDGE))
                    .py(px(tokens::SPACE_SM))
                    .font_family(trunkr_ui::mono_font())
                    .text_size(px(tokens::UI_FONT_SM))
                    .line_height(relative(1.5))
                    .text_color(hsla(t.text))
                    .child(self.input.clone()),
            )
            .children(finder.over);
        framed.child(body).children(mixed.map(|eol| mixed_eol_line(eol, &t)))
    }
}

#[cfg(test)]
mod doc_tests {
    use super::*;
    use crate::config::AppConfig;
    use gpui::{TestAppContext, VisualTestContext};
    use std::cell::Cell;
    use std::rc::Rc;
    use trunkr_core::workspace_files::read_file;

    /// A document showing `text` as `a.txt`, in a window of its own with the app's keys, its own
    /// focus taken.
    fn doc_showing<'a>(
        text: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<FileDoc>, &'a mut VisualTestContext, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), text).unwrap();
        cx.update(|cx| {
            let platform = trunkr_config::repair::Platform::current();
            cx.set_global(AppConfig(trunkr_config::store::ConfigFile::detached(platform)));
            crate::bind_all_keys(cx);
        });
        let (doc, cx) = cx.add_window_view(FileDoc::new);
        let file = read_file(dir.path(), "a.txt").unwrap();
        cx.update(|window, cx| {
            window.activate_window();
            doc.update(cx, |d, cx| {
                d.show(dir.path().to_owned(), "a.txt".into(), file, cx);
                window.focus(&d.focus(cx), cx);
            });
        });
        draw(cx);
        (doc, cx, dir)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    fn press(cx: &mut VisualTestContext, keys: &str) {
        cx.simulate_keystrokes(keys);
        draw(cx);
    }

    /// The selection in the text, and the count beside the field.
    fn state(doc: &Entity<FileDoc>, cx: &mut VisualTestContext) -> (Range<usize>, Option<String>) {
        cx.update(|_, cx| {
            let d = doc.read(cx);
            let count = d
                .find
                .as_ref()
                .map(|f| find_text::count_label(&f.query, f.current, f.matches.len()));
            (d.input.read(cx).selection(), count)
        })
    }

    #[gpui::test]
    fn the_find_chord_searches_the_open_file_and_esc_closes_only_the_bar(cx: &mut TestAppContext) {
        let (doc, cx, _dir) = doc_showing("one Two two\nTWO", cx);
        let chord = crate::resolved_bindings(None)
            .chord(trunkr_core::keybindings::Action::Find)
            .and_then(|c| trunkr_core::keybindings::keystroke_of(c, cfg!(windows)))
            .expect("find has a chord");
        press(cx, &chord);
        assert_eq!(state(&doc, cx).1.as_deref(), Some(""), "the bar is not up");
        cx.simulate_input("two");
        draw(cx);
        assert_eq!(state(&doc, cx), (4..7, Some("1/3".into())));
        press(cx, "enter");
        assert_eq!(state(&doc, cx), (8..11, Some("2/3".into())));
        press(cx, "enter");
        press(cx, "enter");
        assert_eq!(state(&doc, cx), (4..7, Some("1/3".into())), "it goes round");
        press(cx, "shift-enter");
        assert_eq!(state(&doc, cx), (12..15, Some("3/3".into())));
        // Esc in the field closes the bar; the file stays open.
        press(cx, "escape");
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert!(d.find.is_none());
            assert!(d.is_open(), "Esc in the find field closed the file");
        });
    }

    /// Esc in a file one writes in undoes one thing at a time and never closes the file: the find
    /// bar, what is marked, and then the keyboard goes back to the list.
    #[gpui::test]
    fn esc_in_the_text_ends_in_the_list_and_closes_nothing(cx: &mut TestAppContext) {
        let (doc, cx, _dir) = doc_showing("one two", cx);
        let asked = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = asked.clone();
        let _heard = cx.update(|_, cx| {
            cx.subscribe(&doc, move |_, out, _| {
                seen.borrow_mut().push(matches!(out, DocOut::ToList));
            })
        });
        cx.update(|window, cx| {
            doc.update(cx, |d, cx| {
                d.type_text("x", cx);
                d.open_find(&FindInFile, window, cx);
                d.input.update(cx, |input, cx| input.select(0..3, cx));
                window.focus(&d.focus(cx), cx);
            });
        });
        draw(cx);
        press(cx, "escape");
        cx.update(|_, cx| assert!(doc.read(cx).find.is_none(), "the find bar stayed"));
        assert_eq!(state(&doc, cx).0, 0..3);
        press(cx, "escape");
        assert_eq!(state(&doc, cx).0, 3..3);
        assert!(asked.borrow().is_empty());
        press(cx, "escape");
        assert_eq!(*asked.borrow(), [true]);
        cx.update(|_, cx| assert!(doc.read(cx).is_open() && doc.read(cx).dirty));
    }

    /// WHEN Enter is pressed in a line that stands further in, THEN the new one does too; Tab and
    /// Shift+Tab move all marked lines, and undo takes that back at once.
    #[gpui::test]
    fn code_keeps_its_indent(cx: &mut TestAppContext) {
        let (doc, cx, _dir) = doc_showing(
            "fn a() {
    one();
    two();
}
",
            cx,
        );
        let text = |cx: &mut VisualTestContext| doc.read_with(cx, |d, cx| d.text(cx).to_string());
        let mark = |range: Range<usize>, cx: &mut VisualTestContext| {
            doc.update(cx, |d, cx| d.input.update(cx, |input, cx| input.select(range, cx)));
        };
        mark(19..19, cx);
        press(cx, "enter");
        cx.simulate_input("more();");
        assert_eq!(
            text(cx),
            "fn a() {
    one();
    more();
    two();
}
"
        );
        let was = text(cx);
        mark(12..40, cx);
        press(cx, "tab");
        let further = "fn a() {
        one();
        more();
        two();
}
";
        assert_eq!(text(cx), further);
        press(cx, "shift-tab");
        press(cx, "shift-tab");
        assert_eq!(
            text(cx),
            "fn a() {
one();
more();
two();
}
"
        );
        press(cx, "secondary-z secondary-z");
        assert_eq!(text(cx), further);
        press(cx, "secondary-z");
        assert_eq!(text(cx), was);
    }

    /// In a narrow file the field gives way: what is typed in it stays in view, and so do the
    /// file's first lines.
    #[gpui::test]
    fn the_find_bar_stays_inside_a_narrow_file(cx: &mut TestAppContext) {
        let (doc, cx, _dir) = doc_showing("one two", cx);
        for width in [900.0, 330.0, 240.0] {
            cx.simulate_resize(gpui::size(px(width), px(400.0)));
            cx.update(|window, cx| doc.update(cx, |d, cx| d.open_find(&FindInFile, window, cx)));
            draw(cx);
            let bar = cx.debug_bounds("file-find").expect("the bar is not up");
            assert!(bar.left() >= px(0.0) && bar.right() <= px(width), "{width}: {bar:?}");
            let text = cx.debug_bounds("file-text").unwrap();
            assert_eq!(bar.bottom() <= text.top(), width < 560.0, "{width}: {bar:?} {text:?}");
            press(cx, "escape");
        }
    }

    /// `text` typed at the start of the file, then saved over the disk.
    fn type_at_start_and_save(text: &str, doc: &Entity<FileDoc>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| doc.update(cx, |d, cx| d.type_text(text, cx)));
        cx.update(|window, cx| doc.update(cx, |d, cx| d.overwrite_for_test(window, cx)));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn typing_at_the_start_of_a_bom_file_keeps_the_bom_in_front(cx: &mut TestAppContext) {
        let (doc, cx, dir) = doc_showing("\u{feff}hi\n", cx);
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(d.text(cx).as_str(), "hi\n", "the mark is in the text");
            assert_eq!(d.caret(cx), 0..0);
            assert!(!d.is_dirty());
        });
        type_at_start_and_save("x", &doc, cx);
        let bytes = std::fs::read(dir.path().join("a.txt")).unwrap();
        assert_eq!(bytes, b"\xef\xbb\xbfxhi\n", "the mark moved or went");
    }

    #[gpui::test]
    fn a_file_without_a_bom_gets_none(cx: &mut TestAppContext) {
        let (doc, cx, dir) = doc_showing("hi\n", cx);
        type_at_start_and_save("x", &doc, cx);
        assert_eq!(std::fs::read(dir.path().join("a.txt")).unwrap(), b"xhi\n");
    }

    #[gpui::test]
    fn a_crlf_file_opens_clean_and_saves_crlf_throughout(cx: &mut TestAppContext) {
        let (doc, cx, dir) = doc_showing("a\r\nb\r\n", cx);
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert_eq!(d.text(cx).as_str(), "a\nb\n");
            assert!(!d.is_dirty(), "a CRLF file opened with unsaved changes");
        });
        type_at_start_and_save("x", &doc, cx);
        assert_eq!(std::fs::read(dir.path().join("a.txt")).unwrap(), b"xa\r\nb\r\n");
    }

    /// A file that mixes line endings says so under its text until a save has written one of them.
    #[gpui::test]
    fn mixed_line_endings_are_said_until_saved(cx: &mut TestAppContext) {
        let (doc, cx, _dir) = doc_showing("a\r\nb\nc\n", cx);
        let mixed = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| doc.read(cx).open.as_ref().is_some_and(|o| o.mixed_eol))
        };
        assert!(mixed(cx));
        type_at_start_and_save("x", &doc, cx);
        assert!(!mixed(cx), "still said once one ending is written");
    }

    /// A save the disk refuses is said under the head until the next one; one that works says
    /// nothing, the head shows it.
    #[gpui::test]
    fn a_refused_save_is_said_until_the_next_one(cx: &mut TestAppContext) {
        let (doc, cx, dir) = doc_showing("one\n", cx);
        let problem = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| doc.read(cx).problem.text().map(str::to_owned))
        };
        cx.update(|_, cx| doc.update(cx, |d, cx| d.type_text("x", cx)));
        std::fs::write(dir.path().join("a.txt"), "theirs, longer\n").unwrap();
        cx.update(|window, cx| {
            doc.update(cx, |d, cx| d.resolve(Conflict::Cancel, "a.txt", window, cx))
        });
        assert_eq!(problem(cx).as_deref(), Some("Not saved: the file changed on disk"));
        draw(cx);
        cx.update(|window, cx| {
            doc.update(cx, |d, cx| d.resolve(Conflict::Overwrite, "a.txt", window, cx))
        });
        cx.run_until_parked();
        assert_eq!(problem(cx), None);
        assert!(!cx.update(|_, cx| doc.read(cx).is_dirty()));
    }

    /// A save that lost its connection left a stump on the server. The next one goes over it with no
    /// question, and over nobody else's text.
    #[gpui::test]
    fn a_save_goes_over_what_the_last_one_left_half_written(cx: &mut TestAppContext) {
        let (doc, cx, dir) = doc_showing("one\n", cx);
        let file = dir.path().join("a.txt");
        let root = dir.path().to_str().unwrap().to_owned();
        let there = Files::There { fs: std::sync::Arc::new(trunkr_sftp::LocalFs::default()), root };
        cx.update(|_, cx| {
            doc.update(cx, |d, cx| {
                d.open.as_mut().unwrap().cut_off = Some("long one\n".into());
                d.go_over(there, cx);
                let says = Some("Your last save was cut off. Save again");
                assert_eq!(d.problem.text(), says);
                // Back at the text as it was read: the stump is still there.
                d.type_text("x", cx);
                d.input.update(cx, |input, cx| input.set_text("one\n", cx));
                d.edited(cx);
                assert!(d.is_dirty() && d.clean_file().is_none());
                d.type_text("my ", cx);
            })
        });
        let save = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| doc.update(cx, |d, cx| d.save(window, cx)));
            cx.run_until_parked();
            std::fs::read_to_string(&file).unwrap()
        };
        std::fs::write(&file, "theirs\n").unwrap();
        assert_eq!(save(cx), "theirs\n", "somebody else's text");
        assert!(cx.update(|_, cx| doc.read(cx).is_dirty()));
        std::fs::write(&file, "long").unwrap();
        assert_eq!(save(cx), "one\nmy ");
        cx.update(|_, cx| {
            let d = doc.read(cx);
            assert!(!d.is_dirty() && d.open.as_ref().unwrap().cut_off.is_none());
        });
    }

    /// A continuation for `save_then` and whether it ran.
    fn moved_on() -> (Rc<Cell<bool>>, impl FnOnce(&mut Window, &mut App) + 'static) {
        let moved = Rc::new(Cell::new(false));
        let flag = moved.clone();
        (moved, move |_: &mut Window, _: &mut App| flag.set(true))
    }

    #[gpui::test]
    fn a_save_before_moving_on_survives_the_conflict_dialog(cx: &mut TestAppContext) {
        let (doc, cx, dir) = doc_showing("one\n", cx);
        let file = dir.path().join("a.txt");
        // An agent wrote the file meanwhile.
        std::fs::write(&file, "theirs, longer\n").unwrap();
        cx.update(|_, cx| doc.update(cx, |d, cx| d.type_text("x", cx)));
        let (moved, then) = moved_on();
        cx.update(|window, cx| doc.update(cx, |d, cx| d.save_then(window, cx, then)));
        cx.run_until_parked();
        assert!(!moved.get(), "it moved on over a newer version");
        // Overwrite, in the dialog no test window has.
        cx.update(|window, cx| {
            doc.update(cx, |d, cx| d.resolve(Conflict::Overwrite, "a.txt", window, cx))
        });
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "xone\n");
        assert!(moved.get(), "the switch was lost after Overwrite");
    }

    #[gpui::test]
    fn a_save_before_moving_on_waits_for_one_on_its_way(cx: &mut TestAppContext) {
        let (doc, cx, dir) = doc_showing("one\n", cx);
        cx.update(|_, cx| doc.update(cx, |d, cx| d.type_text("x", cx)));
        let (moved, then) = moved_on();
        cx.update(|window, cx| {
            doc.update(cx, |d, cx| {
                // Ctrl+S, still writing when more is typed and the switch asks to save.
                d.save(window, cx);
                d.type_text("y", cx);
                d.save_then(window, cx, then);
            })
        });
        cx.run_until_parked();
        let on_disk = std::fs::read_to_string(dir.path().join("a.txt")).unwrap();
        assert_eq!(on_disk, "xyone\n", "what was typed during the save was lost");
        assert!(moved.get(), "the switch was lost behind the save on its way");
        cx.update(|_, cx| assert!(!doc.read(cx).is_dirty()));
    }

    #[gpui::test]
    fn a_save_of_the_file_shown_before_does_not_drop_the_one_shown_now(cx: &mut TestAppContext) {
        let (doc, cx, dir) = doc_showing("one\n", cx);
        std::fs::write(dir.path().join("b.txt"), "bee\n").unwrap();
        let b = read_file(dir.path(), "b.txt").unwrap();
        cx.update(|_, cx| doc.update(cx, |d, cx| d.type_text("x", cx)));
        let (moved, then) = moved_on();
        cx.update(|window, cx| {
            doc.update(cx, |d, cx| {
                // a.txt's Ctrl+S is still writing when b.txt is shown, typed into, and the
                // switch asks to save it.
                d.save(window, cx);
                d.show(dir.path().to_owned(), "b.txt".into(), b, cx);
                d.type_text("y", cx);
                d.save_then(window, cx, then);
            })
        });
        cx.run_until_parked();
        let on_disk = std::fs::read_to_string(dir.path().join("b.txt")).unwrap();
        assert_eq!(on_disk, "ybee\n", "b.txt's save went with a.txt's");
        assert!(moved.get(), "the switch was lost behind the other file's save");
    }
}
