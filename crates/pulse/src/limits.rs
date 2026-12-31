//! The proof that an agent met a limit of its plan. What a pane says is a hint at most: its status
//! is a line any program in it can print, and so is what stands on the screen, which is never read
//! for this. The proof is what the agent wrote in its own record of the conversation, about this
//! very turn: Claude Code's here, Codex's in [`crate::codex::turn_end`]. OpenCode keeps none, so its
//! plugin's word has to do; it tells only of providers that give a reason.
//!
//! A refusal that passes ("too many requests") is no limit, and neither is what only a subagent
//! met: its main agent goes on, or meets it itself.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use chrono::{Datelike, Duration, NaiveDate, NaiveTime, TimeZone};
use serde_json::Value;

use crate::accounts::last_usage;
use crate::context::find_transcript;
use crate::usage::{date_parse, utc_of_local};
use crate::{Agent, PulseInfo, clamp_field, is_session_id};

/// An agent met its plan's limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub agent: Agent,
    pub sid: String,
    /// Names this hit for good: `claude:<row>`, `codex:<conversation>:<time>`.
    pub event: String,
    /// Which limit: `five_hour`, `seven_day_opus`, ….
    pub meter: Option<String>,
    /// OpenCode's: who refused.
    pub provider: Option<String>,
    /// When it resets (ms); `None`: nobody says.
    pub until: Option<u64>,
}

/// How much of a record's end is read: the rows looked for are its last ones.
const TAIL: u64 = 256 * 1024;
/// The longest text of a row that is looked at.
const TEXT_MOST: usize = 400;
/// A try OpenCode makes again sooner than this is its own pause between two, no limit's reset.
const PAUSE: u64 = 60_000;

/// The last [`TAIL`] bytes of `file`.
pub(crate) fn end_of(file: &Path) -> Option<Vec<u8>> {
    let mut file = File::open(file).ok()?;
    let from = file.metadata().ok()?.len().saturating_sub(TAIL);
    let mut text = Vec::new();
    file.seek(SeekFrom::Start(from)).ok()?;
    file.take(TAIL).read_to_end(&mut text).ok()?;
    Some(text)
}

/// The rows in `text` that hold `word`, the last one first. One that was cut off is none.
pub(crate) fn rows<'a>(text: &'a [u8], word: &'a str) -> impl Iterator<Item = Value> + 'a {
    let word = word.as_bytes();
    let has = move |row: &&[u8]| row.windows(word.len()).any(|part| part == word);
    text.rsplit(|&b| b == b'\n').filter(has).filter_map(|row| serde_json::from_slice(row).ok())
}

/// When a row was written (ms).
pub(crate) fn time_of(row: &Value) -> Option<f64> {
    date_parse(row["timestamp"].as_str()?, &chrono::Utc)
}

/// Whether the last word on "too many requests" in Claude Code's conversation `sid`, in the
/// account's folder `root`, is that the plan is used up, and was written after `since` (ms). Reads
/// the disk.
pub fn claude_hit(root: &Path, sid: &str, since: f64) -> Option<Hit> {
    if !is_session_id(sid) {
        return None;
    }
    let text = end_of(&find_transcript(&[root.to_path_buf()], sid)?)?;
    let row = rows(&text, "\"rate_limit\"").find(|row| {
        row["type"] == "assistant"
            && row["isApiErrorMessage"] == true
            && row["error"] == "rate_limit"
            && row["isSidechain"] != true
    })?;
    let at = time_of(&row).filter(|at| *at >= since)?;
    let said = text_of(&row);
    let named = limit_named(&said);
    let proven = row["apiError"] == "usage_limit_reached" || named.is_some();
    if !proven || row["apiErrorIsTransient"] == true {
        return None;
    }
    let quota = &row["quotaLimits"];
    let is_key = |key: &&str| {
        (1..=40).contains(&key.len())
            && key.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
    };
    let meter = quota["rateLimitType"].as_str().filter(is_key).map(str::to_owned);
    let meter = meter.or_else(|| meter_of(named?).map(str::to_owned));
    // The row says it to the second since 2.1; before, only the words did, and to the minute.
    let ahead = |time: &f64| *time > at;
    let said_at = quota["resetsAt"].as_f64().map(|secs| secs * 1000.0);
    let read = || {
        let usage = last_usage(root)?;
        let limit = usage.limits.into_iter().find(|l| Some(&l.key) == meter.as_ref())?;
        date_parse(&limit.resets_at?, &chrono::Local).filter(ahead)
    };
    let until = match said_at {
        // Refused past its own reset, as where the clocks differ: it is over any moment, and nobody
        // says when. The words name the same time, which would be the next day's.
        Some(until) => Some(until).filter(ahead),
        None => read().or_else(|| reset_from_text(&said, at, &chrono::Local)),
    };
    let row_id = row["uuid"].as_str().filter(|id| is_session_id(id));
    Some(Hit {
        agent: Agent::Claude,
        sid: sid.to_owned(),
        event: format!("claude:{}", row_id.map_or_else(|| format!("{sid}:{at}"), str::to_owned)),
        meter,
        provider: None,
        until: until.map(|until| until as u64),
    })
}

/// The limit Claude Code's conversation `sid` stands at: nobody said a word in it since. For one that
/// nobody saw stop, as [`claude_hit`].
pub fn claude_rests_at(root: &Path, sid: &str, since: f64) -> Option<Hit> {
    let hit = claude_hit(root, sid, since)?;
    let text = end_of(&find_transcript(&[root.to_path_buf()], sid)?)?;
    let last = rows(&text, "\"type\"").find(|row| {
        matches!(row["type"].as_str(), Some("user" | "assistant"))
            && row["isSidechain"] != true
            && row["isMeta"] != true
    })?;
    (last["isApiErrorMessage"] == true && last["error"] == "rate_limit").then_some(hit)
}

fn text_of(row: &Value) -> String {
    let content = &row["message"]["content"];
    let parts = content.as_array().into_iter().flatten();
    let text = parts.map(|part| &part["text"]).find(|text| text.is_string());
    clamp_field(text.unwrap_or(content), TEXT_MOST)
}

/// The limit a message of Claude Code's names, "" for none in particular: "You've hit your weekly
/// limit \u{b7} …". `None`: it is no such message.
fn limit_named(said: &str) -> Option<&str> {
    if said.starts_with("Claude AI usage limit reached") {
        return Some("");
    }
    let said =
        said.strip_prefix("You\u{2019}ve hit your ").or(said.strip_prefix("You've hit your "));
    let sentence = said?.split('\u{b7}').next()?;
    Some(sentence[..sentence.find("limit")?].trim())
}

fn meter_of(named: &str) -> Option<&'static str> {
    match named.to_ascii_lowercase().as_str() {
        "session" | "5-hour" => Some("five_hour"),
        "weekly" => Some("seven_day"),
        "opus" => Some("seven_day_opus"),
        "sonnet" => Some("seven_day_sonnet"),
        _ => None,
    }
}

/// The time a limit resets as Claude Code writes it, in the user's `zone`, for words written `at`
/// (ms): "resets 3:30pm", "resets Nov 20, 3pm", "resets Feb 3, 2027 at 3pm", or seconds after a
/// `|`. Without a day it is the next such time, without a year the next such day.
pub fn reset_from_text<Tz: TimeZone>(text: &str, at: f64, zone: &Tz) -> Option<f64> {
    if let Some((_, secs)) = text.split_once("limit reached|") {
        let digits: String = secs.chars().take_while(char::is_ascii_digit).collect();
        return digits.parse::<f64>().ok().map(|secs| secs * 1000.0).filter(|time| *time > at);
    }
    let (_, words) = text.split_once("resets ")?;
    let words = words.split(['(', '\u{b7}']).next()?.replace(',', " ").to_ascii_lowercase();
    let mut words = words.split_whitespace().filter(|word| *word != "at").peekable();
    let mut date = None;
    if let Some(month) = words.next_if(|word| word.starts_with(|c: char| c.is_ascii_alphabetic())) {
        const MONTHS: &str = "janfebmaraprmayjunjulaugsepoctnovdec";
        let month = MONTHS.find(month.get(..3)?).filter(|i| i % 3 == 0)? as u32 / 3 + 1;
        let day: u32 = words.next()?.parse().ok()?;
        let year = words.next_if(|word| word.len() == 4 && word.parse::<i32>().is_ok());
        date = Some((month, day, year.and_then(|year| year.parse::<i32>().ok())));
    }
    let time = clock(words.next()?, words.next())?;
    let written = zone.timestamp_millis_opt(at as i64).single()?.date_naive();
    let ms = |day: NaiveDate| utc_of_local(zone, day.and_time(time)).map(|ms| ms as f64);
    let next = |first: Option<NaiveDate>, then: Option<NaiveDate>| {
        let mut days = [first, then].into_iter().flatten().filter_map(ms);
        days.find(|time| *time > at)
    };
    match date {
        None => next(Some(written), written.checked_add_signed(Duration::days(1))),
        Some((month, day, Some(year))) => next(NaiveDate::from_ymd_opt(year, month, day), None),
        Some((month, day, None)) => {
            let day_in = |year: i32| NaiveDate::from_ymd_opt(year, month, day);
            next(day_in(written.year()), day_in(written.year() + 1))
        }
    }
}

/// "3pm", "3:30 pm", "15:00".
fn clock(word: &str, after: Option<&str>) -> Option<NaiveTime> {
    let half = |half: &str| match half {
        "am" => Some(0),
        "pm" => Some(12),
        _ => None,
    };
    let digits = word.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let half = half(&word[digits.len()..]).or_else(|| half(after?));
    let (hour, minute) = digits.split_once(':').unwrap_or((digits, "0"));
    let (hour, minute): (u32, u32) = (hour.parse().ok()?, minute.parse().ok()?);
    let hour = match half {
        Some(half) => (1..=12).contains(&hour).then_some(hour % 12 + half)?,
        None => digits.contains(':').then_some(hour)?,
    };
    NaiveTime::from_hms_opt(hour, minute, 0)
}

/// The limit OpenCode's plugin tells of in `info`, at `now` (ms).
pub fn opencode_hit(info: &PulseInfo, now: u64) -> Option<Hit> {
    let sid = info.sid.clone().filter(|_| info.limit && info.agent == Agent::OpenCode)?;
    Some(Hit {
        agent: Agent::OpenCode,
        event: format!("opencode:{sid}:{}", info.until.unwrap_or(now)),
        sid,
        meter: None,
        provider: info.provider.clone(),
        until: info.until.filter(|until| *until > now + PAUSE),
    })
}

#[cfg(test)]
mod tests;
