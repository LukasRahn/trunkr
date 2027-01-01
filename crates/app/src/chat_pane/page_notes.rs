//! What comes into the message from a page the user has open beside the chat: the answer they clicked on
//! there, which goes into the field, and their notes on it, which stand over the field as one card.
//! None of it is sent: the user reads it there first.
//!
//! The notes are one of the message's long texts ([`super::pasted`]) that reads as notes, so they wait,
//! come back and go out as those do.

use std::collections::HashMap;

use gpui::{
    Animation, AnimationExt, AnyElement, AppContext as _, Context, Entity, Focusable, FontWeight,
    InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Window, canvas, deferred, div, prelude::FluentBuilder, px,
};
use trunkr_chat::page_notes::{MOST, PageNotes, shown};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::motion::Curve;
use trunkr_core::own_page::with_answer;
use trunkr_core::page_pick::NOTE_MAX;
use trunkr_ui::{
    FieldLook, IconButton, IconKind, Place, Popup, ScrollArea, Size, TextField, TextFieldEvent,
    TextFieldOptions, Tip, cut_text, hsla, motion,
};

use super::menus::popover;
use super::pasted::Pasted;
use super::{Card, ChatView};
use crate::icons;

/// How long the field glows as something comes into it from a page, in ms.
const GLOW: u64 = 900;
/// How wide the notes' card is, and the sheet it opens.
const CARD: f32 = 240.0;
const WIDE: f32 = 520.0;
/// The sheet scrolls beyond this.
const HIGHEST: f32 = 380.0;

/// What came from pages.
#[derive(Default)]
pub(super) struct FromPages {
    /// The answer each page has in the field, by the page's id, as it was written there.
    said: HashMap<String, String>,
    /// Counts what came, for the glow of the last one, which is over with `None`.
    came: usize,
    glows: Option<usize>,
}

impl FromPages {
    /// What stood in the field went out: the next answer takes no place of those.
    pub fn are_sent(&mut self) {
        self.said.clear();
    }
}

/// The notes on a page, open to be read and changed.
pub(super) struct NotesSheet {
    pub id: u64,
    notes: PageNotes,
    rows: Vec<Row>,
    scroll: gpui::ScrollHandle,
}

struct Row {
    field: Entity<TextField>,
    /// It is left out; a click brings it back.
    off: bool,
    _typed: Subscription,
}

/// `3 notes on "Checkout"`
pub(super) fn called(notes: &PageNotes) -> String {
    let count = match notes.notes.len() {
        1 => "1 note".to_owned(),
        n => format!("{n} notes"),
    };
    format!("{count} on \"{}\"", notes.title)
}

impl ChatView {
    /// The user clicked on `answer` on the page with this id: it goes into the field, in the place of
    /// the one before as long as that stands there as it was written.
    pub(crate) fn answer_from_page(&mut self, page: &str, answer: &str, cx: &mut Context<Self>) {
        let was = self.composer.read(cx).text(cx).to_string();
        let before = self.from_pages.said.get(page).map(String::as_str);
        let text = with_answer(&was, before, answer);
        self.composer.update(cx, |area, cx| area.replace_text(&text, cx));
        self.from_pages.said.insert(page.to_owned(), answer.to_owned());
        self.glow(cx);
    }

    /// `text` goes into the field from a page, on a line of its own, and nothing takes its place.
    pub(crate) fn words_from_page(&mut self, text: &str, cx: &mut Context<Self>) {
        self.insert(text, cx);
        self.glow(cx);
    }

    /// The user's notes on a page stand over the field. More of them on the same version join those
    /// that are there.
    pub(crate) fn notes_from_page(&mut self, notes: PageNotes, cx: &mut Context<Self>) {
        let its = |pasted: &&mut Pasted| {
            pasted.notes().is_some_and(|its| {
                its.title == notes.title
                    && its.version == notes.version
                    && its.notes.len() + notes.notes.len() <= MOST
            })
        };
        match self.pasted.iter_mut().find(its) {
            Some(there) => {
                let mut all = there.notes().cloned().unwrap_or_else(|| notes.clone());
                all.notes.extend(notes.notes);
                there.is_now(all.text());
            }
            None => self.add_pasted(notes.text(), cx),
        }
        self.note_face(cx);
        self.glow(cx);
    }

    fn glow(&mut self, cx: &mut Context<Self>) {
        self.from_pages.came += 1;
        let came = self.from_pages.came;
        self.from_pages.glows = Some(came);
        // While nothing moves it stands there as long.
        let over = motion::duration(cx, GLOW).max(std::time::Duration::from_millis(GLOW));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(over).await;
            let _ = this.update(cx, |this, cx| {
                if this.from_pages.glows == Some(came) {
                    this.from_pages.glows = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The glow round the field, over it.
    pub(super) fn render_glow(&self, t: &ChromeTheme, cx: &gpui::App) -> Option<AnyElement> {
        let came = self.from_pages.glows?;
        let ring = div()
            .debug_selector(|| "chat-glow".into())
            .absolute()
            .inset_0()
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .border_2()
            .border_color(hsla(t.accent));
        if !motion::moving(cx) {
            return Some(ring.into_any_element());
        }
        let goes: Animation = motion::animation(cx, GLOW, Curve::EASE_IN_OUT);
        let ring = ring.with_animation(("chat-glow", came), goes, |d, at| d.opacity(1.0 - at));
        Some(ring.into_any_element())
    }

    /// Notes over the field: the page's name, and the first of them as the user wrote them.
    pub(super) fn render_notes(
        &self,
        pasted: &Pasted,
        notes: &PageNotes,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = pasted.id;
        let group = SharedString::from(format!("notes-{id}"));
        let open = matches!(&self.card, Some(Card::Notes(sheet)) if sheet.id == id);
        let line = |n: usize, words: &str| {
            div()
                .flex()
                .gap(px(6.0))
                .text_color(hsla(t.text_dim))
                .child(div().flex_none().text_color(hsla(t.text_faint)).child(n.to_string()))
                .child(div().min_w(px(0.0)).truncate().child(words.to_owned()))
        };
        // Two lines, the second for the rest where there are more.
        let count = notes.notes.len();
        let first = notes.notes.iter().take(if count > 2 { 1 } else { 2 }).enumerate();
        let first: Vec<_> = first.map(|(i, note)| line(i + 1, &note.words)).collect();
        let more = (count > 2).then(|| {
            let more = format!("and {} more", count - 1);
            div().text_color(hsla(t.text_faint)).child(more)
        });
        let head = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(icons::icon(icons::PICK, 13.0).flex_none().text_color(hsla(t.accent)))
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(t.text))
                    .child(notes.title.clone()),
            );
        let at = pasted.at();
        let card = div()
            .id(("notes", id))
            .debug_selector(|| "chat-notes".into())
            .relative()
            .flex()
            .flex_col()
            .justify_center()
            .w(px(CARD))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .border_1()
            .border_color(hsla(if open { t.border_active } else { t.border }))
            .bg(hsla(t.bg_elev))
            .cursor_pointer()
            .hover(|s| s.border_color(hsla(t.text_dim)))
            .text_size(px(tokens::UI_FONT_XS))
            .line_height(px(17.0))
            .child(head)
            .children(first)
            .children(more)
            .child(canvas(move |b, _, _| at.set(b), |_, _, _, _| {}).absolute().inset_0())
            .on_click(cx.listener(move |this, _, window, cx| this.open_notes(id, window, cx)));
        let tip = called(notes);
        let drop = self
            .drop_mark(("notes-drop", id), t)
            .on_click(cx.listener(move |this, _, window, cx| this.remove_pasted(id, window, cx)));
        div()
            .group(group.clone())
            .relative()
            .child(Tip::new(("notes-tip", id), tip, card).above())
            .child(drop.invisible().group_hover(group, |s| s.visible()))
            .into_any_element()
    }

    pub(super) fn open_notes(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let pasted = self.pasted.iter().find(|pasted| pasted.id == id);
        let Some(notes) = pasted.and_then(Pasted::notes).cloned() else { return };
        let row = |i: usize, words: &str, window: &mut Window, cx: &mut Context<Self>| {
            let options = TextFieldOptions {
                size: Size::Compact,
                placeholder: "What should change?".into(),
                ..Default::default()
            };
            let field = cx.new(|cx| {
                let mut field = TextField::new(options, cx).look(FieldLook::Control);
                field.set_text(words, cx);
                field
            });
            let typed = cx.subscribe_in(&field, window, move |this, field, event, window, cx| {
                match event {
                    TextFieldEvent::Changed => {
                        let text = field.read(cx).text(cx);
                        if let Some((end, _)) = text.char_indices().nth(NOTE_MAX) {
                            field.update(cx, |field, cx| field.set_text(&text[..end], cx));
                        }
                        this.notes_typed(id, cx);
                    }
                    // On to the next one, and after the last back to the message.
                    TextFieldEvent::Submit => this.note_after(i, window, cx),
                }
            });
            Row { field, off: false, _typed: typed }
        };
        let rows: Vec<_> = notes.notes.iter().map(|note| note.words.clone()).collect();
        let rows: Vec<_> =
            rows.iter().enumerate().map(|(i, words)| row(i, words, window, cx)).collect();
        let keys = rows.first().map(|row| row.field.focus_handle(cx));
        let sheet = NotesSheet { id, notes, rows, scroll: gpui::ScrollHandle::new() };
        self.open_card(Card::Notes(Box::new(sheet)), window, cx);
        if let Some(keys) = keys {
            window.focus(&keys, cx);
        }
    }

    fn note_after(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Card::Notes(sheet)) = &self.card else { return };
        match sheet.rows.iter().skip(at + 1).find(|row| !row.off) {
            Some(row) => window.focus(&row.field.focus_handle(cx), cx),
            None => self.close_card(window, cx),
        }
    }

    /// Each letter is kept as it is typed. A note without words is none.
    fn notes_typed(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(Card::Notes(sheet)) = &self.card else { return };
        let mut notes = sheet.notes.clone();
        let mut rows = sheet.rows.iter();
        notes.notes.retain_mut(|note| {
            let Some(row) = rows.next() else { return false };
            note.words = row.field.read(cx).text(cx).trim().to_owned();
            !row.off && !note.words.is_empty()
        });
        let text = if notes.notes.is_empty() { String::new() } else { notes.text() };
        if let Some(pasted) = self.pasted.iter_mut().find(|p| p.id == id && p.text != text) {
            pasted.is_now(text);
            self.note_face(cx);
            cx.notify();
        }
    }

    fn toggle_note(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(Card::Notes(sheet)) = &mut self.card else { return };
        let id = sheet.id;
        if let Some(row) = sheet.rows.get_mut(at) {
            row.off = !row.off;
            self.notes_typed(id, cx);
            cx.notify();
        }
    }

    pub(super) fn render_notes_sheet(
        &self,
        sheet: &NotesSheet,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = sheet.id;
        let Some(pasted) = self.pasted.iter().find(|pasted| pasted.id == id) else {
            return div().into_any_element();
        };
        let body = self.body.get();
        let wide = px(WIDE).min(body.size.width - px(2.0 * tokens::SPACE_LG));
        let mut at = pasted.at().get();
        at.origin.x = at.left().min(body.right() - px(tokens::SPACE_LG) - wide);
        // Any other word of it is for the agent alone.
        let version = sheet.notes.version.as_deref().and_then(|it| it.strip_prefix("version "));
        let version = version.map(|n| {
            div()
                .flex_none()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(format!("Version {n}"))
        });
        let head = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .h(px(38.0))
            .pl(px(tokens::SPACE_MD))
            .pr(px(6.0))
            .child(
                cut_text("notes-name", format!("Notes on \"{}\"", sheet.notes.title))
                    .text_size(px(tokens::UI_FONT_SM)),
            )
            .children(version)
            .child(div().flex_1())
            .child(Tip::new(
                "notes-remove-tip",
                "Remove them all",
                IconButton::svg("notes-remove", IconKind::Nav, icons::TRASH).on_press(
                    cx.listener(move |this, _, window, cx| this.remove_pasted(id, window, cx)),
                ),
            ))
            .child(Tip::new(
                "notes-close-tip",
                "Done (Esc)",
                IconButton::close("notes-close", IconKind::Nav)
                    .on_press(cx.listener(|this, _, window, cx| this.close_card(window, cx))),
            ));
        let rows = sheet.rows.iter().zip(&sheet.notes.notes).enumerate().map(|(i, (row, note))| {
            let (tip, glyph) = if row.off {
                ("Bring it back", icons::UNDO)
            } else {
                ("Leave it out", icons::CLOSE)
            };
            let toggle = IconButton::svg(("note-off", i), IconKind::Nav, glyph)
                .on_press(cx.listener(move |this, _, _, cx| this.toggle_note(i, cx)));
            div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .py(px(5.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_faint))
                        .child(div().flex_none().child((i + 1).to_string()))
                        .child(cut_text(("note-on", i), shown(&note.on))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .debug_selector(move || format!("note-words-{i}"))
                                .flex_1()
                                .min_w(px(0.0))
                                .when(row.off, |d| d.opacity(0.4))
                                .child(row.field.clone()),
                        )
                        .child(Tip::new(("note-off-tip", i), tip, toggle)),
                )
        });
        let list = div().flex().flex_col().px(px(tokens::SPACE_MD)).pb(px(8.0)).children(rows);
        let list = ScrollArea::new("notes-list", &sheet.scroll).fit().child(list);
        let card = popover(t)
            .id("chat-notes-sheet")
            .debug_selector(|| "chat-notes-sheet".into())
            .on_key_down(cx.listener(Self::card_key))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_card(window, cx)))
            .w(wide)
            .flex()
            .flex_col()
            .child(head)
            .child(div().max_h(px(HIGHEST)).min_h(px(0.0)).flex().flex_col().child(list));
        let card = motion::fade_in(card, ("chat-notes-in", id as usize), cx);
        deferred(Popup::new(Place::Beside(at, 6.0)).child(card)).into_any_element()
    }
}
