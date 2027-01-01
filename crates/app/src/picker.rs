//! The Ctrl+K picker: one field over one list of folders and favorites, projects with their saved
//! tabs and worktrees, servers, agents, actions and Settings. What it lists and in which order is
//! `trunkr_core::picker`; this is the card, the keys and the mouse. It lies over the window beside
//! the workspace's content, so no workspace chord acts while it has the keys. A choice closes it and
//! hands the workspace an action to run. What it finds beside its own list, files and earlier
//! conversations, is [`found`].

pub(crate) mod found;

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    Action, AnyElement, App, Bounds, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, KeyBinding, MouseButton, MouseDownEvent, Pixels, ScrollHandle, Stateful,
    Subscription, WeakFocusHandle, Window, actions, div, prelude::*, px, relative,
};
use serde_json::{Value, json};
use trunkr_config::atomic::write_atomic;
use trunkr_config::repair::Config;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::keybindings::Action as KeyAction;
use trunkr_core::layout::PaneId;
use trunkr_core::picker::{
    ActionDef, ActionState, Entry, Favorite, OpenPane, Row, SshGroup, SshProfile, Target,
    available_actions, build_entries, move_selection, parse_query, push_mru, ssh_backspace_fill,
    start_selection, without_favorite,
};
use trunkr_core::projects::Project;
use trunkr_core::sftp::visible_name;
use trunkr_core::ssh::{self, Destination, SshRef, parse_destination};
use trunkr_core::wizard::ssh_ref_json;
use trunkr_pulse::earlier::Talk;
use trunkr_pulse::state::AgentState;
use trunkr_ui::motion::{self, Curve, Side};
use trunkr_ui::text_input_actions::Backspace;
use trunkr_ui::{
    PickerRow, ScrollArea, TextFieldEvent, TextInput, Tip, chrome, hsla, shadow, ui_font,
};

use crate::config::AppConfig;
use crate::files_panel::file_icon;
use crate::icons::{self, PaneMark};
use crate::page_store::PageEvent;
use crate::workspace::doc_icon;
use crate::workspace::first_steps::ShowFirstSteps;
use crate::workspace::found::{OpenFile, SearchConversations, SearchFiles, ShowDocument};
use crate::workspace::library;
use crate::workspace::page_icon;
use crate::workspace::projects::{
    CleanUpWorktrees, JustStart, MakeProject, Picture, SetUpWorktrees, ShowProject, ShowWorktree,
    UpdateWorktrees, shown_folder,
};
use crate::workspace::tour::ShowTour;
use crate::workspace::{
    AddProject, AddServer, AddServerProject, ClearTerminal, CloneRepository, CloseFinished,
    CloseOthers, ConnectServer, ContinueWith, EarlierConversations, FindInPane, GitAllOfBranch,
    GitFetch, GitHistory, GitPull, GitPullRequest, GitPush, HideProject, NewAgent, NewSavedTab,
    OpenFolder, OpenPage, OpenSsh, OpenWorkspace, ProjectNote, ROW, RemoveWorktree, RenamePane,
    RenameProject, RenameTab, SelectTerminal, ShowPane, ShowPlans, ShowSetting, ShowSideTab,
    SplitBrowser, StartAgain, SwitchAccount, SwitchBranch, SwitchPaneSsh, WaitingGoOn, WriteCommit,
    row_button,
};

actions!(picker, [SelectUp, SelectDown, PageUp, PageDown, Dismiss]);

const CONTEXT: &str = "Picker";
/// PageUp/PageDown step: about one screenful of the 320 px list.
const PAGE: isize = 8;
const PLACEHOLDER: &str = "Search\u{2026}  (/ files, @ servers, > actions)";

/// What the picker is up for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum For {
    /// Ctrl+K: everything.
    Everything,
    /// "Connect to a server": the servers, to open one where the user is.
    Servers,
    /// A pane's "All SSH targets…" (#606): the servers, and a pick switches this pane.
    Pane(PaneId),
}

impl For {
    /// The field's placeholder: it names what is searched (#610).
    fn placeholder(self) -> &'static str {
        match self {
            For::Everything => PLACEHOLDER,
            For::Servers => "Connect to a server\u{2026}",
            For::Pane(_) => "Search servers\u{2026}",
        }
    }
}

/// The recently picked entries, most recent first. Device-local, not in the
/// config: the config syncs, this is this machine's habit.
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
    ];
    keys.extend(close.map(|k| KeyBinding::new(k, Dismiss, c)));
    keys
}

/// What each open pane is, by its icon, and its agent's state.
type PaneMarks = HashMap<PaneId, (PaneMark, Option<AgentState>)>;

/// The projects' pictures, by the id of each, with the name it goes by.
type Pictures = HashMap<String, (Picture, String)>;

pub enum PickerEvent {
    /// The picker is done: Esc, Ctrl+K or a click outside (`None`), or a choice and the action
    /// that opens it.
    Closed(Option<Box<dyn Action>>),
    /// The same, with an earlier conversation that is to go on, and whether its folder is there.
    GoOn(Box<Talk>, bool),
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
    what: For,
    found: found::Found,
    /// As the sidebar shows the panes and the projects (#990).
    marks: PaneMarks,
    pictures: Pictures,
    /// Where the button lies that opens it: a click there closes it.
    button: Rc<Cell<Bounds<Pixels>>>,
    /// Those the pages an agent wrote were made in.
    projects: Vec<Project>,
    _events: [Subscription; 2],
}

impl EventEmitter<PickerEvent> for Picker {}

impl Picker {
    /// Opens on `query` and takes the keyboard. `state` says which actions apply now.
    pub fn new(
        query: &str,
        state: &ActionState,
        projects: &[Project],
        panes: &[OpenPane],
        what: For,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let actions: Vec<&'static ActionDef> =
            available_actions(state).into_iter().filter(|a| action_for(a.id).is_some()).collect();
        let home = trunkr_config::paths::home_dir().unwrap_or_default();
        let hosts = crate::launch::config_hosts(&home);
        crate::agents::look_if_old(cx);
        // The pages an agent wrote are found by their names once that list is read.
        let pages = crate::page_store::store(cx);
        // Enter on "New agent" takes the first row.
        let agents = crate::agents::to_start(cx).unwrap_or_default();
        let agents: Vec<_> = agents.into_iter().map(|def| (def.id, def.name)).collect();
        let none = Config::default();
        let config = cx.try_global::<AppConfig>().map_or(&none, |file| &file.0.config);
        let lists = Lists {
            projects,
            home: &home.to_string_lossy(),
            hosts: &hosts,
            agents: &agents,
            actions: &actions,
            panes,
        };
        let entries = entries(config, &lists, what);
        let input = cx.new(|cx| {
            let mut input = TextInput::new(false, query, cx);
            input.set_placeholder(what.placeholder().into(), cx);
            input
        });
        let restore = window.focused(cx).map(|h| h.downgrade());
        window.focus(&input.focus_handle(cx), cx);
        let events = [
            cx.subscribe_in(&input, window, Self::input_event),
            cx.subscribe(&pages, |this, _, _: &PageEvent, cx| {
                if !this.navigated && !this.query(cx).is_empty() {
                    this.refilter(cx);
                }
            }),
        ];
        let mut this = Picker {
            input,
            entries,
            rows: Vec::new(),
            mru: load_mru(cx),
            selected: None,
            navigated: false,
            scroll: ScrollHandle::new(),
            restore,
            what,
            found: found::Found::default(),
            marks: HashMap::new(),
            pictures: HashMap::new(),
            button: Rc::default(),
            projects: projects.to_vec(),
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
                self.refilter(cx);
            }
            TextFieldEvent::Submit => {
                if let Some(at) = self.selected {
                    self.choose_at(at, window, cx);
                }
            }
        }
    }

    /// What the field says, as [`rows`] reads it: servers alone need no `@`.
    fn query(&self, cx: &App) -> String {
        let typed = self.input.read(cx).text();
        match self.what {
            For::Servers | For::Pane(_) if !typed.trim_start().starts_with('@') => {
                format!("@{typed}")
            }
            _ => typed.to_string(),
        }
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        self.look(&query, cx);
        self.rows = self.rows_of(&query, cx);
        self.select(start_selection(&self.rows, &query), cx);
    }

    fn select(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        self.selected = at;
        // The last one stands under the list.
        if let Some(at) = at.filter(|&at| matches!(self.rows[at], Row::Entry(_))) {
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

    fn dismiss(&mut self, _: &Dismiss, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(PickerEvent::Closed(None));
    }

    /// On an SSH row reached with the arrows, Backspace puts the row's destination into the field
    /// to edit, instead of deleting one character. Taken before the field sees it; any other
    /// Backspace goes on to the field.
    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        let entry = self.selected.and_then(|at| self.rows[at].entry());
        let input = self.input.read(cx);
        let fill = ssh_backspace_fill(entry, self.navigated, input.caret_at_end(), &input.text());
        let Some(fill) = fill else { return };
        cx.stop_propagation();
        // The field reports the change, which filters anew.
        self.input.update(cx, |input, cx| input.set_text(&fill, cx));
    }

    fn choose_at(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(at) else { return };
        let Some(entry) = row.entry().cloned() else { return };
        let query = self.query(cx);
        let text = || parse_query(&query).1.to_owned();
        match &entry.target {
            // The field reports the change, which lists them.
            Target::AllFiles => {
                let all = format!("/{}", text());
                self.input.update(cx, |input, cx| input.set_text(&all, cx));
                return window.focus(&self.input.focus_handle(cx), cx);
            }
            Target::InFiles => {
                let search = SearchFiles { text: text() };
                return cx.emit(PickerEvent::Closed(Some(Box::new(search))));
            }
            Target::InTalks => {
                let search = SearchConversations { text: text() };
                return cx.emit(PickerEvent::Closed(Some(Box::new(search))));
            }
            Target::Talk { .. } => {
                let Some((talk, there)) = self.found.talk(&entry.key) else { return };
                return cx.emit(PickerEvent::GoOn(Box::new(talk), there));
            }
            _ => {}
        }
        // An ad-hoc destination is built from the typed text and is in no list: its key could
        // never come back, it would only push a real entry out. Nor does a pane's id outlive
        // the run, and what is only found by typing has no place among them.
        let once = matches!(row, Row::Last(_))
            || matches!(
                entry.target,
                Target::Ssh { reference: SshRef::Adhoc(_), .. }
                    | Target::Pane { .. }
                    | Target::WebPage { .. }
                    | Target::Document { .. }
                    | Target::File { .. }
                    | Target::Setting { .. }
                    | Target::Page { .. }
            );
        if !once {
            self.mru = push_mru(&self.mru, &entry.key);
            save_mru(cx, &self.mru);
        }
        cx.emit(PickerEvent::Closed(entry_action(&entry, self.what)));
    }

    fn entry_row(&self, at: usize, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let fav = matches!(entry.target, Target::Folder { fav: true, .. });
        let (label, detail) = (entry.label.clone(), entry.detail.clone());
        let tip = match &entry.target {
            // Its row names the project; where it is stands nowhere else.
            Target::Checkout { folder, .. } => shown_folder(folder),
            Target::File { path, .. } => visible_name(path),
            Target::Talk { .. } => label.clone(),
            _ if detail.is_empty() => label.clone(),
            _ => detail.clone(),
        };
        let label = if fav { format!("★ {label}") } else { label };
        let t = *chrome(cx);
        let mut row = PickerRow::new(("picker-row", at), label).selected(self.selected == Some(at));
        if !detail.is_empty() {
            row = row.path(detail);
        }
        if let Target::Folder { path, fav: true } = &entry.target {
            row = row.end(self.remove_button(at, path.clone(), &t, cx));
        }
        if let Some(chord) = self.chord_of(entry, cx) {
            let chord = div().text_size(px(tokens::UI_FONT_XS)).child(chord);
            row = row.end(chord.text_color(hsla(t.text_faint)).into_any_element());
        }
        row = row.lead(self.lead_of(at, entry, &t));
        if let Target::Pane { id, .. } = &entry.target
            && let Some(&(_, Some(state))) = self.marks.get(id)
        {
            row = row.end(crate::workspace::state_mark(state, t.bg_elev, 7.0, &t));
        }
        // Both lines are cut off with …: the tooltip has the whole of it.
        let row = div()
            .group(ROW)
            .debug_selector(move || format!("picker-row-{at}"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.choose_at(at, window, cx)
                }),
            )
            .child(row);
        Tip::new(("picker-tip", at), tip, row).into_any_element()
    }

    /// What the row of `entry` begins with: every row has something there, so their texts stand in
    /// one column.
    fn lead_of(&self, at: usize, entry: &Entry, t: &ChromeTheme) -> AnyElement {
        let icon = |glyph| icons::icon(glyph, tokens::ICON).text_color(hsla(t.text_dim));
        let glyph = match &entry.target {
            Target::InFiles | Target::InTalks => icons::SEARCH,
            _ if matches!(self.rows[at], Row::Last(_)) => icons::PLUS,
            Target::Pane { id, .. } => match self.marks.get(id) {
                Some((mark, _)) => return mark.draw_own(tokens::ICON, t.text_dim, t),
                None => icons::SHELL,
            },
            Target::NewAgent { id } => match trunkr_core::agents::find(id) {
                Some(def) => return icons::agent_lead(def.id)(t),
                None => icons::AGENT,
            },
            Target::Project { id } => match self.pictures.get(id) {
                Some((picture, name)) => return picture.draw(name).into_any_element(),
                None => icons::FOLDER,
            },
            Target::Folder { .. } => icons::FOLDER,
            Target::SavedTab { .. } => icons::SAVED,
            Target::Checkout { .. } => icons::BRANCH,
            Target::Ssh { .. } => icons::SERVER,
            Target::Action { id, .. } => action_icon(id).unwrap_or(icons::RIGHT),
            Target::Setting { page, .. } => page_icon(page),
            Target::WebPage { .. } => icons::GLOBE,
            Target::File { path, .. } => file_icon(path),
            Target::Document { kind, .. } => doc_icon(*kind),
            Target::Talk { agent, .. } => match trunkr_core::agents::find(agent) {
                Some(def) => return icons::agent_lead(def.id)(t),
                None => icons::CHAT,
            },
            Target::AllFiles => icons::MORE,
            Target::Page { .. } => icons::PAGES,
        };
        icon(glyph).into_any_element()
    }

    /// × on a favorite's row, while the pointer is on that: nothing adds one any more.
    fn remove_button(
        &self,
        at: usize,
        path: String,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = row_button(("picker-remove", at), icons::CLOSE, t)
            .debug_selector(move || format!("picker-remove-{at}"))
            // The press alone would pick the row under it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.remove_favorite(&path, cx);
            }));
        let button = Tip::new(("picker-remove-tip", at), "Remove from list", button);
        div().invisible().group_hover(ROW, |s| s.visible()).child(button).into_any_element()
    }

    /// The favorite at `path` goes, on every device that syncs them.
    fn remove_favorite(&mut self, path: &str, cx: &mut Context<Self>) {
        crate::config::update(cx, |config| without_favorite(config, path));
        let is =
            |e: &Entry| matches!(&e.target, Target::Folder { path: at, fav } if *fav && at == path);
        self.entries.retain(|entry| !is(entry));
        self.refilter(cx);
    }

    /// The keys that do what `entry` does, as they are set now.
    fn chord_of(&self, entry: &Entry, cx: &App) -> Option<String> {
        let action = match entry.target {
            Target::Action { id, .. } => KeyAction::from_id(id)?,
            Target::InFiles => KeyAction::SearchFiles,
            // What is typed for them.
            Target::AllFiles => return Some("/".to_owned()),
            _ => return None,
        };
        let keys = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
        keys.chord(action).map(str::to_owned)
    }

    /// Each open pane's icon and its agent's state, which its row in the list shows (#990), and the
    /// projects' pictures.
    pub fn set_marks(&mut self, marks: PaneMarks, pictures: Pictures, cx: &mut Context<Self>) {
        (self.marks, self.pictures) = (marks, pictures);
        cx.notify();
    }

    /// Where the button lies that opens the picker, as it is drawn.
    pub fn set_button(&mut self, at: Rc<Cell<Bounds<Pixels>>>) {
        self.button = at;
    }

    /// What `pane`'s row shows of it.
    #[cfg(test)]
    pub(crate) fn mark_of(&self, pane: PaneId) -> Option<(PaneMark, Option<AgentState>)> {
        self.marks.get(&pane).copied()
    }

    /// What the rows say, a heading behind "# ", and the marked one's place.
    #[cfg(test)]
    pub(crate) fn lines(&self) -> (Vec<String>, Option<usize>) {
        let line = |row: &Row| match row {
            Row::Heading(title) => format!("# {title}"),
            Row::Entry(entry) | Row::Last(entry) => entry.label.clone(),
        };
        (self.rows.iter().map(line).collect(), self.selected)
    }

    /// Whether something is still to come.
    #[cfg(test)]
    pub(crate) fn still_looks(&self, cx: &App) -> bool {
        self.found.still_looks(cx)
    }

    #[cfg(test)]
    pub(crate) fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_text(text, cx));
    }

    #[cfg(test)]
    pub(crate) fn mark_next(&mut self, cx: &mut Context<Self>) {
        self.step(1, cx);
    }

    #[cfg(test)]
    pub(crate) fn enter(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_at(at, window, cx);
    }
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let focused = self.input.read(cx).is_focused(window);
        let (mut list, mut last) = (Vec::new(), Vec::new());
        for (at, row) in self.rows.iter().enumerate() {
            match row {
                Row::Heading(title) => {
                    list.push(heading(title, at == 0, t.text_faint).into_any_element())
                }
                Row::Entry(entry) => list.push(self.entry_row(at, entry, cx)),
                Row::Last(entry) => last.push(self.entry_row(at, entry, cx)),
            }
        }
        if list.is_empty() {
            let nothing = parse_query(&self.query(cx)).1.is_empty() && self.what != For::Everything;
            let line = match nothing {
                true => "No servers yet",
                // Not to be taken for the end of it: a server takes a while.
                false if self.found.still_looks(cx) => "Searching\u{2026}",
                false => "Nothing found",
            };
            let line = div().px(px(8.0)).py(px(6.0)).child(line);
            list.push(
                line.text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_faint))
                    .into_any_element(),
            );
        }
        let card = div()
            .id("picker")
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::dismiss))
            .capture_action(cx.listener(Self::backspace))
            // A press anywhere else closes it and goes on to what it hit. On its own button the
            // click does: closed by the press, it would be opened again.
            .on_mouse_down_out(cx.listener(|this, e: &MouseDownEvent, _, cx| {
                if !this.button.get().contains(&e.position) {
                    cx.emit(PickerEvent::Closed(None));
                }
            }))
            .child(field_box(&self.input, focused, &t))
            .child(list_box("picker-list", &self.scroll, list))
            .when(!last.is_empty(), |d| {
                // Under a line: it stays while the list scrolls.
                let foot = div().flex_none().mt(px(8.0)).pt(px(8.0));
                d.child(foot.border_t_1().border_color(hsla(t.border)).children(last))
            });
        place_card(card, "picker-in", window, cx)
    }
}

/// The search field's box, the picker's and the prompt list's (#355).
pub(crate) fn field_box(input: &Entity<TextInput>, focused: bool, t: &ChromeTheme) -> Div {
    div()
        .flex_none()
        .px(px(12.0))
        .py(px(8.0))
        .bg(hsla(t.bg_elev))
        .border_1()
        .border_color(hsla(if focused { t.field_focus() } else { t.field_line() }))
        .rounded(trunkr_ui::rpx(tokens::CTL_RADIUS))
        .text_size(px(tokens::CTL_FONT))
        .text_color(hsla(t.text))
        .child(input.clone())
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
    let view = window.viewport_size();
    let card = card.w(px(560.0)).max_w(view.width - px(40.0)).max_h(view.height - px(2.0 * 56.0));
    put_card(card, motion_id, cx)
}

/// [`place_card`] for one of `size`, whatever it shows.
pub(crate) fn place_wide_card(
    card: Stateful<Div>,
    motion_id: &'static str,
    (width, height): (f32, f32),
    cx: &App,
) -> Div {
    put_card(card.w(px(width)).h(px(height)), motion_id, cx)
}

fn put_card(card: Stateful<Div>, motion_id: &'static str, cx: &App) -> Div {
    let t = *chrome(cx);
    let card = card
        // Nothing under the card gets the mouse (a right-click would paste into a terminal).
        .occlude()
        .flex()
        .flex_col()
        .p(px(tokens::SPACE_MD))
        .bg(hsla(t.bg_elev))
        .border_1()
        .border_color(hsla(t.border))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_LG))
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

/// A section's heading.
pub(crate) fn heading(title: &str, first: bool, colour: Rgba) -> Div {
    div()
        .mt(px(if first { 4.0 } else { 12.0 }))
        .mx(px(8.0))
        .mb(px(4.0))
        .text_size(px(tokens::UI_FONT_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(colour))
        .child(title.to_owned())
}

/// What choosing `entry` runs. An ad-hoc SSH tab is named after its destination, not after its
/// "Connect to …" row. Up for a pane, a server switches that one instead of opening a tab.
fn entry_action(entry: &Entry, what: For) -> Option<Box<dyn Action>> {
    match &entry.target {
        Target::Folder { path, .. } => Some(Box::new(OpenFolder { path: path.clone() })),
        Target::Project { id } => Some(Box::new(ShowProject { id: id.clone() })),
        Target::SavedTab { id } => Some(Box::new(OpenWorkspace { id: id.clone() })),
        Target::Checkout { project, folder } => {
            Some(Box::new(ShowWorktree { project: project.clone(), folder: folder.clone() }))
        }
        Target::NewAgent { id } => Some(Box::new(NewAgent { id: Some(id.clone()), account: None })),
        Target::Action { id, .. } => action_for(id),
        Target::Pane { id, .. } => Some(Box::new(ShowPane { id: *id })),
        Target::Page { id } => Some(Box::new(OpenPage { id: id.clone() })),
        Target::Setting { page, row } => {
            let (name, place) = (entry.label.clone(), entry.detail.clone());
            Some(Box::new(ShowSetting { page, row: *row, name, place }))
        }
        Target::WebPage { id } => Some(Box::new(ShowPane { id: *id })),
        Target::Document { kind, .. } => Some(Box::new(ShowDocument { kind: *kind })),
        Target::File { folder, path, line, col, .. } => {
            let (folder, path) = (folder.clone(), path.clone());
            Some(Box::new(OpenFile { folder, path, line: *line, col: *col }))
        }
        // The picker itself has what they need.
        Target::Talk { .. } | Target::AllFiles | Target::InFiles | Target::InTalks => None,
        Target::Ssh { reference, .. } => {
            let (target, name) = (ssh_ref_json(reference), entry.tab_name().to_owned());
            let action: Box<dyn Action> = match what {
                For::Pane(pane) => Box::new(SwitchPaneSsh { pane, target, name }),
                _ => Box::new(OpenSsh { target, name }),
            };
            Some(action)
        }
    }
}

/// The app's action for a picker action: a shortcut's own, or what is only a row here. `None`: this
/// build has none, and the picker does not list it.
fn action_for(id: &str) -> Option<Box<dyn Action>> {
    let action: Box<dyn Action> = match id {
        "just-start-terminal" => Box::new(JustStart::terminal()),
        "make-project" => Box::new(MakeProject),
        "add-project" => Box::new(AddProject),
        "add-server-project" => Box::new(AddServerProject),
        "clone-repository" => Box::new(CloneRepository),
        "connect-server" => Box::new(ConnectServer),
        "add-server" => Box::new(AddServer),
        "new-saved-tab" => Box::new(NewSavedTab),
        "hide-project" => Box::new(HideProject),
        "rename-project" => Box::new(RenameProject),
        "remove-worktree" => Box::new(RemoveWorktree),
        "worktree-setup" => Box::new(SetUpWorktrees),
        "clean-up-worktrees" => Box::new(CleanUpWorktrees),
        "update-worktrees" => Box::new(UpdateWorktrees),
        "restart" | "reconnect" => Box::new(StartAgain),
        "go-on" => Box::new(WaitingGoOn),
        "rename-tab" => Box::new(RenameTab),
        "rename-pane" => Box::new(RenamePane),
        // Its shortcut is the terminal's alone.
        "find" => Box::new(FindInPane),
        "clear-terminal" => Box::new(ClearTerminal),
        "close-others" => Box::new(CloseOthers),
        "close-finished" => Box::new(CloseFinished),
        "select-terminal" => Box::new(SelectTerminal),
        "git" => Box::new(ShowSideTab { tab: "git".into() }),
        "commit" => Box::new(WriteCommit),
        "git-pull" => Box::new(GitPull),
        "git-push" => Box::new(GitPush),
        "git-fetch" => Box::new(GitFetch),
        "git-history" => Box::new(GitHistory),
        "git-pull-request" => Box::new(GitPullRequest),
        "git-all-of-branch" => Box::new(GitAllOfBranch),
        "git-switch" => Box::new(SwitchBranch),
        "memory" => Box::new(ShowSideTab { tab: "memory".into() }),
        "project-note" => Box::new(ProjectNote),
        "files" => Box::new(ShowSideTab { tab: "files".into() }),
        "sftp" => Box::new(crate::sftp::OpenSftp),
        "port-forwards" => Box::new(crate::port_forward::OpenPortForwards),
        "plans" => Box::new(ShowPlans),
        "earlier" => Box::new(EarlierConversations::default()),
        "continue-with" => Box::new(ContinueWith),
        "switch-account" => Box::new(SwitchAccount),
        "browser-pane" => Box::new(SplitBrowser),
        "library" => Box::new(library::OpenLibrary),
        "library-servers" => Box::new(library::OpenServers),
        "library-skills" => Box::new(library::OpenSkills),
        "library-plugins" => Box::new(library::OpenPlugins),
        "library-import" => Box::new(library::ImportServers),
        "first-steps" => Box::new(ShowFirstSteps),
        "tour" => Box::new(ShowTour),
        id => return Some(crate::key_action(KeyAction::from_id(id)?)?.0),
    };
    Some(action)
}

/// The icon a picker action's row begins with: the one its menu row or its button has elsewhere.
fn action_icon(id: &str) -> Option<&'static [u8]> {
    Some(match id {
        "restart" | "reconnect" => icons::RELOAD,
        "just-start" => icons::BOLT,
        "go-on" => icons::PLAY,
        "new-tab" | "just-start-terminal" => icons::SHELL,
        "new-worktree" | "clone-repository" | "git" | "git-switch" | "next-worktree"
        | "prev-worktree" => icons::BRANCH,
        "add-project" | "project-list" => icons::FOLDER,
        "make-project" => icons::FOLDER_NEW,
        "git-fetch" => icons::FETCH,
        "add-server-project" | "connect-server" | "add-server" => icons::SERVER,
        "new-saved-tab" => icons::SAVED,
        "close-tab" | "close-pane" | "close-others" | "close-finished" => icons::CLOSE,
        "reopen-tab" => icons::EARLIER,
        "rename-tab" | "rename-pane" | "rename-project" => icons::PENCIL,
        "split-row" | "split-col" => icons::SPLIT,
        "maximize" => icons::MAXIMIZE,
        "even" => icons::EVEN,
        "overview" => icons::OVERVIEW,
        "flip-split" => icons::TURN,
        "browser-pane" => icons::GLOBE,
        "find" | "find-in-files" => icons::SEARCH,
        "worktree-setup" => icons::WRENCH,
        "clean-up-worktrees" => icons::BROOM,
        "update-worktrees" => icons::FETCH,
        "clear-terminal" => icons::CLEAR,
        "select-terminal" => icons::SELECT_ALL,
        "sidebar" => icons::PANEL_LEFT,
        "side-panel" | "panel-keys" => icons::PANEL_RIGHT,
        "commit" => icons::CHECK,
        "git-pull" => icons::DOWN,
        "git-push" => icons::UP,
        "git-history" => icons::GIT_HISTORY,
        "git-pull-request" => icons::GIT_PULL,
        "git-all-of-branch" => icons::GIT_DIFF,
        "memory" | "project-note" => icons::NOTE,
        "files" => icons::FILE,
        "library" | "library-skills" => icons::NAV_LIBRARY,
        "library-servers" => icons::PLUG,
        "library-plugins" => icons::PIECE,
        "library-import" => icons::FETCH,
        "settings" => icons::GEAR,
        "home" => icons::HOME,
        "messages" | "next-waiting" => icons::BELL,
        "first-steps" | "tour" => icons::NAV_HELP,
        "hide-project" => icons::HIDE,
        "remove-worktree" => icons::TRASH,
        "sftp" => icons::TRANSFER,
        "port-forwards" => icons::NAV_FORWARDS,
        "plans" => icons::GAUGE,
        "earlier" => icons::CHAT,
        "pages" => icons::PAGES,
        "continue-with" => icons::HAND_OVER,
        "switch-account" => icons::PERSON,
        "prompts" => icons::PROMPT,
        "next-session" | "prev-session" => icons::TABS,
        "next-pane" | "prev-pane" => icons::SPLIT,
        "focus-left" | "swap-left" => icons::BACK,
        "focus-right" | "swap-right" => icons::FORWARD,
        "focus-up" | "swap-up" => icons::UP,
        "focus-down" | "swap-down" => icons::DOWN,
        _ => return None,
    })
}

/// What the list has beside what the config says.
#[derive(Default)]
struct Lists<'a> {
    projects: &'a [Project],
    home: &'a str,
    hosts: &'a [String],
    agents: &'a [(&'a str, &'a str)],
    actions: &'a [&'static ActionDef],
    panes: &'a [OpenPane],
}

/// The entries of the config and of `lists` for a picker up for `what`: servers alone, or all.
fn entries(config: &Config, lists: &Lists, what: For) -> Vec<Entry> {
    let list = |key: &str| config.get(key).and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let text = |v: &Value, key: &str| String::from(v[key].as_str().unwrap_or_default());
    let favorites: Vec<Favorite> = list("favorites")
        .iter()
        .map(|f| Favorite { label: text(f, "label"), path: text(f, "path") })
        .collect();
    let recents: Vec<String> =
        list("recents").iter().filter_map(|r| r.as_str().map(String::from)).collect();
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
    let mut all = build_entries(&trunkr_core::picker::Sources {
        favorites: &favorites,
        recents: &recents,
        projects: lists.projects,
        home: lists.home,
        windows: cfg!(windows),
        ssh_profiles: &ssh_profiles,
        ssh_groups: &ssh_groups,
        config_hosts: lists.hosts,
        agents: lists.agents,
        actions: lists.actions,
        panes: lists.panes,
    });
    all.retain(|e| match e.target {
        _ if what == For::Everything => true,
        Target::Action { id, .. } => what == For::Servers && id == "add-server",
        _ => matches!(e.target, Target::Ssh { .. }),
    });
    all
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
    use trunkr_core::picker::ACTIONS;

    #[test]
    fn every_action_runs_the_apps_own() {
        let waiting: Vec<&str> =
            ACTIONS.iter().map(|a| a.id).filter(|id| action_for(id).is_none()).collect();
        assert_eq!(waiting, Vec::<&str>::new());
        let bare: Vec<&str> =
            ACTIONS.iter().map(|a| a.id).filter(|id| action_icon(id).is_none()).collect();
        assert_eq!(bare, Vec::<&str>::new(), "no icon");
    }

    /// #434: Ctrl+K offers SFTP in every build (the title bar does); Usage is gone (#479).
    #[test]
    fn the_picker_offers_sftp_where_the_app_does() {
        let state = ActionState {
            flags: crate::workspace::picker_flags(),
            has_tab: true,
            can_flip: true,
            other_tabs: true,
            finished_tabs: true,
            has_closed_tab: true,
            has_project: true,
            has_repo: true,
            has_worktree: true,
            restarts: true,
            reconnects: true,
            clears: true,
            terminal: true,
            makes_project: true,
            agents_rest: true,
            continues: true,
            accounts: true,
        };
        let offered: Vec<&str> = available_actions(&state).iter().map(|a| a.id).collect();
        assert!(offered.contains(&"sftp"), "{offered:?}");
        assert!(!offered.contains(&"usage"), "{offered:?}");
    }

    #[test]
    fn a_pane_row_goes_to_that_pane() {
        let (agent, beside) = Default::default();
        let target = Target::Pane { id: 7, needs_you: false, agent, beside };
        let (key, label) = ("pane:7".into(), "x".into());
        let entry = Entry { key, label, detail: String::new(), target };
        assert!(entry_action(&entry, For::Everything).unwrap().partial_eq(&ShowPane { id: 7 }));
    }

    #[test]
    fn reads_every_kind_off_the_config() {
        let config = json!({
            "favorites": [{"label": "site", "path": "/code/site"}],
            "recents": ["/code/api", "/code/site"],
            "workspaces": [{"id": "w1", "name": "Backend", "rootCwd": "/code/backend"}],
            "pathLinks": {"links": {"workspace:w1": "/mnt/backend"}},
            "sshProfiles": [{"id": "p1", "name": "core", "host": "core.lan", "user": "root",
                "port": 2222}],
            "sshGroups": [{"id": "g1", "name": "Lab", "memberIds": ["p1"]}]
        });
        let Value::Object(config) = config else { unreachable!() };
        let (listings, kept) = Default::default();
        let projects = trunkr_core::projects::build(&trunkr_core::projects::Look {
            config: &config,
            listings: &listings,
            used: &[],
            kept: &kept,
            home: "/home/u",
            windows: cfg!(windows),
        });
        let hosts = ["bastion".to_owned()];
        let lists = Lists { projects: &projects, hosts: &hosts, ..Lists::default() };
        let all = entries(&config, &lists, For::Everything);
        let lines: Vec<(&str, &str)> =
            all.iter().map(|e| (e.label.as_str(), e.detail.as_str())).collect();
        // As this system writes them.
        let paths = ["/code/site", "/code/api", "/mnt/backend"];
        let [site, api, backend] =
            paths.map(|path| if cfg!(windows) { path.replace('/', "\\") } else { path.into() });
        assert_eq!(
            lines,
            [
                ("site", &*site),
                ("api", &*api),
                ("Backend", &*backend),
                ("core", "root@core.lan:2222 · Lab"),
                ("bastion", "~/.ssh/config"),
            ]
        );
        // A pane's "All SSH targets…" (#606): its SSH targets only.
        let ssh = entries(&config, &lists, For::Pane(7));
        let labels: Vec<&str> = ssh.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels, ["core", "bastion"]);
    }

    /// #606: in a pane's "All SSH targets…", a pick switches that pane; it opens no tab.
    #[test]
    fn a_pick_for_a_pane_switches_that_pane() {
        let Value::Object(config) =
            json!({"sshProfiles": [{"id": "p1", "name": "core", "host": "core.lan"}]})
        else {
            unreachable!()
        };
        let profile = &entries(&config, &Lists::default(), For::Pane(7))[0];
        let target = json!({"kind": "profile", "id": "p1"});
        let want = SwitchPaneSsh { pane: 7, target, name: "core".into() };
        assert!(entry_action(profile, For::Pane(7)).unwrap().partial_eq(&want));
    }

    #[test]
    fn an_ssh_tab_is_named_like_its_header() {
        let Value::Object(config) =
            json!({"sshProfiles": [{"id": "p1", "name": "core", "host": "core.lan"}]})
        else {
            unreachable!()
        };
        let profile = &entries(&config, &Lists::default(), For::Everything)[0];
        let want = OpenSsh { target: json!({"kind": "profile", "id": "p1"}), name: "core".into() };
        assert!(entry_action(profile, For::Everything).unwrap().partial_eq(&want));
        // Typed in, not "Connect to u@127.0.0.1:1".
        let adhoc = trunkr_core::picker::adhoc_entry("u@127.0.0.1:1").unwrap();
        let action = entry_action(&adhoc, For::Everything).unwrap();
        let open = action.as_any().downcast_ref::<OpenSsh>().unwrap();
        assert_eq!(open.name, "u@127.0.0.1:1");
    }

    /// A project is gone to, a saved tab opened, a worktree chosen, an agent started.
    #[test]
    fn a_projects_rows_run_the_sidebars_own() {
        let run = |target: Target| {
            let (key, label) = ("k".into(), "x".into());
            entry_action(&Entry { key, label, detail: String::new(), target }, For::Everything)
                .unwrap()
        };
        let id = || "w1".to_owned();
        assert!(run(Target::Project { id: id() }).partial_eq(&ShowProject { id: id() }));
        assert!(run(Target::SavedTab { id: id() }).partial_eq(&OpenWorkspace { id: id() }));
        let (project, folder) = ("/shop".to_owned(), "/fix".to_owned());
        let want = ShowWorktree { project: project.clone(), folder: folder.clone() };
        assert!(run(Target::Checkout { project, folder }).partial_eq(&want));
        let want = NewAgent { id: Some("codex".into()), account: None };
        assert!(run(Target::NewAgent { id: "codex".into() }).partial_eq(&want));
    }
}
