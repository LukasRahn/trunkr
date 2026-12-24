//! Claude Code's token use, read from its own transcripts (Electron's `main/claude-usage-store.ts`
//! and `shared/claude-usage.ts` at 1d9af70f). For now the one number the Discord status shows with
//! "Show tokens" (#26): every token of the last 30 days, cache included (Electron's Usage page's
//! "Last 30 days"), and the plan readings' age ([`plan`]). Read only: nothing here writes or goes
//! over the network.
//!
//! The line format is Claude Code's, not ours, so every reading is fail-soft: a line that does not
//! fit is skipped, and a format change means "no data", never a wrong number.
//! - Claude Code copies a session's whole history into the file of its continuation: a turn
//!   (`message.id`, else `requestId`) counts once across every file of every profile. Which file
//!   keeps it is decided oldest file first, as in Electron; for the total the copies are the same.
//! - A session's subagents write `<session>/subagents/*.jsonl` beside its file, about a third of
//!   all tokens.
//! - A line's tokens go to its own local calendar day, and a day counts when its midnight is at
//!   most 30 days back (Electron's month period). A line without a timestamp is in no day.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::SystemTime;

use chrono::{
    DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, Offset, TimeZone,
};
use manifold_config::format::parse;
use manifold_config::paths::is_safe_id;
use serde_json::Value;

use crate::notes::has_suffix_ci;

pub mod days;
pub mod plan;

pub const DAY_MS: f64 = 86_400_000.0;

/// Tested before `JSON.parse`: most lines carry no usage, and a substring test is far cheaper.
const USAGE_HINT: &str = "\"usage\"";
const COST_HINT: &str = "\"cost-state\"";
/// A turn's duration (`{"type":"system","subtype":"turn_duration","durationMs":…}`).
const DURATION_HINT: &str = "\"turn_duration\"";
/// A user line; a tool result's carries `"tool_use_id"` and is never a prompt.
const PROMPT_HINT: &str = "\"user\"";
const TOOL_RESULT_HINT: &str = "\"tool_use_id\"";

/// Sorts a transcript without any timestamp behind every dated one (`Number.MAX_SAFE_INTEGER`).
const UNDATED: f64 = 9_007_199_254_740_991.0;

/// A turn's token counts, as JavaScript numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tokens {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

impl Tokens {
    fn add(self, b: Tokens) -> Tokens {
        Tokens {
            input: self.input + b.input,
            output: self.output + b.output,
            cache_read: self.cache_read + b.cache_read,
            cache_write: self.cache_write + b.cache_write,
        }
    }

    /// Every token, cache included (`allTokens`): cache reads are most of what an agent run uses
    /// and what counts against a plan.
    pub fn all(self) -> f64 {
        self.input + self.output + self.cache_read + self.cache_write
    }
}

/// One assistant turn of a `message.usage` line.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    /// `message.id`, else `requestId`: what a copy shares with its original.
    pub id: String,
    /// The model as the line names it, `<synthetic>` included; `?` when it names none.
    pub model: String,
    /// ms since the epoch of `timestamp`; 0 when there is none.
    pub at: f64,
    pub tokens: Tokens,
    /// The folder the session ran in (`cwd`), when the line names one.
    pub cwd: Option<String>,
}

/// One model's half of a `cost-state` line.
#[derive(Clone, Debug, PartialEq)]
pub struct CostModel {
    /// The raw key, perhaps decorated (`claude-opus-5[1m]`).
    pub model: String,
    pub tokens: Tokens,
    pub cost_usd: f64,
}

/// A `cost-state` line (`CostState`): Claude Code's own sum of a session's cost. This app never
/// computes a cost itself.
#[derive(Clone, Debug, PartialEq)]
pub struct CostState {
    pub session_id: String,
    pub total_cost_usd: f64,
    pub models: Vec<CostModel>,
    pub has_unknown_model_cost: bool,
}

/// A number as Electron's `num` takes one: a finite number, else 0.
fn num(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).filter(|n| n.is_finite()).unwrap_or(0.0)
}

/// A `message.usage` line (`parseUsageLine`), or `None`. `zone` reads a timestamp without offset.
pub fn parse_usage_line<Tz: TimeZone>(line: &str, zone: &Tz) -> Option<Record> {
    let o = parse(line).ok()?;
    let message = o.get("message");
    // `typeof u === 'object'`: an array counts, and has no token fields.
    let usage = message.and_then(|m| m.get("usage")).filter(|u| u.is_object() || u.is_array())?;
    // A string `message.id` is taken even when empty, and then refused.
    let id = match (message.and_then(|m| m.get("id")), o.get("requestId")) {
        (Some(Value::String(id)), _) | (_, Some(Value::String(id))) => id.clone(),
        _ => return None,
    };
    if id.is_empty() {
        return None;
    }
    let at = match o.get("timestamp") {
        Some(Value::String(t)) => date_parse(t, zone).unwrap_or(0.0),
        _ => 0.0,
    };
    let tokens = Tokens {
        input: num(usage.get("input_tokens")),
        output: num(usage.get("output_tokens")),
        cache_read: num(usage.get("cache_read_input_tokens")),
        cache_write: num(usage.get("cache_creation_input_tokens")),
    };
    let model = message.and_then(|m| m.get("model")).and_then(Value::as_str).unwrap_or("?");
    let cwd = o.get("cwd").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_owned);
    Some(Record { id, model: model.to_owned(), at, tokens, cwd })
}

/// A `cost-state` line (`parseCostStateLine`), or `None`. A HOLLOW one (no model rows and a total
/// of 0, a session begun and left at once) is no data, never "it cost nothing": counted, it would
/// put an invented $0.00 beside millions of tokens. A 0 with model rows stays real.
pub fn parse_cost_state_line(line: &str) -> Option<CostState> {
    let o = parse(line).ok()?;
    if o.get("type").and_then(Value::as_str) != Some("cost-state") {
        return None;
    }
    // `Object.keys(modelUsage)`: an array's keys are its indices.
    let entries: Vec<(String, &Value)> = match o.get("modelUsage") {
        Some(Value::Object(m)) => m.iter().map(|(k, v)| (k.clone(), v)).collect(),
        Some(Value::Array(a)) => a.iter().enumerate().map(|(i, v)| (i.to_string(), v)).collect(),
        _ => Vec::new(),
    };
    let models: Vec<CostModel> = entries
        .into_iter()
        .map(|(model, m)| CostModel {
            tokens: Tokens {
                input: num(m.get("inputTokens")),
                output: num(m.get("outputTokens")),
                cache_read: num(m.get("cacheReadInputTokens")),
                cache_write: num(m.get("cacheCreationInputTokens")),
            },
            cost_usd: num(m.get("costUSD")),
            model,
        })
        .collect();
    let total = num(o.get("totalCostUSD"));
    if models.is_empty() && total == 0.0 {
        return None;
    }
    Some(CostState {
        session_id: o.get("sessionId").and_then(Value::as_str).unwrap_or_default().to_owned(),
        total_cost_usd: total,
        models,
        has_unknown_model_cost: o.get("hasUnknownModelCost") == Some(&Value::Bool(true)),
    })
}

/// `Date.parse` for the forms of ECMAScript's date-time string format (`2026-09-07T11:54:12.345Z`,
/// with or without seconds and fraction, an offset, or a date alone), as V8 reads them: a date
/// alone is UTC, a date and time without an offset is local time, `T` (or a space) and `Z` in
/// either case, an offset with or without its colon, a fraction of any length taken to the
/// millisecond, a day past the month's end running on into the next month.
// shortcut: V8 also reads legacy forms (`Sep 20 2026`, `2026/09/20`); they are `None` here.
// Claude Code writes `toISOString()`.
pub fn date_parse<Tz: TimeZone>(text: &str, zone: &Tz) -> Option<f64> {
    let b = text.as_bytes();
    let mut i = 0;
    let digits = |i: &mut usize, n: usize| -> Option<i64> {
        let s = b.get(*i..*i + n)?;
        if !s.iter().all(u8::is_ascii_digit) {
            return None;
        }
        *i += n;
        Some(s.iter().fold(0, |v, d| v * 10 + i64::from(d - b'0')))
    };
    let year = match b.first()? {
        sign @ (b'+' | b'-') => {
            i += 1;
            let y = digits(&mut i, 6)?;
            if *sign == b'-' {
                if y == 0 {
                    return None;
                }
                -y
            } else {
                y
            }
        }
        _ => digits(&mut i, 4)?,
    };
    let (mut month, mut day) = (1, 1);
    if b.get(i) == Some(&b'-') {
        i += 1;
        month = digits(&mut i, 2)?;
        if b.get(i) == Some(&b'-') {
            i += 1;
            day = digits(&mut i, 2)?;
        }
    }
    let (mut hour, mut minute, mut second, mut milli) = (0, 0, 0, 0);
    let mut timed = false;
    if matches!(b.get(i), Some(b'T' | b't' | b' ')) {
        i += 1;
        timed = true;
        hour = digits(&mut i, 2)?;
        if b.get(i) != Some(&b':') {
            return None;
        }
        i += 1;
        minute = digits(&mut i, 2)?;
        if b.get(i) == Some(&b':') {
            i += 1;
            second = digits(&mut i, 2)?;
            if b.get(i) == Some(&b'.') {
                i += 1;
                let start = i;
                while b.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                if i == start {
                    return None;
                }
                let frac = &b[start..(start + 3).min(i)];
                let ms = frac.iter().fold(0, |v, d| v * 10 + i64::from(d - b'0'));
                milli = ms * 10_i64.pow(3 - frac.len() as u32);
            }
        }
    }
    let offset_min = match b.get(i) {
        None => None,
        Some(b'Z' | b'z') if timed => {
            i += 1;
            Some(0)
        }
        Some(sign @ (b'+' | b'-')) if timed => {
            let sign = if *sign == b'-' { -1 } else { 1 };
            i += 1;
            let h = digits(&mut i, 2)?;
            if b.get(i) == Some(&b':') {
                i += 1;
            }
            let m = digits(&mut i, 2)?;
            if h > 23 || m > 59 {
                return None;
            }
            Some(sign * (h * 60 + m))
        }
        Some(_) => return None,
    };
    if i != b.len() {
        return None;
    }
    let valid_time = hour < 24 && minute < 60 && second < 60
        || hour == 24 && minute == 0 && second == 0 && milli == 0;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !valid_time {
        return None;
    }
    // Days past the month's end run on into the next, as V8's MakeDay counts them.
    let first = NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month as u32, 1)?;
    let date = first.checked_add_signed(Duration::days(day - 1))?;
    // Checked: a planted line at the calendar's end must not panic.
    let local = date
        .and_hms_opt(0, 0, 0)?
        .checked_add_signed(Duration::hours(hour))?
        .checked_add_signed(Duration::minutes(minute))?
        .checked_add_signed(Duration::seconds(second))?
        .checked_add_signed(Duration::milliseconds(milli))?;
    let ms = match offset_min {
        Some(off) => local.and_utc().timestamp_millis() - off * 60_000,
        // A date alone is UTC, a date and time is the user's local time.
        None if !timed => local.and_utc().timestamp_millis(),
        None => utc_of_local(zone, local)?,
    };
    // `new Date`'s range: ±100,000,000 days from the epoch.
    (ms.unsigned_abs() <= 8_640_000_000_000_000).then_some(ms as f64)
}

/// A local wall-clock time as a UTC moment, as JavaScript resolves one: in an overlap the earlier
/// moment, in a gap the offset from before the gap (so the time lands after it).
fn utc_of_local<Tz: TimeZone>(zone: &Tz, local: NaiveDateTime) -> Option<i64> {
    match zone.from_local_datetime(&local) {
        LocalResult::Single(t) => Some(t.timestamp_millis()),
        LocalResult::Ambiguous(a, b) => Some(a.timestamp_millis().min(b.timestamp_millis())),
        LocalResult::None => {
            let before =
                zone.offset_from_utc_datetime(&local.checked_sub_signed(Duration::days(1))?);
            let shift = Duration::seconds(i64::from(before.fix().local_minus_utc()));
            Some(local.checked_sub_signed(shift)?.and_utc().timestamp_millis())
        }
    }
}

/// The local calendar day of a moment (`dayKey`).
fn day_of<Tz: TimeZone>(zone: &Tz, at: f64) -> Option<NaiveDate> {
    let utc = DateTime::from_timestamp_millis(at as i64)?;
    Some(utc.with_timezone(zone).date_naive())
}

/// The local midnight of a day (`dayStart(dayKey(…))`). Electron reads the day back from its
/// `YYYY-MM-DD` key, and a year of other than four digits does not read: 0.
fn midnight<Tz: TimeZone>(zone: &Tz, day: NaiveDate) -> f64 {
    if !(1000..=9999).contains(&day.year()) {
        return 0.0;
    }
    day.and_hms_opt(0, 0, 0).and_then(|m| utc_of_local(zone, m)).map_or(0.0, |ms| ms as f64)
}

/// One turn as the total counts it: its id (hashed), its time and its tokens.
#[derive(Clone, Copy)]
struct Turn {
    id: u64,
    at: f64,
    tokens: Tokens,
}

impl Turn {
    fn of(record: Record) -> Turn {
        Turn { id: hashed(&record.id), at: record.at, tokens: record.tokens }
    }
}

fn hashed(id: &str) -> u64 {
    let mut h = DefaultHasher::new();
    id.hash(&mut h);
    h.finish()
}

/// A prompt the user wrote, or a turn's duration: its line's `uuid` (hashed: a resumed session's
/// copy keeps it), its time, and for a duration its length in ms.
#[derive(Clone, Copy)]
struct Mark {
    id: u64,
    at: f64,
    ms: f64,
}

/// What one transcript holds for the totals: its turns, and for the calendar ([`days`]) its
/// prompts, its turns' durations and the folders it worked in, by local day.
#[derive(Clone, Default)]
struct Lines {
    turns: Vec<Turn>,
    prompts: Vec<Mark>,
    durations: Vec<Mark>,
    folders: Vec<(NaiveDate, String)>,
}

impl Lines {
    fn extend(&mut self, more: Lines) {
        self.turns.extend(more.turns);
        self.prompts.extend(more.prompts);
        self.durations.extend(more.durations);
        self.folders.extend(more.folders);
    }

    fn is_empty(&self) -> bool {
        self.turns.is_empty() && self.prompts.is_empty() && self.durations.is_empty()
    }
}

/// A line's `uuid` and time, for a [`Mark`]; `None` without either.
fn mark_of<Tz: TimeZone>(o: &Value, zone: &Tz, ms: f64) -> Option<Mark> {
    let id = o.get("uuid").and_then(Value::as_str).filter(|u| !u.is_empty())?;
    let at = date_parse(o.get("timestamp")?.as_str()?, zone)?;
    Some(Mark { id: hashed(id), at, ms })
}

/// A `turn_duration` line of the session itself (a subagent's turn is inside its parent's).
fn duration_of<Tz: TimeZone>(line: &str, zone: &Tz) -> Option<Mark> {
    let o = parse(line).ok()?;
    let ms = o.get("durationMs").and_then(Value::as_f64).filter(|ms| ms.is_finite() && *ms >= 0.0);
    let own = o.get("isSidechain") != Some(&Value::Bool(true));
    (o.get("type")? == "system" && o.get("subtype")? == "turn_duration" && own)
        .then(|| mark_of(&o, zone, ms?))
        .flatten()
}

/// A line the user wrote: typed or queued (`origin.kind` "human"). A line from before Claude Code
/// wrote `origin` counts when it is plain text: no tool result, command (`<command-name>`),
/// caveat, notification or interruption. Never a subagent's, a meta line or a compact summary.
fn prompt_of<Tz: TimeZone>(line: &str, zone: &Tz) -> Option<Mark> {
    let o = parse(line).ok()?;
    let flag = |key: &str| o.get(key) == Some(&Value::Bool(true));
    if o.get("type")? != "user" || flag("isSidechain") || flag("isMeta") || flag("isCompactSummary")
    {
        return None;
    }
    let typed = |text: &str| {
        let text = text.trim_start();
        !text.is_empty() && !text.starts_with('<') && !text.starts_with("[Request interrupted")
    };
    let human = match (o.get("origin"), o.get("message").and_then(|m| m.get("content"))) {
        (Some(origin), _) => origin.get("kind").and_then(Value::as_str) == Some("human"),
        (None, Some(Value::String(text))) => typed(text),
        (None, Some(Value::Array(parts))) => {
            let is = |p: &Value, kind: &str| p.get("type").and_then(Value::as_str) == Some(kind);
            let text = parts.iter().find(|p| is(p, "text")).and_then(|p| p["text"].as_str());
            !parts.iter().any(|p| is(p, "tool_result")) && text.is_some_and(typed)
        }
        _ => false,
    };
    human.then(|| mark_of(&o, zone, 0.0)).flatten()
}

/// What each transcript held when it was last read (#863): one whose size and last write are as
/// they were then is not read again. Only the files of the last total are kept.
// shortcut: a timestamp without an offset keeps the zone it was first read in; forget them all
// if the user's time zone is seen to change while the app runs.
#[derive(Default)]
pub struct Transcripts {
    files: HashMap<PathBuf, Transcript>,
    /// How many files the last total read from the disk.
    #[cfg(test)]
    read: usize,
}

/// A transcript as it was read: its size and last write then, and what it held.
struct Transcript {
    len: u64,
    modified: SystemTime,
    lines: Lines,
}

impl Transcripts {
    /// What `path` held at the last read while its size and last write are the same; else read
    /// now. An unreadable file holds nothing,
    /// and so does one last written before `since` (ms; 0 reads all). `kept` names it.
    fn file<Tz: TimeZone>(
        &mut self,
        path: &Path,
        zone: &Tz,
        since: f64,
        kept: &mut HashSet<PathBuf>,
    ) -> Lines {
        let Ok(meta) = fs::metadata(path) else { return Lines::default() };
        let modified = meta.modified().ok();
        let ms = |at: SystemTime| at.duration_since(std::time::UNIX_EPOCH).ok();
        if since > 0.0 && modified.and_then(ms).is_some_and(|at| (at.as_millis() as f64) < since) {
            return Lines::default();
        }
        kept.insert(path.to_owned());
        let same = |t: &&Transcript| t.len == meta.len() && Some(t.modified) == modified;
        if let Some(read) = self.files.get(path).filter(same) {
            return read.lines.clone();
        }
        #[cfg(test)]
        {
            self.read += 1;
        }
        let Some(lines) = read_session_file(path, zone) else { return Lines::default() };
        if let Some(modified) = modified {
            let read = Transcript { len: meta.len(), modified, lines: lines.clone() };
            self.files.insert(path.to_owned(), read);
        }
        lines
    }
}

/// What a transcript holds; a `cost-state` line is never read as usage. Line by line: a file can
/// be hundreds of MB. `None` when it cannot be read.
fn read_session_file<Tz: TimeZone>(path: &Path, zone: &Tz) -> Option<Lines> {
    let mut reader = BufReader::new(fs::File::open(path).ok()?);
    let mut lines = Lines::default();
    let mut folders = HashSet::new();
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        if reader.read_until(b'\n', &mut bytes).ok()? == 0 {
            lines.folders = folders.into_iter().collect();
            return Some(lines);
        }
        let line = String::from_utf8_lossy(bytes.strip_suffix(b"\n").unwrap_or(&bytes));
        if line.contains(COST_HINT) && parse_cost_state_line(&line).is_some() {
            continue;
        }
        if line.contains(USAGE_HINT)
            && let Some(record) = parse_usage_line(&line, zone)
        {
            let day = day_of(zone, record.at).filter(|_| record.at > 0.0);
            if let (Some(day), Some(cwd)) = (day, &record.cwd) {
                folders.insert((day, cwd.clone()));
            }
            lines.turns.push(Turn::of(record));
        } else if line.contains(DURATION_HINT) {
            lines.durations.extend(duration_of(&line, zone));
        } else if line.contains(PROMPT_HINT) && !line.contains(TOOL_RESULT_HINT) {
            lines.prompts.extend(prompt_of(&line, zone));
        }
    }
}

/// The `.jsonl` names in `dir`, in JavaScript's `sort()` order (UTF-16 code units); none when it
/// cannot be read.
fn jsonl_names(dir: &Path) -> Vec<(String, std::ffi::OsString)> {
    let mut names = sorted_names(dir);
    names.retain(|(name, _)| has_suffix_ci(name, ".jsonl"));
    names
}

/// Every name in `dir`, in `sort()` order.
fn sorted_names(dir: &Path) -> Vec<(String, std::ffi::OsString)> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<(String, std::ffi::OsString)> = entries
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.file_name()))
        .collect();
    names.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    names
}

/// One transcript and its subagents, before the dedupe.
struct RawSession {
    lines: Lines,
    first_at: f64,
    last_at: f64,
    /// Breaks a tie between two sessions of the same span.
    order: String,
}

/// The first and last timestamp of `records` (`spanOf`), 0/0 when none has one.
fn span_of(records: &[Turn]) -> (f64, f64) {
    let (mut first, mut last) = (0.0, 0.0);
    for r in records.iter().filter(|r| r.at > 0.0) {
        if first == 0.0 || r.at < first {
            first = r.at;
        }
        if r.at > last {
            last = r.at;
        }
    }
    (first, last)
}

/// The transcripts of profile `id` (folder `root`): `projects/<project>/<session>.jsonl`, each with
/// its `<session>/subagents/*.jsonl`. A file without usage is no session. A file last
/// written before `since` (ms) is not read: it holds no line from then on.
fn read_root<Tz: TimeZone>(
    (id, root): (&str, &Path),
    zone: &Tz,
    since: f64,
    abort: &AtomicBool,
    (files, kept): (&mut Transcripts, &mut HashSet<PathBuf>),
) -> Option<Vec<RawSession>> {
    let projects = root.join("projects");
    let mut out = Vec::new();
    for (project, project_os) in sorted_names(&projects) {
        let dir = projects.join(&project_os);
        for (entry, entry_os) in jsonl_names(&dir) {
            if abort.load(AtomicOrdering::Relaxed) {
                return None;
            }
            let mut lines = files.file(&dir.join(&entry_os), zone, since, kept);
            // `entry.replace(/\.jsonl$/i, '')`: the extension is five ASCII bytes.
            let session = &entry[..entry.len() - ".jsonl".len()];
            for (_, sub) in jsonl_names(&dir.join(session).join("subagents")) {
                let file = dir.join(session).join("subagents").join(sub);
                lines.extend(files.file(&file, zone, since, kept));
            }
            // A session with nothing to count (a `cost-state` line alone) adds nothing.
            if lines.is_empty() {
                continue;
            }
            let (first_at, last_at) = span_of(&lines.turns);
            let order = format!("{id}\u{0}{project}\u{0}{entry}");
            out.push(RawSession { lines, first_at, last_at, order });
        }
    }
    Some(out)
}

/// Oldest first, by both ends of the span: a continuation starts at its original's first line
/// and only ends later. An undated transcript goes last, so it takes no dated session's lines.
// shortcut: Electron breaks a remaining tie with `localeCompare`; this compares code units. The
// tie only decides which file keeps a copied line, and a copy carries the same tokens.
fn chronologically(a: &RawSession, b: &RawSession) -> Ordering {
    let start = |s: &RawSession| if s.first_at == 0.0 { UNDATED } else { s.first_at };
    let end = |s: &RawSession| if s.last_at == 0.0 { UNDATED } else { s.last_at };
    start(a)
        .total_cmp(&start(b))
        .then(end(a).total_cmp(&end(b)))
        .then_with(|| a.order.encode_utf16().cmp(b.order.encode_utf16()))
}

/// `path.resolve`'s spelling of a folder: absolute, `.` and `..` folded. Two profiles naming one
/// folder are read once.
fn resolved(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Every session across `roots` (id, folder), the first of two folders that resolve alike kept,
/// but those last written before `since` (ms; 0 reads all). `files`: what the transcripts held
/// at the last read, kept for the next (only the files read now). `None` when `abort` was set
/// before the end.
fn read_all<Tz: TimeZone>(
    roots: &[(String, PathBuf)],
    zone: &Tz,
    since: f64,
    abort: &AtomicBool,
    files: &mut Transcripts,
) -> Option<Vec<RawSession>> {
    #[cfg(test)]
    {
        files.read = 0;
    }
    let mut seen_roots = HashSet::new();
    let mut kept = HashSet::new();
    let mut raw = Vec::new();
    for (id, root) in roots {
        if seen_roots.insert(resolved(root)) {
            let root = (id.as_str(), root.as_path());
            raw.extend(read_root(root, zone, since, abort, (&mut *files, &mut kept))?);
        }
    }
    files.files.retain(|path, _| kept.contains(path));
    Some(raw)
}

/// Every token of the last 30 days across `roots` (id, folder), the first of two folders that
/// resolve alike kept: `allTokens(readUsageFromRoots(roots, now).periods.month.tokens)`. `zone`
/// is the user's time zone (`chrono::Local`). `files`: what the transcripts held at the last
/// total, kept for the next. `None` when `abort` was set before the end.
pub fn month_tokens<Tz: TimeZone>(
    roots: &[(String, PathBuf)],
    now: f64,
    zone: &Tz,
    abort: &AtomicBool,
    files: &mut Transcripts,
) -> Option<f64> {
    let from = now - 30.0 * DAY_MS;
    // A day of slack for a clock or a time zone that is off: an older file is never read, so
    // gigabytes of old transcripts do not keep the total past the reader's time limit.
    let mut raw = read_all(roots, zone, from - DAY_MS, abort, files)?;
    raw.sort_by(chronologically);
    let mut seen = HashSet::new();
    let mut month = Tokens::default();
    for session in raw {
        // A session's lines by their own days, in the order they were read.
        let mut days: BTreeMap<NaiveDate, Tokens> = BTreeMap::new();
        for record in session.lines.turns {
            if !seen.insert(record.id) || record.at <= 0.0 {
                continue;
            }
            if let Some(day) = day_of(zone, record.at) {
                let sum = days.entry(day).or_default();
                *sum = sum.add(record.tokens);
            }
        }
        for (day, tokens) in days {
            if midnight(zone, day) >= from {
                month = month.add(tokens);
            }
        }
    }
    Some(month.all())
}

/// [`month_tokens`] now, in the user's time zone.
pub fn month_tokens_now(
    roots: &[(String, PathBuf)],
    abort: &AtomicBool,
    files: &mut Transcripts,
) -> Option<f64> {
    let now = SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?;
    month_tokens(roots, now.as_millis() as f64, &chrono::Local, abort, files)
}

/// The folders whose transcripts count: Claude Code's own (`claude_dir`) and every account folder
/// under `profiles_root` (Electron's `collectUsageRoots`, the configured accounts plus every
/// profile folder on disk). A configured login account's folder is one of those, and an account
/// without a folder has no transcripts, so for the total the folders on disk are the whole list.
pub fn usage_roots(claude_dir: PathBuf, profiles_root: &Path) -> Vec<(String, PathBuf)> {
    let mut roots = vec![("default".to_owned(), claude_dir)];
    for (id, os) in sorted_names(profiles_root) {
        let dir = profiles_root.join(os);
        if is_safe_id(&id) && dir.is_dir() {
            roots.push((id, dir));
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};
    use serde_json::json;

    const NOW: f64 = 1_790_000_000_000.0; // 2026-09-21T14:13:20Z

    fn line(id: &str, at: &str, input: u64) -> String {
        json!({"timestamp": at, "message": {"id": id, "model": "claude-x",
            "usage": {"input_tokens": input, "output_tokens": 1, "cache_read_input_tokens": 10,
                "cache_creation_input_tokens": 100}}})
        .to_string()
    }

    fn write(path: &Path, lines: &[String]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, lines.join("\n")).unwrap();
    }

    fn total(roots: &[(String, PathBuf)]) -> f64 {
        month_tokens(roots, NOW, &Utc, &AtomicBool::new(false), &mut Transcripts::default())
            .unwrap()
    }

    fn root(dir: &Path) -> Vec<(String, PathBuf)> {
        vec![("default".into(), dir.to_path_buf())]
    }

    #[test]
    fn reads_tokens_id_and_time_and_falls_back_to_the_request_id() {
        let r = parse_usage_line(&line("m1", "2026-09-20T10:00:00.000Z", 5), &Utc).unwrap();
        assert_eq!((r.id.as_str(), r.at), ("m1", 1_789_898_400_000.0));
        assert_eq!(r.tokens.all(), 116.0);
        let by_request = r#"{"requestId":"q1","message":{"usage":{"output_tokens":2}}}"#;
        let r = parse_usage_line(by_request, &Utc).unwrap();
        assert_eq!((r.id.as_str(), r.at, r.tokens.all()), ("q1", 0.0, 2.0));
        // An empty message id is not replaced by the request id.
        let empty = r#"{"requestId":"q1","message":{"id":"","usage":{}}}"#;
        assert_eq!(parse_usage_line(empty, &Utc), None);
        for no in ["garbage", "null", "[]", r#"{"message":{"usage":null,"id":"a"}}"#] {
            assert_eq!(parse_usage_line(no, &Utc), None, "{no}");
        }
        // Missing or odd counts are 0, an array usage is one with no counts.
        let odd = r#"{"message":{"id":"a","usage":{"input_tokens":"5","output_tokens":1e400}}}"#;
        assert_eq!(parse_usage_line(odd, &Utc).unwrap().tokens.all(), 0.0);
        let array = r#"{"message":{"id":"a","usage":[1,2]}}"#;
        assert_eq!(parse_usage_line(array, &Utc).unwrap().tokens.all(), 0.0);
    }

    #[test]
    fn a_lone_surrogate_in_the_text_does_not_lose_the_line() {
        let l = r#"{"message":{"id":"a","content":"cut \ud83d","usage":{"input_tokens":3}}}"#;
        assert_eq!(parse_usage_line(l, &Utc).unwrap().tokens.input, 3.0);
    }

    #[test]
    fn timestamps_read_as_date_parse_does() {
        let p = |s: &str| date_parse(s, &FixedOffset::east_opt(2 * 3600).unwrap());
        assert_eq!(p("2026-09-20T10:00:00.000Z"), Some(1_789_898_400_000.0));
        assert_eq!(p("2026-09-20t10:00:00z"), Some(1_789_898_400_000.0));
        assert_eq!(p("2026-09-20T10:00Z"), Some(1_789_898_400_000.0));
        assert_eq!(p("2026-09-20T10:00:00.1234Z"), Some(1_789_898_400_123.0));
        assert_eq!(p("2026-09-20T10:00:00.5Z"), Some(1_789_898_400_500.0));
        assert_eq!(p("2026-09-20T12:00:00+02:00"), Some(1_789_898_400_000.0));
        // A date alone is UTC, a date and time without an offset is local.
        assert_eq!(p("2026-09-20"), Some(1_789_862_400_000.0));
        assert_eq!(p("2026-09-20T12:00:00"), Some(1_789_898_400_000.0));
        assert_eq!(p("2026-09-20T24:00:00Z"), Some(1_789_948_800_000.0));
        assert_eq!(p("2026-09-20 10:00:00Z"), Some(1_789_898_400_000.0));
        assert_eq!(p("2026-09-20T12:00:00+0200"), Some(1_789_898_400_000.0));
        assert_eq!(p("2026-02-31T00:00:00Z"), Some(1_772_496_000_000.0));
        // Past the calendar's last day: no time, and no panic.
        assert_eq!(p("+262142-12-31T24:00:00Z"), None);
        for no in ["", "garbage", "2026-9-20", "2026-13-01", "2026-09-20T25:00Z", "2026-09-20Z"] {
            assert_eq!(p(no), None, "{no}");
        }
    }

    #[test]
    fn one_turn_counts_once_across_files_subagents_and_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects").join("C--code-app");
        let a = line("m1", "2026-09-20T10:00:00.000Z", 5);
        let b = line("m2", "2026-09-20T11:00:00.000Z", 7);
        write(&project.join("s1.jsonl"), &[a.clone(), "{not json".into(), b.clone()]);
        // The continuation carries both lines again, its subagent the first once more.
        write(&project.join("s2.jsonl"), &[a.clone(), b, line("m3", "2026-09-21T09:00:00Z", 1)]);
        write(&project.join("s2").join("subagents").join("agent-x.jsonl"), &[a]);
        let once = 116.0 + 118.0 + 112.0;
        assert_eq!(total(&root(dir.path())), once);
        // The same folder twice, spelled differently, is read once.
        let mut twice = root(dir.path());
        twice.push(("other".into(), dir.path().join("projects").join("..")));
        assert_eq!(total(&twice), once);
    }

    #[test]
    fn a_day_counts_when_its_midnight_is_within_thirty_days() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects").join("p");
        // NOW is 2026-09-21T14:13:20Z, so the window starts 2026-08-22T14:13:20Z: the day of
        // 08-22 begins before it and is out, 08-23 is in, a line without a time in no day.
        write(
            &project.join("s.jsonl"),
            &[
                line("old", "2026-08-22T23:59:59.000Z", 1000),
                line("in", "2026-08-23T00:00:00.000Z", 5),
                r#"{"message":{"id":"undated","usage":{"input_tokens":9999}}}"#.into(),
            ],
        );
        assert_eq!(total(&root(dir.path())), 116.0);
    }

    #[test]
    fn a_cost_state_line_is_not_read_as_usage_unless_it_is_hollow() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects").join("p");
        let cost = r#"{"type":"cost-state","totalCostUSD":1.5,"modelUsage":{},"message":{"id":"c","usage":{"input_tokens":50}},"timestamp":"2026-09-20T10:00:00Z"}"#;
        let hollow = r#"{"type":"cost-state","totalCostUSD":0,"modelUsage":{},"message":{"id":"h","usage":{"input_tokens":7}},"timestamp":"2026-09-20T10:00:00Z"}"#;
        write(&project.join("s.jsonl"), &[cost.into(), hollow.into()]);
        assert_eq!(total(&root(dir.path())), 7.0);
    }

    #[test]
    fn the_roots_are_claude_and_every_account_folder() {
        let dir = tempfile::tempdir().unwrap();
        let profiles = dir.path().join("claude-profiles");
        for name in ["b-2", "a-1", "bad.name"] {
            fs::create_dir_all(profiles.join(name)).unwrap();
        }
        fs::write(profiles.join("c-3"), "a file").unwrap();
        let roots = usage_roots(dir.path().join(".claude"), &profiles);
        let ids: Vec<&str> = roots.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["default", "a-1", "b-2"]);
        assert_eq!(roots[1].1, profiles.join("a-1"));
    }

    #[test]
    fn a_transcript_last_written_before_the_window_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("projects/p/s.jsonl");
        write(&file, &[line("m", "2026-09-20T10:00:00Z", 1)]);
        assert!(total(&root(dir.path())) > 0.0);
        let old = std::time::Duration::from_millis((NOW - 32.0 * DAY_MS) as u64);
        let file = fs::File::options().write(true).open(&file).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + old).unwrap();
        drop(file);
        assert_eq!(total(&root(dir.path())), 0.0);
    }

    /// #863: WHEN "Show tokens" is on and no transcript was written since the last read THEN the
    /// next refresh reads no transcript again. One written since is read again, alone, and one
    /// gone is forgotten.
    #[test]
    fn a_transcript_unchanged_since_the_last_read_is_not_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects/p");
        let (m1, m2) =
            (line("m1", "2026-09-20T10:00:00Z", 5), line("m2", "2026-09-20T11:00:00Z", 7));
        write(&project.join("s1.jsonl"), std::slice::from_ref(&m1));
        write(&project.join("s2.jsonl"), std::slice::from_ref(&m2));
        let mut files = Transcripts::default();
        let mut refresh = || {
            let total =
                month_tokens(&root(dir.path()), NOW, &Utc, &AtomicBool::new(false), &mut files);
            (total.unwrap(), files.read)
        };
        assert_eq!(refresh(), (116.0 + 118.0, 2));
        assert_eq!(refresh(), (116.0 + 118.0, 0), "nothing was written since");
        write(&project.join("s2.jsonl"), &[m2, line("m3", "2026-09-21T09:00:00Z", 1)]);
        assert_eq!(refresh(), (116.0 + 118.0 + 112.0, 1));
        fs::remove_file(project.join("s1.jsonl")).unwrap();
        assert_eq!(refresh(), (118.0 + 112.0, 0));
        assert_eq!(files.files.len(), 1, "the file gone is forgotten");
    }

    #[test]
    fn a_set_abort_ends_the_read_without_a_number() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("projects/p/s.jsonl"), &[line("m", "2026-09-20T10:00:00Z", 1)]);
        let mut files = Transcripts::default();
        assert_eq!(
            month_tokens(&root(dir.path()), NOW, &Utc, &AtomicBool::new(true), &mut files),
            None
        );
    }
}
