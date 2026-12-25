//! What Settings says while this computer has no secure storage: on the Account page, and in the
//! dialogs whose password or key could not be kept.

use gpui::{App, Div, SharedString, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::onboarding::secure_storage_notice;
use trunkr_secrets::SafeStorage;
use trunkr_ui::{hsla, info_tip};

use super::rows::row_box;
use crate::config::data_dir;

/// Whether this device's keystore opens. It is asked, never guessed; the answer is kept by whoever
/// shows it.
pub(super) fn available(cx: &App) -> bool {
    data_dir(cx)
        .and_then(|dir| SafeStorage::open_read_only(&dir).ok())
        .is_some_and(|keystore| keystore.is_available())
}

/// `line`, and on its ⓘ what is missing and what to do about it (#612).
fn said(line: &'static str, t: &ChromeTheme) -> Option<Div> {
    let notice = secure_storage_notice(false, std::env::consts::OS)?;
    let tip = match notice.action {
        "" => SharedString::from(notice.summary),
        action => format!("{} {action}", notice.summary).into(),
    };
    let line = div().text_color(hsla(t.warning)).child(line);
    let line = div().flex().items_center().text_size(px(tokens::UI_FONT_SM)).child(line);
    Some(line.child(info_tip("set-keystore-info", tip)))
}

/// The Account page's row, while there is no secure storage.
pub(super) fn note(available: bool, t: &ChromeTheme) -> Option<Div> {
    let line = secure_storage_notice(available, std::env::consts::OS)?.line;
    let row = row_box().debug_selector(|| "set-keystore-note".into());
    Some(row.children(said(line, t)))
}

/// Under a dialog's secret field, while there is no secure storage: `line` says what comes of it.
pub(super) fn under_field(available: bool, line: &'static str, t: &ChromeTheme) -> Option<Div> {
    let said = (!available).then(|| said(line, t)).flatten()?;
    Some(said.debug_selector(|| "keystore-under-field".into()).mt(px(tokens::SPACE_XS)))
}
