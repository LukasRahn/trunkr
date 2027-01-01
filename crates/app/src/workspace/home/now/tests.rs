//! Home's list of the agents as the user has it: a question answered there, a done one read there.

use std::path::PathBuf;

use gpui::{Modifiers, TestAppContext, VisualTestContext, size};
use serde_json::json;
use trunkr_chat::model::{AskKind, Question as Asked};
use trunkr_core::layout::panes as leaves;
use trunkr_core::shell::PaneLaunch;
use trunkr_pulse::Status;

use super::*;
use crate::config::AppConfig;
use crate::workspace::agent_asks::tests::{ask, click_of, waits_since};
use crate::workspace::projects::tests::{change, tab, window};
use crate::workspace::pulse::tests::{ask_approval, set_status};

fn draw(cx: &mut VisualTestContext) {
    // The frame that puts something in place, the one that reads where it is, the one after both.
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }
}

fn there(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(selector).is_some()
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    draw(cx);
    let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
    // What shows on hover is there once the mouse is.
    cx.simulate_mouse_move(at, None, Modifiers::none());
    draw(cx);
    cx.simulate_click(at, Modifiers::none());
    draw(cx);
}

/// Home over `panes` agents, a tab each.
fn home(
    panes: u64,
    cx: &mut TestAppContext,
) -> (Entity<Workspace>, Entity<Home>, &mut VisualTestContext) {
    let tabs = (1..=panes).map(|id| tab(id, &format!("Agent {id}"), "/elsewhere", None)).collect();
    let shop = json!([{"id": "shop", "name": "shop", "rootCwd": "/shop", "lastOpenedAt": 1,
        "grid": {"rows": 1, "cols": 1}}]);
    let (view, cx) = window(shop, tabs, cx);
    cx.update(|_, cx| {
        trunkr_ui::motion::set_os_reduced(cx, true);
        let config = &mut cx.global_mut::<AppConfig>().0.config;
        config.insert("recents".into(), json!(["/lately"]));
    });
    cx.simulate_resize(size(px(1400.0), px(1000.0)));
    cx.update(|window, _| window.activate_window());
    super::super::super::ssh_exit::wait_until_ended(&view, cx);
    change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
    draw(cx);
    let home = cx.update(|_, cx| view.read(cx).home.clone());
    (view, home, cx)
}

fn messages(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| view.read(cx).messages.stack.visible().len())
}

fn searches(home: &Entity<Home>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| home.read(cx).search.read(cx).is_focused(window))
}

/// WHEN an agent asks for something while Home shows THEN its card stands there under its row, with no
/// message besides; a press meant for what was there before is none, and the answer goes to it.
#[gpui::test]
fn a_card_is_answered_on_home(cx: &mut TestAppContext) {
    let (view, home, cx) = home(2, cx);
    assert!(!there("home-now", cx), "nobody has anything to say");
    ask(&view, 1, PathBuf::from("/docs"), cx);
    draw(cx);
    assert!(there("home-now-1", cx) && there("home-now-asks-1", cx));
    assert_eq!(messages(&view, cx), 0, "said twice");
    let waits = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).asks.len());
    // It came up just now.
    let no = "agent-ask-1-No";
    let since = waits_since(&view, 1, cx);
    let at = cx.debug_bounds(no).expect("the card is drawn").center();
    if since.elapsed() < trunkr_ui::GUARD {
        cx.simulate_click(at, Modifiers::none());
        assert!(waits(cx) == 1 || since.elapsed() >= trunkr_ui::GUARD, "a hasty press answered");
    }
    if waits(cx) == 1 {
        click_of(1, "No", cx);
    }
    assert_eq!(waits(cx), 0);
    draw(cx);
    assert!(!there("home-now-asks-1", cx));
    assert!(searches(&home, cx), "the keyboard is lost");
}

/// WHEN two agents ask THEN the first question stands open, the other one opens on a click, and once
/// that is answered the next one stands there.
#[gpui::test]
fn one_question_stands_open_at_a_time(cx: &mut TestAppContext) {
    let (view, _, cx) = home(2, cx);
    ask(&view, 1, PathBuf::from("/docs"), cx);
    ask(&view, 2, PathBuf::from("/site"), cx);
    let open = |cx: &mut VisualTestContext| {
        draw(cx);
        (there("home-now-asks-1", cx), there("home-now-asks-2", cx))
    };
    assert_eq!(open(cx), (true, false));
    assert_eq!(messages(&view, cx), 0, "the folded one is in the list too");
    click("home-now-open-2", cx);
    assert_eq!(open(cx), (false, true));
    click("home-now-open-2", cx);
    assert_eq!(open(cx), (false, false), "folded up");
    click("home-now-open-2", cx);
    click_of(2, "No", cx);
    assert_eq!(open(cx), (true, false), "on with the next one");
}

/// WHEN the key that goes to who waits is pressed on Home THEN each press is at the next question: the
/// open one is answered there, a folded one at its pane; and the last press is back on Home.
#[gpui::test]
fn the_round_goes_on_from_home(cx: &mut TestAppContext) {
    let (view, _, cx) = home(2, cx);
    ask(&view, 1, PathBuf::from("/docs"), cx);
    ask(&view, 2, PathBuf::from("/site"), cx);
    draw(cx);
    let mut went = Vec::new();
    for _ in 0..3 {
        cx.dispatch_action(crate::workspace::NextWaiting);
        draw(cx);
        let at = |ws: &Workspace| (ws.on_home(), ws.round_at());
        went.push(cx.update(|_, cx| at(view.read(cx))));
    }
    assert_eq!(went, [(true, Some(1)), (false, Some(2)), (true, None)]);
}

/// WHEN Settings lie over the overview THEN a question is told, as over any page: its tile does not
/// show.
#[gpui::test]
fn settings_over_the_overview_hide_no_question(cx: &mut TestAppContext) {
    let (view, _, cx) = home(2, cx);
    ask(&view, 1, PathBuf::from("/docs"), cx);
    cx.dispatch_action(crate::workspace::ShowOverview);
    draw(cx);
    assert!(cx.update(|_, cx| view.read(cx).on_overview()));
    assert_eq!(messages(&view, cx), 0, "its tile says so");
    change(&view, cx, |ws, window, cx| ws.open_settings_page("Appearance", window, cx));
    draw(cx);
    assert_eq!(messages(&view, cx), 1);
}

/// WHEN one of those that ask can be answered here THEN its question stands open, and not one that
/// waits longer on a screen; but none that is open gives way to another.
#[gpui::test]
fn what_is_answered_here_stands_open_first(cx: &mut TestAppContext) {
    let (view, _, cx) = home(2, cx);
    let open = |cx: &mut VisualTestContext| {
        draw(cx);
        (there("home-now-asks-1", cx), there("home-now-asks-2", cx))
    };
    ask_approval(&view, 1, cx);
    assert_eq!(open(cx), (true, false));
    ask(&view, 2, PathBuf::from("/site"), cx);
    assert_eq!(open(cx), (true, false), "it was being read");
    change(&view, cx, |ws, window, cx| _ = ws.leave_home(window, cx));
    change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
    assert_eq!(open(cx), (false, true));
}

/// WHEN a chat asks something THEN it is answered on Home, and the keyboard stays there.
#[gpui::test]
fn a_chat_is_answered_on_home(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, home, cx) = home(1, cx);
    let launch = PaneLaunch {
        start_command: Some("claude".into()),
        cwd: Some(folder.path().to_path_buf()),
        chat: true,
        ..PaneLaunch::default()
    };
    change(&view, cx, |ws, window, cx| {
        ws.start_pane(1, launch, window, cx);
        ws.show_home(window, cx);
    });
    draw(cx);
    // Whether it may work in the folder: nothing runs before that.
    assert!(there("home-now-asks-1", cx) && there("chat-ask", cx));
    let asks = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| view.read(cx).chat_in(1, cx).unwrap().read(cx).chat().asks.len())
    };
    std::thread::sleep(trunkr_ui::GUARD);
    draw(cx);
    let choices = ["chat-choice-0", "chat-choice-1", "chat-choice-2"];
    let last = choices.into_iter().rfind(|choice| cx.debug_bounds(choice).is_some());
    click(last.expect("no answer to press"), cx);
    assert_eq!(asks(cx), 0);
    assert!(!there("home-now-asks-1", cx));
    assert!(searches(&home, cx), "the keyboard went into the chat");
    assert!(cx.update(|_, cx| view.read(cx).on_home()));
}

/// WHEN a chat's question is answered on Home and another chat's comes up in the same moment THEN a
/// press right then is none for that one, though both are their agent's first and it was read before.
#[gpui::test]
fn a_press_for_one_chat_is_none_for_the_next(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, _, cx) = home(2, cx);
    change(&view, cx, |ws, window, cx| {
        for pane in [1, 2] {
            let launch = PaneLaunch {
                start_command: Some("claude".into()),
                cwd: Some(folder.path().to_path_buf()),
                chat: true,
                ..PaneLaunch::default()
            };
            ws.start_pane(pane, launch, window, cx);
        }
        ws.show_home(window, cx);
    });
    draw(cx);
    let asks = |pane, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let chat = view.read(cx).chat_in(pane, cx).unwrap().read(cx);
            chat.chat().asks.iter().map(|ask| ask.number).collect::<Vec<_>>()
        })
    };
    assert_eq!(asks(1, cx), asks(2, cx), "the numbers are not the same");
    let press = |cx: &mut VisualTestContext| {
        let choices = ["chat-choice-0", "chat-choice-1", "chat-choice-2"];
        let last = choices.into_iter().rev().find_map(|choice| cx.debug_bounds(choice));
        cx.simulate_click(last.expect("no answer to press").center(), Modifiers::none());
    };
    // The first one's was read; the second one's is open now.
    assert!(there("home-now-asks-1", cx));
    std::thread::sleep(trunkr_ui::GUARD);
    click("home-now-open-2", cx);
    assert!(there("home-now-asks-2", cx) && !there("home-now-asks-1", cx));
    std::thread::sleep(trunkr_ui::GUARD);
    draw(cx);
    press(cx);
    let up = std::time::Instant::now();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(asks(2, cx), Vec::<u64>::new());
    assert!(there("home-now-asks-1", cx), "the first one's is not there again");
    press(cx);
    let soon = up.elapsed() < trunkr_ui::GUARD;
    cx.run_until_parked();
    assert!(asks(1, cx).len() == 1 || !soon, "a press for the one before answered it");
}

/// WHEN the user types an answer of their own on Home THEN it goes into the answer, not into the
/// search; Esc leaves it for the search.
#[gpui::test]
fn typing_an_answer_on_home_is_no_search(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (view, home, cx) = home(1, cx);
    let launch = PaneLaunch {
        start_command: Some("claude".into()),
        cwd: Some(folder.path().to_path_buf()),
        chat: true,
        ..PaneLaunch::default()
    };
    change(&view, cx, |ws, window, cx| {
        ws.start_pane(1, launch, window, cx);
        ws.show_home(window, cx);
    });
    cx.update(|_, cx| {
        let chat = view.read(cx).chat_in(1, cx).unwrap();
        let options = vec![("Blue".into(), String::new()), ("Red".into(), String::new())];
        let (header, text) = ("Colour".into(), "Which colour has the button?".into());
        let asked = vec![Asked { header, text, multi: false, options }];
        chat.update(cx, |chat, cx| chat.asks_in_a_test(AskKind::Questions(asked), cx));
    });
    draw(cx);
    let row = cx.update(|_, cx| view.read(cx).now_rows(cx).remove(0));
    assert_eq!(row.line, "Which colour has the button?");
    let field = cx.debug_bounds("chat-own-words").expect("no field").center();
    cx.simulate_click(field, Modifiers::none());
    cx.simulate_input("Green");
    let query = |cx: &mut VisualTestContext| cx.update(|_, cx| home.read(cx).query(cx).to_string());
    assert_eq!(query(cx), "", "it went into the search");
    assert!(!searches(&home, cx));
    cx.simulate_keystrokes("escape");
    assert!(searches(&home, cx), "Esc does not lead back");
    cx.simulate_input("shop");
    draw(cx);
    assert_eq!(query(cx), "shop");
    assert!(!there("home-now", cx), "it steps aside for a search");
}

/// WHEN an agent asks on its terminal's screen THEN that shows on Home, and is answered there.
#[gpui::test]
fn what_a_terminal_asks_leads_to_it(cx: &mut TestAppContext) {
    let (view, _, cx) = home(2, cx);
    ask_approval(&view, 2, cx);
    draw(cx);
    assert!(there("home-now-asks-2", cx));
    // What lies at its card's round corners is round, too.
    let card = cx.debug_bounds("home-now-screen-2").unwrap();
    let round = cx.update(|window, _| crate::ground::lower_corners(card, window));
    assert!(round.len() > 1 && round.iter().all(|r| *r > 0.0), "{round:?}");
    click("home-now-there-2", cx);
    cx.update(|_, cx| {
        let ws = view.read(cx);
        assert!(!ws.on_home());
        assert_eq!(leaves(ws.tabs.active()), [2]);
    });
}

/// WHEN agents are done THEN they stay in the list until the user looked there or says they have
/// seen it; one that works stays.
#[gpui::test]
fn what_got_done_goes_once_it_is_seen(cx: &mut TestAppContext) {
    let (view, _, cx) = home(5, cx);
    for id in 1..=4 {
        set_status(&view, id, Status::Working, cx);
        set_status(&view, id, Status::Done, cx);
    }
    set_status(&view, 5, Status::Working, cx);
    let ids = |cx: &mut VisualTestContext| {
        draw(cx);
        let mut ids: Vec<PaneId> =
            cx.update(|_, cx| view.read(cx).now_rows(cx).iter().map(|row| row.id).collect());
        ids.sort();
        ids
    };
    assert_eq!(ids(cx), [1, 2, 3, 4, 5]);
    // Its buttons are there while the mouse is on the row.
    let row = cx.debug_bounds("home-now-3").expect("the row").center();
    cx.simulate_mouse_move(row, None, Modifiers::none());
    click("home-now-seen-3", cx);
    assert_eq!(ids(cx), [1, 2, 4, 5]);
    // Its row leads to it, and then it is seen.
    click("home-now-1", cx);
    cx.update(|_, cx| assert_eq!(leaves(view.read(cx).tabs.active()), [1]));
    change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
    assert_eq!(ids(cx), [2, 4, 5]);
    click("home-now-clear", cx);
    assert_eq!(ids(cx), [5]);
}

/// WHEN more ask than there are rows THEN the question that can be answered is in sight all the same.
#[gpui::test]
fn the_open_question_is_never_folded_up(cx: &mut TestAppContext) {
    let (view, _, cx) = home(9, cx);
    change(&view, cx, |ws, window, cx| _ = ws.leave_home(window, cx));
    for id in 1..=8 {
        ask_approval(&view, id, cx);
    }
    ask(&view, 9, PathBuf::from("/site"), cx);
    change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
    draw(cx);
    assert!(there("home-now-asks-9", cx) && there("home-now-more", cx));
}

/// WHEN Home comes up THEN what it lists is no message any more; what comes meanwhile is none.
#[gpui::test]
fn what_home_lists_is_no_message(cx: &mut TestAppContext) {
    let (view, _, cx) = home(3, cx);
    cx.update(|_, cx| {
        let says = json!({"pulse": {"enabled": true, "inAppNotifications": true}});
        cx.global_mut::<AppConfig>().0.config.insert("settings".into(), says);
    });
    change(&view, cx, |ws, window, cx| _ = ws.leave_home(window, cx));
    let gets_done = |id, cx: &mut VisualTestContext| {
        set_status(&view, id, Status::Working, cx);
        set_status(&view, id, Status::Done, cx);
    };
    gets_done(2, cx);
    assert_eq!(messages(&view, cx), 1);
    change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
    assert_eq!(messages(&view, cx), 0, "it is in the list");
    gets_done(3, cx);
    assert_eq!(messages(&view, cx), 0);
    draw(cx);
    assert!(there("home-now-2", cx) && there("home-now-3", cx));
}

/// WHEN there is little room THEN a short name leaves its rest to what the agent does.
#[gpui::test]
fn a_short_name_leaves_its_room_in_a_narrow_window(cx: &mut TestAppContext) {
    let (view, _, cx) = home(2, cx);
    set_status(&view, 1, Status::Working, cx);
    let line = |wide: f32, cx: &mut VisualTestContext| {
        cx.simulate_resize(size(px(wide), px(700.0)));
        draw(cx);
        let row = cx.debug_bounds("home-now-1").unwrap();
        let line = cx.debug_bounds("home-now-line-1").unwrap();
        ((line.left() - row.left()).as_f32(), row.size.width.as_f32())
    };
    let (wide, room) = line(1400.0, cx);
    assert!(room > day::NARROW && wide > day::name_width(room), "{wide} of {room}");
    let (narrow, room) = line(800.0, cx);
    assert!(room < day::NARROW && narrow < day::name_width(room), "{narrow} of {room}");
}

/// Many agents: the first rows, and the rest on a click.
#[gpui::test]
fn many_agents_fold_up(cx: &mut TestAppContext) {
    let (view, _, cx) = home(12, cx);
    for id in 1..=12 {
        set_status(&view, id, Status::Working, cx);
    }
    draw(cx);
    let rows = |cx: &mut VisualTestContext| {
        let row = |id: u64| -> &'static str { format!("home-now-{id}").leak() };
        (1..=12).filter(|id| cx.debug_bounds(row(*id)).is_some()).count()
    };
    assert_eq!(rows(cx), ROWS);
    click("home-now-more", cx);
    assert_eq!(rows(cx), 12);
}
