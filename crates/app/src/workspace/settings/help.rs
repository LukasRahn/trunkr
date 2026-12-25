//! Settings › Updates & help: the version, the updater, the release notes, a bug report and the
//! third-party notices.

use gpui::{AnyElement, Context, Div, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::onboarding::COMMUNITY_DISCORD_URL;
use trunkr_ui::{Button, ButtonVariant, Size, hsla};
use trunkr_update::status::Phase;

use super::rows::{card, eyebrow, irow};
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
    /// Updates & help: the version and the updater, the release notes, the tour, a bug report.
    pub(super) fn render_help(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let report = Button::new("set-bug-report", "Open Discord")
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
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
        if !trunkr_core::onboarding::CHANGELOG.is_empty() {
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
