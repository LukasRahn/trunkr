//! The tour of the window: one card after another beside the place it is about, the rest dimmed.
//! What it shows and where its card goes is `trunkr_core::first_steps`. It follows the introduction's
//! last step, and Ctrl+K and Settings start it again.
//!
//! It takes the mouse and the keyboard while it is up: Enter and → go on, ← goes back, Esc ends it, and
//! the shortcut its card shows ends it and does what it always does. A dialog or an agent's question
//! that comes up meanwhile stands alone, and the tour is there again after it.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Context, Div, FocusHandle, FontWeight, KeyDownEvent, Pixels, Window,
    actions, canvas, div, prelude::*, px, relative,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::first_steps::{Sight, card_at};
use trunkr_core::keybindings::{Action, chord_tokens};
use trunkr_core::placement::Rect;
use trunkr_ui::{Button, ButtonVariant, Size, hsla, tabbing_in, ui_font};

use super::messages::Message;
use super::{Boot, Workspace};
use crate::config::AppConfig;

actions!(workspace, [ShowTour]);

/// The card. Its height is one for all, so that its place is known before it is drawn.
const CARD: (f32, f32) = (300.0, 164.0);
/// How far the ring stands off what it is around.
const OFF: f32 = 3.0;

/// The tour, and where the places it shows were drawn last that nothing else asks for.
#[derive(Default)]
pub(super) struct Tour {
    up: Option<Up>,
    pub(super) new_tab: Rc<Cell<Bounds<Pixels>>>,
    pub(super) panel: Rc<Cell<Bounds<Pixels>>>,
    pub(super) account: Rc<Cell<Bounds<Pixels>>>,
}

struct Up {
    sight: Sight,
    focus: FocusHandle,
    /// Next, which has the keyboard.
    main: FocusHandle,
}

/// The keys of `action` as they are bound now, a cap each; `None` without any.
fn key_caps(action: Action, t: &ChromeTheme, cx: &App) -> Option<Div> {
    let bindings = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
    let caps = chord_tokens(bindings.chord(action)?).into_iter().map(|key| {
        div()
            .px(px(5.0))
            .rounded(trunkr_ui::rpx(4.0))
            .bg(hsla(t.bg_active))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .child(key.to_owned())
    });
    Some(div().flex().flex_none().gap(px(3.0)).children(caps))
}

impl Workspace {
    /// The tour from its first place, over the panes where there are any.
    pub(super) fn start_tour(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let under = self.tabs.count() > 0 || self.on_empty_place();
        if self.page.is_some() && self.open.wizard.is_none() {
            if under {
                self.resume(window, cx);
            } else if self.on_first_steps() {
                self.show_home(window, cx);
            }
        }
        self.tour_here(window, cx);
    }

    /// The tour over what shows now. A dialog that is open keeps the keyboard until it goes. Behind a
    /// question it would come up at the answer, in the middle of what the user does then: it does not
    /// start, and says so.
    pub(super) fn tour_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.asks_on_screen() {
            return self.say(Message::news("Tour", "Answer the question first"), cx);
        }
        let main = cx.focus_handle().tab_stop(true);
        if !self.overlay.update(cx, |o, cx| o.focus_after_dialogs(&main, cx)) {
            window.focus(&main, cx);
        }
        self.tour.up = Some(Up { sight: Sight::ALL[0], focus: cx.focus_handle(), main });
        cx.notify();
    }

    pub(super) fn end_tour(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tour.up.take().is_some() {
            self.keys_home(window, cx);
            cx.notify();
        }
    }

    /// What of the tour takes the keyboard while it is up.
    pub(super) fn tour_focus(&self) -> Option<FocusHandle> {
        self.tour.up.as_ref().map(|up| up.main.clone())
    }

    /// Whether the tour lies over the window now: not under what stands alone, which the user has to
    /// reach.
    pub(super) fn tour_shows(&self, cx: &App) -> bool {
        let open = &self.open;
        let covered = open.settings.is_some() || open.picker.is_some() || open.prompts.is_some();
        self.tour.up.is_some()
            && !covered
            && !self.asks_on_screen()
            && self.boot == Boot::Gone
            && self.overlay.read(cx).dialog_count() == 0
    }

    /// The places the window has now. A page covers the strip and the panel.
    fn sights(&self) -> Vec<Sight> {
        let there = |sight: &Sight| match sight {
            Sight::Projects | Sight::Account => self.sidebar.visible && !self.on_first_steps(),
            Sight::NewTab | Sight::Panel => self.page.is_none(),
            Sight::Search | Sight::Bell => true,
        };
        Sight::ALL.into_iter().filter(there).collect()
    }

    fn sight_at(&self, sight: Sight) -> Bounds<Pixels> {
        match sight {
            Sight::Projects => self.sidebar.drawn_at(),
            Sight::NewTab => self.tour.new_tab.get(),
            Sight::Panel => self.tour.panel.get(),
            Sight::Search => self.open.picker_pill.get(),
            Sight::Bell => self.bell_place(),
            Sight::Account => self.tour.account.get(),
        }
    }

    /// The place `by` further on; past the last one the tour is over.
    fn step_tour(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let sights = self.sights();
        let Some(up) = &mut self.tour.up else { return };
        let to = shown(&sights, up.sight).saturating_add_signed(by);
        match sights.get(to) {
            Some(sight) => up.sight = *sight,
            None => return self.end_tour(window, cx),
        }
        window.focus(&up.main, cx);
        cx.notify();
    }

    /// The tour over the window: the dim around the place, a ring on it, and its card.
    pub(super) fn render_tour(
        &self,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let up = self.tour.up.as_ref()?;
        if !self.tour_shows(cx) {
            return None;
        }
        // What came up under it, a clone's project say, may have taken the keyboard: back to the
        // card, or Enter would press what nobody sees.
        if !up.focus.contains_focused(window, cx) {
            cx.defer_in(window, |this, window, cx| {
                if let Some(focus) = this.tour_focus().filter(|_| this.tour_shows(cx)) {
                    window.focus(&focus, cx);
                }
            });
        }
        let sights = self.sights();
        let at = shown(&sights, up.sight);
        let sight = sights[at];
        let size = window.viewport_size();
        let (vw, vh) = (f32::from(size.width), f32::from(size.height));
        // The window's context too: beside the content the tour is in none, and the card's shortcut is
        // one of the window's.
        let over = tabbing_in(div(), "Tour Workspace", &up.focus)
            .track_focus(&up.focus)
            .when_some(crate::key_action(sight.key()), |d, (action, _)| {
                d.on_boxed_action(
                    &*action,
                    cx.listener(|this, action: &dyn gpui::Action, window, cx| {
                        this.end_tour(window, cx);
                        window.dispatch_action(action.boxed_clone(), cx);
                    }),
                )
            })
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.modifiers.modified() {
                    return;
                }
                match e.keystroke.key.as_str() {
                    "right" => this.step_tour(1, window, cx),
                    "left" => this.step_tour(-1, window, cx),
                    "escape" => this.end_tour(window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .absolute()
            .inset_0()
            .occlude()
            .font_family(ui_font())
            .line_height(relative(tokens::LINE_HEIGHT))
            .text_color(hsla(t.text));
        let place = self.sight_at(sight);
        // Drawn elsewhere in this very frame, or for the first time: once more.
        let ws = cx.weak_entity();
        let moved = canvas(
            move |_, window, cx| {
                if ws.read_with(cx, |ws, _| ws.sight_at(sight)).is_ok_and(|now| now != place) {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        );
        let over = over.child(moved.absolute().size_0());
        if place.is_empty() {
            return Some(over.bg(hsla(trunkr_ui::backdrop())).into_any_element());
        }
        let hole = Rect {
            x: f32::from(place.left()) - OFF,
            y: f32::from(place.top()) - OFF,
            w: f32::from(place.size.width) + 2.0 * OFF,
            h: f32::from(place.size.height) + 2.0 * OFF,
        };
        let (x, y) = card_at(hole, CARD, (vw, vh));
        let ring = boxed(hole)
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .border_2()
            .border_color(hsla(t.ring()));
        let card = self.tour_card(sight, (at, sights.len()), &up.main, t, cx);
        let card = card.absolute().left(px(x)).top(px(y)).w(px(CARD.0)).h(px(CARD.1));
        let card = trunkr_ui::motion::fade_in(card, ("tour", at), cx);
        Some(over.children(around(hole, vw, vh)).child(ring).child(card).into_any_element())
    }

    fn tour_card(
        &self,
        sight: Sight,
        (at, of): (usize, usize),
        main: &FocusHandle,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let last = at + 1 == of;
        let dots = (0..of).map(|i| {
            let colour = if i == at { t.text } else { t.text_faint.with_alpha(0.4) };
            div().size(px(6.0)).rounded_full().bg(hsla(colour))
        });
        let quiet = |id: &'static str, label: &'static str| {
            Button::new(id, label).size(Size::Compact).variant(ButtonVariant::Ghost)
        };
        let end = (!last).then(|| {
            quiet("tour-end", "End")
                .on_press(cx.listener(|this, _, window, cx| this.end_tour(window, cx)))
        });
        let back = (at > 0).then(|| {
            quiet("tour-back", "Back")
                .on_press(cx.listener(|this, _, window, cx| this.step_tour(-1, window, cx)))
        });
        let next = Button::new("tour-next", if last { "Done" } else { "Next" })
            .size(Size::Compact)
            .variant(ButtonVariant::Primary)
            .focus_handle(main)
            .on_press(cx.listener(|this, _, window, cx| this.step_tour(1, window, cx)));
        div()
            .debug_selector(|| "tour-card".into())
            .flex()
            .flex_col()
            .p(px(tokens::SPACE_LG))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .bg(hsla(t.bg_elev))
            .border(trunkr_ui::line())
            .border_color(hsla(t.border))
            .shadow(vec![trunkr_ui::shadow(tokens::SHADOW_POPOVER)])
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(tokens::UI_FONT_LG))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(sight.title()),
                    )
                    .children(key_caps(sight.key(), t, cx)),
            )
            .child(
                div()
                    .mt(px(6.0))
                    .flex_1()
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_dim))
                    .child(sight.text()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_XS))
                    .children(dots)
                    .child(div().flex_1())
                    .children(end)
                    .children(back)
                    .child(next),
            )
    }
}

/// Which of `sights` shows for `sight`: itself, or while the window does not have it the next one,
/// or the last.
fn shown(sights: &[Sight], sight: Sight) -> usize {
    let at = sights.iter().position(|there| *there as usize >= sight as usize);
    at.unwrap_or(sights.len() - 1)
}

fn boxed(r: Rect) -> Div {
    div().absolute().left(px(r.x)).top(px(r.y)).w(px(r.w)).h(px(r.h))
}

/// The dim around `hole` in a `vw` x `vh` window, in four boxes that do not lie over each other.
fn around(hole: Rect, vw: f32, vh: f32) -> [Div; 4] {
    let (right, bottom) = (hole.x + hole.w, hole.y + hole.h);
    [
        Rect { x: 0.0, y: 0.0, w: vw, h: hole.y.max(0.0) },
        Rect { x: 0.0, y: bottom, w: vw, h: (vh - bottom).max(0.0) },
        Rect { x: 0.0, y: hole.y, w: hole.x.max(0.0), h: hole.h },
        Rect { x: right, y: hole.y, w: (vw - right).max(0.0), h: hole.h },
    ]
    .map(|r| boxed(r).bg(hsla(trunkr_ui::backdrop())))
}

#[cfg(test)]
mod tests {
    use super::super::areas::tests::{at, draw, window as two_tabs};
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext, size};

    fn sight(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Sight> {
        draw(cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let sights = ws.sights();
            ws.tour.up.as_ref().map(|up| sights[shown(&sights, up.sight)])
        })
    }

    fn start(view: &Entity<Workspace>, sidebar: bool, cx: &mut VisualTestContext) {
        cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.visible = sidebar));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.start_tour(window, cx)));
        draw(cx);
    }

    /// WHEN the tour is up THEN Enter leads to each place, its card whole in the window and not over
    /// the place, and past the last one the keyboard is back in the window.
    #[gpui::test]
    fn enter_leads_through_every_place(cx: &mut TestAppContext) {
        let (view, cx) = two_tabs(cx);
        start(&view, true, cx);
        for want in Sight::ALL {
            assert_eq!(sight(&view, cx), Some(want));
            let card = at("tour-card", cx);
            let place = cx.update(|_, cx| view.read(cx).sight_at(want));
            assert!(!place.is_empty() && !card.intersects(&place), "{want:?}: {card:?} {place:?}");
            assert!(card.left() >= px(0.0) && card.right() <= px(1400.0));
            assert!(card.top() >= px(0.0) && card.bottom() <= px(900.0));
            cx.simulate_keystrokes("enter");
        }
        assert_eq!(sight(&view, cx), None);
        assert!(cx.debug_bounds("tour-card").is_none());
    }

    /// WHEN the sidebar is hidden THEN what is in it is left out; ← goes back and Esc ends it.
    #[gpui::test]
    fn it_shows_only_what_is_there(cx: &mut TestAppContext) {
        let (view, cx) = two_tabs(cx);
        start(&view, false, cx);
        assert_eq!(sight(&view, cx), Some(Sight::NewTab));
        cx.simulate_keystrokes("right");
        assert_eq!(sight(&view, cx), Some(Sight::Panel));
        cx.simulate_keystrokes("left left");
        assert_eq!(sight(&view, cx), Some(Sight::NewTab));
        cx.simulate_keystrokes("escape");
        assert_eq!(sight(&view, cx), None);
    }

    /// WHEN a dialog comes up meanwhile THEN it stands alone, and the tour is there again after it.
    #[gpui::test]
    fn a_dialog_goes_before_the_tour(cx: &mut TestAppContext) {
        let (view, cx) = two_tabs(cx);
        cx.simulate_resize(size(px(1400.0), px(900.0)));
        start(&view, true, cx);
        cx.update(|window, cx| {
            trunkr_ui::confirm(window, cx, "Sure?", "", "Yes", "No", |_, _, _| {})
        });
        draw(cx);
        assert!(cx.debug_bounds("tour-card").is_none());
        cx.simulate_keystrokes("escape");
        assert_eq!(sight(&view, cx), Some(Sight::Projects));
        at("tour-card", cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(sight(&view, cx), Some(Sight::NewTab));
    }

    /// WHEN something under the tour takes the keyboard, as a clone's project that opens does, THEN
    /// the tour has it back: Enter goes on and Esc still ends it.
    #[gpui::test]
    fn the_keyboard_stays_with_the_tour(cx: &mut TestAppContext) {
        let (view, cx) = two_tabs(cx);
        start(&view, true, cx);
        cx.update(|window, cx| {
            let empty = view.read(cx).empty_focus.clone();
            window.focus(&empty, cx);
            view.update(cx, |_, cx| cx.notify());
        });
        draw(cx);
        draw(cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(sight(&view, cx), Some(Sight::NewTab));
        cx.simulate_keystrokes("escape");
        assert_eq!(sight(&view, cx), None);
    }

    /// WHEN an agent asks something meanwhile THEN its card can be answered, the tour is out of the
    /// way until then and goes on after it.
    #[gpui::test]
    fn a_question_goes_before_the_tour(cx: &mut TestAppContext) {
        use super::super::agent_asks::tests as asks;
        let data = tempfile::tempdir().unwrap();
        cx.update(trunkr_ui::init);
        let (view, cx) = asks::setup_with(cx, data.path(), 1, None);
        start(&view, true, cx);
        draw(cx);
        at("tour-card", cx);
        asks::ask(&view, 1, data.path().to_path_buf(), cx);
        draw(cx);
        assert!(cx.update(|_, cx| view.read(cx).asking_pane(1)));
        assert!(cx.debug_bounds("tour-card").is_none());
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.forget_ask(1);
                cx.notify();
            })
        });
        draw(cx);
        draw(cx);
        at("tour-card", cx);
        cx.simulate_keystrokes("right");
        assert_eq!(sight(&view, cx), Some(Sight::NewTab));
    }

    /// WHEN an agent in a pane that is not on screen has asked something THEN its line among the
    /// messages is no reason to hold the tour back.
    #[gpui::test]
    fn a_question_elsewhere_leaves_the_tour_be(cx: &mut TestAppContext) {
        use super::super::agent_asks::tests as asks;
        let data = tempfile::tempdir().unwrap();
        cx.update(trunkr_ui::init);
        let (view, cx) = asks::setup_with(cx, data.path(), 2, None);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.maximize_pane(1, window, cx)));
        asks::ask(&view, 2, data.path().to_path_buf(), cx);
        draw(cx);
        assert!(cx.update(|_, cx| view.read(cx).asking_pane(2)));
        start(&view, true, cx);
        at("tour-card", cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(sight(&view, cx), Some(Sight::NewTab));
    }

    /// WHEN the tour is asked for while a question's card is on screen THEN a message says what has
    /// to go first, and the keyboard stays where it was.
    #[gpui::test]
    fn a_question_on_screen_is_named_as_the_reason(cx: &mut TestAppContext) {
        use super::super::agent_asks::tests as asks;
        let data = tempfile::tempdir().unwrap();
        cx.update(trunkr_ui::init);
        let (view, cx) = asks::setup_with(cx, data.path(), 1, None);
        asks::ask(&view, 1, data.path().to_path_buf(), cx);
        draw(cx);
        let before = cx.update(|window, cx| window.focused(cx));
        start(&view, true, cx);
        assert_eq!(sight(&view, cx), None);
        assert!(cx.debug_bounds("tour-card").is_none());
        assert_eq!(cx.update(|window, cx| window.focused(cx)), before);
        let said = cx.update(|_, cx| {
            let shown = view.read(cx).messages.stack.visible();
            shown.iter().any(|m| m.title == "Tour" && m.line == "Answer the question first")
        });
        assert!(said);
    }

    /// WHEN the shortcut a card shows is pressed THEN the tour ends and the shortcut does what it
    /// always does. Any other one does nothing, and the shortcut overlay does not say it did.
    #[gpui::test]
    fn the_shortcut_a_card_shows_works(cx: &mut TestAppContext) {
        const HELD: gpui::Modifiers = gpui::Modifiers {
            platform: cfg!(target_os = "macos"),
            control: !cfg!(target_os = "macos"),
            alt: false,
            shift: false,
            function: false,
        };
        let (view, cx) = two_tabs(cx);
        cx.update(|_, cx| cx.bind_keys(crate::key_bindings(None)));
        // The search's shortcut, its modifier held for the overlay's moment. Whether the search is
        // open, and whether the overlay says the shortcut did something.
        let press = |cx: &mut VisualTestContext| {
            cx.simulate_modifiers_change(HELD);
            std::thread::sleep(std::time::Duration::from_millis(450));
            cx.simulate_keystrokes("secondary-k");
            let seen = cx.update(|_, cx| {
                let ws = view.read(cx);
                (ws.open.picker.is_some(), ws.hud_result().is_some())
            });
            cx.simulate_modifiers_change(gpui::Modifiers::none());
            seen
        };
        start(&view, true, cx);
        assert_eq!(sight(&view, cx), Some(Sight::Projects));
        assert_eq!(press(cx), (false, false), "not this card's");
        assert_eq!(sight(&view, cx), Some(Sight::Projects));
        while sight(&view, cx) != Some(Sight::Search) {
            cx.simulate_keystrokes("right");
        }
        assert!(press(cx).0);
        assert_eq!(sight(&view, cx), None);
        cx.update(|_, cx| assert!(view.read(cx).tour_focus().is_none()));
    }
}
