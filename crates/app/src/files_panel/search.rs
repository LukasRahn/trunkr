//! The search in Files: a field over the tree, and in the tree's place once something is typed the
//! files called so, at once, and the lines that have it, by their files, a moment after the last
//! letter.
//! The field keeps the keyboard, and the arrows go over the hits. Both are looked for off the UI's
//! thread ([`file_lists`]); a new letter ends what still runs for the ones before it.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnimationExt as _, AnyElement, App, Context, Entity, EventEmitter, Focusable, FontWeight,
    HighlightStyle, KeyBinding, MouseButton, MouseDownEvent, Pixels, Point, ScrollStrategy,
    SharedString, StyledText, Subscription, Task, UniformListScrollHandle, Window, actions, div,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::file_find::{Hits, Names, Query};
use trunkr_core::sftp::visible_name;
use trunkr_core::text_find::{Found, Needle};
use trunkr_git::run::Watch;
use trunkr_ui::motion::{self, Curve};
use trunkr_ui::text_input_actions::Enter;
use trunkr_ui::{
    FieldLook, IconButton, IconKind, Pressed, RowKey, Size, TextField, TextFieldEvent,
    TextFieldOptions, Tip, UniformScroll, chrome, cut_text, hsla, mono_font,
};

use super::file_icon;
use crate::file_lists::{self, Among, Folder, among, lists};
use crate::icons;

actions!(file_search, [SelectUp, SelectDown, PageUp, PageDown, CloseSearch]);

const CONTEXT: &str = "FileSearch";
/// How long nothing is typed until the files are looked into.
const PAUSE: Duration = Duration::from_millis(160);
/// How many of the files called so stand there, and with all of them.
const NAMES: usize = 5;
const ALL_NAMES: usize = 200;
/// How many lines of one file stand there until its others are asked for.
const LINES: usize = 8;
const ROW: f32 = 26.0;
const TRUST_TIP: &str = "Git looks into the files there, and it runs only where you trust the \
    repository. The Git tab asks you for that";
/// The room of a line's number.
const NUMBER: f32 = 34.0;

pub(super) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![
        KeyBinding::new("up", SelectUp, c),
        KeyBinding::new("down", SelectDown, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("escape", CloseSearch, c),
    ]
}

pub(crate) enum SearchEvent {
    /// The file is to open, at a line that has what was looked for.
    Open { path: String, at: Option<(u32, String)> },
    /// What can be done with it.
    Menu { path: String, at: Point<Pixels> },
    /// Nothing is typed, and the arrows go on into the tree.
    IntoTree,
    /// The tree is to be there alone again.
    Closed,
}

/// A row of what was found.
#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// What the rows under it are, and how many there are.
    Heading(&'static str, String),
    Name(usize),
    MoreNames(usize),
    /// A file whose lines stand under it, by its place in what was found.
    File(usize),
    Line(usize, usize),
    MoreLines(usize, usize),
}

/// What a row is, whatever stands before it.
#[derive(Clone, Debug, PartialEq)]
enum Key {
    Name(String),
    MoreNames,
    File(String),
    Line(String, u32),
    MoreLines(String),
}

pub(crate) struct Search {
    folder: Option<Folder>,
    field: Entity<TextField>,
    /// Its text as it was looked for last.
    text: String,
    case: bool,
    typed: Option<Query>,
    names: Hits,
    /// Goes through the names of a large folder.
    finding: Option<Task<()>>,
    all_names: bool,
    /// What shows of the lines: of the last search what answers what is typed now, until the new
    /// one is through.
    found: Found,
    last: Option<(Needle, Found)>,
    looking: Option<(Watch, Task<()>)>,
    /// The names of a walk the lines were looked for in.
    looked_in: Option<Arc<Names>>,
    failed: Option<SharedString>,
    /// The files whose lines are folded away, and those of which all lines show.
    folded: HashSet<String>,
    whole: HashSet<String>,
    rows: Vec<Row>,
    mark: Option<Key>,
    /// The arrows or a click put it there.
    moved: bool,
    scroll: UniformListScrollHandle,
    lists: Option<Subscription>,
    _typed: Subscription,
}

impl EventEmitter<SearchEvent> for Search {}

impl Drop for Search {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Search {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            let opts = TextFieldOptions {
                size: Size::Compact,
                placeholder: "Search in files\u{2026}".into(),
                ..TextFieldOptions::default()
            };
            TextField::new(opts, cx).look(FieldLook::Find)
        });
        let _typed = cx.subscribe(&field, |this, field, event, cx| match event {
            TextFieldEvent::Changed => {
                let text = field.read(cx).text(cx).to_string();
                if this.text != text {
                    this.text = text;
                    this.moved = false;
                    this.mark = None;
                    this.look(true, cx);
                }
            }
            TextFieldEvent::Submit => this.open_marked(cx),
        });
        Search {
            folder: None,
            field,
            text: String::new(),
            case: false,
            typed: None,
            names: Hits::default(),
            finding: None,
            all_names: false,
            found: Found::default(),
            last: None,
            looking: None,
            looked_in: None,
            failed: None,
            folded: HashSet::new(),
            whole: HashSet::new(),
            rows: Vec::new(),
            mark: None,
            moved: false,
            scroll: UniformListScrollHandle::new(),
            lists: None,
            _typed,
        }
    }

    #[cfg(test)]
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// Takes the keyboard, on `text` or on what was typed last.
    pub(super) fn begin(
        &mut self,
        text: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // What is marked in a file it opened is what was typed, but for its large letters.
        let is_same = |text: &&str| match self.case {
            true => **text == self.text,
            false => text.to_lowercase() == self.text.to_lowercase(),
        };
        if let Some(text) = text.filter(|text| !is_same(text)) {
            // The field reports the change, which looks for it.
            self.field.update(cx, |field, cx| field.set_text(text, cx));
        } else {
            self.look(false, cx);
        }
        window.focus(&self.field.focus_handle(cx), cx);
        self.field.update(cx, |field, cx| field.select_all(cx));
    }

    /// The panel shows another folder: what is typed is looked for there. `open`: the search shows.
    pub(super) fn go_to(&mut self, folder: Option<Folder>, open: bool, cx: &mut Context<Self>) {
        if self.folder != folder {
            self.folder = folder;
            self.forget();
            self.lists = None;
            if open {
                self.look(false, cx);
            }
            cx.notify();
        }
    }

    fn forget(&mut self) {
        self.stop();
        (self.names, self.found, self.last) = Default::default();
        (self.failed, self.mark, self.moved) = (None, None, false);
        self.folded.clear();
        self.whole.clear();
        self.rows.clear();
    }

    /// Whether nothing is typed: the tree is there still.
    pub(super) fn is_blank(&self) -> bool {
        self.typed.is_none()
    }

    /// The keyboard back in the field.
    pub(super) fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.field.focus_handle(cx), cx);
    }

    /// Nobody waits for it any more.
    pub(super) fn stop(&mut self) {
        (self.finding, self.looked_in) = (None, None);
        if let Some((watch, _)) = self.looking.take() {
            watch.cancel();
        }
    }

    /// Looks once more: a file has other words by now.
    pub(super) fn again(&mut self, cx: &mut Context<Self>) {
        self.look(false, cx);
    }

    /// The user made, renamed or deleted files, or wants them read anew. `open`: the search shows.
    pub(super) fn files_changed(&mut self, open: bool, cx: &mut Context<Self>) {
        if let Some(folder) = &self.folder
            && let Some(lists) = file_lists::try_lists(cx)
        {
            lists.update(cx, |lists, cx| lists.forget(folder, cx));
        }
        if open {
            self.look(false, cx);
        }
    }

    /// Looks for what is typed: among the names at once, and in the files, after a pause where more
    /// may be `typed`.
    fn look(&mut self, typed: bool, cx: &mut Context<Self>) {
        self.stop();
        self.failed = None;
        self.all_names &= !typed;
        let Some(folder) = self.folder.clone() else { return };
        self.look_for_names(&folder, cx);
        let needle = Needle::new(&self.text, self.case);
        self.found = match (&needle, &self.last) {
            (Some(needle), Some((_, found))) => found.narrowed(needle),
            _ => Found::default(),
        };
        self.lay_out();
        cx.notify();
        match needle {
            Some(needle) => self.look_into(folder, needle, typed, cx),
            None => self.last = None,
        }
    }

    /// Looks for `needle` in the files, off the UI's thread.
    fn look_into(&mut self, folder: Folder, needle: Needle, typed: bool, cx: &mut Context<Self>) {
        let git = crate::workspace::git_on(&folder.disk, cx);
        let watch = Watch::default();
        let on = watch.clone();
        let task = cx.spawn(async move |this, cx| {
            if typed {
                cx.background_executor().timer(PAUSE).await;
            }
            let names = this.update(cx, |this, cx| {
                let lists = lists(cx).read(cx);
                this.looked_in = lists.walked(&folder).cloned();
                lists.names(&folder)
            });
            let Ok(names) = names else { return };
            let of = needle.clone();
            let found = cx.background_spawn(async move {
                file_lists::search(&git, &folder, names.as_deref(), &of, &on)
            });
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                this.looking = None;
                match found {
                    Ok(found) => {
                        this.found = found.clone();
                        this.last = Some((needle, found));
                    }
                    Err(why) => {
                        (this.found, this.last) = Default::default();
                        this.failed = Some(visible_name(&why).into());
                    }
                }
                this.lay_out();
                cx.notify();
            });
        });
        self.looking = Some((watch, task));
    }

    fn look_for_names(&mut self, folder: &Folder, cx: &mut Context<Self>) {
        let lists = lists(cx);
        self.typed = Query::read(&self.text, &folder.path);
        let Some(typed) = &self.typed else {
            self.names = Hits::default();
            return;
        };
        lists.update(cx, |lists, cx| lists.look(folder, cx));
        if self.lists.is_none() {
            self.lists = Some(cx.observe(&lists, |this, _, cx| {
                if let Some(folder) = this.folder.clone() {
                    this.find_names(&folder, cx);
                    this.follow_names(folder, cx);
                    this.lay_out();
                    cx.notify();
                }
            }));
        }
        let typed = typed.clone();
        self.find_names_of(folder, &typed, cx);
    }

    /// Where no git looks into the files, a list with others than the last is looked into anew.
    fn follow_names(&mut self, folder: Folder, cx: &mut Context<Self>) {
        let Some(was) = &self.looked_in else { return };
        let now = lists(cx).read(cx).walked(&folder).cloned();
        if now.is_none_or(|now| Arc::ptr_eq(was, &now)) {
            return;
        }
        if let Some((watch, _)) = self.looking.take() {
            watch.cancel();
        }
        if let Some(needle) = Needle::new(&self.text, self.case) {
            self.look_into(folder, needle, false, cx);
        }
    }

    /// The names came, or are others.
    fn find_names(&mut self, folder: &Folder, cx: &mut Context<Self>) {
        if let Some(typed) = self.typed.clone() {
            self.find_names_of(folder, &typed, cx);
        }
    }

    fn find_names_of(&mut self, folder: &Folder, typed: &Query, cx: &mut Context<Self>) {
        self.finding = None;
        let lists = lists(cx);
        let lists = lists.read(cx);
        let Some(names) = lists.names(folder) else {
            self.names = Hits::default();
            return;
        };
        let (of, recent) = (typed.clone(), lists.recent(folder));
        let later = match among(names, move |names| names.find(&of, ALL_NAMES, &recent), cx) {
            Among::Now(hits) => {
                self.names = hits;
                return;
            }
            Among::Later(later) => later,
        };
        self.names = self.names.narrowed(typed);
        self.finding = Some(cx.spawn(async move |this, cx| {
            let hits = later.await;
            let _ = this.update(cx, |this, cx| {
                (this.finding, this.names) = (None, hits);
                this.lay_out();
                cx.notify();
            });
        }));
    }

    /// The rows of what was found.
    fn lay_out(&mut self) {
        let mut rows = Vec::new();
        let names = &self.names;
        if !names.best.is_empty() {
            rows.push(Row::Heading("Files", names.all.to_string()));
            // One more is no longer than the row that says so.
            let few = !self.all_names && names.all > NAMES + 1;
            let shown = if few { NAMES } else { names.best.len() };
            rows.extend((0..shown).map(Row::Name));
            if few {
                rows.push(Row::MoreNames(names.all - shown));
            }
        }
        if !self.found.files.is_empty() {
            rows.push(Row::Heading("Text", self.summary()));
        }
        for (at, file) in self.found.files.iter().enumerate() {
            rows.push(Row::File(at));
            if self.folded.contains(&file.path) {
                continue;
            }
            let all = file.lines.len();
            let few = !self.whole.contains(&file.path) && all > LINES + 1;
            let shown = if few { LINES } else { all };
            rows.extend((0..shown).map(|line| Row::Line(at, line)));
            if few {
                rows.push(Row::MoreLines(at, all - shown));
            }
        }
        self.rows = rows;
        // What comes late may be a better answer than what was there first.
        let mark = self.mark.take().filter(|_| self.moved);
        let mark = mark.and_then(|mark| match self.place(&mark) {
            Some(_) => Some(mark),
            None => self.nearest(&mark),
        });
        self.mark = mark;
        if self.mark.is_none() {
            // The first that opens something.
            let first = self.rows.iter().find(|row| matches!(row, Row::Name(_) | Row::Line(..)));
            self.mark = first.and_then(|row| self.key(row));
            self.moved = false;
        }
    }

    /// "34 in 8 files".
    fn summary(&self) -> String {
        let (lines, files) = (self.found.lines(), self.found.files.len());
        let more = self.found.cut || self.found.files.iter().any(|file| file.more);
        let more = if more { "+" } else { "" };
        match files {
            1 => format!("{lines}{more} in 1 file"),
            _ => format!("{lines}{more} in {files} files"),
        }
    }

    fn key(&self, row: &Row) -> Option<Key> {
        let path = |at: usize| Some(self.found.files.get(at)?.path.clone());
        Some(match *row {
            Row::Heading(..) => return None,
            Row::Name(at) => Key::Name(self.names.best.get(at)?.path.clone()),
            Row::MoreNames(_) => Key::MoreNames,
            Row::File(at) => Key::File(path(at)?),
            Row::Line(at, line) => {
                Key::Line(path(at)?, self.found.files[at].lines.get(line)?.number)
            }
            Row::MoreLines(at, _) => Key::MoreLines(path(at)?),
        })
    }

    fn place(&self, key: &Key) -> Option<usize> {
        self.rows.iter().position(|row| self.key(row).as_ref() == Some(key))
    }

    /// The line next to the one that stood at `mark`: its file was written meanwhile.
    fn nearest(&self, mark: &Key) -> Option<Key> {
        let Key::Line(path, number) = mark else { return None };
        let lines = self.rows.iter().filter_map(|row| match self.key(row)? {
            Key::Line(of, line) if of == *path => Some(line),
            _ => None,
        });
        let line = lines.min_by_key(|line| line.abs_diff(*number))?;
        Some(Key::Line(path.clone(), line))
    }

    fn marked(&self) -> Option<usize> {
        self.place(self.mark.as_ref()?)
    }

    /// Moves the mark `by` rows, over the headings.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let at: Vec<usize> =
            (0..self.rows.len()).filter(|&at| !matches!(self.rows[at], Row::Heading(..))).collect();
        let Some(last) = at.len().checked_sub(1) else { return };
        let from = self.marked().and_then(|marked| at.iter().position(|&row| row == marked));
        let to = from.map_or(0, |from| from.saturating_add_signed(by).min(last));
        self.mark_row(at[to], cx);
        // With the first one its heading shows too.
        let seen = if to == 0 { 0 } else { at[to] };
        self.scroll.scroll_to_item(seen, ScrollStrategy::Nearest);
    }

    fn mark_row(&mut self, at: usize, cx: &mut Context<Self>) {
        self.mark = self.rows.get(at).and_then(|row| self.key(row));
        self.moved = true;
        cx.notify();
    }

    fn page(&self) -> isize {
        let tall = f32::from(self.scroll.0.borrow().base_handle.bounds().size.height);
        ((tall / ROW) as isize - 1).max(1)
    }

    fn open_marked(&mut self, cx: &mut Context<Self>) {
        if let Some(at) = self.marked() {
            self.press(at, cx);
        }
    }

    /// What a click on row `at` does, and Enter.
    fn press(&mut self, at: usize, cx: &mut Context<Self>) {
        self.mark_row(at, cx);
        match self.mark.clone() {
            Some(Key::Name(path)) => {
                let line = self.typed.as_ref().and_then(|typed| typed.line);
                cx.emit(SearchEvent::Open { path, at: line.map(|line| (line, String::new())) });
            }
            Some(Key::Line(path, line)) => {
                let at = Some((line, self.text.clone()));
                cx.emit(SearchEvent::Open { path, at });
            }
            Some(Key::File(path)) => self.fold(path, cx),
            Some(Key::MoreNames) => {
                self.all_names = true;
                self.unfolded(at, cx);
            }
            Some(Key::MoreLines(path)) => {
                self.whole.insert(path);
                self.unfolded(at, cx);
            }
            None => {}
        }
    }

    fn fold(&mut self, path: String, cx: &mut Context<Self>) {
        if !self.folded.remove(&path) {
            self.folded.insert(path);
        }
        self.lay_out();
        cx.notify();
    }

    /// Rows took the place of the one at `at`: the mark is on the first of them.
    fn unfolded(&mut self, at: usize, cx: &mut Context<Self>) {
        self.lay_out();
        self.mark_row(at, cx);
    }

    /// The arrows, while the list itself has the keyboard and not the field.
    pub(super) fn list_key(&mut self, key: RowKey, cx: &mut Context<Self>) -> bool {
        let marked = self.mark.clone();
        match (key, marked) {
            (RowKey::Up, _) => self.step(-1, cx),
            (RowKey::Down, _) => self.step(1, cx),
            (RowKey::PageUp, _) => self.step(-self.page(), cx),
            (RowKey::PageDown, _) => self.step(self.page(), cx),
            (RowKey::First, _) => self.step(isize::MIN / 2, cx),
            (RowKey::Last, _) => self.step(isize::MAX / 2, cx),
            (RowKey::Open, _) => self.open_marked(cx),
            (RowKey::In, Some(Key::File(path))) if self.folded.contains(&path) => {
                self.fold(path, cx)
            }
            (RowKey::Out, Some(Key::File(path))) if !self.folded.contains(&path) => {
                self.fold(path, cx)
            }
            (RowKey::Out, Some(Key::Line(path, _) | Key::MoreLines(path))) => {
                self.mark = Some(Key::File(path));
                self.step(0, cx);
            }
            _ => return false,
        }
        true
    }

    fn set_case(&mut self, cx: &mut Context<Self>) {
        self.case = !self.case;
        self.look(false, cx);
    }

    /// The path a row's menu is about.
    fn path_at(&self, at: usize) -> Option<String> {
        match self.key(self.rows.get(at)?)? {
            Key::Name(path) | Key::File(path) | Key::Line(path, _) | Key::MoreLines(path) => {
                Some(path)
            }
            Key::MoreNames => None,
        }
    }
}

/// `text` with `found` in it brought out.
fn with_marks(text: &str, found: &[std::ops::Range<usize>], t: &ChromeTheme) -> StyledText {
    let look = HighlightStyle {
        color: Some(hsla(t.text)),
        font_weight: Some(FontWeight::SEMIBOLD),
        background_color: Some(hsla(t.accent.with_alpha(0.22))),
        ..HighlightStyle::default()
    };
    StyledText::new(text.to_owned())
        .with_highlights(found.iter().map(|range| (range.clone(), look)))
}

/// A file by its name and the folder it is in behind that, with what is `typed` marked in both.
fn render_path(path: &str, typed: Option<&Query>, t: &ChromeTheme) -> gpui::Div {
    let (below, name) = path.rsplit_once('/').unwrap_or(("", path));
    let marked = |text: &str| {
        let shown = visible_name(text);
        // Letters that are shown as others are nothing to be marked.
        let marks = typed.filter(|_| shown == text).map(|typed| typed.marks(text));
        with_marks(&shown, &marks.unwrap_or_default(), t)
    };
    let below = div()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .text_ellipsis_start()
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_faint))
        .child(marked(below));
    let first = div().min_w(px(0.0)).max_w_full().overflow_hidden().text_ellipsis();
    div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(first.child(marked(name)))
        .child(below)
}

impl Search {
    fn render_row(&self, at: usize, marks: bool, this: &Entity<Self>, cx: &App) -> AnyElement {
        let t = chrome(cx);
        let Some(row) = self.rows.get(at) else { return div().into_any_element() };
        let faint =
            |d: gpui::Div| d.text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint));
        let base = div().h(px(ROW)).flex().items_center().gap(px(6.0)).whitespace_nowrap();
        if let Row::Heading(says, count) = row {
            let name = div().font_weight(FontWeight::SEMIBOLD).child(*says);
            return faint(base)
                .px(px(tokens::SPACE_MD))
                .child(name)
                .child(count.clone())
                .into_any_element();
        }
        let mut tip = None;
        let content = match row {
            Row::Heading(..) => unreachable!("drawn above"),
            Row::Name(name) => {
                let path = &self.names.best[*name].path;
                tip = Some(visible_name(path));
                let icon = icons::icon(file_icon(path), tokens::ICON).flex_none();
                let icon = icon.text_color(hsla(t.text_faint));
                base.pl(px(8.0)).child(icon).child(render_path(path, self.typed.as_ref(), t))
            }
            Row::File(found) => {
                let found = &self.found.files[*found];
                let folded = self.folded.contains(&found.path);
                let chevron = if folded { icons::RIGHT } else { icons::CHEVRON };
                tip = Some(visible_name(&found.path));
                let count = format!("{}{}", found.lines.len(), if found.more { "+" } else { "" });
                base.pl(px(4.0))
                    .child(icons::icon(chevron, 14.0).flex_none().text_color(hsla(t.text_faint)))
                    .child(render_path(&found.path, None, t))
                    .child(faint(div().flex_none()).child(count))
            }
            Row::Line(found, line) => {
                let line = &self.found.files[*found].lines[*line];
                let number = faint(div().flex_none().min_w(px(NUMBER)).text_right())
                    .font_family(mono_font())
                    .child(line.number.to_string());
                let text = Tip::new(("found-line", at), line.text.clone(), {
                    with_marks(&line.text, &line.marks, t)
                })
                .when_cut()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .font_family(mono_font())
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim));
                base.pl(px(6.0)).gap(px(10.0)).child(number).child(text)
            }
            Row::MoreNames(more) => faint(base.pl(px(30.0))).child(format!("{more} more")),
            Row::MoreLines(_, more) => {
                faint(base.pl(px(6.0 + NUMBER + 10.0))).child(format!("{more} more"))
            }
        };
        let marked = marks && self.mark.is_some() && self.key(row) == self.mark;
        let (press, menu) = (this.clone(), this.clone());
        let el = div()
            .id(("found", at))
            .debug_selector(move || format!("found-{at}"))
            .mx(px(super::EDGE))
            .pr(px(8.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .cursor_pointer()
            .overflow_hidden()
            .text_size(px(tokens::UI_FONT_MD))
            .text_color(hsla(t.text))
            .when(marked, |d| d.bg(hsla(t.bg_active)))
            .hover(|s| s.bg(hsla(if marked { t.hover_on(t.bg_active) } else { t.hover })))
            .child(content)
            .on_click(move |_, _, cx| press.update(cx, |search, cx| search.press(at, cx)))
            .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                menu.update(cx, |search, cx| {
                    let Some(path) = search.path_at(at) else { return };
                    search.mark_row(at, cx);
                    cx.emit(SearchEvent::Menu { path, at: e.position });
                });
            });
        match tip {
            Some(tip) => Tip::new(("found-tip", at), tip, el).into_any_element(),
            None => el.into_any_element(),
        }
    }
}

impl Search {
    /// What is said under what was found, or in its place: that it still looks, that there is
    /// nothing, or why it could not.
    fn render_note(&self, t: &ChromeTheme, cx: &App) -> Option<AnyElement> {
        let reads = self.folder.as_ref().is_some_and(|folder| {
            let reads = self.finding.is_some() || lists_reads(folder, cx);
            self.typed.is_some() && reads && self.names.best.is_empty()
        });
        let busy = self.looking.is_some() || reads;
        let line = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .px(px(tokens::SPACE_MD))
            .py(px(6.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_faint));
        if let Some(why) = &self.failed {
            let says = line.child(cut_text("found-failed", why.clone()));
            return Some(match why.as_ref() == file_lists::ONLY_TRUSTED {
                true => Tip::new("found-why", TRUST_TIP, says).into_any_element(),
                false => says.into_any_element(),
            });
        }
        if busy {
            let spin = motion::spinner("found-spin", 13.0, hsla(t.text_faint), cx);
            // What is there within a moment needs no word before it.
            let slow = motion::animation(cx, 400, Curve::new(1.0, 0.0, 1.0, 0.0));
            let line = line.child(spin).child("Searching\u{2026}");
            return Some(
                line.with_animation("found-late", slow, |el, d| el.opacity(d)).into_any_element(),
            );
        }
        if self.typed.is_none() || !self.rows.is_empty() {
            return None;
        }
        if !self.found.cut {
            return Some(line.child("Nothing found").into_any_element());
        }
        // Not to be taken for the whole of it.
        let says = line.child("Nothing found in the files looked at");
        let why = "There are too many here to look into all of them";
        Some(Tip::new("found-part", why, says).into_any_element())
    }
}

fn lists_reads(folder: &Folder, cx: &App) -> bool {
    file_lists::try_lists(cx).is_some_and(|lists| lists.read(cx).is_reading(folder))
}

impl Render for Search {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let focus = self.field.focus_handle(cx);
        // Where the user is shows as long as they go over the hits; the first one while they type.
        let marks = self.moved || focus.is_focused(window);
        let this = cx.entity();
        let rows =
            UniformScroll::new("found", &self.scroll, self.rows.len(), move |range, _, cx| {
                let search = this.read(cx);
                range.map(|at| search.render_row(at, marks, &this, cx)).collect()
            });
        let case = IconButton::svg("found-case", IconKind::Nav, icons::CASE)
            .on(self.case)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| {
                this.set_case(cx);
                window.focus(&this.field.focus_handle(cx), cx);
            }));
        let close = IconButton::close("found-close", IconKind::Nav)
            .on_press(cx.listener(|_, _: &Pressed, _, cx| cx.emit(SearchEvent::Closed)));
        let field = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.0))
            .pl(px(tokens::SPACE_SM))
            .pr(px(tokens::SPACE_XS))
            .py(px(tokens::SPACE_XS))
            .child(div().flex_1().min_w(px(0.0)).mr(px(2.0)).child(self.field.clone()))
            .child(Tip::new("found-case-tip", "Match case", case).flex_none())
            .child(Tip::new("found-close-tip", "Close (Esc)", close).flex_none());
        let page = |by: isize| {
            move |this: &mut Self, cx: &mut Context<Self>| {
                let by = by * this.page();
                this.step(by, cx);
            }
        };
        let (up, down) = (page(-1), page(1));
        let list = (!self.rows.is_empty()).then(|| div().flex_1().min_h(px(0.0)).child(rows));
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| match this.is_blank() {
                true => cx.emit(SearchEvent::IntoTree),
                false => this.step(1, cx),
            }))
            .on_action(cx.listener(move |this, _: &PageUp, _, cx| up(this, cx)))
            .on_action(cx.listener(move |this, _: &PageDown, _, cx| down(this, cx)))
            .on_action(cx.listener(|_, _: &CloseSearch, _, cx| cx.emit(SearchEvent::Closed)))
            // The field has done with it. Left to go on, it would come back as a letter, over what is
            // marked.
            .on_action(|_: &Enter, _, _| {})
            .map(|d| if self.is_blank() { d.flex_none() } else { d.flex_1().min_h(px(0.0)) })
            .flex()
            .flex_col()
            .child(field)
            .children(list)
            .children(self.render_note(&t, cx))
    }
}
