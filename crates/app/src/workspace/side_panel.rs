//! The right side panel with its tabs Git, Files and Memory, and the documents (#1215): a diff, a
//! file or a note a tab opened, drawn over the panes while it is in front. The tab underneath stays
//! active and running, as under Home. The panel shows the checkout the user is in, whichever of its
//! panes is active; for a tab of no project its active pane's folder.
//!
//! A tab is mounted with [`Workspace::mount_side_tab`]: its view implements [`SideTabView`] and
//! reports its document with [`DocEvent`]. What it shows and when its document closes stay with it;
//! this module only knows which documents are open and which one is in front
//! ([`trunkr_core::doc_tabs`]).

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    Action, AnyElement, AnyView, App, Bounds, ClickEvent, Context, Div, Entity, EventEmitter,
    FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Render, SharedString,
    Subscription, Window, actions, canvas, div, point, prelude::*, px, size,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::doc_tabs::{DocInfo, DocKind, DocRow, DocTabs, Effects};
use trunkr_core::folder_move::Moves;
use trunkr_core::layout::{self, Dir};
use trunkr_core::projects::{Place, label};
use trunkr_core::server_place::ServerPlace;
use trunkr_core::sftp::visible_name;
use trunkr_core::sidebar::{
    PANEL_UNSET, PanelDrag, chosen_panel_width, panel_beside, panel_width_in, stored_panel_width,
};
use trunkr_core::window_layout::Block;
use trunkr_ui::{HoverLook, RowKey, Within, flash_refused, hovering, hsla};

use super::agent_place::BY_AGENT;
use super::messages::Message;
use super::sidebar::NARROW_WINDOW;
use super::{
    CARD_RADIUS, ClosePane, CloseTab, Drag, EvenPanes, FlipSplit, FocusDown, FocusLeft, FocusRight,
    FocusUp, GUTTER, GoToPanel, NewTab, NextPane, PaneId, PrevPane, ReopenTab, SplitDown,
    SplitRight, SwapDown, SwapLeft, SwapRight, SwapUp, ToggleMaximize, Workspace,
};
use crate::config::AppConfig;
use crate::pane::PathContext;

actions!(workspace, [ToggleSidePanel]);

/// Opens the right panel on a tab: `"git"`, `"files"` or `"memory"` (the picker's, `--actions`).
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct ShowSideTab {
    pub tab: String,
}

/// The right panel's tabs, in the order of its tab bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SideTab {
    Git,
    Files,
    Memory,
}

impl SideTab {
    pub(super) const ALL: [SideTab; 3] = [SideTab::Git, SideTab::Files, SideTab::Memory];

    /// As `ui.sidePanelTab` keeps it.
    pub(super) fn id(self) -> &'static str {
        match self {
            SideTab::Git => "git",
            SideTab::Files => "files",
            SideTab::Memory => "memory",
        }
    }

    fn from_id(id: &str) -> Option<SideTab> {
        SideTab::ALL.into_iter().find(|t| t.id() == id)
    }

    fn label(self) -> &'static str {
        match self {
            SideTab::Git => "Git",
            SideTab::Files => "Files",
            SideTab::Memory => "Memory",
        }
    }

    /// What a pane shows this tab as (#940); `None`: only the panel shows it.
    pub(super) fn block(self) -> Option<Block> {
        match self {
            SideTab::Git => None,
            SideTab::Files => Some(Block::Files),
            SideTab::Memory => Some(Block::Memory),
        }
    }

    /// The tab a document is from.
    fn of(kind: DocKind) -> SideTab {
        match kind {
            DocKind::Diff => SideTab::Git,
            DocKind::Note => SideTab::Memory,
            DocKind::File => SideTab::Files,
        }
    }
}

/// What a tab's view tells the window about its one document.
pub enum DocEvent {
    /// Open as `title` (`tip`: the whole of it), again whenever one of them changes. `front`: the user
    /// opened it, so it comes in front of the panes and takes the keyboard; a watcher's refresh
    /// says `false` and never pulls a document over a terminal someone types in.
    Open { title: String, tip: String, unsaved: bool, front: bool },
    /// It closed.
    Closed,
    /// It stays, and the keyboard goes to its tab's list.
    ToList,
}

/// Where the tab Git looks.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum GitWhere {
    /// Nothing is open.
    #[default]
    None,
    /// A folder of this device. `project`: the folder of the project it is a checkout of; `None`: a
    /// loose tab's active pane is there. `reported`: only what that pane's shell printed says so.
    Local { path: PathBuf, project: Option<String>, reported: bool },
    /// A folder on a server.
    Server(ServerPlace),
    /// The pane's shell is on another machine, and in which folder nobody knows.
    Elsewhere,
}

impl GitWhere {
    /// What tells its folder from every other. `None`: it has none.
    pub fn key(&self) -> Option<String> {
        match self {
            GitWhere::Local { path, .. } => Some(path.to_string_lossy().into_owned()),
            GitWhere::Server(place) => Some(format!("{}\0{}", place.profile, place.folder)),
            GitWhere::None | GitWhere::Elsewhere => None,
        }
    }
}

/// What the window tells a tab's view: what to look at. Sent whenever it changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SideContext {
    /// The panel is open on this tab. A tab that is not shown and has no document open stops
    /// watching.
    pub shown: bool,
    /// The checkout the user is in, in words: "shop · fix/header". `None`: a loose tab, or none.
    pub name: Option<String>,
    /// The project of it alone: "shop".
    pub project: Option<String>,
    /// Its folder, for a loose tab the active pane's, and the active pane's Claude account:
    /// Memory's bucket is profile × project.
    pub folder: Option<PathBuf>,
    pub account: Option<String>,
    /// What Files shows: that folder's key ([`Workspace::files_id`], #485).
    pub files: Option<String>,
    /// What Git shows; the other tabs are not told.
    pub git: GitWhere,
    /// Git's diff is in front of the panes: it is read on while the panel is shut. The other tabs
    /// are not told either.
    pub diff: bool,
}

/// The view of a side tab: it draws the panel's body and owns the tab's document.
pub trait SideTabView: Render + EventEmitter<DocEvent> {
    /// Where the keyboard goes in the tab. All of it tracks this, whatever it shows; its list has the
    /// arrows then.
    fn focus(&self) -> FocusHandle;
    /// The open document's view, drawn over the panes while it is in front.
    fn doc_view(&self) -> AnyView;
    /// Where the keyboard goes while the document is in front: to the caret of a text that can be
    /// typed in, else to the document.
    fn doc_focus(&self, cx: &App) -> FocusHandle;
    /// Close the document, asking first about unsaved changes, and emit [`DocEvent::Closed`]
    /// once it is gone. A user who keeps editing keeps it, and nothing is emitted.
    fn close_doc(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Told once where its document will be, for the questions about it.
    fn set_doc_at(&mut self, _: DrawnAt, _: &mut Context<Self>) {}
    /// What to look at now.
    fn set_context(&mut self, context: &SideContext, window: &mut Window, cx: &mut Context<Self>);
}

/// Where a part of the window is drawn, so that a question about it stands there; empty while it is
/// not on screen, and the question is the window's.
#[derive(Clone, Default)]
pub struct DrawnAt(Rc<Cell<Bounds<Pixels>>>);

impl DrawnAt {
    pub fn within(&self) -> Within {
        let at = self.0.clone();
        Within { bounds: Rc::new(move || at.get()), radius: CARD_RADIUS }
    }

    /// Notes where the element is that this lies in, which is `relative`.
    pub fn note(&self) -> impl IntoElement + use<> {
        let at = self.0.clone();
        canvas(move |bounds, _, _| at.set(bounds), |_, _, _, _| {}).absolute().inset_0()
    }
}

/// Whether a question or a menu is up in `window`, which may be about what a tab shows.
pub(crate) fn is_asked(window: &Window, cx: &App) -> bool {
    trunkr_ui::OverlayHost::for_window(window, cx).is_some_and(|host| {
        let host = host.read(cx);
        host.menu_open() || host.dialog_count() > 0
    })
}

type CloseDoc = Box<dyn Fn(&mut Window, &mut App)>;
type SetContext = Box<dyn Fn(&SideContext, &mut Window, &mut App)>;

/// A mounted tab, its view's type forgotten.
struct Mount {
    tab: SideTab,
    view: AnyView,
    focus: FocusHandle,
    set_context: SetContext,
    doc: MountedDoc,
}

/// The way to a mounted tab's document.
struct MountedDoc {
    view: Box<dyn Fn(&App) -> AnyView>,
    focus: Box<dyn Fn(&App) -> FocusHandle>,
    close: CloseDoc,
    at: DrawnAt,
    _events: Subscription,
}

/// The right panel's state.
pub(super) struct SidePanel {
    /// Drawn now. Where it has no room it hides; Ctrl+J still shows it there (#532).
    visible: bool,
    /// The user opened it since the last frame: it shows even without room.
    asked: bool,
    /// It lay over the panes as the user opened it there or typed in it: it does wherever its room
    /// goes, until they close it.
    held: bool,
    /// While it has no room beside the panes: the setting from before, which the config keeps.
    wide: Option<bool>,
    /// The window is narrower than [`NARROW_WINDOW`].
    narrow: bool,
    /// The width the user dragged it to; `None`: its own, which goes by the window.
    dragged: Option<f32>,
    own_width: f32,
    /// How wide it stands beside the panes; `None`: it is hidden, or lies over them because they
    /// would get too narrow ([`panel_beside`]).
    beside: Option<f32>,
    over: bool,
    /// Where it lay over them last.
    over_at: Rc<Cell<Bounds<Pixels>>>,
    tab: SideTab,
    docs: DocTabs,
    /// The checkout each open document was opened in; `None`: with a loose tab in front.
    docs_at: HashMap<DocKind, Option<Place>>,
    /// The document that was opened by key from its tab's list, which gets the keyboard back.
    from_list: Option<DocKind>,
    mounts: Vec<Mount>,
    /// What each tab was last told.
    told: HashMap<SideTab, SideContext>,
    /// The tabs the window drew this frame, in the panel or in a pane (#940): a tab that is not
    /// drawn and has no document open stops watching.
    pub(super) drawn: HashSet<SideTab>,
    /// Where the panes were drawn last, in window coordinates.
    pub(super) panes_at: Rc<Cell<Bounds<Pixels>>>,
    /// The room beside its list the document took this frame (#940); `None`: all the panes.
    cover_at: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Round the document in front, with its buttons and fields.
    cover_focus: FocusHandle,
}

impl SidePanel {
    /// As the config left it (`ui.knowledgePanelVisible`, `knowledgePanelWidth`, `sidePanelTab`;
    /// a tab this build does not know opens on Git).
    pub(super) fn load(cx: &App) -> SidePanel {
        let ui = cx.try_global::<AppConfig>().and_then(|c| c.0.config.get("ui"));
        let get = |key: &str| ui.and_then(|u| u.get(key));
        let tab = get("sidePanelTab").and_then(Value::as_str).and_then(SideTab::from_id);
        SidePanel {
            visible: get("knowledgePanelVisible").and_then(Value::as_bool).unwrap_or(false),
            asked: false,
            held: false,
            wide: None,
            narrow: false,
            dragged: chosen_panel_width(get("knowledgePanelWidth").and_then(Value::as_f64)),
            own_width: PANEL_UNSET,
            beside: None,
            over: false,
            over_at: Rc::default(),
            tab: tab.unwrap_or(SideTab::Git),
            docs: DocTabs::default(),
            docs_at: HashMap::new(),
            from_list: None,
            mounts: Vec::new(),
            told: HashMap::new(),
            drawn: HashSet::new(),
            panes_at: Rc::default(),
            cover_at: Rc::default(),
            cover_focus: cx.focus_handle(),
        }
    }

    /// Shown on `tab`, without room for it too (#532).
    pub(super) fn show(&mut self, tab: SideTab) {
        (self.visible, self.asked) = (true, true);
        self.tab = tab;
    }

    /// The width it is to have while it is shown.
    pub(super) fn shown_width(&self) -> Option<f32> {
        self.visible.then(|| self.dragged.unwrap_or(self.own_width))
    }

    /// What it takes from the row the sidebar and the panes share.
    pub(super) fn beside(&self) -> Option<f32> {
        self.beside
    }

    /// How wide it is to be beside a tab that leaves it room; `None`: it does not show.
    pub(super) fn wanted_width(&self) -> Option<f32> {
        let shown = self.wide.unwrap_or(self.visible) && !self.narrow;
        shown.then(|| self.dragged.unwrap_or(self.own_width))
    }

    /// Where it lies over the panes, while it does.
    pub(super) fn over_at(&self) -> Option<Bounds<Pixels>> {
        self.over.then(|| self.over_at.get()).filter(|at| !at.is_empty())
    }

    /// The same place, for as long as it lies there.
    pub(super) fn lies_over(&self) -> Option<Rc<Cell<Bounds<Pixels>>>> {
        self.over.then(|| self.over_at.clone())
    }

    /// Finds its place in this frame's row, `row` wide with a sidebar of `sidebar`: beside `across`
    /// panes side by side. Where it loses its room (a smaller window, one more pane) it steps aside
    /// and comes back with it; one the user opens there, or that has the keyboard (`keys`) as that
    /// happens, lies over the panes.
    pub(super) fn lay_out(&mut self, row: f32, sidebar: Option<f32>, across: usize, keys: bool) {
        let width = self.dragged.unwrap_or(self.own_width);
        let beside = panel_beside(row, sidebar, width, GUTTER, across);
        let room = beside.is_some() && !self.narrow;
        self.held |= self.visible && !room && (self.asked || (keys && self.wide.is_none()));
        if !room && self.wide.is_none() {
            self.wide = Some(self.visible);
            self.visible &= self.held;
        } else if room && let Some(setting) = self.wide.take() {
            self.visible |= setting;
        }
        self.asked = false;
        self.beside = beside.filter(|_| self.visible);
        self.over = self.visible && beside.is_none();
    }

    /// A page shows, which it is not beside.
    pub(super) fn under_page(&mut self) {
        (self.beside, self.over) = (None, false);
    }

    pub(super) fn fit_window(&mut self, width: f32) {
        self.own_width = panel_width_in(width);
        self.narrow = width < NARROW_WINDOW;
    }

    /// What the autosave writes into `ui`: the setting, which a missing room leaves be.
    pub(super) fn ui(&self) -> [(&'static str, Value); 3] {
        [
            ("knowledgePanelVisible", self.wide.unwrap_or(self.visible).into()),
            ("knowledgePanelWidth", stored_panel_width(self.dragged).into()),
            ("sidePanelTab", self.tab.id().into()),
        ]
    }

    #[cfg(test)]
    pub(super) fn set_width_for_test(&mut self, width: f32) {
        self.dragged = Some(width);
    }

    #[cfg(test)]
    pub(super) fn visible_for_test(&self) -> bool {
        self.visible
    }

    /// The document in front of the panes.
    pub(super) fn front(&self) -> Option<DocKind> {
        self.docs.front()
    }

    /// The panes come to the front (a pane is activated); the documents stay open.
    pub(super) fn send_back(&mut self) -> bool {
        self.docs.send_back()
    }

    /// `kind` in front again, the keyboard left where it is: a press in its list beside it (#940).
    pub(super) fn keep_front(&mut self, kind: DocKind) {
        let _ = self.docs.show(kind);
    }

    /// The documents opened in `place` (`None`: with a loose tab in front), oldest first.
    pub(super) fn docs_in(&self, place: Option<&Place>) -> Vec<DocRow> {
        let here = |row: &DocRow| match (self.docs_at.get(&row.kind), place) {
            (Some(Some(at)), Some(place)) => at.same(place, cfg!(windows)),
            (Some(None) | None, None) => true,
            _ => false,
        };
        self.docs.rows().into_iter().filter(here).collect()
    }

    /// All that are open, wherever they were opened.
    pub(super) fn docs(&self) -> Vec<DocRow> {
        self.docs.rows()
    }

    /// Where the document was opened; `None`: with a loose tab in front.
    pub(super) fn place_of(&self, kind: DocKind) -> Option<&Place> {
        self.docs_at.get(&kind)?.as_ref()
    }

    /// The folders have the names `moves` gives them: what was opened in them is open there.
    pub(super) fn move_folders(&mut self, moves: &Moves) {
        for place in self.docs_at.values_mut().flatten() {
            *place = moves.place(place);
        }
    }

    fn mount(&self, tab: SideTab) -> Option<&Mount> {
        self.mounts.iter().find(|m| m.tab == tab)
    }

    /// Whether one of its tabs has the keyboard.
    pub(super) fn has_keys(&self, window: &Window, cx: &App) -> bool {
        self.mounts.iter().any(|m| m.focus.contains_focused(window, cx))
    }

    fn mounted_doc(&self, kind: DocKind) -> Option<&MountedDoc> {
        Some(&self.mount(SideTab::of(kind))?.doc)
    }
}

impl Workspace {
    /// Hangs `view` on the right panel as the tab of its document, a `kind`: its body is drawn under
    /// the tab, and the document over the panes while it is in front.
    pub fn mount_side_tab<V: SideTabView>(
        &mut self,
        kind: DocKind,
        view: Entity<V>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = view.read(cx).focus();
        let list = focus.clone();
        let events =
            cx.subscribe_in(&view, window, move |this, _, event: &DocEvent, window, cx| {
                let doc = match event {
                    DocEvent::Open { title, tip, unsaved, front } => {
                        if list.contains_focused(window, cx) {
                            this.side.from_list = Some(kind);
                        } else if !this.side.docs.has(kind) {
                            this.side.from_list = None;
                        }
                        if *front || !this.side.docs.has(kind) {
                            let place = this.chosen_place();
                            this.side.docs_at.insert(kind, place);
                        }
                        let (title, tip) = (title.clone(), tip.clone());
                        let info = DocInfo { title, tip, unsaved: *unsaved };
                        this.side.docs.report(kind, Some(info), *front)
                    }
                    DocEvent::Closed => {
                        this.side.docs_at.remove(&kind);
                        this.side.docs.report(kind, None, false)
                    }
                    DocEvent::ToList => return this.keys_to_list(kind, window, cx),
                };
                this.doc_effects(kind, doc, window, cx);
                if !matches!(event, DocEvent::Open { unsaved: true, .. }) {
                    this.keep_settled(cx);
                }
            });
        let at = DrawnAt::default();
        view.update(cx, |view, cx| view.set_doc_at(at.clone(), cx));
        let (a, b, c, tell) = (view.clone(), view.clone(), view.clone(), view.clone());
        let doc = MountedDoc {
            view: Box::new(move |cx: &App| a.read(cx).doc_view()),
            focus: Box::new(move |cx: &App| b.read(cx).doc_focus(cx)),
            close: Box::new(move |window: &mut Window, cx: &mut App| {
                c.update(cx, |v, cx| v.close_doc(window, cx))
            }),
            at,
            _events: events,
        };
        let set_context = move |context: &SideContext, window: &mut Window, cx: &mut App| {
            tell.update(cx, |v, cx| v.set_context(context, window, cx))
        };
        let tab = SideTab::of(kind);
        let set_context = Box::new(set_context);
        let mount = Mount { tab, view: view.into(), focus, set_context, doc };
        self.side.mounts.retain(|m| m.tab != tab);
        self.side.told.remove(&tab);
        self.side.mounts.push(mount);
        cx.notify();
    }

    /// Ctrl+J.
    pub(super) fn toggle_side_panel(
        &mut self,
        _: &ToggleSidePanel,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // As the sidebar.
        if self.on_overview() {
            return;
        }
        self.side.visible = !self.side.visible;
        self.side.asked = self.side.visible;
        self.side.held &= self.side.visible;
        cx.notify();
    }

    /// How many panes share the row's width now: a document or a maximized pane has it alone.
    pub(super) fn panes_across(&self) -> usize {
        let one = !self.panes_in_front() || self.maximized_in_tab().is_some();
        if one { 1 } else { layout::across(self.tabs.active()) }
    }

    /// The panel that lies over the panes goes: a press beside it, or Esc. The keyboard goes back to
    /// the panes, unless it is there.
    pub(super) fn close_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.side.over {
            return;
        }
        (self.side.visible, self.side.held) = (false, false);
        if !self.pane_has_keys(window, cx) {
            self.keys_to_panes(window, cx);
        }
        cx.notify();
    }

    fn pane_has_keys(&self, window: &Window, cx: &App) -> bool {
        let pane = self.panes.get(&self.active);
        pane.is_some_and(|pane| pane.view.read(cx).focus_handle().is_focused(window))
    }

    /// Esc takes the panel off the panes: before a terminal, which has a use for every key
    /// (`first`), and after anything else that does.
    pub(super) fn escape_over(
        &mut self,
        e: &KeyDownEvent,
        first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let esc = e.keystroke.key == "escape" && !e.keystroke.modifiers.modified();
        if esc && self.side.over && self.pane_has_keys(window, cx) == first {
            self.close_over(window, cx);
            cx.stop_propagation();
        }
    }

    /// The panel shown on a tab, with the keyboard in it (the picker's Git, Files and Memory,
    /// `--actions`).
    pub(super) fn show_side_tab(
        &mut self,
        action: &ShowSideTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = SideTab::from_id(&action.tab) else {
            log::error!("workspace::ShowSideTab: there is no tab {:?}", action.tab);
            return;
        };
        // A pane shows it: that pane becomes the active one (#940).
        if let Some(pane) = tab.block().and_then(|block| self.block_pane_of(block)) {
            self.activate(pane, window, cx);
        }
        if self.bring_tab(tab, window, cx)
            && let Some(mount) = self.side.mount(tab)
        {
            window.focus(&mount.focus, cx);
        }
    }

    /// The keyboard out of an open document into the list it is in, which shows for it.
    fn keys_to_list(&mut self, kind: DocKind, window: &mut Window, cx: &mut Context<Self>) {
        let tab = SideTab::of(kind);
        match self.side.mount(tab).filter(|_| self.side.drawn.contains(&tab)) {
            Some(mount) => window.focus(&mount.focus.clone(), cx),
            None => self.show_side_tab(&ShowSideTab { tab: tab.id().into() }, window, cx),
        }
    }

    /// Ctrl+Shift+J: the keyboard into the right panel, which opens for it, and from there back to
    /// the middle.
    pub(super) fn go_to_panel(
        &mut self,
        _: &GoToPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (_, tab) = self.side_tabs();
        let Some(focus) = self.side.mount(tab).map(|mount| mount.focus.clone()) else { return };
        if focus.contains_focused(window, cx) {
            self.leave_panel(window, cx);
        } else if self.bring_tab(tab, window, cx) {
            window.focus(&focus, cx);
        }
    }

    /// The keyboard out of the panel to the middle; one that lies over the panes goes.
    fn leave_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.side.over {
            self.close_over(window, cx);
        } else {
            self.keys_to_panes(window, cx);
        }
    }

    /// `tab` in front, out of a page (Home, Settings), which covers the panel too. `false`: the page
    /// stays, as there is nothing under it.
    pub(super) fn bring_tab(
        &mut self,
        tab: SideTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.page.is_some() {
            if self.tabs.count() == 0 && !self.on_empty_place() {
                flash_refused(window, cx, "Choose a project first");
                return false;
            }
            self.resume(window, cx);
        }
        self.show_tab(tab);
        cx.notify();
        true
    }

    /// What pane `id`'s files are under: its tab's checkout, else, in a loose tab, the folder its
    /// shell started in (#485). `None` for an SSH pane in a loose tab that names no folder of its
    /// server, and for a pane in no tab.
    pub(super) fn files_id(&self, id: PaneId) -> Option<String> {
        if let Some(place) = self.place_of_pane(id) {
            return crate::files_panel::folder_key(&place.folder);
        }
        self.tab_index_of_pane(id)?;
        let pane = self.panes.get(&id)?;
        if pane.launch.ssh.is_some() {
            return pane.launch.server_place().map(|there| there.text());
        }
        crate::files_panel::pane_folder_key(&pane.cwd)
    }

    /// Where pane `id`'s printed paths lead (#848): its files' folder on this device
    /// ([`Workspace::files_id`]), and the folder its shell started in. None in an SSH pane, whose
    /// paths are on another machine.
    pub(super) fn path_context(&self, id: PaneId, cx: &App) -> Option<PathContext> {
        let pane = self.panes.get(&id)?;
        if pane.launch.ssh.is_some() {
            return None;
        }
        let workspace = self.files_id(id)?;
        let root = crate::files_panel::effective_root(&workspace, cx)?;
        Some(PathContext { workspace, root, base: pane.cwd.clone() })
    }

    /// A printed path was clicked in pane `pane`: its tab in front, the Files tab shown on its
    /// folder, the file open at its line. Nothing when the tab is in another checkout by now: the
    /// path was checked against that one's folder.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_path(
        &mut self,
        pane: PaneId,
        workspace: &str,
        rel: String,
        line: Option<u32>,
        col: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index_of_pane(pane) else { return };
        if self.files_id(pane).as_deref() != Some(workspace) {
            return;
        }
        let Some(files) = self.files.clone() else { return };
        let covered = self.on_empty_place() || self.page.is_some();
        if self.tabs.active_index() != index || covered {
            self.tabs.select(index);
            self.activate_in_tab(window, cx);
        }
        // A loose tab's Files follows its active pane's folder (#485): this pane's, then.
        if self.place_of_tab(index).is_none() && self.active != pane {
            self.activate(pane, window, cx);
        }
        self.show_tab(SideTab::Files);
        // The panel follows the tab at once, not at the next frame: the file opens in it now.
        self.side.drawn.insert(SideTab::Files);
        let context = self.side_context(SideTab::Files);
        files.update(cx, |files, cx| {
            files.set_context(&context, window, cx);
            files.open_at(workspace, rel, line, col, window, cx);
        });
        cx.notify();
    }

    /// [`Self::open_path`] for the agent in pane `pane`, whom no click of the user's let: they may be
    /// typing elsewhere. The file opens behind what they look at, and a message shows it. The panel
    /// stays on its folder and on a file someone reads or edits. What the agent hears.
    pub(super) fn open_path_behind(
        &mut self,
        pane: PaneId,
        workspace: &str,
        rel: &str,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        let context = self.side_context(SideTab::Files);
        let files = self.files.clone().filter(|_| context.files.as_deref() == Some(workspace));
        let unsaved = files.as_ref().and_then(|files| files.read(cx).unsaved(cx));
        let reads = self.side.front() == Some(DocKind::File);
        if let Some(files) = files.filter(|_| unsaved.is_none() && !reads) {
            files.update(cx, |files, cx| {
                files.set_context(&context, window, cx);
                files.open_behind(rel, line, window, cx);
            });
        }
        let name = visible_name(rel.rsplit('/').next().unwrap_or(rel));
        let (at, to) = (workspace.to_owned(), rel.to_owned());
        let show = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.open_path(pane, &at, to.clone(), line, None, window, cx);
        };
        self.say(Message::news(name, BY_AGENT).pane(pane).action("Show", show), cx);
        match unsaved {
            Some(open) => format!(
                "but the file is not open yet: the user has unsaved changes in {open}. A message \
                 shows it to them."
            ),
            None => "the user is doing something else, so the file does not come to the front. A \
                     message shows it to them."
                .into(),
        }
    }

    /// A document's chip was clicked: in front, with the keyboard.
    pub(super) fn show_doc(&mut self, kind: DocKind, window: &mut Window, cx: &mut Context<Self>) {
        let fx = self.side.docs.show(kind);
        self.doc_effects(kind, fx, window, cx);
    }

    /// × on a document's chip, or the close-tab chord while it is in front: its panel asks first
    /// about unsaved changes, and the chip goes when the panel reports it closed.
    pub(super) fn close_doc(&mut self, kind: DocKind, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.side.mounted_doc(kind) {
            (doc.close)(window, cx);
        }
    }

    fn doc_effects(
        &mut self,
        kind: DocKind,
        fx: Effects,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if fx.changed {
            cx.notify();
        }
        // What the closed one lay over may have been opened in another checkout.
        if fx.back
            && let Some(under) = self.side.front()
        {
            let here = self.side.docs_in(self.chosen_place().as_ref());
            if !here.iter().any(|row| row.kind == under) {
                self.side.send_back();
            }
        }
        if self.side.front() == Some(DocKind::File)
            && let Some(files) = &self.files
        {
            files.update(cx, |files, _| files.keep_open());
        }
        let Some(doc) = self.side.mounted_doc(kind) else { return };
        let doc = (doc.focus)(cx);
        if fx.focus.is_some() {
            window.focus(&doc, cx);
        }
        // The document in front closed. The keyboard goes back only from the document itself (or
        // from nothing), as a field elsewhere keeps it: to the list it was opened from by key, else
        // to what is in front now.
        let had = |focus: &FocusHandle| focus.contains_focused(window, cx);
        let had = had(&self.side.cover_focus) || had(&doc) || window.focused(cx).is_none();
        if fx.back && had {
            let tab = SideTab::of(kind);
            let list = self.side.mount(tab).filter(|_| self.side.drawn.contains(&tab));
            match list.filter(|_| self.side.from_list == Some(kind)) {
                Some(list) => window.focus(&list.focus.clone(), cx),
                None => self.keys_to_panes(window, cx),
            }
        }
    }

    /// The keyboard back in the middle: in the document that lies over the panes, which stays in
    /// front, else in the active pane, or in the window where no pane shows.
    pub(crate) fn keys_to_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let doc = self.side.front().and_then(|kind| self.side.mounted_doc(kind));
        if let Some(doc) = doc {
            let doc = (doc.focus)(cx);
            window.focus(&doc, cx);
        } else if self.on_empty_place() && self.chosen_spot().is_some() {
            window.focus(&self.empty_focus, cx);
        } else if self.tabs.count() > 0 && !self.on_empty_place() {
            self.activate_in_tab(window, cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    /// While a document covers the panes, the pane chords reach nothing (the key is still
    /// swallowed), and the close-tab chord closes the document, not the tab under it. Capture
    /// listeners: they come before the chords' own. First of all, a chord that closes or starts
    /// something acts once a press: held down, it does not go on to the next pane or tab.
    pub(super) fn guard_docs(&self, d: Div, cx: &mut Context<Self>) -> Div {
        fn stand_down<A: Action>(d: Div, cx: &mut Context<Workspace>) -> Div {
            d.capture_action(cx.listener(|this, _: &A, _, cx| {
                if this.side.front().is_some() {
                    cx.stop_propagation();
                }
            }))
        }
        fn once<A: Action>(d: Div, cx: &mut Context<Workspace>) -> Div {
            d.capture_action(cx.listener(|_, _: &A, _, cx| {
                if trunkr_ui::key_held(cx) {
                    cx.stop_propagation();
                }
            }))
        }
        let d = once::<ClosePane>(d, cx);
        let d = once::<CloseTab>(d, cx);
        let d = once::<NewTab>(d, cx);
        let d = once::<ReopenTab>(d, cx);
        let d = once::<SplitRight>(d, cx);
        let d = once::<SplitDown>(d, cx);
        let d = d.capture_action(cx.listener(|this, _: &CloseTab, window, cx| {
            let Some(kind) = this.side.front() else { return };
            cx.stop_propagation();
            this.close_doc(kind, window, cx);
        }));
        let d = stand_down::<SplitRight>(d, cx);
        let d = stand_down::<SplitDown>(d, cx);
        let d = stand_down::<ClosePane>(d, cx);
        let d = stand_down::<FocusLeft>(d, cx);
        let d = stand_down::<FocusRight>(d, cx);
        let d = stand_down::<FocusUp>(d, cx);
        let d = stand_down::<FocusDown>(d, cx);
        let d = stand_down::<NextPane>(d, cx);
        let d = stand_down::<PrevPane>(d, cx);
        let d = stand_down::<ToggleMaximize>(d, cx);
        let d = stand_down::<EvenPanes>(d, cx);
        let d = stand_down::<SwapLeft>(d, cx);
        let d = stand_down::<SwapRight>(d, cx);
        let d = stand_down::<SwapUp>(d, cx);
        let d = stand_down::<SwapDown>(d, cx);
        let d = stand_down::<FlipSplit>(d, cx);
        #[cfg(debug_assertions)]
        let d = d.on_action(cx.listener(Self::open_test_doc));
        d
    }

    /// Tells each tab what to look at when that changed: the checkout or the folder, and whether
    /// the panel shows it. After this frame, as a tab's view is not to be updated while the
    /// window draws.
    pub(super) fn tell_side_tabs(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.tell_servers(cx);
        for tab in SideTab::ALL {
            if self.side.mount(tab).is_none() {
                continue;
            }
            let context = self.side_context(tab);
            if self.side.told.get(&tab) == Some(&context) {
                continue;
            }
            self.side.told.insert(tab, context.clone());
            cx.defer_in(window, move |this, window, cx| {
                if let Some(mount) = this.side.mount(tab) {
                    (mount.set_context)(&context, window, cx);
                }
            });
        }
    }

    /// What `tab` is to look at now.
    pub(super) fn side_context(&self, tab: SideTab) -> SideContext {
        let shown = self.side.drawn.contains(&tab) && self.page.is_none();
        let diff = self.side.front() == Some(DocKind::Diff) && self.page.is_none();
        let diff = diff && tab == SideTab::Git;
        let open = self.tabs.count() > 0;
        // A block pane has no folder: the terminal beside it speaks (#940).
        let at = self.context_pane();
        let pane = self.panes.get(&at).filter(|_| open);
        let account = pane.and_then(|p| p.launch.account.clone());
        let git = if tab == SideTab::Git { self.git_where() } else { GitWhere::None };
        if let Some(spot) = self.chosen_spot()
            && let Some(place) = self.place_at(spot)
        {
            // One on a server is no folder of this device.
            let folder = Some(PathBuf::from(&place.folder));
            let folder = folder.filter(|f| place.server().is_none() && !f.as_os_str().is_empty());
            return SideContext {
                shown,
                name: Some(label(&self.projects.built, spot)),
                project: self.projects.built.get(spot.0).map(|p| visible_name(&p.name)),
                files: crate::files_panel::folder_key(&place.folder),
                folder,
                // Without a tab there, the account a new one would take.
                account: match self.on_empty_place() {
                    true => self.launcher.fresh().account,
                    false => account,
                },
                git,
                diff,
            };
        }
        let leaf_cwd = self.tabs.leaf(at).filter(|_| open).and_then(|l| l.get("cwd"));
        let started = leaf_cwd.and_then(Value::as_str).filter(|c| !c.is_empty()).map(PathBuf::from);
        SideContext {
            shown,
            name: None,
            project: None,
            folder: started.or_else(|| pane.map(|p| p.cwd.clone())),
            account,
            files: self.files_id(at).filter(|_| open),
            git,
            diff,
        }
    }

    /// The panel's tabs (those no pane shows, #940), and the one it shows: the one picked last, or
    /// the first while a pane shows that one.
    pub(super) fn side_tabs(&self) -> (Vec<SideTab>, SideTab) {
        let tabs: Vec<SideTab> =
            SideTab::ALL.into_iter().filter(|tab| !self.in_pane(*tab)).collect();
        let shown = if tabs.contains(&self.side.tab) { self.side.tab } else { tabs[0] };
        (tabs, shown)
    }

    /// The right panel: its tab bar over the body of the tab it shows.
    pub(super) fn render_side_panel(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let (tabs, shown) = self.side_tabs();
        // A theme's fill under it all, as the sidebar's.
        let corners = gpui::Corners::all(trunkr_ui::rpx(CARD_RADIUS));
        let own = crate::theme::style(cx).side_panel.as_ref().map(|fill| {
            trunkr_ui::fill_layer(fill, corners).debug_selector(|| "side-panel-fill".into())
        });
        let t = &crate::theme::over_fill(t, own.is_some());
        let bar = tabs.into_iter().map(|tab| {
            let active = tab == shown;
            let colour = if active { t.text } else { t.text_dim };
            let tab_id = SharedString::from(format!("side-tab-{}", tab.id()));
            let el = div()
                .id(tab_id.clone())
                .debug_selector(move || format!("side-tab-{}", tab.id()))
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .items_center()
                .justify_center()
                .h(px(tokens::SIDE_ROW_H))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                .cursor_pointer()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(tokens::UI_FONT_MD))
                .text_color(hsla(colour))
                .child(tab.label())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.side.show(tab);
                    cx.notify();
                }));
            // The picked one is filled; the others' fill eases in.
            let look = match active {
                true => HoverLook::bg(t.bg_active, t.hover_on(t.bg_active)),
                false => HoverLook::bg(Rgba::hexa(0, 0.0), t.hover),
            };
            hovering(tab_id, el, look)
        });
        let bar: Vec<_> = bar.map(IntoElement::into_any_element).collect();
        let body = self.side_body(shown);
        div()
            .flex()
            .flex_col()
            .min_h(px(0.0))
            .overflow_hidden()
            .relative()
            .bg(hsla(t.bg))
            .rounded(trunkr_ui::rpx(CARD_RADIUS))
            .children(own)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_none()
                    .gap(px(tokens::SPACE_XS))
                    .p(px(tokens::SPACE_XS))
                    .children(bar),
            )
            // Each tab's page fades in when it is picked.
            .child(trunkr_ui::motion::fade_in(
                div()
                    // Esc that nothing in it wanted leads back out.
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                        if RowKey::of(&e.keystroke) == Some(RowKey::Leave) {
                            cx.stop_propagation();
                            this.leave_panel(window, cx);
                        }
                    }))
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .children(body),
                SharedString::from(format!("rp-pane-{}", shown.id())),
                cx,
            ))
    }

    /// What `tab` draws under its bar.
    pub(super) fn side_body(&self, tab: SideTab) -> Option<AnyElement> {
        self.side.mount(tab).map(|m| m.view.clone().into_any_element())
    }

    /// The gap left of the panel: its resize grip, with the dividers' pill.
    pub(super) fn render_side_divider(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let held = matches!(self.drags.divider, Some(Drag::Panel(_)));
        div()
            .group("divider")
            .relative()
            .flex_none()
            .w(px(GUTTER))
            .h_full()
            .cursor_col_resize()
            .child(Self::divider_pill(Dir::Row, held, t))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    let row = Self::row_width(window);
                    let sidebar = this.sidebar.visible.then_some(this.sidebar.width());
                    let x = event.position.x.into();
                    let Some(width) = this.side.beside else { return };
                    let drag = PanelDrag::begin(x, row, sidebar, width, GUTTER);
                    this.drags.divider = Some(Drag::Panel(drag));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }

    /// A drag of the panel's divider moved to `x`.
    pub(super) fn drag_panel(&mut self, drag: PanelDrag, x: f32, window: &Window) {
        let sidebar = self.sidebar.visible.then_some(self.sidebar.width());
        let row = Self::row_width(window);
        let width = drag.width_at(x, row, sidebar, GUTTER);
        let width = panel_beside(row, sidebar, width, GUTTER, self.panes_across());
        // A press on the grip alone chooses no width, and none pushes the panel over the panes.
        if width.is_some() && width != self.side.beside {
            self.side.dragged = width;
        }
    }

    /// Records where the panel lies over the panes, and draws the window again when that changed:
    /// a web page leaves it its room ([`Self::over_at`](SidePanel::over_at)).
    pub(super) fn track_over(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (at, workspace) = (self.side.over_at.clone(), cx.entity_id());
        canvas(
            move |bounds, window, _| {
                if at.replace(bounds) != bounds {
                    window.on_next_frame(move |_, cx| cx.notify(workspace));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// No document is drawn: a page stands over them, and a question of one is in the middle.
    pub(super) fn no_doc_drawn(&self) {
        self.side.mounts.iter().for_each(|mount| mount.doc.at.0.set(Bounds::default()));
    }

    /// The document in front, as a card over the panes: their place, a pane's fill and border.
    /// Nothing under it gets the mouse. While a pane draws its Files or Memory list, it takes the
    /// most room beside that pane, as it stays beside the side panel's list (#940).
    pub(super) fn render_doc_cover(&self, t: &ChromeTheme, cx: &App) -> Option<AnyElement> {
        let room = self.doc_room(self.side.panes_at.get());
        self.side.cover_at.set(room);
        let (front, over) = (self.side.front(), self.doc_over().unwrap_or_default());
        for mount in &self.side.mounts {
            let shows = front.is_some_and(|kind| SideTab::of(kind) == mount.tab);
            mount.doc.at.0.set(if shows { over } else { Bounds::default() });
        }
        let doc = self.side.mounted_doc(self.side.front()?)?;
        let cover = div().id("doc-cover").debug_selector(|| "doc-cover".into()).absolute();
        let cover = cover.track_focus(&self.side.cover_focus);
        let cover = match room {
            Some(b) => cover.left(b.origin.x).top(b.origin.y).w(b.size.width).h(b.size.height),
            None => cover.inset_0(),
        };
        let cover = cover
            .occlude()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(hsla(crate::theme::paper(cx).chrome.bg))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(trunkr_ui::rpx(CARD_RADIUS))
            .text_size(px(tokens::UI_FONT_MD))
            .child((doc.view)(cx));
        Some(cover.into_any_element())
    }

    /// The pane that draws the list of the document in front (Files or Memory as a pane).
    fn doc_list_pane(&self) -> Option<PaneId> {
        self.block_pane_of(SideTab::of(self.side.front()?).block()?)
    }

    /// Whether the document in front was drawn beside `pane`, the pane of its list.
    pub(super) fn doc_beside(&self, pane: PaneId) -> bool {
        self.side.cover_at.get().is_some() && self.doc_list_pane() == Some(pane)
    }

    /// Where the panes were drawn last, in window coordinates.
    pub(super) fn panes_area(&self) -> Bounds<Pixels> {
        self.side.panes_at.get()
    }

    /// The same as it is told while the window draws.
    pub(super) fn panes_area_cell(&self) -> Rc<Cell<Bounds<Pixels>>> {
        self.side.panes_at.clone()
    }

    /// Where the document in front lies over the panes, if one is.
    pub(super) fn doc_over(&self) -> Option<Bounds<Pixels>> {
        self.side.front()?;
        let area = self.panes_area();
        let room = self.side.cover_at.get();
        Some(room.map_or(area, |b| Bounds::new(area.origin + b.origin, b.size)))
    }

    /// The document's room in the panes drawn at `area`: beside the pane of its list.
    fn doc_room(&self, area: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        beside(area, self.drags.pane_bounds.get(&self.doc_list_pane()?)?.bounds.get())
    }

    /// Records where the panes are drawn, after them, and draws the window again when the
    /// document's room moved since the cover took it (a resize moves the panes once drawn).
    pub(super) fn track_panes_area(&self, cx: &Context<Self>) -> AnyElement {
        let (area, used) = (self.side.panes_at.clone(), self.side.cover_at.clone());
        let list = self.doc_list_pane().and_then(|p| self.drags.pane_bounds.get(&p).cloned());
        let workspace = cx.entity_id();
        canvas(
            move |bounds, window, _| {
                area.set(bounds);
                let room = list.as_ref().and_then(|spot| beside(bounds, spot.bounds.get()));
                if used.replace(room) != room {
                    // A notify while drawing is dropped; ask for the next frame.
                    window.on_next_frame(move |_, cx| cx.notify(workspace));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    /// Whether the panes are what the user looks at: no page, no document over them, no checkout
    /// chosen that has none.
    pub(super) fn panes_in_front(&self) -> bool {
        self.page.is_none() && self.side.front().is_none() && !self.on_empty_place()
    }
}

/// The least a document takes beside the pane of its list, each way; with less it covers all.
const MIN_ROOM: f32 = 200.0;

/// The largest room in `area` beside `pane` (both in window coordinates), a gutter away from it,
/// relative to `area`; `None` when no side has [`MIN_ROOM`] or the pane is not inside `area`.
// shortcut: one strip, so with three or more panes it can cut another pane in two (that part stays
// visible); cover every pane but the list's if that looks wrong in use.
fn beside(area: Bounds<Pixels>, pane: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    let (w, h) = (f32::from(area.size.width), f32::from(area.size.height));
    let (x, y) =
        (f32::from(pane.origin.x - area.origin.x), f32::from(pane.origin.y - area.origin.y));
    let (right, bottom) = (x + f32::from(pane.size.width), y + f32::from(pane.size.height));
    // Last frame's place of a pane that just came, or none yet.
    if x < -1.0 || y < -1.0 || right > w + 1.0 || bottom > h + 1.0 || right <= x {
        return None;
    }
    let rooms = [
        (0.0, 0.0, x - GUTTER, h),
        (right + GUTTER, 0.0, w - right - GUTTER, h),
        (0.0, 0.0, w, y - GUTTER),
        (0.0, bottom + GUTTER, w, h - bottom - GUTTER),
    ];
    rooms
        .into_iter()
        .filter(|&(_, _, rw, rh)| rw >= MIN_ROOM && rh >= MIN_ROOM)
        .max_by(|a, b| (a.2 * a.3).total_cmp(&(b.2 * b.3)))
        .map(|(rx, ry, rw, rh)| Bounds::new(point(px(rx), px(ry)), size(px(rw), px(rh))))
}

// A side tab whose document is a plain card, for checking the cover, its row and the keys under it
// without a real tab (`--actions workspace::OpenTestDoc`). Debug builds only.
#[cfg(debug_assertions)]
actions!(workspace, [OpenTestDoc]);

#[cfg(debug_assertions)]
struct TestTab {
    focus: FocusHandle,
    page: Entity<TestPage>,
}

#[cfg(debug_assertions)]
struct TestPage {
    focus: FocusHandle,
}

#[cfg(debug_assertions)]
impl EventEmitter<DocEvent> for TestTab {}

#[cfg(debug_assertions)]
impl Render for TestTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *trunkr_ui::chrome(cx);
        div()
            .track_focus(&self.focus)
            .p(px(12.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_faint))
            .child("Test tab")
    }
}

#[cfg(debug_assertions)]
impl Render for TestPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *trunkr_ui::chrome(cx);
        div()
            .track_focus(&self.focus)
            .size_full()
            .p(px(16.0))
            .text_color(hsla(t.text))
            .child("A test document over the panes.")
    }
}

#[cfg(debug_assertions)]
impl SideTabView for TestTab {
    fn focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn doc_view(&self) -> AnyView {
        self.page.clone().into()
    }

    fn doc_focus(&self, cx: &App) -> FocusHandle {
        self.page.read(cx).focus.clone()
    }

    fn close_doc(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DocEvent::Closed);
    }

    fn set_context(&mut self, _: &SideContext, _: &mut Window, _: &mut Context<Self>) {}
}

#[cfg(debug_assertions)]
impl Workspace {
    fn open_test_doc(&mut self, _: &OpenTestDoc, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.new(|cx| TestPage { focus: cx.focus_handle() });
        let tab = cx.new(|cx| TestTab { focus: cx.focus_handle(), page });
        self.mount_side_tab(DocKind::Note, tab.clone(), window, cx);
        let (title, tip) = ("Test note".to_owned(), "A note for checking the cover".to_owned());
        tab.update(cx, |_, cx| cx.emit(DocEvent::Open { title, tip, unsaved: false, front: true }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::projects::tests::{change, folders, repository, tab, window};
    use gpui::TestAppContext;
    use serde_json::json;

    /// Files and Memory look at the checkout the user is in: with another tab in front they go
    /// along, and to a checkout with nothing open too.
    #[gpui::test]
    fn the_panel_follows_the_checkout(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop", "fix", "idle", "notes"]);
        repository(&all[..3], true, cx);
        let [shop, fix, idle, notes] = &all;
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
            "grid": {"rows": 1, "cols": 1}}]);
        let tabs =
            vec![tab(1, "1", shop, None), tab(2, "2", fix, None), tab(3, "Notes", notes, None)];
        let (view, cx) = window(entries, tabs, cx);
        let looks_at = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let context = view.read(cx).side_context(SideTab::Files);
                (context.folder, context.name.is_some(), context.files.is_some())
            })
        };
        for (pane, folder, named) in [(2, fix, true), (1, shop, true), (3, notes, false)] {
            change(&view, cx, |ws, window, cx| ws.select_tab_of(pane, window, cx));
            assert_eq!(looks_at(cx), (Some(PathBuf::from(folder)), named, true), "pane {pane}");
        }
        change(&view, cx, |ws, window, cx| ws.choose(Place::here(shop, idle), window, cx));
        assert_eq!(looks_at(cx), (Some(PathBuf::from(idle)), true, true));
    }

    /// A document is one of the checkout it was opened in: the strip of another has no chip of it.
    #[gpui::test]
    fn a_document_stands_in_its_checkouts_strip(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop", "fix"]);
        repository(&all, true, cx);
        let [shop, fix] = &all;
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
            "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window(entries, vec![tab(1, "1", shop, None), tab(2, "2", fix, None)], cx);
        change(&view, cx, |ws, window, cx| {
            ws.select_tab_of(2, window, cx);
            ws.open_test_doc(&OpenTestDoc, window, cx);
        });
        let docs = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                ws.side.docs_in(ws.chosen_place().as_ref()).len()
            })
        };
        assert_eq!(docs(cx), 1);
        change(&view, cx, |ws, window, cx| ws.select_tab_of(1, window, cx));
        assert_eq!(docs(cx), 0, "it stands in another checkout's strip");
        change(&view, cx, |ws, window, cx| ws.select_tab_of(2, window, cx));
        assert_eq!(docs(cx), 1);
    }

    /// A document closed by a button of its own, not from its text, leaves the keys to the pane too.
    #[gpui::test]
    fn a_closed_document_gives_the_keys_back(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop"]);
        repository(&all, true, cx);
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": &all[0],
            "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window(entries, vec![tab(1, "1", &all[0], None)], cx);
        change(&view, cx, |ws, window, cx| ws.open_test_doc(&OpenTestDoc, window, cx));
        change(&view, cx, |ws, window, cx| window.focus(&ws.side.cover_focus, cx));
        change(&view, cx, |ws, window, cx| ws.close_doc(DocKind::Note, window, cx));
        change(&view, cx, |ws, window, cx| {
            assert!(ws.side.front().is_none());
            assert!(!ws.side.cover_focus.is_focused(window) && window.focused(cx).is_some());
        });
    }

    /// The question about unsaved text comes by itself as the user goes on to another tab: the
    /// next space or Enter they type there saves nothing.
    #[gpui::test]
    fn typing_on_in_another_tab_saves_no_unfinished_file(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop, docs] = &folders(&root, ["shop", "docs"]);
        let file = std::path::Path::new(shop).join("a.txt");
        std::fs::write(&file, "one\n").unwrap();
        let grid = json!({"rows": 1, "cols": 1});
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop, "grid": grid},
            {"id": "docs", "name": "Docs", "rootCwd": docs, "grid": grid}]);
        let (view, cx) =
            window(entries, vec![tab(1, "1", shop, None), tab(2, "2", docs, None)], cx);
        change(&view, cx, |ws, window, cx| {
            window.activate_window();
            let id = ws.files_id(1).unwrap();
            ws.open_path(1, &id, "a.txt".into(), None, None, window, cx);
        });
        let doc = cx.update(|_, cx| view.read(cx).files.clone().unwrap().read(cx).doc_for_test());
        cx.update(|_, cx| doc.update(cx, |doc, cx| doc.type_text("x", cx)));
        change(&view, cx, |ws, window, cx| ws.select_tab_of(2, window, cx));
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        let title = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_title(cx))
        };
        assert!(title(cx).is_some_and(|title| title.starts_with("Save changes to")), "not asked");
        // At once, and once the question takes an answer.
        cx.simulate_keystrokes("g i t space");
        assert!(title(cx).is_some(), "it took a key meant for the terminal");
        std::thread::sleep(std::time::Duration::from_millis(550));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\n");
        cx.update(|_, cx| assert!(doc.read(cx).is_dirty(), "the text was dropped"));
    }

    /// A window on a checkout with one file, which is open and has the keyboard.
    fn with_a_file<'a>(
        shop: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Workspace>, &'a mut gpui::VisualTestContext) {
        std::fs::write(PathBuf::from(shop).join("a.txt"), "one\n").unwrap();
        repository(&[shop.to_owned()], true, cx);
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
            "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window(entries, vec![tab(1, "1", shop, None)], cx);
        change(&view, cx, |ws, window, cx| {
            ws.show_side_tab(&ShowSideTab { tab: "files".into() }, window, cx)
        });
        change(&view, cx, |ws, window, cx| {
            let files = ws.files_id(1).unwrap();
            ws.open_path(1, &files, "a.txt".into(), None, None, window, cx);
        });
        change(&view, cx, |_, window, _| window.refresh());
        (view, cx)
    }

    /// What is in front, and whether its text has the keyboard.
    fn in_front(
        view: &Entity<Workspace>,
        cx: &mut gpui::VisualTestContext,
    ) -> (Option<DocKind>, bool) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let ws = view.read(cx);
            let front = ws.side.front();
            let doc = front.and_then(|kind| ws.side.mounted_doc(kind)).map(|doc| (doc.focus)(cx));
            (front, doc.is_some_and(|doc| doc.contains_focused(window, cx)))
        })
    }

    /// WHEN a file is changed THEN its tab has the dot, also behind the panes, until it is saved. WHEN
    /// it is closed in front THEN the question stands in it, else in the middle of the window.
    #[gpui::test]
    fn an_unsaved_file_says_so_on_its_tab_and_asks_where_it_lies(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        let (view, cx) = with_a_file(shop, cx);
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        };
        let dot = |cx: &mut gpui::VisualTestContext| {
            draw(cx);
            cx.debug_bounds("doc-chip-unsaved-0").is_some()
        };
        let close = |cx: &mut gpui::VisualTestContext| {
            change(&view, cx, |ws, window, cx| ws.close_doc(DocKind::File, window, cx));
            draw(cx);
            let title = cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_title(cx));
            assert_eq!(title.as_deref(), Some("Save changes to \u{201c}a.txt\u{201d}?"));
        };
        assert!(!dot(cx));
        cx.simulate_input("two");
        assert!(dot(cx));
        close(cx);
        let cover = cx.debug_bounds("doc-cover").expect("the file");
        assert_eq!(cx.debug_bounds("dialog-within"), Some(cover));
        cx.simulate_keystrokes("escape");
        change(&view, cx, |ws, window, cx| ws.select_tab_of(1, window, cx));
        assert!(dot(cx), "behind the panes nothing says it");
        close(cx);
        assert!(cx.debug_bounds("dialog-within").is_none(), "over panes it is not about");
        cx.simulate_keystrokes("escape");
        let doc = cx.update(|_, cx| view.read(cx).files.clone().unwrap().read(cx).doc_for_test());
        cx.update(|window, cx| doc.update(cx, |doc, cx| doc.save_then(window, cx, |_, _| {})));
        for _ in 0..200 {
            if !dot(cx) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("saved, and the dot stays");
    }

    /// Esc in a file one writes in hands the keyboard to the list it came from: it closes nothing
    /// and asks nothing. The chord that closes it asks, and there Ctrl+S is Save.
    #[gpui::test]
    fn esc_in_a_file_leads_to_its_list(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        let (view, cx) = with_a_file(shop, cx);
        assert_eq!(in_front(&view, cx), (Some(DocKind::File), true));
        cx.simulate_input("two");
        cx.simulate_keystrokes("escape");
        assert_eq!(in_front(&view, cx), (Some(DocKind::File), false));
        let asked = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                let host = trunkr_ui::OverlayHost::for_window(window, cx).unwrap();
                host.read(cx).top_dialog_title(cx).map(|title| title.to_string())
            })
        };
        assert_eq!(asked(cx), None);
        change(&view, cx, |ws, window, cx| {
            let list = ws.side.mount(SideTab::Files).unwrap().focus.clone();
            assert!(list.contains_focused(window, cx), "the list has the keyboard");
            ws.close_doc(DocKind::File, window, cx);
        });
        cx.run_until_parked();
        assert!(asked(cx).is_some_and(|title| title.starts_with("Save changes")));
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-s" } else { "ctrl-s" });
        assert_eq!(in_front(&view, cx).0, None);
        let saved = std::fs::read_to_string(PathBuf::from(shop).join("a.txt")).unwrap();
        assert!(saved.contains("two"), "{saved}");
    }

    /// The file a click asked for opens, whatever an agent opens behind meanwhile, before or after:
    /// one clicked in the list and still being read, and the open one clicked in the strip.
    #[gpui::test(iterations = 10)]
    fn a_clicked_file_wins_over_one_an_agent_opens(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        let (view, cx) = with_a_file(shop, cx);
        for name in ["b.txt", "c.txt"] {
            std::fs::write(PathBuf::from(shop).join(name), name).unwrap();
        }
        let open = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|_, cx| {
                let doc = view.read(cx).files.clone().unwrap().read(cx).doc_for_test();
                doc.read(cx).path().map(str::to_owned)
            })
        };
        let at = cx.update(|_, cx| view.read(cx).files_id(1)).unwrap();
        for (step, wanted) in ["b.txt", "a.txt", "a.txt"].into_iter().enumerate() {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    ws.side.send_back();
                    if step == 0 {
                        ws.open_path(1, &at, wanted.into(), None, None, window, cx);
                    }
                    ws.open_path_behind(1, &at, "c.txt", None, window, cx);
                    match step {
                        0 => {}
                        1 => ws.open_path(1, &at, wanted.into(), None, None, window, cx),
                        _ => ws.show_doc(DocKind::File, window, cx),
                    }
                })
            });
            assert_eq!(open(cx).as_deref(), Some(wanted), "step {step}");
            assert_eq!(in_front(&view, cx).0, Some(DocKind::File));
        }
    }

    /// A note opened over a file gives way to the file again when it closes, keyboard and all.
    #[gpui::test]
    fn a_closed_note_leads_back_to_the_file_under_it(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        let (view, cx) = with_a_file(shop, cx);
        change(&view, cx, |ws, window, cx| ws.open_test_doc(&OpenTestDoc, window, cx));
        assert_eq!(in_front(&view, cx).0, Some(DocKind::Note));
        change(&view, cx, |ws, window, cx| window.focus(&ws.side.cover_focus, cx));
        change(&view, cx, |ws, window, cx| ws.close_doc(DocKind::Note, window, cx));
        assert_eq!(in_front(&view, cx), (Some(DocKind::File), true));
    }

    fn b(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    /// #940: a document takes the most room beside the pane of its list, a gutter away.
    #[test]
    fn a_document_takes_the_most_room_beside_its_list() {
        let area = b(100.0, 50.0, 1000.0, 600.0);
        // The list at the right: the room on its left.
        assert_eq!(beside(area, b(700.0, 50.0, 400.0, 600.0)), Some(b(0.0, 0.0, 592.0, 600.0)));
        // At the bottom: the room above it.
        assert_eq!(beside(area, b(100.0, 450.0, 1000.0, 200.0)), Some(b(0.0, 0.0, 1000.0, 392.0)));
        // In the top left corner: the larger room on its right.
        assert_eq!(beside(area, b(100.0, 50.0, 300.0, 300.0)), Some(b(308.0, 0.0, 692.0, 600.0)));
        // All of the area, too little beside it, not drawn there yet: over all the panes.
        assert_eq!(beside(area, area), None);
        assert_eq!(beside(area, b(250.0, 50.0, 850.0, 600.0)), None);
        assert_eq!(beside(area, Bounds::default()), None);
    }
}
