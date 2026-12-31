//! The list of all pages: a field over tiles, the page written last first. Each tile is the top of
//! the page as it looks ([`Tiles`]) with its name, its agent and its time under it. What is typed is
//! looked for in the names at once, and where the user pauses in the words of the pages. The field
//! keeps the keys: the arrows go through the tiles from there.

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnimationExt as _, AnyElement, App, Bounds, ClickEvent, Context, Div, Entity, EventEmitter,
    FocusHandle, Focusable, FontWeight, HighlightStyle, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, Pixels, Point, ScrollStrategy, SharedString, StyledText,
    Subscription, Task, UniformListScrollHandle, WeakEntity, WeakFocusHandle, Window, canvas, div,
    img, prelude::*, px,
};
use trunkr_chat::pages::Page;
use trunkr_chat::{page, trail};
use trunkr_core::agents::find;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::home::age;
use trunkr_core::motion::Tween;
use trunkr_core::sftp::visible_name;
use trunkr_ui::motion::{self, Curve};
use trunkr_ui::text_input_actions as text;
use trunkr_ui::{
    Align, Button, GUTTER, InlineEdit, InlineEditEvent, MenuFamily, MenuItem, OverlayHost, RowKey,
    Size, TextFieldEvent, TextInput, Tip, UniformScroll, chrome, cut_text, hsla, menu_anchor,
    mono_ms, open_dropdown, open_menu, segmented,
};

use super::super::Workspace;
use super::super::earlier::list::with_found;
use crate::icons;
use crate::page_rows;
use crate::page_store::{PageEvent, are_on, store};
use crate::page_tiles::{HIGH as TILE_HIGH, Shows, Tiles, WIDE as TILE_WIDE, faded};
use crate::pane::PageWay;
use crate::picker::{Dismiss, PageDown, PageUp, SelectDown, SelectUp, field_box, place_wide_card};
use crate::prompt_list::HELD_MS;

/// The card at most, and how wide it is for three and for two tiles beside each other.
const WIDE: f32 = 940.0;
const TALL: f32 = 690.0;
const THREE: f32 = 760.0;
const TWO: f32 = 470.0;
/// The air round a tile's picture, and between two tiles.
const AIR: f32 = 8.0;
const GAP: f32 = 4.0;
/// A tile's name and the line under it.
const NAME: f32 = 21.0;
const LINE: f32 = 18.0;
/// The field over the tiles.
const FIELD: f32 = 40.0;
/// So much of a project's name fits over the tiles.
const LONG_NAME: usize = 24;
/// How long the card takes to its height where there are more pages or fewer.
const GROWS: u64 = 180;
/// What is typed is looked for in the pages' words once the user paused that long.
const PAUSE: Duration = Duration::from_millis(280);
/// So much of a line stands before what was looked for.
const NEAR: usize = 16;
/// How many pages are read at a time, and the longest one that is.
const PIECE: usize = 32;
const MAX_PAGE: u64 = 8 << 20;
/// How long there is nothing to see while the list is read.
const QUIET: Duration = Duration::from_millis(150);
/// What there is to do about a list without pages; nobody writes any while they are switched off.
const ASK_FOR_ONE: &str = "Ask an agent to show you something as a page";
const ARE_OFF: &str = "\u{201c}Pages in answers\u{201d} is off in Settings";

pub(crate) enum CardEvent {
    /// The list is done; where it goes from here.
    Closed(Option<Goes>),
}

#[derive(Clone)]
pub(crate) enum Goes {
    /// Opens the page with this id.
    Opens(String),
    /// To the answer it is from.
    ToAnswer(String),
    /// Out of the app: a page's file.
    Way(PathBuf, PageWay),
}

/// The project whose pages are listed.
#[derive(Clone)]
pub(crate) struct Of {
    pub id: String,
    pub name: String,
    /// It was asked for: without a page it is empty, and not all are shown.
    pub asked: bool,
}

/// A page in the list.
struct Row {
    page: Page,
    /// The project it was made in.
    project: Option<(String, String)>,
    /// All that is looked through at once, in lower case.
    hay: String,
}

/// The words round what was looked for in a page, and where in them it is.
type Said = (String, Range<usize>);

/// One that is shown: its place among the rows, and what of it says what is looked for.
struct Shown {
    row: usize,
    id: String,
    said: Option<Said>,
}

/// A page that is looked through, by its id and its file; where that lies, or its words where they
/// were read before.
struct Looked {
    id: String,
    file: String,
    path: Option<PathBuf>,
    words: Option<Arc<str>>,
}

/// How the tiles stand.
#[derive(Clone, Copy, PartialEq)]
struct Grid {
    columns: usize,
    tile: f32,
}

impl Grid {
    /// As many beside each other as `wide` has room for.
    fn new(wide: f32) -> Grid {
        let columns = match wide {
            _ if wide >= THREE => 3,
            _ if wide >= TWO => 2,
            _ => 1,
        };
        let gaps = GAP * (columns - 1) as f32;
        Grid { columns, tile: ((wide - gaps) / columns as f32).floor() }
    }

    /// A tile's picture, without the line round it.
    fn picture(&self) -> (f32, f32) {
        let wide = self.tile - 2.0 * AIR - 2.0;
        (wide, (wide * TILE_HIGH / TILE_WIDE).round())
    }

    fn row(&self) -> f32 {
        self.picture().1 + 2.0 + 2.0 * AIR + 6.0 + NAME + LINE + GAP
    }

    fn rows(&self, count: usize) -> usize {
        count.div_ceil(self.columns)
    }

    fn high(&self, count: usize) -> f32 {
        self.rows(count) as f32 * self.row()
    }
}

pub(crate) struct PagesCard {
    ws: WeakEntity<Workspace>,
    input: Entity<TextInput>,
    of: Option<Of>,
    /// Only those of [`Self::of`].
    here: bool,
    /// The list was read; before that nobody knows what there is.
    read: bool,
    /// It takes long enough to be seen.
    slow: bool,
    rows: Vec<Row>,
    shown: Vec<Shown>,
    selected: Option<usize>,
    /// The mark was moved since something was typed: the keys that go through text go through the
    /// tiles.
    navigated: bool,
    looking: Option<Task<()>>,
    /// The words of the pages that were looked through, by their files.
    words: HashMap<String, Arc<str>>,
    tiles: Entity<Tiles>,
    /// The page to begin at, by its id.
    begins: Option<String>,
    scroll: UniformListScrollHandle,
    columns: usize,
    height: Option<Tween>,
    /// Where the marked tile was drawn last: its menu opens there by key.
    marked_at: Rc<Cell<Bounds<Pixels>>>,
    /// Where the pointer was seen last: a tile that comes under a resting one is not marked.
    pointer: Option<Point<Pixels>>,
    renaming: Option<(String, Entity<InlineEdit>, Subscription)>,
    /// What was removed here, the last one last; `fresh`: nothing was typed since.
    removed: Vec<Page>,
    fresh: bool,
    /// When Delete was pressed last.
    pressed: Option<u64>,
    /// Where the focus was before the list took it.
    restore: Option<WeakFocusHandle>,
    _events: [Subscription; 3],
}

impl EventEmitter<CardEvent> for PagesCard {}

impl PagesCard {
    /// `ws` is at work on opening it: it is not to be read.
    pub(super) fn new(
        ws: &Entity<Workspace>,
        of: Option<Of>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(false, "", cx);
            input.set_placeholder("Search pages\u{2026}".into(), cx);
            input
        });
        let restore = window.focused(cx).map(|h| h.downgrade());
        window.focus(&input.focus_handle(cx), cx);
        let store = store(cx);
        let tiles = cx.new(Tiles::new);
        let events = [
            cx.subscribe_in(&input, window, Self::input_event),
            cx.subscribe(&store, |this, _, _: &PageEvent, cx| this.load(cx)),
            cx.observe(&tiles, |_, _, cx| cx.notify()),
        ];
        let card = PagesCard {
            ws: ws.downgrade(),
            input,
            here: of.is_some(),
            of,
            read: false,
            slow: false,
            rows: Vec::new(),
            shown: Vec::new(),
            selected: None,
            navigated: true,
            looking: None,
            words: HashMap::new(),
            tiles,
            begins: None,
            scroll: UniformListScrollHandle::new(),
            columns: Grid::new(room(window).1).columns,
            height: None,
            marked_at: Rc::default(),
            pointer: None,
            renaming: None,
            removed: Vec::new(),
            fresh: false,
            pressed: None,
            restore,
            _events: events,
        };
        // Once the workspace can be asked.
        cx.defer_in(window, |this, _, cx| this.load(cx));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUIET).await;
            let _ = this.update(cx, |this, cx| {
                this.slow = true;
                cx.notify();
            });
        })
        .detach();
        card
    }

    pub(super) fn has_focus(&self, window: &Window, cx: &App) -> bool {
        let renames = self.renaming.as_ref();
        self.input.read(cx).is_focused(window)
            || renames.is_some_and(|(_, field, _)| field.focus_handle(cx).is_focused(window))
    }

    pub(super) fn focus_before(&self) -> Option<FocusHandle> {
        self.restore.as_ref().and_then(|h| h.upgrade())
    }

    /// What was removed here, for who closes the list.
    pub(super) fn take_removed(&mut self) -> Vec<Page> {
        std::mem::take(&mut self.removed)
    }

    /// Page `id` is the one marked once the list is there.
    pub(super) fn begin_at(&mut self, id: String) {
        self.begins = Some(id);
    }

    /// Takes the pages as they are now; the marked one stays marked.
    fn load(&mut self, cx: &mut Context<Self>) {
        let store = store(cx);
        if !store.read(cx).is_read() {
            return;
        }
        let Some(ws) = self.ws.upgrade() else { return };
        let mut projects: HashMap<String, Option<(String, String)>> = HashMap::new();
        let ws = ws.read(cx);
        let all = store.read(cx).pages().all().into_iter().cloned();
        let row = |page: Page| {
            let of = |folder: &String| ws.where_is(folder, true).project;
            let project = projects.entry(page.folder.clone());
            let project = project.or_insert_with_key(of).clone();
            let agent = find(&page.agent).map_or("", |def| def.name);
            let named = project.as_ref().map_or("", |(_, name)| name);
            // What its agent called it finds it too, after the user gave it a name.
            let hay = [&visible_name(page.name()), page.title(), agent, named];
            let hay = hay.map(|part| part.to_lowercase());
            Row { hay: hay.join("\n"), page, project }
        };
        self.rows = all.map(row).collect();
        if !std::mem::replace(&mut self.read, true) {
            // Nobody asked for this project alone: what there is stands in for nothing.
            let asked = self.of.as_ref().is_some_and(|of| of.asked);
            self.here &= asked || self.rows.iter().any(|row| self.is_here(row));
        }
        self.filter(false, cx);
        let begins = self.begins.take();
        if let Some(at) = begins.and_then(|id| self.place_of(&id)) {
            self.select(Some(at), true, cx);
        } else if self.fresh {
            // The line with the way back took some of the room.
            self.select(self.selected, true, cx);
        }
        self.look_in_all(cx);
    }

    fn is_here(&self, row: &Row) -> bool {
        let project = row.project.as_ref().map(|(id, _)| id);
        self.of.as_ref().is_none_or(|of| project == Some(&of.id))
    }

    /// The rows the switch lets through.
    fn within(&self) -> impl Iterator<Item = (usize, &Row)> {
        let all = self.rows.iter().enumerate();
        all.filter(|(_, row)| !self.here || self.is_here(row))
    }

    fn query(&self, cx: &App) -> String {
        self.input.read(cx).text().trim().to_lowercase()
    }

    /// What the field says is shown. `typed`: it says something else now, so the mark is on the first.
    fn filter(&mut self, typed: bool, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let words: Vec<&str> = query.split_whitespace().collect();
        // A tile that went leaves the mark to the one after it.
        let was = self.selected.filter(|_| !typed);
        let marked = was.and_then(|at| {
            let after = self.shown.get(at..)?.iter();
            Some(after.map(|shown| shown.id.clone()).collect::<Vec<_>>())
        });
        let fits = |row: &Row| words.iter().all(|word| row.hay.contains(word));
        let shown = self.within().filter(|(_, row)| fits(row));
        let shown =
            shown.map(|(at, row)| Shown { row: at, id: row.page.id.clone(), said: None }).collect();
        self.shown = shown;
        let to = marked.and_then(|ids| ids.iter().find_map(|id| self.place_of(id)));
        let to = to.or(self.shown.len().checked_sub(1).map(|last| was.unwrap_or(0).min(last)));
        self.select(to, typed, cx);
    }

    /// Where the page `id` stands.
    fn place_of(&self, id: &str) -> Option<usize> {
        self.shown.iter().position(|shown| shown.id == id)
    }

    fn select(&mut self, at: Option<usize>, scroll: bool, cx: &mut Context<Self>) {
        self.selected = at;
        if let Some(at) = at.filter(|_| scroll) {
            self.scroll.scroll_to_item(at / self.columns.max(1), ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn input_event(
        &mut self,
        _: &Entity<TextInput>,
        event: &TextFieldEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextFieldEvent::Changed => {
                (self.navigated, self.fresh) = (false, false);
                self.filter(true, cx);
                self.look_in_all(cx);
            }
            TextFieldEvent::Submit => self.open(self.selected, cx),
        }
    }

    /// Looks for what the field says in the words of the pages, the newest first. What is found
    /// stands behind those whose name says it.
    fn look_in_all(&mut self, cx: &mut Context<Self>) {
        self.looking = None;
        let query = self.query(cx);
        if query.chars().count() < 2 || !self.read {
            return;
        }
        let store = store(cx).read(cx);
        let known: Vec<usize> = self.shown.iter().map(|shown| shown.row).collect();
        let others = self.within().filter(|(row, _)| !known.contains(row));
        let others: Vec<Looked> = others
            .map(|(_, row)| {
                let file = row.page.newest().file.clone();
                let (path, words) = (store.path_of(&file), self.words.get(&file).cloned());
                Looked { id: row.page.id.clone(), file, path, words }
            })
            .collect();
        if others.is_empty() {
            return;
        }
        self.looking = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let mut others = others.into_iter();
            loop {
                let piece: Vec<Looked> = others.by_ref().take(PIECE).collect();
                if piece.is_empty() {
                    break;
                }
                let query = query.clone();
                let look = move |mut one: Looked| {
                    let words = one.words.get_or_insert_with(|| words_of(one.path.take()));
                    (found_in(words, &query), one)
                };
                let found = async move { piece.into_iter().map(look).collect() };
                let found = cx.background_spawn(found).await;
                if this.update(cx, |card, cx| card.are_found(found, cx)).is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |card, cx| {
                card.looking = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn are_found(&mut self, found: Vec<(Option<Said>, Looked)>, cx: &mut Context<Self>) {
        for (said, Looked { id, file, words, .. }) in found {
            self.words.extend(words.map(|words| (file, words)));
            let row = self.rows.iter().position(|row| row.page.id == id);
            if let Some((row, said)) = row.zip(said) {
                self.shown.push(Shown { row, id, said: Some(said) });
            }
        }
        if self.selected.is_none() && !self.shown.is_empty() {
            self.select(Some(0), true, cx);
        }
        cx.notify();
    }

    fn set_here(&mut self, here: bool, cx: &mut Context<Self>) {
        if self.here != here && self.of.is_some() {
            self.here = here;
            self.selected = None;
            self.filter(true, cx);
            self.look_in_all(cx);
        }
    }

    // ---- keys ----------------------------------------------------------------------------------

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.shown.len() as isize - 1;
        if last < 0 {
            return;
        }
        self.navigated = true;
        let at = self.selected.map_or(0, |at| at as isize);
        // Down from the row before the last one ends at the last tile; at an edge it stays.
        let row = |at: isize| at / self.columns as isize;
        let to = at + by;
        let to = match to {
            _ if to < 0 && by < -1 => at % self.columns as isize,
            _ if to > last && row(at) < row(last) => last,
            _ if to > last && by > 1 => at,
            _ => to.clamp(0, last),
        };
        self.select(Some(to as usize), true, cx);
    }

    /// So many tiles PageUp and PageDown go.
    fn page(&self) -> isize {
        (2 * self.columns) as isize
    }

    fn left(&mut self, _: &text::Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.navigated || self.input.read(cx).text().is_empty() {
            cx.stop_propagation();
            self.step(-1, cx);
        }
    }

    fn right(&mut self, _: &text::Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.navigated || self.input.read(cx).caret_at_end() {
            cx.stop_propagation();
            self.step(1, cx);
        }
    }

    /// Delete in the field, which has it where it has something to delete. Held down it takes one
    /// page at most.
    fn delete(&mut self, _: &text::Delete, _: &mut Window, cx: &mut Context<Self>) {
        let now = mono_ms();
        let held = self.pressed.replace(now).is_some_and(|before| now - before < HELD_MS);
        if self.navigated && self.input.read(cx).caret_at_end() {
            cx.stop_propagation();
            if let Some(at) = self.selected.filter(|_| !held) {
                self.remove(at, cx);
            }
        }
    }

    /// Undo in the field: right after a page was removed it is about that.
    fn undo(&mut self, _: &text::Undo, _: &mut Window, cx: &mut Context<Self>) {
        if self.fresh && !self.removed.is_empty() {
            cx.stop_propagation();
            self.bring_back(cx);
        }
    }

    /// Tab goes from the project's to all and back: the field keeps the keys.
    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming.is_some() {
            return;
        }
        let key = &event.keystroke;
        let does = RowKey::of(key).filter(|does| matches!(does, RowKey::Rename | RowKey::Menu));
        if key.key == "tab" && !key.modifiers.modified() && self.of.is_some() {
            cx.stop_propagation();
            return self.set_here(!self.here, cx);
        }
        let (Some(does), Some(at)) = (does, self.selected) else { return };
        cx.stop_propagation();
        match does {
            RowKey::Rename => self.rename(at, window, cx),
            _ => {
                let tile = self.marked_at.get();
                let place = tile.origin + gpui::point(px(AIR + 12.0), px(AIR + 12.0));
                let items = self.menu(at, window, cx);
                open_menu(window, cx, MenuFamily::Context, place, items);
            }
        }
    }

    // ---- what is done with one -----------------------------------------------------------------

    fn id_at(&self, at: usize) -> Option<String> {
        Some(self.shown.get(at)?.id.clone())
    }

    fn open(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        if let Some(id) = at.and_then(|at| self.id_at(at)) {
            cx.emit(CardEvent::Closed(Some(Goes::Opens(id))));
        }
    }

    fn remove(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(id) = self.id_at(at) else { return };
        if let Some(page) = store(cx).update(cx, |store, cx| store.remove(&id, cx)) {
            self.removed.push(page);
            self.fresh = true;
            cx.notify();
        }
    }

    /// The one removed last is there again.
    fn bring_back(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.removed.pop() else { return };
        let id = page.id.clone();
        store(cx).update(cx, |store, cx| store.put_back(page, cx));
        // The store says so once this is over; the mark goes to it then.
        self.load(cx);
        let at = self.place_of(&id);
        if at.is_some() {
            self.select(at, true, cx);
        }
    }

    fn keep(&mut self, id: &str, kept: bool, cx: &mut Context<Self>) {
        store(cx).update(cx, |store, cx| store.keep(id, kept, cx));
    }

    /// Its name becomes a field.
    fn rename(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.id_at(at) else { return };
        self.select(Some(at), true, cx);
        let name = visible_name(self.rows[self.shown[at].row].page.name());
        let field = cx.new(|cx| InlineEdit::new(&name, window, cx));
        let events = cx.subscribe_in(&field, window, move |this, _, event, window, cx| {
            let Some((id, field, _)) = this.renaming.take() else { return };
            // The keys go back only where nothing else took them.
            let had = field.focus_handle(cx).is_focused(window) || window.focused(cx).is_none();
            if had {
                window.focus(&this.input.focus_handle(cx), cx);
            }
            if let InlineEditEvent::Commit(to) = event
                && *to != name
            {
                store(cx).update(cx, |store, cx| store.rename(&id, to, cx));
            }
            cx.notify();
        });
        self.renaming = Some((id, field, events));
        cx.notify();
    }

    fn menu(&self, at: usize, _: &Window, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some(row) = self.shown.get(at).map(|shown| &self.rows[shown.row]) else {
            return Vec::new();
        };
        let (page, this) = (&row.page, cx.weak_entity());
        type Act = Box<dyn Fn(&mut PagesCard, &mut Window, &mut Context<PagesCard>)>;
        let item = |label: SharedString, icon: &'static [u8], act: Act| {
            let this = this.clone();
            let run = move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |card, cx| act(card, window, cx));
            };
            MenuItem::item(label, run).icon(icon)
        };
        let goes = |goes: Goes| -> Act {
            Box::new(move |_, _, cx| cx.emit(CardEvent::Closed(Some(goes.clone()))))
        };
        let file = store(cx).read(cx).path_of(&page.newest().file);
        let talk = page.conversation.as_deref();
        let ways = file.iter().flat_map(|file| page_rows::of(file, talk, cx).into_iter());
        let way = |row: &page_rows::PageRow| {
            let (way, file) = (row.way, file.clone().unwrap_or_default());
            let act: Act = match way {
                PageWay::Beside => goes(Goes::Opens(page.id.clone())),
                // The list stays: nothing opens.
                PageWay::Save(_) | PageWay::Copy => Box::new(move |card, window, cx| {
                    let take = |ws: &mut Workspace, cx: &mut Context<Workspace>| {
                        ws.open_page_way(ws.active, &file, way, window, cx)
                    };
                    let _ = card.ws.update(cx, take);
                }),
                way => goes(Goes::Way(file, way)),
            };
            item(row.label.into(), row.icon, act)
        };
        // Those of the list itself stand below, with its keys.
        let own = |row: &page_rows::PageRow| matches!(row.way, PageWay::Keep(_) | PageWay::All);
        let mut items = page_rows::menu(ways.filter(|row| !own(row)).collect(), way);
        if self.ws.upgrade().is_some_and(|ws| ws.read(cx).has_page_answer(page, cx)) {
            let to = goes(Goes::ToAnswer(page.id.clone()));
            items.insert(items.len().min(1), item("Go to the answer".into(), icons::CHAT, to));
        }
        let keep = page_rows::keep(page.kept);
        let (id, kept) = (page.id.clone(), page.kept);
        let of = page.id.clone();
        let place = move |card: &PagesCard| card.place_of(&of);
        let its = place.clone();
        items.extend([
            MenuItem::Separator,
            item(
                keep.label.into(),
                keep.icon,
                Box::new(move |card, _, cx| card.keep(&id, !kept, cx)),
            )
            .tip(keep.tip.unwrap_or_default()),
            item(
                "Rename\u{2026}".into(),
                icons::PENCIL,
                Box::new(move |card, window, cx| {
                    if let Some(at) = its(card) {
                        card.rename(at, window, cx);
                    }
                }),
            )
            .right("F2"),
            item(
                "Remove".into(),
                icons::TRASH,
                Box::new(move |card, _, cx| {
                    if let Some(at) = place(card) {
                        card.remove(at, cx);
                    }
                }),
            )
            .right("Del"),
        ]);
        items
    }

    // ---- how it looks --------------------------------------------------------------------------

    /// The rows of tiles in `range`.
    fn tile_rows(
        &mut self,
        range: Range<usize>,
        grid: Grid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let tiles = range.start * grid.columns..(range.end * grid.columns).min(self.shown.len());
        let file = |shown: &Shown| self.rows[shown.row].page.newest().file.clone();
        let files = self.shown.get(tiles).unwrap_or_default().iter().map(file).collect();
        self.tiles.update(cx, |tiles, cx| tiles.show(files, window, cx));
        let (query, now) = (self.query(cx), epoch_now_ms());
        let row = |row: usize, window: &mut Window, cx: &mut Context<Self>| {
            let from = row * grid.columns;
            let to = (from + grid.columns).min(self.shown.len());
            let tiles: Vec<_> =
                (from..to).map(|at| self.tile(at, grid, &query, now, window, cx)).collect();
            div().h(px(grid.row())).flex().gap(px(GAP)).children(tiles).into_any_element()
        };
        range.map(|at| row(at, window, cx)).collect()
    }

    fn tile(
        &self,
        at: usize,
        grid: Grid,
        query: &str,
        now: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = *chrome(cx);
        let shown = &self.shown[at];
        let row = &self.rows[shown.row];
        let page = &row.page;
        let marked = self.selected == Some(at);
        let words: Vec<&str> = query.split_whitespace().collect();
        let field = self.renaming.as_ref().filter(|(id, ..)| *id == page.id);
        let name = visible_name(page.name());
        let title = match field {
            Some((_, field, _)) => div().flex_1().child(field.clone()).into_any_element(),
            None => Tip::new(("page-tile-name", at), name.clone(), with_found(&name, &words, &t))
                .when_cut()
                .min_w(px(0.0))
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .into_any_element(),
        };
        let kept = page.kept.then(|| {
            let pin = icons::icon(icons::PINNED, 13.0).text_color(hsla(t.text_faint));
            Tip::new(("page-tile-kept", at), "Kept", pin).flex_none()
        });
        let head = div()
            .h(px(NAME))
            .mt(px(6.0))
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .child(title)
            .children(kept);
        div()
            .id(("page-tile", at))
            .debug_selector(move || format!("page-tile-{at}"))
            .relative()
            .flex_none()
            .w(px(grid.tile))
            .h(px(grid.row() - GAP))
            .p(px(AIR))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .when(marked, |d| d.bg(hsla(t.bg_active)))
            .cursor_pointer()
            .child(self.picture(at, &name, grid, marked, &t, window, cx))
            .child(head)
            .child(self.about(at, shown, row, now, &t))
            .when(marked, |d| {
                let place = self.marked_at.clone();
                d.child(canvas(move |at, _, _| place.set(at), |_, _, _, _| {}).absolute().inset_0())
            })
            .on_mouse_move(cx.listener(move |card, event: &MouseMoveEvent, _, cx| {
                let moved = card.pointer.replace(event.position) != Some(event.position);
                if moved && card.selected != Some(at) && card.renaming.is_none() {
                    card.navigated = true;
                    card.select(Some(at), false, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |card, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    card.select(Some(at), false, cx);
                    let items = card.menu(at, window, cx);
                    open_menu(window, cx, MenuFamily::Context, event.position, items);
                }),
            )
            .on_click(cx.listener(move |card, _: &ClickEvent, _, cx| {
                if card.renaming.is_none() {
                    card.open(Some(at), cx);
                }
            }))
            .into_any_element()
    }

    /// The top of its page, and over it what leads to the rest while it is marked.
    #[allow(clippy::too_many_arguments, reason = "one tile's parts")]
    fn picture(
        &self,
        at: usize,
        name: &str,
        grid: Grid,
        marked: bool,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (wide, high) = grid.picture();
        let file = &self.rows[self.shown[at].row].page.newest().file;
        let radius = tokens::RADIUS_XS;
        let inside = match self.tiles.read(cx).of(file) {
            Shows::Waits => {
                let sheet = icons::icon(icons::PAGES, 20.0).text_color(hsla(t.text_faint));
                let paper = div().size_full().flex().items_center().justify_center().child(sheet);
                // One that lies in the folder is there before that.
                let slow = motion::animation(cx, 700, Curve::LINEAR);
                let comes = move |el: Div, d: f32| el.opacity(0.6 * ((d - 0.4).max(0.0) / 0.6));
                let id = SharedString::from(format!("page-tile-waits-{file}"));
                Some(paper.with_animation(id, slow, comes).into_any_element())
            }
            Shows::Here(image, tall, came) => {
                let (opacity, moves) = faded(came, cx);
                if moves {
                    window.request_animation_frame();
                }
                let tall = (wide * tall).round();
                let whole = tall >= high - 1.0;
                let tall = if whole { high } else { tall.max(1.0) };
                let image = img(image)
                    .debug_selector(move || format!("page-tile-image-{at}"))
                    .w(px(wide))
                    .h(px(tall))
                    .object_fit(ObjectFit::Fill)
                    .rounded_t(trunkr_ui::rpx(radius - 1.0))
                    .when(whole, |d| d.rounded_b(trunkr_ui::rpx(radius - 1.0)))
                    .opacity(opacity);
                Some(image.into_any_element())
            }
            Shows::Bare => {
                let words = div()
                    .w_full()
                    .text_center()
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.text_dim))
                    .line_clamp(3)
                    .text_ellipsis()
                    .child(name.to_owned());
                let paper = div().size_full().px(px(tokens::SPACE_LG)).flex().items_center();
                Some(paper.child(words).into_any_element())
            }
        };
        let more = marked.then(|| {
            crate::workspace::row_button(("page-tile-more", at), icons::MORE, t)
                .debug_selector(move || format!("page-tile-more-{at}"))
                .absolute()
                .top(px(6.0))
                .right(px(6.0))
                .bg(hsla(t.bg_elev))
                .border_1()
                .border_color(hsla(t.border))
                .child(menu_anchor(Align::Right).inset(px(-1.0)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |card, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    let items = card.menu(at, window, cx);
                    open_dropdown(window, cx, MenuFamily::Floating, event.position(), items);
                }))
        });
        div()
            .relative()
            .w(px(wide + 2.0))
            .h(px(high + 2.0))
            .overflow_hidden()
            .rounded(trunkr_ui::rpx(radius))
            .border_1()
            .border_color(hsla(t.border))
            .bg(hsla(t.bg))
            .children(inside)
            .children(more)
            .into_any_element()
    }

    /// Under its name: whose it is and from when, or the words that were looked for.
    fn about(&self, at: usize, shown: &Shown, row: &Row, now: u64, t: &ChromeTheme) -> AnyElement {
        let page = &row.page;
        let line = div()
            .h(px(LINE))
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint));
        if let Some((said, range)) = &shown.said {
            let look = HighlightStyle {
                color: Some(hsla(t.text)),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..HighlightStyle::default()
            };
            let marks = (!range.is_empty()).then(|| (range.clone(), look));
            let said = StyledText::new(said.clone()).with_highlights(marks);
            let words = div().flex_1().min_w(px(0.0)).overflow_hidden().whitespace_nowrap();
            return line.child(words.text_ellipsis().child(said)).into_any_element();
        }
        let agent = find(&page.agent);
        let mark = agent.map(|def| icons::agent_mark(def.id, 12.0, icons::agent_colour(def.id, t)));
        let project = row.project.as_ref().filter(|_| !self.here).map(|(_, name)| name.clone());
        let versions = match page.versions().len() {
            1 => None,
            n => Some(format!("{n} versions")),
        };
        let parts = [project, age(page.newest().at, now), versions];
        let parts = parts.into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ");
        let mark = mark.map(|mark| {
            let name = agent.map_or("", |def| def.name);
            Tip::new(("page-tile-agent", at), name, mark).flex_none()
        });
        line.children(mark).child(cut_text(("page-tile-about", at), parts)).into_any_element()
    }

    /// What stands where the tiles do while there are none.
    fn nothing(&self, typed: bool, t: &ChromeTheme, cx: &App) -> AnyElement {
        let quiet = |says: &'static str| {
            let line = div()
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child(motion::spinner("pages-spin", 13.0, hsla(t.text_faint), cx))
                .child(says);
            // What is there within a moment needs no word before it.
            let slow = motion::animation(cx, 400, Curve::new(1.0, 0.0, 1.0, 0.0));
            line.with_animation(says, slow, |el, d| el.opacity(d)).into_any_element()
        };
        let empty = |says: String, more: Option<&'static str>| {
            div()
                .debug_selector(|| "pages-empty".into())
                .max_w_full()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(tokens::SPACE_XS))
                .child(
                    cut_text("pages-none", says)
                        .max_w_full()
                        .text_size(px(tokens::UI_FONT_MD))
                        .text_color(hsla(t.text_dim)),
                )
                .children(more.map(|more| {
                    div()
                        .text_center()
                        .text_size(px(tokens::UI_FONT_SM))
                        .text_color(hsla(t.text_faint))
                        .child(more)
                }))
                .into_any_element()
        };
        let inside = match () {
            _ if self.looking.is_some() => quiet("Looking in the pages\u{2026}"),
            _ if typed => empty("No page has that".into(), None),
            _ => {
                let of = self.of.as_ref().filter(|_| self.here && !self.rows.is_empty());
                let says = match of {
                    Some(of) => format!("No pages in {} yet", of.name),
                    None => "No pages yet".to_owned(),
                };
                empty(says, Some(if are_on(cx) { ASK_FOR_ONE } else { ARE_OFF }))
            }
        };
        div()
            .size_full()
            .px(px(tokens::SPACE_XL))
            .pb(px(tokens::SPACE_XL))
            .flex()
            .items_center()
            .justify_center()
            .child(inside)
            .into_any_element()
    }

    /// The tiles as they stand before anybody knows what is in them.
    fn quiet_tiles(&self, grid: Grid, t: &ChromeTheme, cx: &App) -> AnyElement {
        let (wide, high) = grid.picture();
        let tile = |_| {
            let paper = div()
                .w(px(wide + 2.0))
                .h(px(high + 2.0))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS));
            div().w(px(grid.tile)).p(px(AIR)).child(paper.bg(hsla(t.bg)))
        };
        let row = div().flex().gap(px(GAP)).children((0..grid.columns).map(tile));
        motion::fade_in(row, "pages-quiet", cx).into_any_element()
    }

    /// The line under the tiles with the way back.
    fn removed_line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let last = self.removed.last()?;
        let t = *chrome(cx);
        let words = format!("Removed \u{201c}{}\u{201d}", visible_name(last.name()));
        let undo = Button::new("pages-undo", "Undo").size(Size::Compact).on_press(cx.listener(
            |this, _, window, cx| {
                // The button goes, and would take the keys along.
                window.focus(&this.input.focus_handle(cx), cx);
                this.bring_back(cx);
            },
        ));
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .mt(px(tokens::SPACE_SM))
                .pl(px(AIR))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child(cut_text("pages-removed", words).flex_1())
                .child(undo)
                .into_any_element(),
        )
    }
}

impl Render for PagesCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let focused = self.input.read(cx).is_focused(window);
        let pad = tokens::SPACE_MD;
        let (wide, inner) = room(window);
        let most = (f32::from(window.viewport_size().height) - 112.0).min(TALL);
        // Its border, the air round it, and the field.
        let over = 2.0 * pad + 2.0 + FIELD + pad;
        let foot = if self.removed.is_empty() { 0.0 } else { 38.0 };
        let grid = Grid::new(inner);
        self.columns = grid.columns;
        // As high as all there is needs, whatever of it is looked for: it does not jump under what is
        // typed.
        let all = self.within().count();
        let tall = grid.high(all).max(grid.row()).min(most - over - foot) + over + foot;
        let now = mono_ms();
        let height = self.height.get_or_insert(Tween::at(tall, Curve::EASE_OUT));
        height.retarget(tall, now, motion::ms(cx, GROWS));
        let tall = height.value(now);
        if height.moving(now) {
            window.request_animation_frame();
        }
        let typed = !self.query(cx).is_empty();
        let tiles = match () {
            _ if !self.read && !self.slow => None,
            _ if !self.read => Some(self.quiet_tiles(grid, &t, cx)),
            _ if self.shown.is_empty() => Some(self.nothing(typed, &t, cx)),
            _ => {
                let this = cx.entity();
                let rows = move |range, window: &mut Window, cx: &mut App| {
                    this.update(cx, |card, cx| card.tile_rows(range, grid, window, cx))
                };
                let count = grid.rows(self.shown.len());
                Some(UniformScroll::new("pages-list", &self.scroll, count, rows).into_any_element())
            }
        };
        // Without a page there is nothing to choose.
        let any = !self.read || !self.rows.is_empty();
        let scope = self.of.as_ref().filter(|_| any).map(|of| {
            let card = cx.weak_entity();
            let cut = of.name.chars().count() > LONG_NAME;
            let short = || of.name.chars().take(LONG_NAME - 1).chain(['\u{2026}']).collect();
            let name = if cut { short() } else { of.name.clone() };
            let names = [(name, self.here), ("All projects".to_owned(), !self.here)];
            let scope = segmented("pages-of", &names, &t, move |i, window, cx| {
                let _ = card.update(cx, |card, cx| {
                    card.set_here(i == 0, cx);
                    window.focus(&card.input.focus_handle(cx), cx);
                });
            });
            match cut {
                true => Tip::new("pages-of-whole", of.name.clone(), scope).into_any_element(),
                false => scope.into_any_element(),
            }
        });
        let head = div()
            .flex_none()
            .h(px(FIELD))
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .child(field_box(&self.input, focused, &t).flex_1().min_w(px(0.0)))
            .children(scope.map(|scope| div().flex_none().child(scope)));
        // While a page gets a name its field has the keys for itself.
        let context = if self.renaming.is_some() { "PageName" } else { "Picker" };
        let card = div()
            .id("pages")
            .debug_selector(|| "pages".into())
            .key_context(context)
            .capture_key_down(cx.listener(Self::key))
            .when(self.renaming.is_none(), |d| {
                d.capture_action(cx.listener(Self::left))
                    .capture_action(cx.listener(Self::right))
                    .capture_action(cx.listener(Self::delete))
                    .capture_action(cx.listener(Self::undo))
            })
            .on_action(cx.listener(|card, _: &SelectUp, _, cx| {
                card.step(-(card.columns as isize), cx);
            }))
            .on_action(cx.listener(|card, _: &SelectDown, _, cx| {
                card.step(card.columns as isize, cx);
            }))
            .on_action(cx.listener(|card, _: &PageUp, _, cx| card.step(-card.page(), cx)))
            .on_action(cx.listener(|card, _: &PageDown, _, cx| card.step(card.page(), cx)))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(CardEvent::Closed(None))))
            .on_mouse_down_out(cx.listener(|_, _: &MouseDownEvent, window, cx| {
                // The press may be on a tile's menu, which lies over the card.
                let host = OverlayHost::for_window(window, cx);
                if !host.is_some_and(|host| host.read(cx).menu_open()) {
                    cx.emit(CardEvent::Closed(None));
                }
            }))
            .child(head)
            // Its bar stands in the air at the card's edge.
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .mt(px(pad))
                    .mr(px(-GUTTER))
                    .overflow_hidden()
                    .children(tiles),
            )
            .children(self.removed_line(cx));
        place_wide_card(card, "pages-in", (wide, tall), cx)
    }
}

/// How wide the card is in `window`, and how much of it is for the tiles.
fn room(window: &Window) -> (f32, f32) {
    let wide = (f32::from(window.viewport_size().width) - 40.0).min(WIDE);
    (wide, wide - 2.0 * tokens::SPACE_MD - 2.0)
}

/// The words of the page in `file`. Reads the disk.
fn words_of(file: Option<PathBuf>) -> Arc<str> {
    let read = || {
        let file = file?;
        let small = std::fs::metadata(&file).is_ok_and(|meta| meta.len() <= MAX_PAGE);
        let text = small.then(|| std::fs::read_to_string(&file).ok()).flatten()?;
        Some(page::words(page::parts_of(&text)?.1))
    };
    read().unwrap_or_default().into()
}

/// Where `query` (lower case) is said in `words`: as it is, else each word of it somewhere.
fn found_in(words: &str, query: &str) -> Option<Said> {
    let found = trail::around(words, query).or_else(|| {
        let low = words.to_lowercase();
        let mut each = query.split_whitespace();
        let first = each.clone().next()?;
        each.all(|word| low.contains(word)).then(|| trail::around(words, first))?
    });
    found.map(|(said, at)| near(&said, at))
}

/// `said` from a word or two before `at` on: the line under a tile is short, and has to show it.
fn near(said: &str, at: Range<usize>) -> Said {
    let before = said[..at.start].char_indices().rev().take(NEAR);
    let blank = before.filter(|(_, c)| *c == ' ').last().map(|(blank, _)| blank);
    let far = said[..at.start].chars().count() > NEAR;
    let Some(from) = far.then(|| blank.map_or(at.start, |blank| blank + 1)) else {
        return (said.to_owned(), at);
    };
    let dots = '\u{2026}';
    let moved = |at: usize| at - from + dots.len_utf8();
    (format!("{dots}{}", &said[from..]), moved(at.start)..moved(at.end))
}

#[cfg(test)]
impl PagesCard {
    /// The names listed now.
    pub(super) fn names(&self) -> Vec<String> {
        let name = |shown: &Shown| visible_name(self.rows[shown.row].page.name());
        self.shown.iter().map(name).collect()
    }

    /// The words that stand under those that say what was typed.
    pub(super) fn said(&self) -> Vec<String> {
        self.shown.iter().filter_map(|shown| Some(shown.said.as_ref()?.0.clone())).collect()
    }

    pub(super) fn marked(&self) -> Option<usize> {
        self.selected
    }

    pub(super) fn looks(&self) -> bool {
        self.looking.is_some()
    }
}
