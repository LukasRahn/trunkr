//! A plan reading's age and freshness: what the pane header's plan readout and the account card
//! show of the 7-day and 5-hour limits the Pulse hook reads.

/// How long a plan reading counts as current: the Pulse hook's own 15 minutes.
pub const PLAN_FRESH_MS: f64 = 15.0 * 60.0 * 1000.0;

/// Whether a reading taken at `at` is current enough at `now` to show a percentage.
pub fn plan_reading_fresh(at: f64, now: f64) -> bool {
    at > 0.0 && at <= now && now - at < PLAN_FRESH_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_is_current_for_fifteen_minutes_and_never_from_the_future() {
        let now = 1_790_000_000_000.0;
        assert!(plan_reading_fresh(now - 60_000.0, now));
        assert!(!plan_reading_fresh(now - PLAN_FRESH_MS, now));
        assert!(!plan_reading_fresh(now + 1.0, now));
        assert!(!plan_reading_fresh(0.0, now));
    }
}
