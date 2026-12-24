//! A plan reading's age and freshness (Electron's `shared/claude-usage.ts` and
//! `renderer/usage-view.ts` at 1d9af70f): what the pane header's plan readout and the account card
//! show of the 7-day and 5-hour limits the Pulse hook reads.

/// How long a plan reading counts as current: the Pulse hook's own 15 minutes.
pub const PLAN_FRESH_MS: f64 = 15.0 * 60.0 * 1000.0;

/// Whether a reading taken at `at` is current enough at `now` to show a percentage.
pub fn plan_reading_fresh(at: f64, now: f64) -> bool {
    at > 0.0 && at <= now && now - at < PLAN_FRESH_MS
}

/// Why the plan limits are missing, when that is known (`planAbsenceNote`): only macOS has one
/// sure reason (Claude Code keeps its login token in the Keychain, which the Pulse hook does not
/// ask). Elsewhere the reasons cannot be told apart, and a guess would be worse than nothing.
pub fn plan_absence_note(macos: bool, fresh: usize) -> Option<&'static str> {
    (fresh == 0 && macos).then_some(
        "No current reading. On macOS Claude Code keeps its login token in the Keychain, and the \
         Pulse hook only reads .credentials.json \u{2014} asking the Keychain from a background \
         hook would pop up a permission dialog, so the 5-hour and weekly limits stay unavailable \
         here.",
    )
}

/// How old a plan reading is (`planAge`); `None` for never read.
pub fn plan_age(at: f64, now: f64) -> Option<String> {
    if at <= 0.0 || at > now {
        return None;
    }
    let mins = ((now - at) / 60_000.0).floor() as u64;
    if mins < 2 {
        return Some("just now".into());
    }
    if mins < 60 {
        return Some(format!("{mins} min ago"));
    }
    let hours = mins / 60;
    if hours < 24 {
        return Some(format!("{hours} h ago"));
    }
    let days = hours / 24;
    Some(format!("{days} day{} ago", if days == 1 { "" } else { "s" }))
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

    #[test]
    fn only_macos_has_a_sure_reason_for_no_reading() {
        assert!(plan_absence_note(true, 0).is_some());
        assert_eq!(plan_absence_note(true, 1), None);
        assert_eq!(plan_absence_note(false, 0), None, "no sure reason off macOS: no guess");
    }

    #[test]
    fn a_plan_readings_age_is_written_out() {
        let now = 1_790_000_000_000.0;
        let min = 60_000.0;
        assert_eq!(plan_age(0.0, now), None);
        assert_eq!(plan_age(now + 1.0, now), None);
        assert_eq!(plan_age(now - min, now).as_deref(), Some("just now"));
        assert_eq!(plan_age(now - 5.0 * min, now).as_deref(), Some("5 min ago"));
        assert_eq!(plan_age(now - 90.0 * min, now).as_deref(), Some("1 h ago"));
        assert_eq!(plan_age(now - 24.0 * 60.0 * min, now).as_deref(), Some("1 day ago"));
        assert_eq!(plan_age(now - 42.0 * 24.0 * 60.0 * min, now).as_deref(), Some("42 days ago"));
    }
}
