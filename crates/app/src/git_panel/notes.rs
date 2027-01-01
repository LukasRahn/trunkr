//! Notes on the lines of a diff, from the list on this device to the agent that gets them: the card
//! one is written in, the strip under the diff that counts, copies and sends them, and the way of a
//! text of the panel's to an agent of the checkout.
//!
//! What a note says is the user's own. So nothing but Cancel, Esc and Delete drops what was typed: a
//! card that is left behind keeps its text as a note.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, Focusable, Global, KeyBinding, Pixels, Point,
    ScrollStrategy, SharedString, Subscription, Task, Window, actions, div, prelude::*, px,
    relative,
};
use trunkr_config::atomic::write_atomic;
use trunkr_core::agents::AgentDef;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::folder_move::Moves;
use trunkr_core::layout::PaneId;
use trunkr_core::placement::Align;
use trunkr_core::sftp::visible_name;
use trunkr_git::graph::Oid;
use trunkr_git::notes::{Found, InCommit, Lines, MAX_TEXT, Note, Notes, find, message, numbers};
use trunkr_git::run::Watch;
use trunkr_git::service::RepoAt;
use trunkr_ui::{
    AreaLook, Button, ButtonVariant, MenuFamily, MenuItem, Pressed, Size, TextArea, TextFieldEvent,
    Tip, confirm, flash, flash_refused, hsla, menu_anchor, open_dropdown, open_dropdown_above, rpx,
    ui_font,
};

use super::changes::{Group, find as find_file, grouped, split};
use super::diff::{Columns, DiffDoc, DiffOut, LINE, Sheet, Subject};
use super::history::Picked;
use super::{GitPanel, keeps_keys};
use crate::folder_move::NOTES_FILE;
use crate::icons;
use crate::workspace::{Workspace, git_on};

actions!(git_notes, [SaveNote, DropNote]);

/// The key context of the card.
const CONTEXT: &str = "GitNote";

/// Bound with the app's own keys (`bind_all_keys`).
pub(super) fn bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("secondary-enter", SaveNote, Some(CONTEXT)),
        KeyBinding::new("escape", DropNote, Some(CONTEXT)),
    ]
}

/// How long after its last change the list is written.
const SAVE_AFTER: Duration = Duration::from_millis(300);
/// How long the button says what became of the notes.
const SAID: Duration = Duration::from_secs(2);
/// How long the notes' files are looked at before a list opens or a message goes. The notes of those
/// that are left count as standing where they were.
const LOOK: Duration = Duration::from_secs(2);
/// The room a card gets under its line: what it takes with a text of many lines.
const CARD_ROOM: f32 = 220.0;
/// How wide it is at least: its three buttons side by side.
const CARD_LEAST: f32 = 240.0;
/// Of a note's text its row in the list shows no more.
const SHORT: usize = 60;
/// The most files a request names.
const MAX_NAMED: usize = 50;

pub(super) const NO_AGENT: &str = "Start an agent in this worktree";
const NONE_LEFT: &str = "No conflicts left";

/// The list of all notes, as it is in `git-notes.json`. Without a data folder, or when that file is
/// not to be written over, it lives as long as the app.
struct Store {
    notes: Notes,
    file: Option<PathBuf>,
    /// Counts the changes, and up to which one the list was given to be written.
    changes: u64,
    given: u64,
    /// The number of the list in the file: two writes may run at once.
    written: Arc<Mutex<u64>>,
    /// Writes it once [`SAVE_AFTER`] is over; a further change puts a new one in its place.
    saving: Task<()>,
}

impl Global for Store {}

/// A list to be written.
pub(crate) struct Unsaved {
    pub(super) file: PathBuf,
    pub(super) text: String,
    /// Counts the lists; `written` is the number of the one in the file.
    pub(super) number: u64,
    pub(super) written: Arc<Mutex<u64>>,
}

impl Unsaved {
    pub(crate) fn save(self) {
        self.is_saved();
    }

    /// Writes it; `false`: the file does not have it.
    pub(crate) fn is_saved(&self) -> bool {
        let mut written = self.written.lock().unwrap_or_else(|e| e.into_inner());
        if *written >= self.number {
            return true;
        }
        let saved = write_atomic(&self.file, self.text.as_bytes());
        match &saved {
            Ok(()) => *written = self.number,
            Err(e) => log::error!("{}: not saved: {e}", self.file.display()),
        }
        saved.is_ok()
    }
}

impl Store {
    fn unsaved(&mut self) -> Option<Unsaved> {
        let file = self.file.clone()?;
        let number = self.changes;
        let new = std::mem::replace(&mut self.given, number) != number;
        let written = self.written.clone();
        new.then(|| Unsaved { file, text: self.notes.to_json(), number, written })
    }
}

/// The list in `file`. One that does not read is moved aside, for whoever wants to look into it.
/// `None`: it could not be moved, and is not to be written over.
pub(super) fn read<T: Default>(file: &Path, parse: fn(&str) -> Option<T>) -> Option<T> {
    let list = match std::fs::read_to_string(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(T::default()),
        read => read.ok().and_then(|text| parse(&text)),
    };
    if list.is_some() {
        return list;
    }
    let name = file.display();
    log::warn!("{name}: does not read and is moved aside");
    let moved = std::fs::rename(file, file.with_extension("json.bad"));
    moved.map(|()| T::default()).map_err(|e| log::error!("{name}: not moved: {e}")).ok()
}

fn load(cx: &mut App) {
    if cx.has_global::<Store>() {
        return;
    }
    let file = crate::config::data_dir(cx).map(|folder| folder.join(NOTES_FILE));
    let notes = file.as_deref().map(|file| read(file, Notes::parse));
    let file = file.filter(|_| !matches!(notes, Some(None)));
    let mut notes = notes.flatten().unwrap_or_default();
    notes.expire(epoch_now_ms());
    let (written, saving) = (Arc::default(), Task::ready(()));
    cx.set_global(Store { notes, file, changes: 0, given: 0, written, saving });
    cx.on_app_quit(|cx| {
        if let Some(unsaved) = cx.global_mut::<Store>().unsaved() {
            unsaved.save();
        }
        std::future::ready(())
    })
    .detach();
}

/// The notes. Asking for them tells no observer.
pub(crate) fn all(cx: &mut App) -> &Notes {
    load(cx);
    &cx.global::<Store>().notes
}

/// Changes the notes with `edit`, and saves them a moment later, off the UI thread.
pub(crate) fn change<R>(cx: &mut App, edit: impl FnOnce(&mut Notes) -> R) -> R {
    load(cx);
    let done = edit(&mut cx.global_mut::<Store>().notes);
    let saving = cx.spawn(async move |cx| {
        cx.background_executor().timer(SAVE_AFTER).await;
        if let Some(unsaved) = cx.update(|cx| cx.global_mut::<Store>().unsaved()) {
            // Apart from this task: a change while it writes must not end it.
            cx.background_executor().spawn(async move { unsaved.save() }).detach();
        }
    });
    let store = cx.global_mut::<Store>();
    store.changes += 1;
    store.saving = saving;
    done
}

/// Writes what is not written yet: the app ends.
pub(crate) fn save_notes(cx: &mut App) {
    load(cx);
    if let Some(unsaved) = cx.global_mut::<Store>().unsaved() {
        unsaved.save();
    }
}

/// Another view that shows notes: `does` hears of every change of the list.
pub(crate) fn follow<V: 'static>(
    cx: &mut Context<V>,
    does: impl FnMut(&mut V, &mut Context<V>) + 'static,
) {
    cx.observe_global::<Store>(does).detach();
}

/// The document follows the list, whoever changes it.
pub(super) fn watch(cx: &mut Context<DiffDoc>) {
    cx.observe_global::<Store>(|doc, cx| doc.look_at_notes(cx)).detach();
}

/// The checkout `root` ([`RepoAt::key`]) is gone. Another one may get its folder, and these notes
/// are not for it.
pub(super) fn take_notes(root: &str, cx: &mut App) -> Vec<Note> {
    let has_some = all(cx).of(root).next().is_some();
    if has_some { change(cx, |notes| notes.take(root)) } else { Vec::new() }
}

/// The checkout of `notes` is there again.
pub(super) fn give_notes(notes: Vec<Note>, cx: &mut App) {
    if !notes.is_empty() {
        change(cx, |all| all.give(notes));
    }
}

/// The notes on the checkouts in the folders of `moves` are on them under their new names. What there is
/// to be written now, if the list has a file.
pub(super) fn move_roots(moves: &Moves, cx: &mut App) -> Option<Unsaved> {
    change(cx, |notes| notes.move_roots(moves));
    cx.global_mut::<Store>().unsaved()
}

/// The notes of the file on screen, and what is being picked and written.
#[derive(Default)]
pub(super) struct Noted {
    pub(super) marks: Vec<Mark>,
    pub(super) card: Option<Card>,
    /// The rows a drag down the gutter goes over: the one it began at, and the one under the mouse.
    pub(super) pick: Option<(usize, usize)>,
    /// The note whose card opens once the diff was read.
    wants: Option<u64>,
}

/// A note as the rows show it.
pub(super) struct Mark {
    pub(super) id: u64,
    /// Which of the files on screen has them.
    pub(super) file: usize,
    /// Where they stand in its diff.
    pub(super) lines: Lines,
    /// The last one: in the file's diff, and the row on screen that has it. That is `None` while the
    /// file is folded.
    pub(super) line: usize,
    pub(super) row: Option<usize>,
    pub(super) sent: bool,
    pub(super) text: SharedString,
}

/// Where a note is written.
pub(super) struct Card {
    /// `None`: a new one.
    id: Option<u64>,
    /// Which of the files on screen has them, and what a new note is on: that file may be gone by
    /// the time it is written.
    file: usize,
    on: Option<(String, Option<InCommit>)>,
    pub(super) lines: Lines,
    /// The diff does not have them any more.
    pub(super) gone: bool,
    /// The rows of the first and the last one, as long as they were there.
    rows: (usize, usize),
    area: Entity<TextArea>,
    /// What it said when it opened.
    before: SharedString,
    /// The keyboard goes into it as soon as it shows.
    wants_keys: bool,
    _typed: Subscription,
}

impl Card {
    fn text(&self, cx: &App) -> String {
        self.area.read(cx).text(cx).trim().to_owned()
    }

    /// How many characters it has too many.
    fn over(&self, cx: &App) -> usize {
        self.text(cx).chars().count().saturating_sub(MAX_TEXT)
    }
}

/// Which of `rows` are the first and the last of `lines`.
pub(super) fn lines_of(
    lines: &Lines,
    rows: &[trunkr_core::diff_lines::DiffLine],
) -> Option<(usize, usize)> {
    let held = |row| lines.hold(row);
    Some((rows.iter().position(held)?, rows.iter().rposition(held)?))
}

impl DiffDoc {
    /// The notes of what is on screen, as they stand there. A note whose lines moved is told where they
    /// are, and the card goes along with its own.
    pub(super) fn look_at_notes(&mut self, cx: &mut Context<Self>) {
        self.noted.marks.clear();
        let Some(root) = self.on_disk().map(RepoAt::key) else { return };
        self.look_at_looks(cx);
        let files: Vec<(usize, String, Option<String>, Arc<Sheet>)> = self
            .files_shown()
            .into_iter()
            .map(|(n, path, commit, sheet)| (n, path.to_owned(), commit.map(|c| c.id), sheet))
            .collect();
        let (mut marks, mut moved) = (Vec::new(), Vec::new());
        let notes: Vec<Note> = match files.is_empty() {
            true => Vec::new(),
            false => all(cx).of(&root).cloned().collect(),
        };
        for note in notes {
            let of = note.commit.as_ref().map(|commit| &commit.id);
            let is_of = |path: &str, commit: Option<&String>| note.path == path && of == commit;
            let own = files.iter().find(|(_, path, commit, _)| is_of(path, commit.as_ref()));
            let Some((file, _, _, sheet)) = own else { continue };
            let (rows, mut lines) = (&sheet.diff.rows, note.lines.clone());
            match find(&lines, rows) {
                Found::Here => {}
                Found::Moved(first) => {
                    lines.move_to(first);
                    moved.push((note.id, first));
                }
                Found::Gone => continue,
            }
            let Some((_, line)) = lines_of(&lines, rows) else { continue };
            let (sent, text) = (note.sent_at.is_some(), note.text.into());
            marks.push(Mark { id: note.id, file: *file, lines, line, row: None, sent, text });
        }
        self.noted.marks = marks;
        self.lay_notes(cx);
        let on = self.noted.card.as_ref().and_then(|card| card.on.as_ref());
        let now = on.map(|(path, _)| self.file_named(path));
        if let Some(card) = &mut self.noted.card {
            card.file = now.map_or(card.file, |now| now.unwrap_or(usize::MAX));
            let own = files.iter().find(|(n, ..)| *n == card.file);
            let rows = own.map_or(&[][..], |(.., sheet)| &sheet.diff.rows);
            let found = find(&card.lines, rows);
            if let Found::Moved(first) = found {
                card.lines.move_to(first);
            }
            card.gone = found == Found::Gone;
            if let Some(on_screen) = self.rows.rows_of_lines(card.file, &card.lines)
                && !card.gone
            {
                card.rows = on_screen;
            }
            // It was deleted in the list.
            if card.id.is_some_and(|id| all(cx).get(id).is_none()) {
                self.noted.card = None;
            }
        }
        if !moved.is_empty() {
            change(cx, |notes| moved.iter().for_each(|(id, first)| _ = notes.moved(*id, *first)));
        }
        if let Some(id) = self.noted.wants.take() {
            self.open_note(id, cx);
        }
        cx.notify();
    }

    /// Where the notes stand on screen.
    pub(super) fn place_notes(&mut self) {
        let rows = &self.rows;
        self.noted.marks.iter_mut().for_each(|mark| mark.row = rows.row_of(mark.file, mark.line));
    }

    /// Opens the card of note `id`, of the file shown, as soon as the diff is there.
    pub(super) fn show_note(&mut self, id: u64, cx: &mut Context<Self>) {
        self.noted.wants = Some(id);
        self.look_at_notes(cx);
    }

    fn open_note(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(note) = all(cx).get(id).cloned() else { return };
        let on_screen = |mark: &&Mark| mark.id == id;
        let file = self.noted.marks.iter().find(on_screen).map(|mark| mark.file);
        if let Some(file) = file {
            self.unfold(file, cx);
        }
        let mark = self.noted.marks.iter().find(on_screen);
        let (row, lines) = mark.map(|mark| (mark.row, mark.lines.clone())).unzip();
        let file = file.or_else(|| self.file_named(&note.path)).unwrap_or(usize::MAX);
        self.open_card(Some(id), file, lines.unwrap_or(note.lines), &note.text, cx);
        let view = self.view();
        if let Some(row) = row.flatten().filter(|row| !view.contains(row)) {
            self.list.scroll_to_item(row, ScrollStrategy::Center);
        }
    }

    fn open_card(
        &mut self,
        id: Option<u64>,
        file: usize,
        lines: Lines,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        self.keep_card(cx);
        let on = self.file_of(file).map(|(path, commit)| (path.to_owned(), commit));
        let rows = self.rows.rows_of_lines(file, &lines);
        let here = |sheet: &Arc<Sheet>| find(&lines, &sheet.diff.rows) == Found::Here;
        let gone = rows.is_none() || !self.rows.sheet(file).is_some_and(here);
        let area = cx.new(|cx| {
            let mut area = TextArea::new(3, text, cx).look(AreaLook::Panel).wraps(cx).grows(8);
            area.set_placeholder("Note for the agent".into(), cx);
            area
        });
        let typed = cx.subscribe(&area, |_, _, event: &TextFieldEvent, cx| {
            if *event == TextFieldEvent::Changed {
                cx.notify();
            }
        });
        let before = area.read(cx).text(cx);
        self.noted.card = Some(Card {
            id,
            file,
            on,
            lines,
            gone,
            rows: rows.unwrap_or_default(),
            area,
            before,
            wants_keys: true,
            _typed: typed,
        });
        cx.notify();
    }

    /// Puts the card away. What was typed into it stays as a note.
    pub(super) fn keep_card(&mut self, cx: &mut Context<Self>) {
        let Some(card) = self.noted.card.take() else { return };
        if card.area.read(cx).text(cx) != card.before
            && let Err(why) = self.write(&card, cx)
        {
            cx.emit(DiffOut::NotKept(why));
        }
        cx.notify();
    }

    /// The card's text as its note, all of it. An empty one changes nothing.
    fn write(&self, card: &Card, cx: &mut App) -> Result<(), &'static str> {
        let text = card.text(cx);
        if text.is_empty() {
            return Ok(());
        }
        if let Some(id) = card.id {
            change(cx, |notes| notes.rewrite(id, text));
            return Ok(());
        }
        let (Some(at), Some((path, commit))) = (self.on_disk(), card.on.clone()) else {
            return Ok(());
        };
        let note = Note {
            id: 0,
            root: at.key(),
            path,
            commit,
            lines: card.lines.clone(),
            text,
            sent_at: None,
        };
        change(cx, |notes| notes.add(note, epoch_now_ms())).map(|_| ())
    }

    fn save_note(&mut self, _: &SaveNote, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = &self.noted.card else { return };
        if card.text(cx).is_empty() || card.over(cx) > 0 {
            return;
        }
        match self.write(card, cx) {
            Ok(()) => self.close_card(window, cx),
            Err(why) => flash_refused(window, cx, why),
        }
    }

    fn drop_note(&mut self, _: &DropNote, window: &mut Window, cx: &mut Context<Self>) {
        self.close_card(window, cx);
    }

    fn delete_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.noted.card.as_ref().and_then(|card| card.id) {
            change(cx, |notes| notes.remove(id));
        }
        self.close_card(window, cx);
    }

    fn close_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.noted.card = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// A press on row `at`'s gutter. The lines are picked when the button goes up.
    pub(super) fn press_gutter(&mut self, at: usize, cx: &mut Context<Self>) {
        if self.takes_notes() && self.rows.pick(at, at).is_some() {
            self.noted.pick = Some((at, at));
            cx.notify();
        }
    }

    /// The mouse is at `y` with the button down.
    pub(super) fn drag_gutter(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let Some((from, to)) = self.noted.pick else { return };
        let list = self.list.0.borrow().base_handle.clone();
        let (seen, last) = (list.bounds(), self.rows.count().saturating_sub(1));
        let row = (f32::from(y - seen.top() - list.offset().y) / LINE).floor().max(0.0) as usize;
        // Beyond the edge the list goes along.
        if y < seen.top() {
            self.scroll_by(-1.0, cx);
        } else if y > seen.bottom() {
            self.scroll_by(1.0, cx);
        }
        let row = row.min(last);
        if row != to {
            self.noted.pick = Some((from, row));
            cx.notify();
        }
    }

    /// The button is up: a card for the lines, or, on a dot, the note's own. Of several notes that
    /// end there each press opens the next.
    pub(super) fn leave_gutter(&mut self, cx: &mut Context<Self>) {
        let Some((from, to)) = self.noted.pick.take() else { return };
        cx.notify();
        if from == to {
            let here: Vec<u64> =
                self.noted.marks.iter().filter(|m| m.row == Some(to)).map(|mark| mark.id).collect();
            let open = self.noted.card.as_ref().and_then(|card| card.id);
            let open = here.iter().position(|id| Some(*id) == open);
            let next = open.map_or(here.last(), |at| here.get((at + 1) % here.len()));
            if let Some(&id) = next {
                return self.open_note(id, cx);
            }
        }
        if let Some((file, lines)) = self.rows.pick(from, to) {
            self.open_card(None, file, lines, "", cx);
        }
    }

    /// The lines that are picked now, or that the card is about, and their file.
    pub(super) fn held(&self) -> Option<(usize, Lines)> {
        match self.noted.pick {
            Some((from, to)) => self.rows.pick(from, to),
            None => {
                let card = self.noted.card.as_ref().filter(|card| !card.gone)?;
                Some((card.file, card.lines.clone()))
            }
        }
    }

    /// The card, under its lines, or over them where there is no room below. While they are not on
    /// screen it stays at the edge they went over.
    pub(super) fn render_card(
        &mut self,
        columns: Option<&Columns>,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (list, rows_at) = (self.list.0.borrow().base_handle.clone(), self.rows_at.get());
        let (width, height) = (f32::from(rows_at.size.width), f32::from(rows_at.size.height));
        let card = self.noted.card.as_mut()?;
        if std::mem::take(&mut card.wants_keys) {
            window.focus(&card.area.focus_handle(cx), cx);
        }
        let card = self.noted.card.as_ref()?;
        let line = |row: usize| row as f32 * LINE + f32::from(list.offset().y);
        let (above, below) = (line(card.rows.0), line(card.rows.1 + 1));
        let most = (height - CARD_ROOM).max(0.0);
        let (over, blank) = (card.over(cx), card.text(cx).is_empty());
        let said = match over {
            0 if card.gone => Some(("Line is gone".to_owned(), t.text_faint)),
            0 => None,
            n => Some((format!("{} too many characters", grouped(n)), t.warning)),
        };
        let save = Button::new("note-save", "Save")
            .variant(ButtonVariant::Primary)
            .size(Size::Compact)
            .disabled(blank || over > 0)
            .on_press(
                cx.listener(|this, _: &Pressed, window, cx| this.save_note(&SaveNote, window, cx)),
            );
        let key = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
        let cancel = Button::new("note-cancel", "Cancel")
            .variant(ButtonVariant::Ghost)
            .size(Size::Compact)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.close_card(window, cx)));
        let delete = card.id.map(|_| {
            Button::new("note-delete", "Delete")
                .variant(ButtonVariant::Ghost)
                .size(Size::Compact)
                .on_press(cx.listener(|this, _: &Pressed, window, cx| this.delete_note(window, cx)))
        });
        let said = said.map(|(said, colour)| div().text_color(hsla(colour)).child(said));
        let buttons = keeps_keys(div())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .children(delete)
            .child(div().flex_1().min_w(px(0.0)).truncate().children(said))
            .child(cancel)
            .child(Tip::new("note-save-tip", key, save));
        // Beside the line numbers, over them where the document is narrow.
        let left = columns.map_or(tokens::SPACE_MD, |columns| f32::from(columns.gutter));
        let (left, right) = match width == 0.0 || width - left - tokens::SPACE_XL >= CARD_LEAST {
            true => (left, tokens::SPACE_XL),
            false => (tokens::SPACE_SM, tokens::SPACE_SM),
        };
        let box_ = div()
            .id("diff-card")
            .debug_selector(|| "diff-card".into())
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::save_note))
            .on_action(cx.listener(Self::drop_note))
            // What lies under it is not pressed, and a press on it leaves it the keyboard.
            .occlude()
            .absolute()
            .left(px(left))
            .right(px(right))
            .max_w(px(560.0))
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            .p(px(tokens::SPACE_SM))
            .rounded(rpx(tokens::RADIUS_SM))
            .border(trunkr_ui::line())
            .border_color(hsla(t.border_active))
            .bg(hsla(t.bg_elev))
            .font_family(ui_font())
            .text_size(px(tokens::UI_FONT_SM))
            .line_height(relative(tokens::LINE_HEIGHT))
            .child(card.area.clone())
            .child(buttons);
        let room = columns.is_none() || height == 0.0 || below + CARD_ROOM <= height;
        Some(
            match room {
                true if columns.is_none() => box_.top(px(tokens::SPACE_SM)),
                true => box_.top(px(below.max(0.0))),
                // Nothing above either: at the foot, over its lines.
                false if above < CARD_ROOM => box_.top(px(below.clamp(0.0, most))),
                false => box_.bottom(px((height - above).clamp(0.0, most))),
            }
            .into_any_element(),
        )
    }
}

/// What the strip under the diff does.
#[derive(Default)]
pub(super) struct Strip {
    /// The notes are looked at, or on their way.
    busy: bool,
    /// What became of the last ones, for a moment, and its number.
    said: Option<&'static str>,
    number: u64,
}

/// Where the lines of a note are now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stands {
    In(Group),
    /// Committed since, or before: among all that the branch changed.
    Branch,
    Gone,
    /// Nobody looked: a commit's stay where they are, and for others there was no time.
    Unread,
}

/// "3 notes · 1 sent".
fn count_of(all: usize, sent: usize) -> String {
    let notes = if all == 1 { "1 note".to_owned() } else { format!("{all} notes") };
    match sent {
        0 => notes,
        sent if sent == all => format!("{notes} sent"),
        sent => format!("{notes} \u{b7} {sent} sent"),
    }
}

/// The start of a note, for its row in the list.
fn short(text: &str) -> String {
    let mut words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((end, _)) = words.char_indices().nth(SHORT) {
        words.truncate(end);
        words.push('\u{2026}');
    }
    words
}

/// What an agent is asked about files in conflict.
fn resolve_text(paths: &[&str]) -> String {
    let mut named: Vec<String> =
        paths.iter().take(MAX_NAMED).map(|path| visible_name(path)).collect();
    if paths.len() > MAX_NAMED {
        named.push(format!("and {} more", paths.len() - MAX_NAMED));
    }
    format!("Resolve the merge conflicts in: {}. Do not commit.", named.join(", "))
}

/// Where the menu of the agents opens.
type Opens = fn(&Window, &mut App, MenuFamily, Point<Pixels>, Vec<MenuItem>);

impl GitPanel {
    /// The panes an agent of this checkout runs in, and their names.
    pub(super) fn agents(&self, cx: &App) -> Vec<(PaneId, SharedString)> {
        let (Some(at), Some(ws)) = (self.checkout(), self.workspace.upgrade()) else {
            return Vec::new();
        };
        ws.read(cx).agents_at(at, cx)
    }

    /// `send` with the agent the user means: the only one here, else the one picked in a menu.
    pub(super) fn with_agent(
        &mut self,
        opens: Opens,
        window: &mut Window,
        cx: &mut Context<Self>,
        send: impl Fn(&mut Self, PaneId, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let agents = self.agents(cx);
        match agents[..] {
            [] => return flash_refused(window, cx, NO_AGENT),
            [(pane, _)] => return send(self, pane, window, cx),
            _ => {}
        }
        let (this, send) = (cx.weak_entity(), Rc::new(send));
        let item = |(pane, name): (PaneId, SharedString)| {
            let (this, send) = (this.clone(), send.clone());
            let row = MenuItem::item(visible_name(&name), move |window, cx| {
                let _ = this.update(cx, |this, cx| send(this, pane, window, cx));
            });
            match self.workspace.upgrade() {
                Some(ws) => ws.read(cx).pane_mark(pane, cx).lead(row),
                None => row,
            }
        };
        let items = agents.into_iter().map(item).collect();
        opens(window, cx, MenuFamily::Floating, window.mouse_position(), items);
    }

    /// `text` into the prompt of `pane`'s agent, and what became of it.
    pub(super) fn put(
        &self,
        pane: PaneId,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<&'static str, &'static str> {
        let sent = self.workspace.update(cx, |ws, cx| ws.send_text(pane, text, window, cx));
        sent.unwrap_or(Err(NO_AGENT))
    }

    /// The operation bar's "Ask the agent". Where none runs, one is started for it.
    pub(super) fn ask_agent_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        const DOES: &str = "Resolves the conflicts, commits nothing";
        let agents = self.agents(cx);
        let new = match agents[..] {
            [] => self.agent_to_start(cx),
            _ => None,
        };
        let (label, tip) = match new {
            Some(def) => ("Ask an agent", format!("Starts {} here. {DOES}", def.name)),
            None => ("Ask the agent", tip_of(&agents, DOES)),
        };
        let ask = Button::new("git-ask-agent", label)
            .menu(agents.len() > 1)
            .size(Size::Compact)
            .disabled(agents.is_empty() && new.is_none())
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.ask_agent(window, cx)));
        let ask = div().relative().child(ask).children(anchor(agents.len()));
        Tip::new("git-ask-agent-tip", tip, ask)
    }

    /// The agent that would be started here to be asked.
    fn agent_to_start(&self, cx: &App) -> Option<&'static AgentDef> {
        self.workspace.upgrade()?.read(cx).agent_to_tell(self.checkout()?, cx)
    }

    fn ask_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agents(cx).is_empty() && self.agent_to_start(cx).is_some() {
            let (Some(at), Some(text)) = (self.checkout().cloned(), self.to_resolve()) else {
                return flash_refused(window, cx, NONE_LEFT);
            };
            let start = |ws: &mut Workspace, cx: &mut Context<Workspace>| {
                ws.tell_new_agent(&at, &text, window, cx)
            };
            let _ = self.workspace.update(cx, start);
            return;
        }
        self.with_agent(open_dropdown, window, cx, |this, pane, window, cx| {
            let Some(text) = this.to_resolve() else {
                return flash_refused(window, cx, NONE_LEFT);
            };
            match this.put(pane, &text, window, cx) {
                Ok(said) => flash(window, cx, said),
                Err(why) => flash_refused(window, cx, why),
            }
        });
    }

    /// What is asked for the files in conflict. `None`: there are none.
    fn to_resolve(&self) -> Option<String> {
        let files = self.open()?.changes.entries.iter().filter(|entry| entry.conflict.is_some());
        let paths: Vec<&str> = files.map(|entry| entry.path.as_str()).collect();
        (!paths.is_empty()).then(|| resolve_text(&paths))
    }

    /// The strip under the diff: how many notes the checkout has, and what can be done with them.
    /// `None`: it has none.
    pub(super) fn render_notes(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = crate::theme::paper(cx).chrome;
        let root = self.key()?;
        let sent = all(cx).of(&root).map(|note| note.sent_at.is_some()).collect::<Vec<_>>();
        let (count, sent) = (sent.len(), sent.iter().filter(|sent| **sent).count());
        if count == 0 {
            return None;
        }
        let agents = self.agents(cx);
        let list = Button::new("notes-list", count_of(count, sent))
            .variant(ButtonVariant::Text)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.list_notes(window, cx)));
        let list = div().relative().flex_none().child(list).child(menu_anchor(Align::Left));
        let quiet = |id: &'static str, label: &'static str| {
            Button::new(id, label).variant(ButtonVariant::Text)
        };
        let clear = quiet("notes-clear", "Clear")
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.clear_notes(window, cx)));
        let copy =
            quiet("notes-copy", "Copy").on_press(cx.listener(|this, _: &Pressed, window, cx| {
                this.doc.update(cx, |doc, cx| doc.keep_card(cx));
                let text = message(&this.to_send(cx));
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                flash(window, cx, "Copied");
            }));
        let label = if sent == count { "Send again" } else { "Send to agent" };
        let send = Button::new("notes-send", self.strip.said.unwrap_or(label))
            .menu(agents.len() > 1 && self.strip.said.is_none())
            .size(Size::Compact)
            .disabled(agents.is_empty() || self.strip.busy)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| {
                this.with_agent(open_dropdown_above, window, cx, Self::send_notes)
            }));
        let send = div().relative().child(send).children(anchor(agents.len()));
        let send = Tip::new("notes-send-tip", tip_of(&agents, ""), send);
        let strip = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            // The count stands under the path in the head.
            .pl(px(2.0))
            .pr(px(10.0))
            .py(px(tokens::SPACE_XS))
            .border_t(trunkr_ui::line())
            .border_color(hsla(t.border))
            .child(list)
            .child(div().flex_1())
            .child(clear)
            .child(copy)
            .child(send);
        Some(strip.into_any_element())
    }

    /// The notes a press sends or copies: those that were not sent yet, else all of them again.
    fn to_send(&self, cx: &mut Context<Self>) -> Vec<Note> {
        let Some(root) = self.key() else { return Vec::new() };
        let notes: Vec<Note> = all(cx).of(&root).cloned().collect();
        let new: Vec<Note> = notes.iter().filter(|note| note.sent_at.is_none()).cloned().collect();
        if new.is_empty() { notes } else { new }
    }

    fn send_notes(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.doc.update(cx, |doc, cx| doc.keep_card(cx));
        // The agent may have moved the lines since a file was last on screen.
        self.locate(window, cx, move |this, _, window, cx| {
            let notes = this.to_send(cx);
            if notes.iter().any(Note::is_too_long) {
                return flash_refused(window, cx, "Shorten the note that is too long first");
            }
            match this.put(pane, &message(&notes), window, cx) {
                Ok(said) => {
                    let ids: Vec<u64> = notes.iter().map(|note| note.id).collect();
                    change(cx, |notes| notes.sent(&ids, epoch_now_ms()));
                    this.say_on_strip(said, cx);
                }
                Err(why) => flash_refused(window, cx, why),
            }
        });
    }

    /// Says `said` on the button for a moment.
    fn say_on_strip(&mut self, said: &'static str, cx: &mut Context<Self>) {
        self.strip.said = Some(said);
        self.strip.number += 1;
        let number = self.strip.number;
        self.doc.update(cx, |_, cx| cx.notify());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAID).await;
            let _ = this.update(cx, |this, cx| {
                if this.strip.number == number {
                    this.strip.said = None;
                    this.doc.update(cx, |_, cx| cx.notify());
                }
            });
        })
        .detach();
    }

    fn clear_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.key() else { return };
        let notes: Vec<bool> = all(cx).of(&root).map(|note| note.sent_at.is_some()).collect();
        let (count, unsent) = (notes.len(), notes.iter().filter(|sent| !**sent).count());
        if unsent == 0 {
            return drop(change(cx, |notes| notes.take(&root)));
        }
        let title = format!("Delete {}?", count_of(count, 0));
        let body = match unsent {
            _ if count == 1 => "It is not sent yet.".to_owned(),
            all if all == count => "They are not sent yet.".to_owned(),
            1 => "1 of them is not sent yet.".to_owned(),
            n => format!("{n} of them are not sent yet."),
        };
        confirm(window, cx, title, body, "Delete", "Cancel", move |sure, _, cx| {
            if sure {
                change(cx, |notes| notes.take(&root));
            }
        });
    }

    /// Looks for the notes that are of no commit in the diffs as they are now, tells the list where
    /// they stand, and goes on with that. A press meanwhile does nothing.
    fn locate(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, HashMap<u64, Stands>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(open) = self.open().filter(|_| !self.strip.busy) else { return };
        let at = open.at.clone();
        // By file, and in which diffs that one is.
        let mut files: BTreeMap<String, Vec<(u64, Lines)>> = BTreeMap::new();
        for note in all(cx).of(&at.key()).filter(|note| note.commit.is_none()) {
            files.entry(note.path.clone()).or_default().push((note.id, note.lines.clone()));
        }
        let own = |path: &str| {
            let files = open.all.iter().flat_map(|all| &all.files.files);
            files.clone().find(|file| file.entry.path == path).cloned()
        };
        let files: Vec<_> = files
            .into_iter()
            .map(|(path, notes)| (self.subjects(&path), own(&path), notes))
            .collect();
        let (git, on) = (git_on(&at.disk, cx), at.clone());
        let look = cx.background_executor().spawn(async move {
            let (mut stand, began) = (HashMap::new(), Instant::now());
            for (subjects, whole, notes) in files {
                if began.elapsed() > LOOK {
                    break;
                }
                let diffs: Vec<_> = subjects
                    .iter()
                    .map(|subject| {
                        let diff = subject.diff(&git, &Watch::default());
                        (Stands::In(subject.group), diff)
                    })
                    .chain(whole.iter().map(|file| {
                        let read = git.read_one(&on, file, &Watch::default());
                        (Stands::Branch, read.map(|read| read.diff))
                    }))
                    .collect();
                for (id, lines) in notes {
                    // A diff that does not read says nothing about its lines.
                    let unread = diffs.iter().any(|(_, diff)| diff.is_err());
                    let mut place = (if unread { Stands::Unread } else { Stands::Gone }, None);
                    for (stands, diff) in &diffs {
                        let Ok(diff) = diff else { continue };
                        match find(&lines, &diff.rows) {
                            Found::Here => place = (*stands, Some(lines.first)),
                            Found::Moved(first) => place = (*stands, Some(first)),
                            Found::Gone => continue,
                        }
                        break;
                    }
                    stand.insert(id, place);
                }
            }
            stand
        });
        self.set_busy(true, cx);
        cx.spawn_in(window, async move |this, cx| {
            let stand = look.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.set_busy(false, cx);
                if !this.is_at(&at) {
                    return;
                }
                change(cx, |notes| {
                    for (id, (_, first)) in &stand {
                        first.map(|first| notes.moved(*id, first));
                    }
                });
                let stand = stand.into_iter().map(|(id, (stands, _))| (id, stands)).collect();
                then(this, stand, window, cx);
            });
        })
        .detach();
    }

    fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.strip.busy = busy;
        self.doc.update(cx, |_, cx| cx.notify());
    }

    /// The file at `path` in each group it is in: what is not staged yet first, as that is what the
    /// agent sees.
    fn subjects(&self, path: &str) -> Vec<Subject> {
        let Some(open) = self.open() else { return Vec::new() };
        let Some(entry) = open.changes.entries.iter().find(|entry| entry.path == path) else {
            return Vec::new();
        };
        let groups = [Group::Conflicts, Group::Changes, Group::Staged].into_iter();
        let groups = groups.filter(|group| group.holds(entry));
        let subject =
            |group| Subject { at: open.at.clone(), group, entry: entry.clone(), commit: None };
        groups.map(subject).collect()
    }

    /// The list a press on the count opens: a row for each note, which leads to its lines.
    fn list_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at = window.mouse_position();
        self.doc.update(cx, |doc, cx| doc.keep_card(cx));
        self.locate(window, cx, move |this, stand, window, cx| {
            let Some(root) = this.key() else { return };
            let mut notes: Vec<Note> = all(cx).of(&root).cloned().collect();
            notes.sort_by(|a, b| {
                (&a.path, a.lines.first, a.id).cmp(&(&b.path, b.lines.first, b.id))
            });
            let this = cx.weak_entity();
            let item = |note: Note| {
                let (id, this) = (note.id, this.clone());
                let stands = stand.get(&id).copied().unwrap_or(Stands::Unread);
                let place = format!(":{}", numbers(&note.lines));
                let label = format!("{}{place}", visible_name(split(&note.path).0));
                let whole = format!("{}{place}\n{}", visible_name(&note.path), note.text);
                let item = MenuItem::item(label, move |window, cx| {
                    let _ = this.update(cx, |this, cx| this.go_to_note(id, stands, window, cx));
                });
                let commit = note.commit.as_ref().and_then(|commit| Oid::parse(&commit.id));
                let item = item
                    .icon(icons::NOTE)
                    .about(short(&note.text))
                    .tip(whole)
                    .removable(move |_, cx| change(cx, |notes| notes.remove(id)));
                match (stands, note.sent_at, commit) {
                    (Stands::Gone, ..) => item.right("Line is gone"),
                    (_, Some(_), _) => item.right("Sent"),
                    (_, None, Some(commit)) => item.right(commit.short()),
                    (_, None, None) => item,
                }
            };
            let items = notes.into_iter().map(item).collect();
            open_dropdown_above(window, cx, MenuFamily::List, at, items);
        });
    }

    /// Opens the diff that has the note's lines, with its card.
    fn go_to_note(&mut self, id: u64, stands: Stands, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = all(cx).get(id).cloned() else { return };
        if let Some(commit) = note.commit {
            return self.go_to_commit_note(id, note.path, commit, window, cx);
        }
        // Where all of the branch shows, its lines are there too.
        let shown = self.doc.read(cx).shows_branch().is_some();
        let mut subjects = self.subjects(&note.path);
        let there = self.open().and_then(|open| open.all.as_ref());
        let there = there
            .is_some_and(|all| all.files.files.iter().any(|file| file.entry.path == note.path));
        if there && (shown || stands == Stands::Branch || subjects.is_empty()) {
            if !shown {
                self.open_all_of(cx);
            }
            return self.doc.update(cx, |doc, cx| doc.show_note(id, cx));
        }
        if let Some(at) = subjects.iter().position(|one| Stands::In(one.group) == stands) {
            subjects.swap(0, at);
        }
        let Some(subject) = subjects.into_iter().next() else {
            return flash_refused(window, cx, "This file has no changes left");
        };
        let place = self.open().map(|open| find_file(open, &note.path).0);
        self.show_diff(subject, place.unwrap_or_default(), cx);
        self.doc.update(cx, |doc, cx| doc.show_note(id, cx));
    }

    fn go_to_commit_note(
        &mut self,
        id: u64,
        path: String,
        commit: InCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(open), Some(of)) = (self.open(), Oid::parse(&commit.id)) else { return };
        let parent = commit.parent.as_deref().and_then(Oid::parse);
        let (git, at) = (git_on(&open.at.disk, cx), open.at.clone());
        let on = at.clone();
        let read = cx
            .background_executor()
            .spawn(async move { git.details(&on, of, parent, &Watch::default()) });
        cx.spawn_in(window, async move |this, cx| {
            let details = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.is_at(&at) {
                    return;
                }
                let files = match details {
                    Ok(details) => details.files,
                    Err(why) => return flash_refused(window, cx, why),
                };
                let Some(index) = files.iter().position(|file| file.entry.path == path) else {
                    return flash_refused(window, cx, "The commit does not have this file");
                };
                this.open_commit_file(Arc::new(Picked { id: of, parent, files }), index, cx);
                this.doc.update(cx, |doc, cx| doc.show_note(id, cx));
            });
        })
        .detach();
    }
}

#[cfg(test)]
impl GitPanel {
    /// The notes of the checkout: the lines, the text, and whether it was sent.
    pub(crate) fn notes_say(&self, cx: &mut App) -> Vec<String> {
        let Some(root) = self.key() else { return Vec::new() };
        let sent = |note: &Note| if note.sent_at.is_some() { " (sent)" } else { "" };
        let say = |note: &Note| {
            format!("{}:{} {}{}", note.path, numbers(&note.lines), note.text, sent(note))
        };
        all(cx).of(&root).map(say).collect()
    }
}

/// What the menu hangs off, on a button that opens one.
pub(super) fn anchor(agents: usize) -> Option<impl IntoElement> {
    (agents > 1).then(|| menu_anchor(Align::Right))
}

/// The tooltip of a button that sends: to whom, or why it is off.
pub(super) fn tip_of(agents: &[(PaneId, SharedString)], what: &'static str) -> String {
    match agents {
        [] => NO_AGENT.to_owned(),
        [(_, name)] => {
            let to = format!("To {}", visible_name(name));
            if what.is_empty() { to } else { format!("{to}. {what}") }
        }
        _ if what.is_empty() => "Pick an agent".to_owned(),
        _ => what.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unsaved(file: &Path, text: &str, number: u64, written: &Arc<Mutex<u64>>) -> Unsaved {
        Unsaved { file: file.into(), text: text.into(), number, written: written.clone() }
    }

    #[test]
    fn a_list_that_does_not_read_is_moved_aside() {
        let folder = tempfile::tempdir().unwrap();
        let (file, aside) =
            (folder.path().join("git-notes.json"), folder.path().join("git-notes.json.bad"));
        assert_eq!(read(&file, Notes::parse), Some(Notes::default()), "there is none yet");
        let written = Arc::default();
        unsaved(&file, "{", 1, &written).save();
        assert_eq!(read(&file, Notes::parse), Some(Notes::default()));
        assert_eq!((std::fs::read_to_string(&aside).unwrap(), file.exists()), ("{".into(), false));
        // The next list takes its place, and an older one that comes later does not.
        unsaved(&file, &Notes::default().to_json(), 3, &written).save();
        unsaved(&file, "{", 2, &written).save();
        assert_eq!(read(&file, Notes::parse), Some(Notes::default()));
        assert!(file.exists());
        // A folder has its name: that is no list, and nothing may be written there.
        std::fs::remove_file(&aside).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(aside.join("x")).unwrap();
        std::fs::write(&file, "{").unwrap();
        assert_eq!(read(&file, Notes::parse), None);
    }

    #[test]
    fn the_words_of_the_strip_and_the_request() {
        let said = [(1, 0), (2, 0), (3, 1), (2, 2)].map(|(all, sent)| count_of(all, sent));
        assert_eq!(said, ["1 note", "2 notes", "3 notes \u{b7} 1 sent", "2 notes sent"]);
        assert_eq!(short("Do not\n\tlog it"), "Do not log it");
        assert_eq!(short(&"x".repeat(90)).chars().count(), SHORT + 1);
        let asked = resolve_text(&["src/a.rs", "b\nc"]);
        let whole = "Resolve the merge conflicts in: src/a.rs, b\u{240a}c. Do not commit.";
        assert_eq!(asked, whole);
        let many = resolve_text(&["x"; MAX_NAMED + 7]);
        assert!(many.ends_with("x, and 7 more. Do not commit."), "{many}");
    }
}
