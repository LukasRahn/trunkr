//! What an account's row in Settings says about its plan: one line with the 5-hour and the weekly
//! limit, every limit with its reset and the time of the reading in its tooltip, and the limit
//! resets the account can use.
//!
//! A reading comes only while the agent runs in a pane of the account, so it can be hours old. Its
//! percentages are shown for as long as they say something: a limit whose window has reset since
//! is left out, and so is one without a reset time once the reading is older than
//! [`PLAN_FRESH_MS`](crate::usage::plan::PLAN_FRESH_MS), the 15 minutes the Pulse hook uses.

use crate::accounts::{Limit, Reset, Usage};
use crate::usage::plan::plan_reading_fresh;
use chrono::{DateTime, TimeZone};

/// A limit's key as a label; a weekly limit of any model as "Weekly · <Model>"
/// (`seven_day_fable` → "Weekly · Fable", #678); any other unknown one as words
/// (`monthly_cap` → "Monthly cap").
pub fn limit_label(key: &str) -> String {
    let known = match key {
        "five_hour" => "5-hour",
        "seven_day" => "Weekly",
        "seven_day_opus" => "Weekly \u{b7} Opus",
        "seven_day_sonnet" => "Weekly \u{b7} Sonnet",
        "seven_day_oauth_apps" => "Weekly \u{b7} OAuth apps",
        "extra_usage" => "Extra usage",
        _ => "",
    };
    if !known.is_empty() {
        return known.into();
    }
    match key.strip_prefix("seven_day_").map(as_words).filter(|m| !m.is_empty()) {
        Some(model) => format!("Weekly \u{b7} {model}"),
        None => as_words(key),
    }
}

/// `monthly_cap` → "Monthly cap".
pub(crate) fn as_words(key: &str) -> String {
    let words = key.replace('_', " ");
    let words = words.trim();
    let mut chars = words.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// 5-hour, then weekly, then every other limit in the order the endpoint reported it.
pub fn order_limits(limits: &[Limit]) -> Vec<&Limit> {
    const FIRST: [&str; 2] = ["five_hour", "seven_day"];
    let head = FIRST.iter().flat_map(|k| limits.iter().filter(move |l| l.key == *k));
    head.chain(limits.iter().filter(|l| !FIRST.contains(&l.key.as_str()))).collect()
}

/// How far off a reset is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResetIn {
    /// "resets in 1d 12h".
    Future(String),
    /// The window has reset since.
    Past,
}

/// When `resets_at` (an ISO time) is, seen from `now` (ms); `None` without a time that parses.
pub fn reset_in(resets_at: Option<&str>, now: f64) -> Option<ResetIn> {
    let t = crate::usage::date_parse(resets_at?, &chrono::Local)?;
    if t <= now {
        return Some(ResetIn::Past);
    }
    let mins = (((t - now) / 60_000.0).floor() as u64).max(1);
    let (d, h, m) = (mins / 1440, mins % 1440 / 60, mins % 60);
    let span = if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    };
    Some(ResetIn::Future(format!("resets in {span}")))
}

/// Claude's usage page, where the user uses a limit reset: the app never uses one itself (#679).
pub const USAGE_PAGE: &str = "https://claude.ai/settings/usage";

/// The limit resets a row offers (#679), a link to [`USAGE_PAGE`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardResets {
    /// "1 limit reset", "3 limit resets".
    pub label: String,
    /// When they end, and what the click does.
    pub tip: String,
}

/// What a row says of its account's last reading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageLine {
    /// "5 h: 42% used · week: 71% used", or the limit that is full and when it is free again.
    pub text: String,
    /// A limit is used up.
    pub full: bool,
    /// Every limit with its reset, and "As of 14:12".
    pub tip: String,
    /// Only from a current reading, and only with one not ended by `now`.
    pub resets: Option<CardResets>,
}

/// `at` as the user reads a time, seen from `now` (both ms): "14:12" today and past midnight while
/// that is half a day away at most, "Fri 14:12" within six days, else "2 Jan 14:12".
pub fn time_label(at: f64, now: f64) -> Option<String> {
    time_label_in(at, now, &chrono::Local)
}

fn time_label_in<Tz: TimeZone>(at: f64, now: f64, zone: &Tz) -> Option<String>
where
    Tz::Offset: std::fmt::Display,
{
    let day = |ms: f64| zone.timestamp_millis_opt(ms as i64).single();
    let (at, now): (DateTime<Tz>, DateTime<Tz>) = (day(at)?, day(now)?);
    let days = (at.date_naive() - now.date_naive()).num_days().abs();
    let near = (at.clone() - now).abs() < chrono::TimeDelta::hours(12);
    let format = match days {
        _ if days == 0 || near => "%H:%M",
        1..=6 => "%a %H:%M",
        _ => "%-d %b %H:%M",
    };
    Some(at.format(format).to_string())
}

/// The line for `usage`; `None` when nothing in it still says something at `now`.
pub fn usage_line(usage: &Usage, now: f64) -> Option<UsageLine> {
    let fresh = plan_reading_fresh(usage.at, now);
    let limits: Vec<(&Limit, Option<String>)> = order_limits(&usage.limits)
        .into_iter()
        .filter_map(|l| match reset_in(l.resets_at.as_deref(), now) {
            Some(ResetIn::Past) => None,
            Some(ResetIn::Future(text)) => Some((l, Some(text))),
            None => fresh.then_some((l, None)),
        })
        .collect();
    let short = |l: &Limit| match l.key.as_str() {
        "five_hour" => Some(format!("5 h: {}% used", l.pct)),
        "seven_day" => Some(format!("week: {}% used", l.pct)),
        _ => None,
    };
    let mut text: Vec<String> = limits.iter().filter_map(|(l, _)| short(l)).collect();
    if text.is_empty() {
        let (first, _) = limits.first()?;
        text.push(format!("{}: {}% used", limit_label(&first.key), first.pct));
    }
    // One that is used up is all the line says: the one that is free again last.
    let free = |l: &Limit| crate::usage::date_parse(l.resets_at.as_deref()?, &chrono::Local);
    let used_up = || limits.iter().filter(|(l, _)| l.pct >= 100);
    let last = used_up().filter_map(|(l, _)| Some((short(l)?, free(l)?)));
    if let Some((said, free)) = last.max_by(|a, b| a.1.total_cmp(&b.1)) {
        text = vec![format!("{said}, free at {}", time_label(free, now)?)];
    }
    let full = used_up().any(|(l, _)| short(l).is_some());
    let mut tip: Vec<String> = limits
        .iter()
        .map(|(l, reset)| {
            let reset = reset.as_ref().map_or_else(String::new, |r| format!(", {r}"));
            format!("{}: {}% used{reset}", limit_label(&l.key), l.pct)
        })
        .collect();
    tip.push(format!("As of {}", time_label(usage.at, now)?));
    let resets = card_resets(&usage.resets, now).filter(|_| fresh);
    let text = text.join(" \u{b7} ");
    Some(UsageLine { text, full, tip: tip.join("\n"), resets })
}

/// The day `ms` falls on here, unambiguous in any locale ("10 Dec 2026").
fn day_label(ms: f64) -> Option<String> {
    let day = chrono::Local.timestamp_millis_opt(ms as i64).single()?;
    Some(day.format("%-d %b %Y").to_string())
}

/// The resets of `resets` not ended by `now`, counted, with each grant's end in the tip.
pub fn card_resets(resets: &[Reset], now: f64) -> Option<CardResets> {
    let end = |r: &Reset| crate::usage::date_parse(r.ends_at.as_deref()?, &chrono::Local);
    let held: Vec<(u32, Option<String>)> = resets
        .iter()
        .map(|r| (r.left, end(r)))
        .filter(|(_, end)| end.is_none_or(|end| end > now))
        .map(|(left, end)| (left, end.and_then(day_label)))
        .collect();
    let count: u32 = held.iter().map(|(left, _)| left).sum();
    if count == 0 {
        return None;
    }
    let when = match held.as_slice() {
        [(_, Some(day))] => format!("Until {day}"),
        [(_, None)] => "No end date".into(),
        _ => {
            let each = held.iter().map(|(left, day)| match day {
                Some(day) => format!("{left} until {day}"),
                None => format!("{left} with no end date"),
            });
            each.collect::<Vec<_>>().join(", ")
        }
    };
    let it = if count == 1 { "it" } else { "one" };
    Some(CardResets {
        label: format!("{count} limit reset{}", if count == 1 { "" } else { "s" }),
        tip: format!("{when}. Opens Claude's usage page, where you can use {it}."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_800_000_000_000.0;
    const MIN: f64 = 60_000.0;

    fn limit(key: &str, pct: u8, resets_at: Option<&str>) -> Limit {
        Limit { key: key.into(), pct, resets_at: resets_at.map(str::to_string) }
    }

    /// `NOW` plus `mins` as an ISO time.
    fn iso(mins: f64) -> String {
        let t = chrono::DateTime::from_timestamp_millis((NOW + mins * MIN) as i64).unwrap();
        t.to_rfc3339()
    }

    #[test]
    fn limits_are_named_and_ordered_five_hour_then_weekly() {
        assert_eq!(limit_label("seven_day_opus"), "Weekly \u{b7} Opus");
        assert_eq!(limit_label("monthly_cap"), "Monthly cap");
        let all = [
            limit("seven_day_opus", 1, None),
            limit("seven_day", 2, None),
            limit("five_hour", 3, None),
        ];
        let keys: Vec<&str> = order_limits(&all).iter().map(|l| l.key.as_str()).collect();
        assert_eq!(keys, ["five_hour", "seven_day", "seven_day_opus"]);
    }

    #[test]
    fn a_weekly_limit_of_a_model_without_a_name_reads_weekly_and_the_model() {
        assert_eq!(limit_label("seven_day_fable"), "Weekly \u{b7} Fable");
        assert_eq!(limit_label("seven_day_claude_code"), "Weekly \u{b7} Claude code");
        // No model after the prefix: plain words, not a "Weekly · " with nothing behind it.
        assert_eq!(limit_label("seven_day_"), "Seven day");
    }

    #[test]
    fn the_weekly_limits_named_today_read_as_before() {
        assert_eq!(limit_label("five_hour"), "5-hour");
        assert_eq!(limit_label("seven_day"), "Weekly");
        assert_eq!(limit_label("seven_day_opus"), "Weekly \u{b7} Opus");
        assert_eq!(limit_label("seven_day_sonnet"), "Weekly \u{b7} Sonnet");
        assert_eq!(limit_label("seven_day_oauth_apps"), "Weekly \u{b7} OAuth apps");
        assert_eq!(limit_label("extra_usage"), "Extra usage");
    }

    #[test]
    fn a_reset_reads_in_days_hours_or_minutes_and_one_gone_by_is_past() {
        let at = |mins: f64| reset_in(Some(&iso(mins)), NOW);
        assert_eq!(at(36.0 * 60.0 + 5.0), Some(ResetIn::Future("resets in 1d 12h".into())));
        assert_eq!(at(90.0), Some(ResetIn::Future("resets in 1h 30m".into())));
        assert_eq!(at(0.5), Some(ResetIn::Future("resets in 1m".into())));
        assert_eq!(at(-1.0), Some(ResetIn::Past));
        // `Date.parse` takes a time without seconds (NOW is 2027-01-15T08:00Z).
        let short = reset_in(Some("2027-01-15T09:30Z"), NOW);
        assert_eq!(short, Some(ResetIn::Future("resets in 1h 30m".into())));
        assert_eq!(reset_in(Some("soon"), NOW), None);
        assert_eq!(reset_in(None, NOW), None);
    }

    fn usage(mins_ago: f64, limits: Vec<Limit>, resets: Vec<Reset>) -> Usage {
        Usage { at: NOW - mins_ago * MIN, limits, resets }
    }

    #[test]
    fn a_row_shows_the_two_limits_and_its_tip_all_of_them() {
        let limits = vec![
            limit("seven_day_opus", 12, None),
            limit("seven_day", 71, Some(&iso(36.0 * 60.0))),
            limit("five_hour", 42, Some(&iso(90.0))),
        ];
        let line = usage_line(&usage(5.0, limits.clone(), vec![]), NOW).unwrap();
        assert_eq!(line.text, "5 h: 42% used \u{b7} week: 71% used");
        let tip: Vec<&str> = line.tip.lines().collect();
        let all = [
            "5-hour: 42% used, resets in 1h 30m",
            "Weekly: 71% used, resets in 1d 12h",
            "Weekly \u{b7} Opus: 12% used",
        ];
        assert_eq!(tip[..3], all);
        assert!(tip[3].starts_with("As of ") && tip.len() == 4, "{tip:?}");
        // Hours later the 5-hour window has reset, the week still counts; one without a reset
        // time says nothing any more.
        let mut old = usage(300.0, limits, vec![]);
        old.limits[2].resets_at = Some(iso(-1.0));
        let line = usage_line(&old, NOW).unwrap();
        assert_eq!((line.text.as_str(), line.tip.lines().count()), ("week: 71% used", 2));
        old.limits.remove(1);
        assert_eq!(usage_line(&old, NOW), None);
        let other = usage(1.0, vec![limit("extra_usage", 9, None)], vec![]);
        assert_eq!(usage_line(&other, NOW).unwrap().text, "Extra usage: 9% used");
        // Used up: the line says that alone, and when there is room again.
        let limits = vec![
            limit("five_hour", 100, Some(&iso(90.0))),
            limit("seven_day", 64, Some(&iso(36.0 * 60.0))),
        ];
        let line = usage_line(&usage(1.0, limits, vec![]), NOW).unwrap();
        let free = time_label(NOW + 90.0 * MIN, NOW).unwrap();
        assert_eq!((line.text, line.full), (format!("5 h: 100% used, free at {free}"), true));
    }

    #[test]
    fn a_time_reads_short_today_and_with_its_day_else() {
        // NOW is 2027-01-15T08:00Z, a Friday.
        let at = |hours: f64| time_label_in(NOW + hours * 60.0 * MIN, NOW, &chrono::Utc).unwrap();
        assert_eq!(at(-1.0), "07:00");
        assert_eq!(at(7.5), "15:30");
        assert_eq!(at(-24.0), "Thu 08:00");
        // Past midnight a time soon needs no day: there is no other one it could be.
        assert_eq!(at(-9.0), "23:00");
        assert_eq!(at(17.0), "Sat 01:00");
        assert_eq!(at(6.0 * 24.0), "Thu 08:00");
        assert_eq!(at(-13.0 * 24.0), "2 Jan 08:00");
    }

    fn reset(left: u32, mins: Option<f64>) -> Reset {
        Reset { left, ends_at: mins.map(iso) }
    }

    /// #679: a row counts the limit resets not ended yet, its tip says when they end.
    #[test]
    fn a_row_counts_the_limit_resets_and_its_tip_names_their_end() {
        // NOW is 2027-01-15T08:00Z: 30 days on is in February wherever this runs.
        let month = Some(30.0 * 24.0 * 60.0);
        let one = card_resets(&[reset(1, month)], NOW).unwrap();
        assert_eq!(one.label, "1 limit reset");
        assert!(one.tip.starts_with("Until ") && one.tip.contains(" Feb 2027. "), "{}", one.tip);
        assert!(one.tip.ends_with("Opens Claude's usage page, where you can use it."));
        let open = card_resets(&[reset(2, None)], NOW).unwrap();
        assert_eq!(open.tip, "No end date. Opens Claude's usage page, where you can use one.");
        let three = [reset(1, month), reset(2, None), reset(4, Some(-1.0))];
        let several = card_resets(&three, NOW).unwrap();
        assert_eq!(several.label, "3 limit resets", "the one ended is not counted");
        assert!(several.tip.starts_with("1 until "), "{}", several.tip);
        assert!(several.tip.contains(" Feb 2027, 2 with no end date. "), "{}", several.tip);
        let fresh = usage(1.0, vec![limit("five_hour", 1, None)], three.to_vec());
        assert_eq!(usage_line(&fresh, NOW).unwrap().resets, Some(several));
    }

    /// #679: with none, all ended, or only a reading gone stale, a row says nothing of resets.
    #[test]
    fn a_row_without_a_limit_reset_says_nothing_of_them() {
        assert_eq!(card_resets(&[], NOW), None);
        assert_eq!(card_resets(&[reset(2, Some(-1.0))], NOW), None);
        let limits = vec![limit("five_hour", 1, Some(&iso(200.0)))];
        assert_eq!(usage_line(&usage(1.0, limits.clone(), vec![]), NOW).unwrap().resets, None);
        let stale = usage(60.0, limits, vec![reset(1, None)]);
        assert_eq!(usage_line(&stale, NOW).unwrap().resets, None);
    }
}
