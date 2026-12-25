//! The settings panel: Ctrl+, lays a card over the window, the categories on its left and the
//! chosen one's rows on its right. A change is saved at once (no Save button), and the window takes
//! it over while it runs ([`Workspace::settings_changed`]). Esc, the ✕, Ctrl+, again or a press
//! beside the card closes it.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Action, AnyElement, App, Bounds, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    FontWeight, KeyBinding, MouseButton, MouseDownEvent, Pixels, Point, ScrollHandle, SharedString,
    Stateful, Subscription, Task, WeakEntity, WeakFocusHandle, Window, actions, div, prelude::*,
    px, relative,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use trunkr_account::AuthStatus;
use trunkr_account::copy::SyncShown;
use trunkr_config::repair::Config;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::flags::Flags;
use trunkr_core::keybindings::Action as KeyAction;
use trunkr_core::onboarding::secure_storage_notice;
use trunkr_core::shell::{PaneLaunch, shell_options};
use trunkr_secrets::SafeStorage;
use trunkr_ui::motion::{self, Curve, Side};
use trunkr_ui::{
    HoverLook, Hovering, ScrollArea, Select, SelectEvent, Size, TextArea, TextField,
    TextFieldEvent, TextFieldOptions, chrome, hovering, hsla, info_tip, shadow, ui_font,
};
use trunkr_update::status::Phase;

use super::{Workspace, keys_back};
use crate::config::{AppConfig, data_dir, set_setting, setting, setting_value};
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
mod needs_you;
mod own_tools;
mod rows;
mod search;
mod ssh;
mod ssh_sessions;
mod terminal;
#[cfg(test)]
mod tests;
mod theme_history;
mod tools;

pub(super) use agents::FAILOVER;
use appearance::{ThemeRows, theme_rows};
use rows::Spots;
pub(super) use rows::{card, check, eyebrow, icheck, irow, row, spot};
use search::hits;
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

/// A Settings page (#577). In the nav in this order, under their group's caption.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Cat {
    Terminal,
    Appearance,
    Keys,
    /// The agents, their permissions and accounts, and what tells the user that one waits.
    Agents,
    /// The agent tools (#472), in a build that has them.
    Tools,
    Ssh,
    /// Port forward profiles (#387), in a build that has them.
    Forwards,
    /// The Trunkr account.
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
    const ALL: [Cat; 12] = [
        Cat::Terminal,
        Cat::Appearance,
        Cat::Keys,
        Cat::Agents,
        Cat::Tools,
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
            Cat::Agents => "Agents",
            Cat::Tools => "Agent tools",
            Cat::Ssh => "SSH",
            Cat::Forwards => "Port forwards",
            Cat::Account => "Trunkr account",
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
            Cat::Agents => "Their accounts, what they may do, and how they reach you.",
            Cat::Tools => "What agents can ask Trunkr for.",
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
            Cat::Agents | Cat::Tools => "Agents",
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
            Cat::Agents => icons::NAV_AGENTS,
            Cat::Tools => icons::NAV_TOOLS,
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
    /// An account's Sign in: the panel closes and a tab runs the agent's own.
    SignIn(agents::SignIn),
    /// Updates & help's "Restart & install": the panel closes and the restart is asked.
    RestartToUpdate,
    /// A search found the Library, which is a page of the window.
    Library,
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
    start_command: Entity<TextArea>,
    /// What `start_command` showed when the panel opened ([`crate::config::confirm_typed`]).
    shown_start: String,
    /// The action whose row records a new chord, while one does.
    recording: Option<KeyAction>,
    /// Search (#581): the field on top of the nav, and the row a pick goes to once it is drawn.
    search: Entity<TextField>,
    reveal: Option<&'static str>,
    /// The keystore opens: API keys and SSH passwords can be stored.
    keystore: bool,
    /// While the Discord page is up, its status line follows the connection.
    _discord_status: Option<Task<()>>,
    /// The Agents page, only while it shows: it looks at the accounts' logins then.
    agents: Option<Entity<agents::AgentsPage>>,
    /// The Admin page, made when it first shows; its fresh invite codes go with the panel.
    admin: Option<Entity<super::settings_admin::AdminPage>>,
    /// Appearance's gallery of themes (#942, flag `GALLERY`), made when that page first shows.
    gallery: Option<Entity<gallery_themes::GalleryThemes>>,
    /// The Trunkr account page's sign-in methods and devices (#634), made when it first shows.
    account_page: Option<Entity<super::settings_account::AccountPage>>,
    /// Codex's config still names the app from before the rename: read when Agent tools shows.
    codex_former: bool,
    /// Port forwards' list and editor (#393), made when the page first shows; the workspace keeps
    /// it while the panel is closed, with what was typed there.
    forwards: Option<Entity<forwards::ForwardsEditor>>,
    /// The window's workspace: which tmux sessions its panes use (SSH → Sessions).
    workspace: WeakEntity<Workspace>,
    /// The remote tmux sessions listed under a keep-alive profile.
    ssh_sessions: Option<ssh_sessions::SshSessions>,
    _theme_changed: Subscription,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SettingsEvent> for SettingsPanel {}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

pub(super) fn config_of(cx: &App) -> Option<&Config> {
    cx.try_global::<AppConfig>().map(|c| &c.0.config)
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
        let subscriptions = vec![
            cx.subscribe(&shell, |_, _, SelectEvent::Changed(i), cx| {
                if let Some((kind, _)) = shell_options(cfg!(windows)).get(*i) {
                    set_setting(cx, "shell", json!(kind.as_str()));
                }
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
            // Every save shows at once: this panel's, a sync's, the zoom's.
            cx.observe_global::<AppConfig>(|this, cx| {
                if this.theme_from != theme_rows(cx) {
                    this.themes_changed(cx);
                }
                cx.notify();
            }),
            // A theme file written, fixed or deleted while the panel is open (#815).
            cx.observe_global::<crate::theme_files::ThemeFiles>(|this, cx| {
                if this.theme_from != theme_rows(cx) {
                    this.themes_changed(cx);
                }
            }),
            // A control that had the keys is gone with its page (#1177): they come back to the
            // panel, or Esc and typing would reach nobody.
            cx.on_focus_lost(window, |this, window, cx| keys_back(&this.focus, window, cx)),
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
            start_command,
            shown_start,
            recording: None,
            search,
            reveal: None,
            keystore: data_dir(cx)
                .and_then(|dir| SafeStorage::open_read_only(&dir).ok())
                .is_some_and(|s| s.is_available()),
            _discord_status: None,
            agents: None,
            admin: None,
            gallery: None,
            account_page: None,
            codex_former: false,
            forwards: None,
            workspace,
            ssh_sessions: None,
            _theme_changed: theme_changed,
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

    /// Whether a row of the Keys page waits for a chord: the way back's key is that chord then.
    pub(super) fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    /// The pages listed: Agent tools and Port forwards in a build with them, Sync where its
    /// service runs, Admin only for an admin (the server checks every call anyway).
    pub(super) fn cats(cx: &App) -> Vec<Cat> {
        let flags = Flags::this_build();
        let admin = crate::account::state(cx).is_admin;
        let sync = cx.try_global::<crate::sync::SettingsSync>().is_some();
        Cat::ALL
            .into_iter()
            .filter(|cat| match cat {
                Cat::Tools => flags.agent_tools,
                Cat::Forwards => flags.port_forwards,
                Cat::Sync => sync,
                Cat::Admin => admin,
                _ => true,
            })
            .collect()
    }

    /// The page of `cat`, from its top.
    fn show_cat(&mut self, cat: Cat, cx: &mut Context<Self>) {
        self.cat = cat;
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
        if cat == Cat::Appearance && self.gallery.is_none() && Flags::this_build().gallery {
            let workspace = self.workspace.clone();
            self.gallery = Some(cx.new(|cx| gallery_themes::GalleryThemes::new(workspace, cx)));
        }
        if cat == Cat::Tools {
            self.codex_former = crate::agent_tools::codex_uses_former();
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
            .rounded(trunkr_ui::rpx(6.0))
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
                let top = if group.is_empty() { 4.0 } else { 12.0 };
                group = cat.group();
                nav = nav.child(
                    div()
                        .px(px(10.0))
                        .pt(px(top))
                        .pb(px(4.0))
                        .text_size(px(tokens::UI_FONT_XS))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(t.text_faint))
                        .child(group),
                );
            }
            nav = nav.child(self.nav_item(cat, t, cx));
        }
        nav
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
            .rounded(trunkr_ui::rpx(6.0))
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icons::mark(16.0))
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
            Cat::Agents => self.render_agents(t, cx),
            Cat::Tools => self.render_tools(t, cx),
            Cat::Ssh => self.render_ssh(t, cx),
            Cat::Forwards => ssh::forwards_page(t, cx).children(self.forwards.clone()),
            Cat::Discord => self.render_discord(t, cx),
            Cat::Account => {
                super::settings_account::trunkr_account(t, cx).children(self.account_page.clone())
            }
            Cat::Sync => self.render_sync(t, cx),
            Cat::Help => self.render_help(t, cx),
            Cat::Admin => div().children(self.admin.clone()),
        };
        let head = div()
            .mb(px(tokens::SPACE_LG))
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
        // Each page fades in when it is picked. Port forwards' list and editor take the whole
        // width.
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
            .on_action(cx.listener(|this, _: &OpenGalleryThemes, _, cx| {
                this.show_cat(Cat::Appearance, cx);
                this.reveal = Some(gallery_themes::SPOT);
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
            .border_color(hsla(t.border))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_LG))
            .shadow(vec![shadow(tokens::SHADOW_MODAL)])
            .font_family(ui_font())
            .line_height(relative(tokens::LINE_HEIGHT))
            .text_color(hsla(t.text))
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

/// What a nav row says on its right: Sync's last sync time, or a dot when it needs a look; a dot
/// on Updates & help while an update waits.
fn nav_mark(cat: Cat, t: &ChromeTheme, cx: &App) -> Option<AnyElement> {
    let dot = |colour| div().size(px(6.0)).rounded_full().bg(hsla(colour)).into_any_element();
    match cat {
        Cat::Sync if crate::account::state(cx).status != AuthStatus::LoggedOut => {
            match crate::sync::shown(cx)? {
                SyncShown::Synced(Some(at)) => Some(
                    div()
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_faint))
                        .child(crate::account::clock_label(at))
                        .into_any_element(),
                ),
                SyncShown::Locked | SyncShown::Conflict | SyncShown::Error => Some(dot(t.warning)),
                _ => None,
            }
        }
        Cat::Help => (crate::updates::status(cx).phase == Phase::Downloaded).then(|| dot(t.text)),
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

    /// Settings on the page called `name`, as a message names it
    /// ([`trunkr_pulse::bell::Target::Page`]).
    pub(super) fn open_settings_page(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = Cat::ALL.into_iter().find(|page| page.label() == name) {
            self.open_settings_on(page, window, cx);
        }
    }

    /// Settings on `page`: a menu's link straight to a page ("Agent settings"). A page no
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
            SettingsEvent::Library => {
                self.show_library(None, window, cx);
            }
            SettingsEvent::SignIn(to) => self.sign_in(to, window, cx),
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

    /// The tour's Settings step shows the real panel; every other step and the tour's end close it.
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
