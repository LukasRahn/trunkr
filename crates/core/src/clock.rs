//! The wall clock, for anything saved or synced (`lastOpenedAt`, a sync's time): ms since the
//! epoch, as Electron's `Date.now()`. Timers use `manifold_ui::mono_ms` instead, which counts
//! from the app's start and must never be saved (#167).

use std::time::{SystemTime, UNIX_EPOCH};

/// `t` in ms since the epoch; 0 for a clock before it.
pub fn epoch_ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Now, in ms since the epoch.
pub fn epoch_now_ms() -> u64 {
    epoch_ms(SystemTime::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn ms_since_the_epoch_and_zero_before_it() {
        assert_eq!(
            epoch_ms(UNIX_EPOCH + Duration::from_millis(1_790_000_000_123)),
            1_790_000_000_123
        );
        assert_eq!(epoch_ms(UNIX_EPOCH - Duration::from_secs(1)), 0);
        // A wall clock, not one that starts with the process.
        assert!(epoch_now_ms() > 1_700_000_000_000);
    }
}
