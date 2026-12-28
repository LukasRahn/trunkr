//! Settings › Updates & help: the version, the updater, the release notes, a bug report and the
//! third-party notices.

use gpui::{AnyElement, Context, Div, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::onboarding::COMMUNITY_DISCORD_URL;
use trunkr_ui::{Button, ButtonVariant, Size};
use trunkr_update::status::Phase;

use super::rows::{card, heading, irow, value};
use super::{SettingsEvent, SettingsPanel};

/// The third-party notices' file (#776).
pub(super) const NOTICES: &str = "THIRD-PARTY-NOTICES.txt";

/// The third-party notices as the installer, the dmg or a Linux package put them beside the app;
/// in a debug build the repository's, so a build from the source has them too. Looked up once: the
/// Help page and the Settings search ask on every draw.
pub(super) fn notices_file() -> Option<std::path::PathBuf> {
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
pub(super) fn notices_beside(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    let dir = exe.parent()?;
    ["", "../Resources", "../share/doc/trunkr"]
        .into_iter()
        .map(|sub| dir.join(sub).join(NOTICES))
        .find(|file| file.is_file())
}

impl SettingsPanel {
    /// Updates & help: the version and the updater, the release notes, a bug report and
    /// the notices.
    pub(super) fn render_help(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let report = Button::new("set-bug-report", "Open Discord")
            .size(Size::Compact)
            .on_press(|_, _, cx| cx.open_url(COMMUNITY_DISCORD_URL));
        let show = Button::new("set-whats-new", "Show")
            .size(Size::Compact)
            // Over the settings, which are there again once it closes.
            .on_press(|_, window, cx| crate::workspace::onboarding::show_all_news(window, cx));
        let mut help = Vec::new();
        // No notes bundled: no button that shows nothing.
        if !trunkr_core::onboarding::CHANGELOG.is_empty() {
            help.push(irow("set-whats-new", show, t));
        }
        let steps = Button::new("set-first-steps", "Open")
            .size(Size::Compact)
            .on_press(cx.listener(|this, _, _, cx| this.leave(SettingsEvent::FirstSteps, cx)));
        let tour = Button::new("set-tour", "Tour")
            .size(Size::Compact)
            .on_press(cx.listener(|this, _, _, cx| this.leave(SettingsEvent::Tour, cx)));
        let both = div().flex().gap(px(tokens::SPACE_SM)).child(steps).child(tour);
        help.push(irow("set-first-steps", both, t));
        help.push(irow("set-bug-report", report, t));
        // #776: in the system's own viewer; no file beside the app, no button that shows nothing.
        if let Some(file) = notices_file() {
            let open = Button::new("set-notices", "Open")
                .size(Size::Compact)
                .on_press(move |_, _, cx| cx.open_with_system(&file));
            help.push(irow("set-notices", open, t));
        }
        div()
            .child(heading("Updates", true, t))
            .child(card(self.updates_rows(t, cx), t))
            .child(heading("Help", false, t))
            .child(card(help, t))
    }

    /// Updates & help's Updates (#34): the running version, the updater's line, and its one button:
    /// "Restart & update" once an update is staged, else "Check now" where anything checks.
    fn updates_rows(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = crate::updates::status(cx);
        let button = if s.phase == Phase::Downloaded {
            let restart = Button::new("set-update-restart", "Restart & update")
                .size(Size::Compact)
                .variant(ButtonVariant::Primary)
                .on_press(
                    cx.listener(|this, _, _, cx| this.leave(SettingsEvent::RestartToUpdate, cx)),
                );
            Some(restart)
        } else {
            let check = Button::new("set-update-check", "Check now")
                .size(Size::Compact)
                .on_press(|_, _, cx| crate::updates::check_now(cx));
            s.unavailable.is_none().then_some(check)
        };
        let line = value(s.line(), t);
        let line = div().flex().items_center().gap(px(tokens::SPACE_MD)).child(line);
        let version = value(s.current_version.clone(), t);
        vec![irow("set-version", version, t), irow("set-update", line.children(button), t)]
    }
}
