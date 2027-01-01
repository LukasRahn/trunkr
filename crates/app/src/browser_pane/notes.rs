//! The user's notes on a page an agent wrote. Point stays on: each click on the page sets a pin with a
//! number and opens a small field at that spot, for a few words and Enter. "Add to message" puts them
//! into the message of the page's own chat as one card; nothing is sent.
//!
//! The list is the app's, the page only draws the numbers (`notes.js`), so it lives over a load and in
//! the next version. There a note stands on its element again only where that is still the same, else
//! the list says that it is not in this version.

use std::collections::HashMap;

use gpui::{FontWeight, Global};
use trunkr_chat::page_notes::{self, MOST, PageNote, PageNotes};
use trunkr_core::own_page::{Heard, heard, moved, pins, spot};
use trunkr_core::page_pick::{NOTE_MAX, parse};
use trunkr_ui::{Align, ButtonVariant, Pressed, menu_anchor};

use super::bar::bar_button;
use super::strips::strip;
use super::*;

/// The card of a note over the page.
const CARD: f32 = 280.0;
const CARD_H: f32 = 74.0;
/// How far it stays from its pin, and from the edges of the page's place.
const OFF: f32 = 16.0;
const EDGE: f32 = 6.0;
/// The strip says less under this.
const ROOMY: f32 = 430.0;
/// How long "Undo" stands there once the notes are discarded.
const UNDO: Duration = Duration::from_secs(10);
/// The colour of the pins on the page.
const MARK: gpui::Rgba = gpui::Rgba { r: 0.184, g: 0.435, b: 0.894, a: 1.0 };

const ASKS: &str = "What should change?";
const LOST: &str = "Not in this version";

#[derive(Clone, Debug)]
pub(super) struct Note {
    id: usize,
    /// What its element is called, and the user's words.
    pub on: String,
    pub words: String,
    selector: String,
    spot: [f64; 2],
    /// What the script knows the element by.
    sign: Option<String>,
    /// The file of the version it was made on.
    made_on: String,
    /// Its element is not on the page that shows.
    pub lost: bool,
}

/// The notes on the page a pane shows.
#[derive(Default)]
pub(super) struct Notes {
    /// The page waits for the next click.
    points: bool,
    pub list: Vec<Note>,
    open: Option<Open>,
    /// Counts the clicks waited for: what an earlier wait still says is not heard.
    waits: usize,
    last: usize,
    discarded: Option<(Vec<Note>, usize)>,
}

/// The note whose card is open.
struct Open {
    id: usize,
    field: Entity<TextField>,
    /// Where its pin is, in the page's own measure; `None`: it does not show.
    at: Option<[f64; 2]>,
    /// The page said where. Until then nobody sees the card, but it takes the letters typed.
    placed: bool,
    _typed: Subscription,
}

/// The notes nobody has sent yet, by the page's id: the pane they were made in may close.
#[derive(Default)]
struct Kept(HashMap<String, Vec<Note>>);

impl Global for Kept {}

impl Notes {
    /// Whether the version that shows has something of the user's: no newer one takes its place.
    pub fn any(&self) -> bool {
        self.points || !self.list.is_empty()
    }

    pub fn points(&self) -> bool {
        self.points
    }

    /// How many strips it takes.
    pub fn rows(&self) -> usize {
        let field = !LIES_UNDER && self.open.is_some();
        usize::from(self.any() || self.discarded.is_some()) + usize::from(field)
    }

    pub fn field(&self) -> Option<&Entity<TextField>> {
        self.open.as_ref().map(|open| &open.field)
    }

    fn at_of(&self, id: usize) -> Option<usize> {
        self.list.iter().position(|note| note.id == id)
    }
}

/// `notes.js`, called for `act`.
#[cfg_attr(not(any(page, test)), allow(dead_code))]
pub(super) fn script(act: &str, arg: &Value) -> String {
    format!("{}({}, {arg})", include_str!("notes.js"), Value::from(act))
}

impl BrowserPane {
    fn notes(&mut self) -> Option<&mut Notes> {
        self.own.as_mut().map(|own| &mut own.notes)
    }

    /// The page's notes from before, where nobody has sent them.
    pub(super) fn find_notes(&mut self, cx: &App) {
        let Some(own) = &mut self.own else { return };
        let kept = own.page.as_ref().and_then(|page| cx.try_global::<Kept>()?.0.get(&page.id));
        if let Some(kept) = kept.filter(|_| own.notes.list.is_empty()) {
            own.notes.list.clone_from(kept);
            own.notes.last = own.notes.list.iter().map(|note| note.id).max().unwrap_or(0);
        }
    }

    fn keep_notes(&self, cx: &mut App) {
        let Some(own) = &self.own else { return };
        let Some(id) = own.page.as_ref().map(|page| page.id.clone()) else { return };
        let kept = &mut cx.default_global::<Kept>().0;
        let written = own.notes.list.iter().filter(|note| !note.words.is_empty()).cloned();
        let written: Vec<_> = written.collect();
        match written.is_empty() {
            true => _ = kept.remove(&id),
            false => _ = kept.insert(id, written),
        }
    }

    /// Whether what one points at becomes a note for the page's own chat. A page whose chat nobody
    /// knows, or that is gone for good, has its spots picked for any agent, as every page.
    pub(super) fn takes_notes(&self) -> bool {
        use super::own::Home;
        let Some(own) = self.own.as_ref().filter(|_| self.popup.is_none()) else { return false };
        own.notes.any() || !matches!(own.home, Home::Unknown | Home::Closed { opens: false })
    }

    /// Point, in the bar or by its key.
    pub(super) fn toggle_point(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(own) = &self.own else { return };
        if own.notes.points {
            return self.end_point(window, cx);
        }
        if !self.can_pick() {
            return;
        }
        if own.notes.list.len() >= MOST {
            return trunkr_ui::flash_refused(window, cx, format!("No more than {MOST} notes"));
        }
        self.end_compare(window, cx);
        if let Some(notes) = self.notes() {
            (notes.points, notes.discarded) = (true, None);
        }
        window.focus(&self.focus, cx);
        self.keys_to_page.set(true);
        self.wait_for_click(window, cx);
        cx.notify();
    }

    /// The page waits for no click any more; the notes stay.
    fn end_point(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_note(cx);
        let Some(notes) = self.notes() else { return };
        notes.points = false;
        notes.waits += 1;
        self.tell_own("end", Value::Null, cx);
        if self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
            self.keys_to_page(window, cx);
        }
        cx.notify();
    }

    fn wait_for_click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(notes) = self.notes().filter(|notes| notes.points) else { return };
        notes.waits += 1;
        let waits = notes.waits;
        let answer = self.run_own("pick", Value::Null);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.notes().is_some_and(|notes| notes.points && notes.waits == waits) {
                    this.pointed(answer.as_deref(), window, cx);
                }
            });
        })
        .detach();
    }

    /// The click came, or the wait for it is over.
    fn pointed(&mut self, answer: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        // The page went: it waits again once the next one is there.
        let Some(answer) = answer else { return };
        if answer == "null" {
            // The page waits a few minutes only, and who writes a note may take longer.
            let field = self.notes().and_then(|notes| notes.field().cloned());
            return match field.is_some_and(|field| field.focus_handle(cx).is_focused(window)) {
                true => self.wait_for_click(window, cx),
                false => self.end_point(window, cx),
            };
        }
        if let Some(Heard::Pin(id)) = heard(answer) {
            self.open_note(id, false, window, cx);
            return self.wait_for_click(window, cx);
        }
        let Some(pick) = parse(answer, self.page_url()) else {
            self.end_point(window, cx);
            return trunkr_ui::flash_refused(window, cx, "This page doesn\u{2019}t allow it");
        };
        self.close_note(cx);
        let Some(own) = &mut self.own else { return };
        let made_on = own.file.clone();
        let notes = &mut own.notes;
        notes.last += 1;
        let id = notes.last;
        notes.list.push(Note {
            id,
            on: page_notes::element(&pick),
            words: String::new(),
            selector: pick.selector,
            spot: spot(answer),
            sign: None,
            made_on,
            lost: false,
        });
        let more = notes.list.len() < MOST;
        if !more {
            notes.points = false;
        }
        self.open_note(id, false, window, cx);
        self.wait_for_click(window, cx);
    }

    /// The card of note `id` opens at its pin; `show`: the page goes there first.
    pub(super) fn open_note(
        &mut self,
        id: usize,
        show: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.notes().and_then(|notes| notes.open.as_ref()).is_some_and(|open| open.id != id) {
            self.close_note(cx);
        }
        let Some(notes) = self.notes() else { return };
        let Some(at) = notes.at_of(id) else { return };
        let words = notes.list[at].words.clone();
        let options = TextFieldOptions {
            size: Size::Compact,
            placeholder: ASKS.into(),
            ..Default::default()
        };
        let field = cx.new(|cx| {
            let mut field = TextField::new(options, cx);
            field.set_text(&words, cx);
            field
        });
        let typed = cx.subscribe_in(&field, window, |this, field, event, window, cx| match event {
            TextFieldEvent::Changed => this.note_typed(field, cx),
            TextFieldEvent::Submit => {
                this.close_note(cx);
                window.focus(&this.focus, cx);
                this.keys_to_page(window, cx);
                cx.notify();
            }
        });
        let keys = field.focus_handle(cx);
        if let Some(notes) = self.notes() {
            notes.open = Some(Open { id, field, at: None, placed: false, _typed: typed });
        }
        self.keys_to_note(&keys, window, cx);
        self.draw_pins(show.then_some(id), window, cx);
        cx.notify();
    }

    fn keys_to_note(&self, note: &FocusHandle, window: &mut Window, cx: &mut Context<Self>) {
        self.keys_to_page.set(false);
        self.release_keys();
        window.focus(note, cx);
    }

    fn note_typed(&mut self, field: &Entity<TextField>, cx: &mut Context<Self>) {
        let text = field.read(cx).text(cx);
        if let Some((end, _)) = text.char_indices().nth(NOTE_MAX) {
            return field.update(cx, |field, cx| field.set_text(&text[..end], cx));
        }
        let Some(notes) = self.notes() else { return };
        let Some(id) = notes.open.as_ref().map(|open| open.id) else { return };
        if let Some(note) = notes.list.iter_mut().find(|note| note.id == id) {
            note.words = text.trim().to_owned();
        }
        self.keep_notes(cx);
        cx.notify();
    }

    /// The open card closes. A note without words is none.
    fn close_note(&mut self, cx: &mut Context<Self>) {
        let Some(notes) = self.notes() else { return };
        let Some(open) = notes.open.take() else { return };
        notes.list.retain(|note| note.id != open.id || !note.words.is_empty());
        self.keep_notes(cx);
        self.pins_only(cx);
        cx.notify();
    }

    fn drop_note(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(notes) = self.notes() else { return };
        notes.open = None;
        notes.list.retain(|note| note.id != id);
        self.keep_notes(cx);
        self.pins_only(cx);
        window.focus(&self.focus, cx);
        self.keys_to_page(window, cx);
        cx.notify();
    }

    fn pins_arg(&self, show: Option<usize>) -> Value {
        let Some(notes) = self.own.as_ref().map(|own| &own.notes) else { return Value::Null };
        let open = notes.open.as_ref().map(|open| open.id);
        let pin = |(i, note): (usize, &Note)| {
            serde_json::json!({
                "id": note.id, "number": i + 1, "selector": note.selector, "spot": note.spot,
                "sign": note.sign, "open": open == Some(note.id),
            })
        };
        let pins: Vec<_> = notes.list.iter().enumerate().map(pin).collect();
        serde_json::json!({"pins": pins, "show": show})
    }

    /// The page draws the notes there are.
    fn pins_only(&self, cx: &App) {
        self.tell_own("pins", self.pins_arg(None), cx);
    }

    /// The same, and hears where they are: which of them this page has, and where the open one is.
    pub(super) fn draw_pins(
        &mut self,
        show: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let said = self.ask_own("pins", self.pins_arg(show), cx);
        cx.spawn_in(window, async move |this, cx| {
            let said = said.await.and_then(|said| pins(&said));
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(notes) = this.notes() else { return };
                let new = notes.open.as_mut().filter(|open| !open.placed).map(|open| {
                    open.placed = true;
                    open.field.clone()
                });
                for said in said.into_iter().flatten() {
                    if let Some(note) = notes.list.iter_mut().find(|note| note.id == said.id) {
                        note.lost = !said.here;
                        note.sign = said.sign.or(note.sign.take());
                    }
                    if let Some(open) = notes.open.as_mut().filter(|open| open.id == said.id) {
                        open.at = said.at;
                    }
                }
                this.keep_notes(cx);
                this.follow_note(window, cx);
                // The page may have said late that the click gave it the keyboard.
                let keys = new.map(|field| field.focus_handle(cx));
                let keys = keys.filter(|_| this.focus.contains_focused(window, cx));
                if let Some(keys) = keys.filter(|keys| !keys.is_focused(window)) {
                    this.keys_to_note(&keys, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The card goes where its pin does, as the page scrolls.
    fn follow_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.notes().and_then(|notes| notes.open.as_ref()) else { return };
        let (id, arg) = (open.id, serde_json::json!({"id": open.id, "at": open.at}));
        let next = self.run_own("follow", arg);
        cx.spawn_in(window, async move |this, cx| {
            let Some(at) = next.await.and_then(|at| moved(&at)) else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                let open = this.notes().and_then(|notes| notes.open.as_mut());
                if let Some(open) = open.filter(|open| open.id == id) {
                    open.at = at;
                    this.follow_note(window, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A page is there, the same or the next version: the notes find their places on it.
    pub(super) fn notes_find_places(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(notes) = self.notes() else { return };
        if !notes.list.is_empty() {
            self.draw_pins(None, window, cx);
        }
        self.wait_for_click(window, cx);
    }

    /// Esc where the page has not got the keys. Whether that was meant.
    pub(super) fn escape_note(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(notes) = self.notes() else { return false };
        if notes.open.is_some() {
            self.close_note(cx);
            window.focus(&self.focus, cx);
            self.keys_to_page(window, cx);
            return true;
        }
        let points = notes.points;
        if points {
            self.end_point(window, cx);
        }
        points
    }

    /// "Add to message": the notes as the agent gets them.
    fn add_notes(&mut self, cx: &mut Context<Self>) {
        self.close_note(cx);
        let Some(own) = &self.own else { return };
        let words = |file: &str| {
            let page = own.page.as_ref()?;
            page.words_for(page.number_of(file)?)
        };
        let version = words(&own.file);
        let note = |note: &Note| {
            let made = words(&note.made_on).filter(|_| note.made_on != own.file && note.lost);
            let older = made.map(|made| format!(" (in {made})")).unwrap_or_default();
            PageNote { on: format!("{}{older}", note.on), words: note.words.clone() }
        };
        let notes: Vec<_> = own.notes.list.iter().map(note).collect();
        if !notes.is_empty() {
            self.say(Words::Notes(PageNotes { title: own.title(), version, notes }), cx);
        }
    }

    /// They are in the message: the page has none any more.
    pub(super) fn notes_are_there(&mut self, cx: &mut Context<Self>) {
        let Some(notes) = self.notes() else { return };
        notes.list.clear();
        notes.open = None;
        notes.points = false;
        notes.waits += 1;
        self.tell_own("end", Value::Null, cx);
        self.pins_only(cx);
        self.keep_notes(cx);
        cx.notify();
    }

    fn discard_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_point(window, cx);
        let Some(notes) = self.notes() else { return };
        let list = std::mem::take(&mut notes.list);
        if list.is_empty() {
            return cx.notify();
        }
        notes.last += 1;
        let which = notes.last;
        notes.discarded = Some((list, which));
        self.pins_only(cx);
        self.keep_notes(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO).await;
            let _ = this.update(cx, |this, cx| {
                let gone = this.notes().map(|notes| &mut notes.discarded);
                if let Some(gone) = gone.filter(|gone| gone.as_ref().is_some_and(|g| g.1 == which))
                {
                    *gone = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn undo_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(notes) = self.notes() else { return };
        if let Some((mut list, _)) = notes.discarded.take() {
            list.append(&mut notes.list);
            list.truncate(MOST);
            notes.list = list;
            self.keep_notes(cx);
            self.draw_pins(None, window, cx);
            cx.notify();
        }
    }

    /// The strip of the notes: how many, what to do with them, and the open one where no card can lie
    /// over the page.
    pub(super) fn render_notes(
        &self,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let own = self.own.as_ref()?;
        let notes = &own.notes;
        let roomy = width >= ROOMY;
        let close = |tip: &'static str, cx: &mut Context<Self>| {
            let close = cx.listener(|this, _: &Pressed, window, cx| {
                if let Some(notes) = this.notes() {
                    notes.discarded = None;
                }
                this.end_point(window, cx);
            });
            bar_button("own-notes-close", icons::CLOSE, tip.into(), true, t.text_dim, t, close)
        };
        let row = strip(t).debug_selector(|| "own-notes".into());
        if notes.list.is_empty() {
            if let Some((gone, _)) = notes.discarded.as_ref().filter(|_| !notes.points) {
                let undo =
                    cx.listener(|this, _: &Pressed, window, cx| this.undo_discard(window, cx));
                let undo = Button::new("own-notes-undo", "Undo").size(Size::Compact).on_press(undo);
                let line = match gone.len() {
                    1 => "Note removed".to_owned(),
                    n => format!("{n} notes removed"),
                };
                let line = cut_text("own-notes-line", line).flex_1().text_color(hsla(t.text_dim));
                return Some(row.child(line).child(undo).child(close("Close", cx)));
            }
            let line = "Click what should change";
            let glyph = icon(icons::PICK, 14.0).flex_none().text_color(hsla(t.accent));
            let line = cut_text("own-notes-line", line).flex_1().text_color(hsla(t.text_dim));
            return notes
                .points
                .then(|| row.child(glyph).child(line).child(close("Done (Esc)", cx)));
        }
        let lost = notes.list.iter().filter(|note| note.lost).count();
        let count = match notes.list.len() {
            1 => "1 note".to_owned(),
            n => format!("{n} notes"),
        };
        let hint = match () {
            _ if lost > 0 => {
                let line =
                    if lost == 1 { LOST.to_owned() } else { format!("{lost} not in this version") };
                Some((line, t.warning))
            }
            _ if notes.points => Some(("Click the next".to_owned(), t.text_faint)),
            _ => None,
        };
        let hint = hint.filter(|_| roomy).map(|(line, colour)| {
            cut_text("own-notes-hint", line)
                .text_color(hsla(colour))
                .text_size(px(tokens::UI_FONT_XS))
        });
        let written = notes.list.iter().any(|note| !note.words.is_empty());
        let known = !matches!(own.home, super::own::Home::Unknown);
        let add = Button::new("own-notes-add", if roomy { "Add to message" } else { "Add" })
            .variant(ButtonVariant::Primary)
            .size(Size::Compact)
            .disabled(!written || !known)
            .on_press(cx.listener(|this, _: &Pressed, _, cx| this.add_notes(cx)));
        let tip = match &own.home {
            super::own::Home::There { name, .. } => format!("Into the message to {name}"),
            super::own::Home::Closed { .. } => "Its agent is closed".to_owned(),
            super::own::Home::Unknown => "Its agent is not known".to_owned(),
        };
        let discard = Button::new("own-notes-discard", "Remove")
            .variant(ButtonVariant::Text)
            .size(Size::Compact)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.discard_notes(window, cx)));
        let row = row
            .child(self.notes_chip(count, t, cx))
            .child(div().flex_1().min_w(px(0.0)).flex().children(hint))
            .child(Tip::new("own-notes-add-tip", tip, add).flex_none())
            .child(div().flex_none().child(discard));
        let row = row.children(notes.points.then(|| close("Done (Esc)", cx)));
        let field = notes.open.as_ref().filter(|_| !LIES_UNDER).map(|open| {
            let field = strip(t).debug_selector(|| "own-note-card".into());
            field.child(self.note_head(open, t, cx)).child(self.note_field(open, cx))
        });
        Some(match field {
            None => row,
            Some(field) => div().flex_none().child(row).child(field),
        })
    }

    /// `3 notes`, with all of them behind it.
    fn notes_chip(&self, count: String, t: &ChromeTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("own-notes-all")
            .debug_selector(|| "own-notes-all".into())
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .h(px(tokens::CTL_H_SM))
            .px(px(tokens::SPACE_XS))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.hover)))
            .child(icon(icons::PICK, 14.0).flex_none().text_color(hsla(t.accent)))
            .child(count)
            .child(icon(icons::CHEVRON, 14.0).flex_none().text_color(hsla(t.text_dim)))
            .child(menu_anchor(Align::Left))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    let items = this.note_items(cx);
                    open_dropdown(window, cx, MenuFamily::Floating, e.position, items);
                }),
            )
    }

    fn note_items(&self, cx: &Context<Self>) -> Vec<MenuItem> {
        let Some(own) = &self.own else { return Vec::new() };
        let item = |(i, note): (usize, &Note)| {
            let (this, id) = (cx.entity().downgrade(), note.id);
            let on = page_notes::shown(&note.on);
            let words = if note.words.is_empty() { &on } else { &note.words };
            let open = move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |pane, cx| pane.open_note(id, true, window, cx));
            };
            let item = MenuItem::item(format!("{}  {words}", i + 1), open).tip(on);
            if note.lost { item.right(LOST) } else { item }
        };
        own.notes.list.iter().enumerate().map(item).collect()
    }

    /// The number and the element of the open note, with what takes it away.
    fn note_head(&self, open: &Open, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let row = div().flex().items_center().gap(px(6.0)).min_w(px(0.0));
        let notes = self.own.as_ref().map(|own| &own.notes);
        let Some((at, note)) = notes.and_then(|notes| {
            let at = notes.at_of(open.id)?;
            Some((at, &notes.list[at]))
        }) else {
            return row;
        };
        let id = note.id;
        let number = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(18.0))
            .rounded_full()
            .bg(MARK)
            .text_color(gpui::white())
            .text_size(px(10.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child((at + 1).to_string());
        let on = page_notes::shown(&note.on);
        let on = match note.lost {
            true => cut_text("own-note-on", format!("{LOST}: {on}")).text_color(hsla(t.warning)),
            false => cut_text("own-note-on", on).text_color(hsla(t.text_dim)),
        };
        let away = cx.listener(move |this, _: &Pressed, window, cx| this.drop_note(id, window, cx));
        row.child(number).child(on.text_size(px(tokens::UI_FONT_XS)).flex_1()).child(bar_button(
            "own-note-drop",
            icons::TRASH,
            "Remove the note".into(),
            true,
            t.text_dim,
            t,
            away,
        ))
    }

    fn note_field(&self, open: &Open, cx: &mut Context<Self>) -> Div {
        div()
            .debug_selector(|| "own-note-field".into())
            .flex_1()
            .min_w(px(60.0))
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let composes = this
                    .own
                    .as_ref()
                    .and_then(|own| own.notes.field())
                    .is_some_and(|field| field.read(cx).is_composing(cx));
                if e.keystroke.key == "escape" && !composes && this.escape_note(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(open.field.clone())
    }

    /// Where in the stage the open note's card lies, once the page said where its pin is: under that,
    /// over it where there is no room. One whose pin does not show lies at the top.
    pub(super) fn note_card_at(&self) -> Option<Bounds<Pixels>> {
        let own = self.own.as_ref().filter(|_| LIES_UNDER && self.popup.is_none())?;
        let open = own.notes.open.as_ref().filter(|open| open.placed)?;
        let seat = own.seat.get();
        let room = seat.room;
        let wide = CARD.min(f32::from(room.width) - 2.0 * EDGE).max(0.0);
        let most = [f32::from(room.width) - wide - EDGE, f32::from(room.height) - CARD_H - EDGE];
        let at = match open.at {
            Some([x, y]) => {
                let x = f32::from(seat.page.x) + (x * seat.zoom) as f32;
                let y = f32::from(seat.page.y) + (y * seat.zoom) as f32;
                let below = y + OFF;
                let top = if below > most[1] { y - OFF - CARD_H } else { below };
                [x - 20.0, top]
            }
            None => [EDGE, EDGE],
        };
        let at = point(px(at[0].min(most[0]).max(EDGE)), px(at[1].min(most[1]).max(EDGE)));
        Some(Bounds::new(at, size(px(wide), px(CARD_H))))
    }

    /// The card of the open note, over the page.
    pub(super) fn render_note_card(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let own = self.own.as_ref().filter(|_| LIES_UNDER && self.popup.is_none())?;
        let open = own.notes.open.as_ref()?;
        let placed = self.note_card_at();
        let at =
            placed.unwrap_or(Bounds::new(point(px(EDGE), px(EDGE)), size(px(CARD), px(CARD_H))));
        let card = div()
            .debug_selector(|| "own-note-card".into())
            .occlude()
            .absolute()
            .left(at.origin.x)
            .top(at.origin.y)
            .w(at.size.width)
            .h(at.size.height)
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(4.0))
            .px(px(8.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .border_1()
            .border_color(hsla(t.border_active))
            .bg(hsla(t.bg_elev))
            .shadow(vec![trunkr_ui::shadow(tokens::SHADOW_POPOVER)])
            .font_family(ui_font())
            .text_color(hsla(t.text))
            .child(self.note_head(open, t, cx))
            .child(self.note_field(open, cx));
        // The field has the keyboard, so it is in every frame, or the keyboard would go elsewhere.
        if placed.is_none() {
            return Some(card.opacity(0.0).into_any_element());
        }
        Some(trunkr_ui::motion::fade_in(card, ("own-note-in", open.id), cx).into_any_element())
    }
}
