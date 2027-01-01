//! The activity calendar's days (#677): what Claude Code and Codex did on each local day, read from
//! their transcripts and kept in a record of the app's own, since Claude Code deletes a transcript 30
//! days after its last use (`cleanupPeriodDays`) and the calendar shows a year. Claude Code's are read
//! as the 30-day total reads them: every account folder, a copied line counted once.
//! - Prompts are what the user wrote (`prompt_of`), agent time is Claude Code's own
//!   `turn_duration` lines summed, tokens are every token, cache included. Codex's turns and tokens
//!   are what its rows say of them (`crate::day`).
//! - Each agent's days are kept for themselves ([`Records`]): the larger value of two sums would lose
//!   one agent's.
//! - The record (`activity-days.json` in the data folder, device-local, never synced) takes in each
//!   read by the larger value per day ([`Record::merge`]): a day grows while its transcripts are
//!   found and stays when they are gone. A read after the first takes only the transcripts written
//!   since the last one began ([`Record::since`]): a day that can still change is wholly in them.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use chrono::{Datelike, Duration, NaiveDate, TimeZone};
use serde_json::{Map, Value, json};
use trunkr_core::folder_move::Past;
use trunkr_core::picker::label_from_cwd;
use trunkr_core::token_format::format_tokens;

use super::{DAY_MS, Transcripts, chronologically, day_of, read_all, usage_roots};
use crate::Agent;
use crate::accounts::accounts_folder;
use crate::earlier::{self, Home};

/// How far back the record keeps a day: the longest streak is counted over this.
const KEEP_DAYS: i64 = 5 * 366;
/// The folders a day keeps at most (a script running `claude -p` in a fresh folder each time).
// shortcut: past this the alphabetically last ones go; rank them by work if a day's list is
// seen to lose a folder that mattered.
const MAX_FOLDERS: usize = 40;
/// The folders a day's tooltip names; the rest are counted.
const TIP_FOLDERS: usize = 3;

/// What the agents did on one local day.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Day {
    /// What the user wrote.
    pub prompts: u64,
    /// Every turn's length, summed: two agents working for an hour are two hours.
    pub agent_ms: f64,
    /// Every token, cache included.
    pub tokens: f64,
    /// The folders its sessions ran in.
    pub folders: BTreeSet<String>,
}

impl Day {
    /// Whether an agent worked that day.
    pub fn active(&self) -> bool {
        self.prompts > 0 || self.agent_ms > 0.0 || self.tokens > 0.0
    }

    fn add(&mut self, other: &Day) {
        self.prompts += other.prompts;
        self.agent_ms += other.agent_ms;
        self.tokens += other.tokens;
        self.folders.extend(other.folders.iter().cloned());
    }
}

/// Every local day of the sessions across `roots` (as [`super::month_tokens`] takes them), from
/// the transcripts written since `since` (ms; 0 reads all). `zone` is the user's time zone.
/// `None` when `abort` was set before the end.
pub fn read_days<Tz: TimeZone>(
    roots: &[(String, PathBuf)],
    since: f64,
    zone: &Tz,
    abort: &AtomicBool,
    files: &mut Transcripts,
) -> Option<BTreeMap<NaiveDate, Day>> {
    let mut days: BTreeMap<NaiveDate, Day> = BTreeMap::new();
    let (mut turns, mut prompts, mut durations) = (HashSet::new(), HashSet::new(), HashSet::new());
    let mut sessions = read_all(roots, zone, since, abort, files)?;
    // As the 30-day total: the first of a line's copies, in time, claims its id.
    sessions.sort_by(chronologically);
    for session in sessions {
        let lines = session.lines;
        // Only a dated turn claims its id: an undated copy must not take a dated one's place.
        for t in lines.turns {
            if t.at > 0.0
                && turns.insert(t.id)
                && let Some(day) = day_of(zone, t.at)
            {
                days.entry(day).or_default().tokens += t.tokens.all();
            }
        }
        for p in lines.prompts {
            if prompts.insert(p.id)
                && let Some(day) = day_of(zone, p.at)
            {
                days.entry(day).or_default().prompts += 1;
            }
        }
        for d in lines.durations {
            if durations.insert(d.id)
                && let Some(day) = day_of(zone, d.at)
            {
                days.entry(day).or_default().agent_ms += d.ms;
            }
        }
        for (day, folder) in lines.folders {
            days.entry(day).or_default().folders.insert(folder);
        }
    }
    Some(days)
}

/// The folders in which Codex keeps conversations: its own (`system`) and each account's.
pub fn codex_homes(system: PathBuf, trunkr_home: &Path) -> Vec<Home> {
    let accounts = accounts_folder("codex").map(|folder| trunkr_home.join(folder));
    let roots = usage_roots(system, &accounts.unwrap_or_default());
    let home = |(_, folder)| Home { agent: Agent::Codex, account: None, folder };
    roots.into_iter().map(home).collect()
}

/// [`read_days`] for Codex's conversations in `homes`.
pub fn codex_days<Tz: TimeZone>(
    homes: &[Home],
    since: f64,
    zone: &Tz,
    abort: &AtomicBool,
) -> Option<BTreeMap<NaiveDate, Day>> {
    let mut days: BTreeMap<NaiveDate, Day> = BTreeMap::new();
    for log in earlier::logs(homes, None) {
        if (log.written_ms() as f64) < since {
            break;
        }
        let sums = crate::day::sums(&log, abort)?;
        let mut own: BTreeMap<NaiveDate, Day> = BTreeMap::new();
        for at in sums.asked {
            day_of(zone, at as f64).inspect(|day| own.entry(*day).or_default().prompts += 1);
        }
        for (at, ms) in sums.took {
            let day = day_of(zone, at as f64);
            day.inspect(|day| own.entry(*day).or_default().agent_ms += ms as f64);
        }
        for (at, tokens) in sums.tokens {
            day_of(zone, at as f64).inspect(|day| own.entry(*day).or_default().tokens += tokens);
        }
        let folder = earlier::read(&log).map(|talk| talk.folder);
        for (date, mut day) in own {
            day.folders.extend(folder.clone().filter(|folder| !folder.is_empty()));
            days.entry(date).or_default().add(&day);
        }
    }
    Some(days)
}

/// The folders of `days` by the names they have now: a transcript names a folder that was renamed
/// since by its old one for good. `zone` is the user's time zone. A second time changes nothing.
pub fn follow<Tz: TimeZone>(days: &mut BTreeMap<NaiveDate, Day>, past: &Past, zone: &Tz) {
    if past.is_empty() {
        return;
    }
    for (date, day) in days {
        let Some(midnight) = date.and_hms_opt(0, 0, 0) else { continue };
        // A day may begin with an hour the clocks leave out.
        let at = zone.from_local_datetime(&midnight).earliest();
        let at = at.map_or(midnight.and_utc().timestamp_millis(), |at| at.timestamp_millis());
        let at = u64::try_from(at).unwrap_or(0);
        day.folders = day.folders.iter().map(|folder| past.now(folder, at)).collect();
    }
}

/// An agent's days as read so far, and when the last read began.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    pub days: BTreeMap<NaiveDate, Day>,
    /// ms since the epoch; 0 before the first read.
    pub read_at: f64,
}

impl Record {
    /// The record `text` holds; a day that does not read is left out. `Err` for a text that is no
    /// record at all.
    fn of(v: &Value) -> Result<Record, String> {
        let days = v.get("days").and_then(Value::as_object).ok_or("no days")?;
        let days = days
            .iter()
            .filter_map(|(date, day)| {
                Some((NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?, day_of_json(day)?))
            })
            .collect();
        Ok(Record { days, read_at: count(v.get("readAt")) })
    }

    fn to_json(&self) -> Value {
        let days: Map<String, Value> = self
            .days
            .iter()
            .map(|(date, d)| {
                let day = json!({"prompts": d.prompts, "agentMs": d.agent_ms, "tokens": d.tokens,
                    "folders": d.folders});
                (date.format("%Y-%m-%d").to_string(), day)
            })
            .collect();
        json!({"readAt": self.read_at, "days": days})
    }

    /// From when the next read looks (ms): since the last read began, with a day of slack for a
    /// clock or a time zone that moved. 0 (all there is) before the first read.
    pub fn since(&self, now: f64) -> f64 {
        if self.read_at <= 0.0 { 0.0 } else { (self.read_at.min(now) - DAY_MS).max(0.0) }
    }

    /// Takes in a read that began at `read_at`: each day by the larger of its two values, its
    /// folders together. Only days from five years before `today` to the day after it stay.
    // shortcut: a transcript deleted by hand while its day still gets new lines leaves that day
    // at the larger of the two partial sums; count a file's share if that is ever seen.
    pub fn merge(&mut self, fresh: BTreeMap<NaiveDate, Day>, read_at: f64, today: NaiveDate) {
        for (date, day) in fresh {
            let kept = self.days.entry(date).or_default();
            kept.prompts = kept.prompts.max(day.prompts);
            kept.agent_ms = kept.agent_ms.max(day.agent_ms);
            kept.tokens = kept.tokens.max(day.tokens);
            kept.folders.extend(day.folders);
            while kept.folders.len() > MAX_FOLDERS {
                kept.folders.pop_last();
            }
        }
        let range = today - Duration::days(KEEP_DAYS)..=today + Duration::days(1);
        self.days.retain(|date, day| range.contains(date) && day.active());
        self.read_at = read_at;
    }
}

/// The calendar's record: the days of each agent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Records {
    pub claude: Record,
    pub codex: Record,
}

impl Records {
    /// The records `text` holds. `Err` for a text that is none at all.
    pub fn parse(text: &str) -> Result<Records, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        // A record from before Codex counted has only Claude Code's days.
        let codex = v.get("codex").and_then(|codex| Record::of(codex).ok()).unwrap_or_default();
        Ok(Records { claude: Record::of(&v)?, codex })
    }

    pub fn to_text(&self) -> String {
        let mut all = self.claude.to_json();
        all["codex"] = self.codex.to_json();
        all.to_string()
    }

    /// Each day as all agents had it.
    pub fn days(&self) -> BTreeMap<NaiveDate, Day> {
        let mut days = self.claude.days.clone();
        for (date, day) in &self.codex.days {
            days.entry(*date).or_default().add(day);
        }
        days
    }

    /// [`follow`] for each agent's days.
    pub fn follow<Tz: TimeZone>(&mut self, past: &Past, zone: &Tz) {
        follow(&mut self.claude.days, past, zone);
        follow(&mut self.codex.days, past, zone);
    }
}

/// A non-negative finite number, else 0.
fn count(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0).unwrap_or(0.0)
}

fn day_of_json(v: &Value) -> Option<Day> {
    let folders = v.get("folders").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let folders = folders.iter().filter_map(Value::as_str).filter(|f| !f.is_empty());
    Some(Day {
        prompts: v.as_object()?.get("prompts").and_then(Value::as_u64).unwrap_or(0),
        agent_ms: count(v.get("agentMs")),
        tokens: count(v.get("tokens")),
        folders: folders.take(MAX_FOLDERS).map(str::to_owned).collect(),
    })
}

/// The current streak and the longest: days in a row an agent worked. Today without work yet
/// does not end the current one: it then runs up to yesterday.
pub fn streaks(days: &BTreeMap<NaiveDate, Day>, today: NaiveDate) -> (u32, u32) {
    let (mut longest, mut run, mut last) = (0, 0, None::<NaiveDate>);
    for date in days.iter().filter(|(_, d)| d.active()).map(|(date, _)| *date) {
        run = if last.and_then(|l| l.succ_opt()) == Some(date) { run + 1 } else { 1 };
        longest = longest.max(run);
        last = Some(date);
    }
    let active = |date: NaiveDate| days.get(&date).is_some_and(Day::active);
    let mut date = if active(today) { Some(today) } else { today.pred_opt() };
    let mut current = 0;
    while let Some(d) = date.filter(|d| active(*d)) {
        current += 1;
        date = d.pred_opt();
    }
    (current, longest)
}

/// The steps of the days' agent time, a quarter, half and three quarters up the days that have
/// any, for [`shade`].
pub fn shade_steps<'a>(days: impl IntoIterator<Item = &'a Day>) -> [f64; 3] {
    let mut ms: Vec<f64> = days.into_iter().map(|d| d.agent_ms).filter(|ms| *ms > 0.0).collect();
    ms.sort_by(f64::total_cmp);
    let n = ms.len();
    if n == 0 {
        return [f64::INFINITY; 3];
    }
    [ms[n / 4], ms[n / 2], ms[3 * n / 4]]
}

/// A day's shade: 0 when no agent worked, 1 when it did with no agent time on record,
/// else one more for each step its agent time reaches, so the busiest quarter is 4.
pub fn shade(day: Option<&Day>, steps: [f64; 3]) -> u8 {
    match day.filter(|d| d.active()) {
        None => 0,
        Some(d) => 1 + steps.iter().filter(|s| d.agent_ms > 0.0 && d.agent_ms >= **s).count() as u8,
    }
}

/// The Monday the first of `weeks` columns starts on, the last column being `today`'s week.
pub fn first_monday(today: NaiveDate, weeks: u32) -> NaiveDate {
    let monday = today - Duration::days(i64::from(today.weekday().num_days_from_monday()));
    monday - Duration::weeks(i64::from(weeks.max(1)) - 1)
}

/// The columns a month name stands over, from `first` on: each whose Monday begins another month
/// than the column before. The first column has none: its month began before it.
pub fn month_columns(first: NaiveDate, weeks: u32) -> Vec<(u32, String)> {
    let monday = |c: u32| first + Duration::weeks(i64::from(c));
    (1..weeks)
        .filter(|c| monday(*c).month() != monday(c - 1).month())
        .map(|c| (c, monday(c).format("%b").to_string()))
        .collect()
}

/// A length of agent time: "< 1 min", "45 min", "2 h 10 min", "3 h".
pub fn agent_time(ms: f64) -> String {
    let mins = (ms / 60_000.0).round() as u64;
    match (mins / 60, mins % 60) {
        (0, 0) => "< 1 min".into(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// A day's tooltip: its date, then what the agents did and where, one fact a line.
pub fn tooltip(date: NaiveDate, day: Option<&Day>) -> String {
    let mut tip = date.format("%a %-d %b %Y").to_string();
    let Some(day) = day.filter(|d| d.active()) else {
        tip.push_str("\nNo agent worked");
        return tip;
    };
    let plural = if day.prompts == 1 { "" } else { "s" };
    tip.push_str(&format!("\n{} prompt{plural}", day.prompts));
    if day.agent_ms > 0.0 {
        tip.push_str(&format!("\n{} agent time", agent_time(day.agent_ms)));
    }
    tip.push_str(&format!("\n{} tokens", format_tokens(day.tokens.round())));
    let mut seen = HashSet::new();
    let mut names: Vec<String> = day.folders.iter().map(|f| label_from_cwd(f)).collect();
    names.retain(|n| seen.insert(n.clone()));
    if !names.is_empty() {
        let more = names.len().saturating_sub(TIP_FOLDERS);
        names.truncate(TIP_FOLDERS);
        tip.push('\n');
        tip.push_str(&names.join(", "));
        if more > 0 {
            tip.push_str(&format!(" +{more}"));
        }
    }
    tip.push_str("\nClick to unfold it");
    tip
}

#[cfg(test)]
mod tests;
