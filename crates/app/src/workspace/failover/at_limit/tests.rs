use std::path::Path;

use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use trunkr_pulse::Key;
use trunkr_pulse::limits::claude_hit;
use trunkr_pulse::state::AgentState;

use super::super::super::limits::tests::{append, begin, claude_row, end, is_full, reset};
use super::super::super::pulse::tests::{click_on, draw, set_info};
use super::super::super::tearoff::tests::tear_off;
use super::super::tests::{Cx, SID, Two, leaf_account, news, runs, setup, until, write};
use super::*;
use crate::pulse::PulseSettings;

const THREAD: &str = "019b5a00-7777-7222-8333-94445555aaaa";
const SECOND: Duration = Duration::from_secs(1);

/// [`setup`]'s window with the agents' status on, and a conversation in pane 1.
pub(super) fn window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut Cx, Two) {
    let (view, cx, two) = setup(cx);
    let pulse = json!({"enabled": true, "inAppNotifications": true});
    cx.update(|_, cx| cx.set_global(PulseSettings(pulse)));
    write(&two.log(&view, None, cx), "{\"type\":\"user\"}\n");
    (view, cx, two)
}

/// Somebody is signed in to Claude Code's account `id`.
pub(super) fn sign_in(view: &Entity<Workspace>, id: &str, cx: &mut Cx) {
    let side = cx.update(|_, cx| view.read(cx).launcher.side(Agent::Claude, Some(id)).unwrap());
    write(&side.folder.join(".claude.json"), &login(id));
}

fn login(id: &str) -> String {
    let account = json!({"emailAddress": format!("{id}@example.test"), "accountUuid": id});
    json!({"oauthAccount": account}).to_string()
}

pub(super) fn claude(status: Status, limit: bool) -> PulseInfo {
    let sid = Some(SID.to_owned());
    PulseInfo { status, sid, limit, failed: limit, ..PulseInfo::default() }
}

/// Pane 1's Claude Code, whose conversation is in `file`, works, and stops at a limit.
pub(super) fn meet(view: &Entity<Workspace>, file: &Path, event: &str, until: u64, cx: &mut Cx) {
    set_info(view, 1, claude(Status::Working, false), cx);
    append(file, &[claude_row(event, Some(until), 0)]);
    set_info(view, 1, claude(Status::Done, true), cx);
}

pub(super) fn pass(time: Duration, cx: &mut Cx) {
    cx.executor().advance_clock(time);
    cx.run_until_parked();
}

/// Where the countdown under `pane` says it goes, and the seconds it shows.
fn count(view: &Entity<Workspace>, pane: PaneId, cx: &mut Cx) -> Option<(String, u64)> {
    cx.update(|_, cx| match view.read(cx).failover.get(&pane)? {
        Phase::Counting(count) => Some((count.name.clone(), count.left)),
        _ => None,
    })
}

/// Where the window has `what`.
fn place(what: &'static str, cx: &mut Cx) -> Option<Bounds<Pixels>> {
    draw(cx);
    cx.debug_bounds(what)
}

fn state(view: &Entity<Workspace>, cx: &mut Cx) -> Option<AgentState> {
    cx.update(|_, cx| view.read(cx).pane_state(1, cx))
}

/// What was said, the newest first.
fn lines(view: &Entity<Workspace>, cx: &mut Cx) -> Vec<String> {
    news(view, cx).into_iter().map(|(_, line)| line).collect()
}

fn announced(cx: &mut Cx) -> usize {
    cx.update(|_, cx| agents::announced_switches(cx).len())
}

/// The pane is as it was: no countdown, nothing started, and one that is gone stays gone.
fn left_alone(view: &Entity<Workspace>, two: &Two, cx: &mut Cx) {
    assert_eq!((count(view, 1, cx), announced(cx)), (None, 0));
    pass(COUNT * 2, cx);
    assert_eq!(leaf_account(view, 1, cx), Value::Null);
    assert!(two.starts.lock().unwrap().is_empty());
    assert!(cx.update(|_, cx| view.read(cx).failover.is_empty()));
}

/// The whole way: the line counts 10 s and says nothing yet, the pane goes on under the next
/// account with its conversation, which hears a word, and the message comes once it works there.
/// Both accounts full, it stays: a message says so once, and nothing goes back and forth.
#[gpui::test]
fn a_full_account_hands_the_pane_to_the_next_one(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    sign_in(&view, "w", cx);
    // Claude Code keeps its own login's beside its folder.
    write(&two.tmp.path().join("home").join(".claude.json"), &login("system"));
    let (first, resets) = reset(3);
    let from = two.log(&view, None, cx);
    meet(&view, &from, "row-1", first, cx);
    assert_eq!(count(&view, 1, cx), Some(("Work".into(), 10)));
    assert_eq!(state(&view, cx), Some(AgentState::NeedsYou));
    assert_eq!((lines(&view, cx), announced(cx)), (vec![], 1), "the line says it");
    let tip = cx.update(|_, cx| view.read(cx).pane_doing(1, cx));
    assert_eq!(tip.as_deref(), Some("limit reached \u{b7} switching to Work"));
    pass(SECOND * 9, cx);
    assert_eq!(count(&view, 1, cx), Some(("Work".into(), 1)));
    assert!(two.starts.lock().unwrap().is_empty(), "before its time");
    pass(SECOND, cx);
    until(cx, "the pane under Work", |cx| runs(&view, 1, cx));
    let start = two.starts.lock().unwrap().pop().unwrap();
    assert_eq!(start.lines, [format!("claude --resume {SID} \"Continue where you left off.\"")]);
    let to = two.log(&view, Some("w"), cx);
    assert!(to.starts_with(start.profile.unwrap()), "not under Work's folder");
    assert_eq!(std::fs::read(&to).unwrap(), std::fs::read(&from).unwrap());
    assert_eq!(leaf_account(&view, 1, cx), "w");
    assert_eq!((count(&view, 1, cx), announced(cx)), (None, 0));

    // It is there, and that is not yet that it goes on. The user is in another pane by now.
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(2, window, cx)));
    let ready = PulseInfo { key: Some(Key::Ready), ..claude(Status::Idle, false) };
    set_info(&view, 1, ready, cx);
    assert_eq!((lines(&view, cx), state(&view, cx)), (vec![], Some(AgentState::NeedsYou)));
    // It works, which it may say as any program does before its hook speaks.
    let program = PulseInfo { agent: Agent::Program, ..claude(Status::Working, false) };
    set_info(&view, 1, program, cx);
    assert_eq!(lines(&view, cx), ["Limit reached. Now on Work"]);
    set_info(&view, 1, claude(Status::Working, false), cx);
    assert_eq!(lines(&view, cx), ["Limit reached. Now on Work"]);
    assert_eq!(state(&view, cx), Some(AgentState::Working));
    pass(WORD, cx);
    assert_eq!(lines(&view, cx), ["Limit reached. Now on Work"], "it is through");

    // Work is full too, and the agent's own login still is.
    meet(&view, &to, "row-2", first + 3_600_000, cx);
    assert_eq!(count(&view, 1, cx), None);
    let at = &resets["Resets at".len()..];
    let line = format!("All Claude Code accounts are full. The first has room at{at}");
    assert_eq!(news(&view, cx)[0], ("fix".to_owned(), line.clone()));
    let waits = cx.update(|_, cx| view.read(cx).waits_line(1, cx));
    assert_eq!(waits, Some(line.clone()), "it says so under its terminal too");
    assert_eq!(state(&view, cx), Some(AgentState::NeedsYou));
    pass(COUNT * 2, cx);
    assert_eq!(leaf_account(&view, 1, cx), "w");
    assert!(two.starts.lock().unwrap().is_empty());

    let before = lines(&view, cx).len();
    let hit = claude_hit(to.ancestors().nth(3).unwrap(), SID, 0.0).unwrap();
    // After a restart the pane finds the limit it knows, and says the same of the others.
    cx.update(|window, cx| {
        agents::plans_restart(cx);
        view.update(cx, |ws, cx| {
            ws.panes.get_mut(&1).unwrap().limit.wait_at(None);
            ws.limit_met(1, &hit, window, cx);
        })
    });
    let waits = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).waits_line(1, cx));
    until(cx, "what the others have", |cx| waits(cx).as_ref() == Some(&line));
    assert_eq!(lines(&view, cx).len(), before, "told again");

    // Another pane there meets it: that is no news.
    let hit = Hit { event: "claude:row-3".into(), ..hit };
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.limit_met(2, &hit, window, cx)));
    cx.run_until_parked();
    assert_eq!(lines(&view, cx).len(), before);
}

/// The countdown covers nothing of what the agent shows: it has a line of its own under the terminal,
/// and what the agent waits for then takes that line. The terminal's new height is no word of the
/// user's nor of the agent's.
#[gpui::test]
fn the_countdown_stands_under_the_terminal(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    sign_in(&view, "w", cx);
    let file = two.log(&view, None, cx);
    let whole = place("pane-terminal-1", cx).unwrap();
    meet(&view, &file, "row-1", reset(3).0, cx);
    let (screen, line) = (place("pane-terminal-1", cx).unwrap(), place("switch-1", cx).unwrap());
    assert_eq!((screen.top(), line.bottom()), (whole.top(), whole.bottom()));
    assert_eq!((screen.bottom(), line.size.height), (line.top(), px(BAR)));
    pass(SECOND * 3, cx);
    assert_eq!(count(&view, 1, cx), Some(("Work".into(), 7)), "it counts on");

    click_on("switch-cancel-1", cx);
    assert_eq!(place("switch-1", cx), None);
    assert_eq!(place("waits-1", cx), Some(line), "nothing jumps");
    assert_eq!(place("pane-terminal-1", cx), Some(screen));

    // The same in a window of the pane's own.
    meet(&view, &file, "row-2", reset(3).0, cx);
    tear_off(&view, 1, cx);
    let own = cx.update(|_, cx| view.read(cx).detached.panes[&1].window);
    let own = &mut VisualTestContext::from_window(own.into(), &cx.cx);
    let line = place("switch-1", own).unwrap();
    assert_eq!(line.size.height, px(BAR));
    click_on("switch-cancel-1", own);
    assert_eq!((place("switch-1", own), place("waits-1", own)), (None, Some(line)));
}

/// Cancel, a key typed into the pane and an agent that works again take the countdown away, and the
/// same limit said once more does not bring it back.
#[gpui::test]
fn the_countdown_goes_for_good(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    sign_in(&view, "w", cx);
    let file = two.log(&view, None, cx);
    let (until, _) = reset(3);

    meet(&view, &file, "row-1", until, cx);
    pass(SECOND * 3, cx);
    click_on("switch-cancel-1", cx);
    set_info(&view, 1, claude(Status::Done, true), cx);
    left_alone(&view, &two, cx);
    assert_eq!(state(&view, cx), Some(AgentState::NeedsYou), "it waits at its limit");
    let focused = cx.update(|window, cx| {
        view.read(cx).panes[&1].view.read(cx).focus_handle().is_focused(window)
    });
    assert!(focused, "the keys went with the button");

    meet(&view, &file, "row-2", until, cx);
    assert!(count(&view, 1, cx).is_some(), "another limit");
    cx.simulate_keystrokes("a");
    left_alone(&view, &two, cx);

    meet(&view, &file, "row-3", until, cx);
    assert!(count(&view, 1, cx).is_some());
    set_info(&view, 1, claude(Status::Working, false), cx);
    left_alone(&view, &two, cx);
    assert_eq!(state(&view, cx), Some(AgentState::Working));

    meet(&view, &file, "row-4", until, cx);
    assert!(count(&view, 1, cx).is_some());
    set_info(&view, 1, PulseInfo { key: Some(Key::Idle), ..claude(Status::Idle, false) }, cx);
    left_alone(&view, &two, cx);
    assert_eq!(lines(&view, cx), [""; 0], "nothing went wrong");

    // A closed pane announces nothing either.
    set_info(&view, 1, claude(Status::Working, false), cx);
    meet(&view, &file, "row-5", until, cx);
    assert_eq!(announced(cx), 1);
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(1, window, cx)));
    assert_eq!(announced(cx), 0);
}

/// WHEN the agent is ended by force while its line counts, or before it went on under its new
/// account, THEN nothing starts for it and the pane does not need the user for it any more; that it
/// did not go on is told, once. Its conversation is kept.
#[gpui::test]
fn the_switch_ends_with_the_agent(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    sign_in(&view, "w", cx);
    let file = two.log(&view, None, cx);
    let (until_, _) = reset(3);
    let end = |cx: &mut Cx| {
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let p = ws.panes.get_mut(&1).unwrap();
                p.agent.seen = true;
                let started = p.started;
                ws.agent_ended(1, started, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| view.read(cx).panes[&1].agent.waits.as_ref().map(|t| t.id.clone()))
    };
    meet(&view, &file, "row-1", until_, cx);
    pass(SECOND * 3, cx);
    assert_eq!(count(&view, 1, cx), Some(("Work".into(), 7)));
    assert_eq!(end(cx).as_deref(), Some(SID));
    left_alone(&view, &two, cx);
    assert_ne!(state(&view, cx), Some(AgentState::NeedsYou));
    assert_eq!(lines(&view, cx), [""; 0], "nothing went wrong");

    meet(&view, &file, "row-2", until_, cx);
    pass(COUNT, cx);
    until(cx, "the pane under Work", |cx| runs(&view, 1, cx) && leaf_account(&view, 1, cx) == "w");
    two.starts.lock().unwrap().clear();
    assert_eq!(state(&view, cx), Some(AgentState::NeedsYou), "it did not go on yet");
    assert_eq!(end(cx).as_deref(), Some(SID));
    assert_eq!(state(&view, cx), None);
    pass(WORD, cx);
    assert_eq!(lines(&view, cx), ["Could not switch to Work: Claude Code did not go on"]);
    assert!(two.starts.lock().unwrap().is_empty());
}

/// WHEN the agent is ended by force in the countdown's last second, before anybody looked, THEN it
/// still starts nowhere.
#[gpui::test]
fn the_countdown_looks_once_more_before_it_switches(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    sign_in(&view, "w", cx);
    let file = two.log(&view, None, cx);
    let (until, _) = reset(3);
    meet(&view, &file, "row-1", until, cx);
    pass(SECOND * 9, cx);
    assert_eq!(count(&view, 1, cx), Some(("Work".into(), 1)));
    cx.update(|_, cx| {
        view.update(cx, |ws, cx| {
            let p = ws.panes.get_mut(&1).unwrap();
            p.agent.seen = true;
            p.view.update(cx, |view, _| view.pretend_empty());
        })
    });
    pass(SECOND, cx);
    left_alone(&view, &two, cx);
    let waits =
        cx.update(|_, cx| view.read(cx).panes[&1].agent.waits.as_ref().map(|t| t.id.clone()));
    assert_eq!(waits.as_deref(), Some(SID));
}

/// Switched off, or with no other account that could take over, a message says when the limit
/// resets, to a user who is elsewhere; one who looks at the pane sees it under its terminal.
#[gpui::test]
fn without_a_switch_the_message_says_when_it_resets(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let file = two.log(&view, None, cx);
    let switch = |on: bool, cx: &mut Cx| {
        cx.update(|_, cx| crate::config::set_setting(cx, FAILOVER, json!(on)));
    };
    let meet = |hours: u64, cx: &mut Cx| {
        let (until, resets) = reset(hours);
        meet(&view, &file, &format!("row-{hours}"), until, cx);
        (count(&view, 1, cx).is_some(), format!("Limit reached. {resets}"))
    };
    let (_, said) = meet(4, cx);
    let under = cx.update(|_, cx| view.read(cx).waits_line(1, cx));
    assert_eq!((lines(&view, cx).len(), under), (0, Some(said)), "the user looks at it");
    cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(2, window, cx)));
    let (counts, said) = meet(1, cx);
    assert_eq!((counts, &lines(&view, cx)[0]), (false, &said), "nobody signed in");
    left_alone(&view, &two, cx);

    sign_in(&view, "w", cx);
    switch(false, cx);
    let (counts, said) = meet(2, cx);
    assert_eq!((counts, &lines(&view, cx)[0]), (false, &said));

    // Switched off while it counts.
    switch(true, cx);
    let (counts, said) = meet(3, cx);
    assert!(counts && lines(&view, cx)[0] != said);
    switch(false, cx);
    pass(COUNT, cx);
    assert_eq!(lines(&view, cx)[0], said);
    left_alone(&view, &two, cx);
}

/// The account that was announced fills up while the line counts: it names the next one, and
/// counts anew.
#[gpui::test]
fn an_account_that_fills_up_meanwhile_is_passed_over(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    sign_in(&view, "w", cx);
    sign_in(&view, "p", cx);
    let (until_, _) = reset(3);
    meet(&view, &two.log(&view, None, cx), "row-1", until_, cx);
    assert_eq!(count(&view, 1, cx), Some(("Work".into(), 10)));
    let other = Hit {
        agent: Agent::Claude,
        sid: "other".into(),
        event: "claude:other".into(),
        meter: Some("five_hour".into()),
        provider: None,
        until: Some(until_),
    };
    cx.update(|_, cx| agents::met_limit("w", &other, cx));
    pass(COUNT, cx);
    assert_eq!(count(&view, 1, cx), Some(("Play".into(), 10)));
    pass(COUNT, cx);
    until(cx, "the pane under Play", |cx| runs(&view, 1, cx));
    assert_eq!(leaf_account(&view, 1, cx), "p");
}

/// What cannot go along stays where it is, and one that starts and never says a word is told of.
#[gpui::test]
fn a_switch_that_fails_says_why(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    sign_in(&view, "w", cx);
    let file = two.log(&view, None, cx);
    let (until_, _) = reset(3);
    meet(&view, &file, "row-1", until_, cx);
    let row = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    pass(COUNT, cx);
    until(cx, "why it stays", |cx| !lines(&view, cx).is_empty());
    let line = "Could not switch to Work: The conversation was not found";
    assert_eq!(lines(&view, cx), [line]);
    left_alone(&view, &two, cx);
    assert_eq!(state(&view, cx), Some(AgentState::NeedsYou));

    // A file where the account's conversations would go: it goes on where it was, at its limit.
    std::fs::write(&file, row).unwrap();
    let theirs = two.log(&view, Some("w"), cx);
    let folder = theirs.ancestors().nth(2).unwrap();
    write(folder, "");
    meet(&view, &file, "row-2", until_, cx);
    pass(COUNT, cx);
    until(cx, "the pane under System", |cx| runs(&view, 1, cx));
    let start = two.starts.lock().unwrap().pop().unwrap();
    assert_eq!((start.lines, start.profile), (vec![format!("claude --resume {SID}")], None));
    assert!(lines(&view, cx)[0].starts_with("Could not switch to Work: Copying"));
    assert_eq!(state(&view, cx), Some(AgentState::NeedsYou));
    left_alone(&view, &two, cx);

    std::fs::remove_file(folder).unwrap();
    meet(&view, &file, "row-3", until_, cx);
    pass(COUNT, cx);
    until(cx, "the pane under Work", |cx| runs(&view, 1, cx) && leaf_account(&view, 1, cx) == "w");
    pass(WORD - SECOND, cx);
    let line = "Could not switch to Work: Claude Code did not go on";
    assert_ne!(lines(&view, cx)[0], line, "it still may");
    pass(SECOND, cx);
    assert_eq!(lines(&view, cx)[0], line);
    assert_eq!(state(&view, cx), Some(AgentState::NeedsYou));
    // The user answered what it asked.
    set_info(&view, 1, claude(Status::Working, false), cx);
    assert_eq!((state(&view, cx), lines(&view, cx)[0].as_str()), (Some(AgentState::Working), line));
}

/// The app comes back while a switch was announced: its line counts again from the start, for the
/// pane that has the conversation now. One whose limit is over or whose pane is gone is not.
#[gpui::test]
fn an_announced_switch_is_announced_again_after_a_restart(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    sign_in(&view, "w", cx);
    let (until_, _) = reset(3);
    let announce = |from: &str, sid: &str, cx: &mut Cx| {
        let thread = Thread::new(Agent::Claude, sid).unwrap();
        let (from, event) = (from.to_owned(), format!("claude:{sid}"));
        let switch = Pending { thread, from, event, provider: None };
        cx.update(|_, cx| agents::announce_switch(switch, cx));
    };
    let start = |cx: &mut Cx| {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.resume_switches(window, cx)));
        cx.run_until_parked();
    };
    announce("claude:system", SID, cx);
    start(cx);
    assert_eq!((count(&view, 1, cx), announced(cx)), (None, 0), "that account is not full");

    let hit = Hit {
        agent: Agent::Claude,
        sid: SID.into(),
        event: format!("claude:{SID}"),
        meter: Some("five_hour".into()),
        provider: None,
        until: Some(until_),
    };
    cx.update(|_, cx| agents::met_limit("claude:system", &hit, cx));
    announce("claude:system", "gone", cx);
    announce("w", SID, cx);
    start(cx);
    assert_eq!((count(&view, 1, cx), announced(cx)), (None, 0), "no such pane");
    announce("claude:system", SID, cx);
    start(cx);
    assert_eq!((count(&view, 1, cx), announced(cx)), (Some(("Work".into(), 10)), 1));
    assert_eq!(state(&view, cx), Some(AgentState::NeedsYou));
    // Its agent comes up again under the full account, and what a kept one shows is no news.
    append(&two.log(&view, None, cx), &[claude_row(SID, Some(until_), 0)]);
    let ready = PulseInfo { key: Some(Key::Ready), ..claude(Status::Idle, false) };
    set_info(&view, 1, ready, cx);
    set_info(&view, 1, claude(Status::Done, true), cx);
    assert_eq!(count(&view, 1, cx), Some(("Work".into(), 10)));
    pass(COUNT, cx);
    until(cx, "the pane under Work", |cx| runs(&view, 1, cx));
    assert_eq!((leaf_account(&view, 1, cx), announced(cx)), (json!("w"), 0));
}

/// A Codex that ran on while the app was closed stands at its limit: its file says so, once.
#[gpui::test]
fn a_codex_that_stopped_unseen_is_noticed_at_the_start(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let home = cx.update(|_, cx| view.read(cx).launcher.codex_home(None).unwrap());
    assert!(home.starts_with(two.tmp.path()), "not the user's own");
    let (until_, resets) = reset(2);
    let file = begin(THREAD, &home, &two.work);
    end(&file, Some(until_));
    cx.update(|_, cx| {
        view.update(cx, |ws, _| {
            ws.panes.get_mut(&2).unwrap().agent.remembered = Thread::new(Agent::Codex, THREAD);
        })
    });
    for _ in 0..2 {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.resume_switches(window, cx)));
        cx.run_until_parked();
        // "Shop" is not signed in: there is nowhere to go.
        assert_eq!(lines(&view, cx), [format!("Limit reached. {resets}")]);
    }
    assert!(is_full("codex:system", cx));
    let state = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).pane_state(2, cx));
    assert_eq!(state(cx), Some(AgentState::NeedsYou));
    // The next start knows that limit, and nothing of the pane: it waits as before, and says so
    // under its terminal, with no message of it.
    cx.update(|window, cx| {
        view.update(cx, |ws, cx| {
            ws.panes.get_mut(&2).unwrap().limit.wait_at(None);
            ws.messages = Default::default();
            ws.resume_switches(window, cx);
        })
    });
    cx.run_until_parked();
    assert_eq!((state(cx), lines(&view, cx)), (Some(AgentState::NeedsYou), Vec::new()));
    let line = cx.update(|_, cx| view.read(cx).waits_line(2, cx));
    assert_eq!(line, Some(format!("Limit reached. {resets}")));
}

/// WHEN Claude Code stood at its limit as the app closed THEN it stands at it still after the next
/// start, though its program is new and says nothing of it, and no message says so again; with a
/// later word in the conversation, or on an account that has room, it does not.
#[gpui::test]
fn a_claude_that_stood_at_its_limit_stands_there_still(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let (until_, resets) = reset(2);
    let log = two.log(&view, None, cx);
    append(&log, &[claude_row(SID, Some(until_), 0)]);
    let hit = Hit {
        agent: Agent::Claude,
        sid: SID.into(),
        event: format!("claude:{SID}"),
        meter: Some("five_hour".into()),
        provider: None,
        until: Some(until_),
    };
    let line = |cx: &mut Cx| {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.panes.get_mut(&1).unwrap().limit.wait_at(None);
                ws.resume_switches(window, cx)
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| view.read(cx).waits_line(1, cx))
    };
    assert_eq!(line(cx), None, "its account has room");
    cx.update(|_, cx| agents::met_limit("claude:system", &hit, cx));
    assert_eq!(line(cx), Some(format!("Limit reached. {resets}")));
    assert_eq!(state(&view, cx), Some(AgentState::NeedsYou));
    assert!(lines(&view, cx).is_empty(), "told once more");
    append(&log, &[json!({"type": "user", "message": {"content": "Go on"}})]);
    assert_eq!(line(cx), None, "somebody went on");
}

/// A line that says OpenCode is at its limit, in a pane where none runs, though it may have been
/// started with one: the pane shows it, and its program goes on, though another account of
/// OpenCode's has room.
#[gpui::test]
fn a_printed_limit_ends_no_program(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let home = two.tmp.path().join("home");
    cx.update(|_, cx| {
        let mut config = cx.global::<AppConfig>().0.config.clone();
        let other = json!([{"id": "o", "name": "Other", "kind": "login", "agent": "opencode"}]);
        config.insert("agentAccounts".into(), other);
        // A launcher of its own: `reload` would look after the accounts in the user's real home.
        let mut launcher = crate::launch::Launcher::new(&config, None, None);
        launcher.set_home(home.clone());
        view.update(cx, |ws, _| ws.launcher = launcher);
        cx.global_mut::<AppConfig>().0.config = config;
    });
    let own = home.join(trunkr_config::paths::home_name()).join("opencode-accounts").join("o");
    write(&own.join("opencode").join("auth.json"), r#"{"zen":{"type":"api","key":"x"}}"#);
    let program = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).panes[&2].view.entity_id());
    let was = program(cx);
    let line = r#"trunkr;{"k":"thinking","agent":"opencode","sid":"ses_none","limit":true}"#;
    let says = trunkr_pulse::parse_pulse_osc(line).unwrap();
    for by_line in [None, trunkr_core::agents::find("opencode")] {
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.panes.get_mut(&2).unwrap().limit.wait_at(None);
                ws.started_with(2, by_line, cx);
            })
        });
        set_info(&view, 2, says.clone(), cx);
        assert_eq!(count(&view, 2, cx), None);
        pass(COUNT * 2, cx);
        assert_eq!(program(cx), was, "its program was ended");
        assert!(!is_full("opencode:system", cx), "no account's plan is used up by it");
        let line = cx.update(|_, cx| view.read(cx).limit_line(2, cx));
        assert_eq!(line.as_deref(), Some("Limit reached"));
    }
    // Where one runs it counts.
    cx.update(|_, cx| {
        view.update(cx, |ws, cx| {
            let p = ws.panes.get_mut(&2).unwrap();
            p.limit.wait_at(None);
            p.view.update(cx, |view, _| view.pretend_opencode());
        })
    });
    set_info(&view, 2, says, cx);
    assert_eq!(count(&view, 2, cx).map(|(name, _)| name).as_deref(), Some("Other"));
    assert!(is_full("opencode:system", cx));
}

/// WHEN the agent of a chat waits for its plan THEN the line under the pane says it, and the chat
/// does not.
#[gpui::test]
fn a_chat_leaves_its_limit_to_the_line(cx: &mut TestAppContext) {
    use super::super::super::chat_unsent::tests::{shop, started};
    use super::super::super::projects::tests::change;
    let (_root, data, folder) = shop();
    let key = std::sync::Arc::new(trunkr_secrets::SafeStorage::with_random_key());
    let (view, chat, cx) = started(data.path(), &folder, &key, cx);
    let says = |met: Option<Option<u64>>, cx: &mut Cx| {
        change(&view, cx, |ws, _, cx| {
            ws.panes.get_mut(&1).unwrap().limit.wait_at(met);
            let bar = ws.limit_bar(1, trunkr_ui::chrome(cx), cx).is_some();
            (bar, chat.read(cx).face().limit.get())
        })
    };
    assert_eq!(says(Some(Some(epoch_now_ms() + 3_600_000)), cx), (true, true));
    assert_eq!(says(None, cx), (false, false));
}
