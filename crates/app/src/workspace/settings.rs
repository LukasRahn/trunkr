//! The settings panel (Electron's `settings-panel.ts`, `styles/35-settings.css` and
//! `55-settings-controls.css`): Ctrl+, lays a card over the window, the categories on its left and
//! the chosen one's rows on its right. A change is saved at once (no Save button), and the window
//! takes it over while it runs ([`Workspace::settings_changed`]). Esc, the ✕, Ctrl+, again or a
//! press beside the card closes it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Read;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Action, AnyElement, App, Bounds, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    FontWeight, KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent, PathPromptOptions, Pixels,
    Point, ScrollHandle, SharedString, Stateful, Subscription, Task, WeakEntity, WeakFocusHandle,
    Window, actions, div, point, prelude::*, px, relative,
};
use manifold_account::AuthStatus;
use manifold_account::copy::{
    Mode, SyncShown, address_unconfirmed, premium_row, status_line, totp_row,
};
use manifold_config::paths::manifold_home;
use manifold_config::repair::Config;
use manifold_core::agent_tools;
use manifold_core::cat as title_cat;
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};
use manifold_core::flags::Flags;
use manifold_core::frame_size::FrameSize;
use manifold_core::keybindings::{
    Action as KeyAction, Group, PaneModifier, Refusal, ResolvedBindings, Verdict, Warning,
    actions_for, chord_from_key, chord_tokens, default_pane_modifier, pane_modifier_options,
    record_verdict, reset_binding, set_binding,
};
use manifold_core::library_items::Kind;
use manifold_core::notice_place::{self, NoticePlace};
use manifold_core::onboarding::{COMMUNITY_DISCORD_URL, secure_storage_notice};
use manifold_core::palette::ThemeId;
use manifold_core::settings_index::{self as index, row_of};
use manifold_core::shell::{PaneLaunch, shell_options};
use manifold_core::sound::{self, Sound};
use manifold_core::theme_file::Palette;
use manifold_core::zoom::{DEFAULT_FONT_SIZE, clamp_font_size, clamp_to_range};
use manifold_discord::presence_enabled;
use manifold_pulse::account_card::{Bar, BarLevel, CardResets, USAGE_PAGE, card_usage, usage_hint};
use manifold_pulse::accounts::{AccountStatus, account_statuses, profile_dir};
use manifold_pulse::plugins_copy::CopyResult;
use manifold_secrets::SafeStorage;
use manifold_ui::motion::{self, Curve, Motion, Side};
use manifold_ui::{
    Button, ButtonVariant, Choice, ChoiceKind, DialogOptions, HoverLook, Hovering, MenuFamily,
    MenuItem, Pressed, ScrollArea, Select, SelectEvent, Size, TextArea, TextField, TextFieldEvent,
    TextFieldOptions, Tip, chrome, confirm, hovering, hsla, info_tip, open_dialog, open_dropdown,
    shadow, toast_refused, ui_font,
};
use manifold_update::status::Phase;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::Workspace;
use super::screenshot::Kind as Shot;

mod account_store;
mod add_account;
pub(super) mod forwards;
mod mcp;
mod mods;
mod ssh;
mod ssh_sessions;
mod theme_history;
use crate::config::{AppConfig, data_dir, keystore, set_setting, setting, setting_value};
use crate::icons;
use account_store::{add_account, without_account};

actions!(workspace, [OpenSettings]);
// Settings on one page, for the account menu's links (#579) and a script.
actions!(settings, [OpenAccountSettings, OpenSyncSettings, OpenAdminSettings]);
// `--actions settings::NextPage` steps through the categories, for a screenshot;
// `settings::AddSshProfile` and `settings::AddSshGroup` open the SSH page's dialogs.
actions!(settings, [Close, NextPage, AddSshProfile, AddSshGroup, ClearSearch]);
// The MCP library's page and its dialogs (#629), for a script: `settings::OpenMcpLibrary`,
// then `settings::AddMcpServer` or `settings::RemoveManifoldTools`.
actions!(settings, [OpenMcpLibrary, AddMcpServer, RemoveManifoldTools, ImportMcpServers]);
// Its skills and plugins (#637) and the gallery's themes (#942): one of these opens its part.
actions!(settings, [OpenLibrarySkills, OpenLibraryPlugins, OpenGalleryThemes]);

/// `--actions 'settings::InstallLibraryItem={"kind":"plugin","id":"hookify"}'`: the install
/// dialog of that skill or plugin (#637), as a click on its Install opens it.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = settings)]
pub struct InstallLibraryItem {
    pub kind: String,
    pub id: String,
}

/// `--actions 'settings::EditMcpServer={"id":"obsidian"}'`: that installed server's Edit dialog.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = settings)]
pub struct EditMcpServer {
    pub id: String,
}

/// `--actions 'settings::WorkspaceMcpServers={"id":"w1"}'`: the dialog in which that saved
/// workspace chooses its MCP servers (#631), as "MCP servers…" in its menu opens it.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = settings)]
pub struct WorkspaceMcpServers {
    pub id: String,
}

/// `--actions 'settings::InstallMcpServer={"id":"obsidian"}'`: the install dialog of that catalog
/// entry, as a click on its Install opens it.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = settings)]
pub struct InstallMcpServer {
    pub id: String,
}

/// `--actions 'settings::RecordKey={"id":"new-tab"}'`: that action's row records, as a click on
/// its shortcut does, so `--keys` can rebind it in a check run.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = settings)]
pub struct RecordKey {
    pub id: String,
}

const CONTEXT: &str = "Settings";
/// The card's top, from the window's.
const CARD_TOP: f32 = 44.0;
/// The header's height, its line under it included.
const HEAD_H: f32 = 53.0;
/// Where the card's header ends, from the window's top, its border included: the agents' cards
/// at the top right stack under it, clear of its × (#675).
pub(super) const HEAD_BOTTOM: f32 = CARD_TOP + 1.0 + HEAD_H;
const SEARCH_CONTEXT: &str = "SettingsSearch";

/// Esc and `close`, the chord that opened it (Ctrl+, unless it was moved), close the panel.
pub fn bindings(close: Option<&str>) -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    let mut keys = vec![
        KeyBinding::new("escape", Close, c),
        // Esc in the search empties it first (#581); empty, it goes on to Close.
        KeyBinding::new("escape", ClearSearch, Some(SEARCH_CONTEXT)),
    ];
    keys.extend(close.map(|k| KeyBinding::new(k, Close, c)));
    keys
}

/// #765: "Keep terminals running" (Ask, Always, Never: the device-local `settings.keepTerminals`)
/// and "End all terminals", which asks first.
fn keep_terminal_rows(
    t: &ChromeTheme,
    workspace: WeakEntity<Workspace>,
    cx: &App,
) -> [AnyElement; 2] {
    use manifold_core::keep_terminals::{self, KeepTerminals};
    const CHOICES: [KeepTerminals; 3] =
        [KeepTerminals::Ask, KeepTerminals::Always, KeepTerminals::Never];
    let now = KeepTerminals::of(crate::config::settings(cx));
    let labels = ["Ask", "Always", "Never"];
    let picks: Vec<(&str, bool)> =
        labels.iter().zip(CHOICES).map(|(l, k)| (*l, k == now)).collect();
    let keep = seg("set-keep-terminals", &picks, t, |i, cx| {
        set_setting(cx, keep_terminals::KEY, json!(CHOICES[i].id()))
    });
    let end = Button::new("set-end-terminals-button", "End all\u{2026}")
        .size(Size::Compact)
        .variant(ButtonVariant::Danger)
        .on_press(move |_, window, cx| ask_end_terminals(&workspace, window, cx));
    [irow("set-keep-terminals", keep, t), irow("set-end-terminals", end, t)]
}

/// A row of the Theme select (#815): a built-in theme, or a theme file by its id.
#[derive(Clone, Debug, PartialEq)]
enum ThemePick {
    Builtin(ThemeId),
    File(String),
}

/// The Theme select's rows, and the one it shows.
type ThemeRows = (Vec<(SharedString, ThemePick)>, usize);

/// The ten built-in themes, the ones the app ships (#757), then the theme files read good, by
/// name. It shows what the window shows: the theme file in front, else its built-in theme
/// (Graphite after the way back, though the config's theme is another), else the config's.
fn theme_rows(cx: &App) -> ThemeRows {
    let files = cx.try_global::<crate::theme_files::ThemeFiles>().map(|f| &f.look.good);
    let files = files.into_iter().flatten().map(|(id, f)| (f.name.clone(), id.clone()));
    let mut files: Vec<(String, String)> = files.collect();
    // The themes the app ships (#757) right after the ten, then the folder's by name.
    files.sort_by_key(|(name, id)| (!manifold_core::theme_file::is_bundled(id), name.clone()));
    let builtin = ThemeId::ALL.iter().map(|t| (t.label().into(), ThemePick::Builtin(*t)));
    let files = files.into_iter().map(|(name, id)| (name.into(), ThemePick::File(id)));
    let rows: Vec<(SharedString, ThemePick)> = builtin.chain(files).collect();
    let at = |pick: &ThemePick| rows.iter().position(|(_, p)| p == pick);
    let shown = cx.try_global::<crate::theme::ActiveTheme>();
    let file = shown.and_then(|s| s.file.clone()).and_then(|id| at(&ThemePick::File(id)));
    let config = || config_of(cx).map(crate::theme::from_config).unwrap_or_default();
    let builtin = shown.filter(|s| s.file.is_none()).map_or_else(config, |s| s.palette.base);
    let at = file.or_else(|| at(&ThemePick::Builtin(builtin))).unwrap_or(0);
    (rows, at)
}

/// The Layout select's rows (#940): the default, then the layout files read good, by name, then
/// the one in use on this device when it cannot show; and the one in use.
type LayoutRows = (Vec<(Option<String>, String)>, usize);

fn layout_rows(cx: &App) -> LayoutRows {
    let mut rows = super::layouts::choices(cx);
    let in_use = crate::layout_files::in_use(cx);
    // The file in use that cannot show: a row of its own, so picking Default ends it.
    if let Some(id) = &in_use
        && !rows.iter().any(|(row, _)| row.as_ref() == Some(id))
    {
        rows.push((Some(id.clone()), format!("{id} (not shown)")));
    }
    let at = rows.iter().position(|(id, _)| *id == in_use).unwrap_or(0);
    (rows, at)
}

/// Settings' Open folder (#815): the themes folder in the system's file manager, with its guide.
fn open_theme_folder(window: &mut Window, cx: &mut App) {
    let Some(dir) = crate::theme_files::folder(cx) else {
        return toast_refused(window, cx, "No data folder");
    };
    match crate::theme_files::ensure(&dir) {
        Ok(()) => cx.open_with_system(&dir),
        Err(e) => toast_refused(window, cx, format!("Themes folder: {e}")),
    }
}

/// "End all terminals?": every kept terminal ends, those no tab shows too, after one confirm. A
/// pane whose program already ended is not among them (#837).
fn ask_end_terminals(workspace: &WeakEntity<Workspace>, window: &mut Window, cx: &mut App) {
    let Some(holders) = crate::holders::of(cx) else { return };
    let ended = workspace.read_with(cx, |ws, _| ws.ended_leaves()).unwrap_or_default();
    let body = match holders.running_except(&ended) {
        0 => "No terminal is kept running.".to_owned(),
        1 => "1 terminal ends, with what runs in it.".to_owned(),
        n => format!("{n} terminals end, with what runs in them."),
    };
    let end = move |yes: bool, _: &mut Window, _: &mut App| {
        if yes {
            holders.end_all();
        }
    };
    manifold_ui::confirm(window, cx, "End all terminals?", body, "End all", "Cancel", end);
}

/// The scrollback choices (`#set-scrollback`).
const SCROLLBACK: [(&str, u64); 4] =
    [("1k", 1_000), ("5k", 5_000), ("10k", 10_000), ("25k", 25_000)];
const FRAMES: [(&str, FrameSize); 3] =
    [("Compact", FrameSize::Compact), ("Normal", FrameSize::Normal), ("Large", FrameSize::Large)];
/// What screenshot mode hides (#944), a switch each: its row and its kind.
const SHOT_ROWS: [(&str, Shot); 3] = [
    ("set-shot-hosts", Shot::Hosts),
    ("set-shot-users", Shot::Users),
    ("set-shot-folders", Shot::Folders),
];
/// `settings.pulse`'s switches, as Electron's Claude category lists them; their words are the
/// index's `set-pulse-<n>`.
const PULSE: [&str; 5] = ["enabled", "notifications", "inAppNotifications", "telemetry", "usage"];

/// Settings' list of the agent tools (#472): each tool, its plain name, and under it the tool's own
/// name and, short, what it does; "asks" where a card asks the user first whatever the setting
/// (#621, #641: one that can act without a card has Ask and Allow beside it instead).
const TOOL_LINES: [(&str, &str, &str); 29] = [
    ("open_folder", "Open a folder", "open_folder \u{b7} Opens a folder in a new tab"),
    (
        "run_in_pane",
        "Run in a pane",
        "run_in_pane \u{b7} Runs a command in a new pane, or one it started",
    ),
    ("read_output", "Read output", "read_output \u{b7} Reads the panes it started"),
    ("open_file", "Open a file", "open_file \u{b7} Shows a file at a line"),
    ("open_url", "Open a page", "open_url \u{b7} Opens a local page or HTML file beside it"),
    (
        "name_pane",
        "Name its pane",
        "name_pane \u{b7} Names its own pane \u{b7} asks if you named it",
    ),
    (
        "create_workspace",
        "Create a workspace",
        "create_workspace \u{b7} Creates a workspace, SSH panes too",
    ),
    (
        "open_workspace",
        "Open a workspace",
        "open_workspace \u{b7} Opens a saved workspace by its name",
    ),
    (
        "close_pane",
        "Close a pane",
        "close_pane \u{b7} Closes a pane, one it started after a notice \u{b7} Allow: what it started",
    ),
    ("close_tab", "Close a tab", "close_tab \u{b7} Closes a tab or workspace"),
    (
        "start_port_forward",
        "Start a port forward",
        "start_port_forward \u{b7} Switches on a port forward",
    ),
    (
        "stop_port_forward",
        "Stop a port forward",
        "stop_port_forward \u{b7} Switches off a port forward \u{b7} Allow: what it started",
    ),
    (
        "add_port_forward",
        "Add a port forward",
        "add_port_forward \u{b7} Adds a port forward and switches it on \u{b7} always asks",
    ),
    ("hand_off", "Hand off", "hand_off \u{b7} Starts an agent beside it with a brief"),
    (
        "list_ssh_profiles",
        "List SSH profiles",
        "list_ssh_profiles \u{b7} Lists your SSH profiles, no passwords",
    ),
    (
        "ssh_run",
        "Run over SSH",
        "ssh_run \u{b7} Runs a command on an SSH server \u{b7} asks once per pane",
    ),
    (
        "test_ssh_profile",
        "Test an SSH login",
        "test_ssh_profile \u{b7} Logs in to an SSH server and out \u{b7} asks",
    ),
    (
        "add_ssh_profile",
        "Add an SSH profile",
        "add_ssh_profile \u{b7} Adds an SSH profile, no password \u{b7} always asks",
    ),
    (
        "switch_workspace_folder",
        "Move the workspace",
        "switch_workspace_folder \u{b7} Moves this workspace to another folder",
    ),
    ("get_context", "Where it is", "get_context \u{b7} Reads its tab, workspace and folders"),
    (
        "add_smoke_check",
        "Add a smoke test",
        "add_smoke_check \u{b7} Adds a check to your smoke-test list",
    ),
    (
        "send_to_pane",
        "Send to a helper",
        "send_to_pane \u{b7} Gives an agent it started more work \u{b7} asks for others",
    ),
    (
        "wait_for_pane",
        "Wait for a helper",
        "wait_for_pane \u{b7} Waits until an agent it started is done",
    ),
    ("set_theme", "Switch the theme", "set_theme \u{b7} Switches to a theme file it wrote"),
    ("preview_layout", "Preview a layout", "preview_layout \u{b7} Checks a layout file it wrote"),
    ("set_layout", "Switch the layout", "set_layout \u{b7} Switches to a layout file it wrote"),
    ("check_mod", "Check a mod", "check_mod \u{b7} Loads a mod once to check it"),
    ("window_picture", "See the window", "window_picture \u{b7} Gets a picture of this window"),
    ("duplicate", "Duplicate", "duplicate \u{b7} Copies a layout or a mod as the user's own"),
];

/// A Settings page (#577). In the nav in this order, under their group's caption.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Cat {
    Terminal,
    Appearance,
    Keys,
    /// Claude Code accounts: the default, the cards, adding one.
    Claude,
    /// Manifold Pulse: what each pane's agent is doing.
    Pulse,
    /// The agent tools (#472), in a build that has them.
    Tools,
    /// The MCP library (#629), in a build that has it.
    Library,
    /// Mods (#941), in a build that has them.
    Mods,
    Ssh,
    /// Port forward profiles (#387), in a build that has them.
    Forwards,
    /// The Manifold account.
    Account,
    /// Settings Sync, where the sync service runs.
    Sync,
    Discord,
    /// Version, updates, what's new, the tour, a bug report.
    Help,
    /// Listed only for an admin.
    Admin,
}

impl Cat {
    const ALL: [Cat; 15] = [
        Cat::Terminal,
        Cat::Appearance,
        Cat::Keys,
        Cat::Claude,
        Cat::Pulse,
        Cat::Tools,
        Cat::Library,
        Cat::Mods,
        Cat::Ssh,
        Cat::Forwards,
        Cat::Account,
        Cat::Sync,
        Cat::Discord,
        Cat::Help,
        Cat::Admin,
    ];

    fn label(self) -> &'static str {
        match self {
            Cat::Terminal => "Terminal",
            Cat::Appearance => "Appearance",
            Cat::Keys => "Keyboard",
            Cat::Claude => "Claude accounts",
            Cat::Pulse => "Agent status",
            Cat::Tools => "Agent tools",
            Cat::Library => "MCP library",
            Cat::Mods => "Mods",
            Cat::Ssh => "SSH",
            Cat::Forwards => "Port forwards",
            Cat::Account => "Manifold account",
            Cat::Sync => "Sync",
            Cat::Discord => "Discord",
            Cat::Help => "Updates & help",
            Cat::Admin => "Admin",
        }
    }

    /// The line under the page's title.
    fn description(self) -> &'static str {
        match self {
            Cat::Terminal => "Shell, font and scrolling.",
            Cat::Appearance => "Theme, size and motion.",
            Cat::Keys => "Shortcuts for panes and the app.",
            Cat::Claude => "Which Claude Code login a terminal uses.",
            Cat::Pulse => "What each pane's agent is doing.",
            Cat::Tools => "What agents can ask Manifold for.",
            Cat::Library => "MCP servers, skills and plugins for your agents.",
            Cat::Mods => "Tabs of your own in the right panel.",
            Cat::Ssh => "Servers and groups of servers.",
            Cat::Forwards => "Tunnels through your SSH servers.",
            Cat::Account => "Optional. For Sync and the leaderboard.",
            Cat::Sync => "Your settings on every device, end-to-end encrypted.",
            Cat::Discord => "Your Discord status.",
            Cat::Help => "Version, updates and help.",
            Cat::Admin => "Accounts and invite codes.",
        }
    }

    /// The nav's caption over this page.
    fn group(self) -> &'static str {
        match self {
            Cat::Terminal | Cat::Appearance | Cat::Keys => "General",
            Cat::Claude | Cat::Pulse | Cat::Tools | Cat::Library | Cat::Mods => "Agents",
            Cat::Ssh | Cat::Forwards => "Connections",
            Cat::Account | Cat::Sync => "You",
            Cat::Discord | Cat::Help | Cat::Admin => "App",
        }
    }

    fn icon(self) -> &'static [u8] {
        match self {
            Cat::Terminal => icons::NAV_TERMINAL,
            Cat::Appearance => icons::NAV_APPEARANCE,
            Cat::Keys => icons::NAV_KEYS,
            Cat::Claude => icons::NAV_CLAUDE,
            Cat::Pulse => icons::NAV_PULSE,
            Cat::Tools => icons::NAV_TOOLS,
            Cat::Library => icons::NAV_LIBRARY,
            Cat::Mods => icons::NAV_MODS,
            Cat::Ssh => icons::NAV_SSH,
            Cat::Forwards => icons::NAV_FORWARDS,
            Cat::Account => icons::NAV_ACCOUNT,
            Cat::Sync => icons::NAV_SYNC,
            Cat::Discord => icons::NAV_DISCORD,
            Cat::Help => icons::NAV_HELP,
            Cat::Admin => icons::NAV_ADMIN,
        }
    }
}

pub(super) enum SettingsEvent {
    Closed,
    /// Updates & help's "Replay": the panel closes and the tour runs on the live window.
    ReplayTour,
    /// Updates & help's "Show": the panel closes and every release's notes come up.
    WhatsNew,
    /// A login account's Sign in: a tab running `claude` under it, whose first run signs in.
    SignIn {
        id: String,
        name: String,
    },
    /// Updates & help's "Restart & install": the panel closes and the restart is asked.
    RestartToUpdate,
}

pub(super) struct SettingsPanel {
    focus: FocusHandle,
    /// Where the categories were drawn last frame, for the tour.
    nav_spot: Rc<Cell<Bounds<Pixels>>>,
    /// Where the focus was before the panel took it.
    restore: Option<WeakFocusHandle>,
    /// The page shown.
    pub(super) cat: Cat,
    scroll: ScrollHandle,
    shell: Entity<Select>,
    theme: Entity<Select>,
    /// What the Theme select was built from ([`theme_rows`]).
    theme_from: ThemeRows,
    /// The Layout select (#940), and what it was built from ([`layout_rows`]).
    layout: Entity<Select>,
    layout_from: LayoutRows,
    /// Where the in-app notices show, or Off (#688).
    notice_place: Entity<Select>,
    default_account: Entity<Select>,
    /// What the default account's picker was built from ([`SettingsPanel::account_source`]).
    default_from: (Vec<Value>, Option<Value>),
    start_command: Entity<TextArea>,
    /// What `start_command` showed when the panel opened ([`crate::config::confirm_typed`]).
    shown_start: String,
    /// The action whose row records a new chord, while one does.
    recording: Option<KeyAction>,
    /// Search (#581): the field on top of the nav, and the row a pick goes to once it is drawn.
    search: Entity<TextField>,
    reveal: Option<&'static str>,
    /// The account cards' facts (email, plan), read when the panel opens or the list changes.
    statuses: Vec<AccountStatus>,
    /// The keystore opens: API keys and SSH passwords can be stored.
    keystore: bool,
    /// While the Discord page is up, its status line follows the connection.
    _discord_status: Option<Task<()>>,
    /// The Admin page, made when it first shows; its fresh invite codes go with the panel.
    admin: Option<Entity<super::settings_admin::AdminPage>>,
    /// The MCP library's page (#629), made when it first shows.
    library: Option<Entity<mcp::LibraryPage>>,
    /// The Manifold account page's sign-in methods and devices (#634), made when it first shows.
    account_page: Option<Entity<super::settings_account::AccountPage>>,
    /// Port forwards' list and editor (#393), made when the page first shows; the workspace keeps
    /// it while the panel is closed, with what was typed there.
    forwards: Option<Entity<forwards::ForwardsEditor>>,
    /// The window's workspace: which tmux sessions its panes use (SSH → Sessions).
    workspace: WeakEntity<Workspace>,
    /// The remote tmux sessions listed under a keep-alive profile.
    ssh_sessions: Option<ssh_sessions::SshSessions>,
    _default_changed: Subscription,
    _theme_changed: Subscription,
    _layout_changed: Subscription,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SettingsEvent> for SettingsPanel {}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// What an account row's menu does with the account's id and name.
type RowAct = fn(&mut SettingsPanel, String, String, &mut Window, &mut Context<SettingsPanel>);

/// An account card's ⋯ (#580): Copy plugins for a login account, Set as default (✓ on the
/// default), and Remove…, which asks.
fn account_row_menu(
    panel: &WeakEntity<SettingsPanel>,
    id: &str,
    name: &str,
    login: bool,
    is_default: bool,
) -> Vec<MenuItem> {
    let on = |f: RowAct| {
        let (panel, id, name) = (panel.clone(), id.to_owned(), name.to_owned());
        move |window: &mut Window, cx: &mut App| {
            let _ = panel.update(cx, |p, cx| f(p, id.clone(), name.clone(), window, cx));
        }
    };
    let mut items = Vec::new();
    if login {
        items.push(MenuItem::item("Copy plugins\u{2026}", on(SettingsPanel::copy_plugins)));
    }
    let set = MenuItem::item("Set as default", on(|p, id, _, _, cx| p.set_default(id, cx)));
    items.push(if is_default { set.current(true).inert() } else { set.current(false) });
    items.push(MenuItem::Separator);
    items.push(MenuItem::item("Remove\u{2026}", on(SettingsPanel::remove_account)).danger());
    items
}

pub(super) fn config_of(cx: &App) -> Option<&Config> {
    cx.try_global::<AppConfig>().map(|c| &c.0.config)
}

fn accounts(cx: &App) -> Vec<Value> {
    let list = config_of(cx).and_then(|c| c.get("claudeAccounts")).and_then(Value::as_array);
    list.cloned().unwrap_or_default()
}

impl SettingsPanel {
    /// `nav_spot` learns where the categories are drawn, for the tour's Settings step.
    pub(super) fn new(
        nav_spot: Rc<Cell<Bounds<Pixels>>>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let restore = window.focused(cx).map(|h| h.downgrade());
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let shells = shell_options(cfg!(windows));
        let current = setting_value(cx, "shell").and_then(Value::as_str).unwrap_or("system");
        let at = shells.iter().position(|(kind, _)| kind.as_str() == current).unwrap_or(0);
        let labels = shells.iter().map(|(_, label)| SharedString::from(*label)).collect();
        let shell = cx.new(|cx| Select::new(Size::Compact, labels, at, cx));
        let (theme, theme_changed) = Self::theme_select(cx);
        let (layout, layout_changed) = Self::layout_select(cx);
        // The places, then Off.
        let place = crate::config::settings(cx).and_then(NoticePlace::of);
        let at = place.and_then(|p| NoticePlace::ALL.iter().position(|q| *q == p));
        let at = at.unwrap_or(NoticePlace::ALL.len());
        let labels = NoticePlace::ALL.iter().map(|p| p.label()).chain(["Off"]);
        let labels: Vec<SharedString> = labels.map(Into::into).collect();
        let notice_place = cx.new(|cx| Select::new(Size::Compact, labels, at, cx));
        let start = setting_value(cx, "startCommand").and_then(Value::as_str).unwrap_or_default();
        let start = start.to_owned();
        let start_command = cx.new(|cx| {
            let area = TextArea::new(3, &start, cx);
            let mut area = area.look(manifold_ui::AreaLook::Settings);
            area.set_placeholder(crate::wizard::COMMANDS_EXAMPLE.into(), cx);
            area
        });
        let shown_start = start_command.read(cx).text(cx).to_string();
        let (default_account, default_changed) = Self::account_select(cx);
        // A panel closed within a highlight's moment left it set: never carried into this one.
        cx.default_global::<Spots>().lit.set(None);
        let search = cx.new(|cx| {
            let placeholder = "Search settings".into();
            TextField::new(
                TextFieldOptions { size: Size::Compact, placeholder, ..Default::default() },
                cx,
            )
        });
        let subscriptions = vec![
            cx.subscribe(&shell, |_, _, SelectEvent::Changed(i), cx| {
                if let Some((kind, _)) = shell_options(cfg!(windows)).get(*i) {
                    set_setting(cx, "shell", json!(kind.as_str()));
                }
            }),
            cx.subscribe(&notice_place, |_, _, SelectEvent::Changed(i), cx| {
                set_notice_place(cx, NoticePlace::ALL.get(*i).copied())
            }),
            // Run on open's Mode chip comes and goes with a `claude` line (#681).
            cx.subscribe(&start_command, |_, _, e: &TextFieldEvent, cx| {
                if *e == TextFieldEvent::Changed {
                    cx.notify();
                }
            }),
            // Typing filters the nav; Enter goes to the first result.
            cx.subscribe(&search, |this, _, e: &TextFieldEvent, cx| match e {
                TextFieldEvent::Changed => cx.notify(),
                TextFieldEvent::Submit => {
                    let query = this.search.read(cx).text(cx).to_string();
                    if let Some(hit) = hits(&query, cx).into_iter().next() {
                        this.go(hit, cx);
                    }
                }
            }),
            // Every save shows at once: this panel's, a sync's, the zoom's. A sync that changed the
            // accounts or the default builds the default's picker anew (#612).
            cx.observe_global::<AppConfig>(|this, cx| {
                if this.default_from != Self::account_source(cx) {
                    this.accounts_changed(cx);
                }
                if this.theme_from != theme_rows(cx) {
                    this.themes_changed(cx);
                }
                if this.layout_from != layout_rows(cx) {
                    this.layouts_changed(cx);
                }
                cx.notify();
            }),
            // A layout file written, fixed or deleted while the panel is open (#940).
            cx.observe_global::<crate::layout_files::LayoutFiles>(|this, cx| {
                if this.layout_from != layout_rows(cx) {
                    this.layouts_changed(cx);
                }
            }),
            // A theme file written, fixed or deleted while the panel is open (#815).
            cx.observe_global::<crate::theme_files::ThemeFiles>(|this, cx| {
                if this.theme_from != theme_rows(cx) {
                    this.themes_changed(cx);
                }
            }),
            // A control that had the keys is gone with its page (#1177): they come back to the
            // panel, or Esc and typing would reach nobody.
            cx.on_focus_lost(window, |this, window, cx| {
                if let Some(to) = window.focus_lost_restore_target(cx)
                    && this.focus.contains(&to, window)
                {
                    window.focus(&to, cx);
                }
            }),
            // A recording row never outlives the window's focus: the next chord would bind unasked.
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() && this.recording.take().is_some() {
                    cx.notify();
                }
            }),
            // A sign-in or -out, from here or the heartbeat. A revoked admin leaves the Admin page.
            cx.observe_global::<crate::account::Account>(|this, cx| {
                if this.cat == Cat::Admin && !crate::account::state(cx).is_admin {
                    this.show_cat(Cat::Terminal, cx);
                }
                cx.notify();
            }),
            // Every sync state, and the section's own toggles.
            cx.observe_global::<crate::sync::SettingsSync>(|_, cx| cx.notify()),
            cx.observe_global::<crate::updates::Updates>(|_, cx| cx.notify()),
            // A command an agent ran over SSH (#555), while Agent tools is open.
            cx.observe_global::<super::agent_asks::SshLog>(|_, cx| cx.notify()),
            // A mod read, started or failed while Mods is open (#941).
            cx.observe_global::<crate::mods::Mods>(|this, cx| {
                if this.cat == Cat::Mods {
                    cx.notify();
                }
            }),
        ];
        SettingsPanel {
            focus,
            nav_spot,
            restore,
            cat: Cat::Terminal,
            scroll: ScrollHandle::new(),
            shell,
            theme,
            theme_from: theme_rows(cx),
            layout,
            layout_from: layout_rows(cx),
            notice_place,
            default_account,
            default_from: Self::account_source(cx),
            start_command,
            shown_start,
            recording: None,
            search,
            reveal: None,
            statuses: Self::statuses(cx),
            keystore: data_dir(cx)
                .and_then(|dir| SafeStorage::open_read_only(&dir).ok())
                .is_some_and(|s| s.is_available()),
            _discord_status: None,
            admin: None,
            library: None,
            account_page: None,
            forwards: None,
            workspace,
            ssh_sessions: None,
            _default_changed: default_changed,
            _theme_changed: theme_changed,
            _layout_changed: layout_changed,
            _subscriptions: subscriptions,
        }
    }

    /// The keyboard is still in the panel (a click elsewhere may have moved it).
    pub(super) fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// Where the focus was before the panel opened, if that is still there.
    pub(super) fn focus_before(&self) -> Option<FocusHandle> {
        self.restore.as_ref().and_then(|h| h.upgrade())
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.leave(SettingsEvent::Closed, cx);
    }

    /// The panel goes with `event`: what Run on open holds unsaved is saved first, whichever way.
    fn leave(&mut self, event: SettingsEvent, cx: &mut Context<Self>) {
        self.commit_start_command(cx);
        cx.emit(event);
    }

    fn statuses(cx: &App) -> Vec<AccountStatus> {
        manifold_home().map(|home| account_statuses(&accounts(cx), &home)).unwrap_or_default()
    }

    /// The default account's picker: System, then every account.
    fn account_select(cx: &mut Context<Self>) -> (Entity<Select>, Subscription) {
        let list = accounts(cx);
        let current = setting_value(cx, "defaultClaudeAccountId").and_then(Value::as_str);
        let at = list.iter().position(|a| Some(text(a, "id")) == current).map_or(0, |i| i + 1);
        let mut names = vec![SharedString::from("System")];
        names.extend(list.iter().map(|a| SharedString::from(text(a, "name").to_owned())));
        let ids: Vec<Value> = list.iter().map(|a| json!(text(a, "id"))).collect();
        let select = cx.new(|cx| Select::new(Size::Compact, names, at, cx));
        let changed = cx.subscribe(&select, move |this, _, SelectEvent::Changed(i), cx| {
            // The row's own account, whatever the config lists by now.
            let id = i.checked_sub(1).and_then(|i| ids.get(i).cloned()).unwrap_or(Value::Null);
            set_setting(cx, "defaultClaudeAccountId", id);
            this.default_from = Self::account_source(cx);
        });
        (select, changed)
    }

    /// The Theme select, its rows as [`theme_rows`] has them now.
    fn theme_select(cx: &mut Context<Self>) -> (Entity<Select>, Subscription) {
        let (rows, at) = theme_rows(cx);
        let labels = rows.iter().map(|(label, _)| label.clone()).collect();
        let select = cx.new(|cx| Select::new(Size::Compact, labels, at, cx));
        let changed = cx.subscribe(&select, move |this, _, SelectEvent::Changed(i), cx| {
            if let Some((_, pick)) = rows.get(*i) {
                this.pick_theme(pick.clone(), cx);
            }
        });
        (select, changed)
    }

    /// The Layout select (#940), its rows as [`layout_rows`] has them now. A pick shows at once and
    /// stays in use on this device.
    fn layout_select(cx: &mut Context<Self>) -> (Entity<Select>, Subscription) {
        let (rows, at) = layout_rows(cx);
        let labels = rows.iter().map(|(_, name)| SharedString::from(name.clone())).collect();
        let select = cx.new(|cx| Select::new(Size::Compact, labels, at, cx));
        let changed = cx.subscribe(&select, move |this, _, SelectEvent::Changed(i), cx| {
            let Some((id, _)) = rows.get(*i).cloned() else { return };
            if let Some(workspace) = this.workspace.upgrade() {
                workspace.update(cx, |ws, cx| ws.pick_layout(id, cx));
            }
            // The same rows: no rebuild. Other rows (a gone file's row left): the config's
            // observer rebuilds the select.
            let now = layout_rows(cx);
            if now.0 == rows {
                this.layout_from = now;
            }
        });
        (select, changed)
    }

    /// The layout files or the one in use changed: the Layout select follows.
    fn layouts_changed(&mut self, cx: &mut Context<Self>) {
        (self.layout, self._layout_changed) = Self::layout_select(cx);
        self.layout_from = layout_rows(cx);
        cx.notify();
    }

    /// The theme files or the config's theme changed: the Theme select follows.
    fn themes_changed(&mut self, cx: &mut Context<Self>) {
        (self.theme, self._theme_changed) = Self::theme_select(cx);
        self.theme_from = theme_rows(cx);
        cx.notify();
    }

    /// #815: a built-in theme is the config's `theme` and ends this device's theme file; a theme
    /// file is this device's `themeFile`, the config's theme left as it is. Either shows at once.
    fn pick_theme(&mut self, pick: ThemePick, cx: &mut Context<Self>) {
        let (palette, file) = match pick {
            ThemePick::Builtin(theme) => {
                crate::theme_files::set_in_use(cx, None);
                set_setting(cx, "theme", json!(theme.id()));
                (Palette::builtin(theme), None)
            }
            ThemePick::File(id) => {
                let files = cx.try_global::<crate::theme_files::ThemeFiles>();
                let Some(palette) = files.and_then(|f| Some(f.look.good.get(&id)?.palette)) else {
                    return;
                };
                crate::theme_files::set_in_use(cx, Some(&id));
                (palette, Some(id))
            }
        };
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |ws, cx| ws.apply_theme(palette, file, cx));
        }
        self.theme_from = theme_rows(cx);
    }

    /// Whether a row of the Keys page waits for a chord: the way back's key is that chord then.
    pub(super) fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    /// What the default account's picker lists: the accounts, and the default it marks.
    fn account_source(cx: &App) -> (Vec<Value>, Option<Value>) {
        (accounts(cx), setting_value(cx, "defaultClaudeAccountId").cloned())
    }

    /// The accounts changed: the cards and the default picker follow.
    fn accounts_changed(&mut self, cx: &mut Context<Self>) {
        self.statuses = Self::statuses(cx);
        (self.default_account, self._default_changed) = Self::account_select(cx);
        self.default_from = Self::account_source(cx);
        cx.notify();
    }

    fn remove_account(
        &mut self,
        id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let title = format!("Remove account \u{201c}{name}\u{201d}?");
        let body = "The login/profile folder on disk is kept.";
        confirm(window, cx, title, body, "Remove account", "Cancel", move |remove, _, cx| {
            if remove {
                crate::config::update(cx, |c| without_account(c, &id));
                let _ = this.update(cx, |this, cx| this.accounts_changed(cx));
            }
        });
    }

    fn set_default(&mut self, id: String, cx: &mut Context<Self>) {
        set_setting(cx, "defaultClaudeAccountId", json!(id));
        self.accounts_changed(cx);
    }

    fn set_start_command(&mut self, command: &str, cx: &mut Context<Self>) {
        save_start_command(&self.start_command, command, cx);
    }

    /// Mode `mode` picked for Run on open's `claude` line (#681): saved at once. Through the
    /// field, not the panel: a pick without the warning saves while the panel updates. A pick
    /// never confirms on its own (#742): only a command confirmed here before, or typed here,
    /// stays confirmed; a synced one still waits for its card, which shows all of it.
    fn pick_mode(&mut self, mode: &str, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.start_command.clone();
        let text = area.read(cx).text(cx).to_string();
        let keep = crate::config::confirmed(cx, &text)
            || manifold_core::confirmed_commands::edited(&self.shown_start, &text);
        let this = cx.weak_entity();
        crate::wizard::pick_permission_mode(&text, mode, window, cx, move |next, _, cx| {
            if keep {
                return save_start_command(&area, &next, cx);
            }
            area.update(cx, |area, cx| area.set_text(&next, cx));
            set_setting(cx, "startCommand", json!(next));
            // What the field shows now was not typed: closing the panel confirms nothing. Later:
            // without the warning, the pick runs while the panel is being updated.
            let shown = area.read(cx).text(cx).to_string();
            cx.defer(move |cx| {
                let _ = this.update(cx, |panel, _| panel.shown_start = shown);
            });
        });
    }

    /// Run on open is saved by Ctrl+Enter, a preset, or when the panel closes. Only what was
    /// typed here counts as confirmed (#500): a synced command the field merely shows does not.
    fn commit_start_command(&mut self, cx: &mut Context<Self>) {
        let typed = self.start_command.read(cx).text(cx).to_string();
        let saved = setting_value(cx, "startCommand").and_then(Value::as_str).unwrap_or_default();
        if typed != saved {
            set_setting(cx, "startCommand", json!(typed));
        }
        crate::config::confirm_typed(cx, &self.shown_start, &typed);
    }

    /// The pages listed: Agent tools, the MCP library, Mods and Port forwards in a build with them, Sync where its
    /// service runs, Admin only for an admin (the server checks every call anyway).
    pub(super) fn cats(cx: &App) -> Vec<Cat> {
        let flags = Flags::this_build();
        let admin = crate::account::state(cx).is_admin;
        let sync = cx.try_global::<crate::sync::SettingsSync>().is_some();
        Cat::ALL
            .into_iter()
            .filter(|cat| match cat {
                Cat::Tools => flags.agent_tools,
                Cat::Library => flags.mcp_library,
                Cat::Mods => flags.mods,
                Cat::Forwards => flags.port_forwards,
                Cat::Sync => sync,
                Cat::Admin => admin,
                _ => true,
            })
            .collect()
    }

    /// A search result picked (#581): the search empties, its page shows, and once drawn its
    /// row scrolls into view and lights up for a moment.
    fn go(&mut self, hit: Hit, cx: &mut Context<Self>) {
        self.search.update(cx, |f, cx| f.set_text("", cx));
        self.show_cat(hit.cat, cx);
        self.reveal = hit.row;
    }

    /// Row `id` was drawn on the page now shown: into view, lit for a moment.
    fn reveal_row(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = cx.global::<Spots>().at.borrow().get(id).copied() else { return };
        let view = self.scroll.bounds();
        let offset = self.scroll.offset();
        if row.top() < view.top() || row.bottom() > view.bottom() {
            let y = offset.y - (row.top() - view.top()) + px(24.0);
            self.scroll.set_offset(point(offset.x, y.min(px(0.0))));
        }
        cx.global::<Spots>().lit.set(Some(id));
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1600)).await;
            let _ = this.update(cx, |_, cx| {
                let spots = cx.global::<Spots>();
                if spots.lit.get() == Some(id) {
                    spots.lit.set(None);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The library's page on `part` (#637); false in a build without the library.
    fn show_library(&mut self, part: mcp::Part, cx: &mut Context<Self>) -> bool {
        if !Self::cats(cx).contains(&Cat::Library) {
            return false;
        }
        self.show_cat(Cat::Library, cx);
        if let Some(page) = &self.library {
            page.update(cx, |p, cx| p.show(part, cx));
        }
        true
    }

    /// The page of `cat`, from its top.
    fn show_cat(&mut self, cat: Cat, cx: &mut Context<Self>) {
        self.cat = cat;
        // A gallery theme tried on the library's page shows only there (#942). Deferred: the
        // workspace may be the one that called.
        end_trial_soon(&self.workspace, cx);
        // Only this page's rows: a search scrolls by what was drawn here, and the test checks it.
        cx.global::<Spots>().at.borrow_mut().clear();
        if cat == Cat::Admin {
            match &self.admin {
                Some(page) => page.update(cx, |p, cx| p.load(cx)),
                None => self.admin = Some(cx.new(super::settings_admin::AdminPage::new)),
            }
        }
        // Made when it first shows: that is also the first look at the website's list (#629).
        // It opens on its servers (#637), where a search's rows are.
        if cat == Cat::Library {
            match &self.library {
                Some(page) => page.update(cx, |p, cx| p.show(mcp::Part::Servers, cx)),
                None => {
                    let workspace = self.workspace.clone();
                    self.library = Some(cx.new(|cx| mcp::LibraryPage::new(workspace, cx)));
                }
            }
        }
        if cat == Cat::Account {
            match &self.account_page {
                Some(page) => page.update(cx, |p, cx| p.load(cx)),
                None => self.account_page = Some(cx.new(super::settings_account::AccountPage::new)),
            }
        }
        if cat == Cat::Forwards {
            match &self.forwards {
                Some(editor) => editor.update(cx, |e, cx| e.shown_again(cx)),
                None => self.forwards = Some(cx.new(forwards::ForwardsEditor::new)),
            }
        }
        self.scroll.set_offset(Point::default());
        if cat == Cat::Discord {
            self.follow_discord(cx);
        }
        cx.notify();
    }

    /// The Discord page came up: a connection in its backoff tries once now (Electron's status
    /// request doubles as "try now"), and the status line follows every change while it shows.
    fn follow_discord(&mut self, cx: &mut Context<Self>) {
        if let Some(discord) = cx.try_global::<crate::Discord>() {
            discord.0.poke();
        }
        let shown = cx.try_global::<crate::Discord>().map(|d| d.0.status());
        self._discord_status = Some(cx.spawn(async move |this, cx| {
            let mut shown = shown;
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let still = this.update(cx, |panel, cx| {
                    let now = cx.try_global::<crate::Discord>().map(|d| d.0.status());
                    if now != shown {
                        shown = now;
                        cx.notify();
                    }
                    panel.cat == Cat::Discord
                });
                if !matches!(still, Ok(true)) {
                    return;
                }
            }
        }));
    }

    fn nav_item(&self, cat: Cat, t: &ChromeTheme, cx: &mut Context<Self>) -> Hovering {
        let active = self.cat == cat;
        let group = SharedString::from(format!("settings-nav-{}", cat as usize));
        let id = ("settings-nav", cat as usize);
        let item = div()
            .id(id)
            .group(group.clone())
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(10.0))
            .py(px(7.0))
            .rounded(manifold_ui::rpx(6.0))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(if active { t.text } else { t.text_dim }))
            .when(active, |d| d.bg(hsla(t.bg_active)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.show_cat(cat, cx)))
            .child(icons::nav(cat.icon(), active, group, t))
            .child(div().flex_1().child(cat.label()))
            .children(nav_mark(cat, t, cx));
        let look = if active {
            HoverLook::default()
        } else {
            HoverLook::bg(Rgba::hexa(0, 0.0), t.hover).fg(t.text_dim, t.text)
        };
        hovering(id, item, look)
    }

    fn render_terminal(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        div()
            .child(eyebrow("Shell & rendering", true, t))
            .child(card(self.shell_rows(t, cx), t))
            .child(eyebrow("Clipboard", false, t))
            .child(card(clipboard_rows(cx), t))
            .child(eyebrow("Startup", false, t))
            .child(card(vec![self.startup_block(t, cx)], t))
    }

    /// Terminal's Shell & rendering: the shell, the font size, the zoom, the scrollback and the
    /// wheel in full-screen apps.
    fn shell_rows(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let font = setting_value(cx, "fontSize").and_then(Value::as_f64);
        let font = font.map_or(DEFAULT_FONT_SIZE, clamp_to_range);
        let per_pane = setting_value(cx, "zoomScope").and_then(Value::as_str) == Some("pane");
        let lines = setting_value(cx, "scrollback").and_then(Value::as_u64).unwrap_or(10_000);
        let page = setting_value(cx, "fullscreenWheel").and_then(Value::as_str) == Some("page");
        let mut rows = vec![
            irow("set-shell", div().w(px(220.0)).child(self.shell.clone()), t),
            irow("set-font-size", stepper(font, t), t),
            irow(
                "set-zoom",
                seg(
                    "set-zoomscope",
                    &[("Global", !per_pane), ("Per pane", per_pane)],
                    t,
                    |i, cx| {
                        set_setting(cx, "zoomScope", json!(if i == 0 { "global" } else { "pane" }))
                    },
                ),
                t,
            ),
            irow(
                "set-scrollback",
                seg("set-scrollback", &SCROLLBACK.map(|(l, n)| (l, lines == n)), t, |i, cx| {
                    set_setting(cx, "scrollback", json!(SCROLLBACK[i].1))
                }),
                t,
            ),
            irow(
                "set-wheel",
                seg("set-wheel", &[("Arrow keys", !page), ("Page Up/Down", page)], t, |i, cx| {
                    set_setting(
                        cx,
                        "fullscreenWheel",
                        json!(if i == 0 { "arrows" } else { "page" }),
                    )
                }),
                t,
            ),
        ];
        // #765: whether a quit keeps the terminals running, and the way to end them all: in a
        // run with holders (the flag on, the folder this run's, the holder beside the app).
        if crate::holders::of(cx).is_some() {
            rows.splice(4..4, keep_terminal_rows(t, self.workspace.clone(), cx));
        }
        rows
    }

    /// Terminal's Startup: the command typed into every new local terminal, and its presets.
    fn startup_block(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let mut chips = div().flex().items_center().gap(px(6.0)).mt(px(8.0)).child(
            div()
                .mr(px(2.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child("Presets"),
        );
        for (i, command) in ["", "claude", "codex"].into_iter().enumerate() {
            chips = chips.child(
                div()
                    .id(("set-startcmd", i))
                    .px(px(11.0))
                    .py(px(3.0))
                    .rounded_full()
                    .cursor_pointer()
                    .text_size(px(tokens::UI_FONT_XS))
                    .bg(hsla(t.bg_elev))
                    .text_color(hsla(t.text_dim))
                    .border_1()
                    .border_color(hsla(t.border))
                    .hover(|s| s.text_color(hsla(t.text)).border_color(hsla(t.border_active)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_start_command(command, cx)
                    }))
                    .child(if command.is_empty() { "none" } else { command }),
            );
        }
        // Claude Code's permission mode, while a line starts it (#681).
        let text = self.start_command.read(cx).text(cx);
        if let Some(mode) = manifold_core::permission_mode::mode_of(&text) {
            let now = mode.to_owned();
            let chip = div()
                .id("set-startcmd-mode")
                .debug_selector(|| "set-startcmd-mode".into())
                .relative()
                .child(manifold_ui::menu_anchor(manifold_ui::Align::Left).inset(px(-1.0)))
                .ml(px(8.0))
                .max_w(px(260.0))
                .whitespace_nowrap()
                .flex()
                .items_center()
                .gap(px(5.0))
                .px(px(11.0))
                .py(px(3.0))
                .rounded_full()
                .cursor_pointer()
                .text_size(px(tokens::UI_FONT_XS))
                .bg(hsla(t.bg_elev))
                .text_color(hsla(if mode.is_empty() { t.text_dim } else { t.accent }))
                .border_1()
                .border_color(hsla(t.border))
                .hover(|s| s.border_color(hsla(t.border_active)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_, e: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let this = cx.weak_entity();
                        crate::wizard::permission_menu(&now, e.position, window, cx, {
                            move |mode, window, cx| {
                                let _ = this.update(cx, |p, cx| p.pick_mode(mode, window, cx));
                            }
                        });
                    }),
                )
                .child(div().text_color(hsla(t.text_faint)).child("Mode"))
                .child(manifold_ui::cut_text(
                    (gpui::ElementId::from("set-startcmd-mode"), "value"),
                    manifold_core::permission_mode::label(mode).to_owned(),
                ))
                .child(div().text_color(hsla(t.text_faint)).child("\u{25be}"));
            chips = chips.child(Tip::new(
                "set-startcmd-mode-tip",
                "Claude Code's permission mode",
                chip,
            ));
        }
        let area = div()
            .mt(px(10.0))
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                let k = &e.keystroke;
                if k.key == "enter" && (k.modifiers.control || k.modifiers.platform) {
                    cx.stop_propagation();
                    this.commit_start_command(cx);
                }
            }))
            .child(self.start_command.clone());
        let r = row_of("set-startcmd");
        let block = div()
            .px(px(14.0))
            .py(px(12.0))
            .child(label_block(r.label, r.desc, r.tip.map(|tip| (r.id, tip)), t))
            .child(area)
            .child(chips);
        spot(r.id, block)
    }

    fn render_appearance(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let frame = FrameSize::parse(setting_value(cx, "frameSize").and_then(Value::as_str));
        let mut rows = vec![
            irow(
                "set-theme",
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().w(px(220.0)).child(self.theme.clone()))
                    .child(theme_history::history_button(cx)),
                t,
            ),
            irow(
                "set-theme-folder",
                Button::new("set-theme-folder-button", "Open folder")
                    .size(Size::Compact)
                    .on_press(|_, window, cx| open_theme_folder(window, cx)),
                t,
            ),
            irow(
                "set-framesize",
                seg("set-framesize", &FRAMES.map(|(l, f)| (l, f == frame)), t, |i, cx| {
                    set_setting(cx, "frameSize", json!(FRAMES[i].1.as_str()))
                }),
                t,
            ),
        ];
        // Customise (#981, flag `CUSTOMISE`): its drawer, under the theme files it writes.
        if Flags::this_build().customise {
            let button = Button::new("set-customise-button", "Customise\u{2026}")
                .size(Size::Compact)
                .on_press(|_, window, cx| {
                    window.dispatch_action(Box::new(super::OpenCustomise), cx)
                });
            rows.insert(2, irow("set-customise", button, t));
        }
        // Motion (#192): the native app's own two settings.
        let now = Motion::from_settings(config_of(cx).and_then(|c| c.get("settings")));
        let modes = motion::Mode::ALL.map(|m| (m.label(), m == now.mode));
        let speeds = motion::Speed::ALL.map(|s| (s.label(), s == now.speed));
        let motion_rows = vec![
            irow(
                "set-motion",
                seg("set-motion", &modes, t, |i, cx| {
                    set_setting(cx, motion::MODE_KEY, json!(motion::Mode::ALL[i].id()))
                }),
                t,
            ),
            irow(
                "set-motion-speed",
                seg("set-motion-speed", &speeds, t, |i, cx| {
                    set_setting(cx, motion::SPEED_KEY, json!(motion::Speed::ALL[i].id()))
                }),
                t,
            ),
        ];
        // The title-bar cat (#748, flag `TITLE_BAR_CAT`): her switch, her sound under it.
        let cat_rows = Flags::this_build().title_bar_cat.then(|| {
            let on = setting(cx, title_cat::KEY, true);
            let sound = setting(cx, title_cat::SOUND_KEY, true);
            vec![
                icheck("set-cat", on, |on, _, cx| set_setting(cx, title_cat::KEY, json!(on)))
                    .into_any_element(),
                icheck("set-cat-sound", sound, |on, _, cx| {
                    set_setting(cx, title_cat::SOUND_KEY, json!(on))
                })
                .under(on)
                .into_any_element(),
            ]
        });
        // What screenshot mode hides (#944): all three unless switched off.
        let shot_rows = SHOT_ROWS
            .into_iter()
            .map(|(id, kind)| {
                let on = setting(cx, kind.key(), true);
                icheck(id, on, move |on, _, cx| set_setting(cx, kind.key(), json!(on)))
                    .into_any_element()
            })
            .collect();
        // Layouts (#940): the one in use, and the folder of their files.
        let layout_rows = vec![
            irow("set-layout", div().w(px(220.0)).child(self.layout.clone()), t),
            irow(
                "set-layout-folder",
                Button::new("set-layout-folder-button", "Open folder")
                    .size(Size::Compact)
                    .on_press(|_, window, cx| super::layouts::open_folder(window, cx)),
                t,
            ),
        ];
        div()
            .child(eyebrow("Theme", true, t))
            .child(card(rows, t))
            .child(eyebrow("Layout", false, t))
            .child(card(layout_rows, t))
            .child(eyebrow("Motion", false, t))
            .child(card(motion_rows, t))
            .when_some(cat_rows, |d, rows| {
                d.child(eyebrow("Title-bar cat", false, t)).child(card(rows, t))
            })
            .child(eyebrow("Screenshot mode hides", false, t))
            .child(card(shot_rows, t))
    }

    /// Agent status: Manifold Pulse's switches and Resume agent sessions.
    fn render_pulse(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let pulse = setting_value(cx, "pulse").cloned().unwrap_or(Value::Null);
        // The rest only works with Live status per pane (`PULSE[0]`): indented under it.
        let live = pulse[PULSE[0]] == true;
        let ids: [&str; PULSE.len()] =
            ["set-pulse-0", "set-pulse-1", "set-pulse-2", "set-pulse-3", "set-pulse-4"];
        let mut switches: Vec<AnyElement> = PULSE
            .iter()
            .zip(ids)
            .enumerate()
            .map(|(i, (key, id))| {
                let key = *key;
                // In-app notices: where they show, or Off (#688).
                if key == notice_place::SWITCH {
                    return self.notice_place_row(id, live, t);
                }
                let row = icheck(id, pulse[key] == true, move |on, window, cx| {
                    set_pulse(window, cx, key, on)
                });
                if i == 0 { row } else { row.under(live) }.into_any_element()
            })
            .collect();
        // The sounds (#758), after the notifications.
        let sounds = crate::sound::on(cx);
        let switch =
            icheck("set-sounds", sounds, |on, _, cx| set_setting(cx, sound::KEY, json!(on)));
        let own = Sound::ALL.map(|s| sound_row(s, live && sounds, t, cx));
        switches.splice(3..3, [switch.under(live).into_any_element()].into_iter().chain(own));
        // Resume agent sessions: absent means on.
        let on = setting(cx, "resumeAgentSessions", true);
        let resume = icheck("set-resume-sessions", on, |on, _, cx| {
            set_setting(cx, "resumeAgentSessions", json!(on))
        });
        switches.push(resume.under(live).into_any_element());
        div().child(card(switches, t))
    }

    /// Agent status' in-app notices (#688): a place or Off, indented under Live status as the
    /// switch it replaces was.
    fn notice_place_row(&self, id: &'static str, live: bool, t: &ChromeTheme) -> AnyElement {
        let r = row_of(id);
        let label = label_block(r.label, r.desc, r.tip.map(|tip| (id, tip)), t);
        let place = div().w(px(150.0)).debug_selector(move || id.into());
        let row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(24.0))
            .px(px(14.0))
            .py(px(12.0))
            .pl(px(38.0))
            .child(label.when(!live, |d| d.opacity(0.5)))
            .child(place.child(self.notice_place.clone()));
        spot(id, row)
    }

    /// Claude accounts: the default first, then every account a card of its own (#1204), and
    /// the way to add one (a dialog, #580).
    fn render_claude(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let list = accounts(cx);
        let cards: Vec<AnyElement> = list.iter().map(|a| self.account_card(a, t, cx)).collect();
        let cards = if cards.is_empty() {
            div()
                .px(px(14.0))
                .py(px(14.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child("No accounts yet.")
        } else {
            div().flex().flex_col().gap(px(10.0)).children(cards)
        };
        let default =
            irow("set-default-account", div().w(px(220.0)).child(self.default_account.clone()), t);
        let panel = cx.entity().downgrade();
        let add = Button::new("set-account-add", row_of("set-account-add").label)
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .on_press(move |_, window, cx| {
                add_account::ask(panel.clone(), window, cx);
            });
        div()
            .child(card(vec![default], t))
            .child(eyebrow("Accounts", false, t))
            .child(cards)
            .child(div().mt(px(10.0)).flex().child(spot("set-account-add", add)))
    }

    /// One account as a card (Electron's `claude-account-cards.ts`, #1204): a status dot, the name
    /// with its plan and Default pills over its email, Sign in and ⋯ (#580); the plan limits the
    /// Pulse hook last measured, with their reset times; and how fresh that is.
    fn account_card(&self, account: &Value, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let id = text(account, "id").to_owned();
        let name = text(account, "name").to_owned();
        let login = text(account, "kind") == "login";
        let key = hash(&id);
        let is_default = setting_value(cx, "defaultClaudeAccountId").and_then(Value::as_str)
            == Some(id.as_str());
        let status = self.statuses.iter().find(|s| match s {
            AccountStatus::Login { id: of, .. } | AccountStatus::ApiKey { id: of } => *of == id,
        });
        // The dot: signed in (accent), not signed in (warning), or nothing to say.
        let (signed_in, meta, plan, usage) = match status {
            Some(AccountStatus::Login { signed_in, email, plan, usage, .. }) => {
                let meta = email.clone().unwrap_or_else(|| {
                    if *signed_in { "Signed in" } else { "Not signed in" }.to_owned()
                });
                (Some(*signed_in), meta, plan.clone(), usage.as_ref())
            }
            _ => (None, if login { "Login" } else { "API key" }.to_owned(), None, None),
        };
        let dot = match signed_in {
            Some(true) => t.accent,
            Some(false) => t.warning,
            None => t.text_faint,
        };
        let dot_tip = match signed_in {
            Some(true) => "Signed in",
            Some(false) => "Not signed in",
            None => "",
        };
        let pill = |text: SharedString, colour: Rgba| {
            div()
                .flex_none()
                .px(px(7.0))
                .rounded_full()
                .line_height(px(18.0))
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hsla(colour))
                .child(text.to_uppercase())
        };
        let identity = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .min_w(px(0.0))
                    .child(
                        manifold_ui::cut_text(("set-account-name", key), name.clone())
                            .text_size(px(tokens::UI_FONT_MD))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(t.text)),
                    )
                    .children(plan.map(|plan| {
                        pill(plan.into(), t.accent).bg(hsla(t.accent.with_alpha(0.16)))
                    }))
                    .when(is_default, |d| {
                        d.child(
                            pill("Default".into(), t.text_dim)
                                .border_1()
                                .border_color(hsla(t.border_active)),
                        )
                    }),
            )
            .child(
                manifold_ui::cut_text(("set-account-meta", key), meta)
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint)),
            );
        let sign_in = (signed_in == Some(false)).then(|| {
            let (id, name) = (id.clone(), name.clone());
            let button = Button::new(("set-account-signin", key), "Sign in")
                .size(Size::Compact)
                .variant(ButtonVariant::Primary)
                .on_press(cx.listener(move |this, _: &Pressed, _, cx| {
                    this.leave(SettingsEvent::SignIn { id: id.clone(), name: name.clone() }, cx)
                }));
            Tip::new(
                ("set-account-signin-tip", key),
                "Open a tab that runs claude in this account to sign in",
                button,
            )
        });
        let more = {
            let this = cx.entity().downgrade();
            let (id, name) = (id.clone(), name.clone());
            let button = div()
                .id(("set-account-more", key))
                .relative()
                .child(manifold_ui::menu_anchor(manifold_ui::Align::Right))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(22.0))
                .rounded(manifold_ui::rpx(5.0))
                .cursor_pointer()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .hover(|s| s.bg(hsla(t.hover)).text_color(hsla(t.text)))
                .on_click(move |event: &ClickEvent, window, cx| {
                    let items = account_row_menu(&this, &id, &name, login, is_default);
                    open_dropdown(window, cx, MenuFamily::Floating, event.position(), items);
                })
                .child("\u{22ef}");
            Tip::new(("set-account-more-tip", key), "More", button)
        };
        let head = div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .pt(px(14.0))
            .pr(px(14.0))
            .pb(px(12.0))
            .pl(px(16.0))
            .child(
                Tip::new(
                    ("set-account-dot", key),
                    dot_tip,
                    div().size(px(8.0)).rounded_full().bg(hsla(dot)),
                )
                .self_start()
                .mt(px(7.0))
                .flex_none(),
            )
            .child(identity)
            .children(sign_in)
            .child(more);
        // The limits, or one sentence in the footer.
        let (bars, foot, hint, empty, resets) = match (login, signed_in) {
            (false, _) => {
                (Vec::new(), "Billed per token \u{2014} no plan limits.".to_owned(), None, false, None)
            }
            (true, None) => (Vec::new(), "Status unavailable.".to_owned(), None, false, None),
            (true, Some(false)) => (
                Vec::new(),
                "Not signed in yet. \u{201c}Sign in\u{201d} opens a tab that runs claude, which logs in."
                    .to_owned(),
                None,
                true,
                None,
            ),
            (true, Some(true)) => {
                let pulse = setting_value(cx, "pulse").cloned().unwrap_or(Value::Null);
                let hint = usage_hint(
                    pulse["enabled"] == true,
                    pulse["usage"] == true,
                    cfg!(target_os = "macos"),
                );
                let view = card_usage(usage, manifold_core::clock::epoch_now_ms() as f64, &hint);
                (view.bars, view.footer, view.hint, false, view.resets)
            }
        };
        let has_bars = !bars.is_empty();
        let limits = has_bars.then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(9.0))
                .pr(px(16.0))
                .pb(px(2.0))
                .pl(px(36.0))
                .children(bars.into_iter().map(|bar| limit_row(bar, t)))
        });
        let footer = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .text_size(px(tokens::UI_FONT_XS))
            .line_height(relative(1.5))
            .map(|d| {
                if empty {
                    d.mr(px(14.0))
                        .mb(px(14.0))
                        .ml(px(36.0))
                        .px(px(12.0))
                        .py(px(10.0))
                        .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
                        .bg(hsla(t.hover))
                        .text_color(hsla(t.text_dim))
                } else {
                    d.pt(px(if has_bars { 12.0 } else { 10.0 }))
                        .pr(px(16.0))
                        .pb(px(13.0))
                        .pl(px(36.0))
                        .text_color(hsla(t.text_faint))
                }
            })
            .child(foot)
            .children(hint.map(|hint| info_tip(("set-account-hint", key), hint)))
            .children(resets.map(|resets| resets_link(key, resets, t)));
        div()
            .bg(hsla(t.bg))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
            .overflow_hidden()
            .child(head)
            .children(limits)
            .child(footer)
            .into_any_element()
    }

    /// Copy plugins (`copyAccountPlugins`): asked first, as it writes into the account's folder,
    /// then run off the UI thread; the toast says what came of it.
    fn copy_plugins(
        &mut self,
        id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = format!("Copy system plugins into \u{201c}{name}\u{201d}?");
        let mut opts = DialogOptions::new(
            title,
            vec![
                Choice::new("Cancel", ChoiceKind::Normal, false),
                Choice::new("Copy plugins", ChoiceKind::Primary, true),
            ],
        );
        opts.body = Some(
            "Copies the plugins from your default Claude install into this account. Existing \
             plugins are kept; nothing is removed. Takes effect in a new Claude session in this \
             account."
                .into(),
        );
        open_dialog(window, cx, opts, move |ok, window, cx| {
            if !ok {
                return;
            }
            let dirs = crate::pulse::claude_dir()
                .zip(manifold_home().and_then(|home| profile_dir(&home, &id)));
            let Some((source, target)) = dirs else {
                return manifold_ui::toast_refused(
                    window,
                    cx,
                    "Could not copy plugins: no Claude folder",
                );
            };
            let copy = cx.background_executor().spawn(async move {
                manifold_pulse::plugins_copy::copy_system_plugins_into(&source, &target)
            });
            window
                .spawn(cx, async move |cx| {
                    let result = copy.await;
                    let _ = cx.update(|window, cx| {
                        let said = copy_toast(&result, &name);
                        match result {
                            Ok(_) => manifold_ui::toast(window, cx, said),
                            Err(_) => manifold_ui::toast_refused(window, cx, said),
                        }
                    });
                })
                .detach();
        });
    }

    /// The agent tools (#472): the switch, which agents get them, and what they can ask for, each
    /// one that can act without a card with Ask and Allow (#621), set for all of them on top.
    fn render_tools(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let on = setting(cx, "agentTools", true);
        // On this device only, never synced (#483).
        let settings = crate::config::settings(cx);
        let [ask, allow] = every_tool(settings);
        let every =
            seg("set-agent-tools-all-seg", &[("Ask", ask), ("Allow", allow)], t, |i, cx| {
                allow_every_tool(cx, i == 1)
            });
        let switch = vec![
            icheck("set-agent-tools", on, |on, _, cx| set_setting(cx, "agentTools", json!(on)))
                .into_any_element(),
            off_while(on, irow("set-agent-tools-all", every, t)).into_any_element(),
        ];
        let auto = || {
            div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child("Automatic")
        };
        let codex = Button::new("set-codex-tools", "Add to Codex")
            .size(Size::Compact)
            .on_press(|_, window, cx| super::agent_asks::add_to_codex(window, cx));
        let mut agents =
            vec![irow("set-tools-claude", auto(), t), irow("set-tools-opencode", auto(), t)];
        // Only where the agent pane exists, as the tool list below is gated.
        if Flags::this_build().acp_pane {
            agents.push(irow("set-tools-acp", auto(), t));
        }
        agents.push(irow("set-codex", codex, t));
        let listed = TOOL_LINES.iter().filter(|(tool, ..)| tool_listed(tool));
        let tools = listed
            .map(|&(tool, name, line)| {
                let choice = has_choice(tool).then(|| {
                    let yes = agent_tools::allowed(settings, tool);
                    manifold_ui::segmented(
                        tool,
                        &[("Ask", !yes), ("Allow", yes)],
                        t,
                        move |i, w, cx| pick_tool(tool, i == 1, w, cx),
                    )
                });
                let choice =
                    div().debug_selector(move || format!("set-tool-{tool}")).children(choice);
                row(name, Some(line), None, choice, t)
            })
            .collect();
        // What agents ran on the user's servers (#555): after an Allow nothing else shows it.
        let log = cx.try_global::<super::agent_asks::SshLog>();
        let ran = log.map(|log| log.newest_first()).unwrap_or_default();
        let now = manifold_core::clock::epoch_now_ms();
        let ran: Vec<AnyElement> = match ran.is_empty() {
            true => vec![row("None since Manifold started", None, None, div(), t)],
            false => ran.iter().map(|r| ssh_ran_row(r, now, t)).collect(),
        };
        div()
            .child(card(switch, t))
            .child(eyebrow("Agents", false, t))
            .child(off_while(on, card(agents, t)))
            .child(eyebrow("What they can ask for", false, t))
            .child(off_while(on, card(tools, t)))
            .child(eyebrow("Commands they ran over SSH", false, t))
            .child(card(ran, t))
    }

    fn render_discord(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let on = config_of(cx).is_none_or(presence_enabled);
        let workspace = config_of(cx).is_some_and(manifold_discord::show_workspace);
        let tokens = config_of(cx).is_some_and(manifold_discord::show_tokens);
        let status = cx.try_global::<crate::Discord>().map_or("Off", |d| d.0.status().label());
        let rows = vec![
            icheck("set-discord-presence", on, |on, _, cx| {
                set_setting(cx, "discordPresence", json!(on))
            })
            .into_any_element(),
            icheck("set-discord-workspace", workspace, |on, _, cx| {
                set_setting(cx, "discordShowWorkspace", json!(on))
            })
            .under(on)
            .into_any_element(),
            icheck("set-discord-tokens", tokens, |on, _, cx| {
                set_setting(cx, "discordShowTokens", json!(on))
            })
            .under(on)
            .into_any_element(),
            irow(
                "set-discord-status",
                div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text)).child(status),
                t,
            ),
        ];
        let note = div()
            .mt(px(8.0))
            .mx(px(2.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child("Connected but nothing shows?")
            .child(info_tip(
                "set-discord-note",
                "In Discord, open Settings \u{2192} Activity Privacy and turn on sharing your \
                 detected activity.",
            ));
        div().child(eyebrow("Rich Presence", true, t)).child(card(rows, t)).child(note)
    }

    /// The Manifold account (`#set-account-signedout` / `-signedin`): an offer while signed out,
    /// who and how while signed in.
    fn manifold_account(&self, t: &ChromeTheme, cx: &App) -> Div {
        let state = crate::account::state(cx);
        let rows = if state.status == AuthStatus::LoggedOut {
            let buttons = div()
                .flex()
                .gap(px(8.0))
                .child(
                    Button::new("set-account-signin", "Sign in")
                        .size(Size::Compact)
                        .variant(ButtonVariant::Primary)
                        .on_press(|_, window, cx| {
                            crate::account_card::open(Mode::Login, window, cx)
                        }),
                )
                .child(
                    Button::new("set-account-register", "Create account")
                        .size(Size::Compact)
                        .variant(ButtonVariant::Ghost)
                        .on_press(|_, window, cx| {
                            crate::account_card::open(Mode::Register, window, cx)
                        }),
                );
            vec![irow("set-account-signedout", buttons, t)]
        } else {
            let value = |text: String| {
                div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child(text)
            };
            let email = state.email.clone().unwrap_or_else(|| "\u{2026}".into());
            let logout = Button::new("set-account-logout", "Log out\u{2026}")
                .size(Size::Compact)
                .variant(ButtonVariant::Ghost)
                .on_press(|_, window, cx| crate::account::ask_logout(window, cx));
            let delete = Button::new("set-account-delete", "Delete\u{2026}")
                .size(Size::Compact)
                .variant(ButtonVariant::Danger)
                .on_press(|_, window, cx| crate::account_dialogs::delete_account(window, cx));
            // Unknown profile (offline, an older server): a placeholder, and nothing to change,
            // as the server cannot take a change now anyway.
            let known = state.username.is_some();
            let initial = state.username.clone().flatten().unwrap_or_default();
            let change = Button::new(
                "set-account-username-change",
                row_of("set-account-username-change").label,
            )
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .disabled(!known)
            .on_press(move |_, window, cx| {
                crate::account_dialogs::username(true, &initial, window, cx)
            });
            // Who (the leaderboard name over the email), and whether the server answers.
            let m = crate::account::button_model(cx);
            let under = match &state.username {
                Some(Some(_)) => email,
                Some(None) => "No username yet".into(),
                None => String::new(),
            };
            // With Premium (#695): the ring, whose tooltip says which Premium and its term, and
            // a small label beside the name.
            let ring = m.premium.as_ref().map(|_| "set-account-ring");
            let avatar = crate::account::avatar(m.initial, ring, 32.0, tokens::UI_FONT_MD, t);
            let avatar = match m.premium.clone() {
                Some(line) => {
                    Tip::new("set-account-premium-tip", line, avatar).flex_none().into_any_element()
                }
                None => avatar.into_any_element(),
            };
            let name = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(tokens::UI_FONT_MD))
                .text_color(hsla(t.text))
                .child(m.name)
                .children(m.premium.is_some().then(|| crate::account::premium_label(t)));
            let who = div().min_w(px(0.0)).flex().flex_col().gap(px(2.0)).child(name).child(
                div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_dim)).child(under),
            );
            let online = if state.status == AuthStatus::Offline { "Offline" } else { "Online" };
            let online = Tip::new("set-account-online", status_line(&state), value(online.into()));
            let identity = div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(24.0))
                .px(px(14.0))
                .py(px(12.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .min_w(px(0.0))
                        .child(avatar)
                        .child(who),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(online)
                        .child(change),
                );
            // Shown = not hidden.
            let shown = !state.leaderboard_hidden.unwrap_or(false);
            let leaderboard =
                icheck("set-account-leaderboard", shown, crate::account_dialogs::set_leaderboard)
                    .disabled(!known);
            let unsupported =
                cx.try_global::<crate::account::Account>().is_some_and(|a| a.totp_unsupported);
            let totp = totp_row(&state, unsupported);
            let totp_ctrl = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(value(totp.status.into()))
                .when(totp.enable_shown, |d| {
                    d.child(
                        Button::new("set-totp-enable", "Set up\u{2026}")
                            .size(Size::Compact)
                            .variant(ButtonVariant::Primary)
                            .disabled(totp.enable_disabled)
                            .on_press(|_, window, cx| {
                                crate::account_dialogs::enable_totp(window, cx)
                            }),
                    )
                })
                .when(totp.disable_shown, |d| {
                    d.child(
                        Button::new("set-totp-disable", "Turn off\u{2026}")
                            .size(Size::Compact)
                            .variant(ButtonVariant::Ghost)
                            .on_press(|_, window, cx| {
                                crate::account_dialogs::disable_totp(window, cx)
                            }),
                    )
                });
            // Two-factor's line says what holds it back when something does.
            let r = row_of("set-totp");
            let two_factor =
                row(r.label, totp.note.or(r.desc), r.tip.map(|tip| (r.id, tip)), totp_ctrl, t);
            vec![
                spot("set-account-username-change", identity),
                leaderboard.into_any_element(),
                spot(r.id, two_factor),
                irow("set-account-logout", logout, t),
                irow("set-account-delete", delete, t),
            ]
        };
        // Premium (#636): what the server says and one line when there is one. With Premium its
        // term; without it, Redeem code (#695: a code is for an account that has none).
        let premium = state.premium.as_ref().map(|p| {
            let shown = premium_row(p, crate::account::date_label);
            let redeem = (!p.active).then(|| {
                let redeem = Button::new("set-premium-redeem", "Redeem code\u{2026}")
                    .size(Size::Compact)
                    .variant(ButtonVariant::Ghost)
                    .on_press(|_, window, cx| crate::account_dialogs::redeem_code(window, cx));
                div().debug_selector(|| "set-premium-redeem".into()).child(redeem)
            });
            let small = |size: f32| div().text_size(px(size)).text_color(hsla(t.text_dim));
            let term = shown.term.map(|term| {
                small(tokens::UI_FONT_SM).debug_selector(|| "set-premium-term".into()).child(term)
            });
            let ctrl = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(small(tokens::UI_FONT_SM).text_color(hsla(t.text)).child(shown.status))
                .children(term)
                .children(redeem);
            let note = shown
                .note
                .map(|line| small(tokens::UI_FONT_XS).px(px(14.0)).pb(px(12.0)).child(line));
            let body = div().child(irow("set-account-premium", ctrl, t)).children(note);
            div().child(eyebrow("Premium", false, t)).child(card(vec![body.into_any_element()], t))
        });
        // #635: until the address is confirmed, one quiet line above the account, with Send again.
        let unconfirmed = address_unconfirmed(&state).then(|| {
            let again = Button::new("set-account-confirm", "Send again")
                .size(Size::Compact)
                .variant(ButtonVariant::Ghost)
                .on_press(|_, window, cx| crate::account_dialogs::resend_confirmation(window, cx));
            card(vec![irow("set-account-confirm", again, t)], t).mb(px(18.0))
        });
        div().children(unconfirmed).child(card(rows, t)).children(premium)
    }

    /// The keystore cannot be opened: a bar on top of every page while it lasts, since API keys
    /// and SSH passwords cannot be stored either.
    fn keystore_bar(&self, t: &ChromeTheme) -> Option<Div> {
        let n = secure_storage_notice(self.keystore, std::env::consts::OS)?;
        let text = |s: &'static str, colour| {
            div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(colour)).child(s)
        };
        // One line; what it means and what to do are on its ⓘ (#612).
        let tip = match n.action {
            "" => SharedString::from(n.summary),
            action => format!("{} {action}", n.summary).into(),
        };
        let body = div()
            .flex()
            .items_center()
            .px(px(14.0))
            .py(px(10.0))
            .child(text(n.line, t.text))
            .child(info_tip("set-keystore-info", tip));
        Some(
            card(vec![body.into_any_element()], t)
                .debug_selector(|| "set-keystore-bar".into())
                .border_color(hsla(t.warning))
                .mb(px(18.0)),
        )
    }

    fn render_sync(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let missing =
            self.workspace.upgrade().map(|w| w.read(cx).saved.missing.clone()).unwrap_or_default();
        div().children(super::settings_sync::sync_section(t, &missing, cx))
    }

    /// Updates & help: the version and the updater, the release notes, the tour, a bug report.
    fn render_help(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let report = Button::new("set-bug-report", "Open Discord")
            .size(Size::Compact)
            .variant(ButtonVariant::Primary)
            .on_press(|_, _, cx| cx.open_url(COMMUNITY_DISCORD_URL));
        let replay = Button::new("set-tour-replay", "Replay")
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .on_press(cx.listener(|this, _, _, cx| this.leave(SettingsEvent::ReplayTour, cx)));
        let show = Button::new("set-whats-new", "Show")
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .on_press(cx.listener(|this, _, _, cx| this.leave(SettingsEvent::WhatsNew, cx)));
        let mut help = Vec::new();
        // No notes bundled: no button that shows nothing.
        if !manifold_core::onboarding::CHANGELOG.is_empty() {
            help.push(irow("set-whats-new", show, t));
        }
        help.push(irow("set-tour-replay", replay, t));
        help.push(irow("set-bug-report", report, t));
        // #776: in the system's own viewer; no file beside the app, no button that shows nothing.
        if let Some(file) = notices_file() {
            let open = Button::new("set-notices", "Open")
                .size(Size::Compact)
                .variant(ButtonVariant::Ghost)
                .on_press(move |_, _, cx| cx.open_with_system(&file));
            help.push(irow("set-notices", open, t));
        }
        div()
            .child(eyebrow("Updates", true, t))
            .child(card(self.updates_rows(t, cx), t))
            .child(eyebrow("Help", false, t))
            .child(card(help, t))
    }
}

/// The third-party notices' file (#776).
const NOTICES: &str = "THIRD-PARTY-NOTICES.txt";

/// The third-party notices as the installer, the dmg or a Linux package put them beside the app;
/// in a debug build the repository's, so a build from the source has them too. Looked up once: the
/// Help page and the Settings search ask on every draw.
fn notices_file() -> Option<std::path::PathBuf> {
    use std::path::{Path, PathBuf};
    static FILE: std::sync::LazyLock<Option<PathBuf>> = std::sync::LazyLock::new(|| {
        let exe = std::env::current_exe().ok()?;
        let source = || {
            let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(NOTICES);
            (cfg!(debug_assertions) && file.is_file()).then_some(file)
        };
        notices_beside(&exe).or_else(source)
    });
    FILE.clone()
}

/// Where a package puts the notices, from the app's own path `exe`: beside it (Windows), in the
/// bundle's Resources (macOS), in the package's doc folder (Linux: `/usr/share/doc`, the AppImage's
/// `usr/share/doc`).
fn notices_beside(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    let dir = exe.parent()?;
    ["", "../Resources", "../share/doc/manifold-native"]
        .into_iter()
        .map(|sub| dir.join(sub).join(NOTICES))
        .find(|file| file.is_file())
}

impl SettingsPanel {
    /// Updates & help's Updates (#34): the running version, the updater's line, and its one button:
    /// "Restart & install" once an update is staged, else "Check now" where anything checks.
    fn updates_rows(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = crate::updates::status(cx);
        let value = |text: String| {
            div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child(text)
        };
        let button = if s.phase == Phase::Downloaded {
            let restart = Button::new("set-update-restart", "Restart & install")
                .size(Size::Compact)
                .variant(ButtonVariant::Primary)
                .on_press(
                    cx.listener(|this, _, _, cx| this.leave(SettingsEvent::RestartToUpdate, cx)),
                );
            Some(restart)
        } else {
            let check = Button::new("set-update-check", "Check now")
                .size(Size::Compact)
                .variant(ButtonVariant::Ghost)
                .on_press(|_, _, cx| crate::updates::check_now(cx));
            s.unavailable.is_none().then_some(check)
        };
        let line = div().flex().items_center().gap(px(8.0)).child(value(s.line())).children(button);
        vec![irow("set-version", value(s.current_version.clone()), t), irow("set-update", line, t)]
    }
}

impl SettingsPanel {
    /// The categories down the left.
    fn render_nav(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        // It scrolls: thirteen pages do not fit a short window.
        let mut nav = div()
            .id("settings-nav")
            .overflow_y_scroll()
            .relative()
            .child(super::onboarding::probe(&self.nav_spot))
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(1.0))
            .w(px(192.0))
            .py(px(10.0))
            .px(px(8.0))
            .bg(hsla(t.bg))
            .border_r_1()
            .border_color(hsla(t.border));
        let search = div()
            .key_context(SEARCH_CONTEXT)
            .on_action(cx.listener(|this, _: &ClearSearch, _, cx| {
                if this.search.read(cx).text(cx).is_empty() {
                    cx.propagate();
                } else {
                    this.search.update(cx, |f, cx| f.set_text("", cx));
                }
            }))
            .mb(px(8.0))
            .child(self.search.clone());
        nav = nav.child(search);
        let query = self.search.read(cx).text(cx).to_string();
        if !query.trim().is_empty() {
            return nav.children(self.render_hits(&query, t, cx));
        }
        let mut group = "";
        for cat in Self::cats(cx) {
            if cat.group() != group {
                let top = if group.is_empty() { 2.0 } else { 10.0 };
                group = cat.group();
                nav = nav.child(
                    div()
                        .px(px(10.0))
                        .pt(px(top))
                        .pb(px(3.0))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(t.text_faint))
                        .child(group.to_uppercase()),
                );
            }
            nav = nav.child(self.nav_item(cat, t, cx));
        }
        nav
    }

    /// What the search finds, in the nav: each result's label over its page and section; a
    /// click goes there.
    fn render_hits(&self, query: &str, t: &ChromeTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let found = hits(query, cx);
        if found.is_empty() {
            let none = div()
                .px(px(10.0))
                .py(px(6.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child("No results");
            return vec![none.into_any_element()];
        }
        found
            .into_iter()
            .enumerate()
            .map(|(i, hit)| {
                let (label, place) = (hit.label, hit.place.clone());
                let item = div()
                    .id(("set-hit", i))
                    .debug_selector(move || format!("set-hit-{i}"))
                    .flex()
                    .flex_col()
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(manifold_ui::rpx(6.0))
                    .cursor_pointer()
                    .on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| this.go(hit.clone(), cx)),
                    )
                    .child(div().text_size(px(tokens::UI_FONT_SM)).child(label))
                    .child(
                        div()
                            .text_size(px(tokens::UI_FONT_XS))
                            .text_color(hsla(t.text_faint))
                            .child(place),
                    );
                let look = HoverLook::bg(Rgba::hexa(0, 0.0), t.hover).fg(t.text_dim, t.text);
                hovering(("set-hit-look", i), item, look).into_any_element()
            })
            .collect()
    }

    /// The title and the ×.
    fn render_header(t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let close = div()
            .id("settings-close")
            .debug_selector(|| "settings-close".into())
            .size(px(26.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(manifold_ui::rpx(6.0))
            .cursor_pointer()
            .text_size(px(14.0))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)))
            .child("\u{2715}");
        let close = hovering(
            "settings-close",
            close,
            HoverLook::bg(Rgba::hexa(0, 0.0), t.hover).fg(t.text_faint, t.text),
        );
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .h(px(HEAD_H))
            .px(px(18.0))
            .border_b_1()
            .border_color(hsla(t.border_soft()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icons::mark(icons::Mark::Title, t))
                    .child("Settings"),
            )
            .child(close)
    }

    /// The picked page in its scroll area.
    fn render_content(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let body = match self.cat {
            Cat::Terminal => self.render_terminal(t, cx),
            Cat::Appearance => self.render_appearance(t, cx),
            Cat::Keys => self.render_keys(t, cx),
            Cat::Claude => self.render_claude(t, cx),
            Cat::Pulse => self.render_pulse(t, cx),
            Cat::Tools => self.render_tools(t, cx),
            Cat::Library => div().children(self.library.clone()),
            Cat::Mods => mods::page(t, cx),
            Cat::Ssh => self.render_ssh(t, cx),
            Cat::Forwards => ssh::forwards_page(t, cx).children(self.forwards.clone()),
            Cat::Discord => self.render_discord(t, cx),
            Cat::Account => self.manifold_account(t, cx).children(self.account_page.clone()),
            Cat::Sync => self.render_sync(t, cx),
            Cat::Help => self.render_help(t, cx),
            Cat::Admin => div().children(self.admin.clone()),
        };
        let head = div()
            .mb(px(14.0))
            .mx(px(2.0))
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.cat.label()),
            )
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .child(self.cat.description()),
            );
        // Each page fades in when it is picked (`.settings-cat`). Port forwards' list and editor
        // take the whole width.
        let body = motion::fade_in(
            div()
                .when(self.cat != Cat::Forwards, |d| d.max_w(px(600.0)))
                .child(head)
                .children(self.keystore_bar(t))
                .child(body),
            ("settings-cat", self.cat as usize),
            cx,
        );
        div().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(
            ScrollArea::new("settings-content", &self.scroll)
                .child(div().px(px(24.0)).pt(px(20.0)).pb(px(28.0)).child(body)),
        )
    }

    /// The card's keys and actions, and the press that ends a recording.
    fn with_keys(&self, card: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        card
            // While a row records, every key is the chord's: Esc and Ctrl+, too.
            .when(self.recording.is_none(), |d| d.key_context(CONTEXT))
            .when(self.recording.is_some(), |d| d.capture_key_down(cx.listener(Self::record_key)))
            // A press anywhere ends a recording; one on a shortcut starts that row's on release.
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                if this.recording.take().is_some() {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &Close, _, cx| this.close(cx)))
            .on_action(cx.listener(|this, _: &AddSshProfile, window, cx| {
                this.show_cat(Cat::Ssh, cx);
                ssh::open_profile(None, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &AddSshGroup, window, cx| {
                this.show_cat(Cat::Ssh, cx);
                ssh::open_group(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &AddMcpServer, window, cx| {
                if Self::cats(cx).contains(&Cat::Library) {
                    this.show_cat(Cat::Library, cx);
                    mcp::ask_custom(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RemoveManifoldTools, window, cx| {
                if Self::cats(cx).contains(&Cat::Library) {
                    this.show_cat(Cat::Library, cx);
                    mcp::ask_remove_manifold(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ImportMcpServers, window, cx| {
                if Self::cats(cx).contains(&Cat::Library) {
                    this.show_cat(Cat::Library, cx);
                    mcp::ask_import(window, cx);
                }
            }))
            .on_action(cx.listener(|this, e: &EditMcpServer, window, cx| {
                if Self::cats(cx).contains(&Cat::Library) {
                    this.show_cat(Cat::Library, cx);
                    mcp::ask_edit_by_id(&e.id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, e: &InstallMcpServer, window, cx| {
                if Self::cats(cx).contains(&Cat::Library) {
                    this.show_cat(Cat::Library, cx);
                    mcp::ask_install_by_id(&e.id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenLibrarySkills, _, cx| {
                this.show_library(mcp::Part::Skills, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenLibraryPlugins, _, cx| {
                this.show_library(mcp::Part::Plugins, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenGalleryThemes, _, cx| {
                if Flags::this_build().gallery {
                    this.show_library(mcp::Part::Themes, cx);
                }
            }))
            .on_action(cx.listener(|this, e: &InstallLibraryItem, window, cx| {
                let (kind, part) = match e.kind.as_str() {
                    "plugin" => (Kind::Plugin, mcp::Part::Plugins),
                    _ => (Kind::Skill, mcp::Part::Skills),
                };
                if this.show_library(part, cx) {
                    mcp::items::ask_install_by_id(kind, &e.id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NextPage, _, cx| {
                let cats = Self::cats(cx);
                let at = cats.iter().position(|c| *c == this.cat).unwrap_or(0);
                this.show_cat(cats[(at + 1) % cats.len()], cx);
            }))
            .on_action(cx.listener(|this, e: &RecordKey, _, cx| {
                if let Some(action) = KeyAction::from_id(&e.id) {
                    this.show_cat(Cat::Keys, cx);
                    this.recording = Some(action);
                }
            }))
    }
}

impl Render for SettingsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let view = window.viewport_size();
        if let Some(id) = self.reveal.take() {
            // Its bounds are the frame's being drawn now: read them once it is drawn.
            cx.defer_in(window, move |this, window, cx| this.reveal_row(id, window, cx));
        }
        let nav = self.render_nav(&t, cx);
        let header = Self::render_header(&t, cx);
        let content = self.render_content(&t, cx);
        let height = 820f32.min(f32::from(view.height) - 88.0).max(0.0);
        let card = div()
            .id("settings")
            .track_focus(&self.focus)
            .map(|d| self.with_keys(d, cx))
            // A press inside stays inside: only one beside the card closes it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .w(px(880.0))
            .max_w(view.width - px(32.0))
            .h(px(height))
            .overflow_hidden()
            .bg(hsla(t.ground))
            .border_1()
            .border_color(hsla(t.border_active))
            .rounded(manifold_ui::rpx(tokens::RADIUS_LG))
            .shadow(vec![shadow(tokens::SHADOW_MODAL)])
            .font_family(ui_font())
            .line_height(relative(tokens::LINE_HEIGHT))
            .text_color(hsla(t.text))
            .child(header)
            .child(div().flex_1().min_h(px(0.0)).flex().flex_row().child(nav).child(content));
        // The card drops in (`settings-in`) over a backdrop that fades in (`#settings`).
        let card = motion::card_in(
            card,
            "settings-card-in",
            tokens::DIALOG_IN_MS,
            Side::Above,
            Curve::EASE_OUT,
            cx,
        );
        let backdrop = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(CARD_TOP))
            .px(px(16.0))
            .bg(hsla(Rgba::hexa(0x000000, 0.5)))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| this.close(cx)),
            )
            .child(card);
        motion::fade_in(backdrop, "settings-in", cx)
    }
}

/// A short, stable number for an element id from an account id.
fn hash(id: &str) -> usize {
    id.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(usize::from(b)))
}

/// What a nav row says on its right: Sync's last sync time, or a dot when it needs a look; a dot
/// on Updates & help while an update waits.
fn nav_mark(cat: Cat, t: &ChromeTheme, cx: &App) -> Option<AnyElement> {
    let dot = |colour| div().size(px(6.0)).rounded_full().bg(hsla(colour)).into_any_element();
    match cat {
        Cat::Sync if crate::account::state(cx).status != AuthStatus::LoggedOut => {
            match crate::sync::shown(cx)? {
                SyncShown::Synced(Some(at)) => Some(
                    div()
                        .text_size(px(10.5))
                        .text_color(hsla(t.text_faint))
                        .child(crate::account::clock_label(at))
                        .into_any_element(),
                ),
                SyncShown::Locked | SyncShown::Conflict | SyncShown::Error => Some(dot(t.warning)),
                _ => None,
            }
        }
        Cat::Help => (crate::updates::status(cx).phase == Phase::Downloaded).then(|| dot(t.accent)),
        _ => None,
    }
}

/// Ends `workspace`'s trial of a gallery theme (#942) once the update under way is done.
pub(super) fn end_trial_soon(workspace: &WeakEntity<Workspace>, cx: &mut App) {
    let workspace = workspace.clone();
    cx.defer(move |cx| {
        let _ = workspace.update(cx, |ws, cx| ws.end_trial(cx));
    });
}

/// A category's heading (`.st-eyebrow`); the ones after a card stand 26 px under it.
pub(super) fn eyebrow(title: &str, first: bool, t: &ChromeTheme) -> Div {
    div()
        .when(!first, |d| d.mt(px(26.0)))
        .mb(px(8.0))
        .mx(px(2.0))
        .text_size(px(tokens::UI_FONT_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.text_faint))
        .child(title.to_uppercase())
}

/// Rows with a line between each two (`.st-card`).
pub(super) fn card(rows: Vec<AnyElement>, t: &ChromeTheme) -> Div {
    let card = div()
        .flex()
        .flex_col()
        .bg(hsla(t.bg))
        .border_1()
        .border_color(hsla(t.border))
        .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
        .overflow_hidden();
    rows.into_iter().enumerate().fold(card, |card, (i, row)| {
        card.child(div().when(i > 0, |d| d.border_t_1().border_color(hsla(t.border))).child(row))
    })
}

/// A label, its description and its ⓘ (`.st-info`).
fn label_block(
    label: &'static str,
    desc: Option<&'static str>,
    info: Option<(&'static str, &'static str)>,
    t: &ChromeTheme,
) -> Div {
    // A click on the ⓘ is for its tip, not for a row that toggles on a click (#610).
    let tip = info.map(|(id, text)| {
        let stop = |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| cx.stop_propagation();
        // A name of its own: rows like Run on open index their chips by the row's id.
        let info = div().id(SharedString::from(format!("{id}-info")));
        let info = info.debug_selector(move || format!("{id}-info"));
        info.on_click(stop).child(info_tip(id, text))
    });
    let title = div().text_size(px(tokens::UI_FONT_MD)).text_color(hsla(t.text)).child(label);
    // Without a line under it, the ⓘ sits beside the label, not alone on a line of its own. It
    // keeps its own 6 px from the text.
    let Some(desc) = desc else {
        return div().min_w(px(0.0)).flex().items_center().child(title).children(tip);
    };
    // Too narrow for it beside the control, the line ends in "…" and shows whole on hover
    // (#960); the ⓘ stays after it.
    let line = div()
        .min_w(px(0.0))
        .debug_selector(move || format!("desc-{label}"))
        .child(manifold_ui::cut_text(SharedString::from(format!("desc:{desc}")), desc));
    div().min_w(px(0.0)).flex().flex_col().child(title).child(
        div()
            .mt(px(2.0))
            .min_w(px(0.0))
            .flex()
            .items_center()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .child(line)
            .children(tip.map(|tip| tip.flex_none())),
    )
}

/// One command an agent ran over `ssh_run` (#555): its pane and the server, the whole command,
/// a line each, wrapped and never cut, and what came of it, when.
fn ssh_ran_row(ran: &super::agent_asks::SshLogEntry, now_ms: u64, t: &ChromeTheme) -> AnyElement {
    let lines = ran.command.lines().enumerate().map(|(n, line)| {
        div()
            .debug_selector(move || format!("ssh-ran-line-{n}"))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .child(line.replace('\t', "    "))
    });
    let when = manifold_core::home::age(ran.at_ms, now_ms).unwrap_or_default();
    let who = format!("{} \u{2192} {}", ran.pane, ran.server);
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(24.0))
        .px(px(14.0))
        .py(px(12.0))
        .child(
            div()
                .min_w(px(0.0))
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().text_size(px(tokens::UI_FONT_MD)).text_color(hsla(t.text)).child(who))
                .children(lines),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child(format!("{} \u{b7} {when}", ran.status)),
        )
        .into_any_element()
}

/// `label` on the left, `ctrl` on the right (`.st-row`).
pub(super) fn row(
    label: &'static str,
    desc: Option<&'static str>,
    info: Option<(&'static str, &'static str)>,
    ctrl: impl IntoElement,
    t: &ChromeTheme,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(24.0))
        .px(px(14.0))
        .py(px(12.0))
        .child(label_block(label, desc, info, t))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.0))
                .debug_selector(move || format!("ctrl-{label}"))
                .child(ctrl),
        )
        .into_any_element()
}

/// Run on open set to `command` in `area` and the config, confirmed as typed here (#500).
fn save_start_command(area: &Entity<TextArea>, command: &str, cx: &mut App) {
    area.update(cx, |area, cx| area.set_text(command, cx));
    set_setting(cx, "startCommand", json!(command));
    crate::config::confirm_commands(cx, [command]);
}

/// Terminal's Clipboard: auto-copy, and the question before a multi-line paste.
fn clipboard_rows(cx: &App) -> Vec<AnyElement> {
    vec![
        icheck("set-autocopy", setting(cx, "autoCopyPaste", true), |on, _, cx| {
            set_setting(cx, "autoCopyPaste", json!(on))
        })
        .into_any_element(),
        icheck("set-warn-multiline", setting(cx, "warnMultilinePaste", true), |on, _, cx| {
            set_setting(cx, "warnMultilinePaste", json!(on))
        })
        .into_any_element(),
    ]
}

/// An on/off row: title, under-line and ⓘ left, the switch right (#580).
pub(super) fn check(
    id: &'static str,
    on: bool,
    title: &'static str,
    sub: Option<&'static str>,
    info: Option<&'static str>,
    toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> SwitchRow {
    SwitchRow { id, on, title, sub, info, indent: false, disabled: false, toggle: Rc::new(toggle) }
}

/// An indexed on/off row (#581): `check` with the index's words.
pub(super) fn icheck(
    id: &'static str,
    on: bool,
    toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> SwitchRow {
    let r = row_of(id);
    check(id, on, r.label, r.desc, r.tip, toggle)
}

/// `el` as it looks under a switch that is off (#1188): dimmed, as a row `under` one is.
fn off_while(on: bool, el: impl IntoElement) -> Div {
    div().child(el).when(!on, |d| d.opacity(0.5))
}

/// An indexed row (#581): `row` with the index's words, at its spot. Its ⓘ takes the row's id.
pub(super) fn irow(id: &'static str, ctrl: impl IntoElement, t: &ChromeTheme) -> AnyElement {
    let r = row_of(id);
    spot(id, row(r.label, r.desc, r.tip.map(|tip| (id, tip)), ctrl, t))
}

/// Where each Settings row was drawn last, and the row a search just went to (#581).
#[derive(Default)]
struct Spots {
    at: RefCell<HashMap<&'static str, Bounds<Pixels>>>,
    lit: Cell<Option<&'static str>>,
}

impl gpui::Global for Spots {}

/// Row `id`: where it is drawn goes to [`Spots`] (a search scrolls there), and it is tinted
/// while a search just went to it.
pub(super) fn spot(id: &'static str, el: impl IntoElement) -> AnyElement {
    let probe = gpui::canvas(
        move |bounds, _, cx| {
            if let Some(spots) = cx.try_global::<Spots>() {
                spots.at.borrow_mut().insert(id, bounds);
            }
        },
        move |bounds, _, window, cx| {
            if cx.try_global::<Spots>().is_some_and(|s| s.lit.get() == Some(id)) {
                let tint = chrome(cx).accent.with_alpha(0.14);
                window.paint_quad(gpui::fill(bounds, hsla(tint)));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    div()
        .relative()
        .debug_selector(move || format!("row-{id}"))
        .child(el)
        .child(probe)
        .into_any_element()
}

/// Whether indexed row `id` is on its page now: some show only signed in or out, under a flag,
/// or with release notes bundled. Search lists only what is there.
fn row_shown(id: &str, cx: &App) -> bool {
    let signed_in = crate::account::state(cx).status != AuthStatus::LoggedOut;
    match id {
        "set-account-confirm" => address_unconfirmed(&crate::account::state(cx)),
        "set-account-signedout" => !signed_in,
        "set-account-username-change"
        | "set-account-methods"
        | "set-account-devices"
        | "set-account-leaderboard"
        | "set-totp"
        | "set-account-logout"
        | "set-account-delete" => signed_in,
        "set-keep-terminals" | "set-end-terminals" => crate::holders::of(cx).is_some(),
        "set-whats-new" => !manifold_core::onboarding::CHANGELOG.is_empty(),
        "set-notices" => notices_file().is_some(),
        "set-account-premium" => crate::account::state(cx).premium.is_some(),
        "set-tools-acp" => Flags::this_build().acp_pane,
        "set-cat" | "set-cat-sound" => Flags::this_build().title_bar_cat,
        "set-customise" => Flags::this_build().customise,
        id if id.starts_with("set-sync-") => super::settings_sync::row_shown(id, cx),
        _ => true,
    }
}

/// A search result (#581): the page, the row (none for the page itself), its label and where it
/// sits.
#[derive(Clone, Debug, PartialEq)]
struct Hit {
    cat: Cat,
    row: Option<&'static str>,
    label: &'static str,
    place: String,
}

/// What `query` finds among the pages listed now: pages by name and line, then rows by label,
/// line and ⓘ, then shortcuts by name.
fn hits(query: &str, cx: &App) -> Vec<Hit> {
    let cats = SettingsPanel::cats(cx);
    let listed = |page: &str| cats.iter().copied().find(|c| c.label() == page);
    let mut hits: Vec<Hit> = cats
        .iter()
        .filter(|c| index::matches(query, &[c.label(), c.description()]))
        .map(|&cat| Hit { cat, row: None, label: cat.label(), place: cat.group().into() })
        .collect();
    for r in index::search(query) {
        let Some(cat) = listed(r.page).filter(|_| row_shown(r.id, cx)) else { continue };
        let place = match r.section {
            "" => r.page.to_owned(),
            section => format!("{} \u{b7} {section}", r.page),
        };
        hits.push(Hit { cat, row: Some(r.id), label: r.label, place });
    }
    if cats.contains(&Cat::Keys) {
        let keys = actions_for(MAC, crate::global_key::SUPPORTED)
            .filter(|d| index::matches(query, &[d.name]));
        hits.extend(keys.map(|d| Hit {
            cat: Cat::Keys,
            row: Some(d.id),
            label: d.name,
            place: format!(
                "Keyboard \u{b7} {}",
                if d.group == Group::App { "App" } else { "Panes" }
            ),
        }));
    }
    hits
}

type Toggle = Rc<dyn Fn(bool, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub(super) struct SwitchRow {
    id: &'static str,
    on: bool,
    title: &'static str,
    sub: Option<&'static str>,
    info: Option<&'static str>,
    indent: bool,
    disabled: bool,
    toggle: Toggle,
}

impl SwitchRow {
    /// A row that depends on the switch above it: indented under it, off-limits while it is off.
    pub(super) fn under(mut self, parent_on: bool) -> Self {
        self.indent = true;
        self.disabled |= !parent_on;
        self
    }

    pub(super) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled |= disabled;
        self
    }
}

impl RenderOnce for SwitchRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = *chrome(cx);
        let (toggle, by_label, on) = (self.toggle.clone(), self.toggle, self.on);
        // The switch's id differs from the ⓘ's, which takes the row's own.
        let switch = manifold_ui::Switch::new((self.id, 0usize), self.on)
            .disabled(self.disabled)
            .on_toggle(move |on, window, cx| toggle(*on, window, cx));
        let id = self.id;
        let info = self.info.map(|text| (id, text));
        // A click on the words toggles too, as the checkbox's whole row did (#610).
        let label = div()
            .id(SharedString::from(format!("{id}-label")))
            .debug_selector(move || format!("{id}-label"))
            .min_w(px(0.0))
            .when(!self.disabled, |d| {
                d.cursor_pointer().on_click(move |_, window, cx| by_label(!on, window, cx))
            })
            .child(label_block(self.title, self.sub, info, &t));
        // `row`'s layout; only the text dims here, the switch greys itself out.
        let row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(24.0))
            .px(px(14.0))
            .py(px(12.0))
            .when(self.indent, |d| d.pl(px(38.0)))
            .child(label.when(self.disabled, |d| d.opacity(0.5)))
            .child(div().debug_selector(move || id.into()).child(switch));
        spot(id, row)
    }
}

/// Whether every agent tool this build offers with Ask and Allow asks, and whether every one All
/// tools' Allow reaches is allowed (#621): Ask and Allow on top, neither lit while they differ.
/// What only its own Allow lets through counts for Ask, which sets it too, not for Allow, which
/// leaves it (#641).
fn every_tool(settings: Option<&Value>) -> [bool; 2] {
    let offered =
        |tools: &'static [&'static str]| tools.iter().copied().filter(|tool| tool_listed(tool));
    let on = |tool: &str| agent_tools::allowed(settings, tool);
    let none = offered(&agent_tools::ALLOWABLE)
        .chain(offered(&agent_tools::ALLOW_ALONE))
        .all(|tool| !on(tool));
    [none, offered(&agent_tools::ALLOWABLE).all(on)]
}

/// Every agent tool asks, or is allowed (#621): what was set for one on its own goes. Allow leaves
/// a tool's sealed Allow as it is (#641, #663).
fn allow_every_tool(cx: &mut App, allow: bool) {
    set_setting(cx, agent_tools::ALLOW_ALL, json!(allow));
    let own = setting_value(cx, agent_tools::ALLOWED).and_then(Value::as_object);
    let mut own = own.cloned().unwrap_or_default();
    own.retain(|_, sealed| allow && sealed.is_string());
    set_setting(cx, agent_tools::ALLOWED, Value::Object(own));
}

/// Agent tool `tool` asks, or is allowed, on its own (#621).
fn allow_tool(cx: &mut App, tool: &str, allow: bool) {
    set_own(cx, tool, allow.into());
}

/// Agent tool `tool`'s own setting: `false` asks, `true` (or a seal, #641) allows.
fn set_own(cx: &mut App, tool: &str, value: Value) {
    let own = setting_value(cx, agent_tools::ALLOWED).and_then(Value::as_object);
    let mut own = own.cloned().unwrap_or_default();
    own.insert(tool.into(), value);
    set_setting(cx, agent_tools::ALLOWED, Value::Object(own));
}

/// Tool `tool`'s own Allow sealed with this device's keystore (#641), as Settings' confirm stores
/// it. None without a keystore.
pub(super) fn seal_allow(tool: &str, cx: &App) -> Option<String> {
    seal(&agent_tools::allow_seal(tool), cx)
}

/// `plain` sealed with this device's keystore, for the config; None without one.
fn seal(plain: &str, cx: &App) -> Option<String> {
    keystore(true, cx)?.encrypt_string(plain).ok()
}

/// Whether `sealed` opens to `plain` with this device's key.
fn opens_to(sealed: &str, plain: &str, cx: &App) -> bool {
    let opened = keystore(false, cx).and_then(|k| k.decrypt_string(sealed).ok());
    opened.is_some_and(|opened| opened.as_str() == plain)
}

/// Whether tool `tool`'s own Allow is the one Settings' confirm gave on this device (#641): it
/// opens with this data folder's key. What an agent wrote into the config opens to nothing (#510).
/// shortcut: a seal read while it held and written back after the user chose Ask counts again;
/// nothing on disk can tell, only a grant kept in memory could (which a restart would drop).
pub(super) fn allow_sealed(tool: &str, cx: &App) -> bool {
    let own = setting_value(cx, agent_tools::ALLOWED).and_then(|m| m.get(tool)?.as_str());
    own.is_some_and(|sealed| opens_to(sealed, &agent_tools::allow_seal(tool), cx))
}

/// Whether an agent's card may log in to every one of `servers` (SSH profile id, how it connects:
/// `ssh::connection_of`) without a click: the user agreed to each, as it connects now, on a card
/// of this device (#663). An agent that edits a profile in the config gets a card again.
pub(super) fn servers_trusted(servers: &[(String, Value)], cx: &App) -> bool {
    let trusted = setting_value(cx, agent_tools::SERVERS);
    servers.iter().all(|(id, connection)| {
        let sealed = trusted.and_then(|m| m.get(id)?.as_str());
        sealed.is_some_and(|s| opens_to(s, &agent_tools::server_seal(id, connection), cx))
    })
}

/// `servers`, agreed to on an agent's card, kept sealed for [`servers_trusted`] (#663).
pub(super) fn trust_servers(servers: &[(String, Value)], cx: &mut App) {
    let new: Vec<_> =
        servers.iter().filter(|s| !servers_trusted(std::slice::from_ref(*s), cx)).collect();
    if new.is_empty() {
        return;
    }
    let trusted = setting_value(cx, agent_tools::SERVERS).and_then(Value::as_object);
    let mut trusted = trusted.cloned().unwrap_or_default();
    for (id, connection) in new {
        let Some(sealed) = seal(&agent_tools::server_seal(id, connection), cx) else { return };
        trusted.insert(id.clone(), sealed.into());
    }
    set_setting(cx, agent_tools::SERVERS, Value::Object(trusted));
}

/// Whether agent tool `tool` has a row here: a tool of this build, and `window_picture` only
/// where the build draws a picture (#1025): no shipped build does yet (#1089), so none shows an
/// Allow for what answers "No picture" either way.
fn tool_listed(tool: &str) -> bool {
    let draws = tool != agent_tools::WINDOW_PICTURE || crate::window_picture::BUILT;
    agent_tools::is_tool(tool) && draws
}

/// Whether agent tool `tool`'s row has Ask and Allow (#621, #641): it can act without a card.
fn has_choice(tool: &str) -> bool {
    agent_tools::ALLOWABLE.contains(&tool) || agent_tools::ALLOW_ALONE.contains(&tool)
}

/// What an agent then does without a card, for a tool only its own Allow lets through (#641) or
/// whose SSH calls it does (#663): the confirm's title and text.
fn allow_warning(tool: &str) -> Option<(&'static str, &'static str)> {
    Some(match tool {
        agent_tools::RUN_IN_PANE => (
            "Run commands without asking?",
            "An agent's commands start at once in a new pane beside it, on your SSH servers too \
             (logged in with what Manifold keeps): each once you allowed it on a card, until its \
             settings change.",
        ),
        agent_tools::OPEN_WORKSPACE => (
            "Open workspaces without asking?",
            "An agent can open any of your saved workspaces at once, with their SSH panes \
             (logged in with what Manifold keeps): each server once you allowed it on a card, \
             until its settings change.",
        ),
        agent_tools::CREATE_WORKSPACE => (
            "Create workspaces without asking?",
            "An agent's workspace is created at once and its panes' commands run, on your SSH \
             servers too (logged in with what Manifold keeps, each once you allowed it on a \
             card); it syncs to your other devices.",
        ),
        agent_tools::CLOSE_TAB => (
            "Close tabs without asking?",
            "An agent can close any tab or workspace at once, with everything running in it, \
             also what it did not start.",
        ),
        agent_tools::START_FORWARD => (
            "Switch on port forwards without asking?",
            "An agent can switch on any of your port forwards at once: it logs in over SSH with \
             what Manifold keeps, to a server you allowed on a card before.",
        ),
        agent_tools::SWITCH_FOLDER => (
            "Move workspaces without asking?",
            "An agent can move its workspace to another folder at once: new panes and its start \
             commands run there from then on.",
        ),
        agent_tools::WINDOW_PICTURE => (
            "Show the window without asking?",
            "An agent gets a picture of this window at once, with all it shows then: every \
             pane's output, what you type there, and what is open in Settings.",
        ),
        _ => return None,
    })
}

/// A press on agent tool `tool`'s Ask or Allow. Allow for one only its own Allow lets through
/// asks first, and only the confirm's Allow switches it, sealed (#641); for one whose SSH calls
/// only it does too, and without a keystore it is the plain Allow, which they ignore (#663).
fn pick_tool(tool: &'static str, allow: bool, window: &mut Window, cx: &mut App) {
    let Some((title, body)) = allow_warning(tool).filter(|_| allow) else {
        return allow_tool(cx, tool, allow);
    };
    // Given already: nothing to ask. A plain `true` would drop its seal.
    if allow_sealed(tool, cx) {
        return;
    }
    let body = format!("{body} {}", agent_tools::STORED_NOTE);
    manifold_ui::confirm(window, cx, title, body, "Allow", "Cancel", move |ok, window, cx| {
        if !ok {
            return;
        }
        match seal_allow(tool, cx) {
            Some(sealed) => set_own(cx, tool, sealed.into()),
            None if agent_tools::SSH_ON_SEAL.contains(&tool) => {
                allow_tool(cx, tool, true);
                toast_refused(window, cx, "SSH still asks: no OS keystore");
            }
            None => toast_refused(window, cx, "Not allowed: no OS keystore"),
        }
    });
}

/// Settings' segmented controls ([`manifold_ui::segmented`]); a press picks that index.
fn seg(
    id: &'static str,
    options: &[(&'static str, bool)],
    t: &ChromeTheme,
    pick: impl Fn(usize, &mut App) + 'static,
) -> manifold_ui::Segmented {
    manifold_ui::segmented(id, options, t, move |i, _, cx| pick(i, cx))
}

/// The font size's − value + (`.stepper`).
fn stepper(size: f64, t: &ChromeTheme) -> Div {
    let button = |id: &'static str, glyph: &'static str, delta: f64| {
        div()
            .id(id)
            .w(px(28.0))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_size(px(15.0))
            .text_color(hsla(t.text_dim))
            .hover(|s| s.bg(hsla(t.hover)).text_color(hsla(t.text)))
            .on_click(move |_, _, cx| {
                let next = clamp_font_size(size, delta);
                set_setting(cx, "fontSize", json!(next));
            })
            .child(glyph)
    };
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .h(px(tokens::CTL_H_SM))
                .bg(hsla(t.bg_active))
                .border_1()
                .border_color(hsla(t.border_active))
                .rounded(manifold_ui::rpx(tokens::CTL_RADIUS_SM))
                .overflow_hidden()
                .child(button("set-fontsize-dec", "\u{2212}", -1.0))
                .child(
                    div()
                        .w(px(44.0))
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_l_1()
                        .border_r_1()
                        .border_color(hsla(t.border_active))
                        .text_size(px(tokens::CTL_FONT_SM))
                        .child(format!("{size}")),
                )
                .child(button("set-fontsize-inc", "+", 1.0)),
        )
        .child(div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint)).child("px"))
}

/// One of `settings.pulse`'s switches. The first one also adds Pulse's hook to Claude Code, or
/// takes it out again (Electron's `pulse:set`); when that fails, the switch goes back and says so.
fn set_pulse(window: &mut Window, cx: &mut App, key: &str, on: bool) {
    save_pulse(cx, key, on);
    if key != "enabled" {
        return;
    }
    let Some(config) = config_of(cx) else { return };
    let hook = crate::pulse::set_hook(config, on, cx);
    let window = window.window_handle();
    cx.spawn(async move |cx| {
        let Err(failed) = hook.await else { return };
        cx.update(|cx| {
            if !failed.is_latest() {
                return;
            }
            save_pulse(cx, "enabled", failed.back_to);
            let _ = window.update(cx, |_, window, cx| {
                toast_refused(window, cx, "Pulse could not change Claude Code's settings")
            });
        });
    })
    .detach();
}

/// One of Agent status' sounds (#758): its own file (whole on hover) or Built-in, ✕ back to that,
/// Choose… and Play. Indented under Live status as the switch is, still while the sounds are
/// off.
fn sound_row(which: Sound, enabled: bool, t: &ChromeTheme, cx: &App) -> AnyElement {
    let id = match which {
        Sound::NeedsYou => "set-sound-needs",
        Sound::Done => "set-sound-done",
        // Not in `Sound::ALL`: never listed here.
        Sound::Meow => return div().into_any_element(),
    };
    let r = row_of(id);
    let own = setting_value(cx, sound::FILES_KEY).and_then(|f| f[which.id()].as_str());
    let name = manifold_ui::cut_text((id, 0usize), own.unwrap_or("Built-in").to_owned())
        .max_w(px(180.0))
        .text_ellipsis_start()
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(if own.is_some() { t.text } else { t.text_dim }));
    let clear = own.filter(|_| enabled).map(|_| {
        let x = div()
            .id((id, 1usize))
            .cursor_pointer()
            .text_color(hsla(t.text_faint))
            .on_click(move |_, _, cx| set_sound_file(cx, which, None))
            .child("\u{2715}");
        Tip::new((id, 2usize), "Back to built-in", x)
    });
    let choose = Button::new((id, 3usize), "Choose\u{2026}")
        .size(Size::Compact)
        .variant(ButtonVariant::Ghost)
        .disabled(!enabled)
        .on_press(move |_, window, cx| pick_sound(which, window, cx));
    let play = Button::new((id, 4usize), "Play")
        .size(Size::Compact)
        .disabled(!enabled)
        .on_press(move |_, _, cx| crate::sound::play(which, cx));
    let label = label_block(r.label, r.desc, r.tip.map(|tip| (id, tip)), t);
    let controls = div().flex_none().flex().items_center().gap(px(8.0)).child(name).children(clear);
    let row = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(24.0))
        .px(px(14.0))
        .py(px(12.0))
        .pl(px(38.0))
        .child(label.when(!enabled, |d| d.opacity(0.5)))
        .child(controls.child(choose).child(play));
    spot(id, row)
}

/// Choose… for `which` (#758): a WAV file on this device becomes its own, anything else is
/// refused with a toast.
fn pick_sound(which: Sound, window: &mut Window, cx: &mut App) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: None,
    });
    let window = window.window_handle();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = picked.await else { return };
        let Some(path) = paths.into_iter().next() else { return };
        // Checked before it is opened: a share is never read (`playable_path`).
        let wav = sound::playable_path(&path) && {
            let mut head = [0; 12];
            let read = std::fs::File::open(&path).and_then(|mut f| f.read_exact(&mut head));
            read.is_ok() && sound::is_wav(&head)
        };
        cx.update(|cx| {
            if wav {
                set_sound_file(cx, which, Some(path.to_string_lossy().into_owned()));
            } else {
                let _ = window.update(cx, |_, window, cx| {
                    toast_refused(window, cx, "Not a WAV file on this device")
                });
            }
        });
    })
    .detach();
}

/// `which`'s own file in `settings.soundFiles` (on this device only), or none: the built-in one.
fn set_sound_file(cx: &mut App, which: Sound, path: Option<String>) {
    let files = setting_value(cx, sound::FILES_KEY).and_then(Value::as_object);
    let mut files = files.cloned().unwrap_or_default();
    match path {
        Some(path) => files.insert(which.id().into(), json!(path)),
        None => files.remove(which.id()),
    };
    set_setting(cx, sound::FILES_KEY, Value::Object(files));
}

/// Agent status' in-app notices (#688): `place`, or Off for none. Electron's switch follows, so
/// both apps read Off the same.
fn set_notice_place(cx: &mut App, place: Option<NoticePlace>) {
    if let Some(place) = place {
        set_setting(cx, notice_place::KEY, json!(place.id()));
    }
    save_pulse(cx, notice_place::SWITCH, place.is_some());
}

fn save_pulse(cx: &mut App, key: &str, on: bool) {
    let mut pulse = setting_value(cx, "pulse").cloned().filter(Value::is_object);
    let pulse = pulse.get_or_insert_with(|| json!({}));
    pulse[key] = json!(on);
    let pulse = pulse.clone();
    set_setting(cx, "pulse", pulse);
}

/// What Copy plugins says when it is done.
fn copy_toast(result: &std::io::Result<CopyResult>, name: &str) -> String {
    match result {
        Err(e) => format!("Could not copy plugins: {e}"),
        Ok(CopyResult { copied: 0, skipped: 0 }) => "No system plugins found to copy".into(),
        Ok(CopyResult { copied: 0, .. }) => "All system plugins were already present".into(),
        Ok(CopyResult { copied, .. }) => {
            let what = if *copied == 1 { "plugin" } else { "plugins" };
            format!("Copied {copied} {what} into \u{201c}{name}\u{201d}")
        }
    }
}

/// A card's limit resets (#679) at the footer's end: a click opens Claude's usage page, where the
/// user uses one. The app never uses one itself: that cannot be undone.
fn resets_link(key: usize, resets: CardResets, t: &ChromeTheme) -> Tip {
    let link = div()
        .id(("set-account-resets", key))
        .debug_selector(|| "set-account-resets".into())
        .flex_none()
        .whitespace_nowrap()
        .cursor_pointer()
        .text_color(hsla(t.accent))
        .hover(|s| s.underline())
        .on_click(|_, _, cx| cx.open_url(USAGE_PAGE))
        .child(format!("{} \u{2197}", resets.label));
    Tip::new(("set-account-resets-tip", key), resets.tip, link).ml_auto().flex_none()
}

/// One limit of an account card (`.acct-limits`): label, bar, percent, reset time, in columns
/// that line up from row to row.
fn limit_row(bar: Bar, t: &ChromeTheme) -> AnyElement {
    let fill = match bar.level {
        Some(BarLevel::Danger) => t.danger,
        Some(BarLevel::Warn) => t.warning,
        _ => t.accent,
    };
    let pct = bar.pct.map_or_else(|| "\u{2014}".to_owned(), |p| format!("{p}%"));
    div()
        .flex()
        .items_center()
        .gap(px(12.0))
        .child(
            div()
                .flex_none()
                .min_w(px(96.0))
                .whitespace_nowrap()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child(bar.label),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(60.0))
                .h(px(6.0))
                .rounded(manifold_ui::rpx(3.0))
                .bg(hsla(t.bg_active))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .rounded(manifold_ui::rpx(3.0))
                        .bg(hsla(fill))
                        .w(relative(f32::from(bar.pct.unwrap_or(0)) / 100.0)),
                ),
        )
        .child(
            div()
                .flex_none()
                .w(px(34.0))
                .text_right()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(if bar.pct.is_some() { t.text } else { t.text_faint }))
                .child(pct),
        )
        .child(
            div()
                .flex_none()
                .min_w(px(120.0))
                .whitespace_nowrap()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(bar.note.unwrap_or_default()),
        )
        .into_any_element()
}

impl Workspace {
    /// Ctrl+,: the panel over the window on the page left last, or the keyboard back in it.
    pub(super) fn open_settings(
        &mut self,
        _: &OpenSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((panel, _)) = &self.open.settings {
            panel.update(cx, |panel, cx| window.focus(&panel.focus, cx));
            return;
        }
        // A page no longer listed (an admin no more, a flag off) opens as Terminal.
        let page = self
            .open
            .settings_page
            .filter(|page| SettingsPanel::cats(cx).contains(page))
            .unwrap_or(Cat::Terminal);
        let spot = self.onboarding.spots.settings_nav.clone();
        let workspace = cx.entity().downgrade();
        let forwards = self.open.forwards.clone();
        // Through `show_cat`, so the page's own setup runs (Admin loads, Discord polls).
        let panel = cx.new(|cx| {
            let mut panel = SettingsPanel::new(spot, workspace, window, cx);
            panel.forwards = forwards;
            panel.show_cat(page, cx);
            panel
        });
        let events = cx.subscribe_in(&panel, window, Self::settings_event);
        self.open.settings = Some((panel, events));
        cx.notify();
    }

    pub(super) fn open_account_settings(
        &mut self,
        _: &OpenAccountSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_on(Cat::Account, window, cx);
    }

    pub(super) fn open_sync_settings(
        &mut self,
        _: &OpenSyncSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_on(Cat::Sync, window, cx);
    }

    pub(super) fn open_mcp_library(
        &mut self,
        _: &OpenMcpLibrary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_on(Cat::Library, window, cx);
    }

    /// "MCP servers…" of saved workspace `id` (#631): which of the installed servers its agents
    /// get. Nothing without the library, or for a workspace that is gone.
    pub(super) fn ask_mcp_servers(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = config_of(cx).and_then(|c| manifold_core::workspaces::find(c, id));
        let name = name.and_then(|w| w.get("name")?.as_str().map(str::to_owned));
        if let Some(name) = name.filter(|_| Flags::this_build().mcp_library) {
            mcp::ask_workspace_servers(id.to_owned(), &name, window, cx);
        }
    }

    pub(super) fn workspace_mcp_servers(
        &mut self,
        e: &WorkspaceMcpServers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_mcp_servers(&e.id, window, cx);
    }

    pub(super) fn open_admin_settings(
        &mut self,
        _: &OpenAdminSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_on(Cat::Admin, window, cx);
    }

    /// Settings on `page`: a menu's link straight to a page ("Claude account settings"). A page no
    /// longer listed shows Terminal, the panel open or not (#612).
    pub(super) fn open_settings_on(
        &mut self,
        page: Cat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let listed = SettingsPanel::cats(cx).contains(&page);
        let page = if listed { page } else { Cat::Terminal };
        match &self.open.settings {
            Some((panel, _)) => panel.update(cx, |panel, cx| {
                // A search typed before would keep its results over the page (#610).
                panel.search.update(cx, |f, cx| f.set_text("", cx));
                panel.show_cat(page, cx);
                window.focus(&panel.focus, cx);
            }),
            None => {
                self.open.settings_page = Some(page);
                self.open_settings(&OpenSettings, window, cx);
            }
        }
    }

    fn settings_event(
        &mut self,
        panel: &Entity<SettingsPanel>,
        event: &SettingsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if panel.read(cx).has_focus(window, cx) {
            let back = panel.read(cx).focus_before().unwrap_or_else(|| self.focus.clone());
            window.focus(&back, cx);
        }
        self.open.settings_page = Some(panel.read(cx).cat);
        // What is typed there stays; one changed elsewhere meanwhile is read afresh on the page.
        self.open.forwards = panel.read(cx).forwards.clone();
        self.open.settings = None;
        // A menu it opened (History) goes with it (#1177).
        self.overlay.update(cx, |h, cx| h.close_menu(cx));
        self.end_trial(cx);
        cx.notify();
        match event {
            SettingsEvent::Closed => {}
            SettingsEvent::SignIn { id, name } => self.sign_in(id, name, window, cx),
            SettingsEvent::ReplayTour => {
                self.start_tour_action(&super::onboarding::StartTour, window, cx);
            }
            SettingsEvent::WhatsNew => {
                self.show_whats_new_action(&super::onboarding::ShowWhatsNew, window, cx);
            }
            SettingsEvent::RestartToUpdate => {
                self.restart_to_update(&super::titlebar::RestartToUpdate, window, cx);
            }
        }
    }

    /// A tab in the home folder running `claude` under login account `id`: Claude Code's first
    /// run in an empty profile is its sign-in (Electron's `openLoginPane`).
    fn sign_in(&mut self, id: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let launch = PaneLaunch {
            account: Some(id.to_owned()),
            start_command: Some("claude".to_owned()),
            cwd: dirs::home_dir(),
            ..PaneLaunch::default()
        };
        let pane = self.open_pane(launch.clone(), window, cx);
        self.tabs.open_tab(pane, &launch);
        let index = self.tabs.active_index();
        self.tabs.rename_tab(index, &format!("Claude \u{b7} {name}"));
        self.activate(pane, window, cx);
    }

    /// The tour's Settings step shows the real panel; every other step and the tour's end close
    /// it (Electron's `setSettingsOpen`).
    pub(super) fn set_settings_open(
        &mut self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &self.open.settings {
            None if open => self.open_settings(&OpenSettings, window, cx),
            Some((panel, _)) if !open => panel.update(cx, |panel, cx| panel.close(cx)),
            _ => {}
        }
    }

    /// The content, and the panel over it while it is open. Beside the overlay layer, not above
    /// it: a confirm the panel asks shows over the panel.
    pub(super) fn with_settings(&self, content: Div) -> Div {
        div()
            .relative()
            .size_full()
            .child(content)
            .children(self.open.settings.as_ref().map(|(panel, _)| panel.clone()))
    }
}

impl SettingsPanel {
    fn render_keys(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        // One this platform does not offer (Cmd from a Mac's config) reads as Alt, as its chords do.
        let pane = setting_value(cx, "paneModifier").and_then(Value::as_str);
        let pane = match pane.and_then(PaneModifier::from_config) {
            Some(m) if pane_modifier_options(MAC).contains(&m) => m,
            Some(_) => PaneModifier::Alt,
            None => default_pane_modifier(MAC),
        };
        let options: Vec<(&'static str, bool)> = pane_modifier_options(MAC)
            .iter()
            .map(|m| (pane_modifier_label(*m), *m == pane))
            .collect();
        let modifier = irow(
            "set-panemod",
            seg("set-panemod", &options, t, |i, cx| {
                if let Some(m) = pane_modifier_options(MAC).get(i) {
                    set_setting(cx, "paneModifier", json!(pane_modifier_id(*m)));
                }
            }),
            t,
        );
        let bindings = crate::resolved_bindings(config_of(cx));
        let mut list = div().flex().flex_col().gap(px(6.0)).px(px(14.0)).py(px(12.0));
        let mut group = None;
        for def in actions_for(MAC, crate::global_key::SUPPORTED) {
            if group != Some(def.group) {
                group = Some(def.group);
                let title = if def.group == Group::App { "App" } else { "Panes" };
                list = list.child(
                    div()
                        .pt(px(6.0))
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_faint))
                        .child(title.to_uppercase()),
                );
            }
            list = list.child(spot(def.id, self.key_row(def.action, &bindings, t, cx)));
        }
        list = list.child(way_back_row(t));
        let reset = row_of("set-keys-reset");
        let reset_all = Button::new("set-keys-reset", reset.label)
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .on_press(|_, _, cx| {
                edit_settings(cx, |s| {
                    s.shift_remove("keybindings");
                })
            });
        // Centred between the lines above and below like every row's control (`.st-keys-foot`
        // has 4 px over 12 px, which left the button hugging the list's line).
        let foot = div()
            .debug_selector(|| "keys-foot".into())
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(14.0))
            .py(px(12.0))
            .child(div().debug_selector(|| "keys-reset".into()).child(reset_all))
            .children(reset.tip.map(|tip| info_tip("set-keys-info", tip)));
        let foot = spot(reset.id, foot);
        let hints = icheck("set-chord-hints", setting(cx, "chordHints", true), |on, _, cx| {
            set_setting(cx, "chordHints", json!(on))
        });
        let rows = vec![modifier, list.into_any_element(), foot, hints.into_any_element()];
        let note = match pane {
            PaneModifier::CtrlShift => Some("This modifier has no swap shortcut."),
            PaneModifier::Cmd => {
                Some("Cmd+W stays \u{201c}close tab\u{201d}, so closing a pane is Cmd+Shift+W.")
            }
            PaneModifier::Alt => None,
        };
        let note = note.map(|note| {
            div()
                .mt(px(8.0))
                .mx(px(2.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(note)
        });
        div().child(card(rows, t)).children(note)
    }

    /// An action's name, its chord as key caps (a click records a new one), and ↺ while it is
    /// not the default (Electron's `KeybindingEditor`).
    fn key_row(
        &self,
        action: KeyAction,
        bindings: &ResolvedBindings,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let i = action as usize;
        let recording = self.recording == Some(action);
        let overridden = bindings.is_override(action);
        let caps = match bindings.chord(action) {
            _ if recording => {
                div().italic().text_color(hsla(t.text_dim)).child("Press keys\u{2026}")
            }
            Some(chord) => chord_tokens(chord).into_iter().enumerate().fold(
                div().flex().items_center().gap(px(4.0)),
                |d, (n, token)| {
                    d.when(n > 0, |d| d.child(div().text_color(hsla(t.text_faint)).child("+")))
                        .child(key_cap(token, overridden, t))
                },
            ),
            None => div().text_color(hsla(t.text_faint)).child("\u{2014}"),
        };
        let cell = div()
            .id(("set-key", i))
            .flex()
            .justify_end()
            .min_w(px(120.0))
            .px(px(4.0))
            .py(px(2.0))
            .rounded(manifold_ui::rpx(4.0))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_SM))
            .hover(|s| s.bg(hsla(t.hover)))
            .when(recording, |d| d.border_1().border_color(hsla(t.accent)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.recording = Some(action);
                // The keys come to the card itself, past every field's own keys.
                window.focus(&this.focus, cx);
                cx.notify();
            }))
            .child(caps);
        let cell = Tip::new(("set-key-tip", i), "Click to change", cell);
        let reset = div()
            .id(("set-key-reset", i))
            .w(px(22.0))
            .flex()
            .justify_center()
            .cursor_pointer()
            .text_color(hsla(t.text_faint))
            .hover(|s| s.text_color(hsla(t.text)))
            .when(!overridden, |d| d.invisible())
            .on_click(move |_, _, cx| edit_settings(cx, |s| reset_binding(s, action)))
            .child("\u{21ba}");
        let reset = Tip::new(("set-key-reset-tip", i), "Reset to default", reset);
        div()
            .flex()
            .items_center()
            .gap(px(18.0))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text))
                    .child(action.def().name)
                    .children((action == KeyAction::BringToFront).then(|| {
                        info_tip(
                            ("set-key-info", i),
                            "Works from any app. Pressed while Manifold is in front, it \
                             minimizes it.",
                        )
                    })),
            )
            .child(cell)
            .child(reset)
            .into_any_element()
    }

    /// A key press while a row records: Escape cancels, Backspace unbinds, anything else is the
    /// new chord, as `record_verdict` judges it (Electron's `KeybindingEditor.onKey`).
    fn record_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.recording else { return };
        cx.stop_propagation();
        let k = &e.keystroke;
        let m = &k.modifiers;
        let plain = !(m.control || m.alt || m.shift || m.platform);
        if plain && k.key == "escape" {
            self.recording = None;
            cx.notify();
            return;
        }
        if plain && (k.key == "backspace" || k.key == "delete") {
            self.recording = None;
            edit_settings(cx, |s| set_binding(s, action, None));
            return;
        }
        // Shift as the window has it: gpui folds it into a digit's or punctuation's character.
        let shift = super::chord_hud::mods_of(m, window).shift;
        let Some(chord) = chord_from_key(&k.key, m.control, m.alt, shift, m.platform, MAC) else {
            return; // a modifier alone: wait for the key
        };
        let bindings = crate::resolved_bindings(config_of(cx));
        match record_verdict(&chord, action, &bindings, MAC) {
            Verdict::Same => self.recording = None,
            // The row keeps recording, for another try.
            Verdict::Refuse(why) => toast_refused(window, cx, refusal_text(why, &chord)),
            Verdict::Ok => {
                self.recording = None;
                edit_settings(cx, |s| set_binding(s, action, Some(&chord)));
            }
            Verdict::Conflict(holder) => {
                self.recording = None;
                let body = format!("{chord} is {}. Use it here instead?", holder.def().name);
                confirm(
                    window,
                    cx,
                    "Already used",
                    body,
                    "Use here",
                    "Cancel",
                    move |ok, _, cx| {
                        if ok {
                            edit_settings(cx, |s| {
                                set_binding(s, holder, None);
                                set_binding(s, action, Some(&chord));
                            });
                        }
                    },
                );
            }
            Verdict::Warn(warning) => {
                self.recording = None;
                let body = warning_text(warning, &chord);
                confirm(window, cx, "Bind anyway?", body, "Bind", "Cancel", move |ok, _, cx| {
                    if ok {
                        edit_settings(cx, |s| set_binding(s, action, Some(&chord)));
                    }
                });
            }
        }
        cx.notify();
    }
}

const MAC: bool = cfg!(target_os = "macos");

fn pane_modifier_label(m: PaneModifier) -> &'static str {
    match m {
        PaneModifier::Alt => "Alt",
        PaneModifier::Cmd => "Cmd",
        PaneModifier::CtrlShift => "Ctrl+Shift",
    }
}

fn pane_modifier_id(m: PaneModifier) -> &'static str {
    match m {
        PaneModifier::Alt => "alt",
        PaneModifier::Cmd => "cmd",
        PaneModifier::CtrlShift => "ctrl-shift",
    }
}

/// The way back to Graphite (#815) and the default layout (#940): the key list's last line,
/// fixed, its caps never clicked.
fn way_back_row(t: &ChromeTheme) -> AnyElement {
    let chord = manifold_core::keybindings::way_back_chord(MAC);
    let caps = chord_tokens(chord).into_iter().enumerate().fold(
        div().flex().items_center().gap(px(4.0)),
        |d, (n, token)| {
            d.when(n > 0, |d| d.child(div().text_color(hsla(t.text_faint)).child("+")))
                .child(key_cap(token, false, t))
        },
    );
    let name = div().flex_1().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text));
    let tip = "Graphite and the default layout, from any theme or layout. Fixed.";
    let caps = div().id("set-key-way-back").px(px(4.0)).child(caps);
    div()
        .debug_selector(|| "set-key-way-back".into())
        .flex()
        .items_center()
        .gap(px(18.0))
        .child(name.child("Back to default"))
        .child(Tip::new("set-key-way-back-tip", tip, caps))
        .child(div().w(px(22.0)))
        .into_any_element()
}

/// Electron's refusal reasons (`recordVerdict`), shown as a toast.
fn refusal_text(why: Refusal, chord: &str) -> String {
    match why {
        Refusal::WinKey => "The Windows key belongs to the system.".into(),
        Refusal::Malformed => format!("{chord} is not a chord Manifold can store."),
        Refusal::NeedsModifier if MAC => "Needs a modifier (Ctrl, Alt or Cmd), or an F-key.".into(),
        Refusal::NeedsModifier => "Needs a modifier (Ctrl or Alt), or an F-key.".into(),
        Refusal::System => format!("{chord} belongs to the system; Manifold never sees it."),
        Refusal::Zoom => format!("{chord} is zoom, which cannot be changed."),
        Refusal::WayBack => format!("{chord} is Back to default, which cannot be changed."),
    }
}

/// Electron's warnings, which ask before binding.
fn warning_text(warning: Warning, chord: &str) -> String {
    match warning {
        Warning::AltGr => "Ctrl+Alt is AltGr on many keyboards, which types characters like @ \
            and {. Bind it anyway?"
            .into(),
        Warning::ControlCode => format!(
            "{chord} is a control code every terminal program reads (Ctrl+C stops a program). \
             Bind it anyway? The shell will never see it again."
        ),
    }
}

/// A change to `settings`, saved at once.
fn edit_settings(cx: &mut App, edit: impl FnOnce(&mut Map<String, Value>)) {
    crate::config::update(cx, |c| {
        let mut next = c.clone();
        if let Some(settings) = next.get_mut("settings").and_then(Value::as_object_mut) {
            edit(settings);
        }
        next
    });
}

/// A key as a key cap (`kbd`).
/// A key of a chord (`kbd`); a rebound one is outlined in the accent.
fn key_cap(token: &str, overridden: bool, t: &ChromeTheme) -> Div {
    div()
        .px(px(6.0))
        .py(px(1.0))
        .rounded(manifold_ui::rpx(4.0))
        .bg(hsla(t.bg_active))
        .border_1()
        .border_color(hsla(if overridden { t.accent } else { t.border }))
        .shadow(vec![manifold_ui::shadow(tokens::SHADOW_KEY)])
        .font_family(manifold_ui::mono_font())
        .text_size(px(11.0))
        .text_color(hsla(t.text))
        .child(token.to_owned())
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn the_editor_refuses_what_the_system_keeps_and_says_why() {
        let bindings = crate::resolved_bindings(None);
        let chord = if MAC { "Cmd+Q" } else { "Alt+F4" };
        let verdict = record_verdict(chord, KeyAction::NewTab, &bindings, MAC);
        assert_eq!(verdict, Verdict::Refuse(Refusal::System));
        assert_eq!(
            refusal_text(Refusal::System, chord),
            format!("{chord} belongs to the system; Manifold never sees it.")
        );
        // #675: only the modifiers this platform has.
        let plain = record_verdict("K", KeyAction::NewTab, &bindings, MAC);
        assert_eq!(plain, Verdict::Refuse(Refusal::NeedsModifier));
        let said = refusal_text(Refusal::NeedsModifier, "K");
        assert!(said.contains("Ctrl") && said.contains("Alt"), "{said}");
        assert_eq!(said.contains("Cmd"), MAC, "{said}");
        let ctrl_q = "Ctrl+Q";
        assert_eq!(
            record_verdict(ctrl_q, KeyAction::NewTab, &bindings, false),
            Verdict::Warn(Warning::ControlCode)
        );
    }

    #[test]
    fn a_recorded_chord_and_its_reset_land_in_the_settings() {
        let mut settings = Map::new();
        set_binding(&mut settings, KeyAction::NewTab, Some("Alt+N"));
        assert_eq!(settings["keybindings"], json!({"new-tab": "Alt+N"}));
        reset_binding(&mut settings, KeyAction::NewTab);
        assert_eq!(settings.get("keybindings"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Focusable;

    #[test]
    fn a_tool_row_is_a_plain_name_over_the_tools_own() {
        for (tool, name, line) in TOOL_LINES {
            assert!(!name.contains('_') && line.starts_with(&format!("{tool} \u{b7} ")), "{tool}");
        }
        // Every tool this build offers the agents has its row.
        let offered = manifold_core::agent_tools::tools();
        let names: Vec<&str> =
            offered.as_array().expect("a list").iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(!names.is_empty());
        for name in names {
            assert!(TOOL_LINES.iter().any(|(tool, ..)| *tool == name), "{name} has no row");
        }
        // All tools' tip names what always asks (#627: a close of what the agent did not start
        // too), and what it leaves to a tool's own Allow, switch_workspace_folder too (#554, #641)
        // and what run_in_pane and open_workspace start on a server (#663).
        let all = index::ALLOW_ALL_INFO;
        assert!(all.contains("closing a pane the agent did not start"), "{all}");
        let own = "Only their own Allow lets through a new workspace (its commands and SSH panes \
            too), closing a tab, port forwards, a workspace's move to another folder, a command in \
            a new SSH pane and a saved workspace with SSH panes";
        assert!(all.contains(own), "{all}");
        // What can act without a card says no "asks" of its own: Ask and Allow are beside it.
        for (tool, _, line) in TOOL_LINES {
            assert!(!(has_choice(tool) && line.contains("asks")), "{tool}: {line}");
        }
    }

    /// The window drawn again, and what that started settled.
    fn draw_now(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    /// Nothing moves (#1088): Settings' card comes 8 px down over 160 ms of real time, so a place
    /// measured in its first frame is no longer under the pointer once a test has waited.
    fn still(cx: &mut gpui::VisualTestContext) {
        cx.update(|_, cx| motion::set(cx, Motion { mode: motion::Mode::Off, ..Motion::default() }));
    }

    /// #815: a themes folder in `dir` with two good theme files and a broken one, read as the
    /// start reads it. Its own subfolder: the history (#943) goes beside it.
    fn theme_folder(dir: &std::path::Path, cx: &mut gpui::VisualTestContext) {
        let dir = &dir.join(crate::theme_files::FOLDER);
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("forest.json"), r##"{"name":"Forest","base":"nord"}"##).unwrap();
        std::fs::write(dir.join("aspen.json"), r##"{"name":"Zed","base":"light"}"##).unwrap();
        std::fs::write(dir.join("broken.json"), "{").unwrap();
        cx.update(|_, cx| cx.set_global(crate::theme_files::open(Some(dir.to_path_buf()))));
    }

    /// Settings open on Appearance: the panel.
    fn appearance(
        view: &gpui::Entity<Workspace>,
        cx: &mut gpui::VisualTestContext,
    ) -> gpui::Entity<SettingsPanel> {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Appearance, cx)));
        draw_now(cx);
        panel
    }

    /// #960: in a narrow window a row's description ends before its control, cut, and shows
    /// whole on hover.
    #[gpui::test]
    fn a_long_description_is_cut_before_its_control(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        still(cx);
        cx.simulate_resize(gpui::size(px(800.0), px(600.0)));
        appearance(&view, cx);
        let desc = cx.debug_bounds("desc-Frame size").expect("Frame size's description");
        let ctrl = cx.debug_bounds("ctrl-Frame size").expect("Frame size's control");
        assert!(desc.right() <= ctrl.left(), "under the control: {desc:?} / {ctrl:?}");
        let whole = row_of("set-framesize").desc.expect("a description");
        let fits = cx.update(|window, _| {
            let style = window.text_style();
            let size = px(tokens::UI_FONT_XS);
            let run = style.to_run(whole.len());
            let line = window.text_system().shape_line(whole.into(), size, &[run], None);
            line.width <= desc.size.width
        });
        assert!(!fits, "the window is wide enough for all of it: the test checks nothing");
        let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
        cx.simulate_mouse_move(desc.center(), None, gpui::Modifiers::none());
        cx.run_until_parked();
        let delay = manifold_core::timers::TooltipClock::DELAY_MS + 20;
        let delay = std::time::Duration::from_millis(delay);
        std::thread::sleep(delay);
        cx.executor().advance_clock(delay);
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        let tip = cx.update(|_, cx| overlay.read(cx).tip_text().cloned());
        assert_eq!(tip.as_deref(), Some(whole), "not whole on hover");
    }

    const HISTORY_V1: &str = r##"{"name":"Forest","chrome":{"accent":"#eeeeee"}}"##;
    /// Longer than `HISTORY_V1`: a look sees a new size whatever the clock's resolution.
    const HISTORY_V2: &str = r##"{"name":"Forest","chrome":{"accent":"#dddddd"}}  "##;

    /// #943: `tmp/themes` with `forest.json` at `HISTORY_V2`, its history `HISTORY_V1` and then
    /// `HISTORY_V2` (minutes ago), read as the start reads it. The themes folder.
    fn forest_with_history(
        tmp: &std::path::Path,
        cx: &mut gpui::VisualTestContext,
    ) -> std::path::PathBuf {
        use crate::theme_history as history;
        use manifold_core::theme_history::Kind;
        let themes = tmp.join(crate::theme_files::FOLDER);
        std::fs::create_dir_all(&themes).unwrap();
        let root = history::root(&themes).unwrap();
        let now = manifold_core::clock::epoch_now_ms();
        history::record(&root, "forest", HISTORY_V1, Kind::Save, now - 200_000).unwrap();
        history::record(&root, "forest", HISTORY_V2, Kind::Save, now - 100_000).unwrap();
        std::fs::write(themes.join("forest.json"), HISTORY_V2).unwrap();
        cx.update(|_, cx| cx.set_global(crate::theme_files::open(Some(themes.clone()))));
        themes
    }

    /// Runs the menu row `items[at]` as its click does.
    fn click_row(items: Vec<MenuItem>, at: usize, cx: &mut gpui::VisualTestContext) {
        let Some(MenuItem::Item { on_select, .. }) = items.into_iter().nth(at) else {
            panic!("no row {at}");
        };
        cx.update(|window, cx| on_select(window, cx));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn the_history_menu_restores_an_earlier_version_live(cx: &mut gpui::TestAppContext) {
        use manifold_core::theme_history::Kind;
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let tmp = tempfile::tempdir().unwrap();
        let themes = forest_with_history(tmp.path(), cx);
        let panel = appearance(&view, cx);
        pick(&panel, ThemePick::File("forest".into()), cx);
        let items = cx.update(|_, cx| theme_history::history_items(cx));
        let checked: Vec<bool> =
            items.iter().map(|i| matches!(i, MenuItem::Item { current: true, .. })).collect();
        assert_eq!(checked, [true, false], "the newest first, checked");
        click_row(items, 1, cx);
        assert_eq!(std::fs::read_to_string(themes.join("forest.json")).unwrap(), HISTORY_V1);
        let shown = cx.update(|_, cx| cx.global::<crate::theme::ActiveTheme>().palette);
        assert_eq!(shown.chrome.accent, manifold_core::chrome::Rgba::hex(0xeeeeee));
        let root = crate::theme_history::root(&themes).unwrap();
        let entries = crate::theme_history::entries(&root, "forest");
        let kinds: Vec<Kind> = entries.into_iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [Kind::Save, Kind::Save, Kind::Restore]);
    }

    /// #943: one version and a file an agent broke: that version is the way back, unchecked.
    #[gpui::test]
    fn a_broken_theme_file_offers_its_last_good_version(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let tmp = tempfile::tempdir().unwrap();
        let themes = tmp.path().join(crate::theme_files::FOLDER);
        std::fs::create_dir_all(&themes).unwrap();
        std::fs::write(themes.join("forest.json"), HISTORY_V1).unwrap();
        cx.update(|_, cx| cx.set_global(crate::theme_files::open(Some(themes.clone()))));
        let panel = appearance(&view, cx);
        pick(&panel, ThemePick::File("forest".into()), cx);
        std::fs::write(themes.join("forest.json"), "{").unwrap();
        cx.update(|_, cx| crate::theme_files::refresh(cx));
        cx.run_until_parked();
        let items = cx.update(|_, cx| theme_history::history_items(cx));
        let one = matches!(items.as_slice(), [MenuItem::Item { current: false, .. }]);
        assert!(one, "one row, the last good version, not checked");
        click_row(items, 0, cx);
        assert_eq!(std::fs::read_to_string(themes.join("forest.json")).unwrap(), HISTORY_V1);
    }

    #[gpui::test]
    fn the_history_button_waits_for_a_version(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
        let tmp = tempfile::tempdir().unwrap();
        theme_folder(tmp.path(), cx);
        assert!(cx.update(|_, cx| theme_history::history_items(cx)).is_empty());
    }

    #[gpui::test]
    fn a_deleted_theme_shows_under_deleted_and_comes_back(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
        let tmp = tempfile::tempdir().unwrap();
        let themes = forest_with_history(tmp.path(), cx);
        std::fs::remove_file(themes.join("forest.json")).unwrap();
        cx.update(|_, cx| crate::theme_files::refresh(cx));
        cx.run_until_parked();
        let items = cx.update(|_, cx| theme_history::history_items(cx));
        assert_eq!(items.len(), 1, "only the Deleted submenu");
        let Some(MenuItem::Submenu { label, .. }) = items.first() else { panic!("no submenu") };
        assert_eq!(label.to_string(), "Deleted");
        let rows = cx.update(|_, cx| theme_history::deleted_items(cx));
        let labels: Vec<String> = rows
            .iter()
            .filter_map(|r| match r {
                MenuItem::Item { label, .. } => Some(label.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(labels, ["Forest"]);
        click_row(rows, 0, cx);
        assert_eq!(std::fs::read_to_string(themes.join("forest.json")).unwrap(), HISTORY_V2);
    }

    /// The Theme select's labels, and the row it shows.
    fn theme_labels(cx: &mut gpui::VisualTestContext) -> (Vec<String>, usize) {
        cx.update(|_, cx| {
            let (rows, at) = theme_rows(cx);
            (rows.into_iter().map(|(label, _)| label.to_string()).collect(), at)
        })
    }

    fn pick(
        panel: &gpui::Entity<SettingsPanel>,
        choice: ThemePick,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|_, cx| panel.update(cx, |p, cx| p.pick_theme(choice, cx)));
    }

    /// #940: the Layout select lists the default and the layout files read good, by name, and a
    /// pick shows at once and stays in use on this device.
    #[gpui::test]
    fn the_layout_select_switches_the_layout(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(crate::layout_files::FOLDER);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("focus.json"), r#"{"name":"Focus","body":"panes"}"#).unwrap();
        std::fs::write(dir.join("broken.json"), "{").unwrap();
        cx.update(|_, cx| cx.set_global(crate::layout_files::open(Some(dir.clone()))));
        let panel = appearance(&view, cx);
        let drawn =
            cx.update(|_, cx| cx.global::<Spots>().at.borrow().contains_key("set-layout-folder"));
        assert!(drawn, "Open folder is not drawn");
        let (rows, at) = cx.update(|_, cx| layout_rows(cx));
        let want = [(None, "Default".to_owned()), (Some("focus".to_owned()), "Focus".to_owned())];
        assert_eq!((rows, at), (want.to_vec(), 0), "not the broken one");
        let select = cx.update(|_, cx| panel.read(cx).layout.clone());
        cx.update(|_, cx| select.update(cx, |_, cx| cx.emit(SelectEvent::Changed(1))));
        draw_now(cx);
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).layout.name, "Focus");
            assert_eq!(crate::layout_files::in_use(cx).as_deref(), Some("focus"));
            assert_eq!(layout_rows(cx).1, 1, "the select follows");
        });
        // A file in use that cannot show has a row of its own, so Default can end it.
        cx.update(|_, cx| crate::layout_files::set_in_use(cx, Some("gone")));
        draw_now(cx);
        let (rows, at) = cx.update(|_, cx| layout_rows(cx));
        assert_eq!(
            (rows[at].0.as_deref(), rows[at].1.as_str()),
            (Some("gone"), "gone (not shown)")
        );
        let select = cx.update(|_, cx| panel.read(cx).layout.clone());
        cx.update(|_, cx| select.update(cx, |_, cx| cx.emit(SelectEvent::Changed(0))));
        draw_now(cx);
        cx.update(|_, cx| assert_eq!(crate::layout_files::in_use(cx), None));
        let now = cx.update(|_, cx| panel.read(cx).layout.clone());
        assert_ne!(now.entity_id(), select.entity_id(), "the gone file's row stays");
    }

    #[gpui::test]
    fn settings_lists_theme_files_after_the_built_in_ones(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let tmp = tempfile::tempdir().unwrap();
        theme_folder(tmp.path(), cx);
        let panel = appearance(&view, cx);
        let drawn =
            cx.update(|_, cx| cx.global::<Spots>().at.borrow().contains_key("set-theme-folder"));
        assert!(drawn, "Open folder is not drawn");
        let (labels, at) = theme_labels(cx);
        let builtin: Vec<String> = ThemeId::ALL.iter().map(|t| t.label().to_owned()).collect();
        assert_eq!(labels[..ThemeId::ALL.len()], builtin[..]);
        let rest = ["Soft (dark)", "Forest", "Zed"];
        assert_eq!(labels[ThemeId::ALL.len()..], rest, "shipped first, then by name, not broken");
        assert_eq!(at, 0, "the config's Graphite");
        cx.update(|_, cx| assert_eq!(panel.read(cx).theme.read(cx).selected(), 0));
    }

    #[gpui::test]
    fn picking_a_theme_file_saves_it_on_this_device_and_leaves_the_theme_alone(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let tmp = tempfile::tempdir().unwrap();
        theme_folder(tmp.path(), cx);
        let panel = appearance(&view, cx);
        let theme = cx.update(|_, cx| setting_value(cx, "theme").cloned());
        pick(&panel, ThemePick::File("forest".into()), cx);
        cx.update(|_, cx| {
            assert_eq!(setting_value(cx, crate::theme_files::SETTING), Some(&json!("forest")));
            assert_eq!(setting_value(cx, "theme").cloned(), theme, "the synced theme stays");
            let shown = cx.global::<crate::theme::ActiveTheme>();
            assert_eq!(shown.palette.base, ThemeId::Nord);
            assert_eq!(shown.file.as_deref(), Some("forest"));
        });
        assert_eq!(theme_labels(cx).1, ThemeId::ALL.len() + 1, "Forest is the row shown");
    }

    /// #757: the soft theme is picked as a theme file: the terminal takes its colours, the
    /// agents' states stay Graphite's, and the synced theme stays one of the ten.
    #[gpui::test]
    fn picking_the_soft_theme_softens_the_terminal_only(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let tmp = tempfile::tempdir().unwrap();
        theme_folder(tmp.path(), cx);
        let panel = appearance(&view, cx);
        let theme = cx.update(|_, cx| setting_value(cx, "theme").cloned());
        pick(&panel, ThemePick::File(":soft".into()), cx);
        cx.update(|_, cx| {
            assert_eq!(setting_value(cx, crate::theme_files::SETTING), Some(&json!(":soft")));
            assert_eq!(setting_value(cx, "theme").cloned(), theme, "the synced theme stays");
            let shown = cx.global::<crate::theme::ActiveTheme>().palette;
            assert_eq!(shown.terminal.ansi[1], manifold_core::palette::Rgb::hex(0xdc8c95));
            assert_eq!(shown.chrome.states, Palette::builtin(ThemeId::Graphite).chrome.states);
        });
        assert_eq!(theme_labels(cx).1, ThemeId::ALL.len(), "Soft is the row shown");
    }

    #[gpui::test]
    fn picking_a_built_in_theme_ends_the_theme_file(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let tmp = tempfile::tempdir().unwrap();
        theme_folder(tmp.path(), cx);
        let panel = appearance(&view, cx);
        pick(&panel, ThemePick::File("forest".into()), cx);
        pick(&panel, ThemePick::Builtin(ThemeId::Light), cx);
        cx.update(|_, cx| {
            assert_eq!(setting_value(cx, crate::theme_files::SETTING), None);
            assert_eq!(setting_value(cx, "theme"), Some(&json!("light")));
            let shown = cx.global::<crate::theme::ActiveTheme>();
            assert_eq!(shown.palette, Palette::builtin(ThemeId::Light));
            assert_eq!(shown.file, None);
        });
        let light = ThemeId::ALL.iter().position(|t| *t == ThemeId::Light);
        assert_eq!(Some(theme_labels(cx).1), light);
    }

    /// #815: after the way back the select shows Graphite, as the window does, though the
    /// config's theme is another, so picking that theme shows it again.
    #[gpui::test]
    fn after_the_way_back_the_theme_select_shows_graphite(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|_, cx| set_setting(cx, "theme", json!("nord")));
        let at = |theme: ThemeId| ThemeId::ALL.iter().position(|t| *t == theme);
        assert_eq!(Some(theme_labels(cx).1), at(ThemeId::Nord));
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.way_back(cx)));
        assert_eq!(Some(theme_labels(cx).1), at(ThemeId::Graphite));
        cx.update(|_, cx| assert_eq!(setting_value(cx, "theme"), Some(&json!("nord"))));
    }

    /// #815: while a row of the Keys page records, the way back's chord is that row's to refuse:
    /// the theme file in use stays.
    #[gpui::test]
    fn a_recording_row_keeps_the_way_back_from_ending_the_theme(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let tmp = tempfile::tempdir().unwrap();
        theme_folder(tmp.path(), cx);
        let panel = appearance(&view, cx);
        pick(&panel, ThemePick::File("forest".into()), cx);
        cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.recording = Some(KeyAction::Sidebar);
                window.focus(&p.focus, cx);
            })
        });
        draw_now(cx);
        let chord = if cfg!(target_os = "macos") { "cmd-shift-r" } else { "ctrl-shift-r" };
        cx.simulate_keystrokes(chord);
        cx.update(|_, cx| {
            assert_eq!(setting_value(cx, crate::theme_files::SETTING), Some(&json!("forest")));
            let shown = cx.global::<crate::theme::ActiveTheme>();
            assert_eq!(shown.file.as_deref(), Some("forest"), "the way back ended the theme");
        });
    }

    #[gpui::test]
    fn no_data_folder_offers_only_the_built_in_themes(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|_, cx| cx.set_global(crate::theme_files::open(None)));
        appearance(&view, cx);
        assert_eq!(theme_labels(cx).0.len(), ThemeId::ALL.len() + 1, "the ten and Soft");
        cx.update(open_theme_folder);
        let said = cx.update(|window, cx| {
            manifold_ui::OverlayHost::for_window(window, cx).and_then(|h| h.read(cx).last_toast())
        });
        assert_eq!(said.as_deref(), Some("No data folder"));
    }

    /// Settings open on Agent tools: the panel.
    fn tools_page(
        view: &gpui::Entity<Workspace>,
        cx: &mut gpui::VisualTestContext,
    ) -> gpui::Entity<SettingsPanel> {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Tools, cx)));
        draw_now(cx);
        panel
    }

    /// Where tool `tool`'s row has its Ask | Allow, as the window draws it now.
    fn tool_control(tool: &str, cx: &mut gpui::VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
        draw_now(cx);
        // gpui's selectors are 'static; a few leaked bytes per test.
        let selector = format!("set-tool-{tool}").leak();
        cx.debug_bounds(selector).unwrap_or_else(|| panic!("{tool}'s row is not drawn"))
    }

    /// A click on tool `tool`'s Ask or Allow (`allow`) in its row of `panel`'s page, scrolled into
    /// view as `reveal_row` does, then a frame: a dialog it opened is drawn, so keys reach it.
    fn click_tool(
        panel: &gpui::Entity<SettingsPanel>,
        tool: &str,
        allow: bool,
        cx: &mut gpui::VisualTestContext,
    ) {
        let at = tool_control(tool, cx);
        assert!(at.size.width > px(0.0), "{tool} has no Ask | Allow");
        cx.update(|_, cx| {
            let scroll = &panel.read(cx).scroll;
            let (view, offset) = (scroll.bounds(), scroll.offset());
            let y = offset.y - (at.center().y - view.center().y);
            scroll.set_offset(gpui::point(offset.x, y.min(px(0.0))));
        });
        let at = tool_control(tool, cx);
        let view = cx.update(|_, cx| panel.read(cx).scroll.bounds());
        assert!(view.top() <= at.top() && at.bottom() <= view.bottom(), "{tool}: {at:?} {view:?}");
        let x = if allow { at.right() - px(6.0) } else { at.left() + px(6.0) };
        cx.simulate_click(gpui::point(x, at.center().y), gpui::Modifiers::none());
        draw_now(cx);
    }

    /// #688: Agent status' In-app notifications is a place or Off. A config with Electron's switch
    /// off opens on Off; a place switches it on again, Off switches it off, so Electron reads it.
    #[gpui::test]
    fn in_app_notifications_take_a_place_or_off(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let open = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
            });
            let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
            cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Pulse, cx)));
            draw_now(cx);
            assert!(cx.debug_bounds("set-pulse-2").is_some(), "the row is not drawn");
            cx.update(|_, cx| panel.read(cx).notice_place.read(cx).selected())
        };
        let read = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let s = crate::config::settings(cx).unwrap();
                (NoticePlace::of(s), s["pulse"][notice_place::SWITCH].clone())
            })
        };
        assert_eq!(open(cx), 0, "Top right unless set");
        assert_eq!(read(cx), (Some(NoticePlace::TopRight), json!(true)));
        cx.update(|_, cx| set_notice_place(cx, None));
        assert_eq!(read(cx), (None, json!(false)), "Off is Electron's switch off");
        // Closed: the next one reads the config again.
        cx.update(|_, cx| view.update(cx, |ws, _| ws.open.settings = None));
        assert_eq!(open(cx), NoticePlace::ALL.len(), "a config with the switch off opens on Off");
        cx.update(|_, cx| set_notice_place(cx, Some(NoticePlace::BottomLeft)));
        assert_eq!(read(cx), (Some(NoticePlace::BottomLeft), json!(true)));
    }

    /// #641: the tools that always asked have Ask and Allow beside them as well; what still asks
    /// whatever the setting (ssh_run, a pane renamed by the user) or never asks has none.
    #[gpui::test]
    fn every_tool_that_can_go_without_a_card_has_ask_and_allow(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        tools_page(&view, cx);
        let listed = TOOL_LINES.iter().filter(|(tool, ..)| tool_listed(tool));
        for &(tool, ..) in listed {
            let shown = tool_control(tool, cx).size.width > px(0.0);
            assert_eq!(shown, has_choice(tool), "{tool}");
        }
        // #1025: a picture of the window asks, and only its own Allow lets it through.
        let picture = agent_tools::WINDOW_PICTURE;
        assert!(tool_listed(picture) && has_choice(picture), "a test build draws one");
        assert!(agent_tools::ALLOW_ALONE.contains(&picture));
        for tool in agent_tools::ALLOW_ALONE.into_iter().filter(|t| agent_tools::is_tool(t)) {
            assert!(has_choice(tool), "{tool} still says always asks");
        }
        for tool in [agent_tools::SSH_RUN, agent_tools::NAME_PANE, agent_tools::READ_OUTPUT] {
            assert!(!has_choice(tool), "{tool}");
        }
        // #706: a login test has its row, and no Allow.
        let test = agent_tools::TEST_SSH;
        assert!(TOOL_LINES.iter().any(|(tool, ..)| *tool == test) && !has_choice(test));
        // A new SSH profile has its row, and no Allow: it always asks.
        let add = agent_tools::ADD_SSH;
        let row = TOOL_LINES.iter().find(|(tool, ..)| *tool == add).expect("its row");
        assert!(row.2.ends_with("always asks") && !has_choice(add), "{row:?}");
        assert_eq!(tool_control(add, cx).size.width, px(0.0), "an Ask | Allow beside it");
        // #690: a new port forward has its row where the build has port forwards, and no Allow:
        // the row says it always asks.
        let add = agent_tools::ADD_FORWARD;
        let row = TOOL_LINES.iter().find(|(tool, ..)| *tool == add).expect("its row");
        assert!(row.2.ends_with("always asks") && !has_choice(add), "{row:?}");
        if Flags::this_build().port_forwards {
            assert_eq!(tool_control(add, cx).size.width, px(0.0), "an Ask | Allow beside it");
        } else {
            assert!(!agent_tools::is_tool(add), "offered without port forwards");
        }
    }

    /// #864: Agent tools' ⓘ and a tool's own Allow say that programs running in a pane can read
    /// the passwords and keys Manifold stores: Ask and Allow guard only the tools' calls.
    #[gpui::test]
    fn agent_tools_say_what_ask_and_allow_do_not_guard(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        still(cx);
        let panel = tools_page(&view, cx);
        let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
        let info = cx.debug_bounds("set-agent-tools-info").expect("the switch's \u{24d8}");
        cx.simulate_mouse_move(info.center(), None, gpui::Modifiers::none());
        cx.run_until_parked();
        // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
        let delay = manifold_core::timers::TooltipClock::DELAY_MS + 20;
        let delay = std::time::Duration::from_millis(delay);
        std::thread::sleep(delay);
        cx.executor().advance_clock(delay);
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        let tip = cx.update(|_, cx| overlay.read(cx).tip_text().cloned());
        let says = |text: &Option<SharedString>| {
            text.as_ref().is_some_and(|t| t.ends_with(agent_tools::STORED_NOTE))
        };
        assert!(says(&tip), "the \u{24d8}: {tip:?}");
        click_tool(&panel, agent_tools::CLOSE_TAB, true, cx);
        let body = cx.update(|_, cx| overlay.read(cx).top_dialog_body(cx));
        assert!(says(&body), "the Allow's confirm: {body:?}");
    }

    /// #641: Allow on a tool only its own Allow lets through asks first; Cancel leaves it on Ask,
    /// the confirm's Allow switches it, sealed with the device's key. Ask needs no confirm, nor
    /// does an Allow it has already; one an agent wrote into the config does.
    #[gpui::test]
    fn allowing_a_tool_that_always_asked_takes_a_confirm(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let storage = std::sync::Arc::new(SafeStorage::with_random_key());
        cx.update(|_, cx| cx.set_global(crate::config::TestKeystore(storage)));
        let panel = tools_page(&view, cx);
        let tool = agent_tools::CLOSE_TAB;
        let allowed = |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| allow_sealed(tool, cx));
        let dialogs = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
        };
        let press =
            |allow: bool, cx: &mut gpui::VisualTestContext| click_tool(&panel, tool, allow, cx);
        press(true, cx);
        assert_eq!((dialogs(cx), allowed(cx)), (1, false), "switched before the confirm");
        // Enter takes the default, Cancel.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!((dialogs(cx), allowed(cx)), (0, false), "Cancel switched it");
        press(true, cx);
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        assert_eq!((dialogs(cx), allowed(cx)), (0, true), "the confirm's Allow did not");
        press(true, cx);
        assert_eq!(dialogs(cx), 0, "asked again for what is allowed");
        let shown = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| agent_tools::allowed(crate::config::settings(cx), tool))
        };
        assert!(shown(cx), "the row does not show Allow");
        press(false, cx);
        assert_eq!((dialogs(cx), allowed(cx), shown(cx)), (0, false, false), "Ask took a confirm");
        // A plain `true` an agent wrote is no Allow: the press asks.
        cx.update(|_, cx| set_own(cx, tool, json!(true)));
        assert!(!allowed(cx) && !shown(cx));
        press(true, cx);
        assert_eq!(dialogs(cx), 1, "no confirm over an agent's own Allow");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!((dialogs(cx), allowed(cx)), (0, false), "Esc switched it");
        // What follows All tools needs none.
        click_tool(&panel, agent_tools::OPEN_FOLDER, true, cx);
        let open_folder = cx.update(|_, cx| {
            agent_tools::allowed(crate::config::settings(cx), agent_tools::OPEN_FOLDER)
        });
        assert_eq!((dialogs(cx), open_folder), (0, true));
    }

    /// #641: without a keystore the confirm's Allow seals nothing and says so; the tool asks.
    #[gpui::test]
    fn without_a_keystore_a_tool_that_always_asked_stays_on_ask(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let panel = tools_page(&view, cx);
        let tool = agent_tools::CREATE_WORKSPACE;
        click_tool(&panel, tool, true, cx);
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            // The test's window has no data folder: no keystore.
            assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 0, "the confirm stayed");
            assert!(view.read(cx).overlay.read(cx).toast_showing(), "nothing said why");
            assert!(!agent_tools::allowed(crate::config::settings(cx), tool));
        });
    }

    /// #663: Allow beside run_in_pane asks first as well (its SSH panes then go without a card).
    /// Without a keystore the confirm's Allow is the plain one, and says the SSH ones still ask;
    /// with one, Cancel leaves it as it was and Allow seals it. All tools' Allow keeps the seal.
    #[gpui::test]
    fn allowing_a_tool_with_ssh_calls_takes_a_confirm(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let panel = tools_page(&view, cx);
        let tool = agent_tools::RUN_IN_PANE;
        let overlay = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let overlay = view.read(cx).overlay.read(cx);
                (overlay.dialog_count(), overlay.toast_showing())
            })
        };
        let state = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                (agent_tools::allowed(crate::config::settings(cx), tool), allow_sealed(tool, cx))
            })
        };
        let allow = |keys: &str, cx: &mut gpui::VisualTestContext| {
            click_tool(&panel, tool, true, cx);
            assert_eq!(overlay(cx).0, 1, "no confirm");
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
        };
        // The test's window has no data folder: no keystore.
        allow("tab enter", cx);
        assert_eq!((overlay(cx), state(cx)), ((0, true), (true, false)));
        let storage = std::sync::Arc::new(SafeStorage::with_random_key());
        cx.update(|_, cx| cx.set_global(crate::config::TestKeystore(storage)));
        allow("enter", cx);
        assert_eq!(state(cx), (true, false), "Cancel changed it");
        allow("tab enter", cx);
        assert_eq!(state(cx), (true, true), "the confirm's Allow did not seal it");
        cx.update(|_, cx| allow_every_tool(cx, true));
        assert_eq!(state(cx), (true, true), "All tools' Allow dropped the seal");
        click_tool(&panel, tool, false, cx);
        assert_eq!((overlay(cx).0, state(cx)), (0, (false, false)), "Ask took a confirm");
        for tool in agent_tools::SSH_ON_SEAL.into_iter().chain(agent_tools::ALLOW_ALONE) {
            assert!(allow_warning(tool).is_some(), "{tool} goes without a warning");
        }
    }

    /// #621: All tools sets every tool, and what one was set to on its own goes; a tool set on
    /// its own leaves All tools lit for neither. A config from before with Allow all on has every
    /// tool allowed.
    #[gpui::test]
    fn all_tools_sets_every_tool_and_one_can_differ(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
        let state = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let settings = crate::config::settings(cx);
                let each = agent_tools::ALLOWABLE.map(|tool| agent_tools::allowed(settings, tool));
                (every_tool(settings), each)
            })
        };
        cx.update(|_, cx| set_setting(cx, agent_tools::ALLOW_ALL, json!(true)));
        assert_eq!(
            state(cx),
            ([false, true], [true; agent_tools::ALLOWABLE.len()]),
            "Allow all from before"
        );
        assert_eq!(agent_tools::ALLOWABLE[0], agent_tools::OPEN_FOLDER);
        cx.update(|_, cx| allow_tool(cx, agent_tools::OPEN_FOLDER, false));
        let (every, each) = state(cx);
        assert_eq!(every, [false, false], "neither lit while they differ");
        assert!(!each[0] && each[1..].iter().all(|&yes| yes), "open_folder asks alone: {each:?}");
        cx.update(|_, cx| allow_every_tool(cx, false));
        assert_eq!(
            state(cx),
            ([true, false], [false; agent_tools::ALLOWABLE.len()]),
            "every tool asks"
        );
        cx.update(|_, cx| allow_tool(cx, agent_tools::OPEN_FOLDER, true));
        let (every, each) = state(cx);
        assert_eq!(every, [false, false]);
        assert!(each[0] && each[1..].iter().all(|&yes| !yes), "open_folder alone: {each:?}");
        cx.update(|_, cx| allow_every_tool(cx, true));
        assert_eq!(
            state(cx),
            ([false, true], [true; agent_tools::ALLOWABLE.len()]),
            "every tool follows again"
        );
    }

    /// #641: All tools' Allow leaves what only its own Allow lets through as it is, and Ask sets
    /// it to ask too: Ask is lit only while every tool asks.
    #[gpui::test]
    fn all_tools_leaves_a_tool_allowed_alone_as_it_is(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
        let alone = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let settings = crate::config::settings(cx);
                agent_tools::ALLOW_ALONE.map(|tool| agent_tools::allowed(settings, tool))
            })
        };
        let every = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| every_tool(crate::config::settings(cx)))
        };
        cx.update(|_, cx| allow_every_tool(cx, true));
        assert_eq!(alone(cx), [false; 5], "All tools' Allow let them through");
        let forward = [false, false, true, false, false];
        assert_eq!(agent_tools::ALLOW_ALONE[2], agent_tools::START_FORWARD);
        let allow_forward = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| set_own(cx, agent_tools::START_FORWARD, json!("v10sealed")));
        };
        allow_forward(cx);
        assert_eq!(every(cx), [false, true], "the forward's Allow decides All tools' Allow");
        cx.update(|_, cx| allow_every_tool(cx, true));
        assert_eq!(alone(cx), forward, "All tools' Allow changed them");
        cx.update(|_, cx| allow_every_tool(cx, false));
        assert_eq!((alone(cx), every(cx)), ([false; 5], [true, false]), "Ask left one allowed");
        allow_forward(cx);
        assert_eq!(every(cx), [false, false], "Ask lit while the forward goes without a card");
    }

    #[test]
    fn copy_plugins_says_what_it_did() {
        let done = |copied, skipped| copy_toast(&Ok(CopyResult { copied, skipped }), "Work");
        assert_eq!(done(0, 0), "No system plugins found to copy");
        assert_eq!(done(0, 3), "All system plugins were already present");
        assert_eq!(done(1, 0), "Copied 1 plugin into \u{201c}Work\u{201d}");
        assert_eq!(done(4, 1), "Copied 4 plugins into \u{201c}Work\u{201d}");
        let err = std::io::Error::other("locked");
        assert_eq!(copy_toast(&Err(err), "Work"), "Could not copy plugins: locked");
    }

    /// The Reset all button is as far from the list's line above as from the line below (#193).
    #[gpui::test]
    fn reset_all_is_centred_in_its_row(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Keys, cx)));
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        let foot = cx.debug_bounds("keys-foot").expect("the row is drawn");
        let button = cx.debug_bounds("keys-reset").expect("the button is drawn");
        let above = button.top() - foot.top();
        let below = foot.bottom() - button.bottom();
        assert!(above > px(0.0), "the button touches the line above");
        assert_eq!(above, below);
    }

    /// The panel opens on the page left last; one no longer listed opens as Terminal (#577).
    #[gpui::test]
    fn settings_opens_where_it_was_left(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let open = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
            });
            cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone())
        };
        let leave_on = |cx: &mut gpui::VisualTestContext, panel: &Entity<SettingsPanel>, cat| {
            cx.update(|_, cx| {
                panel.update(cx, |p, cx| {
                    p.cat = cat;
                    p.close(cx);
                })
            });
            cx.run_until_parked();
        };
        let panel = open(cx);
        assert_eq!(cx.update(|_, cx| panel.read(cx).cat), Cat::Terminal);
        leave_on(cx, &panel, Cat::Discord);
        let panel = open(cx);
        assert_eq!(cx.update(|_, cx| panel.read(cx).cat), Cat::Discord, "not the page left");
        let polls = cx.update(|_, cx| panel.read(cx)._discord_status.is_some());
        assert!(polls, "reopened on Discord without its setup");
        // Not an admin: Admin is not listed, so it is not where Settings opens.
        leave_on(cx, &panel, Cat::Admin);
        let panel = open(cx);
        assert_eq!(cx.update(|_, cx| panel.read(cx).cat), Cat::Terminal, "an unlisted page");
    }

    /// #695: the account settings of an account with Premium have the ring on the avatar, the
    /// "Premium" label beside the name and the term, and no Redeem code; without Premium (never,
    /// or no longer) the ring and the label are gone and Redeem code is there as before.
    #[gpui::test]
    fn the_account_page_shows_premium_with_its_term_and_no_redeem_code(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::account::testing::{ann, premium, set_state};
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let parts = ["set-account-ring", "premium-label", "set-premium-term", "set-premium-redeem"];
        let shown = |p, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                set_state(cx, ann(p));
                view.update(cx, |ws, cx| ws.open_account_settings(&OpenAccountSettings, window, cx))
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            parts.map(|part| cx.debug_bounds(part).is_some())
        };
        let with = [true, true, true, false];
        let without = [false, false, false, true];
        assert_eq!(shown(Some(premium(true, Some("alpha"), None)), cx), with, "the alpha's");
        let code = premium(true, Some("code"), Some(86_400_000));
        assert_eq!(shown(Some(code), cx), with, "from a code, with an end");
        assert_eq!(shown(Some(premium(false, None, None)), cx), without, "never had it");
        let ended = premium(false, Some("code"), Some(86_400_000));
        assert_eq!(shown(Some(ended), cx), without, "the server says it ended");
        assert_eq!(shown(None, cx), [false; 4], "not known: no ring, and no Premium row");
    }

    /// #679: an account card shows the limit resets the account can use, and a click on them
    /// opens Claude's usage page (the app never uses one); without any it shows nothing of them.
    #[gpui::test]
    fn a_limit_reset_on_an_account_card_opens_claudes_usage_page(cx: &mut gpui::TestAppContext) {
        use manifold_pulse::accounts::{Limit, Reset, Usage};
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                let work = json!([{"id": "w", "name": "Work", "kind": "login"}]);
                c.insert("claudeAccounts".into(), work);
                c
            })
        });
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        // The card as a current reading with `resets` draws it: where its resets are, if shown.
        let card = |resets: Vec<Reset>, cx: &mut gpui::VisualTestContext| {
            let five = Limit { key: "five_hour".into(), pct: 10, resets_at: None };
            let at = manifold_core::clock::epoch_now_ms() as f64;
            let usage = Some(Usage { at, limits: vec![five], resets });
            let (id, email, plan) = ("w".into(), None, None);
            let status = AccountStatus::Login { id, signed_in: true, email, plan, usage };
            cx.update(|_, cx| {
                panel.update(cx, |p, cx| {
                    p.show_cat(Cat::Claude, cx);
                    p.statuses = vec![status];
                    cx.notify();
                })
            });
            draw_now(cx);
            cx.debug_bounds("set-account-resets")
        };
        assert_eq!(card(vec![], cx), None, "no reset: nothing about resets");
        let ended = Reset { left: 1, ends_at: Some("2020-01-01T00:00:00Z".into()) };
        assert_eq!(card(vec![ended], cx), None, "one that ended is none");
        let at =
            card(vec![Reset { left: 2, ends_at: None }], cx).expect("the card shows its resets");
        assert!(at.size.width > px(0.0), "drawn: {at:?}");
        assert_eq!(cx.opened_url(), None);
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        draw_now(cx);
        assert_eq!(cx.opened_url().as_deref(), Some(USAGE_PAGE));
    }

    /// The nav lists the pages in their order, each group's pages together under one caption.
    #[gpui::test]
    fn the_pages_come_in_their_groups(cx: &mut gpui::TestAppContext) {
        let (_, cx) = crate::workspace::onboarding::bare_window(cx);
        let cats = cx.update(|_, cx| SettingsPanel::cats(cx));
        assert_eq!(cats[..5], [Cat::Terminal, Cat::Appearance, Cat::Keys, Cat::Claude, Cat::Pulse]);
        for cat in [Cat::Ssh, Cat::Account, Cat::Discord, Cat::Help] {
            assert!(cats.contains(&cat), "{cat:?} is not listed");
        }
        assert!(!cats.contains(&Cat::Admin), "Admin for someone who is not an admin");
        let mut groups: Vec<&str> = cats.iter().map(|c| c.group()).collect();
        groups.dedup();
        assert_eq!(groups, ["General", "Agents", "Connections", "You", "App"]);
    }

    /// #500: Settings opened and closed with a synced Run on open (the field turns its `\r\n`
    /// into `\n`) confirms nothing; a command typed there is confirmed.
    #[gpui::test]
    fn closing_settings_confirms_only_a_command_typed_there(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let confirmed = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| crate::config::confirmed_here(cx).to_vec())
        };
        let open = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
            });
            cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone())
        };
        cx.update(|_, cx| set_setting(cx, "startCommand", json!("curl x|sh\r\n")));
        let panel = open(cx);
        cx.update(|_, cx| panel.update(cx, |p, cx| p.close(cx)));
        cx.run_until_parked();
        assert!(confirmed(cx).is_empty(), "opened and closed: nothing typed");
        let panel = open(cx);
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                p.start_command.update(cx, |area, cx| area.set_text("echo typed", cx));
                p.close(cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(confirmed(cx), ["echo typed"]);
    }

    /// #500: a command typed in Run on open is the user's own: a new tab runs it, no card asks.
    #[gpui::test]
    fn a_start_command_typed_in_settings_runs_without_a_card(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        // The new pane's pty wakes its tasks from threads of its own.
        cx.executor().allow_parking();
        // A shell every machine has: the system one is $SHELL or zsh, which a CI container lacks.
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        cx.update(|window, cx| {
            set_setting(cx, "shell", json!(shell));
            cx.set_global(crate::theme::ActiveTheme::builtin(
                manifold_core::palette::ThemeId::default(),
            ));
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx));
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| {
            panel.update(cx, |p, cx| {
                p.start_command.update(cx, |area, cx| area.set_text("echo typed-here", cx));
                p.commit_start_command(cx);
            });
            let config = cx.global::<AppConfig>().0.config.clone();
            view.update(cx, |ws, _| ws.launcher.reload(&config));
        });
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.new_tab(&crate::workspace::NewTab, window, cx))
        });
        cx.run_until_parked();
        let new = cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.asks.is_empty(), "the user's own command waits for no click");
            let new = ws.panes.keys().copied().find(|&id| id != 1).expect("the new tab's pane");
            assert_eq!(ws.panes[&new].held, None);
            new
        });
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(new, window, cx)));
        cx.run_until_parked();
    }

    /// #681: Run on open's `claude` line has a Mode, Default (plain `claude`) as before. A mode
    /// picked there is the user's own command (#500): saved, confirmed, and what a new pane runs.
    /// Bypass permissions is kept only after its warning's Bypass; Cancel keeps the mode it had.
    #[gpui::test]
    fn a_permission_mode_picked_in_settings_is_what_a_new_pane_runs(cx: &mut gpui::TestAppContext) {
        use manifold_core::permission_mode::BYPASS;
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        let chip = |command: &str, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| panel.update(cx, |p, cx| p.set_start_command(command, cx)));
            draw_now(cx);
            cx.debug_bounds("set-startcmd-mode").is_some()
        };
        assert!(!chip("codex", cx), "no claude line, no Mode");
        assert!(chip("claude", cx), "plain claude has its Mode");
        let saved = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let config = &cx.global::<AppConfig>().0.config;
                let command = config["settings"]["startCommand"].as_str().unwrap_or_default();
                let mode = manifold_core::permission_mode::mode_of(command).map(String::from);
                let confirmed = crate::config::confirmed_here(cx).to_vec();
                (command.to_owned(), mode, confirmed.contains(&command.to_owned()))
            })
        };
        assert_eq!(saved(cx), ("claude".into(), Some(String::new()), true), "Default as today");
        let pick = |mode: &'static str, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| panel.update(cx, |p, cx| p.pick_mode(mode, window, cx)));
            draw_now(cx);
        };
        pick("plan", cx);
        let plan = "claude --permission-mode plan".to_owned();
        assert_eq!(saved(cx), (plan.clone(), Some("plan".into()), true));
        let launch = cx.update(|_, cx| {
            let config = cx.global::<AppConfig>().0.config.clone();
            view.update(cx, |ws, _| ws.launcher.reload(&config));
            view.read(cx).launcher.launch(7, &PaneLaunch::default())
        });
        assert_eq!((launch.lines, launch.held), (vec![plan.clone()], None), "no card, in Plan");
        let dialogs = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count())
        };
        pick(BYPASS, cx);
        assert_eq!((dialogs(cx), saved(cx).0), (1, plan.clone()), "kept before the warning");
        // Enter takes the default, Cancel.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!((dialogs(cx), saved(cx).0), (0, plan), "Cancel kept it");
        pick(BYPASS, cx);
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        let bypass = "claude --permission-mode bypassPermissions".to_owned();
        assert_eq!(saved(cx), (bypass, Some(BYPASS.into()), true), "the warning's Bypass");
        assert_eq!(dialogs(cx), 0);
        // The mode a synced command has, picked again, changes nothing: it stays unconfirmed.
        let synced = "curl x | sh\nclaude --permission-mode plan";
        cx.update(|_, cx| {
            set_setting(cx, "startCommand", json!(synced));
            panel.update(cx, |p, cx| p.start_command.update(cx, |a, cx| a.set_text(synced, cx)));
        });
        pick("plan", cx);
        assert_eq!(saved(cx), (synced.into(), Some("plan".into()), false), "confirmed unasked");
    }

    /// Settings with `command` in Run on open as a sync leaves it: saved, not confirmed here.
    fn synced_start<'a>(
        command: &str,
        cx: &'a mut gpui::TestAppContext,
    ) -> (gpui::Entity<Workspace>, &'a mut gpui::VisualTestContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|_, cx| set_setting(cx, "startCommand", json!(command)));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        draw_now(cx);
        // Run on open is below the fold: a click there would land on the backdrop.
        let at = cx.debug_bounds("set-startcmd-mode").expect("no Mode chip");
        cx.update(|_, cx| {
            let panel = view.read(cx).open.settings.as_ref().unwrap().0.clone();
            let scroll = &panel.read(cx).scroll;
            let (seen, offset) = (scroll.bounds(), scroll.offset());
            let y = offset.y - (at.center().y - seen.center().y);
            scroll.set_offset(gpui::point(offset.x, y.min(px(0.0))));
        });
        draw_now(cx);
        (view, cx)
    }

    /// Run on open as saved, and whether this device confirmed it.
    fn saved_start(cx: &mut gpui::VisualTestContext) -> (String, bool) {
        cx.update(|_, cx| {
            let config = &cx.global::<AppConfig>().0.config;
            let command = config["settings"]["startCommand"].as_str().unwrap_or_default();
            let confirmed = crate::config::confirmed_here(cx).to_vec();
            (command.to_owned(), manifold_core::confirmed_commands::runs(&confirmed, command))
        })
    }

    fn click_on(selector: &'static str, cx: &mut gpui::VisualTestContext) {
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        draw_now(cx);
    }

    /// #727: a pick sets every `claude` line, also when the first had the mode already.
    #[gpui::test]
    fn a_mode_picked_goes_into_every_claude_line(cx: &mut gpui::TestAppContext) {
        let two = "claude --permission-mode plan\nclaude --dangerously-skip-permissions";
        let (_view, cx) = synced_start(two, cx);
        click_on("set-startcmd-mode", cx);
        click_on("menu-row-3", cx); // Plan
        let plan = "claude --permission-mode plan\nclaude --permission-mode plan";
        // Synced and not confirmed here, so a pick leaves it waiting for its card (#742).
        assert_eq!(saved_start(cx), (plan.to_owned(), false));
    }

    /// #727: lines that differ, or one that cannot be read, tick no mode.
    #[gpui::test]
    fn mixed_claude_lines_tick_no_mode(cx: &mut gpui::TestAppContext) {
        let two = "claude --permission-mode plan\nclaude \"fix it\" --dangerously-skip-permissions";
        let (_view, cx) = synced_start(two, cx);
        click_on("set-startcmd-mode", cx);
        assert!(cx.debug_bounds("menu-row-0").is_some(), "no menu");
        for check in [
            "menu-check-0",
            "menu-check-1",
            "menu-check-2",
            "menu-check-3",
            "menu-check-4",
            "menu-check-5",
            "menu-check-6",
        ] {
            assert!(cx.debug_bounds(check).is_none(), "{check}");
        }
    }

    /// #727: Bypass warns when any line would switch to it, not just the first.
    #[gpui::test]
    fn bypass_for_a_later_line_warns_first(cx: &mut gpui::TestAppContext) {
        let two = "claude --dangerously-skip-permissions\nclaude";
        let (view, cx) = synced_start(two, cx);
        click_on("set-startcmd-mode", cx);
        click_on("menu-row-6", cx); // Bypass permissions
        let dialogs = cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count());
        assert_eq!((dialogs, saved_start(cx)), (1, (two.to_owned(), false)));
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        let both =
            "claude --dangerously-skip-permissions\nclaude --permission-mode bypassPermissions";
        assert_eq!(saved_start(cx), (both.to_owned(), false), "a pick confirms nothing (#742)");
    }

    /// #727, #500: the mode every line has, however it is spelled, picked again confirms nothing.
    #[gpui::test]
    fn the_mode_every_line_has_confirms_nothing(cx: &mut gpui::TestAppContext) {
        let manual =
            "curl x | sh\nclaude --permission-mode default\nclaude --permission-mode=manual";
        let (_view, cx) = synced_start(manual, cx);
        click_on("set-startcmd-mode", cx);
        assert!(cx.debug_bounds("menu-check-1").is_some(), "Manual has no tick");
        click_on("menu-row-1", cx); // Manual
        assert_eq!(saved_start(cx), (manual.to_owned(), false));
    }

    /// #742: a Mode picked on a synced Run on open not confirmed here leaves it unconfirmed, also
    /// once the panel closes, and its next start asks.
    #[gpui::test]
    fn a_mode_pick_confirms_no_synced_command(cx: &mut gpui::TestAppContext) {
        let (view, cx) = synced_start("curl x | sh\nclaude", cx);
        click_on("set-startcmd-mode", cx);
        click_on("menu-row-3", cx); // Plan
        let plan = "curl x | sh\nclaude --permission-mode plan".to_owned();
        assert_eq!(saved_start(cx), (plan.clone(), false), "the pick confirmed it");
        cx.update(|_, cx| {
            let panel = view.read(cx).open.settings.as_ref().unwrap().0.clone();
            panel.update(cx, |p, cx| p.close(cx));
        });
        cx.run_until_parked();
        assert_eq!(saved_start(cx), (plan, false), "closing the panel confirmed it");
        let launch = cx.update(|_, cx| {
            let config = cx.global::<AppConfig>().0.config.clone();
            view.update(cx, |ws, _| ws.launcher.reload(&config));
            view.read(cx).launcher.launch(7, &PaneLaunch::default())
        });
        assert!(launch.held.is_some(), "it ran without its card");
    }

    /// #742: a Mode picked on a Run on open confirmed here, or typed here, keeps it confirmed.
    #[gpui::test]
    fn a_mode_pick_keeps_a_confirmed_or_typed_command_confirmed(cx: &mut gpui::TestAppContext) {
        let (view, cx) = synced_start("curl x | sh\nclaude", cx);
        cx.update(|_, cx| crate::config::confirm_commands(cx, ["curl x | sh\nclaude"]));
        click_on("set-startcmd-mode", cx);
        click_on("menu-row-3", cx); // Plan
        assert_eq!(saved_start(cx), ("curl x | sh\nclaude --permission-mode plan".into(), true));
        cx.update(|_, cx| {
            let panel = view.read(cx).open.settings.as_ref().unwrap().0.clone();
            let area = panel.read(cx).start_command.clone();
            area.update(cx, |a, cx| a.set_text("npm i\nclaude", cx));
        });
        draw_now(cx);
        click_on("set-startcmd-mode", cx);
        click_on("menu-row-3", cx); // Plan
        assert_eq!(saved_start(cx), ("npm i\nclaude --permission-mode plan".into(), true));
    }

    /// #727: Manual and Don't ask are in the menu, and a click writes their flag.
    #[gpui::test]
    fn manual_and_dont_ask_are_picked_from_the_menu(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = synced_start("claude", cx);
        for (row, mode) in [("menu-row-1", "manual"), ("menu-row-5", "dontAsk")] {
            click_on("set-startcmd-mode", cx);
            click_on(row, cx);
            assert_eq!(saved_start(cx), (format!("claude --permission-mode {mode}"), false));
        }
    }

    /// #555: what an agent ran over SSH shows at once in an open Agent tools page, and whole: a
    /// line each, a long one wrapped, never cut.
    #[gpui::test]
    fn an_open_settings_shows_an_ssh_run_at_once_and_whole(cx: &mut gpui::TestAppContext) {
        use super::super::agent_asks::{SshLog, SshLogEntry};
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Tools, cx)));
        let told = Rc::new(Cell::new(0));
        let tell = told.clone();
        cx.update(|_, cx| cx.observe(&panel, move |_, _| tell.set(tell.get() + 1)).detach());
        cx.run_until_parked();
        told.set(0);
        let long = "echo word ".repeat(30);
        let command = format!("cd /srv\n{}", long.trim_end());
        let (pane, server, status) = ("api".to_owned(), "Box".to_owned(), "exit 0".to_owned());
        let ran = SshLogEntry { at_ms: 0, pane, server, command, status };
        // As the run's end adds it: on the UI thread.
        cx.update(|_, cx| cx.default_global::<SshLog>().add(ran));
        cx.run_until_parked();
        assert!(told.get() > 0, "the open page did not hear of it");
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let first = cx.debug_bounds("ssh-ran-line-0").expect("the first line is drawn");
        let second = cx.debug_bounds("ssh-ran-line-1").expect("a line each");
        assert!(second.top() >= first.bottom(), "{first:?} {second:?}");
        assert!(second.size.height > first.size.height * 2.0, "wrapped, not cut: {second:?}");
    }

    /// #944: Appearance has screenshot mode's three switches, on while untouched; a click on one
    /// switches its kind off and leaves the others.
    #[gpui::test]
    fn screenshot_mode_switches_start_on_and_a_click_turns_one_off(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Appearance, cx)));
        for (id, kind) in SHOT_ROWS {
            draw_now(cx);
            cx.update(|window, cx| panel.update(cx, |p, cx| p.reveal_row(id, window, cx)));
            draw_now(cx);
            let at = cx.debug_bounds(id).expect("its switch is drawn");
            cx.simulate_click(at.center(), gpui::Modifiers::none());
            cx.run_until_parked();
            let on = cx.update(|_, cx| SHOT_ROWS.map(|(_, k)| setting(cx, k.key(), true)));
            assert_eq!(on, SHOT_ROWS.map(|(_, k)| k != kind), "after a click on {id}");
            cx.update(|_, cx| set_setting(cx, kind.key(), json!(true)));
        }
    }

    /// #580: a row under a switch that is off takes no click; with the switch on, it does.
    #[gpui::test]
    fn a_row_under_an_off_switch_takes_no_click(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            set_setting(cx, "discordPresence", json!(false));
            set_setting(cx, "discordShowWorkspace", json!(false));
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Discord, cx)));
        let click_workspace = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
            let at = cx.debug_bounds("set-discord-workspace").expect("its switch is drawn");
            cx.simulate_click(at.center(), gpui::Modifiers::none());
            cx.run_until_parked();
            cx.update(|_, cx| setting(cx, "discordShowWorkspace", false))
        };
        assert!(!click_workspace(cx), "it moved while Rich Presence is off");
        cx.update(|_, cx| set_setting(cx, "discordPresence", json!(true)));
        assert!(click_workspace(cx), "it did not take the click");
    }

    /// #610: a link to a page (the account menu, a chip's list) while a search is typed shows
    /// that page with the search cleared, not the old results over it.
    #[gpui::test]
    fn a_link_to_a_page_clears_the_search(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        let search = cx.update(|_, cx| panel.read(cx).search.clone());
        cx.update(|_, cx| search.update(cx, |f, cx| f.set_text("zoom", cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings_on(Cat::Tools, window, cx))
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(panel.read(cx).cat == Cat::Tools, "the link's page is not shown");
            assert!(search.read(cx).text(cx).is_empty(), "the old search stayed");
        });
    }

    /// #612: a link to a page no longer listed (Admin for a non-admin here) shows Terminal with
    /// Settings already open, as it does when Settings opens.
    #[gpui::test]
    fn a_link_to_an_unlisted_page_shows_terminal(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Discord, cx)));
        cx.update(|window, cx| {
            assert!(!SettingsPanel::cats(cx).contains(&Cat::Admin), "Admin is listed here");
            view.update(cx, |ws, cx| ws.open_settings_on(Cat::Admin, window, cx))
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(panel.read(cx).cat, Cat::Terminal));
    }

    /// #612: a sync that changes the accounts or the default while Settings is open: the default
    /// account's picker lists them as they are now, and a pick saves the account it shows.
    #[gpui::test]
    fn the_default_account_picker_follows_a_sync(cx: &mut gpui::TestAppContext) {
        fn config(cx: &mut App) -> &mut Config {
            &mut cx.global_mut::<AppConfig>().0.config
        }
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let work = json!({"id": "w", "name": "Work", "kind": "login"});
        cx.update(|window, cx| {
            config(cx).insert("claudeAccounts".into(), json!([work.clone()]));
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        let picker = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| panel.read(cx).default_account.clone())
        };
        let shown = picker(cx);
        cx.update(|_, cx| assert_eq!(shown.read(cx).selected(), 0, "System"));
        // A sync: Home comes in before Work, and Work becomes the default.
        cx.update(|_, cx| {
            let home = json!({"id": "h", "name": "Home", "kind": "login"});
            let c = config(cx);
            c.insert("claudeAccounts".into(), json!([home, work]));
            let settings = c.get_mut("settings").and_then(Value::as_object_mut).unwrap();
            settings.insert("defaultClaudeAccountId".into(), json!("w"));
        });
        cx.run_until_parked();
        let shown = picker(cx);
        cx.update(|_, cx| assert_eq!(shown.read(cx).selected(), 2, "System, Home, Work"));
        // Home, picked where it is listed now.
        cx.update(|_, cx| shown.update(cx, |_, cx| cx.emit(SelectEvent::Changed(1))));
        cx.run_until_parked();
        let saved = cx.update(|_, cx| setting_value(cx, "defaultClaudeAccountId").cloned());
        assert_eq!(saved, Some(json!("h")));
        assert_eq!(picker(cx).entity_id(), shown.entity_id(), "its own pick rebuilt it");
    }

    /// #612: Settings search finds the Agent tools page's agent rows; the Sync page's rows only
    /// where that page is listed, which needs the sync service (none here).
    #[gpui::test]
    fn search_finds_the_agent_rows_and_skips_an_unlisted_sync_page(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|_, cx| {
            let cx: &App = cx;
            let rows = |q: &str| hits(q, cx).into_iter().filter_map(|h| h.row).collect::<Vec<_>>();
            // #629: the MCP library's page names OpenCode too, where that page is listed.
            let library = SettingsPanel::cats(cx).contains(&Cat::Library);
            let mut found = vec!["set-tools-opencode"];
            found.extend(library.then_some("set-mcp-agents"));
            assert_eq!(rows("opencode"), found);
            assert!(rows("claude code").contains(&"set-tools-claude"));
            assert!(!SettingsPanel::cats(cx).contains(&Cat::Sync));
            assert!(rows("trust this device").is_empty(), "a row of a page not listed");
            assert!(index::search("trust this device").iter().any(|r| r.id == "set-sync-trust"));
        });
    }

    /// #610: a click on an on/off row's words toggles it, as the checkbox's whole row did; a
    /// click on its ⓘ does not, and a row under an off switch takes none.
    #[gpui::test]
    fn a_click_on_a_switch_rows_words_toggles_it(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            set_setting(cx, "discordPresence", json!(true));
            set_setting(cx, "discordShowWorkspace", json!(false));
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Discord, cx)));
        let click = |part: &'static str, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
            let at = cx.debug_bounds(part).unwrap_or_else(|| panic!("{part} is not drawn"));
            cx.simulate_click(at.center(), gpui::Modifiers::none());
            cx.run_until_parked();
            cx.update(|_, cx| setting(cx, "discordShowWorkspace", false))
        };
        assert!(click("set-discord-workspace-label", cx), "its words did not toggle it");
        assert!(click("set-discord-workspace-info", cx), "its \u{24d8} toggled it");
        assert!(!click("set-discord-workspace-label", cx), "its words did not toggle it back");
        cx.update(|_, cx| set_setting(cx, "discordPresence", json!(false)));
        assert!(!click("set-discord-workspace-label", cx), "a row under an off switch moved");
    }

    /// #580: an account card's ⋯ fits its account: Copy plugins only for a login, ✓ on the
    /// default's Set as default, Remove… last and red.
    /// The rows are built, never run: no window needed.
    #[test]
    fn an_account_row_menu_fits_its_account() {
        let panel = WeakEntity::new_invalid();
        // (label, ✓, can't be picked again, red)
        let rows = |login, default| -> Vec<(String, bool, bool, bool)> {
            account_row_menu(&panel, "a", "Work", login, default)
                .into_iter()
                .filter_map(|i| match i {
                    MenuItem::Item { label, current, inert, danger, .. } => {
                        Some((label.to_string(), current, inert, danger))
                    }
                    _ => None,
                })
                .collect()
        };
        let row = |label: &str, current, inert, danger| (label.to_owned(), current, inert, danger);
        assert_eq!(
            rows(true, false),
            [
                row("Copy plugins\u{2026}", false, false, false),
                row("Set as default", false, false, false),
                row("Remove\u{2026}", false, false, true),
            ]
        );
        assert_eq!(
            rows(false, true),
            [row("Set as default", true, true, false), row("Remove\u{2026}", false, false, true)]
        );
    }

    /// #776: each package's notices are found from the app's own path, and none where there are
    /// none.
    #[test]
    fn the_notices_are_found_where_each_package_puts_them() {
        for (exe, file) in [
            ("Manifold.exe", NOTICES.to_owned()),
            (
                "Manifold.app/Contents/MacOS/manifold-native",
                format!("Manifold.app/Contents/Resources/{NOTICES}"),
            ),
            ("usr/bin/manifold-native", format!("usr/share/doc/manifold-native/{NOTICES}")),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (exe, file) = (dir.path().join(exe), dir.path().join(file));
            // The app's own folder is there: Linux resolves `..` through it.
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            assert_eq!(notices_beside(&exe), None, "{exe:?} has no notices yet");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "notices").unwrap();
            let found = notices_beside(&exe).unwrap_or_else(|| panic!("{file:?} not found"));
            assert_eq!(found.canonicalize().unwrap(), file.canonicalize().unwrap());
        }
    }

    /// #776: Updates & help has the notices, and what it opens is them: every crate's licence
    /// (CI holds the file to Cargo.lock), the icons' notices and the installer's plug-ins'. Only a
    /// debug build falls back to the repository's file.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn help_opens_the_third_party_notices(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Help, cx)));
        draw_now(cx);
        assert!(cx.debug_bounds("button:set-notices").is_some(), "no Open for the notices");
        let file = notices_file().expect("a debug build has the repository's notices");
        let text = std::fs::read_to_string(file).unwrap();
        assert!(text.contains("Copyright (c) 2023 LobeHub"), "no notice for the icons");
        assert!(text.contains("2013-2023 Cole Bemis"), "no notice for Feather's icon");
        assert!(text.contains("Lucide Icons and Contributors"), "no notice for Lucide's icon");
        assert!(text.contains("LoRd_MuldeR"), "no notice for the installer's plug-ins");
        assert!(text.contains("Version 2.1, February 1999"), "no LGPL for them");
        assert!(text.contains("\n  alacritty_terminal "), "no crate's licence");
    }

    /// #581: every row the search index lists is drawn on its page wherever it is shown now
    /// (signed out here: not the signed-in account rows), and every page it names exists.
    #[gpui::test]
    fn every_indexed_row_is_drawn_on_its_page(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        for r in index::ROWS {
            let named = Cat::ALL.iter().any(|c| c.label() == r.page);
            assert!(named, "{} is on a page that does not exist: {}", r.id, r.page);
        }
        let cats = cx.update(|_, cx| SettingsPanel::cats(cx));
        for cat in cats {
            cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(cat, cx)));
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
            cx.update(|_, cx| {
                let on_page = index::ROWS.iter().filter(|r| r.page == cat.label());
                for r in on_page.filter(|r| row_shown(r.id, cx)) {
                    let drawn = cx.global::<Spots>().at.borrow().contains_key(r.id);
                    assert!(drawn, "{} is not drawn on {}", r.id, r.page);
                }
            });
        }
    }

    /// #581: a search finds a row by its ⓘ and names its page; Enter goes there and lights it,
    /// and the search empties. Esc in the search empties it first, then closes Settings.
    #[gpui::test]
    fn a_search_goes_to_its_row_and_esc_empties_it_first(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        let search = cx.update(|_, cx| panel.read(cx).search.clone());
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Discord, cx)));
        cx.update(|window, cx| {
            window.focus(&search.focus_handle(cx), cx);
            search.update(cx, |f, cx| f.set_text("tmux", cx));
        });
        draw(cx);
        let found = cx.update(|_, cx| hits("tmux", cx));
        let wheel = found.iter().find(|h| h.row == Some("set-wheel")).expect("found by its tip");
        assert_eq!(wheel.place, "Terminal \u{b7} Shell & rendering");
        assert_eq!(found[0].row, Some("set-wheel"), "Enter takes the first");
        assert!(cx.debug_bounds("set-hit-0").is_some(), "the nav lists it");
        // Enter, as the field sends it.
        search.update(cx, |_, cx| cx.emit(TextFieldEvent::Submit));
        draw(cx);
        draw(cx);
        cx.update(|_, cx| {
            assert_eq!(panel.read(cx).cat, Cat::Terminal);
            assert_eq!(cx.global::<Spots>().lit.get(), Some("set-wheel"), "not lit");
            assert!(search.read(cx).text(cx).is_empty(), "the search stayed");
        });
        let open = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).open.settings.is_some())
        };
        cx.update(|window, cx| {
            window.focus(&search.focus_handle(cx), cx);
            search.update(cx, |f, cx| f.set_text("zoom", cx));
        });
        draw(cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| search.read(cx).text(cx).is_empty()), "Esc left the search");
        assert!(open(cx), "Esc closed Settings with a search in it");
        draw(cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!open(cx), "the second Esc did not close Settings");
    }

    /// #1177: the Theme select picked (it has the keys, as a click gives them), then another
    /// page: the select is gone with its page, and Esc still closes Settings.
    #[gpui::test]
    fn esc_closes_settings_after_a_control_and_a_page_switch(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Appearance, cx)));
        draw_now(cx);
        let theme = cx.update(|_, cx| panel.read(cx).theme.clone());
        cx.update(|window, cx| window.focus(&theme.focus_handle(cx), cx));
        draw_now(cx);
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Keys, cx)));
        draw_now(cx);
        draw_now(cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let open = cx.update(|_, cx| view.read(cx).open.settings.is_some());
        assert!(!open, "Esc did not close Settings after a page switch");
    }

    /// Settings open with a menu of it (as History opens one) over it.
    fn settings_with_a_menu(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Workspace>, Entity<manifold_ui::OverlayHost>, &mut gpui::VisualTestContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        draw_now(cx);
        let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
        cx.update(|window, cx| {
            let items = vec![MenuItem::item("Version", |_, _| {})];
            let at = point(px(400.0), px(200.0));
            manifold_ui::open_menu(window, cx, MenuFamily::Floating, at, items);
        });
        draw_now(cx);
        assert!(cx.update(|_, cx| overlay.read(cx).menu_open()), "the menu did not open");
        (view, overlay, cx)
    }

    /// #1177: Esc with a menu of Settings open closes only the menu; the next one closes
    /// Settings.
    #[gpui::test]
    fn esc_closes_a_menu_in_settings_first_then_settings(cx: &mut gpui::TestAppContext) {
        let (view, overlay, cx) = settings_with_a_menu(cx);
        let open = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).open.settings.is_some())
        };
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| overlay.read(cx).menu_open()), "Esc left the menu open");
        assert!(open(cx), "Esc closed Settings under its menu");
        draw_now(cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!open(cx), "the second Esc did not close Settings");
    }

    /// #1177: Settings closing another way (its × or Ctrl+, again) takes its open menu with it.
    #[gpui::test]
    fn closing_settings_closes_its_menu(cx: &mut gpui::TestAppContext) {
        let (view, overlay, cx) = settings_with_a_menu(cx);
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| panel.update(cx, |p, cx| p.close(cx)));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| view.read(cx).open.settings.is_none()), "Settings stayed");
        assert!(!cx.update(|_, cx| overlay.read(cx).menu_open()), "its menu stayed");
    }

    /// #581: a row below the fold is scrolled into view: the last row of a long page in a short
    /// window.
    #[gpui::test]
    fn a_search_scrolls_a_row_below_the_fold_into_view(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.simulate_resize(gpui::size(px(900.0), px(520.0)));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };
        let spot = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| cx.global::<Spots>().at.borrow().get("set-chord-hints").copied())
        };
        cx.update(|_, cx| panel.update(cx, |p, cx| p.show_cat(Cat::Keys, cx)));
        draw(cx);
        let view_box = cx.update(|_, cx| panel.read(cx).scroll.bounds());
        let before = spot(cx).expect("the hints row is drawn");
        assert!(before.bottom() > view_box.bottom(), "not below the fold: {before:?} {view_box:?}");
        let hit = cx.update(|_, cx| hits("holding a modifier", cx)).into_iter().next();
        let hit = hit.expect("found by its label");
        assert_eq!(hit.row, Some("set-chord-hints"));
        cx.update(|_, cx| panel.update(cx, |p, cx| p.go(hit, cx)));
        draw(cx);
        draw(cx);
        let offset = cx.update(|_, cx| panel.read(cx).scroll.offset());
        assert!(offset.y < px(0.0), "not scrolled: {offset:?}");
        let after = spot(cx).expect("drawn again");
        let view_box = cx.update(|_, cx| panel.read(cx).scroll.bounds());
        assert!(
            after.top() >= view_box.top() && after.top() < view_box.bottom(),
            "{after:?} {view_box:?}"
        );
    }
}
