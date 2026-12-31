use std::io::Write as _;
use std::path::{Path, PathBuf};

use gpui::{Entity, TestAppContext};
use serde_json::{Value, json};
use trunkr_core::agents::find;
use trunkr_core::own_login::OWN_LOGIN;
use trunkr_ui::MenuItem;

use super::super::failover::tests::{Cx, Two, setup};
use super::super::pulse::tests::set_info;
use super::*;
use crate::pulse::PulseSettings;

const SID: &str = "1a2b3c4d-0000-4a6e-9b8c-1f0e3d5a7b92";
const THREAD: &str = "019b5a00-7777-7222-8333-94445555aaaa";
const HOUR: u64 = 60 * 60_000;

/// [`setup`]'s window with the agents' status on. Pane 1 has the user's eye, so what pane 2 has to
/// say is a message.
fn window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut Cx, Two) {
    let (view, cx, two) = setup(cx);
    let pulse = json!({"enabled": true, "inAppNotifications": true});
    cx.update(|_, cx| cx.set_global(PulseSettings(pulse)));
    (view, cx, two)
}

fn claude(status: Status, limit: bool) -> PulseInfo {
    let sid = Some(SID.to_owned());
    PulseInfo { status, sid, limit, failed: limit, ..PulseInfo::default() }
}

fn stamp(ago: i64) -> String {
    let at = chrono::Utc::now() - chrono::Duration::seconds(ago);
    at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// What Claude Code's conversation in `profile` ends with ([`claude_row`]).
fn write_row(profile: &Path, uuid: &str, until: Option<u64>, ago: i64) {
    let project = profile.join("projects").join("C--shop");
    std::fs::create_dir_all(&project).unwrap();
    append(&project.join(format!("{SID}.jsonl")), &[claude_row(uuid, until, ago)]);
}

/// What Claude Code writes at its plan's limit, or of a rush (`until`: none), `ago` seconds ago.
pub(in crate::workspace) fn claude_row(uuid: &str, until: Option<u64>, ago: i64) -> Value {
    let mut row = json!({
        "type": "assistant", "uuid": uuid, "timestamp": stamp(ago),
        "message": {"content": [{"type": "text", "text": "API Error"}]},
        "error": "rate_limit", "isApiErrorMessage": true
    });
    match until {
        Some(until) => {
            row["apiError"] = json!("usage_limit_reached");
            row["quotaLimits"] = json!({"resetsAt": until / 1000, "rateLimitType": "five_hour"});
        }
        None => row["apiErrorIsTransient"] = json!(true),
    }
    row
}

pub(in crate::workspace) fn append(file: &Path, rows: &[Value]) {
    let mut file = std::fs::File::options().create(true).append(true).open(file).unwrap();
    rows.iter().for_each(|row| writeln!(file, "{row}").unwrap());
}

fn lines(view: &Entity<Workspace>, cx: &mut Cx) -> Vec<String> {
    let said = cx.update(|_, cx| view.read(cx).messages());
    said.into_iter().map(|(_, line)| line).collect()
}

fn state(view: &Entity<Workspace>, cx: &mut Cx) -> Option<AgentState> {
    cx.update(|_, cx| view.read(cx).pane_state(2, cx))
}

pub(in crate::workspace) fn is_full(key: &str, cx: &mut Cx) -> bool {
    cx.update(|_, cx| agents::full(key, cx).is_some())
}

/// The clock runs for all looks.
fn look_out(cx: &mut Cx) {
    cx.executor().advance_clock(LOOKS[3] + Duration::from_millis(100));
    cx.run_until_parked();
}

/// A time some hours away, and how a message says it.
pub(in crate::workspace) fn reset(hours: u64) -> (u64, String) {
    let until = (epoch_now_ms() / 1000) * 1000 + hours * HOUR;
    (until, reset_line(Some(until), epoch_now_ms()))
}

/// Claude Code's word is the hint, its transcript the proof: the pane says that the limit was
/// reached and not that it is done, and needs the user until it works again. The account is full
/// until a later turn there went well.
#[gpui::test]
fn a_proven_limit_is_said_in_place_of_done(cx: &mut TestAppContext) {
    let (view, cx, _two) = window(cx);
    let profile = cx.update(|_, cx| view.read(cx).launcher.side(Agent::Claude, None).unwrap());
    let (until, resets) = reset(3);
    set_info(&view, 2, claude(Status::Working, false), cx);
    set_info(&view, 2, claude(Status::Done, true), cx);
    assert_eq!(lines(&view, cx), [""; 0], "neither before the row is there");
    write_row(&profile.folder, "row-1", Some(until), 0);
    look_out(cx);
    let said = format!("Limit reached. {resets}");
    assert_eq!(lines(&view, cx), std::slice::from_ref(&said));
    assert_eq!(state(&view, cx), Some(AgentState::NeedsYou));
    assert!(is_full("claude:system", cx) && !is_full("w", cx));
    cx.update(|_, cx| {
        let ws = view.read(cx);
        let tip = format!("limit reached \u{b7} r{}", &resets[1..]);
        assert_eq!(ws.pane_doing(2, cx), Some(tip));
        assert_eq!(ws.bell_rings, 1);
        assert_eq!(ws.needing(mono_ms(), cx), [2], "the bell counts it as one that needs the user");
        assert_eq!(ws.messages.bell.news(), [], "and lists it once");
    });
    // The menu of the other pane says it of the account.
    let list = cx.update(|_, cx| view.update(cx, |ws, cx| ws.account_list(1, cx)));
    let right = |item: &MenuItem| match item {
        MenuItem::Item { label, right, .. } => right.as_ref().map(|r| format!("{label}: {r}")),
        _ => None,
    };
    let full: Vec<String> = list.iter().filter_map(right).collect();
    let until = resets.trim_start_matches("Resets at");
    assert_eq!(full, [format!("{OWN_LOGIN}: full until{until}")]);

    // A kept terminal paints the same line again: nothing new.
    set_info(&view, 2, claude(Status::Done, true), cx);
    look_out(cx);
    assert_eq!(lines(&view, cx), std::slice::from_ref(&said));
    assert_eq!(state(&view, cx), Some(AgentState::NeedsYou));

    std::thread::sleep(Duration::from_millis(5));
    set_info(&view, 2, claude(Status::Working, false), cx);
    assert_eq!(state(&view, cx), Some(AgentState::Working));
    set_info(&view, 2, claude(Status::Done, false), cx);
    assert!(!is_full("claude:system", cx), "it works there again");
    assert_eq!(lines(&view, cx).first().map(String::as_str), Some("Done"));
}

/// Too many requests at once is no limit of the plan: the turn is over, and that is said once the
/// looks found no proof. The next turn's limit is one all the same.
#[gpui::test]
fn a_passing_rush_is_no_limit(cx: &mut TestAppContext) {
    let (view, cx, _two) = window(cx);
    let profile = cx.update(|_, cx| view.read(cx).launcher.side(Agent::Claude, None).unwrap());
    // The limit that the turn before met is not this one's either.
    write_row(&profile.folder, "row-0", Some(reset(3).0), 30);
    set_info(&view, 2, claude(Status::Working, false), cx);
    set_info(&view, 2, claude(Status::Done, true), cx);
    assert_eq!(lines(&view, cx), [""; 0], "not before it is known");
    look_out(cx);
    assert_eq!(lines(&view, cx), ["Done"]);
    assert_eq!(state(&view, cx), Some(AgentState::Done));
    assert!(!is_full("claude:system", cx));

    // Nor is there one in the newest row.
    let told = |cx: &mut Cx| cx.update(|_, cx| view.read(cx).messages.bell.news()[0].id);
    let first = told(cx);
    write_row(&profile.folder, "row-1", None, 0);
    set_info(&view, 2, claude(Status::Working, false), cx);
    set_info(&view, 2, claude(Status::Done, true), cx);
    assert_eq!(told(cx), first);
    look_out(cx);
    let second = told(cx);
    assert!(second != first && state(&view, cx) == Some(AgentState::Done));

    // It went on before the looks were over: what ended the turn before is no news any more.
    set_info(&view, 2, claude(Status::Working, false), cx);
    set_info(&view, 2, claude(Status::Done, true), cx);
    set_info(&view, 2, claude(Status::Working, false), cx);
    look_out(cx);
    assert_eq!((told(cx), state(&view, cx)), (second, Some(AgentState::Working)));
}

/// Codex's conversation `id` in `home` begins its turn now, in `folder`.
pub(in crate::workspace) fn begin(id: &str, home: &Path, folder: &Path) -> PathBuf {
    let day = home.join("sessions").join("2026").join("12").join("25");
    std::fs::create_dir_all(&day).unwrap();
    let file = day.join(format!("rollout-2026-12-25T01-00-00-{id}.jsonl"));
    let row = |kind: &str, payload: Value| json!({"timestamp": stamp(0), "type": kind, "payload": payload});
    let meta = json!({"id": id, "cwd": folder, "source": "cli"});
    let message = json!({"type": "user_message", "message": "go"});
    append(&file, &[row("session_meta", meta), row("event_msg", message)]);
    file
}

/// The turn of Codex's conversation in `file` ends, at its plan's limit if that resets `until`.
pub(in crate::workspace) fn end(file: &Path, until: Option<u64>) {
    let row =
        |payload: Value| json!({"timestamp": stamp(0), "type": "event_msg", "payload": payload});
    let window =
        json!({"used_percent": 100.0, "window_minutes": 300, "resets_at": until.map(|u| u / 1000)});
    let error = json!({"codex_error_info": "usage_limit_exceeded", "message": "limit"});
    append(
        file,
        &[
            row(json!({"type": "token_count", "rate_limits": {"primary": window}})),
            row(json!({"type": "task_complete", "error": until.map(|_| error)})),
        ],
    );
}

/// What pane 2's program reports, and the title it sets.
fn hears(view: &Entity<Workspace>, report: &str, title: &str, cx: &mut Cx) {
    cx.update(|_, cx| {
        let pane = view.read(cx).panes[&2].view.clone();
        pane.update(cx, |pane, cx| pane.hear(report, title, cx));
    });
    cx.run_until_parked();
}

/// Codex only says that it stopped: its conversation's file says why. A question in the middle of a
/// turn ends none.
#[gpui::test]
fn codexs_own_file_says_what_ended_its_turn(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let home = cx.update(|_, cx| view.read(cx).launcher.codex_home(None).unwrap());
    assert!(home.starts_with(two.tmp.path()), "not the user's own");
    let hears = |report: &str, title: &str, cx: &mut Cx| hears(&view, report, title, cx);
    let (until, resets) = reset(2);
    hears("state=working", "\u{2819} shop", cx);
    let file = begin(THREAD, &home, &two.work);
    hears("state=blocked", "shop", cx);
    let asked = lines(&view, cx);
    assert_eq!(asked.len(), 1, "its question: {asked:?}");
    hears("state=working", "shop", cx);
    end(&file, Some(until));
    // Within the same second a pane is told of once.
    cx.update(|_, cx| view.update(cx, |ws, _| ws.panes.get_mut(&2).unwrap().pulse.forget_told()));
    hears("state=error", "shop", cx);
    let said = format!("Limit reached. {resets}");
    assert_eq!(lines(&view, cx).first(), Some(&said), "not that it stopped with an error");
    assert_eq!(state(&view, cx), Some(AgentState::NeedsYou));
    assert!(is_full("codex:system", cx) && !is_full("s", cx));

    std::thread::sleep(Duration::from_millis(5));
    hears("state=working", "\u{2819} shop", cx);
    end(&file, None);
    cx.update(|_, cx| view.update(cx, |ws, _| ws.panes.get_mut(&2).unwrap().pulse.forget_told()));
    hears("state=done", "shop", cx);
    assert_eq!(state(&view, cx), Some(AgentState::Done));
    assert_eq!(lines(&view, cx).first().map(String::as_str), Some("Done"));
    assert!(!is_full("codex:system", cx), "it works there again");
}

/// WHEN a turn of Codex's ends in a pane THEN the menus that start one say what is left of the plan,
/// though nobody opened the list of its accounts.
#[gpui::test]
fn codexs_turn_tells_what_is_left_of_its_plan(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let home = cx.update(|_, cx| view.read(cx).launcher.codex_home(None).unwrap());
    let left = |cx: &mut Cx| {
        cx.update(|_, cx| super::super::accounts::room_label("codex", None, None, cx))
    };
    hears(&view, "state=working", "\u{2819} shop", cx);
    let file = begin(THREAD, &home, &two.work);
    assert_eq!(left(cx), None);
    let window =
        json!({"used_percent": 60.0, "window_minutes": 300, "resets_at": reset(2).0 / 1000});
    let count = json!({"type": "token_count", "rate_limits": {"primary": window}});
    append(&file, &[json!({"timestamp": stamp(0), "type": "event_msg", "payload": count})]);
    append(
        &file,
        &[
            json!({"timestamp": stamp(0), "type": "event_msg", "payload": {"type": "task_complete"}}),
        ],
    );
    hears(&view, "state=done", "shop", cx);
    look_out(cx);
    assert_eq!(left(cx).as_deref(), Some("40% left"));
}

/// On a busy computer a pane's output is read late: a turn counts from when Codex said that it began,
/// and one that was over by then is looked up all the same.
#[gpui::test]
fn a_codex_that_is_heard_late_stands_at_its_limit(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let home = cx.update(|_, cx| view.read(cx).launcher.codex_home(None).unwrap());
    let pane = cx.update(|_, cx| view.read(cx).panes[&2].view.clone());
    let says = |report: &str, title: &str, cx: &mut Cx| {
        let output = format!("\x1b]7501;{report}\x1b\\\x1b]0;{title}\x07");
        cx.update(|_, cx| pane.read(cx).feed_output(output.as_bytes()));
        std::thread::sleep(Duration::from_millis(5));
    };
    let forget = |cx: &mut Cx| {
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.panes.get_mut(&2).unwrap().pulse.forget_told())
        })
    };
    says("state=working", "\u{2819} shop", cx);
    let late = SystemTime::now();
    hears(&view, "state=working", "\u{2819} shop", cx);
    let began = cx.update(|_, cx| view.read(cx).panes[&2].agent.codex_began);
    assert!(began.is_some_and(|began| began < late), "it began as it was read");
    let file = begin(THREAD, &home, &two.work);
    end(&file, None);
    forget(cx);
    hears(&view, "state=done", "shop", cx);
    assert_eq!(state(&view, cx), Some(AgentState::Done));

    let (until, resets) = reset(2);
    says("state=working", "\u{2819} shop", cx);
    end(&file, Some(until));
    forget(cx);
    hears(&view, "state=error", "shop", cx);
    let said = format!("Limit reached. {resets}");
    assert_eq!(lines(&view, cx).first(), Some(&said), "not that it stopped with an error");
    assert!(is_full("codex:system", cx));
    // Another word of its rest is no turn.
    let looks = cx.update(|_, cx| view.read(cx).panes[&2].limit.looks);
    hears(&view, "state=idle", "shop", cx);
    assert_eq!(cx.update(|_, cx| view.read(cx).panes[&2].limit.looks), looks);
}

/// Of two Codex in one folder nobody can tell which is in the pane: only that their account is full.
#[gpui::test]
fn a_limit_of_one_of_several_codex_holds_no_pane(cx: &mut TestAppContext) {
    let (view, cx, two) = window(cx);
    let home = cx.update(|_, cx| view.read(cx).launcher.codex_home(None).unwrap());
    let (until, resets) = reset(2);
    hears(&view, "state=working", "\u{2819} shop", cx);
    let [one, other] =
        [THREAD, "019b5a00-8888-7222-8333-94445555aaaa"].map(|id| begin(id, &home, &two.work));
    end(&one, Some(until));
    end(&other, None);
    hears(&view, "state=done", "shop", cx);
    let mut said = cx.update(|_, cx| view.read(cx).messages());
    let name = cx.update(|_, cx| view.read(cx).pane_label(2, cx).to_string());
    said.sort();
    let mut both = [("Codex limit reached".to_owned(), resets), (name, "Done".to_owned())];
    both.sort();
    assert_eq!(said, both);
    assert_eq!(state(&view, cx), Some(AgentState::Done));
    assert!(is_full("codex:system", cx));
}

/// OpenCode goes on trying and says so: told once, whatever time it names next. Nobody has to do
/// anything, and it does not count as at work.
#[gpui::test]
fn opencodes_retries_are_one_limit(cx: &mut TestAppContext) {
    let (view, cx, _two) = window(cx);
    let (until, resets) = reset(1);
    let tries = |until: u64| PulseInfo {
        agent: Agent::OpenCode,
        status: Status::Working,
        sid: Some("ses_abc".into()),
        limit: true,
        until: Some(until),
        provider: Some("opencode-go".into()),
        ..PulseInfo::default()
    };
    cx.update(|_, cx| view.read(cx).panes[&2].view.clone().update(cx, |p, _| p.pretend_opencode()));
    set_info(&view, 2, tries(until), cx);
    let said = format!("Limit reached. {resets}");
    assert_eq!(lines(&view, cx), std::slice::from_ref(&said));
    assert_eq!(state(&view, cx), None);
    set_info(&view, 2, tries(until + HOUR), cx);
    assert_eq!(lines(&view, cx), [said]);
    let full = cx.update(|_, cx| agents::full("opencode:system", cx)).expect("a mark");
    assert_eq!(full.until, until + HOUR);
    // One of its tries went through, in the same turn.
    std::thread::sleep(Duration::from_millis(5));
    set_info(&view, 2, PulseInfo { limit: false, ..tries(until) }, cx);
    assert_eq!(state(&view, cx), Some(AgentState::Working));
    assert!(is_full("opencode:system", cx));
    let done = PulseInfo { limit: false, status: Status::Done, ..tries(until) };
    set_info(&view, 2, PulseInfo { failed: true, ..done.clone() }, cx);
    assert!(is_full("opencode:system", cx), "it broke off");
    set_info(&view, 2, PulseInfo { limit: false, ..tries(until) }, cx);
    set_info(&view, 2, done, cx);
    assert!(!is_full("opencode:system", cx), "it works there again");
}

/// The first character of the title is the state of the agent the pane was started with, and of no
/// other program.
#[gpui::test]
fn a_title_tells_the_state_of_the_agent_the_pane_was_started_with(cx: &mut TestAppContext) {
    let (view, cx, _two) = window(cx);
    let title = |title: &str, cx: &mut Cx| {
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&2].view.clone();
            pane.update(cx, |pane, cx| pane.hear("", title, cx));
        });
        cx.run_until_parked();
        state(&view, cx)
    };
    let (works, asks, rests) =
        ("\u{2726}  Working\u{2026}", "\u{270b}  Action Required", "\u{25c7}  Ready");
    assert_eq!(title(works, cx), None, "a plain shell's title");
    cx.update(|_, cx| view.update(cx, |ws, cx| ws.started_with(2, find("gemini"), cx)));
    assert_eq!(title(rests, cx), None, "at its start");
    assert_eq!(title(works, cx), Some(AgentState::Working));
    assert_eq!(title(asks, cx), Some(AgentState::NeedsYou));
    assert_eq!(title(works, cx), Some(AgentState::Working));
    assert_eq!(title(rests, cx), Some(AgentState::Done));
}
