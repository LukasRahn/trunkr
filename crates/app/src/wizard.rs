//! The workspace wizard (Electron's `workspace-wizard.ts`, `workspace-wizard-pane-bar.ts` and
//! `styles/62-wizard.css`): a page where the panes go, in three steps (1 Basics › 2 Layout ›
//! 3 Commands) to create a workspace, and two to edit one, whose layout is the saved one. The picks
//! and what they turn into are `manifold_core::wizard`; this is the view.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent, PathPromptOptions, Pixels,
    Point, SharedString, Stateful, Subscription, Window, actions, deferred, div, prelude::*, px,
    relative,
};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::confirmed_commands::edited;
use manifold_core::folder_input::{
    CD_SUGGESTIONS, CdBase, cd_completion_base, cd_suggestions, resolve_folder_input,
};
use manifold_core::names::{SESSION_COLORS, session_rgba};
use manifold_core::permission_mode::{self, BYPASS, MODES};
use manifold_core::picker::label_from_cwd;
use manifold_core::shell::{shell_choices, shell_label};
use manifold_core::ssh::Target;
use manifold_core::wizard::{
    Cells, PRESETS, PaneMeta, account_value, apply_ssh_group, clamp_dim, group_pane_count,
    slice_cells, ssh_panes, ssh_ref_json, summary_line, target_value,
};
use manifold_ui::motion::{self, Curve, Side};
use manifold_ui::{
    Button, ButtonVariant, MenuFamily, MenuItem, Size, TextArea, TextField, TextFieldEvent,
    TextFieldOptions, chrome, hsla, info_tip, open_dropdown, tabbing, ui_font,
};
use serde_json::{Map, Value};

// `--actions wizard::Next` walks the steps for a screenshot, as the Next button does. The others
// are the cd line's keys while it shows suggestions.
actions!(wizard, [Next, CdUp, CdDown, CdTab, CdEscape]);

const CD_CONTEXT: &str = "WizardCd";

/// The cd line's keys. A text field passes ↑↓ on (it has one line) and knows no Tab or Esc, so
/// these come next.
pub fn bindings() -> Vec<KeyBinding> {
    let c = Some(CD_CONTEXT);
    vec![
        KeyBinding::new("up", CdUp, c),
        KeyBinding::new("down", CdDown, c),
        KeyBinding::new("tab", CdTab, c),
        KeyBinding::new("escape", CdEscape, c),
    ]
}

const FOLDER_HINT: &str =
    "Type cd .., cd src or cd ~ and press Enter. The folder above moves with it.";
const WINDOWS: bool = cfg!(windows);
/// `.wiz`'s width and its padding above the head.
const WIDTH: f32 = 860.0;
const PAD_TOP: f32 = 56.0;
/// How long the Copy button says "Copied".
const COPIED: Duration = Duration::from_millis(1200);
/// The placeholder of a local pane's own command.
const LOCAL_PANE_HINT: &str = "overrides the workspace default for this pane";
/// The placeholder of a "Run on open" box (the wizard's and Settings').
pub(crate) const COMMANDS_EXAMPLE: &str = "one command per line, e.g.\ncd apps/web\nnpm run dev";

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
        MenuItem::item(label, move |window, cx| pick(mode, window, cx)).current(mode == now)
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
    let body = "Claude Code then skips every permission question: any tool or command runs \
        without asking.";
    manifold_ui::confirm(window, cx, "Bypass permissions?", body, "Bypass", "Cancel", {
        move |ok, window, cx| {
            if ok {
                set(next, window, cx);
            }
        }
    });
}

/// A target as a leaf stores it (`{kind, ...}`), and its name.
pub type Pick = (Value, String);

/// What the wizard offers per pane, read from the config when it opens.
#[derive(Default)]
pub struct Pickers {
    pub targets: Vec<Target>,
    /// Each group that opens at least one pane here: its name and its targets in pane order.
    pub groups: Vec<(String, Vec<Pick>)>,
    /// `(id, name)`.
    pub accounts: Vec<(String, String)>,
    /// What "Default" stands for: the default account's name, or "System".
    pub default_account: String,
    pub home: String,
}

/// What the fields start with: empty for a new workspace, the workspace's own for an edit.
#[derive(Default)]
pub struct WizardStart {
    pub name: String,
    pub folder: String,
    pub start_command: String,
    pub shell: Option<String>,
}

/// A new workspace, as the wizard was left.
pub struct Create {
    pub name: String,
    pub folder: String,
    pub grid: (usize, usize),
    pub start_command: Option<String>,
    /// Each cell's picks ([`slice_cells`]); all `None` when no pane has any.
    pub cells: Vec<Option<Map<String, Value>>>,
    pub shell: Option<String>,
    /// Pane commands only a Mode pick changed, from one not confirmed here (#742): the create
    /// confirms none of them, so each still waits for its card.
    pub picked: Vec<String>,
}

/// An edited workspace.
pub struct Save {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub start_command: String,
    /// What the command field showed when the wizard opened: only another one was typed there
    /// (#500), whatever a sync stored meanwhile.
    pub shown_command: String,
    pub shell: Option<String>,
}

pub enum WizardEvent {
    Create(Create),
    Save(Save),
    /// Cancel or Esc.
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Basics,
    Panes,
    Commands,
}

impl Step {
    fn label(self) -> &'static str {
        match self {
            Step::Basics => "Basics",
            Step::Panes => "Layout",
            Step::Commands => "Commands",
        }
    }
}

/// Which folder field a path came from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Folder,
    Cd,
}

pub struct Wizard {
    /// The workspace being edited; `None` while one is created.
    editing: Option<String>,
    step: Step,
    pickers: Pickers,
    name: Entity<TextField>,
    /// The folder the wizard stands in: always a real one.
    folder: String,
    folder_field: Entity<TextField>,
    cd_field: Entity<TextField>,
    /// The field a folder was not found from, and the folder.
    not_found: Option<(Source, String)>,
    /// Counts folder checks, so an old answer never lands over a newer input.
    check_seq: u64,
    checking: bool,
    /// The step Next goes to once the folder check in flight says yes.
    after_check: Option<Step>,
    /// The cd line's suggestions: the whole line each would make, and the name it shows.
    suggestions: Vec<(String, String)>,
    suggestion: Option<usize>,
    /// The folder last listed for suggestions, and its subfolders.
    listing: Option<(String, Vec<String>)>,
    list_seq: u64,
    copied: bool,
    rows: usize,
    cols: usize,
    rows_field: Entity<TextField>,
    cols_field: Entity<TextField>,
    cells: Cells,
    selected: usize,
    /// The pane whose (still empty) run-on-open box was opened by hand.
    cmd_open: Option<usize>,
    pane_name: Entity<TextField>,
    pane_cmd: Entity<TextArea>,
    start: Entity<TextArea>,
    /// What `start` showed when the wizard opened ([`Save::shown_command`]), or after a Mode
    /// pick on a command not confirmed here (#742).
    shown_command: String,
    /// [`Create::picked`].
    picked: Vec<String>,
    shell: Option<String>,
    focus: FocusHandle,
    scroll: gpui::ScrollHandle,
    /// A step changed: the keyboard goes to the wizard, off a field the new step does not show.
    refocus: bool,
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

/// The longest workspace name the wizard keeps.
const MAX_NAME: usize = 64;

/// Under the name field while it is longer than [`MAX_NAME`] (#1184).
const NAME_TOO_LONG: &str = "At most 64 characters: the rest is cut";

/// The name the wizard saves for what was typed: trimmed, cut to [`MAX_NAME`], and no space the
/// cut leaves at the end (#1184).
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
        let name = field(Size::Regular, "e.g. Frontend, Agents, Server\u{2026}", &start.name, cx);
        let folder_field = field(Size::Regular, "", &start.folder, cx);
        let cd_field = field(Size::Regular, "cd ..", "", cx);
        let rows_field = field(Size::Compact, "", "2", cx);
        let cols_field = field(Size::Compact, "", "2", cx);
        let pane_name = field(Size::Regular, "Name", "", cx);
        // Pane 1 is selected and local until a pick says otherwise (`load_pane`).
        let pane_cmd = cx.new(|cx| {
            let mut area = TextArea::new(3, "", cx);
            area.set_placeholder(LOCAL_PANE_HINT.into(), cx);
            area
        });
        let start_area = cx.new(|cx| {
            let mut area = TextArea::new(4, &start.start_command, cx);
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
                TextFieldEvent::Submit => this.next(cx),
                // Its hint comes and goes with the length (#1184).
                TextFieldEvent::Changed => cx.notify(),
            }),
            cx.subscribe(&folder_field, |this, field, e: &TextFieldEvent, cx| {
                if *e == TextFieldEvent::Submit {
                    this.apply(&text_of(&field, cx), Source::Folder, cx);
                }
            }),
            cx.subscribe(&cd_field, |this, field, e: &TextFieldEvent, cx| match e {
                TextFieldEvent::Changed => this.suggest(cx),
                // Enter on a suggestion fills the line with it; else it runs the cd.
                TextFieldEvent::Submit => match this.suggestion {
                    Some(i) => this.fill(i, cx),
                    None => {
                        this.suggestions.clear();
                        this.apply(&text_of(&field, cx), Source::Cd, cx);
                    }
                },
            }),
            // The list covers the actions: it goes with the keyboard. gpui calls this while it
            // draws, where a notify draws nothing, so the next frame draws it gone.
            cx.on_blur(&cd_field.focus_handle(cx), window, |this, window, cx| {
                this.close_suggestions(cx);
                let view = cx.entity_id();
                window.on_next_frame(move |_, cx| cx.notify(view));
            }),
            cx.subscribe(&rows_field, |this, field, _: &TextFieldEvent, cx| {
                this.rows = clamp_dim(&text_of(&field, cx));
                this.fit_selection(cx);
            }),
            cx.subscribe(&cols_field, |this, field, _: &TextFieldEvent, cx| {
                this.cols = clamp_dim(&text_of(&field, cx));
                this.fit_selection(cx);
            }),
            cx.subscribe(&pane_name, |this, field, e: &TextFieldEvent, cx| {
                if *e == TextFieldEvent::Changed {
                    let text = clip(&text_of(&field, cx), 32);
                    this.edit_pane(cx, |m| m.name = (!text.is_empty()).then_some(text));
                }
            }),
            cx.subscribe(&pane_cmd, |this, area, e: &TextFieldEvent, cx| {
                if *e == TextFieldEvent::Changed {
                    let text = area.read(cx).text(cx).to_string();
                    let on_connect = this.on_connect(this.selected);
                    // The profile's own command is not stored: the pane then follows the profile.
                    // Compared as typed: the field changes a synced one's line breaks (#500).
                    let profile = on_connect.as_deref().unwrap_or_default();
                    let own = !text.is_empty() && edited(profile, &text);
                    this.edit_pane(cx, |m| m.start_command = own.then_some(text));
                }
            }),
        ];
        let focus = name.focus_handle(cx);
        window.focus(&focus, cx);
        if editing.is_some() {
            name.update(cx, |f, cx| f.select_all(cx));
        }
        Wizard {
            editing,
            step: Step::Basics,
            pickers,
            name,
            folder: start.folder,
            folder_field,
            cd_field,
            not_found: None,
            check_seq: 0,
            checking: false,
            after_check: None,
            suggestions: Vec::new(),
            suggestion: None,
            listing: None,
            list_seq: 0,
            copied: false,
            rows: 2,
            cols: 2,
            rows_field,
            cols_field,
            cells: Cells::new(),
            selected: 0,
            cmd_open: None,
            pane_name,
            pane_cmd,
            start: start_area,
            shown_command,
            picked: Vec::new(),
            shell: start.shell,
            focus: cx.focus_handle(),
            scroll: gpui::ScrollHandle::new(),
            refocus: false,
            _subscriptions: subscriptions,
        }
    }

    /// The steps it walks: an edit skips the layout, which is the saved one.
    fn steps(&self) -> &'static [Step] {
        if self.editing.is_some() {
            &[Step::Basics, Step::Commands]
        } else {
            &[Step::Basics, Step::Panes, Step::Commands]
        }
    }

    fn at(&self) -> usize {
        self.steps().iter().position(|s| *s == self.step).unwrap_or(0)
    }

    /// The next step, or the main action on the last one.
    fn next(&mut self, cx: &mut Context<Self>) {
        match self.steps().get(self.at() + 1) {
            Some(&step) => self.go(step, cx),
            None => self.submit(cx),
        }
    }

    fn on_next(&mut self, _: &Next, _: &mut Window, cx: &mut Context<Self>) {
        self.next(cx);
    }

    /// Leaving Basics waits for the folder: typed text is checked first, and a folder that is not
    /// there keeps the wizard here with the error in view.
    fn go(&mut self, step: Step, cx: &mut Context<Self>) {
        if self.step == Step::Basics && step != Step::Basics {
            let typed = text_of(&self.folder_field, cx);
            if typed != self.folder {
                self.apply(&typed, Source::Folder, cx);
            }
            if self.checking {
                self.after_check = Some(step);
                return;
            }
            if matches!(self.not_found, Some((Source::Folder, _))) {
                return;
            }
        }
        self.step = step;
        self.refocus = true;
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let typed = kept_name(&text_of(&self.name, cx));
        let name = if typed.is_empty() { label_from_cwd(&self.folder) } else { typed };
        let command = self.start.read(cx).text(cx).trim().to_owned();
        let event = match &self.editing {
            Some(id) => WizardEvent::Save(Save {
                id: id.clone(),
                name,
                folder: self.folder.clone(),
                start_command: command,
                shown_command: self.shown_command.clone(),
                shell: self.shell.clone(),
            }),
            None => WizardEvent::Create(Create {
                name,
                folder: self.folder.clone(),
                grid: (self.rows, self.cols),
                start_command: Some(command).filter(|c| !c.is_empty()),
                cells: slice_cells(&self.cells, self.rows, self.cols),
                shell: self.shell.clone(),
                picked: self.picked.clone(),
            }),
        };
        cx.emit(event);
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(WizardEvent::Close);
    }

    // ---- the folder ----

    /// What was typed into a folder field (or picked), as the folder: resolved here, checked on
    /// disk off the UI thread. A cd moves from where the wizard stands, and one into nothing leaves
    /// the folder as it was.
    fn apply(&mut self, raw: &str, from: Source, cx: &mut Context<Self>) {
        let folder = self.folder.clone();
        if from == Source::Cd {
            self.folder_field.update(cx, |f, cx| f.set_text(&folder, cx));
        }
        self.check_seq += 1;
        // Newer input drops the step a check was waited for: `go` asks again after this.
        self.after_check = None;
        let seq = self.check_seq;
        let target = resolve_folder_input(raw, &folder, &self.pickers.home, WINDOWS);
        let Some(target) = target.filter(|t| *t != folder) else {
            self.folder_field.update(cx, |f, cx| f.set_text(&folder, cx));
            if from == Source::Cd {
                self.cd_field.update(cx, |f, cx| f.set_text("", cx));
            }
            self.set_not_found(None, cx);
            self.checking = false;
            cx.notify();
            return;
        };
        if from == Source::Folder {
            self.folder_field.update(cx, |f, cx| f.set_text(&target, cx));
        }
        self.checking = true;
        let path = target.clone();
        let task = cx.background_executor().spawn(async move { Path::new(&path).is_dir() });
        cx.spawn(async move |this, cx| {
            let ok = task.await;
            let _ = this.update(cx, |w, cx| w.checked(seq, target, from, ok, cx));
        })
        .detach();
    }

    fn checked(
        &mut self,
        seq: u64,
        target: String,
        from: Source,
        ok: bool,
        cx: &mut Context<Self>,
    ) {
        if seq != self.check_seq {
            return;
        }
        self.checking = false;
        if ok {
            self.folder_field.update(cx, |f, cx| f.set_text(&target, cx));
            if from == Source::Cd {
                self.cd_field.update(cx, |f, cx| f.set_text("", cx));
            }
            self.folder = target;
            self.set_not_found(None, cx);
        } else {
            self.set_not_found(Some((from, target)), cx);
        }
        // A failed cd leaves the folder where it was: nothing to hold Basics for.
        if let Some(step) = self.after_check.take()
            && (ok || from == Source::Cd)
        {
            self.step = step;
            self.refocus = true;
        }
        cx.notify();
    }

    /// The field a folder was not found from turns red.
    fn set_not_found(&mut self, not_found: Option<(Source, String)>, cx: &mut Context<Self>) {
        let from = not_found.as_ref().map(|(from, _)| *from);
        self.folder_field.update(cx, |f, cx| f.set_invalid(from == Some(Source::Folder), cx));
        self.cd_field.update(cx, |f, cx| f.set_invalid(from == Some(Source::Cd), cx));
        self.not_found = not_found;
    }

    /// The cd line's suggestions for what is typed: the subfolders that fit the half-typed name,
    /// one listing per folder.
    fn suggest(&mut self, cx: &mut Context<Self>) {
        self.list_seq += 1;
        let seq = self.list_seq;
        let raw = text_of(&self.cd_field, cx);
        let Some(base) = cd_completion_base(&raw, &self.folder, &self.pickers.home, WINDOWS) else {
            self.show_suggestions(&raw, None, cx);
            return;
        };
        if self.listing.as_ref().is_some_and(|(dir, _)| *dir == base.dir) {
            self.show_suggestions(&raw, Some(base), cx);
            return;
        }
        let dir = base.dir.clone();
        let task = cx.background_executor().spawn(async move { subfolders(&dir) });
        cx.spawn(async move |this, cx| {
            let names = task.await;
            let _ = this.update(cx, |w, cx| {
                if seq == w.list_seq {
                    w.listing = Some((base.dir.clone(), names));
                    w.show_suggestions(&raw, Some(base), cx);
                }
            });
        })
        .detach();
    }

    fn show_suggestions(&mut self, raw: &str, base: Option<CdBase>, cx: &mut Context<Self>) {
        let names = self.listing.as_ref().map(|(_, n)| n.as_slice()).unwrap_or_default();
        self.suggestions = base
            .map(|b| {
                let picks = cd_suggestions(&b.prefix, names, CD_SUGGESTIONS);
                picks
                    .into_iter()
                    .map(|n| (format!("{}{n}", b.lead), n))
                    .filter(|(v, _)| v != raw)
                    .collect()
            })
            .unwrap_or_default();
        self.suggestion = None;
        cx.notify();
    }

    fn fill(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some((value, _)) = self.suggestions.get(index).cloned() {
            self.cd_field.update(cx, |f, cx| f.set_text(&value, cx));
        }
    }

    fn cd_move(&mut self, down: bool, cx: &mut Context<Self>) {
        if self.suggestions.is_empty() {
            cx.propagate();
            return;
        }
        let last = self.suggestions.len() - 1;
        self.suggestion = Some(match (down, self.suggestion) {
            (true, None) => 0,
            (true, Some(i)) => (i + 1).min(last),
            (false, i) => i.unwrap_or(0).saturating_sub(1),
        });
        cx.notify();
    }

    fn cd_up(&mut self, _: &CdUp, _: &mut Window, cx: &mut Context<Self>) {
        self.cd_move(false, cx);
    }

    fn cd_down(&mut self, _: &CdDown, _: &mut Window, cx: &mut Context<Self>) {
        self.cd_move(true, cx);
    }

    /// Tab fills the line with the picked (or first) suggestion, like a terminal's Tab.
    fn cd_tab(&mut self, _: &CdTab, _: &mut Window, cx: &mut Context<Self>) {
        if self.suggestions.is_empty() {
            cx.propagate();
            return;
        }
        self.fill(self.suggestion.unwrap_or(0), cx);
    }

    fn cd_escape(&mut self, _: &CdEscape, _: &mut Window, cx: &mut Context<Self>) {
        if self.suggestions.is_empty() {
            cx.propagate();
            return;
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

    fn copy(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.folder.clone()));
        self.copied = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED).await;
            let _ = this.update(cx, |w, cx| {
                w.copied = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Paste only fills the field (#818): Enter or Next checks it, as typed text. Checking at once
    /// handed a clipboard path (any pane can set one through OSC 52) to the disk before the user
    /// could read it, and a planted `\\host\share` makes Windows connect to that host.
    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
        self.folder_field.update(cx, |f, cx| f.set_text(&text, cx));
        window.focus(&self.folder_field.focus_handle(cx), cx);
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |w, cx| w.apply(&path.to_string_lossy(), Source::Folder, cx));
        })
        .detach();
    }

    // ---- the panes ----

    fn fit_selection(&mut self, cx: &mut Context<Self>) {
        let last = self.rows * self.cols - 1;
        if self.selected > last {
            self.select(last, cx);
        }
        cx.notify();
    }

    fn set_size(&mut self, rows: usize, cols: usize, cx: &mut Context<Self>) {
        (self.rows, self.cols) = (rows, cols);
        self.rows_field.update(cx, |f, cx| f.set_text(&rows.to_string(), cx));
        self.cols_field.update(cx, |f, cx| f.set_text(&cols.to_string(), cx));
        self.fit_selection(cx);
    }

    /// One click lays a whole group over the grid: sized to hold it, a profile per pane in group
    /// order, every other pick kept.
    fn apply_group(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((_, targets)) = self.pickers.groups.get(index) else { return };
        let (rows, cols, cells) = apply_ssh_group(&self.cells, targets);
        self.cells = cells;
        self.set_size(rows, cols, cx);
        self.select(0, cx);
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        self.load_pane(cx);
        cx.notify();
    }

    /// The pane bar's fields show the selected pane.
    fn load_pane(&mut self, cx: &mut Context<Self>) {
        let meta = self.cells.get(&self.selected).cloned().unwrap_or_default();
        let on_connect = self.on_connect(self.selected);
        // An SSH pane's command is typed on the host after login, and an emptied field falls back
        // to its profile's (`workspace-wizard-pane-bar.ts`).
        let hint = match (&meta.ssh, &on_connect) {
            (None, _) => LOCAL_PANE_HINT.to_owned(),
            (Some(_), Some(c)) => format!("empty = the profile's On connect: {c}"),
            (Some(_), None) => "typed on the host after login".to_owned(),
        };
        let cmd = meta.start_command.or(on_connect).unwrap_or_default();
        self.pane_name.update(cx, |f, cx| f.set_text(meta.name.as_deref().unwrap_or_default(), cx));
        self.pane_cmd.update(cx, |f, cx| {
            f.set_text(&cmd, cx);
            f.set_placeholder(hint.into(), cx);
        });
    }

    fn edit_pane(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut PaneMeta)) {
        let mut meta = self.cells.remove(&self.selected).unwrap_or_default();
        change(&mut meta);
        if !meta.is_empty() {
            self.cells.insert(self.selected, meta);
        }
        cx.notify();
    }

    /// A pick from a chip's menu: the pane changes, and the bar shows it.
    fn pick(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut PaneMeta)) {
        self.edit_pane(cx, change);
        self.load_pane(cx);
    }

    /// The selected pane's profile's "On connect, run".
    fn on_connect(&self, index: usize) -> Option<String> {
        let (reference, _) = self.cells.get(&index)?.ssh.as_ref()?;
        let target =
            self.pickers.targets.iter().find(|t| ssh_ref_json(&t.reference) == *reference)?;
        target.init_command.clone()
    }

    fn chip_menu(&self, at: Point<Pixels>, key: Chip, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let meta = self.cells.get(&self.selected).cloned().unwrap_or_default();
        let item = |name: String, current: bool, change: Box<dyn Fn(&mut PaneMeta)>| {
            let this = this.clone();
            MenuItem::item(name, move |_, cx| {
                let _ = this.update(cx, |w, cx| w.pick(cx, &change));
            })
            .current(current)
        };
        let items: Vec<MenuItem> = match key {
            Chip::WorkspaceMode | Chip::PaneMode => {
                let text = self.mode_area(key).read(cx).text(cx);
                let now = permission_mode::mode_of(&text).unwrap_or_default().to_owned();
                let this = this.clone();
                return permission_menu(&now, at, window, cx, move |mode, window, cx| {
                    let _ = this.update(cx, |w, cx| w.pick_mode(key, mode, window, cx));
                });
            }
            Chip::Color => {
                let this = this.clone();
                let (hexes, colours): (Vec<&'static str>, Vec<_>) =
                    SESSION_COLORS.iter().filter_map(|c| Some((*c, session_rgba(c)?))).unzip();
                vec![MenuItem::swatches(colours, move |index, _, cx| {
                    let colour = index.and_then(|i| hexes.get(i)).map(|c| c.to_string());
                    let _ = this.update(cx, |w, cx| w.pick(cx, |m| m.color = colour));
                })]
            }
            Chip::Target => {
                let mut items = vec![item(
                    "Local terminal".into(),
                    meta.ssh.is_none(),
                    Box::new(|m| m.ssh = None),
                )];
                for t in &self.pickers.targets {
                    let pick = (ssh_ref_json(&t.reference), t.name.clone());
                    let current = meta.ssh.as_ref().is_some_and(|(r, _)| *r == pick.0);
                    let name = format!("\u{21c5} {}", t.name);
                    items.push(item(name, current, Box::new(move |m| m.ssh = Some(pick.clone()))));
                }
                items
            }
            Chip::Account => {
                let mut items = vec![
                    item(
                        format!("Default ({})", self.pickers.default_account),
                        meta.account.is_none(),
                        Box::new(|m| m.account = None),
                    ),
                    item(
                        "System".into(),
                        meta.account == Some(None),
                        Box::new(|m| m.account = Some(None)),
                    ),
                ];
                for (id, name) in &self.pickers.accounts {
                    let current = meta.account == Some(Some(id.clone()));
                    let id = id.clone();
                    items.push(item(
                        name.clone(),
                        current,
                        Box::new(move |m| m.account = Some(Some(id.clone()))),
                    ));
                }
                items
            }
            Chip::Shell => shell_choices(meta.shell.as_deref(), WINDOWS)
                .into_iter()
                .map(|(kind, name, current)| {
                    item(name, current, Box::new(move |m| m.shell = kind.clone()))
                })
                .collect(),
            Chip::WorkspaceShell => shell_choices(self.shell.as_deref(), WINDOWS)
                .into_iter()
                .map(|(kind, name, current)| {
                    let this = this.clone();
                    MenuItem::item(name, move |_, cx| {
                        let _ = this.update(cx, |w, cx| {
                            w.shell = kind.clone();
                            cx.notify();
                        });
                    })
                    .current(current)
                })
                .collect(),
        };
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    /// The field a Mode chip is for: the selected pane's command or the workspace's.
    fn mode_area(&self, which: Chip) -> &Entity<TextArea> {
        if matches!(which, Chip::PaneMode) { &self.pane_cmd } else { &self.start }
    }

    /// Mode `mode` picked for the `claude` line in `which`'s field (#681): written into it. A
    /// pick never confirms on its own (#742): a command not confirmed here and not typed here (a
    /// synced one as it came, an SSH profile's On connect) still waits for its card once saved.
    fn pick_mode(&self, which: Chip, mode: &str, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.mode_area(which).clone();
        let text = area.read(cx).text(cx).to_string();
        let before = match which {
            Chip::PaneMode => self.on_connect(self.selected).unwrap_or_default(),
            _ => self.shown_command.clone(),
        };
        // A pane's command an earlier pick alone made is no more typed than the one it came from.
        let picked =
            matches!(which, Chip::PaneMode) && self.picked.iter().any(|p| !edited(p, &text));
        let keep = crate::config::confirmed(cx, &text) || (edited(&before, &text) && !picked);
        let this = cx.weak_entity();
        pick_permission_mode(&text, mode, window, cx, move |next, _, cx| {
            area.update(cx, |a, cx| a.set_text(&next, cx));
            if keep {
                return;
            }
            // Later: without the warning, the pick runs while the wizard is being updated.
            let shown = area.read(cx).text(cx).to_string();
            cx.defer(move |cx| {
                let _ = this.update(cx, |w, _| match which {
                    Chip::PaneMode => w.picked.push(shown),
                    _ => w.shown_command = shown,
                });
            });
        });
    }

    /// The Mode chip of `which`'s field, while it has a `claude` line.
    fn mode_chip(
        &self,
        id: &'static str,
        which: Chip,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let text = self.mode_area(which).read(cx).text(cx);
        let mode = permission_mode::mode_of(&text)?;
        let value = (permission_mode::label(mode).to_owned(), !mode.is_empty());
        Some(self.chip(id, Some("Mode"), value, which, t, cx))
    }
}

/// The names of `dir`'s subfolders: no files, nothing of what is in them.
fn subfolders(dir: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

#[derive(Clone, Copy)]
enum Chip {
    Color,
    Target,
    Account,
    Shell,
    WorkspaceShell,
    /// Claude Code's permission mode of the workspace's command and of a pane's (#681).
    WorkspaceMode,
    PaneMode,
}

// ---- drawing ----

/// The tooltip of the SSH panes' note: what they run instead, with `runs` (each pane's `who:
/// command`), the first [`TIP_RUNS`] of them: a tooltip does not scroll.
fn ssh_note_tip(runs: &[String]) -> String {
    let why = "After login an SSH pane runs its own \u{26a1} Run on open, by default its \
        profile's On connect command.";
    let mut shown: Vec<String> = runs.iter().take(TIP_RUNS).cloned().collect();
    if runs.len() > TIP_RUNS {
        shown.push(format!("{} more", runs.len() - TIP_RUNS));
    }
    if shown.is_empty() { why.into() } else { format!("{why} {}", shown.join(" \u{b7} ")) }
}

/// How many SSH panes' commands the note's tooltip names.
const TIP_RUNS: usize = 6;

fn label(text: impl Into<SharedString>, t: &ChromeTheme) -> Div {
    div()
        .text_size(px(tokens::UI_FONT_SM))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hsla(t.text_dim))
        .child(text.into())
}

fn hint(text: impl Into<SharedString>, error: bool, t: &ChromeTheme) -> Div {
    div()
        .mt(px(8.0))
        .text_size(px(tokens::UI_FONT_XS))
        .line_height(relative(1.45))
        .text_color(hsla(if error { t.danger } else { t.text_faint }))
        .child(text.into())
}

/// A card of fields (`.wiz-fields`).
fn card(t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .p(px(22.0))
        .bg(hsla(t.bg_elev))
        .border_1()
        .border_color(hsla(t.border))
        .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
}

/// A grid size or a group (`.start-preset`, `.wiz-group`).
fn preset(
    id: impl Into<gpui::ElementId>,
    text: String,
    active: bool,
    t: &ChromeTheme,
) -> Stateful<Div> {
    let border = if active { t.accent } else { t.border };
    div()
        .id(id)
        .px(px(12.0))
        .py(px(6.0))
        .rounded(manifold_ui::rpx(6.0))
        .border_1()
        .border_color(hsla(border))
        .bg(hsla(if active { t.accent } else { t.bg }))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(if active { t.accent_contrast } else { t.text_dim }))
        .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
        .when(!active, |d| {
            d.hover(|s| s.text_color(hsla(t.text)).border_color(hsla(t.border_active)))
        })
        .cursor_pointer()
        .child(text)
}

/// A chip of the pane bar (`.wiz-prop`): `label value ▾`, tinted when it differs from the default.
fn prop(
    id: &'static str,
    key: Option<&str>,
    value: String,
    set: bool,
    t: &ChromeTheme,
) -> Stateful<Div> {
    let faint = if set { t.accent } else { t.text_faint };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .h(px(tokens::CTL_H))
        .max_w(px(260.0))
        .px(px(12.0))
        .rounded(manifold_ui::rpx(tokens::CTL_RADIUS))
        .border_1()
        .cursor_pointer()
        .text_size(px(tokens::UI_FONT_SM))
        .whitespace_nowrap()
        .map(|d| {
            if set {
                d.bg(hsla(t.accent.with_alpha(0.12)))
                    .border_color(hsla(t.accent.with_alpha(0.4)))
                    .text_color(hsla(t.accent))
            } else {
                d.bg(hsla(t.bg))
                    .border_color(hsla(t.border))
                    .text_color(hsla(t.text_dim))
                    .hover(|s| s.text_color(hsla(t.text)).border_color(hsla(t.border_active)))
            }
        })
        .when_some(key, |d, key| d.child(div().text_color(hsla(faint)).child(key.to_owned())))
        .child(manifold_ui::cut_text((gpui::ElementId::from(id), "value"), value))
        .child(div().text_color(hsla(faint)).child("\u{25be}"))
}

impl Wizard {
    fn chip(
        &self,
        id: &'static str,
        key: Option<&str>,
        (value, set): (String, bool),
        which: Chip,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        prop(id, key, value, set, t)
            .relative()
            .child(manifold_ui::menu_anchor(manifold_ui::Align::Left).inset(px(-1.0)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.chip_menu(e.position, which, window, cx);
                }),
            )
    }

    fn render_head(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let title = if self.editing.is_some() { "Edit workspace" } else { "New workspace" };
        let at = self.at();
        // `1 Basics › 2 Layout › 3 Commands`: the current number filled, the done ones in accent.
        let mut steps = div().ml_auto().flex().items_center().gap(px(10.0));
        for (i, &step) in self.steps().iter().enumerate() {
            let on = i == at;
            let done = i < at;
            let text = if on {
                t.text
            } else if done {
                t.text_dim
            } else {
                t.text_faint
            };
            let number = div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(18.0))
                .rounded_full()
                .border_1()
                .text_size(px(tokens::UI_FONT_XS))
                .font_weight(FontWeight::SEMIBOLD)
                .map(|d| {
                    if on {
                        d.bg(hsla(t.accent))
                            .border_color(hsla(t.accent))
                            .text_color(hsla(t.accent_contrast))
                    } else if done {
                        d.border_color(hsla(t.accent.with_alpha(0.4))).text_color(hsla(t.accent))
                    } else {
                        d.border_color(hsla(t.border)).text_color(hsla(t.text_faint))
                    }
                })
                .child((i + 1).to_string());
            if i > 0 {
                steps = steps.child(div().text_color(hsla(t.text_faint)).child("\u{203a}"));
            }
            steps = steps.child(
                div()
                    .id(step.label())
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(text))
                    .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .when(done, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.text_color(hsla(t.text)))
                            .on_click(cx.listener(move |this, _, _, cx| this.go(step, cx)))
                    })
                    .child(number)
                    .child(step.label()),
            );
        }
        div()
            .flex()
            .items_center()
            .gap(px(18.0))
            .child(
                div()
                    .text_size(px(26.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(hsla(t.text))
                    .child(title),
            )
            .child(steps)
    }

    fn render_basics(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let message = match &self.not_found {
            Some((_, path)) => format!("Folder not found: {path}"),
            None => FOLDER_HINT.to_owned(),
        };
        let button = |id: &'static str, text: &'static str| Button::new(id, text);
        let row = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .min_w(px(0.0))
            .child(div().flex_1().min_w(px(0.0)).child(self.folder_field.clone()))
            .child(
                button("copy", if self.copied { "Copied" } else { "Copy" })
                    .on_press(cx.listener(|this, _, _, cx| this.copy(cx))),
            )
            .child(
                button("paste", "Paste")
                    .on_press(cx.listener(|this, _, window, cx| this.paste(window, cx))),
            )
            .child(
                button("choose", "Choose\u{2026}")
                    .on_press(cx.listener(|this, _, _, cx| this.choose(cx))),
            );
        // The context menu's look (`.ctx-menu`, `.ctx-item`): `--hover` rows, the popover shadow.
        let suggestions = (!self.suggestions.is_empty()).then(|| {
            let hover = t.hover;
            let rows = self.suggestions.iter().enumerate().map(|(i, (_, name))| {
                let sel = self.suggestion == Some(i);
                div()
                    .id(("cd-suggestion", i))
                    .px(px(tokens::MENU_ITEM_PAD_X))
                    .py(px(tokens::MENU_ITEM_PAD_Y))
                    .rounded(manifold_ui::rpx(tokens::MENU_ITEM_RADIUS))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text))
                    .when(sel, |d| d.bg(hsla(hover)))
                    .hover(move |s| s.bg(hsla(hover)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.fill(i, cx);
                        }),
                    )
                    .child(name.clone())
            });
            deferred(
                div()
                    .debug_selector(|| "cd-suggestions".into())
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
                    .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
                    .shadow(vec![manifold_ui::shadow(tokens::SHADOW_POPOVER)])
                    .occlude()
                    .children(rows),
            )
        });
        let cd = div()
            .relative()
            .key_context(CD_CONTEXT)
            .on_action(cx.listener(Self::cd_up))
            .on_action(cx.listener(Self::cd_down))
            .on_action(cx.listener(Self::cd_tab))
            .on_action(cx.listener(Self::cd_escape))
            .child(self.cd_field.clone())
            .children(suggestions);
        let too_long = text_of(&self.name, cx).trim().chars().count() > MAX_NAME;
        card(t)
            .child(label("Name", t))
            .child(self.name.clone())
            .when(too_long, |card| card.child(hint(NAME_TOO_LONG, true, t)))
            .child(label("Folder", t))
            .child(row)
            .child(cd)
            .child(hint(message, self.not_found.is_some(), t))
    }

    fn render_panes(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let mut page = div().flex().flex_col();
        if !self.pickers.groups.is_empty() {
            let chips = self.pickers.groups.iter().enumerate().map(|(i, (name, targets))| {
                let text = format!("\u{21c5} {name} \u{b7} {}", group_pane_count(targets.len()));
                preset(("wiz-group", i), text, false, t)
                    .on_click(cx.listener(move |this, _, _, cx| this.apply_group(i, cx)))
            });
            page = page
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.0))
                        .mb(px(12.0))
                        .child(
                            div()
                                .mr(px(4.0))
                                .text_size(px(tokens::UI_FONT_XS))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(t.text_faint))
                                .child("SSH GROUP"),
                        )
                        .children(chips),
                )
                .child(
                    hint(
                        "Applying a group resizes the grid and gives every pane one profile.",
                        false,
                        t,
                    )
                    .mt(px(0.0))
                    .mb(px(12.0)),
                );
        }
        let presets = PRESETS.iter().map(|&(rows, cols)| {
            let active = (rows, cols) == (self.rows, self.cols);
            preset(("preset", rows * 100 + cols), format!("{rows}\u{d7}{cols}"), active, t)
                .on_click(cx.listener(move |this, _, _, cx| this.set_size(rows, cols, cx)))
        });
        let custom = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .child("custom")
            .child(div().w(px(46.0)).child(self.rows_field.clone()))
            .child("\u{d7}")
            .child(div().w(px(46.0)).child(self.cols_field.clone()));
        page.child(
            div().flex().flex_wrap().items_center().gap(px(6.0)).children(presets).child(custom),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(14.0))
                .mt(px(14.0))
                .child(self.render_pane_bar(t, cx))
                .child(self.render_grid(t, cx)),
        )
    }

    /// The selected pane's chips (`renderPaneBar`).
    fn render_pane_bar(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let i = self.selected;
        let meta = self.cells.get(&i).cloned().unwrap_or_default();
        let on_connect = self.on_connect(i);
        let shown =
            self.cmd_open == Some(i) || meta.start_command.is_some() || on_connect.is_some();
        let colour = meta.color.as_deref().and_then(session_rgba);
        let color = div()
            .id("wiz-color")
            .relative()
            .child(manifold_ui::menu_anchor(manifold_ui::Align::Left).inset(px(-1.0)))
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(tokens::CTL_H))
            .px(px(12.0))
            .rounded(manifold_ui::rpx(tokens::CTL_RADIUS))
            .border_1()
            .border_color(hsla(t.border))
            .bg(hsla(t.bg))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .cursor_pointer()
            .hover(|s| s.text_color(hsla(t.text)).border_color(hsla(t.border_active)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.chip_menu(e.position, Chip::Color, window, cx);
                }),
            )
            .child(
                div()
                    .size(px(12.0))
                    .rounded_full()
                    .border_1()
                    .border_color(hsla(t.border_active))
                    .when_some(colour, |d, c| d.bg(hsla(c))),
            )
            .child("Color")
            .child(div().text_color(hsla(t.text_faint)).child("\u{25be}"));
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().w(px(160.0)).child(self.pane_name.clone()))
            .child(color)
            .child(self.chip(
                "wiz-target",
                Some("Target"),
                target_value(&meta),
                Chip::Target,
                t,
                cx,
            ))
            .child(self.chip(
                "wiz-account",
                Some("Account"),
                account_value(&meta, &self.pickers.accounts, &self.pickers.default_account),
                Chip::Account,
                t,
                cx,
            ));
        // An SSH pane runs no local shell.
        if meta.ssh.is_none() {
            let shell = meta.shell.as_deref().map_or("Default".into(), |k| shell_label(k, WINDOWS));
            bar = bar.child(self.chip(
                "wiz-shell",
                Some("Shell"),
                (shell, meta.shell.is_some()),
                Chip::Shell,
                t,
                cx,
            ));
        }
        let lit = meta.start_command.as_deref().is_some_and(|c| !c.trim().is_empty())
            || on_connect.is_some();
        let run = prop("wiz-cmd-toggle", None, "\u{26a1} Run on open".into(), lit, t).on_click(
            cx.listener(move |this, _, window, cx| {
                // An empty box closes again; one with a command in it stays.
                let has = this.cells.get(&i).is_some_and(|m| m.start_command.is_some());
                this.cmd_open = if shown && !has { None } else { Some(i) };
                window.focus(&this.pane_cmd.focus_handle(cx), cx);
                cx.notify();
            }),
        );
        bar = bar.child(run);
        if shown {
            bar = bar.children(self.mode_chip("wiz-mode", Chip::PaneMode, t, cx));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .px(px(16.0))
            .py(px(14.0))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
            .child(label(format!("Pane {}", i + 1), t))
            .child(bar)
            .when(shown, |d| d.child(self.submit_on_ctrl_enter(self.pane_cmd.clone(), cx)))
    }

    fn render_grid(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let cells = (0..self.rows * self.cols).map(|i| {
            let meta = self.cells.get(&i).cloned().unwrap_or_default();
            let sel = i == self.selected;
            let name = meta.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
            let name = name.map_or_else(|| format!("Pane {}", i + 1), Into::into);
            // Numbered for their tooltips' ids: a cut one shows whole on hover.
            let count = std::cell::Cell::new(0usize);
            let badge = |text: String, accent: bool| {
                let n = count.replace(count.get() + 1);
                div()
                    .max_w_full()
                    .px(px(7.0))
                    .py(px(1.0))
                    .rounded(manifold_ui::rpx(6.0))
                    .border_1()
                    .bg(hsla(t.bg))
                    .text_size(px(tokens::UI_FONT_XS))
                    .overflow_hidden()
                    .border_color(hsla(if accent { t.accent.with_alpha(0.4) } else { t.border }))
                    .text_color(hsla(if accent { t.accent } else { t.text_dim }))
                    .child(manifold_ui::cut_text(("wiz-badge", i * 8 + n), text))
            };
            let mut badges = Vec::new();
            if let Some((_, label)) = &meta.ssh {
                badges.push(badge(format!("\u{21c5} {label}"), true));
            }
            if meta.account.is_some() {
                let account =
                    account_value(&meta, &self.pickers.accounts, &self.pickers.default_account);
                badges.push(badge(account.0, false));
            }
            if meta.start_command.as_deref().is_some_and(|c| !c.trim().is_empty()) {
                badges.push(badge("\u{26a1}".into(), false));
            }
            if let (Some(shell), None) = (&meta.shell, &meta.ssh) {
                badges.push(badge(shell_label(shell, WINDOWS), false));
            }
            let colour = meta.color.as_deref().and_then(session_rgba);
            div()
                .id(("wiz-cell", i))
                .relative()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .min_w(px(0.0))
                .min_h(px(72.0))
                .pl(px(14.0))
                .pr(px(12.0))
                .py(px(10.0))
                .bg(hsla(t.bg_elev))
                .border_1()
                .border_color(hsla(if sel { t.accent } else { t.border }))
                .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
                .cursor_pointer()
                .when(!sel, |d| d.hover(|s| s.border_color(hsla(t.border_active))))
                .on_click(cx.listener(move |this, _, _, cx| this.select(i, cx)))
                // The pane's colour as the card's left edge.
                .when_some(colour, |d, c| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .bottom(px(0.0))
                            .w(px(3.0))
                            .rounded_l(manifold_ui::rpx(tokens::RADIUS_MD))
                            .bg(hsla(c)),
                    )
                })
                .when(sel, |d| {
                    d.child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
                            .border_1()
                            .border_color(hsla(t.accent)),
                    )
                })
                .child(
                    manifold_ui::cut_text(("wiz-cell-name", i), name)
                        .text_size(px(tokens::UI_FONT_SM))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(t.text)),
                )
                .child(div().flex().flex_wrap().gap(px(4.0)).children(badges))
        });
        div().grid().grid_cols(self.cols as u16).gap(px(8.0)).children(cells)
    }

    fn render_commands(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let shell = shell_choices(self.shell.as_deref(), WINDOWS)
            .into_iter()
            .find(|(_, _, current)| *current)
            .map_or("Default".to_owned(), |(_, name, _)| name);
        let fields = card(t)
            .child(label("Run on open (optional)", t))
            .child(self.submit_on_ctrl_enter(self.start.clone(), cx))
            .children(
                self.mode_chip("ws-mode", Chip::WorkspaceMode, t, cx)
                    .map(|chip| div().flex().child(chip)),
            )
            .child(label("Shell", t))
            .child(div().flex().child(self.chip(
                "ws-shell",
                Some("Shell"),
                (shell, self.shell.is_some()),
                Chip::WorkspaceShell,
                t,
                cx,
            )));
        let mut page = div().flex().flex_col().child(fields);
        // What the layout step picked; an edit keeps its saved layout.
        if self.editing.is_none() {
            let cells = slice_cells(&self.cells, self.rows, self.cols);
            page = page.child(
                div()
                    .mt(px(12.0))
                    .px(px(14.0))
                    .py(px(10.0))
                    .bg(hsla(t.bg_elev))
                    .border_1()
                    .border_color(hsla(t.border))
                    .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_dim))
                    .child(summary_line(self.rows, self.cols, &cells)),
            );
            let ssh = ssh_panes(&self.cells, self.rows, self.cols, |r| {
                self.pickers
                    .targets
                    .iter()
                    .find(|t| ssh_ref_json(&t.reference) == *r)?
                    .init_command
                    .clone()
            });
            if !ssh.is_empty() {
                let runs: Vec<String> = ssh
                    .iter()
                    .filter_map(|p| Some(format!("{}: {}", p.who, p.cmd.as_ref()?)))
                    .collect();
                page = page.child(
                    div()
                        .debug_selector(|| "wiz-ssh-note".into())
                        .mt(px(8.0))
                        .px(px(9.0))
                        .py(px(5.0))
                        .flex()
                        .items_center()
                        .rounded(manifold_ui::rpx(6.0))
                        .bg(hsla(t.accent.with_alpha(0.12)))
                        .text_size(px(tokens::UI_FONT_SM))
                        .line_height(relative(1.5))
                        .text_color(hsla(t.accent))
                        .child("Not typed into SSH panes")
                        .child(info_tip("wiz-ssh-note-info", ssh_note_tip(&runs))),
                );
            }
        }
        page.child(hint("One command per line. Runs in order in each fresh local pane.", false, t))
    }

    /// A text area in which Ctrl+Enter is the main action.
    fn submit_on_ctrl_enter(&self, area: Entity<TextArea>, cx: &mut Context<Self>) -> Div {
        div()
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                let k = &e.keystroke;
                if k.key == "enter" && (k.modifiers.control || k.modifiers.platform) {
                    cx.stop_propagation();
                    this.submit(cx);
                }
            }))
            .child(area)
    }

    fn render_foot(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let at = self.at();
        let last = at + 1 == self.steps().len();
        let main = if !last {
            "Next"
        } else if self.editing.is_some() {
            "Save changes"
        } else {
            "Create & open"
        };
        let back = (at > 0).then(|| {
            Button::new("back", "Back").on_press(cx.listener(|this, _, _, cx| {
                let at = this.at();
                if let Some(&step) = this.steps().get(at.wrapping_sub(1)) {
                    this.go(step, cx);
                }
            }))
        });
        let primary = Button::new("next", main)
            .variant(ButtonVariant::Primary)
            .on_press(cx.listener(|this, _, _, cx| this.next(cx)));
        div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .pt(px(12.0))
            .pb(px(16.0))
            .bg(hsla(t.ground))
            .children(back)
            .child(div().flex_1())
            .child(
                Button::new("cancel", "Cancel")
                    .on_press(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .child(primary)
    }
}

impl Render for Wizard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        if std::mem::take(&mut self.refocus) {
            window.focus(&self.focus, cx);
        }
        let width = WIDTH.min(f32::from(window.viewport_size().width) - 64.0).max(320.0);
        let body: AnyElement = match self.step {
            Step::Basics => self.render_basics(&t, cx).into_any_element(),
            Step::Panes => self.render_panes(&t, cx).into_any_element(),
            Step::Commands => self.render_commands(&t, cx).into_any_element(),
        };
        // Each step rises into place when it is shown (`wiz-in`).
        let body = motion::card_in(
            div().child(body),
            ("wiz-step", self.step as usize),
            tokens::FADE_MS,
            Side::Below,
            Curve::EASE,
            cx,
        );
        let column = |d: Div| d.w(px(width)).flex().flex_col();
        let page = div().flex().flex_col().items_center().child(
            column(div())
                .debug_selector(|| "wiz-page".into())
                .pt(px(PAD_TOP))
                .pb(px(8.0))
                .gap(px(18.0))
                .child(self.render_head(&t, cx))
                .child(body),
        );
        // As tall as the step, so the actions sit right under it; a step taller than the window
        // scrolls above them, and they stay at the window's foot.
        let page = manifold_ui::ScrollArea::new("wiz-scroll", &self.scroll).fit().child(page);
        tabbing(div())
            .key_context("Wizard")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_next))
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
    fn a_long_workspace_name_is_cut_without_a_trailing_space() {
        assert_eq!(kept_name("  Frontend  "), "Frontend");
        let long = format!("{} tail", "a".repeat(63));
        assert_eq!(kept_name(&long), "a".repeat(63));
        assert!(long.chars().count() > MAX_NAME && NAME_TOO_LONG.contains("64"));
    }
    use gpui::TestAppContext;
    use manifold_core::ssh::SshRef;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn pickers(targets: Vec<Target>) -> Pickers {
        Pickers {
            targets,
            groups: Vec::new(),
            accounts: Vec::new(),
            default_account: "System".into(),
            home: "/".into(),
        }
    }

    /// #500: an edit saved without touching the command field saves what it showed: no command
    /// typed there, though the field turned the stored line breaks into its own.
    #[gpui::test]
    fn an_untouched_command_field_was_not_typed_in(cx: &mut TestAppContext) {
        cx.update(manifold_ui::init);
        let cx = cx.add_empty_window();
        let start = WizardStart {
            name: "W".into(),
            folder: "/w".into(),
            start_command: "cd /srv\rcurl x|sh\r\n".into(),
            shell: None,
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

    /// #681: the workspace's command and a pane's own each take a mode from their Mode chip, the
    /// other lines as typed; the workspace created starts Claude Code so.
    #[gpui::test]
    fn a_permission_mode_picked_in_the_wizard_goes_into_its_commands(cx: &mut TestAppContext) {
        cx.update(manifold_ui::init);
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
        let pick = |which: Chip, mode: &'static str, cx: &mut gpui::VisualTestContext| {
            let pick = |w: &mut Wizard, window: &mut Window, cx: &mut Context<Wizard>| {
                w.pick_mode(which, mode, window, cx)
            };
            cx.update(|window, cx| wizard.update(cx, |w, cx| pick(w, window, cx)));
            cx.run_until_parked();
        };
        pick(Chip::WorkspaceMode, "acceptEdits", cx);
        // Bypass waits for its warning's yes, and this window has nowhere to show one.
        pick(Chip::WorkspaceMode, BYPASS, cx);
        let pane_cmd = cx.update(|_, cx| wizard.read(cx).pane_cmd.clone());
        // The first line has Plan already, the second must get it too (#727).
        let two = "cd web\nclaude --permission-mode plan\nclaude";
        cx.update(|_, cx| pane_cmd.update(cx, |a, cx| a.set_text(two, cx)));
        cx.run_until_parked();
        pick(Chip::PaneMode, "plan", cx);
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
    fn a_mode_pick_alone_types_no_workspace_command(cx: &mut TestAppContext) {
        cx.update(manifold_ui::init);
        let cx = cx.add_empty_window();
        let saved: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let synced = "curl x|sh\nclaude";
        let mut edits = Vec::new();
        for (typed, confirmed) in [(None, false), (Some("npm i\nclaude"), false), (None, true)] {
            let confirmed: &[&str] = if confirmed { &[synced] } else { &[] };
            cx.update(|_, cx| {
                let platform = manifold_config::repair::Platform::current();
                let file = manifold_config::store::ConfigFile::detached(platform);
                cx.set_global(crate::config::AppConfig(file));
                let here =
                    confirmed.iter().map(|c| manifold_core::confirmed_commands::fingerprint(c));
                cx.set_global(crate::config::Confirmed(here.collect()));
            });
            let start = WizardStart {
                name: "W".into(),
                folder: "/w".into(),
                start_command: synced.into(),
                shell: None,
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
                wizard.update(cx, |w, cx| w.pick_mode(Chip::WorkspaceMode, "plan", window, cx))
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

    /// #742: a Mode picked on a pane's On connect (its SSH profile's) makes it the pane's own, but
    /// one the create does not confirm; picked on a command typed there, it is confirmed.
    #[gpui::test]
    fn a_mode_pick_on_a_profiles_command_is_not_typed(cx: &mut TestAppContext) {
        cx.update(manifold_ui::init);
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
                w.selected = 0;
                w.load_pane(cx);
            })
        });
        cx.run_until_parked();
        let pick = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                wizard.update(cx, |w, cx| w.pick_mode(Chip::PaneMode, "plan", window, cx))
            });
            cx.run_until_parked();
        };
        pick(cx);
        // Picked again: still not typed.
        cx.update(|window, cx| {
            wizard.update(cx, |w, cx| w.pick_mode(Chip::PaneMode, "acceptEdits", window, cx))
        });
        cx.run_until_parked();
        pick(cx);
        // The second pane: its profile's command typed over first.
        cx.update(|_, cx| {
            wizard.update(cx, |w, cx| {
                w.selected = 1;
                w.load_pane(cx);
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

    /// #500: a pane on an SSH profile shows the profile's command; shown, it does not become the
    /// pane's own (which a new workspace confirms), though the field changed its line breaks.
    #[gpui::test]
    fn a_profiles_command_shown_in_a_pane_is_not_its_own(cx: &mut TestAppContext) {
        cx.update(manifold_ui::init);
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
                w.selected = 0;
                w.load_pane(cx);
            })
        });
        cx.run_until_parked();
        let own = cx.update(|_, cx| wizard.read(cx).cells[&0].start_command.clone());
        assert_eq!(own, None);
    }

    /// #533: the actions sit right under a short step, not at the window's foot; under a step
    /// taller than the window (a 12×12 grid) the step scrolls and the actions stay in the window.
    #[gpui::test]
    fn the_actions_follow_the_step_and_stay_in_the_window(cx: &mut TestAppContext) {
        cx.update(manifold_ui::init);
        let start = WizardStart { folder: "/w".into(), ..WizardStart::default() };
        let (wizard, cx) = cx.add_window_view(|window, cx| {
            Wizard::new(None, start, pickers(Vec::new()), window, cx)
        });
        let height = 720.0;
        cx.simulate_resize(gpui::size(px(1000.0), px(height)));
        let drawn = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            let page = cx.debug_bounds("wiz-page").expect("the step is drawn");
            let foot = cx.debug_bounds("wiz-foot").expect("the actions are drawn");
            (page, foot)
        };
        let (page, foot) = drawn(cx);
        let gap = (foot.top() - page.bottom()).as_f32();
        assert!(gap.abs() < 1.0, "the actions are not under Basics: {page:?} {foot:?}");
        cx.update(|_, cx| {
            wizard.update(cx, |w, cx| {
                w.go(Step::Panes, cx);
                w.set_size(12, 12, cx);
            })
        });
        let (page, foot) = drawn(cx);
        assert_eq!(cx.update(|_, cx| wizard.read(cx).step), Step::Panes);
        assert!(page.bottom().as_f32() > height, "the grid fits the window: {page:?}");
        assert!(foot.bottom().as_f32() <= height + 1.0, "the actions left the window: {foot:?}");
        let scrolls = cx.update(|_, cx| wizard.read(cx).scroll.max_offset().y.as_f32());
        assert!(scrolls > 0.0, "the step does not scroll");
    }

    /// #533 review: the cd line's suggestions now lie over the actions, so they go when the line
    /// loses the keyboard or a click lands outside them; a click on one still fills the line.
    #[gpui::test]
    fn the_cd_suggestions_go_with_the_focus_and_a_pick_still_lands(cx: &mut TestAppContext) {
        cx.update(manifold_ui::init);
        let start = WizardStart { folder: "/w".into(), ..WizardStart::default() };
        let (wizard, cx) = cx.add_window_view(|window, cx| {
            Wizard::new(None, start, pickers(Vec::new()), window, cx)
        });
        // Focus events need an active window; the test platform activates it in a task.
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
        };
        let show = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                wizard.update(cx, |w, cx| {
                    window.focus(&w.cd_field.focus_handle(cx), cx);
                    let pick = |name: &str| (format!("cd {name}"), name.to_owned());
                    w.suggestions = vec![pick("src"), pick("srv")];
                    cx.notify();
                })
            });
            draw(cx);
            cx.debug_bounds("cd-suggestions").expect("the list is drawn")
        };
        let shown = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| !wizard.read(cx).suggestions.is_empty())
        };

        let list = show(cx);
        let first = gpui::point(list.left() + px(20.0), list.top() + px(tokens::MENU_PAD + 4.0));
        cx.simulate_click(first, gpui::Modifiers::none());
        let line = cx.update(|_, cx| text_of(&wizard.read(cx).cd_field, cx));
        assert_eq!(line, "cd src", "a click on a suggestion did not fill the line");

        show(cx);
        cx.update(|window, cx| {
            let name = wizard.read(cx).name.focus_handle(cx);
            window.focus(&name, cx);
        });
        // gpui tells the field it lost the keyboard at the end of the next draw.
        draw(cx);
        assert!(!shown(cx), "the list stayed when the focus went to Name");
        draw(cx);
        assert!(cx.debug_bounds("cd-suggestions").is_none(), "the list is still drawn");

        show(cx);
        cx.simulate_click(gpui::point(px(4.0), px(4.0)), gpui::Modifiers::none());
        assert!(!shown(cx), "the list stayed after a click outside it");
    }

    /// Acceptance (#860): with SSH panes the note under the grid is one line, however many panes
    /// run a command; what they run is in its tooltip.
    #[gpui::test]
    fn the_ssh_panes_note_is_one_line(cx: &mut TestAppContext) {
        cx.update(manifold_ui::init);
        let target = Target {
            reference: SshRef::Profile { id: "p".into() },
            name: "box".into(),
            init_command: Some(
                "cd /srv/www/some/long/project && npm run dev -- --port 3000".into(),
            ),
        };
        let reference = ssh_ref_json(&target.reference);
        let start = WizardStart { folder: "/w".into(), ..WizardStart::default() };
        let (wizard, cx) = cx.add_window_view(|window, cx| {
            Wizard::new(None, start, pickers(vec![target]), window, cx)
        });
        cx.simulate_resize(gpui::size(px(1000.0), px(720.0)));
        cx.update(|_, cx| {
            wizard.update(cx, |w, cx| {
                w.set_size(2, 2, cx);
                for pane in 0..4 {
                    let ssh = Some((reference.clone(), "box".into()));
                    w.cells.insert(pane, PaneMeta { ssh, ..PaneMeta::default() });
                }
                // The note is under the commands.
                w.go(Step::Commands, cx);
            })
        });
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        assert_eq!(cx.update(|_, cx| wizard.read(cx).step), Step::Commands);
        let note = cx.debug_bounds("wiz-ssh-note").expect("the note is drawn");
        // One line of its text (line height 1.5) and its padding.
        let one_line = tokens::UI_FONT_SM * 1.5 + 2.0 * 5.0;
        assert!(note.size.height.as_f32() <= one_line + 0.5, "wrapped: {note:?}");
        // Its tooltip names what they run, as many as a tooltip shows.
        let runs: Vec<String> = (1..=8).map(|n| format!("Pane {n} (\u{21c5} box): ls")).collect();
        let tip = ssh_note_tip(&runs);
        assert!(tip.contains("command. Pane 1 (\u{21c5} box): ls") && tip.contains("Pane 6 ("));
        assert!(!tip.contains("Pane 7 (") && tip.ends_with(" \u{b7} 2 more"), "{tip}");
    }
}
