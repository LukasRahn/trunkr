//! What stands under the conversation: what runs beside it, what the agent asks, what waits to be
//! sent, and the message field with its `/` and `@`, its pictures and its switches.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, ClickEvent, ClipboardEntry, Context, Focusable, Image as Picture,
    ImageFormat, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, StyledImage, Window, div, img, px,
};
use trunkr_chat::engine::{Image, Message};
use trunkr_chat::model::Phase;
use trunkr_chat::rows::time_words;
use trunkr_chat::talk::Hold;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::zoom::zoom_intent;
use trunkr_ui::text_input_actions as text;
use trunkr_ui::{
    Button, ButtonVariant, IconButton, IconKind, Size, Tip, cut_text, flash_refused, hsla,
};

use super::pictures::Which;
use super::tasks::panel;
use super::{ChatEvent, ChatView, tasks};
use crate::icons;
use crate::pane::ChatAsks;

/// The room under the text for the buttons.
const FOOT: f32 = 30.0;
/// Pictures in one message.
const SHOTS: usize = 10;
/// A picture's longer side at most: larger ones are read no better, and some are refused.
const SIDE: u32 = 2000;
/// A picture's bytes at most, before they become text.
const SHOT_BYTES: usize = 3_500_000;
/// A picture file larger than this is not read.
const SHOT_FILE: u64 = 40_000_000;

const NOW_TIP: &str = "Ctrl+Enter in an empty field";

/// A picture that goes along with the next message: it has its place before it is read.
pub(super) struct Shot {
    pub id: u64,
    pub read: Option<(Image, Arc<Picture>)>,
}

impl ChatView {
    pub(super) fn at_composer(&self, window: &Window, cx: &gpui::App) -> bool {
        self.composer.focus_handle(cx).is_focused(window)
    }

    pub(super) fn enter(&mut self, _: &text::Enter, window: &mut Window, cx: &mut Context<Self>) {
        if !self.at_composer(window, cx) || self.composer.read(cx).is_composing(cx) {
            return;
        }
        cx.stop_propagation();
        if !self.enter_opens(cx) && !self.enter_takes(window, cx) {
            self.submit(false, window, cx);
        }
    }

    /// Sends what stands in the field. `now`: into what the agent does right now, else it waits.
    fn submit(&mut self, now: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).text(cx).trim().to_owned();
        if text.is_empty() && self.shots.is_empty() && self.pasted.is_empty() {
            if now {
                self.send_next(cx);
            }
            return;
        }
        if !self.shots.is_empty() && !self.talk.engine.takes_images() {
            let words = format!("{} takes no pictures", self.agent.name);
            return flash_refused(window, cx, words);
        }
        if self.shots.iter().any(|shot| shot.read.is_none()) {
            self.sends = Some(now);
            return;
        }
        self.sends = None;
        let images = self.shots.drain(..).filter_map(|shot| Some(shot.read?.0)).collect();
        let pasted = self.pasted.drain(..).map(|pasted| pasted.text).collect();
        self.from_pages.are_sent();
        let message = Message { text, images, pasted };
        self.recalled = None;
        self.brought.clear();
        self.popup = None;
        self.forget_files();
        self.composer.update(cx, |area, cx| area.set_text("", cx));
        self.goes(message, now, cx);
    }

    /// `message` is the user's own and goes to the agent.
    pub(super) fn goes(&mut self, message: Message, now: bool, cx: &mut Context<Self>) {
        self.note_said(&message);
        // What came meanwhile was read.
        self.away.since = None;
        self.place = None;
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
            popup.step(true);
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
            popup.step(false);
            cx.stop_propagation();
            return cx.notify();
        }
        if let Some(at) = self.recalled {
            cx.stop_propagation();
            self.recall((at + 1 < self.said.len()).then_some(at + 1), cx);
        }
    }

    /// A picture on the clipboard goes along, and so does a long text; any other goes where it
    /// always goes.
    pub(super) fn paste(&mut self, _: &text::Paste, window: &mut Window, cx: &mut Context<Self>) {
        if !self.at_composer(window, cx) {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else { return };
        if let Some(text) = crate::pane::clipboard_text(&item) {
            if super::pasted::is_long(&text) {
                cx.stop_propagation();
                self.add_pasted(text, cx);
            }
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
        if self.shots.len() >= SHOTS {
            return flash_refused(window, cx, "No more pictures fit");
        }
        let id = self.next_id();
        self.shots.push(Shot { id, read: None });
        self.note_face(cx);
        cx.notify();
        let work = cx.background_spawn(async move {
            let (mime, format, bytes) = fit(&read()?)?;
            let base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            let image = Image { mime: mime.to_owned(), base64: base64.into(), path };
            Some((image, Arc::new(Picture::from_bytes(format, bytes))))
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Taken away meanwhile.
                let Some(at) = this.shots.iter().position(|shot| shot.id == id) else { return };
                if done.is_some() {
                    this.shots[at].read = done;
                } else {
                    // The words may be about it: they wait for another Enter.
                    this.shots.remove(at);
                    this.sends = None;
                    flash_refused(window, cx, "Could not read the picture");
                }
                this.note_face(cx);
                cx.notify();
                if let Some(now) = this.sends {
                    this.submit(now, window, cx);
                }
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
        if self.covered(cx) {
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
            // With Cmd these two are the pane's on a Mac.
            "d" if held.control && !held.platform && !held.alt && !held.shift => {
                cx.stop_propagation();
                self.last_changes(window, cx);
            }
            "escape" if !held.modified() => {
                if self.composer.read(cx).is_composing(cx) {
                    return;
                }
                if self.popup.take().is_some() {
                    window.focus(&self.composer.focus_handle(cx), cx);
                } else if self.leave_page(cx) {
                } else if here && self.recalled.is_some() {
                    self.recall(None, cx);
                } else if self.tasks_open || self.todos_open {
                    (self.tasks_open, self.todos_open) = (false, false);
                } else if self.place.is_some() {
                    self.go_to(None, cx);
                } else if self.pick.take().is_some() {
                } else if self.can_stop() {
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
                if self.tab_takes(window, cx) {
                    cx.stop_propagation();
                }
            }
            "tab" if here && held.shift && !held.alt && !held.control && !held.platform => {
                cx.stop_propagation();
                self.next_mode(cx);
            }
            "enter" if here && held.control && !held.platform && !held.alt && !held.shift => {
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
                self.jump_mark(key == "up", cx);
            }
            "end" if here && !held.modified() => self.end_key(window, cx),
            "pageup" | "pagedown" if !held.modified() => self.scroll_page(key, cx),
            _ => {}
        }
    }

    /// Page Up and Page Down in the message field, which hears them first: nothing in it is a page
    /// long, so they go through the chat.
    pub(super) fn pages(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let over = self.covered(cx) || self.rail.reel.open;
        if !self.at_composer(window, cx) || over {
            return;
        }
        if let Some(popup) = &mut self.popup {
            popup.page(key == "pageup");
            cx.stop_propagation();
            return cx.notify();
        }
        self.scroll_page(key, cx);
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
        let ask = self.ask_here(cx);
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
            .track_scroll(&self.above)
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            // First, so that nothing opened beside it pushes it out of sight.
            .children(ask)
            .when(self.tasks_open && tasks::words(self.chat()).is_some(), |d| {
                d.child(self.render_tasks(t, cx))
            })
            .when(self.todos_open && !self.chat().todos.is_empty(), |d| {
                d.child(self.render_todos(t))
            })
            .children(self.render_flows(t, cx))
            .children(state)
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
        let line_with = |icon, words: String, about: Option<String>, colour| {
            panel("chat-state", t)
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .px(px(10.0))
                .py(px(6.0))
                .child(icons::icon(icon, 14.0).text_color(hsla(colour)))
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
        let line = |words, about, colour| line_with(icons::ALERT, words, about, colour);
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
        if let Some(limit) = chat.limit.as_ref().filter(|_| !self.face.limit.get()) {
            let left = limit.until.and_then(|at| at.checked_sub(epoch_now_ms()));
            let waits = !self.talk.queue().is_empty();
            // What is from before waits for the user even then.
            let what = if self.talk.goes_on() { "Goes on in" } else { "Resets in" };
            let about = left.map(|ms| format!("{what} {}", time_words(ms)));
            return Some(
                line("The plan's limit is reached".into(), about, warning)
                    .children(waits.then(|| self.go_on_button("Try now", cx)))
                    .into_any_element(),
            );
        }
        let held = self.talk.held()?;
        let (icon, words) = match held {
            Hold::Failed => (icons::ALERT, "It broke off. What waits is not sent yet"),
            Hold::Stopped => (icons::PAUSE, "Stopped. What waits is not sent yet"),
            Hold::Kept => (icons::PAUSE, "From before, not sent yet"),
        };
        Some(
            line_with(icon, words.into(), None, t.text_dim)
                .child(self.go_on_button("Send it", cx))
                .into_any_element(),
        )
    }

    /// Lets go what waits.
    fn go_on_button(&self, label: &'static str, cx: &mut Context<Self>) -> Button {
        let go_on = cx.listener(|this, _, _, cx| this.let_go(cx));
        Button::new("chat-go-on", label).size(Size::Compact).on_press(go_on)
    }

    /// What waits goes out now: after a stop, or to try whether a limit still holds.
    pub(crate) fn let_go(&mut self, cx: &mut Context<Self>) {
        cx.emit(ChatEvent::Typed);
        self.goes_out(cx);
    }

    /// The same by nobody's hand, once a limit is over.
    pub(crate) fn goes_out(&mut self, cx: &mut Context<Self>) {
        self.talk.go_on(epoch_now_ms());
        self.changed(cx);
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
                    let words = in_a_line(&queued.message);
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
        self.put_in_field(message, cx);
        window.focus(&self.composer.focus_handle(cx), cx);
        cx.notify();
    }

    fn render_field(
        &mut self,
        window: &mut Window,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // On the page of a subagent it is still the main one that hears it.
        let to = if self.place.is_some() { "the main agent" } else { self.agent.name };
        self.composer.update(cx, |area, cx| {
            area.set_foot(FOOT, 1);
            area.set_placeholder(format!("Message {to}").into(), cx);
        });
        let working = self.chat().working();
        let empty = self.has_no_draft(cx);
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
                "Add files, pictures or a prompt",
                div()
                    .relative()
                    .child(
                        IconButton::svg("chat-attach", IconKind::Nav, icons::PLUS).on_press(
                            cx.listener(|this, _, window, cx| this.open_adds(window, cx)),
                        ),
                    )
                    .child(trunkr_ui::menu_anchor(trunkr_core::placement::Align::Left)),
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
            .children(
                (!self.shots.is_empty() || !self.pasted.is_empty())
                    .then(|| self.render_shots(t, cx)),
            )
            .children(self.render_again(t, cx))
            .child(
                div()
                    .relative()
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::field_press))
                    .child(self.composer.clone())
                    .child(foot)
                    .child(
                        gpui::canvas(move |b, _, _| at.set(b), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    )
                    .children(self.render_glow(t, cx))
                    .children(self.render_esc(t, cx)),
            )
            .child(self.render_ground(t, cx))
            .into_any_element()
    }

    /// The cross on what goes along, which shows while the pointer is over that.
    pub(super) fn drop_mark(
        &self,
        id: impl Into<gpui::ElementId>,
        t: &ChromeTheme,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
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
    }

    /// What goes along: the pictures, as they are and not cut, and the pasted texts.
    fn render_shots(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let shots: Vec<AnyElement> = self
            .shots
            .iter()
            .map(|shot| {
                let id = shot.id;
                let group = SharedString::from(format!("shot-{id}"));
                let drop = self
                    .drop_mark(("shot-drop", id), t)
                    .debug_selector(|| "shot-drop".into())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.shots.retain(|s| s.id != id);
                        this.sends = None;
                        this.note_face(cx);
                        cx.notify();
                    }));
                let picture = shot.read.as_ref().map(|(_, small)| {
                    let picture = img(small.clone())
                        .h(px(56.0))
                        .max_w(px(160.0))
                        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                        .border_1()
                        .border_color(hsla(t.border))
                        .object_fit(gpui::ObjectFit::Cover);
                    div()
                        .id(("shot", id))
                        .debug_selector(|| "chat-shot".into())
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.88))
                        .child(picture)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_viewer(&Which::Shot(id), window, cx)
                        }))
                        .into_any_element()
                });
                let empty = || {
                    div()
                        .size(px(56.0))
                        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                        .border_1()
                        .border_color(hsla(t.border))
                        .bg(hsla(t.bg_elev))
                        .into_any_element()
                };
                div()
                    .group(group.clone())
                    .relative()
                    .child(picture.unwrap_or_else(empty))
                    .child(drop.invisible().group_hover(group, |s| s.visible()))
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_wrap()
            .gap(px(tokens::SPACE_SM))
            .pb(px(tokens::SPACE_SM))
            .children(shots)
            .children(self.render_pasted(t, cx))
            .into_any_element()
    }

    pub(super) fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

/// `message` as its line in the queue: its first words, and how much goes along with it.
fn in_a_line(message: &Message) -> String {
    let more = message.images.len() + message.pasted.len();
    let first = message.text.lines().next().unwrap_or_default();
    match (more, message.images.len(), message.pasted.first()) {
        (0, ..) => first.to_owned(),
        (1, _, Some(pasted)) if first.is_empty() => super::pasted::name(pasted),
        (1, 1, _) if first.is_empty() => "1 picture".to_owned(),
        (n, m, _) if first.is_empty() && n == m => format!("{n} pictures"),
        (n, ..) if first.is_empty() => format!("{n} texts and pictures"),
        (n, ..) => format!("{first} (+{n})"),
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

/// A file as a message names it.
pub(super) fn mention(path: &str) -> String {
    match path.contains(char::is_whitespace) {
        true => format!("@\"{path}\""),
        false => format!("@{path}"),
    }
}

pub(super) fn is_picture(path: &Path) -> bool {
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

    /// WHEN the pane's own line says that the plan's limit is reached THEN the chat does not say it
    /// too; alone it does, and "Goes on" only where something waits.
    #[gpui::test]
    fn a_limit_is_told_once(cx: &mut gpui::TestAppContext) {
        let mut chat = super::super::standing::chat(cx);
        let told = |chat: &mut super::super::standing::Standing| {
            chat.with(|_, window, _| window.refresh());
            chat.cx.debug_bounds("chat-state").is_some()
        };
        chat.with(|view, _, cx| {
            let until = Some(epoch_now_ms() + 3_600_000);
            view.talk.engine.chat_mut().limit = Some(trunkr_chat::model::Limit { until });
            cx.notify();
        });
        assert!(told(&mut chat));
        chat.with(|view, _, cx| {
            view.face.limit.set(true);
            cx.notify();
        });
        assert!(!told(&mut chat));
    }

    /// WHEN Enter comes before the pictures are read THEN the message goes once they are, with all of
    /// them in the order they came; where one cannot be read it stays in the field.
    #[gpui::test(iterations = 6)]
    fn enter_waits_for_the_pictures(cx: &mut gpui::TestAppContext) {
        let mut chat = super::super::standing::chat(cx);
        let folder = chat.folder.path().to_path_buf();
        let paths =
            [("large.png", 700), ("small.png", 4), ("other.png", 90)].map(|(name, side)| {
                image::DynamicImage::new_rgb8(side, side).save(folder.join(name)).unwrap();
                folder.join(name)
            });
        let enter = |chat: &mut super::super::standing::Standing, paths: Vec<PathBuf>| {
            let view = chat.view.clone();
            // In one go: nothing is read meanwhile.
            chat.cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    let count = paths.len();
                    view.attach(paths, window, cx);
                    assert_eq!(view.shots.len(), count, "each has its place at once");
                    view.submit(false, window, cx);
                })
            });
            chat.cx.run_until_parked();
        };
        chat.cx.simulate_input("Look");
        enter(&mut chat, paths.to_vec());
        chat.with(|view, _, _| {
            let images = &view.said.last().expect("it went").message.images;
            let name = |i: &Image| i.path.as_ref()?.rsplit(['/', '\\']).next().map(str::to_owned);
            let names: Vec<String> = images.iter().filter_map(name).collect();
            assert_eq!(names, ["large.png", "small.png", "other.png"]);
            assert!(view.shots.is_empty());
        });
        assert_eq!(chat.field(), "");
        std::fs::write(folder.join("broken.png"), "no picture").unwrap();
        chat.cx.simulate_input("And this");
        enter(&mut chat, vec![folder.join("broken.png")]);
        assert_eq!(chat.field(), "And this");
        chat.with(|view, _, _| assert!(view.shots.is_empty() && view.said.len() == 1));
    }

    /// WHEN a question comes THEN it is in sight, whatever stands open over the field.
    #[gpui::test]
    fn a_question_is_in_sight(cx: &mut gpui::TestAppContext) {
        let mut chat = super::super::standing::chat(cx);
        chat.cx.simulate_resize(gpui::size(px(700.0), px(500.0)));
        chat.with(|view, _, cx| {
            let todo = |n: usize| trunkr_chat::model::Todo {
                id: n.to_string(),
                text: format!("step {n}"),
                state: trunkr_chat::model::TodoState::Open,
            };
            view.talk.engine.chat_mut().todos = (0..60).map(todo).collect();
            view.todos_open = true;
            cx.notify();
        });
        let input = serde_json::json!({"command": "cargo test"});
        chat.hears(&serde_json::json!({"type": "control_request", "request_id": "r1", "request":
            {"subtype": "can_use_tool", "tool_name": "Bash", "input": input}}));
        chat.with(|_, window, _| window.refresh());
        let ask = chat.cx.debug_bounds("chat-ask").expect("the question");
        assert!(ask.top() >= px(0.0) && ask.bottom() < px(500.0), "{ask:?}");
        chat.with(|view, _, _| assert!(!view.todos_open, "the list gave way"));
    }

    #[test]
    fn a_waiting_message_is_one_line() {
        let picture = || Image { mime: "image/png".into(), base64: "".into(), path: None };
        let says = |text: &str, images: usize, pasted: &[&str]| {
            let images = (0..images).map(|_| picture()).collect();
            let pasted = pasted.iter().map(|text| text.to_string()).collect();
            in_a_line(&Message { text: text.into(), images, pasted })
        };
        assert_eq!(says("Fix it\nnow", 0, &[]), "Fix it");
        assert_eq!(says("Fix it", 1, &["a\nb"]), "Fix it (+2)");
        assert_eq!(says("", 0, &["a\nb"]), "Pasted, 2 lines");
        assert_eq!(
            (says("", 1, &[]).as_str(), says("", 3, &[]).as_str()),
            ("1 picture", "3 pictures")
        );
        assert_eq!(says("", 1, &["a", "b"]), "3 texts and pictures");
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
