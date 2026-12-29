//! The page that makes a saved tab: its name, how many panes it has and what runs in them, all in one
//! place. In a project the folder is the checkout it was opened from; without one the page asks for
//! it. Of a saved tab that is there it edits only the commands: the layout follows the open tab. The
//! picks and what they turn into are `trunkr_core::wizard`; this is the view.

use std::path::{MAIN_SEPARATOR, Path};
use std::rc::Rc;

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    KeyDownEvent, MouseButton, MouseDownEvent, PathPromptOptions, Pixels, Point, SharedString,
    Stateful, Subscription, Window, actions, deferred, div, prelude::*, px, relative,
};
use serde_json::{Map, Value};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::confirmed_commands::edited;
use trunkr_core::folder_input::{completion, resolve_folder_input};
use trunkr_core::home::short_path;
use trunkr_core::layout::Rect;
use trunkr_core::own_login::OWN_LOGIN;
use trunkr_core::path_links::is_network_path;
use trunkr_core::permission_mode::{self, BYPASS, MODES};
use trunkr_core::picker::label_from_cwd;
use trunkr_core::projects::free_name;
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::start_command_lines;
use trunkr_core::ssh::Target;
use trunkr_core::wizard::{
    Cells, PRESETS, PaneMeta, SavedPane, apply_ssh_group, clamp_dim, grid_rects, group_pane_count,
    runs_on, slice_cells, ssh_ref_json,
};
use trunkr_ui::{
    Button, ButtonVariant, MenuFamily, MenuItem, Problem, Select, SelectEvent, Size, TextArea,
    TextField, TextFieldEvent, TextFieldOptions, chrome, cut_text, hsla, info_tip, mono_font,
    open_dropdown, segmented, tabbing, ui_font,
};

use crate::icons;
use crate::workspace::projects::subfolders;

actions!(wizard, [FolderUp, FolderDown, FolderTab, FolderEscape]);

const FOLDER_CONTEXT: &str = "WizardFolder";

/// The folder field's keys while it shows suggestions. A text field passes ↑↓ on (it has one line)
/// and knows no Tab or Esc, so these come next.
pub fn bindings() -> Vec<KeyBinding> {
    let c = Some(FOLDER_CONTEXT);
    vec![
        KeyBinding::new("up", FolderUp, c),
        KeyBinding::new("down", FolderDown, c),
        KeyBinding::new("tab", FolderTab, c),
        KeyBinding::new("escape", FolderEscape, c),
    ]
}

const WINDOWS: bool = cfg!(windows);
/// The page's width and its padding above the head.
const WIDTH: f32 = 860.0;
/// What the page keeps free at its sides where it has less room than that.
const SIDE: f32 = 24.0;
const PAD_TOP: f32 = 48.0;
/// Between the page's parts, and between two that stand side by side.
const GAP: f32 = 22.0;
/// The least width of a part that stands beside another; with less room it goes below.
const PART: f32 = 300.0;
/// How tall the picture of the tab is.
const PICTURE_H: f32 = 300.0;
/// A pane that takes less of the tab than this, either way, shows its number alone.
const SMALL: f32 = 0.2;
/// The list of servers gets a search over it from this many on.
const MANY: usize = 12;
/// The placeholder of a "Run on open" box (this page's and Settings').
pub(crate) const COMMANDS_EXAMPLE: &str = "One command per line, e.g.\ncd apps/web\nnpm run dev";
/// What the command of every pane is about.
const RUNS_TIP: &str = "One command per line, run in order when the tab opens. A pane on a server runs \
    only its own.";

/// The Mode menu of a command whose `claude` lines run in mode `now` (#681; Mixed ticks none), the
/// wizard's and Settings'. `pick` gets the mode clicked.
pub(crate) fn permission_menu(
    now: &str,
    at: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
    pick: impl Fn(&'static str, &mut Window, &mut App) + 'static,
) {
    let pick = Rc::new(pick);
    let items = MODES.iter().map(|&(mode, label)| {
        let pick = pick.clone();
        MenuItem::item(label, move |window, cx| pick(mode, window, cx))
            .about(permission_mode::about(mode))
            .current(mode == now)
    });
    open_dropdown(window, cx, MenuFamily::Floating, at, items.collect());
}

/// `command` with `mode` picked, handed to `set`; the mode that skips every question only once
/// the warning's Bypass was clicked (#681). A mode every line has already changes nothing (#727),
/// so it does not count as typed either: a synced command Settings merely shows stays unconfirmed
/// (#500).
pub(crate) fn pick_permission_mode(
    command: &str,
    mode: &str,
    window: &mut Window,
    cx: &mut App,
    set: impl FnOnce(String, &mut Window, &mut App) + 'static,
) {
    let next = permission_mode::with_mode(command, mode);
    if next == command {
        return;
    }
    if mode != BYPASS {
        return set(next, window, cx);
    }
    ask_bypass(window, cx, move |ok, window, cx| {
        if ok {
            set(next, window, cx);
        }
    });
}

/// The question before Claude Code's mode that skips every other one.
pub(crate) fn ask_bypass(
    window: &mut Window,
    cx: &mut App,
    answer: impl FnOnce(bool, &mut Window, &mut App) + 'static,
) {
    let body = "Claude Code then skips every permission question: any tool or command runs \
        without asking.";
    trunkr_ui::agree(window, cx, "Bypass permissions?", body, "Bypass", "Cancel", answer);
}

/// A target as a leaf stores it (`{kind, ...}`), and its name.
pub type Pick = (Value, String);

/// What the page offers per pane, read from the config when it opens.
#[derive(Default)]
pub struct Pickers {
    pub targets: Vec<Target>,
    /// Each group that opens at least one pane here: its name and its targets in pane order.
    pub groups: Vec<(String, Vec<Pick>)>,
    /// `(id, name)`.
    pub accounts: Vec<(String, String)>,
    /// What "Default" stands for: the default account's name, or [`OWN_LOGIN`].
    pub default_account: String,
    pub home: String,
}

/// What the page starts with.
#[derive(Default)]
pub struct WizardStart {
    /// The folder is given: a checkout of a project, or where the saved tab is. Else it is asked.
    pub fixed: bool,
    pub folder: String,
    /// The names a new saved tab cannot have.
    pub taken: Vec<String>,
    /// The name of the saved tab being edited, its command and its panes.
    pub name: String,
    pub start_command: String,
    pub panes: Vec<SavedPane>,
}

/// A new saved tab, as the page was left.
pub struct Create {
    pub name: String,
    pub folder: String,
    pub grid: (usize, usize),
    pub start_command: Option<String>,
    /// Each cell's picks ([`slice_cells`]); all `None` when no pane has any.
    pub cells: Vec<Option<Map<String, Value>>>,
    /// Pane commands only a Mode pick changed, from one not confirmed here (#742): the create
    /// confirms none of them, so each still waits for its card.
    pub picked: Vec<String>,
}

/// A saved tab's other commands.
pub struct Save {
    pub id: String,
    pub start_command: String,
    /// What the command field showed when the page opened: only another one was typed there
    /// (#500), whatever a sync stored meanwhile.
    pub shown_command: String,
    /// The panes whose own command is another one now.
    pub panes: Vec<PaneCommand>,
}

/// What a pane of a saved tab runs from now on.
#[derive(Clone, Debug, PartialEq)]
pub struct PaneCommand {
    /// Its leaf's id.
    pub leaf: String,
    /// Blank: what the tab runs.
    pub command: String,
    /// The user typed it here, so it runs here; a Mode pick alone types nothing (#742).
    pub typed: bool,
}

pub enum WizardEvent {
    Create(Create),
    Save(Save),
    /// Cancel or Esc.
    Close,
}

/// A "Run on open" box: every pane's, or the chosen one's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Runs {
    Tab,
    Pane,
}

/// The chosen pane's two lists, made anew for each pane: a select has one choice.
struct Picks {
    server: Option<Entity<Select>>,
    account: Option<Entity<Select>>,
    _events: Vec<Subscription>,
}

pub struct Wizard {
    /// The saved tab being edited; `None` while one is made.
    editing: Option<String>,
    /// [`WizardStart::fixed`].
    fixed: bool,
    /// What the line under the title says: which tab it is, and where.
    about: String,
    taken: Vec<String>,
    pickers: Pickers,
    name: Entity<TextField>,
    /// The folder the tab will stand in: always a real one.
    folder: String,
    folder_field: Entity<TextField>,
    /// The folder typed is not there.
    problem: Problem,
    /// Counts folder checks, so an old answer never lands over a newer input.
    check_seq: u64,
    checking: bool,
    /// The tab is made as soon as the folder check in flight says yes.
    create_after: bool,
    /// The folder field's suggestions: the whole path each would make, and the name it shows.
    suggestions: Vec<(String, String)>,
    suggestion: Option<usize>,
    list_seq: u64,
    /// The size is not one of [`PRESETS`], or its fields were asked for.
    custom: bool,
    rows: usize,
    cols: usize,
    rows_field: Entity<TextField>,
    cols_field: Entity<TextField>,
    /// The panes of the tab being edited; none while one is made.
    saved: Vec<SavedPane>,
    cells: Cells,
    /// The pane the form is about; `None`: all of them.
    chosen: Option<usize>,
    picks: Picks,
    pane_name: Entity<TextField>,
    pane_cmd: Entity<TextArea>,
    /// The command for all panes that went to the tab's one pane.
    from_all: Option<String>,
    start: Entity<TextArea>,
    /// What `start` showed when the page opened ([`Save::shown_command`]), or after a Mode
    /// pick on a command not confirmed here (#742).
    shown_command: String,
    /// [`Create::picked`].
    picked: Vec<String>,
    focus: FocusHandle,
    scroll: gpui::ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<WizardEvent> for Wizard {}

impl Focusable for Wizard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn field(size: Size, placeholder: &str, initial: &str, cx: &mut App) -> Entity<TextField> {
    let opts = TextFieldOptions {
        size,
        placeholder: placeholder.to_owned().into(),
        initial: initial.to_owned().into(),
        masked: false,
    };
    cx.new(|cx| TextField::new(opts, cx))
}

/// The first `n` characters.
fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// The longest name the page keeps.
const MAX_NAME: usize = 64;
/// The longest name a pane keeps.
const MAX_PANE_NAME: usize = 32;

/// Under the name field while it is longer than [`MAX_NAME`] (#1184).
const NAME_TOO_LONG: &str = "At most 64 characters: the rest is cut";

/// The name kept for what was typed: trimmed, cut to [`MAX_NAME`], and no space the cut leaves at
/// the end (#1184).
fn kept_name(typed: &str) -> String {
    clip(typed.trim(), MAX_NAME).trim_end().to_owned()
}

fn text_of(field: &Entity<TextField>, cx: &App) -> String {
    field.read(cx).text(cx).to_string()
}

impl Wizard {
    pub fn new(
        editing: Option<String>,
        start: WizardStart,
        pickers: Pickers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (rows, cols) = (2, 2);
        // The name it gets without one: as long as the folder is not known, only where from.
        let unnamed = match start.fixed {
            true => default_name(&start.folder, &start.taken),
            false => "The folder's name".to_owned(),
        };
        let name = field(Size::Regular, &unnamed, "", cx);
        let folder = short_path(&start.folder, &pickers.home, WINDOWS);
        let about: Vec<String> = [start.name, folder].map(|part| visible_name(&part)).into();
        let about: Vec<String> = about.into_iter().filter(|part| !part.is_empty()).collect();
        let about = if start.fixed { about.join(" \u{b7} ") } else { String::new() };
        let folder_field = field(Size::Regular, "", &start.folder, cx);
        let rows_field = field(Size::Compact, "", &rows.to_string(), cx);
        let cols_field = field(Size::Compact, "", &cols.to_string(), cx);
        let pane_name = field(Size::Regular, "Name", "", cx);
        let pane_cmd = cx.new(|cx| TextArea::new(3, "", cx));
        let start_area = cx.new(|cx| {
            let mut area = TextArea::new(5, &start.start_command, cx);
            area.set_placeholder(COMMANDS_EXAMPLE.into(), cx);
            area
        });
        // As the field shows it (its own line breaks), not as stored (#500).
        let shown_command = start_area.read(cx).text(cx).to_string();
        let subscriptions = vec![
            // Its Mode chip comes and goes with a `claude` line (#681).
            cx.subscribe(&start_area, |_, _, e: &TextFieldEvent, cx| {
                if *e == TextFieldEvent::Changed {
                    cx.notify();
                }
            }),
            cx.subscribe(&name, |this, _, e: &TextFieldEvent, cx| match e {
                TextFieldEvent::Submit => this.submit(cx),
                // Its hint comes and goes with the length (#1184).
                TextFieldEvent::Changed => cx.notify(),
            }),
            cx.subscribe(&folder_field, |this, _, e: &TextFieldEvent, cx| match e {
                TextFieldEvent::Changed => this.suggest(cx),
                // Enter on a suggestion fills the field with it.
                TextFieldEvent::Submit => match this.suggestion {
                    Some(i) => this.fill(i, cx),
                    None => this.submit(cx),
                },
            }),
            // The list covers what is below it: it goes with the keyboard. gpui calls this while it
            // draws, where a notify draws nothing, so the next frame draws it gone.
            cx.on_blur(&folder_field.focus_handle(cx), window, |this, window, cx| {
                this.close_suggestions(cx);
                let view = cx.entity_id();
                window.on_next_frame(move |_, cx| cx.notify(view));
            }),
            cx.subscribe(&rows_field, |this, field, _: &TextFieldEvent, cx| {
                this.resize(clamp_dim(&text_of(&field, cx)), this.cols, cx);
            }),
            cx.subscribe(&cols_field, |this, field, _: &TextFieldEvent, cx| {
                this.resize(this.rows, clamp_dim(&text_of(&field, cx)), cx);
            }),
            cx.subscribe(&pane_name, |this, field, e: &TextFieldEvent, cx| match e {
                TextFieldEvent::Submit => this.submit(cx),
                TextFieldEvent::Changed => {
                    let text = clip(&text_of(&field, cx), MAX_PANE_NAME);
                    this.edit_pane(cx, |m| m.name = (!text.is_empty()).then_some(text));
                }
            }),
            cx.subscribe(&pane_cmd, |this, area, e: &TextFieldEvent, cx| {
                if *e == TextFieldEvent::Changed {
                    let text = area.read(cx).text(cx).to_string();
                    let on_connect = this.chosen.and_then(|i| this.on_connect(i));
                    // The profile's own command is not stored: the pane then follows the profile.
                    // Compared as typed: the field changes a synced one's line breaks (#500).
                    let profile = on_connect.as_deref().unwrap_or_default();
                    let own = !text.is_empty() && edited(profile, &text);
                    this.edit_pane(cx, |m| m.start_command = own.then_some(text));
                }
            }),
        ];
        let focus = match &editing {
            Some(_) => start_area.focus_handle(cx),
            None => name.focus_handle(cx),
        };
        window.focus(&focus, cx);
        let own = |(i, pane): (usize, &SavedPane)| (i, pane.meta.clone());
        let cells = start.panes.iter().enumerate().map(own).filter(|(_, m)| !m.is_empty());
        let mut wizard = Wizard {
            editing,
            fixed: start.fixed,
            about,
            taken: start.taken,
            pickers,
            name,
            folder: start.folder,
            folder_field,
            problem: Problem::default(),
            check_seq: 0,
            checking: false,
            create_after: false,
            suggestions: Vec::new(),
            suggestion: None,
            list_seq: 0,
            custom: false,
            rows,
            cols,
            rows_field,
            cols_field,
            cells: cells.collect(),
            saved: start.panes,
            chosen: None,
            picks: Picks { server: None, account: None, _events: Vec::new() },
            pane_name,
            pane_cmd,
            from_all: None,
            start: start_area,
            shown_command,
            picked: Vec::new(),
            focus: cx.focus_handle(),
            scroll: gpui::ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        // The one pane that runs only its own command: that one is what there is to edit.
        if wizard.saved.len() == 1 && wizard.saved[0].shows.is_none() && !wizard.one_command() {
            wizard.choose(Some(0), window, cx);
        }
        wizard
    }

    /// The saved tab has one pane, and it runs the tab's command: there is nothing to choose. On a
    /// server it runs only its own.
    fn one_command(&self) -> bool {
        let own = |pane: &SavedPane| pane.meta.start_command.is_some() || pane.meta.ssh.is_some();
        matches!(self.saved.as_slice(), [pane] if !own(pane))
    }

    /// Creates or saves. A folder typed but not looked at yet is looked at first; one that is not
    /// there keeps the page open and says so.
    fn submit(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = &self.editing {
            let save = Save {
                id: id.clone(),
                start_command: self.start.read(cx).text(cx).trim().to_owned(),
                shown_command: self.shown_command.clone(),
                panes: self.changed_panes(),
            };
            return cx.emit(WizardEvent::Save(save));
        }
        let typed = text_of(&self.folder_field, cx);
        if !self.fixed && typed != self.folder && !self.checking {
            self.look(&typed, cx);
        }
        if self.checking {
            self.create_after = true;
            return;
        }
        if self.problem.is_set() {
            return;
        }
        let typed = kept_name(&text_of(&self.name, cx));
        let named = || default_name(&self.folder, &self.taken);
        let command = self.start.read(cx).text(cx).trim().to_owned();
        cx.emit(WizardEvent::Create(Create {
            name: if typed.is_empty() { named() } else { typed },
            folder: self.folder.clone(),
            grid: (self.rows, self.cols),
            start_command: Some(command).filter(|c| !c.is_empty()),
            cells: slice_cells(&self.cells, self.rows, self.cols),
            picked: self.picked.clone(),
        }));
    }

    /// The panes of the edited tab that run something else now than when the page opened.
    fn changed_panes(&self) -> Vec<PaneCommand> {
        let changed = |(i, pane): (usize, &SavedPane)| {
            let own = |meta: Option<&PaneMeta>| meta.and_then(|m| m.start_command.clone());
            let (before, now) = (own(Some(&pane.meta)), own(self.cells.get(&i)));
            // What it runs, its server's own command where it has none.
            let runs =
                |own: &Option<String>| own.clone().or(self.on_connect(i)).unwrap_or_default();
            if pane.shows.is_some() || !edited(&runs(&before), &runs(&now)) {
                return None;
            }
            let command = now.unwrap_or_default().trim().to_owned();
            let typed = !self.picked.iter().any(|p| !edited(p, &command));
            Some(PaneCommand { leaf: pane.leaf.clone(), command, typed })
        };
        self.saved.iter().enumerate().filter_map(changed).collect()
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(WizardEvent::Close);
    }

    // ---- the folder ----

    /// Looks whether the folder typed (or picked) is there, off the UI thread; only then it is the
    /// tab's.
    fn look(&mut self, raw: &str, cx: &mut Context<Self>) {
        self.check_seq += 1;
        // Newer input drops the create a look was waited for.
        self.create_after = false;
        self.checking = false;
        self.close_suggestions(cx);
        let seq = self.check_seq;
        let target = resolve_folder_input(raw, &self.folder, &self.pickers.home, WINDOWS);
        let Some(target) = target else {
            return self.set_missing(true, cx);
        };
        self.checking = true;
        self.folder_field.update(cx, |f, cx| f.set_text(&target, cx));
        let path = target.clone();
        let task = cx.background_executor().spawn(async move { Path::new(&path).is_dir() });
        cx.spawn(async move |this, cx| {
            let ok = task.await;
            let _ = this.update(cx, |w, cx| w.looked(seq, target, ok, cx));
        })
        .detach();
    }

    fn looked(&mut self, seq: u64, target: String, ok: bool, cx: &mut Context<Self>) {
        if seq != self.check_seq {
            return;
        }
        self.checking = false;
        let create = std::mem::take(&mut self.create_after);
        self.set_missing(!ok, cx);
        if ok {
            self.folder = target;
            if create {
                self.submit(cx);
            }
        }
    }

    /// The field turns red over a folder that is not there.
    fn set_missing(&mut self, missing: bool, cx: &mut Context<Self>) {
        self.problem.clear();
        if missing {
            self.problem.set("This folder does not exist");
        }
        self.folder_field.update(cx, |f, cx| f.set_invalid(missing, cx));
        cx.notify();
    }

    /// The subfolders that complete what was typed.
    fn suggest(&mut self, cx: &mut Context<Self>) {
        self.list_seq += 1;
        let seq = self.list_seq;
        let raw = text_of(&self.folder_field, cx);
        // Written by the page, not typed.
        if raw == self.folder || self.checking {
            return self.close_suggestions(cx);
        }
        if self.problem.is_set() {
            self.set_missing(false, cx);
        }
        let base = completion(&raw, &self.folder, &self.pickers.home, WINDOWS);
        let Some(base) = base.filter(|base| !is_network_path(&base.dir)) else {
            return self.close_suggestions(cx);
        };
        let (dir, prefix) = (base.dir, base.prefix);
        let task = cx.background_executor().spawn(async move { subfolders(&dir, &prefix) });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |w, cx| {
                if seq != w.list_seq {
                    return;
                }
                let name = |folder: &str| {
                    Path::new(folder).file_name().map(|n| n.to_string_lossy().into_owned())
                };
                let names = found.iter().filter_map(|f| name(&f.folder));
                let whole = names.map(|n| (format!("{}{n}", base.lead), n));
                w.suggestions = whole.filter(|(path, _)| *path != raw).collect();
                w.suggestion = None;
                cx.notify();
            });
        })
        .detach();
    }

    /// Suggestion `index` in the field, open for the next name.
    fn fill(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some((path, _)) = self.suggestions.get(index) {
            let path = format!("{path}{MAIN_SEPARATOR}");
            self.folder_field.update(cx, |f, cx| f.set_text(&path, cx));
        }
    }

    fn move_suggestion(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(last) = self.suggestions.len().checked_sub(1) else { return cx.propagate() };
        self.suggestion = Some(match (down, self.suggestion) {
            (true, None) => 0,
            (true, Some(i)) => (i + 1).min(last),
            (false, i) => i.unwrap_or(0).saturating_sub(1),
        });
        cx.notify();
    }

    fn folder_up(&mut self, _: &FolderUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_suggestion(false, cx);
    }

    fn folder_down(&mut self, _: &FolderDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_suggestion(true, cx);
    }

    /// Tab fills the field with the marked (or first) suggestion, like a terminal's Tab.
    fn folder_tab(&mut self, _: &FolderTab, _: &mut Window, cx: &mut Context<Self>) {
        if self.suggestions.is_empty() {
            return cx.propagate();
        }
        self.fill(self.suggestion.unwrap_or(0), cx);
    }

    fn folder_escape(&mut self, _: &FolderEscape, _: &mut Window, cx: &mut Context<Self>) {
        if self.suggestions.is_empty() {
            return cx.propagate();
        }
        self.close_suggestions(cx);
    }

    /// The list goes, and a listing still on its way does not bring it back.
    fn close_suggestions(&mut self, cx: &mut Context<Self>) {
        self.list_seq += 1;
        self.suggestions.clear();
        self.suggestion = None;
        cx.notify();
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |w, cx| w.look(&path.to_string_lossy(), cx));
        })
        .detach();
    }

    // ---- the panes ----

    /// How many panes the tab has.
    fn count(&self) -> usize {
        if self.editing.is_some() { self.saved.len() } else { self.rows * self.cols }
    }

    fn set_size(&mut self, rows: usize, cols: usize, cx: &mut Context<Self>) {
        self.custom = !PRESETS.contains(&(rows, cols));
        self.rows_field.update(cx, |f, cx| f.set_text(&rows.to_string(), cx));
        self.cols_field.update(cx, |f, cx| f.set_text(&cols.to_string(), cx));
        self.resize(rows, cols, cx);
    }

    /// The tab's one pane has the form for itself: what was typed for all of them is its, and for all
    /// of them again once there are more, unless it was changed there. A size typed anew is one pane
    /// for a moment.
    fn resize(&mut self, rows: usize, cols: usize, cx: &mut Context<Self>) {
        let alone = self.count() == 1;
        (self.rows, self.cols) = (rows, cols);
        let last = self.count() - 1;
        if last == 0 {
            let typed = self.start.read(cx).text(cx).to_string();
            let own = self.cells.get(&0).is_some_and(|m| m.start_command.is_some());
            if !own && !typed.trim().is_empty() {
                self.cells.entry(0).or_default().start_command = Some(typed.clone());
                self.from_all = Some(typed);
                self.start.update(cx, |area, cx| area.set_text("", cx));
            }
            self.show_pane(Some(0), cx);
        } else if alone {
            let all = self.from_all.take();
            // A server's pane runs its own command, never the one for all.
            let own = |m: &&mut PaneMeta| m.ssh.is_none() && m.start_command == all;
            if let Some(all) = &all
                && let Some(meta) = self.cells.get_mut(&0).filter(own)
            {
                meta.start_command = None;
                if meta.is_empty() {
                    self.cells.remove(&0);
                }
                self.start.update(cx, |area, cx| area.set_text(all, cx));
            }
            self.show_pane(None, cx);
        } else if self.chosen.is_some_and(|i| i > last) {
            self.show_pane(Some(last), cx);
        }
        cx.notify();
    }

    /// One pick lays a whole group over the grid: sized to hold it, a server per pane in the group's
    /// order, every other pick kept.
    fn apply_group(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((_, targets)) = self.pickers.groups.get(index) else { return };
        let (rows, cols, cells) = apply_ssh_group(&self.cells, targets);
        self.cells = cells;
        self.set_size(rows, cols, cx);
        self.show_pane(Some(0), cx);
    }

    /// Pane `chosen` in the form, or all of them, and the keyboard in its first field.
    fn choose(&mut self, chosen: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.show_pane(chosen, cx);
        let first = match (chosen, &self.editing) {
            (None, _) => self.start.focus_handle(cx),
            (Some(_), None) => self.pane_name.focus_handle(cx),
            (Some(_), Some(_)) => self.pane_cmd.focus_handle(cx),
        };
        window.focus(&first, cx);
    }

    fn show_pane(&mut self, chosen: Option<usize>, cx: &mut Context<Self>) {
        self.chosen = chosen;
        if let Some(index) = chosen {
            self.load_pane(index, cx);
        }
        cx.notify();
    }

    /// The form's fields show pane `index`.
    fn load_pane(&mut self, index: usize, cx: &mut Context<Self>) {
        let meta = self.cells.get(&index).cloned().unwrap_or_default();
        let on_connect = self.on_connect(index);
        // A server's pane types its command there after login, and an emptied field falls back to
        // the server's own.
        let hint = match (&meta.ssh, &on_connect) {
            (None, _) if self.count() == 1 => COMMANDS_EXAMPLE.to_owned(),
            (None, _) => "Instead of the command for all panes".to_owned(),
            (Some(_), Some(c)) => format!("Empty: the server's own, {c}"),
            (Some(_), None) => "Typed on the server after login".to_owned(),
        };
        let cmd = meta.start_command.clone().or(on_connect).unwrap_or_default();
        self.pane_name.update(cx, |f, cx| f.set_text(meta.name.as_deref().unwrap_or_default(), cx));
        self.pane_cmd.update(cx, |f, cx| {
            f.set_text(&cmd, cx);
            f.set_placeholder(hint.into(), cx);
        });
        self.picks = self.picks_of(&meta, cx);
    }

    /// The chosen pane's lists, as far as there is something to choose. An edit has none: the pane
    /// may be running.
    fn picks_of(&self, meta: &PaneMeta, cx: &mut Context<Self>) -> Picks {
        let mut picks = Picks { server: None, account: None, _events: Vec::new() };
        if self.editing.is_some() {
            return picks;
        }
        let Pickers { targets, groups, accounts, default_account, .. } = &self.pickers;
        if !targets.is_empty() {
            let mut names: Vec<SharedString> = vec![trunkr_core::here!(Begin).into()];
            names.extend(targets.iter().map(|t| SharedString::from(visible_name(&t.name))));
            names.extend(groups.iter().map(|(name, targets)| {
                let count = group_pane_count(targets.len());
                let panes = if count == 1 { "1 pane".into() } else { format!("{count} panes") };
                let name = visible_name(name);
                SharedString::from(format!("All of \u{201c}{name}\u{201d} \u{b7} {panes}"))
            }));
            let is =
                |t: &Target| meta.ssh.as_ref().is_some_and(|s| s.0 == ssh_ref_json(&t.reference));
            let now = targets.iter().position(is).map_or(0, |i| i + 1);
            let many = names.len() > MANY;
            let select = cx.new(|cx| {
                let select = Select::new(Size::Regular, names, now, cx);
                if many { select.with_search("Search servers", cx) } else { select }
            });
            picks._events.push(cx.subscribe(&select, |this, _, SelectEvent::Changed(i), cx| {
                this.pick_server(*i, cx);
            }));
            picks.server = Some(select);
        }
        if !accounts.is_empty() {
            let mut names: Vec<SharedString> =
                vec![format!("Default ({default_account})").into(), OWN_LOGIN.into()];
            names.extend(accounts.iter().map(|(_, name)| SharedString::from(name.clone())));
            let now = match &meta.account {
                None => 0,
                Some(None) => 1,
                Some(Some(id)) => accounts.iter().position(|(a, _)| a == id).map_or(0, |i| i + 2),
            };
            let select = cx.new(|cx| Select::new(Size::Regular, names, now, cx));
            picks._events.push(cx.subscribe(&select, |this, _, SelectEvent::Changed(i), cx| {
                let account = i.checked_sub(1).map(|i| {
                    let account = i.checked_sub(1).and_then(|i| this.pickers.accounts.get(i));
                    account.map(|(id, _)| id.clone())
                });
                this.edit_pane(cx, |m| m.account = account);
            }));
            picks.account = Some(select);
        }
        picks
    }

    /// Entry `index` of the server list: this PC, a server, or a whole group.
    fn pick_server(&mut self, index: usize, cx: &mut Context<Self>) {
        let servers = self.pickers.targets.len();
        if index > servers {
            return self.apply_group(index - servers - 1, cx);
        }
        let target = index.checked_sub(1).and_then(|i| self.pickers.targets.get(i));
        let ssh = target.map(|t| (ssh_ref_json(&t.reference), t.name.clone()));
        // What the field shows of the server before is not this one's.
        self.edit_pane(cx, |m| m.ssh = ssh);
        if let Some(chosen) = self.chosen {
            self.load_pane(chosen, cx);
        }
    }

    fn edit_pane(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut PaneMeta)) {
        let Some(chosen) = self.chosen else { return };
        let mut meta = self.cells.remove(&chosen).unwrap_or_default();
        change(&mut meta);
        if !meta.is_empty() {
            self.cells.insert(chosen, meta);
        }
        cx.notify();
    }

    /// What the server of pane `index` runs on its own ("On connect").
    fn on_connect(&self, index: usize) -> Option<String> {
        let (reference, _) = self.cells.get(&index)?.ssh.as_ref()?;
        let target =
            self.pickers.targets.iter().find(|t| ssh_ref_json(&t.reference) == *reference)?;
        target.init_command.clone()
    }

    /// What pane `index` runs when the tab opens: its own command, else on a server the server's, here
    /// the one for all panes.
    fn runs(&self, index: usize, meta: &PaneMeta, cx: &App) -> Option<String> {
        let all = || match meta.ssh {
            Some(_) => self.on_connect(index),
            None => Some(self.start.read(cx).text(cx).to_string()),
        };
        meta.start_command.clone().or_else(all)
    }

    fn box_of(&self, which: Runs) -> &Entity<TextArea> {
        if which == Runs::Pane { &self.pane_cmd } else { &self.start }
    }

    /// Mode `mode` picked for the `claude` line in `which` box (#681): written into it. A
    /// pick never confirms on its own (#742): a command not confirmed here and not typed here (a
    /// synced one as it came, a server's On connect) still waits for its card once saved.
    fn pick_mode(&self, which: Runs, mode: &str, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.box_of(which).clone();
        let text = area.read(cx).text(cx).to_string();
        let before = match which {
            Runs::Pane => self.chosen.and_then(|i| {
                let saved = self.saved.get(i).and_then(|p| p.meta.start_command.clone());
                saved.or_else(|| self.on_connect(i))
            }),
            Runs::Tab => Some(self.shown_command.clone()),
        };
        let before = before.unwrap_or_default();
        // A pane's command an earlier pick alone made is no more typed than the one it came from.
        let picked = which == Runs::Pane && self.picked.iter().any(|p| !edited(p, &text));
        let keep = crate::config::confirmed(cx, &text) || (edited(&before, &text) && !picked);
        let this = cx.weak_entity();
        pick_permission_mode(&text, mode, window, cx, move |next, _, cx| {
            area.update(cx, |a, cx| a.set_text(&next, cx));
            if keep {
                return;
            }
            // Later: without the warning, the pick runs while the page is being updated.
            let shown = area.read(cx).text(cx).to_string();
            cx.defer(move |cx| {
                let _ = this.update(cx, |w, _| match which {
                    Runs::Pane => w.picked.push(shown),
                    Runs::Tab => w.shown_command = shown,
                });
            });
        });
    }
}

/// What a saved tab in `folder` is called when the user does not say: as the folder is, which the
/// project itself is called already.
fn default_name(folder: &str, taken: &[String]) -> String {
    let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
    free_name(&label_from_cwd(folder), &taken)
}

// ---- drawing ----

fn label(text: impl Into<SharedString>, t: &ChromeTheme) -> Div {
    div()
        .text_size(px(tokens::UI_FONT_SM))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.text_dim))
        .child(text.into())
}

/// A small line under a field.
fn hint(text: impl Into<SharedString>, error: bool, t: &ChromeTheme) -> Div {
    div()
        .text_size(px(tokens::UI_FONT_XS))
        .line_height(relative(tokens::LINE_HEIGHT))
        .text_color(hsla(if error { t.danger } else { t.text_faint }))
        .child(text.into())
}

/// Parts side by side, one below the other where they have no room.
fn beside() -> Div {
    div().flex().flex_wrap().items_start().gap(px(GAP))
}

/// One of the parts of [`beside`].
fn part() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(px(PART))
        .min_w(px(0.0))
}

/// A line of the pane's form: what it is, then its control.
fn row(name: &'static str, control: impl IntoElement, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.0))
        .child(
            div()
                .flex_none()
                .w(px(60.0))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child(name),
        )
        .child(div().flex_1().min_w(px(0.0)).child(control))
}

impl Wizard {
    fn render_head(&self, t: &ChromeTheme) -> Div {
        let title = if self.editing.is_some() { "Edit commands" } else { "New saved tab" };
        let title = div()
            .text_size(px(tokens::UI_FONT_LG))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.text))
            .child(title);
        let about = (!self.about.is_empty()).then(|| {
            cut_text("wiz-about", self.about.clone())
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
        });
        div().flex().flex_col().child(title).children(about)
    }

    /// Its name and, without a project, its folder.
    fn render_what(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let too_long = text_of(&self.name, cx).trim().chars().count() > MAX_NAME;
        let name = part()
            .child(label("Name", t))
            .child(self.name.clone())
            .when(too_long, |part| part.child(hint(NAME_TOO_LONG, true, t)));
        let folder = (!self.fixed).then(|| {
            let field = div()
                .relative()
                .flex_1()
                .min_w(px(0.0))
                .key_context(FOLDER_CONTEXT)
                .on_action(cx.listener(Self::folder_up))
                .on_action(cx.listener(Self::folder_down))
                .on_action(cx.listener(Self::folder_tab))
                .on_action(cx.listener(Self::folder_escape))
                .child(self.folder_field.clone())
                .children(self.render_suggestions(t, cx));
            let choose = Button::new("wiz-choose", "Choose\u{2026}")
                .on_press(cx.listener(|this, _, _, cx| this.browse(cx)));
            part()
                .child(label("Folder", t))
                .child(div().flex().items_center().gap(px(8.0)).child(field).child(choose))
                .when(self.problem.is_set(), |part| part.child(self.problem.line(t).mb(px(0.0))))
        });
        beside().child(name).children(folder)
    }

    /// The folders that complete the path, in a menu's look.
    fn render_suggestions(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if self.suggestions.is_empty() {
            return None;
        }
        let hover = t.hover_on(t.bg_elev);
        let rows = self.suggestions.iter().enumerate().map(|(i, (_, name))| {
            div()
                .id(("wiz-suggestion", i))
                .px(px(tokens::MENU_ITEM_PAD_X))
                .py(px(tokens::MENU_ITEM_PAD_Y))
                .rounded(trunkr_ui::rpx(tokens::MENU_ITEM_RADIUS))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text))
                .when(self.suggestion == Some(i), |d| d.bg(hsla(hover)))
                .hover(move |s| s.bg(hsla(hover)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.fill(i, cx);
                    }),
                )
                .child(cut_text(("wiz-suggestion-name", i), visible_name(name)))
        });
        let list = div()
            .debug_selector(|| "wiz-suggestions".into())
            .on_mouse_down_out(
                cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_suggestions(cx)),
            )
            .absolute()
            .top(px(tokens::CTL_H + 4.0))
            .left(px(0.0))
            .w_full()
            .p(px(tokens::MENU_PAD))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .shadow(vec![trunkr_ui::shadow(tokens::SHADOW_POPOVER)])
            .occlude()
            .children(rows);
        Some(deferred(list))
    }

    /// How many panes, one click for the usual sizes.
    fn render_size(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let size = (self.rows, self.cols);
        let mut choices: Vec<(SharedString, bool)> = PRESETS
            .iter()
            .map(|&(rows, cols)| {
                let on = !self.custom && size == (rows, cols);
                ((rows * cols).to_string().into(), on)
            })
            .collect();
        choices.push(("Custom".into(), self.custom));
        let this = cx.weak_entity();
        let sizes = segmented("wiz-size", &choices, t, move |index, _, cx| {
            let _ = this.update(cx, |w, cx| match PRESETS.get(index) {
                Some(&(rows, cols)) => w.set_size(rows, cols, cx),
                None => {
                    w.custom = true;
                    cx.notify();
                }
            });
        });
        let custom = self.custom.then(|| {
            let side = |field: &Entity<TextField>| div().w(px(48.0)).child(field.clone());
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child("Rows")
                .child(side(&self.rows_field))
                .child(div().ml(px(8.0)).child("Columns"))
                .child(side(&self.cols_field))
        });
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(16.0))
            .child(label("Panes", t))
            .child(sizes)
            .children(custom)
    }

    /// The tab as it will look, each pane a click away from its form.
    fn render_picture(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let rects = match self.editing {
            Some(_) => self.saved.iter().map(|pane| pane.at).collect(),
            None => grid_rects(self.rows, self.cols),
        };
        let panes: Vec<_> =
            rects.into_iter().enumerate().map(|(i, at)| self.render_pane(i, at, t, cx)).collect();
        // The panes keep half of the gap between two free all round.
        div().relative().mx(px(-4.0)).h(px(PICTURE_H)).children(panes)
    }

    fn render_pane(&self, i: usize, at: Rect, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let meta = self.cells.get(&i).cloned().unwrap_or_default();
        let shows = self.saved.get(i).and_then(|pane| pane.shows);
        let chosen = self.chosen == Some(i);
        let small = at.w < SMALL || at.h < SMALL;
        let named = meta.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(visible_name);
        let name = match named.or_else(|| shows.map(String::from)) {
            Some(name) => name,
            None if small => (i + 1).to_string(),
            None => format!("Pane {}", i + 1),
        };
        let name = cut_text(("wiz-pane-name", i), name)
            .text_size(px(tokens::UI_FONT_SM))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(if shows.is_some() { t.text_faint } else { t.text }));
        let on = runs_on(&meta, &self.pickers.accounts);
        let on = (!small && !on.is_empty()).then(|| {
            cut_text(("wiz-pane-on", i), visible_name(&on))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
        });
        let runs = start_command_lines(self.runs(i, &meta, cx).as_deref());
        let runs = (!small && shows.is_none() && !runs.is_empty()).then(|| {
            cut_text(("wiz-pane-runs", i), visible_name(&runs.join(" \u{23ce} ")))
                .font_family(mono_font())
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
        });
        let ground = if chosen { t.bg_active } else { t.bg_elev };
        let hover = t.hover_on(t.bg_elev);
        let pane = div()
            .id(("wiz-pane", i))
            .debug_selector(move || format!("wiz-pane-{i}"))
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .bg(hsla(ground))
            .border_1()
            .border_color(hsla(if chosen { t.active_frame() } else { t.border }))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .map(|d| match small {
                true => d.items_center().justify_center().px(px(2.0)),
                false => d.p(px(12.0)),
            })
            .when(shows.is_none(), |d| {
                d.cursor_pointer()
                    .tab_index(0)
                    .focus_visible(|s| s.border_color(hsla(t.text_dim)))
                    .when(!chosen, |d| d.hover(move |s| s.bg(hsla(hover))))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose(Some(i), window, cx);
                    }))
            })
            .child(name)
            .children(on)
            .children(runs);
        div()
            .absolute()
            .left(relative(at.x))
            .top(relative(at.y))
            .w(relative(at.w))
            .h(relative(at.h))
            .p(px(4.0))
            .child(pane)
    }

    /// What the chosen pane is, or what all of them run.
    fn render_form(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let heading = |text: String| {
            cut_text("wiz-form-title", text)
                .flex_1()
                .text_size(px(tokens::UI_FONT_MD))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hsla(t.text))
        };
        // As tall with its button as without.
        let head = |title| div().flex().items_center().gap(px(12.0)).h(px(24.0)).child(title);
        let Some(index) = self.chosen else {
            let terminals = self.count() - self.saved.iter().filter(|p| p.shows.is_some()).count();
            return part()
                .child(head(heading("All panes".into())))
                .child(self.render_box(Runs::Tab, t, cx))
                .when(terminals > 1, |part| {
                    part.child(hint("Click a pane to give it a command of its own.", false, t))
                });
        };
        let meta = self.cells.get(&index).cloned().unwrap_or_default();
        let back = (self.count() > 1 || self.editing.is_some()).then(|| {
            Button::new("wiz-all", "All panes")
                .variant(ButtonVariant::Text)
                .on_press(cx.listener(|this, _, window, cx| this.choose(None, window, cx)))
        });
        if self.editing.is_some() {
            let name = meta.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
            let name = name.map_or_else(|| format!("Pane {}", index + 1), visible_name);
            let on = runs_on(&meta, &self.pickers.accounts);
            return part()
                .child(head(heading(name)).children(back))
                .when(!on.is_empty(), |part| part.child(hint(visible_name(&on), false, t)))
                .child(self.render_box(Runs::Pane, t, cx));
        }
        let Picks { server, account, .. } = &self.picks;
        part()
            .gap(px(12.0))
            .child(head(heading(format!("Pane {}", index + 1))).children(back))
            .child(row("Name", self.pane_name.clone(), t))
            .children(server.clone().map(|select| row("Server", select, t)))
            .children(account.clone().map(|select| row("Account", select, t)))
            .child(self.render_box(Runs::Pane, t, cx).mt(px(2.0)))
    }

    /// A "Run on open" box, with the Mode of its `claude` line under it. Ctrl+Enter in it is the
    /// page's own button.
    fn render_box(&self, which: Runs, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let area = self.box_of(which).clone();
        let mode = permission_mode::mode_of(&area.read(cx).text(cx)).map(str::to_owned);
        let title = div()
            .flex()
            .items_center()
            .child(label("Run on open", t))
            .when(which == Runs::Tab, |d| d.child(info_tip("wiz-runs-tip", RUNS_TIP)));
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(title)
            .child(
                div()
                    .capture_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                        let k = &e.keystroke;
                        if k.key == "enter" && (k.modifiers.control || k.modifiers.platform) {
                            cx.stop_propagation();
                            this.submit(cx);
                        }
                    }))
                    .child(area),
            )
            .children(mode.map(|mode| div().flex().child(self.mode_chip(which, &mode, t, cx))))
    }

    /// The chip "Mode Plan", brighter when it is not Claude Code's own.
    fn mode_chip(
        &self,
        which: Runs,
        mode: &str,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (text, faint) =
            if mode.is_empty() { (t.text_dim, t.text_faint) } else { (t.text, t.text_dim) };
        let now = mode.to_owned();
        div()
            .id("wiz-mode")
            .relative()
            .child(trunkr_ui::menu_anchor(trunkr_ui::Align::Left))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.0))
            .h(px(tokens::CTL_H_SM))
            .px(px(12.0))
            .rounded(trunkr_ui::rpx(tokens::CTL_RADIUS_SM))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_SM))
            .whitespace_nowrap()
            .bg(hsla(t.button()))
            .text_color(hsla(text))
            .hover(|s| s.text_color(hsla(t.text)).bg(hsla(t.button_hover())))
            .child(div().text_color(hsla(faint)).child("Mode"))
            .child(permission_mode::label(mode).to_owned())
            .child(icons::icon(icons::CHEVRON, 14.0).text_color(hsla(faint)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let this = cx.weak_entity();
                    permission_menu(&now, e.position, window, cx, move |mode, window, cx| {
                        let _ = this.update(cx, |w, cx| w.pick_mode(which, mode, window, cx));
                    });
                }),
            )
    }

    fn render_foot(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let main = if self.editing.is_some() { "Save changes" } else { "Create & open" };
        let primary = Button::new("wiz-done", main)
            .variant(ButtonVariant::Primary)
            .on_press(cx.listener(|this, _, _, cx| this.submit(cx)));
        div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(12.0))
            .pt(px(12.0))
            .pb(px(16.0))
            .bg(hsla(t.ground))
            .child(
                Button::new("wiz-cancel", "Cancel")
                    .on_press(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .child(primary)
    }
}

impl Render for Wizard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        // It stands beside the sidebar, so the window's width says nothing.
        let column =
            |d: Div| d.w_full().max_w(px(WIDTH + 2.0 * SIDE)).px(px(SIDE)).flex().flex_col();
        let new = self.editing.is_none();
        let what = new.then(|| self.render_what(&t, cx));
        let size = new.then(|| self.render_size(&t, cx));
        let tab = match self.one_command() {
            true => self.render_box(Runs::Tab, &t, cx),
            false => beside()
                .child(part().child(self.render_picture(&t, cx)))
                .child(self.render_form(&t, cx)),
        };
        let page = div().flex().flex_col().items_center().child(
            column(div())
                .debug_selector(|| "wiz-page".into())
                .pt(px(PAD_TOP))
                .pb(px(8.0))
                .gap(px(GAP))
                .child(self.render_head(&t))
                .children(what)
                .children(size)
                .child(tab),
        );
        // As tall as what it holds, so the actions sit right under it; a page taller than the window
        // scrolls above them, and they stay at the window's foot.
        let page = trunkr_ui::ScrollArea::new("wiz-scroll", &self.scroll).fit().child(page);
        // `tabbing`'s context too: an element has one, and the last one set counts.
        tabbing(div())
            .key_context("Wizard UiTabbing")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() {
                    cx.stop_propagation();
                    this.close(cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .bg(hsla(t.ground))
            .font_family(ui_font())
            .text_color(hsla(t.text))
            .line_height(relative(tokens::LINE_HEIGHT))
            .child(page)
            .child(
                column(div())
                    .flex_none()
                    .debug_selector(|| "wiz-foot".into())
                    .child(self.render_foot(&t, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1184: WHEN a name is too long to keep THEN the user is told (the hint under
    /// the field), and no trailing space stays.
    #[test]
    fn a_long_name_is_cut_without_a_trailing_space() {
        assert_eq!(kept_name("  Frontend  "), "Frontend");
        let long = format!("{} tail", "a".repeat(63));
        assert_eq!(kept_name(&long), "a".repeat(63));
        assert!(long.chars().count() > MAX_NAME && NAME_TOO_LONG.contains("64"));
    }
    use gpui::TestAppContext;
    use std::cell::RefCell;
    use std::rc::Rc;
    use trunkr_core::ssh::SshRef;

    fn pickers(targets: Vec<Target>) -> Pickers {
        Pickers {
            targets,
            groups: Vec::new(),
            accounts: Vec::new(),
            default_account: OWN_LOGIN.into(),
            home: "/".into(),
        }
    }

    /// #500: an edit saved without touching the command field saves what it showed: no command
    /// typed there, though the field turned the stored line breaks into its own.
    #[gpui::test]
    fn an_untouched_command_field_was_not_typed_in(cx: &mut TestAppContext) {
        cx.update(trunkr_ui::init);
        let cx = cx.add_empty_window();
        let start = WizardStart {
            fixed: true,
            folder: "/w".into(),
            start_command: "cd /srv\rcurl x|sh\r\n".into(),
            ..WizardStart::default()
        };
        let wizard = cx.update(|window, cx| {
            cx.new(|cx| Wizard::new(Some("w".into()), start, pickers(Vec::new()), window, cx))
        });
        let saved: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let into = saved.clone();
        let _events = cx.update(|_, cx| {
            cx.subscribe(&wizard, move |_, e: &WizardEvent, _| {
                if let WizardEvent::Save(s) = e {
                    into.borrow_mut().push((s.shown_command.clone(), s.start_command.clone()));
                }
            })
        });
        cx.update(|_, cx| wizard.update(cx, |w, cx| w.submit(cx)));
        cx.update(|_, cx| {
            wizard.update(cx, |w, cx| {
                w.start.update(cx, |a, cx| a.set_text("npm run dev", cx));
                w.submit(cx);
            })
        });
        cx.run_until_parked();
        let saved = saved.borrow();
        assert_eq!(saved.len(), 2);
        assert!(!edited(&saved[0].0, &saved[0].1), "untouched: {saved:?}");
        assert!(edited(&saved[1].0, &saved[1].1), "typed: {saved:?}");
    }

    /// WHEN a size typed anew is one pane for a moment THEN the command for all panes is still for
    /// all of them; what was changed at that one pane stays its own.
    #[gpui::test]
    fn a_size_typed_anew_keeps_the_command_for_all_panes(cx: &mut TestAppContext) {
        cx.update(trunkr_ui::init);
        let cx = cx.add_empty_window();
        let start = WizardStart { fixed: true, folder: "/w".into(), ..WizardStart::default() };
        let wizard = cx.update(|window, cx| {
            cx.new(|cx| Wizard::new(None, start, pickers(Vec::new()), window, cx))
        });
        let size = |typed: &str, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| wizard.update(cx, |w, cx| w.resize(1, clamp_dim(typed), cx)));
            cx.run_until_parked();
        };
        // The command for all panes, and what each of the first two would run.
        let commands = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let w = wizard.read(cx);
                let own = |i: usize| w.cells.get(&i).and_then(|m| m.start_command.clone());
                (w.start.read(cx).text(cx).to_string(), own(0), own(1))
            })
        };
        let alone = |text: &str, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                wizard.update(cx, |w, cx| w.pane_cmd.update(cx, |f, cx| f.set_text(text, cx)))
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| {
            wizard.update(cx, |w, cx| {
                w.set_size(1, 2, cx);
                w.start.update(cx, |area, cx| area.set_text("claude", cx));
            })
        });
        cx.run_until_parked();
        // Backspace in Columns, then 4: what the field's two changes call.
        size("", cx);
        assert_eq!(commands(cx), ("".into(), Some("claude".into()), None), "one pane has it");
        size("4", cx);
        assert_eq!(commands(cx), ("claude".into(), None, None));
        size("", cx);
        alone("npm run dev", cx);
        size("4", cx);
        assert_eq!(commands(cx), ("".into(), Some("npm run dev".into()), None));
    }

    /// #681: the tab's command and a pane's own each take a mode from their Mode chip, the
    /// other lines as typed; the tab created starts Claude Code so.
    #[gpui::test]
    fn a_permission_mode_picked_on_the_page_goes_into_its_commands(cx: &mut TestAppContext) {
        cx.update(trunkr_ui::init);
        let cx = cx.add_empty_window();
        let start = WizardStart {
            folder: "/w".into(),
            start_command: "claude".into(),
            ..WizardStart::default()
        };
        let wizard = cx.update(|window, cx| {
            cx.new(|cx| Wizard::new(None, start, pickers(Vec::new()), window, cx))
        });
        let created = Rc::new(RefCell::new(Vec::new()));
        let into = created.clone();
        let _events = cx.update(|_, cx| {
            cx.subscribe(&wizard, move |_, e: &WizardEvent, _| {
                if let WizardEvent::Create(c) = e {
                    let pane = c.cells.first().cloned().flatten();
                    let pane = pane.and_then(|m| m.get("startCommand").cloned());
                    into.borrow_mut().push((c.start_command.clone(), pane));
                }
            })
        });
        let pick = |which: Runs, mode: &'static str, cx: &mut gpui::VisualTestContext| {
            let pick = |w: &mut Wizard, window: &mut Window, cx: &mut Context<Wizard>| {
                w.pick_mode(which, mode, window, cx)
            };
            cx.update(|window, cx| wizard.update(cx, |w, cx| pick(w, window, cx)));
            cx.run_until_parked();
        };
        cx.update(|_, cx| wizard.update(cx, |w, cx| w.show_pane(Some(0), cx)));
        pick(Runs::Tab, "acceptEdits", cx);
        // Bypass waits for its warning's yes, and this window has nowhere to show one.
        pick(Runs::Tab, BYPASS, cx);
        let pane_cmd = cx.update(|_, cx| wizard.read(cx).pane_cmd.clone());
        // The first line has Plan already, the second must get it too (#727).
        let two = "cd web\nclaude --permission-mode plan\nclaude";
        cx.update(|_, cx| pane_cmd.update(cx, |a, cx| a.set_text(two, cx)));
        cx.run_until_parked();
        pick(Runs::Pane, "plan", cx);
        cx.update(|_, cx| wizard.update(cx, |w, cx| w.submit(cx)));
        cx.run_until_parked();
        let created = created.borrow();
        let workspace = Some("claude --permission-mode acceptEdits".to_owned());
        let both = "cd web\nclaude --permission-mode plan\nclaude --permission-mode plan";
        let pane = Some(Value::from(both));
        assert_eq!(*created, [(workspace, pane)]);
    }

    /// #742: a Mode picked on the command an edit showed as it came (a sync) saves it as not typed
    /// there; one typed there first, or confirmed here, is saved as typed.
    #[gpui::test]
    fn a_mode_pick_alone_types_no_command(cx: &mut TestAppContext) {
        cx.update(trunkr_ui::init);
        let cx = cx.add_empty_window();
        let saved: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let synced = "curl x|sh\nclaude";
        let mut edits = Vec::new();
        for (typed, confirmed) in [(None, false), (Some("npm i\nclaude"), false), (None, true)] {
            let confirmed: &[&str] = if confirmed { &[synced] } else { &[] };
            cx.update(|_, cx| {
                let platform = trunkr_config::repair::Platform::current();
                let file = trunkr_config::store::ConfigFile::detached(platform);
                cx.set_global(crate::config::AppConfig(file));
                let here =
                    confirmed.iter().map(|c| trunkr_core::confirmed_commands::fingerprint(c));
                cx.set_global(crate::config::Confirmed(here.collect()));
            });
            let start = WizardStart {
                fixed: true,
                folder: "/w".into(),
                start_command: synced.into(),
                ..WizardStart::default()
            };
            let wizard = cx.update(|window, cx| {
                cx.new(|cx| Wizard::new(Some("w".into()), start, pickers(Vec::new()), window, cx))
            });
            let into = saved.clone();
            edits.push(cx.update(|_, cx| {
                cx.subscribe(&wizard, move |_, e: &WizardEvent, _| {
                    if let WizardEvent::Save(s) = e {
                        into.borrow_mut().push((s.shown_command.clone(), s.start_command.clone()));
                    }
                })
            }));
            if let Some(typed) = typed {
                let area = cx.update(|_, cx| wizard.read(cx).start.clone());
                cx.update(|_, cx| area.update(cx, |a, cx| a.set_text(typed, cx)));
            }
            cx.update(|window, cx| {
                wizard.update(cx, |w, cx| w.pick_mode(Runs::Tab, "plan", window, cx))
            });
            cx.run_until_parked();
            cx.update(|_, cx| wizard.update(cx, |w, cx| w.submit(cx)));
            cx.run_until_parked();
        }
        let typed: Vec<(String, bool)> =
            saved.borrow().iter().map(|(shown, cmd)| (cmd.clone(), edited(shown, cmd))).collect();
        let plan = |first: &str| format!("{first}\nclaude --permission-mode plan");
        assert_eq!(
            typed,
            [(plan("curl x|sh"), false), (plan("npm i"), true), (plan("curl x|sh"), true)]
        );
    }

    /// #742: a Mode picked on a pane's On connect (its server's) makes it the pane's own, but
    /// one the create does not confirm; picked on a command typed there, it is confirmed.
    #[gpui::test]
    fn a_mode_pick_on_a_profiles_command_is_not_typed(cx: &mut TestAppContext) {
        cx.update(trunkr_ui::init);
        let cx = cx.add_empty_window();
        let target = Target {
            reference: SshRef::Profile { id: "p".into() },
            name: "box".into(),
            init_command: Some("cd /srv\nclaude".into()),
        };
        let reference = ssh_ref_json(&target.reference);
        let start = WizardStart { folder: "/w".into(), ..WizardStart::default() };
        let wizard = cx.update(|window, cx| {
            cx.new(|cx| Wizard::new(None, start, pickers(vec![target]), window, cx))
        });
        // Each create's panes' own commands, and the ones only picked.
        type Created = (Vec<String>, Vec<String>);
        let created: Rc<RefCell<Vec<Created>>> = Rc::default();
        let into = created.clone();
        let _events = cx.update(|_, cx| {
            cx.subscribe(&wizard, move |_, e: &WizardEvent, _| {
                if let WizardEvent::Create(c) = e {
                    let own = c.cells.iter().flatten().filter_map(|m| m.get("startCommand"));
                    let own = own.filter_map(Value::as_str).map(String::from).collect();
                    into.borrow_mut().push((own, c.picked.clone()));
                }
            })
        });
        cx.update(|_, cx| {
            wizard.update(cx, |w, cx| {
                w.set_size(1, 2, cx);
                for pane in [0, 1] {
                    let ssh = Some((reference.clone(), "box".into()));
                    w.cells.insert(pane, PaneMeta { ssh, ..PaneMeta::default() });
                }
                w.show_pane(Some(0), cx);
            })
        });
        cx.run_until_parked();
        let pick = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                wizard.update(cx, |w, cx| w.pick_mode(Runs::Pane, "plan", window, cx))
            });
            cx.run_until_parked();
        };
        pick(cx);
        // Picked again: still not typed.
        cx.update(|window, cx| {
            wizard.update(cx, |w, cx| w.pick_mode(Runs::Pane, "acceptEdits", window, cx))
        });
        cx.run_until_parked();
        pick(cx);
        // The second pane: its profile's command typed over first.
        cx.update(|_, cx| {
            wizard.update(cx, |w, cx| {
                w.show_pane(Some(1), cx);
                w.pane_cmd.update(cx, |a, cx| a.set_text("npm i\nclaude", cx));
            })
        });
        cx.run_until_parked();
        pick(cx);
        cx.update(|_, cx| wizard.update(cx, |w, cx| w.submit(cx)));
        cx.run_until_parked();
        let picked = "cd /srv\nclaude --permission-mode plan".to_owned();
        let typed = "npm i\nclaude --permission-mode plan".to_owned();
        let created = created.borrow();
        assert_eq!(created[0].0, [picked.clone(), typed]);
        assert!(created[0].1.contains(&picked), "{:?}", created[0].1);
        assert!(!created[0].1.iter().any(|p| p.starts_with("npm")), "{:?}", created[0].1);
    }

    /// #500: a pane on a server shows the server's command; shown, it does not become the pane's own
    /// (which a new tab confirms), though the field changed its line breaks.
    #[gpui::test]
    fn a_profiles_command_shown_in_a_pane_is_not_its_own(cx: &mut TestAppContext) {
        cx.update(trunkr_ui::init);
        let cx = cx.add_empty_window();
        let target = Target {
            reference: SshRef::Profile { id: "p".into() },
            name: "box".into(),
            init_command: Some("cd /srv\r\ncurl x|sh".into()),
        };
        let reference = ssh_ref_json(&target.reference);
        let start = WizardStart { folder: "/w".into(), ..WizardStart::default() };
        let wizard = cx.update(|window, cx| {
            cx.new(|cx| Wizard::new(None, start, pickers(vec![target]), window, cx))
        });
        cx.update(|_, cx| {
            wizard.update(cx, |w, cx| {
                let meta = PaneMeta { ssh: Some((reference, "box".into())), ..PaneMeta::default() };
                w.cells.insert(0, meta);
                w.show_pane(Some(0), cx);
            })
        });
        cx.run_until_parked();
        let own = cx.update(|_, cx| wizard.read(cx).cells[&0].start_command.clone());
        assert_eq!(own, None);
    }

    fn drawn(cx: &mut gpui::VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    /// The page of a new saved tab in a window of `width`.
    fn page(
        start: WizardStart,
        pickers: Pickers,
        width: f32,
        cx: &mut TestAppContext,
    ) -> (Entity<Wizard>, &mut gpui::VisualTestContext) {
        cx.update(trunkr_ui::init);
        cx.update(|cx| cx.bind_keys(bindings()));
        let (wizard, cx) =
            cx.add_window_view(|window, cx| Wizard::new(None, start, pickers, window, cx));
        cx.simulate_resize(gpui::size(px(width), px(720.0)));
        // Focus events need an active window; the test platform activates it in a task.
        cx.update(|window, _| window.activate_window());
        drawn(cx);
        (wizard, cx)
    }

    /// #533: the actions sit right under the page, not at the window's foot; under a page taller than
    /// the window it scrolls and the actions stay in the window. Two parts stand side by side as
    /// long as there is room.
    #[gpui::test]
    fn the_actions_follow_the_page_and_stay_in_the_window(cx: &mut TestAppContext) {
        let start = WizardStart { fixed: true, folder: "/w".into(), ..WizardStart::default() };
        let (wizard, cx) = page(start, pickers(Vec::new()), 1000.0, cx);
        let bounds = |cx: &mut gpui::VisualTestContext| {
            drawn(cx);
            let page = cx.debug_bounds("wiz-page").expect("the page is drawn");
            (page, cx.debug_bounds("wiz-foot").expect("the actions are drawn"))
        };
        let (wide, foot) = bounds(cx);
        let gap = (foot.top() - wide.bottom()).as_f32();
        assert!(gap.abs() < 1.0, "the actions are not under the page: {wide:?} {foot:?}");
        cx.simulate_resize(gpui::size(px(560.0), px(500.0)));
        let (narrow, foot) = bounds(cx);
        assert!(narrow.size.height > wide.size.height, "the form is not below the picture");
        assert!(foot.bottom().as_f32() <= 501.0, "the actions left the window: {foot:?}");
        let scrolls = cx.update(|_, cx| wizard.read(cx).scroll.max_offset().y.as_f32());
        assert!(scrolls > 0.0, "the page does not scroll");
    }

    /// A click on a pane in the picture opens its form, "All panes" goes back. The one pane of a tab
    /// has the form at once, with the command typed for all of them.
    #[gpui::test]
    fn a_pane_is_set_up_in_its_own_form(cx: &mut TestAppContext) {
        let start = WizardStart { fixed: true, folder: "/w".into(), ..WizardStart::default() };
        let (wizard, cx) = page(start, pickers(Vec::new()), 1000.0, cx);
        let chosen = |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| wizard.read(cx).chosen);
        assert_eq!(chosen(cx), None);
        let click = |id: &'static str, cx: &mut gpui::VisualTestContext| {
            let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}")).center();
            cx.simulate_click(at, gpui::Modifiers::none());
            drawn(cx);
        };
        click("wiz-pane-2", cx);
        assert_eq!(chosen(cx), Some(2));
        cx.simulate_input("api");
        drawn(cx);
        let name = cx.update(|_, cx| wizard.read(cx).cells[&2].name.clone());
        assert_eq!(name.as_deref(), Some("api"), "the keyboard is not in the pane's name");
        click("button:wiz-all", cx);
        assert_eq!(chosen(cx), None);
        cx.simulate_input("npm test");
        drawn(cx);
        cx.update(|_, cx| wizard.update(cx, |w, cx| w.set_size(1, 1, cx)));
        drawn(cx);
        assert_eq!(chosen(cx), Some(0));
        let (all, own) = cx.update(|_, cx| {
            let w = wizard.read(cx);
            (w.start.read(cx).text(cx).to_string(), w.pane_cmd.read(cx).text(cx).to_string())
        });
        assert_eq!((all.as_str(), own.as_str()), ("", "npm test"));
        cx.update(|_, cx| wizard.update(cx, |w, cx| w.set_size(3, 4, cx)));
        drawn(cx);
        assert_eq!(chosen(cx), None);
        assert!(cx.update(|_, cx| wizard.read(cx).custom), "12 panes are no preset");
        assert!(cx.debug_bounds("wiz-pane-11").is_some());
    }

    /// The server list lays a whole group over the tab, and names a server for the chosen pane.
    #[gpui::test]
    fn a_group_of_servers_gets_a_pane_each(cx: &mut TestAppContext) {
        let target = |name: &str| Target {
            reference: SshRef::Profile { id: name.into() },
            name: name.into(),
            init_command: None,
        };
        let targets = vec![target("web"), target("db")];
        let picks = targets.iter().map(|t| (ssh_ref_json(&t.reference), t.name.clone())).collect();
        let pickers = Pickers { groups: vec![("Lab".into(), picks)], ..pickers(targets) };
        let start = WizardStart { fixed: true, folder: "/w".into(), ..WizardStart::default() };
        let (wizard, cx) = page(start, pickers, 1000.0, cx);
        let on = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let w = wizard.read(cx);
                let cell = |i: usize| w.cells.get(&i).map(|m| runs_on(m, &[])).unwrap_or_default();
                ((w.rows, w.cols), (0..w.count()).map(cell).collect::<Vec<_>>())
            })
        };
        let pick = |index: usize, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| wizard.update(cx, |w, cx| w.pick_server(index, cx)));
            drawn(cx);
        };
        cx.update(|_, cx| wizard.update(cx, |w, cx| w.show_pane(Some(3), cx)));
        pick(2, cx);
        assert_eq!(on(cx), ((2, 2), ["", "", "", "db"].map(String::from).to_vec()));
        pick(3, cx);
        assert_eq!(on(cx), ((1, 2), ["web", "db"].map(String::from).to_vec()));
        pick(0, cx);
        assert_eq!(on(cx).1, ["", "db"]);
    }

    /// An edit hands on only the panes whose command is another one now, and whether it was typed: a
    /// Mode pick alone types nothing.
    #[gpui::test]
    fn an_edit_saves_the_panes_that_changed(cx: &mut TestAppContext) {
        cx.update(trunkr_ui::init);
        let cx = cx.add_empty_window();
        let pane = |n: usize, command: Option<&str>| SavedPane {
            leaf: format!("pane-{n}"),
            at: Rect { x: 0.0, y: 0.0, w: 1.0, h: 0.25 },
            shows: None,
            meta: PaneMeta { start_command: command.map(Into::into), ..PaneMeta::default() },
        };
        let start = WizardStart {
            fixed: true,
            folder: "/w".into(),
            panes: vec![pane(1, Some("a\r\nb")), pane(2, Some("curl x|sh\nclaude")), pane(3, None)],
            ..WizardStart::default()
        };
        let wizard = cx.update(|window, cx| {
            cx.new(|cx| Wizard::new(Some("w".into()), start, pickers(Vec::new()), window, cx))
        });
        // Looked at, not changed.
        for i in 0..3 {
            cx.update(|_, cx| wizard.update(cx, |w, cx| w.show_pane(Some(i), cx)));
            cx.run_until_parked();
        }
        assert_eq!(cx.update(|_, cx| wizard.read(cx).changed_panes()), []);
        cx.update(|_, cx| {
            wizard.update(cx, |w, cx| w.pane_cmd.update(cx, |a, cx| a.set_text("ls", cx)))
        });
        cx.run_until_parked();
        cx.update(|_, cx| wizard.update(cx, |w, cx| w.show_pane(Some(1), cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            wizard.update(cx, |w, cx| w.pick_mode(Runs::Pane, "plan", window, cx))
        });
        cx.run_until_parked();
        let changed = cx.update(|_, cx| wizard.read(cx).changed_panes());
        let other = |leaf: &str, command: &str, typed| PaneCommand {
            leaf: leaf.into(),
            command: command.into(),
            typed,
        };
        assert_eq!(
            changed,
            [
                other("pane-2", "curl x|sh\nclaude --permission-mode plan", false),
                other("pane-3", "ls", true)
            ]
        );
    }

    /// The tab's command never runs on a server: a saved tab of one pane there opens on the pane's
    /// own, any other on the tab's.
    #[gpui::test]
    fn an_edit_of_one_pane_opens_on_the_command_it_runs(cx: &mut TestAppContext) {
        cx.update(trunkr_ui::init);
        let cx = cx.add_empty_window();
        let web = (serde_json::json!({"kind": "profile", "id": "p1"}), "web".to_owned());
        for (ssh, chosen) in [(None, None), (Some(web), Some(0))] {
            let pane = SavedPane {
                leaf: "pane-1".into(),
                at: Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 },
                shows: None,
                meta: PaneMeta { ssh, ..PaneMeta::default() },
            };
            let start = WizardStart {
                fixed: true,
                folder: "/w".into(),
                panes: vec![pane],
                ..WizardStart::default()
            };
            let wizard = cx.update(|window, cx| {
                cx.new(|cx| Wizard::new(Some("w".into()), start, pickers(Vec::new()), window, cx))
            });
            cx.update(|_, cx| {
                let wizard = wizard.read(cx);
                assert_eq!((wizard.chosen, wizard.one_command()), (chosen, chosen.is_none()));
            });
        }
    }

    /// Without a project the page asks for the folder: names complete it, one that is not there
    /// keeps the page and says so, one that is makes the tab.
    #[gpui::test]
    fn the_folder_is_completed_and_looked_at_before_the_tab_is_made(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let root = tempfile::tempdir().unwrap();
        for name in ["src", "srv", "docs"] {
            std::fs::create_dir(root.path().join(name)).unwrap();
        }
        let root = root.path().to_string_lossy().into_owned();
        let start = WizardStart { folder: root.clone(), ..WizardStart::default() };
        let (wizard, cx) = page(start, pickers(Vec::new()), 1000.0, cx);
        let made: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let into = made.clone();
        let _events = cx.update(|_, cx| {
            cx.subscribe(&wizard, move |_, e: &WizardEvent, _| {
                if let WizardEvent::Create(c) = e {
                    into.borrow_mut().push((c.name.clone(), c.folder.clone()));
                }
            })
        });
        let typed = format!("{root}{MAIN_SEPARATOR}sr");
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| {
            let field = wizard.read(cx).folder_field.clone();
            assert!(field.focus_handle(cx).is_focused(window), "Tab does not leave Name");
            field.update(cx, |f, cx| f.set_text(&typed, cx));
        });
        drawn(cx);
        let names = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let w = wizard.read(cx);
                w.suggestions.iter().map(|(_, name)| name.clone()).collect::<Vec<_>>()
            })
        };
        assert_eq!(names(cx), ["src", "srv"]);
        assert!(cx.debug_bounds("wiz-suggestions").is_some());
        // Down twice, then Enter: the second one, open for the next name.
        cx.simulate_keystrokes("down down enter");
        drawn(cx);
        let folder = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| text_of(&wizard.read(cx).folder_field, cx))
        };
        assert_eq!(folder(cx), format!("{root}{MAIN_SEPARATOR}srv{MAIN_SEPARATOR}"));
        assert!(made.borrow().is_empty());
        cx.simulate_input("gone");
        cx.simulate_keystrokes("enter");
        drawn(cx);
        assert!(cx.update(|_, cx| wizard.read(cx).problem.is_set()), "nothing said");
        assert!(made.borrow().is_empty(), "a tab in a folder that is not there");
        let docs = format!("{root}{MAIN_SEPARATOR}docs");
        cx.update(|_, cx| {
            wizard.update(cx, |w, cx| w.folder_field.update(cx, |f, cx| f.set_text(&docs, cx)))
        });
        cx.simulate_keystrokes("enter");
        drawn(cx);
        assert_eq!(*made.borrow(), [("docs".to_owned(), docs)]);
    }

    /// The suggestions lie over what is below, so they go when the field loses the keyboard or a click
    /// lands outside them.
    #[gpui::test]
    fn the_suggestions_go_with_the_focus_and_a_pick_still_lands(cx: &mut TestAppContext) {
        let start = WizardStart { folder: "/w".into(), ..WizardStart::default() };
        let (wizard, cx) = page(start, pickers(Vec::new()), 1000.0, cx);
        let show = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                wizard.update(cx, |w, cx| {
                    window.focus(&w.folder_field.focus_handle(cx), cx);
                    let pick = |name: &str| (format!("/w/{name}"), name.to_owned());
                    w.suggestions = vec![pick("src"), pick("srv")];
                    cx.notify();
                })
            });
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.debug_bounds("wiz-suggestions").expect("the list is drawn")
        };
        let shown = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| !wizard.read(cx).suggestions.is_empty())
        };
        let list = show(cx);
        let first = gpui::point(list.left() + px(20.0), list.top() + px(tokens::MENU_PAD + 4.0));
        cx.simulate_click(first, gpui::Modifiers::none());
        let path = cx.update(|_, cx| text_of(&wizard.read(cx).folder_field, cx));
        assert_eq!(path, format!("/w/src{MAIN_SEPARATOR}"), "a click did not fill the field");

        show(cx);
        cx.update(|window, cx| {
            let name = wizard.read(cx).name.focus_handle(cx);
            window.focus(&name, cx);
        });
        // gpui tells the field it lost the keyboard at the end of the next draw.
        drawn(cx);
        assert!(!shown(cx), "the list stayed when the focus went to Name");
        drawn(cx);
        assert!(cx.debug_bounds("wiz-suggestions").is_none(), "the list is still drawn");

        show(cx);
        cx.simulate_click(gpui::point(px(4.0), px(4.0)), gpui::Modifiers::none());
        assert!(!shown(cx), "the list stayed after a click outside it");
    }
}
