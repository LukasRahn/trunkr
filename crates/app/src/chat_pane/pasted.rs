//! A long text pasted into the field stands over it as a small sheet and not in it, so what the
//! user writes themselves stays in sight. It opens to be read and changed, and goes along behind
//! the words of the message.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, AppContext as _, Bounds, Context, Entity, Focusable, InteractiveElement,
    IntoElement, ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window, canvas, deferred, div, px,
};
use trunkr_chat::page_notes::PageNotes;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_ui::{
    Button, ButtonVariant, IconButton, IconKind, Place, Popup, Size, TextArea, TextFieldEvent, Tip,
    cut_text, hsla, mono_font,
};

use super::menus::popover;
use super::{Card, ChatView};
use crate::icons;

/// A pasted text longer than this, in lines or in bytes, does not go into the field.
const LINES: usize = 15;
const BYTES: usize = 2000;
/// How wide its sheet is, and how many rows of it show at most.
const WIDE: f32 = 640.0;
const ROWS: usize = 18;
/// What a hover shows of it.
const PEEK: usize = 8;
/// As high as a picture beside it.
const HIGH: f32 = 56.0;

pub(super) struct Pasted {
    pub id: u64,
    pub text: String,
    shows: Shows,
    /// The user wrote in it.
    changed: bool,
    /// Where it was drawn last.
    at: Rc<Cell<Bounds<Pixels>>>,
}

/// What is seen of one that is not open. Read once: it may be very long, and is drawn often.
struct Shows {
    name: String,
    first: String,
    peek: String,
    /// It is the user's notes on a page.
    notes: Option<PageNotes>,
}

impl Pasted {
    pub(super) fn changed(&self) -> bool {
        self.changed
    }

    /// The notes on a page it is.
    pub(super) fn notes(&self) -> Option<&PageNotes> {
        self.shows.notes.as_ref()
    }

    pub(super) fn at(&self) -> Rc<Cell<Bounds<Pixels>>> {
        self.at.clone()
    }

    /// The user wrote in it.
    pub(super) fn is_now(&mut self, text: String) {
        // Notes without one are gone once they close, and are notes until then.
        let notes = self.shows.notes.take().filter(|_| text.is_empty());
        self.shows = Shows::of(&text);
        self.shows.notes = notes.or(self.shows.notes.take());
        (self.text, self.changed) = (text, true);
    }
}

impl Shows {
    fn of(text: &str) -> Shows {
        let cut = |line: &str| trunkr_chat::model::prefix(line, 200).to_owned();
        let mut lines = text.lines().filter(|line| !line.trim().is_empty());
        let mut peek: Vec<String> = lines.by_ref().take(PEEK).map(cut).collect();
        let first = peek.first().map(|line| line.trim().to_owned()).unwrap_or_default();
        if lines.next().is_some() {
            peek.push("\u{2026}".into());
        }
        let notes = PageNotes::read(text);
        Shows { name: name(text), first, peek: peek.join("\n"), notes }
    }
}

/// One that is open.
pub(super) struct Sheet {
    pub(super) id: u64,
    area: Entity<TextArea>,
    _typed: Subscription,
}

pub(super) fn is_long(text: &str) -> bool {
    text.len() > BYTES || text.lines().nth(LINES).is_some()
}

/// `Pasted, 214 lines`. Of one long line that says nothing.
pub(super) fn name(text: &str) -> String {
    if let Some(notes) = PageNotes::read(text) {
        return super::page_notes::called(&notes);
    }
    match text.lines().count() {
        0 | 1 => format!("Pasted, {} characters", text.chars().count()),
        n => format!("Pasted, {n} lines"),
    }
}

impl ChatView {
    /// `text` stands over the field, behind those already there.
    pub(super) fn add_pasted(&mut self, text: String, cx: &mut Context<Self>) {
        let id = self.next_id();
        let shows = Shows::of(&text);
        self.pasted.push(Pasted { id, text, shows, changed: false, at: Rc::default() });
        self.note_face(cx);
        cx.notify();
    }

    fn drop_pasted(&mut self, id: u64, cx: &mut Context<Self>) {
        self.pasted.retain(|pasted| pasted.id != id);
        self.note_face(cx);
        cx.notify();
    }

    /// The cross on it. What the user wrote into it is not on the clipboard any more, and notes never
    /// were: it asks. Those of a message from before still stand there.
    pub(super) fn remove_pasted(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pasted) = self.pasted.iter().find(|pasted| pasted.id == id) else { return };
        let notes = pasted.notes().is_some() && !self.brought.contains(&id);
        if !pasted.changed && !notes {
            self.close_card(window, cx);
            return self.drop_pasted(id, cx);
        }
        let this = cx.weak_entity();
        let done = move |yes: bool, window: &mut Window, cx: &mut gpui::App| {
            let _ = this.update(cx, |this, cx| {
                if yes {
                    this.close_card(window, cx);
                    this.drop_pasted(id, cx);
                }
            });
        };
        let (title, body, no) = match pasted.notes() {
            Some(_) => ("Remove the notes?", "They cannot be brought back.", "Keep them"),
            None => {
                let body = "You changed it, and it cannot be brought back.";
                ("Remove the text?", body, "Keep it")
            }
        };
        trunkr_ui::confirm(window, cx, title, body, "Remove", no, done);
    }

    pub(super) fn open_pasted(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pasted) = self.pasted.iter().find(|pasted| pasted.id == id) else { return };
        let area =
            cx.new(|cx| TextArea::new(6, &pasted.text, cx).wraps(cx).from_top(cx).grows(ROWS));
        // Each letter is kept as it is typed: the sheet may close for a question of the agent's.
        let typed = cx.subscribe(&area, move |this, area, _: &TextFieldEvent, cx| {
            let text = area.read(cx).text(cx).to_string();
            if let Some(pasted) = this.pasted.iter_mut().find(|p| p.id == id && p.text != text) {
                pasted.is_now(text);
                this.note_face(cx);
                cx.notify();
            }
        });
        let keys = area.focus_handle(cx);
        self.open_card(Card::Pasted(Sheet { id, area, _typed: typed }), window, cx);
        window.focus(&keys, cx);
    }

    /// An open one closed: with nothing left in it, it is none any more.
    pub(super) fn sheet_closed(&mut self, id: u64, cx: &mut Context<Self>) {
        let empty = |pasted: &Pasted| pasted.id == id && pasted.text.trim().is_empty();
        if self.pasted.iter().any(empty) {
            self.drop_pasted(id, cx);
        }
    }

    /// The text goes into the field after all, where the caret is.
    fn unfold_pasted(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.pasted.iter().position(|pasted| pasted.id == id) else { return };
        let text = self.pasted.remove(at).text;
        let input = self.composer.read(cx).input().clone();
        input.update(cx, |input, cx| input.insert(&text, cx));
        self.close_card(window, cx);
        window.focus(&self.composer.focus_handle(cx), cx);
        self.note_face(cx);
        cx.notify();
    }

    /// The pasted texts, as small sheets beside the pictures.
    pub(super) fn render_pasted(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let sheet = |pasted: &Pasted, cx: &mut Context<Self>| {
            if let Some(notes) = pasted.notes() {
                return self.render_notes(pasted, notes, t, cx);
            }
            let (id, shows) = (pasted.id, &pasted.shows);
            let group = SharedString::from(format!("pasted-{id}"));
            let open = matches!(&self.card, Some(Card::Pasted(sheet)) if sheet.id == id);
            let at = pasted.at.clone();
            let body = div()
                .id(("pasted", id))
                .debug_selector(|| "chat-pasted".into())
                .relative()
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(2.0))
                .w(px(190.0))
                .h(px(HIGH))
                .px(px(10.0))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .border_1()
                .border_color(hsla(if open { t.border_active } else { t.border }))
                .bg(hsla(t.bg_elev))
                .cursor_pointer()
                .hover(|s| s.border_color(hsla(t.text_dim)))
                .text_size(px(tokens::UI_FONT_XS))
                .line_height(px(17.0))
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_family(mono_font())
                        .text_color(hsla(t.text_dim))
                        .child(shows.first.clone()),
                )
                .child(div().text_color(hsla(t.text)).child(shows.name.clone()))
                .child(canvas(move |b, _, _| at.set(b), |_, _, _, _| {}).absolute().inset_0())
                .on_click(cx.listener(move |this, _, window, cx| this.open_pasted(id, window, cx)));
            let drop = self.drop_mark(("pasted-drop", id), t).on_click(
                cx.listener(move |this, _, window, cx| this.remove_pasted(id, window, cx)),
            );
            div()
                .group(group.clone())
                .relative()
                .child(Tip::new(("pasted-tip", id), shows.peek.clone(), body).above())
                .child(drop.invisible().group_hover(group, |s| s.visible()))
                .into_any_element()
        };
        self.pasted.iter().map(|pasted| sheet(pasted, cx)).collect()
    }

    pub(super) fn render_sheet(
        &self,
        sheet: &Sheet,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = sheet.id;
        let Some(pasted) = self.pasted.iter().find(|pasted| pasted.id == id) else {
            return div().into_any_element();
        };
        // Over its place, but within the pane.
        let body = self.body.get();
        let wide = px(WIDE).min(body.size.width - px(2.0 * tokens::SPACE_LG));
        let mut at = pasted.at.get();
        at.origin.x = at.left().min(body.right() - px(tokens::SPACE_LG) - wide);
        let head = div()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .h(px(38.0))
            .pl(px(tokens::SPACE_MD))
            .pr(px(6.0))
            .child(
                cut_text("sheet-name", pasted.shows.name.clone())
                    .flex_1()
                    .text_size(px(tokens::UI_FONT_SM)),
            )
            .child(
                Button::new("sheet-unfold", "Into the field")
                    .variant(ButtonVariant::Text)
                    .size(Size::Compact)
                    .on_press(
                        cx.listener(move |this, _, window, cx| this.unfold_pasted(id, window, cx)),
                    ),
            )
            .child(Tip::new(
                "sheet-drop-tip",
                "Remove",
                IconButton::svg("sheet-drop", IconKind::Nav, icons::TRASH).on_press(
                    cx.listener(move |this, _, window, cx| this.remove_pasted(id, window, cx)),
                ),
            ))
            .child(Tip::new(
                "sheet-close-tip",
                "Done (Esc)",
                IconButton::close("sheet-close", IconKind::Nav)
                    .on_press(cx.listener(|this, _, window, cx| this.close_card(window, cx))),
            ));
        let card = popover(t)
            .id("chat-sheet")
            .debug_selector(|| "chat-sheet".into())
            .on_key_down(cx.listener(Self::card_key))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_card(window, cx)))
            .w(wide)
            .child(head)
            .child(div().px(px(6.0)).pb(px(6.0)).child(sheet.area.clone()));
        let card = trunkr_ui::motion::fade_in(card, ("chat-sheet-in", id as usize), cx);
        deferred(Popup::new(Place::Beside(at, 6.0)).child(card)).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui::{ClipboardItem, Modifiers, TestAppContext};

    use super::super::standing::{Standing, chat};
    use super::*;

    fn pastes(chat: &mut Standing, text: &str) {
        chat.cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        chat.keys("secondary-v");
        chat.with(|_, window, cx| {
            window.refresh();
            cx.notify();
        });
    }

    fn long() -> String {
        (1..=214).map(|n| format!("line {n}\n")).collect()
    }

    #[test]
    fn what_is_long_does_not_go_into_the_field() {
        let lines = |n: usize| "a\n".repeat(n);
        assert!(!is_long(&lines(15)) && is_long(&lines(16)));
        assert!(!is_long("one line") && is_long(&"x".repeat(2001)));
        assert_eq!(name(&long()), "Pasted, 214 lines");
        assert_eq!(name("abc"), "Pasted, 3 characters");
        let shows = Shows::of(&long());
        assert_eq!((shows.first.as_str(), shows.peek.lines().count()), ("line 1", PEEK + 1));
        assert!(shows.peek.ends_with("line 8\n\u{2026}"));
        assert_eq!(Shows::of("\n  a \n\nb").peek, "  a \nb");
    }

    /// WHEN a long text is pasted THEN it stands over the field; a click opens it, what is typed
    /// there is kept, and it goes out behind the message.
    #[gpui::test]
    fn a_long_paste_is_a_sheet_over_the_field(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        chat.cx.simulate_input("See this");
        pastes(&mut chat, " short");
        assert_eq!(chat.field(), "See this short");
        pastes(&mut chat, &long());
        assert_eq!(chat.field(), "See this short");
        let at = chat.cx.debug_bounds("chat-pasted").expect("the sheet");
        chat.cx.simulate_click(at.center(), Modifiers::none());
        chat.cx.run_until_parked();
        assert!(chat.cx.debug_bounds("chat-sheet").is_some(), "it opened");
        chat.keys("secondary-home");
        chat.cx.simulate_input("first ");
        chat.keys("escape");
        assert!(chat.cx.debug_bounds("chat-sheet").is_none(), "it closed");
        chat.with(|view, _, cx| {
            assert_eq!(view.pasted.len(), 1);
            let whole = view.in_field(cx).whole();
            assert!(whole.starts_with("See this short\n\nfirst line 1\nline 2"), "{whole}");
        });
        chat.keys("enter");
        chat.with(|view, _, cx| {
            assert!(view.pasted.is_empty() && view.field_is_empty(cx));
            let said = view.said.last().map(|s| s.message.whole().lines().count());
            assert_eq!(said, Some(216));
        });
    }

    /// WHEN a waiting message with a pasted text is taken back THEN that stands over the field
    /// again; and "Into the field" puts it there.
    #[gpui::test]
    fn a_pasted_text_comes_back_as_one(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        for text in ["work", "then this"] {
            chat.cx.simulate_input(text);
            pastes(&mut chat, &long());
            chat.keys("enter");
        }
        chat.keys("up");
        assert_eq!(chat.field(), "then this");
        chat.with(|view, window, cx| {
            assert_eq!(view.pasted.len(), 1);
            let id = view.pasted[0].id;
            view.unfold_pasted(id, window, cx);
        });
        assert!(chat.field().contains("line 214"));
        assert!(chat.with(|view, _, _| view.pasted.is_empty()));
    }
}
