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
use trunkr_chat::model::{Outcome, Phase};
use trunkr_chat::rows::time_words;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::placement::Align;
use trunkr_core::zoom::zoom_intent;
use trunkr_ui::text_input_actions as text;
use trunkr_ui::{
    Button, ButtonVariant, IconButton, IconKind, MenuFamily, MenuItem, Size, Tip, cut_text,
    flash_refused, hsla, menu_anchor, open_dropdown_above,
};

use super::entry::tokens_words;
use super::tasks::panel;
use super::{ChatEvent, ChatView, tasks};
use crate::icons;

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

/// A picture that goes along with the next message.
pub(super) struct Shot {
    id: u64,
    image: Image,
    small: Arc<Picture>,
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
    fn at_composer(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.composer.focus_handle(cx).is_focused(window)
    }

    /// The text changed: whether a `/` or an `@` is being typed at the caret.
    pub(super) fn typed(&mut self, cx: &mut Context<Self>) {
        let was = self.popup.take();
        let (all, caret) = {
            let input = self.composer.read(cx).input().read(cx);
            (input.text(), input.selection())
        };
        if self.recalled.is_some_and(|i| self.said.get(i).is_none_or(|s| *s != *all)) {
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
            return;
        }
        if !self.shots.is_empty() && !self.talk.engine.takes_images() {
            let words = format!("{} takes no pictures", self.agent.name);
            return flash_refused(window, cx, words);
        }
        let images = self.shots.drain(..).map(|shot| shot.image).collect();
        if !text.is_empty() && self.said.last() != Some(&text) {
            self.said.push(text.clone());
        }
        self.recalled = None;
        self.popup = None;
        self.forget_files();
        self.composer.update(cx, |area, cx| area.set_text("", cx));
        self.place = None;
        self.talk.submit(Message { text, images }, now, epoch_now_ms());
        cx.emit(ChatEvent::Typed);
        cx.emit(ChatEvent::Prompted);
        if matches!(self.chat().phase, Phase::Ended(_)) {
            // It waits in the queue, and goes out once the agent is back.
            cx.emit(ChatEvent::Restart);
        }
        self.changed(cx);
        self.go_to_end(cx);
    }

    pub(super) fn up(&mut self, _: &text::Up, window: &mut Window, cx: &mut Context<Self>) {
        if !self.at_composer(window, cx) {
            return;
        }
        if let Some(popup) = &mut self.popup {
            popup.at = (popup.at + popup.hits.len() - 1) % popup.hits.len();
            cx.stop_propagation();
            return cx.notify();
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
        let text = at.and_then(|i| self.said.get(i).cloned()).unwrap_or_default();
        self.composer.update(cx, |area, cx| area.set_text(&text, cx));
        cx.notify();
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

    fn add_shot(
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
                let image = Image { mime: mime.to_owned(), base64, path };
                let small = Arc::new(Picture::from_bytes(format, bytes));
                let id = this.shots.last().map_or(0, |s| s.id + 1);
                this.shots.push(Shot { id, image, small });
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
        match key {
            "f" if held.secondary() && !held.alt && !held.shift => {
                cx.stop_propagation();
                self.open_find(window, cx);
            }
            "escape" if !held.modified() => {
                if self.composer.read(cx).is_composing(cx) {
                    return;
                }
                if self.popup.take().is_some() || self.find.take().is_some() {
                    window.focus(&self.composer.focus_handle(cx), cx);
                } else if self.tasks_open || self.todos_open {
                    (self.tasks_open, self.todos_open) = (false, false);
                } else if self.place.is_some() {
                    self.go_to(None, cx);
                } else if self.pick.take().is_some() {
                } else if self.chat().working() {
                    self.stop(cx);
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
            "enter" if here && held.secondary() && !held.alt && !held.shift => {
                cx.stop_propagation();
                self.submit(true, window, cx);
            }
            "up" | "down" if held.alt && !held.shift && !held.control && !held.platform => {
                cx.stop_propagation();
                self.jump(key == "up", cx);
            }
            "pageup" | "pagedown" if !held.modified() => {
                let page = self.list.viewport_bounds().size.height * 0.85;
                self.list.scroll_by(if key == "pageup" { -page } else { page });
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }

    // ---- drawing -------------------------------------------------------------------------------

    pub(super) fn render_dock(&mut self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let ask = self.render_ask(cx);
        let state = self.render_state(t, cx);
        let queue = self.render_queue(t, cx);
        let chips = self.render_chips(t, cx);
        let popup = self.render_popup(t, cx);
        let field = self.render_field(t, cx);
        let above = div()
            .id("chat-above")
            .min_h(px(0.0))
            .flex_shrink(1.0)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            .when(self.tasks_open && self.chat().tasks.iter().any(|t| t.listed()), |d| {
                d.child(self.render_tasks(t, cx))
            })
            .when(self.todos_open && !self.chat().todos.is_empty(), |d| {
                d.child(self.render_todos(t))
            })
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
                .on_press(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::AsTerminal)))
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
                            .on_press(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::Restart))),
                    )
                    .child(terminal("Open as terminal"))
                    .into_any_element(),
            );
        }
        if chat.signed_out {
            let words = format!("{} is signed out", self.agent.name);
            return Some(line(words, None, warning).child(terminal("Sign in")).into_any_element());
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
            Outcome::Failed => "It broke off. What waits is not sent yet",
            _ => "Stopped. What waits is not sent yet",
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
                            d.child(
                                Button::new(("queued-now", id), "Send now")
                                    .variant(ButtonVariant::Text)
                                    .on_press(cx.listener(move |this, _, _, cx| {
                                        cx.emit(ChatEvent::Typed);
                                        this.talk.send_now(id, epoch_now_ms());
                                        this.changed(cx);
                                    })),
                            )
                        })
                        .when(many > 1 && i > 0, |d| {
                            d.child(Tip::new(
                                ("queued-up-tip", id),
                                "Earlier",
                                IconButton::svg(("queued-up", id), IconKind::Nav, icons::UP)
                                    .on_press(cx.listener(move |this, _, _, cx| {
                                        this.talk.shift(id, -1);
                                        cx.notify();
                                    })),
                            ))
                        })
                        .child(Tip::new(
                            ("queued-edit-tip", id),
                            "Edit",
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
                                    cx.notify();
                                }),
                            ),
                        ))
                }))
                .into_any_element(),
        )
    }

    /// Takes a waiting message back into the field, in front of what stands there.
    fn edit_queued(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(message) = self.talk.take(id) else { return };
        let was = self.composer.read(cx).text(cx).to_string();
        let gap = if was.trim().is_empty() { "" } else { "\n\n" };
        let text = format!("{}{gap}{was}", message.text);
        self.composer.update(cx, |area, cx| area.replace_text(&text, cx));
        for image in message.images {
            let format = match image.mime.as_str() {
                "image/jpeg" => ImageFormat::Jpeg,
                "image/gif" => ImageFormat::Gif,
                "image/webp" => ImageFormat::Webp,
                _ => ImageFormat::Png,
            };
            let bytes = base64::engine::general_purpose::STANDARD.decode(&image.base64);
            let small = Arc::new(Picture::from_bytes(format, bytes.unwrap_or_default()));
            let id = self.shots.last().map_or(0, |s| s.id + 1);
            self.shots.push(Shot { id, image, small });
        }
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

    fn render_field(&mut self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        self.composer.update(cx, |area, _| area.set_foot(FOOT, 1));
        let working = self.chat().working();
        let empty = self.shots.is_empty() && self.composer.read(cx).text(cx).trim().is_empty();
        let narrow = self.list.viewport_bounds().size.width < px(420.0);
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
            .children(self.model_words().map(|words| {
                chip("chat-model", t)
                    .child(cut_text("chat-model-words", words))
                    .child(small(icons::CHEVRON, t.text_faint))
                    .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                        let items = this.model_menu(cx);
                        open_dropdown_above(window, cx, MenuFamily::Floating, e.position(), items);
                    }))
            }))
            .children(self.mode_now().map(|(words, full)| {
                let colour = if full { t.warning.readable_on(t.bg_elev) } else { t.text_dim };
                chip("chat-mode", t)
                    .text_color(hsla(colour))
                    .child(cut_text("chat-mode-words", words))
                    .child(small(icons::CHEVRON, t.text_faint))
                    .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                        let items = this.mode_menu(cx);
                        open_dropdown_above(window, cx, MenuFamily::Floating, e.position(), items);
                    }))
            }))
            .child(div().flex_1())
            .children(self.context_words().filter(|_| !narrow || !working).map(|(words, high)| {
                let colour = if high { t.warning.readable_on(t.bg_elev) } else { t.text_dim };
                chip("chat-context", t).text_color(hsla(colour)).child(words).on_click(cx.listener(
                    |this, e: &ClickEvent, window, cx| {
                        let items = this.context_menu(cx);
                        open_dropdown_above(window, cx, MenuFamily::Floating, e.position(), items);
                    },
                ))
            }))
            .when(working, |d| {
                d.child(
                    round("chat-stop", t.bg_active, t)
                        .child(div().size(px(9.0)).rounded(trunkr_ui::rpx(2.0)).bg(hsla(t.text)))
                        .tooltip_of("Stop (Esc)")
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
        div()
            .flex_none()
            .children((!self.shots.is_empty()).then(|| self.render_shots(t, cx)))
            .child(div().relative().child(self.composer.clone()).child(foot))
            .into_any_element()
    }

    fn render_shots(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_wrap()
            .gap(px(tokens::SPACE_SM))
            .pb(px(tokens::SPACE_SM))
            .children(self.shots.iter().map(|shot| {
                let id = shot.id;
                div()
                    .relative()
                    .size(px(56.0))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                    .border_1()
                    .border_color(hsla(t.border))
                    .overflow_hidden()
                    .child(img(shot.small.clone()).size_full().object_fit(gpui::ObjectFit::Cover))
                    .child(div().absolute().top_0().right_0().bg(hsla(t.bg_elev)).child(
                        IconButton::close(("shot-drop", id), IconKind::Nav).on_press(cx.listener(
                            move |this, _, _, cx| {
                                this.shots.retain(|s| s.id != id);
                                cx.notify();
                            },
                        )),
                    ))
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

    /// `Opus · high`.
    fn model_words(&self) -> Option<String> {
        let chat = self.chat();
        let id = chat.model.as_deref()?;
        let model = chat.models.iter().find(|m| m.id == id || m.resolved == id);
        let name = model.map_or(id, |m| m.name.as_str());
        Some(match chat.effort.as_deref().filter(|e| !e.is_empty()) {
            Some(effort) => format!("{name} \u{b7} {effort}"),
            None => name.to_owned(),
        })
    }

    fn model_menu(&self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let chat = self.chat();
        let now = chat.model.as_deref();
        let this = cx.weak_entity();
        let is = |m: &trunkr_chat::model::Model| now == Some(&m.id) || now == Some(&m.resolved);
        let mut items: Vec<MenuItem> = chat
            .models
            .iter()
            .map(|m| {
                let (this, id) = (this.clone(), m.id.clone());
                let item = MenuItem::item(m.name.clone(), move |_, cx| {
                    let _ = this.update(cx, |this, cx| this.set_model(&id, cx));
                });
                let item = if m.about.is_empty() { item } else { item.tip(m.about.clone()) };
                item.current(is(m))
            })
            .collect();
        let efforts = chat.models.iter().find(|m| is(m)).map(|m| m.efforts.clone());
        if let Some(efforts) = efforts.filter(|e| !e.is_empty()) {
            items.push(MenuItem::Separator);
            items.push(MenuItem::Head("Effort".into()));
            items.extend(efforts.into_iter().map(|effort| {
                let (this, word) = (this.clone(), effort.clone());
                let on = chat.effort.as_deref() == Some(&effort);
                MenuItem::item(effort, move |_, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.talk.engine.set_now(epoch_now_ms());
                        this.talk.engine.set_effort(&word);
                        this.changed(cx);
                    });
                })
                .current(on)
            }));
        }
        if items.is_empty() {
            items.push(MenuItem::Note("It offers no other model".into()));
        }
        items
    }

    fn mode_now(&self) -> Option<(String, bool)> {
        let chat = self.chat();
        let id = chat.mode.as_deref()?;
        let mode = chat.modes.iter().find(|m| m.id == id);
        Some(mode.map_or((id.to_owned(), false), |m| (m.name.clone(), m.full)))
    }

    fn mode_menu(&self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let chat = self.chat();
        let this = cx.weak_entity();
        chat.modes
            .iter()
            .map(|mode| {
                let (this, id) = (this.clone(), mode.id.clone());
                let item = MenuItem::item(mode.name.clone(), move |_, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.talk.engine.set_now(epoch_now_ms());
                        this.talk.engine.set_mode(&id);
                        this.changed(cx);
                    });
                });
                let item = if mode.about.is_empty() { item } else { item.tip(mode.about.clone()) };
                let item = if mode.full { item.danger() } else { item };
                item.current(chat.mode.as_deref() == Some(&mode.id))
            })
            .collect()
    }

    /// `34 %` of the context window, and whether little is left.
    fn context_words(&self) -> Option<(String, bool)> {
        let (used, size) = self.chat().context.filter(|(_, size)| *size > 0)?;
        let part = (used * 100 / size).min(100);
        Some((format!("{part} %"), part >= 80))
    }

    fn context_menu(&mut self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let chat = self.chat();
        let mut items = Vec::new();
        if let Some((used, size)) = chat.context {
            let words = format!("{} of {} tokens in use", tokens_words(used), tokens_words(size));
            items.push(MenuItem::Note(words.into()));
        }
        for (name, part) in [("5 hours", chat.plan.0), ("7 days", chat.plan.1)] {
            if let Some(part) = part {
                items.push(MenuItem::Note(format!("Plan, {name}: {part} %").into()));
            }
        }
        if chat.commands.iter().any(|c| c.name == "compact") {
            let this = cx.weak_entity();
            items.push(MenuItem::Separator);
            items.push(MenuItem::item("Summarise the conversation", move |_, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.tell("/compact", cx);
                });
            }));
        }
        self.talk.engine.set_now(epoch_now_ms());
        self.talk.engine.refresh();
        self.changed(cx);
        items
    }
}

/// A switch under the text: words that open a menu.
fn chip(id: &'static str, t: &ChromeTheme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .relative()
        .flex()
        .items_center()
        .gap(px(3.0))
        .h(px(24.0))
        .min_w(px(0.0))
        .max_w(px(220.0))
        .px(px(7.0))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
        .cursor_pointer()
        .text_color(hsla(t.text_dim))
        .hover(|s| s.bg(hsla(t.hover)))
        .child(menu_anchor(Align::Left))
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
