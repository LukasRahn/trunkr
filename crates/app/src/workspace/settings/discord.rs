//! Settings' Discord Rich Presence: what the user's Discord status says.

use std::time::Duration;

use gpui::{Context, Div, div, prelude::*, px};
use serde_json::json;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_discord::presence_enabled;
use trunkr_ui::{hsla, info_tip};

use super::rows::{card, eyebrow, icheck, irow};
use super::{Cat, SettingsPanel, config_of, set_setting};

impl SettingsPanel {
    pub(super) fn render_discord(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let on = config_of(cx).is_none_or(presence_enabled);
        let workspace = config_of(cx).is_some_and(trunkr_discord::show_workspace);
        let tokens = config_of(cx).is_some_and(trunkr_discord::show_tokens);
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

    /// The Discord page came up: a connection in its backoff tries once now, and the status line
    /// follows every change while it shows.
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
                    panel.cat == Cat::Discord
                });
                if !matches!(still, Ok(true)) {
                    return;
                }
            }
        }));
    }
}
