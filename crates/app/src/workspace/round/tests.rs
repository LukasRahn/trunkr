use gpui::{Entity, TestAppContext, VisualTestContext};
use trunkr_pulse::Status;

use super::super::NextWaiting;
use super::super::pulse::tests::{ask_approval, click_on, draw, set_status, setup, waited};
use super::*;

type Cx = VisualTestContext;

/// A window with the user in pane 1, while pane 2 has waited for a minute, 3 for five and 4 is done.
fn window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut Cx) {
    let (view, cx) = setup(cx, 4);
    cx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |ws, cx| ws.activate(1, window, cx));
    });
    ask_approval(&view, 2, cx);
    ask_approval(&view, 3, cx);
    waited(&view, 2, 60_000, cx);
    waited(&view, 3, 5 * 60_000, cx);
    set_status(&view, 4, Status::Working, cx);
    set_status(&view, 4, Status::Done, cx);
    draw(cx);
    (view, cx)
}

fn press(cx: &mut Cx) {
    cx.dispatch_action(NextWaiting);
    draw(cx);
}

fn at(view: &Entity<Workspace>, cx: &mut Cx) -> PaneId {
    cx.update(|_, cx| view.read(cx).active)
}

/// Whether a round is under way.
fn on(view: &Entity<Workspace>, cx: &mut Cx) -> bool {
    cx.update(|_, cx| view.read(cx).round.is_some())
}

fn pass(ms: u64, cx: &mut Cx) {
    cx.executor().advance_clock(Duration::from_millis(ms));
    draw(cx);
}

/// WHEN the shortcut is pressed THEN the agent that has waited longest comes into view, with each
/// press the next, then who is done, and in the end the pane the user was in.
#[gpui::test]
fn the_round_goes_to_all_and_back(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let mut went = Vec::new();
    for _ in 0..4 {
        press(cx);
        went.push(at(&view, cx));
    }
    assert_eq!(went, [3, 2, 4, 1]);
    assert!(!on(&view, cx));
    // Nobody is done any more that nobody looked at: the next one ends sooner.
    let went = [3, 2, 1].map(|_| {
        press(cx);
        at(&view, cx)
    });
    assert_eq!(went, [3, 2, 1]);
}

/// WHEN the agent in view has its answer THEN the next comes by itself a moment later, not under the
/// user's hands and not while the same one asks again.
#[gpui::test]
fn it_goes_on_by_itself_once_one_is_answered(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    set_status(&view, 3, Status::Working, cx);
    pass(200, cx);
    assert_eq!(at(&view, cx), 3, "at once");
    // It asks again before the moment is over.
    ask_approval(&view, 3, cx);
    pass(2_000, cx);
    assert_eq!(at(&view, cx), 3, "from under a second question");
    // The user goes on typing after the answer.
    set_status(&view, 3, Status::Working, cx);
    pass(400, cx);
    cx.update(|_, cx| trunkr_ui::typed_now(cx));
    pass(400, cx);
    assert_eq!(at(&view, cx), 3, "from under the user's hands");
    pass(1_200, cx);
    assert_eq!(at(&view, cx), 2);
    // The last ones, and back.
    set_status(&view, 2, Status::Working, cx);
    pass(1_200, cx);
    assert_eq!(at(&view, cx), 4);
    pass(5_000, cx);
    assert_eq!(at(&view, cx), 4, "one that is done waits for the key");
    press(cx);
    assert_eq!((at(&view, cx), on(&view, cx)), (1, false));
}

/// WHEN one came into view by itself THEN a key pressed right then goes nowhere: it was meant for
/// the one before.
#[gpui::test]
fn a_late_key_answers_nobody_else(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    set_status(&view, 3, Status::Working, cx);
    pass(600, cx);
    assert_eq!(at(&view, cx), 2);
    let typed = |cx: &mut Cx| {
        cx.update(|_, cx| view.read(cx).round.as_ref().is_some_and(|round| round.here.typed))
    };
    cx.simulate_keystrokes("enter");
    assert!(!typed(cx), "it went to the pane");
    pass(700, cx);
    cx.simulate_keystrokes("1");
    assert!(typed(cx));
}

/// WHEN Esc is pressed THEN the user is back where they were, on a page too; once they typed in the
/// pane, Esc is the pane's.
#[gpui::test]
fn esc_goes_back(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
    draw(cx);
    let home = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).page.is_some());
    assert!(home(cx));
    press(cx);
    assert_eq!((at(&view, cx), home(cx)), (3, false));
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!((on(&view, cx), home(cx)), (false, true));
    press(cx);
    cx.simulate_keystrokes("x escape");
    draw(cx);
    assert!(on(&view, cx) && !home(cx), "it took the pane's Esc");
    click_on("round-back", cx);
    assert!(home(cx) && !on(&view, cx));
}

/// WHEN something that lies open has the keys, as the search in the pane or the card of the plans,
/// THEN Esc closes that, and the round stays.
#[gpui::test]
fn esc_closes_what_lies_open_first(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    assert_eq!(at(&view, cx), 3);
    cx.update(|window, cx| {
        let pane = view.read(cx).panes[&3].view.clone();
        pane.update(cx, |pane, cx| pane.open_find(&crate::pane::Find, window, cx));
    });
    draw(cx);
    assert!(cx.debug_bounds("find-bar").is_some());
    cx.simulate_keystrokes("a escape");
    draw(cx);
    assert!(cx.debug_bounds("find-bar").is_none() && on(&view, cx));
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.toggle_plans(window, cx)));
    draw(cx);
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(on(&view, cx), "it was the card's");
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(!on(&view, cx), "it is the round's again");
}

/// WHEN the user goes elsewhere themselves THEN the round is over and takes them nowhere; its × ends
/// it where they are.
#[gpui::test]
fn going_elsewhere_ends_it(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(4, window, cx)));
    draw(cx);
    assert!(!on(&view, cx));
    set_status(&view, 3, Status::Working, cx);
    pass(3_000, cx);
    assert_eq!(at(&view, cx), 4);
    press(cx);
    assert_eq!(at(&view, cx), 2);
    click_on("round-stay", cx);
    assert_eq!((at(&view, cx), on(&view, cx)), (2, false));
}

/// WHEN one is put off on the way THEN the round goes on as if it had its answer.
#[gpui::test]
fn one_that_is_put_off_is_no_longer_waited_for(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    press(cx);
    let later = Some(trunkr_pulse::later::Put::Later(None));
    cx.update(|_, cx| view.update(cx, |ws, cx| ws.set_put(3, later, cx)));
    pass(1_200, cx);
    assert_eq!(at(&view, cx), 2);
}

/// One agent, in the pane the user is in: there is no way to go, and so no round.
#[gpui::test]
fn nobody_else_waits(cx: &mut TestAppContext) {
    let (view, cx) = setup(cx, 2);
    cx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |ws, cx| ws.activate(1, window, cx));
    });
    press(cx);
    assert_eq!((at(&view, cx), on(&view, cx)), (1, false));
    ask_approval(&view, 1, cx);
    press(cx);
    assert_eq!((at(&view, cx), on(&view, cx)), (1, false));
}
