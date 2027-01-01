//! The window's content: the title bar, the sidebar with the projects, the strip with the tabs of
//! the checkout the user is in, and the active tab's panes as cards on the darker ground, laid out
//! from `trunkr_core::layout`. Owns the panes and decides which one is active.

mod about;
mod accounts;
mod agent;
mod agent_asks;
mod agent_folder;
mod agent_place;
mod all_pages;
mod apply;
mod areas;
mod auto_account;
mod awake;
mod block_pane;
mod boot;
mod browser;
mod card;
mod cat;
pub(crate) mod chat;
mod chat_ground;
mod chat_picks;
mod chat_unsent;
pub(crate) mod chat_ways;
mod chord_hud;
mod close_many;
pub(crate) mod come_back;
mod context;
mod continue_with;
mod conversation;
pub(crate) mod earlier;
mod failover;
pub(crate) mod first_steps;
pub(crate) mod found;
mod git;
mod gliding;
mod handoff;
mod helpers;
mod hints;
mod home;
mod host_paste;
#[cfg(test)]
mod keyboard;
mod later;
pub(crate) mod library;
mod limits;
mod link_ways;
mod memory;
mod messages;
mod names;
pub(crate) mod onboarding;
mod overview;
mod own_windows;
mod page_home;
mod page_pick;
mod page_says;
mod page_tools;
mod page_ways;
mod pages_beside;
mod pane_agent;
mod parts;
mod plans;
mod programs;
pub(crate) mod projects;
mod prompts;
mod pulse;
mod quiet;
mod quit;
mod quote;
mod round;
mod saved;
mod send;
mod server_folder;
mod servers;
mod settings;
mod settings_account;
mod settings_admin;
mod settings_sync;
mod show_page;
pub(crate) mod side_panel;
mod sidebar;
mod ssh_exit;
mod ssh_menu;
pub(crate) mod start;
mod tab_numbers;
mod tab_strip;
mod tearoff;
mod titlebar;
mod titles;
pub(crate) mod tour;
pub(crate) mod unsaved;
mod whats_new;

pub(crate) use git::{
    GitAllOfBranch, GitFetch, GitHistory, GitPull, GitPullRequest, GitPush, SwitchBranch,
    WriteCommit, branch_check, service_on as git_on,
};
pub(crate) use memory::bindings as memory_bindings;
pub(crate) use projects::bindings as project_bindings;
pub use settings::{OpenSettings, bindings as settings_bindings};
pub(crate) use settings::{found_settings, page_failed, page_icon};
pub use side_panel::{ShowSideTab, ToggleSidePanel};
pub(crate) use sidebar::{BUTTON, ROW, nav_button, row_button, swap};
pub(crate) use tab_strip::doc_icon;

pub use all_pages::{AllPages, OpenPage};
pub(crate) use all_pages::{NAME as PAGES, found_pages};
pub use browser::SplitBrowser;
pub use earlier::EarlierConversations;
pub use messages::{Message, done_elsewhere, say, say_in_main};
pub use overview::ShowOverview;
pub use pane_agent::NewAgent;
pub use prompts::{OpenPrompts, UsePrompt};
pub(crate) use pulse::state_mark;
pub(crate) use saved::pick_relink;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    Action, AnyElement, AnyView, AnyWindowHandle, Bounds, Context, Div, DragMoveEvent, ElementId,
    Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, SharedString, Subscription, Task, Window, actions,
    canvas, div, prelude::*, px, relative,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use trunkr_config::repair::Config;
use trunkr_config::store::Saver;
use trunkr_core::agents::AgentDef;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::dialog::{Ends, Running, close_question, quit_question_with};
use trunkr_core::doc_tabs::DocKind;
use trunkr_core::flags::Flags;
use trunkr_core::frame_size::FrameSize;
use trunkr_core::keep_terminals::KeepTerminals;
use trunkr_core::layout::{self, Dir, PaneId, Rect, TabKey, Tabs, Toward, drag_pair, neighbor};
use trunkr_core::palette::ThemeId;
use trunkr_core::pane_drop::DropZone;
use trunkr_core::picker::{ActionState, Flag};
use trunkr_core::projects::{self as kept_projects, Place};
use trunkr_core::session;
use trunkr_core::shell::{PaneLaunch, ShellKind};
use trunkr_core::sidebar::{PanelDrag, SidebarDrag};
use trunkr_core::timers::{EscPair, EscPress};
use trunkr_core::tree::{self, Node};
use trunkr_core::window_place::WindowPlace;
use trunkr_core::zoom::{DEFAULT_FONT_SIZE, ZoomIntent, clamp_font_size, clamp_to_range};
use trunkr_discord::View;
use trunkr_pulse::agent_session::{
    Thread, resume_sessions_on, with_agent_sessions, with_left_states,
};
use trunkr_pulse::bell::Target;
use trunkr_pulse::failover::Promise;
use trunkr_pulse::state::AgentState;
use trunkr_ui::motion;
use trunkr_ui::{InlineEdit, InlineEditEvent, OverlayHost, agree, chrome, confirm, hsla, ui_font};

use crate::config::AppConfig;
use crate::launch::Launcher;
use crate::pane::{Find, PaneEvent, Shell, TerminalView};
use crate::picker::{For, Picker, PickerEvent};

actions!(
    workspace,
    [
        NewTab,
        CloseTab,
        NextTab,
        PrevTab,
        SplitRight,
        SplitDown,
        ClosePane,
        FocusLeft,
        FocusRight,
        FocusUp,
        FocusDown,
        NextPane,
        PrevPane,
        ToggleMaximize,
        EvenPanes,
        SwapLeft,
        SwapRight,
        SwapUp,
        SwapDown,
        ToggleSidebar,
        ReopenTab,
        FlipSplit,
        NextWaiting
    ]
);

/// Switches every pane to the theme with this id (e.g. `"light"`), without saving it. Saving
/// belongs to the picker in Settings (#23); `--actions` runs on the user's real config and must not
/// change it.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct SetTheme {
    pub id: String,
}

/// Switches the pane frame to `compact`, `normal` or `large` (`settings.frameSize`) without
/// saving it, as SetTheme: the picker in Settings (#23) will save it.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct SetFrameSize {
    pub size: String,
}

// Home, the projects and the Ctrl+K picker reach each other through these actions, so none calls
// into another's module.
actions!(
    workspace,
    [
        OpenHome,
        AddProject,
        AddServerProject,
        CloneRepository,
        ConnectServer,
        AddServer,
        ProjectNote,
    ]
);

// What Ctrl+K and the keys do where the user is: in the chosen project, and from its row to the next.
actions!(
    workspace,
    [
        NewWorktree,
        NextWorktree,
        PrevWorktree,
        NewSavedTab,
        HideProject,
        RenameProject,
        RemoveWorktree,
        RenameTab,
        RenamePane,
        StartAgain,
        WaitingGoOn
    ]
);

// Where the keyboard goes: into the list of projects, into the right panel, on the messages, on the
// menu of the pane it is in.
actions!(workspace, [GoToProjects, GoToPanel, OpenMessages, OpenPaneMenu, ShowPlans]);
actions!(workspace, [ContinueWith, SwitchAccount]);

/// Settings on the page called `page`, at its row `row`: what Ctrl+K found there.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = workspace, no_json)]
pub struct ShowSetting {
    pub page: &'static str,
    pub row: Option<&'static str>,
    /// What Ctrl+K called it and where it said it is: of many themes, which.
    pub name: String,
    pub place: String,
}

/// Shows the tab with this number in the strip, from 1 ([`tab_numbers`]).
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct ShowTabNumber {
    pub number: usize,
}

/// Opens the Ctrl+K picker (#16), its field filled with `query`.
#[derive(Clone, Default, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct OpenPicker {
    #[serde(default)]
    pub query: String,
}

/// Opens the saved tab `id`, or selects it while it is open (#15).
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct OpenWorkspace {
    pub id: String,
}

/// Goes to the open pane `id`, in its tab or its own window (the Ctrl+K picker, #276).
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct ShowPane {
    pub id: PaneId,
}

/// Adds a pane to an open workspace, selecting it first even when another tab is active.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = workspace)]
pub struct NewWorkspacePane {
    pub id: String,
}

/// The wizard on the saved workspace `id`: its name, folder, start command and shell (#15).
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct EditWorkspace {
    pub id: String,
}

/// A new tab with a shell in `path`, which joins the recent folders (#14): Home's folders and
/// the picker's.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct OpenFolder {
    pub path: String,
}

// The picker's "Find": the active pane's find bar, as Ctrl+F there opens it.
actions!(workspace, [FindInPane]);
// The picker's "Clear terminal": as the terminal's own menu does it.
actions!(workspace, [ClearTerminal]);
// The search's and a tab's menu's.
actions!(workspace, [CloseOthers, CloseFinished]);
// The picker's "Select all text", likewise.
actions!(workspace, [SelectTerminal]);

/// A new tab with one SSH pane on `target` (a leaf's `ssh`), titled `name`: the picker's SSH rows.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct OpenSsh {
    pub target: serde_json::Value,
    pub name: String,
}

/// A new tab with one pane in the folder `folder` of the server of SSH profile `profile`: with the
/// agent `agent` (`trunkr_core::agents`), else a terminal.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct OpenOnServer {
    pub profile: String,
    pub folder: String,
    #[serde(default)]
    pub agent: Option<String>,
}

/// Pane `pane` restarts on `target` (a leaf's `ssh`) named `name`, after the question its
/// target list asks: a pick in that list's "All SSH targets…" (#606).
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct SwitchPaneSsh {
    pub pane: PaneId,
    pub target: serde_json::Value,
    pub name: String,
}

/// The gap between the cards and around them (`--pane-gutter`). A gap between two cards, and the
/// one beside the sidebar, is that divider's grip.
const GUTTER: f32 = trunkr_core::window_layout::GAP;
/// A card's corner (`--radius-md`).
const CARD_RADIUS: f32 = tokens::RADIUS_MD;
/// How often the session is saved if it changed (`setInterval(persist, 5000)`).
const AUTOSAVE_EVERY: Duration = Duration::from_secs(5);
/// The message when the autosave could not write the config: it tries again every tick.
const SAVE_FAILED: &str = "Could not be saved. Retrying";
const SIGNED_OUT: &str = "Signed out. Sync is paused";
/// How long the zoom keys rest before the global font size is saved (#201).
const FONT_SAVE_DELAY: Duration = Duration::from_millis(500);
/// The boot screen goes at the latest after this, output or not (`BOOT_WATCHDOG_MS`).
const BOOT_WATCHDOG: Duration = Duration::from_secs(15);
/// The boot screen's fade, in ms at normal speed (`trunkr_ui::motion`).
const BOOT_FADE_MS: u64 = 250;

/// What comes back with a pane the user closed, beside its leaf.
#[derive(Default)]
struct Kept {
    /// The conversation its agent was in, or that waited there.
    talk: Option<Thread>,
    /// The prompts of the user's that still waited for its agent, from an older version.
    queued: Vec<String>,
    /// The pane it was, whose chat may have left something ([`Workspace::leave_unsent`]).
    was: Option<PaneId>,
    /// What its agent goes on by after its limit, which closing it takes back.
    promise: Option<Promise>,
}

struct Pane {
    view: Entity<TerminalView>,
    /// Its own picks, which a split passes on.
    launch: PaneLaunch,
    /// The agent its start command starts ([`Workspace::agent_of`]).
    by_line: Option<&'static AgentDef>,
    /// The folder its shell started in, which its header's tooltip names.
    cwd: PathBuf,
    /// What git says of its folder, for its menu.
    git: git::PaneGit,
    /// What it announced of its agent's status, and how long that waits on the user.
    pulse: pulse::PanePulse,
    /// Why it runs without its Claude account, which its header's tooltip says.
    account_error: Option<String>,
    /// Its agent's model and the rest its header's tooltip and its menu say.
    agent: agent::PaneAgent,
    /// Whether its agent met the limit of its plan.
    limit: limits::PaneLimit,
    /// An SSH pane's target, which its header's tooltip names in place of the folder.
    ssh_label: Option<String>,
    /// Where its saved SSH profile connected as it started (`ssh::connection_of`): an image is
    /// pasted to that host only while the profile still connects so (#764).
    ssh_connection: Option<serde_json::Value>,
    /// Its ssh is through the login ([`Workspace::look_for_logins`]).
    logged_in: bool,
    /// Why this pane did not start, or this SSH pane connect ([`Shell::start_pane`]).
    refusal: Option<String>,
    /// When its shell (its connection) started.
    started: std::time::Instant,
    /// The command it started without, not confirmed here (#500), until its card is answered.
    held: Option<String>,
    /// What its header says after its name.
    hints: hints::Hints,
    /// What it is called while nobody named it and its shell runs nothing: the shell, or the server
    /// it is on.
    shell: SharedString,
    _events: Subscription,
}

impl Pane {
    /// Whether it is on the terminal `session` of server `profile`.
    fn is_on(&self, profile: &str, session: &str) -> bool {
        self.launch.ssh_session.as_deref() == Some(session)
            && self.launch.server_place().is_some_and(|at| at.profile == profile)
    }

    /// The SSH profile it is on, if it is on a saved one.
    fn server(&self) -> Option<String> {
        match trunkr_core::ssh::SshRef::from_json(self.launch.ssh.as_ref()?)? {
            trunkr_core::ssh::SshRef::Profile { id } => Some(id),
            _ => None,
        }
    }

    /// The server it is called after while nobody named it.
    fn named_after(&self) -> Option<&str> {
        named_after(&self.launch, self.ssh_label.as_deref())
    }
}

/// The server a pane that starts as `launch` is called after, `label` its target's name. One in a
/// folder there goes by what it runs, as a pane in a folder here.
fn named_after<'a>(launch: &PaneLaunch, label: Option<&'a str>) -> Option<&'a str> {
    label.filter(|_| launch.ssh.is_some() && launch.ssh_folder.is_none())
}

enum Drag {
    /// The divider after child `index` of split `split`: the two sizes beside it and the pointer
    /// as the drag started, and the room the split's children share (its length less dividers).
    /// `children` are the split's child ids then: a drag over a split that changed since (a pane
    /// closed, another split) ends instead of writing old sizes into it.
    Split {
        split: String,
        index: usize,
        dir: Dir,
        from: f32,
        sizes: (f64, f64),
        room: f32,
        children: Vec<String>,
    },
    /// The sidebar's divider.
    Sidebar(SidebarDrag),
    /// The right panel's divider.
    Panel(PanelDrag),
}

/// The boot screen: up until the first shell prints, then fading out, then gone.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Boot {
    Showing,
    Fading,
    Gone,
}

pub struct Workspace {
    tabs: Tabs,
    panes: HashMap<PaneId, Pane>,
    active: PaneId,
    activated: Activated,
    launcher: Launcher,
    focus: FocusHandle,
    /// The drags in flight, and the bounds they start from.
    drags: Drags,
    /// The chats of the panes that show one: over a restart too, with what waits in them.
    chats: HashMap<PaneId, Entity<crate::chat_pane::ChatView>>,
    unsent: chat_unsent::Unsents,
    picks: chat_picks::ChatPicks,
    /// Who was at work when the last run ended, and what this one writes down of that.
    comes_back: come_back::ComeBack,
    /// The folders the user said an agent may work in, for this run.
    trusted: HashSet<std::path::PathBuf>,
    /// Panes living in their own OS window.
    detached: tearoff::Detached,
    /// The window that owns this workspace, used when a detached pane comes home.
    main_window: AnyWindowHandle,
    /// Panes shown alone over their tab (Alt+Enter); at most one per tab, so a tab comes back
    /// the way it was left.
    maximized: HashSet<PaneId>,
    /// The right panel (Ctrl+J), its tabs, and the documents they opened.
    side: side_panel::SidePanel,
    /// The sidebar with the projects.
    sidebar: sidebar::SidebarState,
    /// The strip over the panes: where no chip of it lies, as drawn last.
    strip_free: Rc<Cell<Bounds<Pixels>>>,
    /// Where the whole strip was drawn last.
    strip_at: Rc<Cell<Bounds<Pixels>>>,
    strip_shift: tab_strip::Shift,
    /// How wide the body has the tab strip.
    strip_width: f32,
    /// The panes and the columns beside them on their way to another layout.
    gliding: gliding::Gliding,
    /// The wall of all panes, and the way to it and back.
    overview: overview::Overview,
    /// The dev servers the terminals run.
    servers: servers::Servers,
    /// The app's button in the taskbar.
    taskbar: crate::taskbar::Taskbar,
    /// The window's size as it was drawn last.
    window_size: (f32, f32),
    /// The panes this window draws, as of its last frame.
    on_screen: Vec<PaneId>,
    /// What the window's own title says now.
    window_title: String,
    /// The prompt library's column a pane shows (#940).
    prompt_column: prompts::PromptColumn,
    /// Where the port forwards' column is scrolled to (#940).
    forwards_scroll: gpui::ScrollHandle,
    /// The SFTP browser in this window, made the first time a pane shows it (#940); its own window
    /// is `open`'s.
    sftp_view: Option<Entity<crate::sftp::SftpWindow>>,
    /// The Git tab, told when what it may read changed.
    git_panel: Option<Entity<crate::git_panel::GitPanel>>,
    /// The Files tab, which a pane's clicked path opens in (#848).
    files: Option<Entity<crate::files_panel::FilesPanel>>,
    /// The Memory tab, whose unsaved note a quit names.
    memory: Option<Entity<memory::MemoryPanel>>,
    /// What floats over the window: flashes, tooltips, menus, dialogs.
    overlay: Entity<OverlayHost>,
    /// The pane a question stands in that asks whether to close it, and that question.
    closing: Option<(PaneId, trunkr_ui::CardHandle)>,
    /// The pane whose menu was opened last in this window, and that menu: its header's buttons
    /// stay while it is open.
    menu_of: Option<(PaneId, usize)>,
    /// The global font size (`settings.fontSize`): every pane's that has no size of its own.
    font_size: f32,
    /// A zoom's font size waiting to be saved ([`FONT_SAVE_DELAY`]).
    font_save: Option<Task<()>>,
    /// The settings as the window last took them over from the config.
    applied: apply::Applied,
    /// The chord HUD.
    hud: chord_hud::HudState,
    /// What else comes back with a closed tab or pane, by the pane it was in.
    closed_kept: HashMap<TabKey, HashMap<PaneId, Kept>>,
    boot: Boot,
    /// Home's page, built once and shown again: what it holds lives across shows.
    home: Entity<home::Home>,
    /// The Library's page, made when it first shows and kept from then on.
    library: Option<Entity<library::LibraryPage>>,
    /// The pane whose name is being typed in its header, and the field. While it is up, no
    /// workspace chord acts.
    renaming: Option<Rename>,
    /// The names panes had before the one they have now, the last one last ([`names`]).
    former_names: HashMap<PaneId, Vec<String>>,
    /// What tells panes apart that nobody named and that read the same ([`names`]). In memory only:
    /// at the next start they count from one again.
    numbers: std::cell::RefCell<names::Numbers>,
    /// The pages, windows and dialogs that are open.
    open: Open,
    autosave: Autosave,
    /// Where this window stands, for the next start (`ui.window`).
    window_place: Option<Value>,
    quit: Quit,
    /// Unsaved text the last run left, as the system ended it.
    left: unsaved::Left,
    /// Whether the account was signed in at the last state seen; `None` before the first, which
    /// never says "signed out".
    signed_in: Option<bool>,
    /// The open workspaces' saved layouts, and which synced folders this device lacks.
    saved: saved::Saved,
    /// The projects of those workspaces, and where the open tabs belong.
    projects: projects::Projects,
    /// Around the empty view of a checkout: the keyboard in it goes on to its first button.
    empty_focus: FocusHandle,
    /// A page drawn beside the sidebar, over all the rest: Home (#14), the wizard of a saved tab
    /// (#15).
    page: Option<AnyView>,
    /// The messages at the top right, and the bell that keeps them.
    messages: messages::Messages,
    plans: plans::PlansCard,
    /// The agents' open questions (#401, #410), one card each.
    asks: Vec<agent_asks::AgentAsk>,
    /// The pane whose card the pointer is over (#557): the other panes dim meanwhile.
    ask_hover: Option<PaneId>,
    /// Where their stack is scrolled, when the cards are taller than the window.
    asks_scroll: gpui::ScrollHandle,
    /// Where their stack at the top right was drawn last: the messages go under it (#688).
    asks_at: Rc<Cell<Bounds<Pixels>>>,
    /// Where that stack began in the last frame, while it held a card.
    asks_began: Option<(f32, f32)>,
    /// The card under the update pill (#685).
    update_notice: titlebar::UpdateNotice,
    /// Whether this run looked once at offering Codex Trunkr's tools (#445).
    codex_offered: bool,
    /// The panes agents started (#439), by the new pane's id.
    started: HashMap<PaneId, agent_asks::Started>,
    /// The pages agents showed beside their panes, and those the user did not want.
    answered_pages: show_page::Answered,
    /// When the user last typed into each pane (ms since the epoch): a message an agent sends
    /// there waits while they may be at it (#761).
    typed_at: HashMap<PaneId, u64>,
    /// The SSH servers each pane's agent may run commands on (#402): profile id to what it
    /// connected with when the user allowed it. Gone with the pane's session.
    ssh_allowed: HashMap<PaneId, HashMap<String, Value>>,
    /// The panes whose user said No to an agent's new name (#553): not asked again until the
    /// pane closes or starts again.
    keeps_name: HashSet<PaneId>,
    /// The tabs of no project whose user said no to an agent that offered to make one of it.
    refused_tabs: HashSet<TabKey>,
    /// A Once clicked too late for its call (#555): the profile id, its connection then and the
    /// command, which the pane's next call of it runs, until it expires. Gone with the pane's
    /// session.
    ssh_once: HashMap<PaneId, (String, Value, String, std::time::Instant)>,
    /// The panes whose agent has an `ssh_run` under way: one at a time each (#402).
    ssh_running: std::sync::Arc<std::sync::Mutex<HashSet<PaneId>>>,
    /// The blink while a frame blinks and things may move, else `None`.
    blink: Option<pulse::Blink>,
    /// How often a pane came to need the user: each swings the bell once (#687).
    bell_rings: usize,
    /// When the last sound went out and for what (#758): one for a storm of statuses.
    last_sound: Option<(u64, trunkr_pulse::bell::Kind)>,
    /// The minute the rows' times were drawn for (#753): the sweep draws them again in the next.
    age_minute: u64,
    /// The round through the agents that wait, while one is under way.
    round: Option<round::Round>,
    /// The title-bar cat (#748): her view while she is wanted, and her room.
    cat: cat::CatHome,
    /// The lines waiting for a new pane's Claude to come up.
    briefs: Vec<send::Brief>,
    /// The panes whose handoff (#290) waits for its brief.
    handoffs: HashMap<PaneId, handoff::Handoff>,
    handoff_offers: Vec<handoff::Offer>,
    /// The computer kept awake while agents work.
    awake: awake::KeepAwake,
    /// Esc twice leaves a maximized pane.
    esc: EscPair,
    /// SSH panes' reconnect ladders and exit overlays.
    ssh_panes: HashMap<PaneId, ssh_exit::SshPaneState>,
    /// The panes whose agent met its limit and is about to go on under another account, and the
    /// ones on their way to one.
    failover: HashMap<PaneId, failover::Phase>,
    /// The browser panes and the holes their pages leave in the ground ([`browser`]).
    browsers: browser::Browsers,
    /// Which pane draws each block a pane shows ([`block_pane`]).
    block_panes: block_pane::BlockPanes,
    /// The cards and the title bar as cached views ([`parts`]).
    parts: parts::Parts,
    /// The panes whose program starts on a thread now ([`start`]).
    starts: start::Starts,
    /// The introduction, while it is up ([`first_steps`]), and the tour after it.
    first_steps: Option<Entity<first_steps::FirstSteps>>,
    tour: tour::Tour,
}

/// When each pane was last active, so a tab comes back with the pane it was left on.
#[derive(Default)]
struct Activated {
    ticks: HashMap<PaneId, u64>,
    clock: u64,
}

impl Activated {
    /// `pane` is the active one now.
    fn touch(&mut self, pane: PaneId) {
        self.clock += 1;
        self.ticks.insert(pane, self.clock);
    }

    /// When `pane` was last active: later is more; 0 for never.
    fn when(&self, pane: PaneId) -> u64 {
        self.ticks.get(&pane).copied().unwrap_or(0)
    }

    fn forget(&mut self, pane: PaneId) {
        self.ticks.remove(&pane);
    }
}

/// Where a pane's card was drawn last, and when that last changed.
#[derive(Default)]
struct CardSpot {
    bounds: Cell<Bounds<Pixels>>,
    /// A card of its agent drawn in it moved then too (#557).
    moved: Cell<Option<std::time::Instant>>,
}

/// What a split says that would make a pane too small to use (#1187).
pub(super) const NO_ROOM: &str = "No room for another pane here";

/// The pointer drags in flight, and where the cards and splits were drawn for them.
#[derive(Default)]
struct Drags {
    /// A divider being dragged: between two panes, beside the sidebar or the right panel.
    divider: Option<Drag>,
    /// The drag of a pane or a tab now in flight, until GPUI reports that no drag remains.
    header: Option<tearoff::HeaderDrag>,
    /// A tab is being dragged, until GPUI reports that no drag remains.
    tab: bool,
    /// While a pane header or a tab is dragged: the pane it would land on and what it would do
    /// there, as the preview shows it (`dropHint`).
    drop_hint: Option<(PaneId, DropZone)>,
    /// Shift was held at some point of the current header drag: no pane takes it any more.
    shift: bool,
    /// Each split's bounds as of the last frame, keyed by its id, for divider drags.
    split_bounds: HashMap<String, Rc<Cell<Bounds<Pixels>>>>,
    /// Where each card was drawn last: the initial size of a torn-off window, and whether its
    /// agent's card has room in it (#557).
    pane_bounds: HashMap<PaneId, Rc<CardSpot>>,
}

/// What is open over the panes, beside them or in a window of its own, while it is.
#[derive(Default)]
struct Open {
    /// The settings panel (Ctrl+,).
    settings: Option<(Entity<settings::SettingsPanel>, Subscription)>,
    /// The Settings page left last, where the panel opens next (#577). For this run only.
    settings_page: Option<settings::Cat>,
    /// The Ctrl+K picker.
    picker: Option<(Entity<Picker>, Subscription)>,
    /// Where the title bar's search pill was drawn last.
    picker_pill: Rc<Cell<Bounds<Pixels>>>,
    /// The prompt list (#355), for one pane.
    prompts: Option<(Entity<crate::prompt_list::PromptList>, Subscription)>,
    /// The list of earlier conversations.
    earlier: Option<(Entity<earlier::EarlierList>, Subscription)>,
    /// The list of all pages.
    pages: Option<(Entity<all_pages::PagesCard>, Subscription)>,
    /// The workspace wizard.
    wizard: Option<saved::OpenWizard>,
    /// A gallery theme on screen for a look, from the library's page (#942).
    trial: Option<apply::Trial>,
    /// The gallery entry whose Try was clicked last and is still fetching (#942).
    trying: Option<String>,
    /// The SFTP window (#21).
    sftp: Option<gpui::WindowHandle<crate::sftp::SftpWindow>>,
    /// Settings' Port forwards editor (#393) while the panel is closed: what was typed there is
    /// there when it opens again, unless the forward was changed elsewhere meanwhile.
    forwards: Option<Entity<settings::forwards::ForwardsEditor>>,
}

impl Open {
    /// Whether a list lies over the window and has the keys: one at a time.
    fn list(&self) -> bool {
        let words = self.prompts.is_some() || self.earlier.is_some();
        self.picker.is_some() || words || self.pages.is_some()
    }
}

/// The session autosave ([`Workspace::start_autosave`]).
#[derive(Default)]
struct Autosave {
    /// Writes the config file; `None` without a config behind the app (the gallery, tests).
    saver: Option<Saver>,
    /// The last session and sidebar state written, so an unchanged one is not written again.
    persisted: Option<String>,
    /// A failed save was shown: once per run of failures, not every tick.
    warned: bool,
    /// The last write when the app quits.
    quit_hook: Option<Subscription>,
}

/// Quitting the app from this window.
#[derive(Default)]
struct Quit {
    /// "Quit Trunkr?" is up, or "Keep them running?".
    asking: bool,
    /// The question up is "Keep them running?" (#765).
    keep_asked: bool,
    /// A quit it confirmed is under way.
    under_way: bool,
    /// The unsaved documents the question up names. The SFTP window stays usable under it: a file
    /// changed there meanwhile is asked about before the quit goes ahead (#856).
    named: Vec<String>,
}

/// What was known of a tab before something in it closed ([`Workspace::after_close`]).
struct Closing {
    key: TabKey,
    /// The user looked at it.
    front: bool,
    /// The checkout it belongs to; `None`: a loose tab.
    place: Option<Place>,
}

/// What an inline name field is over: a pane's name, or a tab's title (named by a pane in it, as
/// clicks name a tab).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Renamed {
    Pane(PaneId),
    Tab(PaneId),
    /// The project the tab becomes: nothing yet, unless Enter says so.
    Project(PaneId),
}

/// Where an inline name field is drawn: one is only ever in one place.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RenameAt {
    /// A pane's header.
    Header,
    /// The sidebar's row.
    Row,
    /// A tab's chip.
    Strip,
}

/// An inline name field that is up.
pub(crate) struct Rename {
    pub(crate) what: Renamed,
    pub(crate) field: Entity<InlineEdit>,
    /// The name a field started with that nobody typed (a pane's own, or for a tab its first
    /// pane's, #976): committed unchanged, it claims nothing.
    borrowed: Option<String>,
    at: RenameAt,
    _done: Subscription,
}

/// One autosave: the config to write, its ticket, and the state it holds (see
/// [`Autosave::persisted`]).
struct SaveJob {
    saver: Saver,
    ticket: u64,
    config: Config,
    key: String,
}

/// A pane being dragged, by its header or its row in the sidebar, and the chip that follows the
/// pointer (as a tab row's).
#[derive(Clone)]
pub(crate) struct PaneDrag {
    pub(crate) pane: PaneId,
    pub(crate) label: SharedString,
}

impl Render for PaneDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        drag_label(self.label.clone(), cx)
    }
}

/// The chip that follows the pointer while a pane is dragged.
fn drag_label(label: SharedString, cx: &gpui::App) -> Div {
    let t = *chrome(cx);
    div()
        .flex()
        .items_center()
        .h(px(26.0))
        .px(px(8.0))
        .rounded(trunkr_ui::rpx(7.0))
        .bg(hsla(t.bg_active))
        .border_1()
        .border_color(hsla(t.border))
        .font_family(ui_font())
        .text_size(px(tokens::UI_FONT_SM))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.text))
        .child(label)
}

// A context menu over the panes, for checking that a menu takes no keys from the terminal
// (`--actions workspace::OpenTestMenu --keys …`), and a dialog, for checking that no workspace
// key acts behind it (`--actions workspace::OpenTestDialog --keys ctrl-t`). Debug builds only.
#[cfg(debug_assertions)]
actions!(
    workspace,
    [OpenTestMenu, OpenTestDialog, TearOffActive, AddForwardCardTest, AddSshCardTest]
);

/// A status for the active pane as if its agent's hook had sent it (`{"k":"editing"}`, the hook's
/// keys; `"approval"` stands for a permission prompt), Pulse on or off: for screenshots of what a
/// status shows (`--actions 'workspace::SimulatePulse={"k":"done"}'`). Debug builds only.
#[cfg(debug_assertions)]
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct SimulatePulse {
    pub k: String,
}

impl Workspace {
    pub(crate) fn sftp_window(&self) -> Option<gpui::WindowHandle<crate::sftp::SftpWindow>> {
        self.open.sftp
    }

    pub(crate) fn set_sftp_window(
        &mut self,
        handle: Option<gpui::WindowHandle<crate::sftp::SftpWindow>>,
    ) {
        self.open.sftp = handle;
    }

    /// How the SFTP window opens `reference` (#21): ssh with an asking askpass lease.
    pub(crate) fn sftp_start(
        &self,
        reference: &trunkr_core::ssh::SshRef,
        profiles: &[Value],
        prompter: trunkr_askpass::Prompter,
    ) -> Result<crate::launch::SftpStart, String> {
        self.launcher.sftp_start(reference, profiles, prompter)
    }

    /// How a port forward's ssh starts (#387): as SFTP's, with an asking askpass lease.
    pub(crate) fn forward_start(
        &self,
        f: &trunkr_core::port_forward::PortForward,
        profiles: &[Value],
        prompter: trunkr_askpass::Prompter,
    ) -> Result<crate::launch::SftpStart, String> {
        self.launcher.forward_start(f, profiles, prompter)
    }

    /// How the SSH profile dialog's Test starts its ssh (#706): as an agent's `ssh_run`.
    pub(crate) fn ssh_run_start(
        &self,
        p: &Value,
        command: &str,
        prompter: trunkr_askpass::Prompter,
    ) -> Result<crate::launch::SftpStart, String> {
        self.launcher.ssh_run_start(p, command, prompter)
    }

    /// How a server's one lasting connection starts its ssh ([`crate::servers`]).
    pub(crate) fn server_start(
        &self,
        p: &Value,
        command: &str,
        prompter: trunkr_askpass::Prompter,
    ) -> Result<crate::launch::SftpStart, String> {
        self.launcher.server_start(p, command, prompter)
    }
}

impl Workspace {
    #[cfg(debug_assertions)]
    fn open_test_menu(&mut self, _: &OpenTestMenu, window: &mut Window, cx: &mut Context<Self>) {
        use trunkr_ui::{MenuFamily, MenuItem, open_menu};
        let size = window.viewport_size();
        let at = gpui::point(size.width / 2.0, size.height / 2.0);
        let items = vec![
            MenuItem::item("Copy", |_, _| {}).icon(crate::icons::COPY),
            MenuItem::item("Paste", |_, _| {}).icon(crate::icons::PASTE),
            MenuItem::Separator,
            MenuItem::item("Close pane", |_, _| {}).icon(crate::icons::CLOSE).danger(),
        ];
        open_menu(window, cx, MenuFamily::Context, at, items);
    }

    #[cfg(debug_assertions)]
    fn open_test_dialog(
        &mut self,
        _: &OpenTestDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let body = "An agent in it is still working.";
        trunkr_ui::confirm(window, cx, "Close this pane?", body, "Close", "Cancel", |_, _, _| {});
    }

    /// A window showing `tabs` (a fresh grid, or the session restored), each of its panes with
    /// the shell started for it in `shells`; without a tab, Home. Every pane of `tabs` must have
    /// one. `autosave`: the session goes into the config; off for a measurement or a
    /// scripted test, whose panes are not the user's session.
    pub fn new(
        tabs: Tabs,
        shells: Vec<(PaneId, PaneLaunch, Shell)>,
        launcher: Launcher,
        autosave: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let saver = cx.try_global::<AppConfig>().filter(|_| autosave).map(|c| c.0.saver());
        // #765: from now on closing or restarting a pane ends its holder.
        if let Some(holders) = launcher.holders() {
            holders.end_with_panes();
        }
        let mut this = Self {
            tabs,
            panes: HashMap::new(),
            active: 0,
            activated: Activated::default(),
            launcher,
            focus: cx.focus_handle(),
            drags: Drags::default(),
            chats: HashMap::new(),
            unsent: chat_unsent::Unsents::default(),
            picks: chat_picks::ChatPicks::default(),
            comes_back: come_back::ComeBack::default(),
            trusted: HashSet::new(),
            detached: tearoff::Detached::default(),
            main_window: window.window_handle(),
            maximized: HashSet::new(),
            side: side_panel::SidePanel::load(cx),
            sidebar: sidebar::SidebarState::load(cx),
            strip_free: Rc::default(),
            strip_at: Rc::default(),
            strip_shift: Default::default(),
            strip_width: 0.0,
            gliding: gliding::Gliding::default(),
            overview: overview::Overview::default(),
            servers: servers::Servers::default(),
            taskbar: crate::taskbar::Taskbar::of(window),
            window_size: (0.0, 0.0),
            on_screen: Vec::new(),
            window_title: String::new(),
            prompt_column: prompts::PromptColumn::default(),
            forwards_scroll: gpui::ScrollHandle::new(),
            sftp_view: None,
            git_panel: None,
            files: None,
            memory: None,
            closing: None,
            overlay: {
                let overlay = OverlayHost::install(window, cx);
                let bar = crate::window_chrome::TITLE_BAR_HEIGHT;
                overlay.update(cx, |host, _| host.set_title_bar(bar));
                overlay
            },
            menu_of: None,
            font_size: crate::config::setting_value(cx, "fontSize")
                .and_then(|v| v.as_f64())
                .map_or(DEFAULT_FONT_SIZE, clamp_to_range) as f32,
            font_save: None,
            applied: apply::Applied::of(cx),
            hud: Default::default(),
            closed_kept: HashMap::new(),
            boot: Boot::Showing,
            home: {
                let workspace = cx.weak_entity();
                cx.new(|cx| home::Home::new(workspace, window, cx))
            },
            library: None,
            renaming: None,
            former_names: HashMap::new(),
            numbers: Default::default(),
            open: Open::default(),
            autosave: Autosave { saver, ..Default::default() },
            window_place: Self::kept_window_place(cx),
            quit: Quit::default(),
            left: unsaved::Left::default(),
            signed_in: None,
            saved: saved::Saved::default(),
            empty_focus: cx.focus_handle(),
            projects: projects::Projects::load(cx),
            page: None,
            messages: messages::Messages::default(),
            plans: plans::PlansCard::default(),
            asks: Vec::new(),
            ask_hover: None,
            asks_scroll: gpui::ScrollHandle::new(),
            asks_at: Rc::default(),
            asks_began: None,
            update_notice: titlebar::UpdateNotice::default(),
            codex_offered: false,
            started: HashMap::new(),
            answered_pages: Default::default(),
            typed_at: HashMap::new(),
            ssh_allowed: HashMap::new(),
            keeps_name: HashSet::new(),
            refused_tabs: HashSet::new(),
            ssh_once: HashMap::new(),
            ssh_running: Default::default(),
            blink: None,
            bell_rings: 0,
            last_sound: None,
            age_minute: 0,
            round: None,
            cat: Default::default(),
            briefs: Vec::new(),
            handoffs: HashMap::new(),
            handoff_offers: Vec::new(),
            awake: awake::KeepAwake::default(),
            esc: EscPair::default(),
            ssh_panes: HashMap::new(),
            failover: HashMap::new(),
            browsers: browser::Browsers::default(),
            block_panes: block_pane::BlockPanes::default(),
            parts: parts::Parts::default(),
            starts: start::Starts::default(),
            first_steps: None,
            tour: tour::Tour::default(),
        };
        for (id, launch, shell) in shells {
            this.new_pane(id, shell, launch, window, cx);
        }
        // No shell will print soon (only browser panes, every shell failed, or their folders are on
        // a server, which may not answer): the boot screen goes now, not after the watchdog.
        let far = |pane: &Pane| pane.launch.cwd.as_deref().is_some_and(trunkr_term::on_network);
        if this.panes.values().all(|pane| pane.launch.ssh.is_none() && far(pane)) {
            this.end_boot(cx);
        }
        let root = this.focus.clone();
        this.overlay.update(cx, |h, _| h.set_root_focus(root));
        crate::timing::mark("panes-spawned");
        // The active tab's first pane, as in every tab after a restore.
        if let Some(&first) = layout::panes(this.tabs.active()).first() {
            this.activate(first, window, cx);
        }
        Self::start_git_poll(cx);
        Self::watch_projects(cx);
        Self::start_wait_sweep(window, cx);
        this.observe_workspace_layouts(cx);
        this.refresh_projects(cx);
        this.show_last_chosen(window, cx);
        if this.tabs.count() == 0 && this.projects.chosen.is_none() {
            this.show_home(window, cx);
        }
        // Only now is it known which project's shell and start command each pane got.
        let of_pane = |(id, p): (&PaneId, &Pane)| (*id, this.agent_by_line(*id, &p.launch, cx));
        for (id, def) in this.panes.iter().map(of_pane).collect::<Vec<_>>() {
            this.name_shell(id, cx);
            this.started_with(id, def, cx);
        }
        this.launcher.set_agents(crate::agents::found(cx));
        Self::follow_tabs(cx);
        // Whatever changed in the workspace, every chrome part draws it ([`parts`]).
        cx.observe_self(|this, cx| {
            if !std::mem::take(&mut this.gliding.step) {
                this.tell_taskbar(cx);
                this.follow_round(cx);
                this.notify_parts(cx);
            }
        })
        .detach();
        this.mount_side_tabs(window, cx);
        this.refresh_missing(cx);
        Self::observe_app(window, cx);
        cx.observe_window_bounds(window, Self::note_window_place).detach();
        this.own_windows_back(window, cx);
        Self::watch_system(window, cx);
        Self::watch_keys(window, cx);
        this.watch_focus(window, cx);
        this.watch_list_keys(window, cx);
        this.serve_agent_tools(window, cx);
        cx.default_global::<agent_asks::SshLog>();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(BOOT_WATCHDOG).await;
            let _ = this.update(cx, |this, cx| this.end_boot(cx));
        })
        .detach();
        if this.autosave.saver.is_some() {
            this.note_loaded_state(cx);
            this.begin_unsent(cx);
            this.start_autosave(cx);
            this.begin_first_steps(window, cx);
            this.tell_whats_new(window, cx);
            this.tell_update(cx);
            if let Some((warning, holds)) = crate::config::load_warning(cx) {
                let warning = Message::failed("Settings", warning);
                this.say(if holds { warning.stays("config") } else { warning }, cx);
            }
            this.look_at_claudes_rules(cx);
            this.tell_kept_running(window, cx);
            // The switches the last run announced: once the window is up.
            cx.defer_in(window, Self::resume_switches);
            cx.defer_in(window, Self::resume_handoffs);
            this.tend_drafts(cx);
            this.offer_unsaved(cx);
        }
        let ws = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            ws.update(cx, |ws, cx| ws.should_close(window, cx)).unwrap_or(true)
        });
        // #765: holders no tab shows, once the window is up.
        if this.launcher.holders().is_some() {
            cx.defer_in(window, |ws, window, cx| ws.reopen_lost(window, cx));
        }
        this
    }

    /// The right panel's own tabs.
    fn mount_side_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.weak_entity();
        let git = cx.new(|cx| crate::git_panel::GitPanel::new(workspace.clone(), window, cx));
        self.git_panel = Some(git.clone());
        self.mount_side_tab(DocKind::Diff, git, window, cx);
        let memory = cx.new(|cx| memory::MemoryPanel::new(workspace, window, cx));
        self.memory = Some(memory.clone());
        self.mount_side_tab(DocKind::Note, memory, window, cx);
        let files = cx.new(|cx| crate::files_panel::FilesPanel::new(window, cx));
        self.files = Some(files.clone());
        self.mount_side_tab(DocKind::File, files, window, cx);
    }

    /// What the window follows while it runs: the config, the account, sync, the updates, and
    /// its own focus.
    fn observe_app(window: &mut Window, cx: &mut Context<Self>) {
        // Every save (a pin on Home, a re-link, a sync) can change what the sidebar lists.
        cx.observe_global::<AppConfig>(|this, cx| {
            this.refresh_missing(cx);
            this.refresh_projects(cx);
            cx.notify();
        })
        .detach();
        // A command confirmed anywhere (Settings, a dialog, a card): the panes started from here
        // on type it (#500).
        cx.observe_global::<crate::config::Confirmed>(|this, cx| {
            this.launcher.set_confirmed(crate::config::confirmed_here(cx));
        })
        .detach();
        // A look for the installed agents ended: the panes started from here on type what it found.
        cx.observe_global::<crate::agents::Agents>(|this, cx| {
            this.launcher.set_agents(crate::agents::found(cx));
            this.look_at_plans(cx);
        })
        .detach();
        // What is known of the plans changed: "Automatic" may be another account by now.
        cx.observe_global::<crate::agents::Plans>(|this, cx| {
            this.pick_accounts(cx);
            cx.notify();
        })
        .detach();
        // The account button follows a sign-in, a sign-out and the clock.
        cx.observe_global_in::<crate::account::Account>(window, Self::account_changed).detach();
        if let Some(overlay) = OverlayHost::for_window(window, cx) {
            // A pane's menu that closes takes its header's buttons along.
            cx.observe(&overlay, |this, _, cx| {
                this.header_menu_closed(cx);
                this.row_menu_closed(cx);
                this.arrival_goes_on(cx);
            })
            .detach();
        }
        // Its line also says how sync stands.
        cx.observe_global::<crate::sync::SettingsSync>(|_, cx| cx.notify()).detach();
        // The title bar's update pill with its card (#685), and the one message about it.
        cx.observe_global::<crate::updates::Updates>(|this, cx| {
            this.tell_update(cx);
            cx.notify();
        })
        .detach();
        // The title bar's tool badges count what runs (#579), the forwards column draws each
        // one's state (#940). Only when that changes: its tick touches the global four times a
        // second.
        let mut forwards_on = None;
        let mut forwards_drawn = Vec::new();
        cx.observe_global::<crate::port_forward::PortForwards>(move |this, cx| {
            let on = cx.global::<crate::port_forward::PortForwards>().on_count();
            let drawn = this.forwards_drawn(cx);
            let changed = forwards_on.replace(on) != Some(on) || drawn != forwards_drawn;
            forwards_drawn = drawn;
            if changed {
                cx.notify();
            }
        })
        .detach();
        Self::watch_sftp(cx);
        // A window that gets the focus refreshes the session (a laptop that woke up) and syncs.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.window_activated();
                this.servers_seen_again(cx);
                this.note_window_place(window, cx);
                crate::account::window_focused(cx);
                crate::sync::window_focused(cx);
                crate::updates::window_focused(cx);
                crate::agents::look_for_one(cx);
                crate::helpers::tell(cx);
                // The OS's reduced motion may have changed meanwhile; a blink that stood still
                // starts again.
                trunkr_ui::motion::refresh_os(cx);
                this.keep_blinking(window, cx);
                this.active_back_from_tearoff(cx);
                this.work_is_seen_again();
                this.refresh_git(cx);
                this.note_presence(cx);
            }
        })
        .detach();
        // Once the window is there to say it in.
        cx.defer(crate::helpers::tell);
        // What Settings (or a sync) changes reaches the window while it runs.
        cx.observe_global_in::<AppConfig>(window, Self::settings_changed).detach();
        // #815: the theme file in use follows the themes folder, and says at the start what is
        // wrong with it.
        cx.observe_global::<crate::theme_files::ThemeFiles>(Self::follow_theme_files).detach();
        cx.defer_in(window, |ws, _, cx| ws.follow_theme_files(cx));
    }

    /// The chord HUD sees every key press of this window before anything acts on it.
    fn watch_keys(window: &mut Window, cx: &mut Context<Self>) {
        let main = window.window_handle();
        let weak = cx.weak_entity();
        cx.intercept_keystrokes(move |e, window, cx| {
            if window.window_handle() == main {
                let _ = weak.update(cx, |this, cx| {
                    this.cat_key(cx);
                    this.hud_keystroke(&e.keystroke, window, cx)
                });
            }
        })
        .detach();
        // A modifier let go in another window never comes up here.
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.hud_reset(cx);
            }
        })
        .detach();
    }

    /// Nothing typed goes nowhere. What had the keyboard can go while it has it (a message's
    /// button, a field of the right panel, a control of a page): then what is left around it has
    /// it, or else what the user looks at ([`Self::keys_home`]). The window itself does nothing
    /// with a letter, so what comes to it (a dialog closed, its opener gone) goes on there too.
    fn watch_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_focus_lost(window, |this, window, cx| {
            let lost = window.focused(cx);
            let near = window.focus_lost_restore_target(cx).filter(|near| *near != this.focus);
            // After this frame: one that is being drawn takes no change of the focus into the next.
            cx.defer_in(window, move |this, window, cx| {
                if window.focused(cx) != lost {
                    return;
                }
                match near {
                    Some(near) => window.focus(&near, cx),
                    None => this.keys_home(window, cx),
                }
            });
        })
        .detach();
        cx.on_focus(&self.focus, window, |_, window, cx| {
            cx.defer_in(window, |this, window, cx| {
                if this.focus.is_focused(window) {
                    this.keys_home(window, cx);
                }
            });
        })
        .detach();
        // What stands where the panes do hands it to its first button.
        cx.on_focus(&self.empty_focus, window, |_, window, cx| {
            cx.defer_in(window, |this, window, cx| {
                let empty = this.empty_focus.clone();
                if empty.is_focused(window) {
                    trunkr_ui::go_into(&empty, window, cx);
                }
            });
        })
        .detach();
    }

    /// The keyboard to what the user looks at: Settings, the page that shows, else the middle. A
    /// dialog and a card over the window keep it.
    fn keys_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.list() || self.overlay.read(cx).dialog_count() > 0 {
            return;
        }
        let settings = self.open.settings.as_ref().map(|(panel, _)| panel.focus_handle(cx));
        match settings.or_else(|| self.tour_focus()).or_else(|| self.page_focus(cx)) {
            Some(focus) => window.focus(&focus, cx),
            None => self.keys_to_panes(window, cx),
        }
    }

    /// What of the page that shows takes the keyboard.
    fn page_focus(&self, cx: &gpui::App) -> Option<FocusHandle> {
        let page = self.page.clone()?;
        let library = self.library.as_ref().filter(|_| self.on_library());
        match library {
            Some(library) => Some(library.focus_handle(cx)),
            None if self.on_overview() => self.overview_focus(cx),
            None if self.on_home() => Some(self.home.read(cx).keys(self.on_first_step(cx), cx)),
            None if self.on_first_steps() => self.first_steps.as_ref().map(|v| v.focus_handle(cx)),
            None => Some(page.downcast::<crate::wizard::Wizard>().ok()?.focus_handle(cx)),
        }
    }

    /// What has unsaved changes a quit would lose: the file in Files, the note being edited in Memory,
    /// the file in the SFTP window's editor, which goes with the app (#856), and the port forward
    /// open in Settings.
    fn unsaved_docs(&self, cx: &gpui::App) -> Vec<String> {
        let file = self.files.as_ref().and_then(|files| files.read(cx).unsaved(cx));
        let note = self.memory.as_ref().and_then(|memory| memory.read(cx).unsaved(cx));
        let sftp = self.sftp_window().and_then(|w| w.read(cx).ok()?.unsaved(cx));
        let placed = self.sftp_view.as_ref().and_then(|v| v.read(cx).unsaved(cx));
        let forward = self.unsaved_forward(cx);
        file.into_iter().chain(note).chain(sftp).chain(placed).chain(forward).collect()
    }

    /// The window's × or Alt+F4: where it ends something that runs, or loses an unsaved document
    /// ([`Self::unsaved_docs`]), "Quit Trunkr?" first, the window staying until the answer; then, or
    /// with neither, the session is saved and the window goes. Terminals run on in their holders
    /// without a word, unless the user chose otherwise.
    pub(crate) fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.close_as(None, window, cx)
    }

    /// [`Self::should_close`], with `choice` in place of `settings.keepTerminals` for this quit
    /// (#765: macOS's "Quit and End Everything" ends them whatever the setting).
    pub(crate) fn close_as(
        &mut self,
        choice: Option<KeepTerminals>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let live: Vec<PaneId> = self.panes.keys().copied().filter(|&p| self.is_live(p)).collect();
        let unsaved = self.unsaved_docs(cx);
        let (kept, _) = self.quit_counts(&live, cx);
        let keep = choice.unwrap_or_else(|| KeepTerminals::of(crate::config::settings(cx)));
        // Ending them (the setting, macOS's menu) ends every holder, those no tab shows too
        // (#809).
        let end = keep == KeepTerminals::Never;
        // Of what ends, only a terminal that runs something is worth a question. One list of the
        // processes answers for all of them, and none is read for those that run on.
        let since = Instant::now();
        let ends = |p: &PaneId| end || !self.on_holder(*p, cx);
        let asked = live.iter().copied().filter(ends);
        let busy: Vec<PaneId> = asked.filter(|&p| self.runs_something(p, since, cx)).collect();
        let (busy_kept, busy) = self.quit_counts(&busy, cx);
        if kept.count() > 0 && keep == KeepTerminals::Ask && !self.quit.under_way {
            window.activate_window();
            if !self.quit.asking {
                self.quit.asking = true;
                let others = busy.count() - busy_kept.count();
                self.ask_keep(kept, others, &unsaved, window, cx);
                self.quit.named = unsaved;
            }
            return false;
        }
        let ending = if end { busy } else { busy.without(busy_kept) };
        let on = self.how_many_go_on(end, cx);
        let body = self.with_pending(quit_question_with(ending, on, &unsaved), cx);
        let Some(body) = body.filter(|_| !self.quit.under_way) else {
            self.quit_now(end, cx);
            return true;
        };
        // From the taskbar the window may be minimized: the question has to be seen.
        window.activate_window();
        if self.quit.asking {
            return false;
        }
        self.quit.asking = true;
        self.quit.named = unsaved;
        let this = cx.entity().downgrade();
        let answer = move |quit: bool, window: &mut Window, cx: &mut gpui::App| {
            let _ = this.update(cx, |ws, cx| {
                ws.quit.asking = false;
                if quit {
                    ws.go_ahead(end, window, cx);
                }
            });
        };
        trunkr_ui::confirm(window, cx, "Quit Trunkr?", body, "Quit", "Cancel", answer);
        false
    }

    /// Whether ending pane `pane` ends more than a shell at its prompt: a program its shell
    /// started, a connection, an agent of its own. It is asked anew, or was since `since`.
    fn runs_something(&self, pane: PaneId, since: Instant, cx: &gpui::App) -> bool {
        // Where nothing can say so, yes (WSL's programs run where no list of processes shows
        // them): a question too many ends nothing.
        let Some(p) = self.panes.get(&pane) else { return false };
        let tells = p.launch.ssh.is_none() && !self.in_wsl(pane, cx);
        if self.rests_through(pane, cx) {
            return false;
        }
        // A pane whose shell is still starting has none that could run something.
        !tells || p.view.read(cx).runs_program(since) == Some(true)
    }

    /// Whether the app's end is nothing to the chat in pane `pane`: its agent rests, and the next
    /// start brings its conversation back.
    fn rests_through(&self, pane: PaneId, cx: &gpui::App) -> bool {
        let rests = self.panes.get(&pane).is_some_and(|p| p.view.read(cx).chat_rests());
        rests && resume_sessions_on(crate::config::settings(cx))
    }

    /// What a quit counts of `panes` (#765): the terminals in their holders, which run on unless
    /// the user says otherwise, and all of them. The terminals no tab shows (one that could not
    /// be attached to) are kept or end with the others (#809), so they count among both (#837).
    pub(crate) fn quit_counts(&self, live: &[PaneId], cx: &gpui::App) -> (Running, Running) {
        let leaves: Vec<String> =
            self.panes.keys().map(|id| trunkr_core::layout::leaf_id(*id)).collect();
        let untabbed = self.launcher.holders().map(|h| h.running_except(&leaves));
        let untabbed = untabbed.unwrap_or_default();
        let (kept, others): (Vec<PaneId>, Vec<PaneId>) =
            live.iter().partition(|p| self.on_holder(**p, cx));
        let kept = self.running_in(&kept, cx) + untabbed;
        (kept, kept + self.running_in(&others, cx))
    }

    /// The agents in `panes`, and the terminals without one.
    pub(crate) fn running_in(&self, panes: &[PaneId], cx: &gpui::App) -> Running {
        let agents = panes.iter().filter(|&&pane| self.runs_agent(pane, cx)).count();
        Running { agents, terminals: panes.len() - agents }
    }

    fn on_holder(&self, pane: PaneId, cx: &gpui::App) -> bool {
        self.panes.get(&pane).is_some_and(|p| p.view.read(cx).on_holder())
    }

    /// Saves the session now and not with the next autosave, and does `then` once it is on the
    /// disk.
    fn save_session(
        &mut self,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(SaveJob { saver, ticket, config, key }) = self.persist(cx) else {
            return then(self, cx);
        };
        cx.spawn(async move |this, cx| {
            let saved = cx.background_spawn(async move { saver.save(ticket, &config) }).await;
            let _ = this.update(cx, |this, cx| match saved {
                Ok(_) => {
                    this.session_saved(key, cx);
                    then(this, cx);
                }
                // The autosave tries again, and says it.
                Err(e) => log::error!("the session could not be saved: {e}"),
            });
        })
        .detach();
    }

    /// The session as `key` is on disk: the message that it could not be saved is over.
    fn session_saved(&mut self, key: String, cx: &mut Context<Self>) {
        self.autosave.persisted = Some(key);
        self.autosave.warned = false;
        self.unsay("save", cx);
    }

    /// A save failed. The config is the user's settings too: a save that keeps failing is said,
    /// once, until one goes through.
    fn session_not_saved(&mut self, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.autosave.warned, true) {
            self.say(Message::failed("Settings", SAVE_FAILED).stays("save"), cx);
        }
    }

    /// The session autosave: every 5 s the tabs and the sidebar go into the config, written only
    /// when they changed and off the UI thread; once more, synchronously, when the window closes or
    /// the app quits.
    fn start_autosave(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTOSAVE_EVERY).await;
                let left = this.update(cx, |this, cx| {
                    let typed = this.keep_typed(cx);
                    this.note_work(cx);
                    (this.persist(cx), this.unsaved_drafts(cx), typed)
                });
                let Ok((job, drafts, typed)) = left else { break };
                if let Some(typed) = typed
                    && let Err(e) = cx.background_spawn(async move { typed.run() }).await
                {
                    let _ = this.update(cx, |this, _| this.typed_not_kept(&e));
                }
                if let Some(drafts) = drafts {
                    cx.background_spawn(async move { drafts.save() }).await;
                }
                let Some(SaveJob { saver, ticket, config, key }) = job else { continue };
                let saved = cx.background_spawn(async move { saver.save(ticket, &config) });
                match saved.await {
                    // Only a written state counts as saved: a failed write is tried again.
                    Ok(_) => {
                        let _ = this.update(cx, |this, cx| this.session_saved(key, cx));
                    }
                    Err(e) => {
                        log::error!("the session could not be saved: {e}");
                        let _ = this.update(cx, |this, cx| this.session_not_saved(cx));
                    }
                }
            }
        })
        .detach();
        let quit = cx.on_app_quit(|this, cx| {
            this.keep_unsaved(cx);
            this.flush(cx);
            async {}
        });
        self.autosave.quit_hook = Some(quit);
    }

    /// What was written for a commit or a pull request and is not in its file yet.
    fn unsaved_drafts(&self, cx: &mut gpui::App) -> Option<crate::git_panel::Unsaved> {
        self.git_panel.as_ref()?.update(cx, |git, cx| git.unsaved_drafts(cx))
    }

    /// Writes the session now, on this thread: the app is about to end.
    fn flush(&mut self, cx: &mut Context<Self>) {
        self.note_end(false, cx);
        self.settle_left(cx);
        self.finish_starts();
        self.end_chats(cx);
        if let Some(chats) = self.unwritten_chats(cx) {
            chats.save();
        }
        self.quit_pending(cx);
        // #765: the panes' programs run on in their holders, whatever ends the panes now.
        if let Some(holders) = self.launcher.holders() {
            holders.keep();
        }
        // What agents still have queued in their helpers goes too: after a restart nothing knows
        // whose it was, and the hook would hand it to the restored pane's next Claude (#778).
        // shortcut: a crash or a kill keeps it; mark each agent entry and sweep at start if seen.
        let helpers: Vec<_> = self.started.keys().copied().collect();
        for pane in helpers {
            self.drop_started(pane);
        }
        self.redock_all_for_save(cx);
        // A close can arrive in the same update as the final edit, before its observer runs.
        self.commit_layouts(cx);
        // The notes are written when the app quits, which comes behind this.
        if let Some(git) = &self.git_panel {
            git.update(cx, |git, cx| git.keep_note(cx));
        }
        if let Some(drafts) = self.unsaved_drafts(cx) {
            drafts.save();
        }
        // Nor does a quit ask about what was typed in Run on open: closing Settings saves it.
        if let Some((settings, _)) = &self.open.settings {
            settings.update(cx, |settings, cx| settings.commit_start_command(cx));
        }
        if self.font_save.is_some() {
            self.save_font_size(cx);
        }
        let Some(job) = self.persist(cx) else { return };
        match job.saver.save(job.ticket, &job.config) {
            Ok(_) => self.autosave.persisted = Some(job.key),
            Err(e) => log::error!("the session could not be saved: {e}"),
        }
    }

    /// Puts the tabs (`lastLayout`) and the sidebar (`ui`) into the app's config, and hands back
    /// what to write, or `None` when nothing changed since the last time. Without a tab (the last
    /// one closing) the saved session stays, for the next start.
    fn persist(&mut self, cx: &mut Context<Self>) -> Option<SaveJob> {
        let saver = self.autosave.saver.clone()?;
        let (snap, ui) = self.session_state();
        let key = format!("{snap}{ui}");
        // After a failed save (this one's or any other change's, `config::update`), the config
        // in memory is not on disk: written again, changed or not.
        if self.autosave.persisted.as_deref() == Some(key.as_str()) && !saver.failed() {
            return None;
        }
        let config = &mut cx.global_mut::<AppConfig>().0.config;
        // Refuses a snapshot without a tab: the saved session stays, for the next start.
        session::save(config, snap);
        // Only the fields this window owns; the rest of `ui` stays as it was read.
        let mut merged = config.get("ui").and_then(Value::as_object).cloned().unwrap_or_default();
        for (key, value) in ui.as_object().into_iter().flatten() {
            merged.insert(key.clone(), value.clone());
        }
        config.insert("ui".into(), Value::Object(merged));
        let ticket = saver.ticket();
        Some(SaveJob { saver, ticket, config: config.clone(), key })
    }

    /// What the autosave writes: the `lastLayout` snapshot and this window's part of `ui`. Each
    /// local pane's leaf carries the session it remembers, and what its agent does: this snapshot is
    /// the only tree that may. A pane out in a window of its own is in it, back in
    /// its tab, as the quit saves it.
    fn session_state(&self) -> (Value, Value) {
        let all = self.tabs_for_save();
        let tabs = all.session_tabs();
        let remembered = |leaf: &str| {
            let agent = &self.panes.get(&layout::pane_of(leaf)?)?.agent;
            agent.remembered.clone().or_else(|| agent.waits.clone())
        };
        let left = |leaf: &str| {
            let pane = self.panes.get(&layout::pane_of(leaf)?)?;
            pane.pulse.leaves(pane.agent.runs.version())
        };
        let with: Vec<session::Tab> = tabs
            .iter()
            .map(|t| {
                let tree = with_left_states(&with_agent_sessions(&t.tree, &remembered), &left);
                session::Tab { tree, ..t.clone() }
            })
            .collect();
        let snap = session::snapshot(&with, all.active_index());
        let width = trunkr_core::sidebar::stored_sidebar_width(self.sidebar.dragged);
        let mut ui = json!({"sidebarVisible": self.sidebar.setting(), "sidebarWidth": width});
        for (key, value) in self.side.ui() {
            ui[key] = value;
        }
        if let Some((kept, more)) = self.projects.to_save() {
            ui["projects"] = kept;
            ui[kept_projects::Kept::MORE] = more;
        }
        if let Some((key, kept)) = self.projects.worktrees_to_save() {
            ui[key] = kept;
        }
        if let Some(place) = &self.window_place {
            ui["window"] = place.clone();
        }
        if let Some(places) = self.own_windows_to_save() {
            ui[own_windows::KEY] = places;
        }
        (snap, ui)
    }

    fn kept_window_place(cx: &gpui::App) -> Option<Value> {
        let kept = cx.try_global::<AppConfig>()?.0.config.get("ui")?.get("window")?;
        WindowPlace::parse(kept).map(|_| kept.clone())
    }

    /// Takes where the window stands. Not while another one is in front: a minimised window no
    /// longer says that it was maximised.
    fn note_window_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cat_finds_room(window, cx);
        if !window.is_window_active() {
            return;
        }
        let (bounds, view) = (window.window_bounds(), window.viewport_size());
        let at = bounds.get_bounds();
        let place = WindowPlace {
            rect: crate::screen_rect(at),
            maximised: matches!(bounds, gpui::WindowBounds::Maximized(_)),
            screen: window.display(cx).and_then(|screen| crate::screen_name(&*screen)),
            view: (view.width.into(), view.height.into()),
        };
        let place = place.to_value();
        if WindowPlace::parse(&place).is_some() {
            self.window_place = Some(place);
        }
    }

    /// Takes the state as already saved when the config holds exactly it, so a start that
    /// changes nothing writes nothing.
    fn note_loaded_state(&mut self, cx: &gpui::App) {
        let (snap, ui) = self.session_state();
        let Some(config) = cx.try_global::<AppConfig>().map(|c| &c.0.config) else { return };
        let saved_ui = config.get("ui");
        let ui_saved = ui.as_object().into_iter().flatten().all(|(k, v)| {
            saved_ui
                .and_then(|u| u.get(k))
                .is_some_and(|s| s.as_f64().map_or(s == v, |n| Some(n) == v.as_f64()))
        });
        if config.get("lastLayout") == Some(&snap) && ui_saved {
            self.autosave.persisted = Some(format!("{snap}{ui}"));
        }
    }

    fn new_pane(
        &mut self,
        id: PaneId,
        shell: Shell,
        launch: PaneLaunch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneId {
        // A zoom of its own is its leaf's `fontSize`.
        let leaf = self.tabs.leaf(id).or_else(|| self.detached_leaf(id));
        let own = leaf.and_then(|l| l.get("fontSize")?.as_f64()).map(|s| clamp_to_range(s) as f32);
        let font_size = own.unwrap_or(self.font_size);
        let cwd = shell.cwd.clone();
        let account_error = shell.account_error.clone();
        let ssh_label = shell.ssh_label.clone();
        let server = named_after(&launch, ssh_label.as_deref());
        self.edit_leaf(id, |tabs| {
            tabs.name_by_server(id, server);
        });
        let refusal = shell.refusal.clone();
        let (resumed, attached, shell_left) = (shell.resumed.clone(), shell.attached, shell.left);
        let held = shell.held.clone();
        // The view's output and blink loops run in the window it is made in. A pane started
        // again in its own window lives on when that window closes (it docks back): its view is
        // the main window's, as a pane torn off is.
        let view = if window.window_handle() == self.main_window {
            cx.new(|cx| TerminalView::new(shell, font_size, window, cx))
        } else {
            let made = self.main_window.update(cx, |_, main, cx| {
                cx.new(|cx| TerminalView::new(shell, font_size, main, cx))
            });
            let Ok(view) = made else {
                log::error!("pane {id}: the main window is gone");
                return id;
            };
            view
        };
        // Read when a printed path could be linked: the tab, its workspace and its folder change
        // while the pane lives.
        let this = cx.weak_entity();
        let source: crate::pane::PathSource =
            Rc::new(move |cx: &gpui::App| this.upgrade()?.read(cx).path_context(id, cx));
        let this = cx.weak_entity();
        let agents: crate::pane::menu::AgentSource = Rc::new(move |cx: &gpui::App| {
            this.upgrade().map(|ws| ws.read(cx).quote_targets(id, cx)).unwrap_or_default()
        });
        view.update(cx, |view, _| {
            view.set_path_source(source);
            view.set_agent_source(agents);
            view.font_override = own;
        });
        let events = Self::pane_events(id, &view, window, cx);
        let git = git::PaneGit::default();
        let pulse = pulse::PanePulse::after(shell_left);
        let mut agent = agent::PaneAgent::resuming(resumed, &cwd);
        if attached {
            agent.runs = programs::Runs::kept(shell_left.and_then(|left| left.version));
        }
        // One that ran on is in its conversation, with its account or without; so is one that
        // started without its command, if the user started an agent there by hand.
        let by_hand = attached && shell_left.is_some();
        if refusal.is_some()
            || (held.is_some() && !by_hand)
            || (account_error.is_some() && !attached)
        {
            agent.not_started();
        }
        let started = std::time::Instant::now();
        let ssh = launch.ssh.as_ref();
        let profiles = ssh.map(|_| crate::config::ssh_profiles(cx)).unwrap_or_default();
        let ssh_connection = host_paste::profile_connection(ssh, &profiles);
        let by_line = self.agent_by_line(id, &launch, cx);
        if let Some((at, session)) = launch.server_place().zip(launch.ssh_session.as_deref()) {
            crate::servers::take_back(&at.profile, session, cx);
        }
        let pane = Pane {
            view,
            launch,
            by_line: None,
            cwd,
            git,
            pulse,
            account_error,
            agent,
            limit: limits::PaneLimit::default(),
            ssh_label,
            ssh_connection,
            logged_in: false,
            refusal,
            started,
            held: held.clone(),
            hints: hints::Hints::default(),
            shell: SharedString::default(),
            _events: events,
        };
        let chat = pane.launch.chat.then(|| self.chats.get(&id).cloned()).flatten();
        if let Some(chat) = chat {
            pane.view.update(cx, |view, cx| view.show_chat(chat, cx));
        }
        self.panes.insert(id, pane);
        self.name_shell(id, cx);
        self.name_at_start(id, attached, cx);
        self.started_with(id, by_line, cx);
        // A restart (an account or target switch) keeps what the pane had queued.
        self.refresh_queue(id, cx);
        if !attached {
            self.forget_told(id);
        }
        if held.is_some() {
            self.hold_command(cx);
        }
        id
    }

    /// The shell pane `id` runs in: what its program is, whatever shell is picked for new ones since;
    /// else the one its own picks and its project give it.
    fn shell_in(&self, id: PaneId, cx: &gpui::App) -> Option<ShellKind> {
        let pane = self.panes.get(&id)?;
        let runs = pane.view.read(cx).shell_kind();
        let project = || self.workspace_launch(id, cx);
        Some(runs.unwrap_or_else(|| self.launcher.shell_kind(&pane.launch, &project())))
    }

    /// What pane `id` is called at rest, by its shell.
    fn name_shell(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let Some(kind) = self.shell_in(id, cx) else { return };
        let Some(pane) = self.panes.get_mut(&id) else { return };
        pane.shell = match &pane.ssh_label {
            // Its project says which server that is.
            Some(_) if pane.launch.ssh_folder.is_some() => "Terminal".into(),
            Some(server) => server.clone().into(),
            None => names::shell_name(kind, || self.launcher.shell_spec(kind).file),
        };
        let shows_command = pane.ssh_label.is_none() && kind != ShellKind::Wsl;
        pane.view.update(cx, |view, _| view.goes_by_command(shows_command));
    }

    fn pane_events(
        id: PaneId,
        view: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(view, window, move |this, _, event, window, cx| match event {
            PaneEvent::Focused if this.detached.panes.contains_key(&id) => {
                this.active = id;
                this.pulse_seen(id, cx);
                cx.notify();
            }
            PaneEvent::Focused => {
                this.pulse_seen(id, cx);
                this.activate(id, window, cx)
            }
            PaneEvent::Looked => this.pulse_seen(id, cx),
            PaneEvent::MayHaveStarted => this.look_for_start(id, cx),
            PaneEvent::Typed => {
                this.typed_at_limit(id, window, cx);
                this.typed_on_the_way(id, cx);
                this.typed_in_started(id, cx);
                this.typed_at_taken(id, cx);
                this.pulse_seen(id, cx)
            }
            PaneEvent::Prompted => this.prompted_in_started(id, cx),
            // The pane stays and says it ended (`ssh_exit`): an SSH pane why, with Reconnect; a
            // shell's with Restart.
            PaneEvent::Exited if this.panes.get(&id).is_some_and(|p| p.launch.ssh.is_some()) => {
                this.ssh_exited(id, cx)
            }
            PaneEvent::Exited => this.shell_exited(id, cx),
            PaneEvent::AgentLeft => this.agent_over(id, cx),
            PaneEvent::Zoom(intent) => this.zoom(*intent, id, window, cx),
            PaneEvent::FirstOutput => {
                this.end_boot(cx);
                // Its server ran on while the app was closed.
                if this.panes.get(&id).is_some_and(|pane| pane.view.read(cx).ran_on()) {
                    this.server_named(id, cx);
                }
            }
            PaneEvent::Status(info) => {
                this.on_pane_status(id, info, window, cx);
                this.come_back_heard(id, info, window, cx);
                this.feed_chat(id, cx);
                if this.chat_takes(id, cx) == Some(true) {
                    this.tell_ground(id, cx);
                }
            }
            PaneEvent::Topic => this.topic_said(id, cx),
            PaneEvent::Command => {
                this.server_may_end(id, cx);
                cx.notify()
            }
            PaneEvent::NamesServer => this.server_named(id, cx),
            PaneEvent::Ran(ran) => this.command_ended(id, ran, window, cx),
            PaneEvent::Cwd(dir) => this.pane_reported_cwd(id, dir, cx),
            PaneEvent::OpenPath { workspace, rel, line, col } => {
                this.open_path(id, workspace, rel.clone(), *line, *col, window, cx)
            }
            PaneEvent::PasteImageOnHost(image) => {
                this.paste_image_on_host(id, image.clone(), window, cx)
            }
            PaneEvent::Web { url, way } => this.open_web_way(id, url, *way, window, cx),
            PaneEvent::Quote { to, text } => this.quote_to(id, *to, text, window, cx),
            PaneEvent::Hint { text, refused } => this.hint(id, text.clone(), *refused, cx),
            PaneEvent::Chat(asks) => this.chat_asks(id, asks, window, cx),
        })
    }

    fn bind_pane_events(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.panes.get(&id).map(|pane| pane.view.clone()) else { return };
        let events = Self::pane_events(id, &view, window, cx);
        if let Some(pane) = self.panes.get_mut(&id) {
            pane._events = events;
        }
    }

    /// Ctrl +/-/0 in pane `id`: with `settings.zoomScope` "pane" only that pane changes (reset:
    /// back to the global size), and its leaf keeps the size; else every pane takes the new global
    /// size, losing sizes of their own, and the config keeps it.
    fn zoom(
        &mut self,
        intent: ZoomIntent,
        id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let step = |size: f32, intent| match intent {
            ZoomIntent::In => clamp_font_size(f64::from(size), 1.0) as f32,
            ZoomIntent::Out => clamp_font_size(f64::from(size), -1.0) as f32,
            ZoomIntent::Reset => DEFAULT_FONT_SIZE as f32,
        };
        let per_pane =
            crate::config::setting_value(cx, "zoomScope").and_then(|v| v.as_str()) == Some("pane");
        if per_pane {
            let Some(pane) = self.panes.get(&id) else { return };
            let global = self.font_size;
            let own = pane.view.update(cx, |view, cx| {
                let (size, own) = match intent {
                    ZoomIntent::Reset => (global, None),
                    _ => {
                        let next = step(view.font_size(), intent);
                        (next, Some(next))
                    }
                };
                view.font_override = own;
                view.set_font_size(size, window, cx);
                own
            });
            self.edit_leaf(id, |tabs| tabs.set_font_size(id, own));
            self.save_font_size_soon(cx);
            return;
        }
        let next = step(self.font_size, intent);
        if next == self.font_size && intent != ZoomIntent::Reset {
            return; // at the end of the range
        }
        let changed = next != self.font_size;
        self.set_global_font(next, window, cx);
        if changed {
            self.save_font_size_soon(cx);
        }
    }

    /// Every pane at the global size `size` without a size of its own, their leaves too, in every
    /// tab and window: a leaf's `fontSize` left behind would come back at the next start, and on
    /// the other devices with the workspace.
    pub(super) fn set_global_font(
        &mut self,
        size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.font_size = size;
        for pane in self.panes.values() {
            pane.view.update(cx, |view, cx| {
                view.font_override = None;
                view.set_font_size(size, window, cx);
            });
        }
        self.tabs.clear_font_sizes();
        for detached in self.detached.panes.values_mut() {
            detached.leaf = tree::clear_all_font_sizes(&detached.leaf);
        }
        cx.notify();
    }

    /// What a zoom changed goes into the config once the keys rest: the global size, and a pane's
    /// own in its workspace's layout, whose save waits meanwhile (`observe_workspace_layouts`). A
    /// held Ctrl+= steps at the key repeat's rate, and every save is a write to disk on this
    /// thread (#201). A close saves one still waiting (`flush`).
    fn save_font_size_soon(&mut self, cx: &mut Context<Self>) {
        self.font_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FONT_SAVE_DELAY).await;
            let _ = this.update(cx, |this, cx| this.save_font_size(cx));
        }));
    }

    fn save_font_size(&mut self, cx: &mut Context<Self>) {
        self.font_save = None;
        let saved = crate::config::setting_value(cx, "fontSize").and_then(Value::as_f64);
        if saved != Some(f64::from(self.font_size)) {
            crate::config::set_setting(cx, "fontSize", serde_json::json!(self.font_size));
        }
        self.commit_layouts(cx);
    }

    /// The first shell printed (or the watchdog ran out): the boot screen fades out.
    fn end_boot(&mut self, cx: &mut Context<Self>) {
        if self.boot != Boot::Showing {
            return;
        }
        self.boot = Boot::Fading;
        cx.notify();
        // At once while nothing moves.
        let fade = trunkr_ui::motion::duration(cx, BOOT_FADE_MS);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(fade).await;
            let _ = this.update(cx, |this, cx| {
                this.boot = Boot::Gone;
                cx.notify();
            });
        })
        .detach();
    }

    /// Makes `id` the active pane and gives it the keyboard.
    fn activate(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.panes.get(&id).map(|pane| pane.view.clone());
        if view.is_none() && !self.no_shell(id) {
            return;
        }
        let away = !self.panes_in_front();
        // A pane taking the keys brings the panes back over any page and in front of an open
        // document, which stays open.
        self.leave_page();
        self.projects.chosen = None;
        self.side.send_back();
        let previous = std::mem::replace(&mut self.active, id);
        // The active pane of a window the user is in: looked at.
        if window.is_window_active() {
            self.pane_seen(id, previous != id || away, cx);
            self.ended_seen(cx);
        }
        self.activated.touch(id);
        self.goes_first(id, window, cx);
        let handle = match &view {
            Some(view) => view.read(cx).focus_handle().clone(),
            None => self.browser_focus(id, cx),
        };
        // An open dialog keeps the keys (a notification's click under it, #891): the pane gets
        // them once it is answered.
        if !self.overlay.update(cx, |o, cx| o.focus_after_dialogs(&handle, cx)) {
            window.focus(&handle, cx);
        }
        // Panes are cached views: the two whose cursor changes must be told to draw again.
        if let Some(view) = view {
            view.update(cx, |_, cx| cx.notify());
        }
        if let Some(previous) = self.panes.get(&previous).filter(|_| previous != id) {
            // A find is the searched pane's: leaving the pane ends it.
            previous.view.update(cx, |view, cx| {
                view.drop_find(cx);
                cx.notify();
            });
        }
        cx.notify();
    }

    /// Activates the pane of the active tab that was active last.
    fn activate_in_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.count() == 0 {
            return;
        }
        match self.last_active(self.tabs.active()) {
            Some(id) => self.activate(id, window, cx),
            // Its panes are all in windows of their own: the page that says so has the keyboard.
            None => window.focus(&self.empty_focus, cx),
        }
    }

    /// The pane of `tab` that was active last.
    /// Of panes never active, the first (as a restored tab starts on its first pane).
    fn last_active(&self, tab: &Node) -> Option<PaneId> {
        let panes = layout::panes(tab).into_iter().rev();
        panes.max_by_key(|&id| self.activated.when(id))
    }

    fn close_pane(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.end_there(&[id], cx);
        if let Some(tab) = self.detached.panes.get(&id).map(|detached| detached.tab) {
            // Asked from inside its own window, which no handle update reaches while it runs.
            if window.window_handle() == self.window_of(id) {
                window.remove_window();
            }
            let was = self.closing_in(tab);
            self.abandon_detached(id, cx);
            self.tabs.remove_empty_tab(tab);
            // From the main window (a chord, Ctrl+K) at once: no handle update reaches it now.
            if window.window_handle() == self.main_window {
                return self.after_close(was, window, cx);
            }
            // `window` is the pane's own, which is closing: what the main window shows now is up to
            // that window, once this update is over.
            let workspace = cx.weak_entity();
            let _ = self.main_window.update(cx, move |_, window, cx| {
                window.defer(cx, move |window, cx| {
                    let _ = workspace.update(cx, |ws, cx| ws.after_close(was, window, cx));
                });
            });
            cx.notify();
            return;
        }
        let key = self.tabs.tab_of(id).and_then(|index| self.tabs.tab_key(index));
        let was = key.map(|key| self.closing_in(key));
        self.forget_pane(id, cx);
        self.tabs.close_pane(id);
        if let Some(was) = was {
            self.after_close(was, window, cx);
        }
    }

    /// What is known of tab `key` before something in it, or all of it, closes.
    fn closing_in(&self, key: TabKey) -> Closing {
        let index = self.tabs.index_of_key(key);
        Closing {
            key,
            front: index == Some(self.tabs.active_index()) && !self.on_empty_place(),
            place: index.and_then(|index| self.place_of_tab(index)),
        }
    }

    /// What shows once a pane or a tab closed. Under a page the page stays. Where the tab in front
    /// went, its checkout stays the one the user is in: with the tab of it active last, else with
    /// its empty view. A loose tab gives way to the tab active before it. Home comes up only once
    /// no tab is left at all.
    fn after_close(&mut self, was: Closing, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if self.page.is_some() {
            return self.mend_active();
        }
        if self.tabs.count() == 0 {
            return self.show_home(window, cx);
        }
        if !was.front {
            return self.mend_active();
        }
        if self.tabs.index_of_key(was.key).is_some() {
            let there = layout::contains(self.tabs.active(), self.active);
            // Not from under a document someone reads.
            return match self.side.front() {
                None if !there => self.activate_in_tab(window, cx),
                _ => self.mend_active(),
            };
        }
        let next = self.last_pane_in(was.place.as_ref());
        let next = match (next, was.place) {
            (None, Some(place)) => return self.show_empty(place, window, cx),
            (None, None) => self.last_pane_of(|_| true),
            (next, _) => next,
        };
        // The tab itself, also where its panes are all out in windows of their own.
        if let Some(index) = next.and_then(|pane| self.tab_index_of_pane(pane)) {
            self.tabs.select(index);
        }
        self.activate_in_tab(window, cx);
    }

    /// The active pane closed behind a page or an empty view: another one of its tab is the active
    /// one, with nothing brought up.
    fn mend_active(&mut self) {
        let there = self.detached.panes.contains_key(&self.active)
            || layout::contains(self.tabs.active(), self.active);
        if !there && let Some(id) = self.last_active(self.tabs.active()) {
            self.active = id;
        }
    }

    /// Back from a page to what it covers: the empty view of the checkout chosen, else the tab in
    /// front.
    fn resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_page();
        match self.projects.chosen.clone() {
            Some(place) => self.show_empty(place, window, cx),
            None => self.activate_in_tab(window, cx),
        }
        cx.notify();
    }

    /// The user closes pane `id` (its ×, its row's, its menu, its chord): asked first, in the pane
    /// itself where that is on screen, then closed with the way back offered.
    fn close_pane_of(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.pane_label(id, cx);
        let close = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            let Some(index) = ws.tab_index_of_pane(id) else { return };
            let (name, kept) = (ws.pane_label(id, cx), ws.kept_of(&[id]));
            let leaf = ws.detached_leaf(id).or_else(|| ws.tabs.leaf(id)).cloned();
            if let Some((key, leaf)) = ws.tabs.tab_key(index).zip(leaf) {
                ws.tabs.remember_pane(key, &leaf);
                ws.keep_closed(kept);
            }
            ws.close_pane(id, window, cx);
            ws.say_closed("Pane closed", name.to_string(), cx);
        };
        self.ask_to_close(("pane", &name), &[id], Some(id), close, window, cx);
    }

    /// The question that stands in a pane goes once that is no longer in view: over another one it
    /// would seem to ask about that.
    fn drop_stray_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((pane, _)) = &self.closing else { return };
        if self.question_in(*pane).is_none() {
            let (_, card) = self.closing.take().expect("just looked at");
            window.defer(cx, move |window, cx| card.close(window, cx));
        }
    }

    /// Where the question about pane `id` stands in it: `None` while the pane is not on screen, lies
    /// under a document or is too small, and the question is the window's.
    fn question_in(&self, id: PaneId) -> Option<trunkr_ui::Within> {
        if !self.panes_in_view().contains(&id) || self.doc_over().is_some() {
            return None;
        }
        let spot = self.drags.pane_bounds.get(&id)?.clone();
        trunkr_ui::Within::fits(spot.bounds.get()).then(|| trunkr_ui::Within {
            bounds: Rc::new(move || spot.bounds.get()),
            radius: CARD_RADIUS,
        })
    }

    /// Runs `close` on the yes to the one question a tab and a pane ask before `panes` close: `what`
    /// is a "tab" or a "pane" the sidebar calls `name`, which the question leaves out where it
    /// stands `within` the pane. Enter is the yes where nothing is lost with it.
    fn ask_to_close(
        &mut self,
        (what, name): (&str, &str),
        panes: &[PaneId],
        pane: Option<PaneId>,
        close: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use trunkr_ui::{Choice, ChoiceKind, DialogOptions};
        let within = pane.and_then(|id| self.question_in(id));
        let asked = close_question(what, within.is_none().then_some(name), self.ends_in(panes, cx));
        // The chord that asks is over, and what it did is on screen.
        self.hud_reset(cx);
        let this = cx.entity().downgrade();
        let (loses, stands) = (asked.loses, within.as_ref().and(pane));
        let (what, name, panes) = (what.to_owned(), name.to_owned(), panes.to_vec());
        let answer = move |yes: bool, window: &mut Window, cx: &mut gpui::App| {
            let _ = this.update(cx, |ws, cx| match yes {
                // Something began in it meanwhile that the question did not speak of.
                true if !loses && ws.ends_in(&panes, cx).said().is_some() => {
                    ws.ask_to_close((&what, &name), &panes, pane, close, window, cx);
                }
                true => close(ws, window, cx),
                false => {}
            });
        };
        let yes = if asked.loses { ChoiceKind::Danger } else { ChoiceKind::Primary };
        let choices =
            vec![Choice::new("Cancel", ChoiceKind::Normal, false), Choice::new("Close", yes, true)];
        let mut opts = DialogOptions::new(asked.title, choices);
        opts.body = asked.body.map(SharedString::from);
        opts.within = within;
        let card = trunkr_ui::open_dialog_handle(window, cx, opts, answer);
        self.closing = stands.zip(card);
    }

    /// What comes back with each of `panes` once it closed.
    fn kept_of(&self, panes: &[PaneId]) -> HashMap<PaneId, Kept> {
        let kept = |&id: &PaneId| {
            let agent = &self.panes.get(&id)?.agent;
            let talk = agent.remembered.clone().or_else(|| agent.waits.clone());
            let (queued, promise) = (self.queued_texts(id), self.promised_to(id));
            Some((id, Kept { talk, queued, was: Some(id), promise }))
        };
        panes.iter().filter_map(kept).collect()
    }

    /// `kept` stays with what was closed last, as long as that can come back.
    fn keep_closed(&mut self, kept: HashMap<PaneId, Kept>) {
        if let Some((key, _)) = self.tabs.last_closed() {
            self.closed_kept.insert(key, kept);
        }
        self.closed_kept.retain(|&key, _| self.tabs.is_closed(key));
    }

    /// What closing `panes` ends that Undo does not bring back. A shell at its prompt comes back as
    /// it was, an agent at rest with its conversation.
    fn ends_in(&self, panes: &[PaneId], cx: &gpui::App) -> Ends {
        let mut ends = Ends::default();
        // One list of the processes answers for all of them.
        let since = Instant::now();
        for &id in panes.iter().filter(|&&id| self.is_live(id)) {
            let Some(pane) = self.panes.get(&id) else { continue };
            // The agent's own word: neither its limit nor a question of its tools is work.
            let info = pane.view.read(cx).pulse().filter(|_| self.agent_of(id, cx).is_some());
            // What waits in a chat goes with it whatever its agent does, or if that is gone.
            let chat = pane.view.read(cx).chat().is_some();
            ends.unsent += usize::from(chat && pane.view.read(cx).has_unsent());
            match trunkr_pulse::state::shown_state(info, true) {
                Some(AgentState::Working) => ends.working += 1,
                Some(AgentState::NeedsYou) => ends.waiting += 1,
                _ if pane.launch.ssh.is_some() => ends.servers += 1,
                _ if self.in_wsl(id, cx) => ends.unknown += 1,
                // A chat at rest whose agent left something running beside it.
                _ if self.chat_leaves(id, cx) > 0 => ends.commands += self.chat_leaves(id, cx),
                _ if info.is_some() => {
                    let spoke = info.is_some_and(|info| info.status == trunkr_pulse::Status::Done);
                    ends.open += usize::from(spoke && pane.agent.remembered.is_none());
                    ends.unsent += usize::from(!chat && pane.view.read(cx).has_unsent());
                }
                _ => ends.commands += usize::from(self.runs_something(id, since, cx)),
            }
        }
        ends
    }

    /// What a new start of pane `pane` ends that does not come back. What was written in a chat
    /// stays there.
    fn ends_by_restart(&self, pane: PaneId, cx: &gpui::App) -> Ends {
        let ends = self.ends_in(&[pane], cx);
        let chat = self.chat_in(pane, cx).is_some();
        Ends { unsent: if chat { 0 } else { ends.unsent }, ..ends }
    }

    /// Whether something ends with pane `pane` that does not come back.
    fn loses(&self, pane: PaneId, cx: &gpui::App) -> bool {
        self.ends_by_restart(pane, cx) != Ends::default()
    }

    /// Asks (title, body, yes) before pane `pane` starts anew: in red where something running in it
    /// ends with that, which the body says too.
    fn ask_anew(
        &mut self,
        pane: PaneId,
        (title, body, yes): (String, String, String),
        window: &mut Window,
        cx: &mut Context<Self>,
        go: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let this = cx.weak_entity();
        let answer = move |ok: bool, window: &mut Window, cx: &mut gpui::App| {
            if ok {
                let _ = this.update(cx, |ws, cx| go(ws, window, cx));
            }
        };
        match self.loses(pane, cx) {
            true => confirm(window, cx, title, body, yes, "Cancel", answer),
            false => agree(window, cx, title, body, yes, "Cancel", answer),
        }
    }

    /// A pane with a fresh shell, not yet placed in a tab.
    fn open_pane(
        &mut self,
        launch: PaneLaunch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneId {
        let id = self.tabs.next_pane_id();
        self.start_pane(id, launch, window, cx);
        id
    }

    /// Commands the user asked for here ([`crate::config::confirm_commands`]), for the panes this
    /// very update starts too: the launcher takes them now, not when the observer of
    /// [`crate::config::Confirmed`] runs.
    pub(super) fn confirm_commands<'a>(
        &mut self,
        commands: impl IntoIterator<Item = &'a str>,
        cx: &mut Context<Self>,
    ) {
        crate::config::confirm_commands(cx, commands);
        self.launcher.set_confirmed(crate::config::confirmed_here(cx));
    }

    /// Starts the shell of pane `id` (or its ssh) on a thread of its own ([`start`]): the pane is
    /// there at once and its program comes when it runs. One that does not start or connect says
    /// why in its place. A browser pane needs no shell, in any build.
    fn start_pane(
        &mut self,
        id: PaneId,
        launch: PaneLaunch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let waits = self.panes.get(&id).and_then(|pane| pane.agent.waits.clone());
        self.start_pane_on(id, launch, None, waits, window, cx);
    }

    /// [`Self::start_pane`]; with `on` its agent goes on with a conversation, else with the one that
    /// `waits`: whoever takes the old pane out first hands on what waited there.
    fn start_pane_on(
        &mut self,
        id: PaneId,
        launch: PaneLaunch,
        on: Option<failover::Continue>,
        waits: Option<Thread>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.no_shell(id) {
            return;
        }
        let start = self.after_rename(id, (launch, on, waits), window, cx);
        let Some((mut launch, on, waits)) = start else { return };
        self.messages_over(id, cx);
        // One whose program ended for a while is where it was.
        let rests = self.rest_over(id);
        let waited = match &on {
            Some(on) => on.waits(),
            None => waits,
        };
        let again = on.is_none();
        // One that waits for the user since a restart still does after its folder got another name.
        if rests.is_none() || again || self.waits_since_restart(id).is_none() {
            self.comes_along(id, waited.as_ref().filter(|_| again), cx);
        }
        // Whatever starts here, no other start is waited for any more.
        if on.is_some() {
            self.failover.remove(&id);
        } else {
            self.leave_switch(id, cx);
        }
        // An agent that goes on by itself still has its helpers, and is still the one's that
        // started it. So is a pane that has yet to run the command it was started for.
        let to_run = self.panes.get(&id).is_some_and(|pane| {
            let once = &pane.agent.place.runs_once;
            pane.refusal.is_some() && once.is_some() && *once == launch.start_command
        });
        let goes_on = self.says_something(id);
        let by_itself = on.as_ref().is_some_and(|on| on.by_itself);
        if to_run || goes_on || rests.is_some() || by_itself {
            self.forget_session(id);
        } else {
            self.forget_started(id);
        }
        if let Some(session) = crate::launch::give_ssh_session(&mut launch) {
            self.edit_leaf(id, |tabs| tabs.set_ssh_session(id, &session));
        }
        let theme = crate::theme::palette(cx);
        let mut workspace = self.workspace_launch(id, cx);
        workspace.note = launch.ssh_folder.as_ref().and_then(|_| self.note_of_pane(id, cx));
        let profiles = crate::config::ssh_profiles(cx);
        let mut launched = self.launcher.launch_pane(id, &launch, &workspace, &profiles);
        if let Ok(started) = &mut launched {
            let index = self.tab_index_of_pane(id);
            started.comes_from(index.and_then(|index| self.tabs.place(index)));
            if let Some(folder) = rests.flatten() {
                started.spec.cwd = folder;
            }
        }
        let left = self.panes.get(&id).and_then(|pane| pane.agent.place.left.clone());
        let goes = on.zip(launched.as_mut().ok()).and_then(|(on, launch)| on.apply(launch));
        let (agent, mut thread) =
            goes.map_or((None, None), |(agent, thread)| (Some(agent), thread));
        if let Some(waited) = waited.filter(|_| agent.is_none()) {
            let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
            thread = match config.filter(|_| again) {
                Some(config) => {
                    let left = left.clone();
                    crate::resume::again(config, id, waited, left, &launch, &mut launched)
                }
                None if launched.as_ref().is_ok_and(|l| l.account_error.is_none()) => None,
                None => Some(waited),
            };
        }
        self.says_at_start(id, &mut launched, thread.as_ref(), cx);
        // Two programs in one conversation would tear it apart.
        self.rest_chat(id, cx);
        if let Ok(started) = &mut launched {
            started.after = self.leaves_chat(id, cx);
            self.start_as_picked(id, &launch, started, cx);
        }
        let kind = self.launcher.shell_kind(&launch, &workspace);
        let (chat, in_terminal) = match chat::chat_start(&launch, kind, &launched) {
            Some(Ok(chat)) => (Some(chat), None),
            Some(Err(why)) => (None, Some(why)),
            None => (None, None),
        };
        if chat.is_none() {
            // It is there again once the pane shows its chat.
            self.leave_unsent(id, cx);
            self.chats.remove(&id);
        }
        let label = self.launcher.ssh_label(&launch, &profiles);
        let pending =
            Shell::pending(&launched, label.clone(), theme).named(&launch).resumed(thread);
        self.new_pane(id, pending, launch, window, cx);
        if let Some(pane) = self.panes.get_mut(&id) {
            pane.agent.place.left = left;
        }
        // Typed by hand the first time, so the pane's picks do not name it.
        if agent.is_some() {
            self.started_with(id, agent, cx);
        }
        // This pane only: a launch of 8 must not start 8 rounds over every pane.
        self.refresh_panes(Some(id), cx).detach();
        if let Some(why) = in_terminal {
            self.hint(id, why, false, cx);
        }
        match (chat, launched) {
            (Some(chat), Ok(launch)) => self.begin_chat(id, launch, chat, cx),
            (_, launched) => self.start_shell(id, launched, label, theme, window, cx),
        }
        self.waits_again(id, cx);
    }

    /// The picker's SSH row: a tab of its own with one pane on that target, in the home folder.
    fn open_ssh(&mut self, action: &OpenSsh, window: &mut Window, cx: &mut Context<Self>) {
        self.open_servers("", &[(action.target.clone(), action.name.clone())], window, cx);
    }

    /// A tab with a pane on each of `targets` (a leaf's `ssh`, and its name), called `title`; without
    /// one it goes by its pane, which goes by its server.
    fn open_servers(
        &mut self,
        title: &str,
        targets: &[(serde_json::Value, String)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use trunkr_core::wizard::{Cells, apply_ssh_group, slice_cells};
        let before = self.tabs.active_index();
        let (rows, cols, cells) = apply_ssh_group(&Cells::default(), targets);
        let mut cells = slice_cells(&cells, rows, cols);
        if let Some(home) = trunkr_config::paths::home_dir() {
            for cell in cells.iter_mut().flatten() {
                cell.insert("cwd".into(), home.to_string_lossy().into_owned().into());
            }
        }
        // It belongs where the user is; its folder is the server's.
        let place = self.chosen_place();
        let Some(ids) = self.tabs.open_grid_tab(title, rows, cols, &cells) else { return };
        if title.is_empty() {
            self.tabs.untitle(self.tabs.active_index());
        }
        self.tabs.set_place(self.tabs.active_index(), place);
        self.start_tab(ids, HashMap::new(), None, before, window, cx);
    }

    /// The picker dispatches on the workspace, which the pane's Ctrl+F binding never reaches, so it
    /// is handed to the pane here. Not while a page or a document covers the panes: the bar would
    /// open in a pane nobody sees.
    fn find_in_pane(&mut self, _: &FindInPane, window: &mut Window, cx: &mut Context<Self>) {
        if !self.panes_in_front() {
            return;
        }
        if let Some(pane) = self.active_docked().and_then(|id| self.panes.get(&id)) {
            pane.view.update(cx, |view, cx| view.open_find(&Find, window, cx));
        }
    }

    fn clear_terminal(&mut self, _: &ClearTerminal, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = self.active_docked().and_then(|id| self.panes.get(&id)) {
            pane.view.update(cx, |view, cx| view.clear(cx));
        }
    }

    fn select_terminal(&mut self, _: &SelectTerminal, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = self.active_docked().and_then(|id| self.panes.get(&id)) {
            pane.view.update(cx, |view, cx| view.select_all(cx));
        }
    }

    fn set_theme(&mut self, action: &SetTheme, _: &mut Window, cx: &mut Context<Self>) {
        let Some(theme) = ThemeId::from_id(&action.id) else {
            log::error!("workspace::SetTheme: there is no theme {:?}", action.id);
            return;
        };
        crate::theme_wave::comes_from(crate::theme_wave::Origin::Middle, cx);
        self.apply_theme(trunkr_core::theme_file::Palette::builtin(theme), None, cx);
    }

    fn set_frame_size(&mut self, action: &SetFrameSize, _: &mut Window, cx: &mut Context<Self>) {
        let size = FrameSize::parse(Some(&action.size));
        if size.as_str() != action.size {
            log::error!("workspace::SetFrameSize: there is no frame size {:?}", action.size);
            return;
        }
        self.apply_frame(size, cx);
        cx.notify();
    }

    /// Ctrl+T: a terminal in the folder of the checkout the user is in, under a page (Home's
    /// "Empty terminal") in the home folder.
    fn new_tab(&mut self, _: &NewTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.page.is_none() && self.new_tab_in_draft(window, cx) {
            return;
        }
        let place = if self.page.is_none() { self.chosen_place() } else { None };
        self.new_tab_in(place, window, cx);
    }

    /// Alt+T, a closed message's Undo: the tab or pane closed last comes back where it was, with its
    /// layout, names and folders, each pane with a fresh shell, an agent with its conversation and
    /// the prompts queued for it.
    fn reopen_tab(&mut self, _: &ReopenTab, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.tabs.active_index();
        let Some(closed) = self.tabs.last_closed() else { return };
        let Some(ids) = self.tabs.reopen() else { return };
        self.drop_undo();
        self.leave_settings(cx);
        // A pane back beside a maximized one would stay unseen.
        self.restore();
        // Its workspace is open again by now: that tab is selected instead.
        if ids.is_empty() {
            self.activate_in_tab(window, cx);
            cx.notify();
            return;
        }
        let kept = self.kept_for(closed, &ids);
        self.bring_draft_back(&ids);
        // The reopened tab came last, so tab `before` kept its index.
        self.start_tab(ids, kept, None, before, window, cx);
    }

    /// What was kept with a closed tab or pane, for the panes `now` open in the places of the ones it
    /// `had`: they can have got other ids. Nothing for a layout that is another one by now.
    fn kept_for(
        &mut self,
        (key, had): (TabKey, Vec<PaneId>),
        now: &[PaneId],
    ) -> HashMap<PaneId, Kept> {
        if had.len() != now.len() {
            return HashMap::new();
        }
        let mut kept = self.closed_kept.remove(&key).unwrap_or_default();
        had.iter().zip(now).filter_map(|(had, &now)| Some((now, kept.remove(had)?))).collect()
    }

    /// Ctrl+W, the picker's "Close tab". Not under Home or the wizard (#859): the tab would close
    /// unseen.
    fn close_front_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if !self.panes_in_front() {
            return;
        }
        if let Some(&pane) = self.panes_in_tab(self.tabs.active_index()).first() {
            self.close_tab_of(pane, window, cx);
        }
    }

    /// Everything kept for a pane that left its tab. Dropping its view drops its terminal, which
    /// kills the shell.
    pub(super) fn forget_pane(&mut self, id: PaneId, cx: &mut Context<Self>) {
        self.leave_switch(id, cx);
        self.leave_unsent(id, cx);
        self.note_draft(id, cx);
        self.panes.remove(&id);
        self.chats.remove(&id);
        self.gone_for_good(id, cx);
        self.drags.pane_bounds.remove(&id);
        self.drop_queue(id);
        self.forget_ask(id);
        self.launcher.ssh_ended(id);
        self.ssh_panes.remove(&id);
        self.end_rename_of(id);
        self.former_names.remove(&id);
        self.activated.forget(id);
        self.maximized.remove(&id);
        self.forget_handoff(id, cx);
        self.forget_messages(id);
        self.tend_drafts(cx);
    }

    /// A sign-in or -out from anywhere (a submit, the heartbeat, the clock): the account button
    /// follows, a sign-out is said once (it blocks nothing), and an account without a username
    /// is asked for one.
    fn account_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let signed_in = crate::account::state(cx).status != trunkr_account::AuthStatus::LoggedOut;
        // The user's own Sign out or Delete is seen where it was pressed; a sign-out by the server
        // comes on its own. Any signed-out state takes the mark: a Sign out after the server's would
        // leave it for later.
        let by_hand = !signed_in && crate::account::take_logout_by_hand(cx);
        if self.signed_in == Some(true) && !signed_in && !by_hand {
            let said = Message::failed("Account", SIGNED_OUT);
            self.say(said.at(Target::Page("Account")).stays("signed-out"), cx);
        }
        self.signed_in = Some(signed_in);
        if signed_in {
            self.unsay("signed-out", cx);
            crate::account_dialogs::ensure_username(window, cx);
            self.tell_premium(cx);
        } else {
            crate::account_dialogs::drop_username_prompt(window, cx);
        }
        cx.notify();
    }

    /// Closes tab `index`, its terminals with it.
    fn close_tab_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (title, kept) = (self.tab_label(index, cx), self.kept_of(&self.panes_in_tab(index)));
        // The torn-off ones too, while they are still there.
        self.end_there(&self.panes_in_tab(index), cx);
        for id in self.panes_in_tab(index) {
            self.note_draft(id, cx);
        }
        self.take_back_detached(index, cx);
        let was = self.tabs.tab_key(index).map(|key| self.closing_in(key));
        let closed = self.tabs.close_tab(index);
        // A tab of no pane does not come back.
        if !closed.is_empty() {
            self.keep_closed(kept);
        }
        for &id in &closed {
            self.forget_pane(id, cx);
        }
        self.say_closed("Tab closed", title.to_string(), cx);
        let Some(was) = was else { return };
        let behind = !was.front;
        self.after_close(was, window, cx);
        // The click that closed a tab behind took the keyboard: the pane in front has it again.
        if behind && self.panes_in_front() {
            self.activate_in_tab(window, cx);
        }
    }

    /// Selects the tab holding `pane`. Clicks name a tab by a pane in it, never by its index: the
    /// index can shift before the click arrives (a background tab whose shell exited is gone).
    fn select_tab_of(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_detached(pane, cx) {
            return;
        }
        if let Some(index) = self.tab_index_of_pane(pane) {
            self.tabs.select(index);
            self.activate_in_tab(window, cx);
        }
    }

    /// A tab's chip or its row in the sidebar: select it and show all of it, so a pane a pane row
    /// put full-frame gives the frame back.
    fn show_tab_of(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.select_tab_of(pane, window, cx);
        self.restore();
        cx.notify();
    }

    /// The kept terminals an agent runs in: "End all…" counts them as the quit does.
    pub(crate) fn agents_in_terminals(&self, cx: &gpui::App) -> usize {
        let kept = self.panes.keys().filter(|&&pane| {
            self.is_live(pane) && self.on_holder(pane, cx) && !self.chats.contains_key(&pane)
        });
        kept.filter(|&&pane| self.runs_agent(pane, cx)).count()
    }

    /// The leaves of the panes whose program ended (#837): their holders run on while the pane
    /// shows its last screen, but nothing of theirs ends with them.
    pub(crate) fn ended_leaves(&self) -> Vec<String> {
        let ended = self.panes.keys().filter(|&&p| !self.is_live(p));
        ended.map(|id| trunkr_core::layout::leaf_id(*id)).collect()
    }

    /// Whether `pane`'s shell runs: a pane that ended waits under its overlay without one, and one
    /// that never started has none from the start, before its end arrives (#726).
    fn is_live(&self, pane: PaneId) -> bool {
        let ended = self.ssh_panes.get(&pane).is_some_and(|s| s.ended.is_some());
        self.panes.get(&pane).is_some_and(|p| p.refusal.is_none()) && !ended
    }

    /// The user closes the tab holding `pane` (Ctrl+W, a chip's or a row's × or menu), under the same
    /// rule as a pane ([`Self::close_pane_of`]). Named by a pane in it, as clicks name a tab: its
    /// index can shift while the question is up.
    fn close_tab_of(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index_of_pane(pane) else { return };
        let panes = self.panes_in_tab(index);
        // As the sidebar names it.
        let shown = self.tab_label(index, cx);
        let own = panes.clone();
        let close = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            // By any pane it still holds: the one that named it may have ended meanwhile.
            if let Some(index) = own.iter().find_map(|&p| ws.tab_index_of_pane(p)) {
                ws.close_tab_at(index, window, cx);
            }
        };
        self.ask_to_close(("tab", &shown), &panes, None, close, window, cx);
    }

    fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        self.tabs.move_tab(from, to);
        cx.notify();
    }

    /// `id`, wherever it is, made active and shown full-frame; on the pane that already fills
    /// the frame, the layout comes back (Alt+Enter on it).
    fn maximize_pane(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_detached(id, cx) {
            return;
        }
        self.select_tab_of(id, window, cx);
        self.activate(id, window, cx);
        let was = self.maximized_in_tab();
        self.restore();
        if was != Some(id) && layout::panes(self.tabs.active()).len() > 1 {
            self.maximized.insert(id);
        }
        cx.notify();
    }

    fn next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        self.step_tab(|tabs, among| tabs.next(among), window, cx);
    }

    fn prev_tab(&mut self, _: &PrevTab, window: &mut Window, cx: &mut Context<Self>) {
        self.step_tab(|tabs, among| tabs.prev(among), window, cx);
    }

    /// The tab after or before the one in front, among those the strip shows.
    fn step_tab(
        &mut self,
        step: fn(&mut Tabs, &dyn Fn(usize) -> bool),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let among = self.strip_tabs();
        if !among.is_empty() {
            step(&mut self.tabs, &|index| among.contains(&index));
            self.activate_in_tab(window, cx);
        }
    }

    fn split(&mut self, dir: Dir, window: &mut Window, cx: &mut Context<Self>) {
        if !self.enter_chosen(window, cx) {
            return;
        }
        // No pane is on screen to split: the checkout gets its first tab.
        if self.on_empty_place() {
            return self.new_tab(&NewTab, window, cx);
        }
        self.restore();
        if layout::panes(self.tabs.active()).is_empty() {
            let launch = self.launcher.fresh();
            let id = self.tabs.next_pane_id();
            if self.tabs.fill_active(id, &launch) {
                self.start_pane(id, launch, window, cx);
                self.activate(id, window, cx);
            }
            return;
        }
        // A browser pane has no launch to take over: a fresh one in the folder of its tab, with the
        // default account. Beside one in a server's folder it is that folder again.
        let mut launch = match self.panes.get(&self.active).map(|pane| &pane.launch) {
            None => {
                let place = self.place_of_pane(self.active);
                if place.as_ref().is_some_and(|place| !self.can_start_in(place, window, cx)) {
                    return;
                }
                self.terminal_in(place.as_ref())
            }
            Some(launch) => match launch.server_place() {
                Some(there) => PaneLaunch::on_server(&there),
                None => launch.split(),
            },
        };
        if let Some(root) = self.moved_root(self.active, launch.cwd.as_deref(), cx) {
            launch.cwd = Some(root.into());
        }
        // In the tab first: a pane of a workspace starts with the workspace's command and shell.
        let id = self.tabs.next_pane_id();
        if !self.tabs.split(self.active, dir, id, &launch) {
            // Its pane would be too small to use (#1187).
            return trunkr_ui::flash_refused(window, cx, NO_ROOM);
        }
        self.start_pane(id, launch, window, cx);
        self.activate(id, window, cx);
    }

    fn split_right(&mut self, _: &SplitRight, window: &mut Window, cx: &mut Context<Self>) {
        self.split(Dir::Row, window, cx);
    }

    fn split_down(&mut self, _: &SplitDown, window: &mut Window, cx: &mut Context<Self>) {
        self.split(Dir::Column, window, cx);
    }

    /// Ctrl+Shift+W. Not under Home or the wizard (#859), as [`Self::close_front_tab`].
    fn close_active(&mut self, _: &ClosePane, window: &mut Window, cx: &mut Context<Self>) {
        // On the overview it is the one with the ring.
        if let Some(pane) = self.overview_chosen(cx) {
            return self.close_pane_of(pane, window, cx);
        }
        if !self.panes_in_front() {
            return;
        }
        if let Some(id) = self.active_docked() {
            self.close_pane_of(id, window, cx);
        }
    }

    fn move_focus(&mut self, toward: Toward, window: &mut Window, cx: &mut Context<Self>) {
        if self.overview_arrow(toward, cx) || self.on_empty_place() {
            return;
        }
        let rects = layout::rects(self.tabs.active(), Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 });
        if let Some(id) = neighbor(&rects, self.active, toward) {
            self.go_to_pane(id, window, cx);
        }
    }

    /// Pane `id` of the active tab becomes the active one, and takes the place of one that is
    /// maximized.
    fn go_to_pane(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let maximized = self.restore();
        self.activate(id, window, cx);
        if maximized {
            self.maximized.insert(id);
        }
    }

    fn focus_left(&mut self, _: &FocusLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.move_focus(Toward::Left, window, cx);
    }

    fn focus_right(&mut self, _: &FocusRight, window: &mut Window, cx: &mut Context<Self>) {
        self.move_focus(Toward::Right, window, cx);
    }

    fn focus_up(&mut self, _: &FocusUp, window: &mut Window, cx: &mut Context<Self>) {
        self.move_focus(Toward::Up, window, cx);
    }

    fn focus_down(&mut self, _: &FocusDown, window: &mut Window, cx: &mut Context<Self>) {
        self.move_focus(Toward::Down, window, cx);
    }

    fn cycle_pane(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.overview_step(step < 0, cx) || self.on_empty_place() {
            return;
        }
        let panes = layout::panes(self.tabs.active());
        let Some(at) = panes.iter().position(|id| *id == self.active) else {
            return;
        };
        let next = (at as isize + step).rem_euclid(panes.len() as isize) as usize;
        self.go_to_pane(panes[next], window, cx);
    }

    fn next_pane(&mut self, _: &NextPane, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_pane(1, window, cx);
    }

    fn prev_pane(&mut self, _: &PrevPane, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_pane(-1, window, cx);
    }

    /// The active tab's maximized pane, if one is.
    fn maximized_in_tab(&self) -> Option<PaneId> {
        if self.tabs.count() == 0 {
            return None;
        }
        layout::panes(self.tabs.active()).into_iter().find(|id| self.maximized.contains(id))
    }

    /// Shows the active tab's panes again if one was maximized; true if one was.
    fn restore(&mut self) -> bool {
        self.esc.disarm();
        self.maximized_in_tab().is_some_and(|id| self.maximized.remove(&id))
    }

    fn toggle_maximize(&mut self, _: &ToggleMaximize, _: &mut Window, cx: &mut Context<Self>) {
        // Under Home (#891), as under a document: the tab it would change is not seen.
        if !self.panes_in_front() {
            return;
        }
        if !self.restore()
            && let Some(id) = self.active_docked()
            && layout::panes(self.tabs.active()).len() > 1
        {
            self.maximized.insert(id);
        }
        cx.notify();
    }

    fn even_panes(&mut self, _: &EvenPanes, _: &mut Window, cx: &mut Context<Self>) {
        if !self.panes_in_front() {
            return;
        }
        self.restore();
        self.tabs.even();
        cx.notify();
    }

    /// A bare Esc while a pane is maximized (`requestExitMaximizeViaEsc`): the first goes on to
    /// the terminal and arms, a second within 500 ms shows the whole layout again and stops here.
    fn escape_maximized(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = &e.keystroke.modifiers;
        let bare = !(m.control || m.alt || m.shift || m.platform || m.function);
        if e.keystroke.key != "escape" || !bare || self.maximized_in_tab().is_none() {
            return;
        }
        // A page over the panes (Home) takes its own Escapes: they neither count nor restore.
        if self.page.is_some() {
            self.esc.disarm();
            return;
        }
        // Under a document it would land on a pane the user cannot see.
        if self.side.front().is_some() {
            return;
        }
        if self.esc.press(trunkr_ui::mono_ms()) == EscPress::Exit {
            self.restore();
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Turns the split the active pane sits in, "Flip split" in the pane header menu. No default
    /// chord.
    fn flip_split(&mut self, _: &FlipSplit, _: &mut Window, cx: &mut Context<Self>) {
        if !self.panes_in_front() {
            return;
        }
        self.restore();
        if self.tabs.flip(self.active) {
            cx.notify();
        }
    }

    /// Swaps the active pane with its neighbour toward `toward`; the active pane stays active,
    /// in its new place.
    fn swap(&mut self, toward: Toward, cx: &mut Context<Self>) {
        if !self.panes_in_front() {
            return;
        }
        self.restore();
        let rects = layout::rects(self.tabs.active(), Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 });
        if let Some(other) = neighbor(&rects, self.active, toward) {
            self.tabs.swap(self.active, other);
        }
        cx.notify();
    }

    fn swap_left(&mut self, _: &SwapLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.swap(Toward::Left, cx);
    }

    fn swap_right(&mut self, _: &SwapRight, _: &mut Window, cx: &mut Context<Self>) {
        self.swap(Toward::Right, cx);
    }

    fn swap_up(&mut self, _: &SwapUp, _: &mut Window, cx: &mut Context<Self>) {
        self.swap(Toward::Up, cx);
    }

    fn swap_down(&mut self, _: &SwapDown, _: &mut Window, cx: &mut Context<Self>) {
        self.swap(Toward::Down, cx);
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        // It is not to see there, whatever the key did.
        if self.on_overview() {
            return;
        }
        self.sidebar.visible = !self.sidebar.visible;
        cx.notify();
    }

    /// Ctrl+K: the picker over the window, its field filled with `query`. While it is open, the
    /// same way in closes it.
    pub(super) fn open_picker(
        &mut self,
        action: &OpenPicker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_picker(&action.query, For::Everything, window, cx);
    }

    /// "Connect to a server": the picker with the servers alone, and where there is none yet the
    /// dialog that adds one.
    pub(super) fn connect_server(
        &mut self,
        _: &ConnectServer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let home = trunkr_config::paths::home_dir().unwrap_or_default();
        if crate::config::ssh_profiles(cx).is_empty()
            && crate::launch::config_hosts(&home).is_empty()
        {
            return self.add_server(&AddServer, window, cx);
        }
        self.toggle_picker("", For::Servers, window, cx);
    }

    /// The dialog of a new server, which a terminal then connects to.
    fn add_server(&mut self, _: &AddServer, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        settings::ssh::ask_profile(None, window, cx, move |id, window, cx| {
            let Some(id) = id else { return };
            let named = |p: &Value| p["id"] == id.as_str();
            let profile = crate::config::ssh_profiles(cx).into_iter().find(named);
            let name = profile.and_then(|p| Some(p["name"].as_str()?.to_owned()));
            let target = serde_json::json!({"kind": "profile", "id": id});
            let open = OpenSsh { target, name: name.unwrap_or_default() };
            let _ = this.update(cx, |ws, cx| ws.open_ssh(&open, window, cx));
        });
    }

    /// The picker as `open_picker` opens it, up for `what`.
    fn toggle_picker(
        &mut self,
        query: &str,
        what: For,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((picker, _)) = self.open.picker.as_ref() {
            let picker = picker.clone();
            return self.picker_closed(&picker, &PickerEvent::Closed(None), window, cx);
        }
        // One card over the window at a time; the keyboard goes back where the prompt list took
        // it from, so the picker gives it back there too.
        if let Some((list, _)) = self.open.prompts.take()
            && let Some(back) = list.read(cx).focus_before()
        {
            window.focus(&back, cx);
        }
        if let Some((list, _)) = self.open.earlier.take()
            && let Some(back) = list.read(cx).focus_before()
        {
            window.focus(&back, cx);
        }
        self.leave_pages(window, cx);
        // The pane actions need a tab in front; behind Home or the wizard there is none.
        let has_tab = self.panes_in_front() && self.tabs.count() > 0;
        let leaf = layout::leaf_id(self.active);
        let project = self.chosen_project();
        let shown = |id: &String| self.project_of_entry(id).is_some_and(|p| !p.hidden);
        // Whether the pane in front, which ended, is one on a server.
        let ended = self.starts_again(self.active).filter(|_| has_tab);
        let ended = ended.and(self.panes.get(&self.active)).map(|pane| pane.launch.ssh.is_some());
        let closes = |which| !self.tabs_to_close(which, self.active, cx).is_empty();
        let state = ActionState {
            flags: picker_flags(),
            has_tab,
            can_flip: has_tab && tree::can_flip_split(self.tabs.active(), &leaf),
            other_tabs: has_tab && closes(close_many::Which::Others),
            finished_tabs: has_tab && closes(close_many::Which::Finished),
            has_closed_tab: self.tabs.has_closed(),
            // A page shows no project as the chosen one.
            has_project: self.page.is_none() && project.as_ref().is_some_and(shown),
            has_repo: project.as_ref().is_some_and(|id| self.trusted_root(id).is_some()),
            has_worktree: self.page.is_none() && self.chosen_worktree().is_some(),
            restarts: ended == Some(false),
            reconnects: ended == Some(true),
            terminal: has_tab
                && self.panes.get(&self.active).is_some_and(|p| p.view.read(cx).chat().is_none()),
            clears: has_tab
                && ended.is_none()
                && self.panes.get(&self.active).is_some_and(|pane| pane.view.read(cx).clears()),
            makes_project: has_tab && self.folder_to_make(self.active).is_some(),
            agents_rest: self.any_rests(),
            continues: has_tab && self.can_continue(self.active, cx),
            accounts: has_tab && self.can_switch(self.active, cx),
        };
        let panes = self.open_panes(cx);
        let projects = &self.projects.built;
        let picker = cx.new(|cx| Picker::new(query, &state, projects, &panes, what, window, cx));
        let marks = panes
            .iter()
            .map(|p| {
                let mark = self.pane_mark(p.id, cx);
                (p.id, (mark, self.state_shown(p.id, cx)))
            })
            .collect();
        let picture = |p: &trunkr_core::projects::Project| {
            (p.id.clone(), (self.picture_of(p), p.name.clone()))
        };
        let pictures = projects.iter().map(picture).collect();
        let pill = self.open.picker_pill.clone();
        picker.update(cx, |picker, cx| {
            picker.set_marks(marks, pictures, cx);
            picker.set_button(pill);
        });
        if what == For::Everything {
            let places = self.picker_places(cx);
            picker.update(cx, |picker, cx| picker.finds_in(places, cx));
        }
        let events = cx.subscribe_in(&picker, window, Self::picker_closed);
        self.open.picker = Some((picker, events));
        cx.notify();
    }

    /// A pane row of the picker. The list is from when it opened: the pane may have closed since.
    fn show_pane(&mut self, action: &ShowPane, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.contains_key(&action.id) || self.is_browser(action.id) {
            self.show_pane_of(&layout::leaf_id(action.id), window, cx);
        } else {
            trunkr_ui::flash_refused(window, cx, "That pane is closed");
        }
    }

    /// The picker is done: the focus goes back where it was (unless a click outside put it
    /// somewhere else), and a choice runs as if its chord had been pressed.
    pub(super) fn picker_closed(
        &mut self,
        picker: &Entity<Picker>,
        event: &PickerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let run = match event {
            PickerEvent::Closed(run) => run.as_ref().map(|a| a.boxed_clone()),
            PickerEvent::GoOn(..) => None,
        };
        let (picker, root) = (picker.clone(), self.focus.clone());
        let back = move |window: &Window, cx: &gpui::App| {
            let picker = picker.read(cx);
            picker.has_focus(window, cx).then(|| picker.focus_before().unwrap_or(root))
        };
        self.open.picker = None;
        self.card_closed(back, run, window, cx);
        if let PickerEvent::GoOn(talk, there) = event {
            self.picked_talk(talk, *there, window, cx);
        }
    }

    /// A card over the window is done (the picker, the prompt list): `back` says where the
    /// keyboard goes while the card still has it, and `run` runs as if its chord had been pressed.
    pub(super) fn card_closed(
        &mut self,
        back: impl FnOnce(&Window, &gpui::App) -> Option<FocusHandle> + 'static,
        run: Option<Box<dyn Action>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.focus.clone();
        let finish = move |window: &mut Window, cx: &mut gpui::App| {
            if let Some(back) = back(window, cx) {
                window.focus(&back, cx);
            }
            if let Some(action) = run {
                // On the workspace's own element, where its actions listen; after this update.
                window.defer(cx, move |window, cx| root.dispatch_action(&*action, window, cx));
            }
        };
        cx.notify();
        // The card is the main window's, but `window` is the one that drew the workspace last:
        // with a pane torn off that can be the pane's, where neither of these would land.
        if window.window_handle() == self.main_window {
            finish(window, cx);
        } else {
            let _ = self.main_window.update(cx, |_, window, cx| finish(window, cx));
        }
    }

    /// The row the sidebar and the panes share: the window less the gutter on both sides.
    fn row_width(window: &Window) -> f32 {
        f32::from(window.viewport_size().width) - 2.0 * GUTTER
    }

    fn drag_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = &self.drags.divider else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            return self.end_divider_drag(cx);
        }
        match drag {
            Drag::Split { split, index, dir, from, sizes, room, children } => {
                if child_ids(layout::find_split(self.tabs.active(), split)) != *children {
                    self.drags.divider = None;
                    cx.notify();
                    return;
                }
                let at = f32::from(match dir {
                    Dir::Row => event.position.x,
                    Dir::Column => event.position.y,
                });
                if *room <= 0.0 {
                    return;
                }
                let delta = f64::from((at - from) / room);
                if let Some((a, b)) = drag_pair(sizes.0, sizes.1, delta) {
                    let (split, index) = (split.clone(), *index);
                    self.tabs.set_sizes(&split, index, a, b);
                    cx.notify();
                }
            }
            Drag::Sidebar(drag) => {
                let (x, panel) = (event.position.x.into(), self.side.beside());
                let width = drag.width_at(x, Self::row_width(window), panel, GUTTER);
                // A press on the grip alone chooses no width.
                if width != self.sidebar.width() {
                    self.sidebar.dragged = Some(width);
                    cx.notify();
                }
            }
            Drag::Panel(drag) => {
                let drag = *drag;
                self.drag_panel(drag, event.position.x.into(), window);
                cx.notify();
            }
        }
    }

    fn drag_end(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.end_divider_drag(cx);
    }

    fn end_divider_drag(&mut self, cx: &mut Context<Self>) {
        if self.drags.divider.take().is_some() {
            cx.notify();
        }
    }

    /// A divider's slim pill (`.divider::after`): faint under the pointer, strong while held.
    fn divider_pill(dir: Dir, held: bool, t: &ChromeTheme) -> Div {
        let pill = div().absolute().rounded(trunkr_ui::rpx(2.0)).bg(hsla(t.text_dim));
        let pill = if held {
            pill.opacity(0.95)
        } else {
            pill.opacity(0.0).group_hover("divider", |s| s.opacity(0.55))
        };
        // In the middle of the gap.
        match dir {
            Dir::Row => {
                pill.top(px(14.0)).bottom(px(14.0)).left(relative(0.5)).ml(px(-2.0)).w(px(4.0))
            }
            Dir::Column => {
                pill.left(px(14.0)).right(px(14.0)).top(relative(0.5)).mt(px(-2.0)).h(px(4.0))
            }
        }
    }

    /// The panes this window shows: the front tab's, but under a page, an empty place or a
    /// maximized one of them.
    fn panes_in_view(&self) -> Vec<PaneId> {
        if self.page.is_some() || self.on_empty_place() {
            return Vec::new();
        }
        let all = || layout::panes(self.tabs.active());
        self.maximized_in_tab().map_or_else(all, |id| vec![id])
    }

    /// This frame draws the panes `drawn`. The output of any other one, unless it is out in a
    /// window of its own, draws nothing until it is shown again.
    fn put_on_screen(&mut self, drawn: &[PaneId], window: &mut Window, cx: &mut Context<Self>) {
        for (id, pane) in &self.panes {
            if !drawn.contains(id) && !self.detached.panes.contains_key(id) {
                pane.view.read(cx).off_screen();
            }
        }
        self.on_screen = drawn.to_vec();
        self.start_blink(window, cx);
    }

    fn render_node(&mut self, node: &Node, cx: &mut Context<Self>) -> AnyElement {
        if tree::is_leaf(node) {
            return match layout::pane_of(tree::id_of(node)) {
                Some(id) => self.render_leaf(id, cx),
                None => div().into_any_element(),
            };
        }
        let t = *chrome(cx);
        let bounds =
            self.drags.split_bounds.entry(tree::id_of(node).to_owned()).or_default().clone();
        let mut container = match layout::axis(node) {
            Dir::Row => div().flex_row(),
            Dir::Column => div().flex_col(),
        }
        .relative()
        .flex()
        .size_full()
        .child({
            let bounds = bounds.clone();
            canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full()
        });
        for (i, (child, share)) in tree::children(node).iter().zip(layout::shares(node)).enumerate()
        {
            if i > 0 {
                container = container.child(self.render_divider(node, i - 1, &bounds, &t, cx));
            }
            // Grow by the share, from a basis of nothing.
            container = container.child(
                div()
                    .flex_grow(share as f32)
                    .flex_shrink_1()
                    .flex_basis(px(0.0))
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(self.render_node(child, cx)),
            );
        }
        container.into_any_element()
    }

    /// The gap after child `index` of `split`, its grip: dragging it moves only the two panes
    /// beside it, a double click makes those two even.
    fn render_divider(
        &self,
        split: &Node,
        index: usize,
        bounds: &Rc<Cell<Bounds<Pixels>>>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = tree::id_of(split).to_owned();
        let dir = layout::axis(split);
        let held = matches!(&self.drags.divider,
            Some(Drag::Split { split: s, index: i, .. }) if *s == id && *i == index);
        let shares = layout::shares(split);
        let pair = (shares[index], shares[index + 1]);
        let children = child_ids(Some(split));
        let gutters = GUTTER * (children.len() - 1) as f32;
        let gutter = div()
            .id(ElementId::Name(format!("divider-{id}-{index}").into()))
            .group("divider")
            .relative()
            .flex_shrink_0()
            .child(Self::divider_pill(dir, held, t))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener({
                    let bounds = bounds.clone();
                    move |this, event: &MouseDownEvent, _, cx| {
                        if event.click_count == 2 {
                            let half = (pair.0 + pair.1) / 2.0;
                            this.tabs.set_sizes(&id, index, half, half);
                            cx.stop_propagation();
                            return cx.notify();
                        }
                        let b = bounds.get();
                        let (from, length) = match dir {
                            Dir::Row => (event.position.x, b.size.width),
                            Dir::Column => (event.position.y, b.size.height),
                        };
                        this.drags.divider = Some(Drag::Split {
                            split: id.clone(),
                            index,
                            dir,
                            from: from.into(),
                            sizes: pair,
                            room: f32::from(length) - gutters,
                            children: children.clone(),
                        });
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            );
        match dir {
            Dir::Row => gutter.w(px(GUTTER)).h_full().cursor_col_resize(),
            Dir::Column => gutter.h(px(GUTTER)).w_full().cursor_row_resize(),
        }
        .into_any_element()
    }

    /// Drops a name field that hangs on `pane`, which is going: a field that leaves without a
    /// blur would keep every chord off for good.
    /// A tab's rename moves to another pane of its tab, if it has one.
    fn end_rename_of(&mut self, pane: PaneId) {
        let Some(what) = self.renaming.as_ref().map(|rename| rename.what) else {
            return;
        };
        match what {
            Renamed::Pane(p) if p == pane => self.renaming = None,
            Renamed::Tab(p) | Renamed::Project(p) if p == pane => {
                let other = self
                    .tab_index_of_pane(pane)
                    .and_then(|index| self.panes_in_tab(index).into_iter().find(|&q| q != pane));
                match other {
                    Some(q) => {
                        if let Some(rename) = self.renaming.as_mut() {
                            rename.what = match what {
                                Renamed::Project(_) => Renamed::Project(q),
                                _ => Renamed::Tab(q),
                            };
                        }
                    }
                    None => self.renaming = None,
                }
            }
            _ => {}
        }
    }

    /// The inline name field over `pane`'s name (`beginRename`): Enter or leaving it saves what
    /// is typed, trimmed and cut to 100; a blank one brings back the name it has by itself. Esc
    /// drops the edit.
    fn begin_rename(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.pane_label(pane, cx).to_string();
        let edit = (Renamed::Pane(pane), RenameAt::Header);
        self.begin_inline_edit(edit, &value, Some(value.clone()), window, cx);
    }

    /// [`Self::begin_rename`], in the pane's row of the sidebar: what the user is in stays in front.
    fn rename_in_row(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.pane_label(pane, cx).to_string();
        let edit = (Renamed::Pane(pane), RenameAt::Row);
        self.begin_inline_edit(edit, &value, Some(value.clone()), window, cx);
    }

    /// The inline field over the title of the tab holding `pane` in its sidebar row (a double click
    /// there, `renameTab`): saved trimmed; a blank title changes nothing.
    pub(super) fn begin_rename_tab(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rename_tab_at(pane, RenameAt::Row, window, cx);
    }

    /// [`Self::begin_rename_tab`], in the tab's row or in its chip.
    fn rename_tab_at(
        &mut self,
        pane: PaneId,
        at: RenameAt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index_of_pane(pane) else { return };
        // As its row shows it (#976).
        let value = self.tab_label(index, cx).to_string();
        let borrowed = self.tabs.given_title(index).is_none().then(|| value.clone());
        self.begin_inline_edit((Renamed::Tab(pane), at), &value, borrowed, window, cx);
    }

    fn begin_inline_edit(
        &mut self,
        (what, at): (Renamed, RenameAt),
        value: &str,
        borrowed: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let present = match what {
            // One out in a window of its own has a row here, and no header.
            Renamed::Pane(pane) if at == RenameAt::Row => self.leaf(pane).is_some(),
            Renamed::Pane(pane) => self.tabs.leaf(pane).is_some(),
            Renamed::Tab(pane) | Renamed::Project(pane) => self.tab_index_of_pane(pane).is_some(),
        };
        if self.renaming.is_some() || !present {
            return;
        }
        // Begun from the sidebar's list, it gives the keyboard back there.
        let list = self.list_has_keys(window);
        let field = cx.new(|cx| match what {
            Renamed::Project(_) => InlineEdit::asking(value, window, cx),
            _ => InlineEdit::new(value, window, cx),
        });
        let done = cx.subscribe_in(&field, window, move |this, field, event, window, cx| {
            // What the field is over now: a tab's rename moves to another of its panes when the
            // one it named closes (`end_rename_of`).
            let what = this.renaming.as_ref().map_or(what, |r| r.what);
            let borrowed = this.renaming.as_ref().and_then(|r| r.borrowed.as_deref());
            let unchanged = match event {
                InlineEditEvent::Commit(typed) => {
                    borrowed.is_some_and(|b| b.trim() == typed.trim())
                }
                _ => false,
            };
            if let InlineEditEvent::Commit(typed) = event {
                match what {
                    // Left as its header showed it: it goes on following what the pane does.
                    Renamed::Pane(_) if unchanged => {}
                    Renamed::Pane(pane) => {
                        this.rename_pane(pane, typed, cx);
                        if trunkr_core::pane_names::pane_name_cut(typed) {
                            trunkr_ui::flash(window, cx, trunkr_core::pane_names::NAME_CUT);
                        }
                    }
                    // Left as its row borrowed it: the row goes on following its pane (#976).
                    Renamed::Tab(_) if unchanged => {}
                    Renamed::Tab(pane) => {
                        this.rename_workspace_tab(pane, typed, cx);
                    }
                    Renamed::Project(pane) => this.make_project_of(pane, typed, window, cx),
                }
            }
            let at = this.renaming.take().map(|rename| rename.at);
            // The keyboard goes back to a pane: the one renamed in its header, else to the sidebar's
            // list it was begun from or where the user looks. Not from a click into what takes it,
            // which keeps it.
            let kept = field.read(cx).focus_handle(cx).is_focused(window);
            if kept || window.focused(cx).is_none() {
                match (what, &list) {
                    (Renamed::Pane(pane), _)
                        if at == Some(RenameAt::Header) && this.page.is_none() =>
                    {
                        this.activate(pane, window, cx);
                    }
                    (_, Some(list)) => window.focus(list, cx),
                    _ => this.keys_home(window, cx),
                }
            }
            cx.notify();
        });
        self.renaming = Some(Rename { what, field, borrowed, at, _done: done });
        cx.notify();
    }

    /// A header let go on the row of tab `to` (named by a pane in it): the pane moves there,
    /// beside the pane that tab had active, and that tab comes to the front (`moveSession`).
    pub(super) fn move_pane_to_tab_of(
        &mut self,
        pane: PaneId,
        tab_pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.take_header_drop(pane);
        let Some(to) = self.tabs.tab_of(tab_pane) else { return };
        let Some(beside) = self.tabs.iter().nth(to).and_then(|tab| self.last_active(tab)) else {
            return;
        };
        if self.tabs.move_pane(pane, to, beside) {
            // It leaves full-frame behind (`detachPane`), and the tab it joins shows all its
            // panes (`attachPane`).
            self.maximized.remove(&pane);
            self.restore();
            self.activate(pane, window, cx);
        }
        cx.notify();
    }
}

/// The flagged picker actions this build has. SFTP has no build flag: the title bar offers it in
/// every build.
pub(crate) fn picker_flags() -> Vec<Flag> {
    let on = Flags::this_build();
    let mut flags = vec![Flag::Sftp];
    flags.extend(on.browser_pane.then_some(Flag::BrowserPane));
    flags.extend(on.port_forwards.then_some(Flag::PortForwards));
    flags.extend(on.mcp_library.then_some(Flag::Library));
    flags
}

/// The ids of a split's children; none for no split.
fn child_ids(split: Option<&Node>) -> Vec<String> {
    split.map_or_else(Vec::new, |s| {
        tree::children(s).iter().map(|c| tree::id_of(c).to_owned()).collect()
    })
}

impl Workspace {
    /// The workspace's chords, which stand down while a name is being typed.
    fn with_actions(&self, d: Div, cx: &mut Context<Self>) -> Div {
        d.on_action(cx.listener(Self::new_tab))
            .on_action(cx.listener(Self::just_start))
            .on_action(cx.listener(Self::make_project))
            .on_action(cx.listener(Self::toggle_overview))
            .on_action(|_: &crate::account_card::SignIn, window, cx| {
                crate::account_card::open(trunkr_account::copy::Mode::Login, window, cx)
            })
            .on_action(|_: &crate::account_card::Register, window, cx| {
                crate::account_card::open(trunkr_account::copy::Mode::Register, window, cx)
            })
            .on_action(cx.listener(Self::open_home))
            .on_action(cx.listener(|ws, _: &first_steps::ShowFirstSteps, window, cx| {
                ws.show_first_steps(window, cx)
            }))
            .on_action(cx.listener(|ws, _: &tour::ShowTour, window, cx| ws.start_tour(window, cx)))
            .on_action(cx.listener(Self::open_folder))
            .on_action(cx.listener(Self::open_ssh))
            .on_action(cx.listener(Self::open_on_server))
            .on_action(cx.listener(Self::switch_pane_ssh))
            .on_action(cx.listener(Self::find_in_pane))
            .on_action(cx.listener(Self::clear_terminal))
            .on_action(cx.listener(Self::close_others))
            .on_action(cx.listener(Self::close_finished))
            .on_action(cx.listener(Self::select_terminal))
            .on_action(cx.listener(Self::split_browser))
            .on_action(cx.listener(Self::set_theme))
            .on_action(cx.listener(Self::set_frame_size))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(Self::open_account_settings))
            .on_action(cx.listener(Self::open_sync_settings))
            .on_action(cx.listener(Self::open_admin_settings))
            .on_action(cx.listener(Self::open_tools_settings))
            .on_action(cx.listener(Self::restart_to_update))
            .on_action(cx.listener(Self::close_front_tab))
            .on_action(cx.listener(Self::next_tab))
            .on_action(cx.listener(Self::prev_tab))
            .on_action(cx.listener(Self::open_workspace_action))
            .on_action(cx.listener(Self::show_pane))
            .on_action(cx.listener(Self::use_prompt))
            .on_action(cx.listener(Self::new_agent))
            .on_action(cx.listener(Self::open_prompts))
            .on_action(cx.listener(Self::open_earlier))
            .on_action(cx.listener(Self::open_pages))
            .on_action(cx.listener(Self::open_page))
            .on_action(cx.listener(Self::new_workspace_pane))
            .on_action(cx.listener(Self::add_project))
            .on_action(cx.listener(Self::add_server_project))
            .on_action(cx.listener(|ws, _: &ProjectNote, window, cx| ws.open_note(window, cx)))
            .on_action(cx.listener(Self::clone_repository))
            .on_action(cx.listener(Self::connect_server))
            .on_action(cx.listener(Self::add_server))
            .on_action(cx.listener(Self::show_setting))
            .on_action(cx.listener(Self::show_project))
            .on_action(cx.listener(Self::show_worktree))
            .on_action(cx.listener(Self::next_worktree))
            .on_action(cx.listener(Self::show_tab_number))
            .on_action(cx.listener(Self::prev_worktree))
            .on_action(cx.listener(Self::new_worktree_here))
            .on_action(cx.listener(Self::new_saved_tab_here))
            .on_action(cx.listener(Self::hide_chosen_project))
            .on_action(cx.listener(Self::rename_chosen_project))
            .on_action(cx.listener(Self::set_up_worktrees_here))
            .on_action(cx.listener(Self::clean_up_here))
            .on_action(cx.listener(Self::update_worktrees_here))
            .on_action(cx.listener(Self::remove_chosen_worktree))
            .on_action(cx.listener(Self::rename_active_tab))
            .on_action(cx.listener(Self::rename_active_pane))
            .on_action(
                cx.listener(|ws, _: &StartAgain, window, cx| ws.start_again(ws.active, window, cx)),
            )
            .on_action(cx.listener(|ws, _: &WaitingGoOn, window, cx| ws.go_on_all(window, cx)))
            .on_action(cx.listener(Self::go_to_projects))
            .on_action(cx.listener(Self::go_to_panel))
            .on_action(cx.listener(Self::open_messages))
            .on_action(cx.listener(Self::show_plans))
            .on_action(cx.listener(Self::pick_who_goes_on))
            .on_action(cx.listener(Self::pick_account))
            .on_action(cx.listener(Self::open_pane_menu))
            .on_action(cx.listener(Self::edit_workspace))
            .on_action(cx.listener(Self::split_right))
            .on_action(cx.listener(Self::split_down))
            .on_action(cx.listener(Self::close_active))
            .on_action(cx.listener(Self::focus_left))
            .on_action(cx.listener(Self::focus_right))
            .on_action(cx.listener(Self::focus_up))
            .on_action(cx.listener(Self::focus_down))
            .on_action(cx.listener(Self::next_pane))
            .on_action(cx.listener(Self::prev_pane))
            .on_action(cx.listener(Self::toggle_maximize))
            .on_action(cx.listener(Self::even_panes))
            .on_action(cx.listener(Self::show_whats_new_action))
            .on_action(cx.listener(Self::swap_left))
            .on_action(cx.listener(Self::swap_right))
            .on_action(cx.listener(Self::swap_up))
            .on_action(cx.listener(Self::swap_down))
            .on_action(cx.listener(Self::toggle_side_panel))
            .on_action(cx.listener(Self::show_side_tab))
            .on_action(cx.listener(Self::open_file))
            .on_action(cx.listener(Self::show_document))
            .on_action(cx.listener(Self::search_files))
            .on_action(cx.listener(Self::search_conversations))
            .on_action(cx.listener(Self::write_commit))
            .on_action(cx.listener(Self::git_pull))
            .on_action(cx.listener(Self::git_push))
            .on_action(cx.listener(Self::git_fetch))
            .on_action(cx.listener(Self::git_history))
            .on_action(cx.listener(Self::git_pull_request))
            .on_action(cx.listener(Self::git_all_of_branch))
            .on_action(cx.listener(Self::switch_branch))
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::open_picker))
            .on_action(cx.listener(Self::reopen_tab))
            .on_action(cx.listener(Self::open_sftp))
            .on_action(cx.listener(Self::open_port_forwards))
            .on_action(cx.listener(Self::flip_split))
            .on_action(cx.listener(Self::next_waiting))
            .map(|d| self.with_library(d, cx))
            .when(cfg!(debug_assertions), |d| {
                #[cfg(debug_assertions)]
                let d = d
                    .on_action(cx.listener(Self::open_test_menu))
                    .on_action(cx.listener(Self::open_test_dialog))
                    .on_action(cx.listener(Self::simulate_pulse))
                    .on_action(cx.listener(Self::tear_off_active))
                    .on_action(cx.listener(Self::open_sftp_test))
                    .on_action(cx.listener(Self::open_port_forwards_test))
                    .on_action(cx.listener(Self::add_forward_card_test))
                    .on_action(cx.listener(Self::add_ssh_card_test));
                d
            })
    }
}

impl Workspace {
    /// What answers a key is said under the active pane's header, while that pane is among the
    /// `drawn`.
    fn set_flash_home(&mut self, drawn: &[PaneId], cx: &mut Context<Self>) {
        let shown = drawn.contains(&self.active);
        let spot = shown.then(|| self.drags.pane_bounds.entry(self.active).or_default().clone());
        let high = px(crate::theme::frame(cx).header_h);
        self.overlay.update(cx, |host, _| {
            host.set_home(move || {
                let card = spot.as_ref()?.bounds.get();
                let header = Bounds::new(card.origin, gpui::size(card.size.width, high));
                (!card.is_empty()).then_some(header)
            })
        });
    }
}

/// A cover in the ground colour over the panes that fades away, so they seem to fade in. The
/// panes themselves are not faded: their views are cached, and a cached view is drawn again as it
/// was painted, at the opacity of that frame. It takes no mouse.
fn fade_cover(id: impl Into<ElementId>, t: &ChromeTheme, cx: &gpui::App) -> impl IntoElement {
    let own = crate::ground::cover(cx);
    let cover = div().absolute().top_0().left_0().size_full();
    let cover = if own.is_some() { cover.children(own) } else { cover.bg(hsla(t.ground)) };
    gpui::AnimationExt::with_animation(
        cover,
        id,
        motion::animation(cx, tokens::FADE_MS, motion::Curve::EASE_OUT),
        |cover, d| cover.opacity(1.0 - d),
    )
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.parts.frames += 1;
        }
        self.refresh_detached_origins(cx);
        let at = window.viewport_size();
        self.window_size = (at.width.into(), at.height.into());
        // The one the user was in went elsewhere, by a sync say, and nothing else is open.
        if self.page.is_none() && self.tabs.count() == 0 && !self.on_empty_place() {
            let this = cx.entity();
            window.defer(cx, move |window, cx| {
                this.update(cx, |ws, cx| ws.show_home(window, cx));
            });
        }
        self.follow_first_steps(window, cx);
        let width = self.window_size.0;
        self.sidebar.fit_window(width);
        self.side.fit_window(width);
        self.make_block_views(window, cx);
        let t = *chrome(cx);
        // A header drag that ended anywhere but on a pane leaves no preview behind.
        if !cx.has_active_drag() {
            self.drags.drop_hint = None;
            self.drags.shift = false;
            self.drags.tab = false;
            self.finish_header_drag(window, cx);
        }
        // Discord shows the counts and the active tab's workspace, and every change of them comes
        // through here.
        if cx.has_global::<crate::Discord>() {
            let panes = self.tabs.iter().map(|tab| tree::all_leaf_ids(tab).len()).sum::<usize>()
                + self.detached.panes.len();
            let works = |id: &&PaneId| self.agent_works(**id, cx);
            let working = self.panes.keys().filter(works).count();
            let workspace = self.workspace_name(self.tabs.active_index(), cx);
            let view = View { tabs: self.tabs.count(), panes, working, workspace };
            cx.global_mut::<crate::Discord>().0.push(view);
        }
        self.place_asks(window, cx);
        // A maximized pane is drawn as if it were the tab's only one.
        let tab = match self.maximized_in_tab() {
            Some(id) => tree::create_leaf(&layout::leaf_id(id), None),
            None => self.tabs.active().clone(),
        };
        let mut stand = self.body_stands(window, cx);
        // The browser panes drawn now, before their cards are.
        let empty = self.on_empty_place();
        let drawn = self.panes_drawn(&stand);
        self.put_on_screen(&drawn, window, cx);
        self.drop_stray_question(window, cx);
        self.prepare_browsers(&drawn, window, cx);
        self.tell_pages_beside(&drawn, cx);
        self.prepare_block_panes(&drawn);
        self.retain_parts();
        self.set_flash_home(&drawn, cx);
        let panes_drawn = drawn;
        // Only the splits drawn now keep their bounds; an id is never used twice.
        let drawn: HashSet<&str> = tree::all_node_ids(&tab).into_iter().collect();
        self.drags.split_bounds.retain(|id, _| drawn.contains(id.as_str()));
        // A tab that comes into view fades in, by its own key: a split or a closed pane in it is no
        // new view.
        let shown = self.tabs.tab_key(self.tabs.active_index());
        let view_key = shown.map_or(0, |k| k.number() as usize);
        let page = self.page.as_ref().map(|page| page.entity_id().as_u64() as usize);
        let flies = self.fly((page.is_some(), page.unwrap_or(view_key)), &panes_drawn, window, cx);
        let body = match self.page.clone() {
            // A page stands beside the sidebar, over all the rest, and fades in.
            Some(page) => {
                self.no_doc_drawn();
                let id = ("page", page.entity_id().as_u64() as usize);
                let view = div().debug_selector(|| "area-page".into()).size_full().child(page);
                let view = match flies {
                    true => view.into_any_element(),
                    false => motion::fade_in(view, id, cx).into_any_element(),
                };
                self.render_page_body(view, &stand, cx)
            }
            None => {
                let panes = match (self.render_empty_place(&t, cx), stand.panes.take()) {
                    (Some(view), _) => view,
                    (None, Some(on_way)) => self.render_on_way(on_way, &t, cx),
                    (None, None) => self.render_node(&tab, cx),
                };
                let view = div()
                    .relative()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(panes)
                    .children(self.render_all_out(&tab, &t, cx).filter(|_| !empty))
                    .child(self.track_panes_area(cx))
                    .children(self.render_doc_cover(&t, cx))
                    // The tab fades in when it comes into view.
                    .children((!flies).then(|| fade_cover(("view-in", view_key), &t, cx)));
                self.render_body(view, &stand, cx)
            }
        };
        self.tell_side_tabs(window, cx);
        self.tell_window_title(window, cx);
        let content = div()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .when(self.renaming.is_none(), |d| self.with_actions(d, cx))
            .map(|d| self.guard_docs(d, cx))
            .capture_key_down(
                cx.listener(|this, e, window, cx| this.escape_over(e, true, window, cx)),
            )
            .on_key_down(cx.listener(|this, e, window, cx| this.escape_over(e, false, window, cx)))
            .capture_key_down(cx.listener(Self::round_key))
            .capture_key_down(cx.listener(Self::escape_maximized))
            .capture_key_down(cx.listener(Self::escape_drag))
            // Keep the tear-off position current even while the pointer is between panes or over
            // the sidebar. Pane-level drag handlers additionally decide whether a drop is taken.
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<PaneDrag>, _, _| {
                this.move_header_drag(event.event.position, event.event.modifiers.shift);
            }))
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<sidebar::DraggedTab>, _, _| {
                this.move_header_drag(event.event.position, false);
            }))
            .on_mouse_move(cx.listener(Self::drag_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::drag_end))
            // A press nothing took leaves the keyboard where it is: a look at a row, a folder or an
            // empty place takes it from no terminal.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .relative()
            .size_full()
            .flex()
            .flex_col()
            // Where a page shows, the ground leaves a hole: the page lies under the window's
            // drawing (`browser_pane`).
            .map(|d| {
                let holes = self.browsers.see_through.then(|| self.browsers.holes.clone());
                let square = gpui::Corners::all(px(0.0));
                // Words stand on it under a page (Home, the Library …).
                let own = crate::ground::layer(self.page.is_some(), square, holes.clone(), cx);
                match (own, holes) {
                    (own, None) => {
                        // A theme's image lies on the ground, under the title bar and panes (#997);
                        // not where a page leaves its holes.
                        let image = crate::theme::image_layer(window.viewport_size(), cx);
                        d.bg(hsla(t.ground)).children(own).children(image)
                    }
                    (Some(own), Some(_)) => d.child(own),
                    (None, Some(holes)) => {
                        d.child(crate::browser_pane::ground(holes, hsla(t.ground)))
                    }
                }
            })
            .text_color(hsla(t.text))
            .font_family(ui_font())
            .line_height(relative(tokens::LINE_HEIGHT))
            .child(self.title_bar(cx))
            .child(body)
            // Over the title bar and the panes, under the menus, dialogs and cards.
            .children(self.render_cat(window, cx))
            .children(self.arrival_light(cx))
            .children(self.render_round(&t, cx))
            .children(self.render_plans(&t, window, cx));
        // The overlay beside the content, not in it: no workspace key acts behind a dialog. The
        // messages and the bell lie over Settings, under the menus and the dialogs' dim (#1182).
        let content = self
            .with_settings(content)
            .children(self.bell_over_settings(&t, cx))
            .children(self.render_messages(&t, window, cx));
        let root = trunkr_ui::window_root(content, &self.overlay)
            .capture_key_down(cx.listener(Self::way_back_key));
        let ws = cx.weak_entity();
        // The window's buttons lie over the veil of Settings and of a dialog, which is grey over a
        // light theme: their dim colour would nearly vanish there.
        let veiled = self.open.settings.is_some() || self.overlay.read(cx).dialog_count() > 0;
        let bright = if veiled && t.is_light() { t.text } else { t.text_dim };
        let buttons = ChromeTheme { text_dim: bright, ..t };
        self.with_hud(root, cx)
            .children(self.render_tour(&t, window, cx))
            // A question keeps the default font, whatever the theme sets (#997).
            .children(
                trunkr_ui::in_plain_font(|| self.render_agent_asks(&t, window, cx))
                    .map(trunkr_ui::plain_font),
            )
            .children(self.watch_asks())
            .children(self.render_update_notice(&t, window, cx))
            .children(self.open.picker.as_ref().map(|(picker, _)| picker.clone()))
            .children(self.open.prompts.as_ref().map(|(list, _)| list.clone()))
            .children(self.open.earlier.as_ref().map(|(list, _)| list.clone()))
            .children(self.open.pages.as_ref().map(|(card, _)| card.clone()))
            .children(self.render_hud(cx))
            .when(self.boot != Boot::Gone, |d| {
                d.child(boot::screen(&t, self.boot == Boot::Fading, cx))
            })
            // Last, so they lie over everything.
            .children(crate::window_chrome::frame(window, &buttons, None, move |window, cx| {
                ws.update(cx, |ws, cx| ws.should_close(window, cx)).unwrap_or(true)
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod autosave_tests {
    use super::*;

    /// WHEN the window's size changes THEN the next save has it, and WHEN another window is in
    /// front THEN what was known stays.
    #[gpui::test]
    fn the_save_has_where_the_window_stands(cx: &mut gpui::TestAppContext) {
        let (view, cx) = onboarding::bare_window(cx);
        let kept = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|_, cx| WindowPlace::parse(&view.read(cx).session_state().1["window"]))
        };
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(gpui::size(px(1500.0), px(900.0)));
        let place = kept(cx).expect("nothing is kept");
        assert_eq!((place.rect.w, place.rect.h, place.maximised), (1500.0, 900.0, false));
        assert_eq!(place.view, (1500.0, 900.0));
        cx.deactivate_window();
        cx.simulate_resize(gpui::size(px(1000.0), px(700.0)));
        assert_eq!(kept(cx), Some(place));
    }

    #[gpui::test]
    fn a_change_whose_save_failed_is_written_by_the_next_tick(cx: &mut gpui::TestAppContext) {
        let (view, cx) = onboarding::bare_window(cx);
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("data");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join(trunkr_config::paths::CONFIG_FILE);
        let file = trunkr_config::store::ConfigFile::open(
            &path,
            trunkr_config::repair::Platform::current(),
        );
        let saver = file.saver();
        cx.update(|_, cx| cx.set_global(AppConfig(file)));
        cx.update(|_, cx| view.update(cx, |ws, _| ws.autosave.saver = Some(saver.clone())));
        let tick = |cx: &mut gpui::VisualTestContext| {
            let job = cx.update(|_, cx| view.update(cx, |ws, cx| ws.persist(cx)))?;
            let saved = job.saver.save(job.ticket, &job.config);
            if saved.is_ok() {
                cx.update(|_, cx| view.update(cx, |ws, _| ws.autosave.persisted = Some(job.key)));
            }
            Some(saved.is_ok())
        };
        assert_eq!(tick(cx), Some(true));
        assert_eq!(tick(cx), None, "nothing changed: nothing written");
        // The folder goes (a scanner holding it, say): a setting's own save fails.
        std::fs::remove_dir_all(&folder).unwrap();
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("recents".into(), serde_json::json!(["/kept"]));
                c
            })
        });
        assert!(saver.failed());
        // The session itself did not change, yet the next tick writes, and goes on until it can.
        assert_eq!(tick(cx), Some(false));
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(tick(cx), Some(true));
        assert!(!saver.failed());
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("/kept"), "{written}");
        assert_eq!(tick(cx), None);
    }
}

#[cfg(test)]
mod close_tests {
    use super::*;
    use serde_json::json;
    use trunkr_core::session::Tab;

    fn draw(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    /// Browser panes (no shell): a tab of one pane, and one of two side by side, the left a
    /// third wide. `both`: the one-pane tab first, else only the other.
    fn window_of(
        cx: &mut gpui::TestAppContext,
        both: bool,
    ) -> (Entity<Workspace>, &mut gpui::VisualTestContext) {
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        let tab = |tree| Tab {
            title: "Agents".into(),
            tree,
            workspace_id: None,
            open_root: None,
            place: None,
        };
        let split = json!({"type": "split", "id": "split-1", "direction": "row",
            "sizes": [0.3, 0.7], "children": [
                {"type": "leaf", "id": "pane-2", "browser": {"url": ""}},
                {"type": "leaf", "id": "pane-3", "browser": {"url": ""}}]});
        let mut tabs = vec![tab(split)];
        if both {
            tabs.insert(0, tab(json!({"type": "leaf", "id": "pane-1", "browser": {"url": ""}})));
        }
        let tabs = Tabs::from_session(tabs, 0).unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut ws = Workspace::new(tabs, vec![], launcher, false, window, cx);
            // The boot screen's fade waits on a timer the test clock never runs: gone at once.
            ws.boot = Boot::Gone;
            ws
        });
        cx.run_until_parked();
        (view, cx)
    }

    /// Acceptance (#891): under Home, swap, even panes, flip and maximize leave the tab behind
    /// it as it is; with its panes in front, they act as before.
    #[gpui::test]
    fn under_home_the_layout_chords_change_nothing(cx: &mut gpui::TestAppContext) {
        let (view, cx) = window_of(cx, false);
        let tree = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).session_state().0["tabs"][0]["tree"].clone())
        };
        let before = tree(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        draw(cx);
        cx.dispatch_action(EvenPanes);
        cx.dispatch_action(SwapLeft);
        cx.dispatch_action(SwapRight);
        cx.dispatch_action(FlipSplit);
        cx.dispatch_action(ToggleMaximize);
        cx.run_until_parked();
        assert_eq!(tree(cx), before, "a chord changed the tab under Home");
        cx.update(|_, cx| assert!(view.read(cx).maximized.is_empty(), "maximized under Home"));
        // Home gone, and the keys back on the workspace, as a pane taking them does.
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.page = None;
                window.focus(&ws.focus, cx);
            })
        });
        draw(cx);
        cx.dispatch_action(EvenPanes);
        cx.run_until_parked();
        assert_ne!(tree(cx), before, "EvenPanes did not reach the tab");
    }

    /// From a maximized pane the chords go to its neighbour, which is maximized in its place;
    /// where there is none, nothing changes.
    #[gpui::test]
    fn a_maximized_pane_hands_its_place_to_its_neighbour(cx: &mut gpui::TestAppContext) {
        let (view, cx) = window_of(cx, false);
        let now = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|_, cx| {
                let ws = view.read(cx);
                (ws.active, ws.maximized_in_tab())
            })
        };
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(3, window, cx)));
        draw(cx);
        cx.dispatch_action(ToggleMaximize);
        assert_eq!(now(cx), (3, Some(3)));
        cx.dispatch_action(FocusRight);
        assert_eq!(now(cx), (3, Some(3)), "nothing is on its right");
        cx.dispatch_action(FocusLeft);
        assert_eq!(now(cx), (2, Some(2)));
        cx.dispatch_action(NextPane);
        assert_eq!(now(cx), (3, Some(3)));
    }

    /// Acceptance (#891): a tab's folded pane list stays folded when a tab before it closes.
    #[gpui::test]
    fn a_fold_stays_with_its_tab_when_another_closes(cx: &mut gpui::TestAppContext) {
        let (view, cx) = window_of(cx, true);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.sidebar.visible = true;
                ws.select_tab_of(2, window, cx);
            })
        });
        draw(cx);
        assert!(cx.debug_bounds("pane-row-2").is_some(), "the second tab lists no panes");
        let twisty = cx.debug_bounds("twisty-1").expect("the second tab's twisty is drawn");
        cx.simulate_click(twisty.center(), gpui::Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("pane-row-2").is_none(), "the click folded nothing");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_tab_at(0, window, cx)));
        draw(cx);
        assert!(cx.debug_bounds("twisty-0").is_some(), "the folded tab did not move up");
        assert!(cx.debug_bounds("pane-row-2").is_none(), "the fold stayed with the tab's place");
    }

    /// Acceptance (#891): a pane brought forward while a dialog is open (an agent's notice
    /// clicked) leaves the keys in the dialog; that pane gets them once the dialog is answered.
    #[gpui::test]
    fn a_pane_brought_forward_under_a_dialog_gets_the_keys_after_it(cx: &mut gpui::TestAppContext) {
        let (view, cx) = tearoff::tests::setup(cx);
        cx.update(|window, cx| {
            trunkr_ui::confirm(window, cx, "Close?", "Body", "Close", "Cancel", |_, _, _| {});
        });
        cx.run_until_parked();
        let keys = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                let ws = view.read(cx);
                let has = |id| ws.panes[&id].view.read(cx).focus_handle().is_focused(window);
                (ws.active, has(1), has(2))
            })
        };
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(2, window, cx)));
        cx.run_until_parked();
        assert_eq!(keys(cx), (2, false, false), "the keys left the dialog");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let dialogs = cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count());
        assert_eq!(dialogs, 0, "the dialog stayed");
        assert_eq!(keys(cx), (2, false, true), "the pane brought forward has no keys");
    }

    /// #859: under Home, Ctrl+W and Ctrl+Shift+W (the picker's Close tab and Close pane too) close nothing unseen; with the panes in front, Ctrl+W closes the tab as before.
    #[gpui::test]
    fn under_home_the_close_chords_close_nothing(cx: &mut gpui::TestAppContext) {
        let (view, cx) = onboarding::bare_window(cx);
        let tabs = |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| view.read(cx).tabs.count());
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
        };
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        draw(cx);
        cx.dispatch_action(CloseTab);
        cx.run_until_parked();
        assert_eq!(tabs(cx), 1, "Ctrl+W closed the tab under Home");
        cx.dispatch_action(ClosePane);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(layout::panes(ws.tabs.active()), [1], "a pane closed under Home");
        });
        // Home gone, and the keys back on the workspace, as a pane taking them does.
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.page = None;
                window.focus(&ws.focus, cx);
            })
        });
        draw(cx);
        cx.dispatch_action(CloseTab);
        cx.simulate_keystrokes("enter");
        assert_eq!(tabs(cx), 0, "Ctrl+W did not reach the tab");
    }

    /// Held down, a close chord closes one tab or one pane, not the one after it.
    #[gpui::test]
    fn a_held_chord_acts_once(cx: &mut gpui::TestAppContext) {
        use trunkr_core::keybindings::{Action as KeyAction, keystroke_of};
        let (view, cx) = window_of(cx, true);
        cx.update(|window, cx| {
            crate::bind_all_keys(cx);
            view.update(cx, |ws, cx| ws.keys_to_panes(window, cx));
        });
        draw(cx);
        let bindings =
            cx.update(|_, cx| crate::resolved_bindings(Some(&cx.global::<AppConfig>().0.config)));
        let key = |action: KeyAction| {
            let chord = bindings.chord(action).unwrap();
            gpui::Keystroke::parse(&keystroke_of(chord, cfg!(windows)).unwrap()).unwrap()
        };
        let press = |keystroke: gpui::Keystroke, cx: &mut gpui::VisualTestContext| {
            for is_held in [false, true, true, true, true] {
                cx.simulate_event(KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held,
                    prefer_character_input: false,
                });
            }
            cx.simulate_event(gpui::KeyUpEvent { keystroke });
        };
        let panes = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                (0..ws.tabs.count()).map(|tab| ws.panes_in_tab(tab).len()).collect::<Vec<_>>()
            })
        };
        let asked = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
        };
        assert_eq!(panes(cx), [1, 2]);
        press(key(KeyAction::CloseTab), cx);
        assert_eq!((panes(cx), asked(cx)), (vec![1, 2], 1), "a held Ctrl+W answered itself");
        cx.simulate_keystrokes("enter");
        assert_eq!((panes(cx), asked(cx)), (vec![2], 0));

        press(key(KeyAction::ClosePane), cx);
        press(key(KeyAction::ClosePane), cx);
        assert_eq!((panes(cx), asked(cx)), (vec![2], 1), "the chord answered the question");
        cx.simulate_keystrokes("enter");
        assert_eq!((panes(cx), asked(cx)), (vec![1], 0));
    }

    /// WHEN the user closes a pane THEN a card in that pane asks, which names nothing where nothing
    /// is lost, and Escape keeps it. WHEN the pane has no room for the card THEN it stands in the
    /// middle of the window and names the pane, as it does for a whole tab.
    #[gpui::test]
    fn closing_asks_in_the_pane_it_closes(cx: &mut gpui::TestAppContext) {
        let (view, cx) = window_of(cx, true);
        cx.simulate_resize(gpui::size(px(1280.0), px(800.0)));
        draw(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.tabs.select(1);
                ws.activate_in_tab(window, cx);
            })
        });
        draw(cx);
        draw(cx);
        let asked = |cx: &mut gpui::VisualTestContext| {
            draw(cx);
            cx.update(|_, cx| {
                let overlay = view.read(cx).overlay.read(cx);
                let text = |t: SharedString| t.to_string();
                (overlay.top_dialog_title(cx).map(text), overlay.top_dialog_body(cx).map(text))
            })
        };
        let panes = cx.update(|_, cx| layout::panes(view.read(cx).tabs.active()));
        for &id in &panes {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane_of(id, window, cx)));
            assert_eq!(asked(cx), (Some("Close this pane?".into()), None));
            let card = cx.update(|_, cx| view.read(cx).drags.pane_bounds[&id].bounds.get());
            assert_eq!(cx.debug_bounds("dialog-within"), Some(card), "elsewhere than pane {id}");
            assert!(cx.debug_bounds("chord-hud").is_none());
            cx.simulate_keystrokes("escape");
            assert_eq!(asked(cx), (None, None));
        }
        let there = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| layout::panes(view.read(cx).tabs.active()))
        };
        assert_eq!(there(cx), panes, "Escape closed it");
        let first = panes[0];
        // Another tab comes in front: the question does not stay over a pane it is not about.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane_of(first, window, cx)));
        assert!(asked(cx).0.is_some());
        let show = |tab: usize, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    ws.tabs.select(tab);
                    ws.activate_in_tab(window, cx);
                })
            });
            draw(cx);
        };
        show(0, cx);
        assert_eq!(asked(cx), (None, None), "it asks about a pane nobody sees");
        show(1, cx);
        assert_eq!(there(cx), panes, "and closed it");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_tab_of(first, window, cx)));
        let (title, body) = asked(cx);
        assert_eq!(title.as_deref(), Some("Close tab?"));
        assert!(body.is_some_and(|body| body.starts_with('\u{201c}')), "it names no tab");
        assert!(cx.debug_bounds("dialog-within").is_none(), "in a pane");
        cx.simulate_keystrokes("escape");
        cx.simulate_resize(gpui::size(px(640.0), px(200.0)));
        draw(cx);
        draw(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane_of(first, window, cx)));
        assert_eq!(asked(cx).0.as_deref(), Some("Close pane?"));
        assert!(cx.debug_bounds("dialog-within").is_none(), "it has no room there");
    }

    /// A key that was held stops nothing once it is let go: what is chosen in a menu or clicked in
    /// the search is done.
    #[gpui::test]
    fn a_held_key_let_go_stops_no_click(cx: &mut gpui::TestAppContext) {
        let (view, cx) = window_of(cx, true);
        cx.update(|window, cx| {
            crate::bind_all_keys(cx);
            view.update(cx, |ws, cx| ws.keys_to_panes(window, cx));
        });
        draw(cx);
        let down = || gpui::Keystroke::parse("down").unwrap();
        let hold = |cx: &mut gpui::VisualTestContext| {
            for is_held in [false, true] {
                let prefer_character_input = false;
                cx.simulate_event(KeyDownEvent {
                    keystroke: down(),
                    is_held,
                    prefer_character_input,
                });
            }
        };
        let panes = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                (0..ws.tabs.count()).map(|tab| ws.panes_in_tab(tab).len()).sum::<usize>()
            })
        };
        hold(cx);
        cx.dispatch_action(ClosePane);
        assert_eq!(panes(cx), 3, "it is still held");
        cx.simulate_event(gpui::KeyUpEvent { keystroke: down() });
        cx.dispatch_action(ClosePane);
        cx.simulate_keystrokes("enter");
        assert_eq!(panes(cx), 2, "let go");

        // Under Cmd macOS tells only that Cmd is let go.
        hold(cx);
        cx.simulate_modifiers_change(gpui::Modifiers::none());
        cx.dispatch_action(ClosePane);
        cx.simulate_keystrokes("enter");
        assert_eq!(panes(cx), 1, "let go with Cmd");

        // Nothing at all is heard of one let go in a web page. The search lies over the window.
        cx.dispatch_action(OpenPicker { query: "Close pane".into() });
        draw(cx);
        hold(cx);
        draw(cx);
        // Its heading is the first row.
        let row = cx.debug_bounds("picker-row-1").expect("the search finds it");
        cx.simulate_click(row.center(), gpui::Modifiers::none());
        cx.simulate_keystrokes("enter");
        assert_eq!(panes(cx), 0, "clicked in the search");
    }
}
