//! Notes on the lines of a turn's diffs: the same ones the Git tab shows, so one written here is
//! there too. What is typed is the user's own: nothing but Cancel, Esc and Delete drops it, and
//! what Esc put away comes back on the same lines.

use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, SharedString, Subscription,
    Window,
};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::diff_lines::DiffLine;
use trunkr_core::home::same_path;
use trunkr_git::notes::{Found, Lines, MAX_TEXT, Note, find, message};
use trunkr_ui::{AreaLook, TextArea, TextFieldEvent, flash_refused};

use super::{By, Item, Out, Pick, Review};
use crate::git_panel::{all_notes, change_notes};

/// A note as the rows show it.
pub(super) struct Mark {
    pub id: u64,
    pub file: usize,
    pub path: String,
    /// Where they stand in this diff.
    pub lines: Lines,
    /// The rows of the first and the last one; `None`: they are not in it any more.
    pub rows: Option<(usize, usize)>,
    pub sent: bool,
    pub text: SharedString,
}

/// Where a note is written.
pub(super) struct Card {
    /// `None`: a new one.
    pub id: Option<u64>,
    pub file: usize,
    /// As the note names the file: the files may be others while it is written.
    path: String,
    pub lines: Lines,
    /// The row it stands under; `None`: its lines are gone, and it stands under the file's name.
    pub row: Option<usize>,
    pub area: Entity<TextArea>,
    /// What it said when it opened.
    before: SharedString,
    /// The keyboard goes into it as soon as it shows.
    pub wants_keys: bool,
    _typed: Subscription,
}

/// A text Esc put away.
pub(super) struct Put {
    path: String,
    lines: Lines,
    text: SharedString,
}

impl Card {
    pub(super) fn keys(&self, cx: &App) -> FocusHandle {
        self.area.focus_handle(cx)
    }

    fn text(&self, cx: &App) -> String {
        self.area.read(cx).text(cx).trim().to_owned()
    }

    pub(super) fn is_blank(&self, cx: &App) -> bool {
        self.text(cx).is_empty()
    }

    /// How many characters it has too many.
    pub(super) fn over(&self, cx: &App) -> usize {
        self.text(cx).chars().count().saturating_sub(MAX_TEXT)
    }
}

/// The rows of the first and the last of `lines`, as they stand in `rows`; moves them to there.
fn stand(lines: &mut Lines, rows: &[DiffLine]) -> Option<(usize, usize)> {
    match find(lines, rows) {
        Found::Here => {}
        Found::Moved(first) => lines.move_to(first),
        Found::Gone => return None,
    }
    let held = |row| lines.hold(row);
    Some((rows.iter().position(held)?, rows.iter().rposition(held)?))
}

impl Review {
    /// The notes on these files as they stand in the diffs, and the rows that show them.
    pub(super) fn look_at_notes(&mut self, cx: &mut Context<Self>) {
        let notes: Vec<Note> = all_notes(cx).of(&self.of.root).cloned().collect();
        self.own.retain(|id| notes.iter().any(|note| note.id == *id));
        self.marks.clear();
        for note in notes.into_iter().filter(|note| note.commit.is_none()) {
            let same = |path: &str| same_path(path, &note.path, cfg!(windows));
            let Some(file) = self.files.iter().position(|file| same(&file.noted)) else { continue };
            let mut lines = note.lines;
            let rows = stand(&mut lines, &self.files[file].rows);
            // One on other lines of the file is none about what the turn did.
            if rows.is_none() && !self.own.contains(&note.id) {
                continue;
            }
            self.marks.push(Mark {
                id: note.id,
                file,
                path: note.path,
                lines,
                rows,
                sent: note.sent_at.is_some(),
                text: note.text.into(),
            });
        }
        if let Some(card) = &mut self.card {
            match self.files.iter().position(|file| file.noted == card.path) {
                Some(file) => {
                    card.file = file;
                    card.row = stand(&mut card.lines, &self.files[file].rows).map(|(_, last)| last);
                }
                // The turn took its change back: what was typed stays as a note.
                None => self.keep(cx),
            }
        }
        // It was deleted in the Git tab.
        if self.card.as_ref().and_then(|c| c.id).is_some_and(|id| all_notes(cx).get(id).is_none()) {
            self.card = None;
        }
        self.lay_out(cx);
        cx.notify();
    }

    /// The notes that go out, with where they stand here.
    fn unsent(&self) -> impl Iterator<Item = &Mark> {
        self.marks.iter().filter(|mark| !mark.sent)
    }

    /// How many notes Send would send.
    pub(super) fn count(&self, cx: &App) -> usize {
        let written = |card: &&Card| {
            let sent = |id| self.marks.iter().any(|mark| mark.id == id && mark.sent);
            card.id.is_none_or(sent) && !card.is_blank(cx) && card.text(cx) != card.before.trim()
        };
        self.unsent().count() + usize::from(self.card.as_ref().filter(written).is_some())
    }

    /// Whether a note of file `file` waits to be sent.
    pub(super) fn waits(&self, file: usize) -> bool {
        self.unsent().any(|mark| mark.file == file)
    }

    /// A note on the lines that are picked, else on the first line in view.
    pub(super) fn write(&mut self, cx: &mut Context<Self>) {
        let pick = self.pick.or_else(|| {
            let (at, _) = self.keys_at();
            let (file, row) = self.is_line(at)?;
            Some(Pick { file, from: row, to: row, by: By::Keys, held: false })
        });
        let Some(pick) = pick else { return };
        // The lines of one side of a change: with some of both picked, those that are there now.
        let rows = self.files[pick.file].rows.clone();
        let (top, end) = (pick.from.min(pick.to), pick.from.max(pick.to));
        let begins = if pick.by == By::Gutter { pick.from } else { top };
        let to = if begins == top { end } else { top };
        let there = |row: &DiffLine| row.new_line.is_some();
        let from = match pick.by {
            By::Gutter => begins,
            _ => (top..=end).find(|at| there(&rows[*at])).unwrap_or(top),
        };
        let Some(lines) = Lines::pick(&rows, from, to) else { return };
        self.pick = None;
        self.open_card(None, pick.file, lines, "".into(), cx);
    }

    /// Opens note `id` to be read and changed.
    pub(super) fn open_note(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(mark) = self.marks.iter().find(|mark| mark.id == id) else { return };
        let (file, lines, text) = (mark.file, mark.lines.clone(), mark.text.clone());
        self.pick = None;
        self.open_card(Some(id), file, lines, text, cx);
    }

    fn open_card(
        &mut self,
        id: Option<u64>,
        file: usize,
        mut lines: Lines,
        text: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.keep(cx);
        let path = self.files[file].noted.clone();
        let put = self.put.take_if(|put| id.is_none() && put.path == path && put.lines == lines);
        let row = stand(&mut lines, &self.files[file].rows).map(|(_, last)| last);
        let typed = put.map_or(text.clone(), |put| put.text);
        let area = cx.new(|cx| {
            let mut area = TextArea::new(3, &typed, cx).look(AreaLook::Panel).wraps(cx).grows(8);
            area.set_placeholder("Note for the agent".into(), cx);
            area
        });
        let hears = cx.subscribe(&area, |this, _, event: &TextFieldEvent, cx| {
            if *event == TextFieldEvent::Changed {
                // It may be a line higher now.
                if let Some(at) = this.items.iter().position(|item| *item == Item::Card) {
                    this.list.remeasure_items(at..at + 1);
                }
                cx.notify();
            }
        });
        self.stood = row.map(|row| (file, row));
        let (before, wants_keys) = (text, true);
        self.card =
            Some(Card { id, file, path, lines, row, area, before, wants_keys, _typed: hears });
        self.lay_out(cx);
        cx.notify();
    }

    /// Puts the card away. What was typed into it stays as a note.
    pub(in crate::chat_pane) fn keep(&mut self, cx: &mut App) {
        let Some(card) = self.card.take() else { return };
        if card.text(cx) != card.before.trim() && self.save(&card, cx).is_err() {
            // The list is full: it stays at hand here.
            let text = card.area.read(cx).text(cx);
            self.put = Some(Put { path: card.path.clone(), lines: card.lines.clone(), text });
        }
        self.lay_out(cx);
    }

    /// The card's text as its note, all of it. An empty one changes nothing.
    fn save(&mut self, card: &Card, cx: &mut App) -> Result<(), &'static str> {
        let text = card.text(cx);
        if text.is_empty() {
            return Ok(());
        }
        if let Some(id) = card.id {
            change_notes(cx, |notes| notes.rewrite(id, text));
            return Ok(());
        }
        let (root, path, lines) = (self.of.root.clone(), card.path.clone(), card.lines.clone());
        let note = Note { id: 0, root, path, commit: None, lines, text, sent_at: None };
        let id = change_notes(cx, |notes| notes.add(note, epoch_now_ms()))?;
        self.own.insert(id);
        Ok(())
    }

    /// Ctrl+Enter in the card, or its button.
    pub(super) fn save_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ready = |card: &Card| !card.is_blank(cx) && card.over(cx) == 0;
        let Some(card) = self.card.take_if(|card| ready(card)) else { return };
        match self.save(&card, cx) {
            Ok(()) => self.leave_card(window, cx),
            Err(why) => {
                self.card = Some(card);
                flash_refused(window, cx, why);
            }
        }
    }

    /// Esc in the card, or Cancel.
    pub(super) fn drop_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.card.take() else { return };
        if card.id.is_none() && !card.is_blank(cx) {
            let text = card.area.read(cx).text(cx);
            self.put = Some(Put { path: card.path.clone(), lines: card.lines.clone(), text });
        }
        self.leave_card(window, cx);
    }

    pub(super) fn delete_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.card.take().and_then(|card| card.id) {
            change_notes(cx, |notes| notes.remove(id));
        }
        self.leave_card(window, cx);
    }

    fn leave_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.card = None;
        window.focus(&self.focus, cx);
        self.look_at_notes(cx);
    }

    /// The notes become the next message, and the sheet goes.
    pub(super) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let long = |text: &str| text.chars().count() > MAX_TEXT;
        if self.card.as_ref().is_some_and(|card| card.over(cx) > 0) {
            return flash_refused(window, cx, "Shorten the note that is too long first");
        }
        self.keep(cx);
        self.look_at_notes(cx);
        let longest = self.unsent().find(|mark| long(&mark.text)).map(|mark| mark.id);
        if let Some(id) = longest {
            self.open_note(id, cx);
            return flash_refused(window, cx, "Shorten the note that is too long first");
        }
        let (root, now) = (&self.of.root, epoch_now_ms());
        let note = |mark: &Mark| Note {
            id: mark.id,
            root: root.clone(),
            path: mark.path.clone(),
            commit: None,
            lines: mark.lines.clone(),
            text: mark.text.to_string(),
            sent_at: None,
        };
        let notes: Vec<Note> = self.unsent().map(note).collect();
        if notes.is_empty() {
            return;
        }
        let ids: Vec<u64> = notes.iter().map(|note| note.id).collect();
        cx.emit(Out::Send(message(&notes)));
        change_notes(cx, |notes| notes.sent(&ids, now));
        self.close(cx);
    }
}
