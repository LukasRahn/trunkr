use std::fs;
use std::path::Path;

use chrono::{FixedOffset, Utc};
use serde_json::json;
use trunkr_core::folder_move::Moves;

use super::*;

const NOW: f64 = 1_790_000_000_000.0; // 2026-09-21T14:13:20Z

fn day(text: &str) -> NaiveDate {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
}

fn turn(id: &str, at: &str, cwd: &str) -> String {
    json!({"type": "assistant", "timestamp": at, "cwd": cwd, "message": {"id": id,
        "usage": {"input_tokens": 10, "output_tokens": 1}}})
    .to_string()
}

fn prompt(uuid: &str, at: &str) -> String {
    json!({"type": "user", "uuid": uuid, "timestamp": at, "promptSource": "typed",
        "origin": {"kind": "human"}, "message": {"role": "user", "content": "fix the login"}})
    .to_string()
}

fn duration(uuid: &str, at: &str, ms: u64) -> String {
    json!({"type": "system", "subtype": "turn_duration", "uuid": uuid, "timestamp": at,
        "durationMs": ms})
    .to_string()
}

fn write(path: &Path, lines: &[String]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, lines.join("\n")).unwrap();
}

fn roots(dir: &Path) -> Vec<(String, PathBuf)> {
    vec![("default".into(), dir.to_path_buf())]
}

fn read(dir: &Path, since: f64, files: &mut Transcripts) -> BTreeMap<NaiveDate, Day> {
    read_days(&roots(dir), since, &Utc, &AtomicBool::new(false), files).unwrap()
}

/// #677: WHEN an agent gets tool results or runs subagents THEN only what the user typed counts
/// as prompts.
#[test]
fn only_what_the_user_wrote_counts_as_a_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("projects/p");
    let at = "2026-09-20T10:00:00Z";
    let user = |extra: serde_json::Value, content: serde_json::Value| {
        let mut line = json!({"type": "user", "timestamp": at, "message": {"content": content}});
        for (k, v) in extra.as_object().unwrap() {
            line[k] = v.clone();
        }
        line.to_string()
    };
    let lines = [
        prompt("typed", at),
        user(
            json!({"origin": {"kind": "human"}, "promptSource": "queued", "uuid": "queued"}),
            json!("and the logout"),
        ),
        user(
            json!({"uuid": "result"}),
            json!([{"type": "tool_result", "tool_use_id": "t1", "content": "ok"}]),
        ),
        user(
            json!({"origin": {"kind": "peer"}, "isMeta": true, "uuid": "peer"}),
            json!("[Subagent hand-back] done"),
        ),
        user(
            json!({"origin": {"kind": "task-notification"}, "uuid": "task"}),
            json!("<task-notification>x</task-notification>"),
        ),
        user(
            json!({"isCompactSummary": true, "uuid": "summary"}),
            json!("This session is being continued"),
        ),
        // Before Claude Code wrote `origin`: plain text counts, a command or an interruption not.
        user(json!({"uuid": "old"}), json!("rename the button")),
        user(
            json!({"uuid": "old-image"}),
            json!([{"type": "text", "text": "this one"}, {"type": "image"}]),
        ),
        user(json!({"uuid": "command"}), json!("<command-name>/clear</command-name>")),
        user(
            json!({"uuid": "stop"}),
            json!([{"type": "text", "text": "[Request interrupted by user]"}]),
        ),
    ];
    write(&project.join("s.jsonl"), &lines);
    // A subagent's prompt is its parent's words.
    let sub = user(json!({"isSidechain": true, "uuid": "sub"}), json!("search the code"));
    write(&project.join("s/subagents/agent-a.jsonl"), &[sub]);
    let days = read(dir.path(), 0.0, &mut Transcripts::default());
    assert_eq!(days[&day("2026-09-20")].prompts, 4, "typed, queued and two old ones");
}

/// #677: WHEN a session is resumed (its history copied into the new transcript) THEN its turns,
/// prompts and agent time count once.
#[test]
fn a_resumed_sessions_copied_lines_count_once() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("projects/p");
    let (t1, p1, d1) = (
        turn("m1", "2026-09-20T10:00:00Z", "/code/app"),
        prompt("u1", "2026-09-20T09:59:00Z"),
        duration("d1", "2026-09-20T10:01:00Z", 60_000),
    );
    write(&project.join("s1.jsonl"), &[p1.clone(), t1.clone(), d1.clone()]);
    let more = [
        prompt("u2", "2026-09-20T11:00:00Z"),
        turn("m2", "2026-09-20T11:00:30Z", "/code/app"),
        duration("d2", "2026-09-20T11:02:00Z", 120_000),
    ];
    write(&project.join("s2.jsonl"), &[&[p1, t1, d1][..], &more].concat());
    let days = read(dir.path(), 0.0, &mut Transcripts::default());
    let d = &days[&day("2026-09-20")];
    assert_eq!((d.prompts, d.agent_ms, d.tokens), (2, 180_000.0, 22.0));
    assert_eq!(d.folders, BTreeSet::from(["/code/app".to_owned()]));
}

/// Agent time is Claude Code's own turn durations, two agents' side by side added up; a line goes
/// to its own local day.
#[test]
fn each_line_goes_to_its_local_day_and_agents_add_up() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("projects/p");
    write(
        &project.join("a.jsonl"),
        &[
            turn("a1", "2026-09-20T21:30:00Z", "/code/app"),
            duration("da", "2026-09-20T21:40:00Z", 600_000),
        ],
    );
    write(
        &project.join("b.jsonl"),
        &[
            turn("b1", "2026-09-20T22:30:00Z", "/code/site"),
            duration("db", "2026-09-20T22:40:00Z", 900_000),
        ],
    );
    let zone = FixedOffset::east_opt(2 * 3600).unwrap();
    let days = read_days(
        &roots(dir.path()),
        0.0,
        &zone,
        &AtomicBool::new(false),
        &mut Transcripts::default(),
    )
    .unwrap();
    // 21:30Z is 23:30 there, 22:30Z is 00:30 the next day.
    assert_eq!(days[&day("2026-09-20")].agent_ms, 600_000.0);
    assert_eq!(days[&day("2026-09-21")].agent_ms, 900_000.0);
    assert_eq!(days[&day("2026-09-21")].folders, BTreeSet::from(["/code/site".to_owned()]));
    let days = read(dir.path(), 0.0, &mut Transcripts::default());
    assert_eq!(days[&day("2026-09-20")].agent_ms, 1_500_000.0, "two agents, one day");
}

/// #677: WHEN Claude Code has deleted a day's transcripts THEN that day stays on the calendar as
/// it was. And WHEN transcripts are older than Trunkr on this device THEN those days count too:
/// the first read takes every transcript, the later ones only those written since.
#[test]
fn the_record_keeps_a_day_whose_transcripts_are_gone() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("projects/p/old.jsonl");
    write(
        &old,
        &[prompt("u0", "2025-09-01T10:00:00Z"), turn("m0", "2025-09-01T10:01:00Z", "/code/old")],
    );
    let a_year_ago = std::time::Duration::from_millis((NOW - 385.0 * DAY_MS) as u64);
    let file = fs::File::options().write(true).open(&old).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + a_year_ago).unwrap();
    drop(file);
    let recent = dir.path().join("projects/p/recent.jsonl");
    write(&recent, &[prompt("u1", "2026-09-20T10:00:00Z")]);

    let mut files = Transcripts::default();
    let mut record = Record::default();
    let today = day("2026-09-21");
    record.merge(read(dir.path(), record.since(NOW), &mut files), NOW, today);
    assert_eq!(files.read, 2, "the first read takes every transcript");
    let kept = record.days[&day("2025-09-01")].clone();
    assert_eq!((kept.prompts, kept.tokens), (1, 11.0));

    // Claude Code's cleanup, then a read a month later.
    fs::remove_file(&old).unwrap();
    fs::remove_file(&recent).unwrap();
    let later = NOW + 30.0 * DAY_MS;
    record.merge(
        read(dir.path(), record.since(later), &mut files),
        later,
        today + Duration::days(30),
    );
    assert_eq!(record.days[&day("2025-09-01")], kept);
    assert_eq!(record.days[&day("2026-09-20")].prompts, 1);

    // What was saved reads back as it was.
    let records = Records { claude: record, ..Records::default() };
    assert_eq!(Records::parse(&records.to_text()).unwrap(), records);
}

#[test]
fn a_later_read_takes_only_the_transcripts_written_since_the_last_one() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("projects/p/s.jsonl");
    write(&file, &[prompt("u1", "2026-09-20T10:00:00Z")]);
    let two_days_ago = std::time::Duration::from_millis((NOW - 2.0 * DAY_MS) as u64);
    let f = fs::File::options().write(true).open(&file).unwrap();
    f.set_modified(std::time::UNIX_EPOCH + two_days_ago).unwrap();
    drop(f);
    let record = Record { days: BTreeMap::new(), read_at: NOW - DAY_MS / 2.0 };
    let mut files = Transcripts::default();
    assert!(read(dir.path(), record.since(NOW), &mut files).is_empty());
    assert_eq!(files.read, 0);
    // A clock that ran ahead at the last read does not keep this one from looking.
    let ahead = Record { days: BTreeMap::new(), read_at: NOW + 100.0 * DAY_MS };
    assert_eq!(ahead.since(NOW), NOW - DAY_MS);
    assert_eq!(Record::default().since(NOW), 0.0);
}

#[test]
fn a_merge_takes_the_larger_value_and_drops_what_is_out_of_range() {
    let today = day("2026-09-21");
    let d = |prompts, agent_ms, tokens, folder: &str| Day {
        prompts,
        agent_ms,
        tokens,
        folders: BTreeSet::from([folder.to_owned()]),
    };
    let mut record = Record::default();
    record.merge(BTreeMap::from([(day("2026-09-20"), d(3, 10.0, 100.0, "/a"))]), 1.0, today);
    let fresh = BTreeMap::from([
        (day("2026-09-20"), d(2, 20.0, 50.0, "/b")),
        (day("2021-09-01"), d(1, 1.0, 1.0, "/old")),
        (day("2026-09-23"), d(1, 1.0, 1.0, "/future")),
        (day("2026-09-19"), Day::default()),
    ]);
    record.merge(fresh, 2.0, today);
    let mut both = d(3, 20.0, 100.0, "/a");
    both.folders.insert("/b".into());
    assert_eq!(record.days, BTreeMap::from([(day("2026-09-20"), both)]));
    assert_eq!(record.read_at, 2.0);

    let mut many = Day { prompts: 1, ..Day::default() };
    many.folders = (0..100).map(|i| format!("/tmp/{i:03}")).collect();
    record.merge(BTreeMap::from([(today, many)]), 3.0, today);
    assert_eq!(record.days[&today].folders.len(), MAX_FOLDERS);
}

#[test]
fn a_record_that_does_not_read_is_an_error_and_a_bad_day_is_left_out() {
    for bad in ["", "garbage", "[]", "{}", r#"{"days": []}"#] {
        assert!(Records::parse(bad).is_err(), "{bad}");
    }
    let text = r#"{"readAt": -5, "days": {"2026-09-20": {"prompts": 2, "agentMs": "x",
        "folders": ["/a", 3, ""]}, "20.09.2026": {"prompts": 1}, "2026-09-21": 7}}"#;
    let Records { claude: record, codex } = Records::parse(text).unwrap();
    assert_eq!(codex, Record::default(), "none is on record yet");
    let day20 = Day { prompts: 2, folders: BTreeSet::from(["/a".to_owned()]), ..Day::default() };
    assert_eq!(record, Record { days: BTreeMap::from([(day("2026-09-20"), day20)]), read_at: 0.0 });
}

/// #677: WHEN they used Claude Code on days in a row THEN the calendar shows the current streak
/// and the longest one.
#[test]
fn streaks_count_days_in_a_row_and_today_does_not_end_one() {
    let worked = Day { prompts: 1, ..Day::default() };
    let days: BTreeMap<NaiveDate, Day> = [
        "2026-09-01",
        "2026-09-02",
        "2026-09-03",
        "2026-09-04", // the longest, 4
        "2026-09-10",
        "2026-09-19",
        "2026-09-20",
    ]
    .into_iter()
    .map(|d| (day(d), worked.clone()))
    .collect();
    assert_eq!(streaks(&days, day("2026-09-21")), (2, 4), "today has no work yet");
    assert_eq!(streaks(&days, day("2026-09-20")), (2, 4));
    assert_eq!(streaks(&days, day("2026-09-22")), (0, 4), "yesterday had none");
    assert_eq!(streaks(&BTreeMap::new(), day("2026-09-22")), (0, 0));
}

/// #677: the shade is darker the more the agents worked that day.
#[test]
fn the_busiest_quarter_of_the_days_is_the_darkest() {
    let d = |agent_ms| Day { tokens: 1.0, agent_ms, ..Day::default() };
    let days = [d(1.0), d(2.0), d(3.0), d(4.0)];
    let steps = shade_steps(&days);
    let shades: Vec<u8> = days.iter().map(|day| shade(Some(day), steps)).collect();
    assert_eq!(shades, [1, 2, 3, 4]);
    assert_eq!(shade(None, steps), 0);
    assert_eq!(shade(Some(&Day::default()), steps), 0);
    assert_eq!(shade(Some(&d(0.0)), steps), 1, "worked, no agent time on record");
    let one = [d(5.0)];
    assert_eq!(shade(Some(&one[0]), shade_steps(&one)), 4, "a lone day is the busiest");
    assert_eq!(shade(Some(&d(0.0)), shade_steps(&[])), 1);
}

#[test]
fn the_weeks_end_with_todays_and_months_are_named_where_they_begin() {
    // 2026-09-21 is a Monday, 2026-09-23 a Wednesday.
    assert_eq!(first_monday(day("2026-09-23"), 1), day("2026-09-21"));
    assert_eq!(first_monday(day("2026-09-21"), 3), day("2026-09-07"));
    assert_eq!(first_monday(day("2026-09-27"), 0), day("2026-09-21"));
    let first = day("2026-08-17");
    assert_eq!(month_columns(first, 8), [(3, "Sep".to_owned()), (7, "Oct".to_owned())]);
}

/// #677: WHEN they point at a day THEN it shows that day's date, prompts, agent time, tokens and
/// the folders worked in.
#[test]
fn a_days_tooltip_says_what_was_done_and_where() {
    let folders = ["/code/app", "C:\\code\\site", "/code/zeta", "/x/app", "/code/more"];
    let d = Day {
        prompts: 14,
        agent_ms: 7_800_000.0,
        tokens: 12_345_678.0,
        folders: folders.iter().map(|f| f.to_string()).collect(),
    };
    let tip = tooltip(day("2026-09-20"), Some(&d));
    assert_eq!(
        tip,
        "Sun 20 Sep 2026\n14 prompts\n2 h 10 min agent time\n12.3M tokens\n\
         app, more, zeta +1\nClick to unfold it"
    );
    let one = Day { prompts: 1, tokens: 3.0, ..Day::default() };
    assert_eq!(
        tooltip(day("2026-09-21"), Some(&one)),
        "Mon 21 Sep 2026\n1 prompt\n3 tokens\nClick to unfold it"
    );
    assert_eq!(tooltip(day("2026-09-21"), None), "Mon 21 Sep 2026\nNo agent worked");
    let agent_times = [0.0, 29_000.0, 45.0 * 60_000.0, 3.0 * 3_600_000.0];
    let said: Vec<String> = agent_times.into_iter().map(agent_time).collect();
    assert_eq!(said, ["< 1 min", "< 1 min", "45 min", "3 h"]);
}

/// A folder that was renamed counts as the one it is now, on the days before and on that day; a
/// folder that took its old name later is another one.
#[test]
fn a_day_s_folders_follow_a_rename() {
    let (old, new) = ("/code/shop", "/code/store");
    let at = |time: &str| chrono::DateTime::parse_from_rfc3339(time).unwrap().timestamp_millis();
    let mut config = serde_json::Map::new();
    let moves = Moves::rename(old, "store", true, false);
    Past::note(&mut config, &moves, at("2026-09-21T09:00:00Z") as u64);
    let past = Past::load(&config, false);
    let worked = |folders: &[&str]| Day {
        prompts: 1,
        folders: folders.iter().map(|f| f.to_string()).collect(),
        ..Day::default()
    };
    let mut days = BTreeMap::from([
        (day("2026-09-20"), worked(&[old, new, "/code/shop/api", "/code/shop-old"])),
        (day("2026-09-21"), worked(&[old])),
        (day("2026-09-22"), worked(&[old])),
    ]);
    let zone = FixedOffset::east_opt(2 * 3600).unwrap();
    follow(&mut days, &past, &zone);
    let has = |days: &BTreeMap<_, Day>, date: &str| {
        days[&day(date)].folders.iter().cloned().collect::<Vec<String>>()
    };
    assert_eq!(has(&days, "2026-09-20"), ["/code/shop-old", "/code/store", "/code/store/api"]);
    assert_eq!(has(&days, "2026-09-21"), [new]);
    assert_eq!(has(&days, "2026-09-22"), [old]);
    let once = days.clone();
    follow(&mut days, &past, &zone);
    assert_eq!(days, once);
}

/// WHEN Codex worked on a day too THEN the day counts both: what each of them did is kept for itself,
/// so that a later read of one takes nothing from the other.
#[test]
fn codex_counts_beside_claude_code() {
    let dir = tempfile::tempdir().unwrap();
    let id = "11111111-2222-4333-8444-555555555555";
    let row = |at: &str, kind: &str, payload: Value| {
        json!({"timestamp": format!("2026-09-20T{at}Z"), "type": kind, "payload": payload})
            .to_string()
    };
    let event = |at: &str, payload: Value| row(at, "event_msg", payload);
    let meta = json!({"id": id, "cwd": "/code/api", "source": "cli"});
    let used = json!({"type": "token_count", "info": {"total_token_usage": {"total_tokens": 70}}});
    let home = codex_homes(dir.path().join(".codex"), &dir.path().join("trunkr"));
    let rollout = format!("sessions/2026/09/20/rollout-2026-09-20T09-59-00-{id}.jsonl");
    let rows = [
        row("09:59:00", "session_meta", meta),
        event("10:00:00", json!({"type": "task_started"})),
        event("10:00:00", json!({"type": "user_message", "message": "Sort the orders"})),
        event("10:01:00", used),
        event("10:02:00", json!({"type": "task_complete"})),
        String::new(),
    ];
    write(&home[0].folder.join(rollout), &rows);
    let never = AtomicBool::new(false);
    let read = |since| codex_days(&home, since, &Utc, &never).unwrap();
    let folders = BTreeSet::from(["/code/api".to_owned()]);
    let codex = Day { prompts: 1, agent_ms: 120_000.0, tokens: 70.0, folders };
    let date = day("2026-09-20");
    assert_eq!(read(0.0), BTreeMap::from([(date, codex.clone())]));
    assert_eq!(read(f64::MAX), BTreeMap::new());

    let mut records = Records::default();
    let claude = Day { prompts: 5, agent_ms: 1.0, tokens: 3.0, folders: ["/a".to_owned()].into() };
    records.claude.merge(BTreeMap::from([(date, claude)]), NOW, day("2026-09-21"));
    records.codex.merge(read(0.0), NOW, day("2026-09-21"));
    records.codex.merge(read(0.0), NOW, day("2026-09-21"));
    let both = &records.days()[&date];
    assert_eq!((both.prompts, both.agent_ms, both.tokens), (6, 120_001.0, 73.0));
    assert_eq!(both.folders.len(), 2);
    assert_eq!(Records::parse(&records.to_text()).unwrap(), records);
}
