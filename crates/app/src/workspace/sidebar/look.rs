//! A look into a pane, right of the list while the pointer rests on its chip or its row: what runs
//! there, how it stands and the end of its screen, or its page's address. It takes no click and no
//! key. While it is up it looks at the pane twice a second and draws again only what is another.

use std::time::Duration;

use gpui::{AnyView, Entity, Task, WeakEntity};
use trunkr_pulse::display;
use trunkr_ui::{LOOK_HEAD, shadow};

use super::*;
use crate::pane::Glance;

const AGAIN: Duration = Duration::from_millis(500);
const WIDTH: f32 = 380.0;
/// How many lines of the screen it shows, and how large they are.
const LINES: usize = 12;
const LINE_FONT: f32 = 11.0;

pub(super) struct PaneLook {
    ws: WeakEntity<Workspace>,
    pane: PaneId,
    shown: Shown,
    _again: Task<()>,
}

/// What it shows of the pane.
#[derive(Clone, PartialEq)]
struct Shown {
    mark: PaneMark,
    name: SharedString,
    state: Option<AgentState>,
    /// That state in words, and for how long it has held.
    says: Option<String>,
    /// What is behind it: what the agent does, or asks.
    doing: Option<String>,
    address: Option<String>,
    screen: Option<Glance>,
}

/// How long something has held, from the first minute on.
fn held(ms: u64) -> Option<String> {
    match ms / 60_000 {
        0 => None,
        minutes if minutes < 60 => Some(format!("{minutes} min")),
        _ => Some(display::age(ms)),
    }
}

impl Shown {
    /// `None`: the pane is gone.
    fn of(ws: &Workspace, pane: PaneId, cx: &App) -> Option<Shown> {
        ws.leaf(pane)?;
        let state = ws.pane_state(pane, cx);
        let words = |state: AgentState| {
            let held = ws.held_ms(pane, trunkr_ui::mono_ms()).and_then(held);
            [Some(state.word().to_owned()), held].into_iter().flatten().collect::<Vec<_>>()
        };
        let ended = !ws.no_shell(pane) && !ws.is_live(pane);
        let view = ws.panes.get(&pane).map(|pane| pane.view.read(cx));
        Some(Shown {
            mark: ws.mark_in_list(pane, cx),
            name: ws.pane_label(pane, cx),
            state,
            says: match state {
                Some(state) => Some(words(state).join(" \u{b7} ")),
                None => ended.then(|| "Ended".to_owned()),
            },
            doing: state.and_then(|state| {
                // An agent of which nothing is known but that it works says only that again.
                ws.pane_doing(pane, cx).filter(|doing| !doing.eq_ignore_ascii_case(state.word()))
            }),
            address: Some(ws.page_address(pane, cx)).filter(|url| !url.is_empty()),
            screen: view.and_then(|view| view.glance(LINES)),
        })
    }
}

impl PaneLook {
    /// The look into `pane`: the one that is up, where that is into the same.
    fn into(ws: &Entity<Workspace>, pane: PaneId, cx: &mut App) -> Option<Entity<PaneLook>> {
        let up = ws.read(cx).sidebar.look.borrow().upgrade();
        if let Some(up) = up.filter(|up| up.read(cx).pane == pane) {
            return Some(up);
        }
        let shown = Shown::of(ws.read(cx), pane, cx)?;
        let of = ws.downgrade();
        let look = cx.new(|cx| PaneLook { ws: of, pane, shown, _again: Self::goes_on(cx) });
        ws.read(cx).sidebar.look.replace(look.downgrade());
        Some(look)
    }

    /// Looks again as long as it is up.
    fn goes_on(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AGAIN).await;
                if this.update(cx, |look, cx| look.look_again(cx)).is_err() {
                    return;
                }
            }
        })
    }

    fn look_again(&mut self, cx: &mut Context<Self>) {
        let now = self.ws.upgrade().and_then(|ws| Shown::of(ws.read(cx), self.pane, cx));
        if let Some(now) = now.filter(|now| *now != self.shown) {
            self.shown = now;
            cx.notify();
        }
    }
}

impl Render for PaneLook {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = chrome(cx);
        let Shown { mark, name, state, says, doing, address, screen } = &self.shown;
        let words = says.as_ref().map(|says| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .children(state.map(|state| state_mark(state, t.bg_elev, MARK, t)))
                .child(div().text_color(hsla(t.text_dim)).child(says.clone()))
        });
        let first = div()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .child(mark.draw_own(tokens::ICON, t.text_dim, t))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(tokens::UI_FONT_MD))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name.clone()),
            )
            .children(words);
        // Under the name, not under the mark.
        let below = |text: &String| {
            let text = div().line_clamp(2).text_ellipsis().child(text.clone());
            text.pl(px(tokens::ICON + tokens::SPACE_SM)).text_color(hsla(t.text_faint))
        };
        let head = div()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(2.0))
            .min_h(px(LOOK_HEAD))
            .px(px(tokens::SPACE_MD))
            .py(px(tokens::SPACE_XS))
            .child(first)
            .children(doing.as_ref().map(below))
            .children(address.as_ref().map(below));
        let screen = screen.as_ref().map(|screen| {
            // The corners of what is round it, less its line.
            let corner = trunkr_ui::rpx(tokens::RADIUS_MD - 1.0);
            div()
                .debug_selector(|| "look-screen".into())
                .px(px(tokens::SPACE_MD))
                .py(px(GAP))
                .border_t_1()
                .border_color(hsla(t.border))
                .rounded_b(corner)
                .bg(hsla(screen.ground()))
                .child(screen.draw(LINE_FONT, cx))
        });
        div()
            .w(px(WIDTH))
            .flex()
            .flex_col()
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .border_1()
            .border_color(hsla(t.border))
            .bg(hsla(t.bg_elev))
            .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
            .font_family(ui_font())
            .text_size(px(tokens::UI_FONT_XS))
            .line_height(gpui::relative(tokens::LINE_HEIGHT))
            .text_color(hsla(t.text))
            .child(head)
            .children(screen)
    }
}

impl Rail {
    /// `over`, a pane's chip or its row, with the look into that pane right of the list.
    pub(super) fn look(
        &self,
        id: impl Into<gpui::ElementId>,
        pane: PaneId,
        over: impl IntoElement,
        cx: &Context<Workspace>,
    ) -> Tip {
        let ws = cx.weak_entity();
        let look = move |_: &mut Window, cx: &mut App| -> Option<AnyView> {
            let ws = ws.upgrade()?;
            Some(PaneLook::into(&ws, pane, cx)?.into())
        };
        Tip::look(id, over, look).beside(&self.column)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::pulse::tests::{ask_approval, setup, waited};
    use gpui::TestAppContext;

    #[test]
    fn a_state_says_how_long_it_has_held() {
        const MIN: u64 = 60_000;
        let says = [MIN - 1, MIN, 59 * MIN, 60 * MIN, 50 * 60 * MIN].map(held);
        assert_eq!(
            says.each_ref().map(Option::as_deref),
            [None, Some("1 min"), Some("59 min"), Some("1h"), Some("2d")]
        );
    }

    /// It says what a pane's row leaves out, and is the same one until the pointer is on another pane;
    /// a pane that went has none.
    #[gpui::test]
    fn a_look_says_what_the_agent_asks(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, 2);
        ask_approval(&view, 2, cx);
        waited(&view, 2, 5 * 60_000, cx);
        cx.update(|_, cx| {
            let look = PaneLook::into(&view, 2, cx).unwrap();
            let shown = look.read(cx).shown.clone();
            assert_eq!(shown.name, view.read(cx).pane_label(2, cx));
            assert_eq!(shown.says.as_deref(), Some("Needs you \u{b7} 5 min"));
            assert_eq!(shown.doing.as_deref(), Some("wants your approval"));
            assert_eq!(PaneLook::into(&view, 2, cx).as_ref(), Some(&look));
            let other = PaneLook::into(&view, 1, cx).unwrap();
            assert_ne!(other, look);
            assert_eq!(other.read(cx).shown.says.as_deref(), Some("Ended"));
            assert!(PaneLook::into(&view, 9, cx).is_none());
        });
    }
}
