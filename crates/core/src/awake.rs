//! When the computer is kept awake: while agents work, a moment longer, and never on battery. And
//! whether it slept between two looks. The app holds it awake ([`Awake::keeps`]) and tells of a
//! sleep.

/// The setting; absent means on.
pub const KEY: &str = "keepAwake";

const MINUTE: u64 = 60_000;

/// It stays awake this long after the last agent stopped: often the next one starts then.
pub const LINGER: u64 = 3 * MINUTE;

/// An agent at work that said nothing for this long no longer counts: it may be stuck.
pub const SILENT: u64 = 120 * MINUTE;

/// An agent that goes on by itself after a limit counts from here on, not days ahead.
pub const AHEAD: u64 = 6 * 60 * MINUTE;

/// A sleep shorter than this is not worth a word.
const SHORT: u64 = 2 * MINUTE;
/// Two looks may lie this much further apart than they should while the computer is awake.
const LATE: u64 = MINUTE;

/// Whether agents worked lately.
#[derive(Default)]
pub struct Awake {
    /// When one last worked, on a clock that runs on through a sleep.
    worked: Option<u64>,
}

impl Awake {
    /// One look at `now`: whether the computer is kept awake until the next.
    pub fn keeps(&mut self, works: bool, wanted: bool, now: u64) -> bool {
        if works {
            self.worked = Some(now);
        }
        wanted && self.worked.is_some_and(|at| now.saturating_sub(at) < LINGER)
    }
}

/// Two clocks at one moment, in ms: one that runs on while the computer sleeps, and one that may
/// not.
#[derive(Clone, Copy, Debug, Default)]
pub struct Clocks {
    pub all: u64,
    pub awake: u64,
}

/// How long the computer slept between two looks (ms) that are `apart` while it is awake. Where the
/// second clock runs on too, as in the light sleep of some laptops, the late look tells.
pub fn slept(before: Clocks, now: Clocks, apart: u64) -> Option<u64> {
    let all = now.all.saturating_sub(before.all);
    let off = all.saturating_sub(now.awake.saturating_sub(before.awake));
    let gap = all.saturating_sub(apart + LATE);
    Some(off.max(gap)).filter(|slept| *slept >= SHORT)
}

/// "Slept 3 h while 2 agents worked".
pub fn line(slept: &str, agents: usize) -> String {
    match agents {
        1 => format!("Slept {slept} while an agent worked"),
        n => format!("Slept {slept} while {n} agents worked"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: u64 = 60 * MINUTE;

    #[test]
    fn it_stays_awake_while_agents_work_and_a_moment_longer() {
        let mut awake = Awake::default();
        assert!(!awake.keeps(false, true, 0), "nobody has worked");
        assert!(awake.keeps(true, true, 5 * MINUTE));
        assert!(awake.keeps(false, true, 5 * MINUTE + LINGER - 1));
        assert!(!awake.keeps(false, true, 5 * MINUTE + LINGER));
    }

    #[test]
    fn switched_off_or_on_battery_it_may_sleep() {
        let mut awake = Awake::default();
        assert!(!awake.keeps(true, false, MINUTE));
        // Plugged in again while the agent works.
        assert!(awake.keeps(true, true, 2 * MINUTE));
    }

    #[test]
    fn a_sleep_shows_on_either_clock() {
        let at = |all, awake| Clocks { all, awake };
        assert_eq!(slept(at(0, 0), at(30_000, 30_000), 30_000), None);
        // A busy moment is no sleep, and a short one is not told.
        assert_eq!(slept(at(0, 0), at(80_000, 80_000), 30_000), None);
        assert_eq!(slept(at(0, 0), at(90_000, 30_000), 30_000), None);
        assert_eq!(slept(at(0, 0), at(3 * HOUR + 30_000, 30_000), 30_000), Some(3 * HOUR));
        let light = slept(at(0, 0), at(HOUR, HOUR), 30_000);
        assert_eq!(light, Some(HOUR - 30_000 - LATE));
    }

    #[test]
    fn the_line_counts_the_agents() {
        assert_eq!(line("3 h", 1), "Slept 3 h while an agent worked");
        assert_eq!(line("12 min", 2), "Slept 12 min while 2 agents worked");
    }
}
