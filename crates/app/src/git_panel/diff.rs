//! What changed in one file, as a document over the panes: the lines with their numbers and colours,
//! steps to the next file of the same list and to the next change, and what of it goes into the commit.
//!
//! The document reads its diff itself and draws it; which file it shows, and what a press does to the
//! repository, is the panel's ([`DiffOut`]). A diff is made ready off the UI thread ([`Sheet`]): its
//! texts as they are drawn, their colours, where the changes begin. The rows are of one height and
//! only those in view are made, so 20,000 of them scroll as 20 do. For that no line wraps: a long one
//! is moved sideways, the numbers stay.
//!
//! The gutter takes the notes ([`super::notes`]): a press on a line, or a drag over several, opens the
//! card one is written in, and a noted line has a dot. A drag over the text marks it, to be copied
//! ([`super::marked`]).

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    Action, AnyElement, Bounds, ClickEvent, Context, DispatchPhase, Div, EventEmitter, FocusHandle,
    FontWeight, HitboxBehavior, KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollStrategy, ScrollWheelEvent, SharedString,
    StyledText, UniformListScrollHandle, WeakEntity, Window, actions, canvas, div, font, point,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::diff_lines::{DiffKind, DiffLine, hunk_start};
use trunkr_core::diff_words::changed_words;
use trunkr_core::sftp::visible_name;
use trunkr_core::syntax::{Lang, Token, highlight};
use trunkr_core::theme_file::Palette;
use trunkr_git::changes::Entry;
use trunkr_git::diff::{BINARY, FileDiff, Side};
use trunkr_git::notes::Lines;
use trunkr_git::run::Watch;
use trunkr_git::service::{Git, RepoAt};
use trunkr_git::ticks::Tick;
use trunkr_ui::{
    Button, Pressed, Size, Tip, UniformScroll, cut_text, hsla, pressable, rpx, tick_box,
};

use super::changes::{Group, box_state, split, why_not_open};
use super::find::Looked;
use super::history::Picked;
use super::marked::Marked;
use super::notes::{self, Noted};
use super::pictures::{self, Found, Looks, Pictures};
use super::{GitPanel, PATIENCE, middle, running};
use crate::files_panel::doc::{HIGHLIGHT_MAX, token_style};
use crate::finder::{self, Finder};
use crate::found::{self, FoundLook, Styles};
use crate::icons;
use crate::workspace::onboarding::probe;
use crate::workspace::{BUTTON, git_on, nav_button};

actions!(
    git_diff,
    [
        CloseDiff, PrevFile, NextFile, PrevHunk, NextHunk, LineUp, LineDown, PageUp, PageDown,
        ToStart, ToEnd, MoveLeft, MoveRight, CopyMarked, MarkAll,
    ]
);

const CONTEXT: &str = "GitDiff";

/// Esc goes back to the panes, Alt+Left and Alt+Right to the file before and after, Shift+F7 and F7
/// to the change before and after, Ctrl+C copies what is marked; the rest scrolls. Bound with the
/// app's own keys (`bind_all_keys`).
pub(super) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![
        KeyBinding::new("escape", CloseDiff, c),
        KeyBinding::new("alt-left", PrevFile, c),
        KeyBinding::new("alt-right", NextFile, c),
        KeyBinding::new("shift-f7", PrevHunk, c),
        KeyBinding::new("f7", NextHunk, c),
        KeyBinding::new("up", LineUp, c),
        KeyBinding::new("down", LineDown, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("home", ToStart, c),
        KeyBinding::new("end", ToEnd, c),
        KeyBinding::new("left", MoveLeft, c),
        KeyBinding::new("right", MoveRight, c),
        KeyBinding::new("secondary-c", CopyMarked, c),
        KeyBinding::new("secondary-a", MarkAll, c),
    ]
}

/// The height of a row.
pub(super) const LINE: f32 = 20.0;
/// How far one press of an arrow key moves the text sideways, in characters.
const SIDESTEP: f32 = 8.0;
/// Longer lines end in "…": what comes after so many characters is data, not text to read.
const MAX_LINE: usize = 1000;
/// What the head has at every width beside the file's name: the steps to the next file, the tick, × and
/// the room between.
const HEAD_LEAST: f32 = 176.0;
/// What the name gets before anything else is added: half of the head, or as much as most names take.
const NAME_ROOM: f32 = 260.0;

/// What the head says besides, in the order it comes with the room, and what each takes: which file
/// of how many it is, the steps to the next change, how many lines, "Open file", the tick's word or
/// the commit it is of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Beside {
    place: bool,
    hunks: bool,
    counts: bool,
    open: bool,
    word: bool,
}

impl Beside {
    /// In a head `width` wide. It goes by the width alone: from file to file nothing moves away
    /// under the pointer.
    fn new(width: f32) -> Beside {
        let mut left = width - HEAD_LEAST - NAME_ROOM.min(width / 2.0);
        let [place, hunks, counts, open, word] = [50.0, 64.0, 78.0, 84.0, 92.0].map(|takes| {
            left -= takes;
            left >= 0.0
        });
        Beside { place, hunks, counts, open, word }
    }
}

/// The file a diff is of: a row of the panel's list, or of a commit's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Subject {
    pub(super) at: RepoAt,
    /// A commit's files read as staged ones do: their letter is the one of the index.
    pub(super) group: Group,
    /// The row as it was last listed.
    pub(super) entry: Entry,
    /// The commit it is a part of, with all of its files.
    pub(super) commit: Option<Arc<Picked>>,
}

impl Subject {
    pub(super) fn side(&self) -> Side {
        if let Some(commit) = &self.commit {
            let parent = commit.parent.map(|parent| parent.to_string());
            return Side::Commit { id: commit.id.to_string(), parent };
        }
        match self.group {
            Group::Staged => Side::Staged,
            Group::Changes if self.entry.is_new() => Side::New,
            Group::Changes | Group::Conflicts => Side::Unstaged,
        }
    }

    /// The old path, of a file that has a new one on this side.
    pub(super) fn from(&self) -> Option<&str> {
        let letter = if self.group == Group::Staged { self.entry.index } else { self.entry.tree };
        self.entry.from.as_deref().filter(|_| letter == 'R')
    }

    /// Which of its diffs it is: one of the two against the last commit, or a commit's own.
    pub(super) fn word(&self) -> String {
        if let Some(commit) = &self.commit {
            return commit.id.short();
        }
        let word = match self.group {
            Group::Staged => "Staged",
            Group::Changes if self.entry.is_new() => "New",
            Group::Changes | Group::Conflicts => "Changed",
        };
        word.into()
    }

    /// Whether both are the same row.
    fn is(&self, other: &Subject) -> bool {
        let row = |subject: &Subject| {
            let commit = subject.commit.as_ref().map(|commit| commit.id);
            (subject.at.key(), commit, subject.group, subject.entry.path.clone())
        };
        row(self) == row(other)
    }

    /// Whether it is this row of the changes, whichever side of it.
    fn is_change(&self, at: &RepoAt, path: &str) -> bool {
        self.commit.is_none() && self.entry.path == path && self.at.key() == at.key()
    }

    /// Its diff, ready to be drawn. The one on screen, `last`, is kept when nothing changed.
    pub(super) fn read(
        &self,
        git: &Git,
        last: Option<Arc<Sheet>>,
        watch: &Watch,
    ) -> Result<Arc<Sheet>, String> {
        let diff = self.diff(git, watch)?;
        let last = last.filter(|last| last.diff == diff);
        let seen = last.as_ref().and_then(|last| last.pictures.as_ref());
        let pictures = match pictures::read(self, diff.note, git, seen, watch) {
            Some(Found::Same) => return last.ok_or_else(|| BINARY.into()),
            Some(Found::New(pictures)) => Some(pictures),
            None => None,
        };
        Ok(match last {
            Some(last) if last.pictures.is_none() && pictures.is_none() => last,
            _ => {
                let sheet = Sheet::new(diff, Lang::for_path(&self.entry.path));
                Arc::new(Sheet { pictures, ..sheet })
            }
        })
    }

    pub(super) fn diff(&self, git: &Git, watch: &Watch) -> Result<FileDiff, String> {
        git.file_diff(&self.at, &self.side(), &self.entry.path, self.from(), watch)
    }
}

/// Where the file stands in the list it is from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Place {
    /// For one that is not listed any more: where it would stand.
    pub(super) index: usize,
    pub(super) count: usize,
    pub(super) listed: bool,
}

impl Place {
    /// Where a step leads. `None` at the end of the list.
    pub(super) fn step(self, forward: bool) -> Option<usize> {
        let to = match (forward, self.listed) {
            (false, _) => self.index.checked_sub(1)?,
            (true, true) => self.index + 1,
            // The next one has moved up into its place.
            (true, false) => self.index,
        };
        (to < self.count).then_some(to)
    }
}

/// What the document asks of the panel.
pub(super) enum DiffOut {
    /// To the file before or after in the same list.
    Step {
        forward: bool,
    },
    OpenFile,
    /// Take the file into the commit, or leave it out.
    Tick,
    /// The same with one of its changes, by its number.
    Hunk(usize),
    /// Show the other one of its two sides.
    Side(Group),
    /// Why the note that was being written when its file went is not in the list.
    NotKept(&'static str),
    Close,
}

/// A diff ready to be drawn.
pub(super) struct Sheet {
    pub(super) diff: FileDiff,
    /// Of a picture, in place of the note that it is no text.
    pub(super) pictures: Option<Pictures>,
    /// As `diff.rows`.
    pub(super) lines: Vec<Line>,
    /// The rows the changes begin at.
    hunks: Vec<usize>,
    added: usize,
    removed: usize,
    /// The most characters a line has.
    widest: usize,
    /// How many digits the largest number of the old and of the new file has. 0: there is none.
    digits: (usize, usize),
}

/// A row as it is drawn.
pub(crate) struct Line {
    pub(crate) text: SharedString,
    /// In bytes of `text`.
    pub(crate) tokens: Vec<Token>,
    /// What of it changed, where the line is one that became another. In bytes of `text`.
    pub(crate) words: Vec<Range<usize>>,
    /// It ends in a carriage return, and that is a part of the change.
    pub(crate) ends_in_cr: bool,
}

/// `rows` as they are drawn, in the colours of `lang`. Off the UI thread: there may be many.
pub(crate) fn drawn(rows: &[DiffLine], lang: Lang) -> Vec<Line> {
    let texts: Vec<String> = rows.iter().map(row_text).collect();
    let colours = colours(rows, &texts, lang);
    let words = changed_words(|at| rows[at].kind, &texts);
    let line = |(((row, text), tokens), words): (((&DiffLine, String), _), _)| Line {
        text: text.into(),
        tokens,
        words,
        ends_in_cr: is_change(row.kind) && row.text.ends_with('\r'),
    };
    rows.iter().zip(texts).zip(colours).zip(words).map(line).collect()
}

impl Sheet {
    /// How many changes it has.
    pub(super) fn changes(&self) -> usize {
        self.hunks.len()
    }

    pub(super) fn new(diff: FileDiff, lang: Lang) -> Sheet {
        let lines = drawn(&diff.rows, lang);
        let count = |kind| diff.rows.iter().filter(|row| row.kind == kind).count();
        let digits = |numbers: &dyn Fn(&DiffLine) -> Option<u32>| {
            diff.rows.iter().filter_map(numbers).max().map_or(0, |n| n.to_string().len())
        };
        // A sign of an east Asian script takes the room of two others.
        let columns =
            |line: &Line| line.text.chars().map(|c| 1 + usize::from(c >= '\u{1100}')).sum();
        let begins = |(at, row): (usize, &DiffLine)| (row.kind == DiffKind::Hunk).then_some(at);
        Sheet {
            hunks: diff.rows.iter().enumerate().filter_map(begins).collect(),
            added: count(DiffKind::Add),
            removed: count(DiffKind::Del),
            widest: lines.iter().map(columns).max().unwrap_or(0),
            digits: (digits(&|row| row.old_line), digits(&|row| row.new_line)),
            lines,
            diff,
            pictures: None,
        }
    }
}

/// A row's text as it is drawn: without its sign, tabs as blanks, no longer than [`MAX_LINE`]. What
/// would show as nothing, or turn the text around it, shows as a sign: a diff is read to see what is
/// there.
fn row_text(row: &DiffLine) -> String {
    let line = match row.kind {
        DiffKind::Hunk => return heading(&row.text),
        DiffKind::Meta => return "No line break at the end".into(),
        DiffKind::Add | DiffKind::Del | DiffKind::Ctx => row.text.get(1..).unwrap_or_default(),
    };
    let mut chars = line.strip_suffix('\r').unwrap_or(line).chars();
    let text: String = chars.by_ref().take(MAX_LINE).collect();
    let mut text = visible_name(&text.replace('\t', "    "));
    if chars.next().is_some() {
        text.push('\u{2026}');
    }
    text
}

fn is_change(kind: DiffKind) -> bool {
    matches!(kind, DiffKind::Add | DiffKind::Del)
}

/// What stands over a change: the function git says it is in, else its line.
fn heading(header: &str) -> String {
    let inside = header.splitn(3, "@@").nth(2).unwrap_or_default().trim();
    match hunk_start(header) {
        _ if !inside.is_empty() => {
            visible_name(&inside.chars().take(MAX_LINE).collect::<String>().replace('\t', " "))
        }
        // A file that is gone has no new line.
        Some((old, new)) => format!("Line {}", if new == 0 { old } else { new }),
        None => String::new(),
    }
}

/// The colours of each row's text. Each change is read as the two pieces of code it is: with its
/// added lines, and with its removed ones.
fn colours(rows: &[DiffLine], texts: &[String], lang: Lang) -> Vec<Vec<Token>> {
    let mut colours = vec![Vec::new(); rows.len()];
    if lang == Lang::Plain {
        return colours;
    }
    let mut from = 0;
    while from < rows.len() {
        let next = rows[from + 1..].iter().position(|row| row.kind == DiffKind::Hunk);
        let to = next.map_or(rows.len(), |next| from + 1 + next);
        let side = |own: DiffKind| -> Vec<usize> {
            (from..to).filter(|&at| [DiffKind::Ctx, own].contains(&rows[at].kind)).collect()
        };
        let new = side(DiffKind::Add);
        for (&at, tokens) in new.iter().zip(line_tokens(&new, texts, lang)) {
            colours[at] = tokens;
        }
        let gone = |at: &usize| rows[*at].kind == DiffKind::Del;
        let old = side(DiffKind::Del);
        if old.iter().any(gone) {
            let read = old.iter().zip(line_tokens(&old, texts, lang));
            read.filter(|(at, _)| gone(at)).for_each(|(&at, tokens)| colours[at] = tokens);
        }
        from = to;
    }
    colours
}

/// The tokens of `side`'s lines, read as one text. None of a text too large to colour.
fn line_tokens(side: &[usize], texts: &[String], lang: Lang) -> Vec<Vec<Token>> {
    let mut lines = vec![Vec::new(); side.len()];
    if side.iter().map(|&at| texts[at].len() + 1).sum::<usize>() > HIGHLIGHT_MAX {
        return lines;
    }
    let code: Vec<&str> = side.iter().map(|&at| texts[at].as_str()).collect();
    let (mut line, mut start) = (0, 0);
    for token in highlight(&code.join("\n"), lang) {
        // One may reach over several lines.
        let mut from = token.range.start.max(start);
        while from < token.range.end {
            while from > start + code[line].len() {
                start += code[line].len() + 1;
                line += 1;
            }
            let to = token.range.end.min(start + code[line].len());
            if from < to {
                lines[line].push(Token { range: from - start..to - start, kind: token.kind });
            }
            // Over the line break.
            from = to + 1;
        }
    }
    lines
}

/// The change a step leads to. `hunks`: the rows they begin at, `view`: the rows on screen, `cursor`:
/// the one stepped to last. While that one is on screen the step goes on from it, else from the top
/// of what is on screen.
fn next_hunk(
    hunks: &[usize],
    view: Range<usize>,
    cursor: Option<usize>,
    forward: bool,
) -> Option<usize> {
    let last = hunks.len().checked_sub(1)?;
    let on_screen = |at: &usize| hunks.get(*at).is_some_and(|row| view.contains(row));
    Some(match (cursor.filter(on_screen), forward) {
        (Some(at), true) => (at + 1).min(last),
        (Some(at), false) => at.saturating_sub(1),
        (None, true) => hunks.iter().position(|&row| row > view.start).unwrap_or(last),
        (None, false) => hunks.iter().rposition(|&row| row < view.start).unwrap_or(0),
    })
}

/// How far a turn of the wheel moves the text sideways: with Shift, or on a wheel that turns that way.
fn sideways(delta: Point<Pixels>, shift: bool) -> Option<Pixels> {
    if delta.x.abs() > delta.y.abs() {
        return Some(delta.x);
    }
    (shift && delta.y != px(0.0)).then_some(delta.y)
}

pub(super) struct DiffDoc {
    /// Has the strip with the notes of the checkout.
    panel: WeakEntity<GitPanel>,
    /// Takes the keys when the document comes in front.
    pub(super) focus: FocusHandle,
    pub(super) subject: Option<Subject>,
    place: Place,
    /// Whether the file goes into the commit. `None`: it is of a commit.
    tick: Option<Tick>,
    pub(super) sheet: Option<Arc<Sheet>>,
    pub(super) noted: Noted,
    pub(super) marked: Option<Marked>,
    pub(super) finder: Option<Finder>,
    pub(super) looked: Looked,
    /// How near its pictures are looked at.
    pub(super) looks: Looks,
    /// Why the last read failed. What was read before that stays on screen.
    failed: Option<String>,
    /// Counts the files shown: an answer about an earlier one is dropped.
    epoch: u64,
    /// Ends the read that runs.
    watch: Watch,
    reading: bool,
    /// The file is to be read once more after that.
    again: bool,
    /// "Reading…" is said by now.
    slow: bool,
    pub(super) list: UniformListScrollHandle,
    /// The change stepped to last.
    cursor: Option<usize>,
    /// Sheets that are not shown any more: their pictures are freed at the next frame.
    gone: Vec<Arc<Sheet>>,
    /// How far the text is moved to the left.
    pub(super) x: Pixels,
    /// Where the head and the rows were painted last.
    head_at: Rc<Cell<Bounds<Pixels>>>,
    pub(super) rows_at: Rc<Cell<Bounds<Pixels>>>,
}

impl EventEmitter<DiffOut> for DiffDoc {}

impl DiffDoc {
    pub(super) fn new(panel: WeakEntity<GitPanel>, cx: &mut Context<Self>) -> Self {
        notes::watch(cx);
        DiffDoc {
            panel,
            focus: cx.focus_handle(),
            subject: None,
            place: Place::default(),
            tick: None,
            sheet: None,
            noted: Noted::default(),
            marked: None,
            finder: None,
            looked: Looked::default(),
            looks: Looks::default(),
            failed: None,
            epoch: 0,
            watch: Watch::default(),
            reading: false,
            again: false,
            slow: false,
            list: UniformListScrollHandle::new(),
            cursor: None,
            gone: Vec::new(),
            x: px(0.0),
            head_at: Rc::default(),
            rows_at: Rc::default(),
        }
    }

    pub(super) fn focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// How wide it was drawn last.
    pub(super) fn width(&self) -> Pixels {
        self.head_at.get().size.width
    }

    /// The file shown; `None` while the document is closed.
    pub(super) fn subject(&self) -> Option<&Subject> {
        self.subject.as_ref()
    }

    pub(super) fn place(&self) -> Place {
        self.place
    }

    /// Whether it shows this row of the list.
    pub(super) fn shows(&self, at: &RepoAt, path: &str) -> bool {
        self.subject.as_ref().is_some_and(|subject| subject.is_change(at, path))
    }

    /// What is on screen, for a step on a part of it, and the number it goes back by.
    pub(super) fn on_screen(&self) -> Option<(Subject, Arc<Sheet>, u64)> {
        Some((self.subject.clone()?, self.sheet.clone()?, self.epoch))
    }

    /// Shows `subject`. The file that is open already stays where it is scrolled to.
    pub(super) fn open(
        &mut self,
        subject: Subject,
        place: Place,
        tick: Option<Tick>,
        cx: &mut Context<Self>,
    ) {
        if !self.subject.as_ref().is_some_and(|open| open.is(&subject)) {
            self.keep_card(cx);
            self.noted = Noted::default();
            self.forget();
            self.list = UniformListScrollHandle::new();
            self.looks = Looks::default();
            (self.cursor, self.x) = (None, px(0.0));
        }
        self.subject = Some(subject);
        (self.place, self.tick) = (place, tick);
        self.read(cx);
        cx.notify();
    }

    /// The list was read again: the file as it is there now. `None`: it is not any more.
    pub(super) fn follow(
        &mut self,
        entry: Option<Entry>,
        place: Place,
        tick: Tick,
        cx: &mut Context<Self>,
    ) {
        let Some(subject) = &mut self.subject else { return };
        (self.place, self.tick) = (place, Some(tick));
        match entry {
            Some(entry) => {
                // The side it was on is empty by now.
                if !subject.group.holds(&entry) {
                    subject.group = Group::first(&entry, tick);
                }
                subject.entry = entry;
                self.read(cx);
            }
            None => {
                self.forget();
                if let Some(card) = &mut self.noted.card {
                    card.gone = true;
                }
            }
        }
        cx.notify();
    }

    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.keep_card(cx);
        self.noted = Noted::default();
        self.forget();
        (self.finder, self.looked) = (None, Looked::default());
        self.subject = None;
        cx.notify();
    }

    /// Drops what was read, and the read that runs.
    fn forget(&mut self) {
        self.epoch += 1;
        self.watch.cancel();
        (self.reading, self.again, self.slow) = (false, false, false);
        self.gone.extend(self.sheet.take());
        (self.failed, self.marked) = (None, None);
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let Some(subject) = self.subject.clone() else { return };
        if self.reading {
            self.again = true;
            return;
        }
        self.reading = true;
        self.watch = Watch::default();
        let (git, watch, last) =
            (git_on(&subject.at.disk, cx), self.watch.clone(), self.sheet.clone());
        let epoch = self.epoch;
        let read = cx.background_executor().spawn(async move { subject.read(&git, last, &watch) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.epoch != epoch {
                    return;
                }
                this.reading = false;
                this.take(read, cx);
                if std::mem::take(&mut this.again) {
                    this.read(cx);
                }
            });
        })
        .detach();
        if self.sheet.is_some() {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.epoch == epoch && this.sheet.is_none() {
                    this.slow = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The side `group` of the file number `epoch` as a step on a part of it left it. A read that runs
    /// is older.
    pub(super) fn replace(
        &mut self,
        epoch: u64,
        group: Group,
        sheet: Arc<Sheet>,
        cx: &mut Context<Self>,
    ) {
        if self.epoch == epoch {
            self.forget();
            if let Some(subject) = &mut self.subject {
                subject.group = group;
            }
            self.take(Ok(sheet), cx);
        }
    }

    /// Shows what was read.
    fn take(&mut self, read: Result<Arc<Sheet>, String>, cx: &mut Context<Self>) {
        match read {
            Ok(sheet) => {
                self.cursor = self.cursor.filter(|&at| at < sheet.hunks.len());
                // The rows a drag went over are other ones now.
                let same = self.sheet.as_ref().is_some_and(|last| Arc::ptr_eq(last, &sheet));
                if !same {
                    self.noted.pick = None;
                    self.marked = None;
                }
                let last = self.sheet.replace(sheet);
                if !same {
                    self.gone.extend(last);
                    finder::again(self, cx);
                }
                self.failed = None;
                self.look_at_notes(cx);
            }
            Err(why) => self.failed = Some(why),
        }
        cx.notify();
    }

    /// The first row on screen that shows whole, and the one after the last.
    pub(super) fn view(&self) -> Range<usize> {
        let list = self.list.0.borrow().base_handle.clone();
        let rows = |pixels: Pixels| f32::from(pixels) / LINE;
        let top = rows(-list.offset().y);
        let end = top + rows(list.bounds().size.height);
        // Half a pixel more or less is the same row.
        let slack = 0.5 / LINE;
        (top - slack).ceil().max(0.0) as usize..(end + slack).floor().max(0.0) as usize
    }

    fn step_hunk(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else { return };
        let Some(to) = next_hunk(&sheet.hunks, self.view(), self.cursor, forward) else { return };
        self.cursor = Some(to);
        self.list.scroll_to_item_strict(sheet.hunks[to], ScrollStrategy::Top);
        cx.notify();
    }

    pub(super) fn scroll_by(&self, rows: f32, cx: &mut Context<Self>) {
        let list = self.list.0.borrow().base_handle.clone();
        let (offset, least) = (list.offset(), -list.max_offset().y.max(px(0.0)));
        list.set_offset(point(offset.x, (offset.y - px(rows * LINE)).clamp(least, px(0.0))));
        cx.notify();
    }

    fn page(&self) -> f32 {
        (f32::from(self.list.0.borrow().base_handle.bounds().size.height) / LINE - 1.0).max(1.0)
    }

    /// Moves the text by `by` to the left, as far as the longest line goes.
    pub(super) fn move_text(&mut self, by: Pixels, window: &Window, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else { return };
        let most = self.columns(sheet, window).most;
        let x = (self.x + by).clamp(px(0.0), most);
        if x != self.x {
            self.x = x;
            cx.notify();
        }
    }

    pub(super) fn columns(&self, sheet: &Sheet, window: &Window) -> Columns {
        let text = window.text_system();
        let size = px(tokens::UI_FONT_SM);
        let id = text.resolve_font(&font(trunkr_ui::term_font()));
        let sign = text.em_advance(id, size).unwrap_or(size * 0.6);
        let number = |digits: usize| match digits {
            0 => px(0.0),
            // Room for three from the start: a short file and a long one look alike.
            digits => sign * digits.max(3) as f32 + px(tokens::SPACE_SM),
        };
        let numbers = (number(sheet.digits.0), number(sheet.digits.1));
        let gutter = px(MARK) + numbers.0 + numbers.1 + sign * 2.0 + px(tokens::SPACE_SM);
        let room = self.rows_at.get().size.width - gutter - px(tokens::SPACE_MD);
        let most = (sign * sheet.widest as f32 - room).max(px(0.0));
        Columns { sign, numbers, gutter, most }
    }

    /// A button in the head that is off at the end of its way.
    #[allow(clippy::too_many_arguments)]
    fn step_button(
        &self,
        id: &'static str,
        glyph: &'static [u8],
        tip: &'static str,
        on: bool,
        press: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Tip {
        let button = nav_button(id, glyph, t).debug_selector(move || id.into());
        let button = match on {
            true => {
                button.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| press(this, cx)))
            }
            false => button.opacity(0.45).cursor_default(),
        };
        Tip::new((id, 1u32), tip, button).flex_none()
    }

    /// Whether the file goes into the commit, with its tick.
    fn render_tick(&self, tick: Tick, word: bool, t: &ChromeTheme, cx: &mut Context<Self>) -> Tip {
        const SAYS: &str = "In the commit";
        let cell = div()
            .id("diff-tick")
            .debug_selector(|| "diff-tick".into())
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(BUTTON))
            .px(px(6.0))
            .rounded(rpx(tokens::RADIUS_XS))
            .text_color(hsla(t.text))
            .hover(|s| s.bg(hsla(t.hover)))
            .child(tick_box(box_state(tick), t))
            .children(word.then_some(SAYS));
        let press = cx.listener(|_, _: &Pressed, _, cx| cx.emit(DiffOut::Tick));
        let tip = match tick {
            Tick::Half => "A part of it goes into the commit",
            _ if word => "Whether the file goes into the commit",
            _ => SAYS,
        };
        Tip::new("diff-tick-tip", tip, pressable("diff-tick", cell, tokens::RADIUS_XS, press))
            .flex_none()
    }

    /// The two sides of a file that is staged in part: what goes in, and what does not.
    fn render_sides(
        &self,
        subject: &Subject,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let both = subject.entry.is_staged() && subject.entry.is_unstaged();
        let tick = self.tick.filter(|_| both && self.place.listed)?;
        let words =
            if tick == Tick::Half { ["Goes in", "Left out"] } else { ["Staged", "Not staged"] };
        let side = |id: &'static str, word: &'static str, group: Group| {
            let on = subject.group == group;
            let el = div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .items_center()
                .h(px(22.0))
                .px(px(tokens::SPACE_SM))
                .rounded(rpx(tokens::RADIUS_XS))
                .whitespace_nowrap()
                .text_color(hsla(if on { t.text } else { t.text_dim }))
                .map(|d| match on {
                    true => d.bg(hsla(t.bg_active)),
                    false => d.hover(|s| s.bg(hsla(t.hover))),
                })
                .child(word);
            let show = cx.listener(move |_, _: &Pressed, _, cx| cx.emit(DiffOut::Side(group)));
            pressable(id, el, tokens::RADIUS_XS, show)
        };
        let both = div().flex().flex_none().gap(px(2.0));
        Some(both.child(side("diff-side-in", words[0], Group::Staged)).child(side(
            "diff-side-out",
            words[1],
            Group::Changes,
        )))
    }

    fn render_head(&self, subject: &Subject, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        // Nothing was painted yet: as if there were room.
        let width = Some(f32::from(self.head_at.get().size.width)).filter(|width| *width > 0.0);
        let beside = Beside::new(width.unwrap_or(f32::MAX));
        let quiet = |text: String| {
            div().flex_none().text_color(hsla(t.text_dim)).whitespace_nowrap().child(text)
        };
        let sheet = self.sheet.as_ref();
        let counts = sheet.filter(|sheet| sheet.diff.note.is_none()).map(|sheet| {
            let count = |sign: &str, n: usize, colour| {
                (n > 0).then(|| div().text_color(hsla(colour)).child(format!("{sign}{n}")))
            };
            div()
                .flex()
                .flex_none()
                .gap(px(tokens::SPACE_XS))
                .children(count("+", sheet.added, t.added))
                .children(count("\u{2212}", sheet.removed, t.danger))
        });
        let place = self.place;
        let step = |forward: bool| {
            move |_: &mut Self, cx: &mut Context<Self>| cx.emit(DiffOut::Step { forward })
        };
        let files =
            (place.count > 1 || place.step(false).or(place.step(true)).is_some()).then(|| {
                let (back, on) = (place.step(false).is_some(), place.step(true).is_some());
                let said = match place.listed {
                    true => format!("{} of {}", place.index + 1, place.count),
                    false => format!("{} left", place.count),
                };
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(2.0))
                    .child(self.step_button(
                        "diff-prev-file",
                        icons::LEFT,
                        "Previous file (Alt+Left)",
                        back,
                        step(false),
                        t,
                        cx,
                    ))
                    .children(beside.place.then(|| quiet(said)))
                    .child(self.step_button(
                        "diff-next-file",
                        icons::RIGHT,
                        "Next file (Alt+Right)",
                        on,
                        step(true),
                        t,
                        cx,
                    ))
            });
        // What cannot be pressed now is off and not gone: the steps stay under the pointer.
        let several = sheet.is_some_and(|sheet| sheet.hunks.len() > 1);
        let up = self.step_button(
            "diff-prev-hunk",
            icons::UP,
            "Previous change (Shift+F7)",
            several,
            |this, cx| this.step_hunk(false, cx),
            t,
            cx,
        );
        let down = self.step_button(
            "diff-next-hunk",
            icons::DOWN,
            "Next change (F7)",
            several,
            |this, cx| this.step_hunk(true, cx),
            t,
            cx,
        );
        let hunks = beside.hunks.then(|| div().flex().flex_none().child(up).child(down));
        let press = |id: &'static str, label: &'static str, on: bool, out: fn() -> DiffOut| {
            Button::new(id, label)
                .size(Size::Compact)
                .disabled(!on)
                .on_press(cx.listener(move |_, _: &Pressed, _, cx| cx.emit(out())))
        };
        let there = place.listed && why_not_open(&subject.entry).is_none();
        let open = press("diff-open-file", "Open file", there, || DiffOut::OpenFile);
        let open = beside.open.then_some(open);
        let tick = self.tick.filter(|_| place.listed);
        let tick = tick.map(|tick| self.render_tick(tick, beside.word, t, cx));
        let of = subject.commit.as_ref().filter(|_| beside.word).map(|_| quiet(subject.word()));
        let close = self.step_button(
            "diff-close",
            icons::CLOSE,
            "Close (Esc)",
            true,
            |_, cx| cx.emit(DiffOut::Close),
            t,
            cx,
        );
        // As the head of an open file: the name, and faint after it the folder, which gives way first.
        let path = visible_name(&subject.entry.path);
        let (name, folder) = split(&subject.entry.path);
        let part = || div().min_w(px(0.0)).overflow_hidden().whitespace_nowrap();
        let name = part()
            // The start and the end tell files with long names apart.
            .text_ellipsis_middle()
            .text_size(px(tokens::UI_FONT_MD))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(hsla(t.text))
            .child(visible_name(name));
        let folder = part()
            .text_ellipsis_start()
            .flex_shrink(10_000.0)
            .text_color(hsla(t.text_faint))
            .child(visible_name(folder));
        let shown = div().flex().items_center().gap(px(tokens::SPACE_SM)).child(name).child(folder);
        let tip = match subject.from() {
            Some(from) => format!("{path}\nwas {}", visible_name(from)),
            None => path,
        };
        let path = Tip::new("diff-path", tip, shown).min_w(px(0.0)).overflow_hidden();
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .min_h(px(tokens::ROW_H_TWO))
            .pl(px(crate::doc_head::EDGE))
            .pr(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_XS))
            .child(probe(&self.head_at))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .child(path)
                    .children(of)
                    .children(counts.filter(|_| beside.counts))
                    .children(self.render_sides(subject, t, cx)),
            )
            .children(files)
            .children(hunks)
            .children(open)
            .children(tick)
            .child(close)
    }

    /// The rows, or the one line that stands for them.
    fn render_body(
        &mut self,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let said = |line: SharedString| {
            middle().child(cut_text("diff-note", line).max_w_full().text_color(hsla(t.text_faint)))
        };
        let instead = match (&self.sheet, &self.failed) {
            _ if !self.place.listed => Some(said("No changes left".into())),
            (Some(sheet), _) => match &sheet.pictures {
                Some(pictures) => Some(self.render_pictures(pictures, t, cx)),
                None => sheet.diff.note.map(|note| said(note.into())),
            },
            (None, Some(why)) => Some(said(why.clone().into())),
            (None, None) => {
                let wait = || running("diff-reading", "Reading\u{2026}", t, cx);
                Some(middle().children(self.slow.then(wait)))
            }
        };
        let sheet = self.sheet.clone().filter(|_| instead.is_none());
        let Some(sheet) = sheet else {
            // A note that is being written stays, whatever became of its lines.
            let card = self.render_card(None, t, window, cx);
            return div()
                .relative()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .children(instead)
                .children(card)
                .into_any_element();
        };
        // The document became wider, or the long line is gone.
        let columns = self.columns(&sheet, window);
        self.x = self.x.min(columns.most);
        let card = self.render_card(Some(&columns), t, window, cx);
        let finder = finder::render(self, t, cx);
        let count = sheet.lines.len();
        let rows = cx.processor(move |this, range: Range<usize>, window, cx| {
            let look = Look {
                columns: this.columns(&sheet, window),
                held: this.held(),
                paper: crate::theme::paper(cx),
                found: FoundLook::of(cx),
            };
            range.map(|at| this.render_line(&sheet, at, &look, cx)).collect()
        });
        let stale = self.failed.as_ref().map(|why| {
            cut_text("diff-stale", format!("Not up to date: {why}"))
                .flex_none()
                .px(px(crate::doc_head::EDGE))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.warning))
        });
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .children(stale)
            .children(finder.line)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .font_family(trunkr_ui::term_font())
                    .text_size(px(tokens::UI_FONT_SM))
                    .line_height(px(LINE))
                    .child(UniformScroll::new("diff-rows", &self.list, count, rows))
                    .child(self.mouse(cx))
                    .children(card)
                    .children(finder.over),
            )
            .into_any_element()
    }

    /// Takes the turns of the wheel that go sideways, before the list takes them as up and down, and
    /// follows a drag down the gutter wherever the mouse goes.
    fn mouse(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (this, rows_at) = (cx.weak_entity(), self.rows_at.clone());
        let (turned, moved) = (this.clone(), this.clone());
        canvas(
            move |bounds, window, _| {
                if rows_at.replace(bounds).size.width != bounds.size.width {
                    // A notify while drawing is dropped; ask for the next frame.
                    let view = window.current_view();
                    window.on_next_frame(move |_, cx| cx.notify(view));
                }
                window.insert_hitbox(bounds, HitboxBehavior::Normal)
            },
            move |_, hitbox, window, _| {
                window.on_mouse_event(move |e: &ScrollWheelEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
                        return;
                    }
                    let delta = e.delta.pixel_delta(px(LINE));
                    let Some(by) = sideways(delta, e.modifiers.shift) else { return };
                    cx.stop_propagation();
                    let _ = turned.update(cx, |this, cx| this.move_text(-by, window, cx));
                });
                let picks = |this: &WeakEntity<Self>, cx: &gpui::App| {
                    this.upgrade().is_some_and(|this| this.read(cx).noted.pick.is_some())
                };
                let marks = |this: &WeakEntity<Self>, cx: &gpui::App| {
                    this.upgrade().is_some_and(|this| this.read(cx).marked.is_some_and(|m| m.held))
                };
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let held = e.pressed_button == Some(MouseButton::Left);
                    if marks(&moved, cx) {
                        let _ = moved.update(cx, |this, cx| match held {
                            true => this.drag_text(e.position, window, cx),
                            false => this.leave_text(cx),
                        });
                    }
                    if !picks(&moved, cx) {
                        return;
                    }
                    let _ = moved.update(cx, |this, cx| match held {
                        true => this.drag_gutter(e.position.y, cx),
                        // It went up outside of the window.
                        false => this.leave_gutter(cx),
                    });
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    let up = phase == DispatchPhase::Capture && e.button == MouseButton::Left;
                    if up && marks(&this, cx) {
                        let _ = this.update(cx, |this, cx| this.leave_text(cx));
                    }
                    if up && picks(&this, cx) {
                        let _ = this.update(cx, |this, cx| this.leave_gutter(cx));
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    fn render_line(
        &self,
        sheet: &Sheet,
        at: usize,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (row, line) = (&sheet.diff.rows[at], &sheet.lines[at]);
        let (t, columns) = (&look.paper.chrome, &look.columns);
        let (sign, colour) = match row.kind {
            DiffKind::Hunk => return self.render_heading(sheet, at, look, cx),
            DiffKind::Add => ("+", Some(t.added)),
            DiffKind::Del => ("-", Some(t.danger)),
            DiffKind::Ctx | DiffKind::Meta => ("", None),
        };
        let number = |width: Pixels, number: Option<u32>| {
            (width > px(0.0)).then(|| {
                div()
                    .flex_none()
                    .w(width)
                    .text_right()
                    .text_color(hsla(t.text_faint))
                    .children(number.map(|n| n.to_string()))
            })
        };
        let styles = line.tokens.iter().map(|token| {
            let style = token_style(&look.paper, token.kind);
            (token.range.clone(), style)
        });
        let styles = with_words(styles.collect(), line, row.kind, t);
        let marked = self.marked.and_then(|marked| marked.part(at, line.text.len()));
        let (part, over) = marked.map_or((None, false), |(part, over)| (Some(part), over));
        // The match stepped to is marked, and has a look of its own.
        let here = |hit: &Range<usize>| !over && part.as_ref() == Some(hit);
        let hits = || self.looked.of_row(at).map(|hit| (here(&hit), hit));
        let stands = hits().any(|(here, _)| here);
        let ink = hsla(t.text);
        let styles = look.found.over(styles, hits().map(|(here, hit)| (hit, here)), ink);
        let styles = match part.filter(|_| !stands) {
            Some(part) => found::selected(styles, part, hsla(t.selection())),
            None => styles,
        };
        let text = StyledText::new(line.text.clone()).with_highlights(styles);
        let held = look.held.as_ref().is_some_and(|lines| lines.hold(row));
        let ground = held.then(|| div().absolute().inset_0().bg(hsla(t.text).opacity(HELD)));
        // git's own note, and a line without a number, take no notes.
        let line_of = row.old_line.or(row.new_line).is_some();
        let gutter = div()
            .flex()
            .flex_none()
            .child(self.render_mark(row, at, line_of, t))
            .children(number(columns.numbers.0, row.old_line))
            .children(number(columns.numbers.1, row.new_line))
            .child(
                div()
                    .flex_none()
                    .w(columns.sign * 2.0 + px(tokens::SPACE_SM))
                    .pl(px(tokens::SPACE_SM))
                    .text_color(colour.map_or(hsla(t.text_faint), hsla))
                    .child(sign),
            )
            .when(line_of, |d| {
                d.debug_selector(move || format!("diff-gutter-{at}"))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            this.press_gutter(at, cx)
                        }),
                    )
            });
        div()
            .group(LINE_ROW)
            .relative()
            .flex()
            .w_full()
            .h(px(LINE))
            .whitespace_nowrap()
            .when_some(colour, |d, colour| d.bg(hsla(colour).opacity(CHANGED)))
            .children(ground)
            .child(gutter)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .overflow_hidden()
                    .cursor_text()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseDownEvent, window, cx| {
                            this.press_text(e, window, cx)
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, e: &MouseDownEvent, window, cx| {
                            this.text_menu(e.position, window, cx)
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .ml(-self.x)
                            .text_color(hsla(match row.kind {
                                DiffKind::Meta => t.text_faint,
                                _ => t.text,
                            }))
                            .child(div().flex_none().child(text))
                            // The line break is marked too.
                            .children(over.then(|| {
                                div()
                                    .flex_none()
                                    .w(columns.sign / 2.0)
                                    .h(px(LINE))
                                    .bg(hsla(t.selection()))
                            }))
                            .children(line.ends_in_cr.then(|| {
                                div().flex_none().text_color(hsla(t.text_faint)).child("\u{240d}")
                            })),
                    ),
            )
            .into_any_element()
    }

    /// The left end of a row: the dot of a note that ends there, the line down to it, or under the
    /// mouse the sign that one can be written.
    fn render_mark(&self, row: &DiffLine, at: usize, line_of: bool, t: &ChromeTheme) -> Div {
        let marks = &self.noted.marks;
        let through = marks.iter().any(|mark| mark.row > at && mark.lines.hold(row));
        let mark = marks.iter().rev().find(|mark| mark.row == at);
        let from = mark.is_some_and(|mark| mark.lines.first != mark.lines.last);
        let line = (through || from).then(|| {
            let line = div().absolute().left(px(MARK / 2.0 - 0.5)).top_0().w(px(1.0));
            let line = if through { line.bottom_0() } else { line.h(px(LINE / 2.0)) };
            line.bg(hsla(t.text_faint))
        });
        let sign = match mark {
            Some(mark) => {
                let colour = if mark.sent { t.text_faint } else { t.text };
                let dot = div()
                    .debug_selector(move || format!("diff-dot-{at}"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(MARK))
                    .h(px(LINE))
                    .child(div().size(px(7.0)).rounded_full().bg(hsla(colour)));
                Some(Tip::new(("diff-dot", at), mark.text.clone(), dot).into_any_element())
            }
            None if line_of && self.noted.pick.is_none() => {
                let plus = div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(16.0))
                    .rounded(rpx(4.0))
                    .bg(hsla(t.bg_active))
                    .child(icons::icon(icons::PLUS, 12.0).text_color(hsla(t.text)));
                // Over an open card the tooltip would hide what is written there.
                let plus = if self.noted.card.is_none() {
                    let says = "Write a note. Drag for more lines";
                    Tip::new(("diff-plus", at), says, plus).into_any_element()
                } else {
                    plus.into_any_element()
                };
                let hidden = div().invisible().group_hover(LINE_ROW, |s| s.visible()).child(plus);
                Some(hidden.into_any_element())
            }
            None => None,
        };
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(MARK))
            .h(px(LINE))
            .children(line)
            .children(sign)
    }

    /// The row over a change: where it is, and the button that takes it in or leaves it out.
    fn render_heading(
        &self,
        sheet: &Sheet,
        at: usize,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &look.paper.chrome;
        let number = sheet.hunks.partition_point(|&row| row < at);
        let here = self.cursor == Some(number);
        let says = self.subject.as_ref().zip(self.tick).and_then(|(subject, tick)| {
            hunk_word(subject.group, tick, subject.entry.is_unstaged())
        });
        let press = says.filter(|_| sheet.diff.patch.is_some()).map(|says| {
            div()
                .id(("diff-hunk", number))
                .debug_selector(move || format!("diff-hunk-{number}"))
                .flex_none()
                .px(px(tokens::SPACE_SM))
                .rounded(rpx(tokens::RADIUS_XS))
                .cursor_pointer()
                .text_color(hsla(t.text))
                .hover(|s| s.bg(hsla(t.hover_step())))
                .child(says)
                .on_click(
                    cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(DiffOut::Hunk(number))),
                )
                .font_family(trunkr_ui::ui_font())
                .font_weight(FontWeight::NORMAL)
                .text_size(px(tokens::UI_FONT_XS))
        });
        let press = press.map(|press| {
            let tip = "For the next commit alone. The lines stay in the file";
            Tip::new(("diff-hunk-tip", number), tip, press).flex_none()
        });
        div()
            .flex()
            .items_center()
            .w_full()
            .h(px(LINE))
            .pl(look.columns.gutter)
            .pr(px(tokens::SPACE_XS))
            .gap(px(tokens::SPACE_SM))
            .bg(hsla(if here { t.bg_active } else { t.hover }))
            .text_color(hsla(if here { t.text } else { t.text_dim }))
            .child(cut_text(("diff-heading", number), sheet.lines[at].text.clone()).flex_1())
            .children(press)
            .into_any_element()
    }
}

/// What the button of a change says, on the side `group` of a file with this tick. `None`: there is
/// none, where the change goes in or stays out with all of the file. `more`: some of the file is not
/// staged.
fn hunk_word(group: Group, tick: Tick, more: bool) -> Option<&'static str> {
    match (group, tick) {
        (Group::Conflicts, _) | (Group::Staged, Tick::Off) => None,
        // The rest goes in too, which is on the other side.
        (Group::Staged, Tick::On) if more => None,
        (Group::Staged, _) | (Group::Changes, Tick::On) => Some("Leave out"),
        (Group::Changes, _) => Some("Take in"),
    }
}

/// `styles` with a stronger ground under what of `line` changed.
pub(crate) fn with_words(styles: Styles, line: &Line, kind: DiffKind, t: &ChromeTheme) -> Styles {
    let colour = if kind == DiffKind::Del { t.danger } else { t.added };
    found::grounded(styles, &line.words, hsla(colour).opacity(WORD))
}

/// How strong the ground of an added or a removed line is.
const CHANGED: f32 = 0.12;
/// How much of its colour what changed in such a line has besides.
const WORD: f32 = 0.24;
/// How strong the ground of a line is that is picked for a note.
const HELD: f32 = 0.1;
/// The room for a note's dot.
const MARK: f32 = 20.0;
/// The group of a row's parts, for what shows under the mouse.
const LINE_ROW: &str = "diff-line";

/// The widths of the rows' parts.
pub(super) struct Columns {
    /// One character.
    sign: Pixels,
    /// The old file's numbers and the new one's.
    numbers: (Pixels, Pixels),
    /// All that stays while the text moves.
    pub(super) gutter: Pixels,
    /// How far the text can be moved.
    most: Pixels,
}

/// What every row of a frame is drawn with.
struct Look {
    columns: Columns,
    /// The lines a note is written on.
    held: Option<Lines>,
    paper: Palette,
    found: FoundLook,
}

impl Render for DiffDoc {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = crate::theme::paper(cx).chrome;
        for sheet in std::mem::take(&mut self.gone) {
            sheet.pictures.iter().for_each(|pictures| pictures.let_go(cx));
        }
        let focus = self.focus.clone();
        // The keys of the document are signs and steps in a text that is written in it.
        let typing = !self.focus.is_focused(window) && self.focus.contains_focused(window, cx);
        let doc = div()
            .when(!typing, |d| d.key_context(CONTEXT))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if this.focus.is_focused(window) && this.picture_key(&e.keystroke) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .text_color(hsla(t.text))
            // A press anywhere in here gives the document the keys, and none of its buttons, which
            // may be gone after it.
            .capture_any_mouse_down(move |_, window, cx| {
                window.prevent_default();
                window.focus(&focus, cx);
            });
        let doc = hears::<CloseDiff>(doc, cx, |_, _, cx| cx.emit(DiffOut::Close));
        let doc = hears::<PrevFile>(doc, cx, |_, _, cx| cx.emit(DiffOut::Step { forward: false }));
        let doc = hears::<NextFile>(doc, cx, |_, _, cx| cx.emit(DiffOut::Step { forward: true }));
        let doc = hears::<PrevHunk>(doc, cx, |this, _, cx| this.step_hunk(false, cx));
        let doc = hears::<NextHunk>(doc, cx, |this, _, cx| this.step_hunk(true, cx));
        let doc = hears::<LineUp>(doc, cx, |this, _, cx| this.scroll_by(-1.0, cx));
        let doc = hears::<LineDown>(doc, cx, |this, _, cx| this.scroll_by(1.0, cx));
        let doc = hears::<PageUp>(doc, cx, |this, _, cx| this.scroll_by(-this.page(), cx));
        let doc = hears::<PageDown>(doc, cx, |this, _, cx| this.scroll_by(this.page(), cx));
        let doc = hears::<ToStart>(doc, cx, |this, _, cx| this.scroll_by(-1e6, cx));
        let doc = hears::<ToEnd>(doc, cx, |this, _, cx| this.scroll_by(1e6, cx));
        let step = px(SIDESTEP * tokens::UI_FONT_SM * 0.6);
        let doc = hears::<MoveLeft>(doc, cx, move |this, w, cx| this.move_text(-step, w, cx));
        let doc = hears::<MoveRight>(doc, cx, move |this, w, cx| this.move_text(step, w, cx));
        let doc = hears::<CopyMarked>(doc, cx, |this, _, cx| this.copy_marked(cx));
        let doc = hears::<MarkAll>(doc, cx, |this, _, cx| this.mark_all(cx));
        let doc = finder::hears(doc, cx);
        let Some(subject) = self.subject.clone() else { return doc };
        let head = self.render_head(&subject, &t, cx);
        let body = self.render_body(&t, window, cx);
        let notes = self.panel.update(cx, |panel, cx| panel.render_notes(cx)).ok().flatten();
        doc.child(head).child(body).children(notes)
    }
}

/// `d` doing `act` when the action `A` reaches it.
fn hears<A: Action>(
    d: Div,
    cx: &mut Context<DiffDoc>,
    act: impl Fn(&mut DiffDoc, &mut Window, &mut Context<DiffDoc>) + 'static,
) -> Div {
    d.on_action(cx.listener(move |this, _: &A, window, cx| act(this, window, cx)))
}

#[cfg(test)]
impl DiffDoc {
    /// What it shows, row by row: a sign and the text, or the line that stands for the rows.
    pub(crate) fn says(&self) -> Vec<String> {
        if !self.place.listed {
            return vec!["No changes left".into()];
        }
        let Some(sheet) = &self.sheet else { return self.failed.clone().into_iter().collect() };
        if let Some(pictures) = &sheet.pictures {
            return pictures.says();
        }
        if let Some(note) = sheet.diff.note {
            return vec![note.into()];
        }
        let sign = |row: &DiffLine| match row.kind {
            DiffKind::Hunk => "@",
            DiffKind::Add => "+",
            DiffKind::Del => "-",
            DiffKind::Ctx | DiffKind::Meta => " ",
        };
        let rows = sheet.diff.rows.iter().zip(&sheet.lines);
        rows.map(|(row, line)| format!("{}{}", sign(row), line.text)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::diff_lines::diff_lines;
    use trunkr_core::syntax::Kind;

    fn sheet(text: &str, lang: Lang) -> Sheet {
        Sheet::new(FileDiff { rows: diff_lines(text), ..FileDiff::default() }, lang)
    }

    #[test]
    fn a_row_shows_what_is_there() {
        let long = "x".repeat(MAX_LINE);
        let text = format!(
            "@@ -7,2 +7,4 @@ fn send(\n \tlet a;\r\n-old\n+new\r\n+{long}\n+{long}y\n+a\u{202e}b\n\\ No newline at end of file\n@@ -0,0 +90 @@\n"
        );
        let sheet = sheet(&text, Lang::Plain);
        let texts: Vec<&str> = sheet.lines.iter().map(|line| &*line.text).collect();
        assert_eq!(texts[..4], ["fn send(", "    let a;", "old", "new"]);
        // As long as it may be, and one longer.
        assert_eq!((texts[4], texts[5]), (&*long, &*format!("{long}\u{2026}")));
        // What turns the text around is said, not done.
        assert_eq!(texts[6..], ["a\\u{202E}b", "No line break at the end", "Line 90"]);
        // The line end counts where it changed.
        let ends: Vec<bool> = sheet.lines.iter().map(|line| line.ends_in_cr).collect();
        assert_eq!(ends[..4], [false, false, false, true]);
        assert_eq!((sheet.added, sheet.removed), (4, 1));
        assert_eq!(sheet.hunks, [0, 8]);
        assert_eq!(sheet.widest, MAX_LINE + 2, "the sign at the end counts for two");
    }

    /// The name keeps half of the head, or the room most names take; the rest comes after that.
    #[test]
    fn the_head_adds_only_what_leaves_the_name_its_room() {
        let all = Beside { place: true, hunks: true, counts: true, open: true, word: true };
        assert_eq!(Beside::new(f32::MAX), all);
        assert_eq!(Beside::new(760.0), Beside { word: false, ..all });
        let some = Beside { place: true, hunks: true, ..Beside::default() };
        assert_eq!(Beside::new(620.0), some);
        assert_eq!(Beside::new(380.0), Beside::default());
    }

    #[test]
    fn a_change_can_be_left_out_of_what_goes_in() {
        use Group::{Changes, Staged};
        assert_eq!(hunk_word(Changes, Tick::On, true), Some("Leave out"));
        assert_eq!(hunk_word(Changes, Tick::Half, true), Some("Take in"));
        assert_eq!(hunk_word(Changes, Tick::Off, true), Some("Take in"));
        assert_eq!(hunk_word(Staged, Tick::Half, true), Some("Leave out"));
        assert_eq!(hunk_word(Staged, Tick::On, false), Some("Leave out"));
        assert_eq!(hunk_word(Staged, Tick::On, true), None);
        assert_eq!(hunk_word(Staged, Tick::Off, false), None);
    }

    /// Each side is read as the code it is: a comment that one side opens colours no line of the
    /// other.
    #[test]
    fn the_colours_are_of_the_lines_own_side() {
        let text = "@@ -1,3 +1,3 @@\n let a = 1;\n-/* old\n+let b = 2;\n let c = 3;\n@@ -9 +9 @@\n-let \"x\n+let \"y\"\n";
        let sheet = sheet(text, Lang::for_path("a.rs"));
        let kinds = |at: usize| {
            let line = &sheet.lines[at];
            let one = |token: &Token| (&line.text[token.range.clone()], token.kind);
            line.tokens.iter().map(one).collect::<Vec<_>>()
        };
        assert_eq!(kinds(1), [("let", Kind::Keyword), ("1", Kind::Number)]);
        assert_eq!(kinds(2), [("/* old", Kind::Comment)]);
        assert_eq!(kinds(3), [("let", Kind::Keyword), ("2", Kind::Number)]);
        // After the comment the old side opened, on the new side.
        assert_eq!(kinds(4), [("let", Kind::Keyword), ("3", Kind::Number)]);
        // The next change starts afresh.
        assert_eq!(kinds(6)[0], ("let", Kind::Keyword));
        assert_eq!(kinds(7), [("let", Kind::Keyword), ("\"y\"", Kind::String)]);
    }

    #[test]
    fn a_colour_over_several_lines_is_cut_at_their_ends() {
        let text = "@@ -0,0 +1,4 @@\n+a /* one\n+\n+ü two */ b\n+c\n";
        let sheet = sheet(text, Lang::for_path("a.rs"));
        let mut ranges = Vec::new();
        for (row, line) in sheet.lines.iter().enumerate() {
            ranges.extend(line.tokens.iter().map(|token| (row, token.range.clone())));
        }
        assert_eq!(ranges, [(1, 2..8), (3, 0..9)]);
    }

    #[test]
    fn a_step_goes_to_the_next_change() {
        let hunks = [0, 30, 40, 200];
        let step = |view, cursor, forward| next_hunk(&hunks, view, cursor, forward);
        // Just opened: the first one is what is looked at.
        assert_eq!(step(0..35, None, true), Some(1));
        assert_eq!(step(0..35, None, false), Some(0));
        // On from the last step, while it is on screen; at the end it stays.
        assert_eq!(step(30..65, Some(1), true), Some(2));
        assert_eq!(step(30..65, Some(2), false), Some(1));
        assert_eq!(step(180..215, Some(3), true), Some(3));
        // Scrolled away since: on from there.
        assert_eq!(step(100..135, Some(0), true), Some(3));
        assert_eq!(step(100..135, Some(0), false), Some(2));
        assert_eq!(next_hunk(&[], 0..35, None, true), None);
    }

    #[test]
    fn a_step_goes_to_the_next_file() {
        let at = |index, listed| Place { index, count: 3, listed };
        let ways = |place: Place| (place.step(false), place.step(true));
        assert_eq!(ways(at(0, true)), (None, Some(1)));
        assert_eq!(ways(at(2, true)), (Some(1), None));
        // It was staged: the next one stands in its place now.
        assert_eq!(ways(at(1, false)), (Some(0), Some(1)));
        assert_eq!(ways(at(3, false)), (Some(2), None));
        assert_eq!(ways(Place::default()), (None, None));
    }

    #[test]
    fn the_wheel_moves_the_text_with_shift_or_by_itself() {
        let turn = |x: f32, y: f32, shift| sideways(point(px(x), px(y)), shift);
        assert_eq!(turn(0.0, 60.0, false), None);
        assert_eq!(turn(0.0, 60.0, true), Some(px(60.0)));
        assert_eq!(turn(60.0, 0.0, true), Some(px(60.0)));
        assert_eq!(turn(-9.0, 2.0, false), Some(px(-9.0)));
        assert_eq!(turn(1.0, 9.0, false), None);
    }
}
