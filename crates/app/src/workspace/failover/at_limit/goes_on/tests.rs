use gpui::TestAppContext;
use trunkr_pulse::state::AgentState;
use trunkr_pulse::{Key, PulseInfo, Status};

use super::super::super::super::chat_unsent::tests::{shop, started};
use super::super::super::super::limits::tests::{begin, end, reset};
use super::super::super::super::projects::tests::change;
use super::super::super::super::pulse::tests::{click_on, draw, set_info};
use super::super::super::super::send::tests::CLAUDE;
use super::super::super::rest::Ending;
use super::super::super::tests::{Cx, SID, leaf_account, news, runs, until};
use super::super::tests::{claude, meet, sign_in, window};
use super::*;

thread_local! {
    /// What the wall clock is ahead of the executor's, which takes hours in the steps of its timers.
    pub(super) static SKIPPED: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
}

/// `time` goes by, its last minute step by step. On a busy computer the real clock may be ahead of
/// the executor's: what that swallows is added.
fn pass(time: Duration, cx: &mut Cx) {
    let last = time.min(Duration::from_secs(60));
    let ahead = std::time::Instant::now().saturating_duration_since(cx.executor().now());
    SKIPPED.set(SKIPPED.get() + (time - last) + ahead.min(last));
    super::super::tests::pass(last, cx);
}

const HOUR: Duration = Duration::from_secs(3600);
const THREAD: &str = "019b5a00-7777-7222-8333-94445555bbbb";

fn says(view: &Entity<Workspace>, pane: PaneId, cx: &mut Cx) -> Option<Line> {
    cx.update(|_, cx| view.read(cx).limit_says(pane, cx))
}

fn promised(cx: &mut Cx) -> usize {
    cx.update(|_, cx| agents::promises(cx).len())
}

fn screen(view: &Entity<Workspace>, text: &str, cx: &mut Cx) {
    cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).feed_output(text.as_bytes()));
}

fn typed(view: &Entity<Workspace>, cx: &mut Cx) -> String {
    cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).take_sent())
}

fn state(view: &Entity<Workspace>, cx: &mut Cx) -> Option<AgentState> {
    cx.update(|_, cx| view.read(cx).pane_state(1, cx))
}

/// "Resets at 18:00" as the button says it.
fn button(resets: &str) -> Option<String> {
    Some(resets.trim_start_matches("Resets at ").to_owned())
}

/// The word is typed at Claude's prompt within `secs`; once it stands there its Enter follows.
fn hears(view: &Entity<Workspace>, secs: u64, cx: &mut Cx) -> String {
    let mut first = typed(view, cx);
    for _ in 0..secs * 10 {
        if first.is_empty() {
            pass(Duration::from_millis(100), cx);
            first = typed(view, cx);
        }
    }
    assert_eq!(first, WORDS, "the word alone, its Enter comes later");
    assert_eq!(says(view, 1, cx), Some(Line::Now));
    screen(view, &CLAUDE.replace("\u{276f} ", "\u{276f} Continue"), cx);
    pass(Duration::from_millis(trunkr_pulse::send::SUBMIT_GAP_MS), cx);
    typed(view, cx)
}

/// WHEN the user clicks "Continue at 18:00" THEN the line counts, the pane needs nobody, and after
/// the reset its agent hears "Continue" at its prompt, once. Nothing of that without the click.
#[gpui::test]
fn one_click_and_it_goes_on_after_the_reset(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    screen(&view, CLAUDE, cx);
    let file = two.log(&view, None, cx);
    let (at, resets) = reset(2);
    meet(&view, &file, "row-1", at, cx);
    let offers = |cx: &mut Cx| match says(&view, 1, cx) {
        Some(Line::Waits { text, offer, queue: false }) => (text, offer),
        line => panic!("{line:?}"),
    };
    assert_eq!(offers(cx), ("Limit reached. Resets in 2 h".into(), button(&resets)));
    assert_eq!((promised(cx), state(&view, cx)), (0, Some(AgentState::NeedsYou)));

    click_on("continue-at-1", cx);
    assert_eq!((promised(cx), state(&view, cx)), (1, None), "it needs nobody");
    let line = format!("Continues at {} \u{b7} in 2 h", button(&resets).unwrap());
    assert_eq!(says(&view, 1, cx), Some(Line::Promised { text: line }));
    let row = cx.update(|_, cx| view.read(cx).pane_doing(1, cx)).unwrap();
    assert_eq!(row, format!("limit reached \u{b7} continues at {}", button(&resets).unwrap()));
    pass(HOUR, cx);
    let Some(Line::Promised { text }) = says(&view, 1, cx) else { panic!("it is off") };
    assert!(text.ends_with("in 1 h"), "{text}");
    pass(HOUR - Duration::from_secs(10), cx);
    let Some(Line::Promised { text }) = says(&view, 1, cx) else { panic!("it is off") };
    assert!(text.starts_with("Continues in 2") && text.ends_with(" s"), "{text}");
    assert_eq!(typed(&view, cx), "", "before its time");

    // The user is elsewhere by then.
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(2, window, cx)));
    assert_eq!(hears(&view, 30, cx), "\r");
    assert!(news(&view, cx).iter().all(|(_, line)| line != "Limit over. It goes on"));
    set_info(&view, 1, claude(Status::Working, false), cx);
    assert_eq!((says(&view, 1, cx), promised(cx)), (None, 0));
    assert_eq!(news(&view, cx)[0].1, "Limit over. It goes on");
    pass(HOUR, cx);
    assert_eq!(typed(&view, cx), "", "told again");
}

/// WHEN a pane at its limit starts anew, as when it becomes a chat, THEN it stands there still: its
/// line offers to go on, or counts as the user promised.
#[gpui::test]
fn a_new_start_of_the_pane_changes_nothing(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    screen(&view, CLAUDE, cx);
    let (at, _) = reset(2);
    meet(&view, &two.log(&view, None, cx), "row-1", at, cx);
    let again = |cx: &mut Cx| {
        two.starts.lock().unwrap().clear();
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.move_pane(1, None, Say::Nothing, window, cx))
        });
        until(cx, "the new start", |_| !two.starts.lock().unwrap().is_empty());
        cx.run_until_parked();
        says(&view, 1, cx)
    };
    let line = again(cx);
    assert!(matches!(line, Some(Line::Waits { offer: Some(_), .. })), "{line:?}");
    assert!(cx.update(|_, cx| view.update(cx, |ws, cx| ws.promise_to_go_on(1, cx))));
    let line = again(cx);
    assert!(matches!(line, Some(Line::Promised { .. })), "{line:?}");
    assert_eq!(promised(cx), 1);

    // As its folder gets another name.
    two.starts.lock().unwrap().clear();
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            let rested = ws.rest_pane(1, &mut Ending::now(), window, cx).unwrap();
            ws.wake_panes(vec![rested], |folder| folder.to_owned(), cx, |_, _, _| ());
        })
    });
    until(cx, "the start after the rename", |_| !two.starts.lock().unwrap().is_empty());
    cx.run_until_parked();
    let line = says(&view, 1, cx);
    assert!(matches!(line, Some(Line::Promised { .. })), "{line:?}");
    assert_eq!(promised(cx), 1);
    // Its clock runs.
    pass(HOUR, cx);
    let Some(Line::Promised { text }) = says(&view, 1, cx) else { panic!("it is off") };
    assert!(text.ends_with("in 1 h"), "{text}");
}

/// WHEN the tab of an agent that goes on after its limit is closed and brought back THEN it goes on
/// as before; one whose promise the user took back waits on, also where every agent goes on.
#[gpui::test]
fn a_tab_that_comes_back_goes_on_as_promised(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    screen(&view, CLAUDE, cx);
    cx.update(|_, cx| set_setting(cx, ALWAYS, json!(true)));
    meet(&view, &two.log(&view, None, cx), "row-1", reset(2).0, cx);
    assert!(matches!(says(&view, 1, cx), Some(Line::Promised { .. })));
    let back = |cx: &mut Cx| {
        change(&view, cx, |ws, window, cx| ws.close_tab_at(0, window, cx));
        assert_eq!(promised(cx), 0, "nobody is there to go on");
        let reopen = super::super::super::super::ReopenTab;
        change(&view, cx, |ws, window, cx| ws.reopen_tab(&reopen, window, cx));
        cx.run_until_parked();
        change(&view, cx, |ws, _, cx| {
            let pane = trunkr_core::layout::panes(ws.tabs.active())[0];
            // Here its conversation is not found in the user's home, and a start ends with this.
            ws.panes.get_mut(&pane).unwrap().agent.remembered = Thread::new(Agent::Claude, SID);
            ws.waits_again(pane, cx);
            pane
        })
    };
    let pane = back(cx);
    let line = says(&view, pane, cx);
    let Some(Line::Promised { text }) = line else { panic!("{line:?}") };
    assert!(text.starts_with("Continues at ") && text.ends_with("in 2 h"), "{text}");
    assert_eq!(promised(cx), 1);

    change(&view, cx, |ws, _, cx| ws.unpromise(pane, cx));
    let pane = back(cx);
    let line = says(&view, pane, cx);
    assert!(!matches!(line, Some(Line::Promised { .. })), "{line:?}");
    assert_eq!(promised(cx), 0);
}

/// WHEN the promise is taken back, or the agent works or ends before its time THEN nothing is sent,
/// and once the limit is over the line offers it anew.
#[gpui::test]
fn a_promise_is_off_when_it_is_taken_back(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    screen(&view, CLAUDE, cx);
    let file = two.log(&view, None, cx);
    let (at, _) = reset(1);
    meet(&view, &file, "row-1", at, cx);
    click_on("continue-at-1", cx);
    click_on("continue-cancel-1", cx);
    assert_eq!((promised(cx), state(&view, cx)), (0, Some(AgentState::NeedsYou)));
    assert!(matches!(says(&view, 1, cx), Some(Line::Waits { offer: Some(_), .. })));
    pass(HOUR + Duration::from_secs(60), cx);
    assert_eq!((typed(&view, cx), says(&view, 1, cx)), (String::new(), Some(Line::Over)));
    // One click is enough then, and it goes at once.
    click_on("continue-now-1", cx);
    assert_eq!(hears(&view, 1, cx), "\r");
    set_info(&view, 1, claude(Status::Working, false), cx);

    let (at, _) = reset(3);
    meet(&view, &file, "row-2", at, cx);
    click_on("continue-at-1", cx);
    set_info(&view, 1, claude(Status::Working, false), cx);
    assert_eq!((promised(cx), says(&view, 1, cx)), (0, None));
    meet(&view, &file, "row-3", at, cx);
    pass(trunkr_ui::PRESS_REST, cx);
    click_on("continue-at-1", cx);
    let over = PulseInfo { key: Some(Key::Idle), ..claude(Status::Idle, false) };
    set_info(&view, 1, over, cx);
    assert_eq!((promised(cx), says(&view, 1, cx)), (0, None));
    pass(HOUR * 3, cx);
    assert_eq!(typed(&view, cx), "");
}

/// WHEN the user's own words wait in the prompt THEN they are not sent along, and a message says so.
/// WHEN the prompt does not come up THEN the agent starts again with its conversation and the word.
#[gpui::test]
fn it_never_sends_what_the_user_wrote(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    screen(&view, CLAUDE, cx);
    let file = two.log(&view, None, cx);
    let soon = HOUR + Duration::from_secs(20);
    meet(&view, &file, "row-1", reset(1).0, cx);
    click_on("continue-at-1", cx);
    cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).set_draft(true));
    pass(soon, cx);
    assert_eq!(typed(&view, cx), "");
    let said = &news(&view, cx)[0].1;
    assert_eq!(said, "Did not continue: your own text is in its prompt");
    assert_eq!((promised(cx), says(&view, 1, cx)), (0, Some(Line::Over)));

    cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).set_draft(false));
    set_info(&view, 1, claude(Status::Working, false), cx);
    meet(&view, &file, "row-2", reset(3).0, cx);
    click_on("continue-at-1", cx);
    screen(&view, "\x1b[2J\x1b[HWhat do you want to do?", cx);
    pass(HOUR * 2, cx);
    assert!(two.starts.lock().unwrap().is_empty(), "it may still come up");
    pass(Duration::from_secs(90), cx);
    until(cx, "the agent's new start", |cx| runs(&view, 1, cx));
    let start = two.starts.lock().unwrap().pop().unwrap();
    assert_eq!(start.lines, [format!("claude --resume {SID} \"Continue where you left off.\"")]);
    assert_eq!(leaf_account(&view, 1, cx), serde_json::Value::Null);
    assert_eq!(promised(cx), 0);
}

/// WHEN the app comes back after the time a promise was for THEN its line counts ten seconds, which
/// the user can still stop, and then it is kept.
#[gpui::test]
fn a_promise_is_kept_after_a_restart(cx: &mut TestAppContext) {
    let (view, cx, _two) = window(cx);
    screen(&view, CLAUDE, cx);
    let promise = |from: &str, sid: &str, at: u64, cx: &mut Cx| {
        let thread = Thread::new(Agent::Claude, sid).unwrap();
        let waits = Pending { thread, from: from.into(), event: "claude:x".into(), provider: None };
        cx.update(|_, cx| agents::promise(Promise { waits, at, queue: false, word: true }, cx));
    };
    let start = |cx: &mut Cx| {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.resume_switches(window, cx)));
        cx.run_until_parked();
    };
    let now = epoch_now_ms();
    promise("w", SID, now, cx);
    promise("claude:system", "gone", now, cx);
    start(cx);
    assert_eq!((promised(cx), says(&view, 1, cx)), (0, None), "no such pane, another account");

    promise("claude:system", SID, now + 90 * MINUTE, cx);
    start(cx);
    let Some(Line::Promised { text }) = says(&view, 1, cx) else { panic!("it is forgotten") };
    assert!(text.ends_with("in 1 h 30 min"), "{text}");
    // Its agent comes up again, which is no word that it goes on.
    let ready = PulseInfo { key: Some(Key::Ready), ..claude(Status::Idle, false) };
    set_info(&view, 1, ready, cx);
    assert_eq!(promised(cx), 1);

    promise("claude:system", SID, now - 40 * MINUTE, cx);
    start(cx);
    assert_eq!(says(&view, 1, cx), Some(Line::Promised { text: "Continues in 10 s".into() }));
    pass(Duration::from_secs(9), cx);
    assert_eq!(typed(&view, cx), "");
    assert_eq!(hears(&view, 3, cx), "\r");
}

/// WHEN the app comes back a few minutes before the reset THEN the agent goes on at the reset, as its
/// line said before.
#[gpui::test]
fn a_reset_that_is_near_is_kept_to_the_minute_after_a_restart(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    screen(&view, CLAUDE, cx);
    let at = epoch_now_ms() / SECOND * SECOND + 3 * MINUTE;
    meet(&view, &two.log(&view, None, cx), "row-1", at, cx);
    click_on("continue-at-1", cx);
    let before = says(&view, 1, cx);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.resume_switches(window, cx)));
    cx.run_until_parked();
    assert_eq!(says(&view, 1, cx), before);
    pass(Duration::from_millis(3 * MINUTE), cx);
    assert_eq!(hears(&view, 30, cx), "\r");
}

/// WHEN a chat waits at its limit with messages that go out then, and the app starts again before,
/// THEN they still do, and Cancel is there; taken back, or where agents rest after a restart, nothing
/// goes out.
#[gpui::test]
fn what_waits_in_a_chat_goes_out_after_a_restart_too(cx: &mut TestAppContext) {
    let (_root, data, folder) = shop();
    let key = std::sync::Arc::new(trunkr_secrets::SafeStorage::with_random_key());
    cx.update(|cx| cx.set_global(crate::pulse::PulseSettings(json!({"enabled": true}))));
    let until = epoch_now_ms() + 2 * 60 * MINUTE;
    let its = |ws: &mut Workspace| {
        ws.panes.get_mut(&1).unwrap().agent.remembered = Thread::new(Agent::Claude, SID);
    };
    let (view, chat, first) = started(data.path(), &folder, &key, cx);
    change(&view, first, |ws, _, cx| {
        its(ws);
        chat.update(cx, |chat, cx| {
            chat.stands(cx);
            assert!(chat.tell("the cart", cx) && chat.tell("then the mails", cx));
            chat.meets_limit(until / 1000, cx);
            assert!(chat.queue_goes_on());
        });
    });
    // It has said by then that its turn is over.
    first.run_until_parked();
    change(&view, first, |ws, _, cx| {
        ws.panes.get_mut(&1).unwrap().limit.wait_at(Some(Some(until)));
        assert!(!ws.promise_always(1, cx), "it goes on by itself");
        ws.unwritten_chats(cx).expect("nothing to write").save();
    });
    let Some(Line::Waits { text, offer: None, queue: true }) = says(&view, 1, first) else {
        panic!("{:?}", says(&view, 1, first))
    };
    assert!(text.starts_with("Limit reached. What waits goes out at"), "{text}");

    let (view, chat, second) = started(data.path(), &folder, &key, cx);
    let resumes = |go_on: &str, cx: &mut Cx| {
        change(&view, cx, |ws, window, cx| {
            set_setting(cx, trunkr_pulse::come_back::GO_ON_KEY, json!(go_on));
            its(ws);
            ws.resume_switches(window, cx);
        });
        cx.run_until_parked();
        says(&view, 1, cx)
    };
    let line = resumes("itself", second);
    let Some(Line::Promised { text }) = line else { panic!("{line:?}") };
    assert!(text.starts_with("What waits goes out at ") && text.ends_with("in 2 h"), "{text}");
    // Taken back there is nothing to go out, and nobody promised more.
    second.update(|_, cx| chat.update(cx, |chat, cx| chat.empties(cx)));
    let line = says(&view, 1, second);
    assert!(matches!(line, Some(Line::Waits { offer: Some(_), .. })), "{line:?}");
    assert_eq!(promised(second), 1);
    // But where every agent goes on it hears the word then.
    second.update(|_, cx| set_setting(cx, ALWAYS, json!(true)));
    let line = says(&view, 1, second);
    let Some(Line::Promised { text }) = line else { panic!("{line:?}") };
    assert!(text.starts_with("Continues at "), "{text}");
    second.update(|_, cx| set_setting(cx, ALWAYS, json!(false)));
    resumes("never", second);
    assert_eq!(promised(second), 0);
}

/// Pane 1's chat is in its conversation.
fn is_in_its_own(ws: &mut Workspace) {
    ws.panes.get_mut(&1).unwrap().agent.remembered = Thread::new(Agent::Claude, SID);
}

/// The chat `chat` stands at its limit until in 2 h, and nothing waits in it.
fn stands(view: &Entity<Workspace>, chat: &Entity<ChatView>, cx: &mut Cx) {
    let until = epoch_now_ms() + 2 * 60 * MINUTE;
    change(view, cx, |ws, _, cx| {
        is_in_its_own(ws);
        chat.update(cx, |chat, cx| {
            chat.stands(cx);
            chat.meets_limit(until / 1000, cx);
        });
    });
    cx.run_until_parked();
    change(view, cx, |ws, _, cx| {
        ws.panes.get_mut(&1).unwrap().limit.wait_at(Some(Some(until)));
        assert!(!ws.promise_always(1, cx));
    });
    assert_eq!(promised(cx), 0, "nothing waits there");
}

fn queues(chat: &Entity<ChatView>, text: &str, cx: &mut Cx) {
    cx.update(|_, cx| assert!(chat.update(cx, |chat, cx| chat.tell(text, cx))));
    cx.run_until_parked();
}

/// The app started again: `chat` is up, and what was promised is known.
fn is_back(view: &Entity<Workspace>, chat: &Entity<ChatView>, cx: &mut Cx) {
    change(view, cx, |ws, window, cx| {
        is_in_its_own(ws);
        ws.resume_switches(window, cx);
        chat.update(cx, |chat, cx| {
            chat.stands(cx);
            chat.is_heard();
        });
    });
    cx.run_until_parked();
}

fn waits_in(chat: &Entity<ChatView>, cx: &mut Cx) -> bool {
    cx.update(|_, cx| chat.read(cx).has_queue())
}

/// WHEN a text is queued in a chat that stands at its limit already, and the app starts again before
/// the reset, THEN it still goes out after that, as the line under the chat says.
#[gpui::test]
fn what_is_queued_at_the_limit_goes_out_after_a_restart(cx: &mut TestAppContext) {
    let (_root, data, folder) = shop();
    let key = std::sync::Arc::new(trunkr_secrets::SafeStorage::with_random_key());
    cx.update(|cx| cx.set_global(crate::pulse::PulseSettings(json!({"enabled": true}))));
    let (view, chat, first) = started(data.path(), &folder, &key, cx);
    stands(&view, &chat, first);
    let line = says(&view, 1, first);
    assert!(matches!(line, Some(Line::Waits { offer: Some(_), queue: false, .. })), "{line:?}");

    queues(&chat, "the cart", first);
    let line = says(&view, 1, first);
    let Some(Line::Waits { text, queue: true, .. }) = line else { panic!("{line:?}") };
    assert!(text.starts_with("Limit reached. What waits goes out at"), "{text}");
    assert_eq!(promised(first), 1, "only the line knows of it");
    change(&view, first, |ws, _, cx| ws.unwritten_chats(cx).expect("nothing to write").save());

    let (view, chat, second) = started(data.path(), &folder, &key, cx);
    is_back(&view, &chat, second);
    let line = says(&view, 1, second);
    let Some(Line::Promised { text }) = line else { panic!("{line:?}") };
    assert!(text.starts_with("What waits goes out at ") && text.ends_with("in 2 h"), "{text}");
    assert!(waits_in(&chat, second));
    pass(HOUR * 2 + Duration::from_secs(30), second);
    assert!(!waits_in(&chat, second), "it did not go out");
    assert!(second.update(|_, cx| chat.read(cx).tail(9).contains("the cart")));
}

/// WHEN the user said that the chat goes on, and queues a text after that, THEN the text goes out at the
/// reset also after a restart, and not the word. Cancel takes back that it goes on, not the text.
#[gpui::test]
fn what_is_queued_after_the_word_goes_out_in_its_place(cx: &mut TestAppContext) {
    queues_after_the_word("itself", cx);
}

/// The same where agents rest after a restart: it hears the word, as the user said that, and the text is
/// theirs to send.
#[gpui::test]
fn where_agents_rest_the_word_goes_out_alone(cx: &mut TestAppContext) {
    queues_after_the_word("never", cx);
}

fn queues_after_the_word(go_on: &str, cx: &mut TestAppContext) {
    let (_root, data, folder) = shop();
    let key = std::sync::Arc::new(trunkr_secrets::SafeStorage::with_random_key());
    cx.update(|cx| cx.set_global(crate::pulse::PulseSettings(json!({"enabled": true}))));
    let kinds = |cx: &mut Cx| {
        let of = |it: &Promise| (it.queue, it.word);
        cx.update(|_, cx| agents::promises(cx).iter().map(of).collect::<Vec<_>>())
    };
    let is_promised = |view: &Entity<Workspace>, what: &str, cx: &mut Cx| {
        let line = says(view, 1, cx);
        let Some(Line::Promised { text }) = line else { panic!("{line:?}") };
        assert!(text.starts_with(what) && text.ends_with("in 2 h"), "{text}");
    };
    let promises = |view: &Entity<Workspace>, cx: &mut Cx| {
        change(view, cx, |ws, _, cx| assert!(ws.promise_to_go_on(1, cx)));
    };
    let (view, chat, first) = started(data.path(), &folder, &key, cx);
    stands(&view, &chat, first);
    promises(&view, first);
    is_promised(&view, "Continues at ", first);
    queues(&chat, "the cart", first);
    is_promised(&view, "What waits goes out at ", first);
    assert_eq!(kinds(first), [(true, true)]);

    click_on("continue-cancel-1", first);
    let line = says(&view, 1, first);
    assert!(matches!(line, Some(Line::Waits { offer: None, queue: true, .. })), "{line:?}");
    assert_eq!(kinds(first), [(true, false)], "the line says that it goes out");
    promises(&view, first);
    assert_eq!(kinds(first), [(true, true)]);
    change(&view, first, |ws, _, cx| ws.unwritten_chats(cx).expect("nothing to write").save());

    let (view, chat, second) = started(data.path(), &folder, &key, cx);
    second.update(|_, cx| set_setting(cx, trunkr_pulse::come_back::GO_ON_KEY, json!(go_on)));
    is_back(&view, &chat, second);
    let itself = go_on == "itself";
    is_promised(&view, if itself { "What waits " } else { "Continues at " }, second);
    pass(HOUR * 2 + Duration::from_secs(30), second);
    let tail = second.update(|_, cx| chat.read(cx).tail(9));
    let hears = [tail.contains("the cart"), tail.contains(WORDS), waits_in(&chat, second)];
    assert_eq!(hears, if itself { [true, false, false] } else { [false, true, true] }, "{tail}");
}

/// WHEN the user cancels the switch to another account THEN what they queued while it counted goes out
/// at the reset, also after a restart: the line says so.
#[gpui::test]
fn a_cancelled_switch_leaves_what_waits_its_time(cx: &mut TestAppContext) {
    let (_root, data, folder) = shop();
    let key = std::sync::Arc::new(trunkr_secrets::SafeStorage::with_random_key());
    cx.update(|cx| cx.set_global(crate::pulse::PulseSettings(json!({"enabled": true}))));
    let (view, chat, cx) = started(data.path(), &folder, &key, cx);
    stands(&view, &chat, cx);
    let hit = Hit {
        agent: Agent::Claude,
        sid: SID.into(),
        event: "claude:row".into(),
        meter: None,
        provider: None,
        until: None,
    };
    let stop = Stop { hit, from: "claude:system".into(), promised: false };
    change(&view, cx, |ws, _, cx| ws.count_down(1, stop, None, cx));
    queues(&chat, "the cart", cx);
    assert_eq!(promised(cx), 0, "it goes along");
    change(&view, cx, |ws, window, cx| ws.cancel_switch(1, window, cx));
    let line = says(&view, 1, cx);
    let Some(Line::Waits { text, queue: true, .. }) = line else { panic!("{line:?}") };
    assert!(text.starts_with("Limit reached. What waits goes out at"), "{text}");
    assert_eq!(promised(cx), 1, "only the line knows of it");
}

/// WHEN "Always" is ticked THEN the next one goes on without a click, and says so in place of asking.
#[gpui::test]
fn always_is_a_tick_on_the_line(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let file = two.log(&view, None, cx);
    let (at, resets) = reset(2);
    meet(&view, &file, "row-1", at, cx);
    click_on("continue-at-1", cx);
    let always = |cx: &mut Cx| cx.update(|_, cx| setting(cx, ALWAYS, false));
    assert!(!always(cx));
    click_on("continue-always-1", cx);
    assert!(always(cx));
    click_on("continue-cancel-1", cx);
    assert_eq!(promised(cx), 0, "this one was stopped");
    set_info(&view, 1, claude(Status::Working, false), cx);

    // Who looks there sees it on the line.
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(2, window, cx)));
    meet(&view, &file, "row-2", at, cx);
    assert_eq!((promised(cx), state(&view, cx)), (1, None), "it needs nobody");
    let line = format!("Limit reached. Continues at {}", button(&resets).unwrap());
    assert_eq!(news(&view, cx)[0].1, line);
}

/// WHEN "Continue at" is clicked twice THEN the second click takes nothing back: Cancel stands there
/// by then.
#[gpui::test]
fn a_second_click_takes_nothing_back(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    meet(&view, &two.log(&view, None, cx), "row-1", reset(2).0, cx);
    draw(cx);
    let button = cx.debug_bounds("continue-at-1").expect("the offer");
    let at = button.right_center() - gpui::point(px(10.0), px(0.0));
    let click = |cx: &mut Cx| {
        cx.simulate_click(at, gpui::Modifiers::none());
        draw(cx);
        promised(cx)
    };
    assert_eq!(click(cx), 1);
    assert!(cx.debug_bounds("continue-cancel-1").expect("Cancel").contains(&at));
    assert_eq!(click(cx), 1, "the second click");
    pass(trunkr_ui::PRESS_REST, cx);
    assert_eq!(click(cx), 0, "one that is meant");
}

/// WHEN a pane is too narrow for both buttons THEN the first stays, at the line's right edge.
#[gpui::test]
fn the_offer_stays_at_the_right_edge(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    meet(&view, &two.log(&view, None, cx), "row-1", reset(2).0, cx);
    let mut alone = 0;
    for wide in (700..1500).step_by(20) {
        cx.simulate_resize(gpui::size(px(wide as f32), px(700.0)));
        draw(cx);
        let line = cx.debug_bounds("waits-1").expect("the line");
        let first = cx.debug_bounds("continue-at-1").expect("the offer");
        let second = cx.debug_bounds("waits-accounts-1").expect("the accounts");
        if first.left() < line.left() {
            continue;
        }
        alone += usize::from(second.top() > first.top());
        assert!(line.right() - first.right() < px(12.0), "{wide}: {line:?} {first:?}");
    }
    assert!(alone > 0, "both had room at every width");
}

/// Claude Code that goes on by itself is let go: nothing is offered, and nothing typed.
#[gpui::test]
fn one_that_goes_on_by_itself_is_offered_nothing(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let itself = format!("{CLAUDE}\r\n  Continuing automatically at 6pm \u{b7} esc to cancel");
    screen(&view, &itself, cx);
    let (at, resets) = reset(2);
    meet(&view, &two.log(&view, None, cx), "row-1", at, cx);
    let when = button(&resets).unwrap();
    let text = format!("Limit reached. Claude Code goes on by itself at {when}");
    assert_eq!(says(&view, 1, cx), Some(Line::Waits { text, offer: None, queue: false }));
    // Its Esc was pressed.
    screen(&view, CLAUDE, cx);
    assert!(matches!(says(&view, 1, cx), Some(Line::Waits { offer: Some(_), .. })));
}

/// While every account is full, the first that has room again takes over.
#[gpui::test]
fn it_goes_on_where_room_is_first(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    sign_in(&view, "w", cx);
    let hit = Hit {
        agent: Agent::Claude,
        sid: "other".into(),
        event: "claude:other".into(),
        meter: Some("five_hour".into()),
        provider: None,
        until: Some(reset(1).0),
    };
    cx.update(|_, cx| agents::met_limit("w", &hit, cx));
    let first = button(&reset(1).1);
    meet(&view, &two.log(&view, None, cx), "row-1", reset(4).0, cx);
    let line = says(&view, 1, cx);
    let text = "All Claude Code accounts are full. The first has room in 1 h".to_owned();
    assert_eq!(line, Some(Line::Waits { text, offer: first, queue: false }));
    click_on("continue-at-1", cx);
    // Its time comes: that account has room by then.
    cx.update(|_, cx| agents::finished_turn("w", epoch_now_ms() + 1, cx));
    pass(HOUR + Duration::from_secs(20), cx);
    let to = cx.update(|_, cx| match view.read(cx).failover.get(&1) {
        Some(Phase::Counting(count)) => Some(count.name.clone()),
        _ => None,
    });
    assert_eq!((to.as_deref(), promised(cx)), (Some("Work"), 0));
}

/// Codex's prompt cannot be told on the screen: it starts again with its conversation and the word.
#[gpui::test]
fn codex_starts_again_with_the_word(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let home = cx.update(|_, cx| view.read(cx).launcher.codex_home(None).unwrap());
    let file = begin(THREAD, &home, &two.work);
    end(&file, Some(reset(1).0));
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            let pane = ws.panes.get_mut(&2).unwrap();
            pane.agent.remembered = Thread::new(Agent::Codex, THREAD);
            pane.by_line = find("codex");
            ws.resume_switches(window, cx)
        })
    });
    cx.run_until_parked();
    assert!(matches!(says(&view, 2, cx), Some(Line::Waits { offer: Some(_), .. })));
    click_on("continue-at-2", cx);
    pass(HOUR + Duration::from_secs(20), cx);
    until(cx, "Codex's new start", |cx| runs(&view, 2, cx));
    let start = two.starts.lock().unwrap().pop().unwrap();
    let line = format!("codex resume {THREAD} \"Continue where you left off.\"");
    assert_eq!(start.lines, [line]);
}

/// WHEN the user's own words may wait in Codex's prompt THEN it does not start again, which would
/// take them, and a message says so.
#[gpui::test]
fn codex_keeps_what_the_user_wrote(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let home = cx.update(|_, cx| view.read(cx).launcher.codex_home(None).unwrap());
    let thread = "019b5a00-7777-7222-8333-94445555cccc";
    let file = begin(thread, &home, &two.work);
    end(&file, Some(reset(1).0));
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            let pane = ws.panes.get_mut(&2).unwrap();
            pane.agent.remembered = Thread::new(Agent::Codex, thread);
            pane.by_line = find("codex");
            ws.resume_switches(window, cx)
        })
    });
    cx.run_until_parked();
    click_on("continue-at-2", cx);
    cx.update(|_, cx| view.read(cx).panes[&2].view.read(cx).type_text("and then the"));
    pass(HOUR + Duration::from_secs(20), cx);
    assert!(two.starts.lock().unwrap().is_empty(), "the words went with it");
    assert_eq!(news(&view, cx)[0].1, "Did not continue: your own text is in its prompt");
    cx.update(|_, cx| view.read(cx).panes[&2].view.read(cx).type_text("\r"));
    assert_eq!((says(&view, 2, cx), promised(cx)), (Some(Line::Over), 0));
    pass(trunkr_ui::PRESS_REST, cx);
    click_on("continue-now-2", cx);
    // The two clocks may differ by a moment.
    pass(Duration::from_secs(1), cx);
    until(cx, "Codex's new start", |cx| runs(&view, 2, cx));
    assert_eq!(two.starts.lock().unwrap().len(), 1);
}

/// WHEN the pane begins another conversation THEN what was promised to the one before is off: that
/// one would get a word that says nothing to it.
#[gpui::test]
fn another_conversation_is_promised_nothing(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    screen(&view, CLAUDE, cx);
    meet(&view, &two.log(&view, None, cx), "row-1", reset(1).0, cx);
    click_on("continue-at-1", cx);
    let on = |id: &str, cx: &mut Cx| {
        let thread = Thread::new(Agent::Claude, id);
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.set_conversation(1, thread, None, cx)));
        promised(cx)
    };
    assert_eq!(on(SID, cx), 1, "it is the same one");
    assert_eq!(on("0b1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92", cx), 0);
    pass(HOUR + Duration::from_secs(60), cx);
    assert_eq!(typed(&view, cx), "");
}

/// The words of a time that is left.
#[test]
fn what_is_left_is_rounded_up() {
    let left = [1, 999, 42_000, 60_000, 60_001, 119 * MINUTE + 1, 26 * 60 * MINUTE].map(time_left);
    assert_eq!(left, ["in 1 s", "in 1 s", "in 42 s", "in 60 s", "in 2 min", "in 2 h", "in 26 h"]);
}

#[gpui::test]
fn a_limit_nobody_knows_the_end_of_offers_nothing(cx: &mut TestAppContext) {
    let (view, cx, _two) = window(cx);
    cx.update(|_, cx| {
        view.update(cx, |ws, cx| {
            ws.panes.get_mut(&1).unwrap().limit.wait_at(Some(None));
            assert!(!ws.promise_to_go_on(1, cx));
        })
    });
    let text = "Limit reached. Reset time unknown".to_owned();
    assert_eq!(says(&view, 1, cx), Some(Line::Waits { text, offer: None, queue: false }));
}
