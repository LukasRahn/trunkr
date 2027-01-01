use std::fs;

use serde_json::{Value, json};

use super::*;
use crate::agent_session::Thread;

const ONE: &str = "11111111-2222-4333-8444-555555555555";
const TWO: &str = "22222222-2222-4333-8444-555555555555";

/// A moment of 30 December 2026.
fn at(clock: &str) -> u64 {
    date_parse(&format!("2026-12-30T{clock}Z"), &chrono::Utc).unwrap() as u64
}

fn span(from: &str, to: &str) -> Span {
    Span { from: at(from), to: at(to) }
}

const DAY: (&str, &str) = ("00:00:00", "24:00:00");

fn day() -> Span {
    span(DAY.0, DAY.1)
}

/// A row of Claude Code's, its `uuid` from its time.
fn claude(clock: &str, kind: &str, more: Value) -> Value {
    let mut row = json!({"type": kind, "uuid": format!("u-{clock}"), "cwd": "/code/shop",
        "timestamp": format!("2026-12-30T{clock}.000Z")});
    let more = more.as_object().unwrap().clone();
    row.as_object_mut().unwrap().extend(more);
    row
}

fn asks(clock: &str, text: &str) -> Value {
    claude(clock, "user", json!({"message": {"role": "user", "content": text}}))
}

fn says(clock: &str, text: &str, stop: Option<&str>) -> Value {
    let content = json!([{"type": "text", "text": text}]);
    claude(clock, "assistant", json!({"message": {"content": content, "stop_reason": stop}}))
}

fn uses(clock: &str, tool: &str, id: &str) -> Value {
    let content = json!([{"type": "tool_use", "id": id, "name": tool, "input": {}}]);
    claude(clock, "assistant", json!({"message": {"content": content, "stop_reason": "tool_use"}}))
}

fn result(clock: &str, id: &str) -> Value {
    let content = json!([{"type": "tool_result", "tool_use_id": id, "content": "ok"}]);
    claude(clock, "user", json!({"message": {"content": content}}))
}

fn text(rows: &[Value]) -> String {
    rows.iter().map(|row| format!("{row}\n")).collect()
}

/// The folder of a Claude Code with conversations of these rows.
fn home(root: &Path, talks: &[(&str, &[Value])]) -> Home {
    let project = root.join("projects").join("-code-shop");
    fs::create_dir_all(&project).unwrap();
    for (id, rows) in talks {
        fs::write(project.join(format!("{id}.jsonl")), text(rows)).unwrap();
    }
    Home { agent: Agent::Claude, account: None, folder: root.to_path_buf() }
}

fn read(home: &Home, day: Span) -> Vec<Lane> {
    let never = AtomicBool::new(false);
    Reader::default().day(std::slice::from_ref(home), day, &never).unwrap()
}

/// A lane's turns: from, to, what was asked.
fn turns(lane: &Lane) -> Vec<(Span, Option<&str>)> {
    lane.turns.iter().map(|turn| (turn.span, turn.asked.as_deref())).collect()
}

#[test]
fn a_turn_goes_from_what_was_asked_to_the_agents_last_word() {
    let root = tempfile::tempdir().unwrap();
    let rows = [
        asks("09:00:00", "Fix the login page\nplease"),
        uses("09:00:20", "Bash", "t1"),
        result("09:03:00", "t1"),
        says("09:04:00", "The login works.", Some("end_turn")),
        claude("09:04:01", "system", json!({"subtype": "turn_duration", "durationMs": 1})),
        asks("10:00:00", "Now the tests"),
        says("10:10:00", "On it", None),
        // The user says more while it works.
        asks("10:12:00", "and lint too"),
        says("10:20:00", "All green.", Some("end_turn")),
    ];
    let lanes = read(&home(root.path(), &[(ONE, &rows)]), day());
    assert_eq!(lanes.len(), 1);
    assert_eq!(
        turns(&lanes[0]),
        [
            (span("09:00:00", "09:04:00"), Some("Fix the login page")),
            (span("10:00:00", "10:10:00"), Some("Now the tests")),
            (span("10:12:00", "10:20:00"), Some("and lint too")),
        ]
    );
    assert_eq!(lanes[0].said.as_deref(), Some("All green."));
    assert_eq!(lanes[0].talk.log.thread, Thread::new(Agent::Claude, ONE).unwrap());
}

/// An agent that goes on by itself has a turn without words; what the program answers itself, a
/// notice and a row of its own are none.
#[test]
fn only_work_is_a_turn() {
    let root = tempfile::tempdir().unwrap();
    let command = "<command-name>/model</command-name><command-args></command-args>";
    let review = "<command-name>/review</command-name><command-args>42</command-args>";
    let rows = [
        asks("09:00:00", "Start the server"),
        says("09:01:00", "It runs.", Some("end_turn")),
        asks("09:30:00", "<task-notification>ended</task-notification>"),
        says("09:30:05", "The server stopped.", Some("end_turn")),
        asks("11:00:00", command),
        asks("11:00:01", "<local-command-stdout>Set</local-command-stdout>"),
        asks("12:00:00", review),
        says("12:05:00", "Looks good.", Some("end_turn")),
        claude("13:00:00", "user", json!({"isMeta": true, "message": {"content": "Caveat"}})),
    ];
    let lanes = read(&home(root.path(), &[(ONE, &rows)]), day());
    assert_eq!(
        turns(&lanes[0]),
        [
            (span("09:00:00", "09:01:00"), Some("Start the server")),
            (span("09:30:05", "09:30:05"), None),
            (span("12:00:00", "12:05:00"), Some("/review 42")),
        ]
    );
}

/// WHEN an agent was cut off in its turn and goes on hours later THEN it did not work in between.
#[test]
fn a_turn_that_was_cut_off_ends_there() {
    let root = tempfile::tempdir().unwrap();
    let filled = json!({"message": {"model": "<synthetic>", "stop_reason": "stop_sequence",
        "content": [{"type": "text", "text": "No response requested."}]}});
    let rows = [
        asks("09:00:00", "Fix the login"),
        uses("09:05:00", "Bash", "t1"),
        claude("17:00:00", "user", json!({"isMeta": true, "message": {"content": "Go on."}})),
        claude("17:00:00", "assistant", filled),
        asks("17:00:02", "Where were we?"),
        says("17:01:00", "At the login.", Some("end_turn")),
    ];
    let lanes = read(&home(root.path(), &[(ONE, &rows)]), day());
    assert_eq!(
        turns(&lanes[0]),
        [
            (span("09:00:00", "09:05:00"), Some("Fix the login")),
            (span("17:00:02", "17:01:00"), Some("Where were we?")),
        ]
    );
}

#[test]
fn a_question_is_a_wait_until_it_is_answered() {
    let root = tempfile::tempdir().unwrap();
    let rows = [
        asks("09:00:00", "Plan the coupons"),
        uses("09:02:00", "AskUserQuestion", "q1"),
        result("09:32:00", "q1"),
        uses("09:40:00", "ExitPlanMode", "p1"),
        asks("09:50:00", "[Request interrupted by user for tool use]"),
        uses("10:00:00", "Read", "r1"),
    ];
    let lanes = read(&home(root.path(), &[(ONE, &rows)]), day());
    assert_eq!(lanes[0].waits, [span("09:02:00", "09:32:00"), span("09:40:00", "09:50:00")]);
    assert_eq!(turns(&lanes[0])[0].0, span("09:00:00", "09:50:00"));
}

#[test]
fn a_day_has_its_part_of_what_went_over_midnight() {
    let root = tempfile::tempdir().unwrap();
    let mut early = asks("09:00:00", "Through the night");
    early["timestamp"] = json!("2026-12-29T23:00:00.000Z");
    let rows = [early, says("02:00:00", "Done.", Some("end_turn")), asks("23:00:00", "More")];
    let home = home(root.path(), &[(ONE, &rows)]);
    let lanes = read(&home, day());
    assert_eq!(turns(&lanes[0])[0], (span("00:00:00", "02:00:00"), Some("Through the night")));
    let hour = 60 * 60 * 1000;
    let before = Span { from: day().from - 24 * hour, to: day().from };
    let lanes = read(&home, before);
    assert_eq!(turns(&lanes[0]).len(), 1);
    assert_eq!(lanes[0].turns[0].span.ms(), hour);
    assert_eq!(lanes[0].said, None, "said on another day");
    assert_eq!(read(&home, Span { from: before.from - 24 * hour, to: before.from }), []);
}

/// A file is read on from where the last read ended, a half row only once it is whole.
#[test]
fn a_file_that_grows_is_read_on() {
    let root = tempfile::tempdir().unwrap();
    let home = home(root.path(), &[(ONE, &[asks("09:00:00", "Fix the login page")])]);
    let file = root.path().join("projects/-code-shop").join(format!("{ONE}.jsonl"));
    let (mut reader, never) = (Reader::default(), AtomicBool::new(false));
    let mut look = || reader.day(std::slice::from_ref(&home), day(), &never).unwrap();
    assert_eq!(look()[0].turns.len(), 1);
    let more = text(&[says("09:10:00", "Done.", Some("end_turn")), asks("09:20:00", "And now")]);
    let (first, rest) = more.split_at(more.len() - 10);
    let before = fs::read_to_string(&file).unwrap();
    fs::write(&file, before.clone() + first).unwrap();
    assert_eq!(turns(&look()[0]), [(span("09:00:00", "09:10:00"), Some("Fix the login page"))]);
    fs::write(&file, before + first + rest).unwrap();
    assert_eq!(turns(&look()[0])[1], (span("09:20:00", "09:20:00"), Some("And now")));
    // Another one under its name.
    fs::write(&file, text(&[asks("11:00:00", "Something else")])).unwrap();
    assert_eq!(turns(&look()[0]), [(span("11:00:00", "11:00:00"), Some("Something else"))]);
}

/// A conversation that went on from a copy of another one has its turns too: they show once, in the
/// one that went on longer.
#[test]
fn a_copied_turn_shows_once() {
    let root = tempfile::tempdir().unwrap();
    let first = [asks("09:00:00", "Fix the login"), says("09:10:00", "Done.", Some("end_turn"))];
    let mut second = first.to_vec();
    second.push(asks("11:00:00", "Then the logout"));
    let look = |first: &[Value]| {
        let lanes = read(&home(root.path(), &[(ONE, first), (TWO, &second)]), day());
        let asked =
            |lane: &Lane| turns(lane).iter().filter_map(|t| t.1).collect::<Vec<_>>().join(",");
        lanes.iter().map(asked).collect::<Vec<String>>()
    };
    let whole = "Fix the login,Then the logout";
    assert_eq!(look(&first), [whole]);
    let mut forked = first.to_vec();
    forked.push(asks("10:00:00", "Or by mail"));
    assert_eq!(look(&forked), [whole, "Or by mail"]);
}

/// Rows of a Codex conversation.
fn codex(clock: &str, kind: &str, payload: Value) -> Value {
    json!({"timestamp": format!("2026-12-30T{clock}.000Z"), "type": kind, "payload": payload})
}

fn event(clock: &str, kind: &str, more: Value) -> Value {
    let mut payload = json!({"type": kind});
    payload.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    codex(clock, "event_msg", payload)
}

fn codex_home(root: &Path, id: &str, rows: &[Value]) -> Home {
    let folder = root.join("sessions/2026/12/30");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(format!("rollout-2026-12-30T08-59-00-{id}.jsonl")), text(rows)).unwrap();
    Home { agent: Agent::Codex, account: None, folder: root.to_path_buf() }
}

fn codex_rows(source: &str) -> Vec<Value> {
    let count = |clock, total: u64| {
        event(clock, "token_count", json!({"info": {"total_token_usage": {"total_tokens": total}}}))
    };
    vec![
        codex(
            "08:59:00",
            "session_meta",
            json!({"id": ONE, "cwd": "/code/shop", "source": source}),
        ),
        event("09:00:00", "task_started", json!({})),
        event("09:00:01", "user_message", json!({"message": "Sort the orders by date"})),
        codex("09:04:00", "response_item", json!({"type": "function_call_output", "output": "x"})),
        count("09:04:30", 1000),
        count("09:04:40", 1000),
        event("09:05:00", "agent_message", json!({"message": "They are sorted."})),
        event("09:05:01", "task_complete", json!({})),
        // An older one says only this.
        event("10:00:00", "user_message", json!({"message": "And by name"})),
        event("10:00:01", "task_started", json!({})),
        count("10:01:00", 2500),
        event("10:02:00", "turn_aborted", json!({})),
        codex("10:30:00", "turn_context", json!({"cwd": "/code/shop"})),
    ]
}

#[test]
fn codex_has_lanes_too() {
    let root = tempfile::tempdir().unwrap();
    let lanes = read(&codex_home(root.path(), ONE, &codex_rows("cli")), day());
    assert_eq!(
        turns(&lanes[0]),
        [
            (span("09:00:00", "09:05:01"), Some("Sort the orders by date")),
            (span("10:00:00", "10:02:00"), Some("And by name")),
        ]
    );
    assert!(lanes[0].turns.iter().all(|turn| turn.over));
    assert_eq!(lanes[0].said.as_deref(), Some("They are sorted."));
    assert_eq!(read(&codex_home(root.path(), ONE, &codex_rows("exec")), day()), []);
}

#[test]
fn codex_sums_count_a_repeated_word_once() {
    let root = tempfile::tempdir().unwrap();
    let home = codex_home(root.path(), ONE, &codex_rows("cli"));
    let log = earlier::logs(&[home], None).remove(0);
    let sums = sums(&log, &AtomicBool::new(false)).unwrap();
    assert_eq!(sums.asked, [at("09:00:00"), at("10:00:00")]);
    assert_eq!(sums.took.iter().map(|(_, ms)| ms / 1000).collect::<Vec<_>>(), [301, 120]);
    assert_eq!(sums.tokens, [(at("09:00:00"), 1000.0), (at("10:00:00"), 1500.0)]);
}

#[test]
fn spans_that_meet_are_one() {
    let spans = vec![
        span("10:00:00", "11:00:00"),
        span("09:00:00", "09:30:00"),
        span("09:30:00", "09:40:00"),
        span("10:10:00", "10:20:00"),
    ];
    assert_eq!(joined(spans), [span("09:00:00", "09:40:00"), span("10:00:00", "11:00:00")]);
}

#[test]
fn waits_are_kept_as_they_were_seen() {
    let thread = Thread::new(Agent::Claude, ONE).unwrap();
    let mut waits = Waits::default();
    assert!(!waits.add(thread.clone(), span("09:00:00", "09:00:03")), "the user was there");
    assert!(waits.add(thread.clone(), span("09:00:00", "09:30:00")));
    assert!(waits.add(Thread::new(Agent::Codex, TWO).unwrap(), span("09:00:00", "09:30:00")));
    let text = format!("no row\n{}{{\"agent\":\"claude\"}}\n", waits.to_text());
    let read = Waits::parse(&text);
    assert_eq!(read, waits);
    let of = |day| read.of(&thread, day).collect::<Vec<_>>();
    assert_eq!(of(span("09:10:00", "24:00:00")), [span("09:10:00", "09:30:00")]);
    assert_eq!(of(span("10:00:00", "24:00:00")), []);
    let later = at("09:00:00") + 70 * 24 * 60 * 60 * 1000;
    waits.add(thread, Span { from: later, to: later + 60_000 });
    assert_eq!(waits.to_text().lines().count(), 1, "the old ones went");
}
