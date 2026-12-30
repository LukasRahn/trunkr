//! The prompt list (#355): the saved prompts of the library, to pick one for a pane. It looks like
//! the Ctrl+K picker (its card, field and rows, `picker`) and is no manager window: one field over
//! one list, and a pick hands the workspace a [`UsePrompt`] for the pane it opened for. A prompt
//! with gaps asks for them in the same field, one per Enter, before it goes; what fills itself
//! (the clipboard, the selection) is asked only when it is empty.
//!
//! A row can be changed and deleted (the buttons at its end, F2 and Delete), and the last one
//! writes a new prompt, called what is typed. The form for both is `crate::prompt_form`.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, KeyDownEvent,
    MouseButton, MouseDownEvent, ScrollHandle, SharedString, Subscription, WeakEntity,
    WeakFocusHandle, Window, div, prelude::*, px,
};
use trunkr_core::chrome::tokens;
use trunkr_core::layout::PaneId;
use trunkr_pulse::notes::NoteError;
use trunkr_pulse::prompt_edit::{Taken, put_back, take_out};
use trunkr_pulse::prompts::{Prompt, agent_text, list, search, unfilled};
use trunkr_ui::{
    Button, IconButton, IconKind, PickerRow, Size, TextFieldEvent, TextInput, Tip, chrome,
    cut_text, flash_refused, hsla, mono_ms, text_input_actions as text,
};

use crate::icons;
use crate::picker::{
    Dismiss, PageDown, PageUp, SelectDown, SelectUp, field_box, heading, list_box, place_card,
};
use crate::workspace::{UsePrompt, Workspace};

const CONTEXT: &str = "PromptList";
const PLACEHOLDER: &str = "Search prompts\u{2026}";
/// PageUp/PageDown step, as the picker's.
const PAGE: isize = 8;
/// Two Deletes this near to each other are one key held down.
pub(crate) const HELD_MS: u64 = 600;
/// How much of a prompt its row's tooltip shows.
const TIP_CHARS: usize = 600;

/// The list's keys: the picker's, and `close`, the chord that opened it, closes it again.
pub fn bindings(close: Option<&str>) -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    let mut keys = vec![
        KeyBinding::new("up", SelectUp, c),
        KeyBinding::new("down", SelectDown, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("escape", Dismiss, c),
    ];
    keys.extend(close.map(|k| KeyBinding::new(k, Dismiss, c)));
    keys
}

pub enum PromptListEvent {
    /// Done: Esc, its chord or a click outside (`None`), or a prompt picked and its gaps filled.
    Closed(Option<UsePrompt>),
    /// An empty library's folder is asked for, to put a first prompt in; the list is done.
    Folder(PathBuf),
    /// The prompt `id` is to be changed; the list is done.
    Edit { id: String, title: String },
    /// A new one is to be written, called so; the list is done.
    New(String),
    /// One was deleted, or came back. The list goes on.
    Changed,
}

/// A prompt that was deleted, and what brings it back.
#[derive(Clone)]
pub struct Deleted {
    pub title: String,
    id: String,
    taken: Taken,
}

impl Deleted {
    /// `Err`: why it stays gone.
    pub fn put_back(&self) -> Result<(), String> {
        put_back(&self.taken).map_err(|why| match why {
            NoteError::Failed(why) => why,
            _ => "Another prompt has its name now".to_owned(),
        })
    }
}

/// A picked prompt's gaps, asked one after another in the list's field.
struct Asking {
    id: String,
    title: String,
    /// The gaps still to ask, the one in the field first.
    open: Vec<String>,
    /// How many there were, for "1 of 2".
    total: usize,
    values: HashMap<String, String>,
}

pub struct PromptList {
    input: Entity<TextInput>,
    /// The pane a pick goes to, in this workspace.
    pane: PaneId,
    workspace: WeakEntity<Workspace>,
    /// The library's folder, for the line an empty library shows.
    dir: PathBuf,
    all: Vec<Prompt>,
    recent: Vec<String>,
    /// What the field matches, best first.
    shown: Vec<Prompt>,
    selected: Option<usize>,
    /// What fills a gap by itself, read when the list opened: an empty one is not in here.
    auto: HashMap<String, String>,
    asking: Option<Asking>,
    /// What was deleted while the list is open, the last one last.
    deleted: Vec<Deleted>,
    /// Nothing was typed since: Undo is about that, not about the field.
    fresh: bool,
    /// When Delete was pressed last.
    pressed: u64,
    scroll: ScrollHandle,
    /// Where the focus was before the list took it.
    restore: Option<WeakFocusHandle>,
    _events: Subscription,
}

impl EventEmitter<PromptListEvent> for PromptList {}

impl PromptList {
    /// Opens over `prompts` for `pane` and takes the keyboard. `recent`: the ids used last, most
    /// recent first; `auto`: the clipboard's and the selection's text, where there is some.
    pub fn new(
        pane: PaneId,
        workspace: &Entity<Workspace>,
        dir: PathBuf,
        (prompts, recent): (Vec<Prompt>, Vec<String>),
        auto: HashMap<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The row says what Enter does, which its agent's next word can change.
        cx.observe(workspace, |_, _, cx| cx.notify()).detach();
        let input = cx.new(|cx| {
            let mut input = TextInput::new(false, "", cx);
            input.set_placeholder(PLACEHOLDER.into(), cx);
            input
        });
        let restore = window.focused(cx).map(|h| h.downgrade());
        window.focus(&input.focus_handle(cx), cx);
        let events = cx.subscribe_in(&input, window, Self::input_event);
        let mut this = PromptList {
            input,
            pane,
            workspace: workspace.downgrade(),
            dir,
            all: prompts,
            recent,
            shown: Vec::new(),
            selected: None,
            auto,
            asking: None,
            deleted: Vec::new(),
            fresh: false,
            pressed: 0,
            scroll: ScrollHandle::new(),
            restore,
            _events: events,
        };
        this.refilter(cx);
        this
    }

    /// The keyboard is still in the list (a click outside may have moved it already).
    pub fn has_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.input.read(cx).is_focused(window)
    }

    /// Where the focus was before the list opened, if that is still there.
    pub fn focus_before(&self) -> Option<FocusHandle> {
        self.restore.as_ref().and_then(|h| h.upgrade())
    }

    /// The pane a pick goes to.
    pub fn pane(&self) -> PaneId {
        self.pane
    }

    /// The prompt `id` is the one an Enter takes.
    pub fn stand_on(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(at) = self.shown.iter().position(|p| p.id == id) {
            self.select(Some(at), cx);
        }
    }

    /// The library, read again: one came back.
    pub fn read_again(&mut self, cx: &mut Context<Self>) {
        self.all = list(&self.dir);
        if self.asking.is_none() {
            self.refilter(cx);
        }
    }

    /// The title an Enter would take.
    #[cfg(test)]
    pub fn chosen(&self) -> Option<&str> {
        self.shown.get(self.selected?).map(|p| p.title.as_str())
    }

    /// The titles listed now, in their order.
    #[cfg(test)]
    pub fn titles(&self) -> Vec<String> {
        self.shown.iter().map(|p| p.title.clone()).collect()
    }

    /// The gap the field asks for now, if a picked prompt has one open.
    #[cfg(test)]
    pub fn asking(&self) -> Option<String> {
        self.asking.as_ref().and_then(|a| a.open.first().cloned())
    }

    /// Types `text` into the field, as the keyboard would.
    #[cfg(test)]
    pub fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_text(text, cx));
    }

    /// Enter in the field.
    #[cfg(test)]
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.enter(window, cx);
    }

    fn input_event(
        &mut self,
        _: &Entity<TextInput>,
        event: &TextFieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.fresh = false;
        match event {
            // While a gap is asked, the field holds its value, not a search.
            TextFieldEvent::Changed if self.asking.is_none() => self.refilter(cx),
            TextFieldEvent::Changed => {}
            TextFieldEvent::Submit => self.enter(window, cx),
        }
    }

    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.asking.is_some() {
            self.fill_gap(cx);
        } else if let Some(at) = self.selected {
            match at.checked_sub(self.shown.len()) {
                None => self.choose_at(at, window, cx),
                Some(0) => cx.emit(PromptListEvent::New(self.typed_name(cx))),
                Some(_) => cx.emit(PromptListEvent::Folder(self.dir.clone())),
            }
        }
    }

    /// The rows that can be taken: the prompts, "New prompt", and an empty library's folder.
    fn rows(&self) -> usize {
        self.shown.len() + 1 + usize::from(self.all.is_empty())
    }

    /// What a new prompt would be called.
    fn typed_name(&self, cx: &gpui::App) -> String {
        self.input.read(cx).text().trim().to_owned()
    }

    fn edit_at(&mut self, at: usize, cx: &mut Context<Self>) {
        if let Some(prompt) = self.shown.get(at) {
            let (id, title) = (prompt.id.clone(), prompt.title.clone());
            cx.emit(PromptListEvent::Edit { id, title });
        }
    }

    /// Takes the prompt at `at` out of the library; the message about it has the Undo.
    pub(crate) fn delete_at(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.shown.get(at) else { return };
        match take_out(&self.dir, &prompt.id) {
            Ok(taken) => {
                let (id, title) = (prompt.id.clone(), prompt.title.clone());
                self.all.retain(|p| p.id != id);
                self.deleted.push(Deleted { title, id, taken });
                self.fresh = true;
                cx.emit(PromptListEvent::Changed);
                self.refilter(cx);
                self.select(Some(at.min(self.rows() - 1)), cx);
            }
            Err(why) => {
                self.read_again(cx);
                let NoteError::Failed(why) = why else { return };
                flash_refused(window, cx, why);
            }
        }
    }

    /// The prompt an F2 or a Delete is for: none while a gap is asked for.
    fn row_for_keys(&self) -> Option<usize> {
        self.selected.filter(|at| self.asking.is_none() && *at < self.shown.len())
    }

    fn key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.key == "f2"
            && !e.keystroke.modifiers.modified()
            && let Some(at) = self.row_for_keys()
        {
            cx.stop_propagation();
            self.edit_at(at, cx);
        }
    }

    /// Delete in the field, which has it where it has something to delete. Held down it takes one
    /// prompt at most.
    fn delete(&mut self, _: &text::Delete, window: &mut Window, cx: &mut Context<Self>) {
        let now = mono_ms();
        let held = now - std::mem::replace(&mut self.pressed, now) < HELD_MS;
        let input = self.input.read(cx);
        let end = input.text().len();
        if let Some(at) = self.row_for_keys().filter(|_| input.selection() == (end..end)) {
            cx.stop_propagation();
            if !held {
                self.delete_at(at, window, cx);
            }
        }
    }

    /// Undo in the field: right after a Delete it is about that.
    fn undo(&mut self, _: &text::Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.fresh && !self.deleted.is_empty() {
            cx.stop_propagation();
            self.bring_back(window, cx);
        }
    }

    /// The one deleted last is there again.
    fn bring_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(last) = self.deleted.pop() else { return };
        if let Err(why) = last.put_back() {
            return flash_refused(window, cx, why);
        }
        self.read_again(cx);
        self.stand_on(&last.id, cx);
        cx.emit(PromptListEvent::Changed);
    }

    /// What was deleted here, for who closes the list.
    pub fn take_deleted(&mut self) -> Vec<Deleted> {
        std::mem::take(&mut self.deleted)
    }

    /// The line under the list with the way back.
    fn deleted_line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let last = self.deleted.last().filter(|_| self.asking.is_none())?;
        let t = *chrome(cx);
        let words = format!("Deleted \u{201c}{}\u{201d}", last.title);
        let undo = Button::new("prompt-undo", "Undo")
            .size(Size::Compact)
            .on_press(cx.listener(|this, _, window, cx| this.bring_back(window, cx)));
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .mt(px(tokens::SPACE_SM))
                .pl(px(tokens::SPACE_SM))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child(cut_text("prompt-deleted", words).flex_1())
                .child(undo)
                .into_any_element(),
        )
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).text();
        self.shown = search(self.all.clone(), &query, &self.recent);
        self.select(Some(0), cx);
    }

    fn select(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        self.selected = at;
        if let Some(at) = at {
            self.scroll.scroll_to_item(at);
        }
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.asking.is_some() {
            return;
        }
        let last = self.rows() as isize - 1;
        let at = self.selected.map_or(0, |at| (at as isize + delta).clamp(0, last));
        self.select(Some(at as usize), cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, cx);
    }

    pub(crate) fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step(1, cx);
    }

    fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-PAGE, cx);
    }

    fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step(PAGE, cx);
    }

    pub(crate) fn dismiss(&mut self, _: &Dismiss, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(PromptListEvent::Closed(None));
    }

    /// The prompt `id`, as a click on its row would pick it: the Prompts pane's rows (#940).
    pub fn pick(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(at) = self.shown.iter().position(|p| p.id == id) {
            self.choose_at(at, window, cx);
        }
    }

    /// The prompt at `at`: it goes at once, or its first open gap is asked for in the field.
    fn choose_at(&mut self, at: usize, _: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.shown.get(at) else { return };
        let open: Vec<String> =
            unfilled(&prompt.body, &self.auto).into_iter().map(String::from).collect();
        if open.is_empty() {
            return self.done(prompt.id.clone(), HashMap::new(), cx);
        }
        let total = open.len();
        let (id, title) = (prompt.id.clone(), prompt.title.clone());
        self.asking = Some(Asking { id, title, open, total, values: HashMap::new() });
        self.ask_next(cx);
    }

    /// Enter on a gap: its value is kept and the next one asked, or the prompt goes. An empty
    /// value asks again, as `UsePrompt` would refuse it.
    fn fill_gap(&mut self, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).text();
        let Some(asking) = self.asking.as_mut() else { return };
        if agent_text(&typed).is_none() || asking.open.is_empty() {
            return;
        }
        let name = asking.open.remove(0);
        asking.values.insert(name, typed.to_string());
        if asking.open.is_empty() {
            let Some(asking) = self.asking.take() else { return };
            return self.done(asking.id, asking.values, cx);
        }
        self.ask_next(cx);
    }

    /// The field, emptied, asks for the next open gap.
    fn ask_next(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.asking.as_ref().and_then(|a| a.open.first().cloned()) else {
            return;
        };
        self.input.update(cx, |input, cx| {
            input.set_text("", cx);
            input.set_placeholder(format!("{name}\u{2026}").into(), cx);
        });
        cx.notify();
    }

    /// The pick, with what filled a gap by itself when the list opened: read again at delivery,
    /// a selection cleared since would ask for what the list did not.
    fn done(&mut self, id: String, mut values: HashMap<String, String>, cx: &mut Context<Self>) {
        for (name, text) in &self.auto {
            values.entry(name.clone()).or_insert_with(|| text.clone());
        }
        let pick = UsePrompt { id, send: false, values, pane: Some(self.pane) };
        cx.emit(PromptListEvent::Closed(Some(pick)));
    }

    fn row(&self, at: usize, prompt: &Prompt, cx: &mut Context<Self>) -> AnyElement {
        let first = prompt.body.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
        let selected = self.selected == Some(at);
        let group = SharedString::from(format!("prompt-row-{at}"));
        // They show on the row that is picked and on the one under the pointer.
        let button = |id: &'static str, icon, tip: String, act: Act| {
            let press = cx.listener(move |this, _, window, cx| act(this, at, window, cx));
            let button = IconButton::svg((id, at), IconKind::Nav, icon).on_press(press);
            Tip::new(
                (id, at + 10_000),
                tip,
                div().debug_selector(move || format!("{id}-{at}")).child(button),
            )
        };
        let edit: Act = |this, at, _, cx| this.edit_at(at, cx);
        let buttons = div()
            .flex()
            .items_center()
            // The press on one is not one on the row.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(!selected, |d| d.invisible().group_hover(group.clone(), |s| s.visible()))
            .child(button("prompt-edit", icons::PENCIL, "Edit (F2)".to_owned(), edit))
            .child(button(
                "prompt-delete",
                icons::TRASH,
                "Delete (Del)".to_owned(),
                Self::delete_at,
            ));
        let mut end = div().flex().items_center().gap(px(tokens::SPACE_SM)).child(buttons);
        if selected {
            let enter = if unfilled(&prompt.body, &self.auto).is_empty() {
                let enter = self.workspace.read_with(cx, |ws, cx| ws.prompt_enter(self.pane, cx));
                enter.unwrap_or_default()
            } else {
                "Fill in"
            };
            let enter = div().text_size(px(tokens::UI_FONT_XS)).child(enter);
            end = end.child(enter.text_color(hsla(chrome(cx).text_faint)));
        }
        let row = PickerRow::new(("prompt-row", at), prompt.title.clone())
            .path(first.to_owned())
            .selected(selected)
            .end(end.into_any_element());
        let mut tip: String = prompt.body.chars().take(TIP_CHARS).collect();
        if tip.len() < prompt.body.len() {
            tip.push('\u{2026}');
        }
        let row = div()
            .group(group)
            .debug_selector(move || format!("prompt-row-{at}"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.choose_at(at, window, cx)
                }),
            )
            .child(row);
        Tip::new(("prompt-tip", at), tip, row).into_any_element()
    }

    /// The one line shown in place of the rows, and what its hover says: the gap the field asks
    /// for, an empty library (with its folder), or nothing that matches.
    pub fn note(&self) -> Option<(String, String)> {
        if let Some(asking) = &self.asking {
            let name = asking.open.first().map_or("", String::as_str);
            let count = asking.total - asking.open.len() + 1;
            let line = if asking.total > 1 {
                format!("Fill in {name} ({count} of {})", asking.total)
            } else {
                format!("Fill in {name}")
            };
            let enter =
                if asking.open.len() > 1 { "Enter for the next gap" } else { "Enter puts it in" };
            return Some((line, format!("{enter}, Esc to stop")));
        }
        if self.all.is_empty() {
            let tip = format!("Save prompts as Markdown files in {}", self.dir.display());
            return Some(("No saved prompts".into(), tip));
        }
        if self.shown.is_empty() {
            return Some(("No match".into(), "No title or tag matches".into()));
        }
        None
    }

    fn list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = *chrome(cx);
        let new = |this: &Self, cx: &mut Context<Self>| {
            let label = match this.typed_name(cx) {
                name if name.is_empty() => "New prompt\u{2026}".to_owned(),
                name => format!("New prompt \u{201c}{name}\u{201d}\u{2026}"),
            };
            this.last_row(this.shown.len(), "prompt-new", label, icons::PLUS, cx)
        };
        let Some((text, tip)) = self.note() else {
            let shown = self.shown.clone();
            let mut rows: Vec<AnyElement> =
                shown.iter().enumerate().map(|(at, p)| self.row(at, p, cx)).collect();
            rows.push(new(self, cx));
            return rows;
        };
        // One line, cut: a gap's name can be long.
        let line = div()
            .px(px(12.0))
            .py(px(8.0))
            .text_size(px(tokens::UI_FONT_MD))
            .text_color(hsla(t.text_faint))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(text);
        let line = Tip::new("prompt-note", tip, line).into_any_element();
        match &self.asking {
            // Which prompt the gaps are for, as a section's heading.
            Some(asking) => {
                let title = cut_text("prompt-asking-title", asking.title.clone());
                vec![heading("", true, t.text_faint).child(title).into_any_element(), line]
            }
            None if self.all.is_empty() => {
                let (at, open) = (self.shown.len() + 1, "Open prompts folder".to_owned());
                let folder = self.last_row(at, "prompts-folder", open, icons::FOLDER, cx);
                vec![line, new(self, cx), folder]
            }
            None => vec![line, new(self, cx)],
        }
    }

    /// A row under the prompts that leads on.
    fn last_row(
        &self,
        at: usize,
        id: &'static str,
        label: String,
        icon: &'static [u8],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let icon = icons::icon(icon, 14.0).text_color(hsla(chrome(cx).text_dim));
        div()
            .debug_selector(move || id.into())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.selected = Some(at);
                    this.enter(window, cx)
                }),
            )
            .child(
                PickerRow::new(id, label)
                    .lead(icon.into_any_element())
                    .selected(self.selected == Some(at)),
            )
            .into_any_element()
    }
}

/// What a button of row `at` does.
type Act = fn(&mut PromptList, usize, &mut Window, &mut Context<PromptList>);

impl Render for PromptList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let focused = self.input.read(cx).is_focused(window);
        let list = self.list(cx);
        let card = div()
            .id("prompt-list")
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::dismiss))
            .capture_action(cx.listener(Self::delete))
            .capture_action(cx.listener(Self::undo))
            .capture_key_down(cx.listener(Self::key))
            // A press anywhere else closes it and goes on to what it hit, as the picker.
            .on_mouse_down_out(
                cx.listener(|_, _: &MouseDownEvent, _, cx| cx.emit(PromptListEvent::Closed(None))),
            )
            .child(field_box(&self.input, focused, &t))
            .child(list_box("prompt-list-rows", &self.scroll, list))
            .children(self.deleted_line(cx));
        place_card(card, "prompt-list-in", window, cx)
    }
}
