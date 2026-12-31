//! Home's part about the last restart, while there is something to say: who waits for the user and
//! why, who goes on, and who has got done since. A row leads to its pane, and one that waits goes on
//! from here. One that has got done is gone once the user looked at it, here or there.

use gpui::{AnyElement, Context, Div, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::layout::leaf_id;
use trunkr_pulse::state::AgentState;
use trunkr_ui::{Button, ButtonVariant, ScrollArea, Size, Tip, hovering};

use super::super::come_back::{Came, Since};
use super::super::pulse::state_mark;
use super::{
    BAR, HEADING, Home, ROW_GAP, ROW_HEIGHT, body, item, item_look, line, row_tile, section_title,
};
use crate::theme::frame;

/// So many rows stand there at once. Of more the last one is half, which says so.
const ROWS: usize = 4;

impl Home {
    pub(super) fn render_came_back(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let ws = self.workspace.upgrade()?;
        let all = ws.read(cx).since_restart(cx);
        if all.is_empty() {
            return None;
        }
        let waiting = all.iter().filter(|one| one.may_go_on).count();
        let go = (waiting > 1).then(|| {
            let ws = self.workspace.clone();
            Button::new("home-back-all", "Go on with all").variant(ButtonVariant::Text).on_press(
                move |_, window, cx| {
                    let _ = ws.update(cx, |ws, cx| ws.go_on_all(window, cx));
                },
            )
        });
        let title =
            section_title("Since the restart", Some(all.len()), t).child(div().flex_1()).children(
                go.map(|go| div().debug_selector(|| "home-back-all".into()).flex_none().child(go)),
            );
        let rows = if all.len() > ROWS { ROWS as f32 - 0.5 } else { all.len() as f32 };
        let high = rows * (ROW_HEIGHT + ROW_GAP);
        let rows: Vec<AnyElement> = all.iter().map(|one| self.back_row(one, t, cx)).collect();
        let list =
            ScrollArea::new("home-back", &self.back_scroll).bar_in_margin().padding(BAR, 0.0);
        Some(
            div()
                .debug_selector(|| "home-back".into())
                .flex()
                .flex_col()
                .flex_none()
                .h(px(HEADING + high))
                .mb(px(tokens::SPACE_LG))
                .child(title)
                .child(div().flex_1().min_h(px(0.0)).mr(px(-BAR)).child(list.children(rows))),
        )
    }

    fn back_row(&self, one: &Came, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let id = one.id;
        let (words, state) = match &one.since {
            Since::Waits(line) => (&**line, AgentState::NeedsYou),
            Since::GoesOn => ("Goes on", AgentState::Working),
            Since::Done => ("Went on, and is done", AgentState::Done),
        };
        let first = div().flex().items_center().child(line(
            ("home-back-name", id),
            one.name.clone(),
            tokens::UI_FONT_MD,
            t.text,
        ));
        let place = Some(&*one.place).filter(|place| !place.is_empty());
        let under = [Some(words), place].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ");
        let ws = self.workspace.clone();
        let go = one.may_go_on.then(|| {
            let ws = ws.clone();
            let go = Button::new(("home-back-go", id), "Go on").size(Size::Compact).on_press(
                move |_, window, cx| {
                    let _ = ws.update(cx, |ws, cx| ws.go_on(id, window, cx));
                },
            );
            let go = Tip::new(("home-back-go-tip", id), "It looks at what is done first", go);
            div()
                .debug_selector(move || format!("home-back-go-{id}"))
                .flex_none()
                // The row's own click leads to the pane.
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(go)
        });
        let dot = frame(cx).status_dot;
        let mark = div().flex_none().child(state_mark(state, t.bg_elev, dot, t));
        let row = item(("home-back", id), false, false, false, t)
            .debug_selector(move || format!("home-back-{id}"))
            .pr(px(tokens::SPACE_MD))
            .child(row_tile(one.icon.draw_own(tokens::ICON, t.text_dim, t)))
            .child(body(first, ("home-back-line", id), under, t))
            .children(go)
            .child(mark);
        let row = hovering(("home-back", id), row, item_look(false, t));
        row.on_press(tokens::RADIUS_SM, move |_, window, cx| {
            let _ = ws.update(cx, |ws, cx| ws.show_pane_of(&leaf_id(id), window, cx));
        })
        .into_any_element()
    }
}
