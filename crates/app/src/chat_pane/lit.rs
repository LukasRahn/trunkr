//! The answer the user was brought to from elsewhere, lit up for a moment, so the eye finds it among
//! what else is in view.

use std::time::Duration;

use gpui::{AnimationExt as _, AnyElement, Context, Styled as _, Task, div, prelude::*, px};
use trunkr_chat::rows::Row;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_ui::motion::{self, Curve};
use trunkr_ui::{hsla, rpx};

use super::ChatView;

/// How long, and how much of the text's colour there is at first, on it and round it. The first part
/// of it stands.
const LONG: u64 = 2000;
const STANDS: f32 = 0.4;
const MUCH: f32 = 0.05;
const ROUND: f32 = 0.45;

pub(super) struct Lit {
    entry: u64,
    /// Another one each time, so it lights up anew.
    nth: usize,
    _over: Task<()>,
}

impl ChatView {
    /// Lights up `entry`'s row.
    pub(super) fn light(&mut self, entry: u64, cx: &mut Context<Self>) {
        let nth = self.lit.as_ref().map_or(0, |lit| lit.nth + 1);
        // Where nothing moves it stands as long, and goes at once.
        let long = Duration::from_millis(motion::ms(cx, LONG).max(LONG));
        let over = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(long).await;
            let _ = this.update(cx, |this, cx| {
                this.lit = None;
                cx.notify();
            });
        });
        self.lit = Some(Lit { entry, nth, _over: over });
        cx.notify();
    }

    /// What lies under `row` while it is lit up.
    pub(super) fn light_of(
        &self,
        row: &Row,
        t: &ChromeTheme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let lit = self.lit.as_ref()?;
        if !matches!(row, Row::Text(entry) if *entry == lit.entry) {
            return None;
        }
        let light = div()
            .debug_selector(|| "chat-lit".into())
            .absolute()
            .left(px(-tokens::SPACE_MD))
            .right(px(-tokens::SPACE_MD))
            .top(px(-tokens::SPACE_SM))
            .bottom(px(-tokens::SPACE_XS))
            .rounded(rpx(tokens::RADIUS_MD))
            .border_1()
            .border_color(hsla(t.text).opacity(ROUND))
            .bg(hsla(t.text).opacity(MUCH));
        if !motion::moving(cx) {
            return Some(light.into_any_element());
        }
        let goes = motion::animation(cx, LONG, Curve::LINEAR);
        let light = light.with_animation(("chat-lit", lit.nth), goes, |light, d| {
            let gone = (d - STANDS).max(0.0) / (1.0 - STANDS);
            light.opacity(1.0 - Curve::EASE_IN_OUT.at(gone))
        });
        Some(light.into_any_element())
    }
}
