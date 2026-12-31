//! The inline rename field: a bare line of text with a line under it in place of a label. Enter
//! or leaving it saves, Esc drops the edit. gpui runs key bindings before key listeners, so the
//! view that shows the field keeps its own chords off while it is up.

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent, SharedString,
    Subscription, Window, div, prelude::*, px,
};

use crate::text_input::{TextFieldEvent, TextInput};
use crate::{chrome, hsla};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineEditEvent {
    /// Enter, or the field lost the keyboard: the raw text, for the caller to clamp.
    Commit(String),
    /// Esc.
    Cancel,
}

pub struct InlineEdit {
    input: Entity<TextInput>,
    /// Set once it committed or was cancelled, so a blur after Enter does not commit twice.
    settled: bool,
    /// Only Enter commits it: leaving it is no answer to what it asks.
    asks: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<InlineEditEvent> for InlineEdit {}

impl InlineEdit {
    /// A field holding `value`, all of it selected and focused.
    pub fn new(value: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::over(value, false, window, cx)
    }

    /// One whose name makes something: Enter commits it, leaving it drops it, and it waits while
    /// another window is in front.
    pub fn asking(value: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::over(value, true, window, cx)
    }

    fn over(value: &str, asks: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(false, value, cx);
            input.select_all(cx);
            input
        });
        let submit = cx.subscribe(&input, |this, _, event: &TextFieldEvent, cx| {
            if *event == TextFieldEvent::Submit {
                this.finish(true, cx);
            }
        });
        let focus = input.focus_handle(cx);
        let blur = cx.on_blur(&focus, window, |this, _, cx| this.finish(!this.asks, cx));
        // An input in a page blurs when its window goes to the background; gpui's focus does not.
        let away = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() && !this.asks {
                this.finish(true, cx);
            }
        });
        window.focus(&focus, cx);
        InlineEdit { input, settled: false, asks, _subscriptions: vec![submit, blur, away] }
    }

    /// The name is taken, as with Enter.
    pub fn commit(&mut self, cx: &mut Context<Self>) {
        self.finish(true, cx);
    }

    /// It is left as it was, as with Esc.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        self.finish(false, cx);
    }

    pub fn text(&self, cx: &App) -> SharedString {
        self.input.read(cx).text()
    }

    fn finish(&mut self, save: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.settled, true) {
            return;
        }
        let event = if save {
            InlineEditEvent::Commit(self.input.read(cx).text().to_string())
        } else {
            InlineEditEvent::Cancel
        };
        cx.emit(event);
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" && !self.input.read(cx).is_composing() {
            self.finish(false, cx);
            cx.stop_propagation();
        }
    }
}

impl Focusable for InlineEdit {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for InlineEdit {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        div()
            .min_w(px(0.0))
            .border_b_1()
            .border_color(hsla(t.ring()))
            .text_color(hsla(t.text))
            .on_key_down(cx.listener(Self::key_down))
            // A click in it places the caret; it must not start a header drag or select a row.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // One elsewhere leaves it, also where nothing takes the keyboard.
            .when(!self.asks, |d| {
                d.on_mouse_down_out(cx.listener(|this, _, _, cx| this.finish(true, cx)))
            })
            .child(self.input.clone())
    }
}
