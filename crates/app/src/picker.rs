//! The Ctrl+K picker (Electron's `launcher.ts`): one field over one list of folders and
//! favorites, workspaces, SSH targets and actions. What it lists and in which order is
//! `manifold_core::picker`; this is the card, the keys and the mouse. It lies over the window
//! beside the workspace's content, as Electron's `#launcher` lies over the page, so no workspace
//! chord acts while it has the keys. A choice closes it and hands the workspace an action to run.
//!
//! With Customise (#986, flag `CUSTOMISE`) it is also the line that asks Manifold:
//! when nothing matches and the text reads as an instruction it turns into it on its own
//! (`manifold_core::customise::AskSwitch`), Tab switches by hand, Shift+Enter always asks.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    Action, AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, KeyBinding, MouseButton, MouseDownEvent, PathPromptOptions,
    ScrollHandle, Stateful, Subscription, WeakFocusHandle, Window, actions, div, prelude::*, px,
    relative,
};
use manifold_config::atomic::write_atomic;
use manifold_config::repair::Config;
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};
use manifold_core::customise::{AskSwitch, Mode, NOT_INSTALLED};
use manifold_core::flags::Flags;
use manifold_core::home::same_path;
use manifold_core::layout::PaneId;
use manifold_core::path_links::{effective_path, ws_link_key};
use manifold_core::picker::{
    ActionDef, ActionState, Entry, Favorite, NEEDS_YOU, OpenPane, Row, SshGroup, SshProfile,
    Target, Workspace, available_actions, build_entries, label_from_cwd, move_selection, push_mru,
    rows, ssh_backspace_fill, start_selection,
};
use manifold_core::ssh::{Destination, SshRef, parse_destination};
use manifold_core::wizard::ssh_ref_json;
use manifold_core::{ssh, workspaces};
use manifold_ui::motion::{self, Curve, Side};
use manifold_ui::text_input_actions::{Backspace, Newline};
use manifold_ui::{
    PickerRow, ScrollArea, TextFieldEvent, TextInput, Tip, chrome, hsla, shadow, ui_font,
};
use serde_json::{Value, json};

use crate::config::AppConfig;
use crate::icons;
use crate::workspace::screenshot;
use crate::workspace::{
    AskManifold, ClosePane, CloseTab, Duplicate, EvenPanes, FindInPane, FlipSplit, NewTab,
    OpenBlockPane, OpenFolder, OpenHome, OpenOffice, OpenSettings, OpenSsh, OpenWorkspace,
    ReopenTab, SetLayout, ShowPane, ShowSideTab, SplitAgent, SplitBrowser, SplitDown, SplitRight,
    SwitchPaneSsh, ToggleMaximize, ToggleSidePanel, ToggleSidebar,
};

actions!(picker, [SelectUp, SelectDown, PageUp, PageDown, Dismiss, Close, SwitchMode]);

const CONTEXT: &str = "Picker";
/// PageUp/PageDown step: about one screenful of the 320 px list.
const PAGE: isize = 8;
const PLACEHOLDER: &str = "Search…  (@ SSH, > actions)";
/// The same where it can ask Manifold too (#986).
const PLACEHOLDER_ASK: &str = "Search or ask\u{2026}  (@ SSH, > actions)";
/// The field's placeholder while it asks.
const ASK_PLACEHOLDER: &str = "Tell Manifold\u{2026}";
/// The line under the field while it asks: what it is for.
const ASK_LINE: &str = "Manifold's look, layout, workspaces and SSH";
/// The ask chip's tooltip: the keys nobody finds alone.
const ASK_TIP: &str =
    "Enter asks Manifold. Shift+Enter asks from the search too; Tab switches back.";

/// The field's placeholder: a pane's "All SSH targets…" lists nothing but SSH targets (#610).
fn placeholder(switch: Option<PaneId>) -> &'static str {
    if switch.is_some() { "Search SSH targets\u{2026}" } else { PLACEHOLDER }
}
/// The recently picked entries, most recent first. Device-local like Electron's localStorage
/// (`manifold.picker.recent`), not in the config: the config syncs, this is this machine's habit.
const MRU_FILE: &str = "picker-recent.json";

/// The picker's keys. Up and Down come here after the field passed them on; `close`, the chord
/// that opened it (Ctrl+K unless it was moved), closes it again.
pub fn bindings(close: Option<&str>) -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    let mut keys = vec![
        KeyBinding::new("up", SelectUp, c),
        KeyBinding::new("down", SelectDown, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("escape", Dismiss, c),
        KeyBinding::new("tab", SwitchMode, c),
    ];
    keys.extend(close.map(|k| KeyBinding::new(k, Close, c)));
    keys
}

pub enum PickerEvent {
    /// The picker is done: Esc, Ctrl+K or a click outside (`None`), or a choice and the action
    /// that opens it.
    Closed(Option<Box<dyn Action>>),
}

pub struct Picker {
    input: Entity<TextInput>,
    entries: Vec<Entry>,
    rows: Vec<Row>,
    mru: Vec<String>,
    /// Index into `rows`, always an entry's (never a heading's); `None` for an empty list.
    selected: Option<usize>,
    /// The arrows moved the selection since the field was last edited: Backspace's SSH fill
    /// (`ssh_backspace_fill`) applies only then.
    navigated: bool,
    scroll: ScrollHandle,
    /// Where the focus was before the picker took it.
    restore: Option<WeakFocusHandle>,
    /// A pane's "All SSH targets…" (#606): SSH targets only, and a pick switches this pane.
    switch: Option<PaneId>,
    /// Whether it can ask Manifold (#986), and then whether Claude Code is there to ask.
    ask: Option<bool>,
    /// Search or ask, and how it switches.
    ask_switch: AskSwitch,
    mode: Mode,
    /// Counts the switches: each one's motion runs anew.
    switches: usize,
    /// Each open pane's mark, as its sidebar row shows it (#990).
    marks: HashMap<PaneId, &'static [u8]>,
    _events: Subscription,
}

impl EventEmitter<PickerEvent> for Picker {}

impl Picker {
    /// Opens on `query` (Home's SSH row passes `@`) and takes the keyboard. `state` says which
    /// actions apply now; `switch`: see the field.
    pub fn new(
        query: &str,
        state: &ActionState,
        panes: &[OpenPane],
        switch: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let actions: Vec<&'static ActionDef> =
            available_actions(state).into_iter().filter(|a| action_for(a.id).is_some()).collect();
        let hosts = crate::launch::config_hosts(&dirs::home_dir().unwrap_or_default());
        let mut entries = match cx.try_global::<AppConfig>() {
            Some(file) => entries(&file.0.config, &hosts, &actions, panes, switch.is_some()),
            None => entries(&Config::default(), &hosts, &actions, panes, switch.is_some()),
        };
        // The layouts among the actions (#940); not in a pane's list of SSH targets.
        if switch.is_none() {
            let layouts = crate::workspace::layout_choices(cx);
            entries.extend(manifold_core::picker::layout_entries(&layouts));
            // #1024: the layout that shows and each mod, copied as the user's own.
            let (layout, mods) = crate::workspace::duplicate_choices(cx);
            entries.extend(manifold_core::picker::duplicate_entries(&layout, &mods));
        }
        // Every block a pane can show, beside the active pane (#940): only with a tab to open in.
        if switch.is_none() && state.has_tab {
            let blocks: Vec<(String, String)> =
                crate::workspace::pane_blocks().iter().map(|b| (b.id(), b.name())).collect();
            entries.extend(manifold_core::picker::block_pane_entries(&blocks));
        }
        // Screenshot mode lists no private workspace, as the sidebar and Home (#944), nor its
        // folder (synced or relinked) as a folder of its own: Home keeps it out of its recents.
        if let Some(c) = cx.try_global::<AppConfig>().map(|c| &c.0.config)
            && screenshot::on(cx)
        {
            let private = |id: &str| workspaces::find(c, id).is_some_and(workspaces::is_private);
            let roots: Vec<String> = workspaces::recent(c)
                .iter()
                .filter(|w| workspaces::is_private(w))
                .flat_map(|w| {
                    let id = w["id"].as_str().unwrap_or_default();
                    let synced = w["rootCwd"].as_str().unwrap_or_default();
                    [synced.to_owned(), effective_path(c, synced, &ws_link_key(id)).to_owned()]
                })
                .collect();
            entries.retain(|e| match &e.target {
                Target::Workspace { id } => !private(id),
                Target::Folder { path, .. } => {
                    !roots.iter().any(|r| same_path(path, r, cfg!(windows)))
                }
                _ => true,
            });
        }
        // Asking needs Customise; a pane's list of SSH targets never asks.
        let ask = (Flags::this_build().customise && switch.is_none())
            .then(crate::workspace::customise::claude_here);
        let input = cx.new(|cx| {
            let mut input = TextInput::new(false, query, cx);
            let shown = if ask.is_some() { PLACEHOLDER_ASK } else { placeholder(switch) };
            input.set_placeholder(shown.into(), cx);
            input
        });
        let restore = window.focused(cx).map(|h| h.downgrade());
        window.focus(&input.focus_handle(cx), cx);
        let events = cx.subscribe_in(&input, window, Self::input_event);
        let mut this = Picker {
            input,
            entries,
            rows: Vec::new(),
            mru: load_mru(cx),
            selected: None,
            navigated: false,
            scroll: ScrollHandle::new(),
            restore,
            switch,
            ask,
            ask_switch: AskSwitch::default(),
            mode: Mode::Search,
            switches: 0,
            marks: HashMap::new(),
            _events: events,
        };
        this.refilter(cx);
        this
    }

    /// The keyboard is still in the picker (a click outside may have moved it already).
    pub fn has_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.input.read(cx).is_focused(window)
    }

    /// Where the focus was before the picker opened, if that is still there.
    pub fn focus_before(&self) -> Option<FocusHandle> {
        self.restore.as_ref().and_then(|h| h.upgrade())
    }

    fn input_event(
        &mut self,
        _: &Entity<TextInput>,
        event: &TextFieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextFieldEvent::Changed => {
                self.navigated = false;
                let text = self.input.read(cx).text();
                self.ask_switch.edited(&text);
                self.refilter(cx);
            }
            TextFieldEvent::Submit if self.mode == Mode::Ask => self.ask(cx),
            TextFieldEvent::Submit => {
                if let Some(at) = self.selected {
                    self.choose_at(at, window, cx);
                }
            }
        }
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).text();
        self.rows = rows(&self.entries, &query, &self.mru);
        self.select(start_selection(&self.rows, &query), cx);
        self.follow_mode(cx);
    }

    /// Search or ask, as the text, the hits and the switch say now (#986).
    fn follow_mode(&mut self, cx: &mut Context<Self>) {
        let mode = if self.ask.is_some() {
            let hit = self.rows.iter().any(|r| matches!(r, Row::Entry(_)));
            self.ask_switch.mode(&self.input.read(cx).text(), hit)
        } else {
            Mode::Search
        };
        if mode == self.mode {
            return;
        }
        self.mode = mode;
        self.switches += 1;
        let shown = match mode {
            Mode::Ask => ASK_PLACEHOLDER,
            Mode::Search => PLACEHOLDER_ASK,
        };
        self.input.update(cx, |input, cx| input.set_placeholder(shown.into(), cx));
        cx.notify();
    }

    /// Tab: search or ask by hand.
    fn switch_mode(&mut self, _: &SwitchMode, _: &mut Window, cx: &mut Context<Self>) {
        if self.ask.is_none() {
            return;
        }
        self.ask_switch.tab(self.mode);
        self.follow_mode(cx);
    }

    /// Shift+Enter: asks Manifold, whatever the search lists.
    fn ask_now(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        if self.ask.is_some() {
            cx.stop_propagation();
            self.ask(cx);
        }
    }

    /// The text to the Customise agent. Without Claude Code the line under the field
    /// says so, and nothing goes.
    fn ask(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_owned();
        if text.is_empty() || self.ask != Some(true) {
            return;
        }
        cx.emit(PickerEvent::Closed(Some(Box::new(AskManifold { text }))));
    }

    fn select(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        self.selected = at;
        if let Some(at) = at {
            self.scroll.scroll_to_item(at);
        }
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.navigated = true;
        let to = move_selection(&self.rows, self.selected, delta);
        self.select(to, cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step(1, cx);
    }

    fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-PAGE, cx);
    }

    fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step(PAGE, cx);
    }

    /// The chord that opened it: closes it, asking or not.
    fn close(&mut self, _: &Close, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(PickerEvent::Closed(None));
    }

    /// Esc: while it asks, back to the search first (#986); then it closes.
    fn dismiss(&mut self, _: &Dismiss, _: &mut Window, cx: &mut Context<Self>) {
        if self.ask_switch.escape(self.mode) {
            cx.emit(PickerEvent::Closed(None));
        } else {
            self.follow_mode(cx);
        }
    }

    /// Electron's #1093: on an SSH row reached with the arrows, Backspace puts the
    /// row's destination into the field to edit, instead of deleting one character. Taken before
    /// the field sees it; any other Backspace goes on to the field.
    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        // Screenshot mode does not spell out a target it hides (#944): a plain Backspace then.
        let hidden = |e: &Entry| match &e.target {
            Target::Ssh { dest, .. } => !screenshot::shows_target(dest, cx),
            _ => false,
        };
        let entry = match self.selected.map(|at| &self.rows[at]) {
            Some(Row::Entry(entry)) if !hidden(entry) => Some(entry),
            _ => None,
        };
        let input = self.input.read(cx);
        let fill = ssh_backspace_fill(entry, self.navigated, input.caret_at_end(), &input.text());
        let Some(fill) = fill else { return };
        cx.stop_propagation();
        // The field reports the change, which filters anew.
        self.input.update(cx, |input, cx| input.set_text(&fill, cx));
    }

    fn choose_at(&mut self, at: usize, _: &mut Window, cx: &mut Context<Self>) {
        let Some(Row::Entry(entry)) = self.rows.get(at) else { return };
        let mut entry = entry.clone();
        // An ad-hoc destination is built from the typed text and is in no list: its key could
        // never come back, it would only push a real entry out. Nor does a pane's id outlive
        // the run.
        let once = matches!(
            entry.target,
            Target::Ssh { reference: SshRef::Adhoc(_), .. } | Target::Pane { .. }
        );
        if !once {
            self.mru = push_mru(&self.mru, &entry.key);
            save_mru(cx, &self.mru);
        }
        // A pane's switch names the target in its question only: as its row did (#944).
        if self.switch.is_some() {
            entry.label = screenshot::picker_lines(&entry, number(&self.rows, at), cx).0;
        }
        cx.emit(PickerEvent::Closed(entry_action(&entry, self.switch)));
    }

    /// "+ Add folder…": the system's folder dialog; the folder joins the favorites and opens.
    /// Cancelled, the picker stays as it was.
    fn add_folder(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let path = path.to_string_lossy().into_owned();
            let _ = this.update(cx, |_, cx| {
                crate::config::update(cx, |config| with_favorite(config, &path));
                cx.emit(PickerEvent::Closed(Some(Box::new(OpenFolder { path }))));
            });
        })
        .detach();
    }

    fn entry_row(&self, at: usize, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let fav = matches!(entry.target, Target::Folder { fav: true, .. });
        // As screenshot mode shows it (#944).
        let (label, detail) = screenshot::picker_lines(entry, number(&self.rows, at), cx);
        let tip = if detail.is_empty() { label.clone() } else { detail.clone() };
        let label = if fav { format!("★ {label}") } else { label };
        let mut row = PickerRow::new(("picker-row", at), label).selected(self.selected == Some(at));
        if !detail.is_empty() {
            row = row.path(detail);
        }
        if let Target::Pane { id, .. } = entry.target
            && let Some(mark) = self.marks.get(&id)
        {
            let colour = hsla(chrome(cx).text_faint);
            row = row.lead(crate::icons::icon(mark, 14.0).text_color(colour).into_any_element());
        }
        if let Some((word, colour)) = &entry.badge {
            row = row.badge(word.clone(), hsla(crate::theme::state(*colour, cx)));
        }
        // Both lines are cut off with …: the tooltip has the whole of it.
        let row = div()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.choose_at(at, window, cx)
                }),
            )
            .child(row);
        Tip::new(("picker-tip", at), tip, row).into_any_element()
    }

    /// Whether Claude Code is there to ask, whatever this machine's `PATH` says (#986).
    #[cfg(test)]
    pub(crate) fn assume_claude(&mut self, found: bool) {
        self.ask = self.ask.map(|_| found);
    }

    /// Search or ask, now (#986).
    #[cfg(test)]
    pub(crate) fn mode(&self) -> Mode {
        self.mode
    }

    /// Each open pane's mark, which its row in the list shows (#990).
    pub fn set_marks(&mut self, marks: HashMap<PaneId, &'static [u8]>, cx: &mut Context<Self>) {
        self.marks = marks;
        cx.notify();
    }

    /// The mark `pane`'s row shows.
    #[cfg(test)]
    pub(crate) fn mark_of(&self, pane: PaneId) -> Option<&'static [u8]> {
        self.marks.get(&pane).copied()
    }

    /// The field's text, then every listed entry's two lines as its row shows them (its tooltip
    /// is one of them).
    #[cfg(test)]
    pub(crate) fn shown_lines(&self, cx: &App) -> Vec<String> {
        let entries = self.rows.iter().enumerate().filter_map(|(at, row)| match row {
            Row::Entry(entry) => Some(screenshot::picker_lines(entry, number(&self.rows, at), cx)),
            Row::Heading(_) => None,
        });
        let field = self.input.read(cx).text().to_string();
        std::iter::once(field).chain(entries.flat_map(|(label, detail)| [label, detail])).collect()
    }
}

/// Row `at`'s place in its group (the entries since the heading above it), from 1: Home numbers
/// its rows so, and a host stays "SSH 1" whether the picker lists everything or opens on `@`.
fn number(rows: &[Row], at: usize) -> usize {
    rows[..=at].iter().rev().take_while(|r| matches!(r, Row::Entry(_))).count()
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let focused = self.input.read(cx).is_focused(window);
        let list: Vec<AnyElement> = self
            .rows
            .iter()
            .enumerate()
            .map(|(at, row)| match row {
                Row::Heading(title) => {
                    let colour =
                        blocked_colour(&self.rows, at).map_or(t.text_faint, |c| t.state(c));
                    heading(title, at == 0, colour).into_any_element()
                }
                Row::Entry(entry) => self.entry_row(at, entry, cx),
            })
            .collect();
        let add = div()
            .id("picker-add")
            .flex_none()
            .mt(px(8.0))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(manifold_ui::rpx(6.0))
            .text_size(px(tokens::UI_FONT_MD))
            .text_color(hsla(t.text_dim))
            .hover(|s| s.bg(hsla(t.hover)).text_color(hsla(t.text)))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.add_folder(cx)))
            .child("+ Add folder…");
        let asking = self.mode == Mode::Ask;
        let card = div()
            .id("picker")
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(Self::close))
            .on_action(cx.listener(Self::switch_mode))
            .on_action(cx.listener(Self::ask_now))
            .capture_action(cx.listener(Self::backspace))
            // A press anywhere else closes it and goes on to what it hit, as in Electron.
            .on_mouse_down_out(
                cx.listener(|_, _: &MouseDownEvent, _, cx| cx.emit(PickerEvent::Closed(None))),
            );
        let card = if self.ask.is_none() {
            card.child(field_box(&self.input, focused, &t))
                .child(list_box("picker-list", &self.scroll, list))
                .when(self.switch.is_none(), |card| card.child(add))
        } else if asking {
            // The list folds away; the field takes the accent and says what Enter does.
            let field = ask_field(&self.input, Mode::Ask, &t);
            let below = ask_line(self.ask == Some(true), &t);
            let id = ("picker-ask", self.switches);
            card.child(motion::fade_in(div().flex().flex_col().child(field).child(below), id, cx))
        } else {
            let field = ask_field(&self.input, Mode::Search, &t);
            let rest = div().flex().flex_col().min_h(px(0.0)).child(list_box(
                "picker-list",
                &self.scroll,
                list,
            ));
            let rest = rest.child(add);
            // Back from asking, the list comes in again; at the start it is simply there.
            let rest = if self.switches == 0 {
                rest.into_any_element()
            } else {
                motion::fade_in(rest, ("picker-search", self.switches), cx).into_any_element()
            };
            card.child(field).child(rest)
        };
        place_card(card, "picker-in", window, cx)
    }
}

/// The search field's box, the picker's and the prompt list's (#355).
pub(crate) fn field_box(input: &Entity<TextInput>, focused: bool, t: &ChromeTheme) -> Div {
    div()
        .flex_none()
        .px(px(12.0))
        .py(px(10.0))
        .bg(hsla(t.bg))
        .border_1()
        .border_color(hsla(if focused { t.border_active } else { t.border }))
        .rounded(manifold_ui::rpx(6.0))
        .text_size(px(tokens::UI_FONT_LG))
        .text_color(hsla(t.text))
        .child(input.clone())
}

/// The field where Ctrl+K can ask too (#986): a magnifier in front while it searches; while it
/// asks Claude Code's mark, a taller box in the accent and the "↵ Ask" chip, whose tip names
/// the keys.
fn ask_field(input: &Entity<TextInput>, mode: Mode, t: &ChromeTheme) -> Div {
    let asking = mode == Mode::Ask;
    let (mark, colour) =
        if asking { (icons::CLAUDE, t.accent) } else { (icons::SEARCH, t.text_faint) };
    let field = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.0))
        .px(px(12.0))
        .py(px(if asking { 13.0 } else { 10.0 }))
        .bg(hsla(t.bg))
        .border_1()
        .border_color(hsla(if asking { t.accent } else { t.border_active }))
        .rounded(manifold_ui::rpx(6.0))
        .text_size(px(tokens::UI_FONT_LG))
        .text_color(hsla(t.text))
        .child(icons::icon(mark, 15.0).text_color(hsla(colour)))
        .child(div().flex_1().min_w(px(0.0)).child(input.clone()));
    if !asking {
        return field;
    }
    let chip = div()
        .flex_none()
        .px(px(7.0))
        .py(px(1.0))
        .rounded(manifold_ui::rpx(5.0))
        .border_1()
        .border_color(hsla(t.border))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_dim))
        .child("\u{21b5} Ask");
    field.child(Tip::new("picker-ask-tip", ASK_TIP, chip))
}

/// The one line under the field while it asks: what it is for, or that Claude Code is missing.
fn ask_line(found: bool, t: &ChromeTheme) -> Div {
    let (text, colour) = if found { (ASK_LINE, t.text_faint) } else { (NOT_INSTALLED, t.danger) };
    div()
        .mt(px(8.0))
        .px(px(4.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(colour))
        .child(text)
}

/// The list under the field, at most 320 px, then it scrolls.
pub(crate) fn list_box(id: &'static str, scroll: &ScrollHandle, list: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_col()
        .min_h(px(0.0))
        .max_h(px(320.0))
        .mt(px(8.0))
        .child(ScrollArea::new(id, scroll).fit().children(list))
}

/// The card's look and place, the picker's and the prompt list's (#355): `card` holds its id, keys
/// and children. It drops in as the other cards do (`launcher-in`), 56 px below the window's top,
/// centred; the rest of the window stays live.
pub(crate) fn place_card(
    card: Stateful<Div>,
    motion_id: &'static str,
    window: &Window,
    cx: &App,
) -> Div {
    let t = *chrome(cx);
    let view = window.viewport_size();
    let card = card
        // Nothing under the card gets the mouse (a right-click would paste into a terminal).
        .occlude()
        .flex()
        .flex_col()
        .w(px(560.0))
        .max_w(view.width - px(40.0))
        .max_h(view.height - px(2.0 * 56.0))
        .p(px(10.0))
        .bg(hsla(t.bg_elev))
        .border_1()
        .border_color(hsla(t.border))
        .rounded(manifold_ui::rpx(tokens::RADIUS_LG))
        .shadow(vec![shadow(tokens::SHADOW_MODAL)])
        .font_family(ui_font())
        .line_height(relative(tokens::LINE_HEIGHT));
    let card = motion::card_in(card, motion_id, tokens::FADE_MS, Side::Above, Curve::EASE_OUT, cx);
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(56.0))
        .child(card)
}

/// The colour of the heading at `at` when it is the one over the blocked panes: its first pane's.
fn blocked_colour(rows: &[Row], at: usize) -> Option<u32> {
    match (rows.get(at), rows.get(at + 1)) {
        (Some(Row::Heading(NEEDS_YOU)), Some(Row::Entry(entry))) => {
            entry.badge.as_ref().map(|(_, colour)| *colour)
        }
        _ => None,
    }
}

/// A section's heading (Electron's `.st-eyebrow.launcher-section`).
pub(crate) fn heading(title: &str, first: bool, colour: Rgba) -> Div {
    div()
        .mt(px(if first { 4.0 } else { 12.0 }))
        .mr(px(2.0))
        .mb(px(4.0))
        .ml(px(10.0))
        .text_size(px(tokens::UI_FONT_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(colour))
        .child(title.to_uppercase())
}

/// What choosing `entry` runs. An ad-hoc SSH tab is named after its destination, not after its
/// "Connect to …" row. With `switch`, an SSH target switches that pane instead of opening a tab.
fn entry_action(entry: &Entry, switch: Option<PaneId>) -> Option<Box<dyn Action>> {
    match &entry.target {
        Target::Folder { path, .. } => Some(Box::new(OpenFolder { path: path.clone() })),
        Target::Workspace { id } => Some(Box::new(OpenWorkspace { id: id.clone() })),
        Target::Action { id, .. } => action_for(id),
        Target::Pane { id, .. } => Some(Box::new(ShowPane { id: *id })),
        Target::Layout { id } => Some(Box::new(SetLayout { id: id.clone().unwrap_or_default() })),
        Target::Duplicate { mod_id } => {
            Some(Box::new(Duplicate { mod_id: mod_id.clone().unwrap_or_default() }))
        }
        Target::BlockPane { block } => Some(Box::new(OpenBlockPane { block: block.clone() })),
        Target::Ssh { reference, .. } => {
            let (target, name) = (ssh_ref_json(reference), entry.tab_name().to_owned());
            let action: Box<dyn Action> = match switch {
                Some(pane) => Box::new(SwitchPaneSsh { pane, target, name }),
                None => Box::new(OpenSsh { target, name }),
            };
            Some(action)
        }
    }
}

/// The app's action for a picker action (Electron's `runPickerAction`); `None` for the ones whose
/// target is not in the app yet, which the picker then does not list: the side panels' tabs
/// (#27, #28), and the flagged ones.
pub(crate) fn action_for(id: &str) -> Option<Box<dyn Action>> {
    let action: Box<dyn Action> = match id {
        "new-tab" => Box::new(NewTab),
        "close-tab" => Box::new(CloseTab),
        "reopen-tab" => Box::new(ReopenTab),
        "split-row" => Box::new(SplitRight),
        "split-col" => Box::new(SplitDown),
        "close-pane" => Box::new(ClosePane),
        "maximize" => Box::new(ToggleMaximize),
        "even" => Box::new(EvenPanes),
        "flip-split" => Box::new(FlipSplit),
        "find" => Box::new(FindInPane),
        "sidebar" => Box::new(ToggleSidebar),
        "side-panel" => Box::new(ToggleSidePanel),
        "memory" => Box::new(ShowSideTab { tab: "memory".into() }),
        "files" => Box::new(ShowSideTab { tab: "files".into() }),
        "home" => Box::new(OpenHome),
        "settings" => Box::new(OpenSettings),
        "customise" => Box::new(crate::workspace::OpenCustomise),
        "office" => Box::new(OpenOffice),
        "activity" => Box::new(crate::workspace::OpenActivity),
        "sftp" => Box::new(crate::sftp::OpenSftp),
        "port-forwards" => Box::new(crate::port_forward::OpenPortForwards),
        "smoke-tests" => Box::new(crate::workspace::OpenSmokeChecks),
        "browser-pane" => Box::new(SplitBrowser),
        "agent-pane" => Box::new(SplitAgent),
        _ => return None,
    };
    Some(action)
}

/// The entries, read off the config as Electron's `load()` hands them to `buildPickerEntries`.
/// `ssh_only`: a pane's "All SSH targets…" (#606), which lists nothing else.
fn entries(
    config: &Config,
    config_hosts: &[String],
    actions: &[&'static ActionDef],
    panes: &[OpenPane],
    ssh_only: bool,
) -> Vec<Entry> {
    let list = |key: &str| config.get(key).and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let text = |v: &Value, key: &str| String::from(v[key].as_str().unwrap_or_default());
    let favorites: Vec<Favorite> = list("favorites")
        .iter()
        .map(|f| Favorite { label: text(f, "label"), path: text(f, "path") })
        .collect();
    let recents: Vec<String> =
        list("recents").iter().filter_map(|r| r.as_str().map(String::from)).collect();
    let workspaces: Vec<Workspace> = list("workspaces")
        .iter()
        .map(|w| Workspace {
            id: text(w, "id"),
            name: text(w, "name"),
            root_cwd: text(w, "rootCwd"),
            last_opened_at: w.get("lastOpenedAt").and_then(Value::as_f64).unwrap_or(0.0),
            hidden: workspaces::is_hidden(w),
        })
        .collect();
    let path_links: HashMap<String, String> = config
        .get("pathLinks")
        .and_then(|p| p.get("links"))
        .and_then(Value::as_object)
        .map(|links| {
            links.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()
        })
        .unwrap_or_default();
    let ssh_profiles: Vec<SshProfile> = list("sshProfiles")
        .iter()
        .map(|p| {
            // The profile's own `user@host:port`, read back; one that does not read back (a
            // hand-edited host) is shown as it is.
            let shown = ssh::profile_destination(p);
            let dest = parse_destination(&shown).unwrap_or(Destination {
                host: shown,
                user: None,
                port: None,
            });
            SshProfile { id: text(p, "id"), name: text(p, "name"), dest }
        })
        .collect();
    let ssh_groups: Vec<SshGroup> = list("sshGroups")
        .iter()
        .map(|g| SshGroup {
            name: text(g, "name"),
            member_ids: g
                .get("memberIds")
                .and_then(Value::as_array)
                .map(|ids| ids.iter().filter_map(|id| id.as_str().map(String::from)).collect())
                .unwrap_or_default(),
        })
        .collect();
    let mut all = build_entries(&manifold_core::picker::Sources {
        favorites: &favorites,
        recents: &recents,
        workspaces: &workspaces,
        path_links: &path_links,
        ssh_profiles: &ssh_profiles,
        ssh_groups: &ssh_groups,
        config_hosts,
        actions,
        panes,
    });
    if ssh_only {
        all.retain(|e| matches!(e.target, Target::Ssh { .. }));
    }
    all
}

/// `config` with `path` among the favorites (unless it is one already), as "+ Add folder" adds it.
fn with_favorite(config: &Config, path: &str) -> Config {
    let mut next = config.clone();
    let favorites = next.entry("favorites").or_insert_with(|| json!([]));
    if let Some(list) = favorites.as_array_mut()
        && !list.iter().any(|f| f["path"] == path)
    {
        list.push(json!({"label": label_from_cwd(path), "path": path}));
    }
    next
}

fn mru_path(cx: &App) -> Option<PathBuf> {
    crate::config::data_dir(cx).map(|dir| dir.join(MRU_FILE))
}

pub(crate) fn load_mru(cx: &App) -> Vec<String> {
    let Some(text) = mru_path(cx).and_then(|p| std::fs::read_to_string(p).ok()) else {
        return Vec::new();
    };
    let list: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
    list.into_iter().filter_map(|k| k.as_str().map(String::from)).collect()
}

/// Losing it only costs the order of the Recent section, so a failed write is not an error.
fn save_mru(cx: &App, mru: &[String]) {
    if let Some(path) = mru_path(cx) {
        let _ = write_atomic(&path, json!(mru).to_string().as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use manifold_core::picker::ACTIONS;

    #[test]
    fn every_action_runs_the_apps_own() {
        let waiting: Vec<&str> =
            ACTIONS.iter().map(|a| a.id).filter(|id| action_for(id).is_none()).collect();
        assert_eq!(waiting, Vec::<&str>::new());
    }

    /// #624: Activity is offered with no flag on, and runs what the title bar's button runs.
    #[test]
    fn the_picker_offers_activity_in_every_build() {
        let state = ActionState {
            flags: Vec::new(),
            has_tab: false,
            can_flip: false,
            has_closed_tab: false,
        };
        let offered: Vec<&str> = available_actions(&state).iter().map(|a| a.id).collect();
        assert!(offered.contains(&"activity"), "{offered:?}");
        let action = action_for("activity").expect("Activity has its action");
        assert!(action.partial_eq(&crate::workspace::OpenActivity));
    }

    /// #434: Ctrl+K offers SFTP in every build (the title bar does); Usage is gone (#479).
    #[test]
    fn the_picker_offers_sftp_where_the_app_does() {
        let state = ActionState {
            flags: crate::workspace::picker_flags(),
            has_tab: true,
            can_flip: true,
            has_closed_tab: true,
        };
        let offered: Vec<&str> = available_actions(&state).iter().map(|a| a.id).collect();
        assert!(offered.contains(&"sftp"), "{offered:?}");
        assert!(!offered.contains(&"usage"), "{offered:?}");
    }

    #[test]
    fn a_pane_row_goes_to_that_pane() {
        let target = Target::Pane { id: 7, needs_you: false };
        let (key, label) = ("pane:7".into(), "x".into());
        let entry = Entry { key, label, detail: String::new(), target, badge: None };
        assert!(entry_action(&entry, None).unwrap().partial_eq(&ShowPane { id: 7 }));
    }

    /// #940: "Open <block> as a pane" opens that block beside the active pane.
    #[test]
    fn a_block_pane_row_opens_that_block_beside() {
        let target = Target::BlockPane { block: "office".into() };
        let (key, label) = ("block-pane:office".into(), "Open Office as a pane".into());
        let entry = Entry { key, label, detail: String::new(), target, badge: None };
        let want = crate::workspace::OpenBlockPane { block: "office".into() };
        assert!(entry_action(&entry, None).unwrap().partial_eq(&want));
    }

    /// Only "Needs you" takes the colour (#373): with text typed, a blocked pane leads "Panes".
    #[test]
    fn the_blocked_panes_heading_takes_their_colour() {
        let target = Target::Pane { id: 7, needs_you: true };
        let row = Row::Entry(Entry {
            key: "pane:7".into(),
            label: "x".into(),
            detail: String::new(),
            target,
            badge: Some(("Needs approval".into(), 0xff8800)),
        });
        let list = [Row::Heading(NEEDS_YOU), row.clone(), Row::Heading("Panes"), row];
        assert_eq!(blocked_colour(&list, 0), Some(0xff8800));
        assert_eq!(blocked_colour(&list, 2), None);
        assert_eq!(blocked_colour(&list, 3), None);
    }

    #[test]
    fn reads_every_kind_off_the_config() {
        let config = json!({
            "favorites": [{"label": "site", "path": "/code/site"}],
            "recents": ["/code/api", "/code/site"],
            "workspaces": [{"id": "w1", "name": "Backend", "rootCwd": "/code/api"}],
            "pathLinks": {"links": {"workspace:w1": "/mnt/api"}},
            "sshProfiles": [{"id": "p1", "name": "core", "host": "core.lan", "user": "root",
                "port": 2222}],
            "sshGroups": [{"id": "g1", "name": "Lab", "memberIds": ["p1"]}]
        });
        let Value::Object(config) = config else { unreachable!() };
        let all = entries(&config, &["bastion".into()], &[], &[], false);
        let lines: Vec<(&str, &str)> =
            all.iter().map(|e| (e.label.as_str(), e.detail.as_str())).collect();
        assert_eq!(
            lines,
            [
                ("site", "/code/site"),
                ("api", "/code/api"),
                ("Backend", "/mnt/api"),
                ("core", "root@core.lan:2222 · Lab"),
                ("bastion", "~/.ssh/config"),
            ]
        );
        // A pane's "All SSH targets…" (#606): its SSH targets only.
        let ssh = entries(&config, &["bastion".into()], &[], &[], true);
        let labels: Vec<&str> = ssh.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels, ["core", "bastion"]);
    }

    /// #610: a pane's "All SSH targets…" names what it searches; Ctrl+K keeps its prefixes.
    #[test]
    fn the_target_pickers_field_speaks_of_ssh_targets_only() {
        assert_eq!(placeholder(Some(7)), "Search SSH targets\u{2026}");
        assert_eq!(placeholder(None), PLACEHOLDER);
    }

    /// #606: in a pane's "All SSH targets…", a pick switches that pane; it opens no tab.
    #[test]
    fn a_pick_for_a_pane_switches_that_pane() {
        let Value::Object(config) =
            json!({"sshProfiles": [{"id": "p1", "name": "core", "host": "core.lan"}]})
        else {
            unreachable!()
        };
        let profile = &entries(&config, &[], &[], &[], true)[0];
        let target = json!({"kind": "profile", "id": "p1"});
        let want = SwitchPaneSsh { pane: 7, target, name: "core".into() };
        assert!(entry_action(profile, Some(7)).unwrap().partial_eq(&want));
    }

    #[test]
    fn an_ssh_tab_is_named_like_its_header() {
        let Value::Object(config) =
            json!({"sshProfiles": [{"id": "p1", "name": "core", "host": "core.lan"}]})
        else {
            unreachable!()
        };
        let profile = &entries(&config, &[], &[], &[], false)[0];
        let want = OpenSsh { target: json!({"kind": "profile", "id": "p1"}), name: "core".into() };
        assert!(entry_action(profile, None).unwrap().partial_eq(&want));
        // Typed in, not "Connect to u@127.0.0.1:1".
        let adhoc = manifold_core::picker::adhoc_entry("u@127.0.0.1:1").unwrap();
        let action = entry_action(&adhoc, None).unwrap();
        let open = action.as_any().downcast_ref::<OpenSsh>().unwrap();
        assert_eq!(open.name, "u@127.0.0.1:1");
    }

    #[test]
    fn a_folder_is_added_to_the_favorites_once() {
        let Value::Object(config) = json!({"favorites": []}) else { unreachable!() };
        let once = with_favorite(&config, "/code/api");
        assert_eq!(once["favorites"], json!([{"label": "api", "path": "/code/api"}]));
        assert_eq!(with_favorite(&once, "/code/api"), once);
    }
}
