//! The user's own prompts in a chat: read for the `/` list while one is typed, and the ways to them
//! from the `+` of the field and from a message of their own.

use std::rc::Rc;

use gpui::{AppContext as _, Context, Task, Window};
use trunkr_pulse::prompts::{self, Prompt};
use trunkr_ui::{MenuFamily, MenuItem, open_dropdown_above};

use super::{ChatEvent, ChatView};
use crate::icons;
use crate::pane::ChatAsks;

/// The prompts as they were when a `/` was typed last.
#[derive(Default)]
pub(super) struct Library {
    all: Rc<Vec<Prompt>>,
    /// The ones used last, most recent first.
    recent: Vec<String>,
    read: Option<Task<()>>,
}

impl Library {
    /// Those whose name or tags match `find`, the best first.
    pub(super) fn matching(&self, find: &str) -> Vec<Prompt> {
        if self.all.is_empty() {
            return Vec::new();
        }
        prompts::search(self.all.to_vec(), find, &self.recent)
    }
}

impl ChatView {
    /// Reads the prompts anew: one may have been saved since. The list follows once they are here.
    pub(super) fn read_library(&mut self, cx: &mut Context<Self>) {
        let Some(data) = crate::config::data_dir(cx) else { return };
        let read = cx.background_spawn(async move {
            (prompts::list(&prompts::library_dir(&data)), prompts::recent(&data))
        });
        self.library.read = Some(cx.spawn(async move |this, cx| {
            let (all, recent) = read.await;
            let _ = this.update(cx, |this, cx| {
                let news = *this.library.all != all || this.library.recent != recent;
                (this.library.all, this.library.recent) = (Rc::new(all), recent);
                if news {
                    this.typed(cx);
                }
            });
        }));
    }

    /// The `+` of the field.
    pub(super) fn open_adds(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut items = vec![
            self.entry("Files or pictures\u{2026}", icons::FILE, cx, |this, window, cx| {
                this.pick_files(window, cx)
            }),
            self.entry("Prompts\u{2026}", icons::PROMPT, cx, |_, _, cx| {
                cx.emit(ChatEvent::Asks(ChatAsks::Prompts))
            }),
        ];
        let text = self.in_field(cx).whole();
        if !text.is_empty() {
            items.push(MenuItem::Separator);
            items.push(self.saves_prompt(text, cx));
        }
        open_dropdown_above(window, cx, MenuFamily::Floating, window.mouse_position(), items);
    }

    /// "Save as prompt…": `text` in the form that names it.
    pub(super) fn saves_prompt(&self, text: String, cx: &Context<Self>) -> MenuItem {
        self.entry("Save as prompt\u{2026}", icons::SAVED, cx, move |_, _, cx| {
            cx.emit(ChatEvent::Asks(ChatAsks::SavePrompt(text.clone())))
        })
    }
}
