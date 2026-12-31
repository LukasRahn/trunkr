//! The settings panel: Ctrl+, lays a card over the window, the categories on its left and the
//! chosen one's rows on its right. A change is saved at once (no Save button), and the window takes
//! it over while it runs ([`Workspace::settings_changed`]). Esc, the ✕, Ctrl+, again or a press
//! beside the card closes it.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Action, AnyElement, AnyWindowHandle, App, Bounds, ClickEvent, Context, Div, Entity,
    EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, KeyDownEvent, MouseButton,
    MouseDownEvent, Pixels, Point, ScrollHandle, SharedString, Stateful, Subscription, Task,
    WeakEntity, WeakFocusHandle, Window, actions, canvas, div, prelude::*, px, relative,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use trunkr_account::AuthStatus;
use trunkr_account::copy::SyncShown;
use trunkr_config::repair::Config;
use trunkr_core::agent_tools::InCodex;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::flags::Flags;
use trunkr_core::keybindings::Action as KeyAction;
use trunkr_core::shell::PaneLaunch;
use trunkr_core::typeahead::TypeAhead;
use trunkr_pulse::bell::Target;
use trunkr_ui::motion::{self, Curve, Side};
use trunkr_ui::text_input_actions::{Down, Up};
use trunkr_ui::{
    HoverLook, Hovering, IconButton, IconKind, Pressed, Problem, RowKey, ScrollArea, Select,
    SelectEvent, Size, TextArea, TextField, TextFieldEvent, TextFieldOptions, Tip, chrome,
    focus_visible, hovering, hsla, row_ring, shadow, tabbing_in, ui_font,
};
use trunkr_update::status::Phase;

use super::{Message, Workspace};
use crate::config::{AppConfig, set_setting, setting, setting_value};
use crate::icons;

mod account_store;
mod add_account;
mod agents;
mod appearance;
mod discord;
pub(super) mod forwards;
mod gallery_themes;
mod help;
mod keys;
mod keystore;
mod needs_you;
mod rows;
mod search;
pub(super) mod ssh;
mod ssh_sessions;
mod terminal;
mod terminal_text;
#[cfg(test)]
mod tests;
mod theme_history;
mod theme_lift;
mod theme_tiles;
mod theme_window;
mod tools;

pub(super) use agents::{FAILOVER, Freedom, choose_mode, freedoms, install_link};
pub(super) use appearance::{ThemePick, cat_row, colours, theme_rows, use_theme};
pub(super) use needs_you::alert_rows;
use rows::Spots;
pub(super) use rows::{
    card, cards, check, fold_box, fold_row, heading, icheck, irow, more, note_row, row, row_box,
    section, spot, value,
};
pub(crate) use search::found_settings;
pub(super) use terminal::{font_row, keep_row, keeps_terminals};
pub(super) use theme_tiles::{Shelf, Take, columns, theme_groups};
#[cfg(test)]
pub(super) use tools::seal_allow;
pub(super) use tools::{allow_sealed, servers_trusted, trust_servers};

actions!(workspace, [OpenSettings]);
// Settings on one page, for the account menu's links (#579) and a script.
actions!(settings, [OpenAccountSettings, OpenSyncSettings, OpenAdminSettings]);
// `--actions settings::NextPage` steps through the categories, for a screenshot;
// `settings::AddSshProfile` and `settings::AddSshGroup` open the SSH page's dialogs.
actions!(settings, [Close, NextPage, AddSshProfile, AddSshGroup, ClearSearch]);
// Agent tools, where the Library's row of Trunkr's own tools leads, and Appearance, where the
// gallery's themes are (#942).
actions!(settings, [OpenToolsSettings, OpenGalleryThemes]);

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
/// The header's height.
const HEAD_H: f32 = 56.0;
const SEARCH_CONTEXT: &str = "SettingsSearch";
/// The card at its widest and highest: a page's rows and their controls stay within one glance.
const CARD_W: f32 = 1040.0;
const CARD_H: f32 = 900.0;
/// The nav's width, and in a card narrower than [`NARROW`] that of both the nav and the page's
/// edges.
const NAV_W: f32 = 232.0;
const NAV_W_NARROW: f32 = 184.0;
const NARROW: f32 = 760.0;
/// A page's rows are never wider than this.
const PAGE_W: f32 = 720.0;
/// A nav row's height.
const NAV_ROW_H: f32 = 36.0;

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

/// A Settings page (#577). In the nav in this order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Cat {
    Terminal,
    Appearance,
    Keys,
    /// The agents, their permissions and accounts, and what tells the user that one waits.
    Agents,
    /// The agent tools (#472), in a build that has them.
    Tools,
    /// SSH profiles, their groups, and port forwards.
    Servers,
    /// The Trunkr account, Sync and Discord.
    Account,
    /// Version, updates, what's new, a bug report.
    Help,
    /// Listed only for an admin.
    Admin,
}

/// A section the rest of the app leads to: its page, its name as a message gives it
/// ([`trunkr_pulse::bell::Target::Page`]) and where it starts ([`rows::section`]).
const SECTIONS: [(Cat, &str, &str); 3] = [
    (Cat::Servers, forwards::TITLE, forwards::SECTION),
    (Cat::Account, "Sync", SYNC_SECTION),
    (Cat::Account, "Discord", discord::SECTION),
];

/// Where the Account page's Sync starts.
pub(super) const SYNC_SECTION: &str = "sec-sync";

impl Cat {
    const ALL: [Cat; 9] = [
        Cat::Terminal,
        Cat::Appearance,
        Cat::Keys,
        Cat::Agents,
        Cat::Tools,
        Cat::Servers,
        Cat::Account,
        Cat::Help,
        Cat::Admin,
    ];

    fn label(self) -> &'static str {
        match self {
            Cat::Terminal => "Terminal",
            Cat::Appearance => "Appearance",
            Cat::Keys => "Keyboard",
            Cat::Agents => "Agents",
            Cat::Tools => "Agent tools",
            Cat::Servers => "Servers",
            Cat::Account => "Account",
            Cat::Help => "Updates & help",
            Cat::Admin => "Admin",
        }
    }

    /// The line under the page's title.
    fn description(self) -> &'static str {
        match self {
            Cat::Terminal => "Shell, font, scrolling and the clipboard.",
            Cat::Appearance => "Theme, pane headers and motion.",
            Cat::Keys => "Click a shortcut to change it.",
            Cat::Agents => "Their accounts, what they may do, and how they reach you.",
            Cat::Tools => "What agents can ask Trunkr for.",
            Cat::Servers => "Computers you reach over SSH, groups of them, and port forwards.",
            Cat::Account => "Your Trunkr account, Sync and Discord.",
            Cat::Help => "Version, updates and help.",
            Cat::Admin => "Disable an account or sign it out.",
        }
    }

    /// The nav's group: a gap stands between two of them.
    fn group(self) -> u8 {
        match self {
            Cat::Terminal | Cat::Appearance | Cat::Keys => 0,
            Cat::Agents | Cat::Tools | Cat::Servers => 1,
            Cat::Account | Cat::Help | Cat::Admin => 2,
        }
    }

    fn icon(self) -> &'static [u8] {
        match self {
            Cat::Terminal => icons::NAV_TERMINAL,
            Cat::Appearance => icons::NAV_APPEARANCE,
            Cat::Keys => icons::NAV_KEYS,
            Cat::Agents => icons::NAV_AGENTS,
            Cat::Tools => icons::NAV_TOOLS,
            Cat::Servers => icons::NAV_SSH,
            Cat::Account => icons::NAV_ACCOUNT,
            Cat::Help => icons::NAV_HELP,
            Cat::Admin => icons::NAV_ADMIN,
        }
    }
}

/// The icon of the page `label` names.
pub(crate) fn page_icon(label: &str) -> &'static [u8] {
    Cat::ALL.into_iter().find(|cat| cat.label() == label).map_or(icons::GEAR, Cat::icon)
}

pub(super) enum SettingsEvent {
    Closed,
    /// An account's Sign in: the panel closes and a tab runs the agent's own.
    SignIn(agents::SignIn),
    /// An agent's Update: the panel closes and a tab runs its maker's own command.
    Update(&'static trunkr_core::agents::AgentDef, String),
    /// Updates & help's "Restart & update": the panel closes and the restart is asked.
    RestartToUpdate,
    /// The introduction again, and its tour of the window.
    FirstSteps,
    Tour,
    /// A search found the Library, which is a page of the window.
    Library,
    /// A server's "Open terminal": a tab on it.
    Server(super::OpenSsh),
    /// A group's "Open terminals": a tab with its name and a pane on each of these.
    Servers(String, Vec<(Value, String)>),
    /// Its "Add project there…", by its id.
    ProjectOn(String),
}

pub(super) struct SettingsPanel {
    focus: FocusHandle,
    /// The pages down the left, one Tab stop: the arrows turn them.
    nav: FocusHandle,
    /// Where the focus was before the panel took it.
    restore: Option<WeakFocusHandle>,
    /// The page shown.
    pub(super) cat: Cat,
    /// What went wrong on it ([`page_failed`]), until its next press.
    problem: Problem,
    scroll: ScrollHandle,
    shell: Entity<Select>,
    terminal_text: terminal_text::TerminalText,
    /// The themes' tiles, one Tab stop, and the one the arrows went to.
    themes: FocusHandle,
    theme_key: Option<ThemePick>,
    theme_typed: TypeAhead,
    /// The theme a search found last.
    theme_found: Option<ThemePick>,
    /// All of the user's theme files show, however many.
    all_themes: bool,
    start_command: Entity<TextArea>,
    /// What `start_command` showed when the panel opened ([`crate::config::confirm_typed`]).
    shown_start: String,
    /// The action whose row records a new chord, while one does, and why it took the last one not.
    recording: Option<KeyAction>,
    /// What had the keyboard before it: that row's shortcut.
    recording_from: Option<FocusHandle>,
    refused: Option<String>,
    /// The action that just lost its chord to another one.
    emptied: Option<KeyAction>,
    /// The user's own shortcuts from before Reset all, for its Undo.
    chords_before: Option<Value>,
    /// Search (#581): the field on top of the nav, and the row a pick goes to once it is drawn.
    search: Entity<TextField>,
    /// Which of its hits is marked.
    hit: usize,
    nav_scroll: ScrollHandle,
    /// The page has changed: its row comes into view with the list's next frame.
    nav_shows: Rc<Cell<bool>>,
    reveal: Option<&'static str>,
    /// The keystore opens: API keys and SSH passwords can be stored.
    keystore: bool,
    /// While the Account page is up, Discord's status line follows the connection.
    _discord_status: Option<Task<()>>,
    /// The Agents page, only while it shows: it looks at the accounts' logins then.
    agents: Option<Entity<agents::AgentsPage>>,
    /// The Admin page, made when it first shows.
    admin: Option<Entity<super::settings_admin::AdminPage>>,
    /// Appearance's gallery of themes (#942, flag `GALLERY`), made when that page first shows.
    gallery: Option<Entity<gallery_themes::GalleryThemes>>,
    /// The Trunkr account with its sign-in methods and devices (#634), made when it first shows.
    account_page: Option<Entity<super::settings_account::AccountPage>>,
    /// Whether Codex's config has Trunkr's tools: read when Agent tools shows, and after a click.
    codex: InCodex,
    /// Port forwards' list and editor (#393), made when Servers first shows; the workspace keeps it
    /// while the panel is closed.
    forwards: Option<Entity<forwards::ForwardsEditor>>,
    /// Where the user goes once they gave up the edits of a port forward, about which they are asked.
    leaving: Option<Leaving>,
    window: AnyWindowHandle,
    /// "What this device syncs" is unfolded.
    sync_open: bool,
    /// The window's workspace: which tmux sessions its panes use (a profile's Kept terminals).
    workspace: WeakEntity<Workspace>,
    /// The remote tmux sessions listed under a keep-alive profile.
    ssh_sessions: Option<ssh_sessions::SshSessions>,
    _subscriptions: Vec<Subscription>,
}

type Leaving = Box<dyn FnOnce(&mut SettingsPanel, &mut Context<SettingsPanel>)>;

impl EventEmitter<SettingsEvent> for SettingsPanel {}

impl Focusable for SettingsPanel {
    /// The search.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The shell Settings name, the system's own without one.
fn picked_shell(cx: &App) -> String {
    let named = setting_value(cx, "shell").and_then(Value::as_str);
    named.filter(|kind| !kind.is_empty()).unwrap_or("system").to_owned()
}

pub(super) fn config_of(cx: &App) -> Option<&Config> {
    cx.try_global::<AppConfig>().map(|c| &c.0.config)
}

impl SettingsPanel {
    pub(super) fn new(
        workspace: WeakEntity<Workspace>,
        shells: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let restore = window.focused(cx).map(|h| h.downgrade());
        let current = picked_shell(cx);
        let at = shells.iter().position(|(kind, _)| *kind == current).unwrap_or(0);
        let (shells, labels): (Vec<_>, Vec<_>) =
            shells.into_iter().map(|(kind, label)| (kind, SharedString::from(label))).unzip();
        let shell = cx.new(|cx| Select::new(Size::Compact, labels, at, cx));
        let start = setting_value(cx, "startCommand").and_then(Value::as_str).unwrap_or_default();
        let start = start.to_owned();
        let start_command = cx.new(|cx| {
            let area = TextArea::new(3, &start, cx);
            let mut area = area.look(trunkr_ui::AreaLook::Settings);
            area.set_placeholder(crate::wizard::COMMANDS_EXAMPLE.into(), cx);
            area
        });
        let shown_start = start_command.read(cx).text(cx).to_string();
        // A panel closed within a highlight's moment left it set: never carried into this one.
        cx.default_global::<Spots>().lit.set(None);
        let search = cx.new(|cx| {
            let placeholder = "Search settings".into();
            TextField::new(
                TextFieldOptions { size: Size::Compact, placeholder, ..Default::default() },
                cx,
            )
        });
        window.focus(&search.focus_handle(cx), cx);
        let subscriptions = vec![
            cx.subscribe(&shell, move |_, _, SelectEvent::Changed(i), cx| {
                if let Some(kind) = shells.get(*i) {
                    set_setting(cx, "shell", json!(kind));
                }
            }),
            // Run on open's Mode chip comes and goes with a `claude` line (#681).
            cx.subscribe(&start_command, |_, _, e: &TextFieldEvent, cx| {
                if *e == TextFieldEvent::Changed {
                    cx.notify();
                }
            }),
            // Typing filters the nav; Enter goes to the marked result, the first at first.
            cx.subscribe(&search, |this, _, e: &TextFieldEvent, cx| match e {
                TextFieldEvent::Changed => {
                    this.hit = 0;
                    this.nav_scroll.scroll_to_item(0);
                    cx.notify();
                }
                TextFieldEvent::Submit => {
                    if let Some(hit) = this.marked_hit(cx) {
                        this.go(hit, cx);
                    }
                }
            }),
            // Every save shows at once: this panel's, a sync's, the zoom's.
            cx.observe_global::<AppConfig>(|this, cx| {
                this.follow_start_command(cx);
                cx.notify();
            }),
            // A theme file written, fixed or deleted while the panel is open (#815).
            cx.observe_global::<crate::theme_files::ThemeFiles>(|_, cx| cx.notify()),
            // A recording row never outlives the window's focus: the next chord would bind unasked.
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.end_recording(window, cx);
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
        ];
        SettingsPanel {
            focus: cx.focus_handle(),
            nav: cx.focus_handle().tab_stop(true),
            restore,
            cat: Cat::Terminal,
            problem: Problem::default(),
            scroll: ScrollHandle::new(),
            shell,
            terminal_text: terminal_text::TerminalText::new(cx),
            themes: cx.focus_handle().tab_stop(true),
            theme_key: None,
            theme_typed: TypeAhead::new(),
            theme_found: None,
            all_themes: false,
            start_command,
            shown_start,
            recording: None,
            recording_from: None,
            refused: None,
            emptied: None,
            chords_before: None,
            search,
            hit: 0,
            nav_scroll: ScrollHandle::new(),
            nav_shows: Rc::default(),
            reveal: None,
            keystore: keystore::available(cx),
            _discord_status: None,
            agents: None,
            admin: None,
            gallery: None,
            account_page: None,
            codex: InCodex::Missing,
            forwards: None,
            leaving: None,
            window: window.window_handle(),
            sync_open: false,
            workspace,
            ssh_sessions: None,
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
        self.once_left(cx, |this, cx| {
            this.commit_start_command(cx);
            cx.emit(event);
        });
    }

    /// `then`, which leaves the page: at once, but for a port forward with changes that are not saved
    /// only after the user's Discard.
    fn once_left(
        &mut self,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let edited = |e: &Entity<forwards::ForwardsEditor>| e.read(cx).has_edits(cx);
        if self.cat != Cat::Servers || !self.forwards.as_ref().is_some_and(edited) {
            return then(self, cx);
        }
        // The question that is up is this one's too.
        if self.leaving.replace(Box::new(then)).is_some() {
            return;
        }
        let (me, window) = (cx.weak_entity(), self.window);
        cx.defer(move |cx| {
            let answered = move |yes: bool, window: &mut Window, cx: &mut App| {
                // The question gives the keyboard back first.
                window.defer(cx, move |_, cx| {
                    let _ = me.update(cx, |this, cx| this.answered_leaving(yes, cx));
                });
            };
            let _ = window.update(cx, |_, window, cx| forwards::ask_discard(window, cx, answered));
        });
    }

    fn answered_leaving(&mut self, yes: bool, cx: &mut Context<Self>) {
        let Some(then) = self.leaving.take().filter(|_| yes) else { return };
        if let Some(editor) = self.forwards.clone() {
            editor.update(cx, |editor, cx| editor.drop_edits(cx));
        }
        then(self, cx);
    }

    /// Whether a row of the Keys page waits for a chord: the way back's key is that chord then.
    pub(super) fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    /// The pages listed: Agent tools in a build with them, Admin only for an admin (the server
    /// checks every call anyway).
    pub(super) fn cats(cx: &App) -> Vec<Cat> {
        let flags = Flags::this_build();
        let admin = crate::account::state(cx).is_admin;
        Cat::ALL
            .into_iter()
            .filter(|cat| match cat {
                Cat::Tools => flags.agent_tools,
                Cat::Admin => admin,
                _ => true,
            })
            .collect()
    }

    /// The page of `cat`, from its top.
    fn show_cat(&mut self, cat: Cat, cx: &mut Context<Self>) {
        self.show_at(cat, None, cx);
    }

    /// The page of `cat`, at `spot` where one is given: a row, or a section's heading.
    fn show_at(&mut self, cat: Cat, spot: Option<&'static str>, cx: &mut Context<Self>) {
        self.on_page(cat, cx, move |this, _| this.reveal = spot);
    }

    /// `then` on the page of `cat`, which shows from its top, once the user leaves the one they are on.
    fn on_page(
        &mut self,
        cat: Cat,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let turn = move |this: &mut Self, cx: &mut Context<Self>| {
            this.turn_to(cat, cx);
            then(this, cx);
        };
        match cat == self.cat {
            true => turn(self, cx),
            false => self.once_left(cx, turn),
        }
    }

    fn turn_to(&mut self, cat: Cat, cx: &mut Context<Self>) {
        self.cat = cat;
        self.nav_shows.set(true);
        self.problem.clear();
        // A gallery theme tried on Appearance shows only there (#942). Deferred: the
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
        self.agents = match (cat, self.agents.take()) {
            (Cat::Agents, None) => {
                let panel = cx.weak_entity();
                Some(cx.new(|cx| agents::AgentsPage::new(panel, cx)))
            }
            (Cat::Agents, page) => page,
            _ => None,
        };
        if cat == Cat::Appearance && self.gallery.is_none() && crate::theme_gallery::is_open() {
            let workspace = self.workspace.clone();
            self.gallery = Some(cx.new(|cx| gallery_themes::GalleryThemes::new(workspace, cx)));
        }
        if cat == Cat::Tools {
            self.codex = crate::agent_tools::codex_tools();
        }
        if cat == Cat::Account {
            match &self.account_page {
                Some(page) => page.update(cx, |p, cx| p.load(cx)),
                None => self.account_page = Some(cx.new(super::settings_account::AccountPage::new)),
            }
            self.follow_discord(cx);
            // What synced starts folded: opening it is what ends a conflict's mark.
            if cx.has_global::<crate::sync::SettingsSync>() {
                cx.update_global::<crate::sync::SettingsSync, _>(|s, _| s.details_open = false);
            }
        }
        if cat == Cat::Servers && Flags::this_build().port_forwards {
            match &self.forwards {
                Some(editor) => editor.update(cx, |e, cx| e.shown_again(cx)),
                None => self.forwards = Some(cx.new(forwards::ForwardsEditor::new)),
            }
        }
        self.scroll.set_offset(Point::default());
        cx.notify();
    }

    /// A page in the nav; `keys`: the nav has the keyboard.
    fn nav_item(&self, cat: Cat, keys: bool, t: &ChromeTheme, cx: &mut Context<Self>) -> Hovering {
        let active = self.cat == cat;
        let group = SharedString::from(format!("settings-nav-{}", cat as usize));
        let id = ("settings-nav", cat as usize);
        let item = div()
            .id(id)
            .group(group.clone())
            .debug_selector(move || format!("nav-{}", cat.label()))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_MD))
            .h(px(NAV_ROW_H))
            .px(px(tokens::SPACE_MD))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_MD))
            .text_color(hsla(if active { t.text } else { t.text_dim }))
            .when(active, |d| d.bg(hsla(t.bg_active)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.show_cat(cat, cx)))
            .child(icons::nav(cat.icon(), active, group, t))
            .child(div().flex_1().min_w(px(0.0)).child(cat.label()))
            .children(nav_mark(cat, t, cx))
            .when(active, |d| d.child(self.scroll_here()))
            .when(active && keys, |d| d.child(row_ring(tokens::RADIUS_SM, t)));
        let look = if active {
            HoverLook::default()
        } else {
            HoverLook::bg(Rgba::hexa(0, 0.0), t.hover).fg(t.text_dim, t.text)
        };
        hovering(id, item, look)
    }

    /// Scrolls the list to the row it is in, once per change of the page: a page the search or
    /// another part of the window opened can be below what a small window shows of the list.
    fn scroll_here(&self) -> impl IntoElement + use<> {
        let (shows, scroll) = (self.nav_shows.clone(), self.nav_scroll.clone());
        let look = move |row: Bounds<Pixels>, window: &mut Window, _: &mut App| {
            if !shows.take() {
                return;
            }
            let (view, mut offset) = (scroll.bounds(), scroll.offset());
            let (above, below) = (view.top() - row.top(), row.bottom() - view.bottom());
            let by = if above > px(0.0) { above } else { -below.max(px(0.0)) };
            if by != px(0.0) {
                offset.y += by;
                scroll.set_offset(offset);
                window.on_next_frame(|window, _| window.refresh());
            }
        };
        canvas(look, |_, _, _, _| {}).absolute().inset_0()
    }

    /// The Account page: the account, Sync where its service runs and someone is signed in, and
    /// Discord.
    fn render_account(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let missing =
            self.workspace.upgrade().map(|w| w.read(cx).saved.missing.clone()).unwrap_or_default();
        let panel = cx.weak_entity();
        let fold = move |_: &mut Window, cx: &mut App| {
            let _ = panel.update(cx, |panel, cx| {
                panel.sync_open = !panel.sync_open;
                cx.notify();
            });
        };
        let sync = super::settings_sync::sync_section(t, &missing, self.sync_open, fold, cx);
        div()
            .children(
                keystore::note(self.keystore, t)
                    .map(|note| card(vec![note.into_any_element()], t).mb(px(tokens::SPACE_XL))),
            )
            .children(self.account_page.clone())
            .children(sync)
            .child(discord::render(t, cx))
    }

    /// The Servers page: the profiles, their groups, and in a build with them the port forwards.
    fn render_servers(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let forwards = self.forwards.clone().map(|editor| forwards::render_section(editor, t, cx));
        self.render_ssh(t, cx).children(forwards.into_iter().flatten())
    }
}

impl SettingsPanel {
    /// The categories down the left.
    fn render_nav(
        &self,
        narrow: bool,
        window: &Window,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        // It scrolls: a search's results do not fit a short window.
        let mut nav = div()
            .id("settings-nav")
            .overflow_y_scroll()
            .track_scroll(&self.nav_scroll)
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(2.0))
            .w(px(if narrow { NAV_W_NARROW } else { NAV_W }))
            .p(px(if narrow { tokens::SPACE_SM } else { tokens::SPACE_MD }))
            .bg(hsla(t.bg))
            // In the window's lower left corner.
            .rounded_bl(trunkr_ui::inner_rpx(tokens::RADIUS_LG));
        let search = div()
            .key_context(SEARCH_CONTEXT)
            .on_action(cx.listener(|this, _: &ClearSearch, _, cx| {
                if this.search.read(cx).text(cx).is_empty() {
                    cx.propagate();
                } else {
                    this.search.update(cx, |f, cx| f.set_text("", cx));
                }
            }))
            .capture_action(cx.listener(|this, _: &Up, _, cx| this.mark_hit(false, cx)))
            .capture_action(cx.listener(|this, _: &Down, _, cx| this.mark_hit(true, cx)))
            .mb(px(tokens::SPACE_SM))
            .child(self.search.clone());
        nav = nav.child(search);
        let query = self.search.read(cx).text(cx).to_string();
        if !query.trim().is_empty() {
            return nav.children(self.render_hits(&query, t, cx));
        }
        let mut group = None;
        let keys = focus_visible(&self.nav, window);
        let turn = cx.listener(|this, e: &KeyDownEvent, _, cx| this.nav_key(e, cx));
        let mut pages = div()
            .track_focus(&self.nav)
            .on_key_down(turn)
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(2.0));
        for cat in Self::cats(cx) {
            if group.is_some_and(|last| last != cat.group()) {
                pages = pages.child(div().flex_none().h(px(tokens::SPACE_MD)));
            }
            group = Some(cat.group());
            pages = pages.child(self.nav_item(cat, keys, t, cx));
        }
        nav.child(pages)
    }

    /// The arrows, Home and End turn the pages.
    fn nav_key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) {
        let cats = Self::cats(cx);
        let at = cats.iter().position(|cat| *cat == self.cat);
        let key = RowKey::of(&e.keystroke);
        let key = key.filter(|key| !matches!(key, RowKey::PageUp | RowKey::PageDown));
        let to = key.and_then(|key| key.to(at, cats.len(), cats.len()));
        if let Some(to) = to {
            cx.stop_propagation();
            self.show_cat(cats[to], cx);
        }
    }

    /// Page Up and Page Down read on, wherever the keyboard is: a page can end in lines Tab does not
    /// go to.
    fn page_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = RowKey::of(&e.keystroke);
        let Some(key @ (RowKey::PageUp | RowKey::PageDown)) = key else { return };
        cx.stop_propagation();
        trunkr_ui::read_on(&self.scroll, key);
        cx.notify();
    }

    /// What went wrong on the page is over: the next try begins.
    fn tried_again(&mut self, cx: &mut Context<Self>) {
        if self.problem.is_set() {
            self.problem.clear();
            cx.notify();
        }
    }

    /// The title, what went wrong on the page and the ×. The problem stands here, over the page's
    /// column: in view however far the page is scrolled, and nothing moves as it comes and goes.
    fn render_header(&self, narrow: bool, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let panel = cx.weak_entity();
        let close = IconButton::svg("settings-close", IconKind::Close, icons::CLOSE).on_press(
            move |_, _, cx| {
                let _ = panel.update(cx, |panel, cx| panel.close(cx));
            },
        );
        let close = Tip::new("settings-close-tip", "Close", close);
        let close = div().flex_none().debug_selector(|| "settings-close".into()).child(close);
        let over = cx.listener(|this, _: &Pressed, _, cx| this.tried_again(cx));
        let problem = self.problem.row("settings-problem", t, over);
        let nav = if narrow { NAV_W_NARROW } else { NAV_W };
        div()
            .flex_none()
            .flex()
            .items_center()
            .h(px(HEAD_H))
            .pl(px(tokens::SPACE_XL))
            .pr(px(tokens::SPACE_LG))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .w(px(nav - tokens::SPACE_XL))
                    .items_center()
                    .gap(px(tokens::SPACE_MD))
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icons::mark(16.0))
                    .child("Settings"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    // Its text begins where the page's does.
                    .pl(px(page_edge(narrow) + tokens::SPACE_XS - tokens::SPACE_MD))
                    .debug_selector(|| "settings-problem".into())
                    .children(problem),
            )
            .child(close)
    }

    /// The picked page in its scroll area. While the search finds nothing it is empty: beside "No
    /// results" the page that was open would look like one.
    fn render_content(
        &self,
        width: f32,
        window: &Window,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let narrow = width < NARROW;
        if self.finds_nothing(cx) {
            return div().flex_1();
        }
        let body = match self.cat {
            Cat::Terminal => self.render_terminal(t, cx),
            Cat::Appearance => self.render_appearance(page_width(width), window, t, cx),
            Cat::Keys => self.render_keys(t, cx),
            Cat::Agents => self.render_agents(t, cx),
            Cat::Tools => self.render_tools(t, cx),
            Cat::Servers => self.render_servers(t, cx),
            Cat::Account => self.render_account(t, cx),
            Cat::Help => self.render_help(t, cx),
            Cat::Admin => div().children(self.admin.clone()),
        };
        let head = div()
            .mb(px(tokens::SPACE_XL))
            .mx(px(tokens::SPACE_XS))
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.cat.label()),
            )
            .child(
                div()
                    .mt(px(2.0))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_dim))
                    .child(self.cat.description()),
            );
        // Each page fades in when it is picked.
        let body = motion::fade_in(
            div().max_w(px(PAGE_W)).child(head).child(body),
            ("settings-cat", self.cat as usize),
            cx,
        );
        let edge = page_edge(narrow);
        // A short page is as wide as a long one: the bar's room stays.
        let body = div()
            .pl(px(edge))
            .pr(px(edge - trunkr_ui::GUTTER))
            .pt(px(tokens::SPACE_XL))
            .pb(px(32.0))
            .child(body);
        div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| this.tried_again(cx)))
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                    this.tried_again(cx);
                }
            }))
            .child(ScrollArea::new("settings-content", &self.scroll).stable_gutter().child(body))
    }

    /// The card's keys and actions, and the press that ends a recording.
    fn with_keys(&self, card: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        card
            // While a row records, every key is the chord's: Esc and Ctrl+, too.
            .when(self.recording.is_none(), |d| tabbing_in(d, CONTEXT, &self.focus))
            .when(self.recording.is_some(), |d| d.capture_key_down(cx.listener(Self::record_key)))
            // A press anywhere ends a recording; one on a shortcut starts that row's on release.
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                this.end_recording(window, cx);
            }))
            .on_key_down(cx.listener(Self::page_key))
            .on_action(cx.listener(|this, _: &Close, _, cx| this.close(cx)))
            .on_action(cx.listener(|this, _: &AddSshProfile, window, cx| {
                this.show_cat(Cat::Servers, cx);
                ssh::open_profile(None, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &AddSshGroup, window, cx| {
                this.show_cat(Cat::Servers, cx);
                ssh::open_group(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenGalleryThemes, _, cx| {
                this.show_at(Cat::Appearance, Some(gallery_themes::SECTION), cx);
            }))
            .on_action(cx.listener(|this, _: &NextPage, _, cx| {
                let cats = Self::cats(cx);
                let at = cats.iter().position(|c| *c == this.cat).unwrap_or(0);
                this.show_cat(cats[(at + 1) % cats.len()], cx);
            }))
            .on_action(cx.listener(|this, e: &RecordKey, _, cx| {
                if let Some(action) = KeyAction::from_id(&e.id) {
                    this.on_page(Cat::Keys, cx, move |this, _| this.record(action));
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
        let width = CARD_W.min(f32::from(view.width) - 32.0);
        let narrow = width < NARROW;
        let nav = self.render_nav(narrow, window, &t, cx);
        let header = self.render_header(narrow, &t, cx);
        let content = self.render_content(width, window, &t, cx);
        let height = CARD_H.min(f32::from(view.height) - 88.0).max(0.0);
        let corners = gpui::Corners::all(trunkr_ui::inner_rpx(tokens::RADIUS_LG));
        let card = div()
            .id("settings")
            .track_focus(&self.focus)
            .map(|d| self.with_keys(d, cx))
            // A press inside stays inside: only one beside the card closes it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .relative()
            .bg(hsla(t.ground))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_LG))
            .shadow(vec![shadow(tokens::SHADOW_MODAL)])
            .font_family(ui_font())
            .line_height(relative(tokens::LINE_HEIGHT))
            .text_color(hsla(t.text))
            .children(crate::ground::layer(true, corners, None, cx))
            .child(header)
            .child(div().flex_1().min_h(px(0.0)).flex().flex_row().child(nav).child(content));
        // The card drops in (`settings-in`) over a backdrop that fades in.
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
            .bg(hsla(trunkr_ui::backdrop()))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| this.close(cx)),
            )
            .child(card);
        motion::fade_in(backdrop, "settings-in", cx)
    }
}

/// What a nav row says on its right: a dot on Account while Sync needs a look, and on Updates & help
/// while an update waits.
fn nav_mark(cat: Cat, t: &ChromeTheme, cx: &App) -> Option<AnyElement> {
    let dot = |colour| div().size(px(6.0)).rounded_full().bg(hsla(colour)).into_any_element();
    match cat {
        Cat::Account if crate::account::state(cx).status != AuthStatus::LoggedOut => {
            let waits = matches!(
                crate::sync::shown(cx)?,
                SyncShown::Locked | SyncShown::Conflict | SyncShown::Error
            );
            waits.then(|| dot(t.warning))
        }
        Cat::Help => (crate::updates::status(cx).phase == Phase::Downloaded).then(|| dot(t.text)),
        _ => None,
    }
}

/// Where Settings has the page or the section called `name`.
fn place_of(name: &str) -> Option<(Cat, Option<&'static str>)> {
    let page = Cat::ALL.into_iter().find(|page| page.label() == name).map(|page| (page, None));
    let section = || SECTIONS.iter().find(|(_, title, _)| *title == name);
    page.or_else(|| section().map(|&(page, _, spot)| (page, Some(spot))))
}

/// The room beside the page.
fn page_edge(narrow: bool) -> f32 {
    if narrow { tokens::SPACE_LG } else { 32.0 }
}

/// The page's width in a card of `width`.
fn page_width(width: f32) -> f32 {
    let narrow = width < NARROW;
    let nav = if narrow { NAV_W_NARROW } else { NAV_W };
    // The card's own border is in its width.
    (width - 2.0 - nav - 2.0 * page_edge(narrow)).min(PAGE_W)
}

/// What failed on the page or the section called `name` (as [`Target::Page`] has it), later than
/// the press that began it: a line beside Settings' title while the page shows, else a message that
/// leads there. Without a workspace (a test's window) a flash in `window`.
pub(crate) fn page_failed(
    name: &'static str,
    why: impl Into<SharedString>,
    window: &Window,
    cx: &mut App,
) {
    let why = why.into();
    let Some(main) = cx.windows().into_iter().find_map(|w| w.downcast::<Workspace>()) else {
        return trunkr_ui::flash_refused(window, cx, why);
    };
    // It may come from inside the workspace's own update, or the panel's.
    cx.defer(move |cx| {
        let _ = main.update(cx, |ws, _, cx| {
            let page = place_of(name).map(|(page, _)| page);
            match &ws.open.settings {
                Some((panel, _)) if Some(panel.read(cx).cat) == page => {
                    panel.update(cx, |p, cx| {
                        p.problem.set(why);
                        cx.notify();
                    })
                }
                _ => ws.say(Message::failed(name, why).at(Target::Page(name)), cx),
            }
        });
    });
}

/// Ends `workspace`'s trial of a gallery theme (#942) once the update under way is done.
pub(super) fn end_trial_soon(workspace: &WeakEntity<Workspace>, cx: &mut App) {
    let workspace = workspace.clone();
    cx.defer(move |cx| {
        let _ = workspace.update(cx, |ws, cx| ws.end_trial(cx));
    });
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
            let keys = panel.focus_handle(cx);
            window.focus(&keys, cx);
            return;
        }
        // A page no longer listed (an admin no more, a flag off) opens as Terminal.
        let page = self
            .open
            .settings_page
            .filter(|page| SettingsPanel::cats(cx).contains(page))
            .unwrap_or(Cat::Terminal);
        let workspace = cx.entity().downgrade();
        let forwards = self.open.forwards.clone();
        let shells = self.launcher.shells(Some(&picked_shell(cx)));
        // Through `show_cat`, so the page's own setup runs (Admin loads, Discord's line follows).
        let panel = cx.new(|cx| {
            let mut panel = SettingsPanel::new(workspace, shells, window, cx);
            panel.forwards = forwards;
            panel.show_cat(page, cx);
            panel
        });
        // A dialog whose button went meanwhile (Set up sync) gives the keys back here, or Esc would
        // no longer close Settings.
        let keys = panel.focus_handle(cx);
        self.overlay.update(cx, |h, _| h.set_root_focus(keys));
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
        self.open_settings_at(Cat::Account, Some(SYNC_SECTION), window, cx);
    }

    pub(super) fn open_tools_settings(
        &mut self,
        _: &OpenToolsSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_on(Cat::Tools, window, cx);
    }

    pub(super) fn open_admin_settings(
        &mut self,
        _: &OpenAdminSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_on(Cat::Admin, window, cx);
    }

    /// Settings on the page or the section called `name`, as a message names it
    /// ([`trunkr_pulse::bell::Target::Page`]).
    pub(super) fn open_settings_page(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((page, spot)) = place_of(name) {
            self.open_settings_at(page, spot, window, cx);
        }
    }

    /// Settings on `page`, from its top.
    pub(super) fn open_settings_on(
        &mut self,
        page: Cat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_at(page, None, window, cx);
    }

    /// Settings on `page`, at `spot` where one is given: a link straight to a page ("Agent
    /// settings") or a section of one. A page no longer listed shows Terminal, the panel open or
    /// not (#612).
    pub(super) fn open_settings_at(
        &mut self,
        page: Cat,
        spot: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let listed = SettingsPanel::cats(cx).contains(&page);
        let (page, spot) = if listed { (page, spot) } else { (Cat::Terminal, None) };
        if self.open.settings.is_none() {
            self.open.settings_page = Some(page);
            self.open_settings(&OpenSettings, window, cx);
        }
        let Some((panel, _)) = &self.open.settings else { return };
        panel.update(cx, |panel, cx| {
            // A search typed before would keep its results over the page (#610).
            panel.search.update(cx, |f, cx| f.set_text("", cx));
            panel.show_at(page, spot, cx);
            window.focus(&panel.focus_handle(cx), cx);
        });
    }

    /// Settings goes: what the user goes to lies under it.
    pub(super) fn leave_settings(&mut self, cx: &mut Context<Self>) {
        if let Some((panel, _)) = &self.open.settings {
            panel.clone().update(cx, |panel, cx| panel.close(cx));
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
        // One changed elsewhere meanwhile is read afresh on the page.
        self.open.forwards = panel.read(cx).forwards.clone();
        self.open.settings = None;
        let keys = self.focus.clone();
        self.overlay.update(cx, |h, cx| {
            h.set_root_focus(keys);
            // A menu it opened (History) goes with it (#1177).
            h.close_menu(cx);
        });
        self.end_trial(cx);
        cx.notify();
        match event {
            SettingsEvent::Closed => {}
            SettingsEvent::FirstSteps => self.show_first_steps(window, cx),
            SettingsEvent::Tour => self.start_tour(window, cx),
            SettingsEvent::Library => {
                self.show_library(None, window, cx);
            }
            SettingsEvent::SignIn(to) => self.sign_in(to, window, cx),
            SettingsEvent::Update(def, line) => self.update_agent(def, line, window, cx),
            SettingsEvent::Server(to) => self.open_ssh(to, window, cx),
            SettingsEvent::Servers(name, targets) => self.open_servers(name, targets, window, cx),
            SettingsEvent::ProjectOn(server) => self.add_project_on(server, window, cx),
            SettingsEvent::RestartToUpdate => {
                self.restart_to_update(&super::titlebar::RestartToUpdate, window, cx);
            }
        }
    }

    /// A tab in the home folder that runs the agent's own sign-in on the account: this app sees
    /// neither the password nor what comes of it.
    fn sign_in(&mut self, to: &agents::SignIn, window: &mut Window, cx: &mut Context<Self>) {
        // The user asked for it with that button.
        if !trunkr_core::agents::is_bare_line(&to.line) {
            self.confirm_commands([to.line.as_str()], cx);
        }
        let launch = PaneLaunch {
            account: to.account.clone(),
            start_command: Some(to.line.clone()),
            cwd: trunkr_config::paths::home_dir(),
            ..PaneLaunch::default()
        };
        let pane = self.open_pane(launch.clone(), window, cx);
        self.tabs.open_tab(pane, &launch);
        let index = self.tabs.active_index();
        self.tabs.rename_tab(index, &format!("{} \u{b7} {}", to.def.name, to.name));
        self.activate(pane, window, cx);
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
