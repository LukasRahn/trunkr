//! A day of the agents as a picture: which hours show, where a turn's stroke stands in a lane so many
//! pixels wide, and what the day comes to.

use std::ops::Range;

use chrono::{DateTime, Duration, NaiveDate, TimeZone, Timelike};

use super::{Span, Turn, joined};
use crate::usage::utc_of_local;

const HOUR: u64 = 60 * 60 * 1000;
/// The least that shows, so that a morning's first turn is no wall.
const SHORTEST: u64 = 2 * HOUR;
/// Between two hours that are named.
const TICK: f32 = 64.0;
/// A stroke is at least so wide, and two stand so far apart.
const THIN: f32 = 3.0;
const APART: f32 = 1.0;

/// The day `date` in the user's `zone`.
pub fn day_of<Tz: TimeZone>(date: NaiveDate, zone: &Tz) -> Option<Span> {
    let midnight = |date: NaiveDate| {
        let at = utc_of_local(zone, date.and_hms_opt(0, 0, 0)?)?;
        u64::try_from(at).ok()
    };
    Some(Span { from: midnight(date)?, to: midnight(date.checked_add_signed(Duration::days(1))?)? })
}

/// What of `day` shows for what was done in `turns`: from the full hour the first began in, to `now`
/// or, on a day that is over, to the full hour after the last.
pub fn shown(day: Span, turns: impl IntoIterator<Item = Span>, now: Option<u64>) -> Span {
    let (mut first, mut last) = (u64::MAX, 0);
    for turn in turns {
        (first, last) = (first.min(turn.from), last.max(turn.to));
    }
    let to =
        now.unwrap_or_else(|| day.from + (last.max(day.from) - day.from).div_ceil(HOUR) * HOUR);
    let to = to.clamp(day.from, day.to);
    let from = first.min(to.saturating_sub(SHORTEST)).max(day.from);
    let from = day.from + (from - day.from) / HOUR * HOUR;
    Span { from, to: to.max((from + SHORTEST).min(day.to)) }
}

/// The hours that are named under `width` pixels of `shown`, each with its place.
pub fn hours<Tz: TimeZone>(shown: Span, width: f32, zone: &Tz) -> Vec<(f32, String)> {
    let across = shown.ms() as f32 / HOUR as f32;
    let step = [1, 2, 3, 4, 6, 12].into_iter().find(|n| *n as f32 * width / across >= TICK);
    let step = step.unwrap_or(24);
    let mut out = Vec::new();
    let mut at = shown.from;
    while at <= shown.to {
        let local = DateTime::from_timestamp_millis(at as i64).map(|at| at.with_timezone(zone));
        if let Some(hour) = local.map(|at| at.hour()).filter(|hour| hour % step == 0) {
            out.push((place(at, shown, width), format!("{hour:02}:00")));
        }
        at += HOUR;
    }
    out
}

fn place(at: u64, shown: Span, width: f32) -> f32 {
    let at = at.clamp(shown.from, shown.to) - shown.from;
    at as f32 / shown.ms().max(1) as f32 * width
}

/// Where something stands in a lane.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub left: f32,
    pub width: f32,
    /// Which of the lane's it stands for: several where they would lie on each other.
    pub of: Range<usize>,
}

/// The strokes of `spans`, which are in order, in a lane `width` pixels wide.
pub fn strokes(spans: &[Span], shown: Span, width: f32) -> Vec<Stroke> {
    let mut out: Vec<Stroke> = Vec::new();
    for (i, span) in spans.iter().enumerate() {
        let left = place(span.from, shown, width).min(width - THIN);
        let wide = (place(span.to, shown, width) - left).max(THIN);
        if let Some(last) = out.last_mut().filter(|last| left < last.left + last.width + APART) {
            let room = left - APART - last.left;
            if room < THIN {
                last.width = last.width.max(left + wide - last.left);
                last.of.end = i + 1;
                continue;
            }
            last.width = last.width.min(room);
        }
        out.push(Stroke { left, width: wide, of: i..i + 1 });
    }
    out
}

/// What the agents did in a stretch of time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sum {
    pub agents: usize,
    /// What the user said to them.
    pub messages: usize,
    pub turns: usize,
    /// How long they worked, each for itself.
    pub worked: u64,
    /// How long they waited for the user, each for itself.
    pub waited: u64,
}

impl Sum {
    /// Of `lanes`, each its turns and waits, as far as they lie in `within`.
    pub fn of<'a>(lanes: impl IntoIterator<Item = (&'a [Turn], &'a [Span])>, within: Span) -> Sum {
        let mut sum = Sum::default();
        for (turns, waits) in lanes {
            let inside = |span: &Span| span.within(within);
            let waits = joined(waits.iter().filter_map(inside).collect());
            let own: Vec<&Turn> = turns.iter().filter(|t| inside(&t.span).is_some()).collect();
            if own.is_empty() && waits.is_empty() {
                continue;
            }
            // One that goes on from before stands in a day's lane from midnight on: it was asked then.
            let began = |turn: &&Turn| turn.asked.is_some() && turn.span.from > within.from;
            sum.agents += 1;
            sum.turns += own.len();
            sum.messages += own.iter().filter(|turn| began(turn)).count();
            let spans = own.iter().filter_map(|turn| inside(&turn.span));
            for span in joined(spans.collect()) {
                // A turn goes on while its agent waits in it: that is no work.
                let rest = waits.iter().filter_map(|wait| wait.within(span)).map(Span::ms);
                sum.worked += span.ms() - rest.sum::<u64>();
            }
            sum.waited += waits.iter().map(|wait| wait.ms()).sum::<u64>();
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, Utc};

    use super::*;

    fn span(from: f64, to: f64) -> Span {
        let at = |hour: f64| (hour * HOUR as f64) as u64;
        Span { from: at(from), to: at(to) }
    }

    fn turn(from: f64, to: f64, asked: bool) -> Turn {
        let asked = asked.then(|| "Fix it".to_owned());
        Turn { span: span(from, to), asked, over: true, id: 0 }
    }

    #[test]
    fn a_day_begins_at_the_users_midnight() {
        let date = NaiveDate::from_ymd_opt(1970, 1, 2).unwrap();
        assert_eq!(day_of(date, &Utc), Some(span(24.0, 48.0)));
        let east = FixedOffset::east_opt(2 * 3600).unwrap();
        assert_eq!(day_of(date, &east), Some(span(22.0, 46.0)));
    }

    #[test]
    fn the_hours_that_show_are_those_something_was_done_in() {
        let day = span(0.0, 24.0);
        let turns = || [span(9.4, 9.5), span(11.0, 13.2)];
        assert_eq!(shown(day, turns(), Some(span(0.0, 15.3).to)), span(9.0, 15.3));
        assert_eq!(shown(day, turns(), None), span(9.0, 14.0), "a day that is over");
        assert_eq!(shown(day, [span(9.4, 9.5)], Some(span(0.0, 9.6).to)), span(7.0, 9.6));
        assert_eq!(shown(day, [span(0.1, 0.2)], Some(span(0.0, 0.3).to)), span(0.0, 2.0));
        assert_eq!(shown(day, [span(23.0, 24.0)], None), span(22.0, 24.0));
        assert_eq!(shown(day, [], Some(span(0.0, 12.0).to)), span(10.0, 12.0));
    }

    #[test]
    fn hours_are_named_as_there_is_room() {
        let names = |shown, width| {
            let hours = hours(shown, width, &Utc);
            hours.into_iter().map(|(at, name)| (at.round() as i32, name)).collect::<Vec<_>>()
        };
        let day = span(9.0, 13.0);
        assert_eq!(names(day, 400.0)[..2], [(0, "09:00".to_owned()), (100, "10:00".to_owned())]);
        assert_eq!(names(day, 200.0), [(50, "10:00".to_owned()), (150, "12:00".to_owned())]);
    }

    /// Strokes stand apart; where there is no room for that they are one.
    #[test]
    fn strokes_never_lie_on_each_other() {
        let shown = span(0.0, 10.0);
        let of = |spans: &[Span]| {
            let strokes = strokes(spans, shown, 100.0);
            let near = |x: f32| (x * 10.0).round() / 10.0;
            let as_seen = |s: Stroke| (near(s.left), near(s.width), s.of);
            strokes.into_iter().map(as_seen).collect::<Vec<_>>()
        };
        assert_eq!(of(&[span(1.0, 2.0), span(4.0, 4.01)]), [(10.0, 10.0, 0..1), (40.0, 3.0, 1..2)]);
        assert_eq!(of(&[span(1.0, 2.0), span(2.0, 3.0)]), [(10.0, 9.0, 0..1), (20.0, 10.0, 1..2)]);
        let near = [span(1.0, 1.1), span(1.2, 1.3), span(1.4, 3.0)];
        assert_eq!(of(&near), [(10.0, 3.0, 0..2), (14.0, 16.0, 2..3)]);
        assert_eq!(of(&[span(10.0, 10.0)]), [(97.0, 3.0, 0..1)], "at the end");
    }

    #[test]
    fn a_sum_counts_no_wait_as_work() {
        let first = [turn(9.0, 10.0, true), turn(12.0, 13.0, false)];
        let second = [turn(9.0, 11.0, true)];
        let waits = [span(9.5, 10.5)];
        let lanes = || [(&first[..], &[][..]), (&second[..], &waits[..])];
        let hour = |n: f64| (n * HOUR as f64) as u64;
        let day = Sum::of(lanes(), span(0.0, 24.0));
        let all = Sum { agents: 2, messages: 2, turns: 3, worked: hour(3.0), waited: hour(1.0) };
        assert_eq!(day, all);
        let away = Sum::of(lanes(), span(10.0, 12.5));
        assert_eq!((away.agents, away.messages, away.worked), (2, 0, hour(1.0)));
        assert_eq!(Sum::of(lanes(), span(20.0, 21.0)), Sum::default());
        // What was said before midnight counts on the day it was said.
        let over = [turn(0.0, 1.0, true), turn(2.0, 3.0, true)];
        let sum = Sum::of([(&over[..], &[][..])], span(0.0, 24.0));
        assert_eq!((sum.messages, sum.turns, sum.worked), (1, 2, hour(2.0)));
    }
}
