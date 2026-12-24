//! When the 30-day token total is read for the status line (Electron's `UsageTotalPoller` in
//! `usage-total.ts`). Nothing is read until it is wanted (the user's "Show tokens" and a Discord
//! that is there); then:
//! - no reading yet, or the last one [`REFRESH`] ago or longer: read now; else wait out the rest;
//! - the next read is counted from when the previous one FINISHED, failed ones included, so a
//!   reader that keeps failing costs one run per interval however often "wanted" flips, and two
//!   reads never run at once;
//! - a read gets [`READ_TIMEOUT`]; past it, it counts as failed and its answer is ignored;
//! - un-wanting pauses: nothing is taken back, and a read already running still reports.
//!
//! Like [`crate::service::Presence`], it has no clock: every call gets the time.

use std::time::{Duration, Instant};

/// How old the total may get while it is wanted.
pub const REFRESH: Duration = Duration::from_secs(15 * 60);
/// How long one read may take (it reads every transcript on the disk).
pub const READ_TIMEOUT: Duration = Duration::from_secs(2 * 60);

#[derive(Default)]
pub struct TokenPoller {
    wanted: bool,
    /// The read running: its number and when it is given up.
    running: Option<(u64, Instant)>,
    last_finished: Option<Instant>,
    reads: u64,
}

/// What a [`TokenPoller::step`] asks of its caller.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Step {
    /// A read that took too long: abort it, its answer will not count.
    pub abandon: Option<u64>,
    /// Start this read now.
    pub start: Option<u64>,
}

impl TokenPoller {
    /// Says whether a read is wanted now, gives up a read past its time, and starts one that is
    /// due. Saying the same thing twice starts no second read.
    pub fn step(&mut self, wanted: bool, now: Instant) -> Step {
        self.wanted = wanted;
        let mut step = Step::default();
        if let Some((id, until)) = self.running
            && now >= until
        {
            self.running = None;
            self.last_finished = Some(now);
            step.abandon = Some(id);
        }
        let due = self.last_finished.is_none_or(|t| now >= t + REFRESH);
        if self.wanted && self.running.is_none() && due {
            self.reads += 1;
            self.running = Some((self.reads, now + READ_TIMEOUT));
            step.start = Some(self.reads);
        }
        step
    }

    /// Read `id` answered. Whether its total counts: not for a read given up on.
    pub fn finished(&mut self, id: u64, now: Instant) -> bool {
        if self.running.map(|(run, _)| run) != Some(id) {
            return false;
        }
        self.running = None;
        self.last_finished = Some(now);
        true
    }

    /// When [`TokenPoller::step`] has something to do: give up the running read, or start the
    /// next one.
    pub fn next_wake(&self) -> Option<Instant> {
        match (self.running, self.last_finished) {
            (Some((_, until)), _) => Some(until),
            (None, Some(t)) if self.wanted => Some(t + REFRESH),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    fn start(id: u64) -> Step {
        Step { abandon: None, start: Some(id) }
    }

    #[test]
    fn nothing_is_read_until_it_is_wanted_then_at_once() {
        let (mut p, t) = (TokenPoller::default(), Instant::now());
        assert_eq!(p.step(false, t), Step::default());
        assert_eq!(p.next_wake(), None);
        assert_eq!(p.step(true, t), start(1));
        // Wanted again while it runs: no second read.
        assert_eq!(p.step(true, t + MIN), Step::default());
        assert_eq!(p.next_wake(), Some(t + READ_TIMEOUT));
    }

    #[test]
    fn the_next_read_is_counted_from_the_end_of_the_last() {
        let (mut p, t) = (TokenPoller::default(), Instant::now());
        p.step(true, t);
        assert!(p.finished(1, t + MIN));
        assert_eq!(p.next_wake(), Some(t + MIN + REFRESH));
        assert_eq!(p.step(true, t + REFRESH), Step::default());
        assert_eq!(p.step(true, t + MIN + REFRESH), start(2));
    }

    #[test]
    fn a_pause_keeps_the_interval_and_flipping_does_not_read_more_often() {
        let (mut p, t) = (TokenPoller::default(), Instant::now());
        p.step(true, t);
        p.finished(1, t);
        assert_eq!(p.step(false, t + MIN), Step::default());
        assert_eq!(p.next_wake(), None);
        assert_eq!(p.step(true, t + 2 * MIN), Step::default());
        assert_eq!(p.step(true, t + REFRESH), start(2));
    }

    #[test]
    fn a_read_running_through_a_pause_still_counts() {
        let (mut p, t) = (TokenPoller::default(), Instant::now());
        p.step(true, t);
        p.step(false, t + MIN);
        assert!(p.finished(1, t + 2 * MIN));
    }

    #[test]
    fn a_read_past_its_time_is_given_up_and_its_late_answer_ignored() {
        let (mut p, t) = (TokenPoller::default(), Instant::now());
        p.step(true, t);
        let late = t + READ_TIMEOUT;
        assert_eq!(p.step(true, late), Step { abandon: Some(1), start: None });
        assert!(!p.finished(1, late + MIN));
        // A failed read waits out the interval like any other.
        assert_eq!(p.next_wake(), Some(late + REFRESH));
        assert_eq!(p.step(true, late + REFRESH), start(2));
        assert!(!p.finished(1, late + REFRESH));
        assert!(p.finished(2, late + REFRESH));
    }
}
