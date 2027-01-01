//! The round: the shortcut to the agent that waits (#753) goes on from one to the next until none is
//! left, then back to where the user was. First those that need them, a card before a question in the
//! pane and the longest wait first, then those that are done and nobody has looked at. Once one has
//! its answer the view goes on by itself, but never from under the user's hands: a moment after the
//! last key, not while the same agent asks again, nor while something written is still unsent. Whoever
//! came into view by itself takes no key for a moment: it was meant for the one before.
//!
//! Esc goes back while nothing was typed there yet; from then on it is the pane's own. Going
//! elsewhere by hand ends the round where that leads.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, AnyView, ClickEvent, Context, Div, FontWeight, KeyDownEvent, Stateful, Task,
    WeakFocusHandle, Window, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::doc_tabs::DocKind;
use trunkr_core::keybindings::Action as KeyAction;
use trunkr_core::layout::{PaneId, leaf_id};
use trunkr_core::motion::{Curve, Side};
use trunkr_core::projects::Place;
use trunkr_pulse::state::AgentState;
use trunkr_ui::{Tip, hsla, mono_ms, motion};

use super::Workspace;
use super::pulse::state_mark;
use super::settings::config_of;
use super::sidebar::row_button;
use crate::icons;

/// How long after its answer an agent stays in view, at least.
const REST: Duration = Duration::from_millis(550);
/// How long a pane that came into view by itself takes no key.
const LANDED: Duration = Duration::from_millis(600);
const PILL_H: f32 = 34.0;
/// The least room that has the shortcuts beside the pill's words.
const ROOMY: f32 = 430.0;

/// A round under way.
pub(super) struct Round {
    from: Start,
    been: Vec<Stop>,
    here: Stop,
    /// On to the next one, a moment after the answer.
    goes: Option<Task<()>>,
    /// When `here` came into view by itself.
    landed: Option<Instant>,
}

/// Where the user was.
struct Start {
    pane: PaneId,
    /// That pane was in front, so the way back is the way to it.
    in_front: bool,
    page: Option<AnyView>,
    doc: Option<DocKind>,
    chosen: Option<Place>,
    maximized: Option<PaneId>,
    keys: Option<WeakFocusHandle>,
}

/// One the round went to.
#[derive(Clone, Copy, PartialEq)]
struct Stop {
    pane: PaneId,
    /// It waits for the user; else it is done.
    needs: bool,
    /// Since when, as of then: the same one with another question is gone to again.
    since: Option<i64>,
    /// The pane that was active then. Another one is the user's own way.
    active: PaneId,
    /// The user typed there.
    typed: bool,
}

impl Workspace {
    /// The shortcut: starts a round, or goes on with the one under way.
    pub(super) fn next_waiting(
        &mut self,
        _: &super::NextWaiting,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.round.as_ref().is_some_and(|round| self.is_at(&round.here)) {
            return self.round_on(false, window, cx);
        }
        self.round = None;
        let stops = self.stops(cx);
        // The one the user is at comes last, as the way back, but for its card: that gets the keys.
        let own = |stop: &&Stop| stop.pane == self.active && self.panes_in_front();
        let first = stops.iter().find(|stop| !own(stop) || self.has_card(stop.pane)).copied();
        let Some(first) = first else {
            let says =
                if stops.is_empty() { "No agent needs you" } else { "No other agent needs you" };
            return trunkr_ui::flash(window, cx, says);
        };
        // The active pane's own card comes before all others.
        let card = stops.iter().find(|stop| own(stop) && self.has_card(stop.pane)).copied();
        let first = card.unwrap_or(first);
        let from = Start {
            pane: self.active,
            in_front: self.panes_in_front(),
            page: self.page.clone(),
            doc: self.side.front(),
            chosen: self.projects.chosen.clone(),
            maximized: self.maximized_in_tab(),
            keys: window.focused(cx).map(|keys| keys.downgrade()),
        };
        // To the only one, which is in front already, there is no way and none back.
        let alone = stops.len() == 1 && first.pane == self.active && self.panes_in_front();
        let here = self.go_to_stop(first, window, cx);
        if !alone {
            self.round = Some(Round { from, been: Vec::new(), here, goes: None, landed: None });
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn round_at(&self) -> Option<PaneId> {
        self.round.as_ref().map(|round| round.here.pane)
    }

    fn has_card(&self, pane: PaneId) -> bool {
        self.asks.iter().any(|ask| ask.pane == pane)
    }

    /// All the round has to go to now: who needs the user, then who is done.
    fn stops(&self, cx: &gpui::App) -> Vec<Stop> {
        let now = mono_ms();
        let first = self.first_card();
        let cards = first.into_iter().chain(self.asks.iter().map(|ask| ask.pane));
        let mut needs: Vec<PaneId> = Vec::new();
        for pane in cards.chain(self.needing(now, cx)) {
            if !needs.contains(&pane) {
                needs.push(pane);
            }
        }
        let done = |id: &PaneId| self.state_shown(*id, cx) == Some(AgentState::Done);
        let mut done: Vec<PaneId> =
            self.panes.keys().copied().filter(|id| done(id) && !needs.contains(id)).collect();
        done.sort_by_key(|&id| (std::cmp::Reverse(self.held_ms(id, now)), id));
        let stop = |pane: PaneId, needs: bool| Stop {
            pane,
            needs,
            since: self.held_since(pane),
            active: self.active,
            typed: false,
        };
        let needs = needs.into_iter().map(|pane| stop(pane, true));
        needs.chain(done.into_iter().map(|pane| stop(pane, false))).collect()
    }

    /// Those the round has not been to, without the one it is at and the one it leads back to.
    fn left_of(&self, round: &Round, cx: &gpui::App) -> Vec<Stop> {
        let same = |a: &Stop, b: &Stop| a.pane == b.pane && (!b.needs || a.since == b.since);
        let been = |stop: &Stop| {
            stop.pane == round.here.pane
                || round.from.in_front && stop.pane == round.from.pane
                || round.been.iter().any(|been| same(been, stop))
        };
        self.stops(cx).into_iter().filter(|stop| !been(stop)).collect()
    }

    /// Brings `stop` into view: its card gets the keys, if it asks on one.
    fn go_to_stop(&mut self, stop: Stop, window: &mut Window, cx: &mut Context<Self>) -> Stop {
        let pane = stop.pane;
        if !self.has_card(pane) {
            self.show_pane_of(&leaf_id(pane), window, cx);
        } else {
            // Its card is at its pane: that comes on screen first.
            if self.question_away(pane) {
                self.show_pane_of(&leaf_id(pane), window, cx);
            }
            self.go_to_card(pane, window, cx);
        }
        Stop { active: self.active, ..stop }
    }

    /// Whether the user is still where the round brought them: at its pane, in front of its window, or
    /// on Home, which has the card itself.
    fn is_at(&self, stop: &Stop) -> bool {
        let gone = !self.panes.contains_key(&stop.pane);
        gone || self.active == stop.active
            && self.open.settings.is_none()
            && (self.panes_in_front()
                || self.detached.panes.contains_key(&stop.pane)
                || self.on_home() && self.has_card_on_home(stop.pane))
    }

    /// On to the next one; back once none is left. `by_itself`: nobody pressed anything, so the keys
    /// and the pointer may still be meant for what was here.
    fn round_on(&mut self, by_itself: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(round) = &self.round else { return };
        let Some(next) = self.left_of(round, cx).into_iter().next() else {
            return self.round_back(window, cx);
        };
        // A window of its own would come up in front of what the user does.
        if by_itself && self.detached.panes.contains_key(&next.pane) {
            return;
        }
        let now = cx.background_executor().now();
        let here = self.go_to_stop(next, window, cx);
        if by_itself {
            trunkr_ui::rest_pointer(window, cx);
        }
        if let Some(round) = &mut self.round {
            let was = std::mem::replace(&mut round.here, here);
            round.been.push(was);
            round.goes = None;
            round.landed = by_itself.then_some(now);
        }
        cx.notify();
    }

    /// The round is over, and the user is where it began: the same tab, pane and page, with the keys
    /// where they were.
    pub(super) fn round_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Round { from, .. }) = self.round.take() else { return };
        if self.panes.contains_key(&from.pane) || self.no_shell(from.pane) {
            self.show_pane_of(&leaf_id(from.pane), window, cx);
            if let Some(full) = from.maximized.filter(|&full| self.maximized_in_tab() != Some(full))
            {
                self.maximize_pane(full, window, cx);
                self.activate(from.pane, window, cx);
            }
        }
        if let Some(doc) = from.doc {
            self.show_doc(doc, window, cx);
        }
        self.projects.chosen = from.chosen;
        self.page = from.page;
        if let Some(keys) = from.keys.and_then(|keys| keys.upgrade()) {
            window.focus(&keys, cx);
        }
        trunkr_ui::rest_pointer(window, cx);
        cx.notify();
    }

    /// The round is over, and the user stays.
    fn round_ends_here(&mut self, cx: &mut Context<Self>) {
        self.round = None;
        cx.notify();
    }

    /// Whether the agent the round is at has what it waited for.
    fn has_answer(&self, stop: &Stop, cx: &gpui::App) -> bool {
        if !self.panes.contains_key(&stop.pane) {
            return true;
        }
        match stop.needs {
            true => self.state_shown(stop.pane, cx) != Some(AgentState::NeedsYou),
            // It was done, and has something new to do.
            false => self.pane_state(stop.pane, cx) == Some(AgentState::Working),
        }
    }

    /// Something changed in the window: the round ends if the user went elsewhere, and goes on in a
    /// moment if the agent it is at has its answer.
    pub(super) fn follow_round(&mut self, cx: &mut Context<Self>) {
        let Some(round) = &self.round else { return };
        if !self.is_at(&round.here) {
            self.round = None;
            return;
        }
        let answered = self.has_answer(&round.here, cx);
        if answered == round.goes.is_some() {
            return;
        }
        // The same agent asks again: it stays, as a stop of its own.
        let since = self.held_since(round.here.pane);
        let goes = answered.then(|| self.wait_then_go_on(REST, cx));
        let Some(round) = &mut self.round else { return };
        round.goes = goes;
        if !answered {
            round.here.since = since;
        }
    }

    fn wait_then_go_on(&self, wait: Duration, cx: &mut Context<Self>) -> Task<()> {
        let main = self.main_window;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = main.update(cx, |_, window, cx| {
                let _ = this.update(cx, |ws, cx| ws.round_may_go_on(window, cx));
            });
        })
    }

    /// The moment after the answer is over: on, unless the user's hands are still at it.
    fn round_may_go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(round) = &self.round else { return };
        let here = round.here;
        if !self.is_at(&here) || !self.has_answer(&here, cx) {
            return;
        }
        let overlay = self.overlay.read(cx);
        let menu_or_dialog = overlay.menu_open() || overlay.dialog_count() > 0;
        let writes = self.panes.get(&here.pane).is_some_and(|p| p.view.read(cx).has_unsent());
        // An open menu, a dialog or a list is theirs too; the button and the shortcut lead on.
        if writes || menu_or_dialog || self.open.list() {
            return;
        }
        if let Some(left) = trunkr_ui::types_for(cx) {
            let again = self.wait_then_go_on(left, cx);
            if let Some(round) = &mut self.round {
                round.goes = Some(again);
            }
            return;
        }
        self.round_on(true, window, cx);
    }

    /// Whether a key goes to the agent the round is at, or to its card.
    fn keys_at_the_agent(&self, window: &Window, cx: &gpui::App) -> bool {
        let Some(pane) = self.round.as_ref().and_then(|round| self.panes.get(&round.here.pane))
        else {
            return false;
        };
        let nowhere = window.focused(cx).is_none() || self.focus.is_focused(window);
        nowhere
            || self.card_with_keys(window).is_some()
            || pane.view.read(cx).keys_at_agent(window, cx)
    }

    /// A key while a round is under way: Esc goes back while nothing was typed here, and one right
    /// after somebody came into view by itself goes nowhere.
    pub(super) fn round_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &e.keystroke;
        let now = cx.background_executor().now();
        let at_the_agent = self.keys_at_the_agent(window, cx);
        let Some(round) = &mut self.round else { return };
        // The app's own shortcuts stay: the one that goes on is among them.
        if key.modifiers.control || key.modifiers.alt || key.modifiers.platform {
            return;
        }
        // What lies open there, as a menu, a search or a name being typed, has keys of its own.
        if !at_the_agent {
            return;
        }
        if key.key == "escape" && !key.modifiers.modified() && !round.here.typed {
            cx.stop_propagation();
            return self.round_back(window, cx);
        }
        if round.landed.is_some_and(|at| now.duration_since(at) < LANDED) {
            return cx.stop_propagation();
        }
        if !round.here.typed {
            round.here.typed = true;
            cx.notify();
        }
    }

    /// Where the round is, over the middle of the panes: which of how many, the way on, and the way
    /// back.
    pub(super) fn render_round(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let round = self.round.as_ref()?;
        let area = self.side.panes_at.get();
        let (needs, answered) = (round.here.needs, round.goes.is_some());
        let left = self.left_of(round, cx);
        let of = |stops: &[Stop]| stops.iter().filter(|stop| stop.needs == needs).count();
        let (at, all) = (of(&round.been) + 1, of(&round.been) + 1 + of(&left));
        let word = if needs { "waiting" } else { "done" };
        let says = match (answered, all) {
            (true, _) => "Answered".to_owned(),
            (_, 1) => format!("1 {word}"),
            _ => format!("{at} of {all} {word}"),
        };
        let mark = match answered {
            true => icons::icon(icons::CHECK, 13.0)
                .text_color(hsla(t.state(AgentState::Done.color())))
                .into_any_element(),
            false if needs => state_mark(AgentState::NeedsYou, t.bg_elev, 9.0, t),
            false => state_mark(AgentState::Done, t.bg_elev, 9.0, t),
        };
        let roomy = f32::from(area.size.width) >= ROOMY;
        let chords = crate::resolved_bindings(config_of(cx));
        let next_key = chords.chord(KeyAction::NextWaiting).filter(|_| roomy).map(str::to_owned);
        let next = way("round-next", if left.is_empty() { "Finish" } else { "Next" }, next_key, t)
            .on_click(cx.listener(|ws, _: &ClickEvent, window, cx| ws.round_on(false, window, cx)));
        let esc = (roomy && !round.here.typed).then(|| "Esc".to_owned());
        let back = way("round-back", "Back", esc, t)
            .on_click(cx.listener(|ws, _: &ClickEvent, window, cx| ws.round_back(window, cx)));
        let back = Tip::new("round-back-tip", "To where you were", back);
        let stay = row_button("round-stay", icons::CLOSE, t)
            .debug_selector(|| "round-stay".into())
            .on_click(cx.listener(|ws, _: &ClickEvent, _, cx| ws.round_ends_here(cx)));
        let pill = div()
            .id("round")
            .debug_selector(|| "round".into())
            .occlude()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(PILL_H))
            .pl(px(tokens::SPACE_MD))
            .pr(px(tokens::SPACE_XS))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.border_active))
            .shadow_lg()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .child(div().flex_none().child(mark))
            .child(
                div()
                    .flex_none()
                    .pr(px(tokens::SPACE_SM))
                    .font_weight(FontWeight::MEDIUM)
                    .child(says),
            )
            .child(next)
            .child(back)
            .child(Tip::new("round-stay-tip", "Stay here", stay));
        let pill =
            motion::card_in(pill, "round-in", tokens::FADE_MS, Side::Above, Curve::EASE_OUT, cx);
        // In the line of the tabs, whose room is mostly free, and never over what a pane says.
        let top = (f32::from(area.top()) - PILL_H - 3.0).max(3.0);
        let place = div()
            .absolute()
            .top(px(top))
            .left(area.left())
            .w(area.size.width)
            .flex()
            .justify_center()
            .child(pill);
        Some(place.into_any_element())
    }
}

/// A way on or back in the pill, with the key that goes it.
fn way(
    id: &'static str,
    label: &'static str,
    key: Option<String>,
    t: &ChromeTheme,
) -> Stateful<Div> {
    let hover = t.hover;
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .h(px(PILL_H - 10.0))
        .px(px(tokens::SPACE_SM))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
        .cursor_pointer()
        .hover(move |d| d.bg(hsla(hover)))
        .child(label)
        .children(key.map(|key| {
            let faint = div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint));
            faint.child(key)
        }))
}

#[cfg(test)]
mod tests;
