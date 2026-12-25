//! Settings › Account's Discord section: what the user's Discord status says.

use std::time::Duration;

use gpui::{App, Context, Div, div, prelude::*};
use serde_json::json;
use trunkr_core::chrome::ChromeTheme;
use trunkr_discord::presence_enabled;

use super::rows::{card, icheck, irow, section, value};
use super::{Cat, SettingsPanel, config_of, set_setting};

/// Where the section starts.
pub(super) const SECTION: &str = "sec-discord";

/// What Discord shows, each part of it a switch, and whether it is connected.
pub(super) fn render(t: &ChromeTheme, cx: &App) -> Div {
    let on = config_of(cx).is_none_or(presence_enabled);
    let project = config_of(cx).is_some_and(trunkr_discord::show_workspace);
    let tokens = config_of(cx).is_some_and(trunkr_discord::show_tokens);
    let status = cx.try_global::<crate::Discord>().map_or("Off", |d| d.0.status().label());
    let rows = vec![
        icheck("set-discord-presence", on, |on, _, cx| {
            set_setting(cx, "discordPresence", json!(on))
        })
        .into_any_element(),
        icheck("set-discord-workspace", project, |on, _, cx| {
            set_setting(cx, "discordShowWorkspace", json!(on))
        })
        .under(on)
        .into_any_element(),
        icheck("set-discord-tokens", tokens, |on, _, cx| {
            set_setting(cx, "discordShowTokens", json!(on))
        })
        .under(on)
        .into_any_element(),
        irow("set-discord-status", value(status, t), t),
    ];
    div().child(section(SECTION, "Discord", false, t)).child(card(rows, t))
}

impl SettingsPanel {
    /// The Account page came up: a connection to Discord in its backoff tries once now, and the
    /// status line follows every change while it shows.
    pub(super) fn follow_discord(&mut self, cx: &mut Context<Self>) {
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
                    panel.cat == Cat::Account
                });
                if !matches!(still, Ok(true)) {
                    return;
                }
            }
        }));
    }
}
