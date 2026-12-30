//! What stands under the conversation: what runs beside it, what the agent asks, what waits to be
//! sent, and the message field with its `/` and `@`, its pictures and its switches.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, ClickEvent, ClipboardEntry, Context, Focusable, Image as Picture,
    ImageFormat, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Window, div, img, px,
};
use trunkr_chat::engine::{Image, Message};
use trunkr_chat::model::{Kind, Phase};
use trunkr_chat::rows::time_words;
use trunkr_chat::talk::Hold;
use trunkr_chat::when;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::zoom::zoom_intent;
use trunkr_ui::text_input_actions as text;
use trunkr_ui::{
    Button, ButtonVariant, IconButton, IconKind, Size, Tip, cut_text, flash_refused, hsla,
};

use super::pictures::Which;
use super::tasks::panel;
use super::{ChatEvent, ChatView, Said, tasks};
use crate::icons;
use crate::pane::ChatAsks;

/// The room under the text for the buttons.
const FOOT: f32 = 30.0;
/// Rows of a `/` or `@` list.
const HITS: usize = 8;
/// Pictures in one message.
const SHOTS: usize = 10;
/// A picture's longer side at most: larger ones are read no better, and some are refused.
const SIDE: u32 = 2000;
/// A picture's bytes at most, before they become text.
const SHOT_BYTES: usize = 3_500_000;
/// A picture file larger than this is not read.
const SHOT_FILE: u64 = 40_000_000;

const NOW_TIP: &str = if cfg!(target_os = "macos") {
    "Cmd+Enter in an empty field"
} else {
    "Ctrl+Enter in an empty field"
};

/// A picture that goes along with the next message.
pub(super) struct Shot {
    pub id: u64,
    pub image: Image,
    pub small: Arc<Picture>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Offer {
    Command,
    File,
}

/// The list over the field while a `/` or an `@` is typed.
pub(super) struct Popup {
    offer: Offer,
    /// What a pick replaces.
    range: Range<usize>,
    /// What goes in, and what it is about.
    hits: Vec<(String, String)>,
    at: usize,
}

impl ChatView {
    pub(super) fn at_composer(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.composer.focus_handle(cx).is_focused(window)
    }

    /// The text changed: whether a `/` or an `@` is being typed at the caret.
    pub(super) fn typed(&mut self, cx: &mut Context<Self>) {
        let was = self.popup.take();
        let (all, caret) = {
            let input = self.composer.read(cx).input().read(cx);
            (input.text(), input.selection())
        };
        if self.recalled.is_some_and(|i| self.said.get(i).is_none_or(|s| s.text != *all)) {
            self.recalled = None;
        }
        self.note_face(cx);
        cx.emit(ChatEvent::Looked);
        cx.notify();
        if self.recalled.is_some() {
            return;
        }
        let Some(before) = all.get(..caret.start).filter(|_| caret.is_empty()) else { return };
        let Some((offer, from)) = being_typed(before) else { return };
        let find = &before[from + 1..];
        let hits = match offer {
            Offer::Command => {
                let low = find.to_lowercase();
                let all = &self.chat().commands;
                let starts = all.iter().filter(|c| c.name.to_lowercase().starts_with(&low));
                let holds = all.iter().filter(|c| {
                    let name = c.name.to_lowercase();
                    !name.starts_with(&low) && name.contains(&low)
                });
                starts
                    .chain(holds)
                    .take(HITS)
                    .map(|c| (format!("/{}", c.name), c.about.clone()))
                    .collect()
            }
            Offer::File => {
                self.walk_files(cx);
                let hits = self.files.matching(find, HITS).unwrap_or_default();
                hits.into_iter().map(|path| (path, String::new())).collect::<Vec<_>>()
            }
        };
        if !hits.is_empty() {
            let at = was.filter(|w| w.offer == offer && w.hits == hits).map_or(0, |w| w.at);
            self.popup = Some(Popup { offer, range: from..caret.start, hits, at });
        }
    }

    /// Takes row `at` of the list into the text.
    fn take_hit(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = self.popup.take() else { return };
        let Some((word, _)) = popup.hits.get(at) else { return };
        let word = match popup.offer {
            Offer::Command => format!("{word} "),
            Offer::File => format!("{} ", mention(word)),
        };
        let input = self.composer.read(cx).input().clone();
        input.update(cx, |input, cx| {
            input.select(popup.range, cx);
            input.insert(&word, cx);
        });
        window.focus(&self.composer.focus_handle(cx), cx);
        self.popup = None;
        cx.notify();
    }

    pub(super) fn enter(&mut self, _: &text::Enter, window: &mut Window, cx: &mut Context<Self>) {
        if !self.at_composer(window, cx) || self.composer.read(cx).is_composing(cx) {
            return;
        }
        cx.stop_propagation();
        if let Some(popup) = &self.popup {
            let typed = self.composer.read(cx).text(cx);
            let done = popup.hits.get(popup.at).is_some_and(|(word, _)| {
                popup.offer == Offer::Command && word.as_str() == typed.trim()
            });
            if !done {
                return self.take_hit(popup.at, window, cx);
            }
        }
        self.submit(false, window, cx);
    }

    /// Sends what stands in the field. `now`: into what the agent does right now, else it waits.
    fn submit(&mut self, now: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).text(cx).trim().to_owned();
        if text.is_empty() && self.shots.is_empty() {
            if now {
                self.send_next(cx);
            }
            return;
        }
        if !self.shots.is_empty() && !self.talk.engine.takes_images() {
            let words = format!("{} takes no pictures", self.agent.name);
            return flash_refused(window, cx, words);
        }
        let images = self.shots.drain(..).map(|shot| shot.image).collect();
        if !text.is_empty() && self.said.last().is_none_or(|s| s.text != text) {
            self.said.push(Said { text: text.clone(), at: Some(epoch_now_ms()) });
        }
        // What came meanwhile was read.
        self.away.since = None;
        self.recalled = None;
        self.popup = None;
        self.forget_files();
        self.composer.update(cx, |area, cx| area.set_text("", cx));
        self.place = None;
        let message = Message { text, images, pasted: Vec::new() };
        self.talk.submit(message, now, epoch_now_ms());
        cx.emit(ChatEvent::Typed);
        cx.emit(ChatEvent::Prompted);
        if matches!(self.chat().phase, Phase::Ended(_)) {
            // It waits in the queue, and goes out once the agent is back.
            cx.emit(ChatEvent::Asks(ChatAsks::Restart));
        }
        self.changed(cx);
        self.go_to_end(cx);
    }

    pub(super) fn up(&mut self, _: &text::Up, window: &mut Window, cx: &mut Context<Self>) {
        if self.rail_key("up", window, cx) {
            return cx.stop_propagation();
        }
        if !self.at_composer(window, cx) {
            return;
        }
        if let Some(popup) = &mut self.popup {
            popup.at = (popup.at + popup.hits.len() - 1) % popup.hits.len();
            cx.stop_propagation();
            return cx.notify();
        }
        if self.takes_last_back(window, cx) {
            return cx.stop_propagation();
        }
        let empty = self.composer.read(cx).text(cx).is_empty();
        let to = match self.recalled {
            Some(at) => at.checked_sub(1),
            None if empty => self.said.len().checked_sub(1),
            None => return,
        };
        cx.stop_propagation();
        self.recall(to.or(self.recalled), cx);
    }

    pub(super) fn down(&mut self, _: &text::Down, window: &mut Window, cx: &mut Context<Self>) {
        if self.rail_key("down", window, cx) {
            return cx.stop_propagation();
        }
        if !self.at_composer(window, cx) {
            return;
        }
        if let Some(popup) = &mut self.popup {
            popup.at = (popup.at + 1) % popup.hits.len();
            cx.stop_propagation();
            return cx.notify();
        }
        if let Some(at) = self.recalled {
            cx.stop_propagation();
            self.recall((at + 1 < self.said.len()).then_some(at + 1), cx);
        }
    }

    fn recall(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        self.recalled = at;
        let text = at.and_then(|i| self.said.get(i)).map(|s| s.text.clone()).unwrap_or_default();
        self.composer.update(cx, |area, cx| area.set_text(&text, cx));
        cx.notify();
    }

    /// Message `id` stands in the field once more, with its pictures. A draft is never written over.
    pub(super) fn use_again(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let empty = self.composer.read(cx).text(cx).trim().is_empty() && self.shots.is_empty();
        let place = self.place.clone();
        let entry = self.chat().thread_of(place.as_deref()).and_then(|t| t.entry(id));
        let Some((text, at, pictures)) = entry.filter(|_| empty).and_then(|e| match &e.kind {
            Kind::User { text, images, .. } => Some((text.clone(), e.at, images.len())),
            _ => None,
        }) else {
            return;
        };
        let known = self.said.iter().rposition(|s| s.text == text && s.at == at);
        let known = known.or_else(|| self.said.iter().rposition(|s| s.text == text));
        match known {
            Some(at) => self.recall(Some(at), cx),
            None => self.composer.update(cx, |area, cx| area.set_text(&text, cx)),
        }
        for n in 0..pictures {
            let which = Which::Of { place: place.clone(), entry: id, n };
            self.take_picture(&which, window, cx);
        }
        window.focus(&self.composer.focus_handle(cx), cx);
    }

    /// Whose message of before stands in the field, and the way to the others.
    fn render_again(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.recalled?;
        let said = self.said.get(at)?;
        let when = said.at.and_then(|at| when::short(at, epoch_now_ms()));
        let words = when.map_or("Yours from before".into(), |when| format!("Yours from {when}"));
        let last = at + 1 == self.said.len();
        let step = |id: &'static str, tip: &'static str, icon, to: Option<usize>, off: bool| {
            Tip::new(
                (id, 1_u64),
                tip,
                IconButton::svg(id, IconKind::Nav, icon)
                    .disabled(off)
                    .on_press(cx.listener(move |this, _, _, cx| this.recall(to, cx))),
            )
            .above()
        };
        let head = div()
            .debug_selector(|| "chat-again".into())
            .flex()
            .items_center()
            .h(px(28.0))
            .pl(px(10.0))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(div().flex_1().child(words))
            .child(step("again-up", "The one before", icons::UP, at.checked_sub(1), at == 0))
            .child(step("again-down", "The next one", icons::DOWN, Some(at + 1), last))
            .child(step("again-drop", "Empty the field", icons::CLOSE, None, false));
        Some(head.into_any_element())
    }

    /// A picture on the clipboard goes along; text goes where it always goes.
    pub(super) fn paste(&mut self, _: &text::Paste, window: &mut Window, cx: &mut Context<Self>) {
        if !self.at_composer(window, cx) {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else { return };
        if crate::pane::clipboard_text(&item).is_some() {
            return;
        }
        for entry in item.into_entries() {
            match entry {
                ClipboardEntry::Image(image) if image.format != ImageFormat::Svg => {
                    cx.stop_propagation();
                    let read = move || crate::pane::clipboard_png(&image).ok();
                    return self.add_shot(read, None, window, cx);
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    cx.stop_propagation();
                    return self.attach(paths.paths().to_vec(), window, cx);
                }
                _ => {}
            }
        }
    }

    /// Pictures go along, any other file is named in the text.
    pub(super) fn attach(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut names = Vec::new();
        for path in paths {
            let Some(name) = path.to_str().map(str::to_owned) else { continue };
            if is_picture(&path) {
                let file = path.clone();
                let read = move || {
                    let small = std::fs::metadata(&file).is_ok_and(|m| m.len() <= SHOT_FILE);
                    if small { std::fs::read(&file).ok() } else { None }
                };
                self.add_shot(read, Some(name), window, cx);
            } else if !name.chars().any(char::is_control) {
                names.push(mention(&self.short(&name)));
            }
        }
        if !names.is_empty() {
            let input = self.composer.read(cx).input().clone();
            input.update(cx, |input, cx| {
                let before = input.content()[..input.selection().start].chars().next_back();
                let gap = if before.is_none_or(char::is_whitespace) { "" } else { " " };
                input.insert(&format!("{gap}{} ", names.join(" ")), cx);
            });
        }
        window.focus(&self.composer.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn add_shot(
        &mut self,
        read: impl FnOnce() -> Option<Vec<u8>> + Send + 'static,
        path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let work = cx.background_spawn(async move { fit(&read()?) });
        cx.spawn_in(window, async move |this, cx| {
            let done = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some((mime, format, bytes)) = done else {
                    return flash_refused(window, cx, "Could not read the picture");
                };
                if this.shots.len() >= SHOTS {
                    return flash_refused(window, cx, "No more pictures fit");
                }
                let base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                let image = Image { mime: mime.to_owned(), base64: base64.into(), path };
                let small = Arc::new(Picture::from_bytes(format, bytes));
                let id = this.shots.last().map_or(0, |s| s.id + 1);
                this.shots.push(Shot { id, image, small });
                this.note_face(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (key, held) = (e.keystroke.key.as_str(), e.keystroke.modifiers);
        let here = self.at_composer(window, cx);
        cx.emit(ChatEvent::Looked);
        let primary = if cfg!(target_os = "macos") { held.platform } else { held.control };
        let printed = e.keystroke.key_char.as_deref().unwrap_or(key);
        // AltGr comes as Ctrl+Alt on Windows, and types.
        let zoom = (!e.prefer_character_input)
            .then(|| zoom_intent(printed, primary).or_else(|| zoom_intent(key, primary)));
        if let Some(intent) = zoom.flatten() {
            cx.emit(ChatEvent::Zoom(intent));
            return cx.stop_propagation();
        }
        // What lies over the chat has the keys.
        if self.card.is_some() || self.viewer.is_some() {
            return;
        }
        if !held.modified() && self.rail_key(key, window, cx) {
            return cx.stop_propagation();
        }
        if here {
            self.rail.typed = Some(std::time::Instant::now());
        }
        match key {
            "f" if held.secondary() && !held.alt && !held.shift => {
                cx.stop_propagation();
                self.open_rail(None, window, cx);
            }
            "escape" if !held.modified() => {
                if self.composer.read(cx).is_composing(cx) {
                    return;
                }
                if self.popup.take().is_some() {
                    window.focus(&self.composer.focus_handle(cx), cx);
                } else if here && self.recalled.is_some() {
                    self.recall(None, cx);
                } else if self.tasks_open || self.todos_open {
                    (self.tasks_open, self.todos_open) = (false, false);
                } else if self.place.is_some() {
                    self.go_to(None, cx);
                } else if self.pick.take().is_some() {
                } else if self.chat().working() {
                    // Held down it is still the first.
                    if !e.is_held {
                        self.esc_stops(cx);
                    }
                } else {
                    return;
                }
                cx.stop_propagation();
                cx.notify();
            }
            "tab" if here && !held.modified() => {
                if let Some(popup) = &self.popup {
                    cx.stop_propagation();
                    self.take_hit(popup.at, window, cx);
                }
            }
            "tab" if here && held.shift && !held.alt && !held.control && !held.platform => {
                cx.stop_propagation();
                self.next_mode(cx);
            }
            "enter" if here && held.secondary() && !held.alt && !held.shift => {
                cx.stop_propagation();
                self.submit(true, window, cx);
            }
            // With Alt the arrows go from pane to pane on Windows and Linux, unless set otherwise.
            "up" | "down" if held.alt != held.control && !held.shift && !held.platform => {
                cx.stop_propagation();
                self.jump(key == "up", cx);
            }
            "up" | "down" if held.alt != held.control && held.shift && !held.platform => {
                cx.stop_propagation();
                self.jump_pin(key == "up", cx);
            }
            "end" if here && !held.modified() => self.end_key(window, cx),
            "pageup" | "pagedown" if !held.modified() => self.scroll_page(key, cx),
            _ => {}
        }
    }

    /// Page Up and Page Down in the message field, which hears them first: nothing in it is a page
    /// long, so they go through the chat.
    pub(super) fn pages(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let over = self.card.is_some() || self.viewer.is_some() || self.rail.reel.open;
        if self.at_composer(window, cx) && self.popup.is_none() && !over {
            self.scroll_page(key, cx);
        }
    }

    fn scroll_page(&mut self, key: &str, cx: &mut Context<Self>) {
        self.scrolled_by_hand();
        let page = self.list.viewport_bounds().size.height * 0.85;
        self.list.scroll_by(if key == "pageup" { -page } else { page });
        cx.stop_propagation();
        cx.notify();
    }

    // ---- drawing -------------------------------------------------------------------------------

    pub(super) fn render_dock(
        &mut self,
        window: &mut Window,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ask = self.render_ask(cx);
        let state = self.render_state(t, cx);
        let queue = self.render_queue(t, cx);
        let chips = self.render_chips(t, cx);
        let popup = self.render_popup(t, cx);
        let field = self.render_field(window, t, cx);
        let above = div()
            .id("chat-above")
            .min_h(px(0.0))
            .flex_shrink(1.0)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            .when(self.tasks_open && tasks::words(self.chat()).is_some(), |d| {
                d.child(self.render_tasks(t, cx))
            })
            .when(self.todos_open && !self.chat().todos.is_empty(), |d| {
                d.child(self.render_todos(t))
            })
            .children(self.render_flows(t, cx))
            .children(state)
            .children(ask)
            .children(queue);
        div()
            .flex_none()
            .max_h(gpui::relative(0.8))
            .w_full()
            .flex()
            .justify_center()
            .px(px(tokens::SPACE_LG))
            .pt(px(tokens::SPACE_XS))
            .pb(px(tokens::SPACE_MD))
            .child(
                div()
                    .w_full()
                    .max_w(px(super::COLUMN))
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(tokens::SPACE_SM))
                    .child(above)
                    .children(chips)
                    .children(popup)
                    .child(field),
            )
            .into_any_element()
    }

    /// The small buttons that open what runs beside the conversation and what is to be done.
    fn render_chips(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chat = self.chat();
        let tasks = tasks::words(chat);
        let (agents, commands) = tasks::running(chat);
        let runs = agents + commands > 0;
        let done = chat.todos.iter().filter(|t| t.state == trunkr_chat::model::TodoState::Done);
        let todos = (!chat.todos.is_empty())
            .then(|| format!("{} of {} done", done.count(), chat.todos.len()));
        if tasks.is_none() && todos.is_none() {
            return None;
        }
        let chip = |id: &'static str, on: bool| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .items_center()
                .gap(px(6.0))
                .h(px(24.0))
                .px(px(10.0))
                .rounded_full()
                .border_1()
                .border_color(hsla(t.border))
                .when(on, |d| d.bg(hsla(t.bg_active)))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(t.hover)))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
        };
        Some(
            div()
                .flex()
                .flex_none()
                .gap(px(tokens::SPACE_SM))
                .children(tasks.map(|words| {
                    chip("chat-tasks-chip", self.tasks_open)
                        .map(|d| match runs {
                            true => d.child(trunkr_ui::motion::spinner(
                                "tasks-spin",
                                11.0,
                                hsla(t.text_dim),
                                cx,
                            )),
                            false => d.child(
                                icons::icon(icons::AGENT, 12.0).text_color(hsla(t.text_dim)),
                            ),
                        })
                        .child(words)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.tasks_open = !this.tasks_open;
                            this.tasks_before = false;
                            this.todos_open = false;
                            cx.notify();
                        }))
                }))
                .children(todos.map(|words| {
                    chip("chat-todos-chip", self.todos_open)
                        .child(icons::icon(icons::NOTE, 12.0).text_color(hsla(t.text_dim)))
                        .child(words)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.todos_open = !this.todos_open;
                            this.tasks_open = false;
                            cx.notify();
                        }))
                }))
                .into_any_element(),
        )
    }

    /// One line for what keeps the agent from going on.
    fn render_state(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.signing_in.is_some() {
            return self.render_signing_in(t, cx);
        }
        let chat = self.chat();
        let line = |words: String, about: Option<String>, colour| {
            panel("chat-state", t)
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .px(px(10.0))
                .py(px(6.0))
                .child(icons::icon(icons::ALERT, 14.0).text_color(hsla(colour)))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(cut_text("chat-state-words", words))
                        .children(about.filter(|a| !a.trim().is_empty()).map(|about| {
                            cut_text("chat-state-about", about)
                                .text_size(px(tokens::UI_FONT_XS))
                                .text_color(hsla(t.text_dim))
                        })),
                )
        };
        let terminal = |label: &'static str| {
            Button::new("chat-terminal", label)
                .size(Size::Compact)
                .on_press(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::Asks(ChatAsks::AsTerminal))))
        };
        let warning = t.warning.readable_on(t.bg_elev);
        if let Phase::Ended(why) = &chat.phase {
            let words = format!("{} ended", self.agent.name);
            return Some(
                line(words, Some(why.clone()), t.text_dim)
                    .child(
                        Button::new("chat-restart", "Start again")
                            .variant(ButtonVariant::Primary)
                            .size(Size::Compact)
                            .on_press(cx.listener(|_, _, _, cx| {
                                cx.emit(ChatEvent::Asks(ChatAsks::Restart))
                            })),
                    )
                    .child(terminal("Open as terminal"))
                    .into_any_element(),
            );
        }
        if chat.signed_out {
            let words = format!("{} is signed out", self.agent.name);
            let waits = !self.talk.queue().is_empty();
            let sign_in = Button::new("chat-sign-in-go", "Sign in")
                .variant(ButtonVariant::Primary)
                .size(Size::Compact)
                .on_press(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::Asks(ChatAsks::SignIn))));
            return Some(
                line(words, None, warning)
                    .children(waits.then(|| self.go_on_button("Try now", cx)))
                    .child(sign_in)
                    .into_any_element(),
            );
        }
        if let Some(limit) = &chat.limit {
            let left = limit.until.and_then(|at| at.checked_sub(epoch_now_ms()));
            let about = left.map(|ms| format!("Goes on in {}", time_words(ms)));
            let waits = !self.talk.queue().is_empty();
            return Some(
                line("The plan's limit is reached".into(), about, warning)
                    .children(waits.then(|| self.go_on_button("Try now", cx)))
                    .into_any_element(),
            );
        }
        let held = self.talk.held()?;
        let words = match held {
            Hold::Failed => "It broke off. What waits is not sent yet",
            Hold::Stopped => "Stopped. What waits is not sent yet",
            Hold::Kept => "From before the restart, not sent yet",
        };
        Some(
            line(words.into(), None, t.text_dim)
                .child(self.go_on_button("Send it", cx))
                .into_any_element(),
        )
    }

    /// Lets go what waits.
    fn go_on_button(&self, label: &'static str, cx: &mut Context<Self>) -> Button {
        Button::new("chat-go-on", label).size(Size::Compact).on_press(cx.listener(
            |this, _, _, cx| {
                cx.emit(ChatEvent::Typed);
                this.talk.go_on(epoch_now_ms());
                this.changed(cx);
            },
        ))
    }

    fn render_queue(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let queue = self.talk.queue();
        if queue.is_empty() {
            return None;
        }
        let steers = self.talk.engine.steers();
        let many = queue.len();
        Some(
            panel("chat-queue", t)
                .children(queue.iter().enumerate().map(|(i, queued)| {
                    let id = queued.id;
                    let first = queued.message.text.lines().next().unwrap_or_default().to_owned();
                    let words = match queued.message.images.len() {
                        0 => first,
                        n if first.is_empty() => format!("{n} pictures"),
                        n => format!("{first} (+{n})"),
                    };
                    div()
                        .flex()
                        .items_center()
                        .gap(px(tokens::SPACE_XS))
                        .pl(px(10.0))
                        .pr(px(4.0))
                        .h(px(32.0))
                        .when(i > 0, |d| d.border_t_1().border_color(hsla(t.border)))
                        .child(
                            div()
                                .flex_none()
                                .mr(px(4.0))
                                .text_color(hsla(t.text_faint))
                                .child(if i == 0 { "Next" } else { "Then" }),
                        )
                        .child(div().flex_1().min_w(px(0.0)).child(cut_text(("queued", id), words)))
                        .when(steers && self.chat().working(), |d| {
                            let now = Button::new(("queued-now", id), "Send now")
                                .variant(ButtonVariant::Text)
                                .on_press(cx.listener(move |this, _, _, cx| {
                                    cx.emit(ChatEvent::Typed);
                                    this.talk.send_now(id, epoch_now_ms());
                                    this.changed(cx);
                                }));
                            d.child(match i {
                                0 => Tip::new(("queued-now-tip", id), NOW_TIP, now)
                                    .above()
                                    .into_any_element(),
                                _ => now.into_any_element(),
                            })
                        })
                        .when(many > 1 && i > 0, |d| {
                            d.child(Tip::new(
                                ("queued-up-tip", id),
                                "Earlier",
                                IconButton::svg(("queued-up", id), IconKind::Nav, icons::UP)
                                    .on_press(cx.listener(move |this, _, _, cx| {
                                        this.talk.shift(id, -1);
                                        this.note_face(cx);
                                        cx.notify();
                                    })),
                            ))
                        })
                        .child(Tip::new(
                            ("queued-edit-tip", id),
                            if i + 1 == many { "Edit (Up in an empty field)" } else { "Edit" },
                            IconButton::svg(("queued-edit", id), IconKind::Nav, icons::PENCIL)
                                .on_press(cx.listener(move |this, _, window, cx| {
                                    this.edit_queued(id, window, cx)
                                })),
                        ))
                        .child(Tip::new(
                            ("queued-drop-tip", id),
                            "Remove",
                            IconButton::close(("queued-drop", id), IconKind::Nav).on_press(
                                cx.listener(move |this, _, _, cx| {
                                    this.talk.take(id);
                                    this.note_face(cx);
                                    cx.notify();
                                }),
                            ),
                        ))
                }))
                .into_any_element(),
        )
    }

    /// Takes a waiting message back into the field, in front of what stands there.
    pub(super) fn edit_queued(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(message) = self.talk.take(id) else { return };
        self.into_field(message, cx);
        window.focus(&self.composer.focus_handle(cx), cx);
        cx.notify();
    }

    fn render_popup(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let popup = self.popup.as_ref()?;
        let file = popup.offer == Offer::File;
        Some(
            panel("chat-popup", t)
                .flex_none()
                .p(px(4.0))
                .children(popup.hits.iter().enumerate().map(|(i, (word, about))| {
                    div()
                        .id(("chat-hit", i))
                        .flex()
                        .items_center()
                        .gap(px(tokens::SPACE_MD))
                        .h(px(26.0))
                        .px(px(tokens::SPACE_SM))
                        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                        .when(i == popup.at, |d| d.bg(hsla(t.bg_active)))
                        .cursor_pointer()
                        .hover(|s| s.bg(hsla(t.hover)))
                        .child(
                            cut_text(("chat-hit-word", i), word.clone())
                                .when(!file, |d| d.flex_none()),
                        )
                        .child(
                            cut_text(("chat-hit-about", i), first_line(about))
                                .flex_1()
                                .text_color(hsla(t.text_dim)),
                        )
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.take_hit(i, window, cx)),
                        )
                }))
                .into_any_element(),
        )
    }

    fn render_field(
        &mut self,
        window: &mut Window,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.composer.update(cx, |area, _| area.set_foot(FOOT, 1));
        let working = self.chat().working();
        let empty = self.shots.is_empty() && self.composer.read(cx).text(cx).trim().is_empty();
        let small = |icon, colour| icons::icon(icon, 13.0).text_color(hsla(colour));
        let foot = div()
            .absolute()
            .left(px(6.0))
            .right(px(6.0))
            .bottom(px(6.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .text_size(px(tokens::UI_FONT_XS))
            .child(Tip::new(
                "chat-attach-tip",
                "Add files or pictures",
                IconButton::svg("chat-attach", IconKind::Nav, icons::PLUS)
                    .on_press(cx.listener(|this, _, window, cx| this.pick_files(window, cx))),
            ))
            .child(self.render_pick(window, t, cx))
            .child(div().flex_1())
            .children(self.render_ring(t, cx))
            .when(working, |d| {
                d.child(
                    round("chat-stop", t.bg_active, t)
                        .child(div().size(px(9.0)).rounded(trunkr_ui::rpx(2.0)).bg(hsla(t.text)))
                        .tooltip_of("Stop (Esc, Esc)")
                        .on_press(cx.listener(|this, _: &ClickEvent, _, cx| this.stop(cx))),
                )
            })
            .when(!working || !empty, |d| {
                let tip = if working { "Send when it is done (Enter)" } else { "Send (Enter)" };
                d.child(
                    round("chat-send", if empty { t.bg_active } else { t.accent }, t)
                        .child(small(
                            icons::UP,
                            if empty { t.text_faint } else { t.accent_contrast },
                        ))
                        .tooltip_of(tip)
                        .on_press(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.submit(false, window, cx)
                        })),
                )
            });
        let at = self.field_at.clone();
        div()
            .flex_none()
            .children((!self.shots.is_empty()).then(|| self.render_shots(t, cx)))
            .children(self.render_again(t, cx))
            .child(
                div()
                    .relative()
                    .child(self.composer.clone())
                    .child(foot)
                    .child(
                        gpui::canvas(move |b, _, _| at.set(b), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    )
                    .children(self.render_esc(t, cx)),
            )
            .child(self.render_ground(t, cx))
            .into_any_element()
    }

    /// The pictures that go along, as they are and not cut.
    fn render_shots(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_wrap()
            .gap(px(tokens::SPACE_SM))
            .pb(px(tokens::SPACE_SM))
            .children(self.shots.iter().map(|shot| {
                let id = shot.id;
                let group = SharedString::from(format!("shot-{id}"));
                let drop = div()
                    .id(("shot-drop", id))
                    .debug_selector(|| "shot-drop".into())
                    .absolute()
                    .top(px(-6.0))
                    .right(px(-6.0))
                    .size(px(18.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(hsla(t.bg_elev))
                    .border_1()
                    .border_color(hsla(t.border_active))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(t.bg_active)))
                    .child(icons::icon(icons::CLOSE, 9.0).text_color(hsla(t.text)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.shots.retain(|s| s.id != id);
                        this.note_face(cx);
                        cx.notify();
                    }));
                div()
                    .group(group.clone())
                    .relative()
                    .child(
                        img(shot.small.clone())
                            .h(px(56.0))
                            .max_w(px(160.0))
                            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                            .border_1()
                            .border_color(hsla(t.border))
                            .object_fit(gpui::ObjectFit::Cover),
                    )
                    .child(div().invisible().group_hover(group, |s| s.visible()).child(drop))
            }))
            .into_any_element()
    }

    fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        };
        let picked = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update_in(cx, |this, window, cx| this.attach(paths, window, cx));
            }
        })
        .detach();
    }
}

/// The round button at the field's end.
struct Round {
    id: &'static str,
    body: gpui::Stateful<gpui::Div>,
    tip: SharedString,
}

fn round(id: &'static str, ground: trunkr_core::chrome::Rgba, _: &ChromeTheme) -> Round {
    let body = div()
        .id(id)
        .debug_selector(move || id.into())
        .flex_none()
        .size(px(26.0))
        .ml(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(hsla(ground))
        .cursor_pointer()
        .hover(|s| s.opacity(0.85));
    Round { id, body, tip: SharedString::default() }
}

impl Round {
    fn child(mut self, child: impl IntoElement) -> Round {
        self.body = self.body.child(child);
        self
    }

    fn tooltip_of(mut self, words: &'static str) -> Round {
        self.tip = words.into();
        self
    }

    fn on_press(
        self,
        press: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> impl IntoElement {
        Tip::new((self.id, 1_u64), self.tip, self.body.on_click(press)).above()
    }
}

/// `/word` as the whole text so far, or `@word` after a gap: which, and where it begins.
fn being_typed(before: &str) -> Option<(Offer, usize)> {
    if before.starts_with('/') && !before.contains(char::is_whitespace) {
        return Some((Offer::Command, 0));
    }
    let word = before
        .rfind(char::is_whitespace)
        .map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8));
    before[word..].starts_with('@').then_some((Offer::File, word))
}

/// A file as a message names it.
fn mention(path: &str) -> String {
    match path.contains(char::is_whitespace) {
        true => format!("@\"{path}\""),
        false => format!("@{path}"),
    }
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

fn is_picture(path: &Path) -> bool {
    let end = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    matches!(end.as_deref(), Some("png" | "jpg" | "jpeg" | "gif" | "webp"))
}

/// A picture as the agents take it: one of their four formats, not too large in pixels or bytes.
fn fit(bytes: &[u8]) -> Option<(&'static str, ImageFormat, Vec<u8>)> {
    let format = image::guess_format(bytes).ok()?;
    let reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let (width, height) = reader.into_dimensions().ok()?;
    if u64::from(width) * u64::from(height) > trunkr_core::pasted_images::MAX_PASTED_IMAGE_PIXELS {
        return None;
    }
    let as_it_is = match format {
        image::ImageFormat::Png => Some(("image/png", ImageFormat::Png)),
        image::ImageFormat::Jpeg => Some(("image/jpeg", ImageFormat::Jpeg)),
        image::ImageFormat::Gif => Some(("image/gif", ImageFormat::Gif)),
        image::ImageFormat::WebP => Some(("image/webp", ImageFormat::Webp)),
        _ => None,
    };
    if let Some((mime, format)) = as_it_is
        && width.max(height) <= SIDE
        && bytes.len() <= SHOT_BYTES
    {
        return Some((mime, format, bytes.to_vec()));
    }
    let mut picture = image::load_from_memory_with_format(bytes, format).ok()?;
    if width.max(height) > SIDE {
        picture = picture.resize(SIDE, SIDE, image::imageops::FilterType::Triangle);
    }
    let write = |picture: &image::DynamicImage, format| {
        let mut out = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut out, format).ok()?;
        Some(out.into_inner())
    };
    let png = write(&picture, image::ImageFormat::Png)?;
    if png.len() <= SHOT_BYTES {
        return Some(("image/png", ImageFormat::Png, png));
    }
    let flat = image::DynamicImage::ImageRgb8(picture.to_rgb8());
    let jpeg = write(&flat, image::ImageFormat::Jpeg)?;
    (jpeg.len() <= SHOT_BYTES).then_some(("image/jpeg", ImageFormat::Jpeg, jpeg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slash_counts_only_at_the_start_and_an_at_only_after_a_gap() {
        let typed = |text| being_typed(text).map(|(offer, at)| (offer == Offer::Command, at));
        assert_eq!(typed("/com"), Some((true, 0)));
        assert_eq!(typed("/compact now"), None);
        assert_eq!(typed("see /com"), None);
        assert_eq!(typed("@"), Some((false, 0)));
        assert_eq!(typed("look at\n@src/ma"), Some((false, 8)));
        assert_eq!(typed("me@example.org"), None);
        assert_eq!(typed(""), None);
    }

    #[test]
    fn a_large_picture_becomes_smaller() {
        let picture = image::DynamicImage::new_rgb8(4000, 100);
        let mut out = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut out, image::ImageFormat::Png).unwrap();
        let (mime, _, bytes) = fit(&out.into_inner()).unwrap();
        let small = image::load_from_memory(&bytes).unwrap();
        assert_eq!((mime, small.width(), small.height()), ("image/png", 2000, 50));
        assert!(fit(b"no picture").is_none());
    }
}
