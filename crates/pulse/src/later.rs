//! What the user says of an agent's state themselves: "Later" puts it off, so it neither shows nor
//! counts until a time or until it changes, and "Mark as unread" has one at rest show Done once more.
//! Both go once the agent does something new ([`Put::lasts`]) and are kept with the session
//! ([`crate::agent_session::LeftState`]).

use chrono::{DateTime, Days, Local, NaiveTime, TimeZone};
use serde_json::{Value, json};

use crate::state::AgentState;

/// When a new day begins for what was put off until then.
const MORNING: u32 = 9;
const MINUTE_MS: u64 = 60_000;

/// How long the user puts a state off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Later {
    Quarter,
    Hour,
    Tomorrow,
    UntilItChanges,
}

impl Later {
    pub const ALL: [Later; 4] =
        [Later::Quarter, Later::Hour, Later::Tomorrow, Later::UntilItChanges];

    pub fn name(self) -> &'static str {
        match self {
            Later::Quarter => "15 minutes",
            Later::Hour => "1 hour",
            Later::Tomorrow => "Tomorrow",
            Later::UntilItChanges => "Until it changes",
        }
    }

    /// When it is over (`now` and that in Unix ms); `None`: only a change ends it.
    pub fn ends(self, now: u64) -> Option<u64> {
        match self {
            Later::Quarter => Some(now + 15 * MINUTE_MS),
            Later::Hour => Some(now + 60 * MINUTE_MS),
            // A day has 24 hours where the clock does not say.
            Later::Tomorrow => Some(morning_after(now).unwrap_or(now + 24 * 60 * MINUTE_MS)),
            Later::UntilItChanges => None,
        }
    }
}

/// The next morning's [`MORNING`] on the user's clock. In the small hours that is the same day's: who
/// is up at two means after the night.
fn morning_after(now: u64) -> Option<u64> {
    let at: DateTime<Local> = Local.timestamp_millis_opt(i64::try_from(now).ok()?).single()?;
    let night = at.time() < NaiveTime::from_hms_opt(4, 0, 0)?;
    let day = at.date_naive().checked_add_days(Days::new(u64::from(!night)))?;
    let morning = Local.from_local_datetime(&day.and_hms_opt(MORNING, 0, 0)?).earliest()?;
    u64::try_from(morning.timestamp_millis()).ok()
}

/// What the user put on a pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Put {
    /// Its state is hidden until then (Unix ms), or until it changes.
    Later(Option<u64>),
    /// It shows Done until the user comes to it from elsewhere.
    Unread,
}

impl Put {
    /// Whether it is still so once an agent that was `before` is `now`. `still`: `now` is no news,
    /// but the same as it was. At rest an agent has no state, and that is the way into one that was
    /// put off while it needed the user: they were there.
    pub fn lasts(self, before: Option<AgentState>, now: Option<AgentState>, still: bool) -> bool {
        match now {
            Some(_) => still,
            None => still || self == Put::Unread || before != Some(AgentState::NeedsYou),
        }
    }

    /// Whether its time has come.
    pub fn is_due(self, now: u64) -> bool {
        matches!(self, Put::Later(Some(until)) if until <= now)
    }

    pub(crate) fn to_json(self) -> Value {
        match self {
            Put::Later(until) => json!({"later": until}),
            Put::Unread => json!("unread"),
        }
    }

    pub(crate) fn from_json(v: &Value) -> Option<Self> {
        if v == "unread" {
            return Some(Put::Unread);
        }
        let until = v.get("later")?;
        (until.is_null() || until.is_u64()).then(|| Put::Later(until.as_u64()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Timelike;

    fn at(day: u32, hour: u32) -> u64 {
        let at = Local.with_ymd_and_hms(2026, 12, day, hour, 30, 0).unwrap();
        at.timestamp_millis() as u64
    }

    #[test]
    fn tomorrow_is_the_next_morning() {
        let ends = |now| {
            let at = Local.timestamp_millis_opt(Later::Tomorrow.ends(now).unwrap() as i64).unwrap();
            (chrono::Datelike::day(&at), at.hour(), at.minute())
        };
        assert_eq!(ends(at(14, 8)), (15, 9, 0));
        assert_eq!(ends(at(14, 23)), (15, 9, 0));
        assert_eq!(ends(at(15, 2)), (15, 9, 0), "after the night");
        assert_eq!(ends(at(31, 12)), (1, 9, 0));
        assert_eq!(Later::Quarter.ends(1_000), Some(901_000));
        assert_eq!(Later::UntilItChanges.ends(1_000), None);
    }

    #[test]
    fn a_new_state_ends_what_the_user_put_on_it() {
        use AgentState::*;
        let later = Put::Later(Some(5));
        // The same said again, by the agent or by the terminal that ran on while the app was closed.
        assert!(later.lasts(Some(NeedsYou), Some(NeedsYou), true));
        assert!(later.lasts(None, Some(NeedsYou), true));
        assert!(!later.lasts(Some(NeedsYou), Some(NeedsYou), false), "another question");
        assert!(!later.lasts(Some(NeedsYou), Some(Working), false), "it was answered");
        assert!(!later.lasts(Some(NeedsYou), None, false), "it was called off");
        assert!(!Put::Unread.lasts(None, Some(Working), false));
        // One that was started again says that it is ready, which is no news.
        assert!(later.lasts(None, None, false) && later.lasts(Some(Done), None, false));
        assert!(Put::Unread.lasts(Some(Done), None, false));
        assert!(later.is_due(5) && !later.is_due(4));
        assert!(!Put::Later(None).is_due(u64::MAX) && !Put::Unread.is_due(u64::MAX));
    }

    #[test]
    fn the_session_keeps_it() {
        for put in [Put::Later(None), Put::Later(Some(1_798_625_100_000)), Put::Unread] {
            assert_eq!(Put::from_json(&put.to_json()), Some(put));
        }
        for bad in [json!(null), json!("later"), json!({"later": "soon"}), json!({"later": -1})] {
            assert_eq!(Put::from_json(&bad), None, "{bad}");
        }
    }
}
