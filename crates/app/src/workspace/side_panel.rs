//! The right side panel (Electron's `#knowledge-panel`, Ctrl+J) with its tabs Memory, Files and
//! Activity (#760, drawn by the workspace itself: `render_activity_panel`), and the document tabs
//! (`doc-tabs.ts`, #1215): a note or a file a tab opened, drawn over the panes while it is in
//! front. The tab underneath stays active and running, as under Home.
//!
//! A tab's view is mounted with [`Workspace::mount_side_tab`]; it implements [`SideTabView`] and
//! reports its document with [`DocEvent`]. What it shows and when its document closes stay with
//! it; this module only knows which documents are open and which one is in front
//! ([`manifold_core::doc_tabs`]).

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    Action, AnyElement, AnyView, App, Bounds, ClickEvent, Context, Div, Entity, EventEmitter,
    FocusHandle, MouseButton, MouseDownEvent, Pixels, Render, ScrollHandle, SharedString,
    StyleRefinement, Subscription, Window, actions, canvas, div, point, prelude::*, px, size,
};
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};
use manifold_core::doc_tabs::{DocInfo, DocKind, DocTabs, Effects};
use manifold_core::flags::Flags;
use manifold_core::layout::Dir;
use manifold_core::path_links::{effective_path, ws_link_key};
use manifold_core::sidebar::{PanelDrag, clamp_panel_width};
use manifold_core::window_layout::{Block, Form, Node, Place};
use manifold_core::workspaces;
use manifold_ui::{HoverLook, Tip, cut_text, hovering, hsla};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use super::{
    CARD_RADIUS, ClosePane, CloseTab, Drag, EvenPanes, FlipSplit, FocusDown, FocusLeft, FocusRight,
    FocusUp, GUTTER, NextPane, PaneId, PrevPane, SplitDown, SplitRight, SwapDown, SwapLeft,
    SwapRight, SwapUp, ToggleMaximize, Workspace,
};
use crate::config::AppConfig;
use crate::icons::{self, icon};
use crate::pane::PathContext;

actions!(workspace, [ToggleSidePanel]);

/// How `ui.sidePanelTab` names a mod's tab: `mod:<id>`.
const MOD_TAB: &str = "mod:";

/// How many mods' tabs the bar shows beside the panel's own (#1176): with more on, only the one
/// shown stays there, and every one is in the "more" menu.
const MOD_TABS_IN_BAR: usize = 2;

/// `mods` (id and name) by name, as the bar and its menu list them (#1176).
fn mods_by_name(mut mods: Vec<(String, String)>) -> Vec<(String, String)> {
    mods.sort_by_cached_key(|(id, name)| (name.to_lowercase(), id.clone()));
    mods
}

/// Whether `layout` itself shows mod `id`, which then needs no tab (#1198).
pub(super) fn placed_mod(
    layout: &manifold_core::window_layout::Layout,
    id: &str,
    cx: &App,
) -> bool {
    layout.shows_mod(id, crate::mods::may_replace_part(cx, id))
}

/// The mods of the user's that are on and that `layout` gives no place of their own (#1198), by
/// name: what the bar and its menu list.
fn tab_mods(layout: &manifold_core::window_layout::Layout, cx: &App) -> Vec<(String, String)> {
    let mut mods = crate::mods::tabs(cx);
    mods.retain(|(id, _)| !placed_mod(layout, id, cx));
    mods_by_name(mods)
}

/// Which of `mods` show as tabs in the bar, and whether the "more" button goes beside them.
fn mod_tabs_in_bar(
    mods: Vec<(String, String)>,
    shown: Option<&str>,
) -> (Vec<(String, String)>, bool) {
    if mods.len() <= MOD_TABS_IN_BAR {
        return (mods, false);
    }
    (mods.into_iter().filter(|(id, _)| shown == Some(id.as_str())).collect(), true)
}

/// Opens the right panel on a tab: `"memory"`, `"files"` or `"activity"` (the picker's Memory and
/// Files, `--actions`).
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct ShowSideTab {
    pub tab: String,
}

/// The right panel's tabs, in the order of its tab bar; then what only a layout file places as a
/// tab or a card (#940).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SideTab {
    Memory,
    Files,
    Activity,
    Forwards,
    Smoke,
    Prompts,
    Office,
    Sftp,
}

impl SideTab {
    /// The default panel's, the only ones `ui.sidePanelTab` and `ShowSideTab` name.
    const ALL: [SideTab; 3] = [SideTab::Memory, SideTab::Files, SideTab::Activity];

    /// As `ui.sidePanelTab` keeps it.
    fn id(self) -> &'static str {
        match self {
            SideTab::Memory => "memory",
            SideTab::Files => "files",
            // Electron reads a tab it does not know as Memory (`sidePanelTabAvailable`).
            SideTab::Activity => "activity",
            SideTab::Forwards => "forwards",
            SideTab::Smoke => "smoke",
            SideTab::Prompts => "prompts",
            SideTab::Office => "office",
            SideTab::Sftp => "sftp",
        }
    }

    fn from_id(id: &str) -> Option<SideTab> {
        SideTab::ALL.into_iter().find(|t| t.id() == id)
    }

    fn label(self) -> &'static str {
        match self {
            SideTab::Memory => "Memory",
            SideTab::Files => "Files",
            SideTab::Activity => "Activity",
            SideTab::Forwards => "Port forwards",
            SideTab::Smoke => "Smoke tests",
            SideTab::Prompts => "Prompts",
            SideTab::Office => "Office",
            SideTab::Sftp => "SFTP",
        }
    }

    /// The document a tab opens: a note from Memory, a file from Files; none from Activity.
    fn doc(self) -> Option<DocKind> {
        match self {
            SideTab::Memory => Some(DocKind::Note),
            SideTab::Files => Some(DocKind::File),
            _ => None,
        }
    }

    /// The block a layout places this tab as (#940).
    pub(super) fn block(self) -> Block {
        match self {
            SideTab::Memory => Block::Memory,
            SideTab::Files => Block::Files,
            SideTab::Activity => Block::Activity,
            SideTab::Forwards => Block::Forwards,
            SideTab::Smoke => Block::Smoke,
            SideTab::Prompts => Block::Prompts,
            SideTab::Office => Block::Office,
            SideTab::Sftp => Block::Sftp,
        }
    }

    /// The tab that draws `block` (#940), where this build offers it: port forwards and smoke
    /// tests only with their flags.
    pub(super) fn of_block(block: &Block) -> Option<SideTab> {
        match block {
            Block::Memory => Some(SideTab::Memory),
            Block::Files => Some(SideTab::Files),
            Block::Activity => Some(SideTab::Activity),
            Block::Forwards => Flags::this_build().port_forwards.then_some(SideTab::Forwards),
            Block::Smoke => super::smoke_checks_offered().then_some(SideTab::Smoke),
            Block::Prompts => Some(SideTab::Prompts),
            Block::Office => Some(SideTab::Office),
            Block::Sftp => Some(SideTab::Sftp),
            _ => None,
        }
    }

    fn of(kind: DocKind) -> SideTab {
        match kind {
            DocKind::Note => SideTab::Memory,
            DocKind::File => SideTab::Files,
        }
    }
}

/// What a tab's view tells the window about its one document.
pub enum DocEvent {
    /// Open as `title` (`tip`: the whole of it), again whenever either changes. `front`: the user
    /// opened it, so it comes in front of the panes and takes the keyboard; a watcher's refresh
    /// says `false` and never pulls a document over a terminal someone types in.
    Open { title: String, tip: String, front: bool },
    /// It closed.
    Closed,
}

/// What the window tells a tab's view: what to look at. Sent whenever it changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SideContext {
    /// The panel is open on this tab. A tab that is not shown and has no document open stops
    /// watching (Electron's `detachSidePanel`).
    pub shown: bool,
    /// The active tab's saved workspace (`None`: a plain tab, or none), its name, and its
    /// folder on this device. Files is rooted there, never at a folder the UI hands in (gotcha
    /// #16).
    pub workspace: Option<String>,
    pub workspace_name: Option<String>,
    pub workspace_cwd: Option<String>,
    /// The active pane's folder and Claude account: Memory's bucket is profile × project.
    pub pane_cwd: Option<PathBuf>,
    pub account: Option<String>,
    /// What Files shows: the saved workspace, else in a plain tab its active pane's folder
    /// ([`Workspace::files_id`], #485).
    pub files: Option<String>,
    /// The layout in use has an editor block (#996): Files opens each file in a tab of its own.
    pub editor: bool,
}

/// A side tab's view (Electron's `DocSource` plus the panel itself): it draws the panel's body
/// and owns its document.
pub trait SideTabView: Render + EventEmitter<DocEvent> {
    /// The open document's view, drawn over the panes while it is in front.
    fn doc_view(&self) -> AnyView;
    /// Where the keyboard goes while the document is in front: the document, not the caret in
    /// its text (Electron's `focusDoc`).
    fn doc_focus(&self, cx: &App) -> FocusHandle;
    /// Close the document, asking first about unsaved changes, and emit [`DocEvent::Closed`]
    /// once it is gone. A user who keeps editing keeps it, and nothing is emitted.
    fn close_doc(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// What to look at now.
    fn set_context(&mut self, context: &SideContext, window: &mut Window, cx: &mut Context<Self>);
}

type CloseDoc = Box<dyn Fn(&mut Window, &mut App)>;
type SetContext = Box<dyn Fn(&SideContext, &mut Window, &mut App)>;

/// A mounted tab, its view's type forgotten.
struct Mount {
    tab: SideTab,
    view: AnyView,
    doc_view: Box<dyn Fn(&App) -> AnyView>,
    doc_focus: Box<dyn Fn(&App) -> FocusHandle>,
    close_doc: CloseDoc,
    set_context: SetContext,
    _events: Subscription,
}

/// The right panel's state.
pub(super) struct SidePanel {
    /// Drawn now. A narrow window hides it; Ctrl+J still shows it there (#532).
    visible: bool,
    /// While the window is narrow: the setting from before, which the config keeps.
    wide: Option<bool>,
    /// As the user set it; a narrow window draws it narrower
    /// ([`fit_side_columns`](manifold_core::sidebar::fit_side_columns)).
    width: f32,
    tab: SideTab,
    /// A mod's tab (#941) picked over `tab`: drawn after Activity, where Activity is. One that is
    /// not on (any more) leaves `tab` shown.
    pub(super) mod_tab: Option<String>,
    docs: DocTabs,
    mounts: Vec<Mount>,
    /// What each tab was last told.
    told: HashMap<SideTab, SideContext>,
    /// Where Activity's list is scrolled to.
    pub(super) activity_scroll: ScrollHandle,
    /// The tabs the window drew this frame, wherever the layout put them (#940): a tab that is
    /// not drawn and has no document open stops watching.
    pub(super) drawn: HashSet<SideTab>,
    /// Where the panes were drawn last, in window coordinates.
    panes_at: Rc<Cell<Bounds<Pixels>>>,
    /// The room beside its list the document took this frame (#940); `None`: all the panes.
    cover_at: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl SidePanel {
    /// As the config left it (`ui.knowledgePanelVisible`, `knowledgePanelWidth`, `sidePanelTab`;
    /// a tab this build does not know opens on Memory, a mod's (`mod:<id>`) on it over Activity).
    pub(super) fn load(cx: &App) -> SidePanel {
        let ui = cx.try_global::<AppConfig>().and_then(|c| c.0.config.get("ui"));
        let get = |key: &str| ui.and_then(|u| u.get(key));
        let saved = get("sidePanelTab").and_then(Value::as_str);
        let mod_tab = saved.and_then(|t| t.strip_prefix(MOD_TAB)).map(str::to_owned);
        SidePanel {
            mod_tab: mod_tab.clone(),
            visible: get("knowledgePanelVisible").and_then(Value::as_bool).unwrap_or(false),
            wide: None,
            width: clamp_panel_width(
                get("knowledgePanelWidth").and_then(Value::as_f64).unwrap_or(300.0) as f32,
            ),
            tab: match mod_tab {
                Some(_) => SideTab::Activity,
                None => saved.and_then(SideTab::from_id).unwrap_or(SideTab::Memory),
            },
            docs: DocTabs::default(),
            mounts: Vec::new(),
            told: HashMap::new(),
            activity_scroll: ScrollHandle::new(),
            drawn: HashSet::new(),
            panes_at: Rc::default(),
            cover_at: Rc::default(),
        }
    }

    /// Whether the panel shows `tab` now.
    #[cfg(test)]
    pub(super) fn shows(&self, tab: SideTab) -> bool {
        self.visible && self.tab == tab
    }

    /// Shown on `tab`, in a narrow window too (#532).
    pub(super) fn show(&mut self, tab: SideTab) {
        self.visible = true;
        self.tab = tab;
        self.mod_tab = None;
    }

    /// The panel's stored width while it is shown, for the side columns' fit.
    pub(super) fn shown_width(&self) -> Option<f32> {
        self.visible.then_some(self.width)
    }

    /// For a window `width` wide, as the sidebar ([`super::sidebar::step_aside`]).
    pub(super) fn fit_window(&mut self, width: f32) {
        let below = super::sidebar::NARROW_WINDOW;
        super::sidebar::step_aside(&mut self.visible, &mut self.wide, width, below);
    }

    /// What the autosave writes into `ui`: the setting, which a narrow window leaves be.
    pub(super) fn ui(&self) -> [(&'static str, Value); 3] {
        let (width, shown) = self.as_set();
        [
            ("knowledgePanelVisible", shown.into()),
            // Whole pixels, as Electron's drag leaves them.
            ("knowledgePanelWidth", f64::from(width).round().into()),
            (
                "sidePanelTab",
                match &self.mod_tab {
                    Some(id) => format!("{MOD_TAB}{id}").into(),
                    None => self.tab.id().into(),
                },
            ),
        ]
    }

    /// The width and whether the panel shows, as the user set them (not as a narrow window
    /// draws them).
    pub(super) fn as_set(&self) -> (f32, bool) {
        (self.width, self.wide.unwrap_or(self.visible))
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

    pub(super) fn doc_rows(&self) -> Vec<manifold_core::doc_tabs::DocRow> {
        self.docs.rows()
    }

    fn mount(&self, tab: SideTab) -> Option<&Mount> {
        self.mounts.iter().find(|m| m.tab == tab)
    }
}

impl Workspace {
    /// Hangs `view` on the right panel as `tab`: its body is drawn under the tab, and its document
    /// over the panes while it is in front.
    pub fn mount_side_tab<V: SideTabView>(
        &mut self,
        tab: SideTab,
        view: Entity<V>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(kind) = tab.doc() else { return };
        let events =
            cx.subscribe_in(&view, window, move |this, _, event: &DocEvent, window, cx| {
                let doc = match event {
                    // An editor block holds the file (#996): never over the panes, but the
                    // keyboard goes to one the user opened.
                    DocEvent::Open { title, tip, front } if this.editor_kind(kind) => {
                        let info = DocInfo { title: title.clone(), tip: tip.clone() };
                        let mut fx = this.side.docs.report(kind, Some(info), false);
                        fx.focus = front.then_some(kind);
                        // A node of the editor that is hidden shows (#996).
                        if *front {
                            this.show_block(&Block::Editor, None);
                        }
                        fx
                    }
                    DocEvent::Open { title, tip, front } => {
                        let info = DocInfo { title: title.clone(), tip: tip.clone() };
                        this.side.docs.report(kind, Some(info), *front)
                    }
                    // Its last file closed: the keyboard goes back to the panes, as from a
                    // document in front.
                    DocEvent::Closed if this.editor_kind(kind) => {
                        let mut fx = this.side.docs.report(kind, None, false);
                        fx.back = true;
                        fx
                    }
                    DocEvent::Closed => this.side.docs.report(kind, None, false),
                };
                this.doc_effects(kind, doc, window, cx);
            });
        let (a, b, c, d) = (view.clone(), view.clone(), view.clone(), view.clone());
        let mount = Mount {
            tab,
            view: view.into(),
            doc_view: Box::new(move |cx: &App| a.read(cx).doc_view()),
            doc_focus: Box::new(move |cx: &App| b.read(cx).doc_focus(cx)),
            close_doc: Box::new(move |window: &mut Window, cx: &mut App| {
                c.update(cx, |v, cx| v.close_doc(window, cx))
            }),
            set_context: Box::new(
                move |context: &SideContext, window: &mut Window, cx: &mut App| {
                    d.update(cx, |v, cx| v.set_context(context, window, cx))
                },
            ),
            _events: events,
        };
        self.side.mounts.retain(|m| m.tab != tab);
        self.side.told.remove(&tab);
        self.side.mounts.push(mount);
        cx.notify();
    }

    /// Ctrl+J.
    pub(super) fn toggle_side_panel(
        &mut self,
        _: &ToggleSidePanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The node `right` of a layout file (#940).
        if self.layout_id.is_some() {
            return self.toggle_node("right", window, cx);
        }
        self.side.visible = !self.side.visible;
        cx.notify();
    }

    /// The panel shown on a tab (the picker's Memory and Files, `--actions`).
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
        if let Some(pane) = self.block_pane_of(&tab.block()) {
            self.activate(pane, window, cx);
        }
        self.show_tab(tab);
        cx.notify();
    }

    /// What pane `id`'s files are under: its tab's saved workspace, else, in a plain tab, the
    /// folder its shell started in (#485). `None` for an SSH pane in a plain tab, whose folder is
    /// on another machine, and for a pane in no tab.
    pub(super) fn files_id(&self, id: PaneId) -> Option<String> {
        let tab = self.tabs.tab(self.tab_index_of_pane(id)?)?;
        if let Some(workspace) = &tab.workspace_id {
            return Some(workspace.clone());
        }
        let pane = self.panes.get(&id).filter(|p| p.launch.ssh.is_none())?;
        crate::files_panel::pane_folder_key(&pane.cwd)
    }

    /// Where pane `id`'s printed paths lead (#848): its files' folder on this device (gotcha #16:
    /// from the workspace id, [`Workspace::files_id`]), and the folder its shell started in. None
    /// in an SSH pane, whose paths are on another machine.
    pub(super) fn path_context(&self, id: PaneId, cx: &App) -> Option<PathContext> {
        let pane = self.panes.get(&id)?;
        if pane.launch.ssh.is_some() {
            return None;
        }
        let workspace = self.files_id(id)?;
        let root = crate::files_panel::effective_root(&workspace, cx)?;
        Some(PathContext { workspace, root, base: pane.cwd.clone() })
    }

    /// A printed path was clicked in pane `pane` (Electron's `openPathFromPane`): its tab in
    /// front, the Files tab shown on that workspace, the file open at its line. Nothing when the
    /// tab is another workspace by now: the path was checked against that one's folder.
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
        if self.tabs.active_index() != index {
            self.tabs.select(index);
            self.activate_in_tab(window, cx);
        }
        // A plain tab's Files follows its active pane's folder (#485): this pane's, then.
        let plain = self.tabs.tab(index).is_some_and(|t| t.workspace_id.is_none());
        if plain && self.active != pane {
            self.activate(pane, window, cx);
        }
        self.show_tab(SideTab::Files);
        // The panel follows the tab at once, not at the next frame: the file opens in it now.
        self.side.drawn.insert(SideTab::Files);
        let context = self.side_context(SideTab::Files, cx);
        files.update(cx, |files, cx| {
            files.set_context(&context, window, cx);
            files.open_at(workspace, rel, line, col, window, cx);
        });
        cx.notify();
    }

    /// A document's row was clicked: in front, with the keyboard.
    pub(super) fn show_doc(&mut self, kind: DocKind, window: &mut Window, cx: &mut Context<Self>) {
        // In the editor block it already shows (#996): it takes the keyboard there.
        let fx = if self.editor_kind(kind) {
            Effects { changed: false, focus: Some(kind), back: false }
        } else {
            self.side.docs.show(kind)
        };
        self.doc_effects(kind, fx, window, cx);
    }

    /// × on a document's row, or the close-tab chord while it is in front: its panel asks first
    /// about unsaved changes, and the row goes when the panel reports it closed.
    pub(super) fn close_doc(&mut self, kind: DocKind, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mount) = self.side.mount(SideTab::of(kind)) {
            (mount.close_doc)(window, cx);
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
        let Some(mount) = self.side.mount(SideTab::of(kind)) else { return };
        let doc = (mount.doc_focus)(cx);
        if fx.focus.is_some() {
            window.focus(&doc, cx);
        }
        // The document in front closed. The keyboard goes back to the panes only from the
        // document itself (or from nothing): a field elsewhere keeps it.
        if fx.back && (doc.contains_focused(window, cx) || window.focused(cx).is_none()) {
            if self.tabs.count() > 0 {
                self.activate_in_tab(window, cx);
            } else {
                window.focus(&self.focus, cx);
            }
        }
    }

    /// While a document covers the panes, the pane chords reach nothing (Electron gives them no
    /// view; the key is still swallowed), and the close-tab chord closes the document, not the
    /// tab under it. Capture listeners: they come before the chords' own.
    pub(super) fn guard_docs(&self, d: Div, cx: &mut Context<Self>) -> Div {
        // The editor block's file has the keyboard (#996): the same as a document in front.
        fn stand_down<A: Action>(d: Div, cx: &mut Context<Workspace>) -> Div {
            d.capture_action(cx.listener(|this, _: &A, window, cx| {
                if this.side.front().is_some() || this.editor_has_keys(window, cx) {
                    cx.stop_propagation();
                }
            }))
        }
        let d = d.capture_action(cx.listener(|this, _: &CloseTab, window, cx| {
            // The file typed in first, also under a note in front of the panes.
            let kind = match this.side.front() {
                _ if this.editor_has_keys(window, cx) => DocKind::File,
                Some(kind) => kind,
                None => return,
            };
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

    /// Tells each tab what to look at when that changed: the active tab's workspace and pane, and
    /// whether the panel shows it. After this frame, as a tab's view is not to be updated while the
    /// window draws.
    pub(super) fn tell_side_tabs(&mut self, window: &Window, cx: &mut Context<Self>) {
        for tab in SideTab::ALL {
            if self.side.mount(tab).is_none() {
                continue;
            }
            let context = self.side_context(tab, cx);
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

    pub(super) fn side_context(&self, tab: SideTab, cx: &App) -> SideContext {
        let shown = self.side.drawn.contains(&tab) && self.page.is_none();
        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        let open = self.tabs.tab(self.tabs.active_index());
        let workspace = open.and_then(|t| t.workspace_id.clone());
        let saved = workspace.as_deref().zip(config).and_then(|(id, c)| {
            let w = workspaces::find(c, id)?;
            let root = w.get("rootCwd").and_then(Value::as_str).unwrap_or_default();
            Some(effective_path(c, root, &ws_link_key(id)).to_owned())
        });
        // A block pane has no folder: the terminal beside it speaks (#940).
        let at = self.context_pane();
        let pane = self.panes.get(&at).filter(|_| open.is_some());
        let leaf = self.tabs.leaf(at).filter(|_| open.is_some());
        let leaf_cwd = leaf.and_then(|l| l.get("cwd")).and_then(Value::as_str);
        SideContext {
            shown,
            workspace_name: workspace.as_ref().and(open).map(|t| t.title.clone()),
            workspace_cwd: saved,
            workspace,
            pane_cwd: match leaf_cwd.filter(|c| !c.is_empty()) {
                Some(cwd) => Some(PathBuf::from(cwd)),
                None => pane.map(|p| p.cwd.clone()),
            },
            account: pane.and_then(|p| p.launch.account.clone()),
            files: open.and(self.files_id(at)),
            editor: self.body_draws(&Block::Editor),
        }
    }

    /// The tab the tabs node `node` of `places` shows (#940): the one picked last, in the default
    /// the panel's and in a layout file the node's own, while the node has it; else its first.
    /// `None` while it has none this version draws.
    pub(super) fn shown_side_tab(&self, node: &Node, places: &[Place]) -> Option<SideTab> {
        let tabs: Vec<SideTab> =
            places.iter().filter_map(|p| SideTab::of_block(&p.block)).collect();
        let picked = match self.node_run(node) {
            Some(run) => run.tab,
            None => Some(self.side.tab),
        };
        picked.filter(|tab| tabs.contains(tab)).or_else(|| tabs.first().copied())
    }

    /// A tabs node (the default's right panel): its tab bar over the body of `shown`.
    pub(super) fn render_side_panel(
        &self,
        node: &Node,
        places: &[Place],
        shown: SideTab,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let tabs = places.iter().filter_map(|p| SideTab::of_block(&p.block));
        // #941: each mod that is on, after Activity, where the layout places Activity: there too
        // while a pane shows Activity (#940), which takes only Activity's own tab out of `places`.
        // shortcut: a tabs node with Activity alone goes with it, and its mods; keep it for them
        // once a layout like that is wanted.
        let activity = self.layout.way_to(&Block::Activity);
        let has_activity = activity.last().is_some_and(|n| n.key == node.key);
        let mods = if has_activity { tab_mods(&self.layout, cx) } else { Vec::new() };
        let shown_mod = self.side.mod_tab.clone().filter(|id| mods.iter().any(|(m, _)| m == id));
        let bar = tabs.map(|tab| {
            let key = node.key.clone();
            let active = tab == shown && shown_mod.is_none();
            let glyph = match tab {
                SideTab::Memory => icons::NOTE,
                SideTab::Files => icons::FILE,
                SideTab::Activity => icons::ACTIVITY,
                SideTab::Forwards => icons::NAV_FORWARDS,
                SideTab::Smoke => icons::CHECKLIST,
                SideTab::Prompts => icons::PROMPT,
                SideTab::Office => icons::OFFICE,
                SideTab::Sftp => icons::TRANSFER,
            };
            let colour = if active { t.accent } else { t.text_dim };
            let glyph = icon(glyph, 18.0).text_color(hsla(colour));
            let id = SharedString::from(format!("side-tip-{}", tab.id()));
            let tip = Tip::new(id, tab.label(), glyph);
            let tab_id = SharedString::from(format!("side-tab-{}", tab.id()));
            let el = div()
                .id(tab_id.clone())
                .debug_selector(move || format!("side-tab-{}", tab.id()))
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .justify_center()
                .py(px(9.0))
                .px(px(8.0))
                // The active tab's line sits on the bar's own (`margin-bottom: -1px`).
                .mb(px(-1.0))
                .border_b_2()
                .border_color(if active { hsla(t.accent) } else { gpui::transparent_black() })
                .cursor_pointer()
                .child(tip)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.pick_side_tab(&key, tab);
                    cx.notify();
                }));
            // Its fill eases in (`.rp-tab`'s transition).
            hovering(tab_id, el, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover))
        });
        let mut bar: Vec<_> = bar.map(IntoElement::into_any_element).collect();
        let (in_bar, more) = mod_tabs_in_bar(mods, shown_mod.as_deref());
        for (id, name) in in_bar {
            let active = shown_mod.as_deref() == Some(id.as_str());
            bar.push(self.mod_tab_button(id, name, active, t, cx));
        }
        if more {
            bar.push(self.mod_more_button(t, cx));
        }
        let body = match &shown_mod {
            Some(id) => Some(super::mods::render_mod_tab(id, t, cx)),
            None => self.side_body(shown, t, cx),
        };
        let page = shown_mod.map_or_else(|| shown.id().to_owned(), |id| format!("{MOD_TAB}{id}"));
        side_card(t)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .border_b_1()
                    .border_color(hsla(t.border_soft()))
                    .children(bar),
            )
            // Each tab's page fades in when it is picked (`.rp-pane`); the Office and SFTP do
            // not: their cached views would draw again at the faded frame's opacity.
            .map(|card| {
                let body = div().flex_1().min_h(px(0.0)).flex().flex_col().children(body);
                if !page.starts_with(MOD_TAB) && matches!(shown, SideTab::Office | SideTab::Sftp) {
                    return card.child(body);
                }
                let key = SharedString::from(format!("rp-pane-{page}"));
                card.child(manifold_ui::motion::fade_in(body, key, cx))
            })
    }

    /// Mod `id`'s tab in the bar: its name, cut, picked over the panel's own tab.
    fn mod_tab_button(
        &self,
        id: String,
        name: String,
        active: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colour = if active { t.accent } else { t.text_dim };
        let tab_id = SharedString::from(format!("side-tab-mod-{id}"));
        let label = cut_text(SharedString::from(format!("side-tip-mod-{id}")), name)
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(colour));
        let el = div()
            .id(tab_id.clone())
            .debug_selector({
                let id = id.clone();
                move || format!("side-tab-mod-{id}")
            })
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .justify_center()
            .py(px(9.0))
            .px(px(8.0))
            .mb(px(-1.0))
            .border_b_2()
            .border_color(if active { hsla(t.accent) } else { gpui::transparent_black() })
            .cursor_pointer()
            .child(label)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.side.visible = true;
                this.side.mod_tab = Some(id.clone());
                cx.notify();
            }));
        hovering(tab_id, el, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover)).into_any_element()
    }

    /// The bar's button for every mod where more are on than show as tabs (#1176): a menu of
    /// them by name, the shown one ticked.
    fn mod_more_button(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let el = div()
            .id("side-tab-mods-more")
            .debug_selector(|| "side-tab-mods-more".into())
            .relative()
            .child(manifold_ui::menu_anchor(manifold_ui::Align::Right))
            .flex_none()
            .flex()
            .justify_center()
            .py(px(9.0))
            .px(px(10.0))
            .mb(px(-1.0))
            .border_b_2()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .text_color(hsla(t.text_dim))
            .child("\u{22ef}")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    let items = this.mod_menu(cx);
                    manifold_ui::open_dropdown(
                        window,
                        cx,
                        manifold_ui::MenuFamily::Floating,
                        e.position,
                        items,
                    );
                }),
            );
        let el = hovering("side-tab-mods-more", el, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover));
        Tip::new("side-tip-mods-more", "All mods with a tab", el).into_any_element()
    }

    /// The "more" button's menu: every mod [`tab_mods`] lists; a pick shows its tab.
    pub(super) fn mod_menu(&self, cx: &mut Context<Self>) -> Vec<manifold_ui::MenuItem> {
        let shown = self.side.mod_tab.clone();
        let ws = cx.weak_entity();
        tab_mods(&self.layout, cx)
            .into_iter()
            .map(|(id, name)| {
                let current = shown.as_deref() == Some(id.as_str());
                let ws = ws.clone();
                let pick = move |_: &mut Window, cx: &mut App| {
                    let _ = ws.update(cx, |this, cx| {
                        this.side.visible = true;
                        this.side.mod_tab = Some(id.clone());
                        cx.notify();
                    });
                };
                manifold_ui::MenuItem::item(name, pick).current(current)
            })
            .collect()
    }

    /// A side tab as a card of its own, where a layout places it alone.
    pub(super) fn render_side_card(
        &self,
        tab: SideTab,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let body = self.side_body(tab, t, cx);
        side_card(t).child(div().flex_1().min_h(px(0.0)).flex().flex_col().children(body))
    }

    /// What `tab` draws under its bar.
    pub(super) fn side_body(
        &self,
        tab: SideTab,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match tab {
            // Its board where the layout says so (#940).
            SideTab::Activity => {
                let place = self.layout.place(&Block::Activity);
                Some(if place.is_some_and(|p| p.form == Some(Form::Board)) {
                    self.render_activity_board(t, cx)
                } else {
                    self.render_activity_panel(t, cx)
                })
            }
            SideTab::Forwards => Some(self.render_forwards_column(t, cx)),
            SideTab::Smoke => Some(self.render_smoke_column(cx)),
            SideTab::Prompts => Some(self.render_prompts_column(t, cx)),
            // Cached: the office steps four times a second, and the panes and the other cached
            // parts need not draw again for it.
            SideTab::Office => {
                self.office_view.clone().map(|v| v.cached(full()).into_any_element())
            }
            SideTab::Sftp => self.sftp_view.clone().map(|v| v.cached(full()).into_any_element()),
            tab => self.side.mount(tab).map(|m| m.view.clone().into_any_element()),
        }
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
                    let sidebar = this.sidebar.visible.then_some(this.sidebar.width);
                    let x = event.position.x.into();
                    let drag = PanelDrag::begin(x, row, sidebar, this.side.width, GUTTER);
                    this.drags.divider = Some(Drag::Panel(drag));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }

    /// A drag of the panel's divider moved to `x`.
    pub(super) fn drag_panel(&mut self, drag: PanelDrag, x: f32, window: &Window) {
        let sidebar = self.sidebar.visible.then_some(self.sidebar.width);
        self.side.width = drag.width_at(x, Self::row_width(window), sidebar, GUTTER);
    }

    /// The document in front, as a card over the panes: their place, a pane's fill and border.
    /// Nothing under it gets the mouse. While a pane draws its Files or Memory list, it takes the
    /// most room beside that pane, as it stays beside the side panel's list (#940).
    pub(super) fn render_doc_cover(&self, t: &ChromeTheme, cx: &App) -> Option<AnyElement> {
        let room = self.doc_room(self.side.panes_at.get());
        self.side.cover_at.set(room);
        let mount = self.side.mount(SideTab::of(self.side.front()?))?;
        let cover = div().id("doc-cover").debug_selector(|| "doc-cover".into()).absolute();
        let cover = match room {
            Some(b) => cover.left(b.origin.x).top(b.origin.y).w(b.size.width).h(b.size.height),
            None => cover.inset_0(),
        };
        let cover = cover
            .occlude()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(hsla(t.bg))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(manifold_ui::rpx(CARD_RADIUS))
            .text_size(px(tokens::UI_FONT_MD))
            .child((mount.doc_view)(cx));
        Some(cover.into_any_element())
    }

    /// The pane that draws the list of the document in front (Files or Memory as a pane).
    fn doc_list_pane(&self) -> Option<PaneId> {
        self.block_pane_of(&SideTab::of(self.side.front()?).block())
    }

    /// Whether the document in front was drawn beside `pane`, the pane of its list.
    pub(super) fn doc_beside(&self, pane: PaneId) -> bool {
        self.side.cover_at.get().is_some() && self.doc_list_pane() == Some(pane)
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

    /// Whether the panes are what the user looks at: no page, no document over them.
    pub(super) fn panes_in_front(&self) -> bool {
        self.page.is_none() && self.side.front().is_none()
    }

    /// The view of `tab`'s document, wherever it is drawn.
    pub(super) fn side_doc_view(&self, tab: SideTab, cx: &App) -> Option<AnyView> {
        self.side.mount(tab).map(|m| (m.doc_view)(cx))
    }

    /// Where `tab`'s document takes the keyboard.
    pub(super) fn side_doc_focus(&self, tab: SideTab, cx: &App) -> Option<FocusHandle> {
        self.side.mount(tab).map(|m| (m.doc_focus)(cx))
    }

    /// The layout changed (#996): with an editor block now, the file in front goes there.
    pub(super) fn file_to_editor(&mut self) {
        if self.has_editor() && self.side.front() == Some(DocKind::File) {
            self.side.send_back();
        }
    }

    /// No editor block, and the file has the keyboard though nothing draws it (the layout lost
    /// its editor while the user typed in it): it comes in front of the panes, where it is
    /// drawn. A file without the keyboard stays behind; its row opens it (#996).
    pub(super) fn keep_typed_file_drawn(&mut self, window: &Window, cx: &App) {
        if self.has_editor() || self.side.front().is_some() {
            return;
        }
        let focus = self.side_doc_focus(SideTab::Files, cx);
        if focus.is_some_and(|f| f.contains_focused(window, cx)) {
            let _ = self.side.docs.show(DocKind::File);
        }
    }

    /// The keys of the document over the panes, while one is.
    pub(super) fn front_doc_focus(&self, cx: &App) -> Option<FocusHandle> {
        let mount = self.side.mount(SideTab::of(self.side.front()?))?;
        Some((mount.doc_focus)(cx))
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

/// A placed view's cache box: all of its card.
fn full() -> StyleRefinement {
    StyleRefinement::default().size_full()
}

/// The card a side tab draws in: the panel's look.
pub(super) fn side_card(t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_col()
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(hsla(t.bg))
        .border_1()
        .border_color(hsla(t.border))
        .rounded(manifold_ui::rpx(CARD_RADIUS))
}

// A side tab whose document is a plain card, for checking the cover, its row and the keys under it
// without a real tab (`--actions workspace::OpenTestDoc`). Debug builds only.
#[cfg(debug_assertions)]
actions!(workspace, [OpenTestDoc]);

#[cfg(debug_assertions)]
struct TestTab {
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
        let t = *manifold_ui::chrome(cx);
        div()
            .p(px(12.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_faint))
            .child("Test tab")
    }
}

#[cfg(debug_assertions)]
impl Render for TestPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *manifold_ui::chrome(cx);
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
        let tab = cx.new(|_| TestTab { page });
        self.mount_side_tab(SideTab::Memory, tab.clone(), window, cx);
        let (title, tip) = ("Test note".to_owned(), "A note for checking the cover".to_owned());
        tab.update(cx, |_, cx| cx.emit(DocEvent::Open { title, tip, front: true }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1176: a few mods each have a tab; with more, only the shown one stays in the bar beside
    /// the "more" button; each list goes by name.
    #[test]
    fn a_few_mods_have_tabs_and_more_go_into_the_menu() {
        let of = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs.iter().map(|(id, name)| (id.to_string(), name.to_string())).collect()
        };
        let two = of(&[("b", "Beta"), ("a", "alpha")]);
        assert_eq!(mods_by_name(two.clone()), of(&[("a", "alpha"), ("b", "Beta")]));
        assert_eq!(mod_tabs_in_bar(two.clone(), None), (two, false));
        let five = mods_by_name(of(&[("e", "E"), ("d", "D"), ("c", "C"), ("b", "B"), ("a", "A")]));
        assert_eq!(mod_tabs_in_bar(five.clone(), None), (Vec::new(), true));
        assert_eq!(mod_tabs_in_bar(five, Some("c")), (of(&[("c", "C")]), true));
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
