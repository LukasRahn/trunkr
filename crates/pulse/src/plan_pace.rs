//! An account's plan on a card: its limits against the clock ([`meters`]), and how long it lasts at
//! the pace it is used ([`pace`]).
//!
//! The pace is the window's own: what was used from its beginning until the reading, over that time.
//! Nothing is said of a window that has hardly begun, or of a reading that is not current: a guess
//! that jumps is worse than none. The time it names is rounded down, and it says "about".

use crate::account_card::{order_limits, time_label};
use crate::accounts::{Limit, Usage};
use crate::failover::{FULL, METERS, Mark, resets_at};
use crate::usage::plan::plan_reading_fresh;

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const WEEK: u64 = 7 * 24 * HOUR;
/// How much of a window has to be over, and used (percent), before anything is said of its pace.
const PART: u64 = 20;
const USED: u8 = 5;
/// A limit of one model alone shows from here on (percent): the others say enough.
const NEAR: u8 = 80;

/// One limit on the card.
#[derive(Clone, Debug, PartialEq)]
pub struct Meter {
    /// "5 hours", "7 days", "Opus".
    pub name: String,
    /// How much is used, in percent.
    pub used: u8,
    /// How much of its window is over, 0 to 1; `None`: it does not say when it resets.
    pub clock: Option<f32>,
    /// When it resets (ms), in time to come.
    pub resets: Option<u64>,
}

/// How long a window of the limit `key` is.
fn length(key: &str) -> u64 {
    if key == "five_hour" { 5 * HOUR } else { WEEK }
}

/// The limits of `usage` as they stand at `now`: both that count for every model, and one model's
/// own that is nearly used up. A window that began anew since the reading has used nothing yet.
pub fn meters(usage: &Usage, now: u64) -> Vec<Meter> {
    let meter = |limit: &Limit| {
        let at = resets_at(limit);
        let over = at.is_some_and(|at| at <= now);
        let used = if over { 0 } else { limit.pct.min(100) };
        let name = match limit.key.as_str() {
            "five_hour" => "5 hours".to_owned(),
            "seven_day" => "7 days".to_owned(),
            key => {
                let model = key.strip_prefix("seven_day_").filter(|_| used >= NEAR)?;
                crate::account_card::as_words(model)
            }
        };
        let resets = at.filter(|_| !over);
        let clock = resets.map(|at| passed(at, length(&limit.key), now));
        Some(Meter { name, used, clock, resets })
    };
    order_limits(&usage.limits).into_iter().filter_map(meter).collect()
}

/// `usage` as it has to be since its account met the limit `mark`: that one is used up, whatever was
/// read of it before.
pub fn since_hit(mut usage: Usage, mark: &Mark) -> Usage {
    let later = mark.set as f64 > usage.at;
    let met =
        usage.limits.iter_mut().find(|limit| later && mark.meter.as_ref() == Some(&limit.key));
    if let Some(limit) = met {
        limit.pct = 100;
        let until = chrono::DateTime::from_timestamp_millis(mark.until as i64);
        let until = until.filter(|_| !mark.guess).map(|at| at.to_rfc3339());
        limit.resets_at = until.or(limit.resets_at.take());
    }
    usage
}

/// How much of a window of `long` ms is over at `now` that begins anew at `resets`.
fn passed(resets: u64, long: u64, now: u64) -> f32 {
    let left = resets.saturating_sub(now) as f32 / long as f32;
    (1.0 - left).clamp(0.0, 1.0)
}

/// How long an account lasts when it goes on like this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    /// It is used up about then (ms), before it resets; `week`: its week, not its five hours.
    Ends { at: u64, week: bool },
    /// It resets first.
    Lasts,
}

impl Pace {
    /// "Lasts until about 16:30", at `now`.
    pub fn line(self, now: u64) -> String {
        let at = |at: u64| time_label(at as f64, now as f64).unwrap_or_default();
        match self {
            Pace::Ends { at: end, week: false } => format!("Lasts until about {}", at(end)),
            Pace::Ends { at: end, week: true } => {
                format!("The week lasts until about {}", at(end))
            }
            Pace::Lasts => "Lasts until the reset".into(),
        }
    }
}

/// The pace of the account whose plan was read as `usage`, at `now`; `None` where it is full, or
/// there is too little to go by.
pub fn pace(usage: &Usage, now: u64) -> Option<Pace> {
    if !plan_reading_fresh(usage.at, now as f64) {
        return None;
    }
    let read = usage.at as u64;
    let all = usage.limits.iter().filter(|limit| METERS.contains(&limit.key.as_str()));
    let running: Vec<(&Limit, u64)> =
        all.filter_map(|limit| Some((limit, resets_at(limit).filter(|at| *at > now)?))).collect();
    if running.iter().any(|(limit, _)| limit.pct >= FULL) {
        return None;
    }
    let paces = running.iter().filter_map(|(limit, resets)| {
        let long = length(&limit.key);
        let gone = read.checked_sub(resets.checked_sub(long)?)?;
        if gone < long / PART {
            return None;
        }
        if limit.pct < USED {
            return Some(Pace::Lasts);
        }
        let at = read + gone * u64::from(100 - limit.pct) / u64::from(limit.pct);
        let week = long == WEEK;
        let step = if week { HOUR } else { 5 * MINUTE };
        // One that is over by the time it is read would be nonsense: it goes on somehow.
        let at = (at / step * step).max(now);
        Some(if at >= *resets { Pace::Lasts } else { Pace::Ends { at, week } })
    });
    paces.min_by_key(|pace| match pace {
        Pace::Ends { at, .. } => *at,
        Pace::Lasts => u64::MAX,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn limit(key: &str, pct: u8, resets: Option<i64>) -> Limit {
        let at = resets.map(|minutes| NOW as i64 + minutes * MINUTE as i64);
        let at = at.and_then(chrono::DateTime::from_timestamp_millis);
        Limit { key: key.into(), pct, resets_at: at.map(|at| at.to_rfc3339()) }
    }

    fn usage(limits: Vec<Limit>, minutes_ago: u64) -> Usage {
        Usage { at: (NOW - minutes_ago * MINUTE) as f64, limits, resets: vec![] }
    }

    /// WHEN half of the plan is used after an hour THEN it lasts for one more; and it lasts until the
    /// reset once the clock is ahead of it.
    #[test]
    fn it_lasts_as_long_as_the_pace_says() {
        // 5 hours that reset in 4: one is over.
        let after = |pct: u8| pace(&usage(vec![limit("five_hour", pct, Some(240))], 0), NOW);
        let rounded = |minutes: u64| (NOW + minutes * MINUTE) / (5 * MINUTE) * (5 * MINUTE);
        assert_eq!(after(50), Some(Pace::Ends { at: rounded(60), week: false }));
        assert_eq!(after(25), Some(Pace::Ends { at: rounded(180), week: false }));
        assert_eq!(after(20), Some(Pace::Lasts));
        assert_eq!(after(2), Some(Pace::Lasts));
        assert_eq!(after(97), None, "it is full, which is said elsewhere");
    }

    /// The one that ends first counts: a week that is nearly over ends before the five hours.
    #[test]
    fn the_first_to_end_counts() {
        let week = limit("seven_day", 90, Some(3 * 24 * 60));
        let both = usage(vec![limit("five_hour", 10, Some(60)), week.clone()], 0);
        let Some(Pace::Ends { at, week: true }) = pace(&both, NOW) else { panic!() };
        // 4 days for 90%: the rest takes 10 hours and 40 minutes.
        assert_eq!(at, (NOW + 640 * MINUTE) / HOUR * HOUR);
        assert!(pace(&both, NOW).unwrap().line(NOW).starts_with("The week lasts until about "));
        let both = usage(vec![limit("five_hour", 60, Some(180)), week], 0);
        assert!(matches!(pace(&both, NOW), Some(Pace::Ends { week: false, .. })));
    }

    #[test]
    fn it_does_not_guess() {
        let of = |limit: Limit, ago: u64| pace(&usage(vec![limit], ago), NOW);
        assert_eq!(of(limit("five_hour", 30, Some(295)), 0), None, "it has just begun");
        assert_eq!(of(limit("five_hour", 30, Some(120)), 20), None, "an old reading");
        assert_eq!(of(limit("five_hour", 30, None), 0), None);
        assert_eq!(of(limit("five_hour", 30, Some(-5)), 10), None, "it began anew");
        assert_eq!(of(limit("seven_day_opus", 80, Some(900)), 0), None);
        // Two minutes after the reading that said so it is not over, but about to be.
        let near = of(limit("five_hour", 94, Some(12)), 14);
        assert!(matches!(near, Some(Pace::Ends { at, .. }) if at >= NOW), "{near:?}");
    }

    /// WHEN an account met a limit after its plan was read THEN that limit is used up on the card, as
    /// its row says; a later reading counts for itself.
    #[test]
    fn a_limit_that_was_met_is_used_up() {
        let until = NOW + 90 * MINUTE;
        let mark = |minutes_ago: u64| Mark {
            until,
            set: NOW - minutes_ago * MINUTE,
            meter: Some("five_hour".into()),
            guess: false,
        };
        let read =
            || usage(vec![limit("five_hour", 88, Some(40)), limit("seven_day", 61, Some(900))], 30);
        let shown = |mark: &Mark| {
            let meters = meters(&since_hit(read(), mark), NOW);
            meters.into_iter().map(|m| (m.used, m.resets)).collect::<Vec<_>>()
        };
        let week = (61, Some(NOW + 900 * MINUTE));
        assert_eq!(shown(&mark(5)), [(100, Some(until)), week]);
        assert_eq!(shown(&Mark { guess: true, ..mark(5) }), [(100, Some(NOW + 40 * MINUTE)), week]);
        assert_eq!(shown(&mark(40)), [(88, Some(NOW + 40 * MINUTE)), week]);
        assert_eq!(shown(&Mark { meter: None, ..mark(5) })[0].0, 88);
    }

    #[test]
    fn a_meter_stands_against_the_clock() {
        let all = vec![
            limit("seven_day", 40, Some(-1)),
            limit("seven_day_opus", 85, Some(60)),
            limit("seven_day_sonnet", 10, Some(60)),
            limit("extra_usage", 99, None),
            limit("five_hour", 30, Some(75)),
        ];
        let meters = meters(&usage(all, 1), NOW);
        let said = meters.iter().map(|m| (m.name.as_str(), m.used, m.resets.is_some()));
        let want = [("5 hours", 30, true), ("7 days", 0, false), ("Opus", 85, true)];
        assert_eq!(said.collect::<Vec<_>>(), want);
        assert_eq!((meters[0].clock, meters[1].clock), (Some(0.75), None));
    }
}
