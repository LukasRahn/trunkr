use super::*;
use chrono::{DateTime, FixedOffset, LocalResult, NaiveDateTime, Offset, Utc};
use serde_json::json;
use std::fs;
use std::path::PathBuf;

const SID: &str = "11111111-2222-4333-8444-555555555555";
const ROW: &str = "aaaaaaaa-2222-4333-8444-555555555555";
/// 2026-12-25T12:00:00Z.
const AT: f64 = 1_798_200_000_000.0;
const WEEKLY: &str =
    "You\u{2019}ve hit your weekly limit \u{b7} resets Dec 28, 1:42pm (Europe/Berlin)";

/// A row as Claude Code 2.1.358 writes it when the API says the plan is used up.
fn row(text: &str) -> Value {
    json!({
        "type": "assistant", "isSidechain": false, "uuid": ROW,
        "timestamp": "2026-12-25T12:00:00.000Z",
        "message": {"model": "<synthetic>", "content": [{"type": "text", "text": text}]},
        "apiError": "usage_limit_reached", "error": "rate_limit",
        "isApiErrorMessage": true, "apiErrorStatus": 429,
        "quotaLimits": {"status": "rejected", "resetsAt": 1_798_462_920,
            "rateLimitType": "seven_day"}
    })
}

/// An older Claude Code's: only the words say it.
fn worded(text: &str) -> Value {
    let mut row = row(text);
    row.as_object_mut().unwrap().retain(|key, _| key != "apiError" && key != "quotaLimits");
    row
}

struct Profile(tempfile::TempDir);

impl Profile {
    /// A profile whose conversation ends with `rows`.
    fn with(rows: &[Value]) -> Profile {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects").join("C--shop");
        fs::create_dir_all(&project).unwrap();
        let user = json!({"type": "user", "timestamp": "2026-12-25T11:59:58.000Z",
            "message": {"content": "why does \"rate_limit\" say You've hit your weekly limit"}});
        let rows: Vec<String> =
            std::iter::once(&user).chain(rows).map(|row| format!("{row}\n")).collect();
        fs::write(project.join(format!("{SID}.jsonl")), rows.concat()).unwrap();
        Profile(dir)
    }

    fn root(&self) -> PathBuf {
        self.0.path().to_path_buf()
    }

    fn hit(&self) -> Option<Hit> {
        claude_hit(&self.root(), SID, AT - 60_000.0)
    }
}

#[test]
fn claude_codes_own_row_proves_a_limit() {
    let hit = Profile::with(&[row(WEEKLY)]).hit().unwrap();
    assert_eq!((hit.agent, hit.sid.as_str()), (Agent::Claude, SID));
    assert_eq!(hit.event, format!("claude:{ROW}"));
    assert_eq!(hit.meter.as_deref(), Some("seven_day"));
    assert_eq!(hit.until, Some(1_798_462_920_000));

    // An older one says it in words, with either apostrophe.
    let meter = |text: &str| Profile::with(&[worded(text)]).hit().map(|hit| hit.meter);
    let named = |key: &str| Some(Some(key.to_owned()));
    assert_eq!(meter("You've hit your session limit \u{b7} resets 3pm"), named("five_hour"));
    assert_eq!(meter("You\u{2019}ve hit your 5-hour limit \u{b7} resets 3pm"), named("five_hour"));
    assert_eq!(meter("You've hit your weekly limit"), named("seven_day"));
    assert_eq!(meter("You've hit your Opus limit"), named("seven_day_opus"));
    assert_eq!(meter("You've hit your Sonnet limit"), named("seven_day_sonnet"));
    assert_eq!(meter("You've hit your limit \u{b7} resets 3pm"), Some(None));
    let old = Profile::with(&[worded("Claude AI usage limit reached|1798210000")]).hit().unwrap();
    assert_eq!((old.meter, old.until), (None, Some(1_798_210_000_000)));
}

/// WHEN the row is from a moment after the reset it names, as where the clocks differ, THEN nobody
/// knows when there is room again: its words are not read as the same time of the next day.
#[test]
fn a_reset_that_just_passed_is_not_the_next_days() {
    let said = date_parse("2026-12-25T11:59:57Z", &Utc).unwrap();
    let words = DateTime::from_timestamp_millis(said as i64).unwrap();
    let words = words.with_timezone(&chrono::Local).format("%H:%M");
    let mut late = row(&format!("You've hit your session limit \u{b7} resets {words}"));
    late["quotaLimits"]["resetsAt"] = json!(said / 1000.0);
    let hit = Profile::with(&[late]).hit().unwrap();
    assert_eq!((hit.meter.as_deref(), hit.until), (Some("seven_day"), None));
}

#[test]
fn what_is_no_limit_of_this_turn_is_no_hit() {
    let with = |change: &dyn Fn(&mut Value)| {
        let mut row = row(WEEKLY);
        change(&mut row);
        Profile::with(&[row]).hit()
    };
    assert!(with(&|_| ()).is_some());
    let passing = "API Error: Server is temporarily limiting requests (not your usage limit)";
    // A refusal that passes, as measured: the same name, no limit.
    let refused = |row: &mut Value| {
        *row = worded(passing);
        row["apiErrorIsTransient"] = json!(true);
    };
    assert_eq!(with(&refused), None);
    assert_eq!(with(&|row| row["isSidechain"] = json!(true)), None, "a subagent's");
    assert_eq!(with(&|row| row["isApiErrorMessage"] = json!(false)), None, "the model's words");
    assert_eq!(with(&|row| row["error"] = json!("server_error")), None);
    assert_eq!(with(&|row| row["timestamp"] = json!("2026-12-25T11:58:00Z")), None, "before");
    assert_eq!(with(&|row| row["type"] = json!("user")), None);
    // The last word counts: a refusal that passes after an older limit.
    let mut passed = worded(passing);
    passed["timestamp"] = json!("2026-12-25T12:00:01Z");
    assert_eq!(Profile::with(&[row(WEEKLY), passed]).hit(), None);

    let profile = Profile::with(&[row(WEEKLY)]);
    assert_eq!(claude_hit(&profile.root(), "../C--shop/x", 0.0), None);
    assert_eq!(claude_hit(&profile.root(), "another", 0.0), None);
}

/// WHEN the user or the agent said something after the limit THEN the conversation stands at it no
/// more; what is no word of theirs changes nothing.
#[test]
fn a_conversation_stands_at_the_limit_until_somebody_speaks() {
    let rests = |after: Value| {
        let profile = Profile::with(&[row(WEEKLY), after]);
        claude_rests_at(&profile.root(), SID, AT - 60_000.0).is_some()
    };
    assert!(rests(json!({"type": "last-prompt", "lastPrompt": "Go on"})));
    assert!(rests(json!({"type": "user", "isMeta": true, "message": {"content": "a caveat"}})));
    assert!(rests(json!({"type": "assistant", "isSidechain": true, "message": {}})));
    assert!(!rests(json!({"type": "user", "message": {"content": "Go on"}})));
    assert!(!rests(json!({"type": "assistant", "message": {"content": "Done"}})));
}

#[test]
fn without_a_time_in_the_row_the_accounts_last_reading_has_it() {
    let profile =
        Profile::with(&[worded("You've hit your weekly limit \u{b7} resets Dec 30, 3pm")]);
    let words = profile.hit().unwrap().until;
    assert_eq!(words, reset_from_text("resets Dec 30, 3pm", AT, &chrono::Local).map(|t| t as u64));
    let cache = |resets_at: &str| {
        let dir = profile.root().join(trunkr_core::names::PULSE_DIR);
        fs::create_dir_all(&dir).unwrap();
        let cache = json!({"at": AT, "lim": [{"k": "seven_day", "u": 100, "r": resets_at}]});
        fs::write(dir.join("usage-cache.json"), cache.to_string()).unwrap();
        profile.hit().unwrap().until
    };
    let reading = date_parse("2026-12-28T12:42:00Z", &Utc).map(|time| time as u64);
    assert_eq!(cache("2026-12-28T12:42:00Z"), reading);
    assert_eq!(cache("2026-12-24T12:42:00Z"), words, "a reading from before the last reset");
}

/// Central Europe in 2026, as far as these tests need it: summer time from March 29th, 02:00, to
/// October 25th, 03:00.
#[derive(Clone, Copy, Debug)]
struct Berlin;

impl TimeZone for Berlin {
    type Offset = FixedOffset;

    fn from_offset(_: &FixedOffset) -> Berlin {
        Berlin
    }

    fn offset_from_local_date(&self, day: &NaiveDate) -> LocalResult<FixedOffset> {
        self.offset_from_local_datetime(&day.and_hms_opt(12, 0, 0).unwrap())
    }

    fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<FixedOffset> {
        let fits = |hours: i32| {
            let offset = FixedOffset::east_opt(hours * 3600).unwrap();
            let utc = *local - Duration::hours(i64::from(hours));
            (self.offset_from_utc_datetime(&utc) == offset).then_some(offset)
        };
        match (fits(2), fits(1)) {
            (Some(a), Some(b)) => LocalResult::Ambiguous(a, b),
            (Some(one), None) | (None, Some(one)) => LocalResult::Single(one),
            (None, None) => LocalResult::None,
        }
    }

    fn offset_from_utc_date(&self, day: &NaiveDate) -> FixedOffset {
        self.offset_from_utc_datetime(&day.and_hms_opt(12, 0, 0).unwrap())
    }

    fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
        let at = |m, d| NaiveDate::from_ymd_opt(2026, m, d).unwrap().and_hms_opt(1, 0, 0).unwrap();
        let summer = (at(3, 29)..at(10, 25)).contains(utc);
        FixedOffset::east_opt(if summer { 2 } else { 1 } * 3600).unwrap().fix()
    }
}

#[test]
fn a_reset_in_words_is_the_next_such_time() {
    let ms = |text: &str| text.parse::<DateTime<Utc>>().unwrap().timestamp_millis() as f64;
    let reset = |text: &str, at: &str| {
        let ms = reset_from_text(text, ms(at), &Berlin)? as i64;
        Some(DateTime::from_timestamp_millis(ms).unwrap().format("%Y-%m-%dT%H:%MZ").to_string())
    };
    let is = |text: &str, at: &str, then: &str| {
        assert_eq!(reset(text, at).as_deref(), Some(then), "{text} at {at}");
    };
    is("resets 3:42pm (Europe/Berlin)", "2026-12-25T12:00:00Z", "2026-12-25T14:42Z");
    is("limit \u{b7} resets 3pm (Europe/Berlin)", "2026-06-10T12:00:00Z", "2026-06-10T13:00Z");
    is("resets at 15:30", "2026-06-10T12:00:00Z", "2026-06-10T13:30Z");
    // Across midnight, a month's end, a year's.
    is("resets 2am", "2026-06-30T21:00:00Z", "2026-07-01T00:00Z");
    is("resets 12am", "2026-12-31T20:00:00Z", "2026-12-31T23:00Z");
    is("resets 12:30 pm", "2026-06-10T12:00:00Z", "2026-06-11T10:30Z");
    is("resets Nov 20, 3pm", "2026-11-18T12:00:00Z", "2026-11-20T14:00Z");
    is("resets Nov 20 at 3pm", "2026-11-18T12:00:00Z", "2026-11-20T14:00Z");
    is("resets January 2, 3pm", "2026-12-30T12:00:00Z", "2027-01-02T14:00Z");
    is("resets Feb 3, 2027, 1:42pm (Europe/Berlin)", "2026-12-25T12:00:00Z", "2027-02-03T12:42Z");
    // The night summer time begins: one hour less, and 02:30 there never comes.
    is("resets 9am", "2026-03-28T20:00:00Z", "2026-03-29T07:00Z");
    is("resets 2:30am", "2026-03-28T20:00:00Z", "2026-03-29T01:30Z");
    is("resets 9am", "2026-10-24T20:00:00Z", "2026-10-25T08:00Z");
    for none in ["", "resets", "resets soon", "resets 25pm", "resets 15", "resets Foo 3, 3pm"] {
        assert_eq!(reset(none, "2026-12-25T12:00:00Z"), None, "{none}");
    }
    assert_eq!(reset("resets Feb 30, 2027, 3pm", "2026-12-25T12:00:00Z"), None);
    assert_eq!(reset("Claude AI usage limit reached|1", "2026-12-25T12:00:00Z"), None);
}

#[test]
fn opencode_says_itself_what_it_met() {
    let now = 1_790_000_000_000;
    let info = PulseInfo {
        agent: Agent::OpenCode,
        limit: true,
        sid: Some("ses_1".into()),
        until: Some(now + 7_200_000),
        provider: Some("opencode".into()),
        ..PulseInfo::default()
    };
    let hit = opencode_hit(&info, now).unwrap();
    assert_eq!((hit.until, hit.provider.as_deref()), (Some(now + 7_200_000), Some("opencode")));
    assert_eq!(hit.event, format!("opencode:ses_1:{}", now + 7_200_000));
    let soon = PulseInfo { until: Some(now + 4000), ..info.clone() };
    assert_eq!(opencode_hit(&soon, now).unwrap().until, None, "its own pause between two tries");
    for no in [
        PulseInfo { limit: false, ..info.clone() },
        PulseInfo { sid: None, ..info.clone() },
        PulseInfo { agent: Agent::Program, ..info },
    ] {
        assert_eq!(opencode_hit(&no, now), None);
    }
}
