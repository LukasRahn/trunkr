//! The list of earlier conversations: a field over their titles, the newest first, and beside it what
//! was said last in the marked one. They are read off the UI's thread, a few at a time, and what was
//! read once is kept for the next time. What is typed is looked for in the titles at once, and where
//! the user pauses in everything that was said.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gpui::{
    AnimationExt as _, AnyElement, App, AsyncApp, Context, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, Global, HighlightStyle, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Point, ScrollHandle, ScrollStrategy, StyledText, Subscription, Task,
    UniformListScrollHandle, WeakEntity, WeakFocusHandle, Window, div, prelude::*, px,
};
use trunkr_chat::{page, when};
use trunkr_core::agents::find;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::home::age;
use trunkr_core::own_login::OWN_LOGIN;
use trunkr_core::sftp::visible_name;
use trunkr_pulse::agent_session::Thread;
use trunkr_pulse::earlier::{
    Home, Known, Log, Needle, Said, Talk, last_words, logs, mentions, read,
};
use trunkr_ui::motion::{self, Curve};
use trunkr_ui::{
    Button, Pressed, ScrollArea, Size, TextFieldEvent, TextInput, UniformScroll, chrome, cut_text,
    hsla, segmented,
};

use super::{Of, Where, Workspace};
use crate::chat_pane::Words;
use crate::icons;
use crate::picker::{Dismiss, PageDown, PageUp, SelectDown, SelectUp, field_box, place_wide_card};

/// The card's size at most, and that of its list; without room for both the list has it alone.
const WIDE: f32 = 940.0;
const TALL: f32 = 580.0;
const LIST: f32 = 392.0;
const BOTH: f32 = 720.0;
const ROW: f32 = 50.0;
/// How many conversations are read at a time, and how many at all.
const PIECE: usize = 32;
const MOST: usize = 4000;
/// What is typed is looked for in all that was said once the user paused that long.
const PAUSE: Duration = Duration::from_millis(280);
/// How much is looked through at a time, how much at all, and how many finds are enough.
const LOOK_PIECE: u64 = 48 * 1024 * 1024;
const LOOK_MOST: u64 = 6 * 1024 * 1024 * 1024;
const FINDS: usize = 60;
/// How long the mark rests on one until that one's last words are read.
const REST: Duration = Duration::from_millis(40);
/// PageUp and PageDown.
const PAGE: isize = 8;

pub(crate) enum ListEvent {
    /// The list is done, with the conversation that is to go on.
    Closed(Option<(Talk, Where)>),
}

/// What was read of the conversations in this run.
#[derive(Clone, Default)]
struct Store(Arc<Mutex<Known>>);

impl Global for Store {}

impl Store {
    /// What the conversations in `logs` are about, and whether the folder of each is there.
    fn read(&self, logs: &[Log]) -> Vec<(Talk, bool)> {
        let of = |log: &Log| {
            let known = self.0.lock().unwrap_or_else(PoisonError::into_inner).get(log);
            let talk = known.unwrap_or_else(|| {
                let talk = read(log);
                let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                known.put(log.clone(), talk.clone());
                talk
            })?;
            let there = Path::new(&talk.folder).is_dir();
            Some((talk, there))
        };
        logs.iter().filter_map(of).collect()
    }
}

/// Reads the conversations of `homes` a few at a time, the newest first and at most `most`, and hands
/// them on, until who takes them is gone: then it says `false`. `near`: as [`logs`] has it.
pub(crate) async fn read_all(
    homes: Vec<Home>,
    near: Option<Vec<String>>,
    most: usize,
    cx: &mut AsyncApp,
    mut take: impl FnMut(Vec<(Talk, bool)>, &mut AsyncApp) -> bool,
) -> bool {
    let store = cx.update(|cx| cx.default_global::<Store>().clone());
    let all = cx.background_spawn(async move { logs(&homes, near.as_deref()) }).await;
    for piece in all.chunks(PIECE).take(most.div_ceil(PIECE)) {
        let (piece, store) = (piece.to_vec(), store.clone());
        let read = cx.background_spawn(async move { store.read(&piece) }).await;
        if !take(read, cx) {
            return false;
        }
    }
    true
}

/// A conversation in the list.
struct Row {
    talk: Talk,
    at: Where,
    /// Where it was and under which account.
    names: String,
    /// All that is looked through at once, in lower case.
    hay: String,
}

/// One that is shown: its place in the list of all, and where in it was said what is looked for.
struct Shown {
    row: usize,
    said: Option<String>,
}

pub(crate) struct EarlierList {
    ws: WeakEntity<Workspace>,
    input: Entity<TextInput>,
    homes: Vec<Home>,
    of: Option<Of>,
    /// Only those of [`Self::of`].
    here: bool,
    rows: Vec<Row>,
    shown: Vec<Shown>,
    selected: Option<usize>,
    /// Reads them, or looks for what was typed in them.
    reading: Option<Task<()>>,
    looking: Option<Task<()>>,
    words: HashMap<PathBuf, Words>,
    words_come: Option<Task<()>>,
    scroll: UniformListScrollHandle,
    words_scroll: ScrollHandle,
    /// Where the pointer was seen last: a row that comes under a resting one is not marked.
    pointer: Option<Point<Pixels>>,
    /// Where the focus was before the list took it.
    restore: Option<WeakFocusHandle>,
    _events: Subscription,
}

impl EventEmitter<ListEvent> for EarlierList {}

impl EarlierList {
    pub(super) fn new(
        ws: WeakEntity<Workspace>,
        homes: Vec<Home>,
        of: Option<Of>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(false, text, cx);
            input.set_placeholder("Search conversations\u{2026}".into(), cx);
            input
        });
        let restore = window.focused(cx).map(|h| h.downgrade());
        window.focus(&input.focus_handle(cx), cx);
        let events = cx.subscribe_in(&input, window, Self::input_event);
        let mut list = EarlierList {
            ws,
            input,
            homes,
            // What is looked for already is so in all of them.
            here: of.is_some() && text.is_empty(),
            of,
            rows: Vec::new(),
            shown: Vec::new(),
            selected: None,
            reading: None,
            looking: None,
            words: HashMap::new(),
            words_come: None,
            scroll: UniformListScrollHandle::new(),
            words_scroll: ScrollHandle::new(),
            pointer: None,
            restore,
            _events: events,
        };
        list.load(cx);
        list
    }

    pub(in crate::workspace) fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).is_focused(window)
    }

    pub(in crate::workspace) fn focus_before(&self) -> Option<FocusHandle> {
        self.restore.as_ref().and_then(|h| h.upgrade())
    }

    /// Reads them anew, the newest first: what shows meanwhile goes only once the first are there.
    fn load(&mut self, cx: &mut Context<Self>) {
        self.looking = None;
        let near = self.of.as_ref().filter(|_| self.here).map(|of| of.folders.clone());
        let homes = self.homes.clone();
        self.reading = Some(cx.spawn(async move |this, cx| {
            let mut first = true;
            let take = |read, cx: &mut AsyncApp| {
                let is_first = std::mem::take(&mut first);
                this.update(cx, |list, cx| list.take(read, is_first, cx)).is_ok()
            };
            if !read_all(homes, near, MOST, cx, take).await {
                return;
            }
            let _ = this.update(cx, |list, cx| {
                if first {
                    list.take(Vec::new(), true, cx);
                }
                list.reading = None;
                list.look_in_all(cx);
                cx.notify();
            });
        }));
    }

    fn take(&mut self, read: Vec<(Talk, bool)>, first: bool, cx: &mut Context<Self>) {
        if first {
            self.rows.clear();
            (self.shown, self.selected) = (Vec::new(), None);
        }
        let Some(ws) = self.ws.upgrade() else { return };
        let ws = ws.read(cx);
        let only = self.of.as_ref().filter(|_| self.here).map(|of| of.id.as_str());
        let rows = read.into_iter().filter_map(|(talk, there)| {
            let at = ws.where_is(&talk.folder, there);
            let project = at.project.as_ref().map(|(id, _)| id.as_str());
            if only.is_some_and(|only| project != Some(only)) {
                return None;
            }
            Some(Row::new(talk, at, only.is_none(), ws))
        });
        self.rows.extend(rows.collect::<Vec<_>>());
        self.filter(false, cx);
    }

    fn query(&self, cx: &App) -> String {
        self.input.read(cx).text().trim().to_lowercase()
    }

    /// What the field says is shown. `typed`: it says something else now, so the mark is on the first.
    fn filter(&mut self, typed: bool, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let words: Vec<&str> = query.split_whitespace().collect();
        let marked = self.marked().map(|row| row.talk.log.thread.clone());
        let fits = |row: &Row| words.iter().all(|word| row.hay.contains(word));
        let all = self.rows.iter().enumerate().filter(|(_, row)| fits(row));
        self.shown = all.map(|(row, _)| Shown { row, said: None }).collect();
        let was = marked.filter(|_| !typed).and_then(|thread| {
            let is = |shown: &Shown| self.rows[shown.row].talk.log.thread == thread;
            self.shown.iter().position(is)
        });
        let to = was.or((!self.shown.is_empty()).then_some(0));
        if typed || to != self.selected {
            self.select(to, was.is_none(), cx);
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
                self.filter(true, cx);
                self.look_in_all(cx);
            }
            TextFieldEvent::Submit => self.choose(self.selected, cx),
        }
    }

    /// Looks for what the field says in all that was said, the newest conversations first. What is
    /// found stands under those whose title says it.
    fn look_in_all(&mut self, cx: &mut Context<Self>) {
        self.looking = None;
        let Some(needle) = Needle::new(&self.query(cx)).filter(|_| self.reading.is_none()) else {
            return;
        };
        let known: Vec<usize> = self.shown.iter().map(|shown| shown.row).collect();
        let others = (0..self.rows.len()).filter(|row| !known.contains(row));
        let mut others: Vec<(usize, Log)> =
            others.map(|row| (row, self.rows[row].talk.log.clone())).collect();
        others.reverse();
        self.looking = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let (mut looked, mut found) = (0, 0);
            while looked < LOOK_MOST && found < FINDS && !others.is_empty() {
                let (mut piece, mut size) = (Vec::new(), 0);
                while size < LOOK_PIECE
                    && let Some((row, log)) = others.pop()
                {
                    size += log.size();
                    piece.push((row, log));
                }
                looked += size;
                let needle = needle.clone();
                let hits = cx.background_spawn(async move {
                    let hit = |(row, log): (usize, Log)| {
                        Some(Shown { row, said: Some(mentions(&log, &needle)?) })
                    };
                    piece.into_iter().filter_map(hit).collect::<Vec<_>>()
                });
                let hits = hits.await;
                found += hits.len();
                let went_on = this.update(cx, |list, cx| {
                    if hits.is_empty() {
                        return;
                    }
                    list.shown.extend(hits);
                    if list.selected.is_none() {
                        list.select(Some(0), true, cx);
                    }
                    cx.notify();
                });
                if went_on.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |list, cx| {
                list.looking = None;
                cx.notify();
            });
        }));
    }

    fn marked(&self) -> Option<&Row> {
        self.rows.get(self.shown.get(self.selected?)?.row)
    }

    /// Marks the one at `at` and reads its last words. `scroll`: it is to be seen.
    fn select(&mut self, at: Option<usize>, scroll: bool, cx: &mut Context<Self>) {
        self.selected = at;
        cx.notify();
        if let Some(at) = at.filter(|_| scroll) {
            self.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        }
        self.words_scroll = ScrollHandle::new();
        let Some(log) = self.marked().map(|row| row.talk.log.clone()) else { return };
        if self.words.contains_key(&log.file) {
            return;
        }
        self.words_come = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let file = log.file.clone();
            let said = cx.background_spawn(async move { last_words(log.thread.agent, &log.file) });
            let said = said.await.unwrap_or_default();
            let _ = this.update(cx, |list, cx| {
                // An answer's page by its title: it is not drawn here.
                let shown = |said: &Said| match said.mine {
                    true => said.text.clone(),
                    false => page::without(&said.text).into_owned(),
                };
                let said: Vec<_> = said.iter().map(|said| (said.mine, shown(said))).collect();
                let said = said.iter().map(|(mine, text)| (*mine, text.as_str()));
                list.words.insert(file, Words::new(said));
                cx.notify();
            });
        }));
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.shown.len() as isize - 1;
        if last >= 0 {
            let at = self.selected.map_or(0, |at| at as isize + by).clamp(0, last);
            self.select(Some(at as usize), true, cx);
        }
    }

    fn choose(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        let Some(shown) = at.and_then(|at| self.shown.get(at)) else { return };
        let row = &self.rows[shown.row];
        cx.emit(ListEvent::Closed(Some((row.talk.clone(), row.at.clone()))));
    }

    fn set_here(&mut self, here: bool, cx: &mut Context<Self>) {
        if self.here != here && self.of.is_some() {
            self.here = here;
            self.load(cx);
            cx.notify();
        }
    }

    /// Tab goes from the project's to all and back: the field keeps the keys.
    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let alone = !key.modifiers.control && !key.modifiers.alt && !key.modifiers.platform;
        if key.key == "tab" && alone && self.of.is_some() {
            cx.stop_propagation();
            self.set_here(!self.here, cx);
        }
    }
}

/// Where `talk` was and under which account, with its project where they are listed of `all`.
pub(super) fn names(talk: &Talk, at: &Where, all: bool, ws: &Workspace) -> String {
    let account = talk.log.account.as_deref();
    let several = !ws.launcher.accounts(talk.log.thread.agent.name()).is_empty();
    let account =
        several.then(|| account.and_then(|id| ws.launcher.account_name(id)).unwrap_or(OWN_LOGIN));
    let project = at.project.as_ref().map(|(_, name)| name.clone());
    let place = match (&project, &at.checkout) {
        (None, _) => Some(ws.shown_folder(&talk.folder)),
        (Some(_), Some(checkout)) => Some(checkout.clone()),
        // In the project's own folder: the branch it had then.
        (Some(_), None) => talk.branch.as_deref().map(visible_name),
    };
    let names = [project.filter(|_| all), place, account.map(str::to_owned)];
    names.into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ")
}

impl Row {
    fn new(talk: Talk, at: Where, all: bool, ws: &Workspace) -> Row {
        let agent = talk.log.thread.agent.name();
        let names = names(&talk, &at, all, ws);
        let name = find(agent).map_or("", |def| def.name);
        let branch = talk.branch.as_deref().unwrap_or_default();
        let hay = [&talk.title, &talk.asked, &names, name, branch].map(|part| part.to_lowercase());
        Row { hay: hay.join("\n"), talk, at, names }
    }

    fn thread(&self) -> &Thread {
        &self.talk.log.thread
    }
}

/// `text` with every one of `words` (lower case) in it brought out.
pub(crate) fn with_found(text: &str, words: &[&str], t: &ChromeTheme) -> StyledText {
    let lower = text.to_lowercase();
    let mut found: Vec<_> = Vec::new();
    // Only where lower case keeps the bytes in place.
    if lower.len() == text.len() {
        for word in words {
            found.extend(lower.match_indices(word).map(|(at, _)| at..at + word.len()));
        }
    }
    found.sort_by_key(|range| (range.start, range.end));
    let mut from = 0;
    found.retain(|range| {
        let free = range.start >= from && text.get(range.clone()).is_some();
        from = if free { range.end } else { from };
        free
    });
    let look = HighlightStyle {
        color: Some(hsla(t.text)),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..HighlightStyle::default()
    };
    StyledText::new(text.to_owned()).with_highlights(found.into_iter().map(|range| (range, look)))
}

impl EarlierList {
    fn row(&self, at: usize, query: &str, now: u64, this: &Entity<Self>, cx: &App) -> AnyElement {
        let t = chrome(cx);
        let Some(shown) = self.shown.get(at) else { return div().into_any_element() };
        let row = &self.rows[shown.row];
        let ws = self.ws.upgrade();
        let open = ws.as_ref().and_then(|ws| ws.read(cx).pane_in_talk(row.thread()));
        let lead = find(row.thread().agent.name()).map(|def| icons::agent_lead(def.id)(t));
        let words: Vec<&str> = query.split_whitespace().collect();
        let small = |text: String| {
            let line = div().flex_1().min_w(px(0.0)).overflow_hidden().whitespace_nowrap();
            line.text_ellipsis().text_color(hsla(t.text_faint)).child(match &shown.said {
                Some(said) => with_found(said, &[query], t),
                None => with_found(&text, &words, t),
            })
        };
        let faint = |text: String| div().flex_none().text_color(hsla(t.text_faint)).child(text);
        let names = match row.at.gone {
            true => format!("{} \u{b7} folder is gone", row.names),
            false => row.names.clone(),
        };
        let (enter, over) = (this.clone(), this.clone());
        div()
            .id(("earlier", at))
            .debug_selector(move || format!("earlier-{at}"))
            .h(px(ROW))
            .w_full()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(10.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .when(self.selected == Some(at), |d| d.bg(hsla(t.bg_active)))
            .children(lead.map(|lead| div().flex_none().child(lead)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(tokens::SPACE_SM))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(tokens::UI_FONT_SM))
                                    .text_color(hsla(if row.at.folder.is_some() {
                                        t.text
                                    } else {
                                        t.text_dim
                                    }))
                                    .child(row.talk.title.clone()),
                            )
                            .children(age(row.talk.at, now).map(faint)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(tokens::SPACE_SM))
                            .child(small(names))
                            .children(open.map(|_| {
                                div().flex_none().text_color(hsla(t.text_dim)).child("Open")
                            })),
                    )
                    .text_size(px(tokens::UI_FONT_XS)),
            )
            .on_mouse_move(move |event: &MouseMoveEvent, _, cx| {
                over.update(cx, |list, cx| {
                    let moved = list.pointer.replace(event.position) != Some(event.position);
                    if moved && list.selected != Some(at) {
                        list.select(Some(at), false, cx);
                    }
                });
            })
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                enter.update(cx, |list, cx| list.choose(Some(at), cx));
            })
            .into_any_element()
    }

    /// What was said last in the marked one, and all that its row has no room for.
    fn render_words(&self, room: f32, t: &ChromeTheme, cx: &App) -> Option<AnyElement> {
        let row = self.marked()?;
        let def = find(row.thread().agent.name())?;
        let when = [when::day_line(row.talk.at, epoch_now_ms()), when::clock(row.talk.at)];
        let when = when.into_iter().flatten().collect::<Vec<_>>().join(", ");
        let about = [def.name.to_owned(), row.names.clone(), when];
        let about: Vec<_> = about.into_iter().filter(|part| !part.is_empty()).collect();
        let head = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .pb(px(tokens::SPACE_MD))
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_MD))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.text))
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(row.talk.title.clone()),
            )
            .child(
                cut_text("earlier-about", about.join(" \u{b7} "))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint)),
            );
        let words = self.words.get(&row.talk.log.file).map(|words| {
            // As wide as the place is, less the bar's.
            let drawn = match words.is_empty() {
                false => words.draw(tokens::UI_FONT_SM, room - trunkr_ui::GUTTER, cx),
                true => div().text_color(hsla(t.text_faint)).child("Nothing was said"),
            };
            let id = format!("earlier-words-{}", row.thread().id);
            motion::fade_in(drawn, gpui::SharedString::from(id), cx)
        });
        let scroll = ScrollArea::new("earlier-words", &self.words_scroll).children(words);
        let gone = row.at.gone.then(|| {
            let into = row.at.folder.as_ref().and(row.at.project.as_ref());
            let says = match into {
                Some((_, project)) => format!("Its folder is gone. It goes on in {project}"),
                None => "Its folder is gone".to_owned(),
            };
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .pt(px(tokens::SPACE_MD))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .child(icons::icon(icons::FOLDER, 14.0).flex_none().text_color(hsla(t.text_dim)))
                .child(cut_text("earlier-gone", says))
        });
        let all = div().size_full().flex().flex_col().child(head);
        let all = all.child(div().flex_1().min_h(px(0.0)).child(scroll)).children(gone);
        Some(all.into_any_element())
    }

    /// What stands where the list does while it has nothing. Of one project it says so: what is looked
    /// for may be in another one, or in none.
    fn render_nothing(
        &self,
        typed: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.shown.is_empty() {
            return None;
        }
        let busy = self.reading.is_some() || self.looking.is_some();
        if let Some(of) = self.of.as_ref().filter(|_| self.here && !busy) {
            let says = match typed {
                true => format!("Nothing found in {}", of.name),
                false => format!("No conversations in {} yet", of.name),
            };
            let wider = Button::new("earlier-look-in-all", "Look in all projects")
                .size(Size::Compact)
                .on_press(cx.listener(|list, _: &Pressed, window, cx| {
                    list.set_here(false, cx);
                    window.focus(&list.input.focus_handle(cx), cx);
                }));
            let line = cut_text("earlier-nothing", says)
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint));
            let nothing = div().flex().flex_col().items_start().gap(px(tokens::SPACE_SM));
            return Some(nothing.p(px(10.0)).child(line).child(wider).into_any_element());
        }
        let says = match () {
            _ if self.reading.is_some() => "Reading\u{2026}",
            _ if busy => "Looking in what was said\u{2026}",
            _ if typed => "Nothing found",
            _ => "No conversations yet",
        };
        let line = div()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .p(px(10.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_faint))
            .when(busy, |d| d.child(motion::spinner("earlier-spin", 13.0, hsla(t.text_faint), cx)))
            .child(says);
        // What is there within a moment needs no word before it.
        let slow = motion::animation(cx, 400, Curve::new(1.0, 0.0, 1.0, 0.0));
        Some(match busy {
            true => line
                .with_animation(gpui::SharedString::from(says), slow, |el, d| el.opacity(d))
                .into_any_element(),
            false => line.into_any_element(),
        })
    }
}

impl Render for EarlierList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let focused = self.input.read(cx).is_focused(window);
        let view = window.viewport_size();
        let wide = (f32::from(view.width) - 40.0).min(WIDE);
        let tall = (f32::from(view.height) - 112.0).min(TALL);
        let both = wide >= BOTH;
        let wide = if both { wide } else { wide.min(560.0) };
        let (query, now) = (self.query(cx), epoch_now_ms());
        let this = cx.entity();
        let rows = UniformScroll::new("earlier-list", &self.scroll, self.shown.len(), {
            let query = query.clone();
            move |range, _, cx| {
                let list = this.read(cx);
                range.map(|at| list.row(at, &query, now, &this, cx)).collect()
            }
        });
        let more = (self.looking.is_some() && !self.shown.is_empty()).then(|| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .px(px(10.0))
                .pt(px(tokens::SPACE_SM))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(motion::spinner("earlier-looks", 12.0, hsla(t.text_faint), cx))
                .child("Looking in what was said\u{2026}")
        });
        let nothing = self.render_nothing(!query.is_empty(), &t, cx);
        let list = div()
            .flex()
            .flex_col()
            .h_full()
            .map(|d| if both { d.flex_none().w(px(LIST)) } else { d.w_full() })
            .map(|d| match nothing {
                Some(nothing) => d.child(nothing),
                None => d.child(div().flex_1().min_h(px(0.0)).child(rows)),
            })
            .children(more);
        let pad = tokens::SPACE_MD;
        let room = wide - LIST - 2.0 * pad - 2.0 * tokens::SPACE_LG - 3.0;
        let words = both.then(|| {
            div()
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .ml(px(tokens::SPACE_SM))
                .pl(px(tokens::SPACE_LG))
                .pt(px(tokens::SPACE_XS))
                .border_l_1()
                .border_color(hsla(t.border))
                .children(self.render_words(room, &t, cx))
        });
        let scope = self.of.as_ref().map(|of| {
            let list = cx.weak_entity();
            let names = [(of.name.clone(), self.here), ("All projects".to_owned(), !self.here)];
            segmented("earlier-of", &names, &t, move |i, window, cx| {
                let _ = list.update(cx, |list, cx| {
                    list.set_here(i == 0, cx);
                    window.focus(&list.input.focus_handle(cx), cx);
                });
            })
        });
        let head = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .child(field_box(&self.input, focused, &t).flex_1().min_w(px(0.0)))
            .children(scope.map(|scope| div().flex_none().max_w(px(wide * 0.45)).child(scope)));
        let card = div()
            .id("earlier")
            .key_context("Picker")
            .capture_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.step(-PAGE, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.step(PAGE, cx)))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(ListEvent::Closed(None))))
            .on_mouse_down_out(cx.listener(|_, _: &MouseDownEvent, _, cx| {
                cx.emit(ListEvent::Closed(None));
            }))
            .child(head)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .mt(px(tokens::SPACE_MD))
                    .child(list)
                    .children(words),
            );
        place_wide_card(card, "earlier-in", (wide, tall), cx)
    }
}

#[cfg(test)]
impl EarlierList {
    /// The titles listed now, and what stands under each.
    pub(super) fn lines(&self) -> Vec<(String, String)> {
        let line = |shown: &Shown| {
            let row = &self.rows[shown.row];
            (row.talk.title.clone(), shown.said.clone().unwrap_or(row.names.clone()))
        };
        self.shown.iter().map(line).collect()
    }

    /// Whether the one called `title` is said to be without its folder.
    pub(super) fn says_gone(&self, title: &str) -> bool {
        let row = self.rows.iter().find(|row| row.talk.title == title);
        row.expect("it is not listed").at.gone
    }

    pub(super) fn busy(&self) -> bool {
        self.reading.is_some() || self.looking.is_some()
    }

    pub(super) fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_text(text, cx));
    }

    pub(super) fn enter(&mut self, at: usize, cx: &mut Context<Self>) {
        self.choose(Some(at), cx);
    }
}
