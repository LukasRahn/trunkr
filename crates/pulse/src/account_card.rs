//! What a Settings account card says about its account's plan (Electron's
//! `claude-account-view.ts`, #1204): one bar per limit with its reset time, and a footer on how
//! fresh the reading is.
//!
//! The rule that matters most is the freshness gate: a card shows percentages only for a reading
//! younger than [`PLAN_FRESH_MS`](crate::usage::plan::PLAN_FRESH_MS), the same 15 minutes the
//! Pulse hook and the pane header use. A
//! stale reading is not shown with its age beside it (a big percentage with small print reads as
//! the use right now): it is dropped, and the footer says how old the last one is.

use crate::accounts::{Limit, Reset, Usage};
use crate::usage::plan::{plan_absence_note, plan_age, plan_reading_fresh};
use chrono::TimeZone;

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
fn as_words(key: &str) -> String {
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

/// Why a card has no current reading, and what turns one on (`usageHint`): a reading exists only
/// while Claude Code runs in a pane of the account with the Pulse hook's usage switch on.
pub fn usage_hint(pulse_on: bool, usage_on: bool, macos: bool) -> String {
    let base = if pulse_on && usage_on {
        "Usage is measured while Claude Code runs in a pane of this account."
    } else {
        "Turn on \u{201c}Live status per pane\u{201d} and \u{201c}Show account usage in the \
         header\u{201d} in Agent status to measure usage."
    };
    match plan_absence_note(macos, 0) {
        Some(mac) => format!("{base} {mac}"),
        None => base.into(),
    }
}

/// How full a bar is, for its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarLevel {
    /// Below 70 %: the accent.
    Ok,
    /// 70–89 %.
    Warn,
    /// From 90 %.
    Danger,
}

pub fn bar_level(pct: u8) -> BarLevel {
    match pct {
        90.. => BarLevel::Danger,
        70.. => BarLevel::Warn,
        _ => BarLevel::Ok,
    }
}

/// One limit's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bar {
    pub label: String,
    /// `None`: no percentage, its window reset since the reading.
    pub pct: Option<u8>,
    /// "resets in …", or why there is no percentage.
    pub note: Option<String>,
    pub level: Option<BarLevel>,
}

/// Claude's usage page, where the user uses a limit reset: the app never uses one itself (#679).
pub const USAGE_PAGE: &str = "https://claude.ai/settings/usage";

/// The limit resets a card offers (#679), a link to [`USAGE_PAGE`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardResets {
    /// "1 limit reset", "3 limit resets".
    pub label: String,
    /// When they end, and what the click does.
    pub tip: String,
}

/// A card's limits and footer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardUsage {
    pub bars: Vec<Bar>,
    pub footer: String,
    /// How a reading comes about, while there is no current one: behind an ⓘ by the footer.
    pub hint: Option<String>,
    /// Only from a current reading, and only with one not ended by `now`.
    pub resets: Option<CardResets>,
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

fn bar_for(l: &Limit, now: f64) -> Bar {
    let label = limit_label(&l.key);
    match reset_in(l.resets_at.as_deref(), now) {
        Some(ResetIn::Past) => {
            Bar { label, pct: None, note: Some("reset since last reading".into()), level: None }
        }
        reset => Bar {
            label,
            pct: Some(l.pct),
            note: match reset {
                Some(ResetIn::Future(text)) => Some(text),
                _ => None,
            },
            level: Some(bar_level(l.pct)),
        },
    }
}

/// What a card's limits and footer show for its last reading (`cardUsageView`); `hint` is set
/// only while there is no current one.
pub fn card_usage(usage: Option<&Usage>, now: f64, hint: &str) -> CardUsage {
    let Some(usage) = usage else {
        return CardUsage {
            bars: Vec::new(),
            footer: "Not measured yet".into(),
            hint: Some(hint.into()),
            resets: None,
        };
    };
    if !plan_reading_fresh(usage.at, now) {
        let footer = match plan_age(usage.at, now) {
            Some(age) => format!("No current reading \u{b7} last measured {age}"),
            None => "No current reading".into(),
        };
        return CardUsage { bars: Vec::new(), footer, hint: Some(hint.into()), resets: None };
    }
    let age = plan_age(usage.at, now).unwrap_or_else(|| "just now".into());
    CardUsage {
        bars: order_limits(&usage.limits).into_iter().map(|l| bar_for(l, now)).collect(),
        footer: format!("Updated {age}"),
        hint: None,
        resets: card_resets(&usage.resets, now),
    }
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

    #[test]
    fn bars_turn_warning_at_70_and_danger_at_90() {
        assert_eq!(
            [69, 70, 89, 90].map(bar_level),
            [BarLevel::Ok, BarLevel::Warn, BarLevel::Warn, BarLevel::Danger]
        );
    }

    #[test]
    fn only_a_fresh_reading_shows_percentages() {
        assert_eq!(card_usage(None, NOW, "h").footer, "Not measured yet");
        let stale = Usage {
            at: NOW - 3.0 * 60.0 * MIN,
            limits: vec![limit("five_hour", 50, None)],
            resets: vec![],
        };
        let card = card_usage(Some(&stale), NOW, "h");
        assert!(card.bars.is_empty(), "a stale reading shows no bars");
        assert_eq!(card.footer, "No current reading \u{b7} last measured 3 h ago");
        assert_eq!(card.hint.as_deref(), Some("h"));
        let fresh = Usage {
            at: NOW - 5.0 * MIN,
            limits: vec![
                limit("seven_day", 95, Some(&iso(90.0))),
                limit("five_hour", 10, Some(&iso(-1.0))),
            ],
            resets: vec![],
        };
        let card = card_usage(Some(&fresh), NOW, "h");
        assert_eq!(card.footer, "Updated 5 min ago");
        assert_eq!(card.hint, None);
        assert_eq!(
            card.bars,
            [
                Bar {
                    label: "5-hour".into(),
                    pct: None,
                    note: Some("reset since last reading".into()),
                    level: None
                },
                Bar {
                    label: "Weekly".into(),
                    pct: Some(95),
                    note: Some("resets in 1h 30m".into()),
                    level: Some(BarLevel::Danger),
                },
            ]
        );
    }

    fn reset(left: u32, mins: Option<f64>) -> Reset {
        Reset { left, ends_at: mins.map(iso) }
    }

    /// #679: a card counts the limit resets not ended yet, its tip says when they end.
    #[test]
    fn a_card_counts_the_limit_resets_and_its_tip_names_their_end() {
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
        let fresh = Usage {
            at: NOW - MIN,
            limits: vec![limit("five_hour", 1, None)],
            resets: three.to_vec(),
        };
        assert_eq!(card_usage(Some(&fresh), NOW, "h").resets, Some(several));
    }

    /// #679: with none, all ended, or only a reading gone stale, a card says nothing of resets.
    #[test]
    fn a_card_without_a_limit_reset_says_nothing_of_them() {
        assert_eq!(card_resets(&[], NOW), None);
        assert_eq!(card_resets(&[reset(2, Some(-1.0))], NOW), None);
        let limits = vec![limit("five_hour", 1, None)];
        let none = Usage { at: NOW - MIN, limits: limits.clone(), resets: vec![] };
        assert_eq!(card_usage(Some(&none), NOW, "h").resets, None);
        let stale = Usage { at: NOW - 60.0 * MIN, limits, resets: vec![reset(1, None)] };
        assert_eq!(card_usage(Some(&stale), NOW, "h").resets, None);
        assert_eq!(card_usage(None, NOW, "h").resets, None);
    }

    #[test]
    fn the_hint_names_the_switches_while_they_are_off() {
        assert!(usage_hint(true, true, false).starts_with("Usage is measured while"));
        assert!(usage_hint(true, false, false).starts_with("Turn on"));
        assert!(usage_hint(true, true, true).contains("Keychain"));
    }
}
