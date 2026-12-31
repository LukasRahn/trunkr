//! A pane on the wall: a small card with its head, what it shows now, and under that what its agent
//! does or asks. A terminal's screen is there in small, of a chat what was said last or its question,
//! of a page its picture. It takes no key and answers nothing: a click leads to the pane.

use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, Div, FontWeight, ObjectFit, RenderImage, SharedString, Window, div,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::layout::PaneId;
use trunkr_core::overview::TILE_HEAD;
use trunkr_pulse::state::AgentState;
use trunkr_ui::{chrome, cut_text, hsla, inner_rpx, mono_ms, ui_font};

use crate::chat_pane::ChatLook;
use crate::icons::{self, PaneMark, icon};
use crate::pane::Glance;
use crate::workspace::pulse::state_mark;
use crate::workspace::sidebar::held;
use crate::workspace::{CARD_RADIUS, Workspace};

/// Its icon, its state's mark, and the room beside what is in it.
const ICON: f32 = 14.0;
const MARK: f32 = 9.0;
const PAD: f32 = 10.0;
/// The foot with what the agent does, and with what it asks.
const FOOT: f32 = 24.0;
const ASKS: f32 = 34.0;

/// What there is to see of a pane.
#[derive(Clone, PartialEq)]
pub(super) struct Shown {
    mark: PaneMark,
    pub(super) name: SharedString,
    /// Its branch, or on a tile that stands apart its project too.
    about: Option<SharedString>,
    pub(super) state: Option<AgentState>,
    put_off: bool,
    /// What its agent does or asks, and for how long.
    doing: Option<SharedString>,
    held: Option<String>,
    ended: bool,
    away: bool,
    body: Body,
}

#[derive(Clone)]
enum Body {
    /// Nothing to see: only what it is.
    Bare,
    Screen(Glance),
    Chat(ChatLook),
    Page {
        picture: Option<Arc<RenderImage>>,
        at: SharedString,
    },
}

impl PartialEq for Body {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Body::Bare, Body::Bare) => true,
            (Body::Screen(a), Body::Screen(b)) => a == b,
            (Body::Chat(a), Body::Chat(b)) => a == b,
            (Body::Page { picture: a, at: b }, Body::Page { picture: c, at: d }) => {
                a.as_ref().map(Arc::as_ptr) == c.as_ref().map(Arc::as_ptr) && b == d
            }
            _ => false,
        }
    }
}

impl Shown {
    /// `None`: the pane is gone. `was`: what the last look had. `apart`: it stands among tiles of
    /// other projects, so it says of which it is.
    pub(super) fn of(
        ws: &Workspace,
        pane: PaneId,
        apart: bool,
        was: Option<&Shown>,
        cx: &App,
    ) -> Option<Shown> {
        ws.leaf(pane)?;
        let state = ws.state_shown(pane, cx);
        let view = ws.panes.get(&pane).map(|pane| pane.view.read(cx));
        let body = if ws.is_browser(pane) {
            let url = ws.page_address(pane, cx);
            Body::Page { picture: ws.overview.pictures.of(pane, &url), at: url.into() }
        } else if let Some(chat) = view.and_then(|view| view.chat()) {
            let was = was.and_then(|was| match &was.body {
                Body::Chat(look) => Some(look),
                _ => None,
            });
            chat.read(cx).look(was).map_or(Body::Bare, Body::Chat)
        } else {
            view.and_then(|view| view.small()).map_or(Body::Bare, Body::Screen)
        };
        let doing = state.and_then(|state| {
            let doing = ws.pane_doing(pane, cx);
            doing.filter(|doing| !doing.eq_ignore_ascii_case(state.word()))
        });
        let doing = match state {
            Some(AgentState::NeedsYou) => {
                Some(doing.unwrap_or_else(|| AgentState::NeedsYou.word().to_owned()))
            }
            Some(AgentState::Working) => doing,
            _ => None,
        };
        let about = if apart { Some(ws.place_label(pane, cx)) } else { ws.branch_beside(pane) };
        Some(Shown {
            mark: ws.pane_mark(pane, cx),
            name: ws.pane_label(pane, cx),
            about: about.filter(|about| !about.is_empty()).map(Into::into),
            state,
            put_off: ws.put_off(pane).is_some(),
            held: doing.as_ref().and_then(|_| ws.held_ms(pane, mono_ms())).and_then(held),
            doing: doing.map(|doing| capital(&doing).into()),
            ended: !ws.no_shell(pane) && !ws.is_live(pane),
            away: ws.detached_leaf(pane).is_some(),
            body,
        })
    }
}

/// `text` with a capital: it stands alone.
fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// One tile, drawn anew only when what it shows is another.
pub(super) struct Tile {
    pub(super) shown: Shown,
    /// Its size on the wall.
    pub(super) size: (f32, f32),
    /// Enter leads to it.
    pub(super) chosen: bool,
}

impl Tile {
    pub(super) fn show(&mut self, shown: Shown, cx: &mut Context<Self>) {
        if self.shown != shown {
            self.shown = shown;
            cx.notify();
        }
    }

    fn head(&self, t: &ChromeTheme) -> Div {
        let Shown { mark, name, about, state, put_off, ended, away, .. } = &self.shown;
        let end = if *put_off {
            let clock = icon(icons::GIT_HISTORY, 11.0).text_color(hsla(t.text_faint));
            Some(clock.into_any_element())
        } else {
            state.map(|state| state_mark(state, t.bg, MARK, t))
        };
        let says = |text: &'static str| {
            div().flex_none().text_size(px(tokens::UI_FONT_XS)).child(text).text_color(hsla(t.text_faint))
        };
        let name = cut_text("tile-name", name.clone());
        let about = about.clone().map(|about| {
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(cut_text("tile-about", about))
        });
        let alone = about.is_none();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(7.0))
            .h(px(TILE_HEAD))
            .px(px(PAD))
            .text_size(px(tokens::UI_FONT_SM))
            .child(mark.draw_own(ICON, t.text_dim, t))
            .child(
                div()
                    .when(alone, |d| d.flex_1())
                    .min_w(px(0.0))
                    .when(!alone, |d| d.flex_shrink_1().max_w(gpui::relative(0.72)))
                    .font_weight(FontWeight::MEDIUM)
                    .child(name),
            )
            .children(about)
            .children(away.then(|| icon(icons::WINDOW, 12.0).text_color(hsla(t.text_faint))))
            .children(ended.then(|| says("Ended")))
            .children(end)
    }

    /// What it asks, or does.
    fn foot(&self, t: &ChromeTheme) -> Option<Div> {
        let Shown { state, doing, held, .. } = &self.shown;
        let doing = doing.clone()?;
        let asks = *state == Some(AgentState::NeedsYou);
        let colour = state.map_or(t.text_faint, |state| t.state(state.color()));
        let foot = div()
            .debug_selector(|| "tile-foot".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(if asks { ASKS } else { FOOT }))
            .px(px(PAD))
            .rounded_b(inner_rpx(CARD_RADIUS))
            .border_t_1()
            .border_color(hsla(if asks { colour.with_alpha(0.35) } else { t.border }))
            .when(asks, |d| d.bg(hsla(colour.with_alpha(0.12))))
            .text_size(px(if asks { tokens::UI_FONT_SM } else { tokens::UI_FONT_XS }))
            .text_color(hsla(if asks { t.text } else { t.text_dim }))
            .when(asks, |d| d.font_weight(FontWeight::MEDIUM))
            .child(div().flex_1().min_w(px(0.0)).child(cut_text("tile-doing", doing)));
        let held = held.clone().map(|held| {
            let held = div().flex_none().font_weight(FontWeight::NORMAL).child(held);
            held.text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint))
        });
        Some(foot.children(held))
    }

    fn body(&self, foot: f32, t: &ChromeTheme, cx: &App) -> AnyElement {
        let (wide, high) = self.size;
        let room = (wide - 2.0 * PAD - 2.0, high - TILE_HEAD - foot - 2.0 * 7.0 - 2.0);
        if room.0 < 20.0 || room.1 < 10.0 {
            return div().into_any_element();
        }
        // Nothing of it reaches over the tile's round corners.
        let ends = if foot > 0.0 { px(0.0) } else { inner_rpx(CARD_RADIUS) };
        let ground = |on: Rgba| {
            let ground = div().flex_1().min_h(px(0.0)).overflow_hidden().bg(hsla(on));
            ground.px(px(PAD)).py(px(7.0)).rounded_b(ends)
        };
        match &self.shown.body {
            Body::Screen(screen) => ground(screen.ground())
                .debug_selector(|| "tile-screen".into())
                .child(screen.draw_within(room, cx))
                .into_any_element(),
            Body::Chat(chat) => {
                // The letters grow a little with the tile.
                let size = (8.5 + (wide - 190.0) * 0.0125).clamp(8.5, 12.5);
                ground(t.bg).child(chat.draw_within(room, size, cx)).into_any_element()
            }
            Body::Page { picture: Some(picture), .. } => {
                let size = picture.size(0);
                let shape = i32::from(size.height) as f32 / (i32::from(size.width) as f32).max(1.0);
                // From its top, as wide as the tile; the lowest of it is as far up as the corners.
                let (wide, room) = (wide - 2.0, high - TILE_HEAD - foot - 3.0);
                let high = wide * shape;
                let high = if (high - room).abs() < room * 0.06 { room } else { high };
                let picture = gpui::img(gpui::ImageSource::Render(picture.clone()));
                div()
                    .debug_selector(|| "tile-page".into())
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .bg(gpui::white())
                    .rounded_b(ends)
                    .child(
                        picture
                            .w(px(wide))
                            .h(px(high))
                            .object_fit(ObjectFit::Fill)
                            .rounded_b(ends),
                    )
                    .into_any_element()
            }
            Body::Page { at, .. } => self.bare(Some(at.clone()), t),
            Body::Bare => self.bare(None, t),
        }
    }

    /// Nothing to see of it yet: its icon, large, and of a page where it is.
    fn bare(&self, at: Option<SharedString>, t: &ChromeTheme) -> AnyElement {
        let at = at.filter(|at| !at.is_empty()).map(|at| {
            let at = crate::browser_pane::place_of(&at);
            let at = div().max_w_full().px(px(PAD)).child(cut_text("tile-at", at));
            at.text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint))
        });
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(tokens::SPACE_SM))
            .rounded_b(inner_rpx(CARD_RADIUS))
            .bg(hsla(t.bg))
            .child(div().opacity(0.55).child(self.shown.mark.draw(26.0, t.text_faint)))
            .children(at)
            .into_any_element()
    }
}

impl Render for Tile {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let asks = self.shown.state == Some(AgentState::NeedsYou);
        let line = match asks {
            true => t.state(AgentState::NeedsYou.color()),
            false if self.chosen => t.active_frame(),
            false => t.border,
        };
        let foot = self.foot(&t);
        let foot_high = match (&foot, asks) {
            (None, _) => 0.0,
            (Some(_), true) => ASKS,
            (Some(_), false) => FOOT,
        };
        let gone = self.shown.ended;
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(trunkr_ui::rpx(CARD_RADIUS))
            .border_1()
            .border_color(hsla(line))
            .bg(hsla(t.bg))
            .font_family(ui_font())
            .line_height(gpui::relative(tokens::LINE_HEIGHT))
            .text_color(hsla(t.text))
            .hover(|d| d.border_color(hsla(if asks { line } else { t.ring() })))
            .child(self.head(&t))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(hsla(t.border))
                    .when(gone, |d| d.opacity(0.5))
                    .child(self.body(foot_high, &t, cx)),
            )
            .children(foot)
    }
}
