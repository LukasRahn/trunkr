//! The day as the user has it: a lane for each conversation, another day unfolded, a lane that leads
//! back into its conversation.

use std::fs;

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, size};
use serde_json::{Value, json};
use trunkr_pulse::earlier::Home as Folder;
use trunkr_pulse::{Agent, Status};

use super::*;
use crate::config::AppConfig;
use crate::workspace::projects::tests::{change, tab, window};
use crate::workspace::pulse::tests::{ask_approval, set_status, waited};

const ONE: &str = "11111111-2222-4333-8444-555555555555";
const TWO: &str = "22222222-2222-4333-8444-555555555555";
const MIN: u64 = 60_000;

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    draw(cx);
    let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
    cx.simulate_click(at, Modifiers::none());
    draw(cx);
}

fn there(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(selector).is_some()
}

/// A moment today, `share` of the way from midnight to now.
fn today(share: f64) -> u64 {
    let day = band::day_of(Local::now().date_naive(), &Local).unwrap();
    day.from + ((epoch_now_ms() - day.from) as f64 * share) as u64
}

fn row(at: u64, kind: &str, message: Value) -> Value {
    let at = chrono::DateTime::from_timestamp_millis(at as i64).unwrap();
    let at = at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    json!({"type": kind, "uuid": at, "timestamp": at, "cwd": "/shop", "message": message})
}

/// A turn on `asked` from one moment to another.
fn turn(from: u64, to: u64, asked: &str) -> [Value; 2] {
    let said = json!({"content": [{"type": "text", "text": "Done."}], "stop_reason": "end_turn"});
    [row(from, "user", json!({"content": asked})), row(to, "assistant", said)]
}

fn write(folder: &Path, id: &str, rows: &[Value]) {
    let project = folder.join("projects").join("-shop");
    fs::create_dir_all(&project).unwrap();
    let text: String = rows.iter().map(|row| format!("{row}\n")).collect();
    fs::write(project.join(format!("{id}.jsonl")), text).unwrap();
}

/// Home over one agent, with the conversations in `folder`.
fn home<'a>(
    folder: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, Entity<Home>, &'a mut VisualTestContext) {
    let shop = json!([{"id": "shop", "name": "shop", "rootCwd": "/shop", "lastOpenedAt": 1,
        "grid": {"rows": 1, "cols": 1}}]);
    let (view, cx) = window(shop, vec![tab(1, "Login", "/shop", None)], cx);
    let folder = folder.to_path_buf();
    cx.update(|_, cx| {
        trunkr_ui::motion::set_os_reduced(cx, true);
        let config = &mut cx.global_mut::<AppConfig>().0.config;
        config.insert("recents".into(), json!(["/lately"]));
        days(cx).homes = vec![Folder { agent: Agent::Claude, account: None, folder }];
    });
    cx.simulate_resize(size(px(1400.0), px(1000.0)));
    super::super::super::ssh_exit::wait_until_ended(&view, cx);
    change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
    draw(cx);
    let home = cx.update(|_, cx| view.read(cx).home.clone());
    (view, home, cx)
}

fn is_in(view: &Entity<Workspace>, id: &str, cx: &mut VisualTestContext) {
    let thread = Thread::new(Agent::Claude, id).unwrap();
    change(view, cx, |ws, _, _| ws.panes.get_mut(&1).unwrap().agent.remembered = Some(thread));
}

/// WHEN Home shows THEN each conversation of today has a lane with a stroke for each turn.
#[gpui::test]
fn today_stands_over_the_calendar_as_lanes(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let first =
        [turn(today(0.1), today(0.2), "Fix the login"), turn(today(0.5), today(0.6), "Go on")];
    write(folder.path(), ONE, &first.concat());
    write(folder.path(), TWO, &turn(today(0.7), today(0.8), "Sort the orders by date"));
    let (view, home, cx) = home(folder.path(), cx);
    assert!(there("home-day-lane-0", cx) && there("home-day-lane-1", cx));
    assert!(!there("home-day-lane-2", cx) && !there("home-past", cx));
    // What was done last is first; the other lane has two strokes.
    assert!(there("home-day-turn-0", cx) && !there("home-day-turn-1", cx));
    let second = |n: usize| -> &'static str { format!("home-day-turn-{}", 1 << 20 | n).leak() };
    assert!(there(second(0), cx) && there(second(1), cx));

    // Its pane works on: the lane goes on, first now, and leads there.
    is_in(&view, ONE, cx);
    set_status(&view, 1, Status::Working, cx);
    let names = |cx: &mut VisualTestContext| {
        let date = Local::now().date_naive();
        let day = (band::day_of(date, &Local).unwrap(), Some(epoch_now_ms()));
        cx.update(|_, cx| {
            let lanes = days(cx).read[&date].clone();
            let lanes = Home::shown_lanes(view.read(cx), &lanes, day, cx);
            let said = |lane: &Shown| (lane.name.to_string(), lane.turns.len(), lane.runs);
            lanes.iter().map(said).collect::<Vec<_>>()
        })
    };
    let title = "Sort the orders by date".to_owned();
    assert_eq!(names(cx), [("Login".to_owned(), 3, true), (title, 1, false)]);
    click("home-day-lane-0", cx);
    assert!(!cx.update(|_, cx| view.read(cx).on_home()), "the lane leads nowhere");
    let _ = home;
}

/// WHEN a day is picked in the calendar THEN it unfolds under it, today stays; Esc folds it up. A
/// day whose conversations are gone says so.
#[gpui::test]
fn a_picked_day_unfolds(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let day = |ago| Local::now().date_naive() - chrono::Duration::days(ago);
    let noon = |ago| band::day_of(day(ago), &Local).unwrap().from + 12 * 60 * MIN;
    let ago = turn(noon(3), noon(3) + 9 * MIN, "Print the tickets");
    write(folder.path(), ONE, &ago);
    write(folder.path(), TWO, &turn(today(0.7), today(0.8), "Sort the orders"));
    let (_, home, cx) = home(folder.path(), cx);
    let tall = |cx: &mut VisualTestContext| cx.debug_bounds("home-day").unwrap().size.height;
    let before = tall(cx);
    let pick = |ago, cx: &mut VisualTestContext| {
        cx.update(|_, cx| home.update(cx, |home, cx| home.pick(day(ago), cx)));
        draw(cx);
        cx.update(|_, cx| {
            let lanes = days(cx).read[&day(ago)].clone();
            lanes.iter().map(|(lane, _)| lane.talk.title.clone()).collect::<Vec<_>>()
        })
    };
    assert_eq!(pick(3, cx), ["Print the tickets"]);
    assert!(there("home-past-lane-0", cx) && !there("home-past-lane-1", cx));
    assert!(there("home-day-lane-0", cx) && tall(cx) == before, "today is as it was");
    assert_eq!(pick(5, cx), [""; 0]);
    assert!(there("home-past-empty", cx) && !there("home-past-lane-0", cx));
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(!there("home-past", cx) && there("home-day-lane-0", cx));
    // Today is there already: it says that it is picked, and shows once.
    pick(0, cx);
    assert!(!there("home-past", cx) && there("home-past-close", cx));
    click("home-past-close", cx);
    assert!(!there("home-past-close", cx));
}

/// WHEN a day unfolds under the window's edge THEN the page goes there, and no further than it has to.
#[gpui::test]
fn the_page_goes_to_the_day_that_unfolds(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let day = Local::now().date_naive() - chrono::Duration::days(3);
    let noon = band::day_of(day, &Local).unwrap().from + 12 * 60 * MIN;
    write(folder.path(), ONE, &turn(noon, noon + 9 * MIN, "Print the tickets"));
    for n in 0..6 {
        let id = format!("33333333-2222-4333-8444-55555555555{n}");
        write(folder.path(), &id, &turn(today(0.7), today(0.8), "Sort the orders"));
    }
    let (_, home, cx) = home(folder.path(), cx);
    for (tall, goes) in [(1000.0, false), (330.0, true)] {
        cx.simulate_resize(size(px(1400.0), px(tall)));
        draw(cx);
        cx.update(|_, cx| home.update(cx, |home, cx| home.pick(day, cx)));
        draw(cx);
        draw(cx);
        let past = cx.debug_bounds("home-past").expect("no day");
        assert!(past.bottom() <= px(tall), "{tall}: {past:?}");
        let moved = cx.update(|_, cx| home.read(cx).page_scroll.offset().y);
        assert_eq!(moved < px(0.0), goes, "{tall}: {moved:?}");
        cx.update(|_, cx| home.update(cx, |home, cx| home.pick(day, cx)));
    }
}

/// Without anything done today there is no band of an empty day.
#[gpui::test]
fn an_empty_day_takes_no_room(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (_, _, cx) = home(folder.path(), cx);
    assert!(!there("home-day", cx));
}

/// WHEN a day begins while Home is up THEN it has its lanes, though no agent changed its state since.
#[gpui::test]
fn midnight_brings_a_day_of_its_own(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    write(folder.path(), ONE, &turn(today(0.5), today(0.6), "Fix the login"));
    let (_, _, cx) = home(folder.path(), cx);
    // What was read was all before today.
    cx.update(|_, cx| days(cx).read.clear());
    draw(cx);
    assert!(there("home-day-lane-0", cx));
    // One without anything done is read once, and not again and again.
    fs::remove_dir_all(folder.path().join("projects")).unwrap();
    cx.update(|_, cx| days(cx).read.clear());
    draw(cx);
    let kept = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| days(cx).read.values().next().map(Rc::as_ptr))
    };
    let once = kept(cx);
    draw(cx);
    assert!(once.is_some() && once == kept(cx));
    assert!(!there("home-day", cx));
}

/// WHEN an agent waited for a permission THEN that is kept, and its lane shows it.
#[gpui::test]
fn a_wait_for_the_user_is_noted(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    write(folder.path(), ONE, &turn(today(0.5), today(0.6), "Fix the login"));
    let (view, _, cx) = home(folder.path(), cx);
    is_in(&view, ONE, cx);
    ask_approval(&view, 1, cx);
    waited(&view, 1, 20_000, cx);
    draw(cx);
    assert!(there("home-day-wait-0", cx), "it waits now");
    set_status(&view, 1, Status::Working, cx);
    let thread = Thread::new(Agent::Claude, ONE).unwrap();
    let kept = |cx: &mut VisualTestContext| {
        let day = Span { from: 0, to: u64::MAX };
        cx.update(|_, cx| days(cx).waits.of(&thread, day).map(Span::ms).collect::<Vec<_>>())
    };
    let was = kept(cx);
    assert!(was.len() == 1 && (20_000..80_000).contains(&was[0]), "{was:?}");
    draw(cx);
    assert!(there("home-day-wait-0", cx));
    // Once is once.
    set_status(&view, 1, Status::Done, cx);
    assert_eq!(kept(cx), was);
}

/// WHEN the user comes back after a while THEN what the agents did meanwhile stands over the list,
/// once.
#[gpui::test]
fn what_was_done_while_the_user_was_away(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let now = epoch_now_ms();
    write(folder.path(), ONE, &turn(now - 30 * MIN, now - 10 * MIN, "Fix the login"));
    write(folder.path(), TWO, &turn(now - 90 * MIN, now - 80 * MIN, "Sort the orders"));
    let (view, _, cx) = home(folder.path(), cx);
    assert!(!there("home-day-away", cx));
    let look = |here, at, cx: &mut VisualTestContext| {
        cx.update(|_, cx| days(cx).presence(here, at));
        change(&view, cx, |ws, _, cx| ws.day_goes_on(cx));
        cx.executor().advance_clock(READ_AFTER);
        cx.run_until_parked();
        draw(cx);
        cx.update(|_, cx| days(cx).away.and_then(|away| away.sum))
    };
    look(false, now - 25 * MIN, cx);
    assert_eq!(look(true, now - 20 * MIN, cx), None, "a coffee is no absence");
    look(false, now - 40 * MIN, cx);
    let sum = look(true, now, cx).expect("nothing is said of it");
    assert_eq!((sum.agents, sum.turns, sum.worked / MIN), (1, 1, 20));
    assert!(there("home-day-away", cx));
    let later = cx.update(|_, cx| days(cx).away_at(now + BACK_MS));
    assert_eq!(later, None, "it goes after a while");
    // Read once is enough: it is gone as Home comes up again.
    change(&view, cx, |ws, window, cx| _ = ws.leave_home(window, cx));
    change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
    draw(cx);
    assert!(!there("home-day-away", cx));
}

#[test]
fn a_stroke_says_what_was_asked_and_for_how_long() {
    let at = |min: u64| 1_790_000_000_000 + min * MIN;
    let turn = |from, to, asked: Option<&str>| {
        let mut turn = Turn::running(Span { from: at(from), to: at(to) });
        turn.asked = asked.map(str::to_owned);
        turn
    };
    let one = says(&[turn(0, 12, Some("Fix the login"))], false);
    let clocks = format!("{} to {}, 12 min", clock(at(0)), clock(at(12)));
    assert_eq!(one, format!("Fix the login\n{clocks}"));
    let on = says(&[turn(0, 12, None)], true);
    assert_eq!(on, format!("It went on by itself\nsince {}, 12 min", clock(at(0))));
    let many: Vec<Turn> = (0..7).map(|n| turn(n, n + 1, Some("Go on"))).collect();
    let many = says(&many, false);
    assert_eq!(many.lines().count(), 7);
    assert!(many.contains("and 2 more\n7 turns, "), "{many}");
}
