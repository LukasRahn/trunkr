//! A pane's Claude account in its header (Electron's account tag, the header menu's Account
//! section and `switchPaneAccount` in `layout-view.ts`): which account a pane runs under, and the
//! switch, which restarts the pane's shell in place. The accounts are the config's
//! `claudeAccounts` as read at startup; adding and removing them is Settings' (#23).

use gpui::{AnyElement, Context, Pixels, Point, Window, div, prelude::*, px};
use manifold_core::chrome::{ChromeTheme, Rgba};
use manifold_core::frame_size::FrameMetrics;
use manifold_core::layout::PaneId;
use manifold_core::shell::PaneLaunch;
use manifold_git::status::tag_text;
use manifold_ui::{MenuFamily, MenuItem, Tip, confirm, hsla, open_dropdown};

use super::Workspace;
use super::card::header_part;
use super::settings::Cat;

/// The tag's dot (`.pane-account::before`), the same in every theme.
const DOT: Rgba = Rgba::hex(0xd97757);

/// The tag's tooltip on a login account's pane in the home folder (#298).
const HOME_SETTINGS: &str = concat!(
    "In the home folder, Claude Code reads ~/.claude/settings.json as project settings, ",
    "which override this account's settings. Open the terminal in another folder"
);

// The active pane's header menu without a mouse, for screenshots of it
// (`--actions workspace::OpenHeaderMenu`). Debug builds only.
#[cfg(debug_assertions)]
gpui::actions!(workspace, [OpenHeaderMenu]);

impl Workspace {
    #[cfg(debug_assertions)]
    pub(super) fn open_header_menu_here(
        &mut self,
        _: &OpenHeaderMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let size = window.viewport_size();
        let at = gpui::point(size.width / 2.0, size.height / 4.0);
        self.open_header_menu(self.active, at, window, cx);
    }

    /// The account pane `p` runs: its id, unless that names no account, which runs as System (as
    /// in Electron). The chip, the list's ✓ and the restart question all go by it.
    pub(super) fn running_account<'a>(&self, p: &'a super::Pane) -> Option<&'a str> {
        p.launch.account.as_deref().filter(|id| self.launcher.account_name(id).is_some())
    }

    /// The account chip's and the Claude account row's value: the pane's account by name, or
    /// System (also for an id that names no account: it runs as System, as in Electron). `None`
    /// on an SSH pane, which runs no account, and where there are no accounts to pick from.
    pub(super) fn account_value(&self, pane: PaneId) -> Option<String> {
        let p = self.panes.get(&pane)?;
        if p.launch.ssh.is_some() || self.launcher.accounts().is_empty() {
            return None;
        }
        let name = self.running_account(p).and_then(|id| self.launcher.account_name(id));
        Some(name.unwrap_or("System").to_owned())
    }

    /// The account chip, `● Name ▾` (#578, was Electron's account tag), on every local pane
    /// once there are accounts: a press opens the list. In the danger colour when the account
    /// could not be applied, in the warning colour when the pane sits in the home folder, whose
    /// `~/.claude` settings Claude Code puts over the account's (#298); the tooltip says why.
    pub(super) fn render_account_chip(
        &self,
        pane: PaneId,
        frame: &FrameMetrics,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let name = super::screenshot::account(self.account_value(pane)?, cx);
        let p = self.panes.get(&pane)?;
        let mut tip = format!("Claude account: {name}");
        let mut colour = t.text_dim;
        let account = self.running_account(p);
        let folder = p.git.reported().unwrap_or(&p.cwd);
        let home_settings = account.is_some_and(|id| self.launcher.home_settings_win(id, folder));
        if let Some(e) = &p.account_error {
            tip = format!("{tip}. {e}. This terminal runs without it");
            colour = t.danger;
        } else if home_settings {
            tip = format!("{tip}. {HOME_SETTINGS}");
            colour = t.warning;
        }
        let chip = super::agent::menu_tag(
            ("account", pane),
            colour,
            t.text,
            frame,
            t,
            cx,
            Self::open_account_menu,
        )
        .child(div().flex_none().size(px(6.0)).rounded_full().bg(hsla(DOT)))
        .child(tag_text(&name))
        .child("\u{25be}");
        Some(
            header_part(frame).child(Tip::new(("account-tip", pane), tip, chip)).into_any_element(),
        )
    }

    fn open_account_menu(
        &mut self,
        pane: PaneId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.account_list(pane, cx);
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    /// The pane's Claude account to pick (`accountMenuSection`), as the account chip and the
    /// menu's Claude account submenu list it: System and every account, the pane's own with ✓,
    /// and the way to the accounts in Settings. A pick restarts the pane, after a question.
    pub(super) fn account_list(&self, pane: PaneId, cx: &mut Context<Self>) -> Vec<MenuItem> {
        if self.account_value(pane).is_none() {
            return Vec::new();
        }
        let Some(p) = self.panes.get(&pane) else { return Vec::new() };
        let current = self.running_account(p).map(str::to_owned);
        let this = cx.entity().downgrade();
        let choices = std::iter::once((None, "System".to_owned()))
            .chain(self.launcher.accounts().into_iter().map(|(id, name)| (Some(id), name)));
        let mut items = vec![MenuItem::Caption("Claude account".into())];
        let masked = super::screenshot::hides(cx, super::screenshot::Kind::Users);
        for (n, (id, mut name)) in choices.enumerate() {
            // An account is often an email: by its place, as the chip says "Account" (#944).
            if masked && id.is_some() {
                name = format!("Account {n}");
            }
            let is = id == current;
            let label = name.clone();
            let this = this.clone();
            let pick = move |window: &mut Window, cx: &mut gpui::App| {
                let (id, name) = (id.clone(), name.clone());
                let _ = this.update(cx, |ws, cx| ws.ask_account(pane, id, name, window, cx));
            };
            // A name too long for the menu ends in "\u{2026}": the tip carries it whole.
            items.push(MenuItem::item(label.clone(), pick).current(is).tip(label));
        }
        // Settings draws in the main window: picked in a torn-off one, that comes forward (#612).
        let main = self.main_window;
        let settings = move |window: &mut Window, cx: &mut gpui::App| {
            let open = |window: &mut Window, cx: &mut gpui::App| {
                let _ = this.update(cx, |ws, cx| ws.open_settings_on(Cat::Claude, window, cx));
            };
            if window.window_handle() == main {
                open(window, cx);
            } else {
                let _ = main.update(cx, |_, window, cx| {
                    window.activate_window();
                    open(window, cx);
                });
            }
        };
        items.push(MenuItem::Separator);
        items.push(MenuItem::item("Claude account settings", settings));
        items.push(MenuItem::Note("Switching restarts the terminal.".into()));
        items
    }

    /// A pick there (`switchPaneAccount`): nothing for the account the pane has; else, once
    /// confirmed, the pane restarts under the other one.
    fn ask_account(
        &mut self,
        pane: PaneId,
        account: Option<String>,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panes.get(&pane).is_none_or(|p| self.running_account(p) == account.as_deref()) {
            return;
        }
        let this = cx.entity().downgrade();
        let body =
            format!("This terminal restarts with “{name}”. Running processes in it will end.");
        let title = "Switch Claude account";
        confirm(window, cx, title, body, "Restart terminal", "Cancel", move |ok, window, cx| {
            if ok {
                let _ = this.update(cx, |ws, cx| ws.switch_account(pane, account, window, cx));
            }
        });
    }

    /// The leaf takes `account` and the pane a fresh shell under it, in the same place, folder,
    /// name and colour. A shell that does not start says why in its place.
    pub(super) fn switch_account(
        &mut self,
        pane: PaneId,
        account: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // It may have gone while the question was up.
        let Some(old) = self.panes.remove(&pane) else { return };
        let launch = PaneLaunch { account, ..old.launch.clone() };
        // Its subscription goes with it, so the old shell's end closes nothing.
        drop(old);
        self.launcher.ssh_ended(pane);
        // The fresh shell is live: an old end would cover it, keep it out of "Close tab?", and
        // a pending reconnect would restart it.
        self.ssh_panes.remove(&pane);
        self.edit_leaf(pane, |tabs| tabs.set_account(pane, launch.account.as_deref()));
        self.start_pane(pane, launch, window, cx);
        self.activate_unless_detached(pane, window, cx);
    }
}
