//! A Markdown file as it is read: its headings, words, tables and pictures in one column, the boxes
//! of its tasks to be ticked, its links to be followed. Only what is in view is made, however long
//! the file is. What it says is marked, copied and searched like any text. It changes nothing
//! itself: [`ReadingOut`] says what a press asked for.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, ClipboardItem, Context, EventEmitter, KeyDownEvent, ListAlignment, ListOffset,
    ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollHandle, SharedString, Task, Window, canvas, div, prelude::*, px, relative,
};
use trunkr_chat::document::{self, Part};
use trunkr_chat::text::{self, Block, Mark, Named};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::file_links::{Lead, lead};
use trunkr_core::find_text;
use trunkr_core::sftp::visible_name;
use trunkr_core::text_edit::EditBuffer;
use trunkr_sftp::Files;
use trunkr_ui::{
    Checkbox, ListScroll, MenuFamily, MenuItem, RowKey, Tip, hsla, open_menu, read_on_list,
};

use super::parent_dir;
use crate::chat_pane::rich::{At, Columns, Paper, Span, Stretch, Texts, To};
use crate::doc_head::EDGE;
use crate::found::FoundLook;
use crate::icons;
use crate::picture::{self, Picture, Zoom, is_picture, is_svg};

/// What a press asks of the one who shows the file.
pub(super) enum ReadingOut {
    /// The box of the task in this line, from 0.
    Tick(usize),
    /// A link, and the words on it.
    Follow(To, String),
    /// Its text, at this line.
    Edit(usize),
}

/// How wide the words run: a line longer than this is hard to read.
const COLUMN: f32 = 760.0;
const TEXT: f32 = 15.0;
/// Up to so many blocks, or rows of tables, are measured at once, for a bar that is right from the
/// start. Of more than that, one that was not drawn yet counts as so high.
const MEASURED: usize = 1500;
const BLOCK: f32 = 44.0;
const ROW: f32 = 35.0;
/// A text of up to this many bytes is read at once, a longer one off the UI's thread.
const AT_ONCE: usize = 40_000;
/// A picture is no taller than this, and drawn from no more pixels a side.
const TALL: f32 = 520.0;
const PICTURE_SIDE: u32 = 1600;
/// So many pictures show in one file; the rest are links.
const PICTURES: usize = 60;
/// How far an arrow key goes.
const STEP: f32 = 56.0;

/// What is marked: from the press to where the pointer is.
struct Pick {
    from: (At, usize),
    to: (At, usize),
}

enum Shown {
    /// It is being read.
    Reads,
    Here(Picture),
    Gone,
}

/// A stretch of text that was looked for: the block, the piece of text in it, where in that.
type Hit = (usize, usize, Range<usize>);

pub(super) struct Reading {
    files: Files,
    /// The folder of the file, from the root.
    folder: String,
    parts: Rc<Vec<Part>>,
    list: ListState,
    /// How wide the list is, as it was drawn last: it is not asked while it lays out its rows.
    wide: Rc<Cell<Pixels>>,
    /// The width the blocks not drawn yet have their height for.
    guessed: Pixels,
    texts: Rc<RefCell<Texts>>,
    pick: Option<Pick>,
    dragging: bool,
    query: String,
    hits: Vec<Hit>,
    /// The hit that is to come into view once it is laid out, and how often that is tried still:
    /// what comes to be drawn over it may be higher than it counted for.
    lead_to: Option<(usize, u8)>,
    /// How far wide tables and code are moved aside, by their block: all of a table together.
    moved: HashMap<usize, ScrollHandle>,
    /// The columns of the tables that were drawn, by their first block.
    columns: HashMap<usize, Rc<Columns>>,
    /// How high a block not drawn yet counts for. `None`: all of them are measured.
    guess: Option<Pixels>,
    pictures: HashMap<String, Shown>,
    /// Where to go once the text is read.
    then: Option<Spot>,
    read: Option<Task<()>>,
    /// Where the view came to rest after it was sent somewhere: from there on it is the reader's.
    rest: Rc<Cell<Option<(usize, Pixels)>>>,
    settles: bool,
}

/// A place in the text.
enum Spot {
    Line(usize),
    Heading(String),
}

impl EventEmitter<ReadingOut> for Reading {}

impl Reading {
    pub(super) fn new(files: Files, path: &str) -> Reading {
        Reading {
            files,
            folder: parent_dir(path).to_owned(),
            parts: Rc::default(),
            list: ListState::new(0, ListAlignment::Top, px(400.0)),
            wide: Rc::default(),
            guessed: px(0.0),
            texts: Rc::default(),
            pick: None,
            dragging: false,
            query: String::new(),
            hits: Vec::new(),
            lead_to: None,
            moved: HashMap::new(),
            columns: HashMap::new(),
            guess: None,
            pictures: HashMap::new(),
            then: None,
            read: None,
            rest: Rc::default(),
            settles: true,
        }
    }

    /// The file is `path` now, reached over `files`.
    pub(super) fn reach(&mut self, files: Files, path: &str) {
        self.files = files;
        self.folder = parent_dir(path).to_owned();
    }

    /// Shows `text`. What did not change of it stays as and where it is.
    pub(super) fn show(&mut self, text: &SharedString, cx: &mut Context<Self>) {
        if text.len() <= AT_ONCE {
            self.read = None;
            return self.put(document::read(text), cx);
        }
        let text = text.clone();
        let read = cx.background_executor().spawn(async move { document::read(&text) });
        self.read = Some(cx.spawn(async move |this, cx| {
            let parts = read.await;
            let _ = this.update(cx, |this, cx| {
                this.read = None;
                this.put(parts, cx);
            });
        }));
    }

    fn put(&mut self, parts: Vec<Part>, cx: &mut Context<Self>) {
        let (was, now) = (self.parts.len(), parts.len());
        let same = |(a, b): &(&Part, &Part)| a.block == b.block && a.goes_on == b.goes_on;
        let mut head = self.parts.iter().zip(&parts).take_while(same).count();
        let rest = was.min(now) - head;
        let tail = self.parts.iter().rev().zip(parts.iter().rev()).take(rest);
        let mut tail = tail.take_while(same).count();
        // A table is as wide as all of it wants it: where a part of it is another one, all of it is.
        let goes_on = |parts: &[Part], ix: usize| parts.get(ix).is_some_and(|part| part.goes_on);
        let cuts = |a: usize, b: usize| goes_on(&self.parts, a) || goes_on(&parts, b);
        if (was, now) != (head, head) {
            while head > 0 && cuts(head, head) {
                head -= 1;
            }
            while tail > 0 && cuts(was - tail, now - tail) {
                tail -= 1;
            }
        }
        let rows: usize = parts.iter().map(rows_in).sum();
        let high = || parts.iter().map(|part| BLOCK.max(rows_in(part) as f32 * ROW)).sum::<f32>();
        self.guess = (rows > MEASURED).then(|| px(high() / now.max(1) as f32));
        if was == 0 {
            let list = ListState::new(now, ListAlignment::Top, px(400.0));
            self.list = match self.guess {
                None => list.measure_all(),
                Some(_) => list,
            };
        } else if was == now {
            self.list.remeasure_items(head..now - tail);
        } else {
            self.list.splice(head..was - tail, now - tail - head);
        }
        self.columns.clear();
        if was != now {
            self.moved.clear();
        }
        if (was, now) != (head, head) {
            (self.pick, self.dragging) = (None, false);
        }
        self.parts = Rc::new(parts);
        self.guessed = px(0.0);
        self.forget_pictures(cx);
        self.look();
        match self.then.take() {
            Some(Spot::Line(line)) => self.go_to_line(line, cx),
            Some(Spot::Heading(name)) => self.go_to_heading(&name, cx),
            None => {}
        }
        cx.notify();
    }

    /// Pictures the text names no more go; one that was not there is looked for again.
    fn forget_pictures(&mut self, cx: &mut Context<Self>) {
        let named = |target: &String| {
            self.parts.iter().any(|part| match &part.block {
                Block::Pictures { all, .. } => all.iter().any(|one| &one.target == target),
                _ => false,
            })
        };
        let gone: Vec<String> = self
            .pictures
            .iter()
            .filter(|(target, shown)| matches!(shown, Shown::Gone) || !named(target))
            .map(|(target, _)| target.clone())
            .collect();
        for target in gone {
            if let Some(Shown::Here(picture)) = self.pictures.remove(&target) {
                picture.let_go(cx);
            }
        }
    }

    /// Frees all its pictures: it is not shown any more.
    pub(super) fn let_go(&mut self, cx: &mut Context<Self>) {
        for (_, shown) in self.pictures.drain() {
            if let Shown::Here(picture) = shown {
                picture.let_go(cx);
            }
        }
    }

    /// How many of its tasks are done, and how many there are.
    pub(super) fn tasks(&self) -> (usize, usize) {
        document::tasks(&self.parts)
    }

    // ---- where the reader is -------------------------------------------------------------------

    /// The line of the text that what is at the top begins in, from 0.
    pub(super) fn line(&self) -> usize {
        let top = self.list.logical_scroll_top();
        // Half gone over the edge it is not what one reads.
        let next = top.offset_in_item > px(24.0) && top.item_ix + 1 < self.parts.len();
        self.parts.get(top.item_ix + usize::from(next)).map_or(0, |part| part.line)
    }

    /// Whether the reader went on from where the view was sent.
    pub(super) fn has_moved(&self) -> bool {
        self.rest.get().is_some_and(|rest| rest != place(&self.list))
    }

    /// Brings the block with the text's `line` to the top.
    pub(super) fn go_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        if self.read.is_some() {
            return self.then = Some(Spot::Line(line));
        }
        let at = self.parts.iter().rposition(|part| part.line <= line).unwrap_or(0);
        self.go_to(at, cx);
    }

    pub(super) fn go_to_heading(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.read.is_some() {
            self.then = Some(Spot::Heading(name.to_owned()));
        } else if let Some(at) = document::heading(&self.parts, name) {
            self.go_to(at, cx);
        }
    }

    fn go_to(&mut self, at: usize, cx: &mut Context<Self>) {
        self.list.scroll_to(ListOffset { item_ix: at, offset_in_item: px(0.0) });
        self.settles = true;
        cx.notify();
    }

    /// The keys one reads on with. Whether `e` was one of them.
    pub(super) fn key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let by_blank = e.keystroke.key == "space";
        let key = match RowKey::of(&e.keystroke) {
            Some(RowKey::Open) if by_blank && e.keystroke.modifiers.shift => RowKey::PageUp,
            Some(RowKey::Open) if by_blank => RowKey::PageDown,
            Some(key) => key,
            None => return false,
        };
        match key {
            RowKey::Up => self.list.scroll_by(px(-STEP)),
            RowKey::Down => self.list.scroll_by(px(STEP)),
            RowKey::Last => self.list.scroll_to_end(),
            key if read_on_list(&self.list, key) => {}
            _ => return false,
        }
        cx.notify();
        true
    }

    // ---- what is marked ------------------------------------------------------------------------

    fn span(&self) -> Option<Span> {
        let pick = self.pick.as_ref()?;
        let place = |(at, byte): &(At, usize)| (at.0.1 as usize, at.1, *byte);
        let (a, b) = (place(&pick.from), place(&pick.to));
        (a != b).then(|| if a < b { (a, b) } else { (b, a) })
    }

    /// The text that is marked, whether all of it is in view or not.
    pub(super) fn picked(&self) -> Option<String> {
        let (from, to) = self.span()?;
        let mut out = String::new();
        let mut last: Option<usize> = None;
        for ix in from.0..=to.0 {
            let Some(part) = self.parts.get(ix) else { break };
            for (n, piece) in pieces(&part.block).into_iter().enumerate() {
                let here = (ix, n);
                if here < (from.0, from.1) || here > (to.0, to.1) {
                    continue;
                }
                let start = if here == (from.0, from.1) { from.2 } else { 0 };
                let end = if here == (to.0, to.1) { to.2 } else { piece.text.len() };
                let Some(text) = piece.text.get(start..end.min(piece.text.len())) else { continue };
                let listed = |ix: usize| matches!(self.parts[ix].block, Block::Item { .. });
                out.push_str(match last {
                    None => "",
                    Some(last) if last == ix && piece.beside => "\t",
                    Some(last) if last == ix || (listed(last) && listed(ix)) => "\n",
                    Some(_) if self.parts[ix].goes_on => "\n",
                    Some(_) => "\n\n",
                });
                out.push_str(text);
                last = Some(ix);
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// Takes the mark away. Whether there was one.
    pub(super) fn unmark(&mut self, cx: &mut Context<Self>) -> bool {
        let marked = self.span().is_some();
        self.pick = None;
        cx.notify();
        marked
    }

    pub(super) fn mark_all(&mut self, cx: &mut Context<Self>) {
        let ends = |(ix, part): (usize, &Part)| {
            let pieces = pieces(&part.block);
            pieces.last().map(|piece| (((0, ix as u64), pieces.len() - 1), piece.text.len()))
        };
        let last = self.parts.iter().enumerate().rev().find_map(ends);
        self.pick = last.map(|to| Pick { from: (((0, 0), 0), 0), to });
        cx.notify();
    }

    fn press(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let hit = self.texts.borrow().hit(e.position, false);
        self.dragging = hit.is_some();
        self.pick = hit.map(|at| Pick { from: at, to: at });
        // Twice marks the word, three times all of the piece.
        if let (Some((at, byte)), true) = (hit, e.click_count > 1) {
            let block = self.parts.get(at.0.1 as usize).map(|part| &part.block);
            let text = block.and_then(|block| pieces(block).get(at.1).map(|p| p.text.to_owned()));
            if let Some(text) = text {
                let mut all = EditBuffer::new(&text, true);
                let word = if e.click_count == 2 {
                    all.select_word_at(byte);
                    all.selection()
                } else {
                    0..text.len()
                };
                self.pick = Some(Pick { from: (at, word.start), to: (at, word.end) });
                self.dragging = false;
            }
        }
        cx.notify();
    }

    fn drag(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        if e.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        let view = self.list.viewport_bounds();
        // At an edge the text goes on under the pointer.
        if e.position.y < view.top() + px(24.0) {
            self.list.scroll_by(px(-24.0));
        } else if e.position.y > view.bottom() - px(24.0) {
            self.list.scroll_by(px(24.0));
        }
        let hit = self.texts.borrow().hit(e.position, true);
        if let Some((pick, at)) = self.pick.as_mut().zip(hit)
            && pick.to != at
        {
            pick.to = at;
            cx.notify();
        }
    }

    fn let_loose(&mut self, e: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.dragging = false;
        if e.click_count > 1 || self.span().is_some() {
            return;
        }
        let link = self.texts.borrow().link(e.position);
        if let Some((to, label)) = link {
            cx.emit(ReadingOut::Follow(to, label));
        }
    }

    fn menu(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let mut items = Vec::new();
        let this = cx.weak_entity();
        if let Some((to, label)) = self.texts.borrow().link(e.position) {
            let (address, this) = (to.clone(), this.clone());
            items.push(MenuItem::item("Open", move |_, cx| {
                let _ = this.update(cx, |_, cx| {
                    cx.emit(ReadingOut::Follow(to.clone(), label.clone()));
                });
            }));
            let copy = MenuItem::item("Copy link", move |_, cx| {
                let (To::Url(link) | To::File(link, _)) = &address;
                cx.write_to_clipboard(ClipboardItem::new_string(link.trim().to_owned()));
            });
            items.extend([copy.icon(icons::COPY), MenuItem::Separator]);
        }
        if let Some(text) = self.picked() {
            let copy = MenuItem::item("Copy", move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            });
            items.push(copy.icon(icons::COPY));
        }
        let all = this.clone();
        let all = MenuItem::item("Select all", move |_, cx| {
            let _ = all.update(cx, |this, cx| this.mark_all(cx));
        });
        items.push(all.icon(icons::SELECT_ALL));
        let line = self.at(e.position).and_then(|ix| self.parts.get(ix)).map(|part| part.line);
        if let Some(line) = line {
            let edit = MenuItem::item("Edit here", move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.emit(ReadingOut::Edit(line)));
            });
            items.push(edit.icon(icons::PENCIL));
        }
        open_menu(window, cx, MenuFamily::Context, e.position, items);
    }

    /// The block under `at`.
    fn at(&self, at: Point<Pixels>) -> Option<usize> {
        let top = self.list.logical_scroll_top().item_ix;
        (top..self.parts.len())
            .map_while(|ix| self.list.bounds_for_item(ix).map(|bounds| (ix, bounds)))
            .find(|(_, bounds)| at.y < bounds.bottom())
            .map(|(ix, _)| ix)
    }

    // ---- find ----------------------------------------------------------------------------------

    /// Looks for `query`: how often it stands there, and the first from what is in view.
    pub(super) fn look_for(
        &mut self,
        query: &str,
        cx: &mut Context<Self>,
    ) -> (usize, Option<usize>) {
        self.query = query.to_owned();
        self.look();
        let top = self.list.logical_scroll_top().item_ix;
        let first = self.hits.iter().position(|(ix, ..)| *ix >= top);
        cx.notify();
        (self.hits.len(), first.or((!self.hits.is_empty()).then_some(0)))
    }

    fn look(&mut self) {
        self.hits.clear();
        self.lead_to = None;
        if self.query.is_empty() {
            return;
        }
        for (ix, part) in self.parts.iter().enumerate() {
            for (n, piece) in pieces(&part.block).into_iter().enumerate() {
                let found = find_text::matches(piece.text, &self.query);
                self.hits.extend(found.into_iter().map(|range| (ix, n, range)));
            }
        }
    }

    /// How often what is looked for stands there.
    pub(super) fn count(&self) -> usize {
        self.hits.len()
    }

    /// Marks hit `n` and brings it into view.
    pub(super) fn show_hit(&mut self, n: usize, cx: &mut Context<Self>) {
        let Some((ix, piece, range)) = self.hits.get(n).cloned() else { return };
        let at = ((0, ix as u64), piece);
        self.pick = Some(Pick { from: (at, range.start), to: (at, range.end) });
        let view = self.list.viewport_bounds();
        let block = self.list.bounds_for_item(ix);
        if !block.is_some_and(|b| b.top() < view.bottom() && b.bottom() > view.top()) {
            self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(0.0) });
        }
        self.lead_to = Some((n, 3));
        cx.notify();
    }

    /// Once the block of the hit is laid out: the hit itself in view, with some of what stands over
    /// and under it.
    fn lead_on(&mut self, cx: &mut Context<Self>) {
        let Some((n, tries)) = self.lead_to.take() else { return };
        let Some((ix, piece, range)) = self.hits.get(n) else { return };
        let at = ((0, *ix as u64), *piece);
        let view = self.list.viewport_bounds();
        let place = |byte| self.texts.borrow().place(at, byte);
        let Some(word) = place(range.start) else { return };
        let moved = self.moved.get(&self.begins(*ix));
        if let Some((moved, end)) = moved.zip(place(range.end)) {
            let room = moved.bounds();
            if word.left() < room.left() || end.left() > room.right() {
                let mut offset = moved.offset();
                offset.x += room.left() + room.size.width / 3.0 - word.left();
                offset.x = offset.x.max(-moved.max_offset().x).min(px(0.0));
                moved.set_offset(offset);
                cx.notify();
            }
        }
        let air = px(56.0).min(view.size.height / 4.0);
        if word.top() >= view.top() + air && word.bottom() <= view.bottom() - air {
            return;
        }
        self.list.scroll_by(word.top() - view.top() - view.size.height / 4.0);
        self.lead_to = tries.checked_sub(1).map(|tries| (n, tries));
        cx.notify();
    }

    /// Whether one read on to the last line.
    fn is_at_end(&self) -> bool {
        let last = self.parts.len().checked_sub(1).and_then(|ix| self.list.bounds_for_item(ix));
        let view = self.list.viewport_bounds();
        place(&self.list) != (0, px(0.0))
            && last.is_some_and(|last| last.bottom() <= view.bottom() + px(1.0))
    }

    // ---- pictures ------------------------------------------------------------------------------

    /// Reads the picture `target` names, once it comes into view.
    fn want(&mut self, target: &str, cx: &mut Context<Self>) {
        if self.pictures.contains_key(target) || self.pictures.len() >= PICTURES {
            return;
        }
        let path = match lead(&self.folder, target) {
            Lead::File { path, .. } if is_picture(&path) || is_svg(&path) => path,
            _ => {
                self.pictures.insert(target.to_owned(), Shown::Gone);
                return cx.notify();
            }
        };
        self.pictures.insert(target.to_owned(), Shown::Reads);
        let (files, svg) = (self.files.clone(), cx.svg_renderer());
        let read = cx.background_executor().spawn(async move {
            let (bytes, _) = files.bytes(&path, picture::MAX_BYTES).ok()?;
            Picture::within(PICTURE_SIDE, bytes, svg)
        });
        let target = target.to_owned();
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |this, cx| {
                // The text names it no more.
                if !matches!(this.pictures.get(&target), Some(Shown::Reads)) {
                    return;
                }
                let names = |part: &Part| match &part.block {
                    Block::Pictures { all, .. } => all.iter().any(|one| one.target == target),
                    _ => false,
                };
                let ends = this.is_at_end();
                for ix in (0..this.parts.len()).filter(|ix| names(&this.parts[*ix])) {
                    this.list.remeasure_items(ix..ix + 1);
                }
                // The picture does not push away the end one went to.
                if ends {
                    this.list.scroll_to_end();
                }
                this.pictures.insert(target, read.map_or(Shown::Gone, Shown::Here));
                cx.notify();
            });
        })
        .detach();
    }

    fn picture(
        &self,
        ix: usize,
        n: usize,
        named: &Named,
        room: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("picture-{ix}-{n}"));
        let (target, about) = (named.target.clone(), named.about.trim().to_owned());
        let name = match lead(&self.folder, &target) {
            Lead::File { path, .. } => path.rsplit('/').next().unwrap_or_default().to_owned(),
            _ => target.clone(),
        };
        let says = if about.is_empty() { name } else { about.clone() };
        let follow = cx.listener(move |this, _, _, cx| {
            if this.span().is_none() {
                cx.emit(ReadingOut::Follow(To::File(target.clone(), None), about.clone()));
            }
        });
        let word = |icon, text: String, colour| {
            div()
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .text_color(hsla(colour))
                .child(icons::icon(icon, 15.0))
                .child(text)
        };
        match self.pictures.get(&named.target) {
            Some(Shown::Here(picture)) => {
                let (width, height) = picture.size();
                let (width, height) = (width as f32, height as f32);
                let asked = width_of(&named.target).unwrap_or(width).min(width.max(1.0));
                let by = (asked.min(room) / width).min(TALL / height);
                let drawn = picture::drawn(picture, &Zoom::default(), t, |_| {});
                let place = div()
                    .id(id.clone())
                    .w(px(width * by))
                    .h(px(height * by))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_click(follow)
                    .child(drawn);
                Tip::new(id, visible_name(&says), place).above().into_any_element()
            }
            Some(Shown::Gone) => {
                word(icons::IMAGE, format!("{} is not there", visible_name(&says)), t.text_faint)
                    .into_any_element()
            }
            None if self.pictures.len() >= PICTURES => {
                word(icons::IMAGE, visible_name(&says), t.link().0)
                    .id(id)
                    .cursor_pointer()
                    .on_click(follow)
                    .into_any_element()
            }
            _ => {
                let (this, target) = (cx.weak_entity(), named.target.clone());
                let seen = canvas(
                    move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| this.want(&target, cx));
                    },
                    |_, (), _, _| {},
                );
                div()
                    .relative()
                    .child(word(icons::IMAGE, visible_name(&says), t.text_faint))
                    .child(seen.absolute().inset_0())
                    .into_any_element()
            }
        }
    }

    // ---- drawing -------------------------------------------------------------------------------

    /// The block the table of block `ix` begins in, or itself.
    fn begins(&self, ix: usize) -> usize {
        (0..=ix).rev().find(|ix| !self.parts[*ix].goes_on).unwrap_or(ix)
    }

    /// Where block `ix` stands in a table that has more than one.
    fn stretch(&mut self, ix: usize) -> Option<Stretch> {
        let parts = self.parts.clone();
        let more = |ix: usize| parts.get(ix).is_some_and(|part| part.goes_on);
        let Block::Table { align, .. } = &parts[ix].block else { return None };
        if !more(ix) && !more(ix + 1) {
            return None;
        }
        let begins = self.begins(ix);
        let columns = self.columns.entry(begins).or_insert_with(|| {
            let ends = (begins + 1..).find(|ix| !more(*ix)).unwrap_or(begins);
            let all = parts[begins..ends].iter().filter_map(|part| match &part.block {
                Block::Table { head, rows, .. } => Some((head, rows)),
                _ => None,
            });
            let all = all.flat_map(|(head, rows)| std::iter::once(head).chain(rows));
            Rc::new(Columns::of(align.len(), all.map(Vec::as_slice), TEXT, false))
        });
        Some(Stretch { columns: columns.clone(), first: ix == begins, last: !more(ix + 1) })
    }

    fn row(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let parts = self.parts.clone();
        let Some(part) = parts.get(ix) else { return div().into_any_element() };
        let t = crate::theme::paper(cx).chrome;
        let find =
            (!self.query.is_empty()).then(|| (self.query.to_lowercase().into(), FoundLook::of(cx)));
        let begins = self.begins(ix);
        let moved = matches!(part.block, Block::Code { .. } | Block::Table { .. })
            .then(|| self.moved.entry(begins).or_default().clone());
        let paper = Paper::of_file(&t, TEXT, self.texts.clone(), ix, self.span(), find, moved);
        let paper = paper.with_stretch(self.stretch(ix));
        let before = ix.checked_sub(1).map(|ix| &parts[ix].block);
        let wide = f32::from(self.wide.get()) - 2.0 * EDGE;
        let room = if wide > 1.0 { wide.min(COLUMN) } else { COLUMN };
        let body = match &part.block {
            Block::Heading { level, text } => {
                let (size, colour) = match level {
                    1 => (27.0, t.text),
                    2 => (21.0, t.text),
                    3 => (17.0, t.text),
                    4 => (TEXT, t.text),
                    _ => (TEXT, t.text_dim),
                };
                div()
                    .text_size(px(size))
                    .line_height(relative(1.3))
                    .child(paper.rich(text, true, colour))
            }
            Block::Item { depth, mark, text } => {
                let (sign, colour) = match mark {
                    Mark::Bullet => (dot(*depth, &t), t.text),
                    Mark::Number(n) => (
                        div().text_color(hsla(t.text_dim)).child(n.clone()).into_any_element(),
                        t.text,
                    ),
                    Mark::Task(done) => {
                        let line = part.line;
                        let tick = cx.listener(move |_, _: &bool, _, cx| {
                            cx.emit(ReadingOut::Tick(line));
                        });
                        let tick = Checkbox::new(("tick", line), *done).dense().on_toggle(tick);
                        let tick = div()
                            .debug_selector(move || format!("tick-{line}"))
                            .pt(px(2.0))
                            .w(px(15.0))
                            .overflow_hidden()
                            .child(tick);
                        (tick.into_any_element(), if *done { t.text_dim } else { t.text })
                    }
                };
                div()
                    .pl(px(f32::from(*depth) * 24.0))
                    .flex()
                    .gap(px(10.0))
                    .child(div().flex_none().min_w(px(18.0)).flex().justify_end().child(sign))
                    .child(div().flex_1().min_w(px(0.0)).child(paper.rich(text, false, colour)))
            }
            Block::Pictures { depth, all } => {
                let inset = f32::from(*depth) * 24.0;
                let room = room - inset;
                let one = |(n, named): (usize, &Named)| match lead("", &named.target) {
                    Lead::Web => div().child(paper.rich(&web(named), false, t.text)),
                    _ => div().child(self.picture(ix, n, named, room, &t, cx)),
                };
                let all: Vec<_> = all.iter().enumerate().map(one).collect();
                div()
                    .pl(px(inset))
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap(px(tokens::SPACE_MD))
                    .children(all)
            }
            block => paper.blocks(std::slice::from_ref(block), cx),
        };
        let last = ix + 1 == parts.len();
        div()
            .id(("part", ix))
            .w_full()
            .flex()
            .justify_center()
            .px(px(EDGE))
            .pt(px(if part.goes_on { 0.0 } else { air(before, &part.block) }))
            .when(last, |d| d.pb(px(64.0)))
            .child(div().w_full().max_w(px(COLUMN)).child(body))
            .into_any_element()
    }
}

/// How many rows a block has for the list: one, but for a table.
fn rows_in(part: &Part) -> usize {
    match &part.block {
        Block::Table { rows, .. } => rows.len().max(1),
        _ => 1,
    }
}

/// Where a list stands.
fn place(list: &ListState) -> (usize, Pixels) {
    let top = list.logical_scroll_top();
    (top.item_ix, top.offset_in_item)
}

/// The room over `block` after `before`.
fn air(before: Option<&Block>, block: &Block) -> f32 {
    match (before, block) {
        (None, _) => 28.0,
        // Headings right after each other are one.
        (Some(Block::Heading { .. }), Block::Heading { .. }) => 10.0,
        (_, Block::Heading { level: 1 | 2, .. }) => 34.0,
        (_, Block::Heading { .. }) => 24.0,
        (Some(Block::Item { .. }), Block::Item { .. }) => 5.0,
        (Some(Block::Heading { .. }), _) => 10.0,
        (Some(Block::Rule), _) | (_, Block::Rule) => 20.0,
        _ => 14.0,
    }
}

/// The mark of a list's entry, another one deeper in.
fn dot(depth: u8, t: &ChromeTheme) -> AnyElement {
    let dot = div().mt(px(9.5)).size(px(5.0)).rounded_full();
    let colour = hsla(t.text_dim);
    let dot =
        if depth.is_multiple_of(2) { dot.bg(colour) } else { dot.border_1().border_color(colour) };
    dot.mr(px(4.0)).into_any_element()
}

/// A picture of the web is a link: nothing is ever loaded from there.
fn web(named: &Named) -> trunkr_core::markdown::Rich {
    let about = named.about.trim().replace(['[', ']'], "");
    let about = if about.is_empty() { named.target.clone() } else { about };
    text::inline(&format!("[{about}]({})", named.target))
}

/// How wide the text says a picture is to be, which the reader put behind its name.
fn width_of(target: &str) -> Option<f32> {
    target.rsplit_once(document::WIDTH)?.1.parse::<u16>().ok().map(f32::from)
}

/// A piece of text of a block, as [`Paper`] counts them.
struct Piece<'a> {
    text: &'a str,
    /// It is a cell beside the one before.
    beside: bool,
}

fn pieces(block: &Block) -> Vec<Piece<'_>> {
    let one = |text| vec![Piece { text, beside: false }];
    match block {
        Block::Heading { text, .. } | Block::Para { text, .. } | Block::Item { text, .. } => {
            one(&text.text)
        }
        Block::Quote(text) => one(&text.text),
        Block::Code { text, .. } => one(text),
        Block::Table { head, rows, .. } => std::iter::once(head)
            .chain(rows)
            .flat_map(|row| {
                row.iter().enumerate().map(|(n, cell)| Piece { text: &cell.text, beside: n > 0 })
            })
            .collect(),
        Block::Pictures { all, .. } => all
            .iter()
            .filter(|named| lead("", &named.target) == Lead::Web)
            .map(|named| {
                let about = named.about.trim();
                Piece { text: if about.is_empty() { &named.target } else { about }, beside: true }
            })
            .collect(),
        Block::Rule | Block::Page { .. } => Vec::new(),
    }
}

impl Render for Reading {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.texts.borrow_mut().begin();
        let t = crate::theme::paper(cx).chrome;
        if self.lead_to.is_some() {
            cx.on_next_frame(window, |this, _, cx| this.lead_on(cx));
        }
        // A list forgets those heights where it gets another width.
        if let Some(guess) = self.guess.filter(|_| self.guessed != self.wide.get()) {
            self.guessed = self.wide.get();
            let _ = self.list.clone().with_uniform_item_height(guess);
        }
        let (list, was, view) = (self.list.clone(), self.wide.clone(), cx.entity_id());
        let rest = std::mem::take(&mut self.settles).then(|| self.rest.clone());
        // Its width is known once it is laid out; the pictures fit into it.
        let wide = canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                if let Some(rest) = rest {
                    rest.set(Some(place(&list)));
                }
                let now = list.viewport_bounds().size.width;
                if was.replace(now) != now {
                    window.on_next_frame(move |_, cx| cx.notify(view));
                }
            },
        );
        let nothing = (self.parts.is_empty() && self.read.is_none()).then(|| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child("Nothing to show yet")
        });
        div()
            .id("reading")
            .debug_selector(|| "file-reading".into())
            .size_full()
            .text_size(px(TEXT))
            .line_height(relative(1.6))
            .text_color(hsla(t.text))
            .cursor_text()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::menu))
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::let_loose))
            .child(ListScroll::new("reading-list", &self.list, cx.processor(Self::row)))
            .child(wide.absolute().size_0())
            .children(nothing)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui::{Entity, VisualTestContext};

    use super::super::doc::FileDoc;
    use super::super::tests::{Host, hosted, keys_to, settle, some, stands};
    use super::*;

    const PLAN: &str = "# Plan\n\n- [ ] Doors\n- [x] Seats\n\n## Later\n\nThe doors again.\n";

    fn opened(host: &Entity<Host>, path: &str, cx: &mut VisualTestContext) -> Entity<FileDoc> {
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        cx.update(|window, cx| panel.update(cx, |p, cx| p.open_file(path.into(), window, cx)));
        settle(cx);
        assert_eq!(stands(host, cx), (some("Alpha"), some(path), 0));
        keys_to(host, true, cx);
        cx.update(|_, cx| panel.read(cx).doc.clone())
    }

    fn press(doc: &Entity<FileDoc>, out: ReadingOut, cx: &mut VisualTestContext) {
        let page = doc.read_with(cx, |doc, _| doc.read_page().cloned()).expect("it is read");
        page.update(cx, |_, cx| cx.emit(out));
        settle(cx);
    }

    fn done(doc: &Entity<FileDoc>, cx: &VisualTestContext) -> Option<(usize, usize)> {
        doc.read_with(cx, |doc, cx| doc.read_page().map(|page| page.read(cx).tasks()))
    }

    const SWITCH: &str = if cfg!(target_os = "macos") { "cmd-e" } else { "ctrl-e" };

    /// WHEN a Markdown file is opened, THEN it shows as it reads; a box that is ticked is saved, but
    /// for something else that is not, which the user saves.
    #[gpui::test]
    fn a_box_is_ticked_in_the_file(cx: &mut gpui::TestAppContext) {
        let (host, cx, dirs) = hosted(cx);
        let file = dirs[0].path().join("plan.md");
        fs::write(&file, PLAN).unwrap();
        let doc = opened(&host, "plan.md", cx);
        assert_eq!(done(&doc, cx), Some((1, 2)));
        press(&doc, ReadingOut::Tick(2), cx);
        assert_eq!(done(&doc, cx), Some((2, 2)));
        assert_eq!(fs::read_to_string(&file).unwrap(), PLAN.replace("[ ]", "[x]"));
        assert!(!doc.read_with(cx, |doc, _| doc.is_dirty()));
        // Words of the user's own are theirs to save.
        cx.simulate_keystrokes(SWITCH);
        settle(cx);
        assert_eq!(done(&doc, cx), None);
        cx.simulate_input("My ");
        cx.simulate_keystrokes(SWITCH);
        settle(cx);
        press(&doc, ReadingOut::Tick(3), cx);
        assert_eq!(done(&doc, cx), Some((1, 2)));
        assert_eq!(fs::read_to_string(&file).unwrap(), PLAN.replace("[ ]", "[x]"));
        assert!(doc.read_with(cx, |doc, _| doc.is_dirty()));
    }

    /// WHEN a Markdown file is empty, as a new one is, THEN it is there to be written.
    #[gpui::test]
    fn an_empty_file_is_there_to_be_written(cx: &mut gpui::TestAppContext) {
        let (host, cx, dirs) = hosted(cx);
        fs::write(dirs[0].path().join("new.md"), "").unwrap();
        let doc = opened(&host, "new.md", cx);
        cx.simulate_input("# Doors");
        settle(cx);
        assert_eq!(doc.read_with(cx, |doc, cx| doc.text_now(cx)), "# Doors");
        cx.simulate_keystrokes(SWITCH);
        settle(cx);
        assert_eq!(done(&doc, cx), Some((0, 0)));
    }

    /// WHEN something is looked for in a file as it is read, THEN each place counts, and the one
    /// stepped to is marked.
    #[gpui::test]
    fn a_word_is_found_in_what_is_read(cx: &mut gpui::TestAppContext) {
        let (host, cx, dirs) = hosted(cx);
        fs::write(dirs[0].path().join("plan.md"), PLAN).unwrap();
        let doc = opened(&host, "plan.md", cx);
        cx.dispatch_action(super::super::doc::FindInFile);
        cx.simulate_input("doors");
        settle(cx);
        let stands = |cx: &mut VisualTestContext| {
            doc.read_with(cx, |doc, cx| {
                let page = doc.read_page().unwrap().read(cx);
                (page.count(), page.picked(), page.span().map(|(from, _)| from.0))
            })
        };
        assert_eq!(stands(cx), (2, some("Doors"), Some(1)));
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert_eq!(stands(cx), (2, some("doors"), Some(4)));
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert_eq!(stands(cx).0, 0);
    }

    /// WHEN a link of the file is pressed, THEN the file it names opens at the heading, and one that
    /// is not there is said.
    #[gpui::test]
    fn a_link_leads_to_the_file_beside_it(cx: &mut gpui::TestAppContext) {
        let (host, cx, dirs) = hosted(cx);
        fs::create_dir(dirs[0].path().join("docs")).unwrap();
        fs::write(dirs[0].path().join("docs/plan.md"), PLAN).unwrap();
        fs::write(dirs[0].path().join("readme.md"), "[Later](docs/plan.md#later)").unwrap();
        let doc = opened(&host, "readme.md", cx);
        let to = |to: &str| ReadingOut::Follow(To::File(to.into(), None), "Later".into());
        press(&doc, to("docs/none.md"), cx);
        assert_eq!(stands(&host, cx).1, some("readme.md"));
        press(&doc, to("docs/plan.md#later"), cx);
        assert_eq!(stands(&host, cx).1, some("docs/plan.md"));
        press(&doc, to("../readme.md"), cx);
        assert_eq!(stands(&host, cx).1, some("readme.md"));
    }

    /// WHEN a file has a table of thousands of rows, THEN it is read on in like any text: only the
    /// rows in view are made, each column is as wide all the way down, and what is marked across its
    /// parts is one table.
    #[gpui::test]
    fn a_long_table_is_read_like_any_text(cx: &mut gpui::TestAppContext) {
        let (host, cx, dirs) = hosted(cx);
        let row = |n: usize| match n {
            2990 => "| 2990 | much longer than the others | needle |\n".to_owned(),
            n => format!("| {n} | b | c |\n"),
        };
        let md = (0..3000).map(row).collect::<String>();
        fs::write(dirs[0].path().join("t.md"), format!("| a | b | c |\n|--|--|--|\n{md}")).unwrap();
        let doc = opened(&host, "t.md", cx);
        let page = doc.read_with(cx, |doc, _| doc.read_page().cloned()).unwrap();
        let drawn = |cx: &mut VisualTestContext| {
            page.read_with(cx, |page, _| {
                let texts = page.texts.borrow();
                let first = (page.list.logical_scroll_top().item_ix as u64, 1);
                (texts.len(), texts.place(((0, first.0), first.1), 0).map(|at| at.origin.x))
            })
        };
        let (count, left) = drawn(cx);
        assert!((10..1000).contains(&count), "{count}");
        cx.dispatch_action(super::super::doc::FindInFile);
        cx.simulate_input("needle");
        for _ in 0..4 {
            settle(cx);
        }
        let (count, below) = drawn(cx);
        assert!((10..1000).contains(&count), "{count}");
        assert_eq!((left.is_some(), below), (true, left));
        page.update(cx, |page, _| {
            assert_eq!((page.count(), page.picked().as_deref()), (1, Some("needle")));
            let at = |ix, piece| ((0, ix), piece);
            page.pick = Some(Pick { from: (at(1, 73), 0), to: (at(2, 1), 1) });
            assert_eq!(page.picked().as_deref(), Some("b\tc\n50\tb"));
        });
    }
}
