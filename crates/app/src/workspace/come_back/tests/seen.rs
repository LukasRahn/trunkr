//! What the user sees of those that come back, and what their clicks do.

use gpui::{Modifiers, px, size};
use trunkr_ui::mono_ms;

use super::super::line::{FRESH, Line};
use super::*;

fn draw(cx: &mut Cx) {
    for _ in 0..2 {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        settle(cx);
    }
}

fn click(selector: String, cx: &mut Cx) {
    draw(cx);
    // A test's selectors live as long as it.
    let selector: &'static str = selector.leak();
    let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
    cx.simulate_click(at, Modifiers::none());
    settle(cx);
    draw(cx);
}

fn shows(selector: String, cx: &mut Cx) -> bool {
    cx.debug_bounds(selector.leak()).is_some()
}

fn state(view: &Entity<Workspace>, id: PaneId, cx: &mut Cx) -> Option<AgentState> {
    cx.update(|_, cx| view.read(cx).pane_state(id, cx))
}

fn at_pane(view: &Entity<Workspace>, id: PaneId, cx: &mut Cx) -> Option<Line> {
    cx.update(|_, cx| view.read(cx).come_back_line(id, cx))
}

/// Home's rows: whose, how it stands, and whether "Go on" is there.
fn home(view: &Entity<Workspace>, cx: &mut Cx) -> Vec<(PaneId, Since, bool)> {
    cx.update(|_, cx| {
        let all = view.read(cx).since_restart(cx);
        all.into_iter().map(|one| (one.id, one.since, one.may_go_on)).collect()
    })
}

/// WHEN an agent goes on in a terminal THEN a line under it says so for a while, and is gone once
/// its turn is over.
#[gpui::test]
fn a_terminal_says_that_its_agent_goes_on(cx: &mut TestAppContext) {
    let (view, cx, world) = window(2, cx);
    comes_back(&view, [1, 2].map(|id| world.back(id, Fate::GoesOn)).into(), &world, cx);
    draw(cx);
    assert!(shows("back-1".into(), cx) && shows("back-stop-1".into(), cx));
    assert_eq!(at_pane(&view, 2, cx), Some(Line::GoesOn), "its turn comes");
    works(&world, &view, 1, cx);
    assert_eq!(at_pane(&view, 1, cx), Some(Line::GoesOn));
    after(FRESH, cx);
    assert_eq!(at_pane(&view, 1, cx), None, "it stands there for ever");
    says_it(&view, 1, world.info(Status::Done, Key::Done, 1), cx);
    assert_eq!(at_pane(&view, 1, cx), None);
    assert!(steps(&view, cx).iter().all(|(id, _)| *id == 2));
}

/// WHEN the user stops one whose turn has not come THEN it opens with its conversation and hears
/// nothing; one that was told already is stopped as it begins.
#[gpui::test]
fn stop_leaves_it_at_rest_in_its_conversation(cx: &mut TestAppContext) {
    let (view, cx, world) = window(2, cx);
    comes_back(&view, [1, 2].map(|id| world.back(id, Fate::GoesOn)).into(), &world, cx);
    assert_eq!(world.started(), [1]);
    change(&view, cx, |ws, window, cx| ws.stays_put(2, window, cx));
    settle(cx);
    let typed = world.typed();
    assert_eq!(typed, [(2, format!("claude --resume {}", sid(2)))]);
    let sent = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).take_sent());
    let _ = sent(cx);
    click("back-stop-1".into(), cx);
    assert_eq!((sent(cx).as_str(), steps(&view, cx)), ("", vec![(1, Step::Stops)]));
    assert_eq!(at_pane(&view, 1, cx), None);
    works(&world, &view, 1, cx);
    assert_eq!(sent(cx), "\u{1b}");
    assert!(steps(&view, cx).is_empty());
    after(GAP * 2, cx);
    assert_eq!(world.noted(), [], "the next start has them go on");
}

/// WHEN the user stops an agent at work, or types into its pane THEN that is theirs, and nothing is
/// said of it as if it had failed.
#[gpui::test]
fn one_the_user_stops_is_not_said_to_wait(cx: &mut TestAppContext) {
    let (view, cx, world) = window(1, cx);
    comes_back(&view, vec![world.back(1, Fate::GoesOn)], &world, cx);
    works(&world, &view, 1, cx);
    change(&view, cx, |ws, _, cx| ws.typed_on_the_way(1, cx));
    rests(&world, &view, 1, cx);
    assert!(steps(&view, cx).is_empty() && home(&view, cx).is_empty());
}

/// WHEN an agent says that it has started once it is at work already THEN it is on its way still, for
/// the user and for the next start.
#[gpui::test]
fn one_that_says_late_that_it_started_goes_on(cx: &mut TestAppContext) {
    let (view, cx, world) = window(1, cx);
    comes_back(&view, vec![world.back(1, Fate::GoesOn)], &world, cx);
    works(&world, &view, 1, cx);
    rests(&world, &view, 1, cx);
    assert_eq!(steps(&view, cx), [(1, Step::Goes)]);
    assert_eq!(home(&view, cx), [(1, Since::GoesOn, false)]);
    after(GAP * 2, cx);
    assert_eq!(world.noted(), [("pane-1".into(), At::Works, None)]);
    says_it(&view, 1, world.info(Status::Done, Key::Done, 1), cx);
    assert!(steps(&view, cx).is_empty());
}

/// WHEN agents wait for the user THEN each has the mark of one that does and a line under its pane
/// with the reason; "Go on" has it go on, the cross leaves it at rest.
#[gpui::test]
fn who_waits_says_why_and_what_to_do(cx: &mut TestAppContext) {
    let (view, cx, world) = window_of(Agent::OpenCode, 3, cx);
    let who = [1, 2, 3].map(|id| world.back(id, Fate::Waits(Why::Twice))).into();
    comes_back(&view, who, &world, cx);
    let needs = Some(AgentState::NeedsYou);
    assert_eq!([1, 2, 3].map(|id| state(&view, id, cx)), [needs; 3]);
    cx.update(|_, cx| {
        let ws = view.read(cx);
        let tip = ws.state_tip(1, AgentState::NeedsYou, cx);
        assert_eq!(tip, "Needs you: Trunkr stopped hard twice within half an hour");
        assert_eq!(ws.needing(mono_ms(), cx).len(), 3, "the bell says nothing of them");
        // Their panes are at rest: a text may go into the prompt, and no frame blinks.
        assert!(!ws.asks_user(1, cx) && ws.blink_color_of(1, cx).is_none());
        assert!(ws.any_rests());
    });
    click("back-go-1".into(), cx);
    assert_eq!(world.started(), [1]);
    assert_eq!(at_pane(&view, 1, cx), Some(Line::GoesOn));
    change(&view, cx, |ws, window, cx| ws.activate(2, window, cx));
    click("back-rest-2".into(), cx);
    assert!(world.started().is_empty());
    assert_eq!((state(&view, 2, cx), at_pane(&view, 2, cx)), (None, None));
    let left: Vec<PaneId> = steps(&view, cx).into_iter().map(|(id, _)| id).collect();
    assert_eq!(left, [1, 3]);
}

/// WHEN one waits alone, in view THEN no message says it a second time.
#[gpui::test]
fn one_in_view_says_it_itself(cx: &mut TestAppContext) {
    let (view, cx, world) = window(2, cx);
    comes_back(&view, vec![world.back(1, Fate::Waits(Why::Setting))], &world, cx);
    assert_eq!(line(&view, cx), None);
    assert_eq!(at_pane(&view, 1, cx), Some(Line::Waits(Why::Setting)));
}

/// WHEN the turn of one that goes on breaks off THEN its pane says what of: no connection, or signed
/// out, where that is known.
#[gpui::test]
fn a_turn_that_breaks_off_says_what_of(cx: &mut TestAppContext) {
    let (view, cx, world) = window(3, cx);
    comes_back(&view, [1, 2, 3].map(|id| world.back(id, Fate::GoesOn)).into(), &world, cx);
    for (id, broke) in [(1, None), (2, Some(Why::Offline)), (3, Some(Why::SignedOut))] {
        change(&view, cx, |ws, window, cx| ws.activate(id, window, cx));
        settle(cx);
        works(&world, &view, id, cx);
        let failed = PulseInfo { failed: true, broke, ..world.info(Status::Done, Key::Done, id) };
        says_it(&view, id, failed, cx);
        let why = broke.unwrap_or(Why::Failed);
        assert_eq!(at_pane(&view, id, cx), Some(Line::Waits(why)));
    }
    after(GAP * 2, cx);
    let whys: Vec<_> = world.noted().into_iter().map(|(_, _, why)| why).collect();
    assert_eq!(whys, [Some(Why::Failed), Some(Why::Offline), Some(Why::SignedOut)]);
}

/// WHEN agents break off where the user does not look THEN one line says so of all of them and lets
/// them go on, none is said to be done, and it follows who still waits.
#[gpui::test]
fn those_that_break_off_have_one_line(cx: &mut TestAppContext) {
    let (view, cx, world) = window_of(Agent::OpenCode, 3, cx);
    comes_back(&view, [1, 2].map(|id| world.back(id, Fate::GoesOn)).into(), &world, cx);
    change(&view, cx, |ws, window, cx| ws.maximize_pane(3, window, cx));
    let breaks_off = |id: PaneId, cx: &mut Cx| {
        works(&world, &view, id, cx);
        let broke = Some(Why::Offline);
        let failed = PulseInfo { failed: true, broke, ..world.info(Status::Done, Key::Done, id) };
        says_it(&view, id, failed, cx);
    };
    let of = |id: PaneId, cx: &mut Cx| {
        let name = cx.update(|_, cx| view.read(cx).pane_label(id, cx));
        Some((name.to_string(), "No connection".to_owned()))
    };
    breaks_off(1, cx);
    assert_eq!(line(&view, cx), of(1, cx));
    after(TURN, cx);
    breaks_off(2, cx);
    assert_eq!(line(&view, cx), Some(("2 agents wait".into(), "No connection".into())));
    let all = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).messages.stack.visible().len());
    assert_eq!(all(cx), 1, "one is said to be done");
    change(&view, cx, |ws, window, cx| ws.go_on(1, window, cx));
    assert_eq!(line(&view, cx), of(2, cx));
    change(&view, cx, |ws, window, cx| ws.stays_put(2, window, cx));
    assert_eq!((line(&view, cx), all(cx)), (None, 0));
}

/// WHEN an agent waits at its limit THEN the line of the limit is the one there is, and once it is
/// over the pane says that there is room again.
#[gpui::test]
fn at_its_limit_there_is_one_line(cx: &mut TestAppContext) {
    let (view, cx, world) = window(1, cx);
    comes_back(&view, vec![world.back(1, Fate::Waits(Why::Limit))], &world, cx);
    assert_eq!(at_pane(&view, 1, cx), Some(Line::Waits(Why::Limit)));
    let until = |at: u64, cx: &mut Cx| {
        change(&view, cx, |ws, _, _| {
            ws.panes.get_mut(&1).unwrap().limit.wait_at(Some(Some(at)));
        });
        draw(cx);
        shows("waits-1".into(), cx)
    };
    assert!(until(epoch_now_ms() + 60 * MIN, cx), "the limit's own line");
    assert!(!shows("back-1".into(), cx), "two lines under one pane");
    // To go on now would only bring it there again.
    let helps = |cx: &mut Cx| (home(&view, cx), cx.update(|_, cx| view.read(cx).any_rests()));
    let (rows, rests) = helps(cx);
    let resets = |line: &str| line.starts_with("Limit reached. Resets");
    assert!(matches!(&rows[..], [(1, Since::Waits(line), false)] if resets(line)), "{rows:?}");
    assert!(!rests);
    assert!(!until(epoch_now_ms() - MIN, cx));
    assert!(shows("back-1".into(), cx));
    assert!(helps(cx).1);
    let words = cx.update(|_, cx| view.read(cx).waits_words(1).unwrap().0);
    assert_eq!(words, "Its plan has room again");
}

/// WHEN it turns out a moment later that it was its limit an agent broke off at THEN that is why it
/// waits, at the next start too.
#[gpui::test]
fn a_limit_found_later_is_why_it_waits(cx: &mut TestAppContext) {
    let (view, cx, world) = window(2, cx);
    let who = [1, 2].map(|id| world.back(id, Fate::Waits(Why::Failed)));
    comes_back(&view, who.into(), &world, cx);
    let told = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).messages.stack.visible().len());
    assert_eq!(told(cx), 1);
    change(&view, cx, |ws, _, cx| ws.broke_at_limit(1, cx));
    assert_eq!(at_pane(&view, 1, cx), Some(Line::Waits(Why::Limit)));
    assert_eq!(told(cx), 0, "the other one is in view, and says so itself");
    after(GAP * 2, cx);
    assert_eq!(world.noted()[0], ("pane-1".into(), At::Limit, Some(Why::Limit)));
}

/// WHEN there was a restart THEN Home lists who waits, who goes on and who has got done, with "Go
/// on" where that helps; a row leads to its pane, and who has got done is read with that.
#[gpui::test]
fn home_lists_who_came_back(cx: &mut TestAppContext) {
    let (view, cx, world) = window_of(Agent::OpenCode, 4, cx);
    let who = vec![
        world.back(1, Fate::GoesOn),
        world.back(2, Fate::Waits(Why::Twice)),
        world.back(3, Fate::Waits(Why::Folder)),
        world.back(4, Fate::Asked),
    ];
    comes_back(&view, who, &world, cx);
    cx.simulate_resize(size(px(1000.0), px(700.0)));
    cx.update(|_, cx| {
        let config = &mut cx.global_mut::<AppConfig>().0.config;
        config.insert("recents".into(), json!(["/lately"]));
    });
    change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
    draw(cx);
    let rows = [
        (2, Since::Waits(Why::Twice.line().into()), true),
        (3, Since::Waits(Why::Folder.line().into()), true),
        (4, Since::Waits("Its question is open again".into()), false),
        (1, Since::GoesOn, false),
    ];
    assert_eq!(home(&view, cx), rows);
    let messages = cx.update(|_, cx| view.read(cx).messages.stack.visible().len());
    assert_eq!(messages, 0, "a message says what Home lists");
    let _ = world.started();
    click("home-back-go-2".into(), cx);
    assert_eq!(world.started(), [2]);
    let on_home = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).on_home());
    assert!(on_home(cx), "the row's click went along");
    works(&world, &view, 1, cx);
    says_it(&view, 1, world.info(Status::Waiting, Key::Input, 1), cx);
    assert!(home(&view, cx).contains(&(1, Since::Waits("Needs you".into()), false)));
    says_it(&view, 1, world.info(Status::Done, Key::Done, 1), cx);
    assert!(home(&view, cx).contains(&(1, Since::Done, false)));
    click("home-back-3".into(), cx);
    assert!(!on_home(cx));
    assert_eq!(cx.update(|_, cx| view.read(cx).active), 3);
    assert!(home(&view, cx).iter().all(|(id, ..)| *id != 1), "it is news for ever");
}
