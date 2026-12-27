//! The files that differ from the last commit: one list with a tick on each, which says what the next
//! commit takes, and over it the files in conflict. What a press stands for is worked out apart from
//! the drawing: the rows, the letters, the ticks ([`trunkr_git::ticks`]). A row's file shows as a diff
//! ([`super::diff`]) or, with Ctrl, in Files.

use std::sync::Arc;

use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Div, FontWeight, KeyDownEvent, MouseButton,
    MouseDownEvent, ScrollStrategy, SharedString, Window, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::sftp::visible_name;
use trunkr_git::changes::{Changes, Conflict, Entry, EntryKind, Lines, MAX_ROWS};
use trunkr_git::ignore::{Ignore, line as ignore_line};
use trunkr_git::service::{Disk, Git, NOT_ON_A_SERVER, RepoAt};
use trunkr_git::ticks::{Tick, can_tick, is_fixed, over_all};
use trunkr_ui::{
    BoxState, MenuFamily, MenuItem, Pressed, RowKey, Tip, UniformScroll, flash, flash_refused,
    hsla, open_menu, pressable, rpx, tick_box,
};

use super::diff::{Place, Subject};
use super::discard::why_not_discard;
use super::operation::conflict_text;
use super::read::native;
use super::{GitPanel, Job, Open, Part};
use crate::icons;
use crate::workspace::{BUTTON, ROW, nav_button, row_button, swap};

/// Which of a file's differences a diff shows: git keeps what is staged apart from what is not, and a
/// conflict from both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Group {
    Conflicts,
    Staged,
    Changes,
}

impl Group {
    pub(super) fn holds(self, entry: &Entry) -> bool {
        match self {
            Group::Conflicts => entry.conflict.is_some(),
            Group::Staged => entry.is_staged(),
            Group::Changes => entry.is_unstaged(),
        }
    }

    /// The diff a press on a row opens: what of the file goes into the commit.
    pub(super) fn first(entry: &Entry, tick: Tick) -> Group {
        let staged = entry.is_staged() && (tick == Tick::Half || !entry.is_unstaged());
        if staged { Group::Staged } else { Group::Changes }
    }
}

/// A row of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    /// The heading over the files in conflict, and how many these are.
    Conflicts(usize),
    /// The heading over all others.
    Files,
    /// A file, by its place among the entries.
    File(usize),
}

/// The list: what is in conflict, then all others, by path. No heading without a file.
pub(super) fn rows(changes: &Changes) -> Vec<Row> {
    let sorted = |conflicts: bool| {
        let all = changes.entries.iter().enumerate();
        let own = all.filter(|(_, entry)| entry.conflict.is_some() == conflicts);
        let mut files: Vec<usize> = own.map(|(at, _)| at).collect();
        files.sort_by_cached_key(|&at| key(&changes.entries[at].path));
        files
    };
    let mut rows = Vec::new();
    for (conflicts, files) in [(true, sorted(true)), (false, sorted(false))] {
        if !files.is_empty() {
            rows.push(if conflicts { Row::Conflicts(files.len()) } else { Row::Files });
            rows.extend(files.into_iter().map(Row::File));
        }
    }
    rows
}

/// The letter of `entry`, and the word for it. A new file has the same one before the commit and in
/// it.
pub(super) fn letter(entry: &Entry) -> (char, &'static str) {
    if entry.conflict.is_some() {
        return ('!', "Conflict");
    }
    let letter = match (entry.index, entry.tree) {
        (_, '?') => '?',
        (_, 'D') => 'D',
        ('.', tree) => tree,
        (index, _) => index,
    };
    match letter {
        '?' if entry.kind == EntryKind::Folder => ('N', "New folder"),
        '?' | 'A' | 'C' => ('N', "New file"),
        'D' => ('D', "Deleted"),
        'R' => ('R', "Renamed"),
        'T' => ('T', "Type changed"),
        _ => ('M', "Changed"),
    }
}

fn letter_colour(letter: char, t: &ChromeTheme) -> Rgba {
    match letter {
        'N' => t.added,
        'D' | '!' => t.danger,
        _ => t.warning,
    }
}

/// A path as its name and the folder it is in. A folder keeps the `/` at its end.
pub(super) fn split(path: &str) -> (&str, &str) {
    let end = path.trim_end_matches('/').len();
    let at = path[..end].rfind('/').map_or(0, |at| at + 1);
    (&path[at..], path[..at].trim_end_matches('/'))
}

/// "1,234".
pub(super) fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut said = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            said.push(',');
        }
        said.push(digit);
    }
    said
}

/// "3 of 4 files", and "4 files" when all of them go in.
fn how_many(ticked: usize, files: usize) -> String {
    let all = if files == 1 { "1 file".into() } else { format!("{} files", grouped(files)) };
    if ticked == files { all } else { format!("{} of {all}", grouped(ticked)) }
}

/// What was pressed while something else ran there.
pub(super) enum Later {
    Discard(Vec<Entry>),
    /// Brings back what the discard `id` took, whose first file was `first`.
    Undo {
        id: String,
        first: String,
    },
    Do(Do),
}

/// Any other step, for the checkout it was pressed in.
type Do = Box<dyn FnOnce(&mut GitPanel, RepoAt, &mut Window, &mut Context<GitPanel>)>;

/// The files as the list has them, each with its row.
fn files(open: &Open) -> Vec<(usize, &Entry)> {
    let file = |(row, is): (usize, &Row)| match *is {
        Row::File(at) => Some((row, open.changes.entries.get(at)?)),
        Row::Conflicts(_) | Row::Files => None,
    };
    open.rows.iter().enumerate().filter_map(file).collect()
}

/// The files a diff can be shown of, in the order of the list.
fn with_diff(open: &Open) -> impl Iterator<Item = &Entry> {
    let there = |entry: &&Entry| entry.conflict.is_none() && why_no_diff(entry).is_none();
    files(open).into_iter().map(|(_, entry)| entry).filter(there)
}

/// Where the file at `path` stands among them, and its row while it is listed.
pub(super) fn find<'a>(open: &'a Open, path: &str) -> (Place, Option<&'a Entry>) {
    let mut place = Place::default();
    let (own, mut found) = (key(path), None);
    for entry in with_diff(open) {
        if entry.path == path {
            found = Some(entry);
        } else if key(&entry.path) < own {
            place.index += 1;
        }
        place.count += 1;
    }
    place.listed = found.is_some();
    (place, found)
}

/// What the files are sorted by.
fn key(path: &str) -> (String, String) {
    (path.to_lowercase(), path.to_owned())
}

pub(super) const NO_NAME: &str = "This name is not valid text";

/// Why the tick of a row stays as it is.
pub(super) fn why_no_tick(entry: &Entry, merging: bool) -> Option<&'static str> {
    match entry.kind {
        _ if !entry.has_valid_name() => Some(NO_NAME),
        EntryKind::Repository => Some("This is a repository of its own"),
        _ if is_fixed(entry, merging) => Some("It came with the merge"),
        _ => None,
    }
}

impl Open {
    pub(super) fn tick(&self, path: &str) -> Tick {
        let mut rows = self.ticked.rows();
        rows.find(|(entry, _)| entry.path == path).map_or(Tick::Off, |(_, tick)| tick)
    }
}

impl GitPanel {
    /// Does what was pressed in the checkout `at`. While something runs there it waits for that.
    pub(super) fn start(
        &mut self,
        at: RepoAt,
        press: Later,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_at(&at) {
            self.word = None;
        }
        match self.busy.get_mut(&at.key()) {
            Some(busy) => busy.waits.push_back(press),
            None => self.run_press(at, press, window, cx),
        }
        cx.notify();
    }

    pub(super) fn run_press(
        &mut self,
        at: RepoAt,
        press: Later,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match press {
            Later::Discard(rows) => self.run_discard(at, rows, window, cx),
            Later::Undo { id, first } => self.run_undo(at, id, first, window, cx),
            Later::Do(go) => go(self, at, window, cx),
        }
    }

    /// Changes the ticks of the checkout on screen, and shows them.
    pub(super) fn tick_with(
        &mut self,
        change: impl FnOnce(&mut trunkr_git::ticks::Ticks, &Changes, bool),
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.key() else { return };
        let super::State::Open(open) = &mut self.state else { return };
        let merging = open.is_merging();
        let ticks = self.ticks.entry(key).or_default();
        change(ticks, &open.changes, merging);
        open.ticked = Arc::new(ticks.of(&open.changes, merging));
        self.follow_diff(cx);
        cx.notify();
    }

    /// A press on the tick of a file, or Space on its row. `through`: with all files from the one
    /// pressed last, as that one is.
    pub(super) fn press_tick(&mut self, path: &str, through: bool, cx: &mut Context<Self>) {
        let from = self.ticked_last.replace(path.to_owned()).filter(|_| through);
        let Some(open) = self.open() else { return };
        let span = from.and_then(|from| {
            let files = files(open);
            let place = |path: &str| files.iter().position(|(_, entry)| entry.path == path);
            let (from, to) = (place(&from)?, place(path)?);
            let on = open.tick(&files[from].1.path) != Tick::Off;
            let span = &files[from.min(to)..=from.max(to)];
            Some((span.iter().map(|(_, entry)| entry.path.clone()).collect::<Vec<_>>(), on))
        });
        match span {
            Some((paths, on)) => self.tick_with(
                |ticks, changes, merging| {
                    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
                    ticks.set(changes, &paths, on, merging)
                },
                cx,
            ),
            None => {
                self.tick_with(|ticks, changes, merging| ticks.press(changes, path, merging), cx)
            }
        }
    }

    /// The tick in the heading: all of them, or none once all are.
    fn tick_all(&mut self, _: &Pressed, _: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        let on = over_all(&open.ticked) != Tick::On;
        self.tick_with(
            |ticks, changes, merging| {
                let paths: Vec<&str> = changes.entries.iter().map(|e| e.path.as_str()).collect();
                ticks.set(changes, &paths, on, merging)
            },
            cx,
        );
    }

    /// The files under the heading, for its discard button.
    fn all(&self) -> Vec<Entry> {
        let entries = self.open().map(|open| open.changes.entries.iter());
        entries.into_iter().flatten().filter(|entry| entry.conflict.is_none()).cloned().collect()
    }

    /// The list.
    pub(super) fn render_changes(
        &self,
        open: &Open,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if open.is_clean() {
            return None;
        }
        let cut = open.changes.cut.then(|| {
            let line = format!("Showing {} changes", grouped(open.changes.entries.len()));
            div()
                .flex_none()
                .px(px(tokens::SPACE_MD))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(Tip::new("git-cut", format!("The list ends at {MAX_ROWS}"), line))
        });
        let rows = cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
            let t = *trunkr_ui::chrome(cx);
            let Some(open) = this.open() else { return Vec::new() };
            let keys = this.keys.show(window).then(|| this.keys_at(&files(open))).flatten();
            let rows = open.rows.get(range.clone()).unwrap_or_default();
            range
                .zip(rows)
                .map(|(at, row)| {
                    let ring = (keys == Some(at)).then(|| this.keys.ring(at, &t));
                    this.render_row(open, *row, ring, &t, cx)
                })
                .collect()
        });
        let count = open.rows.len();
        let list = UniformScroll::new("git-changes", &self.list, count, rows);
        let whole = count as f32 * tokens::SIDE_ROW_H;
        let least = whole.min(LEAST_ROWS * tokens::SIDE_ROW_H);
        // As tall as its rows, so what is to push stands right under them; a long one gives way.
        let list = div()
            .flex()
            .flex_col()
            .h(px(whole))
            .min_h(px(least))
            .child(div().flex_1().min_h(px(0.0)).child(list));
        Some(div().flex().flex_col().min_h(px(least)).children(cut).child(list))
    }

    fn render_row(
        &self,
        open: &Open,
        row: Row,
        ring: Option<Div>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The room at the sides is a part of the row, so the list scrolls from edge to edge.
        let side = |row: AnyElement| div().w_full().px(px(tokens::SPACE_XS)).child(row);
        match row {
            Row::Conflicts(count) => {
                let count = div().text_color(hsla(t.text_faint)).child(grouped(count));
                side(head(t).child("Conflicts").child(count).into_any_element())
            }
            Row::Files => side(self.render_head(open, t, cx)),
            Row::File(at) => match (open.changes.entries.get(at), open.ticked.ticks.get(at)) {
                (Some(entry), Some(tick)) => {
                    side(self.render_file(open, entry, *tick, ring, t, cx))
                }
                _ => div(),
            },
        }
        .into_any_element()
    }

    /// How many files go in, with the tick for all of them.
    fn render_head(&self, open: &Open, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let all = over_all(&open.ticked);
        let tick = tick_cell("git-tick-all".into(), all, t);
        // Around the box, not around the cell, which reaches to the words beside it.
        let tick = pressable("git-tick-all", tick, tokens::RADIUS_XS, cx.listener(Self::tick_all))
            .ring_inset(tokens::SPACE_XS);
        let says = if all == Tick::On { "Leave all out" } else { "Take all in" };
        let files = open.changes.entries.iter().filter(|entry| entry.conflict.is_none()).count();
        // `why_not` is the hover of a button that cannot do it, whose press says the same.
        let discard = (!open.changes.cut).then(|| {
            let why_not = (open.at.disk != Disk::Here).then_some(NOT_ON_A_SERVER);
            let button = nav_button("git-discard-all", icons::DISCARD, t)
                .when(why_not.is_some(), |d| d.opacity(0.45))
                .debug_selector(|| "git-discard-all".into());
            let press = cx.listener(|this, _: &Pressed, window, cx| {
                let rows = this.all();
                this.ask_discard(rows, window, cx)
            });
            let button = pressable("git-discard-all", button, tokens::RADIUS_XS, press);
            Tip::new("git-discard-all-tip", why_not.unwrap_or("Discard all\u{2026}"), button)
        });
        head(t)
            .pl(px(0.0))
            .gap(px(0.0))
            .child(Tip::new("git-tick-all-tip", says, tick).flex_none())
            .child(how_many(open.ticked.count(), files))
            .child(div().flex_1())
            .children(discard)
            .into_any_element()
    }

    fn render_file(
        &self,
        open: &Open,
        entry: &Entry,
        tick: Tick,
        ring: Option<Div>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = |what: &str| SharedString::from(format!("git-{what}-{}", entry.path));
        let end = match entry.conflict {
            Some(conflict) => {
                let during = open.operation.as_ref().map(|open| open.kind);
                div().text_color(hsla(t.text_dim)).child(conflict_text(conflict, during))
            }
            None => lines(self.lines_of(open, entry), t),
        };
        let end = end.whitespace_nowrap().text_size(px(tokens::UI_FONT_SM));
        let end = if entry.conflict.is_some() {
            let resolve = self.resolve_button(id("resolve"), entry, cx);
            swap(RESOLVE, div().px(px(tokens::SPACE_XS)).child(end), resolve)
        } else {
            swap(BUTTON, end, self.discard_button(id("discard"), entry, t, cx))
        };
        let tick = entry
            .conflict
            .is_none()
            .then(|| self.render_tick(id("tick"), entry, tick, open.is_merging(), t, cx));
        let (menu, click) = (entry.clone(), entry.clone());
        let shown = self.doc.read(cx).shows(&open.at, &entry.path);
        div()
            .id(id("row"))
            .debug_selector({
                let id = id("row");
                move || id.to_string()
            })
            .group(ROW)
            .relative()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::SIDE_ROW_H))
            .when(tick.is_none(), |d| d.pl(px(tokens::SPACE_SM)))
            .pr(px(tokens::SPACE_SM))
            .rounded(rpx(tokens::RADIUS_SM))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_MD))
            .when(shown, |d| d.bg(hsla(t.bg_active)))
            .hover(|s| s.bg(hsla(if shown { t.hover_on(t.bg_active) } else { t.hover })))
            .child(div().flex().flex_none().items_center().children(tick).child(letter_mark(
                id("letter"),
                entry,
                t,
            )))
            .child(name(id("name"), entry, t))
            .child(end)
            .children(ring)
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                let twice = e.click_count() > 1;
                if twice && why_not_open(&click).is_none() {
                    // The first press of two has opened the diff: the file stands in its place.
                    this.close_diff(cx);
                }
                if twice || e.modifiers().secondary() {
                    this.open_file(&click, window, cx)
                } else {
                    this.open_diff(&click, window, cx)
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.file_menu(menu.clone(), e.position, window, cx)
                }),
            )
            .into_any_element()
    }

    /// The lines that came and went in both of a file's differences.
    fn lines_of(&self, open: &Open, entry: &Entry) -> Option<Lines> {
        let counts = [&open.counts.staged, &open.counts.unstaged];
        let mut own = counts.into_iter().filter_map(|counts| counts.get(&entry.path).copied());
        let first = own.next()?;
        Some(own.fold(first, |all, more| {
            let ((added, removed), (a, r)) = all.zip(more)?;
            Some((added.saturating_add(a), removed.saturating_add(r)))
        }))
    }

    fn render_tick(
        &self,
        id: SharedString,
        entry: &Entry,
        tick: Tick,
        merging: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let why = why_no_tick(entry, merging);
        let path = entry.path.clone();
        let cell = tick_cell(id.clone(), tick, t)
            .when(why.is_some(), |d| d.opacity(0.45))
            .when(why.is_none(), |d| d.cursor_pointer())
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                cx.stop_propagation();
                match why {
                    Some(why) => flash_refused(window, cx, why),
                    None => this.press_tick(&path, e.modifiers().shift, cx),
                }
            }));
        let says = why.or((tick == Tick::Half).then_some("Only a part of it goes in"));
        match says {
            Some(says) => {
                Tip::new(SharedString::from(format!("{id}-tip")), says, cell).into_any_element()
            }
            None => cell.into_any_element(),
        }
    }

    /// ↶ at the end of a row.
    fn discard_button(
        &self,
        id: SharedString,
        entry: &Entry,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Tip {
        let (selector, row, why) =
            (id.clone(), entry.clone(), self.checkout().and_then(|at| why_not_discard(entry, at)));
        let button = row_button(id.clone(), icons::DISCARD, t)
            .debug_selector(move || selector.to_string())
            .when(why.is_some(), |d| d.opacity(0.45))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.ask_discard(vec![row.clone()], window, cx);
            }));
        let tip = why.unwrap_or("Discard\u{2026}");
        Tip::new(SharedString::from(format!("{id}-tip")), tip, button)
    }

    fn file_menu(
        &mut self,
        entry: Entry,
        at: impl Into<trunkr_ui::Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(checkout) = self.checkout().cloned() else { return };
        let this = cx.weak_entity();
        let item = |label: SharedString,
                    glyph: &'static [u8],
                    why_not: Option<&'static str>,
                    press: PressRow| {
            let (this, at, entry) = (this.clone(), checkout.clone(), entry.clone());
            let item = MenuItem::item(label, move |window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if this.still_at(&at, window, cx) {
                        press(this, &entry, window, cx)
                    }
                });
            });
            let item = item.icon(glyph);
            match why_not {
                Some(why) => item.disabled().tip(why),
                None => item,
            }
        };
        let mut items = Vec::new();
        if entry.conflict.is_some() {
            items = self.conflict_items(&entry, cx);
            items.push(MenuItem::Separator);
        } else {
            let why = why_no_diff(&entry);
            items.push(item("Open diff".into(), icons::GIT_DIFF, why, Self::open_diff));
        }
        let why = why_not_open(&entry);
        items.push(item("Open file".into(), icons::FILE, why, Self::open_file));
        if entry.conflict.is_none() {
            items.push(MenuItem::Separator);
            let merging = self.open().is_some_and(Open::is_merging);
            if entry.is_uncommitted() && !is_fixed(&entry, merging) {
                let why = (checkout.disk != Disk::Here).then_some(NOT_ON_A_SERVER);
                let this = match entry.kind {
                    EntryKind::File => "Ignore this file",
                    _ => "Ignore this folder",
                };
                let one: PressRow =
                    |this, entry, window, cx| this.ignore(entry.clone(), Ignore::One, window, cx);
                let kind: PressRow =
                    |this, entry, window, cx| this.ignore(entry.clone(), Ignore::Kind, window, cx);
                let bad_name = (!entry.has_valid_name()).then_some(NO_NAME);
                items.push(item(this.into(), icons::OFF, why.or(bad_name), one));
                if let Some(line) = ignore_line(&entry.path, Ignore::Kind) {
                    let label = format!("Ignore {}", visible_name(&line));
                    items.push(item(label.into(), icons::OFF, why, kind));
                }
            }
            let why = why_not_discard(&entry, &checkout);
            let discard: PressRow =
                |this, entry, window, cx| this.ask_discard(vec![entry.clone()], window, cx);
            items.push(item("Discard\u{2026}".into(), icons::DISCARD, why, discard));
        }
        let path = format!("{}/{}", checkout.root.trim_end_matches('/'), entry.path);
        let path = native(&path);
        let copy = MenuItem::item("Copy path", move |window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
            flash(window, cx, "Copied");
        });
        let copy = copy.icon(icons::COPY);
        items.push(MenuItem::Separator);
        items.push(match entry.has_valid_name() {
            false => copy.disabled().tip(NO_NAME),
            true => copy,
        });
        open_menu(window, cx, MenuFamily::Floating, at, items);
    }

    /// Has git leave a new file alone from here on, or all of its kind.
    fn ignore(&mut self, row: Entry, what: Ignore, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        let (at, merging) = (open.at.clone(), open.is_merging());
        let rows = open.changes.entries.iter().filter(|row| !is_fixed(row, merging));
        let rows: Vec<Entry> = rows.cloned().collect();
        let go =
            Later::Do(Box::new(move |this, at, window, cx| {
                let work = move |git: &Git, at: &RepoAt| git.ignore(at, &row, what, &rows);
                this.run(at, Job::quiet(), window, cx, work, |this, done, here, window, cx| {
                    match done {
                        Ok(line) => {
                            let said = format!("Added {} to .gitignore", visible_name(&line));
                            this.worked("Ignore", said, here, window, cx)
                        }
                        Err(why) => this.failed("Ignore", why, here, window, cx),
                    }
                })
            }));
        self.start(at, go, window, cx);
    }

    /// The row the keys are at, of the files `files`.
    fn keys_at(&self, files: &[(usize, &Entry)]) -> Option<usize> {
        let is = |row: &(usize, &Entry), mark: &String| row.1.path == *mark;
        Some(files[self.keys.place(files, is)?].0)
    }

    /// The keys of the list, while the tab itself has the keyboard: Enter opens the diff, Space
    /// ticks, and the menu key has the rest.
    pub(super) fn list_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.part != Part::Changes || !self.keys.focus.is_focused(window) {
            return;
        }
        let Some(open) = self.open() else { return };
        let files = files(open);
        let row = self.keys_at(&files);
        let Some(at) = row.and_then(|row| files.iter().position(|file| file.0 == row)) else {
            return;
        };
        let entry = files[at].1.clone();
        let held = e.keystroke.modifiers;
        if e.keystroke.key == "space" && !(held.control || held.alt || held.platform) {
            if can_tick(&entry) {
                self.press_tick(&entry.path, held.shift, cx);
            }
            return cx.stop_propagation();
        }
        let Some(key) = RowKey::of(&e.keystroke) else { return };
        let height = f32::from(self.list.0.borrow().base_handle.bounds().size.height);
        if let Some(to) = key.to(Some(at), files.len(), (height / tokens::SIDE_ROW_H) as usize) {
            let (row, entry) = files[to];
            let mark = entry.path.clone();
            // With the heading over the first.
            let row = if to == 0 { 0 } else { row };
            self.list.scroll_to_item(row, ScrollStrategy::Nearest);
            self.keys.mark(mark);
            cx.notify();
            return cx.stop_propagation();
        }
        match key {
            RowKey::Open => self.open_diff(&entry, window, cx),
            RowKey::Menu => self.file_menu(entry, self.keys.menu_at(), window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// What changed in the file, over the panes; the list stays beside it.
    pub(super) fn open_diff(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        self.keys.mark(entry.path.clone());
        // A conflict has no two versions to compare: its marks are in the file.
        if entry.conflict.is_some() {
            return self.open_file(entry, window, cx);
        }
        if let Some(why) = why_no_diff(entry) {
            return flash_refused(window, cx, why);
        }
        let Some(open) = self.open() else { return };
        let (place, _) = find(open, &entry.path);
        let group = Group::first(entry, open.tick(&entry.path));
        let subject = Subject { at: open.at.clone(), group, entry: entry.clone(), commit: None };
        self.show_diff(subject, place, cx);
    }

    /// The diff of the file before or after the one that is open, in the same list.
    pub(super) fn step_diff(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        let doc = self.doc.read(cx);
        let (Some(subject), Some(to)) = (doc.subject(), doc.place().step(forward)) else { return };
        if let Some(commit) = subject.commit.clone() {
            return self.open_commit_file(commit, to, cx);
        }
        let Some(entry) = with_diff(open).nth(to).cloned() else { return };
        let row = files(open).into_iter().find(|(_, other)| other.path == entry.path);
        if let Some((row, _)) = row {
            self.list.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        self.open_diff(&entry, window, cx);
    }

    /// The file in Files' document over the panes; the list stays beside it. One in conflict opens at
    /// its first mark.
    pub(super) fn open_file(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.checkout().cloned() else { return };
        if let Some(why) = why_not_open(entry) {
            return flash_refused(window, cx, why);
        }
        let (path, marks) = (entry.path.clone(), entry.conflict.is_some());
        let _ = self.workspace.update(cx, |ws, cx| ws.open_from_git(at, path, marks, window, cx));
    }
}

/// The room "Resolve" takes.
const RESOLVE: f32 = 56.0;
/// The room of a tick, which takes a press on all of it.
const TICK: f32 = 32.0;
/// How many rows of the list show at least.
const LEAST_ROWS: f32 = 4.0;

/// What a row's menu does with it.
type PressRow = fn(&mut GitPanel, &Entry, &mut Window, &mut Context<GitPanel>);

/// A tick with the room around it.
fn tick_cell(id: SharedString, tick: Tick, t: &ChromeTheme) -> gpui::Stateful<Div> {
    let selector = id.clone();
    div()
        .id(id)
        .debug_selector(move || selector.to_string())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(TICK))
        .h(px(tokens::SIDE_ROW_H))
        .child(tick_box(box_state(tick), t))
}

pub(super) fn box_state(tick: Tick) -> BoxState {
    match tick {
        Tick::Off => BoxState::No,
        Tick::Half => BoxState::Partly,
        Tick::On => BoxState::Yes,
    }
}

/// A heading's row.
fn head(t: &ChromeTheme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .h(px(tokens::SIDE_ROW_H))
        .pl(px(tokens::SPACE_SM))
        .pr(px(tokens::SPACE_XS))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_dim))
}

/// Why there is no diff of a row.
fn why_no_diff(entry: &Entry) -> Option<&'static str> {
    match entry.kind {
        _ if !entry.has_valid_name() => Some(NO_NAME),
        EntryKind::Folder => Some("This is a folder"),
        EntryKind::Repository => Some("This is a repository of its own"),
        EntryKind::Submodule | EntryKind::File => None,
    }
}

/// Why the file of a row cannot be opened, as far as the row says.
pub(super) fn why_not_open(entry: &Entry) -> Option<&'static str> {
    let gone = match entry.conflict {
        Some(conflict) => conflict == Conflict::BothDeleted,
        None => entry.tree == 'D' || entry.index == 'D' && !entry.is_unstaged(),
    };
    match entry.kind {
        _ if !entry.has_valid_name() => Some(NO_NAME),
        EntryKind::Folder => Some("This is a folder"),
        EntryKind::Submodule | EntryKind::Repository => Some("This is a repository of its own"),
        EntryKind::File if gone => Some("This file is deleted"),
        EntryKind::File => None,
    }
}

/// The letter of a row, in the colour of what it stands for, with its word on hover.
pub(super) fn letter_mark(id: SharedString, entry: &Entry, t: &ChromeTheme) -> Tip {
    let (letter, word) = letter(entry);
    let mark = div()
        .w(px(12.0))
        .text_center()
        .text_size(px(tokens::UI_FONT_SM))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(letter_colour(letter, t)))
        .child(letter.to_string());
    Tip::new(id, word, mark).flex_none()
}

/// `+12 −3`; "binary"; nothing while they are not counted.
pub(super) fn lines(lines: Option<Lines>, t: &ChromeTheme) -> Div {
    let end = div().flex().gap(px(tokens::SPACE_XS));
    match lines {
        None => end,
        Some(None) => end.text_color(hsla(t.text_faint)).child("binary"),
        Some(Some((added, removed))) => end
            .when(added > 0, |d| {
                d.child(div().text_color(hsla(t.added)).child(format!("+{added}")))
            })
            .when(removed > 0, |d| {
                d.child(div().text_color(hsla(t.danger)).child(format!("\u{2212}{removed}")))
            }),
    }
}

/// The file's name and its folder, which gives way first, from its left end. The whole path shows on
/// hover while a part of it is cut, and always for one that was called something else.
pub(super) fn name(id: SharedString, entry: &Entry, t: &ChromeTheme) -> Tip {
    let (name, folder) = split(&entry.path);
    let one_line = |d: Div| d.min_w(px(0.0)).overflow_hidden().whitespace_nowrap();
    let name = one_line(div()).text_ellipsis().flex_shrink(1.0).child(visible_name(name));
    let folder = one_line(div())
        .text_ellipsis_start()
        // Before the name loses a letter, the folder has none left.
        .flex_shrink(10_000.0)
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_dim))
        .child(visible_name(folder));
    let both = div().flex().items_center().gap(px(tokens::SPACE_SM)).child(name).child(folder);
    let path = visible_name(&entry.path);
    let tip = match &entry.from {
        Some(from) => Tip::new(id, format!("{path}\nwas {}", visible_name(from)), both),
        None => Tip::new(id, path, both).when_cut(),
    };
    tip.flex_1().min_w(px(0.0)).overflow_hidden()
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_git::changes::parse;

    /// What git answered with these records.
    fn changes(records: &[&str]) -> Changes {
        parse(&records.iter().map(|record| format!("{record}\0")).collect::<String>())
    }

    fn changed(xy: &str, path: &str) -> String {
        format!("1 {xy} N... 100644 100644 100644 aaa bbb {path}")
    }

    #[test]
    fn the_files_stand_in_one_list_under_what_is_in_conflict() {
        let found = changes(&[
            &changed("M.", "src/net.rs"),
            &changed("MM", "Api.rs"),
            &changed(".M", "src/app.rs"),
            "u UU N... 100644 100644 100644 100644 a b c src/both.rs",
            "? notes.md",
            "? docs/",
        ]);
        let shown: Vec<String> = rows(&found)
            .into_iter()
            .map(|row| match row {
                Row::Conflicts(count) => format!("Conflicts {count}"),
                Row::Files => "Files".into(),
                Row::File(at) => {
                    let entry = &found.entries[at];
                    format!("{} {}", letter(entry).0, entry.path)
                }
            })
            .collect();
        let expected = [
            "Conflicts 1",
            "! src/both.rs",
            "Files",
            "M Api.rs",
            "N docs/",
            "N notes.md",
            "M src/app.rs",
            "M src/net.rs",
        ];
        assert_eq!(shown, expected);
        assert!(rows(&changes(&["# branch.head main"])).is_empty());
        assert_eq!(how_many(3, 4), "3 of 4 files");
        assert_eq!([how_many(1, 1), how_many(4, 4)], ["1 file", "4 files"]);
        assert_eq!(how_many(0, 1), "0 of 1 file");
    }

    /// Where a commit's files are listed they read as these do.
    #[test]
    fn a_file_has_one_letter_whatever_is_staged_of_it() {
        let staged = ["A. new", "AM more", "M. a", "MM b", ".D gone", "D. out", "AD never"];
        let rows: Vec<String> = staged
            .iter()
            .map(|row| {
                let (xy, path) = row.split_once(' ').unwrap();
                changed(xy, path)
            })
            .collect();
        let rows: Vec<&str> = rows.iter().map(String::as_str).chain(["? docs/"]).collect();
        let found = changes(&rows);
        let letters: String = found.entries.iter().map(|entry| letter(entry).0).collect();
        assert_eq!(letters, "NNMMDDDN");
        assert_eq!(letter(&found.entries[7]).1, "New folder");
    }

    #[test]
    fn a_press_on_a_row_opens_what_goes_in() {
        let first = |xy: &str, tick| Group::first(&changes(&[&changed(xy, "a")]).entries[0], tick);
        assert_eq!(first(".M", Tick::On), Group::Changes);
        assert_eq!(first(".M", Tick::Off), Group::Changes);
        assert_eq!(first("M.", Tick::On), Group::Staged);
        assert_eq!(first("MM", Tick::Half), Group::Staged);
        assert_eq!(first("MM", Tick::On), Group::Changes);
    }

    #[test]
    fn a_path_is_its_name_and_its_folder() {
        assert_eq!(split("src/net/api.rs"), ("api.rs", "src/net"));
        assert_eq!(split("api.rs"), ("api.rs", ""));
        assert_eq!(split("src/new/"), ("new/", "src"));
        assert_eq!(split("new/"), ("new/", ""));
        assert_eq!([grouped(7), grouped(5000), grouped(1234567)], ["7", "5,000", "1,234,567"]);
    }
}
